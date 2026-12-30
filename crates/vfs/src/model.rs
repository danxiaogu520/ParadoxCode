//! Stable workspace/source/document data and error models.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};

use parser::{CstKind, FileFormat, ParsedFile};
use rules::FileResolutionPolicy;
use text::{AbsPath, LogicalPath, TextRange};

/// Stable identity for a source root during one host lifetime.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SourceRootId(u32);

impl SourceRootId {
    /// Creates an ID. Callers that allocate IDs should keep them stable.
    #[must_use = "iterate the retained definitions"]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Returns the numeric identity.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// An ordered game-data source root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceRoot {
    /// Stable identity.
    pub id: SourceRootId,
    /// Source identity role; load priority is determined by `order`.
    pub kind: SourceRootKind,
    /// User-configured dependency identity for editor presentation.
    pub name: Option<String>,
    /// Canonical filesystem path.
    pub path: AbsPath,
    /// Globally unique low-to-high load order, independent of root kind.
    pub order: u32,
    /// Whether this root is allowed to own generated or edited files.
    pub writable: bool,
}

impl SourceRoot {
    /// Creates a root with an order derived from its stable ID.
    #[must_use]
    pub fn new(id: SourceRootId, kind: SourceRootKind, path: AbsPath) -> Self {
        let writable = matches!(kind, SourceRootKind::Project);
        Self {
            id,
            kind,
            name: None,
            path,
            order: id.get(),
            writable,
        }
    }
}

/// Layer role of one source root.
///
/// Every layer is an ordered game-data source and overrides lower layers; the role is an
/// identity and display attribute only. Priority arithmetic never consults the kind: it is
/// derived exclusively from the globally unique [`SourceRoot::order`] assigned by the workspace
/// configuration (Vanilla 0, dependencies 1..n, Project n+1).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SourceRootKind {
    /// The base game-data layer (for EU4: the local Vanilla installation or its cache).
    Vanilla,
    /// An explicitly ordered dependency Mod layer.
    Dependency,
    /// The project layer being edited, which also carries the workspace overlay.
    Project,
}

/// Stable identity for a discovered source file.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SourceFileId(u64);

impl SourceFileId {
    /// Creates an ID from a stable root/path hash.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the numeric identity.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A discovered file candidate in one physical source root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceFile {
    /// Stable file identity.
    pub id: SourceFileId,
    /// Owning source root.
    pub root_id: SourceRootId,
    /// Canonical disk path.
    pub physical_path: AbsPath,
    /// PDX logical path relative to the root.
    pub logical_path: LogicalPath,
    /// Rules catalog category, when one matched.
    pub category_id: Option<String>,
    /// File resolution policy selected by the rules catalog.
    pub resolution: FileResolutionPolicy,
}

/// Resource boundaries applied while discovering source files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceScanLimits {
    /// Maximum number of nested directories below a configured source root.
    pub max_depth: usize,
    /// Maximum number of regular files examined across all source roots.
    pub max_files: usize,
    /// Maximum size of one source file in bytes.
    pub max_file_size: u64,
    /// Maximum number of detailed issues retained in a scan report.
    pub max_reported_issues: usize,
    /// Maximum number of source parsing workers used for a parallel scan.
    ///
    /// The value is clamped to the engine's hard safety cap.  Keeping this in the generic scan
    /// limits lets an editor expose a coarse performance profile without leaking thread-pool
    /// implementation details through the LSP layer.
    pub max_workers: usize,
}

/// User-configurable file and directory filters applied before workspace discovery consumes
/// scan budget.  Patterns use `/` as the separator; `*` and `?` match within one path component,
/// while a `**` component spans any number of components.  A pattern without a separator is
/// matched against the basename at any depth, which keeps simple entries such as `generated.txt`
/// useful for both Unix and Windows workspaces.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceScanFilters {
    ignore_file_patterns: Arc<[String]>,
    ignore_directory_patterns: Arc<[String]>,
}

