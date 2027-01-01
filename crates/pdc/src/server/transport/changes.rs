//! Reconcile reindex, formatting and disk change results with the live revision.

use super::*;

impl LspServer {
    pub(super) fn finish_background_reindex<W: Write>(
        &mut self,
        result: BackgroundReindexResult,
        output: &mut W,
        in_flight_background_reindex: &mut Option<InFlightBackgroundReindex>,
    ) -> Result<Iteration, LspError> {
        let current = in_flight_background_reindex
            .as_ref()
            .is_some_and(|task| task.base_revision == result.base_revision);
        if !current {
            self.trace_decision(output, "dropped stale background reindex".to_owned())?;
            return Ok(Iteration::Restart);
        }
        let task = in_flight_background_reindex
            .take()
            .expect("checked background reindex task");
        if task.cancellation.is_cancelled() {
            self.trace_decision(output, "background reindex cancelled".to_owned())?;
            self.arm_background_reindex();
            return Ok(Iteration::Restart);
        }
        if self.host.snapshot().revision() != result.base_revision {
            // A foreground edit or disk refresh won while the quiet pass was
            // running. Its candidate is stale and must never replace newer state.
            self.trace_decision(
                output,
                "background reindex lost the revision race".to_owned(),
            )?;
            self.arm_background_reindex();
            return Ok(Iteration::Restart);
        }
        match result.result {
            Ok((host, workspace)) => {
                self.host = host;
                self.invalidate_all_semantic_tokens();
                self.trace_decision(
                    output,
                    format!(
                        "background reindex committed (revision {})",
                        self.host.snapshot().revision()
                    ),
                )?;
                let snapshot = self.host.snapshot();
                write_message(
                    output,
                    &log_message_notification(
                        MessageType::INFO,
                        format!(
                            "Background workspace reindex completed (revision {}, {} source file(s))",
                            snapshot.revision(),
                            snapshot.source_files().len(),
                        ),
                    ),
                )?;
                let open = snapshot
                    .documents()
                    .iter()
                    .filter_map(|(id, document)| {
                        document.version().map(|version| (id.clone(), version))
                    })
                    .collect::<Vec<_>>();
                for (id, version) in open {
                    self.schedule_diagnostics_for_document(id, version, DIAGNOSTIC_DEBOUNCE);
                }
                if self.workspace_wide_diagnostics
                    && let Some(workspace) = workspace.as_ref()
                {
                    self.publish_workspace_diagnostics(output, workspace)?;
                }
            }
            Err(WorkspaceError::Cancelled) => {}
            Err(error) => write_message(
                output,
                &show_warning_notification(text::localized!(
                    self.host.ui_language(),
                    "Background workspace reindex failed: {error}",
                    "在后台重建工作区索引失败：{error}"
                )),
            )?,
        }
        self.arm_background_reindex();
        Ok(Iteration::Finish)
    }

