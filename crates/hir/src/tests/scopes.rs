use super::*;

#[test]
fn cloned_scopes_share_until_a_register_changes() {
    let country = ScopeValue::known_single("country");
    let province = ScopeValue::known_single("province");
    let original = ScopeState::initial(country.clone());
    let mut child = original.clone();
    assert!(std::ptr::eq(&*original, &*child));
    child.push_current(province.clone());
    assert_eq!(child.current, [province.clone(), country.clone()]);
    assert_eq!(child.previous, std::slice::from_ref(&country));
    assert_eq!(original.current, std::slice::from_ref(&country));
    assert!(original.previous.is_empty());
    let mut sibling = original.clone();
    sibling.from.push(province);
    assert!(original.from.is_empty());
    assert_eq!(original.root, country);
    assert!(!std::ptr::eq(&*sibling, &*original));
}

#[test]
fn repeated_scope_facts_share_only_equal_registers_and_detach_writes() {
    use crate::ScopeFact;
    use std::borrow::Cow;
    let country = ScopeState::initial(ScopeValue::known_single("country"));
    let province = ScopeState::initial(ScopeValue::known_single("province"));
    let first = ScopeFact::for_property(
        TextRange::empty(1),
        "effect",
        &country,
        Some(Cow::Borrowed(&country)),
        &[],
    );
    let again = |name: &str, state: &ScopeState, next| {
        ScopeFact::for_property(
            TextRange::empty(2),
            name,
            state,
            next,
            std::slice::from_ref(&first),
        )
    };
    let mut second = again("effect", &country, Some(Cow::Borrowed(&country)));
    assert!(std::ptr::eq(&first.state, &second.state));
    assert_ne!(first.range, second.range);
    for different in [
        again("trigger", &country, Some(Cow::Borrowed(&country))),
        again("effect", &province, Some(Cow::Borrowed(&country))),
        again("effect", &country, Some(Cow::Owned(province.clone()))),
        again("effect", &country, None),
    ] {
        assert_ne!(*second, *different);
    }
    second.state = province;
    second.transition = None;
    assert_eq!(first.state, country);
    assert_eq!(first.transition, Some(country));
}

