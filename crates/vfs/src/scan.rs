//! Source-root discovery, bounded reads, and source identity helpers.

mod archives;

use archives::{collect_archive_files, read_archive_entry};
pub use archives::{read_archive_entry_bytes, split_archive_path};

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use rules::{GameProfile, SourceEncoding};
use text::{AbsPath, LogicalPath};

use crate::encoding::{DiskSourceEncoding, looks_like_legacy_text};
use crate::model::{
    SourceFile, SourceFileId, SourceRoot, SourceRootId, WorkspaceError, WorkspaceScanFilters,
    WorkspaceScanIssue, WorkspaceScanIssueKind, WorkspaceScanLimits, WorkspaceScanReport,
    WorkspaceScanToken,
};

pub fn record_scan_exclusion(
    report: &mut WorkspaceScanReport,
    limits: WorkspaceScanLimits,
    kind: WorkspaceScanIssueKind,
    path: PathBuf,
    detail: String,
) {
    report.excluded_files = report.excluded_files.saturating_add(1);
    if report.excluded_entries.len() < limits.max_reported_issues {
        report
            .excluded_entries
            .push(WorkspaceScanIssue { kind, path, detail });
    } else {
        report.omitted_exclusions = report.omitted_exclusions.saturating_add(1);
    }
}

pub fn record_scan_issue(
    report: &mut WorkspaceScanReport,
    limits: WorkspaceScanLimits,
    kind: WorkspaceScanIssueKind,
    path: PathBuf,
    detail: String,
) {
    report.skipped_entries = report.skipped_entries.saturating_add(1);
    if report.issues.len() < limits.max_reported_issues {
        report
            .issues
            .push(WorkspaceScanIssue { kind, path, detail });
    } else {
        report.omitted_issues = report.omitted_issues.saturating_add(1);
    }
}

