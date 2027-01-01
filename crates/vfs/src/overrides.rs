//! Layer-specific directory replacements declared by mod descriptors.
use crate::{SourceRoot, root_priority};
use parser::{CstKind, FileFormat};
use rustc_hash::FxHashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use text::LogicalPath;

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileLayer {
    first: crate::SourceFileId,
    replacement: Option<u64>,
}

/// Directory masks apply to lower layers, including files with no same-path winner.
/// Each prefix contains complete logical path components and no trailing slash.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryOverrides {
    entries: Vec<(u64, LogicalPath)>,
    hidden_files: Arc<BTreeSet<crate::SourceFileId>>,
    // Share the same paths with the reverse map and cloned snapshots.
    paths_by_file: Arc<FxHashMap<crate::SourceFileId, LogicalPath>>,
    file_layers: Arc<FxHashMap<LogicalPath, FileLayer>>,
    // Only layered paths pay for another link. Most files are singletons.
    next_file: Arc<FxHashMap<crate::SourceFileId, crate::SourceFileId>>,
}

impl DirectoryOverrides {
    /// Consume only complete scalar assignments at descriptor top level. These
    /// paths are matched against logical names and are never opened as files.
    pub fn add_descriptor(&mut self, root: &SourceRoot, source: &str, key: &str) {
        let parsed = parser::parse(FileFormat::Script, source);
        for node in parsed
            .root()
            .children()
            .filter(|n| n.kind() == CstKind::Property)
        {
            let text = |kind| {
                node.children()
                    .find(|n| n.kind() == kind)
                    .and_then(|n| parsed.text(n.range()))
            };
            if !text(CstKind::Key).is_some_and(|k| k.eq_ignore_ascii_case(key))
                || text(CstKind::Operator) != Some("=")
            {
                continue;
            }
            let Some(value) = node
                .children()
                .find(|c| c.kind() == CstKind::Value)
                .and_then(|n| {
                    n.children()
                        .find(|c| matches!(c.kind(), CstKind::BareValue | CstKind::QuotedString))
                })
            else {
                continue;
            };
            let Some(raw) = parsed.text(value.range()) else {
                continue;
            };
            let raw = match value.kind() {
                CstKind::QuotedString => {
                    let Some(unquoted) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                    else {
                        continue;
                    };
                    unquoted
                }
                _ => raw,
            };
            if raw.starts_with(['/', '\\'])
                || raw.contains(':')
                || raw.split(['/', '\\']).any(|part| part == "..")
            {
                continue;
            }
            if let Ok(path) = LogicalPath::parse(&raw.to_ascii_lowercase())
                && !path.as_str().is_empty()
            {
                self.entries.push((root_priority(root), path));
            }
        }
        self.entries.sort_unstable();
        self.entries.dedup();
    }

    /// Whether a source with this load priority is hidden by a higher layer.
    #[must_use]
    pub fn hides(&self, priority: u64, path: &LogicalPath) -> bool {
        self.masking_directory(priority, path).is_some()
    }

    /// Highest-priority descriptor directory hiding this logical file, if any.
    #[must_use]
    pub fn masking_directory(&self, priority: u64, path: &LogicalPath) -> Option<(u64, &str)> {
        let path = path.as_str();
        // Both live and cached prefixes are sorted by ascending load order.
        self.entries
            .iter()
            .rev()
            .take_while(|(order, _)| *order > priority)
            .find_map(|(order, prefix)| {
                let prefix = prefix.as_str();
                (path
                    .get(..prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
                    && path.as_bytes().get(prefix.len()) == Some(&b'/'))
                .then_some((*order, prefix))
            })
    }

    /// Retain the layer prefixes without retaining all bound source identities.
    #[must_use]
    pub fn unbound(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            ..Self::default()
        }
    }

    /// Asset catalogs need to compare prefixes independently of source-file binding.
    #[must_use]
    pub fn same_directories(&self, other: &Self) -> bool {
        self.entries == other.entries
    }

    /// Hash the layer-specific masks, including those affecting only assets
    /// or overlays. The bound path maps are tracked by the source inventory.
    pub fn hash_directories(&self, state: &mut impl std::hash::Hasher) {
        std::hash::Hash::hash(&self.entries, state);
    }

