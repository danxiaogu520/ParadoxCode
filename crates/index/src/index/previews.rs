//! Store and merge per-file localisation previews.

use super::*;

/// Compact, file-grouped localisation previews for cache-backed hover results.
///
/// A flat `BTreeMap<(SourceFileId, TextRange), LocalisationPreview>` stores one tree entry for
/// every localisation line. Grouping ranges by file keeps lookup deterministic while avoiding
/// the per-entry tree-node overhead for the hundreds of thousands of Vanilla previews. Each
/// file's entries live behind one shared slice so assembling a map from file states copies
/// handles, not preview text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LocalisationPreviewMap {
    by_file: BTreeMap<SourceFileId, Arc<Vec<(TextRange, LocalisationPreview)>>>,
    len: usize,
}

impl LocalisationPreviewMap {
    /// Creates an empty preview map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of retained previews.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns whether no previews are retained.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Looks up one file/range pair.
    #[must_use]
    pub fn get<K>(&self, key: K) -> Option<&LocalisationPreview>
    where
        K: std::borrow::Borrow<(SourceFileId, TextRange)>,
    {
        let key = key.borrow();
        let entries = self.by_file.get(&key.0)?;
        let index = entries
            .binary_search_by_key(&key.1, |(range, _)| *range)
            .ok()?;
        entries.get(index).map(|(_, preview)| preview)
    }

    /// Nonempty file groups in file order. Each slice has unique, ascending
    /// ranges, so readers can validate and encode one file at a time.
    pub fn file_groups(
        &self,
    ) -> impl Iterator<Item = (SourceFileId, &[(TextRange, LocalisationPreview)])> {
        self.by_file
            .iter()
            .filter(|(_, entries)| !entries.is_empty())
            .map(|(&file_id, entries)| (file_id, entries.as_slice()))
    }