    pub(super) fn finish_reindex_command<W: Write>(
        &mut self,
        result: ReindexCommandResult,
        output: &mut W,
        in_flight_reindex_command: &mut Option<InFlightReindexCommand>,
    ) -> Result<Iteration, LspError> {
        let current = in_flight_reindex_command.as_ref().is_some_and(|task| {
            task.request_id == result.request_id
                && task.base_revision == result.base_revision
                && task.command == result.command
        });
        if !current {
            self.trace_decision(output, "dropped stale reindex command result".to_owned())?;
            return Ok(Iteration::Restart);
        }
        let task = in_flight_reindex_command
            .take()
            .expect("checked explicit reindex command task");
        self.cancelled.remove(&result.request_id);
        let response = if task.cancellation.is_cancelled() {
            RpcError::new(REQUEST_CANCELLED, "request was cancelled").response(result.id)
        } else if self.host.snapshot().revision() != result.base_revision {
            RpcError::new(
                INVALID_REQUEST,
                match result.command {
                    WorkspaceCommand::Reindex
                    | WorkspaceCommand::Rebuild(_)
                    | WorkspaceCommand::ReloadLocalisation => self.host.ui_language().pick(
                        "workspace changed while reindexing; run pdc/reindexWorkspace again",
                        "重建索引时工作区发生变化，请重新运行 pdc/reindexWorkspace",
                    ),
                    WorkspaceCommand::Validate => self.host.ui_language().pick(
                        "workspace changed while validating; run validateWorkspace again",
                        "验证期间工作区发生变化，请重新运行 validateWorkspace",
                    ),
                },
            )
            .response(result.id)
        } else {
            match result.result {
                Ok((host, summary)) => {
                    self.host = host;
                    self.invalidate_all_semantic_tokens();
                    let snapshot = self.host.snapshot();
                    let open = snapshot
                        .documents()
                        .iter()
                        .filter_map(|(id, document)| {
                            document.version().map(|version| (id.clone(), version))
                        })
                        .collect::<Vec<_>>();
                    for (id, version) in open {
                        self.schedule_diagnostics_for_document(id, version, DIAGNOSTIC_DEBOUNCE);
                    }
                    if let Some(workspace) = summary.as_ref() {
                        if (self.workspace_wide_diagnostics
                            || result.command == WorkspaceCommand::Validate)
                            && workspace.publish_diagnostics
                        {
                            self.publish_workspace_diagnostics(output, workspace)?;
                        } else {
                            self.cache_workspace_diagnostics(workspace);
                        }
                    }
                    let result_value = match (result.command, summary.as_ref()) {
                        (WorkspaceCommand::Validate, Some(workspace)) => json!({
                            "revision": snapshot.revision(),
                            "sourceFiles": snapshot.source_files().len(),
                            "totalFiles": workspace.summary.total_files,
                            "validatedFiles": workspace.summary.validated_files,
                            "filesWithErrors": workspace.summary.files_with_errors,
                            "totalErrors": workspace.summary.total_errors,
                            "totalWarnings": workspace.summary.total_warnings,
                            "totalInfos": workspace.summary.total_infos,
                            "totalHints": workspace.summary.total_hints,
                            "reusedFiles": workspace.reused_files,
                        }),
                        (
                            WorkspaceCommand::Reindex
                            | WorkspaceCommand::Rebuild(_)
                            | WorkspaceCommand::ReloadLocalisation,
                            _,
                        ) => json!({
                            "revision": snapshot.revision(),
                            "sourceFiles": snapshot.source_files().len(),
                        }),
                        (WorkspaceCommand::Validate, None) => json!({
                            "revision": snapshot.revision(),
                            "sourceFiles": snapshot.source_files().len(),
                            "totalFiles": 0,
                            "validatedFiles": 0,
                            "filesWithErrors": 0,
                            "totalErrors": 0,
                            "totalWarnings": 0,
                            "totalInfos": 0,
                            "totalHints": 0,
                        }),
                    };
                    crate::protocol::success_response(result.id, result_value)
                }
                Err(WorkspaceError::Cancelled) => {
                    RpcError::new(REQUEST_CANCELLED, "request was cancelled").response(result.id)
                }
                Err(error) => {
                    let operation = match result.command {
                        WorkspaceCommand::Reindex
                        | WorkspaceCommand::Rebuild(_)
                        | WorkspaceCommand::ReloadLocalisation => "reindex",
                        WorkspaceCommand::Validate => "validation",
                    };
                    RpcError::new(
                        INTERNAL_ERROR,
                        format!("workspace {operation} failed: {error}"),
                    )
                    .response(result.id)
                }
            }
        };
        self.arm_background_reindex();
        write_message(output, &response)?;
        self.trace_decision(
            output,
            format!(
                "reindex command finished ({})",
                if response.get("result").is_some() {
                    "committed"
                } else {
                    "failed"
                }
            ),
        )?;
        Ok(Iteration::Finish)
    }

