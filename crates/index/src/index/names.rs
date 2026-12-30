//! Ordered symbol names for one kind, shared between workspace snapshots.

use super::DefinitionPointer;
use std::collections::BTreeMap;
use std::ops::Bound::{Included, Unbounded};
use std::sync::Arc;

pub(super) type NameBlock = BTreeMap<Box<str>, Vec<DefinitionPointer>>;

/// The first two bytes in lexicographic order partition a large kind into
/// independently shared maps. Keep the complete spelling inside each block:
/// short names, embedded NUL and UTF-8 split across the boundary all compare
/// just as they do in a single map. No character is ever decoded here.
pub(super) fn prefix(name: &str) -> [u8; 2] {
    match name.as_bytes() {
        [a, b, ..] => [*a, *b],
        [a] => [*a, 0],
        [] => [0, 0],
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DefinitionNames {
    blocks: BTreeMap<[u8; 2], Arc<NameBlock>>,
    // Includes duplicate and inactive registrations from visible files.
    count: usize,
}

impl DefinitionNames {
    pub(super) fn from_blocks(
        count: usize,
        blocks: impl IntoIterator<Item = ([u8; 2], NameBlock)>,
    ) -> Self {
        Self {
            count,
            blocks: blocks
                .into_iter()
                .map(|(key, names)| (key, Arc::new(names)))
                .collect(),
        }
    }

    pub(super) fn get(&self, name: &str) -> Option<&[DefinitionPointer]> {
        self.blocks.get(&prefix(name))?.get(name).map(Vec::as_slice)
    }

    pub(super) fn count(&self) -> usize {
        self.count
    }

    // Callers can reorder and update activity, but resizing a bucket must
    // also update the total through push or remove_file.
    pub(super) fn get_mut(&mut self, name: &str) -> Option<&mut [DefinitionPointer]> {
        Arc::make_mut(self.blocks.get_mut(&prefix(name))?)
            .get_mut(name)
            .map(Vec::as_mut_slice)
    }

    pub(super) fn push(&mut self, name: Box<str>, pointer: DefinitionPointer) {
        self.bucket_mut(name).push(pointer);
        self.count += 1;
    }

    fn bucket_mut(&mut self, name: Box<str>) -> &mut Vec<DefinitionPointer> {
        let block = self.blocks.entry(prefix(&name)).or_default();
        Arc::make_mut(block)
            .entry(name)
            .or_insert_with(|| Vec::with_capacity(1))
    }

    pub(super) fn remove_file(&mut self, name: &str, file: vfs::SourceFileId) -> bool {
        let Some(block) = self.blocks.get_mut(&prefix(name)) else {
            return false;
        };
        let Some(values) = Arc::make_mut(block).get_mut(name) else {
            return false;
        };
        let old = values.len();
        values.retain(|pointer| pointer.file_id != file);
        if values.is_empty() {
            self.count -= old;
            self.remove_empty(name);
            return true;
        }
        self.count -= old - values.len();
        false
    }

    fn remove_empty(&mut self, name: &str) {
        let key = prefix(name);
        if let Some(block) = self.blocks.get_mut(&key) {
            let removed = Arc::make_mut(block).remove(name);
            debug_assert!(removed.is_none_or(|values| values.is_empty()));
            if block.is_empty() {
                self.blocks.remove(&key);
            }
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Vec<DefinitionPointer>> {
        self.blocks.values().flat_map(|block| block.values())
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut [DefinitionPointer]> {
        self.blocks
            .values_mut()
            .flat_map(|block| Arc::make_mut(block).values_mut())
            .map(Vec::as_mut_slice)
    }

    pub(super) fn range_from<'a>(
        &'a self,
        lower: &str,
    ) -> impl Iterator<Item = (&'a str, &'a [DefinitionPointer])> + 'a {
        let mut rest = self.blocks.range(prefix(lower)..);
        let first = rest
            .next()
            .map(|(_, block)| block.range::<str, _>((Included(lower), Unbounded)));
        first
            .into_iter()
            .flatten()
            .chain(rest.flat_map(|(_, block)| block.iter()))
            .map(|(name, bucket)| (name.as_ref(), bucket.as_slice()))
    }
}

impl super::WorkspaceIndex {
    /// Return active spellings of one exact kind in ASCII-folded order.
    /// Check source visibility once per participating file. Only a single
    /// bucket can contain raw spelling variants of the same folded name.
    pub fn active_definition_names(
        &self,
        kind: &str,
        case_sensitive: bool,
        mut include: impl FnMut(vfs::SourceFileId) -> bool,
    ) -> Vec<&str> {
        let Some(names) = self.definitions.get(kind) else {
            return Vec::new();
        };
        let mut files = rustc_hash::FxHashMap::default();
        let mut result = Vec::new();
        let mut spellings = Vec::new();
        for pointers in names.values() {
            for &pointer in pointers {
                if !pointer.active() {
                    continue;
                }
                let definitions = files.entry(pointer.file_id).or_insert_with(|| {
                    if !include(pointer.file_id) {
                        return None;
                    }
                    Some(self.shards.get(&pointer.file_id)?.definitions.as_slice())
                });
                let Some(definition) = definitions.and_then(|defs| defs.get(pointer.ordinal()))
                else {
                    continue;
                };
                let spelling = definition.name.as_ref();
                if !case_sensitive {
                    // Match stable deduplication: keep the first eligible spelling.
                    result.push(spelling);
                    break;
                }
                if spellings.last().is_none_or(|last| *last != spelling) {
                    spellings.push(spelling);
                }
            }
            if !spellings.is_empty() {
                spellings.sort_unstable();
                spellings.dedup();
                result.extend_from_slice(&spellings);
                spellings.clear();
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_name_version_is_invalidated_even_with_one_writer() {
        use super::super::DefinitionNameVersion;
        let mut names = Arc::new(DefinitionNames::default());
        let initial = DefinitionNameVersion(Arc::downgrade(&names));
        assert!(initial.is_same(&DefinitionNameVersion(Arc::downgrade(&names))));
        assert_eq!(Arc::strong_count(&names), 1);
        Arc::make_mut(&mut names).bucket_mut("changed".into());
        let current = DefinitionNameVersion(Arc::downgrade(&names));
        assert!(!initial.is_same(&current));
        assert!(initial.0.upgrade().is_none());
    }

    #[test]
    fn sorted_bounds_match_a_flat_map_including_short_and_multibyte_names() {
        let mut table = DefinitionNames::default();
        let mut flat = NameBlock::new();
        for name in [
            "", "\0", "a", "a\0", "a\0z", "abc", "ab", "ac", "b", "中文", "中", "丫", "a🙂", "a中",
            "ß", "ł", "🙂", "🙂x",
        ] {
            table.bucket_mut(name.into());
            flat.entry(name.into()).or_default();
        }
        for lower in flat.keys().map(AsRef::as_ref).chain([
            "a\u{1}",
            "az",
            "baa",
            "b中",
            "汉",
            "🙂z",
            "\u{10ffff}",
        ]) {
            let actual = table
                .range_from(lower)
                .map(|(name, _)| name)
                .collect::<Vec<_>>();
            let expected = flat
                .range::<str, _>((Included(lower), Unbounded))
                .map(|(name, _)| name.as_ref())
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "lower bound {lower:?}");
        }
        let saved = table.clone();
        table.remove_empty("ab");
        table.remove_empty("b");
        assert!(table.get("ab").is_none());
        assert!(saved.get("ab").is_some());
        assert!(table.get("abc").is_some());
        assert!(!table.blocks.contains_key(&prefix("b")));
        assert!(!Arc::ptr_eq(
            &table.blocks[&prefix("abc")],
            &saved.blocks[&prefix("abc")]
        ));
        assert!(Arc::ptr_eq(
            &table.blocks[&prefix("中")],
            &saved.blocks[&prefix("中")]
        ));
        for name in flat.keys() {
            table.remove_empty(name);
        }
        assert!(table.is_empty());
        assert_eq!(saved.values().count(), flat.len());
    }
}
