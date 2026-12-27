//! Per-file shards and deterministic workspace symbol lookup.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use text::{PositionRange, TextRange};

use hir::{DefinitionAttributes, Template};
use vfs::{
    LocalisationPreview, SourceFileId, WorkspaceError, WorkspaceScanToken,
    preview_language_is_target,
};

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

/// One parameter in the template signature of a dynamic definition definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DynamicParameterSignature {
    /// Parameter spelling as inferred from the definition body.
    pub name: String,
    /// Whether every observed use requires the caller to provide this parameter.
    pub required: bool,
}

/// Indexed template metadata derived from one scripted effect or trigger definition.
///
/// The optional template is normalized, source-ranged semantic IR. It contains neither source
/// text nor CST pointers, so the same representation can drive live-workspace and cache-only
/// analysis without teaching the engine any concrete definition names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DynamicDefinitionSummary {
    /// Dynamic symbol kind, for example `scripted_effect`.
    pub kind: Arc<str>,
    /// Definition name as written in source.
    pub name: String,
    /// Full range of the owning symbol definition.
    pub definition_range: TextRange,
    /// Parameters in first-use order.
    pub parameters: Vec<DynamicParameterSignature>,
    /// Reusable body semantics, when the definition could be lowered as a dynamic template.
    pub template: Option<Arc<Template>>,
}

/// One symbol definition retained in an index shard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Definition {
    /// Semantic kind, for example event or localisation. Interned through the
    /// process-wide pool: kinds repeat for every definition in the workspace.
    pub kind: Arc<str>,
    /// Symbol name as written in source, interned through the process pool.
    pub name: Arc<str>,
    /// Defining file.
    pub file_id: SourceFileId,
    /// Source range of the definition.
    pub range: TextRange,
    /// Range of the defining name token inside `range`, so navigation and
    /// workspace symbols can highlight the name without reparsing the file.
    /// Falls back to `range` when a collector cannot resolve a tighter token.
    pub selection_range: TextRange,
    /// Whether this definition wins symbol resolution.
    pub active: bool,
}

/// A source reference retained for later semantic resolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    /// Reference category, interned through the process pool.
    pub kind: Arc<str>,
    /// Referenced name, interned through the process pool.
    pub name: Arc<str>,
    /// Source range of the reference. The referencing file is the owning
    /// shard's `file_id` — one id per ~2M references beat storing it per row.
    pub range: TextRange,
}

/// One `dynamic_set` write site (`set_country_flag = name`), retained so the
/// analysis layer can decide flag-kind membership without reparsing files.
///
/// `name` keeps parameter spellings verbatim (`built_dev_$building$`): the
/// index treats them as prefix/suffix patterns, and a fully parameterized
/// name makes the kind's membership undecidable.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlagWrite {
    /// Dynamic value kind written (for example `country_flag`), lowercased.
    pub kind: Arc<str>,
    /// Written name as spelled in source, `$param$` fragments included.
    pub name: Arc<str>,
    /// Exact source range of the written name.
    pub range: TextRange,
}

/// How a name relates to one dynamic kind's write sites.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlagWriteMembership {
    /// Some write site spells the name literally.
    Literal,
    /// Some parameterized write site's prefix/suffix pattern admits the name.
    Pattern,
    /// Some write site is fully parameterized, so every name is reachable.
    Open,
    /// No write site can produce the name.
    Unknown,
}

/// Per-kind write-site view backing [`WorkspaceIndex::flag_write_membership`].
/// Shared with the analysis layer, which folds open-overlay writes into the
/// same view.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FlagWriteIndex {
    /// Lowercased literal write names.
    literals: BTreeSet<Box<str>>,
    /// Lowercased literal segments around the `$param$` spans of write names.
    patterns: BTreeSet<(Box<str>, Box<str>)>,
    /// Whether a fully parameterized write exists for the kind.
    open: bool,
}

