use super::*;

#[test]
fn ir_template_long_chain_is_complete_in_diagnostics_completion_and_hover() {
    let mut host = host();
    let mut definitions = String::new();
    for depth in 0..40 {
        definitions.push_str(&format!(
            "limit_chain{depth} = {{ limit_chain{} = {{ N = $N$ }} }}\n",
            depth + 1
        ));
    }
    definitions
        .push_str("limit_chain40 = { add_prestige = $N$ }\nshort_limit = { add_prestige = $N$ }\n");
    open(
        &mut host,
        "common/scripted_effects/limits.txt",
        &definitions,
    );
    let source = "country_event = { id = limits.1 immediate = { limit_chain0 = { N = wrong } short_limit = { N = wrong } } }";
    let id = open(&mut host, "events/limits.txt", source);
    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results
            .iter()
            .all(|d| d.code != DiagnosticCode::AnalysisIncomplete),
        "{results:?}"
    );
    assert!(
        results.iter().any(
            |d| d.code == DiagnosticCode::InvalidArgument && d.message.contains("limit_chain0")
        ),
        "a known rejection survives incomplete work: {results:?}"
    );
    let position = source.find("N = wrong").unwrap() as u32;
    let items = complete(&host.snapshot(), &id, position + 9);
    assert!(items.coverage.is_complete());
    let hover = hover(&host.snapshot(), &id, position).expect("parameter hover");
    assert!(hover.coverage.is_complete());
    assert!(hover.contents.contains("number"), "{}", hover.contents);
}

#[test]
fn ir_template_node_limit_retains_an_early_rejection() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/node-limit.txt",
        "large_limit = { set_emperor = $P$ log = $P$ log = $P$ log = $P$ }",
    );
    let snapshot = host.snapshot();
    let sites = crate::ir::template::parameter_sites_with_budget(
        &snapshot,
        "scripted_effect",
        "large_limit",
        "P",
        &std::collections::BTreeMap::from([("P".into(), "wrong".into())]),
        hir::ScopeState::initial(hir::ScopeValue::known_single("country")),
        2,
        &crate::CancellationToken::new(),
    )
    .unwrap();
    assert!(!sites.coverage.is_complete());
    assert!(
        sites
            .iter()
            .any(|site| !site.accepts(&snapshot, "P", "wrong")),
        "known rejection survives: {sites:?}"
    );
}

#[test]
fn ir_template_key_completion_checks_the_selected_body_scope() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/body-scope.txt",
        "body_scope = { $TARGET$ = { add_base_tax = 1 } }",
    );
    let source =
        "country_event = { id = structure.1 immediate = { body_scope = { TARGET = cap } } }";
    let id = open(&mut host, "events/body-scope.txt", source);
    let position = source.find("TARGET = cap").unwrap() as u32 + 12;
    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "capital_scope"),
        "{items:?}"
    );
    assert!(
        !items.iter().any(|item| item.label == "capital"
            || item.label == "capital_scope.owner"
            || item.label == "capital_scope.controller"),
        "country-target branches reject province effects: {items:?}"
    );
}

#[test]
fn ir_template_splice_validates_the_whole_parent_container() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/parent-container.txt",
        "parent_container = { if = { limit = { always = yes } $BODY$ } }",
    );
    let source = "country_event = { id = structure.2 immediate = { parent_container = { BODY = \"limit = { always = yes } add_prestige = 1\" } } }";
    let id = open(&mut host, "events/parent-container.txt", source);
    let issues = diagnostics(&host.snapshot(), &id);
    assert!(
        issues
            .iter()
            .any(|issue| issue.code == DiagnosticCode::DuplicateField
                && issue.message.contains("Template `parent_container`")),
        "fixed and inserted limit count together: {issues:?}"
    );
}

