use super::support::*;
use crate::Diagnostic;

fn open(host: &mut AnalysisHost, path: &str, script: &str) -> DocumentId {
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(id.clone(), 1, script.to_owned(), None)
        .expect("open EU4 fixture");
    id
}

fn check(path: &str, script: &str) -> Vec<Diagnostic> {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = open(&mut host, path, script);
    diagnostics(&host.snapshot(), &id)
}

fn event(scope: &str, trigger: &str, effect: &str) -> Vec<Diagnostic> {
    check(
        "events/test.txt",
        &format!(
            "{scope}_event = {{ id = 735 hidden = yes is_triggered_only = yes \
             trigger = {{ {trigger} }} immediate = {{ {effect} }} }}"
        ),
    )
}

#[test]
fn not_short_circuits_on_any_true_child_in_both_kinds_of_if() {
    for (expr, expected) in [
        ("always = yes always = no", Some(false)),
        ("always = no always = yes", Some(false)),
        ("always = yes always = yes", Some(false)),
        ("always = no always = no", Some(true)),
        ("always = no prestige = 1", None),
        ("always = yes prestige = 1", Some(false)),
        ("OR = { always = no always = yes }", Some(false)),
        ("AND = { always = no always = yes }", Some(true)),
        ("always = yes", Some(false)),
        ("always = no", Some(true)),
        ("", Some(true)),
    ] {
        let guard = format!("limit = {{ NOT = {{ {expr} }} }}");
        let ds = event(
            "country",
            &format!("if = {{ {guard} prestige = 1 }}"),
            &format!("if = {{ {guard} add_prestige = 1 }}"),
        );
        let verdicts: Vec<_> = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::ConstantCondition && d.message.contains("limit"))
            .map(|d| d.message.contains("always true"))
            .collect();
        assert_eq!(
            verdicts,
            expected.into_iter().cycle().take(2).collect::<Vec<_>>(),
            "{expr}: {ds:?}"
        );
        if expr.is_empty() {
            assert!(!ds.iter().any(|d| d.message.contains("multiple conditions")));
        }
    }
}

fn count(ds: &[Diagnostic], code: DiagnosticCode) -> usize {
    ds.iter().filter(|d| d.code == code).count()
}

#[test]
fn guards_check_the_object_the_engine_actually_reads() {
    for (valid, invalid, triggers, effects, expected) in [
        (
            "province",
            "country",
            "any_local_enemy = { always = yes } all_local_enemy = { always = no }
          is_reformation_center = yes current_institution_growth = 1
          has_unembraced_institution = no",
            "",
            5,
        ),
        (
            "country",
            "province",
            "any_owned_province = { always = yes } any_great_power = { always = yes }
          reform_desire = 0.2 is_imperial_ban_allowed = yes
          has_switched_nation = no tribal_development = 1",
            "kill_leader = general kill_leader = { type = admiral }",
            8,
        ),
    ] {
        let ds = event(valid, triggers, effects);
        assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::InvalidBoolean), 0, "{ds:?}");
        let ds = event(invalid, triggers, effects);
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidContext),
            expected,
            "{ds:?}"
        );
    }
    let ds = event("province", "has_unembraced_institution = feudalism", "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidBoolean), 1, "{ds:?}");
    for op in ["any_local_enemy", "all_local_enemy"] {
        let ds = event(
            "province",
            &format!("{op} = {{ prestige = 1 development = 1 PREV = {{ development = 1 }} }}"),
            "",
        );
        assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 2, "{ds:?}");
    }
}

#[test]
fn imperial_influence_changes_global_authority_in_whole_points() {
    for scope in ["province", "country"] {
        let ds = event(
            scope,
            "",
            "add_imperial_influence = -1 add_imperial_influence = 0.5",
        );
        assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::InvalidNumber), 1, "{ds:?}");
    }
}