impl FlagWriteIndex {
    /// Membership of one name against this view; identical semantics to
    /// [`WorkspaceIndex::flag_write_membership`], usable for views the
    /// analysis layer folds from open overlays.
    #[must_use]
    pub fn membership(&self, member: &str) -> FlagWriteMembership {
        if self.open {
            return FlagWriteMembership::Open;
        }
        let lowered = if member.bytes().any(|byte| byte.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(member.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(member)
        };
        if self.literals.contains(lowered.as_ref()) {
            return FlagWriteMembership::Literal;
        }
        if self.patterns.iter().any(|(prefix, suffix)| {
            lowered.len() >= prefix.len() + suffix.len()
                && lowered.starts_with(prefix.as_ref())
                && lowered.ends_with(suffix.as_ref())
        }) {
            return FlagWriteMembership::Pattern;
        }
        FlagWriteMembership::Unknown
    }

    /// Folds one write-site name (literal or `$param$` template) into the view.
    pub fn record(&mut self, name: &str) {
        let lowered = name.to_ascii_lowercase();
        if !lowered.contains('$') {
            self.literals.insert(Box::from(lowered));
            return;
        }
        let mut segments = lowered.split('$');
        let prefix = segments.next().unwrap_or_default();
        let suffix = segments.next_back().unwrap_or_default();
        if prefix.is_empty() && suffix.is_empty() {
            // `$PARAM$`: every name is reachable through the parameter, so
            // membership is undecidable from write sites alone. Multi-span
            // names whose whole literal middle is empty land here too;
            // over-accepting beats rejecting a reachable name.
            self.open = true;
        } else {
            self.patterns.insert((Box::from(prefix), Box::from(suffix)));
        }
    }

    /// Lowercased literal write names recorded for this kind, in lexical
    /// order. Pattern templates render at runtime and cannot be enumerated;
    /// callers that need those spellings should complete the prefix instead.
    pub fn literal_names(&self) -> impl Iterator<Item = &str> {
        self.literals.iter().map(Box::as_ref)
    }
}

/// Atomic parse/HIR/index output for one source file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileIndexShard {
    /// File that produced this shard.
    pub file_id: SourceFileId,
    /// Definitions in source order.
    pub definitions: Vec<Definition>,
    /// References in source order.
    pub references: Vec<Reference>,
    /// Template signatures and normalized templates for dynamic definition definitions in this file.
    pub dynamic_definitions: Vec<DynamicDefinitionSummary>,
    /// Retained attribute-key summaries for definitions whose profile rule
    /// asked for them.
    pub definition_attributes: Vec<DefinitionAttributes>,
    /// Explicit call sites, kept independently from lazy navigation rows.
    /// None denotes a cache predating this information.
    pub scope_dispatches: Option<Box<[rules::ir::ScopeDispatch]>>,
    /// `dynamic_set` write sites (`set_country_flag = name`) in source order.
    pub flag_writes: Vec<FlagWrite>,
    /// Syntax error count retained as a cheap health signal.
    pub syntax_error_count: usize,
    /// Whether discovery proved a complete, invertible reference closure for this file.
    pub reference_coverage_known: bool,
}

impl FileIndexShard {
    /// Compares the exact facts that can affect another file's schema walk.
    /// References do not participate: they consume these facts.
    #[must_use]
    pub fn same_symbol_facts(&self, other: &Self) -> bool {
        self.definitions == other.definitions
            && self.dynamic_definitions == other.dynamic_definitions
            && self.definition_attributes == other.definition_attributes
            && self.scope_dispatches == other.scope_dispatches
            && self.flag_writes == other.flag_writes
    }

    /// Hash of everything this file contributes to *other* files' diagnostics:
    /// definition identities (kind, name, active), dynamic-definition
    /// signatures and templates, retained attribute summaries, and flag
    /// writes. Source ranges are excluded (own-file positions); references are
    /// excluded because forward diagnostics never read them. The workspace
    /// context fingerprint for the diagnostics cache is built from these —
    /// a missing input family here would surface as stale cross-file
    /// diagnostics, so extend this hash whenever the shard grows a field
    /// that diagnostics of another file can observe.
    pub fn contribution_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for definition in &self.definitions {
            definition.kind.hash(&mut hasher);
            definition.name.hash(&mut hasher);
            definition.active.hash(&mut hasher);
        }
        for dynamic in &self.dynamic_definitions {
            dynamic.kind.hash(&mut hasher);
            dynamic.name.hash(&mut hasher);
            for parameter in &dynamic.parameters {
                parameter.name.hash(&mut hasher);
                parameter.required.hash(&mut hasher);
            }
            if let Some(template) = &dynamic.template {
                format!("{template:?}").hash(&mut hasher);
            }
        }
        for attributes in &self.definition_attributes {
            format!("{attributes:?}").hash(&mut hasher);
        }
        self.scope_dispatches.hash(&mut hasher);
        for write in &self.flag_writes {
            write.kind.hash(&mut hasher);
            write.name.hash(&mut hasher);
        }
        hasher.finish()
    }
}

