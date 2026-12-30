//! Search indexed definitions and rank name matches.

mod groups;
pub use groups::{EditorDefinitionGroup, EditorDefinitionGroups, EditorVersionIndex};

use crate::resolution::twin_suppressed_overlays;
use crate::support::input_for_document;
use crate::{CancellationToken, Cancelled, Location};
use engine::{AnalysisSnapshot, DocumentSource, SourceRootId};
use std::collections::BTreeSet;
use std::sync::Arc;

/// A retained definition version, including definitions hidden by another source.
#[derive(Clone, Debug)]
pub struct EditorDefinition {
    pub name: String,
    pub kind: String,
    pub location: Location,
    pub root: Option<SourceRootId>,
    pub version: Option<i64>,
    pub active: bool,
}

/// Lightweight entry for name search. Declarations from the same disk
/// file share the path and source identity until a result becomes visible.
#[derive(Clone, Debug)]
pub struct EditorDefinitionVersion {
    pub name: Arc<str>,
    pub kind: Arc<str>,
    pub root: Option<SourceRootId>,
    pub active: bool,
    source: Arc<DefinitionSource>,
    definition_range: text::TextRange,
    selection: text::TextRange,
}

#[derive(Debug)]
struct DefinitionSource {
    document: Option<engine::DocumentId>,
    file: Option<engine::SourceFileId>,
    path: Option<text::LogicalPath>,
    version: Option<i64>,
    effective: bool,
    priority: u64,
}

impl EditorDefinitionVersion {
    #[must_use]
    pub fn path(&self) -> Option<&text::LogicalPath> {
        self.source.path.as_ref()
    }

    #[must_use]
    pub fn selection(&self) -> text::TextRange {
        self.selection
    }

    #[must_use]
    pub fn materialize(&self) -> EditorDefinition {
        EditorDefinition {
            name: self.name.to_string(),
            kind: self.kind.to_string(),
            root: self.root,
            version: self.source.version,
            active: self.active,
            location: Location {
                file: self.source.file,
                document: self.source.document.clone(),
                path: self.source.path.clone(),
                range: self.selection,
            },
        }
    }
}