#[test]
fn ir_template_value_completion_is_independent_of_usage_order() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/completion-order.txt",
        "scalar_first = { log = $p$ set_emperor = $p$ } \
         bool_first = { set_emperor = $p$ log = $p$ } \
         repeated = { log = $p$ set_emperor = $p$ set_emperor = $p$ } \
         incompatible = { set_emperor = $p$ add_prestige = $p$ }",
    );
    for name in ["scalar_first", "bool_first", "repeated", "incompatible"] {
        let source = format!(
            "country_event = {{ id = completion.{name} immediate = {{ {name} = {{ p = y }} }} }}"
        );
        let id = open(&mut host, &format!("events/completion-{name}.txt"), &source);
        let position = source.find("p = y").unwrap() as u32 + "p = y".len() as u32;
        let items = complete(&host.snapshot(), &id, position).items;
        let yes = items.iter().filter(|item| item.label == "yes").count();
        assert_eq!(
            yes,
            usize::from(name != "incompatible"),
            "all usage constraints still filter distinct candidates: {name}: {items:?}"
        );
    }
}

#[test]
fn ir_template_this_retains_the_callers_current_scope() {
    let mut host = host();
    let id = open(
        &mut host,
        "common/scripted_effects/this-contract.txt",
        "clash = { add_prestige = 1 THIS = { change_province_name = \"X\" } }\n\
         province_only = { THIS = { change_province_name = \"X\" } }",
    );
    let snapshot = host.snapshot();
    let report = crate::template::contracts::template_contract_report_view(
        &snapshot,
        &crate::CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        report.contract("scripted_effect", "clash"),
        Some(&crate::template::contracts::ScopeContract::Empty)
    );
    assert_eq!(
        report.contract("scripted_effect", "province_only"),
        Some(&crate::template::contracts::ScopeContract::Scopes(vec![
            "province".into()
        ]))
    );
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .any(|item| item.code == DiagnosticCode::EmptyScopeContract)
    );
}

#[test]
fn ir_template_quoted_payload_references_navigate_and_rename() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/quoted-navigation.txt",
        "inject = { $BODY$ }",
    );
    let source = "country_event = { id = phase5.target }\ncountry_event = { id = phase5.caller \
        immediate = { inject = { BODY = \"country_event = { id = phase5.target }\" } } }";
    let id = open(&mut host, "events/quoted-navigation.txt", source);
    let snapshot = host.snapshot();
    let reference = source.rfind("phase5.target").unwrap() as u32;
    let declaration = source.find("phase5.target").unwrap() as u32;
    let targets = definition(&snapshot, &id, reference + 1);
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(
        targets[0].range.start(),
        declaration,
        "targets {targets:?}; semantics {:?}",
        crate::resolution::semantic_data(
            &snapshot,
            &crate::support::input_for_document(&snapshot, &id).unwrap()
        )
    );
    let edit = crate::rename(&snapshot, &id, reference + 1, "phase5.renamed").unwrap();
    for offset in [reference, declaration] {
        assert!(
            edit.edits
                .iter()
                .any(|item| item.location.range.start() == offset),
            "{edit:?}"
        );
    }
}