#[test]
fn leader_death_reason_resolves_and_completes_only_the_suffix() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let loc = DocumentId::new("file:///tmp/localisation/reasons_l_english.yml");
    let labels = "l_english:\n leader_death_reason_at_sea:0 \"Lost at sea\"\n at_home:0 \"Home\"\n";
    host.open_document(loc.clone(), 1, labels.into(), None)
        .unwrap();
    let id = DocumentId::new("file:///tmp/events/reason.txt");
    let source = "country_event = { id = 7 hidden = yes immediate = {
        kill_leader = { type = admiral desc = at_sea }
        kill_leader = { desc = at_home }
        kill_leader = { type = random type = general }
    } }";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].severity, crate::Severity::Warning);
    assert_eq!(
        &source[ds[0].range.start() as usize..ds[0].range.end() as usize],
        "at_home"
    );
    let cursor = source.find("at_sea").unwrap() as u32 + 2;
    let defs = definition(&snap, &id, cursor);
    assert!(
        defs.iter().any(|d| d.document.as_ref() == Some(&loc)
            && d.range.start() == labels.find("leader_death_reason_at_sea").unwrap() as u32),
        "{defs:?}"
    );
    let suggestions = complete(&snap, &id, cursor);
    let names = suggestions
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"at_sea"), "{names:?}");
    assert!(!names.contains(&"at_home"));
    assert!(!names.contains(&"leader_death_reason_at_sea"));
}

#[test]
fn trigger_operands_resolve_owners_and_capitals_only_where_supported() {
    let ds = event(
        "province",
        "
        owned_by = ROOT owned_by = THIS
        any_neighbor_province = { owned_by = PREV }
        is_core = ROOT is_claim = ROOT
        owner = {
            overlord_of = ROOT is_subject_of = ROOT tag = ROOT
            trust = { who = PREV value = 1 }
            war_with = ROOT num_of_banners = ROOT
        }
        development = CAPITAL area = CAPITAL continent = CAPITAL
        base_tax = CAPITAL
        owner = { capital_scope = { development = PREV_PREV } }
    ",
        "",
    );
    assert!(
        !ds.iter().any(|d| d.code.is_unknown_name()
            || d.code.is_scope_error()
            || d.code == DiagnosticCode::UnresolvedReference),
        "{ds:?}"
    );

    let ds = event(
        "province",
        "has_country_flag = test_flag owned_by = CAPITAL
          owned_by = PREV_PREV owned_by = FROMFROM development = owner
          owner = { tag = overlord }",
        "set_country_flag = test_flag country_event = { id = 735 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 3, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidOperand), 5, "{ds:?}");
}

const CALLBACKS: &str = "common/on_actions/runtime.txt";

#[test]
fn nested_object_readers_recognize_fields_and_validate_their_values() {
    for (path, source, bad) in [
        ("events/objects.txt",
         "country_event = { id = 733 exclusive = yes option = { name = pick highlight = no } }",
         "country_event = { id = 734 exclusive = maybe option = { name = pick highlight = 2 } }"),
        ("missions/objects.txt",
         "tree = { slot = 1 ai = yes mission = { ai = no has_country_shield = yes trigger = { always = yes } effect = { add_prestige = 1 } } }",
         "tree = { slot = 1 mission = { ai = 3 has_country_shield = 2 } }"),
        ("common/government_reforms/objects.txt",
         "reform = { done_at_start = no change_for_corruption_effect = { add_prestige = 1 }
             select_for_points_effect = { add_prestige = 2 } post_enact_effect = { add_prestige = 3 } }",
         "reform = { done_at_start = bad post_enact_effect = { add_base_tax = 1 } }"),
        ("common/estate_privileges/objects.txt",
         "grant = { modifier = { discipline = 0.05 } }",
         "grant = { modifier = { discipline = bad } }"),
        ("common/event_modifiers/objects.txt",
         "bonus = { immortal = 1 reduced_native_attacks = yes }",
         "bonus = { immortal = bad reduced_native_attacks = 4 }"),
    ] {
        let ds = check(path, source);
        assert!(!ds.iter().any(|d| d.code.is_unknown_name() || d.code.is_scope_error() || matches!(d.code, DiagnosticCode::InvalidNumber | DiagnosticCode::InvalidBoolean | DiagnosticCode::InvalidEnum)), "{path} {ds:?}");
        let ds = check(path, bad);
        assert!(ds.iter().any(|d| matches!(d.code, DiagnosticCode::InvalidNumber | DiagnosticCode::InvalidBoolean | DiagnosticCode::InvalidEnum | DiagnosticCode::InvalidContext)), "{path} {ds:?}");
    }
}

