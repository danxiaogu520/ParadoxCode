//! Ordered source-layer visibility. Descriptor names come from the game profile.
use super::*;
use vfs::DirectoryOverrides;

pub(crate) fn read_replacement_paths(
    root: &SourceRoot,
    profile: &GameProfile,
    limits: WorkspaceScanLimits,
) -> Vec<String> {
    let mut overrides = DirectoryOverrides::default();
    if let Some(config) = &profile.mod_descriptor
        && root.kind != SourceRootKind::Vanilla
        && Path::new(&config.file).file_name() == Some(std::ffi::OsStr::new(&config.file))
    {
        let path = AbsPath::normalize(&root.path.join(&config.file));
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
            && let Some(text) = read_source_file(
                &path,
                limits,
                &mut WorkspaceScanReport::default(),
                profile.source_encoding,
            )
        {
            overrides.add_descriptor(root, &text, &config.replacement_key);
        }
    }
    overrides.paths().map(str::to_owned).collect()
}

fn same_path(left: &Path, right: &Path) -> bool {
    let (left, right) = (dunce::simplified(left), dunce::simplified(right));
    left == right || (cfg!(windows) && left.as_os_str().eq_ignore_ascii_case(right.as_os_str()))
}

impl AnalysisHost {
    /// Set explicit launcher descriptors, overriding the conventional file for
    /// the corresponding roots. An absent explicit file never falls back to a
    /// potentially different copy inside the mod.
    pub fn set_mod_descriptors(&mut self, descriptors: BTreeMap<AbsPath, AbsPath>) {
        if self.descriptor_paths != descriptors {
            self.descriptor_paths = descriptors;
            self.rebind_layer_index();
            self.advance_revision();
            self.relower_documents_with_overlay_facts();
        }
    }

    fn descriptor_path(&self, root: &SourceRoot) -> Option<AbsPath> {
        let config = self.profile.mod_descriptor.as_ref()?;
        if root.kind == SourceRootKind::Vanilla {
            return None;
        }
        if let Some(path) = self.descriptor_paths.get(&root.path) {
            return Some(path.clone());
        }
        let name = Path::new(&config.file);
        if name.file_name()? != name.as_os_str() {
            return None;
        }
        Some(AbsPath::normalize(&root.path.join(name)))
    }

    pub(super) fn is_descriptor(&self, path: Option<&Path>) -> bool {
        let (Some(path), Some(config)) = (path, self.profile.mod_descriptor.as_ref()) else {
            return false;
        };
        if self.descriptor_paths.is_empty()
            && !path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(config.file.as_str()))
        {
            return false;
        }
        self.roots
            .iter()
            .filter_map(|root| self.descriptor_path(root))
            .any(|file| same_path(&file, path))
    }

    pub(super) fn directory_overrides(
        &self,
        roots: &[SourceRoot],
        files: &BTreeMap<SourceFileId, SourceFile>,
    ) -> DirectoryOverrides {
        self.directory_overrides_with_caches(roots, files, &self.cached_replacements)
    }

    pub(super) fn directory_overrides_with_caches(
        &self,
        roots: &[SourceRoot],
        files: &BTreeMap<SourceFileId, SourceFile>,
        cached: &BTreeMap<SourceRootId, Vec<String>>,
    ) -> DirectoryOverrides {
        let mut overrides = self.read_directory_overrides(roots, cached);
        overrides.bind(roots, files);
        overrides
    }

    pub(super) fn read_directory_overrides(
        &self,
        roots: &[SourceRoot],
        cached: &BTreeMap<SourceRootId, Vec<String>>,
    ) -> DirectoryOverrides {
        let mut overrides = DirectoryOverrides::default();
        let Some(config) = &self.profile.mod_descriptor else {
            return overrides;
        };
        for root in roots {
            let Some(path) = self.descriptor_path(root) else {
                continue;
            };
            let overlay = self
                .documents
                .values()
                .filter(|doc| {
                    doc.source == DocumentSource::Overlay
                        && doc.path().is_some_and(|p| same_path(p, &path))
                })
                .reduce(|current, doc| {
                    if crate::resolution::prefer_overlay_document(current.id(), doc.id()) {
                        doc
                    } else {
                        current
                    }
                });
            if let Some(doc) = overlay {
                if doc.text().len() as u64 <= self.scan_limits.max_file_size {
                    overrides.add_descriptor(root, doc.text(), &config.replacement_key);
                }
            } else if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
                && let Some(text) = read_source_file(
                    &path,
                    self.scan_limits,
                    &mut WorkspaceScanReport::default(),
                    self.profile.source_encoding,
                )
            {
                overrides.add_descriptor(root, &text, &config.replacement_key);
            } else if !self.descriptor_paths.contains_key(&root.path)
                && let Some(paths) = cached.get(&root.id)
                && !root.path.is_dir()
            {
                // An online mod can intentionally remove its descriptor.
                overrides.add_cached(root, paths);
            }
        }
        overrides
    }

    pub(super) fn layer_index(
        &self,
        shards: impl IntoIterator<Item = Arc<FileIndexShard>>,
        roots: &[SourceRoot],
        files: &BTreeMap<SourceFileId, SourceFile>,
    ) -> WorkspaceIndex {
        let overrides = self.directory_overrides(roots, files);
        WorkspaceIndex::from_shards_in_layers_resolved(
            shards,
            overrides,
            &source_priorities(roots, files),
            &WorkspaceScanToken::new(),
        )
        .expect("an uncancelled index build cannot fail")
    }

    pub(super) fn rebind_layer_index(&mut self) -> bool {
        let overrides = self.directory_overrides(&self.roots, &self.source_files);
        if self.index.directory_overrides() == &overrides {
            return false;
        }
        let mut index = WorkspaceIndex::from_shards_in_layers_resolved(
            self.index.shards.values().cloned(),
            overrides,
            &source_priorities(&self.roots, &self.source_files),
            &WorkspaceScanToken::new(),
        )
        .expect("an uncancelled index build cannot fail");
        index.replace_all_position_ranges(self.index.position_ranges().clone());
        self.index = Arc::new(index);
        true
    }
}
