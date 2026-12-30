//! Lookup of direct readers during one invalidation or discovery pass.
use super::{Arc, BTreeMap, BTreeSet, FileState, SourceFileId, SymbolDependency};

type Reads = BTreeSet<SymbolDependency>;
type Files = BTreeSet<SourceFileId>;
type States = BTreeMap<SourceFileId, Arc<FileState>>;

/// Short passes scan in place. On a long chain, avoid scanning all unrelated
/// files for each successive declaration. No index survives the transaction.
#[derive(Default)]
pub(super) struct FactReaders {
    queries: usize,
    index: Option<ReaderIndex>,
}

impl FactReaders {
    pub(super) fn lookup(&mut self, states: &States, changed: &Reads) -> Files {
        if changed.is_empty() {
            return Files::new();
        }
        self.queries += 1;
        if self.queries == 3 && states.len() >= 32 {
            self.index = ReaderIndex::build(states);
        }
        if let Some(index) = &self.index {
            return index.lookup(changed);
        }
        let kinds = changed
            .iter()
            .map(SymbolDependency::namespace)
            .collect::<BTreeSet<_>>();
        let wildcard = changed
            .iter()
            .filter(|read| read.name.is_none())
            .map(SymbolDependency::namespace)
            .collect::<BTreeSet<_>>();
        states
            .iter()
            .filter_map(|(id, state)| {
                state
                    .fact_dependencies
                    .iter()
                    .any(|read| {
                        if read.name.is_none() {
                            kinds.contains(&read.namespace())
                        } else {
                            wildcard.contains(&read.namespace()) || changed.contains(read)
                        }
                    })
                    .then_some(*id)
            })
            .collect()
    }

    pub(super) fn replace(&mut self, id: SourceFileId, old: &Reads, new: &Reads) {
        let Some(index) = &mut self.index else { return };
        if old == new {
            return;
        }
        for read in old.difference(new) {
            if let Some(files) = index.readers.get_mut(read) {
                files.remove(&id);
                if files.is_empty() {
                    index.readers.remove(read);
                }
            }
        }
        for read in new.difference(old) {
            if !index.add(id, read) {
                // A replay may introduce many more reads than the initial pass.
                self.index = None;
                return;
            }
        }
    }
}

#[derive(Default)]
struct ReaderIndex {
    readers: BTreeMap<SymbolDependency, Files>,
    allocated: usize,
}

impl ReaderIndex {
    // Bound the additional keys and cloned strings even in large workspaces.
    // Count all insertions, including ones later removed by a replay.
    const MAX_WEIGHT: usize = 16 * 1024 * 1024;
    const ENTRY_WEIGHT: usize = 256;

    fn build(states: &States) -> Option<Self> {
        if states
            .values()
            .map(|s| s.fact_dependencies.len())
            .sum::<usize>()
            > Self::MAX_WEIGHT / Self::ENTRY_WEIGHT
        {
            return None;
        }
        let mut index = Self::default();
        for (id, state) in states {
            for read in &state.fact_dependencies {
                if !index.add(*id, read) {
                    return None;
                }
            }
        }
        Some(index)
    }

    fn add(&mut self, id: SourceFileId, read: &SymbolDependency) -> bool {
        self.allocated +=
            Self::ENTRY_WEIGHT + read.kind.len() + read.name.as_ref().map_or(0, String::len);
        if self.allocated > Self::MAX_WEIGHT {
            return false;
        }
        self.readers.entry(read.clone()).or_default().insert(id);
        true
    }

    fn lookup(&self, changed: &Reads) -> Files {
        let mut result = Files::new();
        let mut previous_kind = None;
        let mut all_names = false;
        for change in changed {
            if previous_kind != Some(change.namespace()) {
                previous_kind = Some(change.namespace());
                // None sorts before every concrete name of this kind.
                all_names = change.name.is_none();
                if all_names {
                    for (_, files) in self
                        .readers
                        .range(change..)
                        .take_while(|(read, _)| read.namespace() == change.namespace())
                    {
                        result.extend(files);
                    }
                } else {
                    let wildcard = SymbolDependency {
                        source: change.source,
                        kind: change.kind.clone(),
                        name: None,
                    };
                    if let Some(files) = self.readers.get(&wildcard) {
                        result.extend(files);
                    }
                }
            }
            if !all_names && let Some(files) = self.readers.get(change) {
                result.extend(files);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverted_lookup_matches_scans_before_and_after_dependency_changes_and_fallback() {
        let key = |kind: &str, name: Option<&str>| SymbolDependency {
            source: crate::SymbolFactSource::Definition,
            kind: kind.to_owned(),
            name: name.map(str::to_owned),
        };
        let keys = [
            key("a", None),
            key("a", Some("one")),
            key("a", Some("two")),
            key("b", None),
            key("b", Some("one")),
            SymbolDependency {
                source: crate::SymbolFactSource::Dispatch,
                ..key("a", None)
            },
            SymbolDependency {
                source: crate::SymbolFactSource::Dispatch,
                ..key("a", Some("one"))
            },
        ];
        let mut states = States::new();
        // One file for each combination of named and wildcard reads.
        for bits in 0..(1 << keys.len()) {
            let id = SourceFileId::new(bits);
            let mut state = crate::empty_file_state(
                &vfs::SourceFile {
                    id,
                    root_id: vfs::SourceRootId::new(1),
                    physical_path: text::AbsPath::normalize(
                        &std::env::temp_dir().join("reader.txt"),
                    ),
                    logical_path: text::LogicalPath::parse("reader.txt").unwrap(),
                    category_id: None,
                    resolution: rules::FileResolutionPolicy::Merge,
                },
                0,
            );
            for (bit, dependency) in keys.iter().enumerate() {
                if bits & (1 << bit) != 0 {
                    state.fact_dependencies.insert(dependency.clone());
                }
            }
            states.insert(id, Arc::new(state));
        }
        let mut readers = FactReaders::default();
        let compare = |readers: &mut FactReaders, states: &States| {
            for bits in 0_u8..(1 << keys.len()) {
                let changed = keys
                    .iter()
                    .enumerate()
                    .filter_map(|(bit, read)| (bits & (1 << bit) != 0).then_some(read.clone()))
                    .collect();
                let direct = FactReaders::default().lookup(states, &changed);
                assert_eq!(readers.lookup(states, &changed), direct);
            }
        };
        compare(&mut readers, &states);
        assert!(readers.index.is_some());
        for (&id, state) in &mut states {
            let new = if id.get() % 2 == 0 {
                Reads::from([keys[2].clone()])
            } else {
                Reads::new()
            };
            readers.replace(id, &state.fact_dependencies, &new);
            Arc::make_mut(state).fact_dependencies = new;
        }
        compare(&mut readers, &states);
        readers.index.as_mut().unwrap().allocated = ReaderIndex::MAX_WEIGHT;
        let (&id, state) = states.first_key_value().unwrap();
        let new = Reads::from([keys[3].clone()]);
        readers.replace(id, &state.fact_dependencies, &new);
        Arc::make_mut(states.get_mut(&id).unwrap()).fact_dependencies = new;
        assert!(readers.index.is_none());
        compare(&mut readers, &states);
    }
}
