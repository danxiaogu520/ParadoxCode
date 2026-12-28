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
        assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
        let ds = event(invalid, triggers, effects);
        assert_eq!(count(&ds, DiagnosticCode::WrongScope), expected, "{ds:?}");
    }
    let ds = event("province", "has_unembraced_institution = feudalism", "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
    for op in ["any_local_enemy", "all_local_enemy"] {
        let ds = event(
            "province",
            &format!("{op} = {{ prestige = 1 development = 1 PREV = {{ development = 1 }} }}"),
            "",
        );
        assert_eq!(count(&ds, DiagnosticCode::WrongScope), 2, "{ds:?}");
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
        assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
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
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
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
        !ds.iter().any(|d| matches!(
            d.code,
            DiagnosticCode::WrongScope | DiagnosticCode::InvalidValue | DiagnosticCode::UnknownKey
        )),
        "{ds:?}"
    );

    let ds = event(
        "province",
        "has_country_flag = test_flag owned_by = CAPITAL
          owned_by = PREV_PREV owned_by = FROMFROM development = owner
          owner = { tag = overlord }",
        "set_country_flag = test_flag country_event = { id = 735 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 8, "{ds:?}");
}

const CALLBACKS: &str = "common/on_actions/runtime.txt";

#[test]
fn callbacks_use_current_scope_for_effects_and_event_lists_and_keep_root_and_from() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/common/on_actions/runtime.txt");
    host.open_document(
        DocumentId::new("file:///tmp/events/types.txt"),
        1,
        "country_event = { id = action.1 } province_event = { id = action.2 }".into(),
        None,
    )
    .unwrap();
    let valid = "
        on_reform_enacted = { add_prestige = 1 ROOT = { add_prestige = 1 } }
        on_reform_changed = { THIS = { add_prestige = 1 } events = { action.1 } }
        on_holy_order_established = {
            add_base_tax = 1 ROOT = { add_prestige = 1 }
            events = { action.2 } random_events = { 2 = action.2 }
        }
        on_minority_expelled = {
            add_prestige = 1 ROOT = { add_base_tax = 1 } FROM = { add_base_tax = 1 }
            events = { action.1 } random_events = { 2 = action.1 }
        }
        on_trade_company_investment = {
            ROOT = { add_base_tax = 1 } FROM = { add_prestige = 1 }
        }
        on_mercenary_recruited = { events = { action.2 } }
    ";
    host.open_document(id.clone(), 1, valid.to_owned(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert!(ds.is_empty(), "{ds:?}");
    let invalid = "
        on_reform_enacted = { add_base_tax = 1 }
        on_reform_changed = { add_base_tax = 1 }
        on_holy_order_established = { add_prestige = 1 events = { action.1 } }
        on_minority_expelled = { add_base_tax = 1 random_events = { 1 = action.2 } }
        on_trade_company_investment = { add_prestige = 1 add_base_tax = 1 }
    ";
    let id = DocumentId::new("file:///tmp/common/on_actions/invalid.txt");
    host.open_document(id.clone(), 1, invalid.to_owned(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 6, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 2, "{ds:?}");
}

#[test]
fn callback_blocks_and_weighted_lists_merge_and_ordinary_effects_can_repeat() {
    let ds = check(
        CALLBACKS,
        "
        on_startup = { set_ruler_flag = first set_ruler_flag = second }
        on_startup = { clr_ruler_flag = first clr_ruler_flag = second }
        on_yearly_pulse = { random_events = { 10 = 0 } random_events = { 20 = 0 } }
        on_yearly_pulse = { add_prestige = 1 }
    ",
    );
    assert!(ds.is_empty(), "{ds:?}");
    let ds = check(
        CALLBACKS,
        "ON_STARTUP = { } on_state_edict_enacted = { } on_state_edict_revoked = { }",
    );
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 3, "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.message.contains("case-sensitive") && d.message.contains("on_startup"))
    );
}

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
        assert!(!ds.iter().any(|d| matches!(d.code,
            DiagnosticCode::UnknownKey | DiagnosticCode::WrongScope | DiagnosticCode::InvalidValue)), "{path} {ds:?}");
        let ds = check(path, bad);
        assert!(ds.iter().any(|d| matches!(d.code, DiagnosticCode::InvalidValue | DiagnosticCode::WrongScope)), "{path} {ds:?}");
    }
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
    assert!(count(&ds, DiagnosticCode::Cardinality) >= 1, "{ds:?}");
    assert!(count(&ds, DiagnosticCode::InvalidValue) >= 3, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 3, "{ds:?}");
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
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), expected, "{ds:?}");
    }
}

#[test]
fn numeric_event_identity_applies_to_registration_references_and_rename() {
    let text = concat!(
        "country_event = { id = 00457 }\n",
        "country_event = { id = test.009 immediate = { country_event = { id = 457 } country_event = { id = test.0009 } } }\n",
        "country_event = { id = 99999 }\n",
        "country_event = { id = test.100000 }\n",
        "country_event = { id = 100000 }\n",
        "country_event = { id = 0 }\n",
    );
    let (host, id) = snapshot(text);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    let invalid: Vec<_> = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
        .map(|d| &text[d.range.start() as usize..d.range.end() as usize])
        .collect();
    assert_eq!(invalid, ["100000", "0"], "{ds:?}");
    for (original, call) in [("00457", "457"), ("test.009", "test.0009")] {
        let offset = text.rfind(call).unwrap() as u32;
        let locations = definition(&snap, &id, offset);
        assert_eq!(locations.len(), 1, "{call}: {locations:?}");
        let edits = rename(&snap, &id, offset, "new.1").expect("rename").edits;
        assert_eq!(edits.len(), 2, "{call}: {edits:?}");
        assert_eq!(
            edits[1].location.range.start() as usize,
            text.find(original).unwrap()
        );
        assert_eq!(edits[1].location.range.len() as usize, original.len());
        assert_eq!(edits[0].location.range.len() as usize, call.len());
        assert_eq!(
            rename(&snap, &id, offset, "099999").unwrap_err(),
            RenameError::Conflict
        );
    }
}

