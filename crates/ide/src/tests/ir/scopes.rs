use super::*;

#[test]
fn rule_localisation_previews_and_definition_targets_follow_the_matched_field() {
    let mut host = host();
    let loc = open(
        &mut host,
        "localisation/display_l_english.yml",
        "l_english:\n MODIFIER_DISCIPLINE:0 \"Discipline label\"\n attitude_friendly:0 \"Friendly label\"\n attitude_friendly_desc:0 \"Friendly description\"\n attitude_friendly_DIPLO_ATTITUDE_TT:0 \"Friendly tooltip\"\n",
    );
    for (path, source, word, labels) in [
        (
            "common/event_modifiers/labels.txt",
            "sample = { discipline = 0.1 }",
            "discipline",
            &["Discipline label"][..],
        ),
        (
            "common/scripted_triggers/labels.txt",
            "sample = { ai_attitude = { who = ROOT attitude = attitude_friendly } }",
            "attitude_friendly",
            &["Friendly label", "Friendly description", "Friendly tooltip"][..],
        ),
    ] {
        let id = open(&mut host, path, source);
        let snapshot = host.snapshot();
        let position = source.find(word).unwrap() as u32 + 1;
        let model = hover(&snapshot, &id, position).unwrap();
        for label in labels {
            assert!(model.contents.contains(label), "{}", model.contents);
        }
        let targets = definition(&snapshot, &id, position);
        assert_eq!(targets.len(), labels.len(), "{targets:?}");
        assert!(
            targets
                .iter()
                .all(|target| target.document.as_ref() == Some(&loc))
        );
    }
}

#[test]
fn ir_known_scope_overloads_keep_register_and_target_value_alternatives() {
    let mut host = host();
    let source = "country_event = { id = phase5.religion immediate = { save_event_target_as = phase5_religion_origin every_owned_province = { change_religion = ROOT change_religion = event_target:phase5_religion_origin } } }";
    let id = open(&mut host, "events/scoped-religion-values.txt", source);
    let snapshot = host.snapshot();
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .all(|d| !(d.code.is_value_issue() || d.code.is_scope_error()))
    );
    assert!(
        snapshot
            .document(&id)
            .unwrap()
            .hir()
            .unwrap()
            .references()
            .iter()
            .all(|r| r.kind.as_ref() != "country_tag"
                || (r.name != "ROOT" && !r.name.starts_with("event_target:")))
    );
    let invalid = open(
        &mut host,
        "events/scoped-religion-invalid.txt",
        "country_event = { id = phase5.bad_religion immediate = { every_owned_province = { change_religion = phase5_unknown_religion } } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &invalid)
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue)
    );
}

#[test]
fn ir_trade_node_iterator_and_exported_identity_values_follow_confirmed_rules() {
    let mut host = host();
    let valid = open(
        &mut host,
        "events/exported-identities.txt",
        "country_event = { id = phase5.identities trigger = { religion = variable:new_ruler_religion religion_group = variable:new_ruler_religion culture = variable:FROM:new_ruler_culture primary_culture = variable:From:new_ruler_culture accepted_culture = variable:advisor_culture culture_group = variable:advisor_culture } immediate = { change_religion = variable:new_ruler_religion set_ruler_religion = variable:new_ruler_religion set_heir_culture = variable:FROM:new_ruler_culture define_ruler = { religion = variable:new_ruler_religion culture = variable:new_ruler_culture } define_consort = { religion = variable:FROM:new_ruler_religion culture = variable:FROM:new_ruler_culture } every_owned_province = { every_trade_node_member_country = { set_country_flag = phase5_trade_member } } } option = { name = phase5.identities } }",
    );
    let items = diagnostics(&host.snapshot(), &valid);
    assert!(
        !items.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_scope_error()
            || d.code == DiagnosticCode::InvalidCombination),
        "{items:?}"
    );
    let invalid = open(
        &mut host,
        "events/exported-identities-invalid.txt",
        "country_event = { id = phase5.invalid trigger = { culture = phase5_unknown_culture } immediate = { every_trade_node_member_country = { add_treasury = 1 } } }",
    );
    let items = diagnostics(&host.snapshot(), &invalid);
    assert!(
        items.iter().any(|d| d.code == DiagnosticCode::InvalidValue
            && d.message.contains("phase5_unknown_culture")),
        "{items:?}"
    );
    assert!(
        items
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidContext
                && d.message.contains("every_trade_node_member_country")),
        "{items:?}"
    );
}

