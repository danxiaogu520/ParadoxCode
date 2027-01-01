use super::*;

#[test]
fn possible_vassal_compares_a_literal_tag_without_resolving_a_scope() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let tags = DocumentId::new("file:///tmp/common/country_tags/probe.txt");
    host.open_document(
        tags.clone(),
        1,
        r#"ABC = "countries/Test.txt""#.into(),
        None,
    )
    .unwrap();
    let id = DocumentId::new("file:///tmp/events/probe.txt");
    let text = "country_event = { id = 1 hidden = yes is_triggered_only = yes trigger = {
        is_possible_vassal = ABC is_possible_vassal = ROOT is_possible_vassal = THIS
        war_with = ROOT alliance_with = THIS
    } }";
    host.open_document(id.clone(), 1, text.into(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    let invalid = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::UnresolvedReference)
        .map(|d| &text[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(invalid, ["ROOT", "THIS"], "{ds:?}");
    let defs = definition(&snap, &id, text.find("ABC").unwrap() as u32);
    assert!(
        defs.iter().any(|d| d.document.as_ref() == Some(&tags)),
        "{defs:?}"
    );
}

#[test]
fn native_trigger_blocks_use_named_arguments_and_iterators_push_their_targets() {
    let ds = event(
        "country",
        "
        has_rival = no
        rival = { who = ROOT value = -2 }
        has_opinion_diff = { first = ROOT second = THIS value = -1 }
        reverse_has_opinion_diff = { first = THIS second = ROOT value = 2 }
        any_owned_or_subject_province = { development = 1 owned_by = PREV }
        all_controlled_province = { development = 1 }
        any_state = { development = 1 }
        any_army = { is_admiral = no }
        hre_majority = { prestige = 1 }
        normal_regiment_percentage = 0.25 mercenary_percentage = 1
        streltys_percentage = 0.3
    ",
        "
        change_consort_mil = 1
        every_owned_or_non_tributary_subject_province = {
            limit = { development = 1 } add_base_tax = 1 PREV = { add_prestige = 1 }
        }
        random_owned_or_subject_province = { limit = { owned_by = PREV } add_revolt_risk = 0.1 }
        rival_countries = { add_prestige = 1 }
    ",
    );
    assert!(ds.is_empty(), "{ds:?}");

    let ds = event(
        "province",
        "has_owner_secondary_religion_group = no num_of_trade_companies_in_region = 1",
        "set_center_of_trade_level = 2 set_random_development = 3
        every_neighbor_sea_zone = { limit = { development = 0 } add_base_tax = 1 }
        random_in_area = { add_base_tax = 1 }
        random_in_region = { add_base_tax = 2 }
        direction_pointer = { enable = no } province_highlight = { enable = no }",
    );
    assert!(ds.is_empty(), "{ds:?}");

    let ds = event(
        "country",
        "has_opinion_diff = 1 threat = { who = ROOT }
        janissary_percentage = 1.1 has_rival = FRA
        any_state = { prestige = 1 }
        has_hostile_troops = yes",
        "change_consort_adm = 1.5 random_in_region = { add_base_tax = 1 }",
    );
    assert!(
        count(&ds, DiagnosticCode::MissingRequiredField) >= 1,
        "{ds:?}"
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidShape), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidBoolean), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidNumber), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::OutOfRange), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 3, "{ds:?}");
}

#[test]
fn modifier_hover_and_navigation_use_registered_spelling_and_replace_pass() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let loc = DocumentId::new("file:///tmp/localisation/replace/a_l_english.yml");
    let text =
        "l_english:\n BUILD_COST:0 \"Building costs\"\n PROVINCE_TRADE_VALUE:0 \"Trade value\"\n";
    host.open_document(loc.clone(), 1, text.to_owned(), None)
        .unwrap();
    let other = DocumentId::new("file:///tmp/localisation/z_l_english.yml");
    host.open_document(other, 1, "l_english:\n BUILD_COST:0 \"A normal entry\"\n MODIFIER_BUILD_COST:0 \"Wrong label\"\n build_cost:0 \"Wrong case\"\n".to_owned(), None).unwrap();
    let source = "test = { build_cost = 0.1 province_trade_power_value = 1 }";
    let id = DocumentId::new("file:///tmp/common/event_modifiers/test.txt");
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    for (key, expected) in [
        ("build_cost", "Building costs"),
        ("province_trade_power_value", "Trade value"),
    ] {
        let cursor = source.find(key).unwrap() as u32 + 1;
        let model = hover(&snap, &id, cursor).unwrap();
        assert!(model.contents.contains(expected), "{}", model.contents);
        assert!(!model.contents.contains("Wrong") && !model.contents.contains("A normal entry"));
        let target = definition(&snap, &id, cursor);
        assert_eq!(target.len(), 1);
        assert_eq!(target[0].document.as_ref(), Some(&loc));
    }
}

