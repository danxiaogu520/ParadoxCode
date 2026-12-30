//! Parse, lower, and materialize immutable per-file pipeline state.

mod documents;
mod shards;

pub use documents::relower_document_snapshot;
pub use documents::{
    logical_path_for_document, parse_source, prepare_document_snapshot,
    prepare_document_snapshot_cancellable, prepare_document_snapshot_incremental_with_ir,
    prepare_document_snapshot_with_ir, prepare_document_snapshot_with_ir_and_facts,
    staged_overlay_document, unparsed_document,
};
use documents::{parse_source_with_cache, parser_kind};
use shards::build_file_state_impl;
pub use shards::{
    build_file_state, build_file_state_with_cache, build_file_state_with_ir,
    build_file_state_with_ir_and_facts, empty_file_state, position_ranges_for_state,
    shard_for_source,
};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use rules::ir::{RulesIr, SymbolFacts};
use rules::{GameProfile, RuleSet};
use text::{AbsPath, TextRange};

use crate::documents::FileState;
use crate::index::FileIndexShard;
use hir::HirFile;
use vfs::ParseCache;
use vfs::read_source_file_cancellable;
use vfs::{
    SourceFile, SourceFileId, WorkspaceError, WorkspaceScanLimits, WorkspaceScanReport,
    WorkspaceScanToken,
};

/// IR workspace predicates backed by a candidate index and uncommitted overlays.
/// This deliberately owns no IDE state, so disk scans and cache rebuilds can use it.
pub struct IndexSymbolFacts<'a> {
    ir: &'a RulesIr,
    index: &'a crate::WorkspaceIndex,
    overlays: &'a [Arc<HirFile>],
    excluded_file_ids: Option<&'a BTreeSet<SourceFileId>>,
    template_memo: Arc<rules::template::TemplateMemo>,
    shared_memo: Option<Arc<rules::template::TemplateMemo>>,
    templates: OnceLock<BTreeMap<String, crate::FlagWriteIndex>>,
    overlay_symbols: OnceLock<Arc<crate::OverlaySymbols>>,
    symbol_memo: Option<&'a crate::OverlaySymbolMemo>,
}

