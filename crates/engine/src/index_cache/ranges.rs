//! File-local ownership checks for navigation and localisation cache rows.

use index::FileIndexShard;
use text::TextRange;

/// Shard vectors retain source order. Sort just the ranges for one file and
/// merge against the cache's ascending keys. The scratch space is reused
/// across files and grows only to the largest group being checked.
#[derive(Default)]
pub(super) struct RangeCursor {
    ranges: Vec<TextRange>,
    next: usize,
}

impl RangeCursor {
    pub(super) fn localisation(&mut self, shard: &FileIndexShard) {
        self.reset(
            shard
                .definitions
                .iter()
                .filter(|d| d.kind.eq_ignore_ascii_case("localisation"))
                .map(|d| d.range),
        );
    }

    pub(super) fn navigation(&mut self, shard: Option<&FileIndexShard>) {
        self.reset(shard.into_iter().flat_map(|shard| {
            shard
                .definitions
                .iter()
                .map(|d| d.range)
                .chain(shard.references.iter().map(|r| r.range))
        }));
    }

    fn reset(&mut self, ranges: impl Iterator<Item = TextRange>) {
        self.ranges.clear();
        self.ranges.extend(ranges);
        self.ranges.sort_unstable();
        self.next = 0;
    }

    /// Calls within one file must be in non-decreasing range order. Leave a
    /// matching key in place so duplicate rows reach the duplicate check.
    pub(super) fn contains_sorted(&mut self, range: TextRange) -> bool {
        while self
            .ranges
            .get(self.next)
            .is_some_and(|known| *known < range)
        {
            self.next += 1;
        }
        self.ranges.get(self.next) == Some(&range)
    }
}
