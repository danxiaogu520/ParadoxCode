//! Stable ordering for localisation search and incremental merges.

use super::{CancellationToken, Cancelled, EditorLocalisationEntry};

pub(super) fn localisation_group_order(
    left: &EditorLocalisationEntry,
    right: &EditorLocalisationEntry,
) -> std::cmp::Ordering {
    // Big-endian byte prefixes preserve lexical order. A zero-padded
    // prefix can only introduce ties, resolved by the complete key.
    left.prefix
        .cmp(&right.prefix)
        .then_with(|| left.normalised_key().cmp(right.normalised_key()))
        .then_with(|| left.language().cmp(right.language()))
        .then_with(|| left.key().cmp(right.key()))
}

fn sort_ties(
    entries: &mut [EditorLocalisationEntry],
    cancellation: &CancellationToken,
) -> Result<(), Cancelled> {
    for group in entries.chunk_by_mut(|left, right| left.prefix == right.prefix) {
        cancellation.checkpoint()?;
        if group.len() > 1 {
            group.sort_by(localisation_group_order);
        }
    }
    Ok(())
}

pub(super) fn sort_entries(
    entries: &mut [EditorLocalisationEntry],
    workers: usize,
    cancellation: &CancellationToken,
) -> Result<(), Cancelled> {
    cancellation.checkpoint()?;
    if entries.len() < 4096 {
        entries.sort_by(localisation_group_order);
        return Ok(());
    }
    // The first pass reads only compact prefixes. String comparisons
    // then stay within one contiguous group and never touch other files
    // just to order distinct prefixes.
    entries.sort_by_key(|entry| entry.prefix);
    let width = entries.len().div_ceil(workers.max(1)).max(64 * 1024);
    if width >= entries.len() {
        return sort_ties(entries, cancellation);
    }
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        let mut remaining = entries;
        while remaining.len() > width {
            // Never split a tie, even when one shared prefix spans a
            // whole worker's quota. Both passes preserve equal-key order.
            let last = remaining[width - 1].prefix;
            let end = remaining.partition_point(|entry| entry.prefix <= last);
            if end == remaining.len() {
                break;
            }
            let (part, rest) = remaining.split_at_mut(end);
            remaining = rest;
            jobs.push(scope.spawn(move || sort_ties(part, cancellation)));
        }
        sort_ties(remaining, cancellation)?;
        for job in jobs {
            job.join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitioned_sort_preserves_case_language_source_order_and_long_ties() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = rules::RuleSet::from_ir_catalog(&ir);
        let mut host = engine::AnalysisHost::with_ir(rules, game::eu4::profile(), ir);
        host.open_document(
            engine::DocumentId::new("file:///project/localisation/test_l_english.yml"),
            1,
            "l_english:\nabcdefgh_2:0 \"a\"\nABCDEFGH_1:0 \"b\"\nabcdefgh_1:0 \"c\"\n\
             abcdefgh_2:0 \"dup\"\na:0 \"first\"\nz:0 \"last\"\nl_french:\nabcdefgh_1:0 \"fr\"\n"
                .into(),
            None,
        )
        .unwrap();
        let token = CancellationToken::new();
        let data = crate::search::editor_localisations(&host.snapshot(), &token).unwrap();
        assert_eq!(data.entries.len(), 7);
        let mut source = data
            .entries
            .iter()
            .rev()
            .cycle()
            .take(140_001)
            .cloned()
            .collect::<Vec<_>>();
        let mut expected = source.clone();
        expected.sort_by(|a, b| {
            (a.normalised_key(), a.language(), a.key()).cmp(&(
                b.normalised_key(),
                b.language(),
                b.key(),
            ))
        });
        for workers in [1, 2, 4] {
            let mut actual = source.clone();
            sort_entries(&mut actual, workers, &token).unwrap();
            assert!(
                actual
                    .iter()
                    .zip(&expected)
                    .all(|(a, b)| a.index == b.index)
            );
        }
        assert!(sort_entries(&mut source, 4, &CancellationToken::cancel_after(2)).is_err());
    }
}
