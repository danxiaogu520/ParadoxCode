//! Range lookup for retained summaries of definitions in a large shard.

use super::{DefinitionAttributes, DynamicDefinitionSummary, FileIndexShard, WorkspaceIndex};
use std::collections::BTreeMap;
use std::sync::Arc;
use text::TextRange;
use vfs::SourceFileId;

// Small shards use a linear scan without looking up per-file metadata.
const MIN_ROWS: usize = 32;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct SummaryOrders {
    attributes: Orders,
    templates: Orders,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Orders(BTreeMap<SourceFileId, Order>);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Order {
    Sorted,
    Permutation(Arc<[usize]>),
}

impl Orders {
    fn insert<T>(&mut self, file: SourceFileId, rows: &[T], key: impl Fn(&T) -> TextRange) {
        if rows.len() < MIN_ROWS {
            return;
        }
        // Shards normally follow source order. Projected definitions and
        // older caches can differ. Preserve original order within ties.
        let order = if rows.is_sorted_by_key(&key) {
            Order::Sorted
        } else {
            let mut indices: Vec<_> = (0..rows.len()).collect();
            indices.sort_by_key(|&i| key(&rows[i]));
            Order::Permutation(indices.into())
        };
        self.0.insert(file, order);
    }

    fn at<'a, T>(
        &'a self,
        file: SourceFileId,
        rows: &'a [T],
        range: TextRange,
        key: impl Fn(&T) -> TextRange + Copy + 'a,
    ) -> impl Iterator<Item = &'a T> {
        let order = if rows.len() >= MIN_ROWS {
            self.0.get(&file)
        } else {
            None
        };
        let first = match order {
            Some(Order::Sorted) => rows.partition_point(|row| key(row) < range),
            Some(Order::Permutation(indices)) => {
                indices.partition_point(|&i| key(&rows[i]) < range)
            }
            None => 0,
        };
        (first..rows.len())
            .map(move |i| match order {
                Some(Order::Permutation(indices)) => &rows[indices[i]],
                _ => &rows[i],
            })
            // A sorted run ends on the first different range. Only the
            // linear fallback must test each row independently.
            .take_while(move |row| order.is_none() || key(row) == range)
            .filter(move |row| order.is_some() || key(row) == range)
    }
}

impl SummaryOrders {
    pub(super) fn insert(&mut self, shard: &FileIndexShard) {
        self.attributes
            .insert(shard.file_id, &shard.definition_attributes, |row| {
                row.definition_range
            });
        self.templates
            .insert(shard.file_id, &shard.dynamic_definitions, |row| {
                row.definition_range
            });
    }

    pub(super) fn remove(&mut self, file: SourceFileId) {
        self.attributes.0.remove(&file);
        self.templates.0.remove(&file);
    }
}

impl WorkspaceIndex {
    /// Visible attribute summaries at this exact range, in their original order.
    pub fn definition_attributes_at(
        &self,
        file: SourceFileId,
        range: TextRange,
    ) -> impl Iterator<Item = &DefinitionAttributes> {
        self.shard(file)
            .into_iter()
            .flat_map(move |shard| self.attributes_at(shard, range))
    }

    /// Visible dynamic definitions at this exact range, in their original order.
    pub fn dynamic_definitions_at(
        &self,
        file: SourceFileId,
        range: TextRange,
    ) -> impl Iterator<Item = &DynamicDefinitionSummary> {
        self.shard(file)
            .into_iter()
            .flat_map(move |shard| self.templates_at(shard, range))
    }

    pub(crate) fn attributes_at<'a>(
        &'a self,
        shard: &'a FileIndexShard,
        range: TextRange,
    ) -> impl Iterator<Item = &'a DefinitionAttributes> {
        self.summaries
            .attributes
            .at(shard.file_id, &shard.definition_attributes, range, |row| {
                row.definition_range
            })
    }

    pub(crate) fn templates_at<'a>(
        &'a self,
        shard: &'a FileIndexShard,
        range: TextRange,
    ) -> impl Iterator<Item = &'a DynamicDefinitionSummary> {
        self.summaries
            .templates
            .at(shard.file_id, &shard.dynamic_definitions, range, |row| {
                row.definition_range
            })
    }
}
