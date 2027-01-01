//! Validate project sources in a stable order. Workers keep only summary
//! counts and the bounded prefix of serialized closed-file diagnostics.

use super::*;
use std::sync::OnceLock;

impl DiagnosticCounts {
    pub(super) fn from_diagnostics(filtered: &[ide::Diagnostic]) -> Self {
        let mut counts = Self::default();
        for diagnostic in filtered {
            match diagnostic.severity {
                Severity::Error => counts.errors += 1,
                Severity::Warning => counts.warnings += 1,
                Severity::Information => counts.infos += 1,
                Severity::Hint => counts.hints += 1,
            }
        }
        counts
    }

    fn is_empty(self) -> bool {
        self.errors == 0 && self.warnings == 0 && self.infos == 0 && self.hints == 0
    }

    pub(super) fn add_to(self, summary: &mut WorkspaceValidationSummary) {
        summary.validated_files = summary.validated_files.saturating_add(1);
        summary.total_errors = summary.total_errors.saturating_add(self.errors);
        summary.total_warnings = summary.total_warnings.saturating_add(self.warnings);
        summary.total_infos = summary.total_infos.saturating_add(self.infos);
        summary.total_hints = summary.total_hints.saturating_add(self.hints);
        if self.errors != 0 {
            summary.files_with_errors = summary.files_with_errors.saturating_add(1);
        }
    }
}

enum Outcome {
    Overlay(DiagnosticCounts),
    Closed {
        entry: CachedWorkspaceDiagnostics,
        reused: bool,
    },
}

struct Validation<'a> {
    snapshot: &'a AnalysisSnapshot,
    rules: &'a BTreeMap<String, Option<Severity>>,
    context: u64,
    filters: u64,
    related_context: OnceLock<u64>,
    cache: &'a WorkspaceDiagnosticsCache,
    cancellation: CancellationToken,
}

