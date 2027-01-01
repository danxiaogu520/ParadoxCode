//! Rescan configured source roots and publish the rebuilt index.

use super::{AnalysisHost, overlay_fact_files, source_file_paths};
use index::{
    FileState, SourceLoadContext, SourceReadJob, WorkspaceIndex, empty_file_state,
    load_source_files_if_changed, position_ranges_for_state, stabilize_symbol_dependent_files,
};
use rules::ParserKind;
use std::collections::BTreeMap;
use std::sync::Arc;
use vfs::scan::{collect_whitelisted_files, source_priorities, stable_file_id};
use vfs::{
    DocumentSource, SourceFile, SourceFileId, WorkspaceError, WorkspaceScanLimits,
    WorkspaceScanReport, WorkspaceScanToken,
};

impl AnalysisHost {
    /// Scans all configured roots in stable order and atomically refreshes source files and shards.
    pub fn refresh_source_roots(&mut self) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits(self.scan_limits)
    }

    /// Scans configured roots while cooperatively observing `cancellation`.
    pub fn refresh_source_roots_cancellable(
        &mut self,
        cancellation: &WorkspaceScanToken,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits_and_cancellation(self.scan_limits, cancellation, None)
    }

    /// Scans configured roots while cooperatively observing `cancellation`, invoking `progress`
    /// with `(completed, total)` source files so long-running background work can be surfaced.
    pub fn refresh_source_roots_cancellable_with_progress(
        &mut self,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits_and_cancellation(
            self.scan_limits,
            cancellation,
            progress,
        )
    }

    /// Scans all configured roots with explicit resource limits.
    pub fn refresh_source_roots_with_limits(
        &mut self,
        limits: WorkspaceScanLimits,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_source_roots_with_limits_and_cancellation(
            limits,
            &WorkspaceScanToken::new(),
            None,
        )
    }

    /// Scans configured roots with explicit resource limits and cooperative cancellation.
    pub fn refresh_source_roots_with_limits_and_cancellation(
        &mut self,
        limits: WorkspaceScanLimits,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.refresh_selected_roots(limits, cancellation, progress, &[])
    }

    /// Force fresh parsing for the selected live layers. Other live sources retain
    /// their normal fingerprint reuse, and installed caches stay mounted.
    pub fn refresh_selected_roots(
        &mut self,
        limits: WorkspaceScanLimits,
        cancellation: &WorkspaceScanToken,
        progress: Option<&(dyn Fn(usize, usize) + Sync)>,
        rebuild: &[vfs::SourceRootKind],
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        cancellation.checkpoint()?;
        let mut files: BTreeMap<SourceFileId, SourceFile> = BTreeMap::new();
        let mut file_states: BTreeMap<SourceFileId, Arc<FileState>> = BTreeMap::new();
        let mut source_jobs = Vec::new();
        let mut report = WorkspaceScanReport::default();
        for root in self.roots.iter() {
            cancellation.checkpoint()?;
            if self.installed_caches.contains(&root.id) {
                continue;
            }
            report.scanned_roots.push(root.id);
            let mut paths = Vec::new();
            collect_whitelisted_files(
                &root.path,
                self.profile.as_ref(),
                self.scan_filters.as_ref(),
                limits,
                &mut report,
                &mut paths,
                cancellation,
            )?;
            paths.sort_by(|left, right| left.0.cmp(&right.0));
            for (logical, physical) in paths {
                cancellation.checkpoint()?;
                let id = SourceFileId::new(stable_file_id(root.id, &logical));
                let Some((category_id, category_parser, category_resolution)) =
                    self.active_category(&logical)
                else {
                    vfs::scan::record_scan_exclusion(
                        &mut report,
                        limits,
                        vfs::WorkspaceScanIssueKind::Unclassified,
                        physical.as_path().to_path_buf(),
                        "no active rule category classifies this file".to_owned(),
                    );
                    continue;
                };
                let source_file = SourceFile {
                    id,
                    root_id: root.id,
                    physical_path: physical.clone(),
                    logical_path: logical,
                    category_id: Some(category_id),
                    resolution: category_resolution,
                };
                // Opaque resources participate in path/overlay resolution, but have no
                // text parser or semantic state. In particular, do not read binary assets as
                // UTF-8 just to manufacture an empty shard for them.
                if matches!(&category_parser, ParserKind::Asset) {
                    let file_for_state = source_file.clone();
                    if let Some(existing) = files.insert(id, source_file) {
                        return Err(WorkspaceError::FileIdCollision {
                            first: existing.physical_path,
                            second: physical,
                        });
                    }
                    let file_revision = self
                        .file_states
                        .get(&id)
                        .map_or(0, |state| state.revision().saturating_add(1));
                    let state = match self.file_states.get(&id) {
                        Some(previous)
                            if self.source_files.get(&id) == Some(&file_for_state)
                                && previous.source().is_empty() =>
                        {
                            Arc::clone(previous)
                        }
                        _ => Arc::new(empty_file_state(&file_for_state, file_revision)),
                    };
                    file_states.insert(id, state);
                    report.indexed_files = report.indexed_files.saturating_add(1);
                    continue;
                }
                source_jobs.push(SourceReadJob {
                    file: source_file,
                    physical_path: physical,
                    // Closed files never retain scan frontends: shards and
                    // position ranges are extracted during the scan, and the
                    // diagnostics pass reparses/lowerers transiently per file.
                    // This keeps the peak resident set bounded by steady index
                    // structures instead of every file's CST+HIR at once.
                    retain_frontend: false,
                });
            }
        }
        let mut retained;
        let previous_states = if rebuild.is_empty() {
            self.file_states.as_ref()
        } else {
            retained = self.file_states.as_ref().clone();
            retained.retain(|id, _| {
                self.source_files.get(id).is_some_and(|file| {
                    !self
                        .roots
                        .iter()
                        .any(|root| root.id == file.root_id && rebuild.contains(&root.kind))
                })
            });
            &retained
        };
        let source_context = SourceLoadContext {
            limits,
            previous_files: self.source_files.as_ref(),
            previous_states,
            rules: self.rules.as_ref(),
            profile: self.profile.as_ref(),
            ir: Some(self.ir.as_ref()),
            parse_cache: self.parse_cache.as_ref().filter(|_| rebuild.is_empty()),
            cancellation,
            progress,
        };
        // A descriptor may change on disk without a separate watch event.
        // Check its effective prefixes after all source reads, before skipping
        // the path maps, symbol replay, positions and localisation previews.
        let same_layers = || {
            self.read_directory_overrides(&self.roots, &self.cached_replacements)
                .same_directories(self.index.directory_overrides())
        };
        let confirm: Option<&dyn Fn() -> bool> = (rebuild.is_empty()
            && self.resolved_scan_revision == Some(self.revision))
        .then_some(&same_layers);
        let unchanged = load_source_files_if_changed(
            source_jobs,
            &mut files,
            &mut file_states,
            &mut report,
            &source_context,
            confirm,
        )?;
        cancellation.checkpoint()?;
        let previous_paths = Arc::clone(&self.source_file_paths);
        if unchanged {
            let dropped = self.discard_stale_disk_documents(&previous_paths, |_| true);
            self.scan_report = Arc::new(report.clone());
            // Retain index-derived caches but preserve the refresh boundary
            // for outstanding requests and revision-tagged document results.
            self.advance_document_revision(false);
            if dropped {
                self.query_cache.advance_definitions(self.revision);
            }
            self.resolved_scan_revision = Some(self.revision);
            return Ok(report);
        }
        // File contents and metadata have different lifetimes. A changed
        // script usually leaves every path, root and category intact. Both
        // maps are ordered by file ID, including the live subset on the left.
        let same_listing = self
            .source_files
            .iter()
            .filter(|(_, file)| !self.installed_caches.contains(&file.root_id))
            .eq(files.iter());
        let (files, paths) = if same_listing {
            (
                Arc::clone(&self.source_files),
                Arc::clone(&self.source_file_paths),
            )
        } else {
            if !self.installed_caches.is_empty() {
                for (id, cached) in self
                    .source_files
                    .iter()
                    .filter(|(_, file)| self.installed_caches.contains(&file.root_id))
                {
                    if let Some(existing) = files.insert(*id, cached.clone()) {
                        return Err(WorkspaceError::FileIdCollision {
                            first: existing.physical_path,
                            second: cached.physical_path.clone(),
                        });
                    }
                }
            }
            let paths = source_file_paths(&files);
            (Arc::new(files), Arc::new(paths))
        };
        let priorities = source_priorities(&self.roots, &files);
        let live = file_states.values().map(|state| state.shard_handle());
        // Installing a cache resolves the combined index with the current
        // root priorities. Changing roots or rules clears installed_caches.
        // Rebind sources before replacing live shards. Mask changes update
        // the affected cached buckets without dropping their positions.
        let mut index = if !self.installed_caches.is_empty() {
            let mut candidate = self.index.as_ref().clone();
            let mut masks = self.read_directory_overrides(&self.roots, &self.cached_replacements);
            if !same_listing || !masks.same_directories(candidate.directory_overrides()) {
                masks.bind(&self.roots, &files);
                candidate.rebind_sources(masks, &priorities, cancellation)?;
            }
            if !same_listing || self.index.shards.len() != files.len() {
                for id in self.index.shards.keys() {
                    cancellation.checkpoint()?;
                    if !files.contains_key(id) {
                        candidate.remove_shard_resolved(*id, &priorities);
                    }
                }
            }
            candidate.replace_replayed_shards_cancellable(live, &priorities, cancellation)?;
            candidate
        } else {
            WorkspaceIndex::from_shards_in_layers_resolved(
                live,
                self.directory_overrides(&self.roots, &files),
                &priorities,
                cancellation,
            )?
        };
        if !self.ir.files.is_empty() {
            // First-pass HIR discovers ordinary definitions. Template payloads can introduce
            // further symbols; replay until the exact symbol facts stabilize so references
            // in other files see them before committing the new workspace.
            let overlays = self
                .documents
                .values()
                .filter(|document| document.source == DocumentSource::Overlay)
                .filter(|document| {
                    !index
                        .directory_overrides()
                        .hides_path(&self.roots, document.path())
                })
                .filter_map(|document| document.hir.clone())
                .collect::<Vec<_>>();
            let overlay_file_ids = overlay_fact_files(&self.documents, &paths, &self.roots, &index);
            stabilize_symbol_dependent_files(
                &files,
                &mut file_states,
                &mut index,
                &self.ir,
                &overlays,
                &overlay_file_ids,
                &priorities,
                &source_context,
                None,
            )?;
        }
        // The candidate now contains the final shards and resolved symbol facts;
        // it can serve queries without rebuilding the same lookup maps again.
        let mut position_ranges = self.index.position_ranges().clone();
        position_ranges.retain_files(|file_id| {
            files.contains_key(&file_id) && !file_states.contains_key(&file_id)
        });
        for (file_id, state) in &file_states {
            if self.stores_position_ranges(files.get(file_id)) {
                position_ranges.replace_file(*file_id, position_ranges_for_state(state));
            }
        }
        index.replace_all_position_ranges(position_ranges);
        cancellation.checkpoint()?;
        self.source_files = files;
        self.source_file_paths = paths;
        self.retain_position_ranges(&mut index, &self.source_files);
        self.file_states = Arc::new(file_states);
        self.discard_stale_disk_documents(&previous_paths, |_| true);
        self.scanned_localisation_previews = Arc::new(Self::collect_scanned_localisation_previews(
            &self.file_states,
            &self.preferred_localisation_languages,
        ));
        self.rebuild_serving_localisation_previews();
        self.index = Arc::new(index);
        self.scan_report = Arc::new(report.clone());
        self.advance_revision();
        let before = Arc::clone(&self.documents);
        self.relower_documents_with_overlay_facts();
        // A newly lowered overlay can itself change the next scan's symbol
        // inputs. In that case require a full pass with the new facts.
        self.resolved_scan_revision = (before == self.documents).then_some(self.revision);
        Ok(report)
    }
}