#[test]
fn ir_scope_union_values_keep_real_symbol_references_and_navigation() {
    let mut host = host();
    open(
        &mut host,
        "common/religions/phase5.txt",
        "phase5_group = { phase5_religion = { } }",
    );
    open(
        &mut host,
        "common/government_reforms/phase5.txt",
        "phase5_reform = { }",
    );
    open(
        &mut host,
        "common/governments/phase5.txt",
        "phase5_government = { basic_reform = phase5_reform }",
    );
    open(&mut host, "map/continent.txt", "phase5_continent = { 40 }");
    open(&mut host, "map/area.txt", "phase5_area = { 40 }");
    open(
        &mut host,
        "map/region.txt",
        "phase5_region = { areas = { phase5_area } }",
    );
    open(
        &mut host,
        "common/colonial_regions/phase5.txt",
        "phase5_colony = { provinces = { 40 } }",
    );
    let source = "country_event = { id = phase5.references trigger = { government = phase5_government religion = phase5_religion any_owned_province = { continent = phase5_continent region = phase5_region colonial_region = phase5_colony owned_by = ROOT } } }";
    let id = open(&mut host, "events/scope-union-references.txt", source);
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    for (kind, name) in [
        ("government", "phase5_government"),
        ("religion", "phase5_religion"),
        ("continent", "phase5_continent"),
        ("region", "phase5_region"),
        ("colonial_region", "phase5_colony"),
    ] {
        assert!(
            hir.references()
                .iter()
                .any(|r| r.kind.as_ref() == kind && r.name == name),
            "{kind}: {:?}",
            hir.references()
        );
        assert_eq!(
            definition(&snapshot, &id, source.find(name).unwrap() as u32 + 1).len(),
            1,
            "{kind}"
        );
    }
    assert!(
        !hir.references().iter().any(|r| r.name == "ROOT"),
        "{:?}",
        hir.references()
    );
}

#[test]
fn ir_scalar_fallbacks_and_unknown_scope_overloads_do_not_create_unresolved_references() {
    let mut host = host();
    open(
        &mut host,
        "common/country_tags/fallback.txt",
        "FRA = \"countries/France.txt\"",
    );
    open(
        &mut host,
        "common/religions/fallback.txt",
        "phase5_group = { phase5_religion = { } }",
    );
    open(
        &mut host,
        "map/positions.txt",
        "40 = { position = { 0 0 } }",
    );
    let source = "country_event = { id = phase5.fallback trigger = { dynasty = \"von Habsburg\" dynasty = FRA } }";
    let id = open(&mut host, "events/scalar-fallback.txt", source);
    let snapshot = host.snapshot();
    assert!(
        !diagnostics(&snapshot, &id)
            .iter()
            .any(|d| d.code.is_value_issue())
    );
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert!(!hir.references().iter().any(|r| r.name == "von Habsburg"));
    assert_eq!(
        definition(&snapshot, &id, source.find("FRA").unwrap() as u32 + 1).len(),
        1
    );

    let source = "helper = { change_religion = phase5_religion add_core = 40 }";
    let id = open(
        &mut host,
        "common/scripted_effects/scalar-overloads.txt",
        source,
    );
    let snapshot = host.snapshot();
    let items = diagnostics(&snapshot, &id);
    assert!(!items.iter().any(|d| d.code.is_value_issue()), "{items:?}");
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    for (name, kind) in [("phase5_religion", "religion"), ("40", "province_id")] {
        let refs = hir
            .references()
            .iter()
            .filter(|r| r.name == name)
            .collect::<Vec<_>>();
        assert_eq!(refs.len(), 1, "{refs:?}");
        assert_eq!(refs[0].kind.as_ref(), kind);
        assert_eq!(
            definition(&snapshot, &id, source.find(name).unwrap() as u32 + 1).len(),
            1
        );
    }
    let id = open(
        &mut host,
        "events/no-fallback.txt",
        "country_event = { id = phase5.invalid trigger = { tag = phase5_unknown_country } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue)
    );
}