pub fn collect_whitelisted_files(
    root: &std::path::Path,
    profile: &GameProfile,
    filters: &WorkspaceScanFilters,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    output: &mut Vec<(LogicalPath, AbsPath)>,
    cancellation: &WorkspaceScanToken,
) -> Result<(), WorkspaceError> {
    let root_metadata = fs::metadata(root).map_err(WorkspaceError::Io)?;
    if !root_metadata.is_dir() {
        return Err(WorkspaceError::Io(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!(
                "workspace source root is not a directory: {}",
                root.display()
            ),
        )));
    }

    let mut roots = profile
        .scan_roots()
        .iter()
        .map(|scan_root| {
            LogicalPath::parse(scan_root)
                .map_err(|_| WorkspaceError::InvalidLogicalPath(PathBuf::from(scan_root)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    roots.sort();
    roots.dedup();
    let mut collapsed_roots = Vec::with_capacity(roots.len());
    for scan_root in roots {
        if collapsed_roots.iter().any(|parent: &LogicalPath| {
            parent.as_str() == scan_root.as_str()
                || scan_root
                    .as_str()
                    .strip_prefix(parent.as_str())
                    .is_some_and(|remainder| {
                        let Some(remainder) = remainder.strip_prefix('/') else {
                            return false;
                        };
                        let distance = remainder
                            .split('/')
                            .filter(|component| !component.is_empty())
                            .count();
                        match (
                            profile.scan_root_max_depth(parent.as_str()),
                            profile.scan_root_max_depth(scan_root.as_str()),
                        ) {
                            (None, _) => true,
                            (Some(parent_max_depth), Some(child_max_depth)) => {
                                parent_max_depth >= distance.saturating_add(child_max_depth)
                            }
                            (Some(_), None) => false,
                        }
                    })
        }) {
            continue;
        }
        collapsed_roots.push(scan_root);
    }

    let mut seen = BTreeSet::new();
    let mut scan = DiskScanContext {
        limits,
        profile,
        filters,
        report,
        output,
        seen: &mut seen,
        cancellation,
    };
    for scan_root in collapsed_roots {
        scan.cancellation.checkpoint()?;
        if scan.filters.ignores_directory(scan_root.as_str()) {
            continue;
        }
        let depth = scan_root
            .as_str()
            .split('/')
            .filter(|component| !component.is_empty())
            .count();
        let current = if scan_root.as_str().is_empty() {
            root.to_owned()
        } else {
            root.join(scan_root.as_str())
        };
        if depth > limits.max_depth {
            record_scan_issue(
                scan.report,
                scan.limits,
                WorkspaceScanIssueKind::DepthLimitExceeded,
                current,
                format!(
                    "whitelisted directory depth exceeds the configured limit of {}",
                    limits.max_depth
                ),
            );
            continue;
        }
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                record_scan_issue(
                    scan.report,
                    scan.limits,
                    WorkspaceScanIssueKind::DirectoryUnreadable,
                    current,
                    error.to_string(),
                );
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            record_scan_issue(
                scan.report,
                scan.limits,
                WorkspaceScanIssueKind::SymlinkSkipped,
                current,
                "symbolic links are not followed during workspace discovery".to_owned(),
            );
            continue;
        }
        if !metadata.is_dir() {
            continue;
        }
        collect_disk_files(
            root,
            &current,
            depth,
            depth,
            profile.scan_root_max_depth(scan_root.as_str()),
            &mut scan,
        )?;
    }
    if !profile.scan_archive_roots.is_empty() {
        collect_archive_files(
            root,
            profile,
            filters,
            limits,
            report,
            output,
            &mut seen,
            cancellation,
        )?;
    }
    Ok(())
}

struct DiskScanContext<'a> {
    limits: WorkspaceScanLimits,
    profile: &'a GameProfile,
    filters: &'a WorkspaceScanFilters,
    report: &'a mut WorkspaceScanReport,
    output: &'a mut Vec<(LogicalPath, AbsPath)>,
    seen: &'a mut BTreeSet<LogicalPath>,
    cancellation: &'a WorkspaceScanToken,
}

fn collect_disk_files(
    root: &std::path::Path,
    current: &std::path::Path,
    depth: usize,
    root_depth: usize,
    root_max_relative_depth: Option<usize>,
    scan: &mut DiskScanContext<'_>,
) -> Result<(), WorkspaceError> {
    scan.cancellation.checkpoint()?;
    let entries = match fs::read_dir(current) {
        Ok(entries) => entries,
        Err(error) if depth == 0 => return Err(WorkspaceError::Io(error)),
        Err(error) => {
            record_scan_issue(
                scan.report,
                scan.limits,
                WorkspaceScanIssueKind::DirectoryUnreadable,
                current.to_owned(),
                error.to_string(),
            );
            return Ok(());
        }
    };
    let mut entries = entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry),
            Err(error) => {
                record_scan_issue(
                    scan.report,
                    scan.limits,
                    WorkspaceScanIssueKind::DirectoryEntryUnreadable,
                    current.to_owned(),
                    error.to_string(),
                );
                None
            }
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        scan.cancellation.checkpoint()?;
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                record_scan_issue(
                    scan.report,
                    scan.limits,
                    WorkspaceScanIssueKind::DirectoryEntryUnreadable,
                    path,
                    error.to_string(),
                );
                continue;
            }
        };
        if file_type.is_symlink() {
            record_scan_issue(
                scan.report,
                scan.limits,
                WorkspaceScanIssueKind::SymlinkSkipped,
                path,
                "symbolic links are not followed during workspace discovery".to_owned(),
            );
            continue;
        }
        if file_type.is_dir() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| WorkspaceError::InvalidLogicalPath(path.clone()))?
                .to_string_lossy()
                .replace('\\', "/");
            if scan.filters.ignores_directory(&relative) {
                continue;
            }
            let relative_depth = depth.saturating_sub(root_depth);
            if root_max_relative_depth.is_some_and(|max_depth| relative_depth >= max_depth) {
                continue;
            }
            if ignored_workspace_directory(&entry.file_name()) {
                continue;
            }
            if depth >= scan.limits.max_depth {
                record_scan_issue(
                    scan.report,
                    scan.limits,
                    WorkspaceScanIssueKind::DepthLimitExceeded,
                    path,
                    format!(
                        "directory nesting exceeds the configured limit of {}",
                        scan.limits.max_depth
                    ),
                );
                continue;
            }
            collect_disk_files(
                root,
                &path,
                depth + 1,
                root_depth,
                root_max_relative_depth,
                scan,
            )?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| WorkspaceError::InvalidLogicalPath(path.clone()))?
            .to_string_lossy()
            .replace('\\', "/");
        if scan.filters.ignores_file(&relative) {
            continue;
        }
        if scan.report.discovered_files >= scan.limits.max_files {
            return Err(WorkspaceError::FileLimitExceeded {
                limit: scan.limits.max_files,
            });
        }
        scan.report.discovered_files = scan.report.discovered_files.saturating_add(1);
        if !scan.profile.allows_scan_file(&relative) {
            record_scan_exclusion(
                scan.report,
                scan.limits,
                WorkspaceScanIssueKind::OutsideProfile,
                path,
                "file is outside the active game scan profile".to_owned(),
            );
            continue;
        }
        let logical = LogicalPath::parse(&relative)
            .map_err(|_| WorkspaceError::InvalidLogicalPath(path.clone()))?;
        if !scan.seen.insert(logical.clone()) {
            continue;
        }
        scan.output.push((logical, AbsPath::normalize(&path)));
    }
    Ok(())
}