/// Enumerate all versions before matching or applying source filters.
pub fn editor_definitions(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<Arc<Vec<EditorDefinition>>, Cancelled> {
    cancellation.checkpoint()?;
    let key = "editor-definitions";
    if let Some(data) = snapshot.query_cache().get(snapshot.revision(), key) {
        return Ok(data);
    }
    let catalog = EditorDefinitionGroups::for_snapshot(snapshot, cancellation)?;
    let entries = catalog.versions();
    let mut result = Vec::with_capacity(entries.len());
    for entry in entries.iter() {
        cancellation.checkpoint()?;
        result.push(entry.materialize());
    }
    let result = Arc::new(result);
    snapshot.query_cache().insert(
        snapshot.revision(),
        engine::CacheDomain::Documents,
        key.to_owned(),
        Arc::clone(&result),
    );
    Ok(result)
}

fn collect_versions(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<Vec<EditorDefinitionVersion>, Cancelled> {
    use crate::resolution::{definition_priority, shared_symbol_data};
    let hidden = crate::support::overlay_file_ids(snapshot);
    let suppressed = twin_suppressed_overlays(snapshot);
    let mut result = Vec::new();
    let mut files = rustc_hash::FxHashMap::default();
    // The index is already grouped by exact kind. Skip the localisation
    // buckets before following any pointers into their source shards.
    let index = snapshot.index();
    let definitions = index
        .definition_kinds()
        .filter(|kind| !kind.eq_ignore_ascii_case("localisation"))
        .flat_map(|kind| index.definitions_for_kind(kind));
    for definition in definitions {
        cancellation.checkpoint()?;
        if hidden.contains(&definition.file_id) {
            continue;
        }
        let (root, source) = files.entry(definition.file_id).or_insert_with(|| {
            let file = snapshot.source_files().get(&definition.file_id);
            let root = file.map(|file| file.root_id);
            let source = Arc::new(DefinitionSource {
                document: None,
                file: Some(definition.file_id),
                path: file.map(|file| file.logical_path.clone()),
                version: None,
                effective: snapshot.source_is_effective(None, Some(definition.file_id)),
                priority: crate::resolution::definition_priority_for_file(
                    snapshot,
                    definition.file_id,
                ),
            });
            (root, source)
        });
        result.push(EditorDefinitionVersion {
            name: Arc::clone(&definition.name),
            kind: Arc::clone(&definition.kind),
            source: Arc::clone(source),
            selection: definition.selection_range,
            root: *root,
            active: false,
            definition_range: definition.range,
        });
    }
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if document.source() != DocumentSource::Overlay || suppressed.contains(document.id()) {
            continue;
        }
        let Some(input) = input_for_document(snapshot, document.id()) else {
            continue;
        };
        let symbols = shared_symbol_data(snapshot, &input, cancellation)?;
        for definition in &symbols.definitions {
            if definition.kind.eq_ignore_ascii_case("localisation") {
                continue;
            }
            let root = definition
                .location
                .file
                .and_then(|id| snapshot.source_files().get(&id).map(|file| file.root_id))
                .or_else(|| {
                    document.path().and_then(|path| {
                        snapshot
                            .source_roots()
                            .iter()
                            .filter(|root| path.starts_with(&root.path))
                            .max_by_key(|root| root.path.as_os_str().len())
                            .map(|root| root.id)
                    })
                });
            let location = &definition.location;
            result.push(EditorDefinitionVersion {
                name: Arc::from(definition.name.as_str()),
                kind: Arc::from(definition.kind.as_str()),
                root,
                active: false,
                definition_range: location.range,
                selection: definition.selection_range,
                source: Arc::new(DefinitionSource {
                    document: location.document.clone(),
                    file: location.file,
                    path: location.path.clone(),
                    version: document.version(),
                    effective: snapshot
                        .source_is_effective(location.document.as_ref(), location.file),
                    priority: definition_priority(snapshot, definition),
                }),
            });
        }
    }
    Ok(result)
}

/// Metadata uses index type buckets and authoritative overlays, without enumerating search results.
pub fn editor_definition_kinds(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<Vec<String>, Cancelled> {
    let mut kinds = snapshot
        .index()
        .definition_kinds()
        .filter(|kind| !kind.eq_ignore_ascii_case("localisation"))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let suppressed = snapshot.suppressed_overlay_documents();
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if document.source() != DocumentSource::Overlay || suppressed.contains(document.id()) {
            continue;
        }
        let Some(input) = input_for_document(snapshot, document.id()) else {
            continue;
        };
        let symbols = crate::resolution::shared_symbol_data(snapshot, &input, cancellation)?;
        for definition in &symbols.definitions {
            if !definition.kind.eq_ignore_ascii_case("localisation")
                && !kinds.contains(&definition.kind)
            {
                kinds.insert(definition.kind.clone());
            }
        }
    }
    Ok(kinds.into_iter().collect())
}

/// ASCII case-insensitive name matcher compiled once per definition request.
/// Non-ASCII characters must still match as full Unicode scalars.
pub struct EditorNameQuery {
    folded: String,
    ascii: bool,
}

impl EditorNameQuery {
    #[must_use]
    pub fn new(query: &str) -> Self {
        Self {
            folded: query.to_ascii_lowercase(),
            ascii: query.is_ascii(),
        }
    }

    /// Rank exact, prefix, substring and subsequence matches, in that order.
    #[must_use]
    pub fn score(&self, name: &str) -> Option<u8> {
        let query = self.folded.as_str();
        if query.is_empty() || query.len() > name.len() {
            return None;
        }
        let bytes = name.as_bytes();
        let needle = query.as_bytes();
        let first = needle[0];
        let starts = &bytes[..=bytes.len() - needle.len()];
        let mut positions = memchr::memchr2_iter(first, first.to_ascii_uppercase(), starts);
        let start = positions.next()?;
        if bytes[start..start + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(if start == 0 {
                u8::from(name.len() != query.len())
            } else {
                2
            });
        }
        if positions.any(|at| bytes[at..at + needle.len()].eq_ignore_ascii_case(needle)) {
            return Some(2);
        }
        if self.ascii {
            let mut remaining = &needle[1..];
            for byte in &bytes[start + 1..] {
                if remaining.first() == Some(&byte.to_ascii_lowercase()) {
                    remaining = &remaining[1..];
                    if remaining.is_empty() {
                        return Some(3);
                    }
                }
            }
        } else {
            let mut chars = name[start..].chars();
            if query
                .chars()
                .all(|c| chars.any(|v| v.to_ascii_lowercase() == c))
            {
                return Some(3);
            }
        }
        None
    }
}

/// Name matching follows the definition browser's exact/prefix/substring/subsequence order.
#[must_use]
pub fn editor_name_score(name: &str, query: &str) -> Option<u8> {
    EditorNameQuery::new(query).score(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(name: &str, query: &str) -> Option<u8> {
        let name = name.to_ascii_lowercase();
        let query = query.to_ascii_lowercase();
        if query.is_empty() {
            return None;
        }
        if name == query {
            return Some(0);
        }
        if name.starts_with(&query) {
            return Some(1);
        }
        if name.contains(&query) {
            return Some(2);
        }
        let mut chars = name.chars();
        query.chars().all(|q| chars.any(|c| c == q)).then_some(3)
    }

    #[test]
    fn name_ranking_uses_scalar_subsequences_and_ascii_folding_only() {
        let names = [
            "",
            "a",
            "aBc",
            "aabbc",
            "aBCaBc",
            "aaABC",
            "École",
            "eÉé",
            "开局效果",
            "前😀 A😀b",
            "ﬁre",
            "Ab\0C",
            "îπ",
            "Ïøı",
            "🙂😃",
        ];
        for name in names {
            for query in names.into_iter().chain([
                "abc", "aab", "bC", "AB", "é", "éC", "开效", "😀b", "😀😀", "😀A", "a😀", "😀",
                "🙃", "\0",
            ]) {
                assert_eq!(
                    editor_name_score(name, query),
                    reference(name, query),
                    "{name:?} {query:?}"
                );
            }
        }
    }
}