#[test]
fn flag_suffixes_use_their_own_scope_readers_and_unknown_suffixes_stay_literal() {
    let ds = event(
        "country",
        "has_country_flag = ok@ROOT has_country_flag = ok@PREV_PREV
         has_country_flag = bad@BROKEN had_country_flag = { flag = bad@random days = 1 }",
        "set_country_flag = ok@ROOT set_country_flag = ok@event_target:saved
         set_country_flag = ok@random set_country_flag = ok@overlord
         set_country_flag = ok@capital_scope set_country_flag = bad@F00
         set_country_flag = bad@BROKEN clr_country_flag = bad@ROOT@FROM
         set_country_flag = bad@PREV_PREV",
    );
    let flags = ds
        .iter()
        .filter(|d| d.message.contains("literal name"))
        .collect::<Vec<_>>();
    assert_eq!(flags.len(), 6, "{ds:?}");
    for d in flags {
        assert!(d.message.contains("bad@"), "{d:?}");
        assert_eq!(d.severity, crate::Severity::Warning);
    }
}

#[test]
fn development_actions_start_with_the_developed_province_in_each_register() {
    for kind in ["adm", "dip", "mil"] {
        let script = format!(
            "on_{kind}_development = {{
                FROM = {{ add_base_tax = 1 add_prestige = 1 }}
                PREV = {{ add_base_tax = 1 add_prestige = 1 }}
                owner = {{
                    PREV = {{ add_base_tax = 1 }}
                    FROM = {{ add_base_tax = 1 }}
                    ROOT = {{ add_base_tax = 1 }}
                    add_prestige = 1
                }}
            }}"
        );
        let ds = check("common/on_actions/test.txt", &script);
        let wrong: Vec<_> = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::InvalidContext)
            .map(|d| d.range.start() as usize)
            .collect();
        let expected: Vec<_> = script
            .match_indices("add_prestige")
            .take(2)
            .map(|(p, _)| p)
            .collect();
        assert_eq!(wrong, expected, "{kind}: {ds:?}");
    }
}

#[test]
fn filtered_target_overwrite_warns_only_on_an_incompatible_fallback_path() {
    let save = "save_event_target_as = choice";
    let filter =
        "every_owned_province = { limit = { is_city = yes } save_event_target_as = choice }";
    let read = "event_target:choice = { add_base_tax = 1 }";
    let text = format!("{save} {filter} {read}");
    let ds = event("country", "", &text);
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
    let conditional = ds
        .iter()
        .find(|d| d.code == DiagnosticCode::ConditionalScope)
        .unwrap_or_else(|| panic!("{ds:?}"));
    assert_eq!(conditional.severity, crate::Severity::Information);
    assert_eq!(
        conditional.certainty,
        crate::DiagnosticCertainty::Contextual
    );
    for word in [
        "every_owned_province",
        "event_target:choice",
        "country",
        "add_base_tax",
    ] {
        assert!(conditional.message.contains(word), "{conditional:?}");
    }
    for s in [
        format!("tooltip = {{ {text} }}"),
        format!("if = {{ limit = {{ always = no }} {text} }}"),
        format!("if = {{ limit = {{ prestige = 1 }} {save} }} {filter} {read}"),
        format!("{filter} {read}"),
        format!("{save} {filter} {save} {read}"),
        text.replacen("choice", "other", 1),
        text.replace("is_city = yes", "always = yes"),
        text.replace("add_base_tax = 1", "ROOT = { add_prestige = 1 }"),
        text.replace("add_base_tax = 1", "add_prestige = 1"),
        text.replace("save_event_target_as", "save_global_event_target_as"),
    ] {
        let ds = event("country", "", &s);
        assert_eq!(
            count(&ds, DiagnosticCode::ConditionalScope),
            0,
            "{s}: {ds:?}"
        );
    }
}

