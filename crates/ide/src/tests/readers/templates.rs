//! First registration and repeated block specialization in the EU4 script databases.
use super::*;
use crate::Severity;

#[test]
fn crown_land_scripts_share_the_acting_country_as_root() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_triggers/crown.txt",
        "city_check = { $PLACE$ = { is_city = yes } }",
    );
    open(
        &mut host,
        "common/scripted_effects/crown.txt",
        r#"rename_place = { $PLACE$ = { change_province_name = "X" } }
           reward_nation = { $NATION$ = { add_prestige = 1 } }"#,
    );
    let source = r#"interaction = {
        key = seize_land random_seed = random cooldown_months = 60
        trigger = { city_check = { PLACE = ROOT } }
        effect = {
            rename_place = { PLACE = ROOT }
            reward_nation = { NATION = ROOT }
        }
        ai_will_do = { factor = 1 modifier = { factor = 0 city_check = { PLACE = ROOT } } }
    }"#;
    let interaction = open(&mut host, "common/estate_crown_land/crown.txt", source);
    let event = open(
        &mut host,
        "events/province.txt",
        "province_event = {
            id = 1 hidden = yes is_triggered_only = yes
            trigger = { city_check = { PLACE = ROOT } }
            immediate = { owner = { rename_place = { PLACE = ROOT } } }
        }",
    );
    let snapshot = host.snapshot();
    let ds = diagnostics(&snapshot, &interaction);
    let wrong = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext)
        .map(|d| d.range.start())
        .collect::<Vec<_>>();
    let expected = source
        .match_indices("PLACE = ROOT")
        .map(|(offset, _)| (offset + "PLACE = ".len()) as u32)
        .collect::<Vec<_>>();
    assert_eq!(wrong, expected, "{ds:?}");
    let ds = diagnostics(&snapshot, &event);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn same_file_templates_use_the_first_body_and_retain_exact_names() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "award = { add_adm_power = $N$ }
        award = { add_prestige = $OTHER$ }
        Award = { add_prestige = $AMOUNT$ }
        relay = { award = { N = $VALUE$ } }";
    let owner = open(&mut host, "common/scripted_effects/order.txt", source);
    let call = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            award = { N = 1 }
            Award = { AMOUNT = 0.0001 }
            award = { OTHER = 1 }
            relay = { VALUE = 2.5 }
            AWARD = { N = 2 }
        }
    }";
    let file = open(&mut host, "events/registration.txt", call);
    let snapshot = host.snapshot();
    let declarations = diagnostics(&snapshot, &owner);
    assert_eq!(declarations.len(), 1, "{declarations:?}");
    let duplicate = &declarations[0];
    assert_eq!(duplicate.code, DiagnosticCode::AmbiguousDefinition);
    assert_eq!(
        duplicate.range.start(),
        source.find("award = { add_prestige").unwrap() as u32
    );
    assert!(duplicate.message.contains("first definition"));
    assert_eq!(duplicate.related[0].location.range.start(), 0);
    let ds = diagnostics(&snapshot, &file);
    let expected = [
        ("0.0001", DiagnosticCode::ReaderWarning, Severity::Warning),
        ("OTHER", DiagnosticCode::UnknownArgument, Severity::Error),
        ("2.5", DiagnosticCode::InvalidArgument, Severity::Error),
        ("AWARD", DiagnosticCode::UnknownKey, Severity::Error),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (value, code, severity)) in ds.iter().zip(expected) {
        assert_eq!(d.code, code);
        assert_eq!(d.severity, severity);
        assert_eq!(
            &call[d.range.start() as usize..d.range.end() as usize],
            value
        );
    }
    for (name, first) in [("award", 0), ("Award", source.find("Award").unwrap())] {
        let locations = definition(&snapshot, &file, call.find(name).unwrap() as u32 + 1);
        assert_eq!(locations.len(), 1, "{locations:?}");
        assert_eq!(locations[0].range.start(), first as u32);
    }
}

#[test]
fn scope_and_cycle_findings_belong_to_the_registered_body() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = r#"clash = { add_prestige = 1 change_province_name = "X" }
        clash = { add_prestige = 2 }
        loop_back = { loop_back = yes }
        loop_back = { add_prestige = 1 }
        province_name = { change_province_name = "$NAME$" }
        rejected = { add_prestige = 1 province_name = { WRONG = "$TEXT$" } }"#;
    let file = open(&mut host, "common/scripted_effects/contracts.txt", source);
    let ds = diagnostics(&host.snapshot(), &file);
    for (code, first) in [
        (DiagnosticCode::EmptyScopeContract, "clash"),
        (DiagnosticCode::DynamicDefinitionCycle, "loop_back"),
    ] {
        let entries = ds
            .iter()
            .filter(|d| d.code == code)
            .map(|d| d.range.start())
            .collect::<Vec<_>>();
        assert_eq!(entries, [source.find(first).unwrap() as u32], "{ds:?}");
    }
}