#[test]
fn fixed_point_thresholds_preserve_fractions_but_whole_point_readers_do_not() {
    let ds = event(
        "country",
        "
        average_autonomy = 30.5 average_home_autonomy = 30.5 meritocracy = 25.5
        treasury = 0.5 prestige = -0.75 sailors = 0.1 government_reform_progress = 0.5
        is_in_large_debt = no has_neighbor = no
    ",
        "
        add_liberty_desire = 1.5 change_innovativeness = 0.5 add_doom = 0.25
        add_church_power = -10.5 enable_council = no finish_council = no
        allow_federation_offensive_wars = no
    ",
    );
    assert!(ds.is_empty(), "{ds:?}");
    let ds = event(
        "province",
        "
        has_owner_harmonized_religion = no has_owner_secondary_religion = no
        base_tax = 0.25 province_trade_power = 2.5
    ",
        "",
    );
    assert!(ds.is_empty(), "{ds:?}");
    for (scope, trigger, effect, expected) in [
        (
            "country",
            "average_unrest = 0.5 average_autonomy = 100.01 isolationism = 1.5 war_score = 0.5",
            "add_harmony = 0.5 add_isolationism = 0.5 add_church_power = -200.5",
            7,
        ),
        (
            "province",
            "unrest = -0.5 native_size = 0.5 tolerance_to_this = 1.5",
            "add_nationalism = 0.5",
            4,
        ),
        (
            "country",
            "has_advisor = no can_create_vassals = no has_border_with_religious_enemy = no",
            "",
            3,
        ),
    ] {
        let ds = event(scope, trigger, effect);
        assert_eq!(
            ds.iter().filter(|d| d.code.matches("value.*")).count(),
            expected,
            "{ds:?}"
        );
    }
}

#[test]
fn variable_arithmetic_accepts_the_native_operands_and_rejects_mixed_sources() {
    let good = event(
        "country",
        "check_variable = { count = 2.5 } check_variable = { which = count } \
         is_variable_equal = { which = count which = source } \
         variable_arithmetic_trigger = { set_variable = { which = count value = 1 } \
           modulo_variable = { count = 3 } round_variable = { which = count } \
           sqrt_variable = { which = count } is_variable_equal = { which = count value = 1 } }",
        "set_variable = { which = count which = source } \
         set_variable = { which = reset } set_variable = { another = 0.1250 } \
         multiply_variable = { which = count which = source } \
         random_variable = { which = count value = 1.25 } \
         subtract_variable = { count = -1 } round_variable = { which = count which = mode }",
    );
    assert!(good.is_empty(), "{good:?}");
    let ds = event(
        "country",
        "check_variable = { } check_variable = { value = 1 } \
        check_variable = { which = count other = 1 } check_variable = { count = 1 other = 2 } \
        is_variable_equal = { which = count which = other value = 3 } \
        variable_arithmetic_trigger = { random_variable = { which = dst value = 1 } }",
        "set_variable = { which = dst which = src value = 1 } \
         set_variable = { which = dst value = src } \
         divide_variable = { which = dst which = src value = 1 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidCombination), 7, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidNumber), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{ds:?}");
}

#[test]
fn variable_writes_and_reads_have_distinct_symbol_roles() {
    let source = concat!(
        "country_event = { id = read.1 hidden = yes immediate = {\n",
        "set_variable = { which = src value = 2.5 }\n",
        "set_variable = { which = dst which = src }\n",
        "} trigger = { check_variable = { src = 2 } } }",
    );
    let (host, id) = snapshot(source);
    let snap = host.snapshot();
    let input = input_for_document(&snap, &id).unwrap();
    let hir = input.hir.as_ref().unwrap();
    let names = hir
        .definitions()
        .iter()
        .filter(|d| d.kind.as_ref() == "variable")
        .map(|d| d.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["src", "dst"]);
    for (pos, _) in source.match_indices("src").skip(1) {
        let dest = definition(&snap, &id, pos as u32);
        assert_eq!(dest.len(), 1, "{dest:?}");
        assert_eq!(dest[0].range.start(), source.find("src").unwrap() as u32);
    }
}