impl Validation<'_> {
    // A definition can keep its byte offset while moving to another line.
    // Only payloads with related locations observe the external line map.
    // Compute its input hash at most once, and skip it on count-only passes.
    fn related_context(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        *self.related_context.get_or_init(|| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            for (id, file) in self.snapshot.source_files() {
                if let Some(source) = self.snapshot.source_text(*id) {
                    id.hash(&mut hasher);
                    file.physical_path.hash(&mut hasher);
                    source.hash(&mut hasher);
                }
            }
            for (id, document) in self.snapshot.documents() {
                if document.source() == DocumentSource::Overlay {
                    id.hash(&mut hasher);
                    document.text().hash(&mut hasher);
                }
            }
            hasher.finish()
        })
    }

    fn cached(&self, file: engine::SourceFileId, content: u64, publish: bool) -> Option<Outcome> {
        let entry = {
            let cache = self.cache.read().expect("workspace diagnostics cache lock");
            let entry = cache.get(&file)?;
            if entry.content != content
                || entry.context != self.context
                || entry.filters != self.filters
                || (publish && !entry.counts.is_empty() && entry.payload.is_none())
            {
                return None;
            }
            entry.clone()
        };
        if publish
            && entry
                .related_context
                .is_some_and(|old| old != self.related_context())
        {
            return None;
        }
        Some(Outcome::Closed {
            entry,
            reused: true,
        })
    }

    /// Resolve cache hits before starting workers. Empty counts need no serialized
    /// payload, even on a pass that will publish other files.
    fn batch(
        &self,
        work: &[(&engine::SourceFile, Option<&engine::DocumentSnapshot>)],
        publish: bool,
        check: &(impl Fn() -> Result<(), WorkspaceError> + Sync),
    ) -> Result<Vec<OnceLock<Outcome>>, WorkspaceError> {
        let mut outcomes = Vec::with_capacity(work.len());
        let mut pending = Vec::new();
        for (index, &(file, document)) in work.iter().enumerate() {
            check()?;
            let content = if document.is_some() {
                0
            } else {
                let source = self.snapshot.source_text(file.id).expect("indexed source");
                let content = content_fingerprint(source);
                if let Some(hit) = self.cached(file.id, content, publish) {
                    outcomes.push(OnceLock::from(hit));
                    continue;
                }
                content
            };
            outcomes.push(OnceLock::new());
            pending.push((index, content));
        }
        crate::validation_workers::run(
            &pending,
            crate::MAX_WORKSPACE_VALIDATION_WORKERS,
            |&(index, content)| {
                check()?;
                let (file, document) = work[index];
                let result = self.analyze(content, file.id, document, publish)?;
                assert!(
                    outcomes[index].set(result).is_ok(),
                    "unique validation slot"
                );
                Ok::<_, WorkspaceError>(())
            },
        )?;
        check()?;
        Ok(outcomes)
    }

    fn analyze(
        &self,
        content: u64,
        file: engine::SourceFileId,
        document: Option<&engine::DocumentSnapshot>,
        publish: bool,
    ) -> Result<Outcome, WorkspaceError> {
        if let Some(document) = document {
            let diagnostics =
                diagnostics_with_cancellation(self.snapshot, document.id(), &self.cancellation)
                    .map_err(|_| WorkspaceError::Cancelled)?;
            let filtered = filter_diagnostics(diagnostics, self.rules);
            return Ok(Outcome::Overlay(DiagnosticCounts::from_diagnostics(
                &filtered,
            )));
        }

        let state = self
            .snapshot
            .file_state(file)
            .expect("only indexed states are scheduled");
        let diagnostics =
            source_file_diagnostics_with_cancellation(self.snapshot, file, &self.cancellation)
                .map_err(|_| WorkspaceError::Cancelled)?;
        let filtered = filter_diagnostics(diagnostics, self.rules);
        let counts = DiagnosticCounts::from_diagnostics(&filtered);
        let related_context = (publish && filtered.iter().any(|item| !item.related.is_empty()))
            .then(|| self.related_context());
        let payload = if publish && !filtered.is_empty() {
            let values = filtered_diagnostic_values(
                filtered,
                Some(self.snapshot),
                &LineIndex::new(state.source()),
                state.source(),
                self.rules,
            );
            Some(encode_workspace_publication(values).map_err(|error| {
                WorkspaceError::Io(io::Error::other(format!(
                    "failed to serialize workspace diagnostics: {error}"
                )))
            })?)
        } else {
            None
        };
        Ok(Outcome::Closed {
            entry: CachedWorkspaceDiagnostics {
                content,
                context: self.context,
                filters: self.filters,
                counts,
                related_context,
                payload,
            },
            reused: false,
        })
    }
}