enum Registration<'a> {
    Indexed(&'a FileIndexShard),
    Overlay(&'a HirFile),
}

impl<'a> IndexSymbolFacts<'a> {
    #[must_use]
    pub fn new(
        ir: &'a RulesIr,
        index: &'a crate::WorkspaceIndex,
        overlays: &'a [Arc<HirFile>],
    ) -> Self {
        Self {
            ir,
            index,
            overlays,
            excluded_file_ids: None,
            template_memo: Arc::new(Default::default()),
            shared_memo: None,
            templates: OnceLock::new(),
            overlay_symbols: OnceLock::new(),
            symbol_memo: None,
        }
    }

    #[must_use]
    pub fn with_overlay_files(
        ir: &'a RulesIr,
        index: &'a crate::WorkspaceIndex,
        overlays: &'a [Arc<HirFile>],
        excluded_file_ids: &'a BTreeSet<SourceFileId>,
    ) -> Self {
        Self {
            ir,
            index,
            overlays,
            excluded_file_ids: Some(excluded_file_ids),
            template_memo: Arc::new(Default::default()),
            shared_memo: None,
            templates: OnceLock::new(),
            overlay_symbols: OnceLock::new(),
            symbol_memo: None,
        }
    }

    /// Reuses computations only after validating their complete read receipts.
    pub fn with_shared_template_memo(mut self, memo: Arc<rules::template::TemplateMemo>) -> Self {
        self.shared_memo = Some(memo);
        self
    }

    pub(crate) fn with_symbol_memo(mut self, memo: &'a crate::OverlaySymbolMemo) -> Self {
        self.symbol_memo = Some(memo);
        self
    }

    fn overlays(&self) -> &crate::OverlaySymbols {
        self.overlay_symbols.get_or_init(|| match self.symbol_memo {
            Some(memo) => memo.symbols(self.ir, self.overlays),
            None => Arc::new(crate::OverlaySymbols::new(self.ir, self.overlays)),
        })
    }

    fn visible(&self, file: SourceFileId) -> bool {
        if self
            .excluded_file_ids
            .is_some_and(|ids| ids.contains(&file))
        {
            return false;
        }
        let listing = self.index.directory_overrides();
        self.overlays.is_empty()
            || !listing
                .logical_path(file)
                .is_some_and(|p| self.overlays().supplies(p) && listing.replaces_file(p))
    }

    fn has_member(&self, kind: &str, name: &str) -> bool {
        let exact = self
            .ir
            .type_by_name(kind)
            .is_some_and(|ty| self.ir.type_info(ty).case_sensitive);
        self.index
            .definitions_with_state_iter(kind, name)
            .any(|(definition, active)| {
                (if exact {
                    definition.name.as_ref() == name
                } else {
                    active
                }) && self.visible(definition.file_id)
            })
            || self.overlays().member(kind, name)
            || self.template_member(kind, name)
    }

    fn template_member(&self, kind: &str, name: &str) -> bool {
        let templates = self.templates.get_or_init(|| {
            let mut templates = BTreeMap::<String, crate::FlagWriteIndex>::new();
            for (definition, active) in self.index.pattern_definition_identities() {
                if active && definition.name.contains('$') && self.visible(definition.file_id) {
                    templates
                        .entry(definition.kind.to_ascii_lowercase())
                        .or_default()
                        .record(&definition.name);
                }
            }
            for hir in self.overlays {
                for definition in hir
                    .definitions()
                    .iter()
                    .filter(|definition| definition.name.contains('$'))
                {
                    templates
                        .entry(definition.kind.to_ascii_lowercase())
                        .or_default()
                        .record(&definition.name);
                }
            }
            templates
        });
        templates
            .get(&kind.to_ascii_lowercase())
            .is_some_and(|patterns| {
                patterns.membership(name) != crate::FlagWriteMembership::Unknown
            })
    }

    /// Select before inspecting the body or subtype. Even an unavailable
    /// first body must prevent a later duplicate from taking its place.
    fn first_registration(
        &self,
        ty: &rules::ir::TypeInfo,
        name: &str,
    ) -> Option<(TextRange, Registration<'_>)> {
        let kind = self.ir.strings.resolve(ty.name);
        let listing = self.index.directory_overrides();
        let indexed = self
            .index
            .definitions_with_state_iter(kind, name)
            .filter(|(d, _)| ty.same_name(&d.name, name) && self.visible(d.file_id))
            .filter_map(|(d, _)| {
                let path = listing.logical_path(d.file_id);
                let shard = self.index.shard(d.file_id)?;
                Some((
                    vfs::ListingPath::new(path),
                    d.range,
                    Registration::Indexed(shard),
                ))
            });
        let overlay = self.overlays().registration(kind, name).map(|(i, range)| {
            let hir = &self.overlays[i];
            (
                vfs::ListingPath::new(hir.logical_path()),
                range,
                Registration::Overlay(hir),
            )
        });
        overlay
            .into_iter()
            .chain(indexed)
            .min_by_key(|(path, range, _)| (*path, *range))
            .map(|(_, range, registration)| (range, registration))
    }

    fn first_has_subtype(&self, ty: &rules::ir::TypeInfo, name: &str, subtype: &str) -> bool {
        let Some((range, registration)) = self.first_registration(ty, name) else {
            return false;
        };
        let kind = self.ir.strings.resolve(ty.name);
        let matches = |a: &hir::DefinitionAttributes| {
            a.kind.eq_ignore_ascii_case(kind)
                && ty.same_name(&a.name, name)
                && a.subtypes.iter().any(|s| s.eq_ignore_ascii_case(subtype))
        };
        match registration {
            Registration::Indexed(shard) => self.index.attributes_at(shard, range).any(matches),
            Registration::Overlay(hir) => hir.definition_attributes_at(range).any(matches),
        }
    }

    fn has_subtype(&self, kind: &str, instance: &str, subtype: &str) -> bool {
        let exact = self
            .ir
            .type_by_name(kind)
            .is_some_and(|ty| self.ir.type_info(ty).case_sensitive);
        self.index
            .definitions_with_state_iter(kind, instance)
            .filter(|(definition, active)| {
                (if exact {
                    definition.name.as_ref() == instance
                } else {
                    *active
                }) && self.visible(definition.file_id)
            })
            .any(|(definition, _)| {
                self.index
                    .shards
                    .get(&definition.file_id)
                    .is_some_and(|shard| {
                        self.index
                            .attributes_at(shard, definition.range)
                            .any(|attrs| {
                                attrs.kind.eq_ignore_ascii_case(kind)
                                    && attrs.name.eq_ignore_ascii_case(instance)
                                    && attrs
                                        .subtypes
                                        .iter()
                                        .any(|candidate| candidate.eq_ignore_ascii_case(subtype))
                            })
                    })
            })
            || self.overlays().subtype(kind, instance, subtype)
    }
}

impl crate::WorkspaceIndex {
    /// Collect visible saves of this exact name, including names projected
    /// from template calls. A matching definition without a known scope
    /// prevents a conclusion. Unexpanded parameter spellings are not wildcards.
    pub fn scope_captures(
        &self,
        ir: &RulesIr,
        type_id: rules::ir::TypeId,
        name: &str,
        overlays: &[Arc<HirFile>],
        visible: impl Fn(SourceFileId) -> bool,
    ) -> Option<Vec<rules::ir::ScopeCapture>> {
        let ty = ir.type_info(type_id);
        let kind = ir.strings.resolve(ty.name);
        let mut sites = Vec::new();
        let matches = |attrs: &hir::DefinitionAttributes| {
            attrs.kind.eq_ignore_ascii_case(kind) && ty.same_name(&attrs.name, name)
        };
        for (definition, _) in self.definitions_with_state_iter(kind, name) {
            if visible(definition.file_id) && ty.same_name(&definition.name, name) {
                let matching = self
                    .attributes_at(self.shard(definition.file_id)?, definition.range)
                    .find(|attrs| matches(attrs))?;
                sites.push(matching.capture.as_deref()?.clone());
            }
        }
        for file in overlays {
            for def in file.definitions_named_ignore_ascii_case(name) {
                if def.kind.eq_ignore_ascii_case(kind) && ty.same_name(&def.name, name) {
                    let matching = file
                        .definition_attributes_at(def.range)
                        .find(|attrs| matches(attrs))?;
                    sites.push(matching.capture.as_deref()?.clone());
                }
            }
        }
        Some(sites)
    }
}

impl rules::ir::SymbolFacts for IndexSymbolFacts<'_> {
    fn scope_dispatches(
        &self,
        ty: rules::ir::TypeId,
        name: &str,
    ) -> Option<Vec<rules::ir::ScopeDispatch>> {
        self.index
            .scope_dispatches(self.ir, ty, name, self.overlays, |file| self.visible(file))
    }
    fn scope_captures(
        &self,
        type_id: rules::ir::TypeId,
        name: &str,
    ) -> Option<Vec<rules::ir::ScopeCapture>> {
        self.index
            .scope_captures(self.ir, type_id, name, self.overlays, |file| {
                self.visible(file)
            })
    }
    fn shared_template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        self.shared_memo.clone()
    }
    fn template_accepts_no_arguments(
        &self,
        type_id: rules::ir::TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        template_accepts_no_arguments(self.ir, self, type_id, name, checkpoint)
    }

    fn template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        Some(self.template_memo.clone())
    }

    fn template(
        &self,
        type_id: rules::ir::TypeId,
        name: &str,
    ) -> Option<Arc<rules::template::Template>> {
        let ty = self.ir.type_info(type_id);
        let kind = self.ir.strings.resolve(ty.name);
        if ty.resolution == rules::ir::TypeResolution::First {
            let (range, registration) = self.first_registration(ty, name)?;
            return match registration {
                Registration::Overlay(_) => self.overlays().template(kind, name)?,
                Registration::Indexed(shard) => self
                    .index
                    .templates_at(shard, range)
                    .find(|summary| {
                        summary.kind.eq_ignore_ascii_case(kind) && ty.same_name(&summary.name, name)
                    })?
                    .template
                    .clone(),
            };
        }
        if let Some(template) = self.overlays().template(kind, name) {
            return template;
        }
        let definition = self.index.active_definition(kind, name)?;
        if !self.visible(definition.file_id) {
            return None;
        }
        self.index
            .active_dynamic_definition(kind, name)?
            .template
            .clone()
    }

    fn type_member(&self, type_id: rules::ir::TypeId, name: &str) -> bool {
        let ty = self.ir.type_info(type_id);
        let kind = self.ir.strings.resolve(ty.name);
        ty.open || self.ir.is_builtin_member(type_id, name) || self.has_member(kind, name)
    }

    fn type_subtype_member(
        &self,
        type_id: rules::ir::TypeId,
        subtype: rules::ir::Symbol,
        name: &str,
    ) -> bool {
        let ty = self.ir.type_info(type_id);
        let subtype = self.ir.strings.resolve(subtype);
        if ty.resolution == rules::ir::TypeResolution::First {
            return self.first_has_subtype(ty, name, subtype);
        }
        self.has_subtype(self.ir.strings.resolve(ty.name), name, subtype)
    }
}

