//! Mutable workspace owner and atomic state transitions.

mod cache;
mod descriptors;
mod disk;
mod documents;
mod refresh;

pub(crate) use descriptors::read_replacement_paths;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rules::ir::RulesIr;
use rules::{GameProfile, ParserKind, RuleSet};
use text::{AbsPath, LogicalPath};

use crate::queries::SnapshotQueryCache;
use crate::snapshot::{AnalysisSnapshot, new_entry_scope_memo};
use crate::texture::TextureCatalog;
use index::{DocumentSnapshot, FileState, PreparedDocument};
use index::{FileIndexShard, LocalisationPreviewMap, WorkspaceIndex};
use index::{
    IndexSymbolFacts, build_file_state_with_ir, build_file_state_with_ir_and_facts,
    empty_file_state, prepare_document_snapshot_with_ir, relower_document_snapshot,
    unparsed_document,
};
use vfs::ParseCache;
use vfs::scan::{read_source_file, source_priorities};
use vfs::{
    DocumentId, DocumentSource, SourceFile, SourceFileId, SourceRoot, SourceRootId, SourceRootKind,
    WorkspaceChange, WorkspaceScanFilters, WorkspaceScanIssue, WorkspaceScanIssueKind,
    WorkspaceScanLimits, WorkspaceScanReport, WorkspaceScanToken,
};

/// Mutable owner of workspace state.
#[derive(Clone, Debug)]
pub struct AnalysisHost {
    revision: u64,
    rules: Arc<RuleSet>,
    /// Checked rules IR installed by the composition root and shared by
    /// workspace snapshots and their semantic consumers.
    ir: Arc<RulesIr>,
    ir_fingerprint: Arc<str>,
    profile: Arc<GameProfile>,
    roots: Arc<[SourceRoot]>,
    descriptor_paths: BTreeMap<AbsPath, AbsPath>,
    cached_replacements: BTreeMap<SourceRootId, Vec<String>>,
    workspace_root: Option<AbsPath>,
    documents: Arc<BTreeMap<DocumentId, DocumentSnapshot>>,
    prepared_bases: Arc<BTreeMap<DocumentId, PreparedDocument>>,
    source_files: Arc<BTreeMap<SourceFileId, SourceFile>>,
    source_file_paths: Arc<HashMap<AbsPath, SourceFileId>>,
    file_states: Arc<BTreeMap<SourceFileId, Arc<FileState>>>,
    index: Arc<WorkspaceIndex>,
    scan_report: Arc<WorkspaceScanReport>,
    installed_caches: Arc<BTreeSet<SourceRootId>>,
    // Installed layers have no FileState to fingerprint. The last successful
    // installation identifies them across ordinary project rescans.
    installed_index_revision: u64,
    // A full refresh can certify a later pass only while all non-disk
    // inputs, including live overlay facts, still belong to this revision.
    resolved_scan_revision: Option<u64>,
    /// Previews derived from scanned file states, preferred-language-filtered.
    /// Assembled into `localisation_previews` at commit time; never served
    /// directly so overlay-open files can be excluded per snapshot.
    scanned_localisation_previews: Arc<LocalisationPreviewMap>,
    /// Previews loaded from installed index caches.
    installed_localisation_previews: Arc<LocalisationPreviewMap>,
    localisation_previews: Arc<LocalisationPreviewMap>,
    query_cache: Arc<SnapshotQueryCache>,
    entry_scope_memo: Arc<rules::template::TemplateMemo>,
    parse_cache: Option<ParseCache>,
    scan_filters: Arc<WorkspaceScanFilters>,
    diagnostic_exclusions: Arc<WorkspaceScanFilters>,
    diagnostics_off: bool,
    scan_limits: WorkspaceScanLimits,
    ui_language: text::UiLanguage,
    preferred_localisation_languages: Arc<[String]>,
    completion_source_layers: Arc<[SourceRootKind]>,
    /// Lazily built asset catalog keyed by the live `roots` pointer; see
    /// [`AnalysisHost::texture_catalog`].
    texture_catalog: Arc<std::sync::Mutex<crate::texture::TextureCatalogCache>>,
    /// Lazy symbol-reference stores keyed by the installed root each cache
    /// came from; see [`crate::index_cache::ReferenceIndexStore`].
    reference_sources:
        Arc<std::collections::BTreeMap<SourceRootId, Arc<crate::index_cache::ReferenceIndexStore>>>,
    /// Live revision shared across host clones. `revision` itself is cloned by
    /// value, so a worker holding a cloned host would otherwise observe a frozen
    /// counter and never notice that the originating host advanced past it.
    revision_watch: Arc<std::sync::atomic::AtomicU64>,
}