#[test]
fn filtered_target_warning_in_a_template_stays_at_the_executed_call() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let defs = open(
        &mut host,
        "common/scripted_effects/filtered.txt",
        "pc_find = {
            save_event_target_as = $target$
            every_country = { limit = { prestige = 1 } save_event_target_as = $target$ }
            event_target:$target$ = { set_country_flag = chosen }
        }
        pc_wrapper = { capital_scope = { pc_find = { target = nested } } }",
    );
    let text = "province_event = { id = 1 hidden = yes immediate = {
        tooltip = { pc_find = { target = guess } }
        if = { limit = { always = no }
            pc_find = { target = disabled1 }
            pc_find = { target = disabled2 }
        }
        hidden_effect = { pc_find = { target = guess } }
    } }";
    let file = open(&mut host, "events/filtered.txt", text);
    let ds = diagnostics(&host.snapshot(), &file);
    assert_eq!(count(&ds, DiagnosticCode::ConditionalScope), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
    let d = ds
        .iter()
        .find(|d| d.code == DiagnosticCode::ConditionalScope)
        .unwrap();
    assert_eq!(
        d.range.start() as usize,
        text.rfind("guess").unwrap(),
        "{ds:?}"
    );
    let nested = open(
        &mut host,
        "events/caller.txt",
        "country_event = { id = 2 hidden = yes immediate = { pc_wrapper = yes } }",
    );
    for (file, expected) in [(&defs, 0), (&nested, 1)] {
        let ds = diagnostics(&host.snapshot(), file);
        assert_eq!(
            count(&ds, DiagnosticCode::ConditionalScope),
            expected,
            "{ds:?}"
        );
    }
}

#[test]
fn guarded_targets_follow_the_matching_invocation_only() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/use_target.txt",
        "pc_use_saved = { event_target:old = { add_base_tax = 1 add_prestige = 1 } }",
    );
    let text = "country_event = { id = 33 hidden = yes immediate = {
        hidden_effect = {
            if = { limit = { NOT = { is_subject = yes } }
                ROOT = { save_event_target_as = old } set_country_flag = marker }
        }
        add_prestige = 1
        if = { limit = { NOT = { is_subject = yes } } pc_use_saved = yes }
        if = { limit = { has_country_flag = marker } pc_use_saved = yes }
        if = { limit = { has_saved_event_target = old } pc_use_saved = yes }
        if = { limit = { NOT = { has_saved_event_target = old } } pc_use_saved = yes }
        pc_use_saved = yes
    } }";
    let id = open(&mut host, "events/guarded.txt", text);
    let errors = |host: &engine::AnalysisHost| {
        diagnostics(&host.snapshot(), &id)
            .into_iter()
            .filter(|d| d.code == DiagnosticCode::InvalidContext)
            .map(|d| (d.range.start() as usize, d.message))
            .collect::<Vec<_>>()
    };
    let ds = errors(&host);
    let calls = text
        .match_indices("pc_use_saved")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    assert_eq!(
        ds.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
        [calls[0], calls[2]],
        "{ds:?}"
    );
    assert!(ds.iter().all(|(_, m)| m.contains("add_base_tax")), "{ds:?}");
    let other = open(
        &mut host,
        "events/other_writer.txt",
        "province_event = { id = 34 immediate = { save_event_target_as = old } }",
    );
    assert!(errors(&host).is_empty());
    host.close_document(&other).unwrap();
    assert_eq!(errors(&host), ds);
}