fn ignored_workspace_directory(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(".git" | ".hg" | ".svn" | "node_modules" | "target")
    )
}

pub fn read_source_file(
    path: &std::path::Path,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    source_encoding: SourceEncoding,
) -> Option<String> {
    read_source_file_cancellable(
        path,
        limits,
        report,
        &WorkspaceScanToken::new(),
        source_encoding,
    )
    .ok()
    .flatten()
}

/// Reads source text and the metadata of the same opened file for reusable content caches.
/// Archive entries return their container metadata; ordinary scan readers keep their text-only API.
pub fn read_source_file_with_metadata(
    path: &std::path::Path,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    source_encoding: SourceEncoding,
) -> Option<(String, Option<fs::Metadata>)> {
    read_source_file_with_metadata_cancellable(
        path,
        limits,
        report,
        &WorkspaceScanToken::new(),
        source_encoding,
    )
    .ok()
    .flatten()
}

pub fn read_source_file_cancellable(
    path: &std::path::Path,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    cancellation: &WorkspaceScanToken,
    source_encoding: SourceEncoding,
) -> Result<Option<String>, WorkspaceError> {
    read_source_file_with_metadata_cancellable(path, limits, report, cancellation, source_encoding)
        .map(|result| result.map(|(text, _)| text))
}

