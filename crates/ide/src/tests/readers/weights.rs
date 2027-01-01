//! Time and weight reads across EU4 script directories.
use super::*;

#[test]
fn event_time_uses_the_last_base_assignment_in_source_order() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = open(&mut host, "events/time.txt", "");
    let mut version = 1;
    let mut project = |args: &str| {
        let text = format!("country_event = {{ id = 1 mean_time_to_happen = {{ {args} }} }}");
        let offset = text.find("mean_time_to_happen").unwrap() as u32;
        version += 1;
        host.apply_document_changes(&id, version, &[engine::TextChange::full(text)])
            .unwrap();
        hover(&host.snapshot(), &id, offset).unwrap().contents
    };
    for (args, expected) in [
        ("", "`1`"),
        ("days = 5 months = 2", "`60` from `months = 2`"),
        ("months = 2 days = 5", "`5` from `days = 5`"),
        ("years = 2 years = 3", "`1095` from `years = 3`"),
        ("days = 2 factor = 0.1239", "`0.123`"),
        (
            "factor = 2 months = 5 modifier = { factor = 3 always = yes }",
            "`150` from `months = 5`",
        ),
    ] {
        let h = project(args);
        assert!(
            h.contains(&format!("Base value before modifiers (days) is {expected}")),
            "{args}: {h}"
        );
        assert!(!h.contains("factor = 1"), "{h}");
    }
    for args in [
        "days = 3 years = bad",
        "days = 3 months = 1.5",
        "days = 3 factor = $VALUE$",
        "days = 3 [[USE_YEARS] years = 2 ]",
    ] {
        let h = project(args);
        assert!(!h.contains("Base value before modifiers"), "{args}: {h}");
        assert!(!h.contains("factor = 1"), "{args}: {h}");
    }
}

#[test]
fn repeated_event_flags_keep_bad_inputs_and_single_camera_targets_explain_overwrites() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "country_event = { id = 4
        major = bad major = no exclusive = yes exclusive = no
        is_triggered_only = no is_triggered_only = yes
        fire_only_once = yes fire_only_once = no
        goto = ROOT goto = FROM
        is_mtth_scaled_to_size = 0.1259 is_mtth_scaled_to_size = 2
        immediate = { add_prestige = 2 } immediate = { add_stability = -1 }
        after = { add_stability = 1 } after = { add_prestige = -2 }
        trigger = { always = yes } trigger = { prestige = 10 }
        major_trigger = { always = yes } major_trigger = { prestige = 5 }
        option = {
            highlight = yes highlight = nope highlight = no
            goto = FROM goto = ROOT
            trigger = { always = yes } trigger = { prestige = 1 }
        }
    }";
    let id = open(&mut host, "events/reassign.txt", source);
    let ds = diagnostics(&host.snapshot(), &id);
    let targets = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::DuplicateField)
        .collect::<Vec<_>>();
    assert_eq!(targets.len(), 2, "{ds:?}");
    for (diagnostic, selected) in targets.into_iter().zip(["FROM", "ROOT"]) {
        assert!(
            diagnostic
                .notes
                .iter()
                .any(|note| note.contains(&format!("goto = {selected}"))),
            "{ds:?}"
        );
    }
    let values = ds
        .iter()
        .filter(|d| d.code != DiagnosticCode::DuplicateField)
        .map(|d| {
            assert!(
                matches!(
                    d.code,
                    DiagnosticCode::InvalidBoolean | DiagnosticCode::ReaderWarning
                ),
                "{ds:?}"
            );
            &source[d.range.start() as usize..d.range.end() as usize]
        })
        .collect::<Vec<_>>();
    assert_eq!(values, ["bad", "0.1259", "nope"], "{ds:?}");
    assert!(ds.iter().any(|d| d.message.contains("loses precision")));
}