    pub(super) fn finish_format_command<W: Write>(
        &mut self,
        result: FormatCommandResult,
        output: &mut W,
        in_flight_format_command: &mut Option<InFlightFormatCommand>,
    ) -> Result<Iteration, LspError> {
        let current = in_flight_format_command
            .as_ref()
            .is_some_and(|task| task.request_id == result.request_id);
        if !current {
            self.trace_decision(output, "dropped stale format command result".to_owned())?;
            return Ok(Iteration::Restart);
        }
        let task = in_flight_format_command
            .take()
            .expect("checked explicit format command task");
        self.cancelled.remove(&result.request_id);
        if let Some(token) = &task.progress_token {
            let message = match &result.result {
                Ok(summary) => {
                    text::localized!(
                        self.host.ui_language(),
                        "Formatted {} file(s)",
                        "已格式化 {} 个文件",
                        summary.formatted_files
                    )
                }
                Err(WorkspaceError::Cancelled) => self
                    .host
                    .ui_language()
                    .pick("Formatting cancelled", "已取消格式化")
                    .to_owned(),
                Err(error) => text::localized!(
                    self.host.ui_language(),
                    "Workspace formatting failed: {error}",
                    "工作区格式化失败：{error}"
                ),
            };
            write_message(output, &work_done_progress_end(token, &message))?;
        }
        let response = if task.cancellation.is_cancelled() {
            RpcError::new(REQUEST_CANCELLED, "request was cancelled").response(result.id)
        } else {
            match result.result {
                Ok(summary) => json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "id": result.id,
                    "result": {
                        "totalFiles": summary.total_files,
                        "formattedFiles": summary.formatted_files,
                        "unchangedFiles": summary.unchanged_files,
                        "skippedUnsafeFiles": summary.skipped_unsafe_files,
                        "skippedLegacyEncodingFiles":
                            summary.skipped_legacy_encoding_files,
                        "failedFiles": summary.failed_files,
                    },
                }),
                Err(WorkspaceError::Cancelled) => {
                    RpcError::new(REQUEST_CANCELLED, "request was cancelled").response(result.id)
                }
                Err(error) => RpcError::new(
                    INTERNAL_ERROR,
                    text::localized!(
                        self.host.ui_language(),
                        "workspace formatting failed: {error}",
                        "工作区格式化失败：{error}"
                    ),
                )
                .response(result.id),
            }
        };
        self.arm_background_reindex();
        write_message(output, &response)?;
        self.trace_decision(
            output,
            format!(
                "format command finished ({})",
                if response.get("result").is_some() {
                    "committed"
                } else {
                    "failed"
                }
            ),
        )?;
        Ok(Iteration::Finish)
    }

    pub(super) fn finish_disk_changes<W: Write>(
        &mut self,
        result: DiskChangesResult,
        output: &mut W,
        in_flight_disk_changes: &mut Option<InFlightDiskChanges>,
    ) -> Result<Iteration, LspError> {
        let current = in_flight_disk_changes
            .as_ref()
            .is_some_and(|task| task.base_revision == result.base_revision);
        if !current {
            self.trace_decision(output, "dropped stale disk change result".to_owned())?;
            return Ok(Iteration::Restart);
        }
        let task = in_flight_disk_changes
            .take()
            .expect("checked disk change task");
        // Supersession also cancels work. Its paths still need applying to
        // the new base, with any newer events for the same paths taking priority.
        if self.host.snapshot().revision() != result.base_revision {
            self.trace_decision(
                output,
                "disk changes lost the revision race; requeued".to_owned(),
            )?;
            self.requeue_disk_changes(result.changes);
            return Ok(Iteration::Restart);
        }
        if task.cancellation.is_cancelled() {
            self.trace_decision(output, "disk changes cancelled".to_owned())?;
            return Ok(Iteration::Restart);
        }
        match result.result {
            Ok((host, workspace)) => {
                let snapshot = host.snapshot();
                let changed = snapshot.revision() != result.base_revision
                    || snapshot.texture_catalog_generation() != result.base_texture_generation;
                self.host = host;
                if changed {
                    self.invalidate_all_semantic_tokens();
                }
                self.trace_decision(output, "disk changes committed".to_owned())?;
                if changed {
                    let open = self
                        .host
                        .snapshot()
                        .documents()
                        .iter()
                        .filter_map(|(id, document)| {
                            document.version().map(|version| (id.clone(), version))
                        })
                        .collect::<Vec<_>>();
                    for (id, version) in open {
                        self.schedule_diagnostics_for_document(id, version, DIAGNOSTIC_DEBOUNCE);
                    }
                }
                if self.workspace_wide_diagnostics
                    && let Some(workspace) = workspace.as_ref()
                {
                    self.publish_workspace_diagnostics(output, workspace)?;
                }
            }
            Err(WorkspaceError::Cancelled) => {}
            Err(error) => {
                write_message(
                    output,
                    &show_warning_notification(text::localized!(
                        self.host.ui_language(),
                        "Workspace file changes could not be indexed: {error}",
                        "无法为工作区文件变更建立索引：{error}"
                    )),
                )?;
            }
        }
        Ok(Iteration::Finish)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn superseded_disk_work_is_cancelled_and_requeued_with_newer_changes_first() {
        let mut server = LspServer::try_new(InitializeOptions).unwrap();
        server.state = ServerState::Initialized;
        let base_revision = server.host.snapshot().revision();
        let cancellation = WorkspaceScanToken::new();
        let mut flight = Some(InFlightDiskChanges {
            base_revision,
            cancellation: cancellation.clone(),
        });
        let first = AbsPath::normalize(&PathBuf::from("events/one.txt"));
        let second = AbsPath::normalize(&PathBuf::from("events/two.txt"));
        let (sender, _receiver) = mpsc::channel();
        std::thread::scope(|scope| {
            server.spawn_pending_disk_changes(scope, &sender, &mut flight);
            assert!(!cancellation.is_cancelled());
            server
                .host
                .stage_open_document(
                    DocumentId::new("file:///tmp/events/open.txt"),
                    1,
                    String::new(),
                    None,
                )
                .unwrap();
            server.queue_watched_disk_change(second.clone(), DiskFileChangeKind::Deleted);
            server.spawn_pending_disk_changes(scope, &sender, &mut flight);
        });
        assert!(cancellation.is_cancelled());
        assert!(flight.is_some());
        let result = DiskChangesResult {
            base_texture_generation: 0,
            base_revision,
            changes: vec![
                DiskFileChange::new(first.clone(), DiskFileChangeKind::Changed),
                DiskFileChange::new(second.clone(), DiskFileChangeKind::Created),
            ],
            result: Err(WorkspaceError::Cancelled),
        };
        assert!(matches!(
            server
                .finish_disk_changes(result, &mut Vec::new(), &mut flight)
                .unwrap(),
            Iteration::Restart
        ));
        assert!(flight.is_none());
        assert_eq!(
            server.pending_disk_changes[&first],
            DiskFileChangeKind::Changed
        );
        assert_eq!(
            server.pending_disk_changes[&second],
            DiskFileChangeKind::Deleted
        );
        assert_eq!(server.pending_disk_change_wait(None), Some(Duration::ZERO));
    }
}
