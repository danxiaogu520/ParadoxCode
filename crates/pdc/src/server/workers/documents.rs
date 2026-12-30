//! Schedule parsing and diagnostics and cancel superseded document work.

use super::*;

impl LspServer {
    pub(in crate::server) fn schedule_parse(&mut self, uri: &str) {
        let id = DocumentId::new(uri);
        let version = self
            .host
            .snapshot()
            .document(&id)
            .filter(|document| document.source() == DocumentSource::Overlay)
            .and_then(|document| document.version());
        if let Some(version) = version {
            self.pending_parses.insert(id, PendingParse { version });
        }
    }

    pub(in crate::server) fn cancel_stale_parses(
        &self,
        in_flight: &BTreeMap<DocumentId, InFlightParse>,
    ) {
        let snapshot = self.host.snapshot();
        for (id, task) in in_flight {
            let current_version = snapshot
                .document(id)
                .and_then(|document| document.version());
            let superseded = self
                .pending_parses
                .get(id)
                .is_some_and(|pending| pending.version != task.version);
            if current_version != Some(task.version) || superseded {
                task.cancelled.store(true, Ordering::Release);
            }
        }
    }

    pub(in crate::server) fn spawn_pending_parses(
        &mut self,
        workers: &mut InteractiveWorkers<'_, '_>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut BTreeMap<DocumentId, InFlightParse>,
    ) {
        let ready = self
            .pending_parses
            .keys()
            .filter(|id| !in_flight.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>();
        for id in ready {
            let Some(pending) = self.pending_parses.remove(&id) else {
                continue;
            };
            let snapshot = self.host.snapshot();
            // A save may queue the same version while its edit is parsing.
            // Check after the earlier worker has finished so a failed parse
            // can still retry, but a success won't supersede the disk refresh.
            if snapshot.document(&id).is_some_and(|document| {
                document.source() == DocumentSource::Overlay
                    && document.version() == Some(pending.version)
                    && document.parsed().is_some()
            }) {
                continue;
            }
            let sender = event_sender.clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            in_flight.insert(
                id.clone(),
                InFlightParse {
                    version: pending.version,
                    cancelled: Arc::clone(&cancelled),
                },
            );
            workers.spawn(move || {
                let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    snapshot.prepare_document_cancellable(&id, || cancelled.load(Ordering::Acquire))
                }))
                .ok()
                .flatten();
                let _ = sender.send(TransportEvent::Parse(ParseResult {
                    id,
                    version: pending.version,
                    prepared,
                }));
            });
        }
    }

    /// Scripted commands and translated object names can change while the referring
    /// document stays at the same version. Include removal of the last provider.
    pub(in crate::server) fn refresh_localisation_dependents(
        &mut self,
        changed: &DocumentId,
        restored: Option<engine::SourceFileId>,
    ) {
        let snapshot = self.host.snapshot();
        let scripted = snapshot
            .game_profile()
            .is_scripted_localisation_path(changed.as_str());
        let families = snapshot.rules().localisation_name_kinds();
        let was_source = self.localisation_name_sources.remove(changed);
        let is_name_kind = |kind: &str| families.iter().any(|family| family.as_ref() == kind);
        let defines_names = !families.is_empty()
            && (snapshot
                .document(changed)
                .and_then(|doc| doc.hir())
                .is_some_and(|hir| {
                    hir.localisation_entries().is_empty()
                        && hir.definitions().iter().any(|d| is_name_kind(&d.kind))
                })
                || restored
                    .and_then(|file| snapshot.index().shard(file))
                    .is_some_and(|shard| shard.definitions.iter().any(|d| is_name_kind(&d.kind))));
        if defines_names {
            self.localisation_name_sources.insert(changed.clone());
        }
        let translation = changed.as_str().rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml")
        });
        if !scripted && !defines_names && !was_source && !translation {
            return;
        }
        for (id, doc) in snapshot.documents() {
            if id != changed
                && let Some(version) = doc.version()
                && let Some(hir) = doc.hir()
                && !hir.localisation_entries().is_empty()
                && hir.references().iter().any(|r| {
                    &*r.kind == "defined_text"
                        && (scripted || (r.name.starts_with("Get") && r.name.ends_with("Name")))
                })
            {
                self.schedule_diagnostics_for_document(id.clone(), version, DIAGNOSTIC_DEBOUNCE);
            }
        }
    }

    pub(in crate::server) fn schedule_diagnostics(&mut self, uri: &str, delay: Duration) {
        let id = DocumentId::new(uri);
        let version = self
            .host
            .snapshot()
            .document(&id)
            .filter(|document| document.source() == DocumentSource::Overlay)
            .and_then(|document| document.version());
        if let Some(version) = version {
            self.pending_diagnostics.insert(
                id,
                PendingDiagnostics {
                    uri: uri.to_owned(),
                    version,
                    due: Instant::now() + delay,
                },
            );
        }
    }

    pub(in crate::server) fn schedule_diagnostics_for_document(
        &mut self,
        id: DocumentId,
        version: i64,
        delay: Duration,
    ) {
        self.pending_diagnostics.insert(
            id.clone(),
            PendingDiagnostics {
                uri: id.as_str().to_owned(),
                version,
                due: Instant::now() + delay,
            },
        );
    }

    pub(in crate::server) fn cancel_stale_diagnostics<W: Write>(
        &self,
        in_flight: &BTreeMap<DocumentId, InFlightDiagnostics>,
        output: &mut W,
    ) -> Result<(), LspError> {
        let snapshot = self.host.snapshot();
        for (id, task) in in_flight {
            let current_version = snapshot
                .document(id)
                .and_then(|document| document.version());
            let superseded = self
                .pending_diagnostics
                .get(id)
                .is_some_and(|pending| pending.version != task.version);
            if current_version != Some(task.version) || superseded {
                // The stale check runs every loop iteration; trace the transition
                // only once per task or a cancelled round would spam one line per
                // iteration until its worker thread reports back.
                if !task.cancellation.is_cancelled() {
                    task.cancellation.cancel();
                    self.trace_decision(
                        output,
                        format!(
                            "document diagnostics superseded {} v{}; cancelled in flight",
                            uri_tail(id.as_str()),
                            task.version
                        ),
                    )?;
                }
            }
        }
        Ok(())
    }

    // Leave room for interactive requests during mass opens and rescans.
    const MAX_DOCUMENT_DIAGNOSTICS: usize = 4;

    pub(in crate::server) fn next_diagnostic_wait(
        &self,
        in_flight: &BTreeMap<DocumentId, InFlightDiagnostics>,
    ) -> Option<Duration> {
        if in_flight.len() >= Self::MAX_DOCUMENT_DIAGNOSTICS {
            return None;
        }
        let now = Instant::now();
        self.pending_diagnostics
            .iter()
            .filter(|(id, _)| !in_flight.contains_key(*id))
            .map(|(_, pending)| pending.due.saturating_duration_since(now))
            .min()
    }

    pub(in crate::server) fn spawn_due_diagnostics<W: Write>(
        &mut self,
        workers: &mut InteractiveWorkers<'_, '_>,
        event_sender: &mpsc::Sender<TransportEvent>,
        in_flight: &mut BTreeMap<DocumentId, InFlightDiagnostics>,
        force: bool,
        indexing: bool,
        output: &mut W,
    ) -> Result<(), LspError> {
        let now = Instant::now();
        let ready = self
            .pending_diagnostics
            .iter()
            .filter(|(id, pending)| !in_flight.contains_key(*id) && (force || pending.due <= now))
            .take(Self::MAX_DOCUMENT_DIAGNOSTICS.saturating_sub(in_flight.len()))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ready {
            let Some(pending) = self.pending_diagnostics.remove(&id) else {
                continue;
            };
            self.trace_decision(
                output,
                format!(
                    "document diagnostics started {} v{}",
                    uri_tail(&pending.uri),
                    pending.version
                ),
            )?;
            let snapshot = self.host.snapshot();
            let sender = event_sender.clone();
            let cancellation = CancellationToken::new();
            let mut ignored_diagnostic_codes = Arc::clone(&self.ignored_diagnostic_codes);
            // The initial scan and cache commits requeue open overlays. Avoid flashing a
            // missing-command warning for every yet-to-be-indexed defined_text.
            if indexing {
                Arc::make_mut(&mut ignored_diagnostic_codes).insert(
                    ide::DiagnosticCode::UnknownLocalisationCommand
                        .as_str()
                        .to_owned(),
                );
            }
            let diagnostic_severity_overrides = Arc::clone(&self.diagnostic_severity_overrides);
            in_flight.insert(
                id.clone(),
                InFlightDiagnostics {
                    version: pending.version,
                    cancellation: cancellation.clone(),
                },
            );
            workers.spawn(move || {
                let values = if cancellation.is_cancelled() {
                    None
                } else {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        diagnostic_values_with_ignored_and_overrides(
                            &snapshot,
                            &id,
                            &cancellation,
                            &ignored_diagnostic_codes,
                            &diagnostic_severity_overrides,
                        )
                    }))
                    .ok()
                    .flatten()
                    .filter(|_| !cancellation.is_cancelled())
                };
                let _ = sender.send(TransportEvent::Diagnostics(DiagnosticsResult {
                    id,
                    uri: pending.uri,
                    version: pending.version,
                    values,
                }));
            });
        }
        Ok(())
    }

    /// Drops CST/HIR frontends of source files once background validation
    /// has consumed them, and reports that validation finished.
    ///
    /// Open overlays live in the document map with their own trees, so every
    /// file state can be evicted; later queries reparse the retained source
    /// on demand. Shards and position ranges stay resident, keeping
    /// definition/reference/navigation answers intact while dropping the
    /// dominant CST/HIR memory share. The completion notice always fires:
    /// scan-time eviction means most runs release nothing here, but the
    /// workspace validation endpoint is still worth telling the user about.
    pub(in crate::server) fn evict_source_frontends_after_validation<W: Write>(
        &mut self,
        output: &mut W,
    ) -> Result<(), LspError> {
        let snapshot = self.host.snapshot();
        let open_overlay_files = snapshot
            .documents()
            .values()
            .filter(|document| document.source() == DocumentSource::Overlay)
            .filter_map(|document| document.path())
            .filter_map(|path| snapshot.source_file_id_for_path(path))
            .collect::<HashSet<_>>();
        drop(snapshot);
        let evicted = self
            .host
            .evict_source_frontends(&|id| open_overlay_files.contains(&id));
        let detail = if evicted > 0 {
            format!("released syntax trees for {evicted} file(s); they reparse on demand")
        } else {
            "syntax trees stay released between queries".to_owned()
        };
        write_message(
            output,
            &log_message_notification(
                MessageType::INFO,
                format!("Workspace validation complete; {detail}"),
            ),
        )?;
        Ok(())
    }
}
