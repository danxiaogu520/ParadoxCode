//! Layer-specific directory replacements declared by mod descriptors.
use crate::{SourceRoot, root_priority};
use parser::{CstKind, FileFormat};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use text::LogicalPath;

/// Directory masks apply to lower layers, including files with no same-path winner.
/// Each prefix contains complete logical path components and no trailing slash.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryOverrides {
    entries: Vec<(u64, LogicalPath)>,
    hidden_files: BTreeSet<crate::SourceFileId>,
    // Share the same paths with the reverse map and cloned snapshots.
    paths_by_file: Arc<BTreeMap<crate::SourceFileId, Arc<LogicalPath>>>,
    file_layers: Arc<BTreeMap<Arc<LogicalPath>, u64>>,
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
        self.entries.iter().any(|(order, prefix)| {
            if *order <= priority {
                return false;
            }
            let prefix = prefix.as_str();
            let path = path.as_str();
            path.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
                && path.as_bytes().get(prefix.len()) == Some(&b'/')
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

    /// Canonical directory names for a single-root cache. Layer order is
    /// always assigned by the consuming workspace.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(_, path)| path.as_str())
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
        files: &std::collections::BTreeMap<crate::SourceFileId, crate::SourceFile>,
    ) {
        let mut paths = BTreeMap::new();
        let mut layers = BTreeMap::<Arc<LogicalPath>, u64>::new();
        let priorities = crate::scan::source_priorities(roots, files);
        for file in files.values() {
            let logical = Arc::new(file.logical_path.clone());
            if file.resolution == rules::FileResolutionPolicy::ReplaceByRelativePath
                && let Some(&priority) = priorities.get(&file.id)
            {
                let top = layers.entry(Arc::clone(&logical)).or_default();
                *top = (*top).max(priority);
            }
            paths.insert(file.id, logical);
        }
        self.file_layers = Arc::new(layers);
        self.hidden_files = paths
            .iter()
            .filter_map(|(id, path)| {
                let &priority = priorities.get(id)?;
                self.file_is_hidden(priority, path).then_some(*id)
            })
            .collect();
        self.paths_by_file = Arc::new(paths);
    }

    fn file_is_hidden(&self, priority: u64, path: &LogicalPath) -> bool {
        self.hides(priority, path)
            || self
                .file_layers
                .get(path)
                .is_some_and(|layer| *layer > priority)
    }

    /// Visible and masked files both retain their logical registration path.
    #[must_use]
    pub fn logical_path(&self, id: crate::SourceFileId) -> Option<&LogicalPath> {
        self.paths_by_file.get(&id).map(AsRef::as_ref)
    }

    /// Whether a new overlay at this logical path can hide an indexed file.
    #[must_use]
    pub fn replaces_file(&self, path: &LogicalPath) -> bool {
        self.file_layers.contains_key(path)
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
        let Some(path) = path else { return false };
        let Some(root) = roots
            .iter()
            .filter(|r| path.starts_with(&r.path))
            .max_by_key(|r| r.path.as_os_str().len())
        else {
            return false;
        };
        path.strip_prefix(&root.path)
            .ok()
            .and_then(|p| LogicalPath::parse(&p.to_string_lossy()).ok())
            .is_some_and(|logical| self.file_is_hidden(root_priority(root), &logical))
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