#[test]
fn ir_overloaded_core_checks_keep_unknown_target_scope_alternatives() {
    let mut host = host();
    open(
        &mut host,
        "map/positions.txt",
        "40 = { position = { 0 0 } }",
    );
    let id = open(
        &mut host,
        "events/core-overloads.txt",
        "country_event = { id = phase5.core immediate = { 40 = { tooltip = { if = { limit = { is_core = ROOT is_claim = ROOT } remove_core = ROOT } } } random_owned_province = { save_event_target_as = phase5_province } event_target:phase5_province = { if = { limit = { is_core = ROOT is_claim = ROOT } add_core = ROOT } } } option = { name = phase5.core } }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|d| d.code.is_value_issue() || d.code == DiagnosticCode::InvalidOperand),
        "{values:#?}"
    );
    let invalid = open(
        &mut host,
        "events/core-overloads-invalid.txt",
        "country_event = { id = phase5.bad_core trigger = { is_core = ROOT is_claim = ROOT } }",
    );
    assert_eq!(
        diagnostics(&host.snapshot(), &invalid)
            .iter()
            .filter(|d| d.code == DiagnosticCode::InvalidOperand)
            .count(),
        2
    );
}

#[test]
fn ir_scope_values_enforce_link_origins() {
    let mut host = host();
    let source = "country_event = { id = phase5.origins trigger = { same_continent = owner capital_scope = { same_continent = capital_scope same_continent = owner } same_continent = CAPITAL same_continent = capital_scope } }";
    let id = open(&mut host, "events/origins.txt", source);
    let items = diagnostics(&host.snapshot(), &id);
    let invalid = items
        .iter()
        .filter(|item| item.code == DiagnosticCode::InvalidOperand)
        .map(|item| &source[item.range.start() as usize..item.range.end() as usize])
        .collect::<Vec<_>>();
    // The scalar reader accepts CAPITAL. The capital_scope block link is not an operand.
    assert_eq!(
        invalid,
        ["owner", "capital_scope", "capital_scope"],
        "{items:#?}"
    );
    assert!(
        items.iter().all(|item| !item.code.is_value_issue()),
        "{items:#?}"
    );
}

#[test]
fn ir_iterators_and_weighted_branches_do_not_inherit_wrapper_requirements() {
    let mut host = host();
    let source = "country_event = { id = phase5.wrappers option = { name = phase5.choice } trigger = { calc_true_if = { amount = 1 all_country = { always = yes } } custom_trigger_tooltip = { tooltip = phase5.tip any_owned_province = { always = yes } } } immediate = { if = { limit = { always = yes } random_list = { 20 = { trigger = { always = yes } modifier = { factor = 2 any_country = { always = yes } } add_prestige = 1 } 80 = { } } } } }";
    let id = open(&mut host, "events/wrappers.txt", source);
    let items = diagnostics(&host.snapshot(), &id);
    assert!(
        items.iter().all(|item| !(item.code.is_value_issue()
            || item.code.is_unknown_name()
            || item.code.is_field_count_issue())),
        "{items:#?}"
    );
    assert!(
        items
            .iter()
            .all(|item| item.code != DiagnosticCode::EmptyBlock),
        "scalar tooltip metadata must not be treated as an empty block: {items:#?}"
    );
    let bad = open(
        &mut host,
        "events/wrappers-invalid.txt",
        "country_event = { id = phase5.bad trigger = { calc_true_if = { all_country = { always = yes } } } immediate = { random_list = { 10 = { modifier = { factor = wrong } add_prestige = wrong } } } }",
    );
    let items = diagnostics(&host.snapshot(), &bad);
    assert!(
        items
            .iter()
            .any(|item| item.code == DiagnosticCode::MissingRequiredField
                && item.message.contains("amount")),
        "the actual outer requirement remains: {items:#?}"
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(
                item.code,
                DiagnosticCode::InvalidValue | DiagnosticCode::InvalidNumber
            ))
            .count(),
        2,
        "{items:#?}"
    );
}

#[test]
fn ir_province_completion_includes_trade_node_commands_without_a_second_scope() {
    let mut host = host();
    for (scope, expected) in [("province", true), ("country", false)] {
        let source = format!("{scope}_event = {{ id = phase5.node_completion trigger = {{  }} }}");
        let id = open(
            &mut host,
            &format!("events/{scope}-node-completion.txt"),
            &source,
        );
        let items = complete(
            &host.snapshot(),
            &id,
            source.find("  }").unwrap() as u32 + 1,
        )
        .items;
        for key in [
            "all_privateering_country",
            "any_country_active_in_node",
            "strongest_trade_power",
            "trade_node_value",
        ] {
            assert_eq!(
                items.iter().any(|item| item.label == key),
                expected,
                "{scope}/{key}"
            );
        }
        for (key, available) in [
            ("trade_node", expected),
            ("home_trade_node", !expected),
            ("any_trade_node", true),
            ("all_trade_node", true),
        ] {
            assert_eq!(
                items
                    .iter()
                    .any(|item| item.label == key && item.insert_text.contains('{')),
                available,
                "{scope}/{key}"
            );
        }
    }
}