#[test]
fn event_registration_survives_duplicate_ids_and_conflicting_subtypes() {
    let text = concat!(
        "country_event = { id = 057 }\n",
        "province_event = { id = 57 }\n",
        "country_event = { id = 0057 }\n",
        "country_event = { id = e.009 }\n",
        "province_event = { id = e.9 }\n",
        "province_event = { id = 81 immediate = { province_event = { id = 57 } } }\n",
    );
    let (host, id) = snapshot(text);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    let duplicates: Vec<_> = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::AmbiguousDefinition)
        .collect();
    assert_eq!(duplicates.len(), 3, "{ds:?}");
    assert_eq!(
        duplicates[1].related[0].location.range.start() as usize,
        text.find("057").unwrap()
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
    let call = text.rfind("57").unwrap() as u32;
    assert_eq!(
        definition(&snap, &id, call)[0].range.start() as usize,
        text.find("057").unwrap()
    );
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
fn exact_event_namespaces_and_localisation_keys_do_not_fold_case() {
    let text = "country_event = { id = E.01 title = Key immediate = { country_event = { id = e.1 } } }\ncountry_event = { id = e.1 title = key }\n";
    let (mut host, id) = snapshot(text);
    host.open_document(
        DocumentId::new("file:///tmp/localisation/a_l_english.yml"),
        1,
        "l_english:\n Key:0 \"One\"\n".to_owned(),
        None,
    )
    .unwrap();
    host.open_document(
        DocumentId::new("file:///tmp/localisation/b_l_english.yaml"),
        1,
        "l_english:\n key:0 \"Not native\"\n".to_owned(),
        None,
    )
    .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(
        count(&ds, DiagnosticCode::UnknownLocalisationKey),
        1,
        "{ds:?}"
    );
    assert_eq!(count(&ds, DiagnosticCode::AmbiguousDefinition), 0, "{ds:?}");
    let target = definition(&snap, &id, text.find("e.1").unwrap() as u32);
    assert_eq!(target[0].range.start() as usize, text.rfind("e.1").unwrap());
    assert!(definition(&snap, &id, text.find("key").unwrap() as u32).is_empty());
}

#[test]
fn scripted_arguments_are_exact_first_bound_and_selected_before_expansion() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let defs = DocumentId::new("file:///tmp/common/scripted_effects/arguments.txt");
    host.open_document(
        defs.clone(),
        1,
        concat!(
            "gain = { add_prestige = $AMT$ }\n",
            "also = { gain = { AMT = $AMT$ AMT = nope } }\n",
            "partial = { set_country_flag = pre_$NAME$_post }\n",
            "choose = { [[X] add_prestige = $AMT$ ] [[!X] add_prestige = 1 ] }\n",
            "quoted = { log = \"[[X]active]\" add_prestige = $AMT$ }\n",
            "bad_nested = { [[A] [[B] add_prestige = 1 ] ] }\n",
        )
        .to_owned(),
        None,
    )
    .unwrap();
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_triggers/arguments.txt"),
        1,
        "check_amount = { prestige = $AMT$ }\n".to_owned(),
        None,
    )
    .unwrap();
    let malformed = diagnostics(&host.snapshot(), &defs);
    assert!(
        malformed.iter().any(|d| d.message.contains("cannot nest")),
        "{malformed:?}"
    );
    for (n, (side, call, unknown, repeated, invalid, missing)) in [
        ("immediate", "gain = { amt = 1 }", 1, 0, 0, 0),
        ("immediate", "gain = { AMT = wrong EXTRA = 2 }", 1, 0, 0, 0),
        ("immediate", "gain = { AMT = 1 AMT = nope }", 0, 1, 0, 0),
        ("immediate", "gain = { AMT = nope AMT = 1 }", 0, 1, 1, 0),
        ("immediate", "gain = { }", 0, 0, 0, 1),
        ("immediate", "also = { AMT = 1 }", 0, 0, 0, 0),
        ("immediate", "partial = { }", 0, 0, 0, 0),
        ("immediate", "choose = { X = no }", 0, 0, 0, 1),
        ("immediate", "choose = { }", 0, 0, 0, 0),
        ("immediate", "quoted = { X = no AMT = 2 }", 0, 0, 0, 0),
        ("trigger", "check_amount = { amt = 1 }", 1, 0, 0, 0),
        (
            "trigger",
            "check_amount = { AMT = 1 AMT = bad }",
            0,
            1,
            0,
            0,
        ),
        (
            "trigger",
            "check_amount = { AMT = bad AMT = 1 }",
            0,
            1,
            1,
            0,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = DocumentId::new(format!("file:///tmp/events/args{n}.txt"));
        let script = format!(
            "country_event = {{ id = args.{n} hidden = yes is_triggered_only = yes {side} = {{ {call} }} }}"
        );
        host.open_document(id.clone(), 1, script, None).unwrap();
        let ds = diagnostics(&host.snapshot(), &id);
        let duplicate_count = ds
            .iter()
            .filter(|d| d.message.contains("provided more than once"))
            .count();
        assert_eq!(
            count(&ds, DiagnosticCode::UnknownKey),
            unknown,
            "{call}: {ds:?}"
        );
        assert_eq!(duplicate_count, repeated, "{call}: {ds:?}");
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidValue),
            invalid,
            "{call}: {ds:?}"
        );
        assert_eq!(
            count(&ds, DiagnosticCode::Cardinality),
            repeated + missing,
            "{call}: {ds:?}"
        );
        assert_eq!(
            ds.len(),
            unknown + repeated + invalid + missing,
            "{call}: {ds:?}"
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
    assert_eq!(count(&ds, DiagnosticCode::Cardinality), 7, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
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
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 4, "{ds:?}");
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
            .filter(|d| d.code == DiagnosticCode::WrongScope)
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
fn harmonized_callbacks_preserve_only_custom_suffixes_in_case_fixes() {
    let ds = check(
        "common/on_actions/harmony.txt",
        "on_harmonized_MyFaith = { add_prestige = 1 }
         ON_HARMONIZED_OtherFaith = { add_prestige = 1 }
         on_harmonized_CHRISTIAN = { add_prestige = 1 }
         ON_CULTURE_PROMOTED = { add_prestige = 1 }",
    );
    assert_eq!(ds.len(), 3, "{ds:?}");
    for (d, expected) in ds.iter().zip([
        "on_harmonized_OtherFaith",
        "on_harmonized_christian",
        "on_culture_promoted",
    ]) {
        assert_eq!(d.code, DiagnosticCode::UnknownKey);
        assert!(d.message.contains(expected), "{d:?}");
    }
}

#[test]
fn on_action_registers_keep_the_initial_scope_separate_from_the_sender() {
    let mut script = String::new();
    let mut expected = Vec::new();
    for (actions, sender, previous) in [
        (
            "on_religion_change on_monarch_death on_new_monarch on_culture_demoted \
             on_culture_promoted on_primary_culture_changed on_harmonized_christian \
             on_harmonized_pagan on_harmonized_buddhism on_harmonized_test_group \
             on_battle_won_country on_battle_lost_country on_dependency_gained \
             on_dependency_lost on_annexed on_pillaged_capital on_main_war_won",
            "country",
            "country",
        ),
        (
            "on_province_religion_changed on_province_religion_converted \
             on_province_culture_changed on_province_culture_converted on_capital_moved",
            "province",
            "province",
        ),
        ("on_siege_won_country", "province", "country"),
        (
            "on_mercenary_recruited on_province_owner_change",
            "country",
            "province",
        ),
    ] {
        for action in actions.split_whitespace() {
            script.push_str(&format!("{action} = {{\n"));
            for (key, scope) in [("FROM", sender), ("PREV", previous)] {
                let body = format!(" {key} = {{ add_prestige = 1 add_base_tax = 1 }}\n");
                let reject = if scope == "province" {
                    "add_prestige"
                } else {
                    "add_base_tax"
                };
                expected.push(script.len() + body.find(reject).unwrap());
                script.push_str(&body);
            }
            script.push_str("}\n");
        }
    }
    // Both send a country in FROM. Neither documents a PREV binding.
    for action in ["on_federation_leader_change", "on_cawa_raised"] {
        let body = format!(
            "{action} = {{ FROM = {{ add_prestige = 1 add_base_tax = 1 }} \
            PREV = {{ add_prestige = 1 add_base_tax = 1 }} }}\n"
        );
        expected.push(script.len() + body.find("add_base_tax").unwrap());
        script.push_str(&body);
    }
    // No global default for other on_actions with an unspecified sender.
    script.push_str("on_yearly_pulse = { FROM = { add_base_tax = 1 add_prestige = 1 } }");
    let ds = check("common/on_actions/registers.txt", &script);
    assert!(
        ds.iter().all(|d| d.code == DiagnosticCode::WrongScope),
        "{ds:?}"
    );
    let actual: Vec<_> = ds.iter().map(|d| d.range.start() as usize).collect();
    assert_eq!(actual, expected);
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
        .filter(|d| d.code == DiagnosticCode::WrongScope)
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
            count(&ds, DiagnosticCode::WrongScope),
            wrong,
            "{script}: {ds:?}"
        );
    }
}

