//! Run workspace scans and background index cache jobs.

use super::*;

impl LspServer {
    /// Starts the initial background workspace scan requested by the
    /// initialize handshake. The worker refreshes a host clone and reports
    /// back; the event loop commits it only while the live revision is
    /// unchanged, so concurrent document edits never lose their overlays.
    pub(in crate::server) fn spawn_pending_scan<'scope, 'environment, W: Write>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut Option<InFlightScan>,
        output: &mut W,
    ) -> Result<(), LspError> {
        // ShuttingDown is accepted: the shutdown drain waits on `scan_pending`,
        // so a rescheduled scan that raced an edit must be able to respawn or
        // the drain would hold `exit` forever while dropping the scanned
        // workspace data. The retry counter still bounds the races.
        if !matches!(
            self.state,
            ServerState::Initialized | ServerState::ShuttingDown
        ) || in_flight.is_some()
            || !self.scan_pending
        {
            return Ok(());
        }
        self.scan_pending = false;
        self.scan_retries = self.scan_retries.saturating_add(1);
        let base_revision = self.host.snapshot().revision();
        let cancellation = WorkspaceScanToken::new();
        let worker_cancellation = cancellation.clone();
        let mut candidate = self.host.clone();
        let sender = event_sender.clone();
        let scan_gate = self.scan_gate.clone();
        let lang = self.host.ui_language();
        let progress_token = format!("pdc-scan-{}", progress_nonce());
        let progress: Option<Box<dyn Fn(usize, usize) + Send + Sync>> =
            if self.client_work_done_progress {
                write_message(output, &work_done_progress_create(&progress_token))?;
                write_message(
                    output,
                    &work_done_progress_begin(
                        &progress_token,
                        lang.pick("Scanning workspace…", "正在扫描工作区…"),
                    ),
                )?;
                Some(Box::new(progress_sender(
                    sender.clone(),
                    progress_token.clone(),
                    lang.pick("Scanning workspace", "正在扫描工作区"),
                    lang.pick("Indexing workspace files", "正在为工作区文件建立索引"),
                )))
            } else {
                write_message(
                    output,
                    &show_info_notification(
                        lang.pick(
                            "Scanning workspace in the background…",
                            "正在后台扫描工作区…",
                        )
                        .to_owned(),
                    ),
                )?;
                None
            };
        let slot_token = if self.client_work_done_progress {
            Some(progress_token)
        } else {
            None
        };
        *in_flight = Some(InFlightScan {
            base_revision,
            cancellation,
            progress_token: slot_token,
        });
        let started = std::time::Instant::now();
        scope.spawn(move || {
            let progress_ref = progress
                .as_deref()
                .map(|f| f as &(dyn Fn(usize, usize) + Sync));
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                candidate
                    .refresh_source_roots_cancellable_with_progress(
                        &worker_cancellation,
                        progress_ref,
                    )
                    .map(|report| (candidate, report))
            }))
            .unwrap_or_else(|_| {
                Err(WorkspaceError::Io(io::Error::other(
                    "workspace scan worker failed unexpectedly",
                )))
            });
            // Test seam (never configured in production): park the finished
            // scan before its completion is reported so shutdown-race tests
            // can pin the interleaving deterministically.
            if let Some(gate) = scan_gate {
                gate.hold();
            }
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            let _ = sender.send(TransportEvent::Log(log_message_notification(
                MessageType::INFO,
                format!("Background scan finished in {elapsed_ms:.1} ms"),
            )));
            let _ = sender.send(TransportEvent::ScanSetup(ScanSetupResult {
                base_revision,
                result,
            }));
        });
        Ok(())
    }

    /// Spawns the Vanilla/dependency cache workers configured by the
    /// initialize handshake, immediately after the initialize response so the
    /// cache loads overlap the initial background scan. The workers only read
    /// their inputs and build in-memory caches; the resulting install events
    /// are deferred by the event loop until the scan commits, so in-place
    /// cache installs never race the scan's host swap.
    ///
    /// Returns the in-flight slots and progress tokens for the event loop's
    /// completion handling; `is_load` marks the bounded cache-load flavor
    /// during which snapshot requests wait for complete answers.
    pub(in crate::server) fn spawn_background_cache_workers<'scope, 'environment, W: Write>(
        &mut self,
        scope: &'scope std::thread::Scope<'scope, 'environment>,
        event_sender: &mpsc::Sender<TransportEvent>,
        index_cache: Option<PathBuf>,
        dependency_caches: Vec<DependencyIndexCache>,
        auto_vanilla: Option<AutoVanillaConfiguration>,
        output: &mut W,
    ) -> Result<CacheWorkersSpawned, LspError> {
        let lang = self.host.ui_language();
        let mut spawned = CacheWorkersSpawned {
            index: None,
            index_progress_token: None,
            dependency: None,
            dependency_progress_token: None,
        };
        let mut in_flight_index_slot = None;
        let mut index_progress_token = None;
        let mut in_flight_dependency_slot = None;
        let mut dependency_progress_token = None;
        if let Some(path) = index_cache {
            write_message(
                output,
                &log_message_notification(
                    MessageType::INFO,
                    format!("Vanilla index: loading cache from {}", path.display()),
                ),
            )?;
            let cancellation = IndexSetupCancellation::new();
            let sender = event_sender.clone();
            let worker_cancellation = cancellation.clone();
            let snapshot = self.host.snapshot();
            let rules = snapshot.rules().clone();
            let ir = snapshot.ir_handle();
            let profile = snapshot.game_profile().clone();
            let scan_limits = snapshot.scan_limits();
            let preferred_localisation_languages =
                snapshot.preferred_localisation_languages().to_vec();
            let progress_token = format!("pdc-vanilla-{}", progress_nonce());
            let progress: Option<Box<dyn Fn(usize, usize) + Send + Sync>> =
                if self.client_work_done_progress {
                    write_message(output, &work_done_progress_create(&progress_token))?;
                    write_message(
                        output,
                        &work_done_progress_begin(
                            &progress_token,
                            lang.pick("Loading Vanilla index…", "正在加载原版索引…"),
                        ),
                    )?;
                    Some(Box::new(progress_sender(
                        sender.clone(),
                        progress_token.clone(),
                        lang.pick("Loading Vanilla index", "正在加载原版索引"),
                        lang.pick("Loading Vanilla index", "正在加载原版索引"),
                    )))
                } else {
                    write_message(
                        output,
                        &show_info_notification(
                            lang.pick(
                                "Vanilla index is being loaded in the background…",
                                "正在后台加载原版索引…",
                            )
                            .to_owned(),
                        ),
                    )?;
                    None
                };
            index_progress_token = if self.client_work_done_progress {
                Some(progress_token.clone())
            } else {
                None
            };
            in_flight_index_slot = Some(InFlightIndexSlot {
                cancellation,
                is_load: true,
            });
            // The user-level auto configuration survives `apply_user_vanilla_configuration`,
            // so an unavailable configured cache can still fall back to discovery.
            let auto_vanilla = self.auto_vanilla.clone();
            let log = {
                let sender = event_sender.clone();
                move |message: &str| {
                    let _ = sender.send(TransportEvent::Log(log_message_notification(
                        MessageType::INFO,
                        message.to_owned(),
                    )));
                }
            };
            scope.spawn(move || {
                let log_ref: &(dyn Fn(&str) + Sync) = &log;
                let result = run_index_cache_load(IndexCacheLoadRequest {
                    lang,
                    path: &path,
                    rules,
                    ir,
                    profile,
                    auto_vanilla: auto_vanilla.as_ref(),
                    log: Some(log_ref),
                    progress: progress
                        .as_deref()
                        .map(|callback| callback as &(dyn Fn(usize, usize) + Sync)),
                    scan_limits,
                    preferred_localisation_languages: &preferred_localisation_languages,
                    cancellation: &worker_cancellation,
                });
                let _ = sender.send(TransportEvent::VanillaSetup(IndexSetupResult { result }));
            });
        } else if let Some(configuration) = auto_vanilla {
            write_message(
                output,
                &log_message_notification(
                    MessageType::INFO,
                    "Vanilla index: discovering installation and building cache…".to_owned(),
                ),
            )?;
            let cancellation = IndexSetupCancellation::new();
            let sender = event_sender.clone();
            let snapshot = self.host.snapshot();
            let rules = snapshot.rules().clone();
            let ir = snapshot.ir_handle();
            let profile = snapshot.game_profile().clone();
            let scan_limits = snapshot.scan_limits();
            let worker_cancellation = cancellation.clone();
            let progress_token = format!("pdc-vanilla-{}", progress_nonce());
            let progress: Option<Box<dyn Fn(usize, usize) + Send + Sync>> =
                if self.client_work_done_progress {
                    write_message(output, &work_done_progress_create(&progress_token))?;
                    write_message(
                        output,
                        &work_done_progress_begin(
                            &progress_token,
                            lang.pick("Building Vanilla index…", "正在构建原版索引…"),
                        ),
                    )?;
                    Some(Box::new(progress_sender(
                        sender.clone(),
                        progress_token.clone(),
                        lang.pick("Discovering Vanilla files", "正在查找原版文件"),
                        lang.pick("Indexing Vanilla files", "正在为原版文件建立索引"),
                    )))
                } else {
                    write_message(
                        output,
                        &show_info_notification(
                            lang.pick(
                                "Vanilla index is being built in the background…",
                                "正在后台构建原版索引…",
                            )
                            .to_owned(),
                        ),
                    )?;
                    None
                };
            index_progress_token = if self.client_work_done_progress {
                Some(progress_token.clone())
            } else {
                None
            };
            in_flight_index_slot = Some(InFlightIndexSlot {
                cancellation,
                is_load: false,
            });
            let log = {
                let sender = event_sender.clone();
                move |message: &str| {
                    let _ = sender.send(TransportEvent::Log(log_message_notification(
                        MessageType::INFO,
                        message.to_owned(),
                    )));
                }
            };
            scope.spawn(move || {
                let log_ref: &(dyn Fn(&str) + Sync) = &log;
                let result = crate::vanilla::run_auto_vanilla_setup_with_options_and_limits(
                    lang,
                    &configuration,
                    rules,
                    ir,
                    profile,
                    Some(log_ref),
                    progress
                        .as_deref()
                        .map(|callback| callback as &(dyn Fn(usize, usize) + Sync)),
                    &worker_cancellation,
                    &game::DiscoveryOptions::default(),
                    scan_limits,
                );
                let _ = sender.send(TransportEvent::VanillaSetup(IndexSetupResult { result }));
            });
        } else {
            write_message(
                                output,
                                &log_message_notification(
                                    MessageType::INFO,
                                    "Vanilla index: no cache or automatic discovery worker scheduled; continuing without Vanilla symbols"
                                        .to_owned(),
                                ),
                            )?;
        }
        if !dependency_caches.is_empty() {
            write_message(
                output,
                &log_message_notification(
                    MessageType::INFO,
                    format!(
                        "Dependency indexes: loading {} cache(s)…",
                        dependency_caches.len()
                    ),
                ),
            )?;
            let cancellation = WorkspaceScanToken::new();
            let sender = event_sender.clone();
            let worker_cancellation = cancellation.clone();
            let snapshot = self.host.snapshot();
            let rules = snapshot.rules().clone();
            let ir = snapshot.ir_handle();
            let profile = snapshot.game_profile().clone();
            let scan_limits = snapshot.scan_limits();
            let preferred_localisation_languages =
                snapshot.preferred_localisation_languages().to_vec();
            let progress_token = format!("pdc-dependency-{}", progress_nonce());
            let progress: Option<Box<dyn Fn(usize, usize) + Send + Sync>> =
                if self.client_work_done_progress {
                    write_message(output, &work_done_progress_create(&progress_token))?;
                    write_message(
                        output,
                        &work_done_progress_begin(
                            &progress_token,
                            lang.pick("Loading dependency index…", "正在加载依赖索引…"),
                        ),
                    )?;
                    Some(Box::new(progress_sender(
                        sender.clone(),
                        progress_token.clone(),
                        lang.pick("Loading dependency index", "正在加载依赖索引"),
                        lang.pick("Indexing dependency files", "正在为依赖文件建立索引"),
                    )))
                } else {
                    write_message(
                        output,
                        &show_info_notification(
                            lang.pick(
                                "Dependency indexes are being loaded in the background…",
                                "正在后台加载依赖索引…",
                            )
                            .to_owned(),
                        ),
                    )?;
                    None
                };
            dependency_progress_token = if self.client_work_done_progress {
                Some(progress_token.clone())
            } else {
                None
            };
            in_flight_dependency_slot = Some(InFlightDependencySlot { cancellation });
            let log = {
                let sender = event_sender.clone();
                move |message: &str| {
                    let _ = sender.send(TransportEvent::Log(log_message_notification(
                        MessageType::INFO,
                        message.to_owned(),
                    )));
                }
            };
            scope.spawn(move || {
                let results = crate::dependency::run_dependency_cache_loads(
                    lang,
                    dependency_caches,
                    rules,
                    ir,
                    profile,
                    scan_limits,
                    &preferred_localisation_languages,
                    Some(&log),
                    progress
                        .as_deref()
                        .map(|callback| callback as &(dyn Fn(usize, usize) + Sync)),
                    &worker_cancellation,
                );
                let _ = sender.send(TransportEvent::DependencySetup(DependencySetupResult {
                    results,
                }));
            });
        } else {
            write_message(
                output,
                &log_message_notification(
                    MessageType::INFO,
                    "Dependency indexes: none configured".to_owned(),
                ),
            )?;
        }
        spawned.index = in_flight_index_slot;
        spawned.index_progress_token = index_progress_token;
        spawned.dependency = in_flight_dependency_slot;
        spawned.dependency_progress_token = dependency_progress_token;
        Ok(spawned)
    }
}
