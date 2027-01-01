use super::*;

mod changes;
mod documents;
mod setup;

/// Stale or deferred results restart scheduling immediately. Other results
/// pass through the shutdown drain and reader rearm at the end of the loop.
enum Iteration {
    Restart,
    Finish,
}

/// Short label for a traced message: its method, or `response` for frames
/// that only carry an id.
fn message_label(message: &Value) -> &str {
    message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("response")
}

/// ` id=<id>` suffix for traced messages that carry a request id, so decision
/// lines correlate with the ids visible in the protocol frame trace.
fn message_id_label(message: &Value) -> String {
    match message.get("id") {
        Some(id) if !id.is_null() => format!(" id={id}"),
        _ => String::new(),
    }
}

/// Completion requests waiting for a fresh snapshot must not keep cancellation
/// or newer edits out of the transport. Other queries retain their position in
/// the edit stream; lifecycle messages also keep their ordered drain semantics.
fn can_read_past_deferred(messages: &VecDeque<Value>) -> bool {
    messages.iter().all(|message| {
        message["method"] == "textDocument/completion"
            || (is_execute_command_message(message)
                && matches!(
                    message["params"]["command"].as_str(),
                    Some(
                        "pdc/reindexWorkspace"
                            | "reindexWorkspace"
                            | "pdc/reloadLocalisation"
                            | "pdc/rebuildIndexes"
                            | "pdc/validateWorkspace"
                    )
                ))
    })
}

fn is_edit_or_cancel_notification(message: &Value) -> bool {
    message.get("id").is_none()
        && matches!(
            message.get("method").and_then(Value::as_str),
            Some("textDocument/didOpen" | "textDocument/didChange" | "$/cancelRequest")
        )
}

fn take_cancelled_deferred_request(
    notification: &Value,
    messages: &mut VecDeque<Value>,
) -> Option<(RequestId, Value)> {
    if notification["method"] != "$/cancelRequest" {
        return None;
    }
    let id = RequestId::parse(notification.get("params")?.get("id")?).ok()?;
    let position = messages.iter().position(|message| {
        message
            .get("id")
            .and_then(|value| RequestId::parse(value).ok())
            .as_ref()
            == Some(&id)
    })?;
    let request = messages.remove(position)?;
    Some((id, request["id"].clone()))
}

