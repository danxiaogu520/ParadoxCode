//! Fold and order names once. Entries sharing a folded spelling are also
//! the only ones that can compete for the same resolved declaration.

use super::{EditorDefinitionVersion, collect_versions};
use crate::resolution::{first_registration, resolution_order, same_symbol_name, symbol_key};
use crate::{CancellationToken, Cancelled};
use engine::{AnalysisSnapshot, SourceRootId};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Source filters read only these small records until the page is known.
pub struct EditorVersionIndex {
    entry: usize,
    pub root: SourceRootId,
    pub active: bool,
}

/// A borrowed definition group in folded name and kind order.
pub struct EditorDefinitionGroup<'a> {
    pub name: &'a str,
    pub versions: &'a [EditorVersionIndex],
    entries: &'a [EditorDefinitionVersion],
}

impl<'a> EditorDefinitionGroup<'a> {
    #[must_use]
    pub fn kind(&self) -> &'a str {
        &self.entries[self.versions[0].entry].kind
    }

    /// Keep the source locations shared until display limits are applied.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &'a EditorDefinitionVersion> + 'a {
        let entries = self.entries;
        self.versions.iter().map(move |v| &entries[v.entry])
    }
}

struct Group {
    name_end: usize,
    versions_end: usize,
}

pub struct EditorDefinitionGroups {
    entries: Vec<EditorDefinitionVersion>,
    names: String,
    order: Vec<EditorVersionIndex>,
    groups: Vec<Group>,
}

/// The first/last registration tie breaker is the original declaration order,
/// independent of the ordering used to present names in the editor.
fn resolve_group(
    snapshot: &AnalysisSnapshot,
    entries: &[EditorDefinitionVersion],
    active: &mut [bool],
    ids: impl Iterator<Item = usize> + Clone,
) {
    let Some(id) = ids.clone().next() else {
        return;
    };
    let first = first_registration(snapshot, &entries[id].kind);
    let rank = |id: usize| {
        let e = &entries[id];
        (
            resolution_order(
                first,
                e.source.priority,
                e.source.path.as_ref(),
                e.definition_range,
                e.selection,
            ),
            e.source.document.is_none(),
            id,
        )
    };
    let effective = ids.clone().filter(|&id| entries[id].source.effective);
    let Some(winner) = (if first {
        effective.min_by_key(|&id| rank(id))
    } else {
        effective.max_by_key(|&id| rank(id))
    }) else {
        return;
    };
    let winner = &entries[winner];
    for id in ids {
        let entry = &entries[id];
        active[id] = entry.source.document == winner.source.document
            && entry.source.file == winner.source.file
            && entry.selection == winner.selection;
    }
}

// A display name can group distinct case-sensitive identifiers or several
// kinds. Only those mixed buckets need the general resolution key.
fn resolve_name(
    snapshot: &AnalysisSnapshot,
    entries: &[EditorDefinitionVersion],
    active: &mut [bool],
    rows: &[(u64, usize, usize)],
) {
    let id = rows[0].2;
    let first = &entries[id];
    if rows.len() == 1 {
        active[id] = first.source.effective;
        return;
    }
    if rows[1..].iter().all(|row| {
        let e = &entries[row.2];
        e.kind == first.kind && same_symbol_name(snapshot, &first.kind, &e.name, &first.name)
    }) {
        resolve_group(snapshot, entries, active, rows.iter().map(|row| row.2));
        return;
    }
    let mut candidates = FxHashMap::default();
    for row in rows {
        let entry = &entries[row.2];
        candidates
            .entry(symbol_key(snapshot, &entry.kind, &entry.name))
            .or_insert_with(Vec::new)
            .push(row.2);
    }
    for ids in candidates.values() {
        resolve_group(snapshot, entries, active, ids.iter().copied());
    }
}

