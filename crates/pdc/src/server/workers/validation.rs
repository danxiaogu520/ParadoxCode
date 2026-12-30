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
    ignored: &'a HashSet<String>,
    overrides: &'a BTreeMap<String, Option<Severity>>,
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
                || (publish && entry.payload.is_none())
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
            let filtered = filter_diagnostics_with_ignored_and_overrides(
                diagnostics,
                document.line_index(),
                document.text(),
                self.ignored,
                self.overrides,
            );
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
        let line_index = (!diagnostics.is_empty()).then(|| LineIndex::new(state.source()));
        let filtered = match &line_index {
            Some(lines) => filter_diagnostics_with_ignored_and_overrides(
                diagnostics,
                lines,
                state.source(),
                self.ignored,
                self.overrides,
            ),
            None => Vec::new(),
        };
        let counts = DiagnosticCounts::from_diagnostics(&filtered);
        let related_context = (publish && filtered.iter().any(|item| !item.related.is_empty()))
            .then(|| self.related_context());
        let payload = if publish {
            let values = match line_index {
                Some(lines) => filtered_diagnostic_values(
                    filtered,
                    Some(self.snapshot),
                    &lines,
                    state.source(),
                ),
                None => Vec::new(),
            };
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
/// settings change (ignored codes, severity overrides) invalidates the cache
/// even though content and context are unchanged.
fn diagnostics_filters_fingerprint(
    ignored_diagnostic_codes: &HashSet<String>,
    diagnostic_severity_overrides: &BTreeMap<String, Option<Severity>>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut codes = ignored_diagnostic_codes.iter().collect::<Vec<_>>();
    codes.sort();
    for code in codes {
        code.hash(&mut hasher);
    }
    for (code, severity) in diagnostic_severity_overrides {
        code.hash(&mut hasher);
        format!("{severity:?}").hash(&mut hasher);
    }
    hasher.finish()
}

/// Validates every parsed Project source file in a refreshed candidate and aggregates the
/// result for the explicit `validateWorkspace` command. The source-root refresh has already
/// produced a deterministic file set; sorting here keeps the cancellation and count semantics
/// stable even when the underlying map representation changes.
pub(super) fn workspace_validation_result(
    host: &AnalysisHost,
    scan_cancellation: &WorkspaceScanToken,
    ignored_diagnostic_codes: &HashSet<String>,
    diagnostic_severity_overrides: &BTreeMap<String, Option<Severity>>,
    publish_diagnostics: bool,
    diagnostics_cache: &WorkspaceDiagnosticsCache,
) -> Result<WorkspaceValidationResult, WorkspaceError> {
    let snapshot = host.snapshot();
    let base_revision = snapshot.revision();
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

    let mut summary = WorkspaceValidationSummary {
        total_files: files.len(),
        ..WorkspaceValidationSummary::default()
    };
    let open_documents = snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
        .filter_map(|document| document.path().map(|path| (path, document)))
        .collect::<HashMap<_, _>>();
    // Select the prefix before fan-out. Reused and freshly computed
    // notifications must consume exactly the same publication budget.
    let mut remaining = if publish_diagnostics {
        MAX_WORKSPACE_DIAGNOSTIC_PUBLICATIONS
    } else {
        0
    };
    let mut work = Vec::with_capacity(files.len());
    for file in files {
        scan_cancellation.checkpoint()?;
        let document = open_documents.get(file.physical_path.as_path()).copied();
        let uri = if publish_diagnostics && document.is_none() {
            FileUri::from_path(&file.physical_path)
                .ok()
                .map(FileUri::into_string)
        } else {
            None
        };
        let publish = uri.is_some() && remaining > 0;
        remaining -= usize::from(publish);
        work.push((file.id, document, uri, publish));
    }

    let pass = Validation {
        snapshot: &snapshot,
        ignored: ignored_diagnostic_codes,
        overrides: diagnostic_severity_overrides,
        context: engine::workspace_context_fingerprint(&snapshot),
        filters: diagnostics_filters_fingerprint(
            ignored_diagnostic_codes,
            diagnostic_severity_overrides,
        ),
        related_context: OnceLock::new(),
        cache: diagnostics_cache,
        cancellation: CancellationToken::new(),
    };
    // Resolve cheap summary hits before creating threads. A repeated pass
    // on an unchanged workspace has no pending parse jobs.
    let mut outcomes = Vec::with_capacity(work.len());
    let mut pending = Vec::new();
    for (index, &(file, document, _, publish)) in work.iter().enumerate() {
        scan_cancellation.checkpoint()?;
        let content = if document.is_some() {
            0
        } else {
            let source = snapshot.source_text(file).expect("indexed source");
            let content = content_fingerprint(source);
            if let Some(hit) = pass.cached(file, content, publish) {
                outcomes.push(OnceLock::from(hit));
                continue;
            }
            content
        };
        outcomes.push(OnceLock::new());
        pending.push((index, content));
    }
    // Each worker owns at most one file's raw diagnostics and line index.
    // Completion order never affects counts, publication order or the cap.
    let check = || {
        scan_cancellation.checkpoint()?;
        if host.live_revision() != base_revision || pass.cancellation.is_cancelled() {
            pass.cancellation.cancel();
            return Err(WorkspaceError::Cancelled);
        }
        Ok(())
    };
    crate::validation_workers::run(
        &pending,
        crate::MAX_WORKSPACE_VALIDATION_WORKERS,
        |&(index, content)| {
            check()?;
            let (file, document, _, publish) = &work[index];
            let result = pass.analyze(content, *file, *document, *publish)?;
            assert!(
                outcomes[index].set(result).is_ok(),
                "unique validation slot"
            );
            Ok::<_, WorkspaceError>(())
        },
    )?;
    check()?;
    let mut current_uris = Vec::new();
    let mut publications = Vec::new();
    let mut cache_updates = Vec::new();
    let mut reused_files = 0;
    for ((file, _, uri, publish), outcome) in work.into_iter().zip(outcomes) {
        match outcome
            .into_inner()
            .expect("every validation slot completed")
        {
            Outcome::Overlay(counts) => counts.add_to(&mut summary),
            Outcome::Closed { entry, reused } => {
                entry.counts.add_to(&mut summary);
                if let Some(uri) = uri {
                    if publish {
                        let (payload, hash) = entry
                            .payload
                            .as_ref()
                            .expect("published file has a payload");
                        publications.push(WorkspaceDiagnosticPublication {
                            uri: uri.clone(),
                            payload: Arc::clone(payload),
                            hash: *hash,
                        });
                    }
                    current_uris.push(uri);
                }
                if reused {
                    reused_files += 1;
                } else {
                    cache_updates.push((file, entry));
                }
            }
        }
    }
    Ok(WorkspaceValidationResult {
        summary,
        publications,
        current_uris,
        full_workspace: true,
        publish_diagnostics,
        cache_updates,
        reused_files,
    })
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
            &HashSet::new(),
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
            .find(|item| item["code"] == "AmbiguousDefinition")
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
