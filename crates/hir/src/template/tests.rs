use super::*;
use rules::template::{Template, TemplateItem, TemplateProperty, TemplateValue};

struct Definitions(BTreeMap<String, Arc<Template>>, rules::ir::TypeId);
impl rules::ir::SymbolFacts for Definitions {
    fn type_member(&self, ty: rules::ir::TypeId, name: &str) -> bool {
        ty == self.1 && self.0.contains_key(&name.to_ascii_lowercase())
    }
    fn template(&self, _: rules::ir::TypeId, name: &str) -> Option<Arc<Template>> {
        self.0.get(&name.to_ascii_lowercase()).cloned()
    }
}
fn token(text: &str) -> TemplateToken {
    TemplateToken {
        range: text::TextRange::empty(0),
        quoted: false,
        fragments: vec![TemplateFragment::Literal(text.into())],
    }
}
fn variable() -> TemplateToken {
    TemplateToken {
        range: text::TextRange::empty(0),
        quoted: false,
        fragments: vec![TemplateFragment::Parameter {
            name: Arc::from("N"),
            range: text::TextRange::empty(0),
        }],
    }
}
fn definition(name: &str, key: &str, call: bool) -> Arc<Template> {
    let value = if call {
        TemplateValue::Block {
            range: text::TextRange::empty(0),
            items: vec![TemplateItem::Property(TemplateProperty {
                key: token("N"),
                range: text::TextRange::empty(0),
                operator: Some(Arc::from("=")),
                value: TemplateValue::Scalar(variable()),
            })],
        }
    } else {
        TemplateValue::Scalar(variable())
    };
    let items = vec![TemplateItem::Property(TemplateProperty {
        key: token(key),
        range: text::TextRange::empty(0),
        operator: Some(Arc::from("=")),
        value,
    })];
    Arc::new(Template {
        source: Arc::from(""),
        kind: Arc::from("scripted_effect"),
        name: name.into(),
        definition_range: text::TextRange::empty(0),
        body_range: text::TextRange::empty(0),
        program: Arc::new(TemplateProgram::compile(&items)),
        items: Arc::from(items),
    })
}

