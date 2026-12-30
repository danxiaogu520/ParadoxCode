//! Source roots, workspace scans, and stable document data.
//!
//! The VFS layer owns file identity (source roots, files, documents), workspace scanning with
//! cancellation and limits, the on-disk parse cache, and the shared string pool. It knows
//! nothing about semantic analysis; higher layers consume these types read-only.

/// Workspace release version shared by persistent caches and the shipped language server.
pub const LSP_VERSION: &str = env!("CARGO_PKG_VERSION");

mod encoding;
mod listing;
mod model;
pub use listing::ListingPath;
mod overrides;
pub use overrides::DirectoryOverrides;
mod cache;
mod pool;
pub mod scan;

pub use cache::{ParseCache, ParseCacheError};
pub use encoding::DiskSourceEncoding;
pub use model::{
    DiskFileChange, DiskFileChangeKind, DocumentError, DocumentId, DocumentSource,
    GlobIncludePatterns, LocalisationPreview, ResolvedCandidate, SourceFile, SourceFileId,
    SourceRoot, SourceRootId, SourceRootKind, TextChange, WorkspaceChange, WorkspaceError,
    WorkspaceScanFilterError, WorkspaceScanFilters, WorkspaceScanIssue, WorkspaceScanIssueKind,
    WorkspaceScanLimits, WorkspaceScanReport, WorkspaceScanToken,
};
pub use model::{
    localisation_preview_value, localisation_previews_from_parsed, preview_language_is_target,
};
pub use pool::{StringPool, intern_shard_string};
pub use scan::{
    read_archive_entry_bytes, read_source_file_cancellable, root_priority, split_archive_path,
};