#[test]
fn base_range_is_checked_after_the_last_conversion_in_the_block() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = open(&mut host, "events/range.txt", "");
    for (version, (args, warning, result)) in [
        ("days = -300", None, "is `-300`"),
        ("days = 1000000", None, "is `1000000`"),
        ("months = 500000 days = 1", None, "is `1`"),
        (
            "days = 1 months = 500000",
            Some("500000"),
            "falls back to `300000`",
        ),
        (
            "factor = -300.001",
            Some("-300.001"),
            "falls back to `300000`",
        ),
        ("years = 2740", Some("2740"), "falls back to `300000`"),
        ("months = 143166", Some("143166"), "wraps to `12.704`"),
    ]
    .into_iter()
    .enumerate()
    {
        let text =
            format!("country_event = {{ id = 1 hidden = yes mean_time_to_happen = {{ {args} }} }}");
        host.apply_document_changes(
            &id,
            version as i64 + 2,
            &[engine::TextChange::full(text.clone())],
        )
        .unwrap();
        let snap = host.snapshot();
        let h = hover(&snap, &id, text.find("mean_time_to_happen").unwrap() as u32)
            .unwrap()
            .contents;
        assert!(h.contains(result), "{args}: {h}");
        let ds = diagnostics(&snap, &id);
        let warnings = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::ReaderWarning)
            .map(|d| {
                assert_eq!(d.severity, crate::Severity::Warning);
                assert!(d.message.contains(result), "{ds:?}");
                &text[d.range.start() as usize..d.range.end() as usize]
            })
            .collect::<Vec<_>>();
        assert_eq!(
            warnings,
            warning.into_iter().collect::<Vec<_>>(),
            "{args}: {ds:?}"
        );
    }
}

#[test]
fn repeated_weight_blocks_share_a_base_only_inside_the_same_parent() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "country_event = { id = 1
        mean_time_to_happen = { months = 60 }
        mean_time_to_happen = { months = 120 }
        mean_time_to_happen = { modifier = { factor = 0.5 prestige = 2 } }
    }
    country_event = { id = 2 mean_time_to_happen = { days = 5 } }
    country_event = { id = 3
        mean_time_to_happen = { years = 1 }
        mean_time_to_happen = { days = $unknown$ }
    }";
    let id = open(&mut host, "events/repeated.txt", source);
    let snap = host.snapshot();
    let mut offsets = source
        .match_indices("mean_time_to_happen")
        .map(|(i, _)| i as u32);
    for expected in [Some(3600), Some(3600), Some(3600), Some(5), None, None] {
        let h = hover(&snap, &id, offsets.next().unwrap()).unwrap().contents;
        if let Some(value) = expected {
            assert!(
                h.contains(&format!("Base value before modifiers (days) is `{value}`")),
                "{h}"
            );
        } else {
            assert!(!h.contains("Base value before modifiers"), "{h}");
        }
    }
}