/// Validation failure for user-provided workspace scan filters.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceScanFilterError {
    /// More than the bounded number of patterns was supplied.
    TooMany {
        /// Whether file or directory patterns exceeded the bound.
        kind: &'static str,
        /// Number of accepted patterns.
        limit: usize,
    },
    /// One pattern exceeded the bounded length.
    TooLong {
        /// Whether a file or directory pattern was too long.
        kind: &'static str,
        /// The configured character limit.
        limit: usize,
    },
    /// A pattern contained a NUL byte, which cannot describe a filesystem path.
    Nul {
        /// Whether a file or directory pattern was invalid.
        kind: &'static str,
    },
}

impl fmt::Display for WorkspaceScanFilterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany { kind, limit } => {
                write!(formatter, "too many {kind} patterns (maximum {limit})")
            }
            Self::TooLong { kind, limit } => {
                write!(formatter, "{kind} pattern exceeds {limit} characters")
            }
            Self::Nul { kind } => write!(formatter, "{kind} pattern contains NUL"),
        }
    }
}

impl std::error::Error for WorkspaceScanFilterError {}

impl WorkspaceScanFilters {
    /// Maximum number of file or directory patterns accepted from one configuration.
    pub const MAX_PATTERNS: usize = 200;
    /// Maximum Unicode scalar length of one pattern.
    pub const MAX_PATTERN_LENGTH: usize = 1024;

    /// Validates and normalizes user-provided file and directory patterns.
    pub fn new(
        ignore_file_patterns: Vec<String>,
        ignore_directory_patterns: Vec<String>,
    ) -> Result<Self, WorkspaceScanFilterError> {
        Ok(Self {
            ignore_file_patterns: normalize_patterns(ignore_file_patterns, "file")?.into(),
            ignore_directory_patterns: normalize_patterns(ignore_directory_patterns, "directory")?
                .into(),
        })
    }

    /// Returns the normalized file patterns.
    #[must_use]
    pub fn ignore_file_patterns(&self) -> &[String] {
        &self.ignore_file_patterns
    }

    /// Returns the normalized directory patterns.
    #[must_use]
    pub fn ignore_directory_patterns(&self) -> &[String] {
        &self.ignore_directory_patterns
    }

    /// Returns whether a relative directory should be pruned before recursion.
    #[must_use]
    pub fn ignores_directory(&self, relative_path: &str) -> bool {
        self.ignore_directory_patterns
            .iter()
            .any(|pattern| pattern_matches(pattern, relative_path, true))
    }

    /// Returns whether a relative file should be skipped, including files below an ignored
    /// directory.
    #[must_use]
    pub fn ignores_file(&self, relative_path: &str) -> bool {
        if self
            .ignore_file_patterns
            .iter()
            .any(|pattern| pattern_matches(pattern, relative_path, false))
        {
            return true;
        }
        let mut parent = relative_path;
        while let Some((prefix, _)) = parent.rsplit_once('/') {
            if self.ignores_directory(prefix) {
                return true;
            }
            parent = prefix;
        }
        false
    }
}

/// A bounded, normalized set of include glob patterns matched against workspace-relative
/// paths. The transparent-localisation script globs are the first consumer: unlike the
/// ignore filters above, matching is case-insensitive (paths and patterns routinely differ
/// in case on Windows and in EU4 trees) and a separator-less pattern still addresses the
/// whole relative path rather than a basename at any depth.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GlobIncludePatterns {
    patterns: Arc<[String]>,
}

impl GlobIncludePatterns {
    /// Validates and normalizes include patterns with the same bounds and normalization
    /// rules as workspace scan filters. An empty input matches nothing.
    pub fn new(patterns: Vec<String>) -> Result<Self, WorkspaceScanFilterError> {
        Ok(Self {
            patterns: normalize_patterns(patterns, "include")?.into(),
        })
    }

    /// Returns the normalized patterns.
    #[must_use]
    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// Whether a workspace-relative file path (`/`-separated) matches any pattern.
    #[must_use]
    pub fn matches(&self, relative_path: &str) -> bool {
        self.patterns
            .iter()
            .any(|pattern| include_pattern_matches(pattern, relative_path))
    }
}

