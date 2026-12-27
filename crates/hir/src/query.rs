//! Source-container context for rule field queries.
//!
//! Selectors inspect the physical sibling property before projecting the matched
//! rule field. Repeated containers with the same path must never share selectors.
use crate::HirProperty;
use rules::query::{QueryContext, SiblingValue};
use rules::source::RepeatPolicy;
use std::borrow::Cow;
use text::TextRange;

/// Reuses physical-container membership across queries over one source-ordered file.
pub struct PropertyQueryIndex<'a> {
    properties: &'a [HirProperty],
    parents: Vec<Option<usize>>,
    children: Vec<Vec<&'a HirProperty>>,
    roots: Vec<&'a HirProperty>,
    containers: std::collections::BTreeMap<TextRange, usize>,
}

impl<'a> PropertyQueryIndex<'a> {
    pub fn new(properties: &'a [HirProperty]) -> Self {
        let children = crate::scope::property_children(properties);
        let mut parents = vec![None; properties.len()];
        for (parent, children) in children.iter().enumerate() {
            for &child in children {
                parents[child] = Some(parent);
            }
        }
        let mut containers = std::collections::BTreeMap::new();
        for (index, property) in properties.iter().enumerate() {
            if let Some(range) = property.value_range {
                containers.entry(range).or_insert(index);
            }
        }
        Self {
            properties,
            parents,
            children: children
                .into_iter()
                .map(|indices| {
                    indices
                        .into_iter()
                        .map(|index| &properties[index])
                        .collect()
                })
                .collect(),
            roots: properties
                .iter()
                .filter(|property| property.top_level)
                .collect(),
            containers,
        }
    }

    pub fn for_property(&self, property: &HirProperty) -> PropertyQueryContext<'_> {
        let index = self
            .properties
            .partition_point(|candidate| candidate.key_range < property.key_range);
        if !self
            .properties
            .get(index)
            .is_some_and(|candidate| candidate.key_range == property.key_range)
        {
            return PropertyQueryContext::for_property(self.properties, property);
        }
        let siblings = match self.parents[index] {
            Some(parent) if self.properties[parent].value_range.is_some() => &self.children[parent],
            Some(_) => return PropertyQueryContext::for_property(self.properties, property),
            None => &self.roots,
        };
        PropertyQueryContext::borrowed(siblings)
    }

    /// Return the direct owner of a physical value range.
    pub fn owner(&self, container: TextRange) -> Option<&'a HirProperty> {
        self.containers
            .get(&container)
            .map(|index| &self.properties[*index])
    }

    /// The CST scalar stream includes the right side of assignments. Only
    /// unkeyed tokens belonging directly to this block are list elements.
    /// An unknown child block still owns its contents even if it has no schema.
    pub fn is_direct_item(&self, container: TextRange, range: TextRange) -> bool {
        if range.start() < container.start() || range.end() > container.end() {
            return false;
        }
        let mut cursor = self
            .properties
            .partition_point(|property| property.key_range.start() <= range.start())
            .checked_sub(1);
        while let Some(index) = cursor {
            let property = &self.properties[index];
            if range.end() <= property.range.end() {
                return property.scalar.is_none() && property.value_range == Some(container);
            }
            cursor = self.parents[index];
        }
        self.owner(container).is_none()
    }

    pub fn in_container(&self, container: TextRange) -> PropertyQueryContext<'_> {
        match self.containers.get(&container) {
            Some(&parent) => PropertyQueryContext::borrowed(&self.children[parent]),
            None => PropertyQueryContext::in_container(self.properties, container),
        }
    }
}

/// Direct properties in one physical script container.
pub struct PropertyQueryContext<'a> {
    properties: Cow<'a, [&'a HirProperty]>,
    unknown_ranges: &'a [TextRange],
    defer_templates: bool,
}

impl<'a> PropertyQueryContext<'a> {
    /// Creates the context containing the supplied property, excluding descendants.
    pub fn for_property(properties: &'a [HirProperty], property: &HirProperty) -> Self {
        let parent = properties
            .iter()
            .filter(|parent| {
                parent.path.len() + 1 == property.path.len()
                    && property.path.starts_with(&parent.path)
                    && parent.range.start() <= property.range.start()
                    && property.range.end() <= parent.range.end()
            })
            .min_by_key(|parent| parent.range.len());
        match parent {
            Some(parent) => {
                Self::in_container(properties, parent.value_range.unwrap_or(parent.range))
            }
            None => Self::new(properties.iter().filter(|item| item.top_level).collect()),
        }
    }

    /// Creates a context for a container selected by an editor schema fact.
    pub fn for_container(properties: &'a [HirProperty], container: TextRange) -> Self {
        Self::in_container(properties, container)
    }

