use super::*;

#[test]
fn modifier_parsers_separate_boolean_fields_unit_selectors_and_plain_modifier_lists() {
    for path in [
        "common/event_modifiers/test.txt",
        "common/static_modifiers/test.txt",
    ] {
        let ds = check(
            path,
            "entry = { cb_on_religious_enemies = no is_imperial_modifier = no
            is_scholar_modifier = no secondary_religion = no religion_sub_modifier = no
            is_banner_modifier = yes expire_message_type = log_entry }",
        );
        assert!(
            !ds.iter().any(|d| d.code.is_unknown_name()
                || matches!(
                    d.code,
                    DiagnosticCode::InvalidEnum | DiagnosticCode::InvalidBoolean
                )),
            "{path} {ds:?}"
        );
        let ds = check(
            path,
            "entry = { cb_on_religious_enemies = 1 is_imperial_modifier = 1
            is_scholar_modifier = bad is_banner_modifier = no }",
        );
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidBoolean) + count(&ds, DiagnosticCode::InvalidEnum),
            4,
            "{path} {ds:?}"
        );
    }
    for (path, body) in [
        (
            "common/triggered_modifiers/test.txt",
            "is_banner_modifier = yes",
        ),
        (
            "common/province_triggered_modifiers/test.txt",
            "is_imperial_modifier = no",
        ),
        (
            "common/parliament_issues/test.txt",
            "modifier = { is_man_of_war_modifier = yes } influence_scaled_modifier = { is_marine_modifier = yes }",
        ),
        (
            "common/estate_privileges/test.txt",
            "benefits = { is_cawa_modifier = yes } modifier_by_land_ownership = { is_janissary_modifier = yes } conditional_modifier = { modifier = { is_marine_modifier = yes } }",
        ),
        ("common/policies/test.txt", "is_mercenary_modifier = yes"),
        (
            "common/leader_personalities/test.txt",
            "is_scholar_modifier = no",
        ),
    ] {
        let ds = check(path, &format!("entry = {{ {body} }}"));
        assert!(
            !ds.iter()
                .any(|d| d.code.is_value_issue() || d.code.is_unknown_name()),
            "{path} {ds:?}"
        );
    }
    for (path, unknown) in [
        ("common/advisortypes/test.txt", 2),
        ("common/personal_deities/test.txt", 1),
        ("common/event_modifiers/test.txt", 0),
    ] {
        let ds = check(
            path,
            "entry = { religion = yes picture = example is_banner_modifier = yes }",
        );
        assert_eq!(
            count(&ds, DiagnosticCode::UnknownKey),
            unknown,
            "{path} {ds:?}"
        );
    }
    let ds = event(
        "country",
        "",
        "
        export_to_variable = { which = test value = modifier:is_banner_modifier }
        export_to_variable = { which = test value = modifier:religion }
        export_to_variable = { which = test value = modifier:picture }
    ",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 3, "{ds:?}");
}

#[test]
fn estate_modifier_patterns_follow_loaded_definitions_including_in_exports() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(&mut host, "common/estates/test.txt", "estate_example = { }");
    let def = open(
        &mut host,
        "common/estates_preload/test.txt",
        "estate_example = { modifier_definition = { type = privileges key = test_slots } }",
    );
    let id = open(
        &mut host,
        "common/event_modifiers/test.txt",
        "probe = { test_slots = 1 max_terms = 1 }",
    );
    let usage = open(
        &mut host,
        "events/test.txt",
        "country_event = { id = 123 immediate = {
        export_to_variable = { variable_name = slots value = modifier:test_slots }
        export_to_variable = { variable_name = stale value = modifier:num_of_pronoiars }
    } }",
    );
    let snapshot = host.snapshot();
    let ds = diagnostics(&snapshot, &id);
    assert!(
        !ds.iter().any(|d| d.message.contains("test_slots")),
        "{ds:?}"
    );
    assert!(ds.iter().any(|d| d.message.contains("max_terms")), "{ds:?}");
    assert!(
        definition(&snapshot, &id, 11)
            .iter()
            .any(|location| location.document.as_ref() == Some(&def))
    );
    let ds = diagnostics(&snapshot, &usage);
    assert!(
        ds.iter().any(|d| d.message.contains("num_of_pronoiars")),
        "{ds:?}"
    );
    assert!(
        !ds.iter().any(|d| d.message.contains("test_slots")),
        "{ds:?}"
    );
}