/// Uses the same required-argument analysis as direct invocation diagnostics.
/// Tracking views call this with themselves so transitive reads are preserved.
pub(crate) fn template_accepts_no_arguments(
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    type_id: rules::ir::TypeId,
    name: &str,
    checkpoint: &mut dyn FnMut() -> bool,
) -> Option<bool> {
    if !facts.facts_complete() || checkpoint() {
        return None;
    }
    let kind = ir.strings().resolve(ir.type_info(type_id).name);
    let required = hir::template::required_parameters_with_inputs(
        ir,
        facts,
        kind,
        name,
        &hir::template::BindingInputs::default(),
        hir::ScopeState::initial(hir::ScopeValue::Unknown),
        &mut || if checkpoint() { Err(()) } else { Ok(()) },
    )
    .ok()?;
    if required.has_binding_error() {
        Some(false)
    } else if required.coverage.is_known() {
        Some(true)
    } else {
        None
    }
}

const MAX_SOURCE_WORKERS: usize = 12;
const PARALLEL_SOURCE_THRESHOLD: usize = 32;
const MAX_PARALLEL_SOURCE_BYTES: usize = 256 * 1024;

pub struct SourceReadJob {
    pub file: SourceFile,
    pub physical_path: AbsPath,
    pub retain_frontend: bool,
}