    /// Selects direct properties in a physical container, excluding nested bodies.
    pub fn in_container(properties: &'a [HirProperty], container: TextRange) -> Self {
        let contained = properties
            .iter()
            .filter(|property| {
                container.start() <= property.range.start()
                    && property.range.end() <= container.end()
            })
            .collect::<Vec<_>>();
        let depth = contained.iter().map(|property| property.path.len()).min();
        Self::new(
            contained
                .into_iter()
                .filter(|property| Some(property.path.len()) == depth)
                .collect(),
        )
    }

    /// Direct inputs for a reader whose repeated blocks write to one slot.
    /// Only combine siblings in this physical parent. Ordinary selectors and
    /// cardinality checks still use the individual containers.
    pub fn repeated_block_inputs(
        &self,
        hir: &'a crate::HirFile,
        name: &str,
        field: rules::ir::FieldId,
    ) -> Option<Self> {
        let mut inputs = Vec::new();
        for block in self.properties.iter() {
            if block.key.contains('$') || self.unknown(block.key_range) {
                return None;
            }
            if !block.key.eq_ignore_ascii_case(name) {
                continue;
            }
            let range = block.value_range?;
            if block.operator.is_none()
                || block.scalar.is_some()
                || hir.field_fact_at(block.key_range)?.fields.as_slice() != [field]
                || hir.parameter_conditionals().iter().any(|guard| {
                    block.range.start() < guard.range.end()
                        && guard.range.start() < block.range.end()
                })
                || hir.syntax().errors().iter().any(|error| {
                    range.start() <= error.range.start() && error.range.start() <= range.end()
                })
            {
                return None;
            }
            inputs.extend(
                hir.properties_in_range(range)
                    .filter(|p| p.path.len() == block.path.len() + 1),
            );
        }
        Some(Self::new(inputs).defer_templates(true))
    }

    pub(crate) fn from_indices(properties: &'a [HirProperty], indices: &[usize]) -> Self {
        Self::new(indices.iter().map(|index| &properties[*index]).collect())
    }

    fn new(properties: Vec<&'a HirProperty>) -> Self {
        Self {
            properties: Cow::Owned(properties),
            unknown_ranges: &[],
            defer_templates: false,
        }
    }

    fn borrowed(properties: &'a [&'a HirProperty]) -> Self {
        Self {
            properties: Cow::Borrowed(properties),
            unknown_ranges: &[],
            defer_templates: false,
        }
    }

    /// Editing holes do not prove a missing or invalid selector.
    pub fn with_unknown_ranges(mut self, ranges: &'a [TextRange]) -> Self {
        self.unknown_ranges = ranges;
        self
    }

    /// Unbound definition-side Template tokens defer selection until instantiation.
    pub fn defer_templates(mut self, defer: bool) -> Self {
        self.defer_templates = defer;
        self
    }

    /// Source token supplying a sibling selector, when the property is present.
    pub fn source_range(&self, name: &str) -> Option<TextRange> {
        self.properties
            .iter()
            .find(|property| property.key.eq_ignore_ascii_case(name))
            .map(|property| {
                property
                    .scalar
                    .as_ref()
                    .map_or(property.key_range, |scalar| scalar.range)
            })
    }

    /// Ordered slot readers cannot infer roles across a potential key or argument hole.
    pub(crate) fn known_entries(&self) -> Option<&[&'a HirProperty]> {
        (!self.properties.iter().any(|p| {
            p.operator.is_none()
                || self.unknown(p.key_range)
                || (self.defer_templates && p.key.contains('$'))
                || p.scalar.as_ref().is_some_and(|s| {
                    self.unknown(s.range) || (self.defer_templates && s.value.contains('$'))
                })
        }))
        .then_some(&self.properties)
    }

    fn unknown(&self, range: TextRange) -> bool {
        self.unknown_ranges
            .iter()
            .any(|unknown| unknown.start() < range.end() && range.start() < unknown.end())
    }
}

impl QueryContext for PropertyQueryContext<'_> {
    fn sibling(&self, name: &str) -> SiblingValue<'_> {
        self.select(name, None).0
    }

    fn repeated_sibling(&self, name: &str, policy: RepeatPolicy) -> SiblingValue<'_> {
        self.select(name, Some(policy)).0
    }

    fn scalar_input(
        &self,
        name: &str,
        repeat: Option<RepeatPolicy>,
    ) -> (SiblingValue<'_>, Option<TextRange>) {
        self.select(name, repeat)
    }
}