#[test]
fn ir_modifier_containers_inherit_fields_and_templates_with_value_checks() {
    let mut host = host();
    let estate = open(
        &mut host,
        "common/estates/inherited.txt",
        "estate_clergy = { }",
    );
    for (path, source) in [
        (
            "common/policies/inherited.txt",
            "phase5_policy = { monarch_power = ADM potential = { always = yes } \
             allow = { always = yes } ai_will_do = { factor = 1 } \
             global_tax_modifier = 0.1 clergy_loyalty_modifier = 5 }",
        ),
        (
            "common/static_modifiers/inherited.txt",
            "phase5_static = { defensiveness = 0.1 global_trade_power = 0.2 prestige = 1 }",
        ),
        (
            "common/triggered_modifiers/inherited.txt",
            "phase5_triggered = { potential = { always = yes } trigger = { always = yes } \
             global_unrest = -1 }",
        ),
        (
            "common/ruler_personalities/inherited.txt",
            "phase5_personality = { nation_designer_cost = 0 gift_chance = 10 \
             global_tax_modifier = 0.1 }",
        ),
        (
            "common/ideas/inherited.txt",
            "phase5_ideas = { category = ADM bonus = { clergy_loyalty_modifier = 5 } phase5_idea = { clergy_loyalty_modifier = 5 } }",
        ),
    ] {
        let id = open(&mut host, path, source);
        let values = diagnostics(&host.snapshot(), &id);
        assert!(
            values
                .iter()
                .all(|item| !(item.code.is_unknown_name()
                    || item.code == DiagnosticCode::InvalidNumber)),
            "{path}: {values:#?}"
        );
        if let Some(position) = source.find("clergy_loyalty_modifier") {
            let locations = definition(&host.snapshot(), &id, position as u32 + 2);
            assert!(
                locations
                    .iter()
                    .any(|location| location.document.as_ref() == Some(&estate)),
                "the stripped template name must navigate to estate_clergy: {locations:?}"
            );
        }
    }
    let invalid = open(
        &mut host,
        "common/static_modifiers/invalid-inherited.txt",
        "phase5_invalid = { prestige = yes arbitrary_modifier = 0.1 }",
    );
    let values = diagnostics(&host.snapshot(), &invalid);
    assert!(
        values
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidNumber)
    );
    assert!(values.iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("arbitrary_modifier")
    }));
}

#[test]
fn ir_template_value_overloads_use_the_callers_current_scope() {
    let mut host = host();
    open(
        &mut host,
        "map/positions.txt",
        "100 = { position = { 0 0 } }",
    );
    open(
        &mut host,
        "common/country_tags/call-overload.txt",
        "FRA = \"countries/France.txt\"",
    );
    open(
        &mut host,
        "common/scripted_effects/call-overload.txt",
        "core_helper = { add_core = $target$ }",
    );
    for (name, body, invalid) in [
        ("country_valid", "core_helper = { target = 100 }", false),
        ("country_invalid", "core_helper = { target = FRA }", true),
        (
            "province_valid",
            "every_owned_province = { core_helper = { target = FRA } }",
            false,
        ),
        (
            "province_invalid",
            "every_owned_province = { core_helper = { target = 100 } }",
            true,
        ),
    ] {
        let source = format!("country_event = {{ id = phase5.{name} immediate = {{ {body} }} }}");
        let id = open(&mut host, &format!("events/{name}.txt"), &source);
        let items = diagnostics(&host.snapshot(), &id);
        assert_eq!(
            items
                .iter()
                .filter(|d| matches!(
                    d.code,
                    DiagnosticCode::InvalidArgument
                        | DiagnosticCode::InvalidValue
                        | DiagnosticCode::UnresolvedReference
                ))
                .count(),
            usize::from(invalid),
            "{name}: {items:?}"
        );
        assert_eq!(
            items
                .iter()
                .any(|d| d.code == DiagnosticCode::InvalidArgument
                    && d.message.contains("parameter `target`")),
            invalid,
            "{name}: {items:?}"
        );
    }
}

#[test]
fn ir_template_payload_symbols_enter_hir_and_follow_overlay_signature_changes() {
    let mut host = host();
    let writer = open(
        &mut host,
        "common/scripted_effects/payload-symbols.txt",
        "writer = { $payload$ $payload$ }",
    );
    let source = "country_event = { id = phase5.symbols immediate = { writer = { payload = \"set_country_flag = phase5_payload_flag save_event_target_as = phase5_payload_target\" } } }";
    let id = open(&mut host, "events/payload-symbols.txt", source);
    let snapshot = host.snapshot();
    let defs = snapshot.document(&id).unwrap().hir().unwrap().definitions();
    for (kind, name) in [
        ("country_flag", "phase5_payload_flag"),
        ("event_target", "phase5_payload_target"),
    ] {
        assert_eq!(
            defs.iter()
                .filter(|def| def.kind.as_ref() == kind && def.name == name)
                .count(),
            1,
            "{defs:?}"
        );
        let definition = defs.iter().find(|def| def.name == name).unwrap();
        assert_eq!(
            &source[definition.selection_range.start() as usize
                ..definition.selection_range.end() as usize],
            name
        );
    }
    host.apply_document_changes(
        &writer,
        2,
        &[engine::TextChange::full(
            "writer = { custom_tooltip = $payload$ }",
        )],
    )
    .unwrap();
    let snapshot = host.snapshot();
    assert!(
        !snapshot
            .document(&id)
            .unwrap()
            .hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|def| def.name.starts_with("phase5_payload_"))
    );
}