impl LspServer {
    /// Emits one `pdc/trace` scheduling-decision notification while the client
    /// asked for verbose tracing; a single string compare otherwise.
    pub(super) fn trace_decision<W: Write>(
        &self,
        output: &mut W,
        message: String,
    ) -> Result<(), LspError> {
        if self.client_trace == "verbose" {
            write_message(
                output,
                &json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "method": "pdc/trace",
                    "params": {"message": message},
                }),
            )?;
        }
        Ok(())
    }

    /// Runs the same framed transport over arbitrary streams.
    ///
    /// This is public so integration tests can drive the actual JSON-RPC framing without a
    /// process or socket. A dedicated reader keeps input available while diagnostics run on
    /// immutable snapshots; the event-loop thread remains the sole workspace-state owner.
    pub fn run_transport<R: Read + Send, W: Write>(
        &mut self,
        input: R,
        mut output: W,
    ) -> Result<(), LspError> {
        std::thread::scope(|scope| {
            let mut interactive = InteractiveWorkers::new(scope);
            let (event_sender, event_receiver) = mpsc::channel::<TransportEvent>();
            let (read_sender, read_receiver) = mpsc::channel::<()>();
            let reader_sender = event_sender.clone();
            scope.spawn(move || {
                let mut input = BufReader::new(input);
                while read_receiver.recv().is_ok() {
                    let result = read_message(&mut input);
                    let terminal = !matches!(result, Ok(Some(_)));
                    if reader_sender.send(TransportEvent::Input(result)).is_err() || terminal {
                        break;
                    }
                }
            });

            let mut reader_active = true;
            read_sender.send(()).map_err(|_| {
                LspError::Protocol("LSP transport reader failed to start".to_owned())
            })?;
            let mut in_flight_parses = BTreeMap::<DocumentId, InFlightParse>::new();
            let mut in_flight = BTreeMap::<DocumentId, InFlightDiagnostics>::new();
            let mut in_flight_requests = HashMap::<RequestId, InFlightRequest>::new();
            let mut in_flight_initialize = None::<InFlightInitialize>;
            let mut initialize_progress_token = None;
            let mut ready_logged = false;
            let mut published_files = std::sync::Weak::new();
            let mut previous_scan = self.host.snapshot().scan_report_handle();
            let mut published_masks = self.host.snapshot().index().directory_overrides().unbound();
            // Only retain the identity. Replacing an index must release the
            // old memo even if the next preparation is still in flight.
            let mut prepared_completion = std::sync::Weak::<rules::template::TemplateMemo>::new();
            let mut preparing_completion =
                None::<(Arc<rules::template::TemplateMemo>, WorkspaceScanToken)>;
            let mut in_flight_index = None::<InFlightIndexSlot>;
            let mut index_progress_token = None::<String>;
            let mut in_flight_dependency = None::<InFlightDependencySlot>;
            let mut dependency_progress_token = None::<String>;
            let mut in_flight_scan = None::<InFlightScan>;
            let mut in_flight_disk_changes = None::<InFlightDiskChanges>;
            let mut in_flight_background_reindex = None::<InFlightBackgroundReindex>;
            let mut in_flight_workspace_diagnostics = None::<InFlightWorkspaceDiagnostics>;
            let mut in_flight_reindex_command = None::<InFlightReindexCommand>;
            let mut in_flight_format_command = None::<InFlightFormatCommand>;
            let mut deferred_messages = VecDeque::<Value>::new();
            let mut drain_traced = false;

            loop {
                let pending_workspace_clears =
                    std::mem::take(&mut self.workspace_diagnostic_clear_queue);
                for uri in pending_workspace_clears {
                    write_message(
                        &mut output,
                        &diagnostics_notification(&uri, json!([]), None),
                    )?;
                }
                self.spawn_pending_scan(scope, &event_sender, &mut in_flight_scan, &mut output)?;
                self.cancel_stale_parses(&in_flight_parses);
                self.spawn_pending_parses(&mut interactive, &event_sender, &mut in_flight_parses);
                let parse_busy = !self.pending_parses.is_empty() || !in_flight_parses.is_empty();
                // An edit followed immediately by a save will commit a new
                // revision and discard any disk work started from staged text.
                // Still visit in-flight batches to cancel superseded workers.
                if !parse_busy || in_flight_disk_changes.is_some() {
                    self.spawn_pending_disk_changes(
                        scope,
                        &event_sender,
                        &mut in_flight_disk_changes,
                    );
                }
                self.cancel_stale_diagnostics(&in_flight, &mut output)?;
                self.spawn_due_diagnostics(
                    &mut interactive,
                    &event_sender,
                    &mut in_flight,
                    self.state == ServerState::ShuttingDown,
                    in_flight_scan.is_some()
                        || in_flight_index.is_some()
                        || in_flight_dependency.is_some(),
                    &mut output,
                )?;
                let mut background_busy = !self.pending_parses.is_empty()
                    || !in_flight_parses.is_empty()
                    || !self.pending_diagnostics.is_empty()
                    || !in_flight.is_empty()
                    || in_flight_initialize.is_some()
                    || in_flight_index.is_some()
                    || in_flight_dependency.is_some()
                    || in_flight_scan.is_some()
                    || self.has_pending_disk_changes()
                    || in_flight_disk_changes.is_some()
                    || in_flight_background_reindex.is_some()
                    || in_flight_workspace_diagnostics.is_some()
                    || in_flight_reindex_command.is_some()
                    || in_flight_format_command.is_some();
                self.spawn_due_background_reindex(
                    scope,
                    &event_sender,
                    &mut in_flight_background_reindex,
                    ready_logged,
                    background_busy || !in_flight_requests.is_empty(),
                );
                // A due quiet pass may have been launched by the call above. Recompute the
                // guard before accepting an explicit command so the two full scans never overlap.
                background_busy = background_busy
                    || in_flight_background_reindex.is_some()
                    || in_flight_reindex_command.is_some()
                    || in_flight_format_command.is_some();
                if let Some(task) = in_flight_reindex_command.as_ref()
                    && self.cancelled.contains(&task.request_id)
                {
                    task.cancellation.cancel();
                }
                if let Some(task) = in_flight_format_command.as_ref()
                    && self.cancelled.contains(&task.request_id)
                {
                    task.cancellation.cancel();
                }
                let initialize_busy = in_flight_initialize.is_some();
                let disk_changes_busy =
                    self.has_pending_disk_changes() || in_flight_disk_changes.is_some();
                // Snapshot requests are only deferred behind work that would
                // make their answer stale: a reparse of the edited document, an
                // in-flight disk-change batch, or the one initial workspace
                // scan. Background cache loads and rebuilds commit atomically,
                // so a request during them reads a consistent (possibly
                // not-yet-complete) snapshot — serving it beats blocking every
                // editor interaction for the duration of a vanilla rebuild.
                let scan_busy = in_flight_scan.is_some();
                // Bounded cache loads keep snapshot requests waiting so answers
                // include the freshly installed symbols; unbounded background
                // rebuilds serve partial state instead of freezing the editor.
                let vanilla_load_busy = in_flight_index.as_ref().is_some_and(|task| task.is_load);
                let dependency_load_busy = in_flight_dependency.is_some();
                let completion_inputs_ready = matches!(
                    self.state,
                    ServerState::Initialized | ServerState::ShuttingDown
                ) && !initialize_busy
                    && in_flight_index.is_none()
                    && !dependency_load_busy
                    && !scan_busy
                    && !disk_changes_busy
                    && !self.scan_pending
                    && self.deferred_setup_events.events.is_empty();
                if completion_inputs_ready {
                    let snapshot = self.host.snapshot();
                    let memo = snapshot.shared_template_memo();
                    let prepared = self.state == ServerState::ShuttingDown
                        || prepared_completion.ptr_eq(&Arc::downgrade(&memo));
                    if !prepared && preparing_completion.is_none() {
                        let cancellation = WorkspaceScanToken::new();
                        let worker_cancellation = cancellation.clone();
                        preparing_completion = Some((memo.clone(), cancellation));
                        let sender = event_sender.clone();
                        let snapshot = snapshot.clone();
                        scope.spawn(move || {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    super::interactive::prepare_completion(
                                        &snapshot,
                                        &worker_cancellation,
                                    )
                                }))
                                .unwrap_or_else(|_| {
                                    Err(WorkspaceError::Io(io::Error::other(
                                        "completion preparation worker failed",
                                    )))
                                });
                            let _ =
                                sender.send(TransportEvent::CompletionPrepared { memo, result });
                        });
                    }
                    let files = Arc::downgrade(&snapshot.source_files_handle());
                    let masks = snapshot.index().directory_overrides();
                    let scan = snapshot.scan_report_handle();
                    let scan_changed = !Arc::ptr_eq(&previous_scan, &scan) && previous_scan != scan;
                    previous_scan = scan;
                    if ready_logged
                        && self.state == ServerState::Initialized
                        && (scan_changed
                            || !published_files.ptr_eq(&files)
                            || !published_masks.same_directories(masks))
                    {
                        write_message(
                            &mut output,
                            &workspace_notification(&snapshot, "pdc/workspaceChanged"),
                        )?;
                        published_files = files.clone();
                        published_masks = masks.unbound();
                    }
                    if prepared && !ready_logged {
                        write_message(
                            &mut output,
                            &log_message_notification(
                                MessageType::INFO,
                                "pdc ready — workspace indexed".to_owned(),
                            ),
                        )?;
                        write_message(
                            &mut output,
                            &workspace_notification(&snapshot, "pdc/ready"),
                        )?;
                        published_files = files;
                        published_masks = masks.unbound();
                        ready_logged = true;
                        self.arm_background_reindex();
                        self.request_workspace_diagnostics();
                    }
                }
                // Start the pass queued by readiness before waiting for another input event.
                // Snapshot queries can run alongside validation; mutations still gate its start.
                self.spawn_pending_workspace_diagnostics(
                    scope,
                    &event_sender,
                    &mut in_flight_workspace_diagnostics,
                    background_busy,
                );
                background_busy = background_busy
                    || !in_flight_requests.is_empty()
                    || in_flight_workspace_diagnostics.is_some();
                if self.state == ServerState::ShuttingDown
                    && let Some((_, cancellation)) = &preparing_completion
                {
                    cancellation.cancel();
                }
                // Initial preparation is part of the ready handshake. After
                // that, cache misses are valid on-demand queries. Do not hold
                // interactive requests behind a background refresh.
                let completion_preparation_busy = !ready_logged && preparing_completion.is_some();
                // A deferred `exit` may only run once every queued publication
                // and commit has landed — the same set the shutdown drain at
                // the bottom of this loop waits on; keep the two in sync.
                // Without the queued-pass and rescan terms, an exit deferred
                // behind a disk change replayed the moment that worker
                // finished, before the workspace pass its completion had
                // queued could spawn and publish.
                let front_deferred_exit =
                    deferred_messages.front().is_some_and(is_exit_notification);
                let shutdown_owes_work = !self.pending_parses.is_empty()
                    || preparing_completion.is_some()
                    || !in_flight_parses.is_empty()
                    || !self.pending_diagnostics.is_empty()
                    || !in_flight.is_empty()
                    || !in_flight_requests.is_empty()
                    || in_flight_initialize.is_some()
                    || in_flight_index.is_some()
                    || in_flight_dependency.is_some()
                    || in_flight_scan.is_some()
                    || self.scan_pending
                    || self.workspace_diagnostics_pending
                    || self.has_pending_disk_changes()
                    || in_flight_disk_changes.is_some()
                    || in_flight_background_reindex.is_some()
                    || in_flight_workspace_diagnostics.is_some()
                    || in_flight_reindex_command.is_some()
                    || in_flight_format_command.is_some();
                let deferred_ready = !parse_busy
                    && !completion_preparation_busy
                    && !initialize_busy
                    && !disk_changes_busy
                    && !scan_busy
                    && !vanilla_load_busy
                    && !dependency_load_busy
                    && !(background_busy
                        && deferred_messages
                            .front()
                            .is_some_and(is_execute_command_message))
                    && !deferred_messages.is_empty()
                    && (!front_deferred_exit || !shutdown_owes_work);
                let (event, from_reader) = if deferred_ready {
                    let message = deferred_messages.pop_front().expect("checked non-empty");
                    self.trace_decision(
                        &mut output,
                        format!(
                            "replayed {}{} (deferred remaining {})",
                            message_label(&message),
                            message_id_label(&message),
                            deferred_messages.len()
                        ),
                    )?;
                    (TransportEvent::Input(Ok(Some(message))), false)
                } else {
                    let timeout = self
                        .next_diagnostic_wait(&in_flight)
                        .into_iter()
                        .chain(self.background_reindex_wait(
                            ready_logged,
                            in_flight_background_reindex.as_ref(),
                            background_busy,
                        ))
                        .chain(
                            self.pending_disk_change_wait(in_flight_disk_changes.as_ref())
                                .filter(|_| !parse_busy),
                        )
                        .min()
                        .or_else(|| {
                            // Never block indefinitely while the loop still owes the
                            // client work (a shutdown drain or replaying deferred
                            // messages): a state no worker or timer will satisfy must
                            // keep cycling the spawn/retry logic instead of wedging on
                            // a channel whose loop-owned sender keeps it permanently
                            // connected.
                            (self.state == ServerState::ShuttingDown
                                || !deferred_messages.is_empty())
                            .then(|| Duration::from_millis(200))
                        });
                    let event = match timeout {
                        Some(timeout) => match event_receiver.recv_timeout(timeout) {
                            Ok(event) => event,
                            // Not `continue`: that would skip the loop-bottom
                            // shutdown-drain/reader-arm block, and a shutdown
                            // with no outstanding worker would never re-arm
                            // the reader to receive `exit`.
                            Err(RecvTimeoutError::Timeout) => TransportEvent::Tick,
                            Err(RecvTimeoutError::Disconnected) => {
                                return Err(LspError::Protocol(
                                    "LSP transport workers stopped unexpectedly".to_owned(),
                                ));
                            }
                        },
                        None => event_receiver.recv().map_err(|_| {
                            LspError::Protocol(
                                "LSP transport workers stopped unexpectedly".to_owned(),
                            )
                        })?,
                    };
                    (event, true)
                };

                match event {
                    TransportEvent::Input(result) => {
                        if from_reader {
                            reader_active = false;
                        }
                        let Some(message) = result? else {
                            if !deferred_messages.is_empty() {
                                // The reader is finished, but deferred messages — such as a
                                // trailing `exit` held back behind in-flight publication work —
                                // still have to run. Keep pumping worker events until the
                                // queue drains; a deferred exit then ends the loop cleanly.
                                continue;
                            }
                            return if self.state == ServerState::Exited && self.clean_exit {
                                Ok(())
                            } else {
                                Err(LspError::Protocol(
                                    "transport ended before a clean exit".to_owned(),
                                ))
                            };
                        };
                        let parse_busy =
                            !self.pending_parses.is_empty() || !in_flight_parses.is_empty();
                        let initialize_busy = in_flight_initialize.is_some();
                        let disk_changes_busy =
                            self.has_pending_disk_changes() || in_flight_disk_changes.is_some();
                        // The initial background scan defers snapshot requests
                        // (not document notifications or lifecycle control)
                        // until it commits, preserving complete answers without
                        // holding the initialize handshake hostage.
                        let scan_busy = in_flight_scan.is_some();
                        let vanilla_load_busy =
                            in_flight_index.as_ref().is_some_and(|task| task.is_load);
                        let dependency_load_busy = in_flight_dependency.is_some();
                        let execute_command_busy =
                            background_busy && is_execute_command_message(&message);
                        let ordered_after_deferred = !deferred_messages.is_empty()
                            && message.get("method").is_some()
                            && !is_snapshot_request_message(&message)
                            && !is_execute_command_message(&message)
                            && !is_edit_or_cancel_notification(&message);
                        // `exit` terminates the loop immediately and cancels every in-flight
                        // task, so it must wait while a watched-file refresh (or document
                        // parse) is about to republish diagnostics; otherwise the client's
                        // last valid state could be dropped by a race between the exit
                        // notification and the refresh completion event.
                        if from_reader
                            && (((parse_busy || disk_changes_busy)
                                && (is_snapshot_request_message(&message)
                                    || is_exit_notification(&message)))
                                || ((scan_busy
                                    || vanilla_load_busy
                                    || dependency_load_busy
                                    || completion_preparation_busy)
                                    && is_snapshot_request_message(&message))
                                || execute_command_busy
                                || ordered_after_deferred
                                || (initialize_busy && !is_initialize_control_message(&message)))
                        {
                            // A reader needs the new index now. Flush the accumulated
                            // batch without waiting out the background debounce.
                            if self.has_pending_disk_changes()
                                && is_snapshot_request_message(&message)
                            {
                                self.pending_disk_changes_due = Some(Instant::now());
                            }
                            self.trace_decision(
                                &mut output,
                                format!(
                                    "deferred {}{} (parses={} diagnostics={} disk={} scan={} vanilla-load={} dependency-load={} initialize={} command-busy={} queue={})",
                                    message_label(&message),
                                    message_id_label(&message),
                                    self.pending_parses.len() + in_flight_parses.len(),
                                    self.pending_diagnostics.len() + in_flight.len(),
                                    usize::from(disk_changes_busy),
                                    usize::from(scan_busy),
                                    usize::from(vanilla_load_busy),
                                    usize::from(dependency_load_busy),
                                    usize::from(initialize_busy),
                                    usize::from(execute_command_busy),
                                    deferred_messages.len() + 1,
                                ),
                            )?;
                            deferred_messages.push_back(message);
                        } else {
                            let spawned = self.spawn_initialize_request(
                                scope,
                                &event_sender,
                                &mut in_flight_initialize,
                                &message,
                                &mut output,
                                &mut initialize_progress_token,
                            )? || self.spawn_reindex_command(
                                scope,
                                &event_sender,
                                &mut in_flight_reindex_command,
                                background_busy,
                                &message,
                            ) || self.spawn_format_command(
                                scope,
                                &event_sender,
                                &mut in_flight_format_command,
                                background_busy,
                                &message,
                                &mut output,
                            )? || self.spawn_snapshot_request(
                                &mut interactive,
                                &event_sender,
                                &mut in_flight_requests,
                                &message,
                            );
                            if !spawned {
                                if message.get("method").and_then(Value::as_str)
                                    == Some("$/cancelRequest")
                                {
                                    self.trace_decision(
                                        &mut output,
                                        format!(
                                            "cancel requested ({})",
                                            message
                                                .get("params")
                                                .map(|params| params["id"].to_string())
                                                .unwrap_or_else(|| "null".to_owned())
                                        ),
                                    )?;
                                }
                                let responses = self.handle_message(message.clone())?;
                                for response in responses {
                                    write_message(&mut output, &response)?;
                                }
                                cancel_request_from_notification(&message, &in_flight_requests);
                                if let Some((request_id, id)) = take_cancelled_deferred_request(
                                    &message,
                                    &mut deferred_messages,
                                ) {
                                    self.cancelled.remove(&request_id);
                                    write_message(
                                        &mut output,
                                        &RpcError::new(REQUEST_CANCELLED, "request was cancelled")
                                            .response(id),
                                    )?;
                                }
                                cancel_initialize_from_notification(
                                    &message,
                                    in_flight_initialize.as_ref(),
                                );
                            }
                            if spawned {
                                self.trace_decision(
                                    &mut output,
                                    format!(
                                        "accepted {}{} (worker)",
                                        message_label(&message),
                                        message_id_label(&message)
                                    ),
                                )?;
                            }
                        }
                        self.cancel_stale_parses(&in_flight_parses);
                        self.cancel_stale_diagnostics(&in_flight, &mut output)?;
                        if self.state == ServerState::Exited {
                            for task in in_flight_parses.values() {
                                task.cancelled.store(true, Ordering::Release);
                            }
                            for task in in_flight.values() {
                                task.cancellation.cancel();
                            }
                            for task in in_flight_requests.values() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_initialize.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_index.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_scan.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_dependency.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_disk_changes.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_background_reindex.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_workspace_diagnostics.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_reindex_command.as_ref() {
                                task.cancellation.cancel();
                            }
                            if let Some(task) = in_flight_format_command.as_ref() {
                                task.cancellation.cancel();
                            }
                            return if self.clean_exit {
                                Ok(())
                            } else {
                                Err(LspError::ExitWithoutShutdown)
                            };
                        }
                        if self.state == ServerState::ShuttingDown {
                            self.spawn_due_diagnostics(
                                &mut interactive,
                                &event_sender,
                                &mut in_flight,
                                true,
                                false,
                                &mut output,
                            )?;
                        }
                    }
                    TransportEvent::Initialize(result) => {
                        let current = in_flight_initialize
                            .as_ref()
                            .is_some_and(|task| task.request_id == result.request_id);
                        if !current {
                            self.trace_decision(
                                &mut output,
                                "dropped stale initialize result".to_owned(),
                            )?;
                            continue;
                        }
                        let task = in_flight_initialize
                            .take()
                            .expect("checked initialize task");
                        self.cancelled.remove(&result.request_id);
                        let (response, warnings, auto_vanilla, index_cache, dependency_caches) =
                            match result.result {
                                Ok(prepared) if !task.cancellation.is_cancelled() => {
                                    self.host = prepared.host;
                                    self.live_settings = prepared.live_settings;
                                    self.cache_policy = prepared.cache_policy;
                                    self.invalidate_all_semantic_tokens();
                                    self.state = ServerState::Initialized;
                                    self.watcher_registration = prepared.watcher_registration;
                                    self.client_work_done_progress =
                                        prepared.client_work_done_progress;
                                    self.completion_preferences = prepared.completion_preferences;
                                    self.background_reindex_interval_minutes =
                                        prepared.background_reindex_interval_minutes;
                                    self.background_reindex_idle_seconds =
                                        prepared.background_reindex_idle_seconds;
                                    self.diagnostic_rules =
                                        Arc::new(prepared.diagnostic_rules.clone());
                                    self.transparent_script_globs =
                                        Arc::new(prepared.transparent_script_globs.clone());
                                    self.workspace_wide_diagnostics =
                                        prepared.workspace_wide_diagnostics;
                                    self.scan_pending = prepared.scan_pending;
                                    self.scan_retries = 0;
                                    self.last_activity = Instant::now();
                                    (
                                        json!({
                                            "jsonrpc": JSON_RPC_VERSION,
                                            "id": result.id,
                                            "result": prepared.result,
                                        }),
                                        prepared.warnings,
                                        prepared.auto_vanilla,
                                        prepared.index_cache,
                                        prepared.dependency_caches,
                                    )
                                }
                                Ok(_) => {
                                    self.state = ServerState::Uninitialized;
                                    (
                                        RpcError::new(REQUEST_CANCELLED, "request was cancelled")
                                            .response(result.id),
                                        Vec::new(),
                                        None,
                                        None,
                                        Vec::new(),
                                    )
                                }
                                Err(error) => {
                                    self.state = ServerState::Uninitialized;
                                    (
                                        error.response(result.id),
                                        Vec::new(),
                                        None,
                                        None,
                                        Vec::new(),
                                    )
                                }
                            };
                        write_message(&mut output, &response)?;
                        self.trace_decision(&mut output, "initialize finished".to_owned())?;
                        if let Some((token, lang)) = initialize_progress_token.take() {
                            let message = if response.get("result").is_some() {
                                text::localized!(
                                    lang,
                                    "Ready — {} source file(s) indexed",
                                    "已就绪，已为 {} 个源文件建立索引",
                                    self.host.snapshot().source_files().len()
                                )
                            } else if response.get("error").and_then(|error| error.get("code"))
                                == Some(&json!(REQUEST_CANCELLED))
                            {
                                lang.pick("Initialization cancelled", "已取消初始化")
                                    .to_owned()
                            } else {
                                lang.pick("Initialization failed", "初始化失败").to_owned()
                            };
                            write_message(&mut output, &work_done_progress_end(&token, &message))?;
                        }
                        for warning in warnings {
                            write_message(&mut output, &show_warning_notification(warning))?;
                        }
                        // Cache workers start immediately, overlapping their
                        // load with the workspace scan. Only the *install*
                        // (host mutation) must wait for the scan's host
                        // commit, and that ordering is enforced by deferring
                        // the setup events in their handlers below.
                        let spawned = self.spawn_background_cache_workers(
                            scope,
                            &event_sender,
                            index_cache,
                            dependency_caches,
                            auto_vanilla,
                            &mut output,
                        )?;
                        in_flight_index = spawned.index;
                        index_progress_token = spawned.index_progress_token;
                        in_flight_dependency = spawned.dependency;
                        dependency_progress_token = spawned.dependency_progress_token;
                    }
                    TransportEvent::Parse(result) => {
                        self.finish_parse(result, &mut in_flight_parses);
                    }
                    TransportEvent::CompletionPrepared { memo, result } => {
                        if preparing_completion
                            .as_ref()
                            .is_some_and(|(current, _)| Arc::ptr_eq(current, &memo))
                        {
                            preparing_completion = None;
                            // Failed preparation must not keep the transport in a retry loop.
                            if result.is_ok() || self.state == ServerState::Initialized {
                                prepared_completion = Arc::downgrade(&memo);
                            }
                        }
                    }
                    TransportEvent::Diagnostics(result) => {
                        self.finish_diagnostics(result, &mut in_flight, &mut output)?;
                    }
                    TransportEvent::Request(result) => {
                        in_flight_requests.remove(&result.request_id);
                        self.cancelled.remove(&result.request_id);
                        match result.result {
                            Ok(body) => {
                                crate::transport::write_response(&mut output, &result.id, &body)?
                            }
                            Err(error) => write_message(&mut output, &error.response(result.id))?,
                        }
                    }
                    TransportEvent::Progress(result) => {
                        write_message(
                            &mut output,
                            &json!({
                                "jsonrpc": JSON_RPC_VERSION,
                                "method": "$/progress",
                                "params": result.params,
                            }),
                        )?;
                    }
                    TransportEvent::Log(value) => {
                        write_message(&mut output, &value)?;
                    }
                    TransportEvent::Tick => {}
                    TransportEvent::ScanSetup(result) => {
                        if let Iteration::Restart = self.finish_scan_setup(
                            result,
                            &mut output,
                            &event_sender,
                            &mut in_flight_scan,
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::DependencySetup(result) => {
                        if let Iteration::Restart = self.finish_dependency_setup(
                            result,
                            &mut output,
                            &mut dependency_progress_token,
                            &mut in_flight_dependency,
                            in_flight_scan.is_some(),
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::VanillaSetup(result) => {
                        if let Iteration::Restart = self.finish_vanilla_setup(
                            result,
                            &mut output,
                            &mut in_flight_index,
                            in_flight_scan.is_some(),
                            &mut index_progress_token,
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::BackgroundReindex(result) => {
                        if let Iteration::Restart = self.finish_background_reindex(
                            result,
                            &mut output,
                            &mut in_flight_background_reindex,
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::ReindexCommand(result) => {
                        if let Iteration::Restart = self.finish_reindex_command(
                            result,
                            &mut output,
                            &mut in_flight_reindex_command,
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::FormatCommand(result) => {
                        if let Iteration::Restart = self.finish_format_command(
                            result,
                            &mut output,
                            &mut in_flight_format_command,
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::DiskChanges(result) => {
                        if let Iteration::Restart = self.finish_disk_changes(
                            result,
                            &mut output,
                            &mut in_flight_disk_changes,
                        )? {
                            continue;
                        }
                    }
                    TransportEvent::WorkspaceDiagnostics(result) => {
                        let current = in_flight_workspace_diagnostics
                            .as_ref()
                            .is_some_and(|task| task.base_revision == result.base_revision);
                        if !current {
                            self.trace_decision(
                                &mut output,
                                "dropped stale workspace diagnostics result".to_owned(),
                            )?;
                            continue;
                        }
                        if current {
                            let _task = in_flight_workspace_diagnostics
                                .take()
                                .expect("checked workspace diagnostics task");
                            if self.workspace_wide_diagnostics {
                                if self.host.snapshot().revision() != result.base_revision {
                                    // Any edit or source refresh while the worker was running
                                    // invalidates its snapshot. Re-run once newer foreground work
                                    // is complete.
                                    self.trace_decision(
                                        &mut output,
                                        "workspace diagnostics lost the revision race; requeued"
                                            .to_owned(),
                                    )?;
                                    self.workspace_diagnostics_pending = true;
                                } else {
                                    match result.result {
                                        Ok(workspace) => {
                                            self.trace_decision(
                                                &mut output,
                                                "workspace diagnostics published".to_owned(),
                                            )?;
                                            self.publish_workspace_diagnostics(
                                                &mut output,
                                                &workspace,
                                            )?;
                                            self.evict_source_frontends_after_validation(
                                                &mut output,
                                            )?;
                                        }
                                        Err(WorkspaceError::Cancelled) => {
                                            self.workspace_diagnostics_pending = true;
                                        }
                                        Err(error) => {
                                            write_message(
                                                &mut output,
                                                &show_warning_notification(text::localized!(
                                                    self.host.ui_language(),
                                                    "Workspace diagnostics failed: {error}",
                                                    "工作区诊断失败：{error}"
                                                )),
                                            )?;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let draining_shutdown = self.state == ServerState::ShuttingDown
                    && ((!ready_logged && self.deferred_setup_events.events.is_empty())
                        || preparing_completion.is_some()
                        || !self.pending_parses.is_empty()
                        || !in_flight_parses.is_empty()
                        || !self.pending_diagnostics.is_empty()
                        || !in_flight.is_empty()
                        || !in_flight_requests.is_empty()
                        || in_flight_initialize.is_some()
                        || in_flight_index.is_some()
                        // The dependency build owes the client its completion
                        // notification; every other worker slot drains, and
                        // the heartbeat would otherwise let `exit` cancel the
                        // build a fraction of the way in.
                        || in_flight_dependency.is_some()
                        || in_flight_scan.is_some()
                        || self.scan_pending
                        // A queued-but-unspawned pass must hold the drain too:
                        // the spawn happens at the next iteration's loop top,
                        // and arming the reader inside that one-iteration gap
                        // let `exit` cancel the worker before it published.
                        || self.workspace_diagnostics_pending
                        || self.has_pending_disk_changes()
                        || in_flight_disk_changes.is_some()
                        || in_flight_background_reindex.is_some()
                        || in_flight_workspace_diagnostics.is_some()
                        || in_flight_reindex_command.is_some()
                        || in_flight_format_command.is_some());
                if draining_shutdown != drain_traced {
                    drain_traced = draining_shutdown;
                    self.trace_decision(
                        &mut output,
                        if draining_shutdown {
                            format!(
                                "shutdown drain started (parses={} diagnostics={} requests={} deferred={})",
                                self.pending_parses.len() + in_flight_parses.len(),
                                self.pending_diagnostics.len() + in_flight.len(),
                                in_flight_requests.len(),
                                deferred_messages.len()
                            )
                        } else {
                            "shutdown drain cleared".to_owned()
                        },
                    )?;
                }
                if !reader_active
                    && !draining_shutdown
                    && can_read_past_deferred(&deferred_messages)
                {
                    read_sender.send(()).map_err(|_| {
                        LspError::Protocol("LSP transport reader stopped unexpectedly".to_owned())
                    })?;
                    reader_active = true;
                }
            }
        })
    }
}