#[test]
fn estate_loyalty_reads_integer_thresholds_without_rejecting_fractions() {
    let ds = event(
        "country",
        "estate_loyalty = { estate = all loyalty = 30.5 }
         estate_loyalty = { estate = all loyalty = 50.5 }
         estate_loyalty = { estate = all loyalty = 30.000 }
         estate_loyalty = { estate = all loyalty = 31 }",
        "",
    );
    assert_eq!(ds.len(), 2, "{ds:?}");
    for integer in ["30", "50"] {
        assert!(
            ds.iter().any(|d| d.severity == crate::Severity::Warning
                && d.message
                    .contains(&format!("integer reader uses `{integer}`"))),
            "{ds:?}"
        );
    }
    let ds = event(
        "country",
        "estate_loyalty = { estate = all loyalty = 100.5 }",
        "",
    );
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].severity, crate::Severity::Error);
}

#[test]
fn variables_report_precision_loss_and_signed_thousandth_overflow() {
    let ds = event(
        "country",
        "check_variable = { v = 1.0009 } check_variable = { which = v value = -2147483.648 }",
        "set_variable = { v = 2147483.647 } set_variable = { v = 2147484 } \
         change_variable = { which = v value = -0.1234 } \
         set_variable = { v = 1e3 } set_variable = { v = 0.123000 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::ReaderWarning), 3, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::OutOfRange), 1, "{ds:?}");
    assert_eq!(
        ds.iter()
            .filter(|d| d.message.contains("fractional digits"))
            .count(),
        2
    );
    assert_eq!(
        ds.iter().filter(|d| d.message.contains("exponent")).count(),
        1
    );
}

#[test]
fn scholar_invitation_tests_have_a_country_sender() {
    let ds = check(
        "common/religions/test.txt",
        "muslim = { religious_schools = { school = {
            potential_invite_scholar = { FROM = {
                is_subject = yes is_city = yes
                capital_scope = { ROOT = { has_discovered = PREV } }
            } }
            can_invite_scholar = { FROM = { is_subject = yes is_city = yes } }
            on_invite_scholar = { FROM = { add_prestige = 1 add_base_tax = 1 } }
        } } }",
    );
    let wrong = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext)
        .collect::<Vec<_>>();
    assert_eq!(wrong.len(), 3, "{ds:?}");
    assert!(
        wrong
            .iter()
            .all(|d| d.message.contains("is_city") || d.message.contains("add_base_tax")),
        "{wrong:?}"
    );
}

#[test]
fn custom_buttons_share_their_guarded_entry_with_effects() {
    for (potential, trigger, effect, wrong) in [
        (
            "ai = no",
            "always = yes",
            "add_prestige = 1 ROOT = { add_base_tax = 1 }",
            1,
        ),
        (
            "always = yes",
            "is_city = yes",
            "add_base_tax = 1 ROOT = { add_prestige = 1 }",
            1,
        ),
        (
            "always = yes",
            "always = yes",
            "add_base_tax = 1 add_prestige = 1",
            0,
        ),
        (
            "OR = { ai = no is_city = yes }",
            "always = yes",
            "add_prestige = 1",
            0,
        ),
        ("NOT = { ai = no }", "always = yes", "add_base_tax = 1", 0),
        (
            "ai = no",
            "is_city = yes",
            "add_base_tax = 1 add_prestige = 1",
            0,
        ),
    ] {
        let script = format!(
            "custom_button = {{ name = choose potential = {{ {potential} }}
            trigger = {{ {trigger} }} effect = {{ {effect} }} tooltip = choose }}"
        );
        let ds = check("common/custom_gui/test.txt", &script);
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidContext),
            wrong,
            "{script}: {ds:?}"
        );
    }
}