#[test]
fn option_factor_is_independent_and_modifier_metadata_stays_local() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "localisation/weights_l_english.yml",
        "l_english:\n choice:0 \"Choice\"\n",
    );
    let source = "country_event = {
        id = 1
        mean_time_to_happen = { years = 2 }
        mean_time_to_happen = { months = 1 modifier = {
            potential = { prestige = 1 }
            potential = { always = yes }
            scale = no force_potential = yes factor = 0.5
            NOT = { prestige = 10 }
        } }
        option = { name = choice ai_chance = {
            factor = 0.5 days = 4 modifier = { factor = 2 always = yes }
        } }
    }";
    let id = open(&mut host, "events/weights.txt", source);
    let snapshot = host.snapshot();
    let ds = diagnostics(&snapshot, &id);
    assert!(ds.is_empty(), "{ds:?}");
    let h = hover(&snapshot, &id, source.find("ai_chance").unwrap() as u32)
        .unwrap()
        .contents;
    assert!(h.contains("Base value before modifiers is `4`."), "{h}");
    assert!(
        h.contains("After conditional modifiers, multiply by `0.5`."),
        "{h}"
    );
    let invalid = "province_event = { id = 2 hidden = yes mean_time_to_happen = {
        months = bad months = 1
        modifier = { factor = 2 force_potential = 3 scale = never
            potential = { prestige = 2 } NOT = { force_potential = no }
        }
    } }";
    let id = open(&mut host, "events/invalid-weights.txt", invalid);
    let ds = diagnostics(&host.snapshot(), &id);
    let locations = |codes: &[DiagnosticCode]| {
        ds.iter()
            .filter(|d| codes.contains(&d.code))
            .map(|d| &invalid[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>()
    };
    assert_eq!(
        locations(&[
            DiagnosticCode::InvalidNumber,
            DiagnosticCode::InvalidBoolean
        ]),
        ["bad", "3", "never"],
        "{ds:?}"
    );
    assert_eq!(
        locations(&[DiagnosticCode::InvalidContext]),
        ["prestige"],
        "{ds:?}"
    );
    assert_eq!(
        locations(&[DiagnosticCode::UnknownKey]),
        ["force_potential"],
        "{ds:?}"
    );
}

#[test]
fn independent_weights_share_two_inputs_but_check_the_base_at_each_close() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "country_event = { id = 5
        option = {
            ai_chance = { days = 7 factor = 2 }
            ai_chance = { months = 500000 factor = 1000001 }
            ai_chance = { modifier = { factor = 4 always = yes } }
        }
        option = { ai_chance = { factor = -301 } }
        option = { ai_chance = { days = 4294968 } }
        option = { ai_chance = { months = 500000 } ai_chance = { days = 10 } }
    }";
    let id = open(&mut host, "events/independent.txt", source);
    let snap = host.snapshot();
    let mut offsets = source.match_indices("ai_chance").map(|(i, _)| i as u32);
    for (base, factor) in [
        ("falls back to `300000`", "1000001"),
        ("falls back to `300000`", "1000001"),
        ("falls back to `300000`", "1000001"),
        ("is `1`", "-301"),
        ("wraps to `0.704`", "1"),
        ("is `10`", "1"),
        ("is `10`", "1"),
    ] {
        let h = hover(&snap, &id, offsets.next().unwrap()).unwrap().contents;
        assert!(
            h.contains(&format!("Base value before modifiers {base}")),
            "{h}"
        );
        assert!(
            h.contains(&format!(
                "After conditional modifiers, multiply by `{factor}`."
            )),
            "{h}"
        );
        assert!(!h.contains("Omitted field defaults"), "{h}");
    }
    let ds = diagnostics(&snap, &id);
    let warnings = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::ReaderWarning)
        .map(|d| {
            assert_eq!(d.severity, crate::Severity::Warning);
            assert!(!d.message.contains("multiply by"), "{d:?}");
            &source[d.range.start() as usize..d.range.end() as usize]
        })
        .collect::<Vec<_>>();
    assert_eq!(warnings, ["500000", "4294968", "500000"], "{ds:?}");
}

#[test]
fn unresolved_weight_inputs_never_restore_a_default_or_an_earlier_write() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "country_event = { id = 6
        option = { ai_chance = { years = 2 days = bad factor = 3 } }
        option = { ai_chance = { days = 8 factor = 2 factor = bad } }
        option = { ai_chance = { days = 8 factor = $unknown$ } }
    }";
    let id = open(&mut host, "events/bad-weights.txt", source);
    let snap = host.snapshot();
    for (i, (offset, _)) in source.match_indices("ai_chance").enumerate() {
        let h = hover(&snap, &id, offset as u32).unwrap().contents;
        // A bad literal multiplier leaves the base intact. A substitution
        // can add more assignments, so the whole read remains deferred.
        if i == 1 {
            assert!(h.contains("Base value before modifiers is `8`"), "{h}");
        } else {
            assert!(!h.contains("Base value before modifiers"), "{h}");
        }
        assert!(!h.contains("multiply by"), "{h}");
        assert!(!h.contains("Omitted field defaults"), "{h}");
    }
}

