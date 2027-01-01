//! Worker slots, cancellation handles and messages delivered to the transport.

use super::*;

#[derive(Debug)]
pub(crate) struct InFlightRequest {
    pub(crate) cancellation: CancellationToken,
}

#[derive(Debug)]
pub(crate) struct InFlightInitialize {
    pub(crate) request_id: RequestId,
    pub(crate) cancellation: WorkspaceScanToken,
}

#[derive(Debug)]
pub(crate) struct InitializeTaskResult {
    pub(super) request_id: RequestId,
    pub(super) id: Value,
    pub(super) result: Result<PreparedInitialize, RpcError>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct CachePolicy {
    pub(crate) vanilla: Option<PathBuf>,
    pub(crate) read_only: bool,
    pub(crate) dependencies: Vec<DependencyIndexCache>,
}

#[derive(Debug)]
pub(crate) struct PreparedInitialize {
    pub(crate) live_settings: crate::workspace::LiveSettings,
    pub(crate) cache_policy: CachePolicy,
    pub(crate) host: AnalysisHost,
    pub(crate) result: Value,
    pub(crate) warnings: Vec<String>,
    pub(crate) auto_vanilla: Option<AutoVanillaConfiguration>,
    pub(crate) index_cache: Option<PathBuf>,
    /// Dependencies configured with persistent index caches, loaded in the background after
    /// the initialize response is sent.
    pub(crate) dependency_caches: Vec<DependencyIndexCache>,
    /// Whether the initial workspace scan still needs to run as a background
    /// worker after the initialize response is sent.
    pub(crate) scan_pending: bool,
    pub(crate) watcher_registration: Option<Value>,
    pub(crate) client_work_done_progress: bool,
    pub(crate) completion_preferences: CompletionPreferences,
    /// Optional quiet workspace re-scan cadence selected from editor initialization options.
    pub(crate) background_reindex_interval_minutes: u64,
    /// User-idle window required before a quiet workspace re-scan.
    pub(crate) background_reindex_idle_seconds: u64,
    /// Per-category severity remapping applied before publication and workspace aggregation.
    pub(crate) diagnostic_rules: BTreeMap<String, Option<Severity>>,
    /// Include globs deciding transparent-localisation script eligibility.
    pub(crate) transparent_script_globs: GlobIncludePatterns,
    /// Whether automatic and explicit workspace refreshes publish diagnostics for closed Current
    /// Mod files.
    pub(crate) workspace_wide_diagnostics: bool,
}

#[derive(Debug)]
pub(crate) struct IndexSetupResult {
    pub(super) result: Result<(IndexCache, String), String>,
}

#[derive(Debug)]
pub(crate) struct DependencySetupResult {
    pub(crate) results: Vec<DependencySetupOutcome>,
}

/// One `$/progress` workDoneProgress payload emitted by a background worker.
pub(crate) struct Progress {
    pub(super) params: Value,
}

#[derive(Clone, Debug)]
pub(crate) struct IndexSetupCancellation {
    pub(crate) discovery: DiscoveryToken,
    pub(crate) workspace: WorkspaceScanToken,
}

impl IndexSetupCancellation {
    pub(crate) fn new() -> Self {
        Self {
            discovery: DiscoveryToken::new(),
            workspace: WorkspaceScanToken::new(),
        }
    }

    pub(crate) fn cancel(&self) {
        self.discovery.cancel();
        self.workspace.cancel();
    }
}

#[derive(Debug)]
pub(crate) struct SnapshotRequestResult {
    pub(super) request_id: RequestId,
    pub(super) id: Value,
    pub(super) result: Result<Vec<u8>, RpcError>,
}

#[derive(Debug)]
pub(crate) struct InFlightDiskChanges {
    pub(super) base_revision: u64,
    pub(super) cancellation: WorkspaceScanToken,
}

#[derive(Debug)]
pub(crate) struct InFlightBackgroundReindex {
    pub(crate) base_revision: u64,
    pub(crate) cancellation: WorkspaceScanToken,
}

#[derive(Debug)]
pub(crate) struct InFlightWorkspaceDiagnostics {
    pub(crate) base_revision: u64,
    pub(crate) cancellation: WorkspaceScanToken,
}

#[derive(Debug)]
/// In-flight Vanilla cache worker slot. `is_load` distinguishes the bounded
/// cache-load flavor (snapshot requests wait for complete answers) from an
/// unbounded background rebuild (requests are served from partial state).
pub(crate) struct InFlightIndexSlot {
    pub(crate) cancellation: IndexSetupCancellation,
    pub(crate) is_load: bool,
}

/// In-flight dependency cache worker slot. Dependency installs always load or
/// build bounded caches before installing in place.
pub(crate) struct InFlightDependencySlot {
    pub(crate) cancellation: WorkspaceScanToken,
}

/// Cache workers started by one `spawn_background_cache_workers` call.
pub(crate) struct CacheWorkersSpawned {
    pub(crate) index: Option<InFlightIndexSlot>,
    pub(crate) index_progress_token: Option<String>,
    pub(crate) dependency: Option<InFlightDependencySlot>,
    pub(crate) dependency_progress_token: Option<String>,
}

/// Cache setup events (Vanilla/dependency installs) whose worker finished
/// before the initial scan committed; replayed through the transport channel
/// once the scan reaches a terminal outcome, so installs never race the
/// scan's host commit.
#[derive(Default)]
pub(crate) struct DeferredSetupEvents {
    pub(crate) events: Vec<TransportEvent>,
}

impl std::fmt::Debug for DeferredSetupEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 载荷（IndexCache 等）没有 Debug；对 LspServer 的 Debug 输出而言数量足够
        write!(f, "DeferredSetupEvents({})", self.events.len())
    }
}