/// Full-path, case-insensitive variant of the scan-filter matcher: `*` and `?` stay inside
/// one component and `**` spans components on both sides.
fn include_pattern_matches(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim_end_matches('/');
    if pattern.is_empty() {
        return false;
    }
    let path = path.trim_matches('/');
    let pattern_parts = pattern
        .split('/')
        .map(str::to_lowercase)
        .collect::<Vec<_>>();
    let path_parts = path.split('/').map(str::to_lowercase).collect::<Vec<_>>();
    let pattern_refs = pattern_parts.iter().map(String::as_str).collect::<Vec<_>>();
    let path_refs = path_parts.iter().map(String::as_str).collect::<Vec<_>>();
    glob_path_matches(&pattern_refs, &path_refs)
}

const fn pattern_kind_limit() -> usize {
    WorkspaceScanFilters::MAX_PATTERNS
}

fn normalize_patterns(
    patterns: Vec<String>,
    kind: &'static str,
) -> Result<Vec<String>, WorkspaceScanFilterError> {
    if patterns.len() > pattern_kind_limit() {
        return Err(WorkspaceScanFilterError::TooMany {
            kind,
            limit: pattern_kind_limit(),
        });
    }
    let mut normalized = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        if pattern.chars().count() > WorkspaceScanFilters::MAX_PATTERN_LENGTH {
            return Err(WorkspaceScanFilterError::TooLong {
                kind,
                limit: WorkspaceScanFilters::MAX_PATTERN_LENGTH,
            });
        }
        if pattern.contains('\0') {
            return Err(WorkspaceScanFilterError::Nul { kind });
        }
        let pattern = pattern.replace('\\', "/");
        let pattern = pattern
            .strip_prefix("./")
            .unwrap_or(&pattern)
            .trim_start_matches('/')
            .to_owned();
        if !pattern.is_empty() && !normalized.iter().any(|item| item == &pattern) {
            normalized.push(pattern);
        }
    }
    Ok(normalized)
}

fn pattern_matches(pattern: &str, path: &str, directory: bool) -> bool {
    let pattern = pattern.trim_end_matches('/');
    if pattern.is_empty() {
        return false;
    }
    let mut path = path.trim_matches('/');
    if directory && path.is_empty() {
        return false;
    }
    let basename_only = !pattern.contains('/');
    if basename_only {
        path = path.rsplit('/').next().unwrap_or(path);
    }
    let pattern_parts = pattern.split('/').collect::<Vec<_>>();
    let path_parts = path.split('/').collect::<Vec<_>>();
    glob_path_matches(&pattern_parts, &path_parts)
}

fn glob_path_matches(pattern: &[&str], path: &[&str]) -> bool {
    let mut pattern_index = 0usize;
    let mut path_index = 0usize;
    let mut doublestar = None;
    let mut doublestar_path = 0usize;
    while path_index < path.len() {
        if pattern_index < pattern.len() && pattern[pattern_index] == "**" {
            doublestar = Some(pattern_index);
            doublestar_path = path_index;
            pattern_index += 1;
            continue;
        }
        if pattern_index < pattern.len()
            && wildcard_component_matches(pattern[pattern_index], path[path_index])
        {
            pattern_index += 1;
            path_index += 1;
            continue;
        }
        if let Some(star) = doublestar {
            pattern_index = star + 1;
            doublestar_path += 1;
            path_index = doublestar_path;
            continue;
        }
        return false;
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == "**" {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

fn wildcard_component_matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.chars().collect::<Vec<_>>();
    let value = value.chars().collect::<Vec<_>>();
    let mut pattern_index = 0usize;
    let mut value_index = 0usize;
    let mut star = None;
    let mut star_value = 0usize;
    while value_index < value.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == '?' || pattern[pattern_index] == value[value_index])
        {
            pattern_index += 1;
            value_index += 1;
            continue;
        }
        if pattern_index < pattern.len() && pattern[pattern_index] == '*' {
            star = Some(pattern_index);
            star_value = value_index;
            pattern_index += 1;
            continue;
        }
        if let Some(star) = star {
            pattern_index = star + 1;
            star_value += 1;
            value_index = star_value;
            continue;
        }
        return false;
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == '*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

/// Shared cooperative-cancellation state for source-root discovery and indexing.
#[derive(Clone, Debug)]
pub struct WorkspaceScanToken {
    cancelled: Arc<AtomicBool>,
    remaining_checkpoints: Arc<AtomicUsize>,
}

impl Default for WorkspaceScanToken {
    fn default() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            remaining_checkpoints: Arc::new(AtomicUsize::new(usize::MAX)),
        }
    }
}