#[test]
fn ir_iterators_preserve_their_trigger_and_effect_vocabularies() {
    let mut host = host();
    let source = "country_event = { id = phase5.iterators \
        trigger = { any_country = { always = yes } every_country = {} random_country = {} } \
        immediate = { any_country = {} every_country = { limit = { any_country = { always = yes } } \
        every_owned_province = { add_base_tax = 1 PREV = { add_prestige = 1 } } } \
        random_country = { add_prestige = 1 } } }";
    let id = open(&mut host, "events/iterators.txt", source);
    let snapshot = host.snapshot();
    let items = diagnostics(&snapshot, &id);
    let unknown = items
        .iter()
        .filter(|item| item.code == DiagnosticCode::UnknownKey)
        .map(|item| &source[item.range.start() as usize..item.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(
        unknown,
        ["every_country", "random_country", "any_country"],
        "{items:#?}"
    );
    assert!(
        items.iter().all(|item| !item.code.is_scope_error()),
        "{items:#?}"
    );
    for (prefix, allowed, forbidden) in [
        ("trigger = { ", "any_country", "every_country"),
        ("immediate = { ", "every_country", "any_country"),
        ("limit = { ", "any_country", "random_country"),
    ] {
        let position = (source.find(prefix).unwrap() + prefix.len() - 1) as u32;
        let result = complete(&snapshot, &id, position);
        assert!(
            result.items.iter().any(|item| item.label == allowed),
            "{result:?}"
        );
        assert!(
            result.items.iter().all(|item| item.label != forbidden),
            "{result:?}"
        );
    }
    let input = crate::support::input_for_document(&snapshot, &id).unwrap();
    let hir = input.hir.unwrap();
    let tax = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "add_base_tax")
        .unwrap();
    let state = &hir.scope_fact_at(tax.key_range).unwrap().state;
    assert_eq!(
        state.current.first(),
        Some(&hir::ScopeValue::known_single("province"))
    );
    assert_eq!(
        state.previous.first(),
        Some(&hir::ScopeValue::known_single("country"))
    );
}

#[test]
fn ir_register_blocks_enter_the_selected_register_scope() {
    let mut host = host();
    let source = "country_event = { id = phase5.registers immediate = { capital_scope = { \
        ROOT = { add_prestige = 1 } PREV = { add_prestige = 1 } \
        THIS = { add_base_tax = 1 } PREV_PREV = { add_prestige = 1 } } } }";
    let id = open(&mut host, "events/registers.txt", source);
    let snapshot = host.snapshot();
    let input = crate::support::input_for_document(&snapshot, &id).unwrap();
    let hir = input.hir.unwrap();
    let fields = hir
        .properties()
        .iter()
        .filter(|property| property.key.as_ref() == "add_prestige")
        .collect::<Vec<_>>();
    assert_eq!(fields.len(), 3);
    for property in &fields[..2] {
        assert_eq!(
            hir.scope_fact_at(property.key_range)
                .unwrap()
                .state
                .current
                .first(),
            Some(&hir::ScopeValue::known_single("country"))
        );
    }
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .all(|item| !item.code.is_scope_error()),
        "{:?}",
        diagnostics(&snapshot, &id)
    );
}

