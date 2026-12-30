//! Per-file shards and deterministic workspace symbol lookup.

mod names;
mod positions;
mod previews;
mod summaries;
mod updates;

use names::DefinitionNames;

pub use positions::{PositionMap, PositionMapIter};

pub use previews::{LocalisationPreviewMap, LocalisationPreviewMapIter};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use text::{PositionRange, TextRange};

use hir::{DefinitionAttributes, Template};
use vfs::{
    LocalisationPreview, SourceFileId, WorkspaceError, WorkspaceScanToken,
    preview_language_is_target,
};

/// Identity of the ordered names of one exact kind. A weak pointer keeps
/// allocation identity unique without retaining any old buckets. All writes
/// use `Arc::make_mut`, so even a sole writer dissociates existing weak handles.
#[derive(Clone, Debug, Default)]
pub struct DefinitionNameVersion(std::sync::Weak<DefinitionNames>);

impl DefinitionNameVersion {
    /// True only for two live views of the same immutable name map.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0) && self.0.strong_count() != 0
    }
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
    // Count sites, not files. Removing one shard must leave duplicate
    // literals and equivalent parameterized names from other shards intact.
    literals: BTreeMap<Box<str>, usize>,
    patterns: BTreeMap<(Box<str>, Box<str>), usize>,
    open: usize,
}

enum WriteName<'a> {
    Literal(std::borrow::Cow<'a, str>),
    Pattern((Box<str>, Box<str>)),
    Open,
}

fn write_name(name: &str) -> WriteName<'_> {
    let lowered = WorkspaceIndex::lookup_name(name);
    let Some((prefix, rest)) = lowered.split_once('$') else {
        return WriteName::Literal(lowered);
    };
    let suffix = rest.rsplit('$').next().unwrap_or_default();
    if prefix.is_empty() && suffix.is_empty() {
        // A fully parameterized name makes every member reachable.
        WriteName::Open
    } else {
        WriteName::Pattern((Box::from(prefix), Box::from(suffix)))
    }
}