impl WorkspaceScanToken {
    /// Creates an uncancelled scan token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels discovery, file materialization, and index work using this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Reports whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn checkpoint(&self) -> Result<(), WorkspaceError> {
        // Keep this update compatible with the minimum supported Rust version.
        let mut remaining = self.remaining_checkpoints.load(Ordering::Acquire);
        while remaining != usize::MAX && remaining > 0 {
            match self.remaining_checkpoints.compare_exchange_weak(
                remaining,
                remaining - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => remaining = actual,
            }
        }
        if remaining == 0 {
            self.cancel();
        }
        if self.is_cancelled() {
            Err(WorkspaceError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Test helper: constructs a token that cancels itself after `checkpoints` checkpoints.
    #[doc(hidden)]
    pub fn cancel_after(checkpoints: usize) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            remaining_checkpoints: Arc::new(AtomicUsize::new(checkpoints)),
        }
    }
}

impl Default for WorkspaceScanLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_files: 100_000,
            max_file_size: 16 * 1024 * 1024,
            max_reported_issues: 256,
            max_workers: 12,
        }
    }
}

/// Classification of a recoverable source-root scan problem.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceScanIssueKind {
    /// Examined file is outside the active game scan profile.
    OutsideProfile,
    /// Scan profile permits the file but no rule category classifies it.
    Unclassified,
    /// A directory entry was a symbolic link and was not followed.
    SymlinkSkipped,
    /// A subtree exceeded the configured nesting limit.
    DepthLimitExceeded,
    /// A nested directory could not be read.
    DirectoryUnreadable,
    /// One directory entry could not be inspected.
    DirectoryEntryUnreadable,
    /// Metadata for a regular file could not be read.
    MetadataUnreadable,
    /// A file exceeded the configured per-file size limit.
    FileTooLarge,
    /// A file disappeared or otherwise could not be read after discovery.
    FileUnreadable,
    /// Source bytes were not valid UTF-8 or the selected profile encoding.
    InvalidUtf8,
    /// Decoded text is not human-readable source, likely game-only encoded.
    NonTextContent,
    /// A recoverable encoding span was replaced while retaining the surrounding source.
    EncodingRecovered,
}

/// One recoverable problem encountered during source-root discovery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceScanIssue {
    /// Stable machine-readable issue category.
    pub kind: WorkspaceScanIssueKind,
    /// Best available physical path for the affected entry.
    pub path: PathBuf,
    /// Human-readable detail suitable for logs or future diagnostics.
    pub detail: String,
}

/// Summary of the most recent successful bounded workspace scan.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceScanReport {
    /// Live roots examined; installed persistent caches are not scanned.
    pub scanned_roots: Vec<SourceRootId>,
    /// Examined files excluded by the profile or rule classification.
    pub excluded_files: usize,
    /// Informational exclusions, independent of recoverable scan problems.
    pub excluded_entries: Vec<WorkspaceScanIssue>,
    /// Exclusions omitted after the bounded detail budget.
    pub omitted_exclusions: usize,
    /// Regular files examined before rules classification.
    pub discovered_files: usize,
    /// Classified, readable files added to the workspace after decoding.
    pub indexed_files: usize,
    /// Source files decoded from the selected profile's legacy encoding.
    pub legacy_encoded_files: usize,
    /// Entries or subtrees skipped for a recoverable reason.
    pub skipped_entries: usize,
    /// Retained issue details, bounded by [`WorkspaceScanLimits::max_reported_issues`].
    pub issues: Vec<WorkspaceScanIssue>,
    /// Additional issues omitted after the report detail limit was reached.
    pub omitted_issues: usize,
}

