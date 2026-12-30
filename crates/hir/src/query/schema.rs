//! Shared interval queries for editor diagnostics and rendered script checks.

use crate::SchemaFact;
use rules::ir::SchemaId;
use text::{TextRange, TextSize};

/// Point and span queries over schema ranges, preserving the linear lookup's shortest
/// containing range and source-order tie break. Subtree end bounds avoid
/// visiting disjoint earlier blocks for every scalar in a large document.
pub struct SchemaFactIndex<'a> {
    facts: &'a [SchemaFact],
    // One-based parent positions for ordinary nested script blocks.
    parents: Vec<usize>,
    // Empty when the source already has nondecreasing starts.
    order: Vec<usize>,
    max_ends: Vec<TextSize>,
}

struct SchemaQuery {
    end: TextSize,
    point: bool,
    schema: Option<SchemaId>,
    limit: usize,
}

impl SchemaQuery {
    fn matches(&self, fact: &SchemaFact) -> bool {
        self.schema.is_none_or(|schema| fact.schema == schema)
            && (!self.point || fact.range.is_empty() || self.end < fact.range.end())
    }
}

// With distinct starts and strictly separated siblings, every possible
// container of a point or span lies on the last started block's ancestor
// chain. Treat touching siblings as overlapping for empty span queries.
// Keep the interval tree for branch ties, crossings and very deep input.
fn nested_parents(facts: &[SchemaFact]) -> Option<Vec<usize>> {
    let mut parents = Vec::with_capacity(facts.len());
    let mut open = Vec::<usize>::new();
    for (i, fact) in facts.iter().enumerate() {
        let start = fact.range.start();
        if i > 0 && facts[i - 1].range.start() >= start {
            return None;
        }
        while open.last().is_some_and(|&j| facts[j].range.end() < start) {
            open.pop();
        }
        if open.len() >= 64
            || open
                .last()
                .is_some_and(|&j| facts[j].range.end() < fact.range.end())
        {
            return None;
        }
        parents.push(open.last().map_or(0, |&j| j + 1));
        open.push(i);
    }
    Some(parents)
}

impl<'a> SchemaFactIndex<'a> {
    /// Build an index while retaining original positions for equal-length ties.
    #[must_use]
    pub fn new(facts: &'a [SchemaFact]) -> Self {
        // Building a tree for a short expansion costs more than checking
        // the handful of candidate ranges directly.
        let nested = if facts.len() <= 16 {
            Some(Vec::new())
        } else {
            nested_parents(facts)
        };
        if let Some(parents) = nested {
            return Self {
                facts,
                parents,
                order: Vec::new(),
                max_ends: Vec::new(),
            };
        }
        let leaf_base = facts.len().next_power_of_two();
        let mut max_ends = vec![0; leaf_base * 2];
        let mut order = Vec::new();
        if facts.is_sorted_by_key(|fact| fact.range.start()) {
            for (slot, fact) in max_ends[leaf_base..].iter_mut().zip(facts) {
                *slot = fact.range.end();
            }
        } else {
            order.extend(0..facts.len());
            order.sort_unstable_by_key(|&i| facts[i].range.start());
            for (slot, &i) in max_ends[leaf_base..].iter_mut().zip(&order) {
                *slot = facts[i].range.end();
            }
        }
        for node in (1..leaf_base).rev() {
            max_ends[node] = max_ends[node * 2].max(max_ends[node * 2 + 1]);
        }
        Self {
            facts,
            parents: Vec::new(),
            order,
            max_ends,
        }
    }

