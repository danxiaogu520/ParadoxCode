//! Index cache model, metadata, and public lifecycle facade.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rules::ir::RulesIr;
use rules::{GameProfile, RuleSet};
use sha2::{Digest, Sha256};
use text::AbsPath;

use crate::{
    AnalysisSnapshot, SourceFile, SourceFileId, SourceRoot, SourceRootId, SourceRootKind,
    WorkspaceScanToken,
};
use index::{LocalisationPreviewMap, PositionMap, WorkspaceIndex};

mod codec;
mod positions;
mod preview;
pub(crate) use preview::command_name_ranges;
mod ranges;
mod read;
mod references;
mod refresh;
mod summaries;
mod templates;
mod write;

pub use references::ReferenceIndexStore;

const APPLICATION_ID: i32 = 0x5044_5856;
const MAX_CACHE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CACHE_FILES: usize = 100_000;
const MAX_CACHE_SYMBOLS: usize = 5_000_000;
const MAX_TEXT_FIELD_BYTES: usize = 1024 * 1024;
const MAX_TEMPLATE_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEMPLATE_NODES: usize = 1_000_000;
/// One file can hold at most this many encoded navigation position bytes.
const MAX_POSITION_PAYLOAD_BYTES: u64 = 256 * 1024 * 1024;
/// Free pages are reclaimed from databases only when they hold at least this many bytes and
/// this share of the file, so small rebuilds stay cheap.
const FREELIST_TRIM_THRESHOLD_BYTES: i64 = 1024 * 1024;
const FREELIST_TRIM_MIN_PERCENT: i64 = 5;

type IndexParts = (
    IndexCacheMetadata,
    SourceRoot,
    BTreeMap<SourceFileId, SourceFile>,
    WorkspaceIndex,
    PositionMap,
    LocalisationPreviewMap,
);

type LoadedIndex = (
    BTreeMap<SourceFileId, SourceFile>,
    WorkspaceIndex,
    PositionMap,
    LocalisationPreviewMap,
    BTreeMap<SourceFileId, String>,
    BTreeMap<SourceFileId, Option<String>>,
);

/// Observable metadata recorded when an index cache is built manually.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexCacheMetadata {
    /// LSP release that produced these semantic shards. Other versions require a full rebuild.
    pub lsp_version: String,
    /// Stable game identity carried by the rules artifact.
    pub game_id: String,
    /// Rules hash retained for reports and assertions, never for cache invalidation.
    pub rule_hash: String,
    /// Rules-v2 IR fingerprint retained for report comparisons, including empty IR.
    /// This identity does not control cache reuse.
    pub ir_hash: String,
    /// Human-readable source directory identity.
    pub source_identity: String,
    /// SHA-256 over indexed logical paths and per-file content fingerprints at build time.
    /// Opaque assets intentionally contribute no source bytes because they are never read by
    /// indexing.
    pub source_fingerprint: String,
    /// Cache creation time as Unix seconds.
    pub created_unix_seconds: u64,
    /// Number of indexed files stored in the cache.
    pub indexed_files: usize,
}

/// A validated persistent index cache containing metadata, semantic shards, per-file content
/// fingerprints, and bounded derived localisation previews, but no source text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexCache {
    metadata: IndexCacheMetadata,
    root: SourceRoot,
    pub(crate) replacement_paths: Vec<String>,
    source_files: BTreeMap<SourceFileId, SourceFile>,
    index: WorkspaceIndex,
    localisation_previews: LocalisationPreviewMap,
    /// Set when non-dynamic symbol references were skipped at load time so
    /// installation can attach a lazy [`ReferenceIndexStore`] for them.
    reference_source: Option<std::path::PathBuf>,
    file_fingerprints: BTreeMap<SourceFileId, String>,
    file_metadata_fingerprints: BTreeMap<SourceFileId, Option<String>>,
}

impl IndexCache {
    /// Path the lazy reference store should read skipped references from,
    /// present only when non-dynamic references were skipped at load time.
    pub(crate) fn reference_source(&self) -> Option<&std::path::Path> {
        self.reference_source.as_deref()
    }

    /// The root this cache was built for; installation keys its lazy
    /// reference store (if any) by this id.
    pub(crate) fn root_id(&self) -> SourceRootId {
        self.root.id
    }

    /// Consumes a validated cache so installation can move its large semantic index.
    pub(crate) fn into_parts(mut self) -> IndexParts {
        // Move the position table out instead of cloning it; the caller rebuilds the index.
        let positions = std::mem::take(&mut self.index.position_ranges);
        (
            self.metadata,
            self.root,
            self.source_files,
            self.index,
            positions,
            self.localisation_previews,
        )
    }