#[test]
fn literal_affixes_keep_one_navigable_argument_without_enabling_partial_rename() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let defs = "action_ship = { add_prestige = 1 }
        action_ship_1 = { add_prestige = 2 }
        other_ship = { add_prestige = 3 }
        invoke = { action_$NAME$ = yes }
        preview = { tooltip = { action_$NAME$ = yes } }
        ambiguous = { action_$NAME$ = yes other_$NAME$ = yes }
        split = { action_$NAME$_$INDEX$ = yes }";
    let owner = open(&mut host, "common/scripted_effects/actions.txt", defs);
    let text = "country_event = { immediate = {
        invoke = { NAME = ship }
        preview = { NAME = ship }
        split = { NAME = ship INDEX = 1 }
        ambiguous = { NAME = ship }
    } }";
    let caller = open(&mut host, "events/actions.txt", text);
    let snapshot = host.snapshot();
    let uses = text
        .match_indices("ship")
        .map(|(i, _)| i as u32)
        .collect::<Vec<_>>();
    for &offset in &uses[..2] {
        let found = definition(&snapshot, &caller, offset + 1);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].document.as_ref(), Some(&owner));
        assert_eq!(found[0].range.start(), 0);
        assert_eq!(
            crate::prepare_rename(&snapshot, &caller, offset + 1).unwrap_err(),
            crate::RenameError::Incomplete
        );
    }
    let refs = crate::references(&snapshot, &owner, 1, false);
    assert_eq!(
        refs.iter().map(|r| r.range.start()).collect::<Vec<_>>(),
        uses[..2]
    );
    assert!(definition(&snapshot, &caller, uses[2] + 1).is_empty());
    assert!(definition(&snapshot, &caller, uses[3] + 1).is_empty());
    assert_eq!(
        crate::rename(&snapshot, &owner, 1, "other").unwrap_err(),
        crate::RenameError::Incomplete
    );
}

#[test]
fn mission_references_from_its_declaration_include_the_first_template_body() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "series = { preview_choice = { trigger = { always = yes } } }";
    let mission = open(&mut host, "missions/preview.txt", source);
    let loc = open(
        &mut host,
        "localisation/preview_l_english.yml",
        "l_english:\n preview_choice_title:0 \"Preview\"\n preview_choice_desc:0 \"Description\"\n",
    );
    open(
        &mut host,
        "common/scripted_triggers/preview.txt",
        "check_preview = { has_mission = $MISSION$ }
         check_preview = { always = $IGNORED$ }",
    );
    let script = "country_event = { trigger = { check_preview = { MISSION = preview_choice } } }";
    let caller = open(&mut host, "events/preview.txt", script);
    let snapshot = host.snapshot();
    let declaration = source.find("preview_choice").unwrap() as u32;
    let usage = script.find("preview_choice").unwrap() as u32;
    let targets = definition(&snapshot, &caller, usage + 1);
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(targets[0].document.as_ref(), Some(&mission));
    assert_eq!(targets[0].range.start(), declaration);
    let related = definition(&snapshot, &mission, declaration + 1);
    assert_eq!(related.len(), 1, "{related:?}");
    assert_eq!(related[0].document.as_ref(), Some(&loc));
    for (file, offset) in [(&mission, declaration), (&caller, usage)] {
        let hits = crate::references(&snapshot, file, offset + 1, false);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].document.as_ref(), Some(&caller), "{hits:?}");
        assert_eq!(hits[0].range.start(), usage);
        let all = crate::references(&snapshot, file, offset + 1, true);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all.contains(&targets[0]));
    }
}

#[test]
fn duplicate_trigger_checks_the_winning_signature_through_a_relay() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_triggers/a.txt",
        "branch = { always = $OK$ }
         branch = { prestige = $OTHER$ }
         check = { branch = { OK = $INPUT$ } }",
    );
    let call = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        trigger = { check = { INPUT = yes } check = { INPUT = invalid_bool } }
    }";
    let file = open(&mut host, "events/condition.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code, DiagnosticCode::InvalidArgument);
    assert_eq!(
        ds[0].range.start(),
        call.find("invalid_bool").unwrap() as u32
    );
}

