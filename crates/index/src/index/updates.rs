//! Maintain lookup buckets as shards and source priorities change.

use super::*;
use rustc_hash::FxHashMap;

impl WorkspaceIndex {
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
            cancellation.checkpoint()?;
            for values in Arc::make_mut(by_name).values_mut() {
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
    /// symbol facts update only their own definition buckets and flag writes.
    pub fn replace_replayed_shards_cancellable(
        &mut self,
        shards: impl IntoIterator<Item = Arc<FileIndexShard>>,
        priorities: &BTreeMap<SourceFileId, u64>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), WorkspaceError> {
        for shard in shards {
            cancellation.checkpoint()?;
            let previous = self.shards.get(&shard.file_id);
            if previous.is_some_and(|previous| Arc::ptr_eq(previous, &shard)) {
                continue;
            }
            if previous.is_some_and(|previous| previous.same_symbol_facts(&shard)) {
                // Definition ordinals and resolved activity remain valid.
                self.remove_position_ranges(shard.file_id);
                self.shards.insert(shard.file_id, shard);
            } else {
                self.replace_shard_resolved(shard, priorities);
            }
        }
        Ok(())
    }

    fn record_flag_writes(views: &mut BTreeMap<Box<str>, FlagWriteIndex>, shard: &FileIndexShard) {
        for write in &shard.flag_writes {
            let kind = Self::lookup_name(&write.kind);
            if let Some(view) = views.get_mut(kind.as_ref()) {
                view.record(&write.name);
            } else {
                let mut view = FlagWriteIndex::default();
                view.record(&write.name);
                views.insert(kind.into_owned().into_boxed_str(), view);
            }
        }
    }

    fn replace_shard_entries(&mut self, shard: Arc<FileIndexShard>) -> Vec<(Box<str>, Box<str>)> {
        let file_id = shard.file_id;
        let mut affected = self.remove_shard_entries(file_id);
        if self.overrides.hides_file(file_id) {
            self.shards.insert(file_id, shard);
            return affected;
        }
        self.add_visible_entries(&shard, &mut affected);
        self.shards.insert(file_id, shard);
        affected.sort();
        affected.dedup();
        self.sort_definition_buckets(&affected);
        affected
    }

    fn add_visible_entries(
        &mut self,
        shard: &FileIndexShard,
        affected: &mut Vec<(Box<str>, Box<str>)>,
    ) {
        let file_id = shard.file_id;
        self.dispatches.insert(shard);
        self.summaries.insert(shard);
        Self::record_flag_writes(&mut self.flag_writes, shard);
        for (ordinal, definition) in shard.definitions.iter().enumerate() {
            let key = self.definition_key(definition);
            if definition.name.contains('$') {
                self.pattern_keys.insert(key.clone());
            }
            Arc::make_mut(self.definitions.entry(key.0.clone()).or_default()).push(
                key.1.clone(),
                DefinitionPointer::new(file_id, ordinal, definition.active),
            );
            affected.push(key);
        }
    }

    fn remove_shard_entries(&mut self, file_id: SourceFileId) -> Vec<(Box<str>, Box<str>)> {
        self.remove_position_ranges(file_id);
        let Some(previous) = self.shards.remove(&file_id) else {
            return Vec::new();
        };
        if self.overrides.hides_file(file_id) {
            return Vec::new();
        }
        self.remove_visible_entries(&previous)
    }

    fn remove_visible_entries(&mut self, previous: &FileIndexShard) -> Vec<(Box<str>, Box<str>)> {
        let file_id = previous.file_id;
        self.dispatches.remove(previous);
        self.summaries.remove(file_id);
        for write in &previous.flag_writes {
            let kind = Self::lookup_name(&write.kind);
            if let Some(view) = self.flag_writes.get_mut(kind.as_ref()) {
                view.remove(&write.name);
                if view.is_empty() {
                    self.flag_writes.remove(kind.as_ref());
                }
            }
        }
        let mut affected = previous
            .definitions
            .iter()
            .map(|definition| self.definition_key(definition))
            .collect::<Vec<_>>();
        affected.sort();
        affected.dedup();
        for key in &affected {
            if let Some(by_name) = self.definitions.get_mut(key.0.as_ref())
                && Arc::make_mut(by_name).remove_file(&key.1, file_id)
            {
                self.pattern_keys.remove(key);
                if by_name.is_empty() {
                    self.definitions.remove(key.0.as_ref());
                }
            }
        }
        affected
    }

    /// A visibility change affects lookup tables only. Never detach the
    /// original shard or its cached UTF-16 positions, which are needed again
    /// when the user removes the overriding file.
    pub(super) fn update_visibility(
        &mut self,
        changed: &[SourceFileId],
        priorities: &BTreeMap<SourceFileId, u64>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), WorkspaceError> {
        // Bound both the temporary key list and per-shard work between
        // checkpoints. Broad descriptor masks use the streaming bulk build.
        let mut remaining = 4096usize;
        for id in changed {
            cancellation.checkpoint()?;
            if let Some(shard) = self.shards.get(id) {
                let size = 1
                    + shard.definitions.len()
                    + shard.flag_writes.len()
                    + shard.scope_dispatches.as_deref().map_or(0, <[_]>::len);
                let Some(next) = remaining.checked_sub(size) else {
                    return self.rebuild_maps_cancellable(Some(priorities), cancellation);
                };
                remaining = next;
            }
        }
        let mut affected = Vec::new();
        for id in changed {
            cancellation.checkpoint()?;
            let Some(shard) = self.shards.get(id).cloned() else {
                continue;
            };
            if self.overrides.hides_file(*id) {
                affected.extend(self.remove_visible_entries(&shard));
            } else {
                self.add_visible_entries(&shard, &mut affected);
            }
        }
        affected.sort();
        affected.dedup();
        // Restore the raw same-file tie order before resolving priorities.
        self.sort_definition_buckets(&affected);
        self.resolve_definition_buckets(&affected, priorities);
        Ok(())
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
                .and_then(|by_name| Arc::make_mut(by_name).get_mut(key.1.as_ref()))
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
                .and_then(|shard| shard.definitions.get(pointer.ordinal()))
                .is_some()
            {
                pointer.set_active(true);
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
                .and_then(|shard| shard.definitions.get(pointer.ordinal()))
                .is_some()
            {
                pointer
                    .set_active(priorities.get(&pointer.file_id).copied().unwrap_or(0) == highest);
            }
        }
        values.sort_by_key(|pointer| (!pointer.active(), pointer.file_id));
    }

    fn sort_definition_buckets(&mut self, keys: &[(Box<str>, Box<str>)]) {
        for key in keys {
            if let Some(values) = self
                .definitions
                .get_mut(key.0.as_ref())
                .and_then(|by_name| Arc::make_mut(by_name).get_mut(key.1.as_ref()))
            {
                values.sort_by_key(|pointer| (!pointer.active(), pointer.file_id));
            }
        }
    }

    /// Newly built pointers are known to refer to their source shards.
    /// Files arrive in ascending ID order, so equal-priority buckets in
    /// their ordinary source order require no sort.
    fn finish_bucket(
        values: &mut [DefinitionPointer],
        priorities: Option<&FxHashMap<SourceFileId, u64>>,
    ) {
        let Some(priorities) = priorities else {
            if values.iter().any(|p| !p.active()) {
                values.sort_by_key(|p| (!p.active(), p.file_id));
            }
            return;
        };
        if let [only] = values {
            only.set_active(true);
            return;
        }
        let priority = |p: &DefinitionPointer| priorities.get(&p.file_id).copied().unwrap_or(0);
        let highest = values.iter().map(priority).max().unwrap_or(0);
        // A stable raw build followed by resolution retains the raw activity
        // as a tie-breaker only for entries belonging to the same file.
        if values.iter().any(|p| !p.active() || priority(p) != highest) {
            values.sort_by_key(|p| (priority(p) != highest, p.file_id, !p.active()));
            for p in values {
                p.set_active(priority(p) == highest);
            }
        }
    }

    pub(super) fn rebuild_maps_cancellable(
        &mut self,
        priorities: Option<&BTreeMap<SourceFileId, u64>>,
        cancellation: &WorkspaceScanToken,
    ) -> Result<(), WorkspaceError> {
        self.definitions.clear();
        let mut definitions =
            BTreeMap::<&str, (usize, FxHashMap<[u8; 2], names::NameBlock>)>::new();
        let priorities = priorities.map(|priorities| {
            priorities
                .iter()
                .map(|(&file, &priority)| (file, priority))
                .collect::<FxHashMap<_, _>>()
        });
        self.pattern_keys.clear();
        self.dispatches = DispatchIndex::default();
        self.summaries = summaries::SummaryOrders::default();
        self.flag_writes.clear();
        for (file_id, shard) in &self.shards {
            cancellation.checkpoint()?;
            if self.overrides.hides_file(*file_id) {
                continue;
            }
            self.dispatches.insert(shard);
            self.summaries.insert(shard);
            let mut ordinal = 0;
            for group in shard
                .definitions
                .chunk_by(|left, right| left.kind == right.kind)
            {
                let kind = group[0].kind.as_ref();
                let (count, by_name) = definitions.entry(kind).or_default();
                *count += group.len();
                for definition in group {
                    cancellation.checkpoint()?;
                    let name = Self::lookup_name(&definition.name)
                        .into_owned()
                        .into_boxed_str();
                    if definition.name.contains('$') {
                        self.pattern_keys.insert((kind.into(), name.clone()));
                    }
                    by_name
                        .entry(names::prefix(&name))
                        .or_default()
                        .entry(name)
                        .or_insert_with(|| Vec::with_capacity(1))
                        .push(DefinitionPointer::new(*file_id, ordinal, definition.active));
                    ordinal += 1;
                }
            }
            Self::record_flag_writes(&mut self.flag_writes, shard);
        }
        for (_, by_name) in definitions.values_mut() {
            for values in by_name.values_mut().flat_map(|block| block.values_mut()) {
                cancellation.checkpoint()?;
                Self::finish_bucket(values, priorities.as_ref());
            }
        }
        self.definitions = definitions
            .into_iter()
            .map(|(kind, (count, names))| {
                (
                    Box::from(kind),
                    Arc::new(DefinitionNames::from_blocks(count, names)),
                )
            })
            .collect();
        Ok(())
    }
}
