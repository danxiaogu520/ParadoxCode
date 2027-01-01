//! Apply watched file changes while preserving open document overlays.

use super::{AnalysisHost, overlay_fact_files};
use crate::texture::TextureCatalog;
use index::{
    FileIndexShard, SourceLoadContext, WorkspaceIndex, affected_fact_readers, empty_file_state,
    position_ranges_for_state, stabilize_symbol_dependent_files,
};
use rules::ParserKind;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use text::{AbsPath, LogicalPath};
use vfs::scan::{
    read_source_file_cancellable, record_scan_issue, source_priorities, stable_file_id,
};
use vfs::{
    DiskFileChange, DiskFileChangeKind, DocumentSource, SourceFile, SourceFileId, SourceRootKind,
    WorkspaceError, WorkspaceScanIssueKind, WorkspaceScanReport, WorkspaceScanToken,
};

impl AnalysisHost {
    /// Applies a batch of Project/Dependency disk events with one atomic snapshot commit.
    ///
    /// Only changed file states and their index shards are rebuilt. Open overlays remain intact,
    /// and a persistent Vanilla root is never read or watched through this path.
    pub fn apply_disk_file_changes(
        &mut self,
        changes: &[DiskFileChange],
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        self.apply_disk_file_changes_cancellable(changes, &WorkspaceScanToken::new())
    }

    /// Reject unrelated watcher traffic before it can block snapshot requests.
    pub fn watches_disk_change(&self, path: &AbsPath) -> bool {
        if self.is_descriptor(Some(path))
            || self.source_file_paths.contains_key(path)
            || path
                .extension()
                .is_some_and(|ext| TextureCatalog::is_catalog_extension(&ext.to_string_lossy()))
        {
            return true;
        }
        self.roots
            .iter()
            .filter(|root| {
                matches!(
                    root.kind,
                    SourceRootKind::Project | SourceRootKind::Dependency
                )
            })
            .filter_map(|root| path.strip_prefix(&root.path).ok())
            .any(|relative| {
                let relative = relative.to_string_lossy().replace('\\', "/");
                self.profile.allows_scan_file(&relative)
                    && !self.scan_filters.ignores_file(&relative)
            })
    }