impl PropertyQueryContext<'_> {
    fn select(
        &self,
        name: &str,
        policy: Option<RepeatPolicy>,
    ) -> (SiblingValue<'_>, Option<TextRange>) {
        let mut found = None;
        let mut unknown_key = false;
        for property in self.properties.iter() {
            if self.unknown(property.key_range)
                || self.defer_templates && property.key.contains('$')
            {
                unknown_key = true;
                continue;
            }
            if property.key.eq_ignore_ascii_case(name) {
                if policy.is_none() && found.is_some() {
                    return (SiblingValue::Duplicate, None);
                }
                found = Some(*property);
                match policy {
                    Some(RepeatPolicy::First) => break,
                    Some(RepeatPolicy::Last) => unknown_key = false,
                    None => {}
                }
            }
        }
        if unknown_key {
            return (SiblingValue::Deferred, None);
        }
        let Some(property) = found else {
            return (SiblingValue::Missing, None);
        };
        let span = Some(
            property
                .scalar
                .as_ref()
                .map_or(property.key_range, |s| s.range),
        );
        let value = match property.scalar.as_ref() {
            _ if property.operator.is_none() => SiblingValue::Deferred,
            None if property.value_range.is_none() => SiblingValue::Deferred,
            None => SiblingValue::Invalid,
            Some(scalar)
                if self.unknown(scalar.range)
                    || self.defer_templates && scalar.value.contains('$') =>
            {
                SiblingValue::Deferred
            }
            Some(scalar) => SiblingValue::Scalar(&scalar.value),
        };
        (value, span)
    }
}

/// Immutable sibling evidence retained by Template parameter sites.
#[derive(Clone, Debug, Default)]
pub struct OwnedQueryContext {
    pub(crate) values: std::sync::Arc<std::collections::BTreeMap<String, OwnedSibling>>,
    pub(crate) unknown_key: bool,
    pub(crate) retained_bytes: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum OwnedSibling {
    Scalar(String),
    Repeated(Box<[OwnedSibling; 2]>),
    Invalid,
    Deferred,
}

impl OwnedSibling {
    fn scalar_bytes(&self) -> usize {
        match self {
            Self::Scalar(text) => text.len(),
            _ => 0,
        }
    }

    fn evidence(&self) -> SiblingValue<'_> {
        match self {
            Self::Scalar(text) => SiblingValue::Scalar(text),
            Self::Repeated(_) => SiblingValue::Duplicate,
            Self::Deferred => SiblingValue::Deferred,
            Self::Invalid => SiblingValue::Invalid,
        }
    }
}

impl OwnedQueryContext {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.retained_bytes
    }

    pub(crate) fn insert(&mut self, name: String, value: OwnedSibling) {
        use std::collections::btree_map::Entry;
        match std::sync::Arc::make_mut(&mut self.values).entry(name.to_ascii_lowercase()) {
            Entry::Vacant(entry) => {
                self.retained_bytes += entry.key().len() + 64 + value.scalar_bytes();
                entry.insert(value);
            }
            Entry::Occupied(mut entry) => {
                // Retain only the two endpoints. Ordinary sibling queries continue
                // to see a duplicate, including on Template argument sites.
                self.retained_bytes += value.scalar_bytes();
                if let OwnedSibling::Repeated(pair) = entry.get_mut() {
                    self.retained_bytes -= pair[1].scalar_bytes();
                    pair[1] = value;
                } else {
                    self.retained_bytes += std::mem::size_of::<[OwnedSibling; 2]>();
                    let first = entry.insert(OwnedSibling::Deferred);
                    entry.insert(OwnedSibling::Repeated(Box::new([first, value])));
                }
            }
        }
    }
}

impl PropertyQueryContext<'_> {
    pub(crate) fn to_owned(&self) -> OwnedQueryContext {
        let mut result = OwnedQueryContext::default();
        for property in self.properties.iter() {
            if self.unknown(property.key_range)
                || self.defer_templates && property.key.contains('$')
            {
                result.unknown_key = true;
                continue;
            }
            let value = match &property.scalar {
                Some(scalar)
                    if self.unknown(scalar.range)
                        || self.defer_templates && scalar.value.contains('$') =>
                {
                    OwnedSibling::Deferred
                }
                Some(scalar) => OwnedSibling::Scalar(scalar.value.clone()),
                None if property.value_range.is_none() || property.operator.is_none() => {
                    OwnedSibling::Deferred
                }
                None => OwnedSibling::Invalid,
            };
            result.insert(property.key.clone(), value);
        }
        result
    }
}

