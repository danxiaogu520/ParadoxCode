use super::*;

#[test]
fn ir_runtime_advisor_ids_and_trade_node_province_values_are_typed() {
    let mut host = host();
    open(
        &mut host,
        "map/positions.txt",
        "1177 = { position = { 0 0 } }",
    );
    let id = open(
        &mut host,
        "events/runtime-ids.txt",
        "country_event = { id = phase5.ids trigger = { advisor_exists = 1097 is_advisor_employed = 562 any_owned_province = { same_trade_node_as = 1177 } } }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|d| d.code.is_value_issue() || d.code == DiagnosticCode::InvalidOperand),
        "{values:?}"
    );
    let id = open(
        &mut host,
        "events/runtime-ids-invalid.txt",
        "country_event = { id = phase5.ids_invalid trigger = { advisor_exists = wrong is_advisor_employed = -1 any_owned_province = { same_trade_node_as = ROOT } } }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert_eq!(
        values
            .iter()
            .filter(|d| matches!(
                d.code,
                DiagnosticCode::InvalidValue | DiagnosticCode::OutOfRange
            ))
            .count(),
        2,
        "{values:?}"
    );
    assert!(
        values
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidOperand && d.message.contains("ROOT")),
        "{values:?}"
    );
}

#[test]
fn ir_trade_node_commands_accept_arbitrary_provinces_and_keep_country_errors() {
    let mut host = host();
    open(
        &mut host,
        "common/country_tags/trade-scope.txt",
        "FRA = \"countries/France.txt\"",
    );
    let triggers = [
        "all_privateering_country",
        "all_trade_node_member_country",
        "any_country_active_in_node",
        "any_privateering_country",
        "strongest_trade_power",
    ]
    .map(|key| format!("{key} = {{ tag = FRA }}"))
    .join(" ");
    let effects = [
        "every_privateering_country",
        "every_trade_node_member_country",
        "random_privateering_country",
        "random_trade_node_member_country",
    ]
    .map(|key| format!("{key} = {{ limit = {{ always = yes }} add_prestige = 1 }}"))
    .join(" ");
    let effects = format!(
        "{effects} random_trade_node_member_province = {{ limit = {{ always = yes }} add_base_tax = 1 }}"
    );
    let source = format!(
        "country_event = {{ id = phase5.province_node trigger = {{ any_owned_province = {{ {triggers} most_province_trade_power = {{ tag = FRA }} }} }} immediate = {{ every_owned_province = {{ {effects} }} }} option = {{ name = phase5.province_node }} }}"
    );
    let valid = open(&mut host, "events/province-node-commands.txt", &source);
    let items = diagnostics(&host.snapshot(), &valid);
    assert!(
        items.iter().all(|d| !(d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_field_count_issue()
            || d.code.is_scope_error())),
        "{items:#?}"
    );

    let source = format!(
        "country_event = {{ id = phase5.country_node trigger = {{ {triggers} }} immediate = {{ {effects} }} option = {{ name = phase5.country_node }} }}"
    );
    let invalid = open(&mut host, "events/country-node-commands.txt", &source);
    let items = diagnostics(&host.snapshot(), &invalid);
    for key in [
        "all_privateering_country",
        "all_trade_node_member_country",
        "any_country_active_in_node",
        "any_privateering_country",
        "strongest_trade_power",
        "every_privateering_country",
        "every_trade_node_member_country",
        "random_privateering_country",
        "random_trade_node_member_country",
        "random_trade_node_member_province",
    ] {
        assert!(
            items
                .iter()
                .any(|d| d.code == DiagnosticCode::InvalidContext && d.message.contains(key)),
            "{key}: {items:#?}"
        );
    }
}

#[test]
fn ir_repeated_government_custom_attributes_accumulate_and_values_stay_checked() {
    let mut host = host();
    let declaration = open(
        &mut host,
        "common/government_reforms/repeated-attributes.txt",
        "phase5_repeated_reform = { custom_attributes = { phase5_attribute_one = yes } custom_attributes = { phase5_attribute_two = no } }",
    );
    let items = diagnostics(&host.snapshot(), &declaration);
    assert_eq!(
        items
            .iter()
            .filter(|d| d.code == DiagnosticCode::MissingRequiredField
                && d.message.contains("custom_attributes"))
            .count(),
        0,
        "{items:#?}"
    );
    let invalid = open(
        &mut host,
        "common/government_reforms/repeated-attributes-invalid.txt",
        "phase5_invalid_reform = { custom_attributes = { phase5_attribute_three = yes } custom_attributes = { phase5_attribute_four = wrong } }",
    );
    let items = diagnostics(&host.snapshot(), &invalid);
    assert!(
        items
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidBoolean && d.message.contains("wrong")),
        "{items:#?}"
    );
    assert!(
        !items
            .iter()
            .any(|d| d.code.is_field_count_issue() && d.message.contains("custom_attributes")),
        "{items:#?}"
    );
}