#[test]
fn event_target_option_requires_a_positive_guard_and_consistent_prelude() {
    let save = "if = { limit = { prestige = 1 } save_event_target_as = peer }";
    let yes = "has_saved_event_target = peer";
    for (before, test, wrong) in [
        (save, yes, 1),
        (save, "always = yes", 0),
        (save, "has_saved_event_target = other", 0),
        (save, "NOT = { has_saved_event_target = peer }", 0),
        (
            save,
            "OR = { has_saved_event_target = peer always = yes }",
            0,
        ),
        ("", yes, 0),
        (
            "tooltip = { ROOT = { save_event_target_as = peer } }",
            yes,
            0,
        ),
        (
            "save_event_target_as = peer capital_scope = { save_event_target_as = peer }",
            yes,
            0,
        ),
        (
            "save_event_target_as = peer save_global_event_target_as = peer",
            yes,
            0,
        ),
        (
            "save_event_target_as = peer event_target:other = { save_event_target_as = peer }",
            yes,
            0,
        ),
    ] {
        let script = format!(
            "country_event = {{ id = 1 is_triggered_only = yes
            immediate = {{ hidden_effect = {{ {before} }} }}
            option = {{ name = a trigger = {{ {test} }}
                event_target:peer = {{ add_base_tax = 1 add_prestige = 1 }} }}
            option = {{ name = b event_target:peer = {{ add_base_tax = 1 }} }}
        }}"
        );
        let ds = check("events/test.txt", &script);
        assert_eq!(
            count(&ds, DiagnosticCode::WrongScope),
            wrong,
            "{script}: {ds:?}"
        );
    }
}

#[test]
fn event_target_dispatch_is_specific_and_tracks_sender_edits() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let sender = DocumentId::new("file:///tmp/events/sender.txt");
    let receiver = DocumentId::new("file:///tmp/events/receiver.txt");
    let source = |before: &str, to: &str| {
        format!(
            "country_event = {{ id = 1 hidden = yes
        is_triggered_only = yes immediate = {{ {before} country_event = {{ id = {to} }} }} }}"
        )
    };
    let province = "capital_scope = { save_event_target_as = peer }";
    let country = "save_event_target_as = peer";
    let event = "country_event = { id = 2 is_triggered_only = yes
        option = { name = choose event_target:peer = {
            add_prestige = 1 add_base_tax = 1 ROOT = { add_prestige = 1 }
        } } }";
    host.open_document(receiver.clone(), 1, event.into(), None)
        .unwrap();
    host.open_document(sender.clone(), 1, source(province, "2"), None)
        .unwrap();
    for (i, (before, to, expected)) in [
        (province, "2", vec!["add_prestige"]),
        (province, "3", vec![]),
        (country, "2", vec!["add_base_tax"]),
        ("save_event_target_as = peer add_prestige = 1", "2", vec![]),
        ("if = { save_event_target_as = peer }", "2", vec![]),
        (
            "save_event_target_as = peer capital_scope = { save_event_target_as = peer }",
            "2",
            vec![],
        ),
        (province, "2", vec!["add_prestige"]),
    ]
    .into_iter()
    .enumerate()
    {
        if i != 0 {
            host.apply_document_changes(
                &sender,
                i as i64 + 1,
                &[engine::TextChange::full(source(before, to))],
            )
            .unwrap();
        }
        let ds = diagnostics(&host.snapshot(), &receiver);
        let wrong = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::WrongScope)
            .map(|d| &event[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(wrong, expected, "{i}, {before}: {ds:?}");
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
            .filter(|d| d.code == DiagnosticCode::WrongScope)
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
            count(&ds, DiagnosticCode::WrongScope),
            expected,
            "{script}: {ds:?}"
        );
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
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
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
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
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
            .filter(|d| d.code == DiagnosticCode::WrongScope)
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
            count(&ds, DiagnosticCode::WrongScope),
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
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
}

#[test]
fn event_target_links_inherit_a_straight_line_save_only() {
    let effect =
        "save_event_target_as = peer add_prestige = 1 event_target:peer = { add_base_tax = 1 }";
    let ds = event("country", "", effect);
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 1, "{ds:?}");
    let ds = event(
        "province",
        "",
        "save_event_target_as = peer event_target:peer = { add_base_tax = 1 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
    for before in [
        "save_event_target_as = someone_else",
        "save_global_event_target_as = peer",
        "if = { limit = { prestige = 1 } save_event_target_as = peer }",
        "save_event_target_as = peer capital_scope = { save_event_target_as = peer }",
        "save_event_target_as = peer custom_scripted_effect = yes",
    ] {
        let ds = event(
            "country",
            "",
            &format!("{before} event_target:peer = {{ add_base_tax = 1 }}"),
        );
        assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{before} {ds:?}");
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
fn dispatch_fallbacks_distinguish_scope_and_control_keys_from_placeholders() {
    let ds = event(
        "country",
        "scope_field = { always = yes } has_changed_nation = yes
        queen_has_personality_ancestor = { }",
        "scope_field = { } set_primitive = yes remove_alliance = F00
         every_trade_node = { } use_monarch_as_leader = yes
         disables_hre_badboy_points = yes limit = { always = yes }",
    );
    for key in [
        "scope_field",
        "has_changed_nation",
        "queen_has_personality_ancestor",
        "set_primitive",
        "remove_alliance",
        "every_trade_node",
        "use_monarch_as_leader",
        "disables_hre_badboy_points",
        "limit",
    ] {
        assert!(
            ds.iter()
                .any(|d| d.code == DiagnosticCode::UnknownKey && d.message.contains(key)),
            "{key} {ds:?}"
        );
    }
    let ds = event(
        "country",
        "THIS = { prestige = 0 }",
        "every_owned_province = { limit = { always = yes } add_base_tax = 1 }
         if = { limit = { always = yes } add_prestige = 1 }
         spawn_rebels = { use_monarch_as_leader = yes size = 1 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 0, "{ds:?}");
}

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
            !ds.iter().any(|d| matches!(
                d.code,
                DiagnosticCode::UnknownKey | DiagnosticCode::InvalidValue
            )),
            "{path} {ds:?}"
        );
        let ds = check(
            path,
            "entry = { cb_on_religious_enemies = 1 is_imperial_modifier = 1
            is_scholar_modifier = bad is_banner_modifier = no }",
        );
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 4, "{path} {ds:?}");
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
            !ds.iter().any(|d| matches!(
                d.code,
                DiagnosticCode::UnknownKey | DiagnosticCode::InvalidValue
            )),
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
        !ds.iter().any(|d| matches!(
            d.code,
            DiagnosticCode::UnknownKey | DiagnosticCode::WrongScope | DiagnosticCode::InvalidValue
        )),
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
fn lua_defines_check_literal_tables_and_overrides_without_evaluating_code() {
    let source = r#"
        NDefines = {
            NGame = {
                START_DATE = "1444.nov.11",
                END_DATE = '1821.1.2',
                MAX_RANDOM_NEW_WORLD = '1',
                MAX_COLONIAL_NATIONS = -1e2,
                GREAT_POWER_FRENZY_WARMUP_MONTHS = 3.125,
            },
            NAI = { COMBAT_PIP_IMPORTANCE = 0.125 },
            NFrontend = { CAMERA_END_X = -0.4 },
            NGovernment = { LEGACY_NATIVES_REFORM_MONARCHY_SPONSOR = "monarchy" },
        }
        NDefines.NGame.AGE_USHER_IN_TIME = math.floor(42.125)
        NDefines["NGame"].MAX_CUSTOM_COUNTRIES = 1.5 * 2
        NDefines[some_var].NOT_STATIC = nil
        Other.NDefines.NGame.NOT_A_KEY = "no"
        --[[ NDefines.NGame.BAD = 5 ]]
        --[=[ NDefines.NCountry.X = 'x' ]=]
        local msg = 'NDefines.NGame.MY_KEY = 2'
    "#;
    for path in ["common/defines.lua", "common/defines/override.lua"] {
        let ds = check(path, source);
        assert!(ds.is_empty(), "{path} {ds:#?}");
        let ds = check(
            path,
            r#"NDefines.NGame = {
            AGE_USHER_IN_TIME = 2.5,
            ["START_DATE"] = 1444,
            END_DATE = "1444.FOO.12",
            MAX_COLONIAL_NATIONS = "4",
            MAX_CLIENT_STATES = 2147483648,
            GREAT_POWER_FRENZY_WARMUP_MONTHS = 0.0001,
            age_usher_in_time = 12,
        }
        NDefines.BadTable = { A=1, B=2 }
        NDefines.NAI.COMBAT_PIP_IMPORTANCE = false
        NDefines.NFrontend.CAMERA_END_X = 1e45
        NDefines.NGovernment.LEGACY_NATIVES_REFORM_MONARCHY_SPONSOR = 3
        "#,
        );
        assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 2, "{ds:#?}");
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 9, "{ds:#?}");
        assert_eq!(
            ds.iter()
                .filter(|d| d.severity == crate::Severity::Warning)
                .count(),
            4
        );
        assert!(ds.iter().any(|d| d.message.contains("case-sensitive")));
    }
}