struct SourceReadResult {
    deferred: bool,
    file: SourceFile,
    state: Option<Arc<FileState>>,
    report: WorkspaceScanReport,
}

pub struct SourceLoadContext<'a> {
    pub limits: WorkspaceScanLimits,
    pub previous_files: &'a BTreeMap<SourceFileId, SourceFile>,
    pub previous_states: &'a BTreeMap<SourceFileId, Arc<FileState>>,
    pub rules: &'a RuleSet,
    pub profile: &'a GameProfile,
    pub ir: Option<&'a RulesIr>,
    pub parse_cache: Option<&'a ParseCache>,
    pub cancellation: &'a WorkspaceScanToken,
    pub progress: Option<&'a (dyn Fn(usize, usize) + Sync)>,
}

impl SourceLoadContext<'_> {
    /// First-pass, index-only lowering for a changed closed file.
    pub fn closed_base(
        &self,
        file: &SourceFile,
        source: Arc<str>,
        revision: u64,
    ) -> Arc<FileState> {
        lower_source(file, source, revision, false, self)
    }

    /// Reset readers to their workspace-independent bases before discovery.
    /// Share the immutable source allocation. Large trees are built one at
    /// a time, and smaller ones can use the ordinary scan workers.
    pub fn reset_reader_bases<'a>(
        &self,
        readers: impl IntoIterator<Item = (&'a SourceFile, &'a FileState, u64)>,
    ) -> Result<Vec<Arc<FileState>>, WorkspaceError> {
        let mut bases = Vec::new();
        let mut small = Vec::new();
        for (file, previous, revision) in readers {
            self.cancellation.checkpoint()?;
            if previous.source().len() > MAX_PARALLEL_SOURCE_BYTES {
                bases.push(self.closed_base(file, previous.source_handle(), revision));
            } else {
                small.push((file, previous, revision));
            }
        }
        bases.extend(run_source_jobs(
            small,
            self,
            None,
            |(file, previous, revision)| {
                Ok(self.closed_base(file, previous.source_handle(), revision))
            },
        )?);
        Ok(bases)
    }
}

