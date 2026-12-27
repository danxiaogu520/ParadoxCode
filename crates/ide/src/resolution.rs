use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use engine::{AnalysisSnapshot, Definition, DocumentId, DocumentSource, Reference, SourceFileId};
use hir::{HirFile, HirReference};
#[cfg(test)]
use std::cell::Cell;
use text::{LogicalPath, TextRange, TextSize};

use crate::semantic::*;
use crate::support::*;
use crate::types::*;

#[derive(Clone, Debug)]
pub(crate) struct DefinitionInfo {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) symbol: Symbol,
    pub(crate) document: Option<DocumentId>,
    pub(crate) file: Option<SourceFileId>,
}

#[derive(Clone, Debug)]
pub(crate) struct ReferenceInternal {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) range: TextRange,
    pub(crate) document: Option<DocumentId>,
    pub(crate) file: Option<SourceFileId>,
    pub(crate) path: Option<LogicalPath>,
}

impl ReferenceInternal {
    pub(crate) fn location(&self) -> Location {
        Location {
            document: self.document.clone(),
            file: self.file,
            path: self.path.clone(),
            range: self.range,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SemanticWorkspace {
    pub(crate) coverage: hir::analysis::AnalysisCoverage,
    pub(crate) blocked_edits: BTreeSet<(String, String)>,
    pub(crate) definitions: Vec<DefinitionInfo>,
    pub(crate) references: Vec<ReferenceInternal>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SemanticFile {
    pub(crate) coverage: hir::analysis::AnalysisCoverage,
    pub(crate) blocked_edits: BTreeSet<(String, String)>,
    pub(crate) definitions: Vec<DefinitionInfo>,
    pub(crate) references: Vec<ReferenceInternal>,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolutionDefinition {
    pub(crate) location: Location,
    pub(crate) selection_range: TextRange,
    pub(crate) priority: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct RenameTarget {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) cursor_range: TextRange,
    pub(crate) definition: ResolutionDefinition,
}

pub(crate) enum Resolution {
    Unique(ResolutionDefinition),
    Missing,
}

pub(crate) fn semantic_data(snapshot: &AnalysisSnapshot, input: &ParsedInput) -> SemanticFile {
    uncancelled(semantic_data_with_cancellation(
        snapshot,
        input,
        &CancellationToken::new(),
    ))
}

pub(crate) fn semantic_data_with_cancellation(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<SemanticFile, Cancelled> {
    shared_semantic_data(snapshot, input, cancellation).map(Arc::unwrap_or_clone)
}

fn shared_semantic_data(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Arc<SemanticFile>, Cancelled> {
    cancellation.checkpoint()?;
    // Overlay documents are re-extracted by every query (diagnostics, hover, completion,
    // navigation). The result only depends on the immutable snapshot, so cache it per
    // (revision, document) and share it across all worker threads observing that revision.
    let Some(document) = input.document.as_ref() else {
        return semantic_data_with_cancellation_uncached(snapshot, input, cancellation)
            .map(Arc::new);
    };
    let revision = snapshot.revision();
    let key = document.as_str();
    if let Some(cached) = snapshot.query_cache().get::<SemanticFile>(revision, key) {
        return Ok(cached);
    }
    let data = Arc::new(semantic_data_with_cancellation_uncached(
        snapshot,
        input,
        cancellation,
    )?);
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Documents,
        key.to_owned(),
        Arc::clone(&data),
    );
    Ok(data)
}

fn semantic_data_with_cancellation_uncached(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<SemanticFile, Cancelled> {
    let mut data = SemanticFile::default();
    let Some(hir) = input.hir.as_deref() else {
        collect_template_semantics(snapshot, input, &mut data, cancellation)?;
        return Ok(data);
    };

    data.coverage.merge(hir.analysis_coverage());
    for definition in hir.definitions() {
        cancellation.checkpoint()?;
        data.definitions.push(make_definition(
            input,
            &definition.kind,
            definition.name.clone(),
            definition.range,
            definition.selection_range,
        ));
    }
    for reference in hir.references() {
        cancellation.checkpoint()?;
        if reference.origin == hir::HirReferenceOrigin::OptionalLocalisation
            && !snapshot
                .ir()
                .type_by_name("localisation")
                .is_some_and(|ty| {
                    rules::ir::SymbolFacts::type_member(
                        &crate::ir_queries::SnapshotSymbolFacts { snapshot },
                        ty,
                        &reference.name,
                    )
                })
        {
            continue;
        }
        if !ir_reference_is_template(snapshot, hir, reference) {
            continue;
        }
        let kind = if input.format == parser::FileFormat::Localisation {
            crate::localisation_text::binding_kind(snapshot, &reference.kind, &reference.name)
        } else {
            &reference.kind
        };
        data.references.push(ReferenceInternal {
            kind: kind.to_owned(),
            name: reference.name.clone(),
            range: reference.range,
            document: input.document.clone(),
            file: input.file,
            path: input.path.clone(),
        });
    }
    collect_template_semantics(snapshot, input, &mut data, cancellation)?;
    Ok(data)
}

fn collect_template_semantics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    data: &mut SemanticFile,
    cancellation: &CancellationToken,
) -> Result<(), Cancelled> {
    if input.format != parser::FileFormat::Script {
        return Ok(());
    }

    crate::ir_template::for_each_consumption(
        snapshot,
        input,
        cancellation,
        &mut |source, invocation, body| {
            data.coverage.merge(&body.coverage);
            for call in &body.rendered.calls {
                let mapped = call.source.as_ref().and_then(|(parameter, range)| {
                    hir::template_instance::project_binding_range(
                        parameter,
                        *range,
                        source.syntax(),
                        crate::ir_template::call_arguments(source, invocation),
                    )
                });
                if let Some(range) = mapped {
                    data.references.push(ReferenceInternal {
                        kind: call.kind.clone(),
                        name: call.name.clone(),
                        range,
                        document: input.document.clone(),
                        file: input.file,
                        path: input.path.clone(),
                    });
                } else {
                    data.blocked_edits.insert((
                        call.kind.to_ascii_lowercase(),
                        call.name.to_ascii_lowercase(),
                    ));
                }
            }
            for definition in body.hir.definitions() {
                cancellation.checkpoint()?;
                if body
                    .rendered
                    .dependencies(definition.selection_range)
                    .is_empty()
                {
                    continue;
                }
                let Some(selection) = crate::ir_template::project_source_range(
                    body,
                    definition.selection_range,
                    source,
                    invocation,
                ) else {
                    data.blocked_edits.insert((
                        definition.kind.to_ascii_lowercase(),
                        definition.name.to_ascii_lowercase(),
                    ));
                    continue;
                };
                let range = crate::ir_template::project_source_range(
                    body,
                    definition.range,
                    source,
                    invocation,
                )
                .unwrap_or(selection);
                data.definitions.push(make_definition(
                    input,
                    &definition.kind,
                    definition.name.clone(),
                    range,
                    selection,
                ));
            }
            for reference in body.hir.references() {
                cancellation.checkpoint()?;
                if body.rendered.dependencies(reference.range).is_empty() {
                    continue;
                }
                let Some(range) = crate::ir_template::project_source_range(
                    body,
                    reference.range,
                    source,
                    invocation,
                ) else {
                    data.blocked_edits.insert((
                        reference.kind.to_ascii_lowercase(),
                        reference.name.to_ascii_lowercase(),
                    ));
                    continue;
                };
                data.references.push(ReferenceInternal {
                    kind: reference.kind.to_string(),
                    name: reference.name.clone(),
                    range,
                    document: input.document.clone(),
                    file: input.file,
                    path: input.path.clone(),
                });
            }
            Ok(())
        },
    )?;
    data.references.sort_by(|left, right| {
        (&left.kind, &left.name, left.range).cmp(&(&right.kind, &right.name, right.range))
    });
    data.references.dedup_by(|left, right| {
        left.kind == right.kind && left.name == right.name && left.range == right.range
    });
    data.definitions.sort_by(|left, right| {
        (&left.kind, &left.name, left.symbol.selection_range).cmp(&(
            &right.kind,
            &right.name,
            right.symbol.selection_range,
        ))
    });
    data.definitions.dedup_by(|left, right| {
        left.kind == right.kind
            && left.name == right.name
            && left.symbol.selection_range == right.symbol.selection_range
    });
    Ok(())
}

/// HIR records the declared key reference even when the invocation value is
/// malformed. Navigation must apply the same scalar form and required-argument
/// checks as diagnostics, using the actual compiled field rather than a legacy
/// type descriptor.
fn ir_reference_is_template(
    snapshot: &AnalysisSnapshot,
    hir: &HirFile,
    reference: &HirReference,
) -> bool {
    let ir = snapshot.ir();
    let Some(property) = hir.property_at_key_range(reference.range) else {
        return true;
    };
    let Some(fact) = hir.field_fact_at(property.key_range) else {
        return true;
    };
    let fields = fact
        .fields
        .iter()
        .filter(|id| {
            crate::ir_template::template_kind(ir, ir.field(**id).key)
                .is_some_and(|kind| kind.eq_ignore_ascii_case(&reference.kind))
        })
        .collect::<Vec<_>>();
    if fields.is_empty() || property.scalar.is_none() {
        return true;
    }
    let Some(summary) = dynamic_definition_summary(snapshot, &reference.kind, &reference.name)
    else {
        return false;
    };
    if summary.parameters.iter().any(|parameter| {
        crate::template_presence::parameter_effectively_required(snapshot, &summary, parameter)
    }) {
        return false;
    }
    let scalar = property.scalar.as_ref().unwrap();
    let state = crate::ir_template::invocation_state(hir, property);
    fields.into_iter().any(|id| match ir.field(*id).value {
        rules::ir::FieldValue::Scalar(matcher) => crate::ir_semantic::matcher_matches_with_state(
            snapshot,
            ir,
            matcher,
            &scalar.value,
            &crate::ir_semantic::WorkspaceFacts { snapshot },
            &state,
        ),
        _ => false,
    })
}

pub(crate) fn text_range_within(inner: TextRange, outer: TextRange) -> bool {
    outer.start() <= inner.start() && inner.end() <= outer.end()
}
pub(crate) fn make_definition(
    input: &ParsedInput,
    kind: &str,
    name: String,
    range: TextRange,
    selection_range: TextRange,
) -> DefinitionInfo {
    let location = Location {
        document: input.document.clone(),
        file: input.file,
        path: input.path.clone(),
        range,
    };
    DefinitionInfo {
        kind: kind.to_owned(),
        name: name.clone(),
        symbol: Symbol {
            name,
            kind: kind.to_owned(),
            range,
            selection_range,
            location,
        },
        document: input.document.clone(),
        file: input.file,
    }
}
pub(crate) fn all_semantics(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<SemanticWorkspace, Cancelled> {
    all_semantics_inner(snapshot, cancellation, &mut |_file, _state| true)
}

/// Collects quoted semantics only from files whose retained source text
/// mentions any of `names` (ASCII case-insensitively), plus every open
/// overlay document.
///
/// Reference and rename results can only mention files that contain the
/// symbol name literally — every semantic name is derived from source tokens —
/// so a substring test is a safe superset filter. It survives syntax-tree
/// eviction (the source text stays resident) and avoids reparsing files that
/// cannot contribute, keeping the query bounded on large mods.
pub(crate) fn all_semantics_for_symbol(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
    names: &[&str],
) -> Result<SemanticWorkspace, Cancelled> {
    #[cfg(test)]
    ALL_SEMANTICS_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
    let needles = names
        .iter()
        .map(|name| {
            // The source may spell a numeric suffix with extra leading zeroes.
            name.rsplit_once('.')
                .filter(|(prefix, suffix)| {
                    !prefix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                })
                .map_or(*name, |(prefix, _)| prefix)
                .to_ascii_lowercase()
        })
        .collect::<Vec<_>>();
    all_semantics_inner(snapshot, cancellation, &mut |_file, state| {
        if state.symbol_facts_dependency {
            return true;
        }
        let source = state.source().as_bytes();
        needles.iter().any(|needle| {
            source
                .windows(needle.len().max(1))
                .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
        })
    })
}

fn all_semantics_inner(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
    file_filter: &mut dyn FnMut(&engine::SourceFile, &engine::FileState) -> bool,
) -> Result<SemanticWorkspace, Cancelled> {
    #[cfg(test)]
    ALL_SEMANTICS_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
    let mut all = SemanticWorkspace::default();
    // Indexed definitions and references remain in `AnalysisSnapshot::index()` and are consulted
    // by targeted candidate/reference iterators below. Keeping them out of this temporary
    // semantic workspace avoids cloning every cached Vanilla symbol for each query.
    let overlay_files = snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
        .filter_map(|document| document.path())
        .filter_map(|path| snapshot.source_file_id_for_path(path))
        .collect::<BTreeSet<_>>();
    for file in snapshot.source_files().values() {
        cancellation.checkpoint()?;
        if overlay_files.contains(&file.id) {
            continue;
        }
        if snapshot
            .index()
            .shard(file.id)
            .is_some_and(|shard| !shard.reference_coverage_known)
        {
            all.coverage
                .limits
                .insert(hir::analysis::AnalysisLimit::DependentQuery);
        }
        let Some(state) = snapshot.file_state(file.id) else {
            continue;
        };
        if !file_filter(file, state) {
            continue;
        }
        let Some(input) = input_for_source_file(snapshot, file.id) else {
            continue;
        };
        let mut quoted = SemanticFile::default();
        collect_template_semantics(snapshot, &input, &mut quoted, cancellation)?;
        all.coverage.merge(&quoted.coverage);
        all.blocked_edits.extend(quoted.blocked_edits);
        all.definitions.extend(quoted.definitions);
        all.references.extend(quoted.references);
    }
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if document.source() != DocumentSource::Overlay {
            continue;
        }
        if let Some(input) = input_for_document(snapshot, document.id()) {
            let semantic = semantic_data_with_cancellation(snapshot, &input, cancellation)?;
            all.coverage.merge(&semantic.coverage);
            all.blocked_edits.extend(semantic.blocked_edits);
            all.definitions.extend(semantic.definitions);
            all.references.extend(semantic.references);
        }
    }
    Ok(all)
}

#[cfg(test)]
thread_local! {
    pub(crate) static ALL_SEMANTICS_CALLS: Cell<usize> = const { Cell::new(0) };
}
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

pub(crate) fn symbol_key(snapshot: &AnalysisSnapshot, kind: &str, name: &str) -> (String, String) {
    (
        kind.to_ascii_lowercase(),
        if case_sensitive(snapshot, kind) {
            name.to_owned()
        } else {
            name.to_ascii_lowercase()
        },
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
    let overlay_files = snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
        .filter_map(|document| document.path())
        .filter_map(|path| snapshot.source_file_id_for_path(path))
        .collect::<BTreeSet<_>>();
    let mut candidates = all
        .definitions
        .iter()
        .filter(|definition| {
            definition.kind == kind && same_symbol_name(snapshot, kind, &definition.name, name)
        })
        .filter(|definition| {
            snapshot.source_is_effective(definition.document.as_ref(), definition.file)
        })
        .filter(|definition| {
            definition
                .file
                .is_none_or(|file| !overlay_files.contains(&file) || definition.document.is_some())
        })
        .map(|definition| ResolutionDefinition {
            location: definition.symbol.location.clone(),
            selection_range: definition.symbol.selection_range,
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
fn generated_definitions(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Arc<Vec<DefinitionInfo>>, Cancelled> {
    let key = format!(
        "generated-definitions:{}",
        input.document.as_ref().expect("overlay input").as_str()
    );
    if let Some(definitions) = snapshot.query_cache().get(snapshot.revision(), &key) {
        return Ok(definitions);
    }
    let mut generated = SemanticFile::default();
    collect_template_semantics(snapshot, input, &mut generated, cancellation)?;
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
                location: definition.symbol.location.clone(),
                selection_range: definition.symbol.selection_range,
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

pub(crate) fn symbol_location_sort_key(location: &Location) -> (String, u32, u32) {
    (
        location
            .path
            .as_ref()
            .map_or_else(String::new, |path| path.as_str().to_owned()),
        location.range.start(),
        location.range.end(),
    )
}

/// Extracts the localisation language from a file's logical path. Both `localisation/l_english/...`
/// and `localisation/domination_l_english.yml` yield `english`; non-localisation files yield `None`.
pub(crate) fn localisation_language(path: Option<&LogicalPath>) -> Option<String> {
    let path = path?.as_str();
    for segment in path.split('/') {
        if let Some(language) = segment
            .strip_prefix("l_")
            .filter(|language| !language.is_empty())
        {
            let language = language
                .strip_suffix(".yml")
                .or_else(|| language.strip_suffix(".yaml"))
                .unwrap_or(language);
            return Some(language.to_owned());
        }
    }
    let file = path.rsplit('/').next()?;
    let after = file
        .rfind("_l_")
        .map(|index| &file[index + 3..])
        .unwrap_or_default();
    let language = after
        .strip_suffix(".yml")
        .or_else(|| after.strip_suffix(".yaml"))
        .unwrap_or(after);
    (!language.is_empty()).then(|| language.to_owned())
}

/// Prefer the configured language, then English for navigation. Use the
/// filename only when a header is unavailable, such as an offline cache
/// filtered to a different language. A sole declaration remains navigable.
pub(crate) fn prefer_localisation_language_for_snapshot(
    snapshot: &AnalysisSnapshot,
    mut candidates: Vec<ResolutionDefinition>,
) -> Vec<ResolutionDefinition> {
    if candidates.len() < 2 {
        return candidates;
    }
    let target = snapshot.localisation_preview_language();
    let ranks = candidates
        .iter()
        .map(|candidate| {
            let header = crate::localisation::localisation_header(snapshot, candidate);
            let language = header
                .clone()
                .or_else(|| localisation_language(candidate.location.path.as_ref()));
            match language.as_deref() {
                Some(lang) if vfs::preview_language_is_target(Some(lang), target) => {
                    u8::from(header.is_none())
                }
                Some(lang) if vfs::preview_language_is_target(Some(lang), "english") => {
                    2 + u8::from(header.is_none())
                }
                _ => 4,
            }
        })
        .collect::<Vec<_>>();
    let best = ranks.iter().min().copied();
    let mut ranks = ranks.into_iter();
    candidates.retain(|_| ranks.next() == best);
    order_localisation(snapshot, &mut candidates);
    candidates
}

/// Replacement files are a separate pass after the ordinary collection is built.
pub(crate) fn is_localisation_replace(path: Option<&LogicalPath>) -> bool {
    const PREFIX: &str = "localisation/replace/";
    path.and_then(|path| path.as_str().get(..PREFIX.len()))
        .is_some_and(|part| part.eq_ignore_ascii_case(PREFIX))
}

/// The ordinary lookup index sorts equal keys by value and lower_bound reads
/// the first. Replacement entries then update the value in load order. Put
/// the effective candidate last for navigation, search and previews alike.
pub(crate) fn order_localisation(
    snapshot: &AnalysisSnapshot,
    candidates: &mut [ResolutionDefinition],
) {
    if candidates.len() < 2 {
        return;
    }
    candidates.sort_by_key(|candidate| (candidate.priority, candidate.location.range));
    candidates.sort_by(|left, right| {
        vfs::ListingPath::new(left.location.path.as_ref())
            .cmp(&vfs::ListingPath::new(right.location.path.as_ref()))
    });
    // Stable sort retains the VFS listing order for replacement entries.
    candidates.sort_by_cached_key(|candidate| {
        let replace = is_localisation_replace(candidate.location.path.as_ref());
        let value = if replace {
            None
        } else {
            crate::localisation::localisation_order_value(snapshot, candidate)
                .map(std::cmp::Reverse)
        };
        (replace, value)
    });
}

pub(crate) fn effective_localisation_candidate(
    candidates: &[ResolutionDefinition],
) -> Option<&ResolutionDefinition> {
    candidates.last()
}

/// Resolves localisation keys to their effective displayed value — exactly one
/// value per key, in the workspace target language. The entry's language
/// header determines eligibility. Apply the same two loading passes as hover.
///
/// Used by the LSP mission preview to resolve mission titles (`{id}_title`).
/// The query probes active overlays and the exact index bucket for each key.
pub fn localisation_values_by_key<'a>(
    snapshot: &AnalysisSnapshot,
    keys: &'a [&'a str],
    cancellation: &CancellationToken,
) -> Result<HashMap<String, (Option<String>, String)>, Cancelled> {
    cancellation.checkpoint()?;
    let target = snapshot.localisation_preview_language();
    let mut resolved = HashMap::new();
    for &key in keys {
        cancellation.checkpoint()?;
        let mut candidates = sorted_symbol_candidates(snapshot, "localisation", key, cancellation)?;
        order_localisation(snapshot, &mut candidates);
        for definition in candidates.iter().rev() {
            cancellation.checkpoint()?;
            let Some((language, value)) =
                crate::localisation::localisation_preview(snapshot, definition)
            else {
                continue;
            };
            if !vfs::preview_language_is_target(language.as_deref(), target) {
                continue;
            }
            if !value.is_empty() {
                resolved.insert(key.to_owned(), (language, value));
            }
            break;
        }
    }
    Ok(resolved)
}

pub(crate) struct DirectResolutionContext<'snapshot> {
    pub(crate) snapshot: &'snapshot AnalysisSnapshot,
    pub(crate) overlay_files: BTreeSet<SourceFileId>,
    pub(crate) overlay_definitions: BTreeMap<(String, String), Vec<ResolutionDefinition>>,
}

impl<'snapshot> DirectResolutionContext<'snapshot> {
    pub(crate) fn new(snapshot: &'snapshot AnalysisSnapshot) -> Self {
        let mut context = Self {
            snapshot,
            overlay_files: BTreeSet::new(),
            overlay_definitions: BTreeMap::new(),
        };
        let suppressed = twin_suppressed_overlays(snapshot);
        for document in snapshot
            .documents()
            .values()
            .filter(|document| document.source() == DocumentSource::Overlay)
        {
            if let Some(path) = document.path()
                && let Some(file) = snapshot.source_file_id_for_path(path)
            {
                context.overlay_files.insert(file);
            }
            if suppressed.contains(document.id())
                || !snapshot.source_is_effective(Some(document.id()), None)
            {
                continue;
            }
            let Some(input) = input_for_document(snapshot, document.id()) else {
                continue;
            };
            let priority = declaration_priority(snapshot, input.file, input.document.as_ref());
            if let Some(hir) = input.hir.as_deref() {
                for def in hir.definitions() {
                    context
                        .overlay_definitions
                        .entry(symbol_key(snapshot, &def.kind, &def.name))
                        .or_default()
                        .push(ResolutionDefinition {
                            location: Location {
                                document: input.document.clone(),
                                file: input.file,
                                path: input.path.clone(),
                                range: def.range,
                            },
                            selection_range: def.selection_range,
                            priority,
                        });
                }
            }
            let generated = uncancelled(generated_definitions(
                snapshot,
                &input,
                &CancellationToken::new(),
            ));
            for definition in generated.iter() {
                context
                    .overlay_definitions
                    .entry(symbol_key(snapshot, &definition.kind, &definition.name))
                    .or_default()
                    .push(ResolutionDefinition {
                        location: definition.symbol.location.clone(),
                        selection_range: definition.symbol.selection_range,
                        priority,
                    });
            }
        }
        context
    }

    pub(crate) fn resolve(&self, kind: &str, name: &str) -> Resolution {
        let candidates = self.candidates(kind, name);
        if candidates.is_empty() {
            return Resolution::Missing;
        }
        match winning_definition(self.snapshot, kind, candidates) {
            Some(winner) => Resolution::Unique(winner),
            None => Resolution::Missing,
        }
    }

    /// Collects every candidate for one symbol, applying the localisation
    /// language preference.
    fn candidates(&self, kind: &str, name: &str) -> Vec<ResolutionDefinition> {
        let mut candidates = if self.overlay_definitions.is_empty() {
            Vec::new()
        } else {
            self.overlay_definitions
                .get(&symbol_key(self.snapshot, kind, name))
                .cloned()
                .unwrap_or_default()
        };
        candidates.extend(
            self.snapshot
                .index()
                .definitions(kind, name)
                .into_iter()
                .filter(|definition| {
                    !self.overlay_files.contains(&definition.file_id)
                        && same_symbol_name(self.snapshot, kind, &definition.name, name)
                        && self
                            .snapshot
                            .source_is_effective(None, Some(definition.file_id))
                })
                .map(|definition| index_definition(self.snapshot, definition)),
        );
        if kind.eq_ignore_ascii_case("localisation") {
            candidates = prefer_localisation_language_for_snapshot(self.snapshot, candidates);
        }
        candidates
    }

    /// Returns the load-ordered candidates whose priority can actually win.
    pub(crate) fn ordered_candidates(&self, kind: &str, name: &str) -> Vec<ResolutionDefinition> {
        ordered_declarations(
            self.candidates(kind, name),
            first_registration(self.snapshot, kind),
        )
    }
}

/// Overlay documents suppressed by a twin over the same backing path.
///
/// The extension's decoded view is a `pdcloc://` twin of the raw `file://`
/// document, and a tab takeover transiently opens both twins (a window reload
/// can even restore both persistently). Storage keeps every open document —
/// the client owns their lifetimes — but one file must contribute one
/// effective text: counting both twins makes every definition in the file
/// shadow itself. The winner is the decoded twin (the surface being edited);
/// same-scheme spelling twins fall back to id order for determinism. The
/// losers' disk shards stay hidden either way: `overlay_files` keys paths.
pub(crate) fn twin_suppressed_overlays(snapshot: &AnalysisSnapshot) -> BTreeSet<DocumentId> {
    snapshot.suppressed_overlay_documents()
}

/// Common declaration order for point resolution and batched search activity.
pub(crate) fn resolution_order(
    first: bool,
    priority: u64,
    path: Option<&LogicalPath>,
    range: TextRange,
    selection: TextRange,
) -> (u64, vfs::ListingPath<'_>, u32, u32, u32) {
    (
        if first { 0 } else { priority },
        vfs::ListingPath::new(path),
        range.start(),
        range.end(),
        selection.start(),
    )
}

pub(crate) fn winning_definition(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    candidates: Vec<ResolutionDefinition>,
) -> Option<ResolutionDefinition> {
    if kind.eq_ignore_ascii_case("localisation") {
        return candidates.into_iter().next_back();
    }
    let first = first_registration(snapshot, kind);
    let mut ordered = ordered_declarations(candidates, first);
    if first {
        ordered.into_iter().next()
    } else {
        ordered.pop()
    }
}

/// First registration sees the complete merged listing. Same-path replacements
/// have already been removed by the workspace source resolution.
pub(crate) fn ordered_declarations(
    mut candidates: Vec<ResolutionDefinition>,
    first: bool,
) -> Vec<ResolutionDefinition> {
    if !first && let Some(highest) = candidates.iter().map(|candidate| candidate.priority).max() {
        candidates.retain(|candidate| candidate.priority == highest);
    }
    candidates.sort_by(|left, right| {
        resolution_order(
            first,
            left.priority,
            left.location.path.as_ref(),
            left.location.range,
            left.selection_range,
        )
        .cmp(&resolution_order(
            first,
            right.priority,
            right.location.path.as_ref(),
            right.location.range,
            right.selection_range,
        ))
    });
    candidates
}

pub(crate) fn definition_priority(snapshot: &AnalysisSnapshot, definition: &DefinitionInfo) -> u64 {
    declaration_priority(snapshot, definition.file, definition.document.as_ref())
}

pub(crate) fn declaration_priority(
    snapshot: &AnalysisSnapshot,
    file: Option<SourceFileId>,
    document: Option<&DocumentId>,
) -> u64 {
    if let Some(file) = file {
        return definition_priority_for_file(snapshot, file);
    }
    document
        .and_then(|id| snapshot.document(id))
        .and_then(|document| document.path())
        .and_then(|path| {
            snapshot
                .source_roots()
                .iter()
                .filter(|root| path.starts_with(&root.path))
                .max_by_key(|root| root.path.as_os_str().len())
        })
        .map_or(20_000, vfs::root_priority)
}

pub(crate) fn index_definition(
    snapshot: &AnalysisSnapshot,
    definition: &Definition,
) -> ResolutionDefinition {
    let (path, document) = snapshot
        .source_files()
        .get(&definition.file_id)
        .map(|file| (Some(file.logical_path.clone()), None))
        .unwrap_or((None, None));
    ResolutionDefinition {
        location: Location {
            document,
            file: Some(definition.file_id),
            path,
            range: definition.range,
        },
        selection_range: indexed_definition_selection_range(definition),
        priority: definition_priority_for_file(snapshot, definition.file_id),
    }
}

/// Converts one persisted reference into an editor-neutral location, retaining the same dynamic
/// callability filters used when exhaustive semantic workspaces were built.
pub(crate) fn indexed_reference(
    snapshot: &AnalysisSnapshot,
    file_id: SourceFileId,
    reference: &Reference,
) -> Option<ReferenceInternal> {
    let path = snapshot
        .source_files()
        .get(&file_id)
        .map(|file| file.logical_path.clone());
    let kind = if &*reference.kind == "event_target"
        && path
            .as_ref()
            .and_then(|p| snapshot.rules().classify(p))
            .is_some_and(|file| file.parser == rules::ParserKind::Localisation)
    {
        crate::localisation_text::binding_kind(snapshot, &reference.kind, &reference.name)
    } else {
        &reference.kind
    };
    Some(ReferenceInternal {
        kind: kind.to_owned(),
        name: reference.name.to_string(),
        range: reference.range,
        document: None,
        file: Some(file_id),
        path,
    })
}

pub(crate) fn index_definition_info(
    snapshot: &AnalysisSnapshot,
    definition: &Definition,
) -> DefinitionInfo {
    let selection_range = indexed_definition_selection_range(definition);
    let path = snapshot
        .source_files()
        .get(&definition.file_id)
        .map(|file| file.logical_path.clone());
    let location = Location {
        document: None,
        file: Some(definition.file_id),
        path,
        range: definition.range,
    };
    DefinitionInfo {
        kind: definition.kind.to_string(),
        name: definition.name.to_string(),
        symbol: Symbol {
            name: definition.name.to_string(),
            kind: definition.kind.to_string(),
            range: definition.range,
            selection_range,
            location,
        },
        document: None,
        file: Some(definition.file_id),
    }
}

pub(crate) fn indexed_definition_selection_range(definition: &Definition) -> TextRange {
    definition.selection_range
}

pub(crate) fn definition_selection_location(definition: &ResolutionDefinition) -> Location {
    let mut location = definition.location.clone();
    location.range = definition.selection_range;
    location
}

pub(crate) fn definition_priority_for_file(snapshot: &AnalysisSnapshot, id: SourceFileId) -> u64 {
    let Some(file) = snapshot.source_files().get(&id) else {
        return 0;
    };
    let Some(root) = snapshot
        .source_roots()
        .iter()
        .find(|root| root.id == file.root_id)
    else {
        return 0;
    };
    vfs::root_priority(root)
}

pub(crate) fn symbol_at(
    all: &SemanticWorkspace,
    document: &DocumentId,
    position: TextSize,
) -> Option<(String, String)> {
    if let Some(reference) = all.references.iter().find(|reference| {
        reference.document.as_ref() == Some(document) && contains(reference.range, position)
    }) {
        return Some((reference.kind.clone(), reference.name.clone()));
    }
    all.definitions
        .iter()
        .find(|definition| {
            definition.document.as_ref() == Some(document)
                && contains(definition.symbol.selection_range, position)
        })
        .map(|definition| (definition.kind.clone(), definition.name.clone()))
}

pub(crate) fn local_parameter_target(
    input: &ParsedInput,
    position: TextSize,
) -> Option<(&hir::HirParameterDefinition, &hir::HirParameterReference)> {
    let hir = input.hir.as_deref()?;
    let reference = hir.parameter_reference_at(position)?;
    let definition = hir
        .parameter_definitions_for_owner(reference.owner_range)
        .find(|definition| definition.name == reference.name)?;
    Some((definition, reference))
}
