//! Analysis host, immutable snapshots, and the query facade boundary.
//!
//! `AnalysisHost` is the mutable owner. Queries later consume `AnalysisSnapshot` values and
//! must not depend on editor protocol types. The underlying data model is provided by the
//! `vfs`, `hir`, and `index` crates and re-exported here as the stable facade.

mod fingerprint;
mod host;
mod index_cache;
mod queries;
mod resolution;
mod search;
mod snapshot;
pub use search::{SEARCH_FILE_BYTES, SEARCH_TEXT_BYTES, SearchTextFile, SearchTexts};
/// Structured dependency and source-writing mechanisms, independent of game packages.
pub mod structure;
mod texture;

pub use fingerprint::workspace_context_fingerprint;
pub use host::AnalysisHost;
pub use queries::{CacheDomain, SnapshotQueryCache};
pub use resolution::prefer_overlay_document;
pub use snapshot::AnalysisSnapshot;
pub use texture::{
    TextureCatalog, TextureCatalogChildren, TextureCatalogHit, TextureResolution,
    normalize_asset_path,
};

// Facade re-exports: downstream crates keep consuming these names through `engine::`.
pub use index::{
    Definition, DefinitionNameVersion, DocumentSnapshot, DynamicDefinitionSummary,
    DynamicParameterSignature, FileIndexShard, FileState, FlagWrite, FlagWriteIndex,
    FlagWriteMembership, LocalisationPreviewMap, LocalisationPreviewMapIter, OverlaySymbols,
    ParsedSource, PositionMap, PositionMapIter, PreparedDocument, Reference, WorkspaceIndex,
};
pub use index_cache::{IndexCache, IndexCacheError, IndexCacheMetadata};
pub use vfs::{
    DiskFileChange, DiskFileChangeKind, DiskSourceEncoding, DocumentError, DocumentId,
    DocumentSource, GlobIncludePatterns, LSP_VERSION, LocalisationPreview, ParseCache,
    ParseCacheError, ResolvedCandidate, SourceFile, SourceFileId, SourceRoot, SourceRootId,
    SourceRootKind, StringPool, TextChange, WorkspaceChange, WorkspaceError,
    WorkspaceScanFilterError, WorkspaceScanFilters, WorkspaceScanIssue, WorkspaceScanIssueKind,
    WorkspaceScanLimits, WorkspaceScanReport, WorkspaceScanToken, intern_shard_string,
};

#[cfg(test)]
mod tests;
