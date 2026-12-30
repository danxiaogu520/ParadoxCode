//! Field families that can impose a nontrivial occurrence constraint.
use rules::ir::{FieldId, FieldIds, RulesIr, SchemaId};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn families(ir: &RulesIr, schema: SchemaId) -> Cow<'_, [FieldIds]> {
    if let Some(families) = ir.constrained_field_families(schema) {
        return Cow::Borrowed(families);
    }
    let schema = ir.schema(schema);
    let fields = || {
        schema
            .exact
            .values()
            .flat_map(|ids| ids.iter())
            .chain(schema.patterns.iter())
            .copied()
    };
    let constrained = fields()
        .filter_map(|id| {
            let field = ir.field(id);
            (field.card.min > 0 || field.card.max.is_some()).then_some(field.key.index())
        })
        .collect::<BTreeSet<_>>();
    if constrained.is_empty() {
        return Cow::Borrowed(&[]);
    }
    let mut families = BTreeMap::<usize, FieldIds>::new();
    for id in fields() {
        let key = ir.field(id).key.index();
        if constrained.contains(&key) {
            families.entry(key).or_default().push(id);
        }
    }
    Cow::Owned(
        families
            .into_values()
            .map(|mut family| {
                // Scope filtering may leave only the bounded overloads, so retain the
                // unbounded alternatives of a constrained family too.
                family.sort_unstable();
                family.dedup();
                family
            })
            .collect(),
    )
}

/// Direct properties in one physical container, in source order within each
/// dispatch target. Forms count the raw entries, including excess occurrences.
pub struct BlockOccurrences<'a> {
    fields: Entries<'a>,
}