    /// Builds a cache from a dedicated single-root workspace snapshot.
    ///
    /// The snapshot must contain exactly one source root; its identity is recorded in the cache
    /// and restored on load, so the same format serves the Vanilla installation and dependency
    /// layers.
    pub fn from_snapshot(snapshot: &AnalysisSnapshot) -> Result<Self, IndexCacheError> {
        let [root] = snapshot.source_roots() else {
            return Err(IndexCacheError::InvalidData(
                "a cache must be built from exactly one source root".to_owned(),
            ));
        };
        if let Some(file) = snapshot.source_files().values().find(|file| {
            !snapshot
                .game_profile()
                .allows_scan_file(file.logical_path.as_str())
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "cache file {} is outside the active profile scan whitelist",
                file.logical_path.as_str()
            )));
        }
        if snapshot.source_files().len() > MAX_CACHE_FILES {
            return Err(IndexCacheError::LimitExceeded("file", MAX_CACHE_FILES));
        }
        validate_cache_limits(&snapshot.index().shards)?;
        let mut hasher = Sha256::new();
        hasher.update(b"paradoxcode/vanilla-source/v2\0");
        let mut file_fingerprints = BTreeMap::new();
        let mut file_metadata_fingerprints = BTreeMap::new();
        for (id, file) in snapshot.source_files() {
            if file.root_id != root.id {
                return Err(IndexCacheError::InvalidData(format!(
                    "file {} belongs to a different source root",
                    id.get()
                )));
            }
            let state = snapshot.file_state(*id).ok_or_else(|| {
                IndexCacheError::InvalidData(format!(
                    "cached file {} has no materialized file state",
                    file.logical_path.as_str()
                ))
            })?;
            put_fingerprint_field(&mut hasher, file.logical_path.as_str().as_bytes());
            let digest = content_fingerprint(state.source());
            put_fingerprint_field(&mut hasher, digest.as_bytes());
            file_fingerprints.insert(*id, digest);
            file_metadata_fingerprints
                .insert(*id, source_metadata_fingerprint(&file.physical_path));
        }
        let source_fingerprint: String = fingerprint_hex(hasher.finalize());
        let localisation_previews = preview::collect_localisation_previews(snapshot)?;
        let created_unix_seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| IndexCacheError::InvalidData(error.to_string()))?
            .as_secs();
        let metadata = IndexCacheMetadata {
            lsp_version: crate::LSP_VERSION.to_owned(),
            game_id: snapshot.rules().game_id().to_owned(),
            rule_hash: snapshot.rules().rule_hash().to_hex(),
            ir_hash: snapshot.ir_fingerprint().to_owned(),
            source_identity: root.path.display().to_string(),
            source_fingerprint,
            created_unix_seconds,
            indexed_files: snapshot.source_files().len(),
        };
        Ok(Self {
            metadata,
            root: root.clone(),
            replacement_paths: snapshot
                .index()
                .directory_overrides()
                .paths()
                .map(str::to_owned)
                .collect(),
            source_files: snapshot.source_files().clone(),
            index: snapshot.index().clone(),
            localisation_previews,
            reference_source: None,
            file_fingerprints,
            file_metadata_fingerprints,
        })
    }
}

impl IndexCache {
    /// Reindexes this cache against its recorded source directory, avoiding reads for files whose
    /// recorded filesystem metadata is unchanged and parsing only files whose content changed.
    ///
    /// The LSP release version must match. Rule fingerprints remain report metadata;
    /// published releases are immutable, and semantic changes require a version bump.
    pub fn refresh(&self, rules: &RuleSet, profile: &GameProfile) -> Result<Self, IndexCacheError> {
        self.refresh_with_ir(rules, profile, &RulesIr::empty())
    }

    /// Reindexes source changes using the supplied rules-v2 IR under the same LSP version.
    pub fn refresh_with_ir(
        &self,
        rules: &RuleSet,
        profile: &GameProfile,
        ir: &RulesIr,
    ) -> Result<Self, IndexCacheError> {
        refresh::refresh_cancellable(self, rules, profile, ir, &WorkspaceScanToken::new(), None)
    }

