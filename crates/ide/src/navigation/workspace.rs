//! Rank borrowed names first, then resolve only as many winners as the client needs.
use super::*;
use memchr::memmem::Finder;
use std::borrow::Cow;
use std::ops::ControlFlow;

/// Returns active workspace symbols using deterministic prefix/fuzzy ranking.
#[must_use]
pub fn workspace_symbols(snapshot: &AnalysisSnapshot, query: &str) -> Vec<WorkspaceSymbol> {
    uncancelled(workspace_symbols_with_cancellation(
        snapshot,
        query,
        &CancellationToken::new(),
    ))
}

/// Returns workspace symbols with cooperative cancellation checkpoints.
pub fn workspace_symbols_with_cancellation(
    snapshot: &AnalysisSnapshot,
    query: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<WorkspaceSymbol>, Cancelled> {
    let mut symbols = Vec::new();
    visit_workspace_symbols(snapshot, query, cancellation, |symbol| {
        symbols.push(symbol);
        ControlFlow::Continue(())
    })?;
    Ok(symbols)
}

#[derive(Clone, Copy)]
enum Candidate<'a> {
    Semantic(&'a Symbol),
    Indexed(&'a engine::Definition),
}

impl<'a> Candidate<'a> {
    fn name(self) -> &'a str {
        match self {
            Self::Semantic(d) => &d.name,
            Self::Indexed(d) => &d.name,
        }
    }

    fn symbol(self, snapshot: &AnalysisSnapshot) -> Symbol {
        match self {
            Self::Semantic(d) => d.clone(),
            Self::Indexed(d) => index_definition_info(snapshot, d),
        }
    }
}

type SemanticGroups<'a> = std::collections::BTreeMap<(Cow<'a, str>, &'a str), Vec<&'a Symbol>>;

/// Each kind already has its names in sorted order. Merge the prefix ranges
/// lazily, including names supplied only by generated symbols or open files.
/// An empty query uses this same path and never builds the full result set.
fn prefix_names<'a>(
    snapshot: &'a AnalysisSnapshot,
    kinds: &[&'a str],
    semantic: &'a SemanticGroups<'_>,
    query: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    let mut heap = BinaryHeap::new();
    let mut ranges = Vec::new();
    for &kind in kinds {
        let mut range = snapshot
            .index()
            .definition_names_from(kind, query)
            .take_while(move |name| name.starts_with(query));
        if let Some(name) = range.next() {
            heap.push(Reverse((name, kind, Some(ranges.len()))));
            ranges.push(range);
        }
    }
    for (name, kind) in semantic.keys() {
        if name.starts_with(query) {
            heap.push(Reverse((name.as_ref(), *kind, None)));
        }
    }
    let mut previous = None;
    std::iter::from_fn(move || {
        loop {
            let Reverse((name, kind, source)) = heap.pop()?;
            if let Some(source) = source
                && let Some(next) = ranges[source].next()
            {
                heap.push(Reverse((next, kind, Some(source))));
            }
            if previous.replace((name, kind)) != Some((name, kind)) {
                return Some((name, kind));
            }
        }
    })
}

struct NameQuery<'a> {
    text: &'a str,
    ascii: bool,
    substring: Finder<'a>,
}

impl<'a> NameQuery<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            ascii: text.is_ascii(),
            substring: Finder::new(text),
        }
    }

    fn fuzzy_match(&self, name: &str) -> bool {
        if name.len() < self.text.len() {
            return false;
        }
        if !self.ascii {
            let mut chars = name.chars();
            return self
                .text
                .chars()
                .all(|wanted| chars.by_ref().any(|actual| actual == wanted));
        }
        // ASCII bytes cannot occur inside a multibyte UTF-8 character.
        // Leave enough bytes to match the rest of the query at each step.
        let mut remaining = name.as_bytes();
        for (i, wanted) in self.text.bytes().enumerate() {
            let starts = remaining.len() - (self.text.len() - i - 1);
            let Some(pos) = memchr::memchr(wanted, &remaining[..starts]) else {
                return false;
            };
            remaining = &remaining[pos + 1..];
        }
        true
    }

    /// A substring is also a subsequence. Only distinguish contiguous matches
    /// from fuzzy matches for the names that survive the first test.
    fn secondary_rank(&self, name: &str) -> Option<u8> {
        if name.starts_with(self.text) || !self.fuzzy_match(name) {
            None
        } else if self.substring.find(name.as_bytes()).is_some() {
            Some(10)
        } else {
            Some(30)
        }
    }
}

/// Visit active symbols in rank order. A client can stop after rendering a
/// full page, even if some winners have no renderable location.
pub fn visit_workspace_symbols(
    snapshot: &AnalysisSnapshot,
    query: &str,
    cancellation: &CancellationToken,
    visit: impl FnMut(WorkspaceSymbol) -> ControlFlow<()>,
) -> Result<(), Cancelled> {
    visit_workspace_symbols_by_kind(snapshot, query, cancellation, |_| true, visit)
}