/// In-flight initial background workspace scan.
pub(crate) struct InFlightScan {
    pub(crate) base_revision: u64,
    pub(crate) cancellation: WorkspaceScanToken,
    /// Progress token created for this scan, when the client supports
    /// `window.workDoneProgress`; the event loop ends it on completion.
    pub(crate) progress_token: Option<String>,
}

/// Test-only seam invoked by a background scan worker once its scan has fully
/// completed but before the completion is reported to the event loop. In-crate
/// shutdown-race regression tests use it to pin exact interleavings — events
/// processed while the scan is verifiably still in flight — deterministically
/// instead of racing wall-clock time. Production servers never configure a
/// gate, and a configured gate must be guaranteed to release.
#[derive(Clone)]
pub(crate) struct ScanGate(pub(super) Arc<dyn Fn() + Send + Sync>);

impl ScanGate {
    /// Parks the calling scan worker until the gate releases it.
    pub(crate) fn hold(&self) {
        (self.0)();
    }
}

impl std::fmt::Debug for ScanGate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ScanGate")
    }
}

pub(crate) struct InFlightReindexCommand {
    pub(crate) request_id: RequestId,
    pub(crate) base_revision: u64,
    pub(crate) command: WorkspaceCommand,
    pub(crate) cancellation: WorkspaceScanToken,
}

/// An in-flight `pdc/formatWorkspace` command. Unlike the reindex commands this
/// worker writes files straight to disk, so completion never swaps the host and
/// a revision mismatch cannot invalidate the summary; the token only exists so
/// `$/cancelRequest` and `exit` can stop the walk between files.
pub(crate) struct InFlightFormatCommand {
    pub(crate) request_id: RequestId,
    pub(crate) cancellation: WorkspaceScanToken,
    pub(crate) progress_token: Option<String>,
}

/// Aggregate outcome of one `pdc/formatWorkspace` pass over the Project.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WorkspaceFormatSummary {
    pub(crate) total_files: usize,
    pub(crate) formatted_files: usize,
    pub(crate) unchanged_files: usize,
    pub(crate) skipped_unsafe_files: usize,
    pub(crate) skipped_legacy_encoding_files: usize,
    pub(crate) failed_files: usize,
}

/// Explicit workspace command executed by the single serialized scan worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WorkspaceCommand {
    Reindex,
    Rebuild(Option<SourceRootKind>),
    ReloadLocalisation,
    Validate,
}

/// Aggregate diagnostics returned by `validateWorkspace`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WorkspaceValidationSummary {
    pub(crate) total_files: usize,
    pub(crate) validated_files: usize,
    pub(crate) files_with_errors: usize,
    pub(crate) total_errors: usize,
    pub(crate) total_warnings: usize,
    pub(crate) total_infos: usize,
    pub(crate) total_hints: usize,
}

#[derive(Debug)]
pub(crate) struct WorkspaceDiagnosticPublication {
    pub(crate) uri: String,
    /// Pre-serialized diagnostics payload plus its hash. Serializing once in
    /// the worker lets the publish loop skip files whose payload hash matches
    /// the last published one and embeds the remaining bytes via `RawValue`,
    /// so unchanged files never rebuild or re-serialize a `Value` tree.
    pub(crate) payload: std::sync::Arc<serde_json::value::RawValue>,
    pub(crate) hash: u64,
}

/// Post-filter per-file diagnostic counts, kept so a cache hit can
/// contribute to `WorkspaceValidationSummary` without recomputation.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DiagnosticCounts {
    pub(crate) errors: usize,
    pub(crate) warnings: usize,
    pub(crate) infos: usize,
    pub(crate) hints: usize,
}