    /// Refresh the installation cache in place. Returns true when the
    /// caller needs to persist new contents. A verified tree only rebinds
    /// physical archive paths, which are not part of the database format.
    pub fn refresh_if_changed_with_ir(
        &mut self,
        rules: &RuleSet,
        profile: &GameProfile,
        ir: &RulesIr,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<bool, IndexCacheError> {
        refresh::refresh_if_changed(self, rules, profile, ir, cancellation, progress)
    }

    /// [`Self::refresh`] with cooperative cancellation and per-file `(done, total)` progress.
    pub fn refresh_cancellable(
        &self,
        rules: &RuleSet,
        profile: &GameProfile,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<Self, IndexCacheError> {
        refresh::refresh_cancellable(
            self,
            rules,
            profile,
            &RulesIr::empty(),
            cancellation,
            progress,
        )
    }

    /// Cancellable [`Self::refresh_with_ir`] with per-file `(done, total)` progress.
    pub fn refresh_with_ir_cancellable(
        &self,
        rules: &RuleSet,
        profile: &GameProfile,
        ir: &RulesIr,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<Self, IndexCacheError> {
        refresh::refresh_cancellable(self, rules, profile, ir, cancellation, progress)
    }
}

impl IndexCache {
    /// Reads only the recorded source root from a recognized cache, including older releases.
    /// Semantic payloads are never decoded or reused by this recovery operation.
    pub fn recorded_source_root(path: &Path) -> Result<SourceRoot, IndexCacheError> {
        read::recorded_source_root(path)
    }

    /// Loads a cache without reading or scanning its original source directory.
    pub fn load(path: &Path) -> Result<Self, IndexCacheError> {
        Self::load_cancellable(path, &WorkspaceScanToken::new())
    }

    /// Loads a cache while allowing an initialization worker to interrupt SQLite work.
    pub fn load_cancellable(
        path: &Path,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Self, IndexCacheError> {
        read::load_cancellable(path, cancellation)
    }

    /// Loads a cache for immediate installation, skipping the derivation of lookup maps.
    ///
    /// [`crate::AnalysisHost::install_index_cache`] merges the cache shards with the workspace and
    /// rebuilds the maps once, so the maps a full load derives would be discarded. Validation
    /// is identical to [`Self::load_cancellable`]; the returned cache must not be used for
    /// symbol queries before installation.
    pub fn load_cancellable_for_install(
        path: &Path,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Self, IndexCacheError> {
        read::load_cancellable_for_install(path, cancellation)
    }

    /// [`Self::load_cancellable_for_install`] with `(done, total)` row-level progress reports.
    ///
    /// The totals are derived from the table-limit validation pass, so the first report fires
    /// before any row is materialized and the final report lands after cross-table validation.
    /// Passing `rules` opts into lazy symbol references: only dynamic-definition-kind
    /// references are materialized and the cache records its path so an installed
    /// host can serve the remaining kinds on demand from the cache file.
    pub fn load_cancellable_for_install_with_progress(
        path: &Path,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
        rules: Option<&rules::RuleSet>,
        preferred_localisation_languages: &[String],
    ) -> Result<Self, IndexCacheError> {
        read::load_cancellable_for_install_with_progress(
            path,
            cancellation,
            progress,
            rules,
            preferred_localisation_languages,
        )
    }

    /// Atomically replaces a recognized cache database in one SQLite transaction.
    ///
    /// An existing non-cache SQLite file is never overwritten.
    pub fn save(&self, path: &Path) -> Result<(), IndexCacheError> {
        write::save(self, path)
    }

    /// [`Self::save`] with per-source-file `(done, total)` progress reports.
    ///
    /// The total is the cached source-file count, matching the scan progress that precedes the
    /// save during a background rebuild; the position and preview tables are written after the
    /// final report.
    pub fn save_with_progress(
        &self,
        path: &Path,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<(), IndexCacheError> {
        write::save_with_progress(self, path, progress)
    }

    /// Returns immutable cache metadata.
    #[must_use]
    pub const fn metadata(&self) -> &IndexCacheMetadata {
        &self.metadata
    }

    /// Returns the original source root without touching the filesystem.
    #[must_use]
    pub const fn source_root(&self) -> &SourceRoot {
        &self.root
    }

    /// Restore the workspace order and presentation name. A persistent ID
    /// identifies the source, but cannot stand in for its load priority.
    pub fn configure_dependency(&mut self, root: &SourceRoot) -> Result<(), IndexCacheError> {
        // Keep the persistent id: file ids, positions and lazy references
        // are keyed by it, even when the dependency was renamed in this workspace.
        if self.root.kind != SourceRootKind::Dependency
            || root.kind != SourceRootKind::Dependency
            || !crate::host::paths_match(&self.root.path, &root.path)
        {
            return Err(IndexCacheError::InvalidData(format!(
                "dependency cache does not match configured source {}",
                root.path.display()
            )));
        }
        self.root.order = root.order;
        self.root.name.clone_from(&root.name);
        Ok(())
    }

    /// Returns source-file metadata retained for navigation locations.
    #[must_use]
    pub const fn source_files(&self) -> &BTreeMap<SourceFileId, SourceFile> {
        &self.source_files
    }

    /// Returns the cached immutable semantic index.
    #[must_use]
    pub const fn index(&self) -> &WorkspaceIndex {
        &self.index
    }

    /// Returns bounded derived localisation text retained for Hover.
    #[must_use]
    pub const fn localisation_previews(&self) -> &LocalisationPreviewMap {
        &self.localisation_previews
    }

    /// Returns the recorded content fingerprint for one cached source file.
    #[must_use]
    pub fn file_fingerprint(&self, file_id: SourceFileId) -> Option<&str> {
        self.file_fingerprints.get(&file_id).map(String::as_str)
    }

    /// Returns the recorded filesystem metadata fingerprint for one source file, when the
    /// platform exposed a reliable metadata snapshot while the cache was built or refreshed.
    #[must_use]
    pub fn file_metadata_fingerprint(&self, file_id: SourceFileId) -> Option<&str> {
        self.file_metadata_fingerprints
            .get(&file_id)
            .and_then(Option::as_deref)
    }
}
/// Errors raised while building, persisting, loading, or installing an index cache.
#[derive(Debug)]
pub enum IndexCacheError {
    /// The caller cancelled cache loading.
    Cancelled,
    /// Filesystem access failed.
    Io(std::io::Error),
    /// SQLite rejected or could not query the cache.
    Sql(rusqlite::Error),
    /// The file is SQLite but is not a ParadoxCode index cache.
    NotIndexCache,
    /// Required metadata is absent or malformed.
    InvalidMetadata(&'static str),
    /// Valid resource bounds were exceeded.
    LimitExceeded(&'static str, usize),
    /// Structurally invalid or inconsistent cache data was found.
    InvalidData(String),
    /// Cache and selected game profile identities differ.
    GameMismatch { expected: String, actual: String },
    /// The cached root conflicts with a configured source root.
    RootConflict { root: AbsPath, configured: AbsPath },
    /// Cache shards were produced by another LSP release.
    LspVersionMismatch { cached: String, active: String },
}

impl fmt::Display for IndexCacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("index cache loading was cancelled"),
            Self::Io(error) => write!(formatter, "index cache I/O error: {error}"),
            Self::Sql(error) => write!(formatter, "index cache SQLite error: {error}"),
            Self::NotIndexCache => formatter.write_str(
                "the selected file is not a ParadoxCode index cache and will not be overwritten",
            ),
            Self::InvalidMetadata(key) => {
                write!(formatter, "invalid or missing index cache metadata: {key}")
            }
            Self::LimitExceeded(kind, limit) => {
                write!(formatter, "index cache exceeds the {kind} limit of {limit}")
            }
            Self::InvalidData(detail) => write!(formatter, "invalid index cache data: {detail}"),
            Self::GameMismatch { expected, actual } => write!(
                formatter,
                "index cache game mismatch: expected {expected}, found {actual}"
            ),
            Self::RootConflict { root, configured } => write!(
                formatter,
                "index cache root {} overlaps configured source root {}",
                root.as_path().display(),
                configured.as_path().display()
            ),
            Self::LspVersionMismatch { cached, active } => write!(
                formatter,
                "index cache LSP version mismatch: cached {cached}, active {active}; a full reindex is required"
            ),
        }
    }
}

impl std::error::Error for IndexCacheError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sql(error) => Some(error),
            _ => None,
        }
    }
}
impl From<std::io::Error> for IndexCacheError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for IndexCacheError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

/// A standalone cache has only one root and no lower layers to hide.
fn cache_listing(
    root: &SourceRoot,
    files: &BTreeMap<SourceFileId, SourceFile>,
) -> vfs::DirectoryOverrides {
    let mut listing = vfs::DirectoryOverrides::default();
    listing.bind(std::slice::from_ref(root), files);
    listing
}

/// Shared symbol/file budget checks for full builds and refreshes.
fn validate_cache_limits(
    shards: &BTreeMap<SourceFileId, std::sync::Arc<index::FileIndexShard>>,
) -> Result<(), IndexCacheError> {
    // Every persisted row comes from a shard. Count directly without
    // resolving hundreds of thousands of name pointers back to their files.
    let mut definition_count = 0usize;
    let mut reference_count = 0usize;
    let mut dynamic_definition_count = 0usize;
    let mut dynamic_parameter_count = 0usize;
    for shard in shards.values() {
        definition_count = definition_count.saturating_add(shard.definitions.len());
        reference_count = reference_count.saturating_add(shard.references.len());
        dynamic_definition_count =
            dynamic_definition_count.saturating_add(shard.dynamic_definitions.len());
        for definition in &shard.dynamic_definitions {
            dynamic_parameter_count =
                dynamic_parameter_count.saturating_add(definition.parameters.len());
        }
    }
    for (label, count) in [
        ("definition", definition_count),
        ("reference", reference_count),
        ("dynamic definition summary", dynamic_definition_count),
        ("dynamic parameter", dynamic_parameter_count),
    ] {
        if count > MAX_CACHE_SYMBOLS {
            return Err(IndexCacheError::LimitExceeded(label, MAX_CACHE_SYMBOLS));
        }
    }
    Ok(())
}

pub(super) fn put_fingerprint_field(hasher: &mut Sha256, value: &[u8]) {
    hasher.update(u64::try_from(value.len()).unwrap_or(u64::MAX).to_le_bytes());
    hasher.update(value);
}

/// Encode the fixed-width digest without allocating a string per byte.
fn fingerprint_hex(digest: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = digest.as_ref();
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 15)]));
    }
    encoded
}

