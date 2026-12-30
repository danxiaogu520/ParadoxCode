//! Narrow localisation spelling suggestions before computing exact edit distances.

use std::collections::BTreeMap;
use std::sync::Arc;

/// Keep the sorted completion labels shared. Each length group is scanned
/// sequentially without dereferencing a string until its character pairs match.
pub(crate) struct LocalisationKeyIndex {
    names: Arc<Vec<String>>,
    by_length: BTreeMap<usize, Vec<Candidate>>,
}

struct Candidate {
    index: usize,
    pairs: u64,
}

/// Include the two word boundaries. A substitution changes at most two
/// adjacent pairs. Deleting a character removes two pairs and adds one,
/// while inserting one removes one pair and adds two. Folding pairs into
/// 64 bits can only decrease the count of distinct mismatching pairs.
fn signature(name: &str) -> (usize, u64) {
    let mut length = 0;
    let mut pairs = 0;
    let mut left = 0;
    for ch in name.chars() {
        let right = ch.to_ascii_lowercase() as u32;
        pairs |= 1u64 << ((left * 19 + right) & 63);
        left = right;
        length += 1;
    }
    (length, pairs | (1u64 << ((left * 19) & 63)))
}

impl LocalisationKeyIndex {
    pub(super) fn from_sorted(names: Arc<Vec<String>>) -> Self {
        let mut by_length = BTreeMap::<_, Vec<_>>::new();
        for (index, name) in names.iter().enumerate() {
            // One canonical spelling per folded key. The completion list
            // already breaks ties by raw spelling for case-sensitive kinds.
            if index > 0 && names[index - 1].eq_ignore_ascii_case(name) {
                continue;
            }
            let (length, pairs) = signature(name);
            by_length
                .entry(length)
                .or_default()
                .push(Candidate { index, pairs });
        }
        Self { names, by_length }
    }

    /// Every label within the distance bound passes this filter. The caller
    /// computes the exact minimum and rejects ties among the survivors.
    pub(crate) fn candidates(&self, name: &str, max: usize) -> impl Iterator<Item = &str> {
        let (length, query) = signature(name);
        let span = length.saturating_sub(max)..=length.saturating_add(max);
        self.by_length.range(span).flat_map(move |(&other, group)| {
            // A longer label requires at least this many insertions, each
            // removing one fewer pair than a substitution. Symmetric for
            // deletions when the label is shorter.
            let removed = max
                .saturating_mul(2)
                .saturating_sub(other.saturating_sub(length));
            let added = max
                .saturating_mul(2)
                .saturating_sub(length.saturating_sub(other));
            group
                .iter()
                .filter(move |candidate| {
                    (query & !candidate.pairs).count_ones() as usize <= removed
                        && (candidate.pairs & !query).count_ones() as usize <= added
                })
                .map(move |candidate| self.names[candidate.index].as_str())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::LocalisationKeyIndex;
    use std::sync::Arc;

    #[test]
    fn localisation_length_candidates_preserve_unique_suggestions() {
        let names = [
            "Name",
            "name",
            "country_flag",
            "count",
            "cat",
            "bat",
            "éab",
            "Éab",
            "国ab",
            "é",
            "a_much_longer_key",
        ]
        .map(str::to_owned);
        let mut sorted = names.clone();
        sorted.sort_by(|a, b| crate::support::ascii_case_cmp(a, b).then_with(|| a.cmp(b)));
        let index = LocalisationKeyIndex::from_sorted(Arc::new(sorted.to_vec()));
        let mut all = sorted.to_vec();
        all.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        for query in [
            "NAME",
            "naem",
            "cont",
            "rat",
            "éab",
            "国ab",
            "Éabc",
            "country_falg",
            "missing",
        ] {
            assert_eq!(
                crate::suggest::best_suggestion(query, index.candidates(query, 2)),
                crate::suggest::best_suggestion(query, all.iter().map(String::as_str)),
                "{query}"
            );
            assert!(
                index.candidates(query, 2).all(|name| name
                    .chars()
                    .count()
                    .abs_diff(query.chars().count())
                    <= 2)
            );
        }
    }

    #[test]
    fn pair_filter_never_discards_close_keys_or_breaks_ties() {
        let alphabet = ['a', 'A', 'b', 'x', '0', '_', 'é', 'É', '中', '🙂', '\0'];
        let mut state = 77_u32;
        let mut draw = |upper: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state as usize % upper
        };
        for key in [
            "",
            "a",
            "Ab",
            "country_FLAG",
            "q_1中🙂é",
            "a_b_b_a",
            "before_and_after",
        ] {
            let index = LocalisationKeyIndex::from_sorted(Arc::new(vec![key.to_owned()]));
            for edits in 0..=2 {
                for _ in 0..512 {
                    let mut chars = key.to_ascii_lowercase().chars().collect::<Vec<_>>();
                    for _ in 0..edits {
                        let pos = draw(chars.len() + 1);
                        let ch = alphabet[draw(alphabet.len())];
                        match draw(3) {
                            0 if pos < chars.len() => {
                                chars.remove(pos);
                            }
                            1 if pos < chars.len() => chars[pos] = ch,
                            _ => chars.insert(pos, ch),
                        }
                    }
                    let query = chars.into_iter().collect::<String>();
                    assert_eq!(
                        index.candidates(&query, edits).next(),
                        Some(key),
                        "{query:?} -> {key:?}"
                    );
                }
            }
        }
        let index = LocalisationKeyIndex::from_sorted(Arc::new(vec!["bat".into(), "cat".into()]));
        assert_eq!(
            crate::suggest::best_suggestion("rat", index.candidates("rat", 2)),
            None
        );
    }
}
