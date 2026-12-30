//! Prepare workspace formatting edits and report per-file outcomes.

use super::*;

/// Outcome of formatting one Project file during a `pdc/formatWorkspace` pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkspaceFileFormatOutcome {
    Formatted,
    Unchanged,
    /// The parser reported errors or the rewrite failed safety validation; the
    /// file is left untouched.
    SkippedUnsafe,
    /// The file could not be decoded or re-encoded losslessly.
    SkippedLegacyEncoding,
    Failed,
}

/// Formats one on-disk script file in place.
///
/// The file is re-read from disk rather than taken from the snapshot so the
/// rewrite reflects the current file and preserves its encoding. The formatter's
/// safety pipeline (no parse errors, token equivalence, idempotence) gates every write.
fn format_workspace_file(
    path: &AbsPath,
    logical_path: &text::LogicalPath,
    ir: &rules::ir::RulesIr,
    source_encoding: SourceEncoding,
) -> WorkspaceFileFormatOutcome {
    let bytes = match fs::read(path.as_path()) {
        Ok(bytes) => bytes,
        Err(_) => return WorkspaceFileFormatOutcome::Failed,
    };
    let Some((text, encoding)) = DiskSourceEncoding::decode(&bytes, source_encoding) else {
        return WorkspaceFileFormatOutcome::SkippedLegacyEncoding;
    };
    if crate::requests::skip_txt_formatting(logical_path.as_str(), &text) {
        return WorkspaceFileFormatOutcome::SkippedLegacyEncoding;
    }
    let parsed = parser::parse(parser::FileFormat::Script, &text);
    // Writing a whole file only needs the verified output. Replaying each
    // edit with replace_range repeatedly moves the suffix of a large file.
    let formatted = match game::eu4::format_document_text(&parsed, Some(logical_path), ir) {
        Ok(Some(text)) => text,
        Ok(None) => return WorkspaceFileFormatOutcome::Unchanged,
        Err(_) => return WorkspaceFileFormatOutcome::SkippedUnsafe,
    };
    let Some(formatted_bytes) = encoding.encode(&formatted) else {
        return WorkspaceFileFormatOutcome::SkippedLegacyEncoding;
    };
    match fs::write(path.as_path(), formatted_bytes) {
        Ok(()) => WorkspaceFileFormatOutcome::Formatted,
        Err(_) => WorkspaceFileFormatOutcome::Failed,
    }
}

/// Formats every Project script file in place and aggregates the outcome
/// for the explicit `pdc/formatWorkspace` command. Localisation files are out
/// of scope by design; vanilla and dependency roots are read-only reference
/// material and never written.
pub(super) fn format_workspace_files(
    host: &AnalysisHost,
    scan_cancellation: &WorkspaceScanToken,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<WorkspaceFormatSummary, WorkspaceError> {
    let snapshot = host.snapshot();
    let mut files = snapshot
        .source_files()
        .values()
        .filter(|file| {
            snapshot
                .source_roots()
                .iter()
                .any(|root| root.id == file.root_id && root.kind == SourceRootKind::Project)
        })
        .filter(|file| {
            snapshot
                .rules()
                .classify(&file.logical_path)
                .is_some_and(|category| category.parser == rules::ParserKind::Script)
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| {
        left.logical_path
            .as_str()
            .cmp(right.logical_path.as_str())
            .then_with(|| left.physical_path.cmp(&right.physical_path))
    });

    let mut summary = WorkspaceFormatSummary {
        total_files: files.len(),
        ..WorkspaceFormatSummary::default()
    };
    // A native editor may show a replacement character even if the disk
    // fallback can read the same bytes as Windows-1252. Respect either signal.
    let unsafe_overlays = snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
        .filter_map(|document| {
            let path = document.path.as_ref()?;
            crate::requests::skip_txt_formatting(&path.as_path().to_string_lossy(), document.text())
                .then_some(path)
        })
        .collect::<HashSet<_>>();
    // Per-file formatting is independent disk-bound work; the bounded
    // worker-stealing pool mirrors `workspace_validation_result` so a full-mod
    // pass stays polite instead of saturating every core.
    let outcomes = std::sync::Mutex::new((0..files.len()).map(|_| None).collect::<Vec<_>>());
    let next_file = std::sync::atomic::AtomicUsize::new(0);
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let completed = std::sync::atomic::AtomicUsize::new(0);
    let reported = std::sync::atomic::AtomicUsize::new(0);
    let report_step = (files.len() / 50).max(1);
    let worker_count = std::env::var("PDC_FORMAT_WORKERS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(crate::DEFAULT_WORKSPACE_FORMAT_WORKERS)
        .clamp(1, crate::MAX_WORKSPACE_FORMAT_WORKERS);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    if cancelled.load(std::sync::atomic::Ordering::Relaxed)
                        || scan_cancellation.is_cancelled()
                    {
                        return;
                    }
                    let index = next_file.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(file) = files.get(index) else {
                        return;
                    };
                    let outcome = if unsafe_overlays.contains(&file.physical_path) {
                        WorkspaceFileFormatOutcome::SkippedLegacyEncoding
                    } else {
                        format_workspace_file(
                            &file.physical_path,
                            &file.logical_path,
                            snapshot.ir(),
                            snapshot.game_profile().source_encoding,
                        )
                    };
                    outcomes.lock().expect("format outcome lock poisoned")[index] = Some(outcome);
                    let done = completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let last = reported.load(std::sync::atomic::Ordering::Relaxed);
                    if (done == files.len() || done.saturating_sub(last) >= report_step)
                        && reported
                            .compare_exchange(
                                last,
                                done,
                                std::sync::atomic::Ordering::Relaxed,
                                std::sync::atomic::Ordering::Relaxed,
                            )
                            .is_ok()
                    {
                        progress(done, files.len());
                    }
                }
            });
        }
    });
    if cancelled.load(std::sync::atomic::Ordering::Relaxed) || scan_cancellation.is_cancelled() {
        return Err(WorkspaceError::Cancelled);
    }
    let outcomes = outcomes.into_inner().expect("format outcome lock poisoned");
    for outcome in outcomes.into_iter().flatten() {
        match outcome {
            WorkspaceFileFormatOutcome::Formatted => {
                summary.formatted_files = summary.formatted_files.saturating_add(1);
            }
            WorkspaceFileFormatOutcome::Unchanged => {
                summary.unchanged_files = summary.unchanged_files.saturating_add(1);
            }
            WorkspaceFileFormatOutcome::SkippedUnsafe => {
                summary.skipped_unsafe_files = summary.skipped_unsafe_files.saturating_add(1);
            }
            WorkspaceFileFormatOutcome::SkippedLegacyEncoding => {
                summary.skipped_legacy_encoding_files =
                    summary.skipped_legacy_encoding_files.saturating_add(1);
            }
            WorkspaceFileFormatOutcome::Failed => {
                summary.failed_files = summary.failed_files.saturating_add(1);
            }
        }
    }
    Ok(summary)
}