/// A candidate retained by overlay resolution, including shadowed definitions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedCandidate {
    /// Logical path.
    pub logical_path: LogicalPath,
    /// Disk file identity, if this is a disk candidate.
    pub file_id: Option<SourceFileId>,
    /// Overlay document identity, if this is an in-memory candidate.
    pub document_id: Option<DocumentId>,
    /// Candidate priority; larger values win.
    pub priority: u64,
    /// File policy used to determine whether lower candidates remain active.
    pub resolution: Option<FileResolutionPolicy>,
    /// Whether this candidate is active for its logical path.
    pub active: bool,
}

/// Bounded, derived text retained for a localisation Hover result.
///
/// This is intentionally not source text: Vanilla caches persist only this small preview so
/// normal startup can answer Hover without reopening the Vanilla installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalisationPreview {
    /// The most recent language header preceding the entry, when one was present.
    pub language: Option<Arc<str>>,
    /// The bounded display value.
    pub value: String,
}

/// Tests whether an entry's language header matches the requested preview language.
/// Entries without a language header can be shown in any language.
#[must_use]
pub fn preview_language_is_target(language: Option<&str>, target: &str) -> bool {
    language.is_none_or(|language| {
        language
            .strip_prefix("l_")
            .unwrap_or(language)
            .eq_ignore_ascii_case(target)
    })
}

/// Bounds previews against pathological entries while covering the longest
/// vanilla event and description texts in full.
const MAX_LOCALISATION_PREVIEW_CHARS: usize = 1000;

/// Decode an unquoted localisation value for a bounded hover preview.
/// Each output scalar consumes at most one escape triple. An extra triple
/// distinguishes an exact fit from an overflow, even in a damaged value.
#[must_use]
pub fn localisation_preview_value(value: &str) -> String {
    const INPUT_CHARS: usize = (MAX_LOCALISATION_PREVIEW_CHARS + 1) * 3;
    let prefix = if value.len() > INPUT_CHARS
        && let Some((end, _)) = value.char_indices().nth(INPUT_CHARS)
    {
        &value[..end]
    } else {
        value
    };
    let mut decoded = transcode::decode_value(prefix);
    if decoded.len() > MAX_LOCALISATION_PREVIEW_CHARS
        && let Some((end, _)) = decoded.char_indices().nth(MAX_LOCALISATION_PREVIEW_CHARS)
    {
        decoded.truncate(end);
        decoded.push('…');
        decoded.shrink_to_fit();
    }
    decoded
}

pub fn localisation_previews_from_parsed(
    parsed: &ParsedFile,
) -> Vec<(TextRange, LocalisationPreview)> {
    if parsed.format() != FileFormat::Localisation {
        return Vec::new();
    }
    let mut previews = Vec::new();
    let mut language = None;
    for node in parsed.root().children() {
        match node.kind() {
            CstKind::LanguageHeader => {
                language = node
                    .children()
                    .find(|child| child.kind() == CstKind::LocalisationKey)
                    .and_then(|child| parsed.text(child.range()))
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(Arc::<str>::from);
            }
            CstKind::LocalisationEntry => {
                let Some(value_node) = node.children().find(|child| {
                    matches!(
                        child.kind(),
                        CstKind::LocalisationString | CstKind::UnquotedValue
                    )
                }) else {
                    continue;
                };
                let Some(raw) = parsed.text(value_node.range()).map(str::trim) else {
                    continue;
                };
                let value = raw
                    .strip_prefix('"')
                    .and_then(|value| value.strip_suffix('"'))
                    .unwrap_or(raw);
                // EU4dll-transcoded values (the `replace/` release tree) store CJK as
                // escape triples; decode before bounding so the preview shows the
                // readable text the game renders. Readable values contain no escape
                // markers and pass through unchanged.
                let value = localisation_preview_value(value);
                if !value.is_empty() {
                    previews.push((
                        node.range(),
                        LocalisationPreview {
                            language: language.clone(),
                            value,
                        },
                    ));
                }
            }
            _ => {}
        }
    }
    previews
}