/// Workspace-wide symbol index made from immutable file shards.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DefinitionPointer {
    file_id: SourceFileId,
    ordinal: usize,
    /// Priority-resolution result for this entry, tracked on the pointer so
    /// shards stay immutable and can be shared by `Arc` between the index and
    /// file states. Initialized from the shard definition's own flag.
    active: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceIndex {
    // Keep masked shards for cache reuse and descriptor changes, but do not
    // publish any of their symbols, references, or dynamic write sites.
    overrides: vfs::DirectoryOverrides,
    pub shards: BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    /// Nested so lookups probe with borrowed strings: kind spellings as written, folded
    /// names inside. Nested BTree iteration preserves the previous `(kind, name)` order.
    definitions: BTreeMap<Box<str>, BTreeMap<Box<str>, Vec<DefinitionPointer>>>,
    /// Only buckets containing generated names; membership probes avoid a full index walk.
    pattern_keys: BTreeSet<(Box<str>, Box<str>)>,
    dispatches: DispatchIndex,
    /// Lowercased dynamic kind -> write-site view for flag-style membership.
    flag_writes: BTreeMap<Box<str>, FlagWriteIndex>,
    /// Cached UTF-16 positions for files whose source text is not retained, such as Vanilla.
    pub position_ranges: PositionMap,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct DispatchIndex {
    sites: BTreeMap<(String, String), Vec<(SourceFileId, usize)>>,
    unavailable: BTreeSet<SourceFileId>,
}

impl DispatchIndex {
    fn insert(&mut self, shard: &FileIndexShard) {
        let Some(sites) = &shard.scope_dispatches else {
            self.unavailable.insert(shard.file_id);
            return;
        };
        for (ordinal, site) in sites.iter().enumerate() {
            self.sites
                .entry(site.target.clone())
                .or_default()
                .push((shard.file_id, ordinal));
        }
    }

    fn remove(&mut self, shard: &FileIndexShard) {
        self.unavailable.remove(&shard.file_id);
        for site in shard.scope_dispatches.iter().flatten() {
            if let Some(sites) = self.sites.get_mut(&site.target) {
                sites.retain(|(id, _)| *id != shard.file_id);
                if sites.is_empty() {
                    self.sites.remove(&site.target);
                }
            }
        }
    }
}

impl WorkspaceIndex {
    /// Reads the visible callers, including unsaved documents. A missing
    /// dispatch table in an older base cache cannot prove a unique source.
    pub fn scope_dispatches(
        &self,
        ir: &rules::ir::RulesIr,
        ty: rules::ir::TypeId,
        name: &str,
        overlays: &[Arc<hir::HirFile>],
        visible: impl Fn(SourceFileId) -> bool,
    ) -> Option<Vec<rules::ir::ScopeDispatch>> {
        if self.dispatches.unavailable.iter().any(|id| visible(*id)) {
            return None;
        }
        let ty = ir.type_info(ty);
        let target = (
            ir.strings().resolve(ty.name).to_owned(),
            ty.name_key(name).into_owned(),
        );
        let mut result = Vec::new();
        for &(id, ordinal) in self.dispatches.sites.get(&target).into_iter().flatten() {
            if visible(id) {
                result.push(
                    self.shard(id)?
                        .scope_dispatches
                        .as_ref()?
                        .get(ordinal)?
                        .clone(),
                );
            }
        }
        for file in overlays {
            result.extend(
                file.scope_dispatches()
                    .filter(|s| s.target == target)
                    .cloned(),
            );
        }
        Some(result)
    }

    /// Creates an empty index.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds an index from a complete set of file shards and derives lookup maps once.
    #[must_use]
    pub fn from_shards(shards: impl IntoIterator<Item: Into<Arc<FileIndexShard>>>) -> Self {
        match Self::from_shards_cancellable(shards, &WorkspaceScanToken::new()) {
            Ok(index) => index,
            Err(WorkspaceError::Cancelled) => {
                unreachable!("a fresh workspace scan token cannot be cancelled")
            }
            Err(_) => unreachable!("index construction has no other fallible operation"),
        }
    }

    /// Builds an index from a complete set of file shards, checking `cancellation` per shard.
    pub fn from_shards_cancellable(
        shards: impl IntoIterator<Item: Into<Arc<FileIndexShard>>>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Self, WorkspaceError> {
        Self::from_shards_in_layers(shards, vfs::DirectoryOverrides::default(), cancellation)
    }

    /// Directory replacements in the current layer configuration.
    #[must_use]
    pub fn directory_overrides(&self) -> &vfs::DirectoryOverrides {
        &self.overrides
    }

    /// Refresh the registration paths after a targeted file addition or
    /// removal. Rebuild the lookup buckets only for a visibility change.
    pub fn rebind_sources(
        &mut self,
        overrides: vfs::DirectoryOverrides,
        priorities: &BTreeMap<SourceFileId, u64>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Vec<SourceFileId>, WorkspaceError> {
        let changed = self
            .overrides
            .changed_visibility(&overrides)
            .collect::<Vec<_>>();
        self.overrides = overrides;
        if !changed.is_empty() {
            self.rebuild_maps_cancellable(cancellation)?;
            self.resolve_priorities_cancellable(priorities, cancellation)?;
        }
        Ok(changed)
    }

    /// Build only the lookup buckets visible under the selected descriptors.
    pub fn from_shards_in_layers(
        shards: impl IntoIterator<Item: Into<Arc<FileIndexShard>>>,
        overrides: vfs::DirectoryOverrides,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Self, WorkspaceError> {
        let mut index = Self {
            overrides,
            ..Self::default()
        };
        for shard in shards {
            cancellation.checkpoint()?;
            let shard = shard.into();
            index.shards.insert(shard.file_id, shard);
        }
        index.rebuild_maps_cancellable(cancellation)?;
        Ok(index)
    }

    /// Returns retained definitions for a kind/name with their live
    /// priority-resolution state from the pointer buckets.
    #[must_use]
    pub fn definitions_with_state(&self, kind: &str, name: &str) -> Vec<(&Definition, bool)> {
        self.definitions_with_state_iter(kind, name).collect()
    }

    /// Probes one symbol bucket without allocating a temporary candidate vector.
    pub fn definitions_with_state_iter<'a>(
        &'a self,
        kind: &str,
        name: &str,
    ) -> impl Iterator<Item = (&'a Definition, bool)> + 'a {
        self.definition_bucket(kind, name)
            .iter()
            .filter_map(|pointer| {
                self.definition_at(*pointer)
                    .map(|definition| (definition, pointer.active))
            })
    }

    /// Returns the pointer bucket for one `(kind, name)` without allocating a key.
    fn definition_bucket(&self, kind: &str, name: &str) -> &[DefinitionPointer] {
        self.definitions
            .get(kind)
            .and_then(|by_name| by_name.get(Self::lookup_name(name).as_ref()))
            .map_or(&[][..], |bucket| bucket.as_slice())
    }

    /// Returns all retained definitions for a kind/name, including shadowed ones.
    #[must_use]
    pub fn definitions(&self, kind: &str, name: &str) -> Vec<&Definition> {
        self.definition_bucket(kind, name)
            .iter()
            .filter_map(|pointer| self.definition_at(*pointer))
            .collect()
    }

    /// Returns the active definition for a kind/name, if one exists.
    #[must_use]
    pub fn active_definition(&self, kind: &str, name: &str) -> Option<&Definition> {
        let definitions = self.definitions_with_state(kind, name);
        let mut active = definitions
            .into_iter()
            .filter(|(_definition, is_active)| *is_active)
            .map(|(definition, _)| definition);
        let definition = active.next()?;
        active
            .all(|candidate| {
                candidate.file_id == definition.file_id && candidate.range == definition.range
            })
            .then_some(definition)
    }

    /// Iterates over all retained definitions in deterministic kind/name order.
    #[must_use = "iterate the retained definitions"]
    pub fn definitions_iter(&self) -> impl Iterator<Item = &Definition> {
        self.definitions
            .values()
            .flat_map(|by_name| by_name.values())
            .flatten()
            .filter_map(|pointer| self.definition_at(*pointer))
    }

    /// Retained semantic type names without walking every definition bucket.
    pub fn definition_kinds(&self) -> impl Iterator<Item = &str> {
        self.definitions.keys().map(AsRef::as_ref)
    }

    /// Iterates every retained definition pointer together with its resolution activity.
    ///
    /// Lets analysis layers build their own membership views (for example a per-revision
    /// `(kind, name)` set) in one pass instead of one bucket probe per query.
    #[must_use = "iterate the retained definition identities"]
    pub fn definition_identities(&self) -> impl Iterator<Item = (&Definition, bool)> {
        self.definitions
            .values()
            .flat_map(|by_name| by_name.values())
            .flatten()
            .filter_map(|pointer| {
                self.definition_at(*pointer)
                    .map(|definition| (definition, pointer.active))
            })
    }

    /// Generated-name definitions with the same live priority state as ordinary lookup.
    pub fn pattern_definition_identities(&self) -> impl Iterator<Item = (&Definition, bool)> {
        self.pattern_keys
            .iter()
            .flat_map(|(kind, name)| self.definitions_with_state_iter(kind, name))
    }

    /// Returns the name folding applied by definition lookups: symbol names are
    /// case-insensitive and fold to lowercase. Public so higher layers can precompute
    /// membership keys exactly as [`Self::definitions`] does.
    #[must_use]
    pub fn definition_name_key<'name>(&self, name: &'name str) -> std::borrow::Cow<'name, str> {
        Self::lookup_name(name)
    }

    /// Iterates over retained definitions of one exact kind without scanning unrelated symbols.
    #[must_use = "iterate the retained definitions"]
    pub fn definitions_for_kind<'index>(
        &'index self,
        kind: &str,
    ) -> impl Iterator<Item = &'index Definition> {
        let kind_bound: Box<str> = Box::from(kind);
        self.definitions
            .range(kind_bound..)
            .take_while(move |(candidate_kind, _)| candidate_kind.as_ref() == kind)
            .flat_map(|(_, by_name)| by_name.values())
            .flatten()
            .filter_map(|pointer| self.definition_at(*pointer))
    }

    /// Iterates over retained definitions of one exact kind together with their live
    /// priority-resolution state.
    #[must_use = "iterate the retained definitions"]
    pub fn definitions_for_kind_with_state<'index>(
        &'index self,
        kind: &str,
    ) -> impl Iterator<Item = (&'index Definition, bool)> {
        let kind_bound: Box<str> = Box::from(kind);
        self.definitions
            .range(kind_bound..)
            .take_while(move |(candidate_kind, _)| candidate_kind.as_ref() == kind)
            .flat_map(|(_, by_name)| by_name.values())
            .flatten()
            .filter_map(|pointer| {
                self.definition_at(*pointer)
                    .map(|definition| (definition, pointer.active))
            })
    }

    /// Iterates over one file's shard definitions in source order together with their live
    /// priority-resolution state.
    #[must_use = "iterate the retained definitions"]
    pub fn definitions_for_file_with_state(
        &self,
        file_id: SourceFileId,
    ) -> impl Iterator<Item = (&Definition, bool)> {
        self.shard(file_id).into_iter().flat_map(move |shard| {
            shard
                .definitions
                .iter()
                .enumerate()
                .map(move |(ordinal, definition)| {
                    let active = self
                        .definition_bucket(&definition.kind, &definition.name)
                        .iter()
                        .find(|pointer| pointer.file_id == file_id && pointer.ordinal == ordinal)
                        .is_some_and(|pointer| pointer.active);
                    (definition, active)
                })
        })
    }

    /// Returns the shard for a file.
    #[must_use]
    pub fn shard(&self, file_id: SourceFileId) -> Option<&FileIndexShard> {
        if self.overrides.hides_file(file_id) {
            return None;
        }
        self.shards.get(&file_id).map(Arc::as_ref)
    }

    /// Returns all references from a file.
    #[must_use]
    pub fn references(&self, file_id: SourceFileId) -> &[Reference] {
        self.shard(file_id)
            .map_or(&[], |shard| shard.references.as_slice())
    }

    /// Returns the template summary belonging to the uniquely active dynamic definition.
    #[must_use]
    pub fn active_dynamic_definition(
        &self,
        kind: &str,
        name: &str,
    ) -> Option<&DynamicDefinitionSummary> {
        let definition = self.active_definition(kind, name)?;
        self.shards
            .get(&definition.file_id)?
            .dynamic_definitions
            .iter()
            .find(|summary| {
                summary.definition_range == definition.range
                    && summary.kind.eq_ignore_ascii_case(kind)
                    && summary.name.eq_ignore_ascii_case(name)
            })
    }

    /// Returns the retained attribute-key summary belonging to the uniquely
    /// active definition, mirroring [`Self::active_dynamic_definition`].
    #[must_use]
    pub fn active_definition_attributes(
        &self,
        kind: &str,
        name: &str,
    ) -> Option<&DefinitionAttributes> {
        let definition = self.active_definition(kind, name)?;
        self.shards
            .get(&definition.file_id)?
            .definition_attributes
            .iter()
            .find(|attributes| {
                attributes.definition_range == definition.range
                    && attributes.kind.eq_ignore_ascii_case(kind)
                    && attributes.name.eq_ignore_ascii_case(name)
            })
    }

    /// Iterates over references from every retained file shard.
    #[must_use = "iterate the retained references"]
    pub fn references_iter(&self) -> impl Iterator<Item = (SourceFileId, &Reference)> {
        self.shards
            .values()
            .filter(|s| !self.overrides.hides_file(s.file_id))
            .flat_map(|shard| {
                shard
                    .references
                    .iter()
                    .map(|reference| (shard.file_id, reference))
            })
    }

    /// Returns a cached editor position for one indexed byte range, if available.
    #[must_use]
    pub fn position_for(&self, file_id: SourceFileId, range: TextRange) -> Option<PositionRange> {
        self.position_ranges
            .get((file_id, range))
            .copied()
            .or_else(|| {
                // Definition positions are persisted under the full declaration range,
                // while navigation targets its name. Reuse that position without
                // retaining a second entry for every definition in large caches.
                self.shard(file_id)?
                    .definitions
                    .iter()
                    .find_map(|definition| {
                        (definition.selection_range == range)
                            .then(|| {
                                self.position_ranges
                                    .get((file_id, definition.range))
                                    .copied()
                            })
                            .flatten()
                    })
            })
    }

    /// Returns all cached editor positions retained by this index.
    #[must_use]
    pub fn position_ranges(&self) -> &PositionMap {
        &self.position_ranges
    }

    /// Replaces cached editor positions for one source file.
    pub fn replace_position_ranges(
        &mut self,
        file_id: SourceFileId,
        positions: impl IntoIterator<Item = (TextRange, PositionRange)>,
    ) {
        self.position_ranges.replace_file(file_id, positions);
    }

    /// Replaces all cached editor positions.
    pub fn replace_all_position_ranges(&mut self, positions: impl Into<PositionMap>) {
        self.position_ranges = positions.into();
    }

    /// Removes cached editor positions for one source file.
    pub fn remove_position_ranges(&mut self, file_id: SourceFileId) {
        self.position_ranges.remove_file(file_id);
    }

    fn definition_at(&self, pointer: DefinitionPointer) -> Option<&Definition> {
        self.shards
            .get(&pointer.file_id)?
            .definitions
            .get(pointer.ordinal)
    }

    /// Replaces one shard and updates only lookup buckets touched by that file.
    pub fn replace_shard(&mut self, shard: FileIndexShard) {
        self.replace_shard_entries(Arc::new(shard));
    }

    /// Removes a file shard and updates only lookup buckets touched by that file.
    pub fn remove_shard(&mut self, file_id: SourceFileId) {
        let affected = self.remove_shard_entries(file_id);
        self.sort_definition_buckets(&affected);
    }

    pub fn remove_shard_resolved(
        &mut self,
        file_id: SourceFileId,
        priorities: &BTreeMap<SourceFileId, u64>,
    ) {
        let affected = self.remove_shard_entries(file_id);
        self.resolve_definition_buckets(&affected, priorities);
    }

    pub fn resolve_priorities(&mut self, priorities: &BTreeMap<SourceFileId, u64>) {
        match self.resolve_priorities_cancellable(priorities, &WorkspaceScanToken::new()) {
            Ok(()) => {}
            Err(WorkspaceError::Cancelled) => {
                unreachable!("a fresh workspace scan token cannot be cancelled")
            }
            Err(_) => unreachable!("priority resolution has no other fallible operation"),
        }
    }

    pub fn resolve_priorities_cancellable(
        &mut self,
        priorities: &BTreeMap<SourceFileId, u64>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), WorkspaceError> {
        for by_name in self.definitions.values_mut() {
            for values in by_name.values_mut() {
                cancellation.checkpoint()?;
                Self::resolve_pointer_bucket(values, &self.shards, priorities);
            }
        }
        Ok(())
    }

    pub fn replace_shard_resolved(
        &mut self,
        shard: Arc<FileIndexShard>,
        priorities: &BTreeMap<SourceFileId, u64>,
    ) {
        let affected = self.replace_shard_entries(shard);
        self.resolve_definition_buckets(&affected, priorities);
    }

    /// Applies a symbol-fact replay with unchanged file priorities.
    /// Reference-only changes preserve resolved definition buckets; changed
    /// symbol facts update only their buckets and rebuild the flag-write view.
    pub fn replace_replayed_shards_cancellable(
        &mut self,
        shards: impl IntoIterator<Item = Arc<FileIndexShard>>,
        priorities: &BTreeMap<SourceFileId, u64>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), WorkspaceError> {
        let mut flags_changed = false;
        for shard in shards {
            cancellation.checkpoint()?;
            let previous = self.shards.get(&shard.file_id);
            if previous.is_some_and(|previous| Arc::ptr_eq(previous, &shard)) {
                continue;
            }
            flags_changed |=
                previous.is_none_or(|previous| previous.flag_writes != shard.flag_writes);
            if previous.is_some_and(|previous| previous.same_symbol_facts(&shard)) {
                // Definition ordinals and resolved activity remain valid.
                self.remove_position_ranges(shard.file_id);
                self.shards.insert(shard.file_id, shard);
            } else {
                self.replace_shard_resolved(shard, priorities);
            }
        }
        if flags_changed {
            self.flag_writes.clear();
            for shard in self.shards.values() {
                cancellation.checkpoint()?;
                if self.overrides.hides_file(shard.file_id) {
                    continue;
                }
                for write in &shard.flag_writes {
                    self.flag_writes
                        .entry(Box::from(write.kind.to_ascii_lowercase()))
                        .or_default()
                        .record(&write.name);
                }
            }
        }
        Ok(())
    }

    fn replace_shard_entries(&mut self, shard: Arc<FileIndexShard>) -> Vec<(Box<str>, Box<str>)> {
        let file_id = shard.file_id;
        let mut affected = self.remove_shard_entries(file_id);
        if self.overrides.hides_file(file_id) {
            self.shards.insert(file_id, shard);
            return affected;
        }
        self.dispatches.insert(&shard);
        for (ordinal, definition) in shard.definitions.iter().enumerate() {
            let key = self.definition_key(definition);
            if definition.name.contains('$') {
                self.pattern_keys.insert(key.clone());
            }
            self.definitions
                .entry(key.0.clone())
                .or_default()
                .entry(key.1.clone())
                .or_default()
                .push(DefinitionPointer {
                    file_id,
                    ordinal,
                    active: definition.active,
                });
            affected.push(key);
        }
        self.shards.insert(file_id, shard);
        affected.sort();
        affected.dedup();
        self.sort_definition_buckets(&affected);
        affected
    }

    fn remove_shard_entries(&mut self, file_id: SourceFileId) -> Vec<(Box<str>, Box<str>)> {
        self.remove_position_ranges(file_id);
        let Some(previous) = self.shards.remove(&file_id) else {
            return Vec::new();
        };
        self.dispatches.remove(&previous);
        let mut affected = previous
            .definitions
            .iter()
            .map(|definition| self.definition_key(definition))
            .collect::<Vec<_>>();
        affected.sort();
        affected.dedup();
        for key in &affected {
            let remove_bucket = self
                .definitions
                .get_mut(key.0.as_ref())
                .and_then(|by_name| by_name.get_mut(key.1.as_ref()))
                .is_some_and(|definitions| {
                    definitions.retain(|definition| definition.file_id != file_id);
                    definitions.is_empty()
                });
            if remove_bucket && let Some(by_name) = self.definitions.get_mut(key.0.as_ref()) {
                by_name.remove(key.1.as_ref());
                self.pattern_keys.remove(key);
                if by_name.is_empty() {
                    self.definitions.remove(key.0.as_ref());
                }
            }
        }
        affected
    }

    fn resolve_definition_buckets(
        &mut self,
        keys: &[(Box<str>, Box<str>)],
        priorities: &BTreeMap<SourceFileId, u64>,
    ) {
        for key in keys {
            if let Some(values) = self
                .definitions
                .get_mut(key.0.as_ref())
                .and_then(|by_name| by_name.get_mut(key.1.as_ref()))
            {
                Self::resolve_pointer_bucket(values, &self.shards, priorities);
            }
        }
    }

    fn resolve_pointer_bucket(
        values: &mut [DefinitionPointer],
        shards: &BTreeMap<SourceFileId, Arc<FileIndexShard>>,
        priorities: &BTreeMap<SourceFileId, u64>,
    ) {
        // Most symbols have one owner. No priority comparison or allocation
        // is needed for that bucket, even when the index has millions of names.
        if let [pointer] = values {
            if shards
                .get(&pointer.file_id)
                .and_then(|shard| shard.definitions.get(pointer.ordinal))
                .is_some()
            {
                pointer.active = true;
            }
            return;
        }
        let Some(highest) = values
            .iter()
            .map(|pointer| priorities.get(&pointer.file_id).copied().unwrap_or(0))
            .max()
        else {
            return;
        };
        for pointer in values.iter_mut() {
            if shards
                .get(&pointer.file_id)
                .and_then(|shard| shard.definitions.get(pointer.ordinal))
                .is_some()
            {
                pointer.active = priorities.get(&pointer.file_id).copied().unwrap_or(0) == highest;
            }
        }
        values.sort_by_key(|pointer| (!pointer.active, pointer.file_id));
    }

    fn sort_definition_buckets(&mut self, keys: &[(Box<str>, Box<str>)]) {
        for key in keys {
            if let Some(values) = self
                .definitions
                .get_mut(key.0.as_ref())
                .and_then(|by_name| by_name.get_mut(key.1.as_ref()))
            {
                values.sort_by_key(|pointer| (!pointer.active, pointer.file_id));
            }
        }
    }

    fn rebuild_maps_cancellable(
        &mut self,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), WorkspaceError> {
        self.definitions.clear();
        self.pattern_keys.clear();
        self.dispatches = DispatchIndex::default();
        self.flag_writes.clear();
        for (file_id, shard) in &self.shards {
            cancellation.checkpoint()?;
            if self.overrides.hides_file(*file_id) {
                continue;
            }
            self.dispatches.insert(shard);
            for (ordinal, definition) in shard.definitions.iter().enumerate() {
                cancellation.checkpoint()?;
                let (kind_key, name_key) = self.definition_key(definition);
                if definition.name.contains('$') {
                    self.pattern_keys
                        .insert((kind_key.clone(), name_key.clone()));
                }
                self.definitions
                    .entry(kind_key)
                    .or_default()
                    .entry(name_key)
                    .or_default()
                    .push(DefinitionPointer {
                        file_id: *file_id,
                        ordinal,
                        active: definition.active,
                    });
            }
            for write in &shard.flag_writes {
                self.flag_writes
                    .entry(Box::from(write.kind.to_ascii_lowercase()))
                    .or_default()
                    .record(&write.name);
            }
        }
        for by_name in self.definitions.values_mut() {
            for values in by_name.values_mut() {
                cancellation.checkpoint()?;
                values.sort_by_key(|pointer| (!pointer.active, pointer.file_id));
            }
        }
        Ok(())
    }

    /// Returns how a name relates to one dynamic kind's indexed write sites.
    ///
    /// Kinds without any indexed write answer `Unknown`; callers that know the
    /// kind from rule data combine this with their own seeds (for example the
    /// engine-defined flag whitelist) before rejecting a name.
    #[must_use]
    pub fn flag_write_membership(&self, kind: &str, member: &str) -> FlagWriteMembership {
        self.flag_writes
            .get(kind.to_ascii_lowercase().as_str())
            .map_or(FlagWriteMembership::Unknown, |view| view.membership(member))
    }

    /// Per-kind write-site view, for callers that enumerate the known names
    /// (completion) instead of probing one member's membership.
    #[must_use]
    pub fn flag_write_index(&self, kind: &str) -> Option<&FlagWriteIndex> {
        self.flag_writes.get(kind.to_ascii_lowercase().as_str())
    }
}