#[test]
fn positive_target_test_refines_a_local_branch_without_assuming_existence() {
    for (writer, test, n) in [
        ("save_event_target_as = x", "has_saved_event_target = x", 1),
        (
            "save_event_target_as = x",
            "OR = { has_saved_event_target = x always = yes }",
            0,
        ),
        (
            "save_event_target_as = x",
            "NOT = { has_saved_event_target = x }",
            0,
        ),
        ("save_event_target_as = x", "has_saved_event_target = y", 0),
        (
            "save_event_target_as = x save_global_event_target_as = x",
            "has_saved_event_target = x",
            0,
        ),
        (
            "tooltip = { save_event_target_as = x }",
            "has_saved_event_target = x",
            0,
        ),
        (
            "capital_scope = { save_event_target_as = x } save_event_target_as = x",
            "has_saved_event_target = x",
            0,
        ),
    ] {
        let script = format!(
            "if = {{ limit = {{ prestige = 1 }} {writer} }}
             if = {{ limit = {{ {test} }} event_target:x = {{ add_base_tax = 1 add_prestige = 1 }} }}"
        );
        let ds = event("country", "", &script);
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidContext),
            n,
            "{script}: {ds:?}"
        );
    }
    let absent = "limit = { NOT = { has_saved_event_target = x } }";
    let ds = event(
        "country",
        "",
        &format!(
            "if = {{ {absent} save_event_target_as = x }}
         if = {{ {absent} event_target:x = {{ add_base_tax = 1 }} }}"
        ),
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
}

#[test]
fn scope_block_keys_use_the_native_single_link_dispatch() {
    let ds = event(
        "province",
        "strongest_trade_power = { prestige = 1 } papal_controller = { prestige = 1 }
         celestial_emperor = { prestige = 1 } development = CAPITAL",
        "strongest_trade_power = { add_prestige = 1 } papal_controller = { add_prestige = 1 }
         celestial_emperor = { add_prestige = 1 } owner = { capital_scope = { add_base_tax = 1 } }
         event_target:saved = { add_prestige = 1 }",
    );
    assert!(
        !ds.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_scope_error()),
        "{ds:?}"
    );
    for key in [
        "capital",
        "PREV_PREV",
        "FROMFROM",
        "capital_scope.owner",
        "global_event_target:saved",
    ] {
        let ds = event("country", "", &format!("{key} = {{ add_prestige = 1 }}"));
        assert!(
            ds.iter()
                .any(|d| d.code == DiagnosticCode::UnknownKey && d.message.contains(key)),
            "{key} {ds:?}"
        );
    }
}

#[test]
fn scope_and_tag_union_reports_only_the_scope_problem_for_unavailable_registers() {
    let ds = event("province", "owned_by = PREV_PREV_PREV", "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidOperand), 1, "{ds:?}");
    assert!(!ds.iter().any(|d| d.code.is_value_issue()), "{ds:?}");
}

#[test]
fn scope_only_operands_do_not_invent_a_tag_or_id_reader() {
    let ds = event(
        "country",
        "",
        "
        add_prestige = FRA add_legitimacy = FRA
        adopt_reform_progress = FRA
        capital_scope = { spawn_center_of_revolution = 123 }
    ",
    );
    assert_eq!(
        count(&ds, DiagnosticCode::InvalidValue) + count(&ds, DiagnosticCode::InvalidContext),
        4,
        "{ds:?}"
    );
}

#[test]
fn ownership_tests_do_not_resolve_the_scope_bits_read_by_other_integer_triggers() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.open_document(
        DocumentId::new("file:///tmp/map/positions.txt"),
        1,
        "100 = { position = { 0 0 } }".into(),
        None,
    )
    .unwrap();
    let id = DocumentId::new("file:///tmp/events/ownership.txt");
    let source = "province_event = { id = 531 hidden = yes is_triggered_only = yes
        trigger = { province_id = ROOT owner = {
            owns = 100 owns_or_subject_of = 100 owns_or_vassal_of = 100 owns_or_non_sovereign_subject_of = 100
            owns = ROOT owns_or_subject_of = PREV owns_or_vassal_of = CAPITAL owns_or_non_sovereign_subject_of = capital_scope
        } }
    }";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    let values = ds
        .iter()
        .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        ["ROOT", "PREV", "CAPITAL", "capital_scope"],
        "{ds:?}"
    );
}