#[test]
fn ir_scalar_completions_filter_overloads_by_declared_and_inferred_scope() {
    let mut host = host();
    open(
        &mut host,
        "map/positions.txt",
        "100 = { position = { 0 0 } }",
    );
    open(
        &mut host,
        "common/country_tags/overloads.txt",
        "FRA = \"countries/France.txt\"",
    );
    for (path, source, expected, rejected) in [
        (
            "events/overloads.txt",
            "country_event = { id = phase5.overload immediate = { add_core = } }",
            "100",
            "FRA",
        ),
        (
            "history/provinces/100 - Overload.txt",
            "add_core = ",
            "FRA",
            "100",
        ),
        (
            "common/scripted_effects/overloads.txt",
            "select = { add_prestige = 1 add_core = 100 }",
            "100",
            "FRA",
        ),
    ] {
        let id = open(&mut host, path, source);
        let position = source.find("add_core =").unwrap() as u32 + "add_core =".len() as u32;
        let items = complete(&host.snapshot(), &id, position).items;
        assert!(
            items.iter().any(|item| item.label == expected),
            "{path}: missing {expected}: {items:?}"
        );
        assert!(
            !items.iter().any(|item| item.label == rejected),
            "{path}: wrong overload {rejected}"
        );
    }
    let source = "choose = { add_core = 100 }";
    let id = open(
        &mut host,
        "common/scripted_effects/unknown-overload.txt",
        source,
    );
    let position = source.find("add_core =").unwrap() as u32 + "add_core =".len() as u32;
    let items = complete(&host.snapshot(), &id, position).items;
    for label in ["100", "FRA"] {
        assert!(
            items.iter().any(|item| item.label == label),
            "an ambiguous entry scope must preserve both overloads: {items:?}"
        );
    }
}

#[test]
fn ir_scope_union_completions_check_link_origins_and_register_targets() {
    let mut host = host();
    open(
        &mut host,
        "map/positions.txt",
        "100 = { position = { 0 0 } }",
    );
    open(
        &mut host,
        "common/country_tags/union-completions.txt",
        "FRA = \"countries/France.txt\"",
    );
    for (path, source, expected, rejected) in [
        (
            "events/union-completions.txt",
            "country_event = { id = phase5.union immediate = { add_core = } }",
            vec!["100", "capital", "capital_scope", "FROM"],
            vec![
                "FRA",
                "home_province",
                "location",
                "sea_zone",
                "owner",
                "THIS",
                "ROOT",
            ],
        ),
        (
            "events/province-union-completions.txt",
            "province_event = { id = phase5.province_union immediate = { add_core = } }",
            vec![
                "FRA",
                "owner",
                "controller",
                "emperor",
                "FROM",
                "THIS",
                "ROOT",
            ],
            vec![
                "100",
                "capital",
                "capital_scope",
                "home_province",
                "location",
                "PREV_PREV",
                "FROMFROM",
            ],
        ),
        (
            "common/scripted_effects/union-completions.txt",
            "select = { add_prestige = 1 add_core = 100 }",
            vec!["100", "capital", "capital_scope", "FROM"],
            vec![
                "FRA",
                "home_province",
                "location",
                "sea_zone",
                "owner",
                "THIS",
            ],
        ),
    ] {
        let id = open(&mut host, path, source);
        let position = source.find("add_core =").unwrap() as u32 + "add_core =".len() as u32;
        let items = complete(&host.snapshot(), &id, position).items;
        for label in expected {
            assert!(
                items.iter().any(|item| item.label == label),
                "{path}: missing {label}"
            );
        }
        for label in rejected {
            assert!(
                !items.iter().any(|item| item.label == label),
                "{path}: invalid scope candidate {label}"
            );
        }
    }
}

#[test]
fn ir_replacement_scope_keys_retain_symbols_without_inventing_field_selections() {
    let mut host = host();
    let writer = open(
        &mut host,
        "common/scripted_effects/scope-symbols.txt",
        "writer = { $destination$ = { save_event_target_as = selected_target set_country_flag = $name$_flag } }",
    );
    let snapshot = host.snapshot();
    let hir = snapshot.document(&writer).unwrap().hir().unwrap();
    assert!(
        hir.definitions()
            .iter()
            .any(|d| d.kind.as_ref() == "event_target" && d.name == "selected_target")
    );
    assert!(
        hir.definitions()
            .iter()
            .any(|d| d.kind.as_ref() == "country_flag" && d.name == "$name$_flag")
    );
    let site = hir
        .properties()
        .iter()
        .find(|p| p.key.as_ref() == "$destination$")
        .unwrap();
    assert!(hir.field_fact_at(site.key_range).unwrap().fields.is_empty());
    let other = open(
        &mut host,
        "events/unknown-scope-symbols.txt",
        "country_event = { id = phase5.unknown immediate = { unknown_scope = { save_event_target_as = invalid_target } } }",
    );
    assert!(
        !host
            .snapshot()
            .document(&other)
            .unwrap()
            .hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|d| d.name == "invalid_target")
    );
}