#[test]
fn ordinal_definitions_follow_top_level_blocks_and_the_first_discriminator() {
    let rules = runtime_rules().unwrap();
    let ir = first_party_ir().unwrap();
    let profile = profile();
    let path = LogicalPath::parse("common/technologies/renamed.txt").unwrap();
    for (power, expected) in [
        (
            "mOnArCh_pOwEr = DIP monarch_power = ADM",
            vec!["dip_tech_cs_0", "dip_tech_cs_1", "dip_tech_cs_2"],
        ),
        ("monarch_power = { } monarch_power = MIL", vec![]),
        ("", vec![]),
    ] {
        let source = format!(
            "technology = {{ year = 1 }} technology = skip \
             TECHNOLOGY = {{ technology = {{}} }} ahead_of_time = {{}} \
             {power} Technology = {{}}"
        );
        let file = lower_shared_with_ir(
            Arc::new(parse(FileFormat::Script, &source)),
            &path,
            &rules,
            &profile,
            &ir,
        );
        let definitions = file
            .definitions()
            .iter()
            .filter(|d| d.kind.as_ref() == "technology")
            .collect::<Vec<_>>();
        assert_eq!(
            definitions
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        for def in definitions {
            assert!(
                file.syntax()
                    .text(def.selection_range)
                    .unwrap()
                    .eq_ignore_ascii_case("technology")
            );
        }
    }
}

#[test]
fn ir_lowering_tracks_schema_fields_for_events_on_actions_decisions_and_dynamic_defs() {
    let rules = runtime_rules().expect("first-party rules");
    let ir = first_party_ir().expect("first-party IR");
    let cases = [
        (
            "events/test.txt",
            "country_event = { id = test.1 title = test_title option = { name = option_title } trigger = { always = yes } }",
            "country_event",
        ),
        (
            "common/on_actions/test.txt",
            "on_yearly_pulse = { events = { 1 = test.1 } random_events = { 1 = 0 2 = test.2 } }",
            "on_yearly_pulse",
        ),
        (
            "decisions/test.txt",
            "country_decisions = { test_decision = { potential = { always = yes } effect = { add_prestige = 1 } } }",
            "country_decisions",
        ),
        (
            "common/scripted_effects/test.txt",
            "test_effect = { add_prestige = $AMOUNT$ }",
            "test_effect",
        ),
    ];
    for (path, source, first_key) in cases {
        let path = LogicalPath::parse(path).expect("logical path");
        let hir = lower_shared_with_ir(
            Arc::new(parse(FileFormat::Script, source)),
            &path,
            &rules,
            &profile(),
            &ir,
        );
        assert!(hir.uses_ir());
        assert!(!hir.schema_facts().is_empty(), "{path}");
        let property = hir
            .properties()
            .iter()
            .find(|property| property.key.as_ref() == first_key)
            .expect("root property");
        assert!(
            hir.field_fact_at(property.key_range).is_some(),
            "{path} {first_key}"
        );
        if path.as_str() == "events/test.txt" {
            assert!(
                hir.definitions()
                    .iter()
                    .any(|definition| definition.kind.eq_ignore_ascii_case("event"))
            );
            let event_body = property.value_range.expect("event body range");
            assert!(
                hir.schema_at(event_body.start())
                    .is_some_and(|fact| !fact.subtypes.is_empty())
            );
            assert!(hir.definition_attributes().iter().any(|attributes| {
                attributes.kind.eq_ignore_ascii_case("event")
                    && attributes
                        .subtypes
                        .iter()
                        .any(|subtype| subtype.eq_ignore_ascii_case("country"))
            }));
            assert!(hir.references().iter().any(|reference| {
                reference.kind.eq_ignore_ascii_case("localisation")
                    && reference.name == "test_title"
            }));
            assert!(hir.references().iter().any(|reference| {
                reference.kind.eq_ignore_ascii_case("localisation")
                    && reference.name == "option_title"
            }));
        }
        if path.as_str() == "common/on_actions/test.txt" {
            assert!(
                hir.references()
                    .iter()
                    .any(|reference| reference.kind.eq_ignore_ascii_case("event")),
                "{:?}",
                hir.references()
            );
            assert!(
                !hir.references()
                    .iter()
                    .any(|reference| reference.name == "0"
                        && reference.kind.eq_ignore_ascii_case("event"))
            );
            assert!(
                hir.references()
                    .iter()
                    .any(|reference| reference.name == "test.2"
                        && reference.subtype.as_deref() == Some("country"))
            );
        }
    }
    let path = LogicalPath::parse("common/scripted_effects/test.txt").expect("logical path");
    let hir = lower_shared_with_ir(
        Arc::new(parse(FileFormat::Script, cases[3].1)),
        &path,
        &rules,
        &profile(),
        &ir,
    );
    assert!(
        hir.dynamic_templates()
            .iter()
            .any(|template| template.name == "test_effect")
    );
    let path = LogicalPath::parse("localisation/events_l_english.yml").expect("logical path");
    let hir = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Localisation,
            "l_english:\n test_key:0 \"Text\"\n",
        )),
        &path,
        &rules,
        &profile(),
        &ir,
    );
    assert!(hir.uses_ir());
    assert!(
        hir.definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "localisation"
                && definition.name == "test_key")
    );
}