#[test]
fn lua_documentation_uses_the_exact_static_key_and_replaces_only_the_leaf() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (n, source) in [
        "NDefines.NGame.START_DATE = '1444.11.11'",
        "NDefines = { NGame = { START_DATE = '1444.11.11' } }",
        "NDefines['NGame'][\"START_DATE\"] = '1444.11.11'",
    ]
    .iter()
    .enumerate()
    {
        let id = open(&mut host, &format!("common/defines/test{n}.lua"), source);
        let snapshot = host.snapshot();
        let pos = source.find("START_DATE").unwrap() as u32;
        let doc = hover(&snapshot, &id, pos + 1).unwrap();
        assert!(
            doc.contents.contains("NDefines.NGame.START_DATE"),
            "{doc:?}"
        );
        assert!(doc.contents.contains("Date string"), "{doc:?}");
        assert!(hover(&snapshot, &id, source.find("1444").unwrap() as u32).is_none());
        let items = complete(&snapshot, &id, pos + 2).items;
        let item = items.iter().find(|it| it.label == "START_DATE").unwrap();
        assert_eq!(item.insert_text, "START_DATE");
        assert_eq!(
            item.replacement_range,
            TextRange::new(pos, pos + 10).unwrap()
        );
        assert!(item.documentation.as_ref().unwrap().contains("Date string"));
    }
    for (n, source) in [
        "-- NDefines.NGame.START_DATE = 1",
        "NDefines[dynamic].START_DATE = 1",
        "NDefines['NGame.START_DATE'] = 1",
        "NDefines.ngame.START_DATE = 1",
        "local msg = 'NDefines.NGame.START_DATE = 1'",
    ]
    .iter()
    .enumerate()
    {
        let id = open(&mut host, &format!("common/defines/skip{n}.lua"), source);
        let snapshot = host.snapshot();
        let pos = source.find("START_DATE").unwrap() as u32 + 2;
        assert!(hover(&snapshot, &id, pos).is_none(), "{source}");
        assert!(complete(&snapshot, &id, pos).items.is_empty(), "{source}");
    }
    let source = "NDefines.NGame.";
    let id = open(&mut host, "common/defines/new.lua", source);
    let items = complete(&host.snapshot(), &id, source.len() as u32).items;
    assert!(items.iter().any(|it| it.label == "START_DATE"));
    assert!(
        items
            .iter()
            .all(|it| it.detail.starts_with("NDefines.NGame."))
    );
}

#[test]
fn lua_defines_coverage_matches_the_six_native_readers_and_paths() {
    let ir = game::eu4::first_party_ir().unwrap();
    let mut names = std::collections::BTreeSet::new();
    for (kind, n) in [
        ("integer", 779),
        ("float", 239),
        ("fixed", 1380),
        ("wide_fixed", 8),
        ("date", 4),
        ("string", 4),
    ] {
        let enum_id = ir.enum_by_name(&format!("lua_define_{kind}")).unwrap();
        let info = ir.enum_info(enum_id);
        assert_eq!(info.rows.len(), n);
        for row in &info.rows {
            let key = ir.strings().resolve(row.spelling);
            assert!(names.insert(key));
            let doc = ir
                .enum_doc(enum_id, key)
                .unwrap_or_else(|| panic!("No note for {key}"));
            assert!(!doc.trim().is_empty(), "{key}");
        }
    }
    assert_eq!(names.len(), 2414);
    let profile = &ir.game.profile;
    for path in [
        "common/defines.lua",
        "common/defines/mod.lua",
        "interface/mod.gui",
        "interface/other/nested.gui",
        "interface/other/sprites.gfx",
        "events/other/nested.txt",
        "map/default.map",
        "map/random/tweaks.lua",
    ] {
        assert!(profile.allows_scan_file(path), "{path}");
    }
    for path in [
        "common/unknown.lua",
        "common/defines/sub/hidden.lua",
        "events/mod.lua",
        "map/not_default.map",
        "map/random/other.lua",
        "map/random/sub/tweaks.lua",
        "common/tradenodes/other/hidden.txt",
    ] {
        assert!(!profile.allows_scan_file(path), "{path}");
    }
}

