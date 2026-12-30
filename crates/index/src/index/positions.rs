//! Store source positions in sorted per-file vectors.

use super::*;

/// Compact, file-grouped UTF-16 positions for indexed ranges.
///
/// A flat `BTreeMap<(SourceFileId, TextRange), PositionRange>` needs one tree node for every
/// definition and reference.  EU4's Vanilla index contains millions of those entries, so the
/// node allocator overhead is larger than the position payload itself.  Grouping by file keeps
/// the same deterministic lookup semantics while storing only one vector allocation per file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PositionMap {
    by_file: BTreeMap<SourceFileId, Arc<Vec<(TextRange, PositionRange)>>>,
    len: usize,
}

impl PositionMap {
    /// Creates an empty position map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of indexed ranges.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns whether no indexed ranges are retained.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Looks up one file/range pair.
    #[must_use]
    pub fn get<K>(&self, key: K) -> Option<&PositionRange>
    where
        K: std::borrow::Borrow<(SourceFileId, TextRange)>,
    {
        let key = key.borrow();
        let entries = self.by_file.get(&key.0)?;
        let index = entries
            .binary_search_by_key(&key.1, |(range, _)| *range)
            .ok()?;
        entries.get(index).map(|(_, position)| position)
    }

    /// Nonempty file groups in file order. Each slice has unique, ascending
    /// ranges, so readers can validate and encode one file at a time.
    pub fn file_groups(
        &self,
    ) -> impl Iterator<Item = (SourceFileId, &[(TextRange, PositionRange)])> {
        self.by_file
            .iter()
            .filter(|(_, entries)| !entries.is_empty())
            .map(|(&file_id, entries)| (file_id, entries.as_slice()))
    }

    /// Iterates in stable `(file_id, range)` order.
    pub fn iter(&self) -> PositionMapIter<'_> {
        PositionMapIter {
            outer: self.by_file.iter(),
            current_file: None,
            current: None,
        }
    }

    /// Replaces all entries belonging to one file.
    pub fn replace_file(
        &mut self,
        file_id: SourceFileId,
        entries: impl IntoIterator<Item = (TextRange, PositionRange)>,
    ) {
        self.remove_file(file_id);
        let entries = sort_position_entries(entries.into_iter().collect::<Vec<_>>());
        if entries.is_empty() {
            return;
        }
        self.len = self.len.saturating_add(entries.len());
        self.by_file.insert(file_id, Arc::new(entries));
    }

    /// Merges entries, replacing an existing value with the later value for a duplicate range.
    pub fn extend(
        &mut self,
        entries: impl IntoIterator<Item = ((SourceFileId, TextRange), PositionRange)>,
    ) {
        let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, PositionRange)>>::new();
        for ((file_id, range), position) in entries {
            grouped.entry(file_id).or_default().push((range, position));
        }
        self.merge_grouped(grouped);
    }

    /// Merges another map without flattening its already grouped vectors.
    pub fn merge(&mut self, other: Self) {
        for (file_id, additions) in other.by_file {
            if let Some(previous) = self.by_file.remove(&file_id) {
                let mut merged = Arc::unwrap_or_clone(previous);
                merged.extend(additions.iter().copied());
                self.by_file
                    .insert(file_id, Arc::new(sort_position_entries(merged)));
            } else {
                self.by_file.insert(file_id, additions);
            }
        }
        self.recount_len();
    }

    fn merge_grouped(&mut self, grouped: BTreeMap<SourceFileId, Vec<(TextRange, PositionRange)>>) {
        for (file_id, additions) in grouped {
            let mut merged = self
                .by_file
                .remove(&file_id)
                .map(Arc::unwrap_or_clone)
                .unwrap_or_default();
            merged.extend(additions);
            let merged = sort_position_entries(merged);
            self.by_file.insert(file_id, Arc::new(merged));
        }
        self.recount_len();
    }

    /// Replaces the complete map from a deterministic iterator.
    pub fn from_entries(
        entries: impl IntoIterator<Item = ((SourceFileId, TextRange), PositionRange)>,
    ) -> Self {
        let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, PositionRange)>>::new();
        for ((file_id, range), position) in entries {
            grouped.entry(file_id).or_default().push((range, position));
        }
        Self::from_grouped(grouped)
    }

    /// Builds a map from already file-grouped entries without another intermediate grouping.
    pub fn from_grouped(grouped: BTreeMap<SourceFileId, Vec<(TextRange, PositionRange)>>) -> Self {
        let mut map = Self {
            by_file: BTreeMap::new(),
            len: 0,
        };
        for (file_id, entries) in grouped {
            let entries = sort_position_entries(entries);
            map.len = map.len.saturating_add(entries.len());
            if !entries.is_empty() {
                map.by_file.insert(file_id, Arc::new(entries));
            }
        }
        map
    }

    /// Removes all entries belonging to one file.
    pub fn remove_file(&mut self, file_id: SourceFileId) {
        if let Some(entries) = self.by_file.remove(&file_id) {
            self.len = self.len.saturating_sub(entries.len());
        }
    }

    /// Retains files satisfying `keep`.
    pub fn retain_files(&mut self, mut keep: impl FnMut(SourceFileId) -> bool) {
        let removed = self
            .by_file
            .keys()
            .copied()
            .filter(|file_id| !keep(*file_id))
            .collect::<Vec<_>>();
        for file_id in removed {
            self.remove_file(file_id);
        }
    }

    fn recount_len(&mut self) {
        self.len = self.by_file.values().map(|entries| entries.len()).sum();
    }
}

impl From<BTreeMap<(SourceFileId, TextRange), PositionRange>> for PositionMap {
    fn from(entries: BTreeMap<(SourceFileId, TextRange), PositionRange>) -> Self {
        Self::from_entries(entries)
    }
}

impl<'map> IntoIterator for &'map PositionMap {
    type Item = ((SourceFileId, TextRange), &'map PositionRange);
    type IntoIter = PositionMapIter<'map>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Iterator returned by [`PositionMap::iter`].
pub struct PositionMapIter<'map> {
    outer:
        std::collections::btree_map::Iter<'map, SourceFileId, Arc<Vec<(TextRange, PositionRange)>>>,
    current_file: Option<SourceFileId>,
    current: Option<std::slice::Iter<'map, (TextRange, PositionRange)>>,
}

impl<'map> Iterator for PositionMapIter<'map> {
    type Item = ((SourceFileId, TextRange), &'map PositionRange);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let (Some(file_id), Some(entries)) = (self.current_file, self.current.as_mut())
                && let Some((range, position)) = entries.next()
            {
                return Some(((file_id, *range), position));
            }
            let (file_id, entries) = self.outer.next()?;
            self.current_file = Some(*file_id);
            self.current = Some(entries.iter());
        }
    }
}

fn sort_position_entries(
    mut entries: Vec<(TextRange, PositionRange)>,
) -> Vec<(TextRange, PositionRange)> {
    entries.sort_by_key(|(range, _)| *range);
    let mut write = 0;
    for read in 0..entries.len() {
        if write > 0 && entries[write - 1].0 == entries[read].0 {
            entries[write - 1] = entries[read];
        } else {
            entries.swap(write, read);
            write += 1;
        }
    }
    entries.truncate(write);
    // These vectors stay resident for the session; drop the growth doubling's
    // spare capacity so the workspace position table does not carry ~2x slack.
    entries.shrink_to_fit();
    entries
}