/// One file's computed workspace diagnostics, reusable by a later pass when
/// the file's own content hash, the workspace context fingerprint, and the
/// diagnostics-filter fingerprint all still match. The serialized payload is
/// present only when the file entered the publication prefix. Summary-only
/// entries are recomputed if the next pass needs the actual notification.
#[derive(Clone, Debug)]
pub(crate) struct CachedWorkspaceDiagnostics {
    pub(crate) content: u64,
    pub(crate) context: u64,
    pub(crate) filters: u64,
    pub(crate) counts: DiagnosticCounts,
    /// Present only for notifications with cross-file source positions.
    pub(crate) related_context: Option<u64>,
    pub(crate) payload: Option<(std::sync::Arc<serde_json::value::RawValue>, u64)>,
}

/// Per-file workspace diagnostics cache shared with validation workers.
pub(crate) type WorkspaceDiagnosticsCache =
    std::sync::RwLock<std::collections::BTreeMap<engine::SourceFileId, CachedWorkspaceDiagnostics>>;

#[derive(Debug)]
pub(crate) enum WorkspaceDiagnosticCoverage {
    /// All closed files with findings, including those beyond the publication limit.
    Full { current_uris: BTreeSet<String> },
    /// Only deleted or now-clean files from this batch may lose their diagnostics.
    Changed { clear_uris: Vec<String> },
}

#[derive(Debug)]
pub(crate) struct WorkspaceValidationResult {
    pub(crate) summary: WorkspaceValidationSummary,
    /// A full pass publishes a bounded prefix of closed files with findings.
    pub(crate) publications: Vec<WorkspaceDiagnosticPublication>,
    pub(crate) coverage: WorkspaceDiagnosticCoverage,
    /// False for a manual validation launched with publication disabled.
    pub(crate) publish_diagnostics: bool,
    /// Newly computed closed-file summaries and any serialized notifications.
    pub(crate) cache_updates: Vec<(engine::SourceFileId, CachedWorkspaceDiagnostics)>,
    /// How many files this pass reused from the diagnostics cache.
    pub(crate) reused_files: usize,
}

#[derive(Debug)]
pub(crate) struct ReindexCommandResult {
    pub(crate) request_id: RequestId,
    pub(crate) id: Value,
    pub(crate) base_revision: u64,
    pub(crate) command: WorkspaceCommand,
    pub(crate) result: Result<(AnalysisHost, Option<WorkspaceValidationResult>), WorkspaceError>,
}

#[derive(Debug)]
pub(crate) struct FormatCommandResult {
    pub(crate) request_id: RequestId,
    pub(crate) id: Value,
    pub(crate) result: Result<WorkspaceFormatSummary, WorkspaceError>,
}

#[derive(Debug)]
pub(crate) struct DiskChangesResult {
    pub(super) base_texture_generation: u64,
    pub(super) base_revision: u64,
    pub(super) changes: Vec<DiskFileChange>,
    pub(super) result: Result<(AnalysisHost, Option<WorkspaceValidationResult>), WorkspaceError>,
}

#[derive(Debug)]
pub(crate) struct BackgroundReindexResult {
    pub(crate) base_revision: u64,
    pub(crate) result: Result<(AnalysisHost, Option<WorkspaceValidationResult>), WorkspaceError>,
}

#[derive(Debug)]
pub(crate) struct WorkspaceDiagnosticsResult {
    pub(crate) base_revision: u64,
    pub(crate) result: Result<WorkspaceValidationResult, WorkspaceError>,
}

/// Background initial workspace scan completion. The worker refreshes a host
/// clone; the event loop commits it only when the live revision still matches.
#[derive(Debug)]
pub(crate) struct ScanSetupResult {
    pub(crate) base_revision: u64,
    pub(crate) result: Result<(AnalysisHost, WorkspaceScanReport), WorkspaceError>,
}

pub(crate) enum TransportEvent {
    Input(Result<Option<Value>, LspError>),
    Initialize(Box<InitializeTaskResult>),
    Parse(ParseResult),
    Diagnostics(DiagnosticsResult),
    Request(SnapshotRequestResult),
    VanillaSetup(IndexSetupResult),
    DependencySetup(DependencySetupResult),
    ScanSetup(ScanSetupResult),
    CompletionPrepared {
        memo: Arc<rules::template::TemplateMemo>,
        result: Result<usize, WorkspaceError>,
    },
    BackgroundReindex(BackgroundReindexResult),
    ReindexCommand(ReindexCommandResult),
    FormatCommand(FormatCommandResult),
    /// A server-side `window/logMessage` notification produced by a worker.
    Log(Value),
    Progress(Progress),
    DiskChanges(DiskChangesResult),
    WorkspaceDiagnostics(WorkspaceDiagnosticsResult),
    /// Loop heartbeat synthesized when `recv_timeout` expires. Carries no
    /// payload: its only job is to route control flow through the end-of-loop
    /// shutdown-drain/reader-arm block, which `continue` on timeout would
    /// otherwise starve when no worker or timer will ever fire again.
    Tick,
}