#[test]
fn ir_scope_transitions_update_root_this_registers_and_respect_link_from_scopes() {
    let ir = first_party_ir().expect("first-party IR");
    let sym = |name: &str| {
        ir.strings()
            .lookup_folded(name)
            .unwrap_or_else(|| panic!("missing IR symbol {name}"))
    };
    let mut state = ScopeState::initial(ScopeValue::known_single("country"));
    let effect = rules::ir::ScopeEffect {
        set: vec![
            (sym("root"), sym("province")),
            (sym("this"), sym("province")),
            (sym("from"), sym("unit")),
            (sym("prev"), sym("province")),
        ]
        .into_boxed_slice(),
        ..rules::ir::ScopeEffect::default()
    };
    state = super::super::lowering::transition_state(&ir, state, Some(&effect), "noop");
    assert_eq!(state.root, ScopeValue::known_single("province"));
    assert_eq!(state.current[0], ScopeValue::known_single("province"));
    assert_eq!(state.from[0], ScopeValue::known_single("unit"));
    assert_eq!(state.previous[0], ScopeValue::known_single("province"));

    let starting_country = ScopeState::initial(ScopeValue::known_single("country"));
    let traversed =
        super::super::lowering::transition_state(&ir, starting_country, None, "capital_scope");
    assert_eq!(traversed.current[0], ScopeValue::known_single("province"));
    assert_eq!(traversed.previous[0], ScopeValue::known_single("country"));

    let province = ScopeState::initial(ScopeValue::known_single("province"));
    let owner_link = super::super::lowering::transition_state(&ir, province, None, "owner");
    assert_eq!(owner_link.current[0], ScopeValue::known_single("country"));
    assert!(ir.scope_matches(Some(sym("province")), "province"));
    assert!(!ir.scope_matches(Some(sym("province")), "trade_node"));

    let starting_province = ScopeState::initial(ScopeValue::known_single("province"));
    let rejected = super::super::lowering::transition_state(
        &ir,
        starting_province.clone(),
        None,
        "capital_scope",
    );
    assert_eq!(rejected, starting_province);
    assert!(super::super::lowering::link_or_register_matches(
        &ir,
        "fromfromfrom"
    ));
    assert!(is_ir_scope_link(&ir, "PREV_PREV"));
    assert!(!is_ir_scope_link(&ir, "PREV__PREV"));
    assert!(!is_ir_scope_link(&ir, &["PREV", "PREV"].concat()));
    assert!(!is_ir_scope_link(&ir, "FROM_FROM"));
    assert!(!super::super::lowering::link_or_register_matches(
        &ir,
        "fromgarbage"
    ));
}

#[test]
fn scope_chains_check_each_input_and_only_constrain_the_last_output() {
    use crate::analysis::Validation::{Invalid, Unknown, Valid};
    use crate::checking::{scope_expression_allowed, scope_validation};
    let ir = first_party_ir().unwrap();
    let facts = rules::ir::NoSymbolFacts;
    let country = ir.strings().lookup_folded("country").unwrap();
    let province = ir.strings().lookup_folded("province").unwrap();
    let mut state = ScopeState::initial(ScopeValue::known_single("country"));
    for (name, expected, result) in [
        ("ROOT", country, Valid),
        ("capital_scope", province, Valid),
        ("capital_scope", country, Invalid),
        ("CAPITAL_SCOPE.Owner", country, Valid),
        ("capital_scope.owner", province, Invalid),
        ("capital_scope.PREV", country, Valid),
        ("capital_scope.owner.PREV", province, Valid),
        ("capital_scope.capital_scope", province, Invalid),
        ("capital_scope..owner", country, Invalid),
        ("FROM", country, Unknown),
        ("FROM.capital_scope", province, Unknown),
        ("FROM.capital_scope", country, Invalid),
    ] {
        assert_eq!(
            scope_validation(&ir, name, Some(expected), &state, &facts),
            result,
            "{name}"
        );
        assert_eq!(
            scope_expression_allowed(&ir, name, Some(expected), Some(&state), &facts),
            result != Invalid,
            "{name}"
        );
    }
    state.from.push(ScopeValue::Invalid);
    assert_eq!(scope_validation(&ir, "FROM", None, &state, &facts), Invalid);
    assert_eq!(state.current, [ScopeValue::known_single("country")]);
}

