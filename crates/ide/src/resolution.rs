mod localisation;
mod projections;
pub(crate) use projections::disk_template_definitions;
mod symbols;

pub use localisation::localisation_values_by_key;
pub(crate) use localisation::{
    effective_localisation_candidate, is_localisation_replace, localisation_language,
    order_localisation, prefer_localisation_language_for_snapshot,
};
use symbols::generated_definitions;
pub(crate) use symbols::{
    SymbolMap, candidates_from_definitions, first_registration, resolve_symbol, same_symbol_name,
    sorted_symbol_candidates, symbol_candidates, symbol_candidates_for_hover, symbol_key,
};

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

/// Retain the revision's immutable projections in traversal order. A lookup in
/// one file should not duplicate the definitions and references of every open
/// buffer. The first projection can also be the aggregate of disk templates.
pub(crate) struct SemanticWorkspace {
    files: Vec<Arc<SemanticFile>>,
}

impl SemanticWorkspace {
    pub(crate) fn new(first: Arc<SemanticFile>) -> Self {
        Self { files: vec![first] }
    }

    pub(crate) fn push(&mut self, file: Arc<SemanticFile>) {
        self.files.push(file);
    }

    pub(crate) fn definitions(&self) -> impl Iterator<Item = &Symbol> {
        self.files.iter().flat_map(|file| &file.definitions)
    }

    pub(crate) fn references(&self) -> impl Iterator<Item = &ReferenceInternal> {
        self.files.iter().flat_map(|file| &file.references)
    }