impl QueryContext for OwnedQueryContext {
    fn sibling(&self, name: &str) -> SiblingValue<'_> {
        let entry = self.values.get(&name.to_ascii_lowercase());
        if self.unknown_key && !matches!(entry, Some(OwnedSibling::Repeated(_))) {
            return SiblingValue::Deferred;
        }
        entry.map_or(SiblingValue::Missing, OwnedSibling::evidence)
    }

    fn repeated_sibling(&self, name: &str, policy: RepeatPolicy) -> SiblingValue<'_> {
        if self.unknown_key {
            return SiblingValue::Deferred;
        }
        match self.values.get(&name.to_ascii_lowercase()) {
            Some(OwnedSibling::Repeated(pair)) => match policy {
                RepeatPolicy::First => pair[0].evidence(),
                RepeatPolicy::Last => pair[1].evidence(),
            },
            Some(value) => value.evidence(),
            None => SiblingValue::Missing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Validation;
    use crate::{ScopeState, ScopeValue};
    use rules::ir::{FieldValue, NoSymbolFacts, Shape};
    use std::sync::Arc;

    fn rules() -> rules::ir::RulesIr {
        rules::lower::lower(&[("query.json".into(), serde_json::from_str(r#"{
          "files":{"test":{"path":"test","ext":"txt","root":"root"}},
          "types":{"country":{},"religion":{}},
          "schemas":{
            "root":{"fields":{"group":{"body":"select","card":"0..*"}}},
            "select":{"fields":{
              "on_trigger":{"value":"keysof<triggers,shape=scalar>","card":"0..*"},
              "value":{"value":"valuesof<triggers,key=sibling<on_trigger>,shape=scalar>","card":"0..*"}
            }},
            "triggers":{"fields":{
              "tag":{"value":"ref<country>","card":"0..*"},
              "faith":{"value":"ref<religion>","card":"0..*"},
              "count":{"value":"int","card":"0..*"},
              "flag":{"value":"bool","card":"0..*"},
              "nested":{"body":"empty","card":"0..*"}
            }},
            "empty":{}
          }
        }"#).unwrap())], Default::default()).unwrap()
    }

    struct Facts;
    impl rules::ir::SymbolFacts for Facts {
        fn type_member(&self, _: rules::ir::TypeId, name: &str) -> bool {
            matches!(name, "AAA" | "catholic")
        }
    }

    fn lower(ir: &rules::ir::RulesIr, source: &str, schema: &str) -> crate::HirFile {
        crate::lower_ir_schema(
            Arc::new(parser::parse(parser::FileFormat::Script, source)),
            ir,
            ir.schema_by_name(schema).unwrap(),
            Default::default(),
            ScopeState::initial(ScopeValue::Unknown),
            &Facts,
        )
    }

    #[test]
    fn decimal_conversion_follows_selection_and_preserves_provenance() {
        use rules::ir::{DecimalRead, ScalarOrigin};
        let source = serde_json::from_str(
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "schemas":{"s":{"fields":{
                "a":{"value":"float[0..100]","card":"0..1","decimal_places":0,"repeat":"last","default":"0"},
                "b":{"value":"float","card":"0..*","decimal_places":3,"repeat":"first"}
            }}}
        }"#,
        ).unwrap();
        let ir = rules::lower::lower(&[("read.json".into(), source)], Default::default()).unwrap();
        let schema = ir.schema_by_name("s").unwrap();
        let id = |name| ir.lookup_exact(schema, name, Shape::Scalar).next().unwrap();
        let empty = PropertyQueryContext::in_container(&[], TextRange::empty(0));
        let omitted = ir.read_scalar(id("a"), &empty, &NoSymbolFacts);
        assert_eq!(omitted.origin, Some(ScalarOrigin::Default(id("a"))));
        assert_eq!(omitted.decimal(&ir), Some(DecimalRead::Exact("0")));
        let hir = lower(&ir, "a = 31 a = 30.5 b = -0.1234 b = 6", "s");
        let props = hir.properties();
        let ctx = PropertyQueryContext::for_property(props, &props[0]);
        for (name, index, raw, value, places) in
            [("a", 1, "30.5", "30", 0), ("b", 2, "-0.1234", "-0.123", 3)]
        {
            let field = id(name);
            let read = ir.read_scalar(field, &ctx, &NoSymbolFacts);
            assert_eq!(
                read.origin,
                Some(ScalarOrigin::Explicit {
                    field,
                    range: Some(props[index].scalar.as_ref().unwrap().range)
                })
            );
            assert_eq!(read.value, SiblingValue::Scalar(raw));
            assert_eq!(
                read.decimal(&ir),
                Some(DecimalRead::Truncated { value, places })
            );
            assert_eq!(ir.effective_scalar(field, &ctx, &NoSymbolFacts), read.value);
        }
        let hir = lower(&ir, "a = 30.5 a = 100.5", "s");
        let ctx = PropertyQueryContext::for_property(hir.properties(), &hir.properties()[0]);
        let invalid = ir.read_scalar(id("a"), &ctx, &NoSymbolFacts);
        assert_eq!(invalid.value, SiblingValue::Invalid);
        assert_eq!(invalid.decimal(&ir), None);
    }

    #[test]
    fn defaults_require_proven_absence_and_keep_explicit_provenance() {
        use rules::ir::{FormMatch, ScalarOrigin};
        let source = serde_json::from_str(
r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "mixins":{"m":{"fields":{"a":{"value":"bool","card":"1","default":"no","repeat":"first"}}}},
            "schemas":{"s":{"include":["m"],"fields":{
                "b":{"value":"bool","card":"0..1","default":"no","repeat":"last"},
                "c":{"value":"bool","card":"0..1","default":"yes"},
                "d":{"value":"bool","card":"0..1"}
            },"forms":[{"values":{"a":"no"}}]}}
        }"#,
).unwrap();
        let ir =
            rules::lower::lower(&[("defaults.json".into(), source)], Default::default()).unwrap();
        let schema = ir.schema_by_name("s").unwrap();
        let id = |name| ir.lookup_exact(schema, name, Shape::Scalar).next().unwrap();
        let empty = PropertyQueryContext::in_container(&[], TextRange::empty(0));
        let read = ir.read_scalar(id("a"), &empty, &NoSymbolFacts);
        assert_eq!(read.value, SiblingValue::Scalar("no"));
        assert_eq!(read.origin, Some(ScalarOrigin::Default(id("a"))));
        assert!(
            ir.strings
                .resolve(ir.provenance_of(id("a")).unwrap().pointer)
                .contains("/mixins/m/fields/a")
        );
        assert_eq!(
            ir.read_scalar(id("d"), &empty, &NoSymbolFacts).value,
            SiblingValue::Missing
        );
        assert_eq!(
            ir.read_scalar(id("a"), &rules::query::NoQueryContext, &NoSymbolFacts)
                .value,
            SiblingValue::Deferred
        );
        assert_eq!(
            ir.effective_scalar(id("a"), &empty, &NoSymbolFacts),
            SiblingValue::Missing
        );
        assert_eq!(
            ir.match_forms(&ir.schema(schema).forms, |_| 0, &empty),
            FormMatch::Mismatch
        );
        let state = ScopeState::initial(ScopeValue::Unknown);
        assert_eq!(
            crate::cardinality::BlockOccurrences::default()
                .violations(&ir, schema, &state, false)
                .len(),
            1
        );
        let hir = lower(&ir, "a = no A = yes b = yes B = no c = yes c = no", "s");
        let props = hir.properties();
        let ctx = PropertyQueryContext::for_property(props, &props[0]);
        for (name, index) in [("a", 0usize), ("b", 3)] {
            let read = ir.read_scalar(id(name), &ctx, &NoSymbolFacts);
            assert_eq!(read.value, SiblingValue::Scalar("no"));
            assert_eq!(
                read.origin,
                Some(ScalarOrigin::Explicit {
                    field: id(name),
                    range: Some(props[index].scalar.as_ref().unwrap().range)
                })
            );
            assert_eq!(
                ir.read_scalar(id(name), &ctx.to_owned(), &NoSymbolFacts)
                    .value,
                read.value
            );
        }
        assert_eq!(
            ir.match_forms(&ir.schema(schema).forms, |_| 2, &ctx),
            FormMatch::Match
        );
        assert_eq!(
            ir.read_scalar(id("c"), &ctx, &NoSymbolFacts).value,
            SiblingValue::Duplicate
        );
        for (text, expected) in [
            ("b = yes b = bad", SiblingValue::Invalid),
            ("b = $V$", SiblingValue::Deferred),
            ("$KEY$ = no", SiblingValue::Deferred),
            ("b =", SiblingValue::Invalid),
        ] {
            let hir = lower(&ir, text, "s");
            let ctx = PropertyQueryContext::for_property(hir.properties(), &hir.properties()[0])
                .defer_templates(true);
            let read = ir.read_scalar(id("b"), &ctx, &NoSymbolFacts);
            assert_eq!(read.value, expected, "{text}");
            assert!(!matches!(read.origin, Some(ScalarOrigin::Default(_))));
        }
    }

    #[test]
    fn repeated_form_selectors_keep_raw_counts_and_only_read_the_chosen_endpoint() {
        use rules::ir::FormMatch::{Match, Mismatch, Unknown};
        let source = serde_json::from_str(
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "mixins":{"m":{"fields":{"a":{"card":"0..*","value":"bool","repeat":"first"}}}},
            "schemas":{"s":{"include":["m"],
                "fields":{"b":{"card":"0..*","value":"bool","repeat":"last"}},
                "forms":[{"fields":{"a":"2","b":"2"},"values":{"a":"yes","b":"no"}}]}}
        }"#,
        )
        .unwrap();
        let ir = rules::lower::lower(&[("test.json".into(), source)], Default::default()).unwrap();
        let schema = ir.schema(ir.schema_by_name("s").unwrap());
        for (text, expected) in [
            ("A = yes a = no b = yes B = no", Match),
            ("a = no a = yes b = yes b = no", Mismatch),
            ("a = yes a = no b = no b = yes", Mismatch),
            ("a = yes b = no b = no", Mismatch),
            ("a = yes a = no b = no b = bad", Unknown),
            ("a = $ARG$ a = yes b = yes b = no", Unknown),
            ("a = yes a = $ARG$ b = $ARG$ b = no", Match),
            ("a = yes a = no b = no b = $ARG$", Unknown),
            ("a = yes a = no b = no b = no b = no", Mismatch),
        ] {
            let hir = lower(&ir, text, "s");
            let props = hir.properties();
            let context =
                PropertyQueryContext::for_property(props, &props[0]).defer_templates(true);
            let owned = context.to_owned();
            let count = |id| {
                let rules::ir::Matcher::Literal(name) = ir.matcher(ir.field(id).key) else {
                    panic!()
                };
                props
                    .iter()
                    .filter(|p| p.key.eq_ignore_ascii_case(ir.strings().resolve(*name)))
                    .count() as u32
            };
            assert_eq!(
                ir.match_forms(&schema.forms, count, &context),
                expected,
                "{text}"
            );
            assert_eq!(
                ir.match_forms(&schema.forms, count, &owned),
                expected,
                "{text}"
            );
            assert_eq!(context.sibling("b"), SiblingValue::Duplicate);
            assert_eq!(owned.sibling("b"), SiblingValue::Duplicate);
        }
    }

    #[test]
    fn eu4_last_scalar_read_keeps_an_invalid_endpoint_unresolved() {
        let ir = game::eu4::first_party_ir().unwrap();
        for (schema, key, first, last) in [
            ("trigger__estate_loyalty", "loyalty", "100", "0"),
            ("effect__set_variable", "value", "6", "8"),
            ("effect__region", "amount", "2", "5"),
            ("effect__area", "type", "random", "random_repeating"),
        ] {
            let field = ir
                .lookup_exact(ir.schema_by_name(schema).unwrap(), key, Shape::Scalar)
                .next()
                .unwrap();
            for (end, expected) in [
                (last, SiblingValue::Scalar(last)),
                ("bad", SiblingValue::Invalid),
            ] {
                let text = format!("{key} = {first} {key} = {end}");
                let hir = lower(&ir, &text, schema);
                let props = hir.properties();
                let context = PropertyQueryContext::for_property(props, &props[0]);
                assert_eq!(
                    ir.effective_scalar(field, &context, &NoSymbolFacts),
                    expected,
                    "{schema} {text}"
                );
            }
        }
    }

    #[test]
    fn indexed_queries_preserve_repeated_nested_and_recovered_containers() {
        let ir = rules();
        for source in [
            "group = { on_trigger = tag value = AAA } group = { on_trigger = faith value = catholic }",
            "group = { on_trigger = tag group = { on_trigger = faith value = catholic } value = AAA }",
            "group = { on_trigger = flag on_trigger = count value = yes } group = { on_trigger = {} value = yes }",
            "group = { on_trigger = tag value = AAA group = { on_trigger =",
        ] {
            let hir = lower(&ir, source, "root");
            let index = PropertyQueryIndex::new(hir.properties());
            for property in hir.properties() {
                let indexed = index.for_property(property);
                let scanned = PropertyQueryContext::for_property(hir.properties(), property);
                for name in ["on_trigger", "value", "group", "missing"] {
                    assert_eq!(indexed.sibling(name), scanned.sibling(name));
                    assert_eq!(indexed.source_range(name), scanned.source_range(name));
                }
                if let Some(range) = property.value_range {
                    let indexed = index.in_container(range);
                    let scanned = PropertyQueryContext::in_container(hir.properties(), range);
                    for name in ["on_trigger", "value", "group"] {
                        assert_eq!(indexed.sibling(name), scanned.sibling(name));
                    }
                }
            }
        }
    }

    #[test]
    fn indexed_queries_borrow_siblings_in_large_files() {
        let ir = rules();
        let source = "group = { on_trigger = tag value = AAA }\n".repeat(2048);
        let hir = lower(&ir, &source, "root");
        let index = PropertyQueryIndex::new(hir.properties());
        for property in hir.properties() {
            let context = index.for_property(property);
            assert!(matches!(context.properties, Cow::Borrowed(_)));
            if property.top_level {
                assert_eq!(context.properties.len(), 2048);
            } else {
                assert_eq!(context.properties.len(), 2);
                assert_eq!(context.sibling("on_trigger"), SiblingValue::Scalar("tag"));
            }
        }
    }

    #[test]
    fn query_siblings_stay_in_their_physical_container_and_project_references() {
        let ir = rules();
        let hir = lower(
            &ir,
            "group = { on_trigger = tag value = AAA } group = { on_trigger = faith value = catholic }",
            "root",
        );
        let references = hir
            .references()
            .iter()
            .map(|reference| (reference.kind.as_ref(), reference.name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            references,
            vec![("country", "AAA"), ("religion", "catholic")]
        );
        assert!(hir.depends_on_symbol_facts());
        for property in hir
            .properties()
            .iter()
            .filter(|property| property.key == "value")
        {
            let context = PropertyQueryContext::for_property(hir.properties(), property);
            assert_eq!(
                context.sibling("on_trigger"),
                SiblingValue::Scalar(if property.scalar.as_ref().unwrap().value == "AAA" {
                    "tag"
                } else {
                    "faith"
                })
            );
        }
    }

    #[test]
    fn concrete_bad_selectors_reject_while_unbound_templates_defer() {
        let ir = rules();
        let schema = ir.schema_by_name("select").unwrap();
        let FieldValue::Scalar(matcher) = ir
            .field(ir.lookup(schema, "value", Shape::Scalar).next().unwrap())
            .value
        else {
            panic!("scalar");
        };
        for (source, expected) in [
            ("value = yes", SiblingValue::Missing),
            (
                "on_trigger = flag on_trigger = count value = yes",
                SiblingValue::Duplicate,
            ),
            ("on_trigger = {} value = yes", SiblingValue::Invalid),
        ] {
            let hir = lower(&ir, source, "select");
            let property = hir
                .properties()
                .iter()
                .find(|property| property.key == "value")
                .unwrap();
            let context = PropertyQueryContext::for_property(hir.properties(), property);
            assert_eq!(context.sibling("on_trigger"), expected);
            assert_eq!(
                crate::checking::scalar_validation_with_context(
                    &ir,
                    matcher,
                    "yes",
                    &ScopeState::initial(ScopeValue::Unknown),
                    &NoSymbolFacts,
                    &context
                ),
                Validation::Invalid
            );
        }
        let hir = lower(&ir, "on_trigger = $SELECT$ value = yes", "select");
        let property = hir
            .properties()
            .iter()
            .find(|property| property.key == "value")
            .unwrap();
        let context =
            PropertyQueryContext::for_property(hir.properties(), property).defer_templates(true);
        assert_eq!(context.sibling("on_trigger"), SiblingValue::Deferred);
        assert_eq!(
            crate::checking::scalar_validation_with_context(
                &ir,
                matcher,
                "yes",
                &ScopeState::initial(ScopeValue::Unknown),
                &NoSymbolFacts,
                &context
            ),
            Validation::Unknown
        );
    }

    #[test]
    fn a_concrete_instance_rechecks_the_selected_value_domain() {
        let ir = rules();
        for (source, invalid) in [
            ("on_trigger = flag value = yes", false),
            ("on_trigger = count value = yes", true),
            ("value = yes", true),
        ] {
            let hir = lower(&ir, source, "select");
            let rendered = crate::template_text::RenderedTemplate {
                text: source.into(),
                ..Default::default()
            };
            let checked = crate::checking::check_fragment::<std::convert::Infallible>(
                &ir,
                &hir,
                &Facts,
                &rendered,
                &mut || Ok(()),
            )
            .unwrap();
            assert_eq!(
                checked
                    .value
                    .iter()
                    .any(|issue| issue.kind == crate::checking::IssueKind::Value),
                invalid,
                "{source}: {:?}",
                checked.value
            );
        }
    }
    #[test]
    fn selector_failures_are_reported_once_per_container() {
        let ir = rules();
        for (source, wording) in [
            ("value = yes value = no", "missing sibling selector"),
            (
                "on_trigger = flag on_trigger = count value = yes value = no",
                "duplicate sibling selector",
            ),
            ("on_trigger = {} value = yes value = no", "must be a scalar"),
        ] {
            let hir = lower(&ir, source, "select");
            let rendered = crate::template_text::RenderedTemplate {
                text: source.into(),
                ..Default::default()
            };
            let checked = crate::checking::check_fragment::<std::convert::Infallible>(
                &ir,
                &hir,
                &Facts,
                &rendered,
                &mut || Ok(()),
            )
            .unwrap();
            let issues = checked
                .value
                .iter()
                .filter(|issue| issue.explanation.contains(wording))
                .collect::<Vec<_>>();
            assert_eq!(issues.len(), 1, "{source}: {:?}", checked.value);
            assert!(
                !checked
                    .value
                    .iter()
                    .any(|issue| issue.explanation.contains("value `yes`")
                        || issue.explanation.contains("value `no`")),
                "{:?}",
                checked.value
            );
        }
    }
    #[test]
    fn unrelated_sibling_queries_do_not_disable_legacy_switch_validation() {
        let ir = rules::lower::lower(&[("legacy.json".into(),serde_json::from_str(r#"{
          "files":{"test":{"path":"test","ext":"txt","root":"root"}},
          "schemas":{
            "root":{"fields":{"switch":{"body":"legacy","card":"0..*","control":{"kind":"switch","on":"on","selector_schema":"trigger"}}}},
            "legacy":{"fields":{"on":{"value":"scalar","card":"0..*"},"audit":{"value":"valuesof<other,key=sibling<on>>","card":"0..1"}},"patterns":[{"key":"scalar","body":"empty","card":"0..*"}]},
            "trigger":{"fields":{"flag":{"value":"bool","card":"0..*"}}},
            "other":{"fields":{"flag":{"value":"bool","card":"0..*"}}},
            "empty":{}
          }
        }"#).unwrap())],Default::default()).unwrap();
        for (source, wording) in [
            ("switch = { on = flag maybe = {} }", "expected yes or no"),
            (
                "switch = { on = flag on = flag yes = {} }",
                "duplicate sibling selector",
            ),
            ("switch = { yes = {} }", "missing sibling selector"),
        ] {
            let hir = lower(&ir, source, "root");
            let issues = crate::checking::control_lints::<std::convert::Infallible>(
                &ir,
                &hir,
                &Facts,
                None,
                &mut || Ok(()),
            )
            .unwrap();
            assert_eq!(issues.len(), 1, "{source}: {issues:?}");
            assert!(
                issues[0].explanation.contains(wording),
                "{source}: {issues:?}"
            );
        }
    }
    #[test]
    fn query_identity_projection_never_inherits_source_definition_effects() {
        let ir = rules::lower::lower(&[("identity.json".into(), serde_json::from_str(r#"{
          "files":{"test":{"path":"test","root":"root"}},
          "traits":{"Template":{}},
          "types":{"helper":{"impl":{"Template":{"body":"empty"}}},"created":{}},
          "schemas":{
            "root":{"fields":{
              "direct":{"value":"def<created>","card":"0..*"},
              "eligible":{"value":"valuesof<domain,key=optional,shape=scalar,call_args=none>","card":"0..*"},
              "ineligible":{"value":"valuesof<domain,key=required,shape=scalar,call_args=none>","card":"0..*"},
              "nested":{"value":"'prefix:{valuesof<domain,key=optional,shape=scalar,call_args=none>}'","card":"0..*"},
              "outer":{"value":"'{def<created>}:{keysof<domain,shape=scalar,call_args=none>}'","card":"0..*"}
            }},
            "domain":{"patterns":[{"key":"ref<helper>","value":"def<created>","card":"0..*"}]},
            "empty":{}
          }
        }"#).unwrap())],Default::default()).unwrap();
        struct Callable;
        impl rules::ir::SymbolFacts for Callable {
            fn type_member(&self, _: rules::ir::TypeId, name: &str) -> bool {
                matches!(name, "optional" | "required")
            }
            fn template_accepts_no_arguments(
                &self,
                _: rules::ir::TypeId,
                name: &str,
                _: &mut dyn FnMut() -> bool,
            ) -> Option<bool> {
                Some(name == "optional")
            }
        }
        let source = "direct = authored eligible = projected ineligible = rejected nested = prefix:nested outer = invalid:required outer = valid:optional";
        let hir = crate::lower_ir_schema(
            Arc::new(parser::parse(parser::FileFormat::Script, source)),
            &ir,
            ir.schema_by_name("root").unwrap(),
            Default::default(),
            ScopeState::initial(ScopeValue::Unknown),
            &Callable,
        );
        let names = hir
            .definitions()
            .iter()
            .map(|definition| definition.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["authored", "valid"]);
        let references = hir
            .references()
            .iter()
            .map(|reference| reference.name.as_str())
            .collect::<Vec<_>>();
        assert!(references.contains(&"required"), "{references:?}");
        assert!(references.contains(&"optional"), "{references:?}");
    }

    #[test]
    fn large_flat_containers_keep_only_direct_siblings() {
        let ir = rules();
        let source = format!(
            "group = {{ on_trigger = flag {} nested = {{ on_trigger = count value = 0 }} }}",
            "value = yes ".repeat(2048)
        );
        let hir = lower(&ir, &source, "root");
        let group = hir
            .properties()
            .iter()
            .find(|property| property.key == "group")
            .unwrap();
        let context =
            PropertyQueryContext::in_container(hir.properties(), group.value_range.unwrap());
        assert_eq!(context.properties.len(), 2050);
        assert_eq!(context.sibling("on_trigger"), SiblingValue::Scalar("flag"));
        let owned = context.to_owned();
        let cloned = owned.clone();
        assert!(std::sync::Arc::ptr_eq(&owned.values, &cloned.values));
    }
}