#[test]
fn nested_names_are_validated_before_the_selected_body_is_read() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/forward.txt",
        "reward_A = { add_adm_power = $N$ }
         reward_B = { add_adm_power = $B$ }
         reward_empty = { add_prestige = 1 }
         pick = { reward_$K$ = { N = $V$ } }
         keyed = { reward_A = { $KEY$ = $V$ } }
         relay = { keyed = { KEY = $NAME$ V = $VALUE$ } }
         dropped = { add_adm_power = $B$ reward_$K$ = yes }
         passed = { add_adm_power = $B$ reward_$K$ = { B = $B$ } }
         gated = { [[V] reward_A = { $KEY$ = $V$ } ] }",
    );
    let call = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            pick = { K = A V = 2 }
            pick = { K = B V = 2.5 }
            pick = { K = empty V = 2 }
            relay = { NAME = typo VALUE = 1 }
            relay = { NAME = N VALUE = 1 }
            dropped = { K = B B = 4 }
            dropped = { K = empty B = 4 }
            passed = { K = B B = 4 }
            gated = { KEY = bad }
            gated = { KEY = n V = 5 }
        }
    }";
    let file = open(&mut host, "events/forward.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    let expected = [
        (
            "B",
            DiagnosticCode::UnknownArgument,
            "unexpected parameter `N` of scripted `reward_B`",
        ),
        (
            "empty",
            DiagnosticCode::UnknownArgument,
            "unexpected parameter `N` of scripted `reward_empty`",
        ),
        (
            "typo",
            DiagnosticCode::UnknownArgument,
            "unexpected parameter `typo` of scripted `reward_A`",
        ),
        (
            "dropped",
            DiagnosticCode::MissingArgument,
            "calls `reward_B` without required parameter(s) `B`",
        ),
        (
            "n",
            DiagnosticCode::UnknownArgument,
            "unexpected parameter `n` of scripted `reward_A`",
        ),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (value, code, message)) in ds.iter().zip(expected) {
        assert_eq!(d.code, code, "{ds:?}");
        assert_eq!(
            &call[d.range.start() as usize..d.range.end() as usize],
            value,
            "{ds:?}"
        );
        assert!(d.message.contains(message), "{d:?}");
    }
}

#[test]
fn display_only_effects_compile_named_calls_but_do_not_check_execution_scope() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/display.txt",
        "action_with_ports = { add_adm_power = $AMOUNT$ }
         action_empty = { change_province_name = new_name }
         enable_action = { tooltip = { action_$KIND$ = yes } }
         show_action = { tooltip = { action_$KIND$ = { AMOUNT = 1 } } }",
    );
    let call = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            enable_action = { KIND = with_ports }
            enable_action = { KIND = empty }
            enable_action = { KIND = cosmetic }
            show_action = { KIND = with_ports }
            show_action = { KIND = empty }
        }
    }";
    let file = open(&mut host, "events/display.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    assert_eq!(ds.len(), 2, "{ds:?}");
    assert_eq!(ds[0].code, DiagnosticCode::MissingArgument);
    assert!(
        ds[0]
            .message
            .contains("`action_with_ports` without required parameter(s) `AMOUNT`")
    );
    assert_eq!(ds[1].code, DiagnosticCode::UnknownArgument);
    assert!(
        ds[1]
            .message
            .contains("unexpected parameter `AMOUNT` of scripted `action_empty`")
    );
}

#[test]
fn direct_preview_checks_arguments_but_only_hidden_effect_executes() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/preview.txt",
        "pc_capital = { set_capital = ROOT }
         pc_amount = { add_prestige = $N$ }
         pc_move = { set_capital = $PLACE$ }
         pc_target = { $SCOPE$ = { add_prestige = 1 } }
         pc_forward = { pc_capital = yes add_prestige = $N$ }",
    );
    let call = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            tooltip = {
                pc_capital = yes
                ROOT = {
                    pc_capital = yes add_base_tax = 1
                    pc_target = { SCOPE = owner }
                    pc_move = { PLACE = ROOT }
                }
                pc_forward = { N = 2 }
                pc_amount = yes
                pc_amount = { N = banana }
            }
            hidden_effect = { pc_capital = yes }
        }
    }";
    let file = open(&mut host, "events/preview.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    let scopes = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidOperand)
        .map(|d| d.range.start() as usize)
        .collect::<Vec<_>>();
    assert_eq!(scopes, [call.rfind("pc_capital").unwrap()], "{ds:?}");
    assert_eq!(ds.len(), 3, "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::MissingArgument && d.message.contains("pc_amount")),
        "{ds:?}"
    );
    assert!(
        ds.iter().any(|d| d.code == DiagnosticCode::InvalidArgument
            && d.range.start() as usize == call.find("banana").unwrap()),
        "{ds:?}"
    );
}