#[test]
fn institutions_start_at_zero_with_province_spread_and_country_ai_conditions() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "sample = {
        history = { development = 1 } can_embrace = { development = 1 } bonus = { }
        embracement_speed = {
            modifier = {
                factor = 0.025 scale = yes force_potential = no
                potential = { development = 10 } owner = { prestige = 1 }
            }
        }
        ai_will_do = { modifier = { factor = 2 prestige = 5 } }
    }";
    let id = open(&mut host, "common/institutions/sample.txt", source);
    let snap = host.snapshot();
    for key in ["embracement_speed", "ai_will_do"] {
        let h = hover(&snap, &id, source.find(key).unwrap() as u32)
            .unwrap()
            .contents;
        assert!(
            h.contains("Base value before modifiers is `0`."),
            "{key}: {h}"
        );
    }
    let ds = diagnostics(&snap, &id);
    assert!(
        !ds.iter().any(|d| d.code.is_unknown_name()
            || d.code.is_scope_error()
            || matches!(
                d.code,
                DiagnosticCode::InvalidNumber | DiagnosticCode::InvalidCombination
            )),
        "{ds:?}"
    );
    let changed = source
        .replace("development = 10", "prestige = 10")
        .replace("prestige = 5", "development = 5");
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(changed.clone())])
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    let invalid = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext)
        .map(|d| &changed[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(invalid, ["prestige", "development"], "{ds:?}");

    let script = "province_event = { id = 2 trigger = { sample = 1 sample = 0.01 } }";
    let id = open(&mut host, "events/institutions.txt", script);
    let ds = diagnostics(&host.snapshot(), &id);
    let bad = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidNumber)
        .map(|d| &script[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(bad, ["0.01"], "{ds:?}");
}

#[test]
fn content_weights_share_the_reader_and_keep_the_calling_scope() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (path, key, source) in [
        (
            "decisions/weight.txt",
            "ai_will_do",
            "country_decisions = { sample = {
            major = no ai_importance = 100
            potential = { prestige = 2 } potential = { stability = 1 }
            allow = { prestige = 3 } allow = { stability = 2 }
            effect = { add_prestige = 1 } effect = { add_prestige = 2 }
            ai_will_do = { factor = 501.25 modifier = { factor = 2 prestige = 1 } }
        } }",
        ),
        (
            "missions/weight.txt",
            "ai_weight",
            "series = { slot = 1 potential = { always = yes }
            sample = { icon = sample_icon trigger = { prestige = 2 } effect = { add_prestige = 1 }
                ai_weight = { months = 1 factor = 501.25 modifier = { factor = 2 prestige = 1 } }
            }
        }",
        ),
        (
            "common/policies/weight.txt",
            "ai_will_do",
            "sample = { monarch_power = ADM potential = { always = yes } allow = { prestige = 0 }
            effect = { add_prestige = 1 } removed_effect = { add_prestige = -1 }
            ai_will_do = { factor = 501.25 modifier = { factor = 2 prestige = 1 } }
        }",
        ),
        (
            "common/government_reforms/weight.txt",
            "ai",
            "sample = { ai = { days = 10 factor = 501.25 modifier = { factor = 2 prestige = 1 } } }",
        ),
    ] {
        let id = open(&mut host, path, source);
        let snapshot = host.snapshot();
        let h = hover(&snapshot, &id, source.find(key).unwrap() as u32)
            .unwrap()
            .contents;
        assert!(
            h.contains("Base value before modifiers is `501.25`."),
            "{path}: {h}"
        );
        let ds = diagnostics(&snapshot, &id);
        assert!(
            !ds.iter().any(|d| d.code.is_unknown_name()
                || d.code.is_field_count_issue()
                || d.code.is_scope_error()
                || d.code.matches("value.*") && !d.message.contains("sample_icon")),
            "{path}: {ds:?}"
        );
    }
    let source = "country_decisions = { bad = {
        major = sometimes ai_will_do = { factor = 1.9999 modifier = { factor = 2 development = 1 } }
    } }";
    let id = open(&mut host, "decisions/invalid.txt", source);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(
        ds.iter()
            .filter(|d| matches!(
                d.code,
                DiagnosticCode::InvalidBoolean | DiagnosticCode::ReaderWarning
            ))
            .count(),
        2,
        "{ds:?}"
    );
    assert!(
        ds.iter()
            .any(|d| d.message.contains("1.999") && d.message.contains("precision")),
        "{ds:?}"
    );
    assert!(
        ds.iter().any(|d| d.code == DiagnosticCode::InvalidContext),
        "{ds:?}"
    );
}

