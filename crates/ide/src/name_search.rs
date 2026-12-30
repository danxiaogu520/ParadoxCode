//! A compact scan of the folded names used by workspace and localisation search.
//! The ordered index still handles prefix ranges and resolves every winning name.

use crate::{CancellationToken, Cancelled};
use engine::{AnalysisSnapshot, CacheDomain, DefinitionNameVersion};
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_KINDS: usize = 4096;

pub(crate) struct SearchNames {
    kinds: FxHashMap<Box<str>, KindNames>,
    available: Mutex<usize>,
}

#[derive(Default)]
struct KindNames {
    version: DefinitionNameVersion,
    table: OnceLock<Option<Arc<PackedNames>>>,
}

#[derive(Default)]
struct PackedNames {
    text: String,
    rows: Vec<Row>,
}

struct Row {
    end: u32,
    mask: u32,
}

// Every byte in a subsequence (and thus a substring) must be present.
// Collisions only admit extra candidates for the original UTF-8 matcher.
fn mask(name: &str) -> u32 {
    name.bytes().fold(0, |mask, byte| mask | (1 << (byte & 31)))
}

impl PackedNames {
    fn push(&mut self, name: &str, bits: u32, budget: usize) -> bool {
        if self.bytes() + size_of::<Row>() + name.len() > budget {
            return false;
        }
        self.text.push_str(name);
        self.rows.push(Row {
            end: self.text.len() as u32,
            mask: bits,
        });
        true
    }

    fn bytes(&self) -> usize {
        self.text.len() + size_of_val(self.rows.as_slice())
    }

    fn capacity_bytes(&self) -> usize {
        self.text.capacity() + self.rows.capacity() * size_of::<Row>()
    }

    fn candidates<'a>(
        &'a self,
        required: u32,
        cancellation: &CancellationToken,
    ) -> impl Iterator<Item = Result<&'a str, Cancelled>> {
        self.rows.iter().enumerate().filter_map(move |(i, row)| {
            // Fully rejected blocks never reach the caller's per-result checkpoint.
            if i % 4096 == 0 && cancellation.checkpoint().is_err() {
                return Some(Err(Cancelled));
            }
            if row.mask & required != required {
                return None;
            }
            let start = if i == 0 {
                0
            } else {
                self.rows[i - 1].end as usize
            };
            Some(Ok(&self.text[start..row.end as usize]))
        })
    }
}

impl SearchNames {
    pub(crate) fn for_snapshot(snapshot: &AnalysisSnapshot) -> Arc<Self> {
        const KEY: &str = "search:folded-names";
        if let Some(index) = snapshot.query_cache().get(snapshot.revision(), KEY) {
            return index;
        }
        let cache = snapshot.query_cache();
        let previous = cache.previous_input::<Self>();
        let mut available = MAX_BYTES;
        let mut kinds = FxHashMap::default();
        for (kind, version) in snapshot.index().definition_name_versions().take(MAX_KINDS) {
            let table = OnceLock::new();
            if let Some(old) = previous.as_ref().and_then(|old| old.kinds.get(kind))
                && version.is_same(&old.version)
                && let Some(Some(names)) = old.table.get()
                && let Some(left) = available.checked_sub(names.capacity_bytes())
            {
                available = left;
                let _ = table.set(Some(Arc::clone(names)));
            }
            kinds.insert(kind.into(), KindNames { version, table });
        }
        let index = Arc::new(Self {
            kinds,
            available: Mutex::new(available),
        });
        cache.insert(
            snapshot.revision(),
            CacheDomain::Index,
            KEY.to_owned(),
            Arc::clone(&index),
        );
        // Concurrent builders converge on the published input. Old snapshots
        // can still use their private result without replacing a newer view.
        let index = cache.get(snapshot.revision(), KEY).unwrap_or(index);
        cache.retain_input(snapshot.revision(), Arc::clone(&index));
        index
    }

    #[cfg(test)]
    pub(crate) fn shares_kind(&self, other: &Self, kind: &str) -> bool {
        let previous = self.kinds[kind].table.get().unwrap().as_ref().unwrap();
        let current = other.kinds[kind].table.get().unwrap().as_ref().unwrap();
        Arc::ptr_eq(previous, current)
    }