#[test]
fn explicit_dispatch_passes_the_sender_root_through_wrappers_and_overlay_edits() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = DocumentId::new("file:///tmp/events/send.txt");
    let target = DocumentId::new("file:///tmp/events/reply.txt");
    let script = "province_event = {
        id = pc.2 hidden = yes is_triggered_only = yes
        immediate = {
            ROOT = { add_base_tax = 1 }
            FROM = { add_prestige = 1 add_base_tax = 1 }
        }
    }";
    host.open_document(target.clone(), 1, script.into(), None)
        .unwrap();
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/fire.txt"),
        1,
        "pc_fire = { province_event = { id = pc.002 days = 15 } }
         pc_wrapper = { pc_fire = yes }"
            .into(),
        None,
    )
    .unwrap();
    let country = "country_event = { id = 1 immediate = { capital_scope = { pc_wrapper = yes } } }";
    let province = "province_event = { id = 3 immediate = { province_event = { id = pc.2 } } }";
    let preview = "province_event = { id = 4 immediate = { tooltip = { pc_wrapper = yes } } }";
    let wrong = |host: &engine::AnalysisHost| {
        diagnostics(&host.snapshot(), &target)
            .iter()
            .filter(|d| d.code == DiagnosticCode::InvalidContext)
            .map(|d| &script[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>()
    };
    host.open_document(source.clone(), 1, country.into(), None)
        .unwrap();
    assert_eq!(wrong(&host), ["add_base_tax"]);
    for (i, (contents, expected)) in [
        (format!("{country} {preview}"), vec!["add_base_tax"]),
        (format!("{country} {province}"), vec![]),
        (province.to_owned(), vec![]), // wrapper now has no known caller
        (
            format!("{province} province_event = {{ id = 5 immediate = {{ pc_wrapper = yes }} }}"),
            vec!["add_prestige"],
        ),
        (country.to_owned(), vec!["add_base_tax"]),
    ]
    .into_iter()
    .enumerate()
    {
        host.apply_document_changes(&source, i as i64 + 2, &[engine::TextChange::full(contents)])
            .unwrap();
        assert_eq!(wrong(&host), expected, "edit {i}");
    }
    host.open_document(
        DocumentId::new("file:///tmp/common/on_actions/list.txt"),
        1,
        "on_adm_development = { events = { pc.2 } }".into(),
        None,
    )
    .unwrap();
    assert!(wrong(&host).is_empty());
}

#[test]
fn implicit_or_mismatched_dispatches_leave_from_open() {
    for (entry, send, expected) in [
        ("is_triggered_only = yes", "country_event", 1),
        ("", "country_event", 0),
        ("is_triggered_only = no", "country_event", 0),
        (
            "is_triggered_only = yes is_triggered_only = no",
            "country_event",
            0,
        ),
        ("is_triggered_only = yes", "province_event", 0),
    ] {
        let command = if send == "province_event" {
            "capital_scope = { province_event = { id = 2 } }"
        } else {
            "country_event = { id = 2 }"
        };
        let script = format!("country_event = {{ id = 1 hidden = yes immediate = {{ {command} }} }}
            country_event = {{ id = 2 hidden = yes {entry} immediate = {{ FROM = {{ add_base_tax = 1 }} }} }}");
        let ds = check("events/send.txt", &script);
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidContext),
            expected,
            "{script}: {ds:?}"
        );
    }
}

#[test]
fn repeated_boolean_switch_arm_cannot_run_after_its_first_match() {
    for (selector, expected) in [
        ("on_trigger = always", 1),
        ("on_trigger = always on_trigger = always", 0),
        ("on_trigger = ai", 0),
    ] {
        let ds = event(
            "country",
            "",
            &format!(
                "trigger_switch = {{ {selector} yes = {{ add_prestige = 1 }} no = {{ add_prestige = 2 }} yes = {{ add_prestige = 3 }} }}"
            ),
        );
        assert_eq!(
            ds.iter()
                .filter(|d| d.code == DiagnosticCode::ConstantCondition
                    && d.message.contains("unreachable"))
                .count(),
            expected,
            "{selector} {ds:?}"
        );
    }
}