fn query_fixture(key_parameter: bool) -> (rules::ir::RulesIr, Definitions, Arc<Template>) {
    let ir = rules::lower::lower(&[("query.json".into(), serde_json::from_str(r#"{
          "files":{"test":{"path":"test","ext":"txt","root":"select"}},
          "traits":{"Template":{}},
          "types":{"scripted_effect":{"impl":{"Template":{"body":"select"}}}},
          "schemas":{
            "select":{"fields":{
              "on_trigger":{"value":"keysof<triggers,shape=scalar>","card":"0..1"},
              "value":{"value":"valuesof<triggers,key=sibling<on_trigger>,shape=scalar>","card":"0..*"}
            },"patterns":[{"key":"valuesof<triggers,key=sibling<on_trigger>,shape=scalar>","body":"empty","card":"0..*"}]},
            "triggers":{"fields":{"flag":{"value":"bool","card":"0..*"},"count":{"value":"int","card":"0..*"}}},
            "empty":{}
          }
        }"#).unwrap())], Default::default()).unwrap();
    let mut selector = variable();
    selector.fragments = vec![TemplateFragment::Parameter {
        name: Arc::from("SELECT"),
        range: text::TextRange::empty(0),
    }];
    let property = |key, value| {
        TemplateItem::Property(TemplateProperty {
            key,
            value,
            operator: Some(Arc::from("=")),
            range: text::TextRange::empty(0),
        })
    };
    let items = vec![
        property(token("on_trigger"), TemplateValue::Scalar(selector)),
        if key_parameter {
            property(
                variable(),
                TemplateValue::Block {
                    range: text::TextRange::empty(0),
                    items: Vec::new(),
                },
            )
        } else {
            property(token("value"), TemplateValue::Scalar(variable()))
        },
    ];
    let template = Arc::new(Template {
        source: Arc::from(if key_parameter {
            "{ on_trigger = $SELECT$ $N$ = {} }"
        } else {
            "{ on_trigger = $SELECT$ value = $N$ }"
        }),
        kind: Arc::from("scripted_effect"),
        name: "query".into(),
        definition_range: text::TextRange::empty(0),
        body_range: text::TextRange::empty(0),
        program: Arc::new(TemplateProgram::compile(&items)),
        items: items.into(),
    });
    let facts = Definitions(
        BTreeMap::from([("query".into(), template.clone())]),
        ir.type_by_name("scripted_effect").unwrap(),
    );
    (ir, facts, template)
}

#[test]
fn query_parameter_domains_follow_bound_siblings_for_values_and_keys() {
    for key_parameter in [false, true] {
        let (ir, facts, _) = query_fixture(key_parameter);
        for (selector, valid, invalid) in [("flag", "yes", "5"), ("count", "5", "yes")] {
            let sites = parameter_sites::<std::convert::Infallible>(
                &ir,
                &facts,
                "scripted_effect",
                "query",
                "N",
                &BTreeMap::from([("SELECT".into(), selector.into())]),
                ScopeState::initial(crate::ScopeValue::Unknown),
                &mut || Ok(()),
            )
            .unwrap();
            assert_eq!(sites.value.len(), 1);
            let Domain::Value(matchers) = &sites.value[0].domain else {
                panic!("missing selected query domain: {:?}", sites.value[0].domain);
            };
            assert!(
                matchers
                    .iter()
                    .any(|matcher| ir.scalar_outcome_with_context(
                        *matcher,
                        valid,
                        &facts,
                        &sites.value[0].query_context
                    ) == Some(true))
            );
            assert!(
                !matchers
                    .iter()
                    .any(|matcher| ir.scalar_outcome_with_context(
                        *matcher,
                        invalid,
                        &facts,
                        &sites.value[0].query_context
                    ) == Some(true))
            );
        }
        let sites = parameter_sites::<std::convert::Infallible>(
            &ir,
            &facts,
            "scripted_effect",
            "query",
            "N",
            &BTreeMap::new(),
            ScopeState::initial(crate::ScopeValue::Unknown),
            &mut || Ok(()),
        )
        .unwrap();
        assert!(matches!(sites.value[0].domain, Domain::Unresolved));
    }
}

#[test]
fn query_template_instantiation_revalidates_after_selector_changes() {
    let (ir, facts, template) = query_fixture(false);
    for (selector, invalid) in [("flag", false), ("count", true)] {
        let bindings = BTreeMap::from([
            ("SELECT".into(), selector.into()),
            ("N".into(), "yes".into()),
        ]);
        let instance = crate::template_instance::instantiate::<std::convert::Infallible>(
            &ir,
            &facts,
            template.clone(),
            &bindings,
            &bindings,
            &bindings.keys().cloned().collect(),
            ir.schema_by_name("select").unwrap(),
            ScopeState::initial(crate::ScopeValue::Unknown),
            &[],
            crate::template_instance::InstanceGoal::Validation(text::UiLanguage::English),
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(
            instance
                .evidence
                .iter()
                .any(|issue| issue.kind == crate::checking::IssueKind::Value),
            invalid,
            "{}: {:?}",
            instance.rendered.text,
            instance.evidence
        );
    }
}

fn requiredness_fixture() -> (rules::ir::RulesIr, Definitions) {
    let ir = rules::lower::lower(&[("calls.json".into(), serde_json::from_str(r#"{
          "traits":{"Template":{}},
          "types":{"scripted_effect":{"impl":{"Template":{"body":"commands"}}}},
          "files":{"test":{"path":"test","root":"commands"}},
          "schemas":{
            "commands":{"fields":{"integer":{"value":"int","card":"0..*"},"select":{"body":"selection","card":"0..*"}},"patterns":[
              {"key":"ref<scripted_effect>","value":"bool","card":"0..*"},
              {"key":"ref<scripted_effect>","body":"arguments","card":"0..*"}
            ]},
            "selection":{"patterns":[{"key":"keysof<commands,shape=scalar,call_args=none>","value":"bool","card":"0..*"}]},
            "arguments":{"open":true}
          }
        }"#).unwrap())], Default::default()).unwrap();
    let required = definition("required", "integer", false);
    let make = |name: &str, items: Vec<TemplateItem>| {
        Arc::new(Template {
            source: Arc::from(""),
            kind: Arc::from("scripted_effect"),
            name: name.into(),
            definition_range: text::TextRange::empty(0),
            body_range: text::TextRange::empty(0),
            program: Arc::new(TemplateProgram::compile(&items)),
            items: items.into(),
        })
    };
    let property = |key: &str, value| {
        TemplateItem::Property(TemplateProperty {
            key: token(key),
            range: text::TextRange::empty(0),
            operator: Some("=".into()),
            value,
        })
    };
    let when = |negated: bool, items| {
        TemplateItem::Conditional(rules::template::TemplateConditional {
            name: Arc::from("N"),
            negated,
            range: text::TextRange::empty(0),
            items,
        })
    };
    let optional = make("optional", vec![when(false, required.items.to_vec())]);
    let defaulted = make(
        "defaulted",
        vec![
            when(false, required.items.to_vec()),
            when(
                true,
                vec![property("integer", TemplateValue::Scalar(token("5")))],
            ),
        ],
    );
    let active = make("active", vec![when(true, required.items.to_vec())]);
    let forwarded = make(
        "forwarded",
        vec![property("required", TemplateValue::Scalar(token("yes")))],
    );
    let recursive = make(
        "recursive",
        vec![property("recursive", TemplateValue::Scalar(token("yes")))],
    );
    let query = make(
        "query",
        vec![property(
            "select",
            TemplateValue::Block {
                range: text::TextRange::empty(0),
                items: vec![property("optional", TemplateValue::Scalar(token("yes")))],
            },
        )],
    );
    let definitions = [
        required, optional, defaulted, active, forwarded, recursive, query,
    ]
    .into_iter()
    .map(|template| (template.name.clone(), template))
    .collect();
    let ty = ir.type_by_name("scripted_effect").unwrap();
    (ir, Definitions(definitions, ty))
}

#[test]
fn required_argument_authority_covers_optional_defaulted_active_and_forwarded_reads() {
    let (ir, facts) = requiredness_fixture();
    for (name, missing, unconditional) in [
        ("required", true, true),
        ("optional", false, false),
        ("defaulted", false, false),
        ("active", true, false),
        ("forwarded", true, false),
    ] {
        let result = required_parameters_with_inputs::<std::convert::Infallible>(
            &ir,
            &facts,
            "scripted_effect",
            name,
            &BindingInputs::default(),
            ScopeState::initial(crate::ScopeValue::Unknown),
            &mut || Ok(()),
        )
        .unwrap();
        assert!(result.coverage.is_known(), "{name}: {:?}", result.coverage);
        assert_eq!(result.has_binding_error(), missing, "{name}");
        if name == "forwarded" {
            assert!(result.missing.is_empty());
            assert!(result.missing_in_calls["required"].contains("N"));
        } else {
            assert_eq!(result.missing.contains("N"), missing, "{name}");
        }
        assert_eq!(result.unconditional.contains("N"), unconditional, "{name}");
    }
    // A present editing hole activates its guard without inventing a missing argument.
    let result = required_parameters_with_inputs::<std::convert::Infallible>(
        &ir,
        &facts,
        "scripted_effect",
        "optional",
        &BindingInputs {
            present: BTreeSet::from(["N".into()]),
            ..Default::default()
        },
        ScopeState::initial(crate::ScopeValue::Unknown),
        &mut || Ok(()),
    )
    .unwrap();
    assert!(result.missing.is_empty());
}

#[test]
fn required_argument_authority_defers_reentrant_queries_and_recursive_definitions() {
    let (ir, facts) = requiredness_fixture();
    for (name, limit) in [
        ("recursive", AnalysisLimit::RecursiveState),
        ("query", AnalysisLimit::DependentQuery),
    ] {
        let result = required_parameters_with_inputs::<std::convert::Infallible>(
            &ir,
            &facts,
            "scripted_effect",
            name,
            &BindingInputs::default(),
            ScopeState::initial(crate::ScopeValue::Unknown),
            &mut || Ok(()),
        )
        .unwrap();
        assert!(result.missing.is_empty());
        assert!(
            result.coverage.limits.contains(&limit),
            "{name}: {:?}",
            result.coverage
        );
    }
    let result = required_parameters_with_inputs(
        &ir,
        &facts,
        "scripted_effect",
        "required",
        &BindingInputs::default(),
        ScopeState::initial(crate::ScopeValue::Unknown),
        &mut || Err("cancelled"),
    );
    assert_eq!(result.unwrap_err(), "cancelled");
}

#[test]
fn deep_calls_reach_the_terminal_constraint() {
    let ir = game::eu4::first_party_ir().unwrap();
    let mut definitions = BTreeMap::new();
    // Keep a deep representative chain without a 10,000-call stress fixture.
    const DEPTH: usize = 1024;
    for depth in 0..DEPTH {
        definitions.insert(
            format!("chain{depth}"),
            definition(
                &format!("chain{depth}"),
                &format!("chain{}", depth + 1),
                true,
            ),
        );
    }
    definitions.insert(
        format!("chain{DEPTH}"),
        definition(&format!("chain{DEPTH}"), "add_prestige", false),
    );
    let facts = Definitions(definitions, ir.type_by_name("scripted_effect").unwrap());
    let sites = parameter_sites::<std::convert::Infallible>(
        &ir,
        &facts,
        "scripted_effect",
        "chain0",
        "N",
        &BTreeMap::new(),
        ScopeState::initial(crate::ScopeValue::known_single("country")),
        &mut || Ok(()),
    )
    .unwrap();
    assert!(sites.coverage.is_complete(), "{:?}", sites.coverage);
    assert_eq!(sites.len(), 1);
    let scopes = crate::template_scope::entry_scopes::<std::convert::Infallible>(
        &ir,
        &facts,
        "scripted_effect",
        "chain0",
        &mut || Ok(()),
    )
    .unwrap();
    assert!(scopes.coverage.is_complete(), "{:?}", scopes.coverage);
    assert_eq!(scopes.value.possible, vec!["country"]);
    let Domain::Value(matchers) = &sites[0].domain else {
        panic!("terminal scalar check missing");
    };
    assert!(
        !matchers
            .iter()
            .any(|id| ir.scalar_matches(*id, "wrong", &facts))
    );
}
