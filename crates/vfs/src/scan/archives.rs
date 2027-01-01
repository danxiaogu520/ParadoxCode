//! Discover archive tiers and read virtual entries within scan limits.

use super::{decode_source_bytes, record_scan_issue};
use crate::model::{
    WorkspaceError, WorkspaceScanFilters, WorkspaceScanIssueKind, WorkspaceScanLimits,
    WorkspaceScanReport, WorkspaceScanToken,
};
use rules::{GameProfile, SourceEncoding};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use text::{AbsPath, LogicalPath};

// ZIP central-directory decoding alternates between short reads, position
// queries and small seeks. BufReader::seek discards its unread data even
// when the next field is in the buffer. Use seek_relative and remember the
// logical cursor instead. Each reader belongs to one newly opened archive.
struct ArchiveReader<R> {
    input: BufReader<R>,
    position: u64,
}

impl<R: Read> Read for ArchiveReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(bytes)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl<R: Read + Seek> Seek for ArchiveReader<R> {
    fn seek(&mut self, request: SeekFrom) -> io::Result<u64> {
        let relative = match request {
            SeekFrom::Current(offset) => self
                .position
                .checked_add_signed(offset)
                .map(|next| (offset, next)),
            SeekFrom::Start(next) => i64::try_from(i128::from(next) - i128::from(self.position))
                .ok()
                .map(|offset| (offset, next)),
            SeekFrom::End(_) => None,
        };
        if let Some((offset, next)) = relative {
            self.input.seek_relative(offset)?;
            self.position = next;
        } else {
            self.position = self.input.seek(request)?;
        }
        Ok(self.position)
    }

    fn stream_position(&mut self) -> io::Result<u64> {
        Ok(self.position)
    }
}

fn open_archive(
    file: fs::File,
) -> zip::result::ZipResult<zip::ZipArchive<ArchiveReader<fs::File>>> {
    zip::ZipArchive::new(ArchiveReader {
        input: BufReader::with_capacity(64 * 1024, file),
        position: 0,
    })
}

/// Supplements discovery with read-only archive tiers (see
/// [`GameProfile::scan_archive_roots`]). Extracted archive directories are walked like any
/// other directory, and every `*.zip` inside a tier is opened so its matching entries join
/// discovery as virtual files addressed as `<zip path>!<entry path>`. Entries already
/// discovered by the main pass keep precedence, so a tier can only add names the extracted
/// game data does not carry.
#[allow(clippy::too_many_arguments)]
pub(super) fn collect_archive_files(
    root: &std::path::Path,
    profile: &GameProfile,
    filters: &WorkspaceScanFilters,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    output: &mut Vec<(LogicalPath, AbsPath)>,
    seen: &mut BTreeSet<LogicalPath>,
    cancellation: &WorkspaceScanToken,
) -> Result<(), WorkspaceError> {
    for archive_root in &profile.scan_archive_roots {
        cancellation.checkpoint()?;
        let current = root.join(archive_root);
        if !current.is_dir() {
            continue;
        }
        walk_archive_tier(
            root,
            &current,
            0,
            profile,
            filters,
            limits,
            report,
            output,
            seen,
            cancellation,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk_archive_tier(
    root: &std::path::Path,
    current: &std::path::Path,
    depth: usize,
    profile: &GameProfile,
    filters: &WorkspaceScanFilters,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    output: &mut Vec<(LogicalPath, AbsPath)>,
    seen: &mut BTreeSet<LogicalPath>,
    cancellation: &WorkspaceScanToken,
) -> Result<(), WorkspaceError> {
    cancellation.checkpoint()?;
    let entries = match fs::read_dir(current) {
        Ok(entries) => entries,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::DirectoryUnreadable,
                current.to_owned(),
                error.to_string(),
            );
            return Ok(());
        }
    };
    let mut entries = entries.filter_map(|entry| entry.ok()).collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        cancellation.checkpoint()?;
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                record_scan_issue(
                    report,
                    limits,
                    WorkspaceScanIssueKind::DirectoryEntryUnreadable,
                    path.clone(),
                    error.to_string(),
                );
                continue;
            }
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if depth >= limits.max_depth {
                record_scan_issue(
                    report,
                    limits,
                    WorkspaceScanIssueKind::DepthLimitExceeded,
                    path,
                    format!(
                        "archive tier nesting exceeds the configured limit of {}",
                        limits.max_depth
                    ),
                );
                continue;
            }
            walk_archive_tier(
                root,
                &path,
                depth + 1,
                profile,
                filters,
                limits,
                report,
                output,
                seen,
                cancellation,
            )?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
        {
            collect_zip_entries(
                &path,
                profile,
                filters,
                limits,
                report,
                output,
                seen,
                cancellation,
            )?;
            continue;
        }
        // Extracted tiers keep the game layout one pack directory below the tier, so
        // `builtin_dlc/<pack>/interface/foo.gfx` surfaces as `interface/foo.gfx`.
        let Some(relative) = path
            .strip_prefix(root)
            .ok()
            .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        else {
            continue;
        };
        if !archive_entry_has_allowed_extension(&relative, profile) {
            continue;
        }
        let Some(logical) = archive_flattened_logical_path(&relative) else {
            continue;
        };
        push_archive_entry(
            logical,
            AbsPath::normalize(&path),
            filters,
            limits,
            report,
            output,
            seen,
        );
    }
    Ok(())
}