#[test]
fn ir_inherited_scope_switch_does_not_require_the_outer_branch_guard() {
    let mut host = host();
    open(
        &mut host,
        "common/country_tags/test.txt",
        "FRA = \"countries/France.txt\"",
    );
    let id = open(
        &mut host,
        "events/scope-guard.txt",
        "country_event = { id = scope.1 immediate = { if = { limit = { always = yes } FRA = { add_prestige = 1 } } } option = { name = scope.option } }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values.iter().any(|value| value.code.is_field_count_issue()),
        "{values:?}"
    );
}

#[test]
fn ir_repeatable_event_and_effect_entries_remain_available_with_scope_filtered_keys() {
    let mut host = host();
    let source = "country_event = { id = phase5.1 option = { name = phase5.option add_prestige = 1 add_prestige = 2  } }\n";
    let id = open(&mut host, "events/repeat.txt", source);
    let snapshot = host.snapshot();
    assert!(
        !diagnostics(&snapshot, &id)
            .iter()
            .any(|value| value.code.is_field_count_issue())
    );
    let items = complete(&snapshot, &id, source.find("  }").unwrap() as u32 + 1).items;
    assert!(items.iter().any(|item| item.label == "add_prestige"));
    assert!(
        !items.iter().any(|item| item.label == "add_prosperity"),
        "province-only effect"
    );
    assert!(
        complete(&snapshot, &id, source.len() as u32)
            .items
            .iter()
            .any(|item| { item.label == "country_event" }),
        "event files can declare another event"
    );
}

#[test]
fn ir_cached_cardinality_groups_apply_bounds_to_the_current_scope() {
    let mut ir = (*game::eu4::first_party_ir().unwrap()).clone();
    let schema = ir.schema_by_name("effect").unwrap();
    let fields = ir
        .lookup(schema, "add_core", rules::ir::Shape::Scalar)
        .collect::<Vec<_>>();
    let mut bounded = 0;
    let mut unbounded = 0;
    for id in fields {
        let country = ir.field(id).scope.as_ref().is_some_and(|scope| {
            scope
                .scopes_in
                .iter()
                .any(|name| ir.strings().resolve(*name) == "country")
        });
        if country {
            ir.fields[id.index()].card.min = 1;
            ir.fields[id.index()].card.max = Some(1);
            bounded += 1;
        } else {
            ir.fields[id.index()].card.min = 0;
            ir.fields[id.index()].card.max = None;
            unbounded += 1;
        }
    }
    assert!(bounded > 0 && unbounded > 0);
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(catalog, ir.game.profile.clone(), Arc::new(ir));
    for (path, source, expected) in [
        (
            "events/country-cardinality.txt",
            "country_event = { id = card.1 immediate = { add_core = 100 add_core = 100 } }",
            Some("may occur at most"),
        ),
        (
            "events/province-cardinality.txt",
            "province_event = { id = card.2 immediate = { add_core = FRA add_core = FRA } }",
            None,
        ),
        (
            "events/required-country.txt",
            "country_event = { id = card.3 immediate = { add_prestige = 1 } }",
            Some("missing required key"),
        ),
        (
            "events/optional-province.txt",
            "province_event = { id = card.4 immediate = { add_base_tax = 1 } }",
            None,
        ),
    ] {
        let id = open(&mut host, path, source);
        let values = diagnostics(&host.snapshot(), &id);
        let core = values
            .iter()
            .filter(|diagnostic| {
                matches!(
                    diagnostic.code,
                    DiagnosticCode::DuplicateField | DiagnosticCode::MissingRequiredField
                ) && diagnostic.message.contains("`add_core`")
            })
            .collect::<Vec<_>>();
        if let Some(expected) = expected {
            assert_eq!(core.len(), 1, "{path}: {values:?}");
            assert!(core[0].message.contains(expected), "{path}: {core:?}");
        } else {
            assert!(core.is_empty(), "{path}: {core:?}");
        }
    }
}

#[test]
fn ir_scope_values_use_the_enclosing_register_state() {
    let mut host = host();
    let source = "country_event = { id = phase4.1 option = { name = phase4.title } immediate = { every_owned_province = { add_core = ROOT } } }";
    let id = open(&mut host, "events/scope-value.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|diagnostic| diagnostic.code.is_value_issue()
                || diagnostic.code == DiagnosticCode::InvalidOperand),
        "{values:#?}"
    );
    let source = "country_event = { id = phase4.2 immediate = { add_core = THIS } }";
    let id = open(&mut host, "events/invalid-scope-value.txt", source);
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(
                |diagnostic| diagnostic.code == DiagnosticCode::InvalidOperand
                    && diagnostic.range.start() == source.find("THIS").unwrap() as u32
            )
    );
}