#[test]
fn ir_inherited_effect_schemas_keep_scope_and_template_patterns() {
    let mut host = host();
    open(
        &mut host,
        "common/country_tags/test.txt",
        "FRA = \"countries/France.txt\"",
    );
    open(
        &mut host,
        "common/scripted_effects/test.txt",
        "phase5_effect = { add_prestige = 1 }",
    );
    let source = "country_event = { id = phase5.1 option = { name = phase5.option FRA = { phase5_effect = yes } } }";
    let id = open(&mut host, "events/inherited.txt", source);
    let snapshot = host.snapshot();
    let values = diagnostics(&snapshot, &id);
    assert!(
        !values.iter().any(|value| value.code.is_unknown_name()),
        "{values:?}"
    );
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert!(
        hir.references().iter().any(|reference| {
            reference.kind.as_ref() == "scripted_effect" && reference.name == "phase5_effect"
        }),
        "{:?}",
        hir.references()
    );
}

#[test]
fn template_scope_summary_retains_guards_and_actual_calls_activate_them() {
    let mut host = host();
    let definitions = "guarded_scope = { add_prestige = 1 [[P] change_province_name = \"X\" ] }";
    let id = open(
        &mut host,
        "common/scripted_effects/guarded-scope.txt",
        definitions,
    );
    assert!(
        !diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|item| item.code == DiagnosticCode::EmptyScopeContract)
    );
    let guard = definitions.find("[[P]").unwrap() as u32 + 2;
    let info = hover(&host.snapshot(), &id, guard).unwrap();
    assert!(info.contents.contains("optional"), "{info:?}");
    for (name, argument, invalid) in [
        ("inactive", "", false),
        ("active", "P = yes", true),
        ("hole", "P =", true),
    ] {
        let source = format!(
            "country_event = {{ id = guard.{name} immediate = {{ guarded_scope = {{ {argument} }} }} option = {{ name = guard.{name} }} }}"
        );
        let caller = open(
            &mut host,
            &format!("events/guard-scope-{name}.txt"),
            &source,
        );
        let values = diagnostics(&host.snapshot(), &caller);
        assert_eq!(
            values
                .iter()
                .any(|item| item.code == DiagnosticCode::InvalidContext),
            invalid,
            "{name}: {values:?}"
        );
    }
}

#[test]
fn template_fixed_callee_errors_are_checked_at_the_outer_call() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/fixed-callee.txt",
        "bad_leaf = { add_prestige = wrong } outer_fixed = { bad_leaf = yes }",
    );
    let source = "country_event = { id = fixed.1 immediate = { outer_fixed = yes } option = { name = fixed.1 } }";
    let id = open(&mut host, "events/fixed-callee.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::InvalidValue
                && value.message.contains("add_prestige")),
        "{values:?}"
    );
}