/// Enumerates the matching entries of one zip archive and adds them as virtual files.
#[allow(clippy::too_many_arguments)]
fn collect_zip_entries(
    zip_path: &std::path::Path,
    profile: &GameProfile,
    filters: &WorkspaceScanFilters,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    output: &mut Vec<(LogicalPath, AbsPath)>,
    seen: &mut BTreeSet<LogicalPath>,
    cancellation: &WorkspaceScanToken,
) -> Result<(), WorkspaceError> {
    let file = match fs::File::open(zip_path) {
        Ok(file) => file,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                zip_path.to_owned(),
                error.to_string(),
            );
            return Ok(());
        }
    };
    let archive = match open_archive(file) {
        Ok(archive) => archive,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                zip_path.to_owned(),
                format!("zip archive could not be opened: {error}"),
            );
            return Ok(());
        }
    };
    // Zip payloads already use the game-data layout (`interface/foo.gfx`), so entry
    // names map to logical paths verbatim.
    let mut names = Vec::with_capacity(archive.len());
    for name in archive.file_names() {
        match name {
            Ok(name) => names.push(name.into_owned()),
            Err(error) => record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                zip_path.to_owned(),
                format!("zip entry name could not be decoded: {error}"),
            ),
        }
    }
    names.sort();
    for name in names {
        cancellation.checkpoint()?;
        if name.ends_with('/') || !archive_entry_has_allowed_extension(&name, profile) {
            continue;
        }
        let Ok(logical) = LogicalPath::parse(&name) else {
            continue;
        };
        let virtual_path = PathBuf::from(format!("{}!{}", zip_path.display(), name));
        push_archive_entry(
            logical,
            AbsPath::normalize(&virtual_path),
            filters,
            limits,
            report,
            output,
            seen,
        );
    }
    Ok(())
}

/// Strips the tier directory plus one content-pack segment from an extracted tier path:
/// `builtin_dlc/<pack>/interface/foo.gfx` -> `interface/foo.gfx`.
fn archive_flattened_logical_path(relative: &str) -> Option<LogicalPath> {
    let mut segments = relative.split('/');
    segments.next()?;
    segments.next()?;
    let flattened = segments.collect::<Vec<_>>().join("/");
    LogicalPath::parse(&flattened).ok()
}

fn archive_entry_has_allowed_extension(name: &str, profile: &GameProfile) -> bool {
    let Some((_, extension)) = name
        .rsplit('/')
        .next()
        .and_then(|file| file.rsplit_once('.'))
    else {
        return false;
    };
    profile
        .scan_archive_extensions
        .iter()
        .any(|allowed| extension.eq_ignore_ascii_case(allowed.strip_prefix('.').unwrap_or(allowed)))
}

fn push_archive_entry(
    logical: LogicalPath,
    physical: AbsPath,
    filters: &WorkspaceScanFilters,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    output: &mut Vec<(LogicalPath, AbsPath)>,
    seen: &mut BTreeSet<LogicalPath>,
) {
    if filters.ignores_file(logical.as_str()) {
        return;
    }
    // Tiers are supplementary: once the discovery budget is spent, stop adding instead
    // of failing the whole scan.
    if report.discovered_files >= limits.max_files {
        return;
    }
    if !seen.insert(logical.clone()) {
        return;
    }
    report.discovered_files = report.discovered_files.saturating_add(1);
    output.push((logical, physical));
}

/// Splits a virtual archive path (`<zip path>!<entry path>`) back into its parts.
///
/// Only the separator following a ZIP extension denotes an archive. Mods often
/// use a leading exclamation mark to control the load order of ordinary files.
/// Both the directory containing the ZIP and its members can include that mark.
pub fn split_archive_path(path: &std::path::Path) -> Option<(PathBuf, String)> {
    let text = path.to_str()?;
    text.rmatch_indices('!').find_map(|(at, _)| {
        // Path::extension strips a trailing separator in "folder.zip/!file".
        let prefix = &text[..at];
        let entry = &text[at + 1..];
        if entry.is_empty()
            || !prefix
                .get(at.checked_sub(4)?..)?
                .eq_ignore_ascii_case(".zip")
        {
            return None;
        }
        Some((PathBuf::from(prefix), entry.to_owned()))
    })
}