    /// Gather candidates while serving the first query. A prefix hit or a full
    /// page may end the search early; only an exhausted scan may publish a table.
    pub(crate) fn candidates<'a>(
        &'a self,
        snapshot: &'a AnalysisSnapshot,
        kind: &'a str,
        query: &str,
        cancellation: &'a CancellationToken,
    ) -> Box<dyn Iterator<Item = Result<&'a str, Cancelled>> + 'a> {
        self.scan(
            snapshot.index().definition_names_from(kind, ""),
            kind,
            mask(query),
            cancellation,
        )
    }

    fn scan<'a>(
        &'a self,
        mut names: impl Iterator<Item = &'a str> + 'a,
        kind: &str,
        required: u32,
        cancellation: &'a CancellationToken,
    ) -> Box<dyn Iterator<Item = Result<&'a str, Cancelled>> + 'a> {
        let Some(cell) = self.kinds.get(kind).map(|kind| &kind.table) else {
            return Box::new(names.map(Ok));
        };
        if let Some(table) = cell.get() {
            return match table {
                Some(names) => Box::new(names.candidates(required, cancellation)),
                None => Box::new(names.map(Ok)),
            };
        }
        let budget = *self.available.lock().expect("search budget poisoned");
        let mut done = false;
        let mut table = PackedNames::default();
        Box::new(std::iter::from_fn(move || {
            if done {
                return None;
            }
            for name in names.by_ref() {
                if cancellation.checkpoint().is_err() {
                    done = true;
                    return Some(Err(Cancelled));
                }
                if cell.get().is_some() {
                    return Some(Ok(name));
                }
                let bits = mask(name);
                if !table.push(name, bits, budget) {
                    let _ = cell.set(None);
                    table = PackedNames::default();
                }
                if bits & required == required {
                    return Some(Ok(name));
                }
            }
            done = true;
            // Workers can race on a cold index. Charge only the winning table.
            cell.get_or_init(|| {
                table.text.shrink_to_fit();
                table.rows.shrink_to_fit();
                let bytes = table.capacity_bytes();
                let mut left = self.available.lock().expect("search budget poisoned");
                *left = left.checked_sub(bytes)?;
                Some(Arc::new(std::mem::take(&mut table)))
            });
            None
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_names_preserve_boundaries_and_all_possible_subsequences() {
        let names = [
            "", "\0", "a", "aa", "a\0x", "ab", "à©", "中a语", "😀xyz", "😃",
        ];
        let bytes = names
            .iter()
            .map(|s| s.len() + size_of::<Row>())
            .sum::<usize>();
        let mut entries = PackedNames::default();
        for name in names {
            assert!(entries.push(name, mask(name), bytes));
        }
        assert_eq!(entries.bytes(), bytes);
        assert!(!entries.push("", mask(""), bytes));
        for q in [
            "", "\0", "aa", "a", "\0x", "a\0", "ax", "x", "a语", "中语", "é", "😀z", "😃", "xy",
            "ab", "aab",
        ] {
            let potential = entries
                .candidates(mask(q), &CancellationToken::new())
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let matches = |s: &&str| {
                let mut actual = s.chars();
                q.chars().all(|wanted| actual.by_ref().any(|c| c == wanted))
            };
            assert_eq!(
                potential.into_iter().filter(matches).collect::<Vec<_>>(),
                names.into_iter().filter(matches).collect::<Vec<_>>(),
                "{q:?}"
            );
        }
    }

    fn one_kind(bytes: usize) -> SearchNames {
        SearchNames {
            kinds: [("event".into(), KindNames::default())]
                .into_iter()
                .collect(),
            available: Mutex::new(bytes),
        }
    }

    #[test]
    fn a_partial_or_cancelled_scan_cannot_publish_a_truncated_index() {
        let index = one_kind(MAX_BYTES);
        let names = ["aaa", "bcc", "cda", "dff", "e", "xyz"];
        let token = CancellationToken::new();
        let scan = |token| index.scan(names.into_iter(), "event", mask(""), token);
        assert_eq!(scan(&token).next(), Some(Ok("aaa")));
        assert!(index.kinds["event"].table.get().is_none());
        let cancelled = CancellationToken::cancel_after(2);
        let mut partial = scan(&cancelled);
        assert_eq!(partial.nth(2), Some(Err(Cancelled)));
        assert_eq!(partial.next(), None);
        assert!(index.kinds["event"].table.get().is_none());

        // Open four cold readers together. Only one complete scan uses budget.
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let iter = scan(&token);
                    barrier.wait();
                    assert_eq!(iter.collect::<Result<Vec<_>, _>>().unwrap(), names);
                });
            }
        });
        let table = index.kinds["event"].table.get().unwrap().as_ref().unwrap();
        assert_eq!(
            *index.available.lock().unwrap(),
            MAX_BYTES - table.capacity_bytes()
        );
        assert_eq!(scan(&token).collect::<Result<Vec<_>, _>>().unwrap(), names);
    }

    #[test]
    fn over_budget_scans_fall_back_without_losing_names() {
        let index = one_kind(16);
        let names = ["a", "b", "c", "d", "e"];
        let token = CancellationToken::new();
        for kind in ["event", "other", "event"] {
            let iter = index.scan(names.into_iter(), kind, mask(""), &token);
            assert_eq!(iter.collect::<Result<Vec<_>, _>>().unwrap(), names);
        }
        assert!(matches!(index.kinds["event"].table.get(), Some(None)));
        assert_eq!(*index.available.lock().unwrap(), 16);
    }
}
