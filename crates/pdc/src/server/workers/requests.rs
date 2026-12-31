//! Spawn snapshot, initialization and watched-file workers.

use super::*;

impl LspServer {
    pub(in crate::server) fn spawn_snapshot_request(
        &mut self,
        workers: &mut InteractiveWorkers<'_, '_>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut HashMap<RequestId, InFlightRequest>,
        message: &Value,
    ) -> bool {
        if self.state != ServerState::Initialized {
            return false;
        }
        let Some(object) = message.as_object() else {
            return false;
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
            return false;
        }
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return false;
        };
        if !is_snapshot_request(method) {
            return false;
        }
        let Some(id) = object.get("id").filter(|id| !id.is_null()) else {
            return false;
        };
        let Ok(request_id) = RequestId::parse(id) else {
            return false;
        };
        if in_flight.contains_key(&request_id) {
            return false;
        }

        let cancellation = CancellationToken::new();
        if self.cancelled.contains(&request_id) {
            cancellation.cancel();
        }
        // Mirrors the event loop's inline dispatch: stage the disk text for
        // scanned files no editor opened before snapshotting the host.
        self.ensure_snapshot_request_document(object.get("params"));
        let snapshot = self.host.snapshot();
        let context = SnapshotRequestContext::new(
            snapshot,
            cancellation.clone(),
            self.completion_preferences,
            Arc::clone(&self.ignored_diagnostic_codes),
            Arc::clone(&self.diagnostic_severity_overrides),
            Arc::clone(&self.transparent_script_globs),
            Arc::clone(&self.semantic_tokens_cache),
        );
        let automatic = matches!(
            method,
            "textDocument/semanticTokens/full"
                | "textDocument/semanticTokens/full/delta"
                | "textDocument/semanticTokens/range"
        );
        let method = method.to_owned();
        let params = object.get("params").cloned();
        let id = id.clone();
        let sender = event_sender.clone();
        in_flight.insert(
            request_id.clone(),
            InFlightRequest {
                cancellation: cancellation.clone(),
            },
        );
        workers.spawn(move || {
            let result = if cancellation.is_cancelled() {
                Err(RpcError::new(REQUEST_CANCELLED, "request was cancelled"))
            } else {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _paint = automatic
                        .then(|| PaintPermit::acquire(&cancellation))
                        .transpose()?;
                    context.dispatch_encoded(&method, params.as_ref(), &id)
                }))
                .unwrap_or_else(|_| {
                    Err(RpcError::new(
                        INTERNAL_ERROR,
                        "request worker failed unexpectedly",
                    ))
                });
                if cancellation.is_cancelled() {
                    Err(RpcError::new(REQUEST_CANCELLED, "request was cancelled"))
                } else {
                    result
                }
            };
            let _ = sender.send(TransportEvent::Request(SnapshotRequestResult {
                request_id,
                id,
                result,
            }));
        });
        true
    }

    pub(in crate::server) fn spawn_initialize_request<'scope, 'environment, W: Write>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightInitialize>,
        message: &Value,
        output: &mut W,
        initialize_progress_token: &mut Option<(String, text::UiLanguage)>,
    ) -> Result<bool, LspError> {
        if self.state != ServerState::Uninitialized || in_flight.is_some() {
            return Ok(false);
        }
        let Some(object) = message.as_object() else {
            return Ok(false);
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION)
            || object.get("method").and_then(Value::as_str) != Some("initialize")
        {
            return Ok(false);
        }
        let Some(id) = object.get("id").filter(|id| !id.is_null()) else {
            return Ok(false);
        };
        let Ok(request_id) = RequestId::parse(id) else {
            return Ok(false);
        };
        let Ok(params) = typed_params::<InitializeParams>(object.get("params"), "initialize")
        else {
            return Ok(false);
        };
        let lang = crate::initialize::ui_language(params.locale.as_deref());
        let client_work_done_progress = params
            .capabilities
            .window
            .as_ref()
            .and_then(|window| window.work_done_progress)
            .unwrap_or(false);
        // Captured on the event-loop thread before the worker spawns so the
        // very first traced decisions of this initialize already observe it.
        if let Some(trace) = params.trace.as_ref() {
            self.client_trace = trace_value_string(trace);
        }

        let cancellation = WorkspaceScanToken::new();
        if self.cancelled.contains(&request_id) {
            cancellation.cancel();
        }
        let candidate = self.host.clone();
        let scan_workspace = !self.host.snapshot().rules().game_id().is_empty();
        let auto_vanilla = self.auto_vanilla.clone();
        let startup_log = std::mem::take(&mut self.startup_log);
        let sender = event_sender.clone();
        let id = id.clone();
        let workspace_folder_count = params.workspace_folders.as_ref().map_or(0, Vec::len);
        let initialization_options = if params.initialization_options.is_some() {
            "present"
        } else {
            "absent"
        };
        let initialize_message = format!(
            "initialize request accepted: workspaceFolders={workspace_folder_count}, initializationOptions={initialization_options}, workDoneProgress={client_work_done_progress}, watchedFiles={}",
            params
                .capabilities
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.did_change_watched_files.as_ref())
                .is_some()
        );
        // One progress token for the whole initialize phase: stage reports and
        // the workspace-scan counter share it, and the event loop sends the
        // terminal `end` report when the initialize worker completes.
        let progress_token = format!("pdc-init-{}", progress_nonce());
        if client_work_done_progress {
            write_message(output, &work_done_progress_create(&progress_token))?;
            write_message(
                output,
                &work_done_progress_begin(
                    &progress_token,
                    lang.pick("Starting pdc…", "正在启动 pdc…"),
                ),
            )?;
            *initialize_progress_token = Some((progress_token.clone(), lang));
        }
        let stage = {
            let sender = sender.clone();
            let token = progress_token.clone();
            move |message: &str| {
                if client_work_done_progress {
                    let _ = sender.send(TransportEvent::Progress(Progress {
                        params: json!({
                            "token": token,
                            "value": {"kind": "report", "message": message},
                        }),
                    }));
                }
            }
        };
        let log = {
            let sender = sender.clone();
            move |message: &str| {
                let _ = sender.send(TransportEvent::Log(log_message_notification(
                    MessageType::INFO,
                    message.to_owned(),
                )));
            }
        };
        // Drop the `Send` auto-trait from the shared reference inside the
        // worker closure; the callback itself is moved across threads, but
        // `prepare_initialize_candidate` only needs a `Sync` view.
        self.state = ServerState::Initializing;
        *in_flight = Some(InFlightInitialize {
            request_id: request_id.clone(),
            cancellation: cancellation.clone(),
        });
        scope.spawn(move || {
            let stage_ref: &(dyn Fn(&str) + Sync) = &stage;
            let log_ref: &(dyn Fn(&str) + Sync) = &log;
            for message in startup_log {
                log_ref(&message);
            }
            log_ref(&initialize_message);
            let callbacks = InitializeCallbacks {
                stage: Some(stage_ref),
                log: Some(log_ref),
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                prepare_initialize_candidate(
                    candidate,
                    params,
                    scan_workspace,
                    auto_vanilla.as_ref(),
                    &cancellation,
                    &callbacks,
                )
            }))
            .unwrap_or_else(|_| {
                Err(RpcError::new(
                    INTERNAL_ERROR,
                    "initialize worker failed unexpectedly",
                ))
            });
            let _ = sender.send(TransportEvent::Initialize(Box::new(InitializeTaskResult {
                request_id,
                id,
                result,
            })));
        });
        Ok(true)
    }

    pub(in crate::server) fn spawn_pending_disk_changes<'scope, 'environment>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightDiskChanges>,
    ) {
        // A foreground commit has already made the candidate unpublishable.
        // Keep its slot until the worker returns the batch for replay.
        if let Some(task) = in_flight {
            if self.host.snapshot().revision() != task.base_revision {
                task.cancellation.cancel();
            }
            return;
        }
        if !matches!(
            self.state,
            ServerState::Initialized | ServerState::ShuttingDown
        ) || !self.has_pending_disk_changes()
            || self
                .pending_disk_changes_due
                .is_some_and(|due| due > Instant::now())
        {
            return;
        }
        let full_rescan = self.pending_disk_changes_rescan;
        let changes = std::mem::take(&mut self.pending_disk_changes)
            .into_iter()
            .map(|(path, kind)| DiskFileChange::new(path, kind))
            .collect::<Vec<_>>();
        self.pending_disk_changes_due = None;
        self.pending_disk_changes_rescan = false;
        let base_revision = self.host.snapshot().revision();
        let cancellation = WorkspaceScanToken::new();
        let worker_cancellation = cancellation.clone();
        let worker_changes = changes.clone();
        let base_texture_generation = self.host.snapshot().texture_catalog_generation();
        let mut candidate = self.host.clone();
        let sender = event_sender.clone();
        let publish_workspace_diagnostics = self.workspace_wide_diagnostics;
        let ignored_diagnostic_codes = Arc::clone(&self.ignored_diagnostic_codes);
        let diagnostics_cache = std::sync::Arc::clone(&self.workspace_diagnostics_cache);
        let diagnostic_severity_overrides = Arc::clone(&self.diagnostic_severity_overrides);
        *in_flight = Some(InFlightDiskChanges {
            base_revision,
            cancellation,
        });
        scope.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if full_rescan {
                    candidate
                        .refresh_source_roots_cancellable(&worker_cancellation)
                        .and_then(|_| {
                            let validation = publish_workspace_diagnostics
                                .then(|| {
                                    workspace_validation_result(
                                        &candidate,
                                        &worker_cancellation,
                                        &ignored_diagnostic_codes,
                                        &diagnostic_severity_overrides,
                                        true,
                                        &diagnostics_cache,
                                    )
                                })
                                .transpose()?;
                            Ok((candidate, validation))
                        })
                } else {
                    candidate
                        .apply_disk_file_changes_cancellable(&worker_changes, &worker_cancellation)
                        .and_then(|_| {
                            // Incremental batches only re-validate the files
                            // they touched; re-running the whole-workspace
                            // pass per watcher burst burned one core per burst.
                            let validation = publish_workspace_diagnostics
                                .then(|| {
                                    changed_files_validation_result(
                                        &candidate,
                                        &worker_changes,
                                        &worker_cancellation,
                                        &ignored_diagnostic_codes,
                                        &diagnostic_severity_overrides,
                                    )
                                })
                                .transpose()?;
                            Ok((candidate, validation))
                        })
                }
            }))
            .unwrap_or_else(|_| {
                Err(WorkspaceError::Io(io::Error::other(
                    "workspace file-change worker failed unexpectedly",
                )))
            });
            let _ = sender.send(TransportEvent::DiskChanges(DiskChangesResult {
                base_texture_generation,
                base_revision,
                changes: worker_changes,
                result,
            }));
        });
    }

    pub(in crate::server) fn requeue_disk_changes(&mut self, changes: Vec<DiskFileChange>) {
        // A bulk/configuration rescan drains the path map before dispatch.
        if changes.is_empty() {
            self.request_full_disk_rescan();
            return;
        }
        for change in changes {
            self.pending_disk_changes
                .entry(change.path)
                .or_insert(change.kind);
        }
        if self.has_pending_disk_changes() {
            self.pending_disk_changes_due = Some(Instant::now());
        }
    }
}