// A small block needs just one list; index longer ones so wide schemas
// and heavily repeated fields still have logarithmic count lookups.
enum Entries<'a> {
    Short(Vec<(FieldId, &'a crate::HirProperty)>),
    Indexed(BTreeMap<FieldId, Vec<&'a crate::HirProperty>>),
}

impl Default for BlockOccurrences<'_> {
    fn default() -> Self {
        Self {
            fields: Entries::Short(Vec::new()),
        }
    }
}

/// A field family failed its total minimum or one spelling exceeded its maximum.
#[derive(Debug)]
pub struct Violation {
    pub field: FieldId,
    pub count: u32,
    pub minimum: u32,
    pub maximum: Option<u32>,
    pub excess: Option<(String, text::TextRange)>,
}

/// Name ordinals restart at each physical block. The first key range remains
/// the diagnostic anchor even when occurrences select different overloads.
#[derive(Default)]
pub(crate) struct KeyOccurrences(BTreeMap<String, (u32, text::TextRange)>);

impl KeyOccurrences {
    pub(crate) fn record(&mut self, property: &crate::HirProperty) -> u32 {
        let entry = self
            .0
            .entry(property.key.to_ascii_lowercase())
            .or_insert((0, property.key_range));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = entry.1.min(property.key_range);
        entry.0
    }
}

impl<'a> BlockOccurrences<'a> {
    pub fn record(&mut self, field: FieldId, property: &'a crate::HirProperty) {
        match &mut self.fields {
            Entries::Short(items) if items.len() < 8 => items.push((field, property)),
            Entries::Short(items) => {
                let mut fields = BTreeMap::<_, Vec<_>>::new();
                for &(id, item) in items.iter() {
                    fields.entry(id).or_default().push(item);
                }
                fields.entry(field).or_default().push(property);
                self.fields = Entries::Indexed(fields);
            }
            Entries::Indexed(fields) => fields.entry(field).or_default().push(property),
        }
    }

    pub fn count(&self, field: FieldId) -> u32 {
        let count = match &self.fields {
            Entries::Short(items) => items.iter().filter(|(id, _)| *id == field).count(),
            Entries::Indexed(fields) => fields.get(&field).map_or(0, Vec::len),
        };
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    fn record_keys(&self, field: FieldId, keys: &mut KeyOccurrences) {
        match &self.fields {
            Entries::Short(items) => {
                for &(id, property) in items {
                    if id == field {
                        keys.record(property);
                    }
                }
            }
            Entries::Indexed(fields) => {
                if let Some(items) = fields.get(&field) {
                    for property in items {
                        keys.record(property);
                    }
                }
            }
        }
    }

    /// Check only applicable overloads. Unknown structure can supply missing
    /// entries but cannot undo an excess already observed.
    pub fn violations(
        &self,
        ir: &RulesIr,
        schema: SchemaId,
        state: &crate::ScopeState,
        partial: bool,
    ) -> Vec<Violation> {
        let mut issues = Vec::new();
        for family in families(ir, schema).iter() {
            let mut applicable = family.iter().copied().filter(|id| {
                crate::checking::field_scope_validation(ir, *id, state)
                    == crate::analysis::Validation::Valid
            });
            let Some(field) = applicable.next() else {
                continue;
            };
            let mut minimum = 0;
            let mut maximum = Some(0);
            let mut total = 0u32;
            let active = std::iter::once(field).chain(applicable);
            for id in active.clone() {
                let card = ir.field(id).card;
                minimum = minimum.max(card.min);
                maximum = maximum.zip(card.max).map(|(a, b)| a.max(b));
                total = total.saturating_add(self.count(id));
            }
            if !partial && total < minimum {
                issues.push(Violation {
                    field,
                    count: total,
                    minimum,
                    maximum,
                    excess: None,
                });
            }
            // The maximum applies to each folded spelling. If the entire
            // family fits, no single spelling can exceed it.
            if let Some(limit) = maximum
                && total > limit
            {
                let mut keys = KeyOccurrences::default();
                for id in active {
                    self.record_keys(id, &mut keys);
                }
                for (key, (count, first)) in keys.0 {
                    if count > limit {
                        issues.push(Violation {
                            field,
                            count,
                            minimum,
                            maximum,
                            excess: Some((key, first)),
                        });
                    }
                }
            }
        }
        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_minimum_is_total_maximum_is_per_key_and_forms_keep_raw_counts() {
        use crate::ScopeState;
        let source = serde_json::from_str(
            r#"{
          "files":{"test":{"path":"test","root":"s"}},
          "schemas":{"s":{"patterns":[{"key":"scalar","card":"2..2","value":"int"}],
              "forms":[{"patterns":{"0":"2"}}]}}
        }"#,
        )
        .unwrap();
        let ir = rules::lower::lower(&[("test.json".into(), source)], Default::default()).unwrap();
        let schema = ir.schema_by_name("s").unwrap();
        let id = ir.schema(schema).patterns[0];
        let state = ScopeState::initial(crate::ScopeValue::Unknown);
        let range = text::TextRange::empty(0);
        let props = ["a", "b", "A", "a"].map(|key| crate::HirProperty {
            key: key.into(),
            key_range: range,
            range,
            operator: Some("=".into()),
            path: Default::default(),
            top_level: true,
            value_range: None,
            scalar: None,
        });
        let mut block = BlockOccurrences::default();
        for (index, prop) in props.iter().enumerate() {
            block.record(id, prop);
            let issues = block.violations(&ir, schema, &state, false);
            assert_eq!(issues.len(), usize::from(index == 0 || index == 3));
            assert_eq!(
                block.violations(&ir, schema, &state, true).len(),
                usize::from(index == 3)
            );
            let outcome = ir.match_forms(
                &ir.schema(schema).forms,
                |field| block.count(field),
                &rules::query::NoQueryContext,
            );
            assert_eq!(outcome == rules::ir::FormMatch::Match, index == 1);
        }
        // Cross the small-block boundary after a case-insensitive excess.
        for _ in 0..12 {
            block.record(id, &props[1]);
        }
        assert_eq!(block.count(id), 16);
        let issues = block.violations(&ir, schema, &state, false);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].excess, Some(("a".to_owned(), range)));
        assert_eq!(issues[0].count, 3);
        assert_eq!(issues[1].excess, Some(("b".to_owned(), range)));
        assert_eq!(issues[1].count, 13);
    }

    #[test]
    fn eu4_named_entries_separate_per_name_limits_from_pattern_totals() {
        let ir = game::eu4::first_party_ir().unwrap();
        for (name, allowed) in [
            ("idea_group_body", (0..=7).collect::<Vec<_>>()),
            ("government_ranks_body", (0..=10).collect()),
            (
                "government_reform_body__states_general_mechanic",
                vec![0, 2],
            ),
            ("religious_reform_group_body", vec![5]),
            ("effect__export_to_variable", vec![1]),
        ] {
            let schema = ir.schema(ir.schema_by_name(name).unwrap());
            let target = schema.patterns[0];
            let card = ir.field(target).card;
            assert_eq!((card.min, card.max), (0, Some(1)), "{name}");
            for count in 0..=allowed.iter().max().unwrap() + 1 {
                let outcome = ir.match_forms(
                    &schema.forms,
                    |id| {
                        assert_eq!(id, target, "{name}");
                        count
                    },
                    &rules::query::NoQueryContext,
                );
                assert_eq!(
                    outcome == rules::ir::FormMatch::Match,
                    allowed.contains(&count),
                    "{name} {count}"
                );
            }
        }
    }

    #[test]
    fn constrained_families_preserve_every_overload_in_the_production_ir() {
        let ir = game::eu4::first_party_ir().unwrap();
        let _ = rules::ir::RulesIr::shared_rule_hash(&ir);
        let schemas = ir
            .schemas
            .iter()
            .flat_map(|schema| ir.schema_instances(ir.strings().resolve(schema.name)))
            .collect::<BTreeSet<_>>();
        assert_eq!(schemas.len(), ir.schemas.len());
        let mut skipped = 0;
        for schema in schemas {
            let mut reference = BTreeMap::<usize, Vec<FieldId>>::new();
            for id in ir.fields(schema) {
                reference
                    .entry(ir.field(id).key.index())
                    .or_default()
                    .push(id);
            }
            let all = reference.len();
            let reference = reference
                .into_values()
                .filter(|family| {
                    family.iter().any(|id| {
                        let card = ir.field(*id).card;
                        card.min > 0 || card.max.is_some()
                    })
                })
                .collect::<Vec<_>>();
            skipped += all - reference.len();
            assert!(
                families(&ir, schema)
                    .iter()
                    .map(FieldIds::as_slice)
                    .eq(reference.iter().map(Vec::as_slice)),
                "{}",
                ir.strings().resolve(ir.schema(schema).name)
            );
        }
        assert!(
            skipped > 512,
            "the fixture must exercise unconstrained field families"
        );
    }
}