#[test]
fn eager_references_only_warn_for_specific_projects_during_project_loading() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let installations = DocumentId::new("file:///tmp/common/buildings/build.txt");
    host.open_document(installations, 1, "also_building = { }".into(), None)
        .unwrap();
    let db = DocumentId::new("file:///tmp/common/great_projects/probe.txt");
    let checks = r#"
        has_construction = named_monument
        has_construction = also_building
        has_construction = great_project
        has_construction = centralize_state
        has_construction = monument
        has_construction = canal
        has_construction = unknown_probe
    "#;
    let database = format!(
        "named_monument = {{ }} also_building = {{ }} monument = {{ }} sample = {{ build_trigger = {{ {checks} }} }}"
    );
    host.open_document(db.clone(), 1, database.clone(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &db);
    let warnings = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1, "{ds:#?}");
    let warning = warnings[0];
    assert_eq!(
        &database[warning.range.start() as usize..warning.range.end() as usize],
        "named_monument"
    );
    assert_eq!(warning.severity, crate::Severity::Warning);
    let id = DocumentId::new("file:///tmp/events/projects.txt");
    host.open_document(
        id.clone(),
        1,
        format!("province_event = {{ id = 1313 trigger = {{ {checks} }} }}"),
        None,
    )
    .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(count(&ds, DiagnosticCode::LoadTimeReference), 0);
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:#?}");
}

#[test]
fn a_mercenary_company_carries_a_unit_but_a_plain_country_does_not() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.open_document(
        DocumentId::new("file:///tmp/common/mercenary_companies/test.txt"),
        1,
        "test_company = { }".into(),
        None,
    )
    .unwrap();
    let id = DocumentId::new("file:///tmp/common/on_actions/recruit.txt");
    let source = "on_mercenary_recruited = {
        if = { limit = { ROOT = { mercenary_company = test_company general_with_name = test } }
            add_base_tax = 1 }
    }
    on_startup = {
        if = { limit = { any_hired_mercenary_company = { mercenary_company = test_company general_with_name = test } }
            add_prestige = 1 }
        if = { limit = { mercenary_company = test_company general_with_name = test } add_prestige = 1 }
    }";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert!(
        ds.iter().all(|d| d.code == DiagnosticCode::InvalidContext
            && d.range.start() >= source.rfind("if =").unwrap() as u32),
        "{ds:?}"
    );
}

#[test]
fn exile_records_share_names_but_consume_separate_roles() {
    let source = r#"country_event = {
        id = 852 hidden = yes is_triggered_only = yes
        trigger = { exiled_same_dynasty_as_current = Crown }
        immediate = {
            exile_ruler_as = { name = Crown }
            exile_heir_as = Son
            exile_consort_as = Spouse@overlord
            set_ruler = Crown
            set_heir = Son
            set_consort = Spouse@overlord
            clear_exiled_ruler = Son
            clear_exiled_ruler = Spouse@overlord
            set_ruler = Son
            set_heir = son
            set_consort = Crown
            exile_heir_as = unique@BAD_SUFFIX
        }
    }"#;
    let (host, id) = snapshot(source);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    let invalid = ds
        .iter()
        .filter(|d| {
            matches!(
                d.code,
                DiagnosticCode::UnresolvedReference | DiagnosticCode::ReaderWarning
            )
        })
        .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(
        invalid,
        ["Son", "son", "Crown", "unique@BAD_SUFFIX"],
        "{ds:?}"
    );
    let locations = definition(&snap, &id, source.find("Crown").unwrap() as u32);
    assert_eq!(locations.len(), 1, "{locations:?}");
    assert_eq!(
        locations[0].range.start(),
        (source.find("name = Crown").unwrap() + "name = ".len()) as u32
    );
}