impl FlagWriteIndex {
    /// Membership of one name against this view; identical semantics to
    /// [`WorkspaceIndex::flag_write_membership`], usable for views the
    /// analysis layer folds from open overlays.
    #[must_use]
    pub fn membership(&self, member: &str) -> FlagWriteMembership {
        if self.open != 0 {
            return FlagWriteMembership::Open;
        }
        let lowered = WorkspaceIndex::lookup_name(member);
        if self.literals.contains_key(lowered.as_ref()) {
            return FlagWriteMembership::Literal;
        }
        if self.patterns.keys().any(|(prefix, suffix)| {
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
        match write_name(name) {
            WriteName::Literal(key) => {
                *self
                    .literals
                    .entry(key.into_owned().into_boxed_str())
                    .or_default() += 1
            }
            WriteName::Pattern(key) => *self.patterns.entry(key).or_default() += 1,
            WriteName::Open => self.open += 1,
        }
    }

    fn remove(&mut self, name: &str) {
        fn decrement<K: Ord + std::borrow::Borrow<Q>, Q: Ord + ?Sized>(
            counts: &mut BTreeMap<K, usize>,
            key: &Q,
        ) {
            if let Some(count) = counts.get_mut(key) {
                *count -= 1;
                if *count == 0 {
                    counts.remove(key);
                }
            }
        }
        match write_name(name) {
            WriteName::Literal(key) => decrement(&mut self.literals, key.as_ref()),
            WriteName::Pattern(key) => decrement(&mut self.patterns, &key),
            WriteName::Open => self.open = self.open.saturating_sub(1),
        }
    }

    fn is_empty(&self) -> bool {
        self.open == 0 && self.literals.is_empty() && self.patterns.is_empty()
    }

    /// Lowercased literal write names recorded for this kind, in lexical
    /// order. Pattern templates render at runtime and cannot be enumerated;
    /// callers that need those spellings should complete the prefix instead.
    pub fn literal_names(&self) -> impl Iterator<Item = &str> {
        self.literals.keys().map(Box::as_ref)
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

    /// State exported to other files' diagnostics. Keep the fields here
    /// aligned with the overlay projection in `contribution_from_hir`.
    /// References, file IDs and ordinary definition positions are local.
    #[must_use]
    pub fn contribution_fingerprint(&self) -> u64 {
        hash_contribution(
            self.definitions
                .iter()
                .map(|d| (d.kind.as_ref(), d.name.as_ref(), d.active)),
            &self.dynamic_definitions,
            &self.definition_attributes,
            self.scope_dispatches.as_deref().map(<[_]>::iter),
            self.flag_writes
                .iter()
                .map(|w| (w.kind.as_ref(), w.name.as_ref())),
        )
    }
}

// Both resident shards and overlays feed this function. Some inputs
// are filtered streams: include their length without collecting them.
pub(crate) fn hash_contribution<'a>(
    definitions: impl Iterator<Item = (&'a str, &'a str, bool)>,
    dynamic_definitions: &[DynamicDefinitionSummary],
    attributes: &[DefinitionAttributes],
    dispatches: Option<impl Iterator<Item = &'a rules::ir::ScopeDispatch>>,
    writes: impl Iterator<Item = (&'a str, &'a str)>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    fn hash_rows<T: Hash>(rows: impl Iterator<Item = T>, hasher: &mut impl Hasher) {
        let mut count = 0usize;
        for row in rows {
            row.hash(hasher);
            count += 1;
        }
        count.hash(hasher);
    }

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hash_rows(definitions, &mut hasher);
    dynamic_definitions.len().hash(&mut hasher);
    for dynamic in dynamic_definitions {
        dynamic.kind.hash(&mut hasher);
        dynamic.name.hash(&mut hasher);
        dynamic.parameters.len().hash(&mut hasher);
        for parameter in &dynamic.parameters {
            parameter.name.hash(&mut hasher);
            parameter.required.hash(&mut hasher);
        }
        // Include both representations, even for trees without source text.
        dynamic.template.hash(&mut hasher);
    }
    attributes.hash(&mut hasher);
    dispatches.is_some().hash(&mut hasher);
    if let Some(dispatches) = dispatches {
        hash_rows(dispatches, &mut hasher);
    }
    hash_rows(writes, &mut hasher);
    hasher.finish()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DefinitionPointer {
    file_id: SourceFileId,
    /// The low bit stores live activity without adding a padded word to
    /// every pointer. Ordinals index a Vec<Definition>, whose allocation
    /// is limited to isize::MAX bytes, and Definition is non-zero-sized.
    slot: usize,
}

impl DefinitionPointer {
    fn new(file_id: SourceFileId, ordinal: usize, active: bool) -> Self {
        debug_assert!(ordinal <= isize::MAX as usize);
        Self {
            file_id,
            slot: (ordinal << 1) | usize::from(active),
        }
    }

    fn ordinal(self) -> usize {
        self.slot >> 1
    }

    fn active(self) -> bool {
        self.slot & 1 != 0
    }

    fn set_active(&mut self, active: bool) {
        self.slot = (self.slot & !1) | usize::from(active);
    }
}

/// Workspace-wide symbol index made from immutable file shards.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceIndex {
    // Keep masked shards for cache reuse and descriptor changes, but do not
    // publish any of their symbols, references, or dynamic write sites.
    overrides: vfs::DirectoryOverrides,
    pub shards: BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    /// Nested so lookups probe with borrowed strings: kind spellings as written, folded
    /// names inside. Nested BTree iteration preserves the previous `(kind, name)` order.
    /// A disk candidate shares unchanged kinds with the reader's snapshot. Updating
    /// an event must not copy all localisation names or their priority information.
    definitions: BTreeMap<Box<str>, Arc<DefinitionNames>>,
    /// Only buckets containing generated names; membership probes avoid a full index walk.
    pattern_keys: BTreeSet<(Box<str>, Box<str>)>,
    dispatches: DispatchIndex,
    summaries: summaries::SummaryOrders,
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
            let sites = self.sites.entry(site.target.clone()).or_default();
            // In a bulk build shards arrive in file order. Replaying a
            // lower-numbered file must preserve that same caller order,
            // including multiple calls from a single source.
            let entry = (shard.file_id, ordinal);
            if sites.last().is_some_and(|&(id, _)| id > shard.file_id) {
                let at = sites.partition_point(|&(id, _)| id <= shard.file_id);
                sites.insert(at, entry);
            } else {
                sites.push(entry);
            }
        }
    }