#[test]
fn conditional_reforms_share_registered_attributes_and_check_their_own_allow_scope() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/common/government_reforms/registered.txt");
    let source = r#"
        trading_reform = { }
        base = {
            basic_reform = no legacy_government = yes
            cossacks_mechanic = yes cossacks_mechanic = no
            allow = { always = yes }
            trigger = { prestige = 1 } trigger = { stability = 0 }
            effect = { set_global_flag = test_flag } effect = { set_global_flag = another_flag }
            trade_city_reform = trading_reform
            start_territory_to_estates = 0.125
            factions = { } states_general_mechanic = { }
            conditional = {
                allow = { AND = { always = yes has_global_flag = test_flag } }
                allow = { NOT = { has_global_flag = another_flag } }
                cossacks_mechanic = no is_eligible_for_hre_emperor = yes
                fixed_rank = 2 can_customise_heir = yes
                trade_city_reform = ""
                custom_attributes = { attr_one = yes }
                custom_attributes = { attr_two = no }
            }
        }
    "#;
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let event = DocumentId::new("file:///tmp/events/registered.txt");
    let checks = "country_event = { id = 1 trigger = {
        has_government_attribute = attr_one has_government_attribute = attr_two
    } }";
    host.open_document(event.clone(), 1, checks.into(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert!(
        !ds.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_field_count_issue()
            || d.code.is_scope_error()),
        "{ds:?}"
    );
    for attr in ["attr_one", "attr_two"] {
        let targets = definition(&snap, &event, checks.find(attr).unwrap() as u32);
        assert!(
            targets.iter().any(|d| d.document.as_ref() == Some(&id)),
            "{targets:?}"
        );
    }
    let targets = definition(&snap, &id, source.rfind("trading_reform").unwrap() as u32);
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(
        targets[0].range.start(),
        source.find("trading_reform").unwrap() as u32
    );

    let invalid = "base = {
        basic_reform = maybe legacy_government = legacy_marker
        trade_city_reform = missing_reform start_territory_to_estates = 0.1259
        conditional = {
            allow = { prestige = 1 development = 1 }
            cossacks_mechanic = 2 fixed_rank = 0.5
            is_eligible_for_hre_emperor = invalid
        }
    }";
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(invalid)])
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    let locations = |domain: &str| {
        ds.iter()
            .filter(|d| d.code.matches(domain))
            .map(|d| &invalid[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>()
    };
    assert_eq!(
        locations("value.*"),
        [
            "maybe",
            "legacy_marker",
            "missing_reform",
            "0.1259",
            "2",
            "0.5",
            "invalid"
        ],
        "{ds:?}"
    );
    assert_eq!(
        locations("scope.invalid-context"),
        ["prestige", "development"],
        "{ds:?}"
    );
}

#[test]
fn export_sources_take_single_scope_links_or_literal_decimals() {
    let ds = event(
        "country",
        "",
        "
        export_to_variable = { which = one value = -0.01 who = capital_scope }
        export_to_variable = { variable_name = two value = adm_tech who = THIS with = F00 }
        export_to_variable = { which = three value = 0.1234 }
        export_to_variable = { which = four value = ADM who = PREV_PREV }
        export_to_variable = { which = five value = ADM with = CAPITAL }
    ",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidOperand), 2, "{ds:?}");
    let warnings: Vec<_> = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::ReaderWarning)
        .collect();
    assert_eq!(warnings.len(), 1, "{ds:?}");
    assert!(warnings[0].message.contains("loses precision"));
}

#[test]
fn registered_modifier_queries_select_a_set_and_preserve_key_spelling() {
    let ds = event(
        "country",
        "
        has_global_modifier_value = { which = local_unrest value = -1 }
        capital_scope = {
            has_local_modifier_value = { which = land_forcelimit value = 1 }
            has_local_modifier_value = { which = LAND_FORCELIMIT value = 1 }
        }
        has_local_modifier_value = { which = land_forcelimit value = 1 }
        has_global_modifier_value = { which = local_unrest value = 0 extra_shortcut = no }
    ",
        "
        export_to_variable = { which = score value = modifier:LAND_FORCELIMIT }
        export_to_variable = { which = score value = modifier:land_forcelimit }
    ",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 2, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidEnum), 1, "{ds:?}");
}

#[test]
fn regiment_requests_compare_category_names_in_country_scope() {
    for key in [
        "cossacks",
        "mercenary",
        "streltsy",
        "geobukseon",
        "revolutionary_guard",
        "\"\"",
    ] {
        let ds = event("country", &format!("needs_regiment_type = {key}"), "");
        assert_eq!(count(&ds, DiagnosticCode::InvalidEnum), 0, "{key}: {ds:?}");
    }
    for key in ["Cossacks", "infantry", "cossack"] {
        let ds = event("country", &format!("needs_regiment_type = {key}"), "");
        assert_eq!(count(&ds, DiagnosticCode::InvalidEnum), 1, "{key}: {ds:?}");
    }
    let ds = event("province", "needs_regiment_type = cossacks", "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 1, "{ds:?}");
}

#[test]
fn trade_node_trigger_blocks_use_the_location_and_keep_the_parent_scope() {
    for (outer, trigger, effect) in [
        (
            "province",
            "trade_node = { base_tax = 1 same_trade_node_as = PREV owner = { prestige = 1 } } any_trade_node = { base_tax = 1 } all_trade_node = { base_tax = 1 }",
            "random_trade_node = { limit = { same_trade_node_as = PREV } add_base_tax = 1 }",
        ),
        (
            "country",
            "home_trade_node = { base_tax = 1 PREV = { prestige = 1 } owner = { prestige = 1 } } any_active_trade_node = { base_tax = 1 } trading_policy_in_node = { node = CAPITAL policy = any }",
            "home_trade_node_effect_scope = { add_base_tax = 1 PREV = { add_prestige = 1 } }",
        ),
    ] {
        let ds = event(outer, trigger, effect);
        assert!(
            ds.iter().all(|d| !(d.code.is_unknown_name()
                || d.code.is_field_count_issue()
                || d.code.is_scope_error()
                || d.code == DiagnosticCode::InvalidShape)),
            "{outer} {ds:?}"
        );
    }
    for (outer, trigger, effect, n) in [
        (
            "country",
            "trade_node = { always = yes } home_trade_node = { prestige = 1 }",
            "home_trade_node_effect_scope = { add_prestige = 1 }",
            3,
        ),
        (
            "province",
            "home_trade_node = { always = yes } any_active_trade_node = { always = yes }",
            "random_active_trade_node = { add_base_tax = 1 }",
            3,
        ),
    ] {
        let ds = event(outer, trigger, effect);
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidContext),
            n,
            "{outer} {ds:?}"
        );
    }
    for (outer, key) in [("province", "trade_node"), ("country", "home_trade_node")] {
        for value in ["ROOT", "123", "named_node"] {
            let ds = event(outer, &format!("{key} = {value}"), "");
            assert_eq!(
                count(&ds, DiagnosticCode::InvalidShape),
                1,
                "{key} {value} {ds:?}"
            );
        }
    }
}

#[test]
fn policy_node_accepts_member_ids_but_id_one_uses_the_scope_reader() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let map = DocumentId::new("file:///tmp/map/positions.txt");
    host.open_document(map.clone(), 1, "1 = { } 2 = { }".to_owned(), None)
        .unwrap();
    let id = DocumentId::new("file:///tmp/events/policy.txt");
    let script = "country_event = { id = 738 trigger = { \
        trading_policy_in_node = { node = 1 policy = any } \
        trading_policy_in_node = { node = 2 policy = any } \
        any_owned_province = { same_trade_node_as = 1 } } }";
    host.open_document(id.clone(), 1, script.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(count(&ds, DiagnosticCode::ReaderWarning), 1, "{ds:?}");
    assert!(
        ds.iter().any(|d| d.message.contains("literal IDs below 2")),
        "{ds:?}"
    );
    let pos = script.find("2 policy").unwrap() as u32;
    assert_eq!(definition(&snap, &id, pos)[0].document.as_ref(), Some(&map));
}

#[test]
fn rule_hovers_explain_scope_selection_and_effects_in_context() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let cases = [
        (
            "events/selection.txt",
            "country_event = { id = 901 trigger = {
            any_state = { always = yes }
            any_controlled_province = { always = yes }
            any_owned_or_subject_province = { always = yes }
            has_rival = yes is_rival = FRA rival = { who = FRA value = 50 }
            vassalize = { who = FRA value = 50 }
            hre_majority = { always = yes }
        } immediate = {
            any_coalition_member = { add_prestige = 1 }
            random_owned_or_non_tributary_subject_province = { add_base_tax = 1 }
        } }",
            &[
                ("any_state", "one owned province per state"),
                ("any_controlled_province", "territory it occupies"),
                ("any_owned_or_subject_province", "Includes tributaries"),
                ("has_rival", "any rivals"),
                ("is_rival", "actual rival"),
                ("rival", "AI score"),
                ("vassalize", "AI score"),
                ("hre_majority", "excluding the emperor"),
                ("any_coalition_member", "outer country is the target"),
                (
                    "random_owned_or_non_tributary_subject_province",
                    "Excludes tributaries",
                ),
            ][..],
        ),
        (
            "events/province.txt",
            "province_event = { id = 902
            trigger = { has_hostile_troops = yes }
            immediate = { set_random_development = 3 }
        }",
            &[
                ("has_hostile_troops", "ROOT alone"),
                ("set_random_development", "from 8 to 3"),
            ][..],
        ),
        (
            "common/estate_privileges/hover.txt",
            "example = {
            benefits = { global_tax_modifier = 0.1 }
            modifier = { discipline = 0.01 }
        }",
            &[
                ("benefits", "one set of benefits"),
                ("modifier", "same set of privilege modifiers"),
            ][..],
        ),
    ];
    for (path, text, checks) in cases {
        let id = DocumentId::new(format!("file:///tmp/{path}"));
        host.open_document(id.clone(), 1, text.to_owned(), None)
            .unwrap();
        let snap = host.snapshot();
        for &(key, expected) in checks {
            let pos = text.find(&format!(" {key} =")).unwrap() as u32 + 2;
            let model = hover(&snap, &id, pos).unwrap_or_else(|| panic!("missing hover for {key}"));
            assert!(
                model.contents.contains(expected),
                "{key}: {}",
                model.contents
            );
        }
    }
}