    pub(crate) fn permits_rename(&self, kind: &str, name: &str) -> bool {
        let key = (kind.to_ascii_lowercase(), name.to_ascii_lowercase());
        self.files
            .iter()
            .all(|file| file.coverage.is_known() && !file.blocked_edits.contains(&key))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SemanticFile {
    pub(crate) coverage: hir::analysis::AnalysisCoverage,
    pub(crate) blocked_edits: BTreeSet<(String, String)>,
    pub(crate) definitions: Vec<Symbol>,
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

#[cfg(test)]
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

pub(crate) fn shared_semantic_data(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Arc<SemanticFile>, Cancelled> {
    shared_projection(snapshot, input, cancellation, Projection::Full)
}

/// A symbol list needs projected declarations but never consumes the
/// potentially much larger navigation reference list.
pub(crate) fn shared_symbol_data(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Arc<SemanticFile>, Cancelled> {
    shared_projection(snapshot, input, cancellation, Projection::Definitions)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Projection {
    Full,
    Definitions,
}

fn shared_projection(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
    projection: Projection,
) -> Result<Arc<SemanticFile>, Cancelled> {
    cancellation.checkpoint()?;
    // Overlay documents are re-extracted by every query (diagnostics, hover, completion,
    // navigation). The result only depends on the immutable snapshot, so cache it per
    // (revision, document) and share it across all worker threads observing that revision.
    let Some(document) = input.document.as_ref() else {
        return semantic_data_with_cancellation_uncached(snapshot, input, cancellation, projection)
            .map(Arc::new);
    };
    let revision = snapshot.revision();
    let key = document.as_str();
    if let Some(cached) = probe_query_cache(snapshot, revision, &["semantic-file:", key]) {
        return Ok(cached);
    }
    // Never let a partial result satisfy a references or rename request.
    let key = if projection == Projection::Definitions {
        if let Some(cached) = probe_query_cache(snapshot, revision, &["symbol-list:", key]) {
            return Ok(cached);
        }
        format!("symbol-list:{key}")
    } else {
        format!("semantic-file:{key}")
    };
    let data = Arc::new(semantic_data_with_cancellation_uncached(
        snapshot,
        input,
        cancellation,
        projection,
    )?);
    if projection == Projection::Definitions && !cacheable_definitions(&data.definitions) {
        return Ok(data);
    }
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Documents,
        key,
        Arc::clone(&data),
    );
    Ok(data)
}

fn semantic_data_with_cancellation_uncached(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
    projection: Projection,
) -> Result<SemanticFile, Cancelled> {
    let mut data = SemanticFile::default();
    let Some(hir) = input.hir.as_deref() else {
        collect_template_semantics(snapshot, input, &mut data, cancellation, projection)?;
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
    if projection == Projection::Full {
        for reference in hir.references() {
            cancellation.checkpoint()?;
            if reference.origin == hir::HirReferenceOrigin::OptionalLocalisation
                && !snapshot
                    .ir()
                    .type_by_name("localisation")
                    .is_some_and(|ty| {
                        rules::ir::SymbolFacts::type_member(
                            &crate::ir::queries::SnapshotSymbolFacts { snapshot },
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
                crate::localisation::content::binding_kind(
                    snapshot,
                    &reference.kind,
                    &reference.name,
                )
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
    }
    collect_template_semantics(snapshot, input, &mut data, cancellation, projection)?;
    Ok(data)
}

fn collect_template_semantics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    data: &mut SemanticFile,
    cancellation: &CancellationToken,
    projection: Projection,
) -> Result<(), Cancelled> {
    if input.format != parser::FileFormat::Script {
        return Ok(());
    }

    append_template_semantics(snapshot, input, data, cancellation, projection)?;
    data.references.sort_by(|left, right| {
        (&left.kind, &left.name, left.range).cmp(&(&right.kind, &right.name, right.range))
    });
    data.references.dedup_by(|left, right| {
        left.kind == right.kind && left.name == right.name && left.range == right.range
    });
    sort_definitions(&mut data.definitions);
    Ok(())
}

fn sort_definitions(definitions: &mut Vec<Symbol>) {
    definitions.sort_by(|left, right| {
        (&left.kind, &left.name, left.selection_range).cmp(&(
            &right.kind,
            &right.name,
            right.selection_range,
        ))
    });
    definitions.dedup_by(|left, right| {
        left.kind == right.kind
            && left.name == right.name
            && left.selection_range == right.selection_range
    });
}

/// Append generated occurrences in traversal order. Callers normalize once
/// for a single document or in batches for a workspace search.
fn append_template_semantics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    data: &mut SemanticFile,
    cancellation: &CancellationToken,
    projection: Projection,
) -> Result<(), Cancelled> {
    crate::ir::template::for_each_consumption(
        snapshot,
        input,
        None,
        cancellation,
        &mut |source, invocation, body| {
            data.coverage.merge(&body.coverage);
            if projection == Projection::Full {
                for call in &body.rendered.calls {
                    let mapped = call.source.as_ref().and_then(|(parameter, range)| {
                        hir::template_instance::project_binding_range(
                            parameter,
                            *range,
                            source.syntax(),
                            crate::ir::template::call_arguments(source, invocation),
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
            }
            for definition in body.hir.definitions() {
                cancellation.checkpoint()?;
                if !body.rendered.has_dependencies(definition.selection_range) {
                    continue;
                }
                let Some(selection) = crate::ir::template::project_source_range(
                    body,
                    definition.selection_range,
                    source,
                    invocation,
                ) else {
                    if projection == Projection::Full {
                        data.blocked_edits.insert((
                            definition.kind.to_ascii_lowercase(),
                            definition.name.to_ascii_lowercase(),
                        ));
                    }
                    continue;
                };
                let range = crate::ir::template::project_source_range(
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
            if projection == Projection::Definitions {
                return Ok(());
            }
            for reference in body.hir.references() {
                cancellation.checkpoint()?;
                if !body.rendered.has_dependencies(reference.range) {
                    continue;
                }
                let Some(range) = crate::ir::template::project_source_range(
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
    )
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
            crate::ir::template::template_kind(ir, ir.field(**id).key)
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
        crate::template::presence::parameter_effectively_required(snapshot, &summary, parameter)
    }) {
        return false;
    }
    let scalar = property.scalar.as_ref().unwrap();
    let state = crate::ir::template::invocation_state(hir, property);
    fields.into_iter().any(|id| match ir.field(*id).value {
        rules::ir::FieldValue::Scalar(matcher) => crate::ir::semantic::matcher_matches_with_state(
            snapshot,
            ir,
            matcher,
            &scalar.value,
            &crate::ir::semantic::WorkspaceFacts { snapshot },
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
) -> Symbol {
    let location = Location {
        document: input.document.clone(),
        file: input.file,
        path: input.path.clone(),
        range,
    };
    Symbol {
        name,
        kind: kind.to_owned(),
        range,
        selection_range,
        location,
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
    let disk = disk_template_semantics(
        snapshot,
        &overlay_file_ids(snapshot),
        cancellation,
        file_filter,
    )?;
    let mut all = SemanticWorkspace::new(Arc::new(disk));
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if document.source() != DocumentSource::Overlay {
            continue;
        }
        if let Some(input) = input_for_document(snapshot, document.id()) {
            all.push(shared_semantic_data(snapshot, &input, cancellation)?);
        }
    }
    Ok(all)
}

fn disk_template_semantics(
    snapshot: &AnalysisSnapshot,
    overlay_files: &BTreeSet<SourceFileId>,
    cancellation: &CancellationToken,
    file_filter: &mut dyn FnMut(&engine::SourceFile, &engine::FileState) -> bool,
) -> Result<SemanticFile, Cancelled> {
    let mut all = SemanticFile::default();
    // Indexed definitions and references remain in `AnalysisSnapshot::index()` and are consulted
    // by targeted candidate/reference iterators below. Keeping them out of this temporary
    // semantic workspace avoids cloning every cached Vanilla symbol for each query.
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
        collect_template_semantics(
            snapshot,
            &input,
            &mut quoted,
            cancellation,
            Projection::Full,
        )?;
        all.coverage.merge(&quoted.coverage);
        all.blocked_edits.extend(quoted.blocked_edits);
        all.definitions.extend(quoted.definitions);
        all.references.extend(quoted.references);
    }
    Ok(all)
}

fn cacheable_definitions(definitions: &Vec<Symbol>) -> bool {
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    let mut bytes = definitions.capacity() * std::mem::size_of::<Symbol>();
    for d in definitions {
        bytes += d.kind.capacity()
            + d.name.capacity()
            + d.location
                .path
                .as_ref()
                .map_or(0, |path| path.as_str().len())
            + d.location
                .document
                .as_ref()
                .map_or(0, |id| id.as_str().len());
        if bytes > MAX_BYTES {
            return false;
        }
    }
    true
}

#[cfg(test)]
thread_local! {
    pub(crate) static ALL_SEMANTICS_CALLS: Cell<usize> = const { Cell::new(0) };
}

pub(crate) struct DirectResolutionContext<'snapshot> {
    snapshot: &'snapshot AnalysisSnapshot,
    overlays: Arc<ResolutionOverlays>,
}

#[derive(Default)]
struct ResolutionOverlays {
    files: BTreeSet<SourceFileId>,
    definitions: SymbolMap<Vec<ResolutionDefinition>>,
}

impl<'snapshot> DirectResolutionContext<'snapshot> {
    pub(crate) fn new(snapshot: &'snapshot AnalysisSnapshot) -> Self {
        // Every file in a validation pass sees the same live declarations. Keep
        // only the derived data here so the cache never owns its own snapshot.
        const KEY: &str = "direct-resolution-overlays";
        let revision = snapshot.revision();
        let overlays = snapshot
            .query_cache()
            .get(revision, KEY)
            .unwrap_or_else(|| {
                let overlays = Arc::new(Self::collect_overlays(snapshot));
                snapshot.query_cache().insert(
                    revision,
                    engine::CacheDomain::Documents,
                    KEY.to_owned(),
                    Arc::clone(&overlays),
                );
                overlays
            });
        Self { snapshot, overlays }
    }

    fn collect_overlays(snapshot: &AnalysisSnapshot) -> ResolutionOverlays {
        let mut context = ResolutionOverlays::default();
        let suppressed = twin_suppressed_overlays(snapshot);
        for document in snapshot
            .documents()
            .values()
            .filter(|document| document.source() == DocumentSource::Overlay)
        {
            if let Some(path) = document.path()
                && let Some(file) = snapshot.source_file_id_for_path(path)
            {
                context.files.insert(file);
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
                        .definitions
                        .entry(snapshot, &def.kind, &def.name)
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
                    .definitions
                    .entry(snapshot, &definition.kind, &definition.name)
                    .or_default()
                    .push(ResolutionDefinition {
                        location: definition.location.clone(),
                        selection_range: definition.selection_range,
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
        if let [winner] = candidates.as_ref() {
            return Resolution::Unique(winner.clone());
        }
        match winning_definition(self.snapshot, kind, candidates.into_owned()) {
            Some(winner) => Resolution::Unique(winner),
            None => Resolution::Missing,
        }
    }

    fn overlay_candidates(&self, kind: &str, name: &str) -> &[ResolutionDefinition] {
        self.overlays
            .definitions
            .get(kind, name)
            .map_or(&[], Vec::as_slice)
    }

    fn indexed_candidates<'a>(
        &'a self,
        kind: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Definition> {
        self.snapshot
            .index()
            .definitions_with_state_iter(kind, name)
            .map(|(definition, _)| definition)
            .filter(move |definition| {
                !self.overlays.files.contains(&definition.file_id)
                    && same_symbol_name(self.snapshot, kind, &definition.name, name)
                    && self
                        .snapshot
                        .source_is_effective(None, Some(definition.file_id))
            })
    }

    /// Both language preference and declaration priority retain at least
    /// one winner whenever any visible candidate exists. Diagnostics only
    /// need to distinguish an unknown name from a declared one.
    pub(crate) fn has_declaration(&self, kind: &str, name: &str) -> bool {
        !self.overlay_candidates(kind, name).is_empty()
            || self.indexed_candidates(kind, name).next().is_some()
    }

    /// Collects every candidate for one symbol, applying the localisation
    /// language preference.
    fn candidates(&self, kind: &str, name: &str) -> std::borrow::Cow<'_, [ResolutionDefinition]> {
        // A single overlay definition is the common case. Keep its
        // location borrowed until disk entries or language ranking
        // require a mutable list.
        let mut candidates = std::borrow::Cow::Borrowed(self.overlay_candidates(kind, name));
        for definition in self.indexed_candidates(kind, name) {
            candidates
                .to_mut()
                .push(index_definition(self.snapshot, definition));
        }
        if candidates.len() > 1 && kind.eq_ignore_ascii_case("localisation") {
            return std::borrow::Cow::Owned(prefer_localisation_language_for_snapshot(
                self.snapshot,
                candidates.into_owned(),
            ));
        }
        candidates
    }

    /// Map each conflicting declaration to the earlier selection that
    /// explains it. First registration considers all visible paths. Other
    /// types shadow only declarations tied at the winning priority.
    pub(crate) fn conflicts(
        &self,
        kind: &str,
        name: &str,
        first: bool,
    ) -> Option<rustc_hash::FxHashMap<Location, Location>> {
        let candidates = self.candidates(kind, name);
        if candidates.len() < 2 {
            return None;
        }
        let ordered = ordered_declarations(candidates.into_owned(), first);
        let mut earlier = rustc_hash::FxHashMap::default();
        for pair in ordered.windows(2) {
            // As with a linear position lookup, identical locations use
            // their first occurrence, even if registered multiple times.
            if pair[1].location != ordered[0].location {
                earlier.entry(pair[1].location.clone()).or_insert_with(|| {
                    definition_selection_location(if first { &ordered[0] } else { &pair[0] })
                });
            }
        }
        Some(earlier)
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

impl ResolutionDefinition {
    pub(crate) fn order(&self, first: bool) -> (u64, vfs::ListingPath<'_>, u32, u32, u32) {
        resolution_order(
            first,
            self.priority,
            self.location.path.as_ref(),
            self.location.range,
            self.selection_range,
        )
    }
}

pub(crate) fn winning_definition(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    candidates: impl IntoIterator<Item = ResolutionDefinition>,
) -> Option<ResolutionDefinition> {
    let candidates = candidates.into_iter();
    if kind.eq_ignore_ascii_case("localisation") {
        return candidates.last();
    }
    // Match the stable declaration order on ties. First registration
    // ignores priority, while the last declaration must win its layer.
    if first_registration(snapshot, kind) {
        candidates.min_by(|a, b| a.order(true).cmp(&b.order(true)))
    } else {
        candidates.max_by(|a, b| a.order(false).cmp(&b.order(false)))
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
    candidates.sort_by(|left, right| left.order(first).cmp(&right.order(first)));
    candidates
}

pub(crate) fn definition_priority(snapshot: &AnalysisSnapshot, definition: &Symbol) -> u64 {
    declaration_priority(
        snapshot,
        definition.location.file,
        definition.location.document.as_ref(),
    )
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
        crate::localisation::content::binding_kind(snapshot, &reference.kind, &reference.name)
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
) -> Symbol {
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
    Symbol {
        name: definition.name.to_string(),
        kind: definition.kind.to_string(),
        range: definition.range,
        selection_range,
        location,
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
    if let Some(reference) = all.references().find(|reference| {
        reference.document.as_ref() == Some(document) && contains(reference.range, position)
    }) {
        return Some((reference.kind.clone(), reference.name.clone()));
    }
    all.definitions()
        .find(|definition| {
            definition.location.document.as_ref() == Some(document)
                && contains(definition.selection_range, position)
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