/// Relowers files that read workspace symbols against one immutable pass of facts.
/// At most one worker may hold a large frontend. Other workers can
/// lower small files concurrently, within the caller's worker limit.
pub(crate) fn relower_fact_readers(
    files: &BTreeMap<SourceFileId, SourceFile>,
    states: &BTreeMap<SourceFileId, Arc<FileState>>,
    ir: &RulesIr,
    facts: &(dyn SymbolFacts + Sync),
    pending: &BTreeSet<SourceFileId>,
    cache: &crate::stabilization::ReplayCache,
    context: &SourceLoadContext<'_>,
) -> Result<BTreeMap<SourceFileId, Arc<FileState>>, WorkspaceError> {
    let mut jobs = pending
        .iter()
        .filter_map(|id| states.get_key_value(id))
        .collect::<Vec<_>>();
    // One worker owns the entire large-file prefix. It can help drain
    // smaller jobs afterwards, without overlapping two large frontends.
    jobs.sort_by_key(|(_, state)| std::cmp::Reverse(state.source().len()));
    let large_count =
        jobs.partition_point(|(_, state)| state.source().len() > MAX_PARALLEL_SOURCE_BYTES);
    let rebuild = |id: &SourceFileId, state: &FileState| {
        context.cancellation.checkpoint()?;
        let Some(file) = files.get(id) else {
            return Ok(None);
        };
        if cache.matches(*id, facts, context.cancellation)? {
            // The previous shard and all its lookup dependencies remain valid.
            return Ok(None);
        }
        let tracked = crate::stabilization::TrackingFacts {
            ir,
            facts,
            reads: Default::default(),
        };
        let mut rebuilt = build_file_state_impl(
            file,
            state.source_handle(),
            state.revision(),
            context.rules,
            context.profile,
            context.parse_cache,
            Some(ir),
            Some(&tracked),
            state.parsed().is_none(),
        );
        rebuilt.fact_dependencies = tracked.into_reads();
        cache.record(*id, rebuilt.hir());
        if state.parsed().is_none() {
            rebuilt = rebuilt.cache_only();
        }
        Ok(Some((*id, Arc::new(rebuilt))))
    };
    let (large, small) = jobs.split_at(large_count);
    let workers = if small.len() < PARALLEL_SOURCE_THRESHOLD {
        1
    } else {
        thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(context.limits.max_workers.clamp(1, 6))
            .min(small.len())
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let process = |worker| {
        let mut results = BTreeMap::new();
        let prefix = if worker == 0 { large } else { &[] };
        let rest = std::iter::from_fn(|| {
            small.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        });
        for &(id, state) in prefix.iter().chain(rest) {
            if let Some((id, state)) = rebuild(id, state)? {
                results.insert(id, state);
            }
        }
        Ok::<_, WorkspaceError>(results)
    };
    if workers < 2 {
        return process(0);
    }
    thread::scope(|scope| {
        let handles = (0..workers)
            .map(|worker| scope.spawn(move || process(worker)))
            .collect::<Vec<_>>();
        let mut results = BTreeMap::new();
        let mut first_error = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(batch)) => results.extend(batch),
                Ok(Err(error)) => {
                    first_error.get_or_insert(error);
                }
                Err(_) => {
                    first_error.get_or_insert_with(|| {
                        WorkspaceError::Io(std::io::Error::other(
                            "workspace replay worker panicked",
                        ))
                    });
                }
            }
        }
        first_error.map_or(Ok(results), Err)
    })
}