    fn remove(&mut self, shard: &FileIndexShard) {
        self.unavailable.remove(&shard.file_id);
        for site in shard.scope_dispatches.iter().flatten() {
            if let Some(sites) = self.sites.get_mut(&site.target) {
                let start = sites.partition_point(|&(id, _)| id < shard.file_id);
                let count = sites[start..].partition_point(|&(id, _)| id == shard.file_id);
                sites.drain(start..start + count);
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
            result.extend(file.scope_dispatches_for(&target).cloned());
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

    /// Refresh registration paths after a file addition, removal or mask
    /// change. Layer priorities for existing files must remain unchanged.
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
        cancellation.checkpoint()?;
        self.overrides = overrides;
        if !changed.is_empty() {
            self.update_visibility(&changed, priorities, cancellation)?;
        }
        Ok(changed)
    }

    /// Build only the lookup buckets visible under the selected descriptors.
    pub fn from_shards_in_layers(
        shards: impl IntoIterator<Item: Into<Arc<FileIndexShard>>>,
        overrides: vfs::DirectoryOverrides,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Self, WorkspaceError> {
        Self::build_shards(shards, overrides, None, cancellation)
    }

    /// Install visible definitions with the final layer priorities. The
    /// input flags still determine the order of ties within a single file.
    pub fn from_shards_in_layers_resolved(
        shards: impl IntoIterator<Item: Into<Arc<FileIndexShard>>>,
        overrides: vfs::DirectoryOverrides,
        priorities: &BTreeMap<SourceFileId, u64>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<Self, WorkspaceError> {
        Self::build_shards(shards, overrides, Some(priorities), cancellation)
    }

    fn build_shards(
        shards: impl IntoIterator<Item: Into<Arc<FileIndexShard>>>,
        overrides: vfs::DirectoryOverrides,
        priorities: Option<&BTreeMap<SourceFileId, u64>>,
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
        index.rebuild_maps_cancellable(priorities, cancellation)?;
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
                    .map(|definition| (definition, pointer.active()))
            })
    }

    /// Returns the pointer bucket for one `(kind, name)` without allocating a key.
    fn definition_bucket(&self, kind: &str, name: &str) -> &[DefinitionPointer] {
        self.definitions
            .get(kind)
            .and_then(|by_name| by_name.get(Self::lookup_name(name).as_ref()))
            .unwrap_or_default()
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

    /// Per-kind identities for validating derived name lists after disk edits.
    pub fn definition_name_versions(&self) -> impl Iterator<Item = (&str, DefinitionNameVersion)> {
        self.definitions
            .iter()
            .map(|(kind, names)| (kind.as_ref(), DefinitionNameVersion(Arc::downgrade(names))))
    }

    /// Counts published declarations, including duplicates and shadowed files,
    /// without dereferencing every pointer into the source-file map. Directory
    /// overrides have already been applied when constructing these buckets.
    pub fn definition_counts(&self) -> impl Iterator<Item = (&str, usize)> {
        self.definitions
            .iter()
            .map(|(kind, names)| (kind.as_ref(), names.count()))
    }

    /// Ascending, ASCII-folded names of one exact kind, starting at a folded
    /// lower bound. Each bucket appears once, regardless of how many files
    /// or languages define it. Reading names does not touch the file shards.
    pub fn definition_names_from<'a>(
        &'a self,
        kind: &str,
        lower: &str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.definition_groups_from(kind, lower)
            .map(|(name, _)| name)
    }

    /// As in [`Self::definition_names_from`], with the original spellings and
    /// declarations available on demand. Skipping a name never loads its shards.
    pub fn definition_groups_from<'a>(
        &'a self,
        kind: &str,
        lower: &str,
    ) -> impl Iterator<Item = (&'a str, impl Iterator<Item = &'a Definition> + 'a)> + 'a {
        self.definitions
            .get(kind)
            .map(|names| names.range_from(lower))
            .into_iter()
            .flatten()
            .map(|(name, pointers)| {
                let definitions = pointers
                    .iter()
                    .filter_map(|pointer| self.definition_at(*pointer));
                (name, definitions)
            })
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
                    .map(|definition| (definition, pointer.active()))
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
        self.definitions
            .get(kind)
            .into_iter()
            .flat_map(|by_name| by_name.values())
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
        self.definitions
            .get(kind)
            .into_iter()
            .flat_map(|by_name| by_name.values())
            .flatten()
            .filter_map(|pointer| {
                self.definition_at(*pointer)
                    .map(|definition| (definition, pointer.active()))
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
                        .find(|pointer| pointer.file_id == file_id && pointer.ordinal() == ordinal)
                        .is_some_and(|pointer| pointer.active());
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
        self.templates_at(self.shards.get(&definition.file_id)?, definition.range)
            .find(|summary| {
                summary.kind.eq_ignore_ascii_case(kind) && summary.name.eq_ignore_ascii_case(name)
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
        self.attributes_at(self.shards.get(&definition.file_id)?, definition.range)
            .find(|attributes| {
                attributes.kind.eq_ignore_ascii_case(kind)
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
            .get(pointer.ordinal())
    }

    /// Returns how a name relates to one dynamic kind's indexed write sites.
    ///
    /// Kinds without any indexed write answer `Unknown`; callers that know the
    /// kind from rule data combine this with their own seeds (for example the
    /// engine-defined flag whitelist) before rejecting a name.
    #[must_use]
    pub fn flag_write_membership(&self, kind: &str, member: &str) -> FlagWriteMembership {
        self.flag_write_index(kind)
            .map_or(FlagWriteMembership::Unknown, |view| view.membership(member))
    }

    /// Per-kind write-site view, for callers that enumerate the known names
    /// (completion) instead of probing one member's membership.
    #[must_use]
    pub fn flag_write_index(&self, kind: &str) -> Option<&FlagWriteIndex> {
        self.flag_writes.get(Self::lookup_name(kind).as_ref())
    }
}

impl WorkspaceIndex {
    pub(crate) fn lookup_name(name: &str) -> std::borrow::Cow<'_, str> {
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
            folded.into_owned().into_boxed_str(),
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

    #[test]
    fn contribution_tracks_source_less_templates_and_scope_captures() {
        use rules::template::{TemplateFragment, TemplateItem, TemplateToken};
        let mut file = shard(1, &[]);
        let range = TextRange::empty(0);
        let template = Template {
            source: "".into(),
            kind: "effect".into(),
            name: "test".into(),
            definition_range: range,
            body_range: range,
            items: Arc::from([]),
            program: Arc::default(),
        };
        file.dynamic_definitions.push(DynamicDefinitionSummary {
            kind: template.kind.clone(),
            name: template.name.clone(),
            definition_range: range,
            parameters: Vec::new(),
            template: Some(Arc::new(template)),
        });
        let empty = file.contribution_fingerprint();
        let body = Arc::make_mut(file.dynamic_definitions[0].template.as_mut().unwrap());
        body.items = Arc::from([TemplateItem::BareValue(TemplateToken {
            range,
            quoted: false,
            fragments: vec![TemplateFragment::Literal("yes".into())],
        })]);
        let tree = file.contribution_fingerprint();
        assert_ne!(tree, empty);
        let body = Arc::make_mut(file.dynamic_definitions[0].template.as_mut().unwrap());
        Arc::make_mut(&mut body.program)
            .parameters
            .insert("param".into());
        assert_ne!(file.contribution_fingerprint(), tree);

        file.definition_attributes.push(DefinitionAttributes {
            kind: "target".into(),
            name: "test".into(),
            definition_range: range,
            attribute_keys: Vec::new(),
            subtypes: Vec::new(),
            capture: None,
        });
        let before = file.contribution_fingerprint();
        file.definition_attributes[0].capture = Some(Arc::new(rules::ir::ScopeCapture {
            scope: "country".into(),
            receiver: None,
        }));
        assert_ne!(file.contribution_fingerprint(), before);
        assert_eq!(
            file.contribution_fingerprint(),
            file.clone().contribution_fingerprint()
        );
    }

    #[test]
    fn summary_ranges_match_linear_search_across_replacements_and_ties() {
        let mut index = WorkspaceIndex::empty();
        for (len, shuffled) in [(96, true), (64, false), (7, true), (0, false), (80, true)] {
            let mut file = shard(3, &[]);
            for i in 0..len {
                let offset = if shuffled { (i * 13) % len } else { i };
                let range = TextRange::empty(2 * (offset / 3));
                file.definition_attributes.push(DefinitionAttributes {
                    kind: "event".into(),
                    name: i.to_string(),
                    definition_range: range,
                    attribute_keys: Vec::new(),
                    subtypes: Vec::new(),
                    capture: None,
                });
                file.dynamic_definitions.push(DynamicDefinitionSummary {
                    kind: "effect".into(),
                    name: i.to_string(),
                    definition_range: range,
                    parameters: Vec::new(),
                    template: None,
                });
            }
            let rebuilt = WorkspaceIndex::from_shards([file.clone()]);
            index.replace_shard(file.clone());
            assert_eq!(index, rebuilt);
            let current = index.shard(file.file_id).unwrap();
            for offset in 0..=len {
                let range = TextRange::empty(offset);
                assert!(
                    index.attributes_at(current, range).eq(file
                        .definition_attributes
                        .iter()
                        .filter(|a| a.definition_range == range))
                );
                assert!(
                    index.templates_at(current, range).eq(file
                        .dynamic_definitions
                        .iter()
                        .filter(|a| a.definition_range == range))
                );
            }
        }
        index.remove_shard(SourceFileId::new(3));
        assert_eq!(index, WorkspaceIndex::empty());
    }

    fn assert_equivalent(index: &WorkspaceIndex) {
        let mut counts = BTreeMap::new();
        for definition in index.definitions_iter() {
            *counts.entry(definition.kind.as_ref()).or_insert(0usize) += 1;
        }
        assert_eq!(
            index.definition_counts().collect::<BTreeMap<_, _>>(),
            counts
        );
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
    fn active_name_groups_match_sorted_spellings_with_filtered_and_inactive_sources() {
        let mut first = shard(3, &["Ab", "ab", "0", "a", "A", "Ab", "中文", "ß", "Ä"]);
        first.definitions[2].active = false;
        let second = shard(9, &["AB", "A", "a", "AA", "中文", "ä", "AB", "a\0", "🙂"]);
        let index = WorkspaceIndex::from_shards([first, second]);
        for hidden in [None, Some(3), Some(9)] {
            for sensitive in [false, true] {
                let visible = |id: SourceFileId| Some(id.get()) != hidden;
                let mut expected = index
                    .definitions_for_kind_with_state("flag")
                    .filter(|(d, live)| *live && visible(d.file_id))
                    .map(|(d, _)| d.name.as_ref())
                    .collect::<Vec<&str>>();
                if sensitive {
                    expected.sort_by_key(|s| (s.to_ascii_lowercase(), *s));
                    expected.dedup();
                } else {
                    expected.sort_by_key(|s| s.to_ascii_lowercase());
                    expected.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
                }
                let mut visited = BTreeSet::new();
                let actual = index.active_definition_names("flag", sensitive, |id| {
                    assert!(visited.insert(id), "a source was checked twice");
                    visible(id)
                });
                assert_eq!(actual, expected);
            }
        }
        assert!(
            index
                .active_definition_names("absent", true, |_| unreachable!())
                .is_empty()
        );
    }

    #[test]
    fn changing_activity_never_changes_the_shard_ordinal() {
        for ordinal in [
            0,
            1,
            65_536,
            (isize::MAX as usize) / size_of::<Definition>(),
        ] {
            let mut pointer = DefinitionPointer::new(SourceFileId::new(42), ordinal, false);
            assert!(!pointer.active());
            for state in [true, true, false, false, true] {
                pointer.set_active(state);
                assert_eq!(pointer.active(), state);
                assert_eq!(pointer.ordinal(), ordinal);
            }
        }
    }

    #[test]
    fn resolved_bulk_build_preserves_bucket_order_activity_and_cancellation() {
        let shards = (0..15)
            .rev()
            .map(|file| {
                let mut shard = shard(
                    file,
                    &["xx", "XX", "xX", "yy", "a_$DEF$", "xx", "YY", "中文"],
                );
                for (i, definition) in shard.definitions.iter_mut().enumerate() {
                    definition.active = !(i as u64 + file).is_multiple_of(3);
                    if i == 3 || i == 5 {
                        definition.kind = "event".into();
                    }
                }
                Arc::new(shard)
            })
            .collect::<Vec<_>>();
        let listing = vfs::DirectoryOverrides::default();
        for priorities in [
            BTreeMap::new(),
            (0..12).map(|i| (SourceFileId::new(i), i % 4)).collect(),
            BTreeMap::from([(SourceFileId::new(2), 1), (SourceFileId::new(13), 1)]),
        ] {
            let mut original = WorkspaceIndex::from_shards(shards.iter().cloned());
            original.resolve_priorities(&priorities);
            let combined = WorkspaceIndex::from_shards_in_layers_resolved(
                shards.iter().cloned(),
                listing.clone(),
                &priorities,
                &WorkspaceScanToken::new(),
            )
            .unwrap();
            assert_eq!(combined, original);
            assert_equivalent(&combined);
            assert!(matches!(
                WorkspaceIndex::from_shards_in_layers_resolved(
                    shards.iter().cloned(),
                    listing.clone(),
                    &priorities,
                    &WorkspaceScanToken::cancel_after(20)
                ),
                Err(WorkspaceError::Cancelled)
            ));
        }
    }

    #[test]
    fn replayed_callers_have_the_same_order_as_a_fresh_build() {
        let caller = |id, count| {
            let mut file = shard(id, &["owner"]);
            let call = rules::ir::ScopeDispatch {
                target: ("event".into(), "called.1".into()),
                subtype: None,
                root: rules::ir::CallerRoot::Unknown,
            };
            file.scope_dispatches = Some(vec![call; count].into_boxed_slice());
            Arc::new(file)
        };
        let mut index = WorkspaceIndex::from_shards([caller(4, 3), caller(1, 1), caller(2, 2)]);
        let before = index.clone();
        let priorities = BTreeMap::new();
        index
            .replace_replayed_shards_cancellable(
                [caller(2, 1), caller(1, 4)],
                &priorities,
                &WorkspaceScanToken::new(),
            )
            .unwrap();
        assert_eq!(
            index,
            WorkspaceIndex::from_shards([caller(1, 4), caller(2, 1), caller(4, 3)])
        );
        assert_eq!(
            before,
            WorkspaceIndex::from_shards([caller(1, 1), caller(2, 2), caller(4, 3)])
        );
        index.remove_shard(SourceFileId::new(1));
        assert_eq!(
            index,
            WorkspaceIndex::from_shards([caller(2, 1), caller(4, 3)])
        );
    }

    #[test]
    fn definition_names_are_sorted_unique_and_start_at_a_folded_bound() {
        let index = WorkspaceIndex::from_shards([
            shard(1, &["ALPHA", "BETA", "beta", "中文"]),
            shard(2, &["Alpha", "BETTER", "Gamma"]),
        ]);
        let names = |start: &str| {
            index
                .definition_names_from("flag", start)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(""), ["alpha", "beta", "better", "gamma", "中文"]);
        assert_eq!(names("beta"), ["beta", "better", "gamma", "中文"]);
        assert_eq!(names("betb"), ["better", "gamma", "中文"]);
        assert_eq!(index.definition_names_from("other", "").count(), 0);
        assert_eq!(index.definition_counts().collect::<Vec<_>>(), [("flag", 7)]);
    }

    #[test]
    fn disk_candidates_share_untouched_kinds_and_isolate_priority_updates() {
        let mut events = shard(2, &["e.1"]);
        events.definitions[0].kind = "event".into();
        let mut other_events = shard(3, &["E.1"]);
        other_events.definitions[0].kind = "event".into();
        let mut index = WorkspaceIndex::from_shards([shard(1, &["old"]), events, other_events]);
        let previous = index.clone();
        let priorities = BTreeMap::from([(SourceFileId::new(3), 2)]);

        index.replace_shard_resolved(Arc::new(shard(1, &["new"])), &priorities);
        assert!(Arc::ptr_eq(
            &index.definitions["event"],
            &previous.definitions["event"]
        ));
        assert!(!Arc::ptr_eq(
            &index.definitions["flag"],
            &previous.definitions["flag"]
        ));
        assert_eq!(
            index
                .definitions_for_kind("flag")
                .next()
                .unwrap()
                .name
                .as_ref(),
            "new"
        );
        assert_eq!(
            previous
                .definitions_for_kind("flag")
                .next()
                .unwrap()
                .name
                .as_ref(),
            "old"
        );
        let active_events = |index: &WorkspaceIndex| {
            index
                .definitions_for_kind_with_state("event")
                .filter(|(_, active)| *active)
                .map(|(d, _)| d.file_id)
                .collect::<Vec<_>>()
        };
        index.resolve_priorities(&priorities);
        assert_eq!(active_events(&index), [SourceFileId::new(3)]);
        let resolved = index.clone();
        index.remove_shard_resolved(SourceFileId::new(3), &priorities);
        assert_eq!(active_events(&index), [SourceFileId::new(2)]);
        assert_eq!(active_events(&resolved), [SourceFileId::new(3)]);
        assert_eq!(
            active_events(&previous),
            [SourceFileId::new(2), SourceFileId::new(3)]
        );
    }

    #[test]
    fn generated_buckets_follow_replacement_removal_and_priority_resolution() {
        let mut index = WorkspaceIndex::from_shards([
            shard(1, &["plain", "FLAG_$who$", "flag_$WHO$", "last"]),
            shard(2, &["flag_$who$", "other_$id$"]),
        ]);
        assert_eq!(index.definition_counts().collect::<Vec<_>>(), [("flag", 6)]);
        let original = index.clone();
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
        assert_eq!(index.definition_counts().collect::<Vec<_>>(), [("flag", 1)]);
        assert_eq!(
            original.definition_counts().collect::<Vec<_>>(),
            [("flag", 6)]
        );
    }

    #[test]
    fn visibility_updates_match_rebuild_and_keep_masked_positions() {
        use text::{AbsPath, LogicalPath, Position};
        use vfs::{DirectoryOverrides, SourceFile, SourceRoot, SourceRootId, SourceRootKind};
        let root = |id, kind| {
            SourceRoot::new(
                SourceRootId::new(id),
                kind,
                AbsPath::normalize(&std::env::temp_dir().join(format!("layer-{id}"))),
            )
        };
        let roots = [
            root(1, SourceRootKind::Vanilla),
            root(2, SourceRootKind::Project),
        ];
        let mut files = BTreeMap::new();
        let mut shards = Vec::new();
        let mut positions = PositionMap::new();
        for (slot, dir) in ["alpha", "beta", "beta", "broad"].into_iter().enumerate() {
            let mut file = shard(slot as u64, &["Same", "same", "tag_$key$", "中"]);
            file.definitions[0].active = false;
            let call = rules::ir::ScopeDispatch {
                target: ("event".into(), "x.1".into()),
                subtype: None,
                root: rules::ir::CallerRoot::Unknown,
            };
            file.scope_dispatches = (slot != 1).then(|| vec![call; 2].into_boxed_slice());
            file.flag_writes = vec![
                FlagWrite {
                    kind: "flag".into(),
                    name: "tag_$key$".into(),
                    range: TextRange::empty(0)
                };
                if dir == "broad" { 4100 } else { 1 }
            ];
            let path = format!("{dir}/{slot}.txt");
            let id = file.file_id;
            files.insert(
                id,
                SourceFile {
                    id,
                    root_id: roots[0].id,
                    physical_path: AbsPath::normalize(&roots[0].path.join(&path)),
                    logical_path: LogicalPath::parse(&path).unwrap(),
                    category_id: None,
                    resolution: rules::FileResolutionPolicy::ReplaceByRelativePath,
                },
            );
            let pos = Position::new(slot as u32, 7);
            positions.replace_file(id, [(TextRange::empty(0), PositionRange::new(pos, pos))]);
            shards.push(Arc::new(file));
        }
        let priorities = vfs::scan::source_priorities(&roots, &files);
        let listing = |mask: &[&str]| {
            let mut listing = DirectoryOverrides::default();
            listing.add_cached(
                &roots[1],
                &mask.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            );
            listing.bind(&roots, &files);
            listing
        };
        let token = WorkspaceScanToken::new();
        let rebuild = |listing| {
            let mut index = WorkspaceIndex::from_shards_in_layers_resolved(
                shards.iter().cloned(),
                listing,
                &priorities,
                &token,
            )
            .unwrap();
            index.replace_all_position_ranges(positions.clone());
            index
        };
        let initial = rebuild(listing(&[]));
        let mut index = initial.clone();
        for mask in [
            &["alpha"][..],
            &["beta"],
            &["alpha", "beta"],
            &[],
            &["broad"],
            &[],
        ] {
            let next = listing(mask);
            let expected = rebuild(next.clone());
            index.rebind_sources(next, &priorities, &token).unwrap();
            assert_eq!(index, expected, "mask {mask:?}");
        }
        let cancelled = WorkspaceScanToken::new();
        cancelled.cancel();
        assert!(matches!(
            index.rebind_sources(listing(&["beta"]), &priorities, &cancelled),
            Err(WorkspaceError::Cancelled)
        ));
        assert_eq!(index, initial);
    }

    #[test]
    fn targeted_flag_updates_match_rebuild_with_multiple_writers() {
        let writer = |id: u64, names: &[&str]| {
            let mut file = shard(id, &[]);
            file.flag_writes = names
                .iter()
                .map(|name| FlagWrite {
                    kind: if id == 1 { "Flag" } else { "flag" }.into(),
                    name: (*name).into(),
                    range: TextRange::empty(0),
                })
                .collect();
            file
        };
        let verify = |index: &WorkspaceIndex| {
            assert_eq!(
                index,
                &WorkspaceIndex::from_shards(index.shards.values().cloned())
            );
        };
        let mut index = WorkspaceIndex::from_shards([
            writer(1, &["DUP", "dup", "a_$p$_B", "$OPEN$"]),
            writer(2, &["dup", "A_$q$_b", "$other$"]),
        ]);
        index.remove_shard_resolved(SourceFileId::new(1), &BTreeMap::new());
        verify(&index);
        assert_eq!(
            index.flag_write_membership("Flag", "missing"),
            FlagWriteMembership::Open
        );
        index.replace_shard(writer(1, &["Dup", "a_$arg$_b"]));
        index.replace_shard_resolved(Arc::new(writer(2, &["new"])), &BTreeMap::new());
        verify(&index);
        assert_eq!(
            index.flag_write_membership("Flag", "missing"),
            FlagWriteMembership::Unknown
        );
        assert_eq!(
            index.flag_write_membership("flag", "a_match_b"),
            FlagWriteMembership::Pattern
        );
        assert_eq!(
            index
                .flag_write_index("Flag")
                .unwrap()
                .literal_names()
                .collect::<Vec<_>>(),
            ["dup", "new"]
        );
        index.remove_shard(SourceFileId::new(1));
        verify(&index);
        index.remove_shard(SourceFileId::new(2));
        verify(&index);
        assert!(index.flag_write_index("flag").is_none());
    }
}