#[test]
fn ir_scope_register_roles_work_with_arbitrary_declared_spellings() {
    let mut ir = (*first_party_ir().unwrap()).clone();
    for register in &mut ir.scopes.registers {
        let name = match register.role {
            rules::source::RegisterRole::Root => "origin",
            rules::source::RegisterRole::Current => "here",
            rules::source::RegisterRole::Previous => "prior_scope",
            rules::source::RegisterRole::From => "caller",
        };
        register.name = ir.strings.intern_folded(name);
    }
    let mut state = ScopeState::initial(ScopeValue::known_single("country"));
    state.root = ScopeValue::known_single("province");
    state.previous = vec![
        ScopeValue::known_single("country"),
        ScopeValue::known_single("unit"),
    ];
    state.from = vec![
        ScopeValue::known_single("province"),
        ScopeValue::known_single("advisor"),
    ];
    assert_eq!(transition_ir_scope(&ir, state.clone(), None, "HERE"), state);
    for (name, expected) in [
        ("ORIGIN", "province"),
        ("prior_scope_prior_scope", "unit"),
        ("CALLERCALLER", "advisor"),
    ] {
        assert_eq!(
            transition_ir_scope(&ir, state.clone(), None, name).current[0],
            ScopeValue::known_single(expected)
        );
    }
    assert!(!is_ir_scope_link(&ir, "ROOT"));
    assert!(!is_ir_scope_link(&ir, "FROMFROM"));
    assert!(!is_ir_scope_link(&ir, "caller_bad"));
    let effect = rules::ir::ScopeEffect {
        set: vec![(
            ir.strings.lookup_folded("origin").unwrap(),
            ir.strings.lookup_folded("advisor").unwrap(),
        )]
        .into_boxed_slice(),
        ..Default::default()
    };
    assert_eq!(
        transition_ir_scope(&ir, state, Some(&effect), "noop").root,
        ScopeValue::known_single("advisor")
    );
}

#[test]
fn ir_file_instance_seeds_root_scope_before_lowering_history_effects() {
    let ir = first_party_ir().expect("first-party IR");
    let rules = RuleSet::from_ir_catalog(&ir);
    for (path, expected) in [
        ("history/countries/ZZZ - Test.txt", "country"),
        ("history/provinces/1 - Test.txt", "province"),
    ] {
        let hir = lower_shared_with_ir(
            Arc::new(parse(
                FileFormat::Script,
                "1444.11.11 = { add_prestige = 1 }",
            )),
            &LogicalPath::parse(path).unwrap(),
            &rules,
            &ir.game.profile,
            &ir,
        );
        let root = hir
            .schema_facts()
            .iter()
            .find(|fact| fact.range.start() == 0)
            .expect("file root fact");
        assert_eq!(
            root.state.root,
            ScopeValue::known_single(expected),
            "{path}"
        );
        assert_eq!(
            root.state.current[0],
            ScopeValue::known_single(expected),
            "{path}"
        );
        assert!(
            hir.scope_facts()
                .iter()
                .all(|fact| { fact.state.root == ScopeValue::known_single(expected) }),
            "{path}"
        );
    }
}

#[test]
fn scope_facts_descend_through_dynamic_mission_blocks() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("missions/dynamic_scope_hir.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "series = { mission_one = { effect = { custom_tooltip = tt_key } } }\n",
        ),
        &path,
        &rules,
        &profile(),
    );

    let tooltip = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "custom_tooltip")
        .expect("custom tooltip property");
    let fact = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.range == tooltip.key_range)
        .expect("mission effect scope fact");
    assert_eq!(fact.context, "effect");
    assert!(
        fact.parent_path.is_empty(),
        "the effect child context resets the semantic path"
    );
}