/// Reads the raw bytes of one zip entry addressed through a virtual scan path.
///
/// The read is bounded by `max_bytes`; a missing archive or entry, an unreadable
/// entry, or one that exceeds the bound all yield `None` so callers can treat an
/// archive member like any other unresolvable file reference.
#[must_use]
pub fn read_archive_entry_bytes(
    zip_path: &std::path::Path,
    entry: &str,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    let file = fs::File::open(zip_path).ok()?;
    let mut archive = open_archive(file).ok()?;
    let mut entry_file = archive.by_name(entry).ok()?;
    let mut bytes = Vec::new();
    Read::take(&mut entry_file, max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).map_or(true, |size| size > max_bytes) {
        return None;
    }
    Some(bytes)
}

/// Reads one entry out of a zip archive addressed through a virtual scan path.
pub(super) fn read_archive_entry(
    zip_path: &std::path::Path,
    entry: &str,
    limits: WorkspaceScanLimits,
    report: &mut WorkspaceScanReport,
    cancellation: &WorkspaceScanToken,
    source_encoding: SourceEncoding,
) -> Result<Option<String>, WorkspaceError> {
    let file = match fs::File::open(zip_path) {
        Ok(file) => file,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                zip_path.to_owned(),
                error.to_string(),
            );
            return Ok(None);
        }
    };
    let mut archive = match open_archive(file) {
        Ok(archive) => archive,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                zip_path.to_owned(),
                format!("zip archive could not be opened: {error}"),
            );
            return Ok(None);
        }
    };
    let mut entry_file = match archive.by_name(entry) {
        Ok(entry_file) => entry_file,
        Err(error) => {
            record_scan_issue(
                report,
                limits,
                WorkspaceScanIssueKind::FileUnreadable,
                PathBuf::from(format!("{}!{}", zip_path.display(), entry)),
                format!("zip entry could not be read: {error}"),
            );
            return Ok(None);
        }
    };
    let mut bytes = Vec::new();
    if let Err(error) =
        Read::take(&mut entry_file, limits.max_file_size.saturating_add(1)).read_to_end(&mut bytes)
    {
        record_scan_issue(
            report,
            limits,
            WorkspaceScanIssueKind::FileUnreadable,
            PathBuf::from(format!("{}!{}", zip_path.display(), entry)),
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
            PathBuf::from(format!("{}!{}", zip_path.display(), entry)),
            format!(
                "zip entry size {} exceeds the configured limit of {} bytes",
                bytes.len(),
                limits.max_file_size
            ),
        );
        return Ok(None);
    }
    let virtual_path = PathBuf::from(format!("{}!{}", zip_path.display(), entry));
    Ok(decode_source_bytes(
        &bytes,
        source_encoding,
        &virtual_path,
        limits,
        report,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn archive_seeks_match_an_unbuffered_cursor_across_buffer_boundaries() {
        let bytes = (0..=255u8).cycle().take(13_557).collect::<Vec<_>>();
        let mut expected = Cursor::new(bytes.as_slice());
        let mut buffered = ArchiveReader {
            input: BufReader::with_capacity(29, Cursor::new(bytes.as_slice())),
            position: 0,
        };
        for step in 0..2400 {
            let seek = match step % 7 {
                0 => SeekFrom::Start((step * 117) % 13_580),
                1 => SeekFrom::Current(9),
                2 => SeekFrom::Current(-5),
                3 => SeekFrom::End(-41),
                4 => SeekFrom::Start(13_620),
                5 => SeekFrom::Current(-75),
                _ => SeekFrom::Start(0),
            };
            assert_eq!(buffered.seek(seek).unwrap(), expected.seek(seek).unwrap());
            assert_eq!(buffered.stream_position().unwrap(), expected.position());
            let count =
                ((step * 11) % 73).min(13_557u64.saturating_sub(expected.position())) as usize;
            let mut actual = vec![0; count];
            let mut plain = vec![0; count];
            buffered.read_exact(&mut actual).unwrap();
            expected.read_exact(&mut plain).unwrap();
            assert_eq!(actual, plain);
            assert_eq!(buffered.stream_position().unwrap(), expected.position());
        }
        buffered.rewind().unwrap();
        assert!(buffered.seek(SeekFrom::Current(-1)).is_err());
        assert_eq!(buffered.stream_position().unwrap(), 0);
    }
}