    /// Iterates in stable `(file_id, range)` order.
    pub fn iter(&self) -> LocalisationPreviewMapIter<'_> {
        LocalisationPreviewMapIter {
            outer: self.by_file.iter(),
            current_file: None,
            current: None,
        }
    }

    /// Returns one file's entries in range order, or an empty slice when the
    /// file has none retained.
    #[must_use]
    pub fn file_entries(&self, file_id: SourceFileId) -> &[(TextRange, LocalisationPreview)] {
        self.by_file
            .get(&file_id)
            .map_or(&[][..], |entries| entries)
    }

    /// Returns one file's shared entry handle without copying the previews.
    #[must_use]
    pub fn file_entries_handle(
        &self,
        file_id: SourceFileId,
    ) -> Option<Arc<Vec<(TextRange, LocalisationPreview)>>> {
        self.by_file.get(&file_id).map(Arc::clone)
    }

    /// Replaces all previews belonging to one file.
    pub fn replace_file(
        &mut self,
        file_id: SourceFileId,
        entries: impl IntoIterator<Item = (TextRange, LocalisationPreview)>,
    ) {
        self.remove_file(file_id);
        let entries = sort_preview_entries(entries.into_iter().collect::<Vec<_>>());
        if entries.is_empty() {
            return;
        }
        self.len = self.len.saturating_add(entries.len());
        self.by_file.insert(file_id, Arc::new(entries));
    }

    /// Replaces one file's previews with an already-extracted, range-sorted
    /// entry vector without copying the preview text. Passing `None` (or an
    /// empty vector) removes the file's entries.
    pub fn replace_file_shared(
        &mut self,
        file_id: SourceFileId,
        entries: Option<Arc<Vec<(TextRange, LocalisationPreview)>>>,
    ) {
        self.remove_file(file_id);
        let Some(entries) = entries.filter(|entries| !entries.is_empty()) else {
            return;
        };
        debug_assert!(
            entries.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "shared preview entries must be sorted by range"
        );
        self.len = self.len.saturating_add(entries.len());
        self.by_file.insert(file_id, entries);
    }

    /// Merges entries, replacing an existing value with the later value for a duplicate range.
    pub fn extend(
        &mut self,
        entries: impl IntoIterator<Item = ((SourceFileId, TextRange), LocalisationPreview)>,
    ) {
        let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, LocalisationPreview)>>::new();
        for ((file_id, range), preview) in entries {
            grouped.entry(file_id).or_default().push((range, preview));
        }
        self.merge_grouped(grouped);
    }

    /// Merges another map without flattening its already grouped vectors.
    pub fn merge(&mut self, other: Self) {
        self.merge_shared(other.by_file);
    }

    fn merge_grouped(
        &mut self,
        grouped: BTreeMap<SourceFileId, Vec<(TextRange, LocalisationPreview)>>,
    ) {
        let shared = grouped
            .into_iter()
            .filter(|(_, entries)| !entries.is_empty())
            .map(|(file_id, entries)| (file_id, Arc::new(sort_preview_entries(entries))));
        self.merge_shared(shared.collect());
    }

    /// Merges per-file shared slices: files present on only one side attach
    /// their handle without copying; overlapping files materialize once.
    fn merge_shared(
        &mut self,
        additions: BTreeMap<SourceFileId, Arc<Vec<(TextRange, LocalisationPreview)>>>,
    ) {
        for (file_id, added) in additions {
            if let Some(existing) = self.by_file.remove(&file_id) {
                let mut merged = existing.as_ref().clone();
                merged.extend(added.iter().cloned());
                let merged = sort_preview_entries(merged);
                self.len = self.len.saturating_add(merged.len());
                self.by_file.insert(file_id, Arc::new(merged));
            } else {
                self.len = self.len.saturating_add(added.len());
                self.by_file.insert(file_id, added);
            }
        }
        self.recount_len();
    }

    /// Builds a map from a deterministic iterator.
    #[must_use]
    pub fn from_entries(
        entries: impl IntoIterator<Item = ((SourceFileId, TextRange), LocalisationPreview)>,
    ) -> Self {
        let mut grouped = BTreeMap::<SourceFileId, Vec<(TextRange, LocalisationPreview)>>::new();
        for ((file_id, range), preview) in entries {
            grouped.entry(file_id).or_default().push((range, preview));
        }
        Self::from_grouped(grouped)
    }

    /// Builds a map from already file-grouped entries without another intermediate grouping.
    pub fn from_grouped(
        grouped: BTreeMap<SourceFileId, Vec<(TextRange, LocalisationPreview)>>,
    ) -> Self {
        let mut map = Self {
            by_file: BTreeMap::new(),
            len: 0,
        };
        for (file_id, entries) in grouped {
            let entries = sort_preview_entries(entries);
            map.len = map.len.saturating_add(entries.len());
            if !entries.is_empty() {
                map.by_file.insert(file_id, Arc::new(entries));
            }
        }
        map
    }

    /// Removes all previews belonging to one file.
    pub fn remove_file(&mut self, file_id: SourceFileId) {
        if let Some(entries) = self.by_file.remove(&file_id) {
            self.len = self.len.saturating_sub(entries.len());
        }
    }

    /// Keeps previews whose entry headers match the requested language.
    pub fn retain_language(&mut self, target: &str) {
        self.by_file.retain(|_, entries| {
            Self::retain_file_language(entries, target);
            !entries.is_empty()
        });
        self.recount_len();
    }

    /// Filters one file's entries, preserving the shared vector when all entries match.
    pub fn retain_file_language(
        entries: &mut Arc<Vec<(TextRange, LocalisationPreview)>>,
        target: &str,
    ) {
        let keep = |(_, preview): &(TextRange, LocalisationPreview)| {
            preview_language_is_target(preview.language.as_deref(), target)
        };
        if entries.iter().all(keep) {
            return;
        }
        if let Some(owned) = Arc::get_mut(entries) {
            owned.retain(keep);
        } else {
            *entries = Arc::new(
                entries
                    .iter()
                    .filter(|entry| keep(entry))
                    .cloned()
                    .collect(),
            );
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

impl<'map> IntoIterator for &'map LocalisationPreviewMap {
    type Item = ((SourceFileId, TextRange), &'map LocalisationPreview);
    type IntoIter = LocalisationPreviewMapIter<'map>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl From<BTreeMap<(SourceFileId, TextRange), LocalisationPreview>> for LocalisationPreviewMap {
    fn from(entries: BTreeMap<(SourceFileId, TextRange), LocalisationPreview>) -> Self {
        Self::from_entries(entries)
    }
}

/// Iterator returned by [`LocalisationPreviewMap::iter`].
pub struct LocalisationPreviewMapIter<'map> {
    outer: std::collections::btree_map::Iter<
        'map,
        SourceFileId,
        Arc<Vec<(TextRange, LocalisationPreview)>>,
    >,
    current_file: Option<SourceFileId>,
    current: Option<std::slice::Iter<'map, (TextRange, LocalisationPreview)>>,
}

impl<'map> Iterator for LocalisationPreviewMapIter<'map> {
    type Item = ((SourceFileId, TextRange), &'map LocalisationPreview);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let (Some(file_id), Some(entries)) = (self.current_file, self.current.as_mut())
                && let Some((range, preview)) = entries.next()
            {
                return Some(((file_id, *range), preview));
            }
            let (file_id, entries) = self.outer.next()?;
            self.current_file = Some(*file_id);
            self.current = Some(entries.iter());
        }
    }
}

fn sort_preview_entries(
    mut entries: Vec<(TextRange, LocalisationPreview)>,
) -> Vec<(TextRange, LocalisationPreview)> {
    entries.sort_by_key(|(range, _)| *range);
    let mut write = 0;
    for read in 0..entries.len() {
        if write > 0 && entries[write - 1].0 == entries[read].0 {
            entries[write - 1] = entries[read].clone();
        } else {
            entries.swap(write, read);
            write += 1;
        }
    }
    entries.truncate(write);
    entries.shrink_to_fit();
    entries
}