    /// Point membership is half-open. An empty schema owns its exact position.
    #[must_use]
    pub fn at(&self, position: TextSize, schema: Option<SchemaId>) -> Option<&'a SchemaFact> {
        self.at_indexed(position, schema).map(|(_, fact)| fact)
    }

    /// As [`Self::at`], with the position of the selected source fact.
    #[must_use]
    pub fn at_indexed(
        &self,
        position: TextSize,
        schema: Option<SchemaId>,
    ) -> Option<(usize, &'a SchemaFact)> {
        self.find(TextRange::empty(position), schema, true)
    }

    /// Return the shortest schema containing the entire span. An empty span
    /// can be contained at either endpoint, unlike a point query.
    #[must_use]
    pub fn containing(&self, range: TextRange, schema: Option<SchemaId>) -> Option<&'a SchemaFact> {
        self.containing_indexed(range, schema).map(|(_, fact)| fact)
    }

    /// As [`Self::containing`], with the position of the selected source fact.
    #[must_use]
    pub fn containing_indexed(
        &self,
        range: TextRange,
        schema: Option<SchemaId>,
    ) -> Option<(usize, &'a SchemaFact)> {
        self.find(range, schema, false)
    }

    /// Each fact with its physical block's position. Alternative branches
    /// with identical (range, schema) share counts but have their own scope.
    /// Lookups select the first such fact, even in unsorted input.
    pub fn blocks(&self) -> impl Iterator<Item = (usize, &'a SchemaFact)> {
        let unique = !self.parents.is_empty();
        // Overloads usually produce two or three adjacent facts at one
        // site. Bound the scan for large groups and unordered input.
        let adjacent = !unique
            && self.facts.is_sorted_by_key(|fact| fact.range)
            && self
                .facts
                .windows(9)
                .all(|group| group[0].range != group[8].range);
        let mut start = 0;
        let mut first = std::collections::BTreeMap::new();
        self.facts.iter().enumerate().map(move |(i, fact)| {
            let index = if unique {
                i
            } else if adjacent {
                if self.facts[start].range != fact.range {
                    start = i;
                }
                self.facts[start..i]
                    .iter()
                    .position(|other| other.schema == fact.schema)
                    .map_or(i, |index| start + index)
            } else {
                *first.entry((fact.range, fact.schema)).or_insert(i)
            };
            (index, fact)
        })
    }

    fn find(
        &self,
        range: TextRange,
        schema: Option<SchemaId>,
        point: bool,
    ) -> Option<(usize, &'a SchemaFact)> {
        let mut query = SchemaQuery {
            end: range.end(),
            point,
            schema,
            limit: 0,
        };
        if !self.parents.is_empty() {
            let mut limit = self
                .facts
                .partition_point(|fact| fact.range.start() <= range.start());
            while let Some(index) = limit.checked_sub(1) {
                let fact = &self.facts[index];
                if range.end() <= fact.range.end() && query.matches(fact) {
                    return Some((index, fact));
                }
                limit = self.parents[index];
            }
            return None;
        }
        if self.max_ends.is_empty() {
            return self
                .facts
                .iter()
                .enumerate()
                .filter(|(_, fact)| {
                    fact.range.start() <= range.start()
                        && range.end() <= fact.range.end()
                        && query.matches(fact)
                })
                .min_by_key(|(_, fact)| fact.range.len());
        }
        query.limit = if self.order.is_empty() {
            self.facts
                .partition_point(|fact| fact.range.start() <= range.start())
        } else {
            self.order
                .partition_point(|&i| self.facts[i].range.start() <= range.start())
        };
        let mut best = None;
        self.visit(1, 0..self.max_ends.len() / 2, &query, &mut best);
        best
    }

    fn visit(
        &self,
        node: usize,
        bounds: std::ops::Range<usize>,
        query: &SchemaQuery,
        best: &mut Option<(usize, &'a SchemaFact)>,
    ) {
        if bounds.start >= query.limit || self.max_ends[node] < query.end {
            return;
        }
        if bounds.len() == 1 {
            let index = self
                .order
                .get(bounds.start)
                .copied()
                .unwrap_or(bounds.start);
            let fact = &self.facts[index];
            if query.matches(fact)
                && best.is_none_or(|(previous, previous_fact)| {
                    (fact.range.len(), index) < (previous_fact.range.len(), previous)
                })
            {
                *best = Some((index, fact));
            }
            return;
        }
        let middle = bounds.start + bounds.len() / 2;
        self.visit(node * 2, bounds.start..middle, query, best);
        self.visit(node * 2 + 1, middle..bounds.end, query, best);
    }
}