#[test]
fn spliced_argument_maps_use_their_final_names_and_payload_spans() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/maps.txt",
        "award = { add_adm_power = $N$ }
         load_map = { award = { $MAP$ } }
         whole = { $SCRIPT$ }",
    );
    let call = r#"country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            load_map = { MAP = "N = 4" }
            load_map = { MAP = "wrong_name = 4" }
            load_map = { MAP = "N = abc" }
            whole = { SCRIPT = "award = yes" }
            whole = { SCRIPT = "award = { N = 4 }" }
        }
    }"#;
    let file = open(&mut host, "events/maps.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    let expected = [
        ("wrong_name", DiagnosticCode::UnknownArgument),
        ("abc", DiagnosticCode::InvalidNumber),
        ("award", DiagnosticCode::MissingArgument),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (value, code)) in ds.iter().zip(expected) {
        assert_eq!(d.code, code, "{ds:?}");
        assert_eq!(
            &call[d.range.start() as usize..d.range.end() as usize],
            value,
            "{ds:?}"
        );
    }
}

#[test]
fn repeated_transparent_effects_can_exhaust_only_the_node_budget() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let block = format!("hidden_effect = {{ {} }} ", "add_adm_power = 1 ".repeat(50));
    let body = block.repeat(400);
    let budget = parser::ScriptParseBudget::default();
    assert!(body.len() < budget.bytes);
    let raw = parser::parse_script_prefix_bounded(&body, budget, &mut || Ok::<(), ()>(())).unwrap();
    assert!(matches!(
        raw.frontier,
        Some((parser::ScriptParseLimit::Nodes, _))
    ));
    let definitions = format!(
        "piece = {{ {block} }}
         all_pieces = {{ {} add_prestige = 0.00$TAIL$ }}",
        "piece = yes ".repeat(400)
    );
    open(&mut host, "common/scripted_effects/nodes.txt", &definitions);
    let call = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = { all_pieces = { TAIL = 1 } all_pieces = { TAIL = 37 } }
    }";
    let file = open(&mut host, "events/nodes.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].range.start(), call.find("37").unwrap() as u32);
    assert_eq!(ds[0].severity, Severity::Warning);
    assert!(ds[0].message.contains("0.0037"));
}

#[test]
fn repeated_template_blocks_preserve_distinct_bindings_and_the_tail() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    // The variable statement changes on every call. Only the while block is
    // invariant. Its required limit and the inner call must still be checked.
    let filler = "x".repeat(18_000);
    let mut script = format!(
        "stable_part = {{ add_prestige = 1 }}
         piece = {{
             hidden_effect = {{
                 add_adm_power = $V$
                 while = {{
                     limit = {{ prestige = 0 }}
                     stable_part = yes
                     #{filler}
                 }}
             }}
         }}
         many = {{\n"
    );
    for i in 1..=64 {
        script.push_str(&format!("piece = {{ V = {i} }}\n"));
    }
    script.push_str("piece = { V = $LAST$ } add_prestige = 0.00$DIGITS$ $SCRIPT$ }");
    open(&mut host, "common/scripted_effects/repeat.txt", &script);
    let call = r#"country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            many = { LAST = 3 DIGITS = 4 SCRIPT = "add_stability = 1" }
            many = { LAST = 2.5 DIGITS = 19 SCRIPT = "add_stability = wrong" }
        }
    }"#;
    let file = open(&mut host, "events/repeat.txt", call);
    let snapshot = host.snapshot();
    let ds = diagnostics(&snapshot, &file);
    assert_eq!(ds.len(), 3, "{ds:?}");
    for (d, (value, code)) in ds.iter().zip([
        ("2.5", DiagnosticCode::InvalidArgument),
        ("19", DiagnosticCode::ReaderWarning),
        ("wrong", DiagnosticCode::InvalidNumber),
    ]) {
        assert_eq!(d.code, code, "{d:?}");
        assert_eq!(
            &call[d.range.start() as usize..d.range.end() as usize],
            value
        );
    }
    assert_eq!(ds[1].severity, Severity::Warning);
    assert!(ds[1].message.contains("0.0019"));
}
