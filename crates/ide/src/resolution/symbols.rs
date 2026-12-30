//! Rank symbol candidates across definitions, generated names and overlays.

use super::*;

pub(crate) fn same_symbol_name(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    left: &str,
    right: &str,
) -> bool {
    left == right || (left.eq_ignore_ascii_case(right) && !case_sensitive(snapshot, kind))
}

fn case_sensitive(snapshot: &AnalysisSnapshot, kind: &str) -> bool {
    let ir = snapshot.ir();
    ir.type_by_name(kind)
        .is_some_and(|id| ir.type_info(id).case_sensitive)
}

/// Exact lookups in a snapshot's overlay declarations. A namespace
/// determines case sensitivity once. Normalized names borrow their
/// original spelling on every read.
pub(crate) struct SymbolMap<T>(rustc_hash::FxHashMap<String, Namespace<T>>);

struct Namespace<T> {
    exact: bool,
    names: rustc_hash::FxHashMap<String, T>,
}

impl<T> Default for SymbolMap<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<T> SymbolMap<T> {
    pub(crate) fn entry(
        &mut self,
        snapshot: &AnalysisSnapshot,
        kind: &str,
        name: &str,
    ) -> std::collections::hash_map::Entry<'_, String, T> {
        let namespace = self
            .0
            .entry(kind.to_ascii_lowercase())
            .or_insert_with(|| Namespace {
                exact: case_sensitive(snapshot, kind),
                names: Default::default(),
            });
        namespace
            .names
            .entry(symbol_spelling(namespace.exact, name))
    }

    pub(crate) fn get(&self, kind: &str, name: &str) -> Option<&T> {
        fn lookup<'a, V>(
            map: &'a rustc_hash::FxHashMap<String, V>,
            key: &str,
            exact: bool,
        ) -> Option<&'a V> {
            if !exact && key.bytes().any(|byte| byte.is_ascii_uppercase()) {
                map.get(&key.to_ascii_lowercase())
            } else {
                map.get(key)
            }
        }
        let namespace = lookup(&self.0, kind, false)?;
        lookup(&namespace.names, name, namespace.exact)
    }
}

fn symbol_spelling(exact: bool, name: &str) -> String {
    if exact {
        name.to_owned()
    } else {
        name.to_ascii_lowercase()
    }
}

pub(crate) fn symbol_key(snapshot: &AnalysisSnapshot, kind: &str, name: &str) -> (String, String) {
    (
        kind.to_ascii_lowercase(),
        symbol_spelling(case_sensitive(snapshot, kind), name),
    )
}

pub(crate) fn first_registration(snapshot: &AnalysisSnapshot, kind: &str) -> bool {
    let ir = snapshot.ir();
    ir.type_by_name(kind)
        .is_some_and(|id| ir.type_info(id).resolution == rules::ir::TypeResolution::First)
}

pub(crate) fn resolve_symbol(
    snapshot: &AnalysisSnapshot,
    all: &SemanticWorkspace,
    kind: &str,
    name: &str,
) -> Resolution {
    let candidates = symbol_candidates(snapshot, all, kind, name);
    if candidates.is_empty() {
        return Resolution::Missing;
    }
    match winning_definition(snapshot, kind, candidates) {
        Some(winner) => Resolution::Unique(winner),
        None => Resolution::Missing,
    }
}

pub(crate) fn symbol_candidates(
    snapshot: &AnalysisSnapshot,
    all: &SemanticWorkspace,
    kind: &str,
    name: &str,
) -> Vec<ResolutionDefinition> {
    candidates_from_definitions(
        snapshot,
        &overlay_file_ids(snapshot),
        all.definitions(),
        kind,
        name,
    )
}

/// Ranked workspace queries pass just the matching group of declarations.
/// Single-symbol queries use the same visibility and priority rules.
pub(crate) fn candidates_from_definitions<'a>(
    snapshot: &AnalysisSnapshot,
    overlay_files: &BTreeSet<SourceFileId>,
    definitions: impl Iterator<Item = &'a Symbol>,
    kind: &str,
    name: &str,
) -> Vec<ResolutionDefinition> {
    let mut candidates = definitions
        .filter(|definition| {
            definition.kind == kind && same_symbol_name(snapshot, kind, &definition.name, name)
        })
        .filter(|definition| {
            snapshot.source_is_effective(
                definition.location.document.as_ref(),
                definition.location.file,
            )
        })
        .filter(|definition| {
            definition.location.file.is_none_or(|file| {
                !overlay_files.contains(&file) || definition.location.document.is_some()
            })
        })
        .map(|definition| ResolutionDefinition {
            location: definition.location.clone(),
            selection_range: definition.selection_range,
            priority: definition_priority(snapshot, definition),
        })
        .collect::<Vec<_>>();
    // Indexed definitions are the normal source of Vanilla/dependency candidates. Add them even
    // when an overlay supplied a same-named semantic definition: merge/unique policies need to
    // see every candidate, while overlay files hide their corresponding disk entries.
    for definition in snapshot.index().definitions(kind, name) {
        if !same_symbol_name(snapshot, kind, &definition.name, name) {
            continue;
        }
        if overlay_files.contains(&definition.file_id)
            || !snapshot.source_is_effective(None, Some(definition.file_id))
        {
            continue;
        }
        candidates.push(index_definition(snapshot, definition));
    }
    candidates.sort_by(|left, right| {
        right.priority.cmp(&left.priority).then_with(|| {
            symbol_location_sort_key(&left.location).cmp(&symbol_location_sort_key(&right.location))
        })
    });
    candidates.dedup_by(|left, right| {
        left.location == right.location && left.selection_range == right.selection_range
    });
    if kind.eq_ignore_ascii_case("localisation") {
        candidates = prefer_localisation_language_for_snapshot(snapshot, candidates);
    }
    candidates
}