fn read_source_file_with_metadata_cancellable(
    path: &std::path::Path,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    cancellation: &WorkspaceScanToken,
    source_encoding: SourceEncoding,
) -> Result<Option<(String, Option<fs::Metadata>)>, WorkspaceError> {
    cancellation.checkpoint()?;
    if let Some((zip_path, entry)) = split_archive_path(path) {
        return read_archive_entry(
            &zip_path,
            &entry,
            limits,
            report,
            cancellation,
            source_encoding,
        )
        .map(|result| result.map(|text| (text, fs::metadata(&zip_path).ok())));
    }
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                path.to_owned(),
                error.to_string(),
            );
            return Ok(None);
        }
    };
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::MetadataUnreadable,
                path.to_owned(),
                error.to_string(),
            );
            return Ok(None);
        }
    };
    if !metadata.is_file() {
        record_scan_issue(
            report,
            limits,
            WorkspaceScanIssueKind::FileUnreadable,
            path.to_owned(),
            "source path is not a regular file".to_owned(),
        );
        return Ok(None);
    }
    if metadata.len() > limits.max_file_size {
        record_scan_issue(
            report,
            limits,
            WorkspaceScanIssueKind::FileTooLarge,
            path.to_owned(),
            format!(
                "file size {} exceeds the configured limit of {} bytes",
                metadata.len(),
                limits.max_file_size
            ),
        );
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    if let Err(error) = file
        .take(limits.max_file_size.saturating_add(1))
        .read_to_end(&mut bytes)
    {
        record_scan_issue(
            report,
            limits,
            WorkspaceScanIssueKind::FileUnreadable,
            path.to_owned(),
            error.to_string(),
        );
        return Ok(None);
    }
    cancellation.checkpoint()?;
    if u64::try_from(bytes.len()).map_or(true, |size| size > limits.max_file_size) {
        record_scan_issue(
            report,
            limits,
            WorkspaceScanIssueKind::FileTooLarge,
            path.to_owned(),
            format!(
                "file grew beyond the configured limit of {} bytes",
                limits.max_file_size
            ),
        );
        return Ok(None);
    }
    Ok(
        decode_source_bytes(&bytes, source_encoding, path, limits, report)
            .map(|text| (text, Some(metadata))),
    )
}

/// Decodes raw source bytes into scan text, recording the same recovery notices for
/// archive entries as for disk files.
fn decode_source_bytes(
    bytes: &[u8],
    source_encoding: SourceEncoding,
    path: &std::path::Path,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
) -> Option<String> {
    let (text, encoding_recovered) = match DiskSourceEncoding::decode(bytes, source_encoding) {
        Some((text, encoding)) => {
            if encoding == DiskSourceEncoding::Windows1252 {
                report.legacy_encoded_files = report.legacy_encoded_files.saturating_add(1);
            }
            (text, false)
        }
        None if looks_like_legacy_text(bytes) => (String::from_utf8_lossy(bytes), true),
        None => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::InvalidUtf8,
                path.to_owned(),
                "invalid UTF-8, BOM-marked UTF-16, or profile fallback encoding".to_owned(),
            );
            return None;
        }
    };
    let (text, sanitized) = sanitize_recovered_text(text.into_owned());
    if encoding_recovered || sanitized {
        record_scan_notice(
            report,
            limits,
            WorkspaceScanIssueKind::EncodingRecovered,
            path.to_owned(),
            "one or more encoded source spans were replaced with whitespace; surrounding syntax was retained"
                .to_owned(),
        );
    }
    Some(text)
}

fn record_scan_notice(
    report: &mut WorkspaceScanReport,
    limits: WorkspaceScanLimits,
    kind: WorkspaceScanIssueKind,
    path: PathBuf,
    detail: String,
) {
    if report.issues.len() < limits.max_reported_issues {
        report
            .issues
            .push(WorkspaceScanIssue { kind, path, detail });
    } else {
        report.omitted_issues = report.omitted_issues.saturating_add(1);
    }
}

