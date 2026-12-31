//! Commit scan and cache setup results in workspace order.

use super::*;

impl LspServer {
    pub(super) fn finish_scan_setup<W: Write>(
        &mut self,
        result: ScanSetupResult,
        output: &mut W,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight_scan: &mut Option<InFlightScan>,
    ) -> Result<Iteration, LspError> {
        let current = in_flight_scan
            .as_ref()
            .is_some_and(|task| task.base_revision == result.base_revision);
        if !current {
            self.trace_decision(output, "dropped stale scan result".to_owned())?;
            return Ok(Iteration::Restart);
        }
        let task = in_flight_scan.take().expect("checked scan task");
        if let Some(token) = &task.progress_token {
            let message = match &result.result {
                Ok((_, report)) => {
                    text::localized!(
                        self.host.ui_language(),
                        "Scanned {} file(s)",
                        "已扫描 {} 个文件",
                        report.indexed_files
                    )
                }
                Err(WorkspaceError::Cancelled) => self
                    .host
                    .ui_language()
                    .pick("Scan cancelled", "已取消扫描")
                    .to_owned(),
                Err(error) => text::localized!(
                    self.host.ui_language(),
                    "Workspace scan failed: {error}",
                    "工作区扫描失败：{error}"
                ),
            };
            write_message(output, &work_done_progress_end(token, &message))?;
        }
        if task.cancellation.is_cancelled() {
            self.trace_decision(output, "scan completed but was cancelled".to_owned())?;
            return Ok(Iteration::Restart);
        }
        let scan_is_current = self.host.snapshot().revision() == result.base_revision;
        if !scan_is_current {
            self.trace_decision(
                output,
                format!(
                    "scan lost the revision race (base revision {})",
                    result.base_revision
                ),
            )?;
            // Document edits raced the scan; restart from a
            // fresh clone so the commit never drops overlay
            // state. The attempt counter is bumped by each
            // spawn, so a bounded number of races defers to an
            // explicit `pdc/reindexWorkspace` instead of
            // looping forever. The retry respawns even during
            // the shutdown drain: dropping it here would also
            // drop the scanned workspace data the client (and
            // the drain) still expects.
            if self.scan_retries < self.scan_retry_limit {
                self.scan_pending = true;
                return Ok(Iteration::Restart);
            } else {
                self.scan_retries = 0;
                write_message(
                                    output,
                                    &show_warning_notification(
                                        self.host.ui_language().pick("workspace kept changing during the background scan; run pdc/reindexWorkspace once editing pauses", "后台扫描期间工作区持续发生变化。请暂停编辑后运行 pdc/reindexWorkspace")
                                            .to_owned(),
                                    ),
                                )?;
            }
        }
        if scan_is_current {
            match result.result {
                Ok((host, report)) => {
                    self.host = host;
                    self.invalidate_all_semantic_tokens();
                    self.trace_decision(
                        output,
                        format!("scan committed: {} file(s) indexed", report.indexed_files),
                    )?;
                    write_message(
                        output,
                        &log_message_notification(
                            MessageType::INFO,
                            format!(
                                "Workspace scan finished: discovered={}, indexed={}, legacy-encoded={}, skipped={}, issues={}, source file(s) active={}",
                                report.discovered_files,
                                report.indexed_files,
                                report.legacy_encoded_files,
                                report.skipped_entries,
                                report.issues.len() + report.omitted_issues,
                                self.host.snapshot().source_files().len(),
                            ),
                        ),
                    )?;
                    // Open overlays existed before the scan only
                    // when documents raced it; re-run their
                    // diagnostics against the now-complete index.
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
                Err(WorkspaceError::Cancelled) => {}
                Err(error) => {
                    write_message(
                        output,
                        &show_warning_notification(text::localized!(
                            self.host.ui_language(),
                            "Initial workspace scan failed: {error}",
                            "首次扫描工作区失败：{error}"
                        )),
                    )?;
                }
            }
        }
        // Cache installs deferred behind an uncommitted scan can
        // proceed once the scan reaches a terminal outcome,
        // including bounded retry exhaustion. Requeuing keeps
        // arrival order and reuses the normal handler path.
        for event in std::mem::take(&mut self.deferred_setup_events).events {
            let _ = event_sender.send(event);
        }
        Ok(Iteration::Finish)
    }

    pub(super) fn finish_dependency_setup<W: Write>(
        &mut self,
        result: DependencySetupResult,
        output: &mut W,
        dependency_progress_token: &mut Option<String>,
        in_flight_dependency: &mut Option<InFlightDependencySlot>,
        scanning: bool,
    ) -> Result<Iteration, LspError> {
        if self.scan_pending || scanning {
            // Same deferral as VanillaSetup: the loads overlap
            // the scan; only the install must wait for the
            // scan's host commit.
            self.trace_decision(
                output,
                "dependency setup finished before the scan committed; install deferred".to_owned(),
            )?;
            self.deferred_setup_events
                .events
                .push(TransportEvent::DependencySetup(result));
            return Ok(Iteration::Restart);
        }
        *in_flight_dependency = None;
        self.trace_decision(
            output,
            format!(
                "dependency setup finished ({} result(s))",
                result.results.len()
            ),
        )?;
        let outcome_message = result
            .results
            .iter()
            .map(|(_, result)| match result {
                Ok((_, message)) => message.clone(),
                Err(message) => message.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        write_message(
            output,
            &log_message_notification(
                MessageType::INFO,
                format!("Dependency indexes: {outcome_message}"),
            ),
        )?;
        let mut diagnostics_dirty = false;

        let mut install_metadata = Vec::new();
        let mut install_caches = Vec::new();
        for (config, result) in result.results {
            match result {
                Ok((cache, message)) => {
                    install_metadata.push((config, cache.metadata().lsp_version.clone(), message));
                    install_caches.push(cache);
                }
                Err(message) => write_message(output, &show_warning_notification(message))?,
            }
        }
        if !install_caches.is_empty() {
            let cached_files = install_caches
                .iter()
                .map(|cache| cache.source_files().len())
                .sum::<usize>();
            let cached_positions = install_caches
                .iter()
                .map(|cache| cache.index().position_ranges().len())
                .sum::<usize>();
            write_message(
                output,
                &log_message_notification(
                    MessageType::INFO,
                    format!(
                        "Dependency index phase: merging {} cache(s) ({} file(s), {} position(s)) into the workspace",
                        install_caches.len(),
                        cached_files,
                        cached_positions
                    ),
                ),
            )?;
            let installed = std::time::Instant::now();
            match self.host.install_index_caches(install_caches) {
                Ok(()) => {
                    self.invalidate_all_semantic_tokens();
                    diagnostics_dirty = true;
                    write_message(
                        output,
                        &log_message_notification(
                            MessageType::INFO,
                            format!(
                                "Dependency indexes installed in {:.1} ms",
                                installed.elapsed().as_secs_f64() * 1000.0
                            ),
                        ),
                    )?;
                    for (_, _, message) in install_metadata {
                        write_message(output, &show_info_notification(message))?;
                    }
                }
                Err(error) => {
                    let elapsed = installed.elapsed().as_secs_f64() * 1000.0;
                    for (config, _, _) in install_metadata {
                        write_message(
                            output,
                            &show_warning_notification(text::localized!(
                                self.host.ui_language(),
                                "dependency cache for {} could not be enabled in this workspace after {elapsed:.1} ms: {error}",
                                "无法在此工作区中启用 {} 的依赖缓存（耗时 {elapsed:.1} 毫秒）：{error}",
                                config.root.path.display()
                            )),
                        )?;
                    }
                }
            }
        }
        if let Some(token) = dependency_progress_token.take() {
            write_message(output, &work_done_progress_end(&token, &outcome_message))?;
        }
        if diagnostics_dirty {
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
        Ok(Iteration::Finish)
    }

    pub(super) fn finish_vanilla_setup<W: Write>(
        &mut self,
        result: IndexSetupResult,
        output: &mut W,
        in_flight_index: &mut Option<InFlightIndexSlot>,
        scanning: bool,
        index_progress_token: &mut Option<String>,
    ) -> Result<Iteration, LspError> {
        if self.scan_pending || scanning {
            // The load overlapped the scan and won the race;
            // installing now would let the scan's host commit
            // clobber the install. Stash the whole event and
            // replay it once the scan is terminal.
            self.trace_decision(
                output,
                "vanilla setup finished before the scan committed; install deferred".to_owned(),
            )?;
            self.deferred_setup_events
                .events
                .push(TransportEvent::VanillaSetup(result));
            return Ok(Iteration::Restart);
        }
        *in_flight_index = None;
        self.trace_decision(
            output,
            format!(
                "vanilla setup finished ({})",
                if result.result.is_ok() {
                    "installed"
                } else {
                    "failed"
                }
            ),
        )?;
        let outcome_message = match &result.result {
            Ok((_, message)) => message.clone(),
            Err(message) => message.clone(),
        };
        write_message(
            output,
            &log_message_notification(
                MessageType::INFO,
                format!("Vanilla index: {outcome_message}"),
            ),
        )?;
        match result.result {
            Ok((cache, message)) => {
                let cached_files = cache.source_files().len();
                let cached_positions = cache.index().position_ranges().len();

                write_message(
                    output,
                    &log_message_notification(
                        MessageType::INFO,
                        format!(
                            "Vanilla index phase: merging {} file(s) and {} position(s) into the workspace",
                            cached_files, cached_positions
                        ),
                    ),
                )?;
                let installed = std::time::Instant::now();
                match self.host.install_index_cache(cache) {
                    Ok(()) => {
                        self.invalidate_all_semantic_tokens();
                        write_message(
                            output,
                            &log_message_notification(
                                MessageType::INFO,
                                format!(
                                    "Vanilla index installed in {:.1} ms",
                                    installed.elapsed().as_secs_f64() * 1000.0
                                ),
                            ),
                        )?;
                        write_message(output, &show_info_notification(message))?;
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
                            self.schedule_diagnostics_for_document(
                                id,
                                version,
                                DIAGNOSTIC_DEBOUNCE,
                            );
                        }
                    }
                    Err(error) => write_message(
                        output,
                        &show_warning_notification(text::localized!(
                            self.host.ui_language(),
                            "Vanilla cache was built but could not be enabled in this workspace after {:.1} ms: {error}",
                            "原版缓存已构建，但无法在此工作区启用（耗时 {:.1} 毫秒）：{error}",
                            installed.elapsed().as_secs_f64() * 1000.0
                        )),
                    )?,
                }
            }
            Err(message) => {
                write_message(output, &show_warning_notification(message))?;
            }
        }
        if let Some(token) = index_progress_token.take() {
            write_message(output, &work_done_progress_end(&token, &outcome_message))?;
        }
        Ok(Iteration::Finish)
    }
}