#[test]
fn great_project_tiers_share_duration_and_cost_readers_with_the_builder_in_from() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let mut text = String::from(
        "landmark = {
        start = 1 date = -2500.1.1 type = monument starting_tier = 3
        build_cost = 125.5 can_be_moved = yes move_days_per_unit_distance = 1.25
        time = { years = 2 }
        build_trigger = { always = yes } keep_trigger = { always = yes }
        can_upgrade_trigger = { always = yes } can_use_modifiers_trigger = { always = yes }
    ",
    );
    for tier in 0..=3 {
        text.push_str(&format!(
            "tier_{tier} = {{
            upgrade_time = {{
                months = 1 days = 12
                modifier = {{ factor = 1.025 development = 1 FROM = {{ prestige = 1 }} }}
            }}
            cost_to_upgrade = {{
                factor = 100.25
                modifier = {{ factor = 0.8 ROOT = {{ development = 5 }} FROM = {{ prestige = 2 }} }}
            }}
            on_upgraded = {{ add_base_tax = 1 }}
        }}\n"
        ));
    }
    text.push('}');
    let id = open(&mut host, "common/great_projects/landmark.txt", &text);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert!(
        !ds.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_field_count_issue()
            || d.code.is_scope_error()),
        "{ds:?}"
    );
    for (key, expected, count) in [
        ("time = { years", "(days) is `730`", 1),
        ("upgrade_time", "(days) is `12`", 4),
        ("cost_to_upgrade", "before modifiers is `100.25`", 4),
    ] {
        let offsets = text.match_indices(key).collect::<Vec<_>>();
        assert_eq!(offsets.len(), count);
        for (offset, _) in offsets {
            let h = hover(&snap, &id, offset as u32).unwrap().contents;
            assert!(h.contains(expected), "{key}: {h}");
        }
    }
    let invalid = text
        .replace("starting_tier = 3", "starting_tier = 4")
        .replace("-2500.1.1", "unknown")
        .replace("125.5", "125.5555")
        .replacen("FROM = { prestige", "FROM = { development", 1);
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(invalid.clone())])
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    let ranges = |codes: &[DiagnosticCode]| {
        ds.iter()
            .filter(|d| codes.contains(&d.code))
            .map(|d| &invalid[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ranges(&[
            DiagnosticCode::InvalidDate,
            DiagnosticCode::OutOfRange,
            DiagnosticCode::ReaderWarning
        ]),
        ["unknown", "4", "125.5555"],
        "{ds:?}"
    );
    assert_eq!(
        ranges(&[DiagnosticCode::InvalidContext]),
        ["development"],
        "{ds:?}"
    );
}

#[test]
fn shared_weights_resolve_at_each_entry_point_and_keep_the_caller_scope() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (directory, content) in [
        (
            "advisortypes",
            "chance = { months = 2 } ai_will_do = { months = 2 }",
        ),
        (
            "ages",
            "abilities = { sample_ability = { ai_will_do = { months = 2 } } }",
        ),
        ("ai_personalities", "chance = { months = 2 }"),
        ("buildings", "ai_will_do = { months = 2 }"),
        (
            "church_aspects",
            "cost = 1.5 is_blessing = no ai_will_do = { months = 2 }",
        ),
        ("decrees", "cost = 2.375 ai_will_do = { months = 2 }"),
        ("defender_of_faith", "ai_will_do = { months = 2 }"),
        (
            "disasters",
            "progress = { months = 2 } down_progress = { months = 2 }",
        ),
        (
            "estate_agendas",
            "selection_weight = { factor = 0.125 months = 2 }",
        ),
        ("estate_privileges", "ai_will_do = { months = 2 }"),
        ("estates", "province_independence_weight = { months = 2 }"),
        ("fervor", "ai_will_do = { months = 2 }"),
        (
            "fetishist_cults",
            "default = yes default = no ai_will_do = { months = 2 }",
        ),
        (
            "flagship_modifications",
            "base_modification = no ai_trade_score = { months = 2 } ai_war_score = { months = 2 }",
        ),
        ("golden_bulls", "ai_will_do = { months = 2 }"),
        ("holy_orders", "cost = 10.25 ai_priority = { months = 2 }"),
        (
            "government_mechanics",
            "interactions = { sample_interaction = { ai_chance = { factor = 2 months = 2 } } }",
        ),
        (
            "parliament_issues",
            "chance = { months = 2 } ai_will_do = { months = 2 }",
        ),
        (
            "parliament_bribes",
            "chance = { months = 2 } ai_will_do = { months = 2 }",
        ),
        ("personal_deities", "ai_will_do = { months = 2 }"),
        (
            "religious_reforms",
            "free = no important = no ai_will_do = { months = 2 }",
        ),
        ("state_edicts", "ai_will_do = { months = 2 }"),
        ("tradegoods", "chance = { months = 2 }"),
        (
            "ruler_personalities",
            "chance = { months = 2 } war_priority = { months = 2 }
             ruler_allow = { chance = { months = 2 } }
             consort_allow = { chance = { months = 2 } }
             heir_allow = { chance = { months = 2 } }",
        ),
        (
            "rebel_types",
            "movement_evaluation = { months = 2 } spawn_chance = { months = 2 }",
        ),
    ] {
        let text = format!("sample = {{ {content} }}");
        let id = open(&mut host, &format!("common/{directory}/weight.txt"), &text);
        let snap = host.snapshot();
        for (offset, _) in text.match_indices("months") {
            let key = text[..offset].rfind(" = {").unwrap();
            let h = hover(&snap, &id, key as u32 - 1).unwrap().contents;
            assert!(
                h.contains("Base value before modifiers is `60`"),
                "{directory}: {h}"
            );
        }
        let ds = diagnostics(&snap, &id);
        // These fragments omit the sprite derived from the enclosing definition.
        assert!(
            !ds.iter().any(|d| d.code.is_unknown_name()
                || (d.code == DiagnosticCode::UnresolvedReference && d.range.start() != 0)),
            "{directory}: {ds:?}"
        );
    }

    let text = "test_advisor = { monarch_power = ADM
        chance = { modifier = { factor = 2 development = 1 prestige = 5 } }
        ai_will_do = { modifier = { factor = 3 prestige = 1 development = 5 } }
    }";
    let id = open(&mut host, "common/advisortypes/scopes.txt", text);
    let ds = diagnostics(&host.snapshot(), &id);
    let invalid = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext)
        .map(|d| &text[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(invalid, ["prestige", "development"], "{ds:?}");
}

#[test]
fn disasters_start_at_zero_and_incidents_read_time_in_days() {
    let mut disaster = projections("disasters");
    for key in ["progress", "down_progress"] {
        let h = disaster(key, "modifier = { factor = 0.2 always = yes }");
        assert!(
            h.contains("Base value before modifiers is `0`"),
            "{key}: {h}"
        );
    }
    let mut incident = projections("incidents");
    for (arguments, expected) in [("", 1), ("months = 2 years = 2", 730)] {
        let h = incident("mean_time_to_happen", arguments);
        assert!(
            h.contains(&format!(
                "Base value before modifiers (days) is `{expected}`"
            )),
            "{h}"
        );
    }
}

#[test]
fn independent_factor_is_preserved_in_each_content_directory() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (directory, key) in [
        ("ancestor_personalities", "ai_pick_ancestor"),
        ("federation_advancements", "ai_chance"),
        ("revolution", "target_province_weights"),
    ] {
        let source = format!(
            "ancestor_example_personality = {{
            {key} = {{ factor = 0.625 years = 2 modifier = {{ factor = 0.4 always = yes }} }}
        }}"
        );
        let id = open(&mut host, &format!("common/{directory}/test.txt"), &source);
        let snap = host.snapshot();
        let h = hover(&snap, &id, source.find(key).unwrap() as u32)
            .unwrap()
            .contents;
        assert!(
            h.contains("Base value before modifiers is `730` from `years = 2`.")
                && h.contains("After conditional modifiers, multiply by `0.625`."),
            "{directory}: {h}"
        );
        let ds = diagnostics(&snap, &id);
        assert!(
            !ds.iter()
                .any(|d| d.code.is_value_issue() || d.code.is_unknown_name()),
            "{directory}: {ds:?}"
        );
    }
}