/// Loads first-pass states. Files that read workspace symbols must start
/// from a clean base so stale generated definitions cannot sustain a cycle.
pub fn load_source_files(
    jobs: Vec<SourceReadJob>,
    files: &mut BTreeMap<SourceFileId, SourceFile>,
    file_states: &mut BTreeMap<SourceFileId, Arc<FileState>>,
    report: &mut WorkspaceScanReport,
    context: &SourceLoadContext<'_>,
) -> Result<(), WorkspaceError> {
    load_source_files_if_changed(jobs, files, file_states, report, context, None).map(|_| ())
}

/// Verify the complete live inventory against an earlier, fully resolved
/// scan. The caller can confirm that rules, layers and overlays still match
/// after all reads. Only a true return permits retaining the combined index.
/// Otherwise the output contains ordinary first-pass states, including fresh
/// bases for symbol readers even when their own text did not change.
pub fn load_source_files_if_changed(
    jobs: Vec<SourceReadJob>,
    files: &mut BTreeMap<SourceFileId, SourceFile>,
    file_states: &mut BTreeMap<SourceFileId, Arc<FileState>>,
    report: &mut WorkspaceScanReport,
    context: &SourceLoadContext<'_>,
    confirm: Option<&dyn Fn() -> bool>,
) -> Result<bool, WorkspaceError> {
    let verifying = confirm.is_some();
    let results = run_source_jobs(jobs, context, context.progress, |job| {
        load_source_file_job(job, context, verifying)
    })?;
    let mut deferred = Vec::new();
    for result in results {
        context.cancellation.checkpoint()?;
        merge_scan_report(report, result.report, context.limits);
        let Some(state) = result.state else {
            continue;
        };
        let id = result.file.id;
        if result.deferred {
            deferred.push(id);
        }
        if let Some(existing) = files.insert(id, result.file) {
            return Err(WorkspaceError::FileIdCollision {
                first: existing.physical_path,
                second: files[&id].physical_path.clone(),
            });
        }
        file_states.insert(id, state);
        report.indexed_files = report.indexed_files.saturating_add(1);
    }
    context.cancellation.checkpoint()?;
    if let Some(confirm) = confirm
        && file_states.len() == context.previous_states.len()
        && file_states.iter().zip(context.previous_states).all(
            |((id, state), (previous_id, previous))| {
                id == previous_id && Arc::ptr_eq(state, previous)
            },
        )
        && confirm()
    {
        return Ok(true);
    }
    // The read already proved byte equality. Restore the base from the
    // same shared text, without a second disk read or progress increment.
    if !deferred.is_empty() {
        let readers = deferred.into_iter().map(|id| {
            let previous = context.previous_states[&id].as_ref();
            (&files[&id], previous, previous.revision().saturating_add(1))
        });
        for state in context.reset_reader_bases(readers)? {
            context.cancellation.checkpoint()?;
            file_states.insert(state.shard().file_id, state);
        }
    }
    Ok(false)
}