#[test]
fn government_attribute_references_see_all_repeated_reform_blocks() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let def = DocumentId::new("file:///tmp/common/government_reforms/fixture.txt");
    host.open_document(
        def.clone(),
        1,
        "my_reform = {
        custom_attributes = { sample_first = yes }
        custom_attributes = { sample_second = no }
    }"
        .to_owned(),
        None,
    )
    .unwrap();
    let id = DocumentId::new("file:///tmp/events/probe.txt");
    let script = "country_event = { id = 627 trigger = {
        has_government_attribute = sample_first
        has_government_attribute_short_desc = sample_second
        has_government_attribute_short_desc = sample_unset
    } }";
    host.open_document(id.clone(), 1, script.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 1, "{ds:?}");
    for name in ["sample_first", "sample_second"] {
        let result = definition(&snap, &id, script.find(name).unwrap() as u32);
        assert!(
            result.iter().any(|loc| loc.document.as_ref() == Some(&def)),
            "{name} {result:?}"
        );
    }
}

#[test]
fn integer_reader_warning_points_to_the_template_argument() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let def = DocumentId::new("file:///tmp/common/scripted_triggers/threshold.txt");
    host.open_document(
        def,
        1,
        "threshold = { estate_loyalty = { estate = all loyalty = $N$ } }".into(),
        None,
    )
    .unwrap();
    let id = DocumentId::new("file:///tmp/events/threshold.txt");
    let text = "country_event = { id = 222 hidden = yes is_triggered_only = yes trigger = {
        threshold = { N = 30.0 }
        threshold = { N = 30.5 }
    } }";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert!(ds[0].message.contains("integer reader uses `30`"), "{ds:?}");
    let span = ds[0].range;
    assert_eq!(&text[span.start() as usize..span.end() as usize], "30.5");
}

#[test]
fn template_arguments_keep_reader_precision_and_at_suffix_warnings() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let def = DocumentId::new("file:///tmp/common/scripted_effects/readers.txt");
    host.open_document(def, 1, "probe_readers = { set_country_flag = demo@$TARGET$ set_variable = { which = v value = $N$ } }".into(), None).unwrap();
    let id = DocumentId::new("file:///tmp/events/probe.txt");
    let text = "country_event = { id = 222 hidden = yes is_triggered_only = yes immediate = {
        probe_readers = { TARGET = ROOT N = 1.125 }
        probe_readers = { TARGET = BAD_SUFFIX N = 2.1234 }
    } }";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    for fragment in ["literal name", "loses precision"] {
        let warnings = ds
            .iter()
            .filter(|d| d.message.contains(fragment))
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), 1, "{ds:?}");
        assert_eq!(warnings[0].severity, crate::Severity::Warning);
        let expected = if fragment == "literal name" {
            "BAD_SUFFIX"
        } else {
            "2.1234"
        };
        let span = warnings[0].range;
        assert_eq!(
            &text[span.start() as usize..span.end() as usize],
            expected,
            "{ds:?}"
        );
    }
}

#[test]
fn ordinary_conversion_centres_need_the_owner_for_owns() {
    let src = "example = { base_conversion_speed = 1 map_icon = GFX_example \
        target_province_weights = { factor = 1 modifier = { factor = 2 \
        FROM = { owns = PREV owner = { owns = 118 } } } } }";
    let ds = check("common/religious_conversions/example.txt", src);
    let mut errors = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext);
    assert_eq!(
        errors.next().unwrap().range.start() as usize,
        src.find("owns").unwrap(),
        "{ds:?}"
    );
    assert!(errors.next().is_none(), "{ds:?}");
}

#[test]
fn government_power_and_interaction_costs_accept_thousandths() {
    let src = "better = { powers = { energy = { min = -0.25 default = 0.751 max = 4.125 \
        scaled_modifier = { start_value = 0.1 end_value = 3.456 extend_beyond_value = no \
        modifier = { discipline = 0.1 } } } } interactions = { spend = { \
        potential = { is_at_war = yes } cost = 0.001 effect = {} } } }";
    for (value, expected) in [("4.125", 0), ("4.0125", 1)] {
        let ds = check(
            "common/government_mechanics/test.txt",
            &src.replace("4.125", value),
        );
        assert_eq!(
            count(&ds, DiagnosticCode::ReaderWarning),
            expected,
            "{ds:?}"
        );
        assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 0, "{ds:?}");
    }
}

