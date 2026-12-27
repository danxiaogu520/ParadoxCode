//! Mutable workspace owner and atomic state transitions.

mod descriptors;
pub(crate) use descriptors::read_replacement_paths;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rules::ir::RulesIr;
use rules::{GameProfile, ParserKind, RuleSet};
use text::{AbsPath, LogicalPath, TextRange};

use crate::index_cache::{IndexCache, IndexCacheError};
use crate::query_cache::SnapshotQueryCache;
use crate::snapshot::AnalysisSnapshot;
use crate::texture::TextureCatalog;
use index::{DocumentSnapshot, FileState, PreparedDocument};
use index::{FileIndexShard, LocalisationPreviewMap, PositionMap, WorkspaceIndex};
use index::{
    IndexSymbolFacts, SourceLoadContext, SourceReadJob, affected_fact_readers,
    build_file_state_with_ir, build_file_state_with_ir_and_facts, empty_file_state,
    load_source_files, position_ranges_for_state, prepare_document_snapshot_with_ir,
    prepare_document_snapshot_with_ir_and_facts, stabilize_symbol_dependent_files,
    staged_overlay_document, unparsed_document,
};
use vfs::ParseCache;
use vfs::scan::{
    collect_whitelisted_files, read_source_file, read_source_file_cancellable, record_scan_issue,
    source_priorities, stable_file_id,
};
use vfs::{
    DiskFileChange, DiskFileChangeKind, DocumentError, DocumentId, DocumentSource,
    LocalisationPreview, SourceFile, SourceFileId, SourceRoot, SourceRootId, SourceRootKind,
    TextChange, WorkspaceChange, WorkspaceError, WorkspaceScanFilters, WorkspaceScanIssue,
    WorkspaceScanIssueKind, WorkspaceScanLimits, WorkspaceScanReport, WorkspaceScanToken,
    localisation_previews_from_parsed,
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
    installed_caches: BTreeSet<SourceRootId>,
    /// Previews derived from scanned file states, preferred-language-filtered.
    /// Assembled into `localisation_previews` at commit time; never served
    /// directly so overlay-open files can be excluded per snapshot.
    scanned_localisation_previews: Arc<LocalisationPreviewMap>,
    /// Previews loaded from installed index caches.
    installed_localisation_previews: Arc<LocalisationPreviewMap>,
    localisation_previews: Arc<LocalisationPreviewMap>,
    query_cache: Arc<SnapshotQueryCache>,
    parse_cache: Option<ParseCache>,
    scan_filters: Arc<WorkspaceScanFilters>,
    scan_limits: WorkspaceScanLimits,
    preferred_localisation_languages: Arc<[String]>,
    completion_source_layers: Arc<[SourceRootKind]>,
    /// Lazily built asset catalog keyed by the live `roots` pointer; see
    /// [`AnalysisHost::texture_catalog`].
    texture_catalog: Arc<crate::texture::TextureCatalogCache>,
    /// Bumped every time the texture catalog is invalidated, so
    /// workspace-context fingerprints can distinguish catalog rebuilds whose
    /// `roots` key did not change (texture-only disk events).
    texture_catalog_generation: Arc<std::sync::atomic::AtomicU64>,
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
            installed_caches: BTreeSet::new(),
            scanned_localisation_previews: Arc::new(LocalisationPreviewMap::new()),
            installed_localisation_previews: Arc::new(LocalisationPreviewMap::new()),
            localisation_previews: Arc::new(LocalisationPreviewMap::new()),
            query_cache: Arc::new(SnapshotQueryCache::new()),
            parse_cache: None,
            scan_filters: Arc::new(WorkspaceScanFilters::default()),
            scan_limits: WorkspaceScanLimits::default(),
            preferred_localisation_languages: Arc::from([]),
            completion_source_layers: Arc::from([
                SourceRootKind::Project,
                SourceRootKind::Dependency,
                SourceRootKind::Vanilla,
            ]),
            texture_catalog: Arc::new(std::sync::Mutex::new(None)),
            texture_catalog_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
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
            let mut candidate = self.layer_index(
                states.values().map(|state| state.shard_handle()),
                &self.roots,
                &files,
            );
            candidate.resolve_priorities(&source_priorities(&self.roots, &files));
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
            let overlay_file_ids = overlay_source_file_ids(&preliminary_documents, &files);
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
                            prepare_document_snapshot_with_ir_and_facts(
                                &self.rules,
                                &self.profile,
                                &self.ir,
                                &facts,
                                &self.roots,
                                document,
                            ),
                        )
                    })
                    .collect(),
            );
            self.source_files = Arc::new(files);
            self.source_file_paths = Arc::new(source_file_paths(&self.source_files));
            self.file_states = Arc::new(final_states);
            let mut index = self.layer_index(
                self.file_states.values().map(|state| state.shard_handle()),
                &self.roots,
                &self.source_files,
            );
            index.resolve_priorities(&source_priorities(&self.roots, &self.source_files));
            self.index = Arc::new(index);
            self.installed_caches.clear();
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

    fn document_snapshot(
        &self,
        id: DocumentId,
        version: Option<i64>,
        text: String,
        source: DocumentSource,
        path: Option<AbsPath>,
    ) -> DocumentSnapshot {
        let preliminary = prepare_document_snapshot_with_ir(
            self.rules.as_ref(),
            self.profile.as_ref(),
            self.ir.as_ref(),
            &self.roots,
            unparsed_document(id, version, text, source, path),
        );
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
        let mut overlay_files = self.overlay_source_file_ids().collect::<BTreeSet<_>>();
        if preliminary.source == DocumentSource::Overlay
            && let Some(file_id) = preliminary
                .path
                .as_ref()
                .and_then(|path| self.source_file_paths.get(path).copied())
        {
            overlay_files.insert(file_id);
        }
        let facts =
            IndexSymbolFacts::with_overlay_files(&self.ir, &self.index, &overlays, &overlay_files);
        prepare_document_snapshot_with_ir_and_facts(
            self.rules.as_ref(),
            self.profile.as_ref(),
            self.ir.as_ref(),
            &facts,
            &self.roots,
            preliminary,
        )
    }

    /// Re-lowers parsed overlays against one candidate fact set. Overlay definitions can
    /// affect references and subtype gates in other open documents, so changing the overlay
    /// definition set must update those HIR snapshots atomically as well.
    fn relower_documents_with_overlay_facts(&mut self) {
        self.relower_documents_with_overlay_replay(None);
    }

    #[cfg(test)]
    pub(crate) fn audit_full_overlay_replay(&mut self) {
        let excluded = self.overlay_source_file_ids().collect::<BTreeSet<_>>();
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
        let excluded = self.overlay_source_file_ids().collect::<BTreeSet<_>>();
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

    fn document_contributes_symbol_facts(&self, document: &DocumentSnapshot) -> bool {
        document.hir().is_some_and(|hir| {
            !hir.definitions().is_empty() || !hir.definition_attributes().is_empty()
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
                self.installed_caches = BTreeSet::new();
                self.scanned_localisation_previews = Arc::new(LocalisationPreviewMap::new());
                self.installed_localisation_previews = Arc::new(LocalisationPreviewMap::new());
                self.localisation_previews = Arc::new(LocalisationPreviewMap::new());
            }
            WorkspaceChange::SetWorkspaceRoot(root) => self.workspace_root = root,
        }
        self.advance_revision();
    }

    fn advance_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
        self.revision_watch
            .store(self.revision, std::sync::atomic::Ordering::Release);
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
        self.revision = self.revision.saturating_add(1);
        self.revision_watch
            .store(self.revision, std::sync::atomic::Ordering::Release);
        self.query_cache.advance_documents(self.revision);
    }

    /// The originating host's current revision, visible from every clone.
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

    /// Installs a validated persistent index cache for any configured source root.
    ///
    /// The cached root may already be configured (a dependency with an explicit index): its
    /// identity must then match the configured root and the cache replaces live scanning for it.
    /// An unknown cached root (the Vanilla installation) is inserted at the front of the root
    /// order. The cache's rule hash is intentionally not required to match; it remains observable
    /// in metadata so the caller can decide whether to refresh.
    pub fn install_index_cache(&mut self, cache: IndexCache) -> Result<(), IndexCacheError> {
        self.install_index_caches([cache])
    }

    /// Installs several validated persistent index caches and rebuilds the combined workspace
    /// index only once.
    ///
    /// Cache validation and source-file collision checks happen before mutating the host. The
    /// input order is retained for root validation and the final source-priority calculation, so
    /// batching does not change the configured overlay semantics.
    pub fn install_index_caches(
        &mut self,
        caches: impl IntoIterator<Item = IndexCache>,
    ) -> Result<(), IndexCacheError> {
        let caches = caches.into_iter().collect::<Vec<_>>();
        if caches.is_empty() {
            return Ok(());
        }

        let mut roots = self.roots.to_vec();
        let mut files = BTreeMap::new();
        let mut shards = Vec::new();
        let mut cached_positions = PositionMap::new();
        let mut cached_previews = LocalisationPreviewMap::new();
        let mut cached_root_ids = BTreeSet::new();
        let mut replacements = self.cached_replacements.clone();
        let mut lazy_reference_sources =
            Vec::<(SourceRootId, Arc<crate::index_cache::ReferenceIndexStore>)>::new();

        for cache in caches {
            if cache.metadata().lsp_version != crate::LSP_VERSION {
                return Err(IndexCacheError::LspVersionMismatch {
                    cached: cache.metadata().lsp_version.clone(),
                    active: crate::LSP_VERSION.to_owned(),
                });
            }
            if cache.metadata().game_id != self.rules.game_id()
                || cache.metadata().game_id != self.profile.game_id
            {
                return Err(IndexCacheError::GameMismatch {
                    expected: self.profile.game_id.clone(),
                    actual: cache.metadata().game_id.clone(),
                });
            }
            if let Some(path) = cache.reference_source() {
                // Keyed by root so a reinstalled cache replaces its own lazy
                // store instead of accumulating one per install.
                lazy_reference_sources.push((
                    cache.root_id(),
                    Arc::new(crate::index_cache::ReferenceIndexStore::new(path)),
                ));
            }
            replacements.insert(cache.root_id(), cache.replacement_paths.clone());
            let (_, cached_root, cache_files, cached_index, cache_positions, mut cache_previews) =
                cache.into_parts();
            match roots.iter().find(|root| root.id == cached_root.id) {
                Some(configured) => {
                    if configured.kind != cached_root.kind {
                        return Err(IndexCacheError::InvalidData(format!(
                            "cached root kind {:?} does not match configured root {} for id {}",
                            cached_root.kind,
                            configured.path.display(),
                            cached_root.id.get()
                        )));
                    }
                    if !paths_match(&configured.path, &cached_root.path) {
                        return Err(IndexCacheError::InvalidData(format!(
                            "cached root path {} does not match configured root {}",
                            cached_root.path.display(),
                            configured.path.display()
                        )));
                    }
                    // The configured root keeps its caller-assigned order; only its index data
                    // is replaced.
                }
                None => {
                    for root in roots.iter() {
                        if root.kind == cached_root.kind
                            && cached_root.kind != SourceRootKind::Dependency
                        {
                            return Err(IndexCacheError::InvalidData(format!(
                                "a {:?} source root is already configured",
                                cached_root.kind
                            )));
                        }
                        let cached = dunce::simplified(&cached_root.path);
                        let configured = dunce::simplified(&root.path);
                        if cached.starts_with(configured) || configured.starts_with(cached) {
                            return Err(IndexCacheError::RootConflict {
                                root: cached_root.path.clone(),
                                configured: root.path.clone(),
                            });
                        }
                    }
                    if cached_root.kind == SourceRootKind::Vanilla {
                        roots.insert(0, cached_root.clone());
                    } else {
                        let insert_at = roots
                            .iter()
                            .position(|root| root.order > cached_root.order)
                            .unwrap_or(roots.len());
                        roots.insert(insert_at, cached_root.clone());
                    }
                }
            }
            if !cached_root_ids.insert(cached_root.id) {
                return Err(IndexCacheError::InvalidData(format!(
                    "duplicate cached source root id {}",
                    cached_root.id.get()
                )));
            }

            if let Some(file) = cache_files
                .values()
                .find(|file| !self.profile.allows_scan_file(file.logical_path.as_str()))
            {
                return Err(IndexCacheError::InvalidData(format!(
                    "cache file {} is outside the active profile scan whitelist",
                    file.logical_path.as_str()
                )));
            }
            let language = crate::snapshot::localisation_preview_target_language(
                &self.preferred_localisation_languages,
            );
            // A small set of translated names is part of the command vocabulary even
            // when the preview language differs from the document being edited.
            let command_values =
                crate::index_cache::command_name_ranges(&cached_index.shards, &self.rules)
                    .into_iter()
                    .filter_map(|key| {
                        let value = cache_previews.get(key)?;
                        (!vfs::preview_language_is_target(value.language.as_deref(), language))
                            .then(|| (key, value.clone()))
                    })
                    .collect::<Vec<_>>();
            cache_previews.retain_language(language);
            cache_previews.extend(command_values);
            for (id, file) in cache_files {
                let current_path = file.physical_path.clone();
                if let Some(previous) = files.insert(id, file) {
                    return Err(IndexCacheError::InvalidData(format!(
                        "file id collision between {} and {}",
                        previous.physical_path.display(),
                        current_path.display()
                    )));
                }
            }
            shards.extend(cached_index.shards.into_values());
            cached_positions.merge(cache_positions);
            cached_previews.merge(cache_previews);
        }

        for (id, file) in self.source_files.iter() {
            if let Some(cached) = files.insert(*id, file.clone()) {
                return Err(IndexCacheError::InvalidData(format!(
                    "file id collision between {} and {}",
                    cached.physical_path.display(),
                    file.physical_path.display()
                )));
            }
        }
        shards.extend(self.index.shards.values().cloned());
        // One combined build sets the case policy and derives the lookup maps together, so the
        // merged cache + workspace shards are not rebuilt twice.
        let overrides = self.directory_overrides_with_caches(&roots, &files, &replacements);
        let mut index =
            WorkspaceIndex::from_shards_in_layers(shards, overrides, &WorkspaceScanToken::new())
                .expect("an uncancelled index build cannot fail");
        // Source-file IDs were checked for collisions above, so the cached and existing position
        // keys are disjoint. Merge the existing snapshot positions in one pass: calling
        // `replace_position_ranges` once per Project file would repeatedly rebuild the
        // complete (often-million-entry) position map and turn cache installation quadratic.
        let cached_position_count = cached_positions.len();
        let existing_positions = self.index.position_ranges();
        let existing_position_count = existing_positions.len();
        let mut position_ranges = cached_positions;
        position_ranges.merge(existing_positions.clone());
        debug_assert_eq!(
            position_ranges.len(),
            cached_position_count.saturating_add(existing_position_count),
            "source-file collision validation should make position keys disjoint"
        );
        index.replace_all_position_ranges(position_ranges);
        let priorities = source_priorities(&roots, &files);
        index.resolve_priorities(&priorities);

        // A project can be scanned before the base game arrives. A newly
        // visible literal scope key can expose a save (and then a reference
        // in another file). Replay from retained project text before
        // publishing the combined index. Installed caches have no file states
        // and their source trees need not be available.
        let mut states = self.file_states.clone();
        if !self.ir.files.is_empty() && states.values().any(|s| s.symbol_facts_dependency) {
            let overlays = self
                .documents
                .values()
                .filter(|d| d.source == DocumentSource::Overlay)
                .filter(|d| !index.directory_overrides().hides_path(&roots, d.path()))
                .filter_map(|d| d.hir.clone())
                .collect::<Vec<_>>();
            let context = SourceLoadContext {
                limits: self.scan_limits,
                previous_files: &self.source_files,
                previous_states: &self.file_states,
                rules: &self.rules,
                profile: &self.profile,
                ir: Some(&self.ir),
                parse_cache: self.parse_cache.as_ref(),
                cancellation: &WorkspaceScanToken::new(),
                progress: None,
            };
            stabilize_symbol_dependent_files(
                &files,
                Arc::make_mut(&mut states),
                &mut index,
                &self.ir,
                &overlays,
                &overlay_source_file_ids(&self.documents, &files),
                &priorities,
                &context,
                None,
            )
            .map_err(|err| {
                IndexCacheError::InvalidData(format!(
                    "project facts after cache installation: {err}"
                ))
            })?;
            for (id, state) in states.iter() {
                if self
                    .file_states
                    .get(id)
                    .is_none_or(|old| !Arc::ptr_eq(old, state))
                {
                    index.replace_position_ranges(*id, position_ranges_for_state(state));
                }
            }
        }

        // Cache installation owns the preview identity of its files: drop any
        // scanned entries for them so the serving map never mixes the two
        // renderings per range, then rebuild the serving set.
        let installed_files = cached_previews
            .iter()
            .map(|((file_id, _), _)| file_id)
            .collect::<rustc_hash::FxHashSet<SourceFileId>>();
        let installed = {
            let mut installed = (*self.installed_localisation_previews).clone();
            installed.merge(cached_previews);
            Arc::new(installed)
        };
        {
            let scanned = Arc::make_mut(&mut self.scanned_localisation_previews);
            scanned.retain_files(|file_id| !installed_files.contains(&file_id));
        }
        self.roots = Arc::from(roots);
        self.source_files = Arc::new(files);
        self.source_file_paths = Arc::new(source_file_paths(&self.source_files));
        self.file_states = states;
        self.index = Arc::new(index);
        self.installed_localisation_previews = installed;
        self.rebuild_serving_localisation_previews();
        self.cached_replacements = replacements;
        self.installed_caches.extend(cached_root_ids);
        if !lazy_reference_sources.is_empty() {
            let mut sources = (*self.reference_sources).clone();
            for (root_id, store) in lazy_reference_sources {
                sources.insert(root_id, store);
            }
            self.reference_sources = Arc::new(sources);
        }
        self.advance_revision();
        self.relower_documents_with_overlay_facts();
        Ok(())
    }

    /// Assembles the target language's previews from the scanned file states.
    fn collect_scanned_localisation_previews(
        file_states: &BTreeMap<SourceFileId, Arc<FileState>>,
        preferred: &[String],
    ) -> LocalisationPreviewMap {
        let mut previews = LocalisationPreviewMap::new();
        for (file_id, state) in file_states {
            previews.replace_file_shared(
                *file_id,
                Self::scanned_entries_handle_for_state(state, preferred),
            );
        }
        previews
    }

    /// One file's preview entries under the target-language retention policy,
    /// shared with the state's own vector when possible: cached previews when
    /// the state carries them, otherwise a fresh extraction from the retained
    /// frontend; `None` when filtered out.
    fn scanned_entries_handle_for_state(
        state: &FileState,
        preferred: &[String],
    ) -> Option<Arc<Vec<(TextRange, LocalisationPreview)>>> {
        let target = crate::snapshot::localisation_preview_target_language(preferred);
        let mut entries = match (state.cached_localisation_previews.as_ref(), state.parsed()) {
            (Some(cached), _) => Arc::clone(cached),
            (None, Some(index::ParsedSource::Text(parsed))) => {
                Arc::new(localisation_previews_from_parsed(parsed))
            }
            (None, None) => return None,
        };
        LocalisationPreviewMap::retain_file_language(&mut entries, target);
        (!entries.is_empty()).then_some(entries)
    }

    /// Rebuilds the serving preview map from the installed and scanned sets,
    /// excluding files whose current text lives in an open overlay document.
    /// Installed entries win on duplicate ranges (cache install owns those
    /// files' identity once it has replaced their scanned states).
    fn rebuild_serving_localisation_previews(&mut self) {
        let mut merged = (*self.scanned_localisation_previews).clone();
        let overlay_files = self
            .overlay_source_file_ids()
            .collect::<rustc_hash::FxHashSet<_>>();
        merged.retain_files(|file_id| !overlay_files.contains(&file_id));
        merged.merge((*self.installed_localisation_previews).clone());
        self.localisation_previews = Arc::new(merged);
    }

    /// Refreshes one file's serving entries after its overlay state changed.
    /// An open overlay must not serve scan-derived text; a closed one restores
    /// the scanned entries (other documents for the same path still suppress).
    fn refresh_serving_previews_for_file(&mut self, file_id: SourceFileId) {
        let still_overlaid = self.documents.values().any(|document| {
            document.source == DocumentSource::Overlay
                && document
                    .path
                    .as_ref()
                    .and_then(|path| self.source_file_paths.get(path))
                    .is_some_and(|overlay_file| *overlay_file == file_id)
        });
        let serving = Arc::make_mut(&mut self.localisation_previews);
        if still_overlaid {
            serving.remove_file(file_id);
        } else {
            let handle = self
                .scanned_localisation_previews
                .file_entries_handle(file_id);
            serving.replace_file_shared(file_id, handle);
        }
    }

    /// Returns the source files whose live text currently lives in an open
    /// overlay document.
    fn overlay_source_file_ids(&self) -> impl Iterator<Item = SourceFileId> + '_ {
        self.documents
            .values()
            .filter(|document| document.source == DocumentSource::Overlay)
            .filter_map(|document| document.path.as_ref())
            .filter_map(|path| self.source_file_paths.get(path).copied())
    }

    /// Scans all configured roots in stable order and atomically refreshes source files and shards.
    pub fn refresh_source_roots(&mut self) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits(self.scan_limits)
    }

    /// Scans configured roots while cooperatively observing `cancellation`.
    pub fn refresh_source_roots_cancellable(
        &mut self,
        cancellation: &WorkspaceScanToken,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits_and_cancellation(self.scan_limits, cancellation, None)
    }

    /// Scans configured roots while cooperatively observing `cancellation`, invoking `progress`
    /// with `(completed, total)` source files so long-running background work can be surfaced.
    pub fn refresh_source_roots_cancellable_with_progress(
        &mut self,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits_and_cancellation(
            self.scan_limits,
            cancellation,
            progress,
        )
    }

    /// Scans all configured roots with explicit resource limits.
    pub fn refresh_source_roots_with_limits(
        &mut self,
        limits: WorkspaceScanLimits,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits_and_cancellation(
            limits,
            &WorkspaceScanToken::new(),
            None,
        )
    }

    /// Scans configured roots with explicit resource limits and cooperative cancellation.
    pub fn refresh_source_roots_with_limits_and_cancellation(
        &mut self,
        limits: WorkspaceScanLimits,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        cancellation.checkpoint()?;
        let mut files: BTreeMap<SourceFileId, SourceFile> = BTreeMap::new();
        let mut file_states: BTreeMap<SourceFileId, Arc<FileState>> = BTreeMap::new();
        let mut source_jobs = Vec::new();
        let mut report = WorkspaceScanReport::default();
        for root in self.roots.iter() {
            cancellation.checkpoint()?;
            if self.installed_caches.contains(&root.id) {
                continue;
            }
            report.scanned_roots.push(root.id);
            let mut paths = Vec::new();
            collect_whitelisted_files(
                &root.path,
                self.profile.as_ref(),
                self.scan_filters.as_ref(),
                limits,
                &mut report,
                &mut paths,
                cancellation,
            )?;
            paths.sort_by(|left, right| left.0.cmp(&right.0));
            for (logical, physical) in paths {
                cancellation.checkpoint()?;
                let id = SourceFileId::new(stable_file_id(root.id, &logical));
                let Some((category_id, category_parser, category_resolution)) =
                    self.active_category(&logical)
                else {
                    vfs::scan::record_scan_exclusion(
                        &mut report,
                        limits,
                        vfs::WorkspaceScanIssueKind::Unclassified,
                        physical.as_path().to_path_buf(),
                        "no active rule category classifies this file".to_owned(),
                    );
                    continue;
                };
                let source_file = SourceFile {
                    id,
                    root_id: root.id,
                    physical_path: physical.clone(),
                    logical_path: logical,
                    category_id: Some(category_id),
                    resolution: category_resolution,
                };
                // Opaque resources participate in path/overlay resolution, but have no
                // text parser or semantic state. In particular, do not read binary assets as
                // UTF-8 just to manufacture an empty shard for them.
                if matches!(&category_parser, ParserKind::Asset) {
                    let file_for_state = source_file.clone();
                    if let Some(existing) = files.insert(id, source_file) {
                        return Err(WorkspaceError::FileIdCollision {
                            first: existing.physical_path,
                            second: physical,
                        });
                    }
                    let file_revision = self
                        .file_states
                        .get(&id)
                        .map_or(0, |state| state.revision().saturating_add(1));
                    let state = match self.file_states.get(&id) {
                        Some(previous)
                            if self.source_files.get(&id) == Some(&file_for_state)
                                && previous.source().is_empty() =>
                        {
                            Arc::clone(previous)
                        }
                        _ => Arc::new(empty_file_state(&file_for_state, file_revision)),
                    };
                    file_states.insert(id, state);
                    report.indexed_files = report.indexed_files.saturating_add(1);
                    continue;
                }
                source_jobs.push(SourceReadJob {
                    file: source_file,
                    physical_path: physical,
                    // Closed files never retain scan frontends: shards and
                    // position ranges are extracted during the scan, and the
                    // diagnostics pass reparses/lowerers transiently per file.
                    // This keeps the peak resident set bounded by steady index
                    // structures instead of every file's CST+HIR at once.
                    retain_frontend: false,
                });
            }
        }
        let source_context = SourceLoadContext {
            limits,
            previous_files: self.source_files.as_ref(),
            previous_states: self.file_states.as_ref(),
            rules: self.rules.as_ref(),
            profile: self.profile.as_ref(),
            ir: Some(self.ir.as_ref()),
            parse_cache: self.parse_cache.as_ref(),
            cancellation,
            progress,
        };
        load_source_files(
            source_jobs,
            &mut files,
            &mut file_states,
            &mut report,
            &source_context,
        )?;
        cancellation.checkpoint()?;
        let mut shards = file_states
            .values()
            .map(|state| state.shard_handle())
            .collect::<Vec<_>>();
        if !self.installed_caches.is_empty() {
            for (id, cached) in self
                .source_files
                .iter()
                .filter(|(_, file)| self.installed_caches.contains(&file.root_id))
            {
                if let Some(existing) = files.insert(*id, cached.clone()) {
                    return Err(WorkspaceError::FileIdCollision {
                        first: existing.physical_path,
                        second: cached.physical_path.clone(),
                    });
                }
            }
            shards.extend(
                self.index
                    .shards
                    .iter()
                    .filter(|(id, _)| {
                        self.source_files
                            .get(id)
                            .is_some_and(|file| self.installed_caches.contains(&file.root_id))
                    })
                    .map(|(_, shard)| shard.clone()),
            );
        }
        let overrides = self.directory_overrides(&self.roots, &files);
        let mut index = WorkspaceIndex::from_shards_in_layers(shards, overrides, cancellation)?;
        let priorities = source_priorities(&self.roots, &files);
        index.resolve_priorities_cancellable(&priorities, cancellation)?;
        if !self.ir.files.is_empty() {
            // First-pass HIR discovers ordinary definitions. Template payloads can introduce
            // further symbols; replay until the exact symbol facts stabilize so references
            // in other files see them before committing the new workspace.
            let overlays = self
                .documents
                .values()
                .filter(|document| document.source == DocumentSource::Overlay)
                .filter(|document| {
                    !index
                        .directory_overrides()
                        .hides_path(&self.roots, document.path())
                })
                .filter_map(|document| document.hir.clone())
                .collect::<Vec<_>>();
            let overlay_file_ids = overlay_source_file_ids(&self.documents, &files);
            stabilize_symbol_dependent_files(
                &files,
                &mut file_states,
                &mut index,
                &self.ir,
                &overlays,
                &overlay_file_ids,
                &priorities,
                &source_context,
                None,
            )?;
        }
        // The candidate now contains the final shards and resolved symbol facts;
        // it can serve queries without rebuilding the same lookup maps again.
        let mut position_ranges = self.index.position_ranges().clone();
        position_ranges.retain_files(|file_id| {
            files.contains_key(&file_id) && !file_states.contains_key(&file_id)
        });
        for (file_id, state) in &file_states {
            position_ranges.extend(
                position_ranges_for_state(state)
                    .into_iter()
                    .map(|(range, position)| ((*file_id, range), position)),
            );
        }
        index.replace_all_position_ranges(position_ranges);
        cancellation.checkpoint()?;
        self.source_files = Arc::new(files);
        self.source_file_paths = Arc::new(source_file_paths(&self.source_files));
        self.retain_position_ranges(&mut index, &self.source_files);
        self.file_states = Arc::new(file_states);
        self.scanned_localisation_previews = Arc::new(Self::collect_scanned_localisation_previews(
            &self.file_states,
            &self.preferred_localisation_languages,
        ));
        self.rebuild_serving_localisation_previews();
        self.index = Arc::new(index);
        self.scan_report = Arc::new(report.clone());
        self.advance_revision();
        self.relower_documents_with_overlay_facts();
        Ok(report)
    }

    /// Applies a batch of Project/Dependency disk events with one atomic snapshot commit.
    ///
    /// Only changed file states and their index shards are rebuilt. Open overlays remain intact,
    /// and a persistent Vanilla root is never read or watched through this path.
    pub fn apply_disk_file_changes(
        &mut self,
        changes: &[DiskFileChange],
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.apply_disk_file_changes_cancellable(changes, &WorkspaceScanToken::new())
    }

    /// Reject unrelated watcher traffic before it can block snapshot requests.
    pub fn watches_disk_change(&self, path: &AbsPath) -> bool {
        if self.is_descriptor(Some(path))
            || self.source_file_paths.contains_key(path)
            || path
                .extension()
                .is_some_and(|ext| TextureCatalog::is_catalog_extension(&ext.to_string_lossy()))
        {
            return true;
        }
        self.roots
            .iter()
            .filter(|root| {
                matches!(
                    root.kind,
                    SourceRootKind::Project | SourceRootKind::Dependency
                )
            })
            .filter_map(|root| path.strip_prefix(&root.path).ok())
            .any(|relative| {
                let relative = relative.to_string_lossy().replace('\\', "/");
                self.profile.allows_scan_file(&relative)
                    && !self.scan_filters.ignores_file(&relative)
            })
    }

    /// Applies targeted disk events while cooperatively observing `cancellation`.
    pub fn apply_disk_file_changes_cancellable(
        &mut self,
        changes: &[DiskFileChange],
        cancellation: &WorkspaceScanToken,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        cancellation.checkpoint()?;
        if changes.iter().any(|change| {
            self.is_descriptor(Some(&change.path))
                || self
                    .index
                    .directory_overrides()
                    .hides_path(&self.roots, Some(&change.path))
        }) {
            // The entire lower layer can become visible again. Preserve the
            // scan's atomic commit and cancellation semantics.
            return self.refresh_source_roots_cancellable(cancellation);
        }
        if changes.iter().any(|change| {
            change.path.extension().is_some_and(|extension| {
                TextureCatalog::is_catalog_extension(&extension.to_string_lossy())
            })
        }) {
            self.invalidate_texture_catalog();
        }
        let limits = self.scan_limits;
        let mut files = self.source_files.as_ref().clone();
        let mut paths = self.source_file_paths.as_ref().clone();
        let mut file_states = self.file_states.as_ref().clone();
        let mut index = self.index.as_ref().clone();
        let mut report = WorkspaceScanReport::default();
        let mut changed = false;
        let mut preview_files: Vec<SourceFileId> = Vec::new();
        let mut changed_semantic_files = BTreeSet::new();

        for change in changes {
            cancellation.checkpoint()?;
            let Some(root) = self
                .roots
                .iter()
                .filter(|root| {
                    matches!(
                        root.kind,
                        SourceRootKind::Project | SourceRootKind::Dependency
                    )
                })
                .filter(|root| change.path.starts_with(&root.path))
                .max_by_key(|root| root.path.as_os_str().len())
            else {
                continue;
            };
            let relative = change
                .path
                .strip_prefix(&root.path)
                .map_err(|_| {
                    WorkspaceError::InvalidLogicalPath(change.path.as_path().to_path_buf())
                })?
                .to_string_lossy()
                .replace('\\', "/");
            let logical = LogicalPath::parse(&relative).map_err(|_| {
                WorkspaceError::InvalidLogicalPath(change.path.as_path().to_path_buf())
            })?;
            if !self.profile.allows_scan_file(logical.as_str()) {
                continue;
            }
            let ignored = self.scan_filters.ignores_file(logical.as_str());
            if ignored && change.kind != DiskFileChangeKind::Deleted {
                continue;
            }
            let id = SourceFileId::new(stable_file_id(root.id, &logical));
            report.discovered_files = report.discovered_files.saturating_add(1);

            let missing = match fs::symlink_metadata(&change.path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    record_scan_issue(
                        &mut report,
                        limits,
                        WorkspaceScanIssueKind::SymlinkSkipped,
                        change.path.as_path().to_path_buf(),
                        "symbolic links are not followed during targeted disk updates".to_owned(),
                    );
                    continue;
                }
                Ok(metadata) => !metadata.is_file(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => {
                    record_scan_issue(
                        &mut report,
                        limits,
                        WorkspaceScanIssueKind::MetadataUnreadable,
                        change.path.as_path().to_path_buf(),
                        error.to_string(),
                    );
                    continue;
                }
            };
            if change.kind == DiskFileChangeKind::Deleted || missing {
                if files.remove(&id).is_some() {
                    paths.remove(&change.path);
                    file_states.remove(&id);
                    let priorities = source_priorities(&self.roots, &files);
                    index.remove_shard_resolved(id, &priorities);
                    index.remove_position_ranges(id);
                    changed_semantic_files.insert(id);
                    preview_files.push(id);
                    changed = true;
                }
                continue;
            }

            let Some((category_id, category_parser, category_resolution)) =
                self.active_category(&logical)
            else {
                if files.remove(&id).is_some() {
                    paths.remove(&change.path);
                    file_states.remove(&id);
                    let priorities = source_priorities(&self.roots, &files);
                    index.remove_shard_resolved(id, &priorities);
                    index.remove_position_ranges(id);
                    changed_semantic_files.insert(id);
                    preview_files.push(id);
                    changed = true;
                }
                continue;
            };
            let source_file = SourceFile {
                id,
                root_id: root.id,
                physical_path: change.path.clone(),
                logical_path: logical,
                category_id: Some(category_id),
                resolution: category_resolution,
            };
            if let Some(existing) = files.get(&id)
                && existing.physical_path != source_file.physical_path
            {
                return Err(WorkspaceError::FileIdCollision {
                    first: existing.physical_path.clone(),
                    second: source_file.physical_path,
                });
            }
            let text = if matches!(&category_parser, ParserKind::Asset) {
                None
            } else {
                let Some(text) = read_source_file_cancellable(
                    &change.path,
                    limits,
                    &mut report,
                    cancellation,
                    self.profile.source_encoding,
                )?
                else {
                    continue;
                };
                Some(text)
            };
            if files.get(&id) == Some(&source_file)
                && file_states
                    .get(&id)
                    .is_some_and(|state| text.as_deref().is_none_or(|text| state.source() == text))
            {
                continue;
            }
            let file_revision = file_states
                .get(&id)
                .map_or(0, |state| state.revision().saturating_add(1));
            let has_text = text.is_some();
            let state = Arc::new(match text {
                Some(text) => {
                    let state = build_file_state_with_ir(
                        &source_file,
                        text,
                        file_revision,
                        self.rules.as_ref(),
                        self.profile.as_ref(),
                        self.ir.as_ref(),
                        self.parse_cache.as_ref(),
                    );
                    // Same retention policy as the scan: extract positions,
                    // then drop the frontend so closed files never hold a
                    // CST/HIR tree. The index map keeps the only copy.
                    index.replace_position_ranges(id, position_ranges_for_state(&state));
                    state.cache_only()
                }
                None => empty_file_state(&source_file, file_revision),
            });
            files.insert(id, source_file);
            paths.insert(change.path.clone(), id);
            file_states.insert(id, Arc::clone(&state));
            if has_text {
                changed_semantic_files.insert(id);
            }
            preview_files.push(id);
            let priorities = source_priorities(&self.roots, &files);
            index.replace_shard_resolved(state.shard_handle(), &priorities);
            report.indexed_files = report.indexed_files.saturating_add(1);
            changed = true;
        }

        cancellation.checkpoint()?;
        if changed {
            if preview_files
                .iter()
                .any(|id| files.contains_key(id) != self.source_files.contains_key(id))
            {
                let overrides = self.directory_overrides(&self.roots, &files);
                let priorities = source_priorities(&self.roots, &files);
                changed_semantic_files.extend(index.rebind_sources(
                    overrides,
                    &priorities,
                    cancellation,
                )?);
            }
            if !changed_semantic_files.is_empty() && !self.ir.files.is_empty() {
                let priorities = source_priorities(&self.roots, &files);
                index.resolve_priorities_cancellable(&priorities, cancellation)?;
                let overlays = self
                    .documents
                    .values()
                    .filter(|document| document.source == DocumentSource::Overlay)
                    .filter(|document| {
                        !index
                            .directory_overrides()
                            .hides_path(&self.roots, document.path())
                    })
                    .filter_map(|document| document.hir.clone())
                    .collect::<Vec<_>>();
                let affected = affected_fact_readers(
                    &file_states,
                    &self.index,
                    &index,
                    &changed_semantic_files,
                );
                for id in &affected {
                    cancellation.checkpoint()?;
                    let (Some(file), Some(previous)) = (files.get(id), file_states.get(id)) else {
                        continue;
                    };
                    if !previous.symbol_facts_dependency {
                        continue;
                    }
                    let state = build_file_state_with_ir(
                        file,
                        previous.source().to_owned(),
                        previous.revision(),
                        &self.rules,
                        &self.profile,
                        &self.ir,
                        self.parse_cache.as_ref(),
                    )
                    .cache_only();
                    index.replace_shard_resolved(state.shard_handle(), &priorities);
                    file_states.insert(*id, Arc::new(state));
                }
                let overlay_file_ids = overlay_source_file_ids(&self.documents, &files);
                let context = SourceLoadContext {
                    limits,
                    previous_files: &self.source_files,
                    previous_states: &self.file_states,
                    rules: &self.rules,
                    profile: &self.profile,
                    ir: Some(&self.ir),
                    parse_cache: self.parse_cache.as_ref(),
                    cancellation,
                    progress: None,
                };
                stabilize_symbol_dependent_files(
                    &files,
                    &mut file_states,
                    &mut index,
                    &self.ir,
                    &overlays,
                    &overlay_file_ids,
                    &priorities,
                    &context,
                    Some(&affected),
                )?;
                for (id, state) in &file_states {
                    if self
                        .file_states
                        .get(id)
                        .is_none_or(|old| !Arc::ptr_eq(old, state))
                    {
                        index.replace_position_ranges(*id, position_ranges_for_state(state));
                    }
                }
            }
            self.retain_position_ranges(&mut index, &files);
            self.source_files = Arc::new(files);
            self.source_file_paths = Arc::new(paths);
            self.file_states = Arc::new(file_states);
            {
                let scanned = Arc::make_mut(&mut self.scanned_localisation_previews);
                for id in &preview_files {
                    let entries = self.file_states.get(id).and_then(|state| {
                        Self::scanned_entries_handle_for_state(
                            state,
                            &self.preferred_localisation_languages,
                        )
                    });
                    scanned.replace_file_shared(*id, entries);
                }
            }
            for id in &preview_files {
                self.refresh_serving_previews_for_file(*id);
            }
            self.index = Arc::new(index);
            self.scan_report = Arc::new(report.clone());
            self.advance_revision();
            self.relower_documents_with_overlay_facts();
        }
        Ok(report)
    }

    fn retain_position_ranges(
        &self,
        index: &mut WorkspaceIndex,
        source_files: &BTreeMap<SourceFileId, SourceFile>,
    ) {
        // Project files always have resident state text, and the LSP range
        // conversions prefer the text branch (see `location_range_to_lsp`),
        // so their position-table entries are never consulted — dropping them
        // saves ~24 bytes per indexed symbol (~44 MiB on a ~8k-file mod).
        // Vanilla/Dependency roots keep theirs: cache builds read the table to
        // write `navigation_positions`, and installed files have no text to
        // derive positions from. Unknown roots are kept conservatively.
        let roots = &self.roots;
        index.position_ranges.retain_files(|file_id| {
            source_files.get(&file_id).is_none_or(|file| {
                roots
                    .iter()
                    .find(|root| root.id == file.root_id)
                    .is_none_or(|root| root.kind != SourceRootKind::Project)
            })
        });
    }

    /// Returns a mutable workspace index for targeted shard replacement.
    pub fn replace_index_shard(&mut self, shard: FileIndexShard) {
        let file_id = shard.file_id;
        let priorities = source_priorities(&self.roots, &self.source_files);
        let shard = Arc::new(shard);
        Arc::make_mut(&mut self.index).replace_shard_resolved(Arc::clone(&shard), &priorities);
        Arc::make_mut(&mut self.index).remove_position_ranges(file_id);
        if let Some(previous) = self.file_states.get(&file_id) {
            let mut replacement = previous.as_ref().clone();
            replacement.shard = Arc::clone(&shard);
            Arc::make_mut(&mut self.index)
                .replace_position_ranges(file_id, position_ranges_for_state(&replacement));
            Arc::make_mut(&mut self.file_states).insert(file_id, Arc::new(replacement));
        }
        self.advance_revision();
    }

    /// Opens a document overlay with a complete initial text.
    pub fn open_document(
        &mut self,
        id: DocumentId,
        version: i64,
        text: String,
        path: Option<AbsPath>,
    ) -> Result<(), DocumentError> {
        if self
            .documents
            .get(&id)
            .is_some_and(|document| document.source == DocumentSource::Overlay)
        {
            return Err(DocumentError::AlreadyOpen(id));
        }
        let document = self.document_snapshot(
            id.clone(),
            Some(version),
            text,
            DocumentSource::Overlay,
            path,
        );
        let declares_dynamic_definitions = self.document_declares_dynamic_definitions(&document)
            || self.hides_indexed_templates(&document);
        let contributes_symbol_facts = self.document_contributes_symbol_facts(&document);
        let overlay_file = document
            .path
            .as_ref()
            .and_then(|path| self.source_file_paths.get(path).copied());
        let descriptor = self.is_descriptor(document.path());
        Arc::make_mut(&mut self.documents).insert(id.clone(), document);
        if contributes_symbol_facts {
            self.relower_documents_with_overlay_facts();
        }
        // The overlay now owns this file's live text; scan-derived previews
        // must stop serving until the document closes.
        if let Some(file_id) = overlay_file {
            self.refresh_serving_previews_for_file(file_id);
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    /// Stages the latest overlay text without parsing it.
    ///
    /// A worker can call [`AnalysisSnapshot::prepare_document`] on the resulting snapshot and
    /// return the candidate to [`Self::commit_prepared_document`].
    pub fn stage_open_document(
        &mut self,
        id: DocumentId,
        version: i64,
        text: String,
        path: Option<AbsPath>,
    ) -> Result<(), DocumentError> {
        if self
            .documents
            .get(&id)
            .is_some_and(|document| document.source == DocumentSource::Overlay)
        {
            return Err(DocumentError::AlreadyOpen(id));
        }
        let document = staged_overlay_document(id.clone(), version, text, path);
        let hides_templates = self.hides_indexed_templates(&document);
        let descriptor = self.is_descriptor(document.path());
        Arc::make_mut(&mut self.documents).insert(id, document);
        // The unparsed overlay already hides any disk-backed definition at this path. Rebuild
        // other open documents without that outgoing disk fact until the prepared HIR commits.
        self.relower_documents_with_overlay_facts();
        // Staging swaps in an unparsed overlay snapshot: only document state
        // changes, so index-derived cache entries must survive. A full advance
        // here would wipe the index domain on every document open and starve
        // workspace-wide passes still reading the previous revision.
        self.advance_document_revision(descriptor);
        if hides_templates {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    /// Stages a complete newer overlay text without parsing it.
    pub fn stage_document_text(
        &mut self,
        id: &DocumentId,
        version: i64,
        text: String,
    ) -> Result<(), DocumentError> {
        let Some(current) = self.documents.get(id) else {
            return Err(DocumentError::NotOpen(id.clone()));
        };
        if current.source != DocumentSource::Overlay {
            return Err(DocumentError::NotOpen(id.clone()));
        }
        let current_version = current.version.unwrap_or(version);
        if version <= current_version {
            return Err(DocumentError::StaleVersion {
                document: id.clone(),
                current: current_version,
                received: version,
            });
        }
        // Staging removes the outgoing HIR while keeping its index file
        // hidden. Further edits to already-staged text change no facts until
        // a prepared HIR commits, so other overlays need no repeated replay.
        let declares_dynamic_definitions = self.document_declares_dynamic_definitions(current);
        let contributes_symbol_facts =
            current.hir().is_some() && self.document_contributes_symbol_facts(current);
        let document = staged_overlay_document(id.clone(), version, text, current.path.clone());
        let mut affected = index::affected_overlay_fact_readers(
            &self.documents,
            &current.hir().into_iter().collect::<Vec<_>>(),
        );
        affected.insert(id.clone());
        let descriptor = self.is_descriptor(document.path());
        Arc::make_mut(&mut self.documents).insert(id.clone(), document);
        if contributes_symbol_facts {
            self.relower_documents_with_overlay_replay(Some(index::OverlayReplay {
                symbols: self.snapshot().overlay_symbol_memo(),
                affected,
                prepared_base: None,
            }));
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    /// Commits a worker-prepared document only while its exact staged text/version is current.
    pub fn commit_prepared_document(&mut self, prepared: PreparedDocument) -> bool {
        let id = prepared.document.id.clone();
        let Some(current) = self.documents.get(&id) else {
            return false;
        };
        let matches_current = current.source == DocumentSource::Overlay
            && current.version == prepared.document.version
            && current.text == prepared.document.text
            && current.path == prepared.document.path;
        if !matches_current {
            return false;
        }
        // Definition-derived query results depend on the dynamic-definition set,
        // so a commit that declares one must invalidate them even though plain
        // document entries advance with the revision below.
        let declares_dynamic_definitions =
            self.document_declares_dynamic_definitions(&prepared.document);
        let contributes_symbol_facts = self.document_contributes_symbol_facts(&prepared.document);
        let mut affected = index::affected_overlay_fact_readers(
            &self.documents,
            &prepared.document.hir().into_iter().collect::<Vec<_>>(),
        );
        affected.insert(id.clone());
        let prepared_base = prepared
            .has_base_hir(&self.ir, &self.rules, &self.profile, &self.roots)
            .then(|| id.clone());
        if prepared_base.is_some() {
            Arc::make_mut(&mut self.prepared_bases).insert(id.clone(), prepared.clone());
        }
        Arc::make_mut(&mut self.documents).insert(id, prepared.document);
        if contributes_symbol_facts || !self.ir.files.is_empty() {
            self.relower_documents_with_overlay_replay(Some(index::OverlayReplay {
                symbols: self.snapshot().overlay_symbol_memo(),
                affected,
                prepared_base,
            }));
        }
        // Only the overlay document map changes here, so index-derived cache
        // entries stay valid; a full advance would wipe them on every
        // keystroke's parse commit and defeat the index cache domain.
        self.advance_document_revision(false);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        true
    }

    /// Applies all changes from one `didChange` notification atomically.
    pub fn apply_document_changes(
        &mut self,
        id: &DocumentId,
        version: i64,
        changes: &[TextChange],
    ) -> Result<(), DocumentError> {
        let Some(current) = self.documents.get(id) else {
            return Err(DocumentError::NotOpen(id.clone()));
        };
        if current.source != DocumentSource::Overlay {
            return Err(DocumentError::NotOpen(id.clone()));
        }
        let current_version = current.version.unwrap_or(version);
        if version <= current_version {
            return Err(DocumentError::StaleVersion {
                document: id.clone(),
                current: current_version,
                received: version,
            });
        }

        let mut text = current.text().to_owned();
        for change in changes {
            if let Some(range) = change.range {
                let start = usize::try_from(range.start()).ok();
                let end = usize::try_from(range.end()).ok();
                let valid = start
                    .zip(end)
                    .is_some_and(|(start, end)| start <= end && text.get(start..end).is_some());
                if !valid {
                    return Err(DocumentError::InvalidRange {
                        document: id.clone(),
                        range,
                    });
                }
                if let (Some(start), Some(end)) = (start, end) {
                    text.replace_range(start..end, &change.text);
                }
            } else {
                text = change.text.clone();
            }
        }

        let path = current.path.clone();
        let previous_declared = self.document_declares_dynamic_definitions(current);
        let previous_contributes = self.document_contributes_symbol_facts(current);
        let document = self.document_snapshot(
            id.clone(),
            Some(version),
            text,
            DocumentSource::Overlay,
            path,
        );
        let declares_dynamic_definitions =
            previous_declared || self.document_declares_dynamic_definitions(&document);
        let contributes_symbol_facts =
            previous_contributes || self.document_contributes_symbol_facts(&document);
        let descriptor = self.is_descriptor(document.path());
        Arc::make_mut(&mut self.documents).insert(id.clone(), document);
        if contributes_symbol_facts {
            self.relower_documents_with_overlay_facts();
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    // Disk candidates can be reopened on demand. Bound their combined source
    // size as well as count, always keeping the document just requested.
    fn cache_disk_document(&mut self, document: DocumentSnapshot) {
        const MAX_DOCUMENTS: usize = 8;
        const MAX_BYTES: usize = 1024 * 1024;
        let mut remaining = MAX_DOCUMENTS - 1;
        let mut bytes = MAX_BYTES.saturating_sub(document.text.len());
        let documents = Arc::make_mut(&mut self.documents);
        documents.remove(&document.id);
        documents.retain(|_, doc| {
            if doc.source == DocumentSource::Overlay {
                return true;
            }
            if remaining == 0 || doc.text.len() > bytes {
                return false;
            }
            remaining -= 1;
            bytes -= doc.text.len();
            true
        });
        documents.insert(document.id.clone(), document);
    }

    /// Closes an overlay and restores its current disk candidate when available.
    pub fn close_document(&mut self, id: &DocumentId) -> Result<(), DocumentError> {
        Arc::make_mut(&mut self.prepared_bases).remove(id);
        let Some(current) = self.documents.get(id) else {
            return Err(DocumentError::NotOpen(id.clone()));
        };
        if current.source != DocumentSource::Overlay {
            return Err(DocumentError::NotOpen(id.clone()));
        }
        let descriptor = self.is_descriptor(current.path());
        let path = current.path.clone();
        // Closing a declaring overlay changes the dynamic-definition set just
        // like editing one; the restored index candidate counts too (an edit
        // that removed every definition must still invalidate).
        let mut declares_dynamic_definitions = self.document_declares_dynamic_definitions(current)
            || self.hides_indexed_templates(current);
        let contributes_symbol_facts = self.document_contributes_symbol_facts(current);
        let overlay_file = current
            .path
            .as_ref()
            .and_then(|path| self.source_file_paths.get(path).copied());
        Arc::make_mut(&mut self.documents).remove(id);
        self.snapshot().overlay_symbol_memo().clear();
        if let Some(path) = path {
            let mut report = WorkspaceScanReport::default();
            if let Some(text) = read_source_file(
                &path,
                self.scan_limits,
                &mut report,
                self.profile.source_encoding,
            ) {
                let document = self.document_snapshot(
                    id.clone(),
                    None,
                    text,
                    DocumentSource::Disk,
                    Some(path),
                );
                declares_dynamic_definitions |=
                    self.document_declares_dynamic_definitions(&document);
                self.cache_disk_document(document);
            }
        }
        if contributes_symbol_facts {
            self.relower_documents_with_overlay_facts();
        }
        // With the overlay gone the scan-derived previews for this file may
        // serve again (unless another overlay still owns the path).
        if let Some(file_id) = overlay_file {
            self.refresh_serving_previews_for_file(file_id);
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    /// Opens a disk-backed document on demand for a request that addresses a
    /// scanned file no editor ever opened (external clients passes bare paths,
    /// and the editor's decoded views open the `pdcloc://` twin instead of the
    /// `file://` URI). The entry mirrors what [`Self::close_document`] leaves
    /// behind, so a later `didOpen` of the same URI still succeeds. Returns
    /// `false` when the document is already open, the path was never scanned,
    /// or the file no longer reads.
    pub fn open_disk_document(&mut self, id: DocumentId, path: AbsPath) -> bool {
        if self.documents.contains_key(&id) || !self.source_file_paths.contains_key(&path) {
            return false;
        }
        let mut report = WorkspaceScanReport::default();
        let Some(text) = read_source_file(
            &path,
            self.scan_limits,
            &mut report,
            self.profile.source_encoding,
        ) else {
            return false;
        };
        let document =
            self.document_snapshot(id.clone(), None, text, DocumentSource::Disk, Some(path));
        let declares_dynamic_definitions = self.document_declares_dynamic_definitions(&document);
        self.cache_disk_document(document);
        self.advance_document_revision(false);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        true
    }

    /// An empty or not-yet-parsed overlay can remove the first registration
    /// of a name. Its disk shard still exists when the frontend was evicted.
    fn hides_indexed_templates(&self, document: &DocumentSnapshot) -> bool {
        document
            .path
            .as_ref()
            .and_then(|path| self.source_file_paths.get(path))
            .and_then(|file| self.index.shard(*file))
            .is_some_and(|shard| !shard.dynamic_definitions.is_empty())
    }

    /// True when the document's HIR declares a definition of a
    /// dynamic-definition kind (scripted triggers, effects, ...).
    ///
    /// Commits and closes of such documents move the definitions cache domain;
    /// documents that only call scripted definitions leave it untouched, so
    /// workspace-scale dynamic reports survive ordinary edits. An unparsed
    /// staged document reports false — the caller decides how to treat the
    /// document it is replacing.
    fn document_declares_dynamic_definitions(&self, document: &DocumentSnapshot) -> bool {
        document.hir().is_some_and(|hir| {
            hir.definitions().iter().any(|definition| {
                self.rules
                    .dynamic_definition_context(&definition.kind)
                    .is_some()
            })
        })
    }

    /// Captures an immutable query view.
    #[must_use]
    /// Evicts the retained CST/HIR frontends of source files, keeping source
    /// text, index shards, and cached positions.
    ///
    /// `keep` guards files that must stay warm (for example files backing open
    /// editor overlays are fine to evict, so callers usually keep nothing).
    /// The workspace revision is unchanged: shards and index answers are
    /// identical, so snapshot query caches remain valid. Returns the number of
    /// files whose frontends were dropped.
    pub fn evict_source_frontends(&mut self, keep: &dyn Fn(SourceFileId) -> bool) -> usize {
        let mut evicted = Vec::new();
        for (id, state) in self.file_states.iter() {
            if keep(*id) {
                continue;
            }
            if let Some(evicted_state) = state.evict_frontend() {
                evicted.push((*id, Arc::new(evicted_state)));
            }
        }
        if evicted.is_empty() {
            return 0;
        }
        let evicted_count = evicted.len();
        let mut file_states = BTreeMap::clone(&self.file_states);
        for (id, state) in evicted {
            file_states.insert(id, state);
        }
        self.file_states = Arc::new(file_states);
        evicted_count
    }

    pub fn snapshot(&self) -> AnalysisSnapshot {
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
            localisation_previews: Arc::clone(&self.localisation_previews),
            query_cache: Arc::clone(&self.query_cache),
            scan_limits: self.scan_limits,
            scan_filters: Arc::clone(&self.scan_filters),
            preferred_localisation_languages: Arc::clone(&self.preferred_localisation_languages),
            completion_source_layers: Arc::clone(&self.completion_source_layers),
            texture_catalog: self.texture_catalog(),
            texture_catalog_generation: self
                .texture_catalog_generation
                .load(std::sync::atomic::Ordering::Acquire),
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
        let overrides = self.index.directory_overrides();
        let mut cache = self.texture_catalog.lock().expect("texture catalog lock");
        if let Some((roots, catalog)) = cache.as_ref()
            && Arc::ptr_eq(roots, &self.roots)
            && catalog.matches_layers(overrides)
        {
            return Arc::clone(catalog);
        }
        let catalog = Arc::new(TextureCatalog::build_in_layers(&self.roots, overrides));
        *cache = Some((Arc::clone(&self.roots), Arc::clone(&catalog)));
        catalog
    }

    /// Drops the cached asset catalog so the next query rebuilds it from disk.
    pub fn invalidate_texture_catalog(&self) {
        self.texture_catalog
            .lock()
            .expect("texture catalog lock")
            .take();
        self.texture_catalog_generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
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

fn overlay_source_file_ids(
    documents: &BTreeMap<DocumentId, DocumentSnapshot>,
    files: &BTreeMap<SourceFileId, SourceFile>,
) -> BTreeSet<SourceFileId> {
    documents
        .values()
        .filter(|document| document.source == DocumentSource::Overlay)
        .filter_map(|document| document.path.as_ref())
        .filter_map(|path| {
            files
                .iter()
                .find(|(_, file)| &file.physical_path == path)
                .map(|(id, _)| *id)
        })
        .collect()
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