#[test]
fn gui_distinguishes_prototypes_and_window_children() {
    let ds = check(
        "interface/probe.gui",
        r#"
        default_clicksound = test
        guiTypes = {
            windowType = {
                name = probe
                size = { x = max_resolution y = 300 }
                position = { x = -10 y = 20 }
                click_to_front = yes moveable = 1
                windowType = {
                    name = nested
                    checkboxType = { name = enabled position = { x = 0 y = 0 } }
                    iconType = { name = picture frame = 2 scale = 1.3 }
                }
            }
            eu3dialogtype = { name = dialog fullscreen = no }
            positionType = { name = top position = { x = 20 y = 20 } }
        }
    "#,
    );
    assert!(ds.is_empty(), "{ds:#?}");
    let ds = check(
        "interface/probe.gui",
        r#"
        guiTypes = {
            checkboxType = { name = wrong_level }
            windowType = {
                name = main
                position = { x = max_resolution y = 0 }
                fullscreen = 2
                guiButtonType = { name = broken scale = no }
            }
        }
    "#,
    );
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{ds:#?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 3, "{ds:#?}");
}

#[test]
fn default_map_is_reachable_and_numeric_fields_use_the_loader_types() {
    let ds = check(
        "map/default.map",
        r#"
        width = wrong height = 256 max_provinces = 2048
        canal_definition = { name = custom x = 1 y = bad }
        not_a_map_field = 1
    "#,
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 2, "{ds:#?}");
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{ds:#?}");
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
fn standalone_text_resolves_its_own_first_event_without_leaking_to_the_workspace() {
    let host = eu4_host(game::eu4::bootstrap_rules());
    let snap = host.snapshot();
    let query = |source: &str| {
        crate::text_diagnostics_with_cancellation(
            &snap,
            &text::LogicalPath::parse("events/input.txt").unwrap(),
            source,
            &crate::CancellationToken::new(),
        )
        .unwrap()
    };
    let ds = query("country_event = { id = 00457 } province_event = { id = 457 }");
    assert_eq!(count(&ds, DiagnosticCode::AmbiguousDefinition), 1, "{ds:?}");
    let ds = query("country_event = { id = 4 immediate = { country_event = { id = 457 } } }");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
    let ds = query(
        "country_event = { id = 4 immediate = { country_event = { id = 457 } } } country_event = { id = 00457 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
    assert!(snap.documents().is_empty());
}

#[test]
fn scope_and_tag_union_reports_only_the_scope_problem_for_unavailable_registers() {
    let ds = event("province", "owned_by = PREV_PREV_PREV", "");
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
}

#[test]
fn gui_empty_strings_and_chart_sprites_follow_the_graphics_reader() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let art = DocumentId::new("file:///tmp/interface/parts.gfx");
    let text = concat!(
        "spriteTypes = { PieChartType = { name = GFX_chart size = 10 } }\n",
        "objectTypes = { LineChartType = { name = GFX_line size = { x = 100 y = 20 } } }\n",
        "spriteTypes = { tileSpriteType = { name = GFX_tile } }"
    );
    host.open_document(art.clone(), 1, text.into(), None)
        .unwrap();
    let gui = DocumentId::new("file:///tmp/interface/panel.gui");
    let text = r#"guiTypes = {
        windowType = {
            name = view background = "" horizontalBorder = "" verticalBorder = ""
            iconType = { name = one spriteType = GFX_chart tooltip = "" }
            iconType = { name = two spriteType = GFX_line }
            guiButtonType = { name = go quadTextureSprite = GFX_tile buttonText = "" }
        }
    }"#;
    host.open_document(gui.clone(), 1, text.into(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &gui);
    assert!(ds.is_empty(), "{ds:?}");
    for key in ["GFX_chart", "GFX_line", "GFX_tile"] {
        let targets = definition(&snap, &gui, text.find(key).unwrap() as u32 + 1);
        assert_eq!(targets.len(), 1, "{key}");
        assert_eq!(targets[0].document.as_ref(), Some(&art));
    }
}

#[test]
fn effect_readers_distinguish_tags_scope_registers_and_province_owners() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (dir, name) in [
        ("opinion_modifiers", "sample_opinion"),
        ("cb_types", "sample_cb"),
    ] {
        host.open_document(
            DocumentId::new(format!("file:///tmp/common/{dir}/test.txt")),
            1,
            format!("{name} = {{ }}"),
            None,
        )
        .unwrap();
    }
    let mut effects = |version, scope: &str, script: &str| {
        let id = DocumentId::new(format!("file:///tmp/events/targets{version}.txt"));
        host.open_document(id.clone(), version, format!(
            "{scope}_event = {{ id = {version} hidden = yes is_triggered_only = yes immediate = {{ {script} }} }}"), None).unwrap();
        diagnostics(&host.snapshot(), &id)
    };
    let ds = effects(
        1,
        "province",
        "
        infantry = THIS cawa_infantry = ROOT streltsy_infantry = ROOT
        add_core = THIS change_controller = ROOT
        owner = {
            add_prestige = PREV add_legitimacy = ROOT
            add_meritocracy = THIS set_meritocracy = emperor
            add_devotion = PREV add_horde_unity = ROOT
            change_government = ROOT change_graphical_culture = ROOT
            add_opinion = { who = capital_scope modifier = sample_opinion }
            add_casus_belli = { target = PREV type = sample_cb }
            vassalize = PREV
            adopt_reform_progress = ROOT release = ROOT
            set_capital = ROOT
            streltsy_infantry = ROOT banner_cavalry = CAPITAL
            cawa_infantry = capital_scope
            kill_consort = yes remove_hegemon = yes
        }
    ",
    );
    assert!(
        !ds.iter().any(|d| matches!(
            d.code,
            DiagnosticCode::WrongScope | DiagnosticCode::InvalidValue | DiagnosticCode::UnknownKey
        )),
        "{ds:?}"
    );

    let ds = effects(
        2,
        "country",
        "
        adopt_reform_progress = PREV_PREV
        add_prestige = FROMFROM
        add_legitimacy = capital_scope
        streltsy_infantry = THIS
        add_casus_belli = { target = CAPITAL type = sample_cb }
        capital_scope = { add_prestige = ROOT }
    ",
    );
    assert_eq!(
        count(&ds, DiagnosticCode::WrongScope) + count(&ds, DiagnosticCode::InvalidValue),
        6,
        "{ds:?}"
    );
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
        count(&ds, DiagnosticCode::InvalidValue) + count(&ds, DiagnosticCode::WrongScope),
        4,
        "{ds:?}"
    );
}

#[test]
fn only_removing_province_modifiers_falls_back_to_all_owned_provinces() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (dir, source) in [
        (
            "common/event_modifiers",
            "bonus_mod = { local_tax_modifier = 0.1 }",
        ),
        (
            "common/scripted_effects",
            "remove_bonus = { remove_province_modifier = $which$_mod }",
        ),
    ] {
        host.open_document(
            DocumentId::new(format!("file:///tmp/{dir}/test.txt")),
            1,
            source.into(),
            None,
        )
        .unwrap();
    }
    let id = DocumentId::new("file:///tmp/events/bonus.txt");
    let source = "country_event = { id = 10 is_triggered_only = yes hidden = yes immediate = {
        remove_bonus = { which = bonus }
        remove_province_modifier = bonus_mod
        remove_country_modifier = bonus_mod
        if = { limit = { has_country_modifier = bonus_mod } add_prestige = 1 }
        add_province_modifier = { name = bonus_mod duration = 1 }
        capital_scope = { remove_bonus = { which = bonus }
            add_province_modifier = { name = bonus_mod duration = 1 }
        }
    } }";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code, DiagnosticCode::WrongScope);
    assert_eq!(
        ds[0].range.start(),
        source.find("add_province_modifier").unwrap() as u32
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
        ds.iter().all(|d| d.code == DiagnosticCode::WrongScope
            && d.range.start() >= source.rfind("if =").unwrap() as u32),
        "{ds:?}"
    );
}

