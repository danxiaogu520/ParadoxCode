//! Install cached shards and refresh the localisation previews visible to snapshots.

use super::{AnalysisHost, overlay_fact_files, paths_match, source_file_paths};
use crate::index_cache::{IndexCache, IndexCacheError};
use index::{
    FileState, LocalisationPreviewMap, PositionMap, SourceLoadContext, WorkspaceIndex,
    position_ranges_for_state, stabilize_symbol_dependent_files,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use text::TextRange;
use vfs::scan::source_priorities;
use vfs::{
    DocumentSource, LocalisationPreview, SourceFileId, SourceRootId, SourceRootKind,
    WorkspaceScanToken, localisation_previews_from_parsed,
};

impl AnalysisHost {
    /// Installs a validated persistent index cache for any configured source root.
    ///
    /// The cached root may already be configured (a dependency with an explicit index): its
    /// identity must then match the configured root and the cache replaces live scanning for it.
    /// An unknown cached root (the Vanilla installation) is inserted at the front of the root
    /// order. The cache's rule hash is intentionally not required to match; it remains observable
    /// in metadata so the caller can decide whether to refresh.
    pub fn install_index_cache(&mut self, cache: IndexCache) -> Result<(), IndexCacheError> {
        self.install_index_caches([cache])
    }

    /// Installs several validated persistent index caches and rebuilds the combined workspace
    /// index only once.
    ///
    /// Cache validation and source-file collision checks happen before mutating the host. The
    /// input order is retained for root validation and the final source-priority calculation, so
    /// batching does not change the configured overlay semantics.
    pub fn install_index_caches(
        &mut self,
        caches: impl IntoIterator<Item = IndexCache>,
    ) -> Result<(), IndexCacheError> {
        let caches = caches.into_iter().collect::<Vec<_>>();
        if caches.is_empty() {
            return Ok(());
        }

        let mut roots = self.roots.to_vec();
        let mut files = BTreeMap::new();
        let mut shards = Vec::new();
        let mut cached_positions = PositionMap::new();
        let mut cached_previews = LocalisationPreviewMap::new();
        let mut cached_root_ids = BTreeSet::new();
        let mut replacements = self.cached_replacements.clone();
        let mut lazy_reference_sources =
            Vec::<(SourceRootId, Arc<crate::index_cache::ReferenceIndexStore>)>::new();

        for cache in caches {
            if cache.metadata().lsp_version != crate::LSP_VERSION {
                return Err(IndexCacheError::LspVersionMismatch {
                    cached: cache.metadata().lsp_version.clone(),
                    active: crate::LSP_VERSION.to_owned(),
                });
            }
            if cache.metadata().game_id != self.rules.game_id()
                || cache.metadata().game_id != self.profile.game_id
            {
                return Err(IndexCacheError::GameMismatch {
                    expected: self.profile.game_id.clone(),
                    actual: cache.metadata().game_id.clone(),
                });
            }
            if let Some(path) = cache.reference_source() {
                // Keyed by root so a reinstalled cache replaces its own lazy
                // store instead of accumulating one per install.
                lazy_reference_sources.push((
                    cache.root_id(),
                    Arc::new(crate::index_cache::ReferenceIndexStore::new(path)),
                ));
            }
            replacements.insert(cache.root_id(), cache.replacement_paths.clone());
            let (_, cached_root, cache_files, cached_index, cache_positions, mut cache_previews) =
                cache.into_parts();
            match roots.iter().find(|root| root.id == cached_root.id) {
                Some(configured) => {
                    if configured.kind != cached_root.kind {
                        return Err(IndexCacheError::InvalidData(format!(
                            "cached root kind {:?} does not match configured root {} for id {}",
                            cached_root.kind,
                            configured.path.display(),
                            cached_root.id.get()
                        )));
                    }
                    if !paths_match(&configured.path, &cached_root.path) {
                        return Err(IndexCacheError::InvalidData(format!(
                            "cached root path {} does not match configured root {}",
                            cached_root.path.display(),
                            configured.path.display()
                        )));
                    }
                    // The configured root keeps its caller-assigned order; only its index data
                    // is replaced.
                }
                None => {
                    for root in roots.iter() {
                        if root.kind == cached_root.kind
                            && cached_root.kind != SourceRootKind::Dependency
                        {
                            return Err(IndexCacheError::InvalidData(format!(
                                "a {:?} source root is already configured",
                                cached_root.kind
                            )));
                        }
                        let cached = dunce::simplified(&cached_root.path);
                        let configured = dunce::simplified(&root.path);
                        if cached.starts_with(configured) || configured.starts_with(cached) {
                            return Err(IndexCacheError::RootConflict {
                                root: cached_root.path.clone(),
                                configured: root.path.clone(),
                            });
                        }
                    }
                    if cached_root.kind == SourceRootKind::Vanilla {
                        roots.insert(0, cached_root.clone());
                    } else {
                        let insert_at = roots
                            .iter()
                            .position(|root| root.order > cached_root.order)
                            .unwrap_or(roots.len());
                        roots.insert(insert_at, cached_root.clone());
                    }
                }
            }
            if !cached_root_ids.insert(cached_root.id) {
                return Err(IndexCacheError::InvalidData(format!(
                    "duplicate cached source root id {}",
                    cached_root.id.get()
                )));
            }

            if let Some(file) = cache_files
                .values()
                .find(|file| !self.profile.allows_scan_file(file.logical_path.as_str()))
            {
                return Err(IndexCacheError::InvalidData(format!(
                    "cache file {} is outside the active profile scan whitelist",
                    file.logical_path.as_str()
                )));
            }
            let language = crate::snapshot::localisation_preview_target_language(
                &self.preferred_localisation_languages,
            );
            // A small set of translated names is part of the command vocabulary even
            // when the preview language differs from the document being edited.
            let command_values =
                crate::index_cache::command_name_ranges(&cached_index.shards, &self.rules)
                    .into_iter()
                    .filter_map(|key| {
                        let value = cache_previews.get(key)?;
                        (!vfs::preview_language_is_target(value.language.as_deref(), language))
                            .then(|| (key, value.clone()))
                    })
                    .collect::<Vec<_>>();
            cache_previews.retain_language(language);
            cache_previews.extend(command_values);
            for (id, file) in cache_files {
                let current_path = file.physical_path.clone();
                if let Some(previous) = files.insert(id, file) {
                    return Err(IndexCacheError::InvalidData(format!(
                        "file id collision between {} and {}",
                        previous.physical_path.display(),
                        current_path.display()
                    )));
                }
            }
            shards.extend(cached_index.shards.into_values());
            cached_positions.merge(cache_positions);
            cached_previews.merge(cache_previews);
        }

        // Reinstalling a persistent layer replaces all its files, including deleted ones.
        // Only previously installed caches qualify, so collisions with live sources still fail.
        let replacing = cached_root_ids
            .intersection(&self.installed_caches)
            .copied()
            .collect::<BTreeSet<_>>();
        let keep = |id: SourceFileId| {
            self.source_files
                .get(&id)
                .is_none_or(|file| !replacing.contains(&file.root_id))
        };
        for (id, file) in self.source_files.iter() {
            if replacing.contains(&file.root_id) {
                continue;
            }
            if let Some(cached) = files.insert(*id, file.clone()) {
                return Err(IndexCacheError::InvalidData(format!(
                    "file id collision between {} and {}",
                    cached.physical_path.display(),
                    file.physical_path.display()
                )));
            }
        }
        shards.extend(
            self.index
                .shards
                .values()
                .filter(|shard| keep(shard.file_id))
                .cloned(),
        );
        // One combined build sets the case policy and derives the lookup maps together, so the
        // merged cache + workspace shards are not rebuilt twice.
        let overrides = self.directory_overrides_with_caches(&roots, &files, &replacements);
        let priorities = source_priorities(&roots, &files);
        let mut index = WorkspaceIndex::from_shards_in_layers_resolved(
            shards,
            overrides,
            &priorities,
            &WorkspaceScanToken::new(),
        )
        .expect("an uncancelled index build cannot fail");
        // Source-file IDs were checked for collisions above, so the cached and existing position
        // keys are disjoint. Merge the existing snapshot positions in one pass: calling
        // `replace_position_ranges` once per Project file would repeatedly rebuild the
        // complete (often-million-entry) position map and turn cache installation quadratic.
        let cached_position_count = cached_positions.len();
        let mut existing_positions = self.index.position_ranges().clone();
        if !replacing.is_empty() {
            existing_positions.retain_files(keep);
        }
        let existing_position_count = existing_positions.len();
        let mut position_ranges = cached_positions;
        position_ranges.merge(existing_positions);
        debug_assert_eq!(
            position_ranges.len(),
            cached_position_count.saturating_add(existing_position_count),
            "source-file collision validation should make position keys disjoint"
        );
        index.replace_all_position_ranges(position_ranges);

        // A project can be scanned before the base game arrives. A newly
        // visible literal scope key can expose a save (and then a reference
        // in another file). Replay from retained project text before
        // publishing the combined index. Installed caches have no file states
        // and their source trees need not be available.
        let paths = source_file_paths(&files);
        let mut states = self.file_states.clone();
        if !self.ir.files.is_empty() && states.values().any(|s| s.symbol_facts_dependency) {
            let overlays = self
                .documents
                .values()
                .filter(|d| d.source == DocumentSource::Overlay)
                .filter(|d| !index.directory_overrides().hides_path(&roots, d.path()))
                .filter_map(|d| d.hir.clone())
                .collect::<Vec<_>>();
            let context = SourceLoadContext {
                limits: self.scan_limits,
                previous_files: &self.source_files,
                previous_states: &self.file_states,
                rules: &self.rules,
                profile: &self.profile,
                ir: Some(&self.ir),
                parse_cache: self.parse_cache.as_ref(),
                cancellation: &WorkspaceScanToken::new(),
                progress: None,
            };
            let excluded = overlay_fact_files(&self.documents, &paths, &self.roots, &index);
            stabilize_symbol_dependent_files(
                &files,
                Arc::make_mut(&mut states),
                &mut index,
                &self.ir,
                &overlays,
                &excluded,
                &priorities,
                &context,
                None,
            )
            .map_err(|err| {
                IndexCacheError::InvalidData(format!(
                    "project facts after cache installation: {err}"
                ))
            })?;
            for (id, state) in states.iter() {
                if self
                    .file_states
                    .get(id)
                    .is_none_or(|old| !Arc::ptr_eq(old, state))
                {
                    index.replace_position_ranges(*id, position_ranges_for_state(state));
                }
            }
        }

        // Cache installation owns the preview identity of its files: drop any
        // scanned entries for them so the serving map never mixes the two
        // renderings per range, then rebuild the serving set.
        let installed_files = cached_previews
            .iter()
            .map(|((file_id, _), _)| file_id)
            .collect::<rustc_hash::FxHashSet<SourceFileId>>();
        let installed = {
            let mut installed = (*self.installed_localisation_previews).clone();
            if !replacing.is_empty() {
                installed.retain_files(keep);
            }
            installed.merge(cached_previews);
            Arc::new(installed)
        };
        {
            let scanned = Arc::make_mut(&mut self.scanned_localisation_previews);
            scanned.retain_files(|file_id| !installed_files.contains(&file_id));
        }
        self.roots = Arc::from(roots);
        self.source_files = Arc::new(files);
        self.source_file_paths = Arc::new(paths);
        self.file_states = states;
        self.index = Arc::new(index);
        self.installed_localisation_previews = installed;
        self.rebuild_serving_localisation_previews();
        self.cached_replacements = replacements;
        Arc::make_mut(&mut self.installed_caches).extend(cached_root_ids);
        if !lazy_reference_sources.is_empty() || !replacing.is_empty() {
            let mut sources = (*self.reference_sources).clone();
            sources.retain(|id, _| !replacing.contains(id));
            for (root_id, store) in lazy_reference_sources {
                sources.insert(root_id, store);
            }
            self.reference_sources = Arc::new(sources);
        }
        self.advance_revision();
        self.installed_index_revision = self.revision;
        self.relower_documents_with_overlay_facts();
        Ok(())
    }

    /// Assembles the target language's previews from the scanned file states.
    pub(super) fn collect_scanned_localisation_previews(
        file_states: &BTreeMap<SourceFileId, Arc<FileState>>,
        preferred: &[String],
    ) -> LocalisationPreviewMap {
        let mut previews = LocalisationPreviewMap::new();
        for (file_id, state) in file_states {
            previews.replace_file_shared(
                *file_id,
                Self::scanned_entries_handle_for_state(state, preferred),
            );
        }
        previews
    }

    /// One file's preview entries under the target-language retention policy,
    /// shared with the state's own vector when possible: cached previews when
    /// the state carries them, otherwise a fresh extraction from the retained
    /// frontend; `None` when filtered out.
    pub(super) fn scanned_entries_handle_for_state(
        state: &FileState,
        preferred: &[String],
    ) -> Option<Arc<Vec<(TextRange, LocalisationPreview)>>> {
        let target = crate::snapshot::localisation_preview_target_language(preferred);
        let mut entries = match (state.cached_localisation_previews.as_ref(), state.parsed()) {
            (Some(cached), _) => Arc::clone(cached),
            (None, Some(index::ParsedSource::Text(parsed))) => {
                Arc::new(localisation_previews_from_parsed(parsed))
            }
            (None, None) => return None,
        };
        LocalisationPreviewMap::retain_file_language(&mut entries, target);
        (!entries.is_empty()).then_some(entries)
    }

    /// Rebuilds the serving preview map from the installed and scanned sets,
    /// excluding files whose current text lives in an open overlay document.
    /// Installed entries win on duplicate ranges (cache install owns those
    /// files' identity once it has replaced their scanned states).
    pub(super) fn rebuild_serving_localisation_previews(&mut self) {
        let mut merged = (*self.scanned_localisation_previews).clone();
        let overlay_files = self
            .overlay_source_file_ids()
            .collect::<rustc_hash::FxHashSet<_>>();
        merged.retain_files(|file_id| !overlay_files.contains(&file_id));
        merged.merge((*self.installed_localisation_previews).clone());
        self.localisation_previews = Arc::new(merged);
    }

    /// Refreshes one file's serving entries after its overlay state changed.
    /// An open overlay must not serve scan-derived text; a closed one restores
    /// the scanned entries (other documents for the same path still suppress).
    pub(super) fn refresh_serving_previews_for_file(&mut self, file_id: SourceFileId) {
        let still_overlaid = self.documents.values().any(|document| {
            document.source == DocumentSource::Overlay
                && document
                    .path
                    .as_ref()
                    .and_then(|path| self.source_file_paths.get(path))
                    .is_some_and(|overlay_file| *overlay_file == file_id)
        });
        let serving = Arc::make_mut(&mut self.localisation_previews);
        if still_overlaid {
            serving.remove_file(file_id);
        } else {
            let handle = self
                .scanned_localisation_previews
                .file_entries_handle(file_id);
            serving.replace_file_shared(file_id, handle);
        }
    }

    /// Returns the source files whose live text currently lives in an open
    /// overlay document.
    pub(super) fn overlay_source_file_ids(&self) -> impl Iterator<Item = SourceFileId> + '_ {
        self.documents
            .values()
            .filter(|document| document.source == DocumentSource::Overlay)
            .filter_map(|document| document.path.as_ref())
            .filter_map(|path| self.source_file_paths.get(path).copied())
    }
}