/// Stable content digest used by the per-file cache and the aggregate source fingerprint.
pub(super) fn content_fingerprint(source: &str) -> String {
    fingerprint_hex(Sha256::digest(source.as_bytes()))
}

/// Compute a conservative, platform-specific fingerprint for a regular source file's metadata.
///
/// A missing or unsupported metadata field returns `None`, which deliberately disables the fast
/// path for that file and keeps the existing content-read validation as the safe fallback. The
/// cache key already includes the stable logical path, so the stamp only needs to distinguish a
/// replacement or edit at that path.
pub(super) fn source_metadata_fingerprint(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"paradoxcode/source-metadata/v1\0");
    hasher.update(metadata.len().to_le_bytes());
    if let Ok(modified) = metadata.modified()
        && let Ok(duration) = modified.duration_since(UNIX_EPOCH)
    {
        hasher.update(duration.as_secs().to_le_bytes());
        hasher.update(duration.subsec_nanos().to_le_bytes());
    } else {
        hasher.update([0_u8; 12]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hasher.update(metadata.dev().to_le_bytes());
        hasher.update(metadata.ino().to_le_bytes());
        hasher.update(metadata.ctime().to_le_bytes());
        hasher.update(metadata.ctime_nsec().to_le_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        hasher.update(metadata.creation_time().to_le_bytes());
        hasher.update(metadata.last_write_time().to_le_bytes());
        hasher.update(metadata.file_attributes().to_le_bytes());
    }
    Some(fingerprint_hex(hasher.finalize()))
}

/// Canonical on-disk spelling of a cached source root kind.
pub(super) fn root_kind_name(kind: SourceRootKind) -> &'static str {
    match kind {
        SourceRootKind::Vanilla => "vanilla",
        SourceRootKind::Dependency => "dependency",
        SourceRootKind::Project => "project",
    }
}

/// Parses the canonical on-disk spelling of a cached source root kind.
pub(super) fn parse_root_kind(name: &str) -> Result<SourceRootKind, IndexCacheError> {
    match name {
        "vanilla" => Ok(SourceRootKind::Vanilla),
        "dependency" => Ok(SourceRootKind::Dependency),
        "project" => Ok(SourceRootKind::Project),
        _ => Err(IndexCacheError::InvalidMetadata("root_kind")),
    }
}

#[cfg(test)]
mod root_kind_tests {
    use super::{SourceRootKind, parse_root_kind, root_kind_name};

    #[test]
    fn root_kind_spelling_round_trips_canonical_names_only() {
        for kind in [
            SourceRootKind::Vanilla,
            SourceRootKind::Dependency,
            SourceRootKind::Project,
        ] {
            assert_eq!(parse_root_kind(root_kind_name(kind)).unwrap(), kind);
        }
    }

    #[test]
    fn parse_root_kind_rejects_non_canonical_spelling() {
        // The pre-rename spelling must stay rejected so stale caches rebuild
        // instead of being silently accepted.
        for name in ["current_mod", "currentMod", "currentmod", ""] {
            assert!(parse_root_kind(name).is_err(), "{name} must not parse");
        }
    }
}