#[test]
fn shader_rewrite_precedes_file_lookup_and_does_not_change_texture_paths() {
    let root = temp_root("eu4-shader");
    std::fs::create_dir_all(root.join("gfx/fx")).unwrap();
    std::fs::write(root.join("gfx/fx/arrow.shader"), b"").unwrap();
    std::fs::write(root.join("gfx/fx/wrong.lua"), b"").unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        text::AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let id = DocumentId::new("file:///tmp/interface/shader.gfx");
    let script = r#"objectTypes = {
        arrowType = { name = "a" effect = "gfx/fx/arrow.lua" texture = "gfx/fx/arrow.lua" }
        arrowType = { name = "b" effect = "gfx/fx/wrong.lua" }
        arrowType = { name = "c" effect = "gfx/fx/arrow.shader" }
    }"#;
    host.open_document(id.clone(), 1, script.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(count(&ds, DiagnosticCode::UnknownTexturePath), 2, "{ds:?}");
    assert!(
        ds.iter().any(|d| d.message.contains("gfx/fx/wrong.shader")),
        "{ds:?}"
    );
    let cursor = script.find("arrow.lua").unwrap() as u32;
    let card = crate::hover_card_with_cancellation(&snap, &id, cursor, &CancellationToken::new())
        .unwrap()
        .unwrap();
    assert_eq!(card.asset.unwrap().logical_path, "gfx/fx/arrow.shader");
    assert_eq!(
        snap.game_profile().asset_path("shader", "a.lua.b.lua"),
        "a.shader.b.lua"
    );
    assert_eq!(snap.game_profile().asset_path("shader", "a.LUA"), "a.LUA");
    std::fs::remove_dir_all(root).unwrap();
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
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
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
        !ds.iter().any(|d| matches!(
            d.code,
            DiagnosticCode::InvalidValue
                | DiagnosticCode::WrongScope
                | DiagnosticCode::Cardinality
                | DiagnosticCode::UnknownKey
        )),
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
    let locations = |code| {
        ds.iter()
            .filter(|d| d.code == code)
            .map(|d| &invalid[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>()
    };
    assert_eq!(
        locations(DiagnosticCode::InvalidValue),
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
        locations(DiagnosticCode::WrongScope),
        ["prestige", "development"],
        "{ds:?}"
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
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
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
    for code in [
        DiagnosticCode::UnknownKey,
        DiagnosticCode::InvalidValue,
        DiagnosticCode::Cardinality,
    ] {
        assert_eq!(count(&valid, code), 0, "{valid:?}");
    }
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
        count(&invalid, DiagnosticCode::InvalidValue),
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
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 2, "{ds:?}");
    let warnings: Vec<_> = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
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
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 3, "{ds:?}");
}

#[test]
fn ordinary_localisation_orders_full_values_past_the_preview_limit() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let prefix = "s".repeat(1000);
    let first = DocumentId::new("file:///tmp/localisation/a_l_english.yml");
    let last = DocumentId::new("file:///tmp/localisation/z_l_english.yml");
    for (id, tail) in [(&first, "aaa"), (&last, "zzz")] {
        host.open_document(
            id.clone(),
            1,
            format!("l_english:\n same:0 \"{prefix}{tail}\"\n"),
            None,
        )
        .unwrap();
    }
    let snap = host.snapshot();
    let get = |snap: &AnalysisSnapshot| {
        let candidates = crate::resolution::symbol_candidates_for_hover(
            snap,
            "localisation",
            "same",
            &CancellationToken::new(),
        )
        .unwrap();
        crate::resolution::effective_localisation_candidate(&candidates)
            .unwrap()
            .location
            .document
            .clone()
    };
    assert_eq!(get(&snap), Some(first.clone()));
    host.apply_document_changes(
        &first,
        2,
        &[engine::TextChange::full(format!(
            "l_english:\n same:0 \"{prefix}zzzz\"\n"
        ))],
    )
    .unwrap();
    assert_eq!(get(&host.snapshot()), Some(last));
    assert_eq!(get(&snap), Some(first));
}

#[test]
fn localisation_headers_select_per_entry_before_replace_and_filename() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let ordinary = DocumentId::new("file:///tmp/localisation/a_l_german.yml");
    let replacement = DocumentId::new("file:///tmp/localisation/replace/a_l_english.yml");
    let text = "l_french:\n shared:0 \"AAA\"\nl_english:\n shared:0 \"English\"\n";
    host.open_document(ordinary.clone(), 1, text.to_owned(), None)
        .unwrap();
    host.open_document(
        replacement.clone(),
        1,
        "l_french:\n shared:0 \"Replaced\"\n".to_owned(),
        None,
    )
    .unwrap();
    let winner = |snap: &AnalysisSnapshot| {
        let candidates = crate::resolution::symbol_candidates_for_hover(
            snap,
            "localisation",
            "shared",
            &CancellationToken::new(),
        )
        .unwrap();
        let candidate = crate::resolution::effective_localisation_candidate(&candidates).unwrap();
        let (_, value) = crate::localisation::localisation_preview(snap, candidate).unwrap();
        (candidate.location.document.clone(), value)
    };
    let english = host.snapshot();
    assert_eq!(
        winner(&english),
        (Some(ordinary.clone()), "English".to_owned())
    );
    host.set_preferred_localisation_languages(vec!["french".to_owned()]);
    assert_eq!(
        winner(&host.snapshot()),
        (Some(replacement.clone()), "Replaced".to_owned())
    );
    host.apply_document_changes(
        &replacement,
        2,
        &[engine::TextChange::full("l_german:\n shared:0 \"Gone\"\n")],
    )
    .unwrap();
    assert_eq!(winner(&host.snapshot()), (Some(ordinary), "AAA".to_owned()));
    assert_eq!(winner(&english).1, "English");
}

#[test]
fn duplicate_event_and_replace_localisation_follow_the_visible_directory_listing() {
    use std::fs;
    use text::AbsPath;
    let root = temp_root("eu4-listing");
    let base = root.join("base");
    let project = root.join("mod");
    for dir in [&base, &project] {
        fs::create_dir_all(dir.join("events/00")).unwrap();
        fs::create_dir_all(dir.join("localisation/replace")).unwrap();
    }
    fs::write(
        base.join("events/B.txt"),
        "country_event = { id = demo.01 }",
    )
    .unwrap();
    fs::write(
        project.join("events/00/a.txt"),
        "province_event = { id = demo.1 }",
    )
    .unwrap();
    fs::write(
        base.join("localisation/replace/z_l_english.yml"),
        "l_english:\n demo:0 \"Later\"\n",
    )
    .unwrap();
    fs::write(
        project.join("localisation/replace/a_l_english.yml"),
        "l_english:\n demo:0 \"Earlier\"\n",
    )
    .unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&base),
        ),
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&project),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let id = DocumentId::new("file:///test/events/y.txt");
    let source =
        "province_event = { id = demo.1 immediate = { province_event = { id = demo.001 } } }";
    host.open_document(
        id.clone(),
        1,
        source.to_owned(),
        Some(AbsPath::normalize(&project.join("events/y.txt"))),
    )
    .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(count(&ds, DiagnosticCode::AmbiguousDefinition), 1, "{ds:?}");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
    let pos = source.rfind("demo").unwrap() as u32;
    assert_eq!(
        definition(&snap, &id, pos)[0]
            .path
            .as_ref()
            .unwrap()
            .as_str(),
        "events/B.txt"
    );
    assert_eq!(
        rename(&snap, &id, pos, "demo.2").unwrap_err(),
        RenameError::Ambiguous
    );
    let title =
        crate::localisation_values_by_key(&snap, &["demo"], &CancellationToken::new()).unwrap();
    assert_eq!(title["demo"].1, "Later");
    let data = crate::search::editor_localisations(&snap, &CancellationToken::new()).unwrap();
    assert_eq!(
        data.entries.iter().find(|e| e.active).unwrap().value(),
        "Later"
    );
    // A new unsaved project file with the same logical path hides the base file.
    let high = DocumentId::new("file:///test/events/B.txt");
    host.open_document(
        high.clone(),
        1,
        "province_event = { id = demo.001 }".into(),
        Some(AbsPath::normalize(&project.join("events/B.txt"))),
    )
    .unwrap();
    let changed = host.snapshot();
    let ds = diagnostics(&changed, &id);
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
    assert_eq!(
        definition(&changed, &id, pos)[0].document.as_ref(),
        Some(&high)
    );
    assert!(definition(&snap, &id, pos)[0].document.is_none());
    fs::remove_dir_all(root).unwrap();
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
            .filter(|d| d.code == DiagnosticCode::WrongScope)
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