pub(crate) fn symbol_candidates_for_hover(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<ResolutionDefinition>, Cancelled> {
    let candidates = sorted_symbol_candidates(snapshot, kind, name, cancellation)?;
    if kind.eq_ignore_ascii_case("localisation") {
        Ok(prefer_localisation_language_for_snapshot(
            snapshot, candidates,
        ))
    } else {
        Ok(candidates)
    }
}

// Template expansion can emit declarations in addition to direct HIR
// definitions. Share that work between diagnostics and repeated lookups.
pub(super) fn generated_definitions(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Arc<Vec<Symbol>>, Cancelled> {
    let key = format!(
        "generated-definitions:{}",
        input.document.as_ref().expect("overlay input").as_str()
    );
    if let Some(definitions) = snapshot.query_cache().get(snapshot.revision(), &key) {
        return Ok(definitions);
    }
    let mut generated = SemanticFile::default();
    collect_template_semantics(
        snapshot,
        input,
        &mut generated,
        cancellation,
        Projection::Definitions,
    )?;
    let definitions = Arc::new(generated.definitions);
    snapshot.query_cache().insert(
        snapshot.revision(),
        engine::CacheDomain::Documents,
        key,
        definitions.clone(),
    );
    Ok(definitions)
}

pub(crate) fn sorted_symbol_candidates(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<ResolutionDefinition>, Cancelled> {
    let overlay_files = overlay_file_ids(snapshot);
    let suppressed = snapshot.suppressed_overlay_documents();
    let mut candidates = Vec::new();
    for document in snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
    {
        cancellation.checkpoint()?;
        if suppressed.contains(document.id())
            || !snapshot.source_is_effective(Some(document.id()), None)
        {
            continue;
        }
        let Some(input) = input_for_document(snapshot, document.id()) else {
            continue;
        };
        // Only the matching declarations can affect this lookup. Expanding
        // every reference in every other open file is unnecessary, but
        // template invocations can contribute additional declarations.
        if let Some(hir) = input.hir.as_deref() {
            for def in hir.definitions() {
                cancellation.checkpoint()?;
                if def.kind.as_ref() == kind && same_symbol_name(snapshot, kind, &def.name, name) {
                    candidates.push(ResolutionDefinition {
                        location: Location {
                            document: input.document.clone(),
                            file: input.file,
                            path: input.path.clone(),
                            range: def.range,
                        },
                        selection_range: def.selection_range,
                        priority: declaration_priority(
                            snapshot,
                            input.file,
                            input.document.as_ref(),
                        ),
                    });
                }
            }
        }
        for definition in generated_definitions(snapshot, &input, cancellation)?.iter() {
            cancellation.checkpoint()?;
            if definition.kind != kind || !same_symbol_name(snapshot, kind, &definition.name, name)
            {
                continue;
            }
            let priority = definition_priority(snapshot, definition);
            candidates.push(ResolutionDefinition {
                location: definition.location.clone(),
                selection_range: definition.selection_range,
                priority,
            });
        }
    }
    for definition in snapshot.index().definitions(kind, name) {
        if !same_symbol_name(snapshot, kind, &definition.name, name) {
            continue;
        }
        cancellation.checkpoint()?;
        if overlay_files.contains(&definition.file_id)
            || !snapshot.source_is_effective(None, Some(definition.file_id))
        {
            continue;
        }
        candidates.push(index_definition(snapshot, definition));
    }
    candidates.sort_by(|left, right| {
        right.priority.cmp(&left.priority).then_with(|| {
            symbol_location_sort_key(&left.location).cmp(&symbol_location_sort_key(&right.location))
        })
    });
    candidates.dedup_by(|left, right| {
        left.location == right.location && left.selection_range == right.selection_range
    });
    Ok(candidates)
}

fn symbol_location_sort_key(location: &Location) -> (&str, u32, u32) {
    (
        location.path.as_ref().map_or("", |path| path.as_str()),
        location.range.start(),
        location.range.end(),
    )
}
