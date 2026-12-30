//! Narrow the next discovery round to names whose answers may have changed.
//! Disk edits still invalidate the entire old and new reader components before
//! discovery so that mutually recursive generated facts cannot keep a seed alive.
use super::{BTreeSet, FileIndexShard, RulesIr, SymbolDependency, SymbolFactSource};

/// Keep order and multiplicity. An insertion can shift an otherwise identical
/// suffix, and reordering two different facts for one name is itself a change.
fn changed_rows<'a, T: PartialEq>(before: &'a [T], after: &'a [T]) -> impl Iterator<Item = &'a T> {
    let suffix = if before.len() == after.len() {
        0
    } else {
        before
            .iter()
            .rev()
            .zip(after.iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let before = &before[..before.len() - suffix];
    let after = &after[..after.len() - suffix];
    let common = before.len().min(after.len());
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| a != b)
        .flat_map(|(a, b)| [a, b])
        .chain(&before[common..])
        .chain(&after[common..])
}

pub(super) fn collect(
    before: &FileIndexShard,
    after: &FileIndexShard,
    ir: &RulesIr,
    changed: &mut BTreeSet<SymbolDependency>,
) {
    let mut add = |source, kind: &str, name: &str| {
        changed.insert(SymbolDependency::provided(source, kind, name));
    };
    for row in changed_rows(&before.definitions, &after.definitions) {
        add(SymbolFactSource::Definition, &row.kind, &row.name);
    }
    for row in changed_rows(&before.dynamic_definitions, &after.dynamic_definitions) {
        add(SymbolFactSource::Definition, &row.kind, &row.name);
    }
    for row in changed_rows(&before.definition_attributes, &after.definition_attributes) {
        add(SymbolFactSource::Definition, &row.kind, &row.name);
    }
    for row in changed_rows(&before.flag_writes, &after.flag_writes) {
        add(SymbolFactSource::Definition, &row.kind, &row.name);
    }
    match (&before.scope_dispatches, &after.scope_dispatches) {
        (Some(old), Some(new)) => {
            for row in changed_rows(old, new) {
                add(SymbolFactSource::Dispatch, &row.target.0, &row.target.1);
            }
        }
        (None, None) => {}
        _ => {
            // A single unavailable table can prevent *any* caller lookup
            // from returning a result, even for names absent in this shard.
            for ty in &ir.types {
                changed.insert(SymbolDependency {
                    source: SymbolFactSource::Dispatch,
                    kind: ir.strings.resolve(ty.name).to_ascii_lowercase(),
                    name: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::ir::{CallerRoot, ScopeDispatch};
    use text::TextRange;

    #[test]
    fn changed_rows_preserve_order_and_multiplicity_for_each_key() {
        assert_eq!(
            changed_rows(&[1, 2, 3], &[1, 4, 2, 3])
                .copied()
                .collect::<Vec<_>>(),
            [4]
        );
        // 0 and 1 are two values of the same name. 2 is an unrelated name.
        let variants = (0..=4)
            .flat_map(|len| {
                (0..3_usize.pow(len)).map(move |mut n| {
                    (0..len)
                        .map(|_| {
                            let row = n % 3;
                            n /= 3;
                            row
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        for old in &variants {
            for new in &variants {
                let changed = changed_rows(old, new).copied().collect::<BTreeSet<_>>();
                for name in 0..=1 {
                    if !changed.iter().any(|row| row / 2 == name) {
                        let matches = |row: &&usize| **row / 2 == name;
                        assert!(old.iter().filter(matches).eq(new.iter().filter(matches)));
                    }
                }
            }
        }
    }

    #[test]
    fn only_changed_providers_wake_readers_in_their_namespace() {
        let ir = rules::lower::lower(
            &[(
                "kinds.json".into(),
                serde_json::from_value(serde_json::json!({"types":{"flag":{},"event":{}}}))
                    .unwrap(),
            )],
            Default::default(),
        )
        .unwrap();
        let mut before = FileIndexShard {
            file_id: vfs::SourceFileId::new(1),
            definitions: vec![],
            references: vec![],
            dynamic_definitions: vec![],
            definition_attributes: vec![],
            flag_writes: vec![],
            syntax_error_count: 0,
            reference_coverage_known: true,
            scope_dispatches: Some(Box::default()),
        };
        let write = |name: &str| crate::FlagWrite {
            kind: "Flag".into(),
            name: name.into(),
            range: TextRange::empty(0),
        };
        before.flag_writes.push(write("unchanged"));
        let mut after = before.clone();
        after.flag_writes.push(write("generated_$param$"));
        after.scope_dispatches = Some(
            vec![ScopeDispatch {
                target: ("Event".into(), "Start".into()),
                subtype: None,
                root: CallerRoot::Unknown,
            }]
            .into_boxed_slice(),
        );
        let mut changed = BTreeSet::new();
        collect(&before, &after, &ir, &mut changed);
        assert_eq!(
            changed,
            BTreeSet::from([
                SymbolDependency {
                    source: SymbolFactSource::Definition,
                    kind: "flag".into(),
                    name: None
                },
                SymbolDependency {
                    source: SymbolFactSource::Dispatch,
                    kind: "event".into(),
                    name: Some("start".into())
                },
            ])
        );
        changed.clear();
        after.flag_writes.clear();
        after.scope_dispatches = None;
        collect(&after, &before, &ir, &mut changed);
        for kind in ["event", "flag"] {
            assert!(changed.contains(&SymbolDependency {
                source: SymbolFactSource::Dispatch,
                kind: kind.into(),
                name: None
            }));
        }
    }
}