#[test]
fn ordinary_conversion_centres_need_the_owner_for_owns() {
    let src = "example = { base_conversion_speed = 1 map_icon = GFX_example \
        target_province_weights = { factor = 1 modifier = { factor = 2 \
        FROM = { owns = PREV owner = { owns = 118 } } } } }";
    let ds = check("common/religious_conversions/example.txt", src);
    let mut errors = ds.iter().filter(|d| d.code == DiagnosticCode::WrongScope);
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
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), expected, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 0, "{ds:?}");
    }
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
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{key}: {ds:?}");
    }
    for key in ["Cossacks", "infantry", "cossack"] {
        let ds = event("country", &format!("needs_regiment_type = {key}"), "");
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{key}: {ds:?}");
    }
    let ds = event("province", "needs_regiment_type = cossacks", "");
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 1, "{ds:?}");
}

#[test]
fn map_setup_uses_full_setting_names() {
    for key in ["normal", "historical", "random", "custom"] {
        let ds = event("country", &format!("map_setup = map_setup_{key}"), "");
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
    }
    let ds = event("country", "map_setup = normal", "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
}

#[test]
fn investment_allow_checks_the_province_in_this_and_the_investor_in_root() {
    let ds = check(
        "common/tradecompany_investments/example.txt",
        "example = { allow = { is_city = yes ROOT = { is_at_war = yes is_city = yes } } }",
    );
    assert_eq!(count(&ds, DiagnosticCode::WrongScope), 1, "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::WrongScope && d.message.contains("is_city")),
        "{ds:?}"
    );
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
            ds.iter().all(|d| !matches!(
                d.code,
                DiagnosticCode::InvalidValue
                    | DiagnosticCode::WrongScope
                    | DiagnosticCode::UnknownKey
                    | DiagnosticCode::Cardinality
            )),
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
        assert_eq!(count(&ds, DiagnosticCode::WrongScope), n, "{outer} {ds:?}");
    }
    for (outer, key) in [("province", "trade_node"), ("country", "home_trade_node")] {
        for value in ["ROOT", "123", "named_node"] {
            let ds = event(outer, &format!("{key} = {value}"), "");
            assert_eq!(
                count(&ds, DiagnosticCode::InvalidValue),
                1,
                "{key} {value} {ds:?}"
            );
        }
    }
}

#[test]
fn outgoing_references_use_the_exact_node_name_and_database_order() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let add = |host: &mut engine::AnalysisHost, file: &str, text: &str| {
        let id = DocumentId::new(format!("file:///tmp/common/tradenodes/{file}.txt"));
        host.open_document(id.clone(), 1, text.to_owned(), None)
            .unwrap();
        id
    };
    // Open in reverse order to exercise the reader's directory order.
    let last = add(
        &mut host,
        "z",
        "terminal = { location = 12 members = { 12 } }",
    );
    let source = "Middle = { location = 11 members = { 11 } \
        outgoing = { name = terminal control = { 0 0 } } \
        outgoing = { name = first control = { 0 0 } } } \
        late = { location = 14 members = { 14 } \
        outgoing = { name = Middle control = { 0 0 } } \
        outgoing = { name = middle control = { 0 0 } } }";
    let mid = add(&mut host, "m", source);
    let first = add(
        &mut host,
        "a",
        "first = { location = 10 members = { 10 } outgoing = { name = Middle control = { 0 0 } } }",
    );
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &mid);
    let warnings = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
        .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(warnings, ["first", "Middle"], "{ds:?}");
    assert_eq!(
        count(
            &diagnostics(&snap, &first),
            DiagnosticCode::LoadTimeReference
        ),
        0
    );
    assert!(definition(&snap, &mid, source.find("middle").unwrap() as u32).is_empty());
    assert_eq!(
        definition(&snap, &mid, source.find("terminal").unwrap() as u32)[0]
            .document
            .as_ref(),
        Some(&last)
    );
    let ds = check(
        "common/tradenodes/local.txt",
        "up = { location = 1 members = { 1 } outgoing = { name = down control = { 1 2 } } } down = { location = 2 members = { 2 } }",
    );
    assert_eq!(count(&ds, DiagnosticCode::LoadTimeReference), 0);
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
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{ds:?}");
    assert!(
        ds.iter().any(|d| d.message.contains("literal IDs below 2")),
        "{ds:?}"
    );
    let pos = script.find("2 policy").unwrap() as u32;
    assert_eq!(definition(&snap, &id, pos)[0].document.as_ref(), Some(&map));
}

#[test]
fn duplicate_node_members_ignore_locations_and_routes_but_track_earlier_files() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let earlier = DocumentId::new("file:///tmp/common/tradenodes/a.txt");
    let later = DocumentId::new("file:///tmp/common/tradenodes/b.txt");
    let source = "B = { location = 2 members = { 2 3 3 1 } color = { 0.8 0.1 1.0 } } C = { location = 4 members = { 4 2 } }";
    host.open_document(later.clone(), 1, source.to_owned(), None)
        .unwrap();
    host.open_document(earlier.clone(),1,
        "A = { location = 1 members = { 1 } outgoing = { name = B path = { 1 2 3 4 } control = { 5 6 } } }".to_owned(),None).unwrap();
    let check_members = |snapshot: &engine::AnalysisSnapshot, expected: &[&str]| {
        let ds = diagnostics(snapshot, &later);
        let hits = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
            .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(hits, expected, "{ds:?}");
        assert!(
            ds.iter()
                .all(|d| d.code != DiagnosticCode::InvalidValue || !d.message.contains("0.8")),
            "{ds:?}"
        );
    };
    check_members(&host.snapshot(), &["3", "1", "2"]);
    host.apply_document_changes(
        &earlier,
        2,
        &[engine::TextChange::full(
            "A = { location = 9 members = { 9 } }",
        )],
    )
    .unwrap();
    check_members(&host.snapshot(), &["3", "2"]);
}

#[test]
fn asset_readers_resolve_nested_entities_and_sound_definitions_by_domain() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let sound = DocumentId::new("file:///tmp/sound/units/common.asset");
    let audio = "sound = { name = drum file = drum.wav volume = 0.2 always_load = no }
        falloff = { name = near type = logarithmic max_distance = 12 }
        soundeffect = { name = hit falloff = near max_audible_behaviour = silent
            sounds = { sound = drum weighted_sound = { sound = drum weight = 2 } } }";
    host.open_document(sound.clone(), 1, audio.to_owned(), None)
        .unwrap();
    let gfx = DocumentId::new("file:///tmp/gfx/entities/units/common.asset");
    let script = "animation = { name = walk file = walk.anim }
        entity = { name = base pdxmesh = helmet }
        entity = { name = soldier clone = base scale = 0.75
          attach = { name = helmet hand_node = hand }
          state = { name = walk animation = walk time_offset = { 0 1 }
            event = { time = 0.5 sound = { soundeffect = hit stop_on_state_change = yes } } }
        }";
    host.open_document(gfx.clone(), 1, script.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    for id in [&sound, &gfx] {
        let ds = diagnostics(&snap, id);
        assert!(
            ds.iter().all(|d| !matches!(
                d.code,
                DiagnosticCode::UnknownKey
                    | DiagnosticCode::InvalidValue
                    | DiagnosticCode::Cardinality
            )),
            "{ds:?}"
        );
    }
    for (id, src, key, target) in [
        (&sound, audio, "drum", &sound),
        (&gfx, script, "base", &gfx),
        (&gfx, script, "hit", &sound),
    ] {
        let locations = definition(&snap, id, src.rfind(key).unwrap() as u32 + 1);
        assert_eq!(locations.len(), 1, "{key} {locations:?}");
        assert_eq!(locations[0].document.as_ref(), Some(target));
    }
    for (path, script) in [
        (
            "music/sub/audio.asset",
            "sound = { name = test always_load = 3 }",
        ),
        (
            "sound/sub/effect.asset",
            "soundeffect = { name = test max_audible_behaviour = wrong }",
        ),
        (
            "gfx/entities/extra.asset",
            "entity = { name = test state = { event = { time = nope } } }",
        ),
    ] {
        let ds = check(path, script);
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 1, "{path} {ds:?}");
    }
    for (path, script) in [
        ("gfx/extra.asset", "sound = { name = test }"),
        ("sound/extra.asset", "entity = { name = test }"),
    ] {
        let ds = check(path, script);
        assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{path} {ds:?}");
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
fn saved_names_can_use_the_current_province() {
    for scope in ["province", "country"] {
        for kind in ["advisor", "leader", "simple", "unit"] {
            let ds = event(
                scope,
                "",
                &format!(
                    "hidden_effect = {{ set_saved_name = {{ key = my_name type = {kind} }} }}"
                ),
            );
            assert_eq!(count(&ds, DiagnosticCode::WrongScope), 0, "{ds:?}");
            assert_eq!(
                count(&ds, DiagnosticCode::InvalidValue),
                usize::from(kind == "unit"),
                "{ds:?}"
            );
        }
    }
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
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
    let ds = diagnostics(&snap, &event);
    let values = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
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
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");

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
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1, "{ds:?}");
    assert_eq!(errors[0].severity, crate::Severity::Error);
    assert!(errors[0].message.contains("XYZ"), "{ds:?}");
}