impl EditorDefinitionGroups {
    pub fn for_snapshot(
        snapshot: &AnalysisSnapshot,
        cancellation: &CancellationToken,
    ) -> Result<Arc<Self>, Cancelled> {
        const KEY: &str = "editor:definition-groups";
        cancellation.checkpoint()?;
        let cache = snapshot.query_cache();
        if let Some(data) = cache.get(snapshot.revision(), KEY) {
            return Ok(data);
        }
        let mut entries = collect_versions(snapshot, cancellation)?;
        // Build a folded spelling once. The original ordinal breaks ties so
        // equal wire IDs preserve disk/overlay registration order.
        let mut text = String::new();
        let mut keys = Vec::with_capacity(entries.len());
        for (id, entry) in entries.iter().enumerate() {
            cancellation.checkpoint()?;
            let start = text.len();
            text.push_str(&entry.name);
            let key = &mut text[start..];
            key.make_ascii_lowercase();
            let mut prefix = [0_u8; 8];
            let len = key.len().min(prefix.len());
            prefix[..len].copy_from_slice(&key.as_bytes()[..len]);
            keys.push((u64::from_be_bytes(prefix), start, id));
        }
        let key = |(_, start, id): (u64, usize, usize)| {
            let entry = &entries[id];
            (&text[start..start + entry.name.len()], entry.kind.as_ref())
        };
        keys.sort_unstable_by_key(|x| x.0);
        for tied in keys.chunk_by_mut(|a, b| a.0 == b.0) {
            cancellation.checkpoint()?;
            if tied.len() > 1 {
                tied.sort_unstable_by(|&a, &b| key(a).cmp(&key(b)).then_with(|| a.2.cmp(&b.2)));
            }
        }
        let mut active = vec![false; entries.len()];
        for rows in keys.chunk_by(|&a, &b| a.0 == b.0 && key(a).0 == key(b).0) {
            cancellation.checkpoint()?;
            resolve_name(snapshot, &entries, &mut active, rows);
        }
        let mut names = String::with_capacity(text.len());
        let mut groups = Vec::new();
        let mut order = Vec::with_capacity(keys.len());
        for rows in keys.chunk_by(|&a, &b| a.0 == b.0 && key(a) == key(b)) {
            cancellation.checkpoint()?;
            let start = order.len();
            for row in rows {
                if let Some(root) = entries[row.2].root {
                    order.push(EditorVersionIndex {
                        entry: row.2,
                        root,
                        active: active[row.2],
                    });
                }
            }
            if start == order.len() {
                continue;
            }
            names.push_str(key(rows[0]).0);
            groups.push(Group {
                name_end: names.len(),
                versions_end: order.len(),
            });
        }
        for (entry, active) in entries.iter_mut().zip(active) {
            entry.active = active;
        }
        let result = Arc::new(Self {
            entries,
            names,
            order,
            groups,
        });
        cancellation.checkpoint()?;
        cache.insert(
            snapshot.revision(),
            engine::CacheDomain::Documents,
            KEY.to_owned(),
            Arc::clone(&result),
        );
        Ok(result)
    }

    pub fn groups(&self) -> impl ExactSizeIterator<Item = EditorDefinitionGroup<'_>> {
        self.groups
            .iter()
            .enumerate()
            .map(|(i, end)| self.view(i, end))
    }

    fn view(&self, i: usize, end: &Group) -> EditorDefinitionGroup<'_> {
        let (name, version) = if i == 0 {
            (0, 0)
        } else {
            let prev = &self.groups[i - 1];
            (prev.name_end, prev.versions_end)
        };
        EditorDefinitionGroup {
            name: &self.names[name..end.name_end],
            versions: &self.order[version..end.versions_end],
            entries: &self.entries,
        }
    }

    /// Locate an ordinal returned by a scan of this immutable catalogue.
    #[must_use]
    pub fn group(&self, index: usize) -> Option<EditorDefinitionGroup<'_>> {
        self.groups.get(index).map(|end| self.view(index, end))
    }

    /// Find a rooted group without scanning unrelated declaration versions.
    #[must_use]
    pub fn named_group(&self, kind: &str, name: &str) -> Option<EditorDefinitionGroup<'_>> {
        let folded = name.to_ascii_lowercase();
        let (mut lo, mut hi) = (0, self.groups.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let group = self.view(mid, &self.groups[mid]);
            match (group.name, group.kind()).cmp(&(folded.as_str(), kind)) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(group),
            }
        }
        None
    }

    /// All versions in original registration order, including unrooted buffers.
    #[must_use]
    pub fn versions(&self) -> &[EditorDefinitionVersion] {
        &self.entries
    }
}