#[test]
fn template_block_overloads_cannot_mix_children_or_leak_speculative_facts() {
    let mut host = overload_host();
    open(
        &mut host,
        "definitions.txt",
        "__templates = { wrap = { $BODY$ } }",
    );
    let valid = "country_event = { immediate = { wrap = { BODY = \"pick = { b = yes flag = chosen }\" } } }";
    let id = open(&mut host, "events/template-overload.txt", valid);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values.iter().any(|item| item.code.is_value_issue()
            || item.code.is_unknown_name()
            || item.code.is_scope_error()
            || item.code == DiagnosticCode::InvalidCombination),
        "{values:?}"
    );
    let view = host.snapshot();
    let result = complete(&view, &id, valid.find("b = yes").unwrap() as u32 + 5);
    let yes = result
        .items
        .iter()
        .find(|item| item.label == "yes")
        .expect("valid bool candidate");
    let proof = yes
        .template_evidence
        .as_ref()
        .expect("Template candidate evidence");
    let effect = view.ir().schema_by_name("effect").unwrap();
    let selected = view
        .ir()
        .lookup(effect, "pick", rules::ir::Shape::Block)
        .nth(1)
        .unwrap();
    assert!(
        proof
            .interpretations
            .iter()
            .any(|proof| proof.schema == effect.index()
                && proof.fields == vec![selected.index()]
                && !proof.conditional),
        "{proof:?}"
    );
    let invalid =
        "country_event = { immediate = { pick = { a = yes b = yes flag = speculative } } }";
    let id = open(&mut host, "events/mixed-overload.txt", invalid);
    let snapshot = host.snapshot();
    let input = snapshot.document(&id).unwrap().hir().unwrap();
    assert_eq!(
        input.overload_facts()[0].validation,
        hir::analysis::Validation::Invalid
    );
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidCombination
                && item.message.contains("no rule overload"))
    );
    assert!(
        !input
            .definitions()
            .iter()
            .any(|definition| definition.name == "speculative"),
        "{:?}",
        input.definitions()
    );
}

#[test]
fn template_items_validate_every_inserted_token_without_treating_the_list_as_one_scalar() {
    let mut host = script_items_host();
    open(
        &mut host,
        "definitions.txt",
        "__templates = { list_wrap = { numbers = { $VALUES$ } } }",
    );
    for (name, value, invalid) in [
        ("quoted", "\"1 2\"", false),
        ("single", "3", false),
        ("bad", "\"1 wrong 2\"", true),
        ("quoted_item", "\"1 \\\"wrong\\\" 2\"", true),
    ] {
        let source =
            format!("country_event = {{ immediate = {{ list_wrap = {{ VALUES = {value} }} }} }}");
        let id = open(&mut host, &format!("events/items-{name}.txt"), &source);
        let values = diagnostics(&host.snapshot(), &id);
        assert_eq!(
            values
                .iter()
                .any(|value| value.code == DiagnosticCode::UnexpectedItem),
            invalid,
            "{name}: {values:?}"
        );
    }
}

#[test]
fn template_value_rejections_preserve_rule_warning_severity_and_the_actual_value() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/advisory.txt",
        "advisory = { if = { limit = { has_government_attribute = $ATTRIBUTE$ } add_prestige = 1 } }",
    );
    let text = "country_event = { id = advisory.1 immediate = { advisory = { ATTRIBUTE = owned_missing_attribute } } }";
    let id = open(&mut host, "events/advisory.txt", text);
    let values = diagnostics(&host.snapshot(), &id);
    let advisory = values
        .iter()
        .find(|item| {
            item.code == DiagnosticCode::UnresolvedReference
                && item.message.contains("has_government_attribute")
        })
        .expect("reference rejection witness");
    assert_eq!(advisory.severity, crate::Severity::Warning, "{values:?}");
    assert!(
        advisory.message.contains("owned_missing_attribute"),
        "{advisory:?}"
    );
}

#[test]
fn ir_trade_node_names_are_not_dynamic_command_keys_or_province_operands() {
    let mut host = host();
    open(
        &mut host,
        "common/tradenodes/node.txt",
        "named_node = { location = 2 members = { 2 } }",
    );
    let source = "province_event = { id = 731 trigger = { named_node = { always = yes } same_trade_node_as = named_node } immediate = { named_node = { add_base_tax = 1 } } }";
    let id = open(&mut host, "events/named-node.txt", source);
    let snapshot = host.snapshot();
    let ds = diagnostics(&snapshot, &id);
    for (i, (offset, _)) in source.match_indices("named_node").enumerate() {
        assert!(
            ds.iter().any(|d| d.range.start() == offset as u32
                && matches!(
                    d.code,
                    DiagnosticCode::UnknownKey | DiagnosticCode::InvalidValue
                )),
            "{i} {ds:#?}"
        );
        assert!(definition(&snapshot, &id, offset as u32 + 1).is_empty());
    }
}