/// Keep result order independent of worker completion and avoid a second
/// tree of per-file nodes when merging the batches.
fn run_source_jobs<T: Send, R: Send>(
    jobs: Vec<T>,
    context: &SourceLoadContext<'_>,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    execute: impl Fn(T) -> Result<R, WorkspaceError> + Sync,
) -> Result<Vec<R>, WorkspaceError> {
    let total = jobs.len();
    let workers = thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(context.limits.max_workers.clamp(1, MAX_SOURCE_WORKERS))
        .min(total);
    if total < PARALLEL_SOURCE_THRESHOLD || workers < 2 {
        return jobs
            .into_iter()
            .enumerate()
            .map(|(index, job)| {
                context.cancellation.checkpoint()?;
                let result = execute(job)?;
                if let Some(progress) = progress {
                    progress(index + 1, total);
                }
                Ok(result)
            })
            .collect();
    }
    let queue = Mutex::new(jobs.into_iter().enumerate());
    let completed = std::sync::atomic::AtomicUsize::new(0);
    let worker = || {
        let mut batch = Vec::new();
        loop {
            context.cancellation.checkpoint()?;
            let job = queue
                .lock()
                .map_err(|_| {
                    WorkspaceError::Io(std::io::Error::other(
                        "workspace source worker queue was poisoned",
                    ))
                })?
                .next();
            let Some((index, job)) = job else { break };
            let result = execute(job)?;
            if let Some(progress) = progress {
                let done = completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                progress(done, total);
            }
            batch.push((index, result));
        }
        Ok::<_, WorkspaceError>(batch)
    };
    thread::scope(|scope| {
        let handles = (0..workers)
            .map(|_| scope.spawn(worker))
            .collect::<Vec<_>>();
        let mut results = Vec::with_capacity(total);
        results.resize_with(total, || None);
        let mut first_error = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(batch)) => {
                    for (index, result) in batch {
                        results[index] = Some(result);
                    }
                }
                Ok(Err(error)) => {
                    first_error.get_or_insert(error);
                }
                Err(_) => {
                    first_error.get_or_insert_with(|| {
                        WorkspaceError::Io(std::io::Error::other(
                            "workspace source worker panicked",
                        ))
                    });
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(results
            .into_iter()
            .map(|result| result.expect("completed source job"))
            .collect())
    })
}

fn load_source_file_job(
    job: SourceReadJob,
    context: &SourceLoadContext<'_>,
    verifying: bool,
) -> Result<SourceReadResult, WorkspaceError> {
    let mut report = WorkspaceScanReport::default();
    let text = read_source_file_cancellable(
        &job.physical_path,
        context.limits,
        &mut report,
        context.cancellation,
        context.profile.source_encoding,
    )?;
    let mut deferred = false;
    let state = text.map(|text| {
        let previous = context.previous_states.get(&job.file.id);
        if let Some(previous) = previous
            && context.previous_files.get(&job.file.id) == Some(&job.file)
            && previous.source() == text
        {
            if context.ir.is_none() || !previous.symbol_facts_dependency {
                if job.retain_frontend || previous.parsed().is_none() {
                    return Arc::clone(previous);
                }
                return Arc::new(previous.cache_only_from_existing());
            }
            if verifying && !job.retain_frontend && previous.parsed().is_none() {
                deferred = true;
                return Arc::clone(previous);
            }
        }
        let revision = previous.map_or(0, |state| state.revision().saturating_add(1));
        lower_source(
            &job.file,
            text.into(),
            revision,
            job.retain_frontend,
            context,
        )
    });
    Ok(SourceReadResult {
        file: job.file,
        state,
        report,
        deferred,
    })
}

fn lower_source(
    file: &SourceFile,
    text: Arc<str>,
    revision: u64,
    retain_frontend: bool,
    context: &SourceLoadContext<'_>,
) -> Arc<FileState> {
    let state = build_file_state_impl(
        file,
        text,
        revision,
        context.rules,
        context.profile,
        context.parse_cache,
        context.ir,
        None,
        !retain_frontend,
    );
    Arc::new(if retain_frontend {
        state
    } else {
        state.cache_only()
    })
}

fn merge_scan_report(
    report: &mut WorkspaceScanReport,
    partial: WorkspaceScanReport,
    limits: WorkspaceScanLimits,
) {
    report.skipped_entries = report
        .skipped_entries
        .saturating_add(partial.skipped_entries);
    report.legacy_encoded_files = report
        .legacy_encoded_files
        .saturating_add(partial.legacy_encoded_files);
    report.omitted_issues = report.omitted_issues.saturating_add(partial.omitted_issues);
    for issue in partial.issues {
        if report.issues.len() < limits.max_reported_issues {
            report.issues.push(issue);
        } else {
            report.omitted_issues = report.omitted_issues.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests;