    /// Canonical directory names for a single-root cache. Layer order is
    /// always assigned by the consuming workspace.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(_, path)| path.as_str())
    }

    /// Masks owned by this layer, in canonical logical-path form. Editor asset
    /// lookups use the bound descriptor data rather than reading descriptors again.
    pub fn paths_for(&self, root: &SourceRoot) -> impl Iterator<Item = &str> {
        let priority = root_priority(root);
        self.entries
            .iter()
            .filter_map(move |(order, path)| (*order == priority).then_some(path.as_str()))
    }

    /// Reconstruct an offline layer from normalized cache metadata.
    pub fn add_cached(&mut self, root: &SourceRoot, paths: &[String]) {
        for raw in paths {
            if !raw.is_empty()
                && !raw.contains(':')
                && let Ok(path) = LogicalPath::parse(raw)
                && path.as_str() == raw
            {
                self.entries.push((root_priority(root), path));
            }
        }
        self.entries.sort_unstable();
        self.entries.dedup();
    }

    /// Bind rules to the complete set of files, including persistent cache entries.
    pub fn bind(
        &mut self,
        roots: &[SourceRoot],
        files: &BTreeMap<crate::SourceFileId, crate::SourceFile>,
    ) {
        // Avoid allocating a per-file priorities table: most workspaces have
        // only a few roots and almost every logical path is unique.
        let mut priorities = FxHashMap::default();
        for root in roots {
            priorities
                .entry(root.id)
                .or_insert_with(|| root_priority(root));
        }
        let mut paths = FxHashMap::with_capacity_and_hasher(files.len(), Default::default());
        let mut layers = FxHashMap::with_capacity_and_hasher(files.len(), Default::default());
        let mut next = FxHashMap::default();
        for file in files.values() {
            let layer = layers
                .entry(file.logical_path.clone())
                .or_insert(FileLayer {
                    first: file.id,
                    replacement: None,
                });
            if layer.first != file.id {
                next.insert(file.id, layer.first);
                layer.first = file.id;
            }
            if file.resolution == rules::FileResolutionPolicy::ReplaceByRelativePath
                && let Some(&priority) = priorities.get(&file.root_id)
            {
                let top = layer.replacement.get_or_insert(priority);
                *top = (*top).max(priority);
            }
            paths.insert(file.id, file.logical_path.clone());
        }
        self.file_layers = Arc::new(layers);
        self.next_file = Arc::new(next);
        self.hidden_files = Arc::new(if self.next_file.is_empty() && self.entries.is_empty() {
            BTreeSet::new()
        } else {
            files
                .values()
                .filter_map(|file| {
                    let &priority = priorities.get(&file.root_id)?;
                    self.file_is_hidden(priority, &file.logical_path)
                        .then_some(file.id)
                })
                .collect()
        });
        self.paths_by_file = Arc::new(paths);
    }

    fn file_is_hidden(&self, priority: u64, path: &LogicalPath) -> bool {
        self.hides(priority, path)
            || self
                .file_layers
                .get(path)
                .and_then(|layer| layer.replacement)
                .is_some_and(|layer| layer > priority)
    }

    /// Visible and masked files both retain their logical registration path.
    #[must_use]
    pub fn logical_path(&self, id: crate::SourceFileId) -> Option<&LogicalPath> {
        self.paths_by_file.get(&id)
    }

    /// Whether a new overlay at this logical path can hide an indexed file.
    #[must_use]
    pub fn replaces_file(&self, path: &LogicalPath) -> bool {
        self.file_layers
            .get(path)
            .is_some_and(|layer| layer.replacement.is_some())
    }

    /// All disk candidates registered at a path, including hidden layers.
    /// The iteration order carries no precedence.
    pub fn files_at(
        &self,
        path: &LogicalPath,
    ) -> impl Iterator<Item = crate::SourceFileId> + use<'_> {
        let first = self.file_layers.get(path).map(|layer| layer.first);
        std::iter::successors(first, |id| self.next_file.get(id).copied())
    }

    /// Identities that gained or lost visibility after a layer change.
    pub fn changed_visibility<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl Iterator<Item = crate::SourceFileId> + 'a {
        self.hidden_files
            .symmetric_difference(&other.hidden_files)
            .copied()
    }

    /// Whether the file was suppressed at the last bind.
    #[must_use]
    pub fn hides_file(&self, id: crate::SourceFileId) -> bool {
        self.hidden_files.contains(&id)
    }

    /// Resolve an overlay which may not have a disk candidate yet.
    #[must_use]
    pub fn hides_path(&self, roots: &[SourceRoot], path: Option<&Path>) -> bool {
        if self.entries.is_empty() && self.file_layers.is_empty() {
            return false;
        }
        Self::overlay_layer(roots, path)
            .is_some_and(|(priority, logical)| self.file_is_hidden(priority, &logical))
    }

    /// Logical registration of an editor file that may not yet be on disk.
    /// A suppressed overlay cannot mask a higher-priority candidate.
    #[must_use]
    pub fn visible_overlay_path(
        &self,
        roots: &[SourceRoot],
        path: Option<&Path>,
    ) -> Option<LogicalPath> {
        let (priority, logical) = Self::overlay_layer(roots, path)?;
        (!self.file_is_hidden(priority, &logical)).then_some(logical)
    }

    fn overlay_layer(roots: &[SourceRoot], path: Option<&Path>) -> Option<(u64, LogicalPath)> {
        let path = path?;
        let root = roots
            .iter()
            .filter(|r| path.starts_with(&r.path))
            .max_by_key(|r| r.path.as_os_str().len())?;
        let relative = path.strip_prefix(&root.path).ok()?;
        Some((
            root_priority(root),
            LogicalPath::parse(&relative.to_string_lossy()).ok()?,
        ))
    }

    /// Skip mask construction for ordinary workspaces.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SourceRootId, SourceRootKind};
    #[test]
    fn binding_keeps_hidden_and_merged_candidates_across_rebinds() {
        use crate::{SourceFile, SourceFileId};
        use rules::FileResolutionPolicy::{Merge, ReplaceByRelativePath};

        let base = std::env::temp_dir();
        let roots = [3_u32, 1, 2].map(|id| {
            SourceRoot::new(
                SourceRootId::new(id),
                SourceRootKind::Dependency,
                text::AbsPath::normalize(&base.join(id.to_string())),
            )
        });
        let mut files = BTreeMap::new();
        let a = LogicalPath::parse("events/one.txt").unwrap();
        let b = LogicalPath::parse("events/two.txt").unwrap();
        for (offset, root) in roots.iter().enumerate() {
            for (slot, logical, resolution) in [(1, &a, ReplaceByRelativePath), (2, &b, Merge)] {
                let id = SourceFileId::new((2 * offset + slot) as u64);
                files.insert(
                    id,
                    SourceFile {
                        id,
                        root_id: root.id,
                        physical_path: root.path.join_logical(logical),
                        logical_path: logical.clone(),
                        category_id: None,
                        resolution,
                    },
                );
            }
        }
        let mut listing = DirectoryOverrides::default();
        listing.bind(&roots, &files);
        let id = SourceFileId::new;
        assert_eq!(
            listing.files_at(&a).collect::<BTreeSet<_>>(),
            BTreeSet::from([id(1), id(3), id(5)])
        );
        assert!(listing.replaces_file(&a));
        assert!(!listing.replaces_file(&b));
        assert_eq!(listing.files_at(&b).count(), 3);
        assert!(
            listing
                .visible_overlay_path(&roots, Some(&roots[1].path.join_logical(&a)))
                .is_none()
        );
        for file in files.values() {
            assert_eq!(listing.logical_path(file.id), Some(&file.logical_path));
            assert_eq!(listing.hides_file(file.id), matches!(file.id.get(), 3 | 5));
        }
        let previous = listing.clone();
        files.retain(|_, file| file.root_id == roots[1].id);
        listing.bind(&roots, &files);
        assert_eq!(listing.files_at(&a).collect::<Vec<_>>(), [id(3)]);
        assert_eq!(
            listing.changed_visibility(&previous).collect::<Vec<_>>(),
            [id(3), id(5)]
        );
        assert!(!listing.hides_file(id(3)));
        assert!(previous.hides_file(id(3)));
    }

    #[test]
    fn mask_explanations_use_highest_matching_layer_across_cached_and_live_descriptors() {
        let root = |id, kind| {
            SourceRoot::new(
                SourceRootId::new(id),
                kind,
                text::AbsPath::normalize(&std::env::temp_dir().join(id.to_string())),
            )
        };
        let dep = root(1, SourceRootKind::Dependency);
        let project = root(2, SourceRootKind::Project);
        let mut masks = DirectoryOverrides::default();
        masks.add_descriptor(&project, "replace_path = events", "replace_path");
        masks.add_cached(&dep, &["events/sub".to_owned(), "common".to_owned()]);
        let path = LogicalPath::parse("Events/sub/example.txt").unwrap();
        assert_eq!(masks.masking_directory(0, &path), Some((2, "events")));
        assert_eq!(masks.masking_directory(2, &path), None);
        let path = LogicalPath::parse("common/other.txt").unwrap();
        assert_eq!(masks.masking_directory(0, &path), Some((1, "common")));
        assert_eq!(
            masks.paths_for(&dep).collect::<Vec<_>>(),
            ["common", "events/sub"]
        );
        assert_eq!(masks.paths_for(&project).collect::<Vec<_>>(), ["events"]);
    }

    #[test]
    fn only_complete_top_level_replacements_hide_whole_lower_directories() {
        let root = SourceRoot::new(
            SourceRootId::new(3),
            SourceRootKind::Project,
            text::AbsPath::normalize(&std::env::temp_dir()),
        );
        let mut d = DirectoryOverrides::default();
        d.add_descriptor(
            &root,
            r#"
            # replace_path = "comment"
            replace_path = "common\scripted_effects/"
            REPLACE_PATH = events
            replace_path = "localisation/foo bar"
            replace_path = "../other"
            replace_path = "/absolute"
            replace_path = "C:\external"
            replace_path = ""
            replace_path = { bad }
            tags = { replace_path = "nested" }
        "#,
            "replace_path",
        );
        let masked = |n, p| d.hides(n, &LogicalPath::parse(p).unwrap());
        for path in [
            "common/Scripted_Effects/a.txt",
            "events/sub/event.txt",
            "localisation/foo bar/x.yml",
        ] {
            assert!(masked(0, path), "{path}");
            assert!(masked(2, path));
            assert!(!masked(3, path));
            assert!(!masked(4, path));
        }
        for path in [
            "comment/a",
            "nested/a",
            "other/a",
            "absolute/a",
            "events_old/a",
            "common/scripted_effects2/a",
            "bad/a",
        ] {
            assert!(!masked(1, path), "{path}");
        }
    }
}