impl AnalysisHost {
    /// Creates an empty host with no game-specific rule identity.
    #[must_use]
    pub fn empty() -> Self {
        Self::new(RuleSet::empty())
    }

    /// Creates an empty host around an immutable rule database.
    #[must_use]
    pub fn new(rules: RuleSet) -> Self {
        let profile = GameProfile::empty(rules.game_id());
        Self::with_profile(rules, profile)
    }

    /// Creates an empty host with explicit game-specific profile data.
    #[must_use]
    pub fn with_profile(rules: RuleSet, profile: GameProfile) -> Self {
        Self::with_ir(rules, profile, Arc::new(RulesIr::empty()))
    }

    /// Creates an empty host with explicit game-specific profile data and the
    /// rules-v2 IR that consumers are migrating onto.
    ///
    /// The IR is shared, not copied: it is one interned arena per kind and
    /// callers hand the same handle to every host of a session.
    #[must_use]
    pub fn with_ir(rules: RuleSet, profile: GameProfile, ir: Arc<RulesIr>) -> Self {
        Self {
            revision: 0,
            rules: Arc::new(rules),
            ir_fingerprint: Arc::from(RulesIr::shared_rule_hash(&ir).to_hex()),
            ir,
            profile: Arc::new(profile),
            roots: Arc::from([]),
            descriptor_paths: BTreeMap::new(),
            cached_replacements: BTreeMap::new(),
            workspace_root: None,
            documents: Arc::new(BTreeMap::new()),
            prepared_bases: Arc::default(),
            source_files: Arc::new(BTreeMap::new()),
            source_file_paths: Arc::new(HashMap::new()),
            file_states: Arc::new(BTreeMap::new()),
            index: Arc::new(WorkspaceIndex::empty()),
            scan_report: Arc::new(WorkspaceScanReport::default()),
            installed_caches: Arc::default(),
            installed_index_revision: 0,
            resolved_scan_revision: None,
            scanned_localisation_previews: Arc::new(LocalisationPreviewMap::new()),
            installed_localisation_previews: Arc::new(LocalisationPreviewMap::new()),
            localisation_previews: Arc::new(LocalisationPreviewMap::new()),
            query_cache: Arc::new(SnapshotQueryCache::new()),
            entry_scope_memo: new_entry_scope_memo(),
            parse_cache: None,
            scan_filters: Arc::new(WorkspaceScanFilters::default()),
            diagnostic_exclusions: Arc::default(),
            diagnostics_off: false,
            scan_limits: WorkspaceScanLimits::default(),
            ui_language: text::UiLanguage::default(),
            preferred_localisation_languages: Arc::from([]),
            completion_source_layers: Arc::from([
                SourceRootKind::Project,
                SourceRootKind::Dependency,
                SourceRootKind::Vanilla,
            ]),
            texture_catalog: Arc::default(),
            reference_sources: Arc::default(),
            revision_watch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn active_category(
        &self,
        path: &LogicalPath,
    ) -> Option<(String, ParserKind, rules::FileResolutionPolicy)> {
        if self.ir.files.is_empty() {
            return self.rules.classify(path).map(|category| {
                (
                    category.id.clone(),
                    category.parser.clone(),
                    category.resolution,
                )
            });
        }
        let (_, file) = self.ir.file_rule(path)?;
        let parser = match file.parser {
            rules::ir::DocumentParser::Script => ParserKind::Script,
            rules::ir::DocumentParser::Localisation => ParserKind::Localisation,
            rules::ir::DocumentParser::Asset => ParserKind::Asset,
            rules::ir::DocumentParser::SyntaxOnly => ParserKind::SyntaxOnly,
            rules::ir::DocumentParser::LuaTable => ParserKind::LuaTable,
        };
        let resolution = match file.resolution {
            rules::ir::FileResolution::ReplaceByPath => {
                rules::FileResolutionPolicy::ReplaceByRelativePath
            }
            rules::ir::FileResolution::Merge => rules::FileResolutionPolicy::Merge,
        };
        Some((
            self.ir.strings.resolve(file.name).to_owned(),
            parser,
            resolution,
        ))
    }

    /// Returns the rules-v2 IR this host was built with.
    ///
    /// [`RulesIr::empty`] until the composition root installs one.
    #[must_use]
    pub fn ir(&self) -> &RulesIr {
        &self.ir
    }

    /// Installs the rules-v2 IR, advancing the revision when it actually
    /// changes so cached analyses cannot outlive the rules they were built
    /// against.
    pub fn set_ir(&mut self, ir: Arc<RulesIr>) {
        if !Arc::ptr_eq(&self.ir, &ir) {
            let invalidated_cache_roots = self.installed_caches.clone();
            self.ir_fingerprint = Arc::from(RulesIr::shared_rule_hash(&ir).to_hex());
            self.ir = ir;
            self.entry_scope_memo = new_entry_scope_memo();
            let mut files = self.source_files.as_ref().clone();
            let mut states = BTreeMap::new();
            let installed = self.installed_caches.clone();
            for (id, mut file) in files.clone() {
                let Some(root) = self.roots.iter().find(|root| root.id == file.root_id) else {
                    continue;
                };
                if installed.contains(&root.id) {
                    files.remove(&id);
                    continue;
                }
                let Some((category_id, parser, resolution)) =
                    self.active_category(&file.logical_path)
                else {
                    files.remove(&id);
                    continue;
                };
                file.category_id = Some(category_id);
                file.resolution = resolution;
                files.insert(id, file.clone());
                if matches!(parser, ParserKind::Asset) {
                    states.insert(id, Arc::new(empty_file_state(&file, 0)));
                } else if let Some(previous) = self.file_states.get(&id) {
                    let mut rebuilt = build_file_state_with_ir(
                        &file,
                        previous.source().to_owned(),
                        previous.revision().saturating_add(1),
                        &self.rules,
                        &self.profile,
                        &self.ir,
                        self.parse_cache.as_ref(),
                    );
                    if previous.parsed().is_none() {
                        rebuilt = rebuilt.cache_only();
                    }
                    states.insert(id, Arc::new(rebuilt));
                }
            }
            let preliminary_documents = self
                .documents
                .iter()
                .map(|(id, document)| {
                    (
                        id.clone(),
                        prepare_document_snapshot_with_ir(
                            &self.rules,
                            &self.profile,
                            &self.ir,
                            &self.roots,
                            document.clone(),
                        ),
                    )
                })
                .collect::<BTreeMap<_, _>>();
            let candidate = self.layer_index(
                states.values().map(|state| state.shard_handle()),
                &self.roots,
                &files,
            );
            let overlay_hirs = preliminary_documents
                .values()
                .filter(|document| document.source == DocumentSource::Overlay)
                .filter(|document| {
                    !candidate
                        .directory_overrides()
                        .hides_path(&self.roots, document.path())
                })
                .filter_map(|document| document.hir.clone())
                .collect::<Vec<_>>();
            let paths = source_file_paths(&files);
            let overlay_file_ids =
                overlay_fact_files(&preliminary_documents, &paths, &self.roots, &candidate);
            let facts = IndexSymbolFacts::with_overlay_files(
                &self.ir,
                &candidate,
                &overlay_hirs,
                &overlay_file_ids,
            );
            let mut final_states = BTreeMap::new();
            for (id, state) in states {
                let Some(file) = files.get(&id) else { continue };
                let mut rebuilt = build_file_state_with_ir_and_facts(
                    file,
                    state.source().to_owned(),
                    state.revision(),
                    &self.rules,
                    &self.profile,
                    &self.ir,
                    &facts,
                    self.parse_cache.as_ref(),
                );
                if state.parsed().is_none() {
                    rebuilt = rebuilt.cache_only();
                }
                final_states.insert(id, Arc::new(rebuilt));
            }
            self.documents = Arc::new(
                preliminary_documents
                    .into_iter()
                    .map(|(id, document)| {
                        (
                            id.clone(),
                            relower_document_snapshot(
                                &self.rules,
                                &self.profile,
                                &self.ir,
                                &self.roots,
                                document,
                                Some(&facts),
                            ),
                        )
                    })
                    .collect(),
            );
            self.source_files = Arc::new(files);
            self.source_file_paths = Arc::new(paths);
            self.file_states = Arc::new(final_states);
            let index = self.layer_index(
                self.file_states.values().map(|state| state.shard_handle()),
                &self.roots,
                &self.source_files,
            );
            self.index = Arc::new(index);
            self.installed_caches = Arc::default();
            self.reference_sources = Arc::default();
            self.installed_localisation_previews = Arc::new(LocalisationPreviewMap::new());
            self.scanned_localisation_previews =
                Arc::new(Self::collect_scanned_localisation_previews(
                    &self.file_states,
                    &self.preferred_localisation_languages,
                ));
            self.rebuild_serving_localisation_previews();
            self.advance_revision();
            // Reclassifying only resident files misses paths that the previous IR did not
            // classify at all. Re-scan on-disk roots so newly eligible files appear immediately.
            // Installed-cache roots have no source text available and remain invalidated until
            // their cache loader supplies data for the new IR.
            if !self.roots.is_empty() {
                let roots = Arc::clone(&self.roots);
                self.roots = Arc::from(
                    roots
                        .iter()
                        .filter(|root| !invalidated_cache_roots.contains(&root.id))
                        .cloned()
                        .collect::<Vec<_>>(),
                );
                self.scan_report = Arc::new(WorkspaceScanReport::default());
                let scan = self.refresh_source_roots();
                self.roots = roots;
                if let Err(error) = scan {
                    // The old report described another rules arena. Do not present it as the
                    // result for this IR; expose the failed best-effort rebuild instead.
                    let mut report = WorkspaceScanReport::default();
                    report.issues.push(WorkspaceScanIssue {
                        kind: WorkspaceScanIssueKind::DirectoryUnreadable,
                        path: self
                            .roots
                            .first()
                            .map_or_else(PathBuf::new, |root| root.path.as_path().to_path_buf()),
                        detail: format!(
                            "IR change triggered a workspace rescan that failed: {error}"
                        ),
                    });
                    self.scan_report = Arc::new(report);
                }
            } else {
                self.scan_report = Arc::new(WorkspaceScanReport::default());
            }
        }
    }

    /// Returns a clone of this host that writes and reads syntax trees below `directory`.
    ///
    /// The cache stores only parser output. HIR and rule-dependent semantic state are always
    /// rebuilt for the active snapshot, so changing a rule artifact cannot reuse stale semantics.
    #[must_use]
    pub fn with_parse_cache_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.parse_cache = Some(ParseCache::new(directory));
        self
    }

    /// Enables or disables the persistent syntax-tree cache for subsequent disk scans.
    pub fn set_parse_cache_dir(&mut self, directory: Option<PathBuf>) {
        self.parse_cache = directory.map(ParseCache::new);
    }

    /// Returns the configured syntax-tree cache directory, if one is active.
    #[must_use]
    pub fn parse_cache_dir(&self) -> Option<&Path> {
        self.parse_cache.as_ref().map(ParseCache::directory)
    }

    /// Replaces the bounded file/directory filters used by subsequent workspace scans.
    ///
    /// The host does not scan immediately; callers can apply the filters and then choose when
    /// to refresh, preserving the same atomic refresh boundary as other workspace configuration.
    pub fn set_scan_filters(&mut self, filters: WorkspaceScanFilters) {
        if self.scan_filters.as_ref() != &filters {
            self.scan_filters = Arc::new(filters);
            self.advance_revision();
        }
    }

    /// Changes diagnostic scheduling without excluding symbols from indexing.
    pub fn set_diagnostic_policy(&mut self, off: bool, exclusions: WorkspaceScanFilters) -> bool {
        if self.diagnostics_off == off && *self.diagnostic_exclusions == exclusions {
            return false;
        }
        self.diagnostics_off = off;
        self.diagnostic_exclusions = Arc::new(exclusions);
        self.advance_revision();
        true
    }

    /// Returns the active file/directory scan filters.
    #[must_use]
    pub fn scan_filters(&self) -> &WorkspaceScanFilters {
        self.scan_filters.as_ref()
    }

    /// Replaces the bounded resource profile used by subsequent workspace scans.
    pub fn set_scan_limits(&mut self, limits: WorkspaceScanLimits) {
        if self.scan_limits != limits {
            self.scan_limits = limits;
            self.advance_revision();
        }
    }

    /// Returns the active bounded scan profile.
    #[must_use]
    pub const fn scan_limits(&self) -> WorkspaceScanLimits {
        self.scan_limits
    }

    /// Language for user-facing messages in this session.
    #[must_use]
    pub const fn ui_language(&self) -> text::UiLanguage {
        self.ui_language
    }

    /// Select the language for user-facing messages. Invalidate rendered query
    /// results without changing which game texts the index retains.
    pub fn set_ui_language(&mut self, language: text::UiLanguage) {
        if self.ui_language != language {
            self.ui_language = language;
            self.advance_revision();
        }
    }

    /// Replaces the preferred localisation language order used by analysis queries.
    ///
    /// This order also decides which localisation previews are retained when an index cache
    /// is installed (together with the English fallback), so set preferences before
    /// installing caches — exactly how the LSP applies them at initialize. Definitions for
    /// every language stay indexed regardless of this order.
    pub fn set_preferred_localisation_languages(&mut self, languages: Vec<String>) {
        let languages = languages
            .into_iter()
            .map(|language| language.to_ascii_lowercase())
            .collect::<Vec<_>>();
        if self.preferred_localisation_languages.as_ref() != languages.as_slice() {
            self.preferred_localisation_languages = Arc::from(languages);
            self.scanned_localisation_previews =
                Arc::new(Self::collect_scanned_localisation_previews(
                    &self.file_states,
                    &self.preferred_localisation_languages,
                ));
            self.rebuild_serving_localisation_previews();
            self.advance_revision();
        }
    }

    /// Replaces the source layers eligible to provide completion members.
    pub fn set_completion_source_layers(&mut self, layers: Vec<SourceRootKind>) {
        if self.completion_source_layers.as_ref() != layers.as_slice() {
            self.completion_source_layers = Arc::from(layers);
            self.advance_revision();
        }
    }

    fn disk_document_snapshot(
        &self,
        id: DocumentId,
        text: String,
        path: AbsPath,
    ) -> DocumentSnapshot {
        let preliminary = prepare_document_snapshot_with_ir(
            self.rules.as_ref(),
            self.profile.as_ref(),
            self.ir.as_ref(),
            &self.roots,
            unparsed_document(id, None, text, DocumentSource::Disk, Some(path)),
        );
        // The first lower records all workspace lookups, including misses.
        // With no reads, adding a facts view cannot change this document.
        if preliminary
            .hir()
            .is_none_or(|hir| !hir.depends_on_symbol_facts())
        {
            return preliminary;
        }
        let mut overlays = self
            .documents
            .values()
            .filter(|document| document.source == DocumentSource::Overlay)
            .filter(|document| {
                !self
                    .index
                    .directory_overrides()
                    .hides_path(&self.roots, document.path())
            })
            .filter_map(|document| document.hir.clone())
            .collect::<Vec<_>>();
        if let Some(hir) = &preliminary.hir {
            overlays.push(Arc::clone(hir));
        }
        let overlay_files = self.excluded_fact_files();
        let facts =
            IndexSymbolFacts::with_overlay_files(&self.ir, &self.index, &overlays, &overlay_files);
        relower_document_snapshot(
            self.rules.as_ref(),
            self.profile.as_ref(),
            self.ir.as_ref(),
            &self.roots,
            preliminary,
            Some(&facts),
        )
    }

    /// Re-lowers parsed overlays against one candidate fact set. Overlay definitions can
    /// affect references and subtype gates in other open documents, so changing the overlay
    /// definition set must update those HIR snapshots atomically as well.
    fn relower_documents_with_overlay_facts(&mut self) {
        self.relower_documents_with_overlay_replay(None);
    }

    fn relower_affected_overlays(&mut self, affected: BTreeSet<DocumentId>) {
        if affected.is_empty()
            && self
                .documents
                .values()
                .all(|doc| doc.fact_coverage.is_known())
        {
            return;
        }
        // A change to another file can invalidate a reader's symbol lookups
        // without invalidating its workspace-independent base. Reuse only
        // the base of the exact tree, rule context, path and version.
        let prepared_bases = affected
            .iter()
            .filter_map(|id| {
                let current = self.documents.get(id)?;
                let prepared = self.prepared_bases.get(id)?;
                let base = prepared.document.hir.as_ref()?;
                (prepared.document.version == current.version
                    && prepared.document.path == current.path
                    && std::ptr::eq(base.syntax(), current.hir()?.syntax())
                    && prepared.has_base_hir(&self.ir, &self.rules, &self.profile, &self.roots))
                .then(|| (id.clone(), Arc::clone(base)))
            })
            .collect();
        self.relower_documents_with_overlay_replay(Some(index::OverlayReplay {
            symbols: self.snapshot().overlay_symbol_memo(),
            affected,
            prepared_bases,
        }));
    }

    #[cfg(test)]
    pub(crate) fn audit_full_overlay_replay(&mut self) {
        let excluded = self.excluded_fact_files();
        let transaction = index::stabilize_overlay_facts(
            &self.documents,
            &self.rules,
            &self.profile,
            &self.ir,
            &self.roots,
            &self.index,
            &excluded,
            Default::default(),
            &WorkspaceScanToken::new(),
        );
        self.documents = Arc::new(transaction.documents);
    }

    fn relower_documents_with_overlay_replay(&mut self, replay: Option<index::OverlayReplay>) {
        if self.ir.files.is_empty() {
            return;
        }
        let excluded = self.excluded_fact_files();
        let transaction = index::stabilize_overlay_facts_with_memo(
            &self.documents,
            &self.rules,
            &self.profile,
            &self.ir,
            &self.roots,
            &self.index,
            &excluded,
            Default::default(),
            &WorkspaceScanToken::new(),
            Some(self.snapshot().shared_template_memo()),
            replay,
        );
        self.documents = Arc::new(transaction.documents);
    }

    fn excluded_fact_files(&self) -> BTreeSet<SourceFileId> {
        overlay_fact_files(
            &self.documents,
            &self.source_file_paths,
            &self.roots,
            &self.index,
        )
    }

    fn document_contributes_symbol_facts(&self, document: &DocumentSnapshot) -> bool {
        document.hir().is_some_and(|hir| {
            !hir.definitions().is_empty()
                || !hir.definition_attributes().is_empty()
                || hir.scope_dispatches().next().is_some()
        }) || (document.source == DocumentSource::Overlay
            && document
                .path
                .as_ref()
                .and_then(|path| self.source_file_paths.get(path))
                .and_then(|file_id| self.file_states.get(file_id))
                .is_some_and(|state| {
                    !state.shard().definitions.is_empty()
                        || !state.shard().definition_attributes.is_empty()
                }))
    }

    /// Applies one event-loop change and advances the snapshot revision.
    pub fn apply_change(&mut self, change: WorkspaceChange) {
        match change {
            WorkspaceChange::SetSourceRoots(roots) => {
                self.roots = Arc::from(roots);
                self.cached_replacements.clear();
                self.descriptor_paths
                    .retain(|path, _| self.roots.iter().any(|root| root.path == *path));
                self.rebind_layer_index();
                self.installed_caches = Arc::default();
                self.scanned_localisation_previews = Arc::new(LocalisationPreviewMap::new());
                self.installed_localisation_previews = Arc::new(LocalisationPreviewMap::new());
                self.localisation_previews = Arc::new(LocalisationPreviewMap::new());
            }
            WorkspaceChange::SetWorkspaceRoot(root) => self.workspace_root = root,
        }
        self.advance_revision();
    }

    /// Clones normally share their cache and notify readers through one
    /// counter. A background scan and the editor can both start at r and
    /// produce different inputs at r + 1. Exactly one writer may advance
    /// the shared cache. A competing writer starts a separate lineage, so
    /// neither its results nor its thread-local views alias the other host.
    fn next_revision(&mut self) {
        use std::sync::atomic::{AtomicU64, Ordering};

        let next = self.revision.saturating_add(1);
        if self
            .revision_watch
            .compare_exchange(self.revision, next, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.revision_watch = Arc::new(AtomicU64::new(next));
            self.query_cache = Arc::new(SnapshotQueryCache::new());
            self.entry_scope_memo = new_entry_scope_memo();
        }
        self.revision = next;
    }

    fn advance_revision(&mut self) {
        self.next_revision();
        self.query_cache.advance_to(self.revision);
    }

    /// Advances the revision for a change that only affects overlay documents.
    ///
    /// Document opens, edits, and closes leave the workspace index untouched,
    /// so index-derived cache entries stay valid across keystrokes instead of
    /// being rebuilt per edit.
    fn advance_document_revision(&mut self, descriptor: bool) {
        if descriptor && self.rebind_layer_index() {
            self.advance_revision();
            self.relower_documents_with_overlay_facts();
            return;
        }
        self.next_revision();
        self.query_cache.advance_documents(self.revision);
    }

    /// The current revision shared by clones until their writes diverge.
    ///
    /// A worker that cloned the host observes a frozen `snapshot().revision()` of
    /// its clone point; this value moves as the live host commits changes, so
    /// long-running background work can detect that its base revision was
    /// superseded and stop early.
    #[must_use]
    pub fn live_revision(&self) -> u64 {
        self.revision_watch
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn snapshot(&self) -> AnalysisSnapshot {
        let (texture_catalog, texture_catalog_generation) = self.texture_catalog_snapshot();
        AnalysisSnapshot {
            revision: self.revision,
            rules: Arc::clone(&self.rules),
            ir: Arc::clone(&self.ir),
            ir_fingerprint: Arc::clone(&self.ir_fingerprint),
            profile: Arc::clone(&self.profile),
            roots: Arc::clone(&self.roots),
            workspace_root: self.workspace_root.clone(),
            documents: Arc::clone(&self.documents),
            prepared_bases: Arc::clone(&self.prepared_bases),
            source_files: Arc::clone(&self.source_files),
            source_file_paths: Arc::clone(&self.source_file_paths),
            file_states: Arc::clone(&self.file_states),
            index: Arc::clone(&self.index),
            scan_report: Arc::clone(&self.scan_report),
            installed_caches: Arc::clone(&self.installed_caches),
            installed_index_revision: self.installed_index_revision,
            localisation_previews: Arc::clone(&self.localisation_previews),
            query_cache: Arc::clone(&self.query_cache),
            entry_scope_memo: self.entry_scope_memo.clone(),
            scan_limits: self.scan_limits,
            scan_filters: Arc::clone(&self.scan_filters),
            diagnostic_exclusions: self.diagnostic_exclusions.clone(),
            diagnostics_off: self.diagnostics_off,
            ui_language: self.ui_language,
            preferred_localisation_languages: Arc::clone(&self.preferred_localisation_languages),
            completion_source_layers: Arc::clone(&self.completion_source_layers),
            texture_catalog,
            texture_catalog_generation,
            reference_sources: Arc::clone(&self.reference_sources),
            parse_cache: self.parse_cache.clone(),
        }
    }

    /// Returns the workspace asset catalog, building it on first use.
    ///
    /// The cache is keyed by the live `roots` pointer, so replacing the roots
    /// (a workspace reload or cache install) rebuilds the walk automatically.
    /// Descriptor edits also change the visible prefixes. Disk events that
    /// touch harvested extensions invalidate the catalog explicitly.
    #[must_use]
    pub fn texture_catalog(&self) -> Arc<TextureCatalog> {
        self.texture_catalog_snapshot().0
    }

    fn texture_catalog_snapshot(&self) -> (Arc<TextureCatalog>, u64) {
        let overrides = self.index.directory_overrides();
        let mut cache = self.texture_catalog.lock().expect("texture catalog lock");
        if let Some((roots, catalog)) = cache.entry.as_ref()
            && Arc::ptr_eq(roots, &self.roots)
            && catalog.matches_layers(overrides)
        {
            return (Arc::clone(catalog), cache.generation);
        }
        let catalog = Arc::new(TextureCatalog::build_in_layers(&self.roots, overrides));
        cache.entry = Some((Arc::clone(&self.roots), Arc::clone(&catalog)));
        (catalog, cache.generation)
    }

    /// Drops the cached asset catalog so the next query rebuilds it from disk.
    pub fn invalidate_texture_catalog(&self) {
        let mut cache = self.texture_catalog.lock().expect("texture catalog lock");
        cache.generation = cache.generation.wrapping_add(1);
        let previous = cache.entry.take();
        drop(cache);
        drop(previous);
    }
}

/// Builds the physical-path lookup used to resolve one scanned file without scanning the full
/// file table. First match wins, mirroring the iteration order of the previous linear scans.
fn source_file_paths(files: &BTreeMap<SourceFileId, SourceFile>) -> HashMap<AbsPath, SourceFileId> {
    let mut paths = HashMap::with_capacity(files.len());
    for (id, file) in files {
        paths.entry(file.physical_path.clone()).or_insert(*id);
    }
    paths
}

fn overlay_fact_files(
    documents: &BTreeMap<DocumentId, DocumentSnapshot>,
    paths: &HashMap<AbsPath, SourceFileId>,
    roots: &[SourceRoot],
    index: &WorkspaceIndex,
) -> BTreeSet<SourceFileId> {
    documents
        .values()
        .filter(|document| document.source == DocumentSource::Overlay)
        .flat_map(|document| masked_fact_files(document, paths, roots, index))
        .collect()
}

/// An unparsed overlay owns its physical file immediately. A new path can
/// also replace a lower layer before the overlay contributes its own HIR.
fn masked_fact_files<'a>(
    document: &DocumentSnapshot,
    paths: &HashMap<AbsPath, SourceFileId>,
    roots: &[SourceRoot],
    index: &'a WorkspaceIndex,
) -> impl Iterator<Item = SourceFileId> + 'a {
    let backing = document
        .path
        .as_ref()
        .and_then(|path| paths.get(path))
        .copied();
    let listing = index.directory_overrides();
    let logical = match backing {
        Some(id) if !listing.hides_file(id) => listing.logical_path(id).cloned(),
        Some(_) => None,
        None if document.path().is_none() => {
            document.hir().and_then(|hir| hir.logical_path().cloned())
        }
        None => listing.visible_overlay_path(roots, document.path()),
    };
    let masked = logical
        .filter(|path| listing.replaces_file(path))
        .into_iter()
        .flat_map(move |path| listing.files_at(&path))
        .filter(move |file| Some(*file) != backing);
    backing.into_iter().chain(masked)
}

/// Compares two configured/cached root paths tolerating an offline source directory.
///
/// A cached root keeps the canonical path recorded at build time; the configured root may be a
/// plain absolute path, and its source directory may no longer exist. Equal canonical forms
/// (when both resolve) or identical raw paths are accepted.
pub(crate) fn paths_match(left: &Path, right: &Path) -> bool {
    // Raw spellings may differ only in their Windows verbatim prefix (a cache
    // built by an older release records an extended-length spelling); compare
    // the simplified forms first, then canonicalize what still disagrees.
    let (left, right) = (dunce::simplified(left), dunce::simplified(right));
    if left == right {
        return true;
    }
    match (dunce::canonicalize(left), dunce::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