    /// Applies targeted disk events while cooperatively observing `cancellation`.
    pub fn apply_disk_file_changes_cancellable(
        &mut self,
        changes: &[DiskFileChange],
        cancellation: &WorkspaceScanToken,
    ) -> Result<WorkspaceScanReport, WorkspaceError> {
        cancellation.checkpoint()?;
        if changes.iter().any(|change| {
            self.is_descriptor(Some(&change.path))
                || self
                    .index
                    .directory_overrides()
                    .hides_path(&self.roots, Some(&change.path))
        }) {
            // The entire lower layer can become visible again. Preserve the
            // scan's atomic commit and cancellation semantics.
            return self.refresh_source_roots_cancellable(cancellation);
        }
        if changes.iter().any(|change| {
            change.path.extension().is_some_and(|extension| {
                TextureCatalog::is_catalog_extension(&extension.to_string_lossy())
            })
        }) {
            self.invalidate_texture_catalog();
        }
        let limits = self.scan_limits;
        // Watchers often report an unchanged save several times. Keep the
        // published tables borrowed until an event actually changes them.
        let mut files = Arc::clone(&self.source_files);
        let mut paths = Arc::clone(&self.source_file_paths);
        let mut file_states = Cow::Borrowed(self.file_states.as_ref());
        let mut index = Cow::Borrowed(self.index.as_ref());
        let context = SourceLoadContext {
            limits,
            previous_files: &self.source_files,
            previous_states: &self.file_states,
            rules: &self.rules,
            profile: &self.profile,
            ir: Some(&self.ir),
            parse_cache: self.parse_cache.as_ref(),
            cancellation,
            progress: None,
        };
        let mut priorities = None;
        let mut report = WorkspaceScanReport::default();
        let mut preview_files: Vec<SourceFileId> = Vec::new();
        let mut changed_semantic_files = BTreeSet::new();

        for change in changes {
            cancellation.checkpoint()?;
            let Some(root) = self
                .roots
                .iter()
                .filter(|root| {
                    matches!(
                        root.kind,
                        SourceRootKind::Project | SourceRootKind::Dependency
                    )
                })
                .filter(|root| change.path.starts_with(&root.path))
                .max_by_key(|root| root.path.as_os_str().len())
            else {
                continue;
            };
            let relative = change
                .path
                .strip_prefix(&root.path)
                .map_err(|_| {
                    WorkspaceError::InvalidLogicalPath(change.path.as_path().to_path_buf())
                })?
                .to_string_lossy()
                .replace('\\', "/");
            let logical = LogicalPath::parse(&relative).map_err(|_| {
                WorkspaceError::InvalidLogicalPath(change.path.as_path().to_path_buf())
            })?;
            if !self.profile.allows_scan_file(logical.as_str()) {
                continue;
            }
            let ignored = self.scan_filters.ignores_file(logical.as_str());
            if ignored && change.kind != DiskFileChangeKind::Deleted {
                continue;
            }
            let id = SourceFileId::new(stable_file_id(root.id, &logical));
            report.discovered_files = report.discovered_files.saturating_add(1);

            let missing = match fs::symlink_metadata(&change.path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    record_scan_issue(
                        &mut report,
                        limits,
                        WorkspaceScanIssueKind::SymlinkSkipped,
                        change.path.as_path().to_path_buf(),
                        "symbolic links are not followed during targeted disk updates".to_owned(),
                    );
                    continue;
                }
                Ok(metadata) => !metadata.is_file(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => {
                    record_scan_issue(
                        &mut report,
                        limits,
                        WorkspaceScanIssueKind::MetadataUnreadable,
                        change.path.as_path().to_path_buf(),
                        error.to_string(),
                    );
                    continue;
                }
            };
            let category = if change.kind == DiskFileChangeKind::Deleted || missing {
                None
            } else {
                self.active_category(&logical)
            };
            let Some((category_id, category_parser, category_resolution)) = category else {
                if files.contains_key(&id) {
                    Arc::make_mut(&mut files).remove(&id);
                    Arc::make_mut(&mut paths).remove(&change.path);
                    file_states.to_mut().remove(&id);
                    let priorities =
                        priorities.get_or_insert_with(|| source_priorities(&self.roots, &files));
                    priorities.remove(&id);
                    index.to_mut().remove_shard_resolved(id, priorities);
                    changed_semantic_files.insert(id);
                    preview_files.push(id);
                }
                continue;
            };
            let source_file = SourceFile {
                id,
                root_id: root.id,
                physical_path: change.path.clone(),
                logical_path: logical,
                category_id: Some(category_id),
                resolution: category_resolution,
            };
            if let Some(existing) = files.get(&id)
                && existing.physical_path != source_file.physical_path
            {
                return Err(WorkspaceError::FileIdCollision {
                    first: existing.physical_path.clone(),
                    second: source_file.physical_path,
                });
            }
            let text = if matches!(&category_parser, ParserKind::Asset) {
                None
            } else {
                let Some(text) = read_source_file_cancellable(
                    &change.path,
                    limits,
                    &mut report,
                    cancellation,
                    self.profile.source_encoding,
                )?
                else {
                    continue;
                };
                Some(text)
            };
            let same_metadata = files.get(&id) == Some(&source_file);
            if same_metadata
                && file_states
                    .get(&id)
                    .is_some_and(|state| text.as_deref().is_none_or(|text| state.source() == text))
            {
                continue;
            }
            let file_revision = file_states
                .get(&id)
                .map_or(0, |state| state.revision().saturating_add(1));
            let has_text = text.is_some();
            let state = match text {
                Some(text) => context.closed_base(&source_file, text.into(), file_revision),
                None => Arc::new(empty_file_state(&source_file, file_revision)),
            };
            if !same_metadata {
                Arc::make_mut(&mut files).insert(id, source_file);
                Arc::make_mut(&mut paths).insert(change.path.clone(), id);
            }
            file_states.to_mut().insert(id, Arc::clone(&state));
            if has_text {
                changed_semantic_files.insert(id);
            }
            preview_files.push(id);
            let priorities =
                priorities.get_or_insert_with(|| source_priorities(&self.roots, &files));
            if !same_metadata {
                priorities.insert(id, vfs::root_priority(root));
            }
            index
                .to_mut()
                .replace_shard_resolved(state.shard_handle(), priorities);
            report.indexed_files = report.indexed_files.saturating_add(1);
        }

        cancellation.checkpoint()?;
        let previous_paths = Arc::clone(&self.source_file_paths);
        let refreshed = |path: &AbsPath| changes.iter().any(|change| &change.path == path);
        if let Some(priorities) = priorities {
            let mut file_states = file_states.into_owned();
            let mut index = index.into_owned();
            if preview_files
                .iter()
                .any(|id| files.contains_key(id) != self.source_files.contains_key(id))
            {
                let overrides = self.directory_overrides(&self.roots, &files);
                changed_semantic_files.extend(index.rebind_sources(
                    overrides,
                    &priorities,
                    cancellation,
                )?);
            }
            if !changed_semantic_files.is_empty() && !self.ir.files.is_empty() {
                // Each changed bucket was resolved above. A visibility change
                // also re-resolves the complete index in rebind_sources.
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
                let affected = affected_fact_readers(
                    &file_states,
                    &self.index,
                    &index,
                    &changed_semantic_files,
                );
                // Changed files were already built without workspace facts.
                // Only untouched transitive readers need their bases restored.
                let readers = affected.iter().filter_map(|id| {
                    let state = file_states.get(id)?;
                    if !state.symbol_facts_dependency
                        || self
                            .file_states
                            .get(id)
                            .is_none_or(|old| !Arc::ptr_eq(old, state))
                    {
                        return None;
                    }
                    Some((files.get(id)?, state.as_ref(), state.revision()))
                });
                let bases = context.reset_reader_bases(readers)?;
                index.replace_replayed_shards_cancellable(
                    bases.iter().map(|state| state.shard_handle()),
                    &priorities,
                    cancellation,
                )?;
                for state in bases {
                    file_states.insert(state.shard().file_id, state);
                }
                let overlay_file_ids =
                    overlay_fact_files(&self.documents, &paths, &self.roots, &index);
                stabilize_symbol_dependent_files(
                    &files,
                    &mut file_states,
                    &mut index,
                    &self.ir,
                    &overlays,
                    &overlay_file_ids,
                    &priorities,
                    &context,
                    Some(&affected),
                )?;
            }
            for (id, state) in &file_states {
                if self
                    .file_states
                    .get(id)
                    .is_none_or(|old| !Arc::ptr_eq(old, state))
                {
                    // Stabilization can change generated facts in additional files.
                    changed_semantic_files.insert(*id);
                    if self.stores_position_ranges(files.get(id)) {
                        index.replace_position_ranges(*id, position_ranges_for_state(state));
                    }
                }
            }
            self.retain_position_ranges(&mut index, &files);
            let affected = self.watched_overlay_readers(&index, &changed_semantic_files);
            // Path changes can mask a lower provider without touching its text.
            // Replaying any overlay may also introduce new registrations.
            let templates_unchanged = Arc::ptr_eq(&files, &self.source_files)
                && affected.is_empty()
                && self
                    .documents
                    .values()
                    .all(|doc| doc.fact_coverage.is_known())
                && changed_semantic_files.iter().all(|&id| {
                    [self.index.shard(id), index.shard(id)]
                        .into_iter()
                        .flatten()
                        .all(|shard| !self.shard_declares_templates(shard))
                });
            cancellation.checkpoint()?;
            self.source_files = files;
            self.source_file_paths = paths;
            self.file_states = Arc::new(file_states);
            {
                let scanned = Arc::make_mut(&mut self.scanned_localisation_previews);
                for id in &preview_files {
                    let entries = self.file_states.get(id).and_then(|state| {
                        Self::scanned_entries_handle_for_state(
                            state,
                            &self.preferred_localisation_languages,
                        )
                    });
                    scanned.replace_file_shared(*id, entries);
                }
            }
            for id in &preview_files {
                self.refresh_serving_previews_for_file(*id);
            }
            self.index = Arc::new(index);
            let dropped = self.discard_stale_disk_documents(&previous_paths, refreshed);
            // The returned batch report covers only the changed paths. Keep the
            // last full scan (including exclusions and all live root IDs) in the snapshot.
            self.next_revision();
            self.query_cache
                .advance_index(self.revision, dropped || !templates_unchanged);
            self.relower_affected_overlays(affected);
        } else if self.discard_stale_disk_documents(&previous_paths, refreshed) {
            self.advance_document_revision(false);
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(report)
    }

    pub(super) fn shard_declares_templates(&self, shard: &FileIndexShard) -> bool {
        // Even a registration with no usable body can win a first-definition
        // lookup. Check the catalog and the active IR as well as summaries.
        !shard.dynamic_definitions.is_empty()
            || shard
                .definitions
                .chunk_by(|a, b| a.kind == b.kind)
                .any(|group| {
                    let kind = &group[0].kind;
                    self.is_template_kind(kind)
                })
    }

    pub(super) fn is_template_kind(&self, kind: &str) -> bool {
        self.rules.dynamic_definition_context(kind).is_some()
            || self
                .ir
                .type_by_name(kind)
                .is_some_and(|ty| hir::template::template_body(&self.ir, ty).is_some())
    }

    /// A disk update can both add and remove symbols. Include masked overlays
    /// that changed visibility, even when their own source text is untouched.
    fn watched_overlay_readers(
        &self,
        next: &WorkspaceIndex,
        changed: &BTreeSet<SourceFileId>,
    ) -> BTreeSet<vfs::DocumentId> {
        let old_listing = self.index.directory_overrides();
        let new_listing = next.directory_overrides();
        let overlays = self
            .documents
            .values()
            .filter(|doc| doc.source == DocumentSource::Overlay)
            .filter(|doc| {
                old_listing.hides_path(&self.roots, doc.path())
                    != new_listing.hides_path(&self.roots, doc.path())
            })
            .filter_map(|doc| doc.hir())
            .collect::<Vec<_>>();
        let shards = changed
            .iter()
            .flat_map(|id| [self.index.shard(*id), next.shard(*id)])
            .flatten();
        index::affected_overlay_readers_with_shards(&self.documents, &overlays, shards)
    }

    pub(super) fn retain_position_ranges(
        &self,
        index: &mut WorkspaceIndex,
        source_files: &BTreeMap<SourceFileId, SourceFile>,
    ) {
        index
            .position_ranges
            .retain_files(|file_id| self.stores_position_ranges(source_files.get(&file_id)));
    }

    pub(super) fn stores_position_ranges(&self, file: Option<&SourceFile>) -> bool {
        // Project files always have resident state text, and the LSP range
        // conversions prefer the text branch (see `location_range_to_lsp`),
        // so their position-table entries are never consulted — dropping them
        // saves ~24 bytes per indexed symbol (~44 MiB on a ~8k-file mod).
        // Vanilla/Dependency roots keep theirs: cache builds read the table to
        // write `navigation_positions`, and installed files have no text to
        // derive positions from. Unknown roots are kept conservatively.
        file.is_none_or(|file| {
            self.roots
                .iter()
                .find(|root| root.id == file.root_id)
                .is_none_or(|root| root.kind != SourceRootKind::Project)
        })
    }

    /// Returns a mutable workspace index for targeted shard replacement.
    pub fn replace_index_shard(&mut self, shard: FileIndexShard) {
        let file_id = shard.file_id;
        let priorities = source_priorities(&self.roots, &self.source_files);
        let shard = Arc::new(shard);
        Arc::make_mut(&mut self.index).replace_shard_resolved(Arc::clone(&shard), &priorities);
        Arc::make_mut(&mut self.index).remove_position_ranges(file_id);
        if let Some(previous) = self.file_states.get(&file_id) {
            let mut replacement = previous.as_ref().clone();
            replacement.shard = Arc::clone(&shard);
            Arc::make_mut(&mut self.index)
                .replace_position_ranges(file_id, position_ranges_for_state(&replacement));
            Arc::make_mut(&mut self.file_states).insert(file_id, Arc::new(replacement));
        }
        self.advance_revision();
    }
}