#[test]
fn ir_government_reforms_have_optional_properties_and_define_custom_attributes() {
    let mut host = host();
    let declaration = open(
        &mut host,
        "common/government_reforms/attributes.txt",
        "plain_reform = { custom_attributes = { phase5_new_attribute = yes gives_war_against_the_world_tooltip_dummy = no } } another_reform = { allow_banners = yes min_autonomy = 10 }",
    );
    let items = diagnostics(&host.snapshot(), &declaration);
    assert!(
        items.iter().all(|item| !(item.code.is_unknown_name()
            || matches!(
                item.code,
                DiagnosticCode::InvalidCombination
                    | DiagnosticCode::UnresolvedReference
                    | DiagnosticCode::InvalidNumber
                    | DiagnosticCode::InvalidBoolean
            ))),
        "{items:#?}"
    );
    let usage = open(
        &mut host,
        "events/attributes.txt",
        "country_event = { id = phase5.attributes trigger = { has_government_attribute = phase5_new_attribute has_government_attribute = gives_war_against_the_world_tooltip_dummy has_government_attribute = raze_province has_government_attribute = cannot_form_alliances has_government_attribute = heir has_government_attribute = queen has_government_attribute = states_general_mechanic } }",
    );
    let items = diagnostics(&host.snapshot(), &usage);
    assert!(
        items
            .iter()
            .all(|item| item.code != DiagnosticCode::UnresolvedReference),
        "{items:#?}"
    );
    let unknown = open(
        &mut host,
        "events/attributes-unknown.txt",
        "country_event = { id = phase5.attributes_unknown trigger = { has_government_attribute = phase5_undefined_attribute } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &unknown)
            .iter()
            .any(|item| item.code == DiagnosticCode::UnresolvedReference
                && item.message.contains("phase5_undefined_attribute"))
    );
    let bad = open(
        &mut host,
        "common/government_reforms/attributes-invalid.txt",
        "bad_reform = { min_autonomy = wrong custom_attributes = { phase5_bad_attribute = wrong } }",
    );
    let items = diagnostics(&host.snapshot(), &bad);
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(
                item.code,
                DiagnosticCode::InvalidNumber | DiagnosticCode::InvalidBoolean
            ))
            .count(),
        2,
        "{items:#?}"
    );
}

#[test]
fn hidden_events_do_not_require_options_but_visible_events_do() {
    for kind in ["country_event", "province_event"] {
        for (body, required) in [
            ("hidden = yes immediate = { }", false),
            ("hidden = yes trigger = { always = no }", false),
            ("hidden = yes hidden = no", true),
            ("hidden = no hidden = yes", false),
            ("hidden = yes hidden = no option = { name = action }", false),
            ("hidden = no hidden = $VISIBILITY$", false),
            ("hidden = no", true),
            ("", true),
            ("trigger = { always = no }", true),
            ("immediate = { hidden_effect = { log = hidden } }", true),
        ] {
            let mut host = host();
            let source = format!("{kind} = {{ id = hidden_probe.1 {body} }}");
            let id = open(&mut host, "events/hidden_probe.txt", &source);
            let results = diagnostics(&host.snapshot(), &id);
            assert!(
                !results
                    .iter()
                    .any(|d| d.code == DiagnosticCode::InvalidCombination
                        && d.message.contains("at most")),
                "{source}: {results:?}"
            );
            assert_eq!(
                results
                    .iter()
                    .any(|d| d.code == DiagnosticCode::InvalidCombination
                        && d.message.contains("option")),
                required,
                "{source}: {results:?}"
            );
        }
    }
    let mut host = host();
    let id = open(
        &mut host,
        "events/hidden_invalid.txt",
        "country_event = { hidden = yes immediate = { add_prestige = wrong } }",
    );
    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results
            .iter()
            .any(|d| d.code == DiagnosticCode::MissingRequiredField && d.message.contains("id"))
    );
    assert!(
        results
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue)
    );
}