/// Stable identity for an editor document during one server lifetime.
///
/// The value is the client URI rather than a filesystem path. This keeps the identity stable for
/// unsaved and non-file documents while leaving URI/path conversion to `pdc`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DocumentId(String);

impl DocumentId {
    /// Creates a document identity from its client URI.
    #[must_use]
    pub fn new(uri: impl Into<String>) -> Self {
        Self(uri.into())
    }

    /// Returns the client URI.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The current candidate for a document.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DocumentSource {
    /// Unsaved editor text is currently overriding the backing candidate.
    Overlay,
    /// Text was recovered from the backing filesystem candidate after close.
    Disk,
}

/// One editor-neutral document change. Ranges use UTF-8 byte offsets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextChange {
    /// A byte range to replace, or `None` for a full-document replacement.
    pub range: Option<TextRange>,
    /// Replacement text.
    pub text: String,
}

impl TextChange {
    /// Creates a full-document replacement.
    #[must_use]
    pub fn full(text: impl Into<String>) -> Self {
        Self {
            range: None,
            text: text.into(),
        }
    }

    /// Creates a ranged replacement.
    #[must_use]
    pub fn ranged(range: TextRange, text: impl Into<String>) -> Self {
        Self {
            range: Some(range),
            text: text.into(),
        }
    }
}

/// A change applied by the event loop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceChange {
    /// Replace the configured source roots.
    SetSourceRoots(Vec<SourceRoot>),
    /// Replace the explicit workspace root.
    SetWorkspaceRoot(Option<AbsPath>),
}

/// Filesystem event kind supplied by an editor watcher or save fallback.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiskFileChangeKind {
    /// A regular file appeared below a live source root.
    Created,
    /// An existing regular file may have changed contents.
    Changed,
    /// A path disappeared. A racing missing changed file is treated the same way.
    Deleted,
}

/// One editor-neutral disk candidate event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskFileChange {
    /// Canonical absolute path reported by the client.
    pub path: AbsPath,
    /// Reported change kind.
    pub kind: DiskFileChangeKind,
}

impl DiskFileChange {
    /// Creates one disk event.
    #[must_use]
    pub fn new(path: AbsPath, kind: DiskFileChangeKind) -> Self {
        Self { path, kind }
    }
}

/// Errors raised while applying an editor document event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DocumentError {
    /// An open notification was received for a document that is already open.
    AlreadyOpen(DocumentId),
    /// A change or close notification targeted no open overlay.
    NotOpen(DocumentId),
    /// A change version was not newer than the current version.
    StaleVersion {
        document: DocumentId,
        current: i64,
        received: i64,
    },
    /// A change range was not on UTF-8 boundaries or exceeded the current text.
    InvalidRange {
        document: DocumentId,
        range: TextRange,
    },
}

impl fmt::Display for DocumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyOpen(document) => {
                write!(formatter, "document is already open: {}", document.as_str())
            }
            Self::NotOpen(document) => {
                write!(formatter, "document is not open: {}", document.as_str())
            }
            Self::StaleVersion {
                document,
                current,
                received,
            } => write!(
                formatter,
                "stale document version for {}: current {}, received {}",
                document.as_str(),
                current,
                received
            ),
            Self::InvalidRange { document, range } => write!(
                formatter,
                "invalid UTF-8 document range {}..{} for {}",
                range.start(),
                range.end(),
                document.as_str()
            ),
        }
    }
}

impl std::error::Error for DocumentError {}