#[test]
fn diplomatic_ai_entries_use_the_arithmetic_reader_and_a_separate_guard() {
    let probe = |commands: &str| {
        check(
            "common/new_diplomatic_actions/exchange.txt",
            &format!(
                "exchange = {{
            ai_will_do = {{ always = yes }} is_visible = {{ always = yes }}
            is_allowed = {{ always = yes }} on_accept = {{ add_prestige = 1 }}
            ai_acceptance = {{ add_entry = {{ name = ai_opinion {commands} }} }}
        }}"
            ),
        )
    };
    let valid = probe(
        "
        limit = { check_variable = { which = seed value = 1 } }
        export_to_variable = { which = seed value = num_of_total_ports who = FROM }
        export_to_variable = { variable_name = ai_value value = -2.125 }
        set_variable = { which = ai_value which = seed }
        modulo_variable = { which = ai_value value = 4 }
        round_variable = { which = ai_value }
        sqrt_variable = { which = ai_value }
        change_variable = { ai_value = 2.5 }
    ",
    );
    assert!(
        !valid.iter().any(|d| d.code.is_unknown_name()
            || d.code.is_value_issue()
            || d.code.is_field_count_issue()),
        "{valid:?}"
    );
    let invalid = probe(
        "
        check_variable = { which = ai_value value = 1 }
        is_variable_equal = { which = ai_value value = 2 }
        set_variable = { which = ai_value value = years_of_income }
        export_to_variable = { which = ai_value value = trigger_value:has_heir }
    ",
    );
    assert_eq!(
        count(&invalid, DiagnosticCode::UnknownKey),
        2,
        "{invalid:?}"
    );
    assert_eq!(
        count(&invalid, DiagnosticCode::InvalidNumber)
            + count(&invalid, DiagnosticCode::InvalidValue),
        2,
        "{invalid:?}"
    );
    let ds = check(
        "common/new_diplomatic_actions/exchange.txt",
        "exchange = { on_accept = { set_variable = { which = cash value = years_of_income } } }",
    );
    assert!(
        ds.iter().any(|d| d.message.contains("years_of_income")),
        "{ds:?}"
    );
}

#[test]
fn conversion_weights_read_the_last_policy_flag_even_after_the_weights() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/common/religious_conversions/example.txt");
    for (version, flag, invalid) in [
        (1, "", Some("is_at_war")),
        (2, "trading_policy = yes", Some("is_city")),
        (
            3,
            "trading_policy = yes trading_policy = no",
            Some("is_at_war"),
        ),
        (
            4,
            "trading_policy = no trading_policy = yes",
            Some("is_city"),
        ),
        (5, "trading_policy = broken", None),
    ] {
        let script = format!(
            "example = {{ base_conversion_speed = 1 map_icon = GFX_example \
            target_province_weights = {{ factor = 1 modifier = {{ factor = 2 is_city = yes \
            ROOT = {{ is_city = yes }} FROM = {{ is_city = yes is_at_war = yes }} }} }} {flag} }}"
        );
        if version == 1 {
            host.open_document(id.clone(), version, script, None)
                .unwrap();
        } else {
            host.apply_document_changes(&id, version, &[engine::TextChange::full(script)])
                .unwrap();
        }
        let ds = diagnostics(&host.snapshot(), &id);
        let errors: Vec<_> = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::InvalidContext)
            .collect();
        assert_eq!(
            errors.len(),
            usize::from(invalid.is_some()),
            "{flag}: {ds:?}"
        );
        if let Some(key) = invalid {
            assert!(errors[0].message.contains(key), "{flag}: {ds:?}");
        }
    }
}