impl WorkspaceIndex {
    fn lookup_name(name: &str) -> std::borrow::Cow<'_, str> {
        if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(name.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(name)
        }
    }

    fn definition_key(&self, definition: &Definition) -> (Box<str>, Box<str>) {
        let folded = Self::lookup_name(&definition.name);
        (
            Box::from(definition.kind.as_ref()),
            Box::from(folded.as_ref()),
        )
    }
}

#[cfg(test)]
mod pattern_tests {
    use super::*;

    fn shard(id: u64, names: &[&str]) -> FileIndexShard {
        let file_id = SourceFileId::new(id);
        FileIndexShard {
            file_id,
            definitions: names
                .iter()
                .enumerate()
                .map(|(i, name)| Definition {
                    kind: "flag".into(),
                    name: (*name).into(),
                    file_id,
                    range: TextRange::empty(i as u32),
                    selection_range: TextRange::empty(i as u32),
                    active: true,
                })
                .collect(),
            references: vec![],
            dynamic_definitions: vec![],
            definition_attributes: vec![],
            scope_dispatches: Some(Box::default()),
            flag_writes: vec![],
            syntax_error_count: 0,
            reference_coverage_known: true,
        }
    }
    fn assert_equivalent(index: &WorkspaceIndex) {
        let expected = index
            .definition_identities()
            .filter(|(d, _)| d.name.contains('$'))
            .collect::<Vec<_>>();
        assert_eq!(
            index.pattern_definition_identities().collect::<Vec<_>>(),
            expected
        );
    }
    #[test]
    fn generated_buckets_follow_replacement_removal_and_priority_resolution() {
        let mut index = WorkspaceIndex::from_shards([
            shard(1, &["plain", "FLAG_$who$", "last"]),
            shard(2, &["flag_$who$", "other_$id$"]),
        ]);
        let priorities = BTreeMap::from([(SourceFileId::new(1), 1), (SourceFileId::new(2), 2)]);
        assert_equivalent(&index);
        index.resolve_priorities(&priorities);
        assert_equivalent(&index);
        index.replace_shard_resolved(Arc::new(shard(2, &["ordinary", "new_$id$"])), &priorities);
        assert_equivalent(&index);
        index.remove_shard_resolved(SourceFileId::new(1), &priorities);
        assert_equivalent(&index);
        index.replace_shard(shard(2, &["ordinary"]));
        assert_equivalent(&index);
        assert!(index.pattern_definition_identities().next().is_none());
    }
}