#[test]
fn export_target_aliases_share_one_total_in_each_physical_block() {
    let mut host = host();
    for (index, (args, valid)) in [
        ("which = target", true),
        ("variable_name = target", true),
        ("", false),
        ("which = a variable_name = b", false),
        ("variable_name = b which = a", false),
        ("which = a WHICH = b", false),
    ]
    .into_iter()
    .enumerate()
    {
        let id = open(
            &mut host,
            &format!("common/scripted_effects/export-{index}.txt"),
            &format!(
                "test = {{ export_to_variable = {{ {args} value = 12 }} export_to_variable = {{ which = other value = 1 }} }}"
            ),
        );
        let issues = diagnostics(&host.snapshot(), &id);
        assert_eq!(
            issues
                .iter()
                .filter(
                    |d| d.code == DiagnosticCode::InvalidCombination && d.message.contains("forms")
                )
                .count(),
            usize::from(!valid),
            "{args}: {issues:#?}"
        );
    }
}

#[test]
fn ir_block_forms_pair_iterator_options() {
    let mut host = host();
    for name in ["area", "region", "random_owned_province"] {
        for (index, (args, invalid)) in [
            ("", false),
            ("type = random", true),
            ("amount = 2", true),
            ("type = random_repeating amount = 2", false),
        ]
        .into_iter()
        .enumerate()
        {
            let id = open(
                &mut host,
                &format!("common/scripted_effects/pair-{name}-{index}.txt"),
                &format!("test = {{ {name} = {{ {args} }} }}"),
            );
            let issues = diagnostics(&host.snapshot(), &id);
            assert_eq!(
                issues
                    .iter()
                    .any(|d| d.code == DiagnosticCode::InvalidCombination
                        && d.message.contains("forms")),
                invalid,
                "{name} {args}: {issues:#?}"
            );
            assert!(
                !issues
                    .iter()
                    .any(|d| d.code.is_value_issue() || d.code.is_unknown_name()),
                "{name} {args}: {issues:#?}"
            );
        }
    }
}

#[test]
fn complete_block_selects_one_consistent_overload_scope_and_symbol_namespace() {
    let mut host = overload_host();
    let source = "country_event = { immediate = { pick = { b = yes flag = chosen } } }";
    let id = open(&mut host, "events/overload.txt", source);
    let snapshot = host.snapshot();
    let input = snapshot.document(&id).unwrap().hir().unwrap();
    assert!(
        !diagnostics(&snapshot, &id)
            .iter()
            .any(|item| item.code.is_value_issue()
                || item.code.is_unknown_name()
                || item.code.is_field_count_issue()
                || item.code.is_scope_error()),
        "{:?}",
        diagnostics(&snapshot, &id)
    );
    assert!(
        input
            .definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "flag_b" && definition.name == "chosen")
    );
    assert!(
        !input
            .definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "flag_a")
    );
    let b = source.find("b =").unwrap() as u32;
    assert_eq!(
        input
            .scope_fact_at(text::TextRange::new(b, b + 1).unwrap())
            .unwrap()
            .state
            .current
            .first(),
        Some(&hir::ScopeValue::known_single("province"))
    );
    assert_eq!(
        input.overload_facts()[0].validation,
        hir::analysis::Validation::Valid
    );
}

#[test]
fn unknown_script_prefix_does_not_prove_a_suffix_scope_or_value_error() {
    let mut host = host();
    let definitions = "fragile = { $BODY$ add_prestige = 1 change_province_name = \"X\" } before_hole = { add_prestige = wrong $BODY$ }";
    let id = open(
        &mut host,
        "common/scripted_effects/open-boundary.txt",
        definitions,
    );
    assert!(
        !diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|value| value.code == DiagnosticCode::EmptyScopeContract),
        "{:?}",
        diagnostics(&host.snapshot(), &id)
    );
    let source = "country_event = { id = prefix.1 immediate = { fragile = { BODY = \"# the suffix is a comment\" } before_hole = {} } option = { name = prefix.1 } }";
    let id = open(&mut host, "events/open-boundary.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|value| value.code.is_scope_error() && value.message.contains("fragile")),
        "{values:?}"
    );
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::InvalidValue
                && value.message.contains("before_hole")),
        "{values:?}"
    );
}
