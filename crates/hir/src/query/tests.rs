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
    let ir = rules::lower::lower(&[("defaults.json".into(), source)], Default::default()).unwrap();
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
        let context = PropertyQueryContext::for_property(props, &props[0]).defer_templates(true);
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
        let lazy = std::cell::LazyCell::new(|| {
            PropertyQueryContext::for_property(props, &props[0]).defer_templates(true)
        });
        assert_eq!(
            ir.match_forms(&schema.forms, count, &lazy),
            expected,
            "{text}"
        );
        assert_eq!(lazy.sibling("b"), context.sibling("b"));
        for policy in [RepeatPolicy::First, RepeatPolicy::Last] {
            assert_eq!(
                lazy.repeated_sibling("b", policy),
                context.repeated_sibling("b", policy)
            );
            assert_eq!(
                lazy.scalar_input("b", Some(policy)),
                context.scalar_input("b", Some(policy))
            );
        }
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
fn container_lookup_keeps_the_first_owner_when_ranges_repeat() {
    let ir = rules();
    let file = lower(
        &ir,
        "group = { on_trigger = tag value = AAA } group = {}",
        "root",
    );
    let mut properties = file.properties().to_vec();
    let range = properties[0].value_range.unwrap();
    let other = properties[3].value_range.unwrap();
    properties[1].value_range = Some(other);
    properties[3].value_range = Some(range);
    let index = PropertyQueryIndex::new(&properties);
    assert!(std::ptr::eq(index.owner(range).unwrap(), &properties[0]));
    assert!(std::ptr::eq(index.owner(other).unwrap(), &properties[1]));
    assert!(index.owner(TextRange::empty(0)).is_none());
    assert!(PropertyQueryIndex::new(&[]).owner(range).is_none());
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
        .filter(|property| property.key.as_ref() == "value")
    {
        let context = PropertyQueryContext::for_property(hir.properties(), property);
        assert_eq!(
            context.sibling("on_trigger"),
            SiblingValue::Scalar(
                if property.scalar.as_ref().unwrap().value.as_ref() == "AAA" {
                    "tag"
                } else {
                    "faith"
                }
            )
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
            .find(|property| property.key.as_ref() == "value")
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
        .find(|property| property.key.as_ref() == "value")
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
            .filter(|issue| {
                issue
                    .explanation
                    .render(text::UiLanguage::English, &ir)
                    .contains(wording)
            })
            .collect::<Vec<_>>();
        assert_eq!(issues.len(), 1, "{source}: {:?}", checked.value);
        assert!(
            !checked
                .value
                .iter()
                .any(|issue| matches!(&issue.explanation, crate::checking::Explanation::Value {value:Some(value),..} if value=="yes" || value=="no")),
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
            issues[0]
                .explanation
                .render(text::UiLanguage::English, &ir)
                .contains(wording),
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
        .find(|property| property.key.as_ref() == "group")
        .unwrap();
    let context = PropertyQueryContext::in_container(hir.properties(), group.value_range.unwrap());
    assert_eq!(context.properties.len(), 2050);
    assert_eq!(context.sibling("on_trigger"), SiblingValue::Scalar("flag"));
    let owned = context.to_owned();
    let cloned = owned.clone();
    assert!(std::sync::Arc::ptr_eq(&owned.values, &cloned.values));
}