/// Cheap in-memory content hash used by the diagnostics cache key.
fn content_fingerprint(source: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

/// Fingerprint of the diagnostics filters applied to every publication, so a
/// settings change invalidates the cache
/// even though content and context are unchanged.
fn diagnostics_filters_fingerprint(diagnostic_rules: &BTreeMap<String, Option<Severity>>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    diagnostic_rules.hash(&mut hasher);
    hasher.finish()
}

/// Validates every parsed Project source file in a refreshed candidate and aggregates the
/// result for the explicit `validateWorkspace` command. The source-root refresh has already
/// produced a deterministic file set; sorting here keeps the cancellation and count semantics
/// stable even when the underlying map representation changes.
pub(super) fn workspace_validation_result(
    host: &AnalysisHost,
    scan_cancellation: &WorkspaceScanToken,
    diagnostic_rules: &BTreeMap<String, Option<Severity>>,
    publish_diagnostics: bool,
    diagnostics_cache: &WorkspaceDiagnosticsCache,
) -> Result<WorkspaceValidationResult, WorkspaceError> {
    let snapshot = host.snapshot();
    let base_revision = snapshot.revision();
    let mut files = snapshot
        .source_files()
        .values()
        .filter(|file| !snapshot.excludes_diagnostics(file.logical_path.as_str()))
        .filter(|file| {
            snapshot
                .source_roots()
                .iter()
                .any(|root| root.id == file.root_id && root.kind == SourceRootKind::Project)
        })
        .filter(|file| {
            // Frontends may have been evicted after an earlier validation
            // pass; parseability is a property of the file's rule category,
            // not of the currently retained tree. Evicted files reparse on
            // demand inside the per-file diagnostics call.
            snapshot.file_state(file.id).is_some()
                && snapshot
                    .rules()
                    .classify(&file.logical_path)
                    .is_some_and(|category| {
                        matches!(
                            category.parser,
                            rules::ParserKind::Script
                                | rules::ParserKind::LuaTable
                                | rules::ParserKind::Localisation
                        )
                    })
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| {
        left.logical_path
            .as_str()
            .cmp(right.logical_path.as_str())
            .then_with(|| left.physical_path.cmp(&right.physical_path))
    });

    let summary = WorkspaceValidationSummary {
        total_files: files.len(),
        ..WorkspaceValidationSummary::default()
    };
    let open_documents = snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
        .filter_map(|document| document.path().map(|path| (path, document)))
        .collect::<HashMap<_, _>>();
    let work = files
        .into_iter()
        .map(|file| {
            let document = open_documents.get(file.physical_path.as_path()).copied();
            (file, document)
        })
        .collect::<Vec<_>>();

    let pass = Validation {
        snapshot: &snapshot,
        rules: diagnostic_rules,
        context: engine::workspace_context_fingerprint(&snapshot),
        filters: diagnostics_filters_fingerprint(diagnostic_rules),
        related_context: OnceLock::new(),
        cache: diagnostics_cache,
        cancellation: CancellationToken::new(),
    };
    let check = || {
        scan_cancellation.checkpoint()?;
        if host.live_revision() != base_revision || pass.cancellation.is_cancelled() {
            pass.cancellation.cancel();
            return Err(WorkspaceError::Cancelled);
        }
        Ok(())
    };
    let mut result = WorkspaceValidationResult {
        summary,
        publications: Vec::new(),
        coverage: WorkspaceDiagnosticCoverage::Full {
            current_uris: BTreeSet::new(),
        },
        publish_diagnostics,
        cache_updates: Vec::new(),
        reused_files: 0,
    };
    let mut rest = work.as_slice();
    while !rest.is_empty() {
        // A clean file must not displace a later problem. Walk ordered batches so
        // the cap remains deterministic without retaining payloads for the whole
        // project. Avoid tiny batches when the budget is almost exhausted.
        let remaining = MAX_WORKSPACE_DIAGNOSTIC_PUBLICATIONS - result.publications.len();
        let publish = publish_diagnostics && remaining > 0;
        let size = if publish {
            remaining.max(128).min(rest.len())
        } else {
            rest.len()
        };
        let (batch, tail) = rest.split_at(size);
        rest = tail;
        let outcomes = pass.batch(batch, publish, &check)?;
        for (&(file, _), outcome) in batch.iter().zip(outcomes) {
            result.accept(
                file,
                outcome
                    .into_inner()
                    .expect("every validation slot completed"),
            );
        }
    }
    Ok(result)
}

impl WorkspaceValidationResult {
    fn accept(&mut self, file: &engine::SourceFile, outcome: Outcome) {
        let (mut entry, reused) = match outcome {
            Outcome::Overlay(counts) => return counts.add_to(&mut self.summary),
            Outcome::Closed { entry, reused } => (entry, reused),
        };
        entry.counts.add_to(&mut self.summary);
        if self.publish_diagnostics
            && !entry.counts.is_empty()
            && let Ok(uri) = FileUri::from_path(&file.physical_path)
        {
            let uri = uri.into_string();
            if self.publications.len() < MAX_WORKSPACE_DIAGNOSTIC_PUBLICATIONS {
                let (payload, hash) = entry
                    .payload
                    .as_ref()
                    .expect("published file has a payload");
                self.publications.push(WorkspaceDiagnosticPublication {
                    uri: uri.clone(),
                    payload: Arc::clone(payload),
                    hash: *hash,
                });
            } else {
                // The final batch can cross the limit. Cache only the counts
                // for unselected files, just like the remaining count-only work.
                entry.payload = None;
                entry.related_context = None;
            }
            if let WorkspaceDiagnosticCoverage::Full { current_uris } = &mut self.coverage {
                current_uris.insert(uri);
            }
        }
        if reused {
            self.reused_files += 1;
        } else {
            self.cache_updates.push((file.id, entry));
        }
    }
}

#[test]
fn cached_related_locations_follow_newlines_at_the_same_byte_offset() {
    use engine::{SourceRoot, SourceRootId, WorkspaceChange};
    let (root, _) = crate::tests::temp_workspace_dir();
    fs::create_dir_all(root.join("events")).unwrap();
    let mut host = crate::tests::first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let body = "country_event = { id = fixture.1 title = TEST option = {} }\n";
    fs::write(root.join("events/bb.txt"), body).unwrap();
    let cache = WorkspaceDiagnosticsCache::default();
    for (prefix, line, reused) in [("# ab\n", 1, 0), ("\n# a\n", 2, 0), ("\n# a\n", 2, 2)] {
        fs::write(root.join("events/aa.txt"), format!("{prefix}{body}")).unwrap();
        host.refresh_source_roots().unwrap();
        let result = workspace_validation_result(
            &host,
            &WorkspaceScanToken::new(),
            &BTreeMap::new(),
            true,
            &cache,
        )
        .unwrap();
        let payload = &result
            .publications
            .iter()
            .find(|item| item.uri.ends_with("/events/bb.txt"))
            .unwrap()
            .payload;
        let items: Vec<Value> = serde_json::from_str(payload.get()).unwrap();
        let duplicate = items
            .iter()
            .find(|item| item["code"] == "definition.ambiguous")
            .unwrap();
        assert_eq!(
            duplicate["relatedInformation"][0]["location"]["range"]["start"]["line"],
            line
        );
        assert_eq!(result.reused_files, reused);
        cache.write().unwrap().extend(result.cache_updates);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn publishing_skips_clean_files_reuses_empty_counts_and_clears_fixed_files_once() {
    use crate::tests::{decode_frames, eu4_server, temp_workspace_dir};
    use engine::{SourceRoot, SourceRootId, WorkspaceChange};
    let (root, _) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).unwrap();
    fs::write(events.join("a.txt"), "# clean\n").unwrap();
    let broken = events.join("z.txt");
    fs::write(&broken, "scope = nowhere\n").unwrap();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .host
        .apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        )]));
    let run = |server: &LspServer, publish| {
        workspace_validation_result(
            &server.host,
            &WorkspaceScanToken::new(),
            &BTreeMap::new(),
            publish,
            &server.workspace_diagnostics_cache,
        )
        .unwrap()
    };
    server.host.refresh_source_roots().unwrap();
    server.cache_workspace_diagnostics(&run(&server, false));
    let result = run(&server, true);
    assert_eq!(result.summary.validated_files, 2);
    assert_eq!(result.reused_files, 1);
    assert_eq!(result.publications.len(), 1);
    assert!(result.publications[0].uri.ends_with("/events/z.txt"));
    let mut output = Vec::new();
    server
        .publish_workspace_diagnostics(&mut output, &result)
        .unwrap();

    fs::write(broken, "# fixed\n").unwrap();
    server.host.refresh_source_roots().unwrap();
    for _ in 0..2 {
        let result = run(&server, true);
        assert!(result.publications.is_empty());
        server
            .publish_workspace_diagnostics(&mut output, &result)
            .unwrap();
    }
    let frames = decode_frames(&output);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["params"]["uri"], frames[1]["params"]["uri"]);
    assert_eq!(frames[1]["params"]["diagnostics"], json!([]));
    fs::remove_dir_all(root).unwrap();
}
