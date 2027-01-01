mod documents;
mod format;
mod maintenance;
mod requests;
mod scan;
mod validation;

use validation::workspace_validation_result;

use format::format_workspace_files;

use super::*;
use crate::MAX_WORKSPACE_DIAGNOSTIC_PUBLICATIONS;
use crate::uri::FileUri;
use engine::DiskSourceEncoding;
use rules::SourceEncoding;
use std::fs;

// Whole-document semantic-token queries share one CPU slot. Completion and
// explicit navigation queries bypass it; queued paints observe cancellation promptly.
struct PaintPermit;
static PAINT_BUSY: AtomicBool = AtomicBool::new(false);
impl PaintPermit {
    fn acquire(cancellation: &CancellationToken) -> Result<Self, RpcError> {
        loop {
            if cancellation.is_cancelled() {
                return Err(RpcError::new(REQUEST_CANCELLED, "request was cancelled"));
            }
            if PAINT_BUSY
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                return Ok(Self);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for PaintPermit {
    fn drop(&mut self) {
        PAINT_BUSY.store(false, Ordering::Release);
    }
}

/// Serializes workspace diagnostics once and hashes the bytes so the publish
/// loop can diff by hash and reuse the payload without rebuilding a Value tree.
fn encode_workspace_publication<T: serde::Serialize>(
    values: T,
) -> Result<(std::sync::Arc<serde_json::value::RawValue>, u64), serde_json::Error> {
    use std::hash::{Hash, Hasher};
    let payload: Arc<serde_json::value::RawValue> =
        Arc::from(serde_json::value::to_raw_value(&values)?);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    payload.get().as_bytes().hash(&mut hasher);
    Ok((payload, hasher.finish()))
}

/// Validates only the files touched by one watched-file batch instead of the
/// whole workspace. Deleted paths publish an empty diagnostic list so stale
/// entries clear. Cross-file impact — a change in one file altering another
/// file's diagnostics — is not tracked here; the explicit `validateWorkspace`
/// command and the post-ready full pass remain the full-fidelity paths.
fn changed_files_validation_result(
    host: &AnalysisHost,
    changes: &[DiskFileChange],
    scan_cancellation: &WorkspaceScanToken,
    diagnostic_rules: &BTreeMap<String, Option<Severity>>,
) -> Result<WorkspaceValidationResult, WorkspaceError> {
    let snapshot = host.snapshot();
    let open_documents = snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
        .filter_map(|document| document.path.clone().map(|path| (path, document)))
        .collect::<HashMap<_, _>>();
    let mut summary = WorkspaceValidationSummary {
        total_files: changes.len(),
        ..WorkspaceValidationSummary::default()
    };
    let mut publications = Vec::new();
    let mut clear_uris = Vec::new();
    let cancellation = CancellationToken::new();
    for change in changes {
        if scan_cancellation.is_cancelled() {
            return Err(WorkspaceError::Cancelled);
        }
        let uri = match FileUri::from_path(&change.path) {
            Ok(uri) => uri.into_string(),
            Err(_) => continue,
        };
        if change.kind == DiskFileChangeKind::Deleted {
            clear_uris.push(uri);
            summary.validated_files = summary.validated_files.saturating_add(1);
            continue;
        }
        let Some(file) = snapshot
            .source_file_id_for_path(&change.path)
            .and_then(|id| snapshot.source_files().get(&id))
        else {
            continue;
        };
        if snapshot.excludes_diagnostics(file.logical_path.as_str()) {
            continue;
        }
        if open_documents.contains_key(&file.physical_path) {
            // Open overlays are re-diagnosed by the document worker after the
            // host commit; publishing here would race its newer text.
            continue;
        }
        let Some(state) = snapshot.file_state(file.id) else {
            continue;
        };
        let diagnostics =
            source_file_diagnostics_with_cancellation(&snapshot, file.id, &cancellation)
                .map_err(|_| WorkspaceError::Cancelled)?;
        let filtered = filter_diagnostics(diagnostics, diagnostic_rules);
        DiagnosticCounts::from_diagnostics(&filtered).add_to(&mut summary);
        if filtered.is_empty() {
            clear_uris.push(uri);
            continue;
        }
        let line_index = LineIndex::new(state.source());
        let source = state.source_handle();
        let values = filtered_diagnostic_values(
            filtered,
            Some(&snapshot),
            &line_index,
            &source,
            diagnostic_rules,
        );
        let payload = encode_workspace_publication(values).map_err(|error| {
            WorkspaceError::Io(io::Error::other(format!(
                "failed to serialize changed-file diagnostics: {error}"
            )))
        })?;
        publications.push(WorkspaceDiagnosticPublication {
            uri,
            payload: payload.0,
            hash: payload.1,
        });
    }
    Ok(WorkspaceValidationResult {
        summary,
        publications,
        coverage: WorkspaceDiagnosticCoverage::Changed { clear_uris },
        publish_diagnostics: true,
        cache_updates: Vec::new(),
        reused_files: 0,
    })
}

impl LspServer {
    /// Starts an explicit `workspace/executeCommand` refresh or validation request. Both commands
    /// share the same cloned-host and revision-checked commit path as the quiet pass, but are not
    /// idle gated.
    pub(super) fn spawn_reindex_command<'scope, 'environment>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightReindexCommand>,
        busy: bool,
        message: &Value,
    ) -> bool {
        if self.state != ServerState::Initialized || in_flight.is_some() || busy {
            return false;
        }
        let Some(object) = message.as_object() else {
            return false;
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION)
            || object.get("method").and_then(Value::as_str) != Some("workspace/executeCommand")
        {
            return false;
        }
        let Some(id) = object.get("id").filter(|id| !id.is_null()) else {
            return false;
        };
        let Ok(request_id) = RequestId::parse(id) else {
            return false;
        };
        if self.cancelled.contains(&request_id) {
            // Let the ordinary dispatcher produce the standard cancellation response before a
            // worker is created for a request the client already abandoned.
            return false;
        }
        let Ok(params) =
            typed_params::<ExecuteCommandParams>(object.get("params"), "executeCommand")
        else {
            return false;
        };
        let command = match params.command.as_str() {
            "pdc/reindexWorkspace" | "reindexWorkspace" => WorkspaceCommand::Reindex,
            "pdc/reloadLocalisation" => WorkspaceCommand::ReloadLocalisation,
            "pdc/rebuildIndexes" => {
                WorkspaceCommand::Rebuild(match params.arguments.first().and_then(Value::as_str) {
                    Some("project") => Some(SourceRootKind::Project),
                    Some("dependencies") => Some(SourceRootKind::Dependency),
                    Some("vanilla") => Some(SourceRootKind::Vanilla),
                    Some("all") => None,
                    _ => return false,
                })
            }
            "pdc/validateWorkspace" | "validateWorkspace" => WorkspaceCommand::Validate,
            _ => return false,
        };
        let language = if command == WorkspaceCommand::ReloadLocalisation {
            let Some(value) = params
                .arguments
                .first()
                .and_then(Value::as_str)
                .and_then(|v| crate::workspace::normalize_language(v).ok())
            else {
                return false;
            };
            Some(value)
        } else {
            None
        };
        let cache_policy = self.cache_policy.clone();
        let publish_once = command == WorkspaceCommand::Validate
            && params.arguments.first().and_then(Value::as_str) == Some("publish");
        self.mark_activity();

        let base_revision = self.host.snapshot().revision();
        let cancellation = WorkspaceScanToken::new();
        let worker_cancellation = cancellation.clone();
        let publish_workspace_diagnostics = self.workspace_wide_diagnostics;
        let diagnostics_cache = std::sync::Arc::clone(&self.workspace_diagnostics_cache);
        let diagnostic_rules = Arc::clone(&self.diagnostic_rules);
        let mut candidate = self.host.clone();
        let sender = event_sender.clone();
        self.background_reindex_due = None;
        *in_flight = Some(InFlightReindexCommand {
            request_id: request_id.clone(),
            base_revision,
            command,
            cancellation,
        });
        let id = id.clone();
        scope.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(language) = language {
                    candidate.set_preferred_localisation_languages(vec![language]);
                }
                maintenance::refresh(&mut candidate, &cache_policy, command, &worker_cancellation)
                    .and_then(|_| {
                        let summary = (command == WorkspaceCommand::Validate
                            || (command != WorkspaceCommand::ReloadLocalisation
                                && publish_workspace_diagnostics))
                            .then(|| {
                                workspace_validation_result(
                                    &candidate,
                                    &worker_cancellation,
                                    &diagnostic_rules,
                                    publish_workspace_diagnostics || publish_once,
                                    &diagnostics_cache,
                                )
                            })
                            .transpose()?;
                        Ok((candidate, summary))
                    })
            }))
            .unwrap_or_else(|_| {
                Err(WorkspaceError::Io(io::Error::other(
                    "workspace command worker failed unexpectedly",
                )))
            });
            let _ = sender.send(TransportEvent::ReindexCommand(ReindexCommandResult {
                request_id,
                id,
                base_revision,
                command,
                result,
            }));
        });
        true
    }

    /// Starts an explicit `pdc/formatWorkspace` request. The worker formats
    /// Project script files straight to disk; completion never swaps the
    /// host — the watched-file pipeline and clean open-document reloads pick
    /// the rewrites up — so unlike the reindex commands there is no
    /// revision-checked commit to lose.
    pub(super) fn spawn_format_command<'scope, 'environment, W: Write>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightFormatCommand>,
        busy: bool,
        message: &Value,
        output: &mut W,
    ) -> Result<bool, LspError> {
        if self.state != ServerState::Initialized || in_flight.is_some() || busy {
            return Ok(false);
        }
        let Some(object) = message.as_object() else {
            return Ok(false);
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION)
            || object.get("method").and_then(Value::as_str) != Some("workspace/executeCommand")
        {
            return Ok(false);
        }
        let Some(id) = object.get("id").filter(|id| !id.is_null()) else {
            return Ok(false);
        };
        let Ok(request_id) = RequestId::parse(id) else {
            return Ok(false);
        };
        if self.cancelled.contains(&request_id) {
            // Let the ordinary dispatcher produce the standard cancellation response before a
            // worker is created for a request the client already abandoned.
            return Ok(false);
        }
        let Ok(params) =
            typed_params::<ExecuteCommandParams>(object.get("params"), "executeCommand")
        else {
            return Ok(false);
        };
        if !matches!(
            params.command.as_str(),
            "pdc/formatWorkspace" | "formatWorkspace"
        ) {
            return Ok(false);
        }
        self.mark_activity();

        let cancellation = WorkspaceScanToken::new();
        let worker_cancellation = cancellation.clone();
        let candidate = self.host.clone();
        let sender = event_sender.clone();
        self.background_reindex_due = None;
        // One progress token for the whole pass: the event loop sends the
        // terminal `end` report when the worker completes.
        let lang = self.host.ui_language();
        let progress_token = format!("pdc-format-{}", progress_nonce());
        let client_progress = self.client_work_done_progress;
        if client_progress {
            write_message(output, &work_done_progress_create(&progress_token))?;
            write_message(
                output,
                &work_done_progress_begin(
                    &progress_token,
                    lang.pick("Formatting workspace…", "正在格式化工作区…"),
                ),
            )?;
        }
        *in_flight = Some(InFlightFormatCommand {
            request_id: request_id.clone(),
            cancellation,
            progress_token: client_progress.then_some(progress_token.clone()),
        });
        let progress = {
            let sender = sender.clone();
            let token = progress_token;
            move |done: usize, total: usize| {
                if !client_progress {
                    return;
                }
                let mut value = json!({
                    "kind": "report",
                    "message": text::localized!(lang, "Formatting workspace ({done}/{total})…", "正在格式化工作区（{done}/{total}）…"),
                });
                if let Some(percent) = done
                    .checked_mul(100)
                    .and_then(|percent| percent.checked_div(total))
                {
                    value["percentage"] = json!(u32::try_from(percent).unwrap_or(100));
                }
                let _ = sender.send(TransportEvent::Progress(Progress {
                    params: json!({"token": token, "value": value}),
                }));
            }
        };
        let id = id.clone();
        scope.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                format_workspace_files(&candidate, &worker_cancellation, &progress)
            }))
            .unwrap_or_else(|_| {
                Err(WorkspaceError::Io(io::Error::other(
                    "workspace format worker failed unexpectedly",
                )))
            });
            let _ = sender.send(TransportEvent::FormatCommand(FormatCommandResult {
                request_id,
                id,
                result,
            }));
        });
        Ok(true)
    }

    /// Starts an automatic closed-file diagnostic pass once all foreground work has drained.
    ///
    /// This worker deliberately validates the current immutable snapshot without refreshing the
    /// source roots. Full refresh workers attach their own validation result so a whole-workspace
    /// re-scan never pays for a second full diagnostics walk; incremental watched-file batches
    /// cover only the files they touched and do not supersede this pass.
    pub(super) fn spawn_pending_workspace_diagnostics<'scope, 'environment>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightWorkspaceDiagnostics>,
        busy: bool,
    ) {
        // ShuttingDown is accepted: the shutdown drain waits for this pass to
        // publish closed-file diagnostics queued by an in-flight scan's
        // completion, so refusing to spawn it would drop the publication.
        if !matches!(
            self.state,
            ServerState::Initialized | ServerState::ShuttingDown
        ) || !self.workspace_wide_diagnostics
            || !self.workspace_diagnostics_pending
            || in_flight.is_some()
            || busy
        {
            return;
        }
        let base_revision = self.host.snapshot().revision();
        let cancellation = WorkspaceScanToken::new();
        let worker_cancellation = cancellation.clone();
        let diagnostics_cache = std::sync::Arc::clone(&self.workspace_diagnostics_cache);
        let diagnostic_rules = Arc::clone(&self.diagnostic_rules);
        let candidate = self.host.clone();
        let sender = event_sender.clone();
        self.workspace_diagnostics_pending = false;
        *in_flight = Some(InFlightWorkspaceDiagnostics {
            base_revision,
            cancellation,
        });
        scope.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                workspace_validation_result(
                    &candidate,
                    &worker_cancellation,
                    &diagnostic_rules,
                    true,
                    &diagnostics_cache,
                )
            }))
            .unwrap_or_else(|_| {
                Err(WorkspaceError::Io(io::Error::other(
                    "workspace diagnostics worker failed unexpectedly",
                )))
            });
            let _ = sender.send(TransportEvent::WorkspaceDiagnostics(
                WorkspaceDiagnosticsResult {
                    base_revision,
                    result,
                },
            ));
        });
    }

    /// Starts a quiet full source-root refresh once its cadence and idle gate are satisfied.
    ///
    /// The worker owns a cloned host and therefore never holds the event-loop state while
    /// walking disk. The result is committed only when the base revision is still current; a
    /// foreground edit or watched-file refresh always wins.
    pub(super) fn spawn_due_background_reindex<'scope, 'environment>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightBackgroundReindex>,
        ready: bool,
        busy: bool,
    ) {
        if !ready
            || self.state != ServerState::Initialized
            || self.background_reindex_interval().is_none()
            || in_flight.is_some()
        {
            return;
        }
        let Some(due) = self.background_reindex_due else {
            return;
        };
        let now = Instant::now();
        if due > now {
            return;
        }
        if now.duration_since(self.last_activity)
            < Duration::from_secs(self.background_reindex_idle_seconds)
        {
            return;
        }
        if busy {
            // A foreground scan/edit is already queued. Retry shortly after it completes rather
            // than spinning on an overdue deadline or competing with user-visible work.
            self.background_reindex_due = now.checked_add(Duration::from_secs(1));
            return;
        }

        let base_revision = self.host.snapshot().revision();
        let cancellation = WorkspaceScanToken::new();
        let worker_cancellation = cancellation.clone();
        let mut candidate = self.host.clone();
        let sender = event_sender.clone();
        let publish_workspace_diagnostics = self.workspace_wide_diagnostics;
        let diagnostics_cache = std::sync::Arc::clone(&self.workspace_diagnostics_cache);
        let diagnostic_rules = Arc::clone(&self.diagnostic_rules);
        self.background_reindex_due = None;
        *in_flight = Some(InFlightBackgroundReindex {
            base_revision,
            cancellation,
        });
        scope.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                candidate
                    .refresh_source_roots_cancellable_with_progress(&worker_cancellation, None)
                    .and_then(|_| {
                        let validation = publish_workspace_diagnostics
                            .then(|| {
                                workspace_validation_result(
                                    &candidate,
                                    &worker_cancellation,
                                    &diagnostic_rules,
                                    true,
                                    &diagnostics_cache,
                                )
                            })
                            .transpose()?;
                        Ok((candidate, validation))
                    })
            }))
            .unwrap_or_else(|_| {
                Err(WorkspaceError::Io(io::Error::other(
                    "background workspace reindex worker failed unexpectedly",
                )))
            });
            let _ = sender.send(TransportEvent::BackgroundReindex(BackgroundReindexResult {
                base_revision,
                result,
            }));
        });
    }

    /// Computes the event-loop wait until the next quiet pass can be considered. A pending pass
    /// is still idle-gated, so the loop wakes at the remaining idle duration rather than polling
    /// a deadline that has already elapsed.
    pub(super) fn background_reindex_wait(
        &self,
        ready: bool,
        in_flight: Option<&InFlightBackgroundReindex>,
        busy: bool,
    ) -> Option<Duration> {
        if !ready
            || self.state != ServerState::Initialized
            || self.background_reindex_interval().is_none()
            || in_flight.is_some()
        {
            return None;
        }
        let due = self.background_reindex_due?;
        let now = Instant::now();
        if due > now {
            return Some(due.duration_since(now));
        }
        let idle = Duration::from_secs(self.background_reindex_idle_seconds);
        let elapsed = now.duration_since(self.last_activity);
        if elapsed < idle {
            return Some(idle - elapsed);
        }
        // Keep an overdue pass from causing a zero-timeout busy loop while another worker is
        // draining. The next normal event or this short retry will re-evaluate the guard.
        Some(if busy {
            Duration::from_secs(1)
        } else {
            Duration::ZERO
        })
    }
}

#[cfg(test)]
mod tests;