/// Replaces malformed game-encoded spans without discarding the containing source file.
///
/// EU4 stores some localised text in a game-specific byte encoding. After decoding with
/// replacement characters, the surrounding script/localisation structure is still useful to
/// the index. Quoted values are blanked as one token, comments are blanked to the end of their
/// line, and other malformed bare tokens are blanked up to a structural delimiter. Structural
/// braces are retained for bare tokens, while braces inside comments are blanked with the rest of
/// the comment so commented-out script cannot become active syntax.
fn sanitize_recovered_text(text: String) -> (String, bool) {
    // Valid text needs no character array or per-character damage flags.
    let mut damage = damaged_scalars(&text).peekable();
    if damage.peek().is_none() {
        drop(damage);
        return (text, false);
    }
    let mut chars = text.chars().collect::<Vec<_>>();
    let quotes = quoted_spans(&chars);
    let mut quotes = quotes.into_iter().peekable();
    let mut masked_until = 0;
    let mut line_start = 0;
    let mut line_end = 0;
    let mut checked_until = 0;
    for index in damage {
        if index < masked_until {
            continue;
        }
        // Damage sites, quoted spans and lines are all in source order.
        while quotes.peek().is_some_and(|&(_, end)| end <= index) {
            quotes.next();
        }
        if let Some(&(start, end)) = quotes.peek()
            && start <= index
        {
            blank(&mut chars[start + 1..end]);
            masked_until = end;
            continue;
        }
        if index >= line_end {
            line_start = chars[..index]
                .iter()
                .rposition(|ch| *ch == '\n')
                .map_or(0, |at| at + 1);
            line_end = chars[index..]
                .iter()
                .position(|ch| *ch == '\n')
                .map_or(chars.len(), |at| index + at);
            checked_until = line_start;
        }
        if let Some(offset) = chars[checked_until..index].iter().position(|ch| *ch == '#') {
            blank(&mut chars[checked_until + offset..line_end]);
            masked_until = line_end;
            continue;
        }
        checked_until = index + 1;

        let start = chars[line_start..=index]
            .iter()
            .rposition(|character| {
                character.is_whitespace() || matches!(character, '=' | '{' | '}' | ':')
            })
            .map_or(line_start, |offset| line_start + offset + 1);
        let end = chars[index..line_end]
            .iter()
            .position(|character| character.is_whitespace() || matches!(character, '{' | '}' | '#'))
            .map_or(line_end, |offset| index + offset);
        // A damaged control can itself be a whitespace delimiter.
        if start < end {
            blank(&mut chars[start..end]);
            masked_until = end;
        }
    }
    (chars.into_iter().collect(), true)
}

fn blank(span: &mut [char]) {
    for ch in span {
        if !matches!(*ch, '\r' | '\n') {
            *ch = ' ';
        }
    }
}

/// EU4dll markers followed by two payload characters form one intact
/// escape. Truncated escapes leave the remaining scalar to be checked too.
fn damaged_scalars(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut chars = text.chars().enumerate();
    std::iter::from_fn(move || {
        while let Some((index, ch)) = chars.next() {
            if matches!(ch, '\u{0010}'..='\u{0013}') {
                let mut rest = chars.clone();
                if rest.nth(1).is_some() {
                    chars = rest;
                    continue;
                }
            }
            if ch == '\u{fffd}' || (ch.is_control() && !matches!(ch, '\t' | '\r' | '\n')) {
                return Some(index);
            }
        }
        None
    })
}

fn quoted_spans(chars: &[char]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut opening = None;
    let mut escaped = false;
    let mut comment = false;
    for (index, character) in chars.iter().copied().enumerate() {
        if let Some(start) = opening {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                spans.push((start, index));
                opening = None;
            }
        } else if comment {
            if character == '\n' {
                comment = false;
            }
        } else if character == '#' {
            comment = true;
        } else if character == '"' {
            opening = Some(index);
        }
    }
    if let Some(start) = opening {
        spans.push((start, chars.len()));
    }
    spans
}

pub fn stable_file_id(root: SourceRootId, logical: &LogicalPath) -> u64 {
    let mut value = 0xcbf29ce484222325_u64 ^ u64::from(root.get());
    for byte in logical.as_str().bytes() {
        value = (value ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    value
}

/// Priority of one source root during overlay resolution.
///
/// Priorities come exclusively from the globally unique `order` assigned by the workspace
/// configuration (Vanilla 0, dependencies 1..n, Project n+1). The root kind is a layer
/// identity and never participates in priority arithmetic.
pub fn root_priority(root: &SourceRoot) -> u64 {
    u64::from(root.order)
}

pub fn source_priorities(
    roots: &[SourceRoot],
    files: &BTreeMap<SourceFileId, SourceFile>,
) -> BTreeMap<SourceFileId, u64> {
    files
        .values()
        .filter_map(|file| {
            roots
                .iter()
                .find(|root| root.id == file.root_id)
                .map(|root| (file.id, root_priority(root)))
        })
        .collect()
}

#[cfg(test)]
mod tests;