#[test]
fn idea_group_purchase_conditions_do_not_define_an_idea() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "sample_group = {
        free = yes free = no important = no
        trigger = { prestige = 5 }
        can_buy_idea = { prestige = 2 development = 1 }
        ai_will_do = { months = 2 }
        first_idea = { }
        bonus = { }
    }";
    let id = open(&mut host, "common/ideas/purchase.txt", source);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    let wrong = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext)
        .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(wrong, ["development"], "{ds:?}");
    assert!(
        !ds.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_field_count_issue()),
        "{ds:?}"
    );
    let ideas = crate::semantic::effective_workspace_member_names(&snap, "idea");
    assert_eq!(ideas, ["first_idea"]);

    let custom = "group = { item = {
        chance = { factor = 0.5 months = 2 modifier = { factor = 3 prestige = 1 } }
        ai_will_do = { factor = 2 }
    } }";
    let id = open(&mut host, "common/custom_ideas/chance.txt", custom);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    let unknown = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::UnknownKey)
        .map(|d| &custom[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(unknown, ["ai_will_do"], "{ds:?}");
    let h = hover(&snap, &id, custom.find("chance").unwrap() as u32)
        .unwrap()
        .contents;
    assert!(h.contains("Base value before modifiers is `60`"), "{h}");
}

#[test]
fn papal_actions_share_costs_conditions_and_weights_with_custom_keys() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/country_tags/papacy.txt",
        r#"PAP = "countries/Papal.txt""#,
    );
    open(&mut host, "map/positions.txt", "1 = { }");
    open(
        &mut host,
        "localisation/papacy_l_english.yml",
        "l_english:\n war_label:0 \"Crusade\"\n",
    );
    let source = "group = { crusade_name = war_label
        faith = { icon = 1 color = { 1 2 3 } heretic = { }
            papacy = {
                papal_tag = PAP seat_of_papacy = 1 election_cost = 5.125
                bless_monarch = { curia_treasury_cost = 2.25 }
                investigate_heresy = { cost = 2.375 }
                custom_action = {
                    potential = { prestige = 1 }
                    allow = { stability = 1 }
                    cost = 4.5 curia_treasury_cost = 3.125
                    ai_will_do = { months = 2 modifier = { factor = 0.75 prestige = 10 } }
                    effect = { add_prestige = 1 }
                }
            }
        }
    }";
    let id = open(&mut host, "common/religions/papacy.txt", source);
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert!(
        !ds.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_field_count_issue()
            || d.code.is_scope_error()),
        "{ds:?}"
    );
    assert_eq!(
        crate::semantic::effective_workspace_member_names(&snap, "papal_policy"),
        ["bless_monarch", "custom_action", "investigate_heresy"]
    );
    let h = hover(&snap, &id, source.find("ai_will_do").unwrap() as u32)
        .unwrap()
        .contents;
    assert!(h.contains("Base value before modifiers is `60`"), "{h}");
    let suggestions = complete(&snap, &id, source.find("bless_monarch").unwrap() as u32 + 3);
    assert!(
        suggestions
            .items
            .iter()
            .any(|item| item.label == "bless_monarch")
    );
}