/// Apply a kind filter before reading names or resolving winners. The script
/// search endpoint can thus skip localisation, including all of its translations.
pub fn visit_workspace_symbols_by_kind(
    snapshot: &AnalysisSnapshot,
    query: &str,
    cancellation: &CancellationToken,
    include: impl Fn(&str) -> bool,
    mut visit: impl FnMut(WorkspaceSymbol) -> ControlFlow<()>,
) -> Result<(), Cancelled> {
    let overlay_files = overlay_file_ids(snapshot);
    let disk = disk_template_definitions(snapshot, &overlay_files, cancellation)?;
    let mut open = Vec::new();
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if document.source() == DocumentSource::Overlay
            && let Some(input) = input_for_document(snapshot, document.id())
        {
            open.push(shared_symbol_data(snapshot, &input, cancellation)?);
        }
    }

    let query = query.trim().to_ascii_lowercase();
    let matcher = NameQuery::new(&query);
    let mut semantic = SemanticGroups::new();
    for d in disk
        .iter()
        .chain(open.iter().flat_map(|file| &file.definitions))
    {
        cancellation.checkpoint()?;
        if include(&d.kind) {
            let name = snapshot.index().definition_name_key(&d.name);
            if name.starts_with(&query) || matcher.fuzzy_match(&name) {
                semantic.entry((name, &d.kind)).or_default().push(d);
            }
        }
    }
    let kinds = snapshot
        .index()
        .definition_kinds()
        .filter(|kind| include(kind))
        .collect::<Vec<_>>();
    let mut visit_group = |name: &str, kind: &str| -> Result<ControlFlow<()>, Cancelled> {
        cancellation.checkpoint()?;
        let definitions = semantic
            .get(&(Cow::Borrowed(name), kind))
            .map_or(&[][..], Vec::as_slice);
        let mut last = None;
        let mut winner = None;
        // Keep the same order for case variants and ties: generated, open, indexed.
        for candidate in definitions.iter().copied().map(Candidate::Semantic).chain(
            snapshot
                .index()
                .definitions_with_state_iter(kind, name)
                .map(|(d, _)| Candidate::Indexed(d)),
        ) {
            cancellation.checkpoint()?;
            let name = candidate.name();
            if last.is_none_or(|previous| !same_symbol_name(snapshot, kind, previous, name)) {
                let candidates = candidates_from_definitions(
                    snapshot,
                    &overlay_files,
                    definitions.iter().copied(),
                    kind,
                    name,
                );
                winner = winning_definition(snapshot, kind, candidates);
                last = Some(name);
            }
            let Some(active) = &winner else { continue };
            let symbol = candidate.symbol(snapshot);
            if same_location(&active.location, &symbol.location) && visit(symbol).is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    };

    for (name, kind) in prefix_names(snapshot, &kinds, &semantic, &query) {
        if visit_group(name, kind)?.is_break() {
            return cancellation.checkpoint();
        }
    }
    if query.is_empty() {
        return cancellation.checkpoint();
    }

    let names = crate::name_search::SearchNames::for_snapshot(snapshot);
    let mut matches = Vec::new();
    for kind in kinds {
        for name in names.candidates(snapshot, kind, &query, cancellation) {
            let name = name?;
            cancellation.checkpoint()?;
            if let Some(rank) = matcher.secondary_rank(name) {
                matches.push((rank, name, kind));
            }
        }
    }
    for (name, kind) in semantic.keys() {
        cancellation.checkpoint()?;
        if let Some(rank) = matcher.secondary_rank(name) {
            matches.push((rank, name.as_ref(), *kind));
        }
    }
    matches.sort_unstable();
    matches.dedup();
    for (_, name, kind) in matches {
        if visit_group(name, kind)?.is_break() {
            break;
        }
    }
    cancellation.checkpoint()
}

#[cfg(test)]
mod tests {
    use super::NameQuery;

    #[test]
    fn symbol_subsequence_matches_utf8_characters() {
        for query in ["", "a", "aa", "ab", "中", "中a", "😀x", "a\0z", "あ", "é"] {
            let matcher = NameQuery::new(query);
            for name in [
                "", "a", "ab", "😀ab", "a中b", "aあa", "中a", "中😀x", "a\0z", "a\0az", "à©", "é",
                "ぃあ", "x😀x",
            ] {
                let mut chars = name.chars();
                let fuzzy = query.chars().all(|c| chars.by_ref().any(|v| v == c));
                let expected = if name.starts_with(query) {
                    None
                } else if name.contains(query) {
                    Some(10)
                } else if fuzzy {
                    Some(30)
                } else {
                    None
                };
                assert_eq!(matcher.fuzzy_match(name), fuzzy, "{name:?} / {query:?}");
                assert_eq!(
                    matcher.secondary_rank(name),
                    expected,
                    "{name:?} / {query:?}"
                );
            }
        }
    }
}