/// Errors raised while materializing source roots and index shards.
#[derive(Debug)]
pub enum WorkspaceError {
    /// The caller cancelled source discovery or index materialization.
    Cancelled,
    /// Filesystem discovery or read failure.
    Io(std::io::Error),
    /// A root-relative path escaped its logical root.
    InvalidLogicalPath(PathBuf),
    /// Two distinct physical files produced the same stable source identity.
    FileIdCollision { first: AbsPath, second: AbsPath },
    /// Source discovery exceeded its total regular-file budget.
    FileLimitExceeded { limit: usize },
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("workspace scan was cancelled"),
            Self::Io(error) => write!(formatter, "workspace I/O error: {error}"),
            Self::InvalidLogicalPath(path) => {
                write!(
                    formatter,
                    "invalid workspace logical path: {}",
                    path.display()
                )
            }
            Self::FileIdCollision { first, second } => write!(
                formatter,
                "source file identity collision between {} and {}",
                first.as_path().display(),
                second.as_path().display()
            ),
            Self::FileLimitExceeded { limit } => {
                write!(
                    formatter,
                    "workspace contains more than the allowed {limit} files"
                )
            }
        }
    }
}

impl std::error::Error for WorkspaceError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_prefix_matches_full_decode_then_truncate() {
        let escaped = transcode::encode_text("文", transcode::EscapeSet::Paratranz).unwrap();
        for unit in [
            "a",
            "中",
            "😀",
            escaped.as_str(),
            "\x10\x10U",
            "\x12\x10😀é",
        ] {
            for count in [0, 333, 999, 1000, 1001, 1002, 3000, 30_000] {
                let mut input = unit.repeat(count);
                for tail in ["", "\x10", "\x13", "\x12A"] {
                    input.push_str(tail);
                    let decoded = transcode::decode_value(&input);
                    let mut expected = decoded.chars().take(1000).collect::<String>();
                    if decoded.chars().count() > 1000 {
                        expected.push('…');
                    }
                    assert_eq!(localisation_preview_value(&input), expected);
                    input.truncate(input.len() - tail.len());
                }
            }
        }
    }

    fn patterns(values: &[&str]) -> GlobIncludePatterns {
        GlobIncludePatterns::new(values.iter().map(|value| (*value).to_owned()).collect())
            .expect("valid patterns")
    }

    #[test]
    fn include_patterns_match_whole_relative_paths_case_insensitively() {
        let globs = patterns(&["**/*.txt", "events/*.gui"]);
        assert!(globs.matches("events/flavor_kni.txt"));
        assert!(globs.matches("EVENTS/Flavor_Kni.TXT"));
        assert!(globs.matches("common/decisions/some.txt"));
        assert!(globs.matches("events/panel.gui"));
        assert!(!globs.matches("interface/panel.gui"));
        assert!(!globs.matches("events/deeply/nested/panel.gui"));
        assert!(!globs.matches("events/flavor_kni.yml"));
    }

    #[test]
    fn include_patterns_without_separator_address_only_the_top_level() {
        let globs = patterns(&["*.txt"]);
        assert!(globs.matches("readme.txt"));
        assert!(!globs.matches("events/readme.txt"));
    }

    #[test]
    fn include_patterns_normalize_input_and_match_nothing_when_empty() {
        let globs = patterns(&["./Events/**", "Events/**"]);
        assert_eq!(globs.patterns(), &["Events/**".to_owned()]);
        assert!(globs.matches("EVENTS/a/b.txt"));
        let none = patterns(&[]);
        assert!(none.patterns().is_empty());
        assert!(!none.matches("events/a.txt"));
    }

    #[test]
    fn include_patterns_reject_unbounded_input() {
        let too_many = vec!["*.txt".to_owned(); WorkspaceScanFilters::MAX_PATTERNS + 1];
        assert_eq!(
            GlobIncludePatterns::new(too_many),
            Err(WorkspaceScanFilterError::TooMany {
                kind: "include",
                limit: WorkspaceScanFilters::MAX_PATTERNS,
            })
        );
        let too_long = vec!["a".repeat(WorkspaceScanFilters::MAX_PATTERN_LENGTH + 1)];
        assert_eq!(
            GlobIncludePatterns::new(too_long),
            Err(WorkspaceScanFilterError::TooLong {
                kind: "include",
                limit: WorkspaceScanFilters::MAX_PATTERN_LENGTH,
            })
        );
    }
}