#[test]
fn conversion_weights_keep_factor_separate_and_check_each_scalar() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "sample = {
        trading_policy = no
        base_conversion_speed = 0.1239 base_conversion_speed = 0.125
        max_distance = 1.25
        target_province_weights = {
            factor = 0.25 days = 4
            modifier = { factor = 3 development = 1 FROM = { owner = { prestige = 2 } } }
        }
    }";
    let id = open(&mut host, "common/religious_conversions/weight.txt", source);
    let snap = host.snapshot();
    let h = hover(
        &snap,
        &id,
        source.find("target_province_weights").unwrap() as u32,
    )
    .unwrap()
    .contents;
    assert!(h.contains("Base value before modifiers is `4`."), "{h}");
    assert!(
        h.contains("After conditional modifiers, multiply by `0.25`."),
        "{h}"
    );
    let ds = diagnostics(&snap, &id);
    let failures = ds
        .iter()
        .filter(|d| {
            matches!(
                d.code,
                DiagnosticCode::ReaderWarning
                    | DiagnosticCode::UnknownKey
                    | DiagnosticCode::InvalidContext
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1, "{ds:?}");
    let warning = failures[0];
    assert_eq!(warning.severity, crate::Severity::Warning);
    assert!(warning.message.contains("loses precision"), "{ds:?}");
    assert_eq!(
        &source[warning.range.start() as usize..warning.range.end() as usize],
        "0.1239"
    );
}