#[test]
fn scripted_reference_warnings_belong_to_the_call_that_supplies_the_value() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let triggers = DocumentId::new("file:///tmp/common/scripted_triggers/attributes.txt");
    let definitions = r#"
        literal_attr = { OR = { has_government_attribute = missing_fixed prestige = 1 } }
        check_attr = { has_government_attribute = missing_$estate$ }
        fixed_attr = { literal_attr = yes check_attr = { estate = constant } }
        pass_attr = { check_attr = { estate = $estate$ } }
        pair_attr = { has_government_attribute = missing_$estate$ prestige = $score$ }
        mixed_attr = { pair_attr = { estate = mixed score = $n$ } }
    "#;
    host.open_document(triggers.clone(), 1, definitions.into(), None)
        .unwrap();
    let id = DocumentId::new("file:///tmp/events/attributes.txt");
    let event = r#"
        country_event = { id = 735 hidden = yes is_triggered_only = yes trigger = {
            literal_attr = yes
            fixed_attr = yes
            pass_attr = { estate = caller }
            mixed_attr = { n = 1 }
        } }
    "#;
    host.open_document(id.clone(), 1, event.into(), None)
        .unwrap();
    let snapshot = host.snapshot();
    for (file, text, expected) in [
        (&triggers, definitions, &["missing_fixed", "constant"][..]),
        // The mixed call in the definition still has an unresolved argument.
        // Its expansion is the first place the constant can be checked.
        (&id, event, &["caller", "mixed_attr"][..]),
    ] {
        let ds = diagnostics(&snapshot, file);
        let values = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::InvalidValue)
            .map(|d| {
                assert_eq!(d.severity, crate::Severity::Warning, "{ds:?}");
                &text[d.range.start() as usize..d.range.end() as usize]
            })
            .collect::<Vec<_>>();
        assert_eq!(values, expected, "{ds:?}");
    }
    host.open_document(
        DocumentId::new("file:///tmp/common/government_reforms/attributes.txt"),
        1,
        "reform = { custom_attributes = {
            missing_fixed = yes missing_constant = yes missing_caller = yes missing_mixed = yes
        } }"
        .into(),
        None,
    )
    .unwrap();
    for file in [&triggers, &id] {
        let ds = diagnostics(&host.snapshot(), file);
        assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
    }
}

#[test]
fn scripted_arguments_preserve_the_consuming_fields_severity() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.open_document(DocumentId::new("file:///tmp/common/scripted_triggers/attributes.txt"), 1,
        "optional_attr = { has_government_attribute = missing_$estate$ }\nstrict_attr = { has_government_attribute = missing_$estate$ prestige = $estate$ }".into(), None).unwrap();
    let id = DocumentId::new("file:///tmp/events/attributes.txt");
    host.open_document(id.clone(), 1,
        "country_event = { id = 735 hidden = yes is_triggered_only = yes trigger = { optional_attr = { estate = all } strict_attr = { estate = all } } }".into(), None).unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    for (name, expected) in [
        ("optional_attr", crate::Severity::Warning),
        ("strict_attr", crate::Severity::Error),
    ] {
        let d = ds
            .iter()
            .find(|d| d.code == DiagnosticCode::InvalidValue && d.message.contains(name))
            .unwrap_or_else(|| panic!("{ds:?}"));
        assert_eq!(d.severity, expected, "{ds:?}");
    }
}

#[test]
fn trigger_branches_without_a_limit_warn_once_instead_of_requiring_it() {
    for trigger in [
        "if = { prestige = 10 }",
        "if = { limit = { prestige = 5 } prestige = 10 } else_if = { prestige = 1 }",
    ] {
        let ds = event("country", trigger, "");
        assert_eq!(count(&ds, DiagnosticCode::Cardinality), 0, "{ds:?}");
        assert_eq!(count(&ds, DiagnosticCode::MissingLimit), 1, "{ds:?}");
    }
    let ds = event(
        "country",
        "if = { limit = { prestige = 1 } limit = { prestige = 2 } prestige = 3 }",
        "",
    );
    assert_eq!(count(&ds, DiagnosticCode::Cardinality), 1, "{ds:?}");
}

#[test]
fn personality_chance_accumulates_but_event_goto_is_single() {
    let ds = check(
        "common/ruler_personalities/test.txt",
        "test_personality = { chance = { modifier = { factor = 2 prestige = 10 } } chance = { modifier = { factor = 3 prestige = 20 } } }",
    );
    assert!(!ds.iter().any(|d| d.message.contains("chance")), "{ds:?}");
    let ds = check(
        "events/test.txt",
        "country_event = { id = 735 hidden = yes is_triggered_only = yes goto = capital goto = 123 }",
    );
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::Cardinality && d.message.contains("goto")),
        "{ds:?}"
    );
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
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 0, "{ds:?}");
    let ds = event("country", r#"always = typo is_subject = """#, "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidValue), 2, "{ds:?}");
}

#[test]
fn customizable_text_accumulates_triggers_but_has_one_key() {
    let ds = check(
        "customizable_localization/test.txt",
        "defined_text = { name = test text = { localisation_key = first localisation_key = second trigger = { prestige = 1 } trigger = { stability = 1 } } }",
    );
    assert_eq!(count(&ds, DiagnosticCode::Cardinality), 1, "{ds:?}");
    assert!(
        ds.iter().any(
            |d| d.code == DiagnosticCode::Cardinality && d.message.contains("localisation_key")
        ),
        "{ds:?}"
    );
}

#[test]
fn event_file_nation_condition_can_be_set_again_between_events() {
    let ds = check(
        "events/test.txt",
        r#"
        namespace = first
        normal_or_historical_nations = yes
        country_event = { id = first.1 hidden = yes is_triggered_only = yes }
        namespace = second
        normal_or_historical_nations = no
        country_event = { id = second.1 hidden = yes is_triggered_only = yes }
    "#,
    );
    assert!(
        !ds.iter().any(|d| d.code == DiagnosticCode::Cardinality
            || d.message.contains("normal_or_historical_nations")),
        "{ds:?}"
    );
}