#[test]
fn engine_name_notes_do_not_supply_definitions_for_unresolved_symbols() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let script = "country_event = { id = 704 trigger = { has_saved_event_target = ai_suppose_full_maintenance } }";
    let id = open(&mut host, "events/notes.txt", script);
    let snap = host.snapshot();
    let pos = script.find("ai_suppose").unwrap() as u32 + 1;
    let contents = hover(&snap, &id, pos).unwrap().contents;
    assert!(contents.contains("unresolved event_target"), "{contents}");
    assert!(contents.contains("maintenance evaluation"), "{contents}");
    assert!(definition(&snap, &id, pos).is_empty());
}

#[test]
fn logic_warnings_follow_changes_to_the_rendered_child_count() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/common/scripted_triggers/logic.txt");
    let source = "fixed_logic = { OR = { prestige = 1 } }
        scoped_logic = { $who$ = { OR = { prestige = 1 } } }
        guarded_logic = { OR = { prestige = 1 [[extra] stability = $extra$ ] } }";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let caller = DocumentId::new("file:///tmp/events/logic.txt");
    let text = "country_event = { id = 735 hidden = yes is_triggered_only = yes trigger = {
        fixed_logic = yes fixed_logic = no
        scoped_logic = { who = ROOT }
        guarded_logic = yes guarded_logic = { extra = 1 }
    } }";
    host.open_document(caller.clone(), 1, text.into(), None)
        .unwrap();
    let snap = host.snapshot();
    for (file, offsets) in [
        (&id, vec![source.find("OR").unwrap() as u32]),
        (
            &caller,
            vec![
                text.find("ROOT").unwrap() as u32,
                text.find("guarded_logic").unwrap() as u32,
            ],
        ),
    ] {
        let ds = diagnostics(&snap, file);
        let warnings = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::LogicalContainer)
            .map(|d| d.range.start())
            .collect::<Vec<_>>();
        assert_eq!(warnings, offsets, "{ds:?}");
    }
}

#[test]
fn trigger_branches_without_a_limit_warn_once_instead_of_requiring_it() {
    for trigger in [
        "if = { prestige = 10 }",
        "if = { limit = { prestige = 5 } prestige = 10 } else_if = { prestige = 1 }",
    ] {
        let ds = event("country", trigger, "");
        assert_eq!(count(&ds, DiagnosticCode::DuplicateField), 0, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::MissingLimit), 1, "{ds:?}");
    }
    let ds = event(
        "country",
        "if = { limit = { prestige = 1 } limit = { prestige = 2 } prestige = 3 }",
        "",
    );
    assert_eq!(count(&ds, DiagnosticCode::DuplicateField), 1, "{ds:?}");
}

#[test]
fn forwarded_empty_always_is_false_but_other_booleans_remain_strict() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.open_document(DocumentId::new("file:///tmp/common/scripted_effects/pick.txt"), 1,
        r#"pick = { inner_pick = { 1 = "$1$" 2 = "$2$" } }
           inner_pick = { [[1] if = { limit = { always = $1$ } add_prestige = 1 } ] [[2] if = { limit = { always = $2$ } add_prestige = 2 } ] }"#.into(), None).unwrap();
    let id = DocumentId::new("file:///tmp/events/pick.txt");
    host.open_document(id.clone(), 1, "country_event = { id = 735 hidden = yes is_triggered_only = yes immediate = { pick = { 1 = yes } } }".into(), None).unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(count(&ds, DiagnosticCode::InvalidBoolean), 0, "{ds:?}");
    let ds = event("country", r#"always = typo is_subject = """#, "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidBoolean), 2, "{ds:?}");
}

#[test]
fn customizable_text_accumulates_triggers_but_has_one_key() {
    let ds = check(
        "customizable_localization/test.txt",
        "defined_text = { name = test text = { localisation_key = first localisation_key = second trigger = { prestige = 1 } trigger = { stability = 1 } } }",
    );
    assert_eq!(count(&ds, DiagnosticCode::DuplicateField), 1, "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::DuplicateField
                && d.message.contains("localisation_key")),
        "{ds:?}"
    );
}

mod scopes;

mod events;

mod scripts;

mod assets;

mod ai;

mod trade;