#[test]
fn scripted_attribute_checks_keep_their_severity_inside_a_parameterized_scope() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let triggers = DocumentId::new("file:///tmp/common/scripted_triggers/dynamic_scope.txt");
    let body = "scoped_check = { $who$ = { has_government_attribute = missing_attribute } }";
    host.open_document(triggers.clone(), 1, body.into(), None)
        .unwrap();
    let event = DocumentId::new("file:///tmp/events/dynamic_scope.txt");
    let source =
        "country_event = { id = 750 hidden = yes trigger = { scoped_check = { who = ROOT } } }";
    host.open_document(event.clone(), 1, source.into(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &triggers);
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 0, "{ds:?}");
    let ds = diagnostics(&snap, &event);
    let values = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::UnresolvedReference)
        .collect::<Vec<_>>();
    assert_eq!(values.len(), 1, "{ds:?}");
    assert_eq!(values[0].severity, crate::Severity::Warning, "{ds:?}");
    assert_eq!(values[0].range.start(), source.find("ROOT").unwrap() as u32);
    assert!(values[0].message.contains("missing_attribute"), "{ds:?}");

    let reform = DocumentId::new("file:///tmp/common/government_reforms/dynamic_scope.txt");
    host.open_document(
        reform,
        1,
        "sample = { custom_attributes = { missing_attribute = yes } }".into(),
        None,
    )
    .unwrap();
    let snap = host.snapshot();
    let result = definition(
        &snap,
        &triggers,
        body.find("missing_attribute").unwrap() as u32,
    );
    assert_eq!(result.len(), 1, "{result:?}");
    let ds = diagnostics(&snap, &event);
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 0, "{ds:?}");

    // A strict field under the same link must still fail at the call.
    let tags = DocumentId::new("file:///tmp/common/country_tags/dynamic_scope.txt");
    host.open_document(tags, 1, r#"ABC = "countries/Test.txt""#.into(), None)
        .unwrap();
    host.apply_document_changes(
        &triggers,
        2,
        &[engine::TextChange::full(body.replace(
            "has_government_attribute = missing_attribute",
            "is_possible_vassal = XYZ",
        ))],
    )
    .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &event);
    let errors = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::UnresolvedReference)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1, "{ds:?}");
    assert_eq!(errors[0].severity, crate::Severity::Error);
    assert!(errors[0].message.contains("XYZ"), "{ds:?}");
}