#[test]
fn profile_lowering_caches_semantic_root_context_and_initial_scope() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("events/scope_hir.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "country_event = { id = scope.1 immediate = { capital_scope = { add_base_tax = 1 } } }\n",
        ),
        &path,
        &rules,
        &profile(),
    );

    let fact = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.context == "event_body")
        .expect("event scope fact");
    assert_eq!(fact.context, "event_body");
    assert_eq!(
        fact.state.root,
        ScopeValue::known(vec!["country".to_owned()])
    );
    assert_eq!(
        fact.state.current,
        vec![ScopeValue::known(vec!["country".to_owned()])]
    );
    assert!(
        fact.state.from.is_empty(),
        "event FROM is not declared until a caller seeds it"
    );
    assert_eq!(hir.scope_fact(fact.range, "EVENT_BODY"), Some(fact));
    let tax = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "add_base_tax")
        .expect("nested province command");
    let tax_scope = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.range == tax.key_range)
        .expect("nested transition fact");
    assert_eq!(
        tax_scope.state.current.first(),
        Some(&ScopeValue::known(vec!["province".to_owned()]))
    );
    assert!(
        tax_scope.parent_path.is_empty(),
        "an explicit same-name effect child context resets the semantic path"
    );
    let capital = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "capital_scope")
        .expect("capital scope transition");
    let capital_fact = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.range == capital.key_range)
        .expect("capital scope fact");
    assert_eq!(
        capital_fact
            .transition
            .as_ref()
            .and_then(|state| state.current.first()),
        Some(&ScopeValue::known(vec!["province".to_owned()]))
    );
}

#[test]
fn on_action_lowering_seeds_distinct_root_this_and_from_registers() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("common/on_actions/mercenary.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "on_mercenary_recruited = { on_mercenary_recruited_effect = yes }\n",
        ),
        &path,
        &rules,
        &profile(),
    );

    let fact = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.state.root == ScopeValue::known_single("mercenary_company"))
        .expect("on_action scope fact");
    assert!(fact.context.starts_with("on_action"));
    assert_eq!(
        fact.state.root,
        ScopeValue::known(vec!["mercenary_company".to_owned()])
    );
    assert_eq!(
        fact.state.current,
        vec![ScopeValue::known(vec!["province".to_owned()])]
    );
    assert_eq!(
        fact.state.from,
        vec![ScopeValue::known(vec!["country".to_owned()])]
    );
}

#[test]
fn event_time_units_and_modifiers_inherit_the_event_scope() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("events/time_scope.txt").expect("logical path");
    let time = lower_with_profile(
        parse(
            FileFormat::Script,
            "country_event = { mean_time_to_happen = { days = 30 } }\n",
        ),
        &path,
        &rules,
        &profile(),
    );
    let days = time
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "days")
        .expect("time unit");
    let days_fact = time
        .scope_facts()
        .iter()
        .find(|fact| fact.range == days.key_range)
        .expect("time unit scope");
    assert_eq!(
        days_fact.state.current.first(),
        Some(&ScopeValue::known(vec!["country".to_owned()]))
    );

    let modifier = lower_with_profile(
        parse(
            FileFormat::Script,
            concat!(
                "country_event = { mean_time_to_happen = { ",
                "modifier = { factor = 0.5 always = yes }",
                " } }\n",
            ),
        ),
        &path,
        &rules,
        &profile(),
    );
    let modifier_property = modifier
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "modifier")
        .expect("modifier-rule child");
    let modifier_fact = modifier
        .scope_facts()
        .iter()
        .find(|fact| fact.range == modifier_property.key_range)
        .expect("weight modifier scope");
    assert_eq!(
        modifier_fact.state.current.first(),
        Some(&ScopeValue::known(vec!["country".to_owned()]))
    );

    assert!(
        modifier
            .schema_facts()
            .iter()
            .any(|fact| ir_schema_name(fact.schema) == "base_time")
    );
}

#[test]
fn skipped_type_roots_still_cache_descendant_scope_facts() {
    let rules = runtime_rules().expect("embedded rules");
    let path = LogicalPath::parse("common/on_actions/scope_hir.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            concat!(
                "on_harmonized_religiongroup = { ",
                "random_events = { int = province_event.1 }",
                " }\n",
            ),
        ),
        &path,
        &rules,
        &profile(),
    );

    let event = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "int")
        .expect("random event entry");
    assert!(
        hir.scope_facts()
            .iter()
            .any(|fact| fact.range == event.key_range),
        "skip-root lowering must recurse below the selected semantic root"
    );
}
