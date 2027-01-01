//! Register operands are evaluated against the caller, including in short scripts.
use super::*;

#[test]
fn quoted_scope_errors_follow_each_consumed_call_and_keep_direct_operands() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/quoted_scope.txt",
        r#"pc_need_province = { ROOT = { add_base_tax = 1 } }
           pc_set_capital = { set_capital = $VALUE$ }
           pc_splice = { $CODE$ }
           pc_forward = { pc_splice = { CODE = "$TEXT$" } }
           pc_choose = { [[ON] pc_need_province = yes ] }
           pc_two = { [[A] $A$ ] [[B] $B$ ] }"#,
    );
    let text = r#"country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            pc_forward = { TEXT = "
                set_country_flag = \"flag\"
                pc_need_province = yes
                if = { limit = { always = yes } pc_need_province = yes }
                pc_set_capital = { VALUE = ROOT }
            " }
            pc_two = { A = "add_prestige = 1" B = "pc_need_province = yes" }
            pc_choose = { ON = yes }
            tooltip = { pc_splice = { CODE = "pc_need_province = yes" } }
        }
    }"#;
    let file = open(&mut host, "events/quoted_scope.txt", text);
    let ds = diagnostics(&host.snapshot(), &file);
    let actual = ds
        .iter()
        .filter(|d| {
            matches!(
                d.code,
                DiagnosticCode::InvalidContext | DiagnosticCode::InvalidOperand
            )
        })
        .map(|d| (d.range.start() as usize, d.range.len() as usize))
        .collect::<Vec<_>>();
    let mut want = text
        .match_indices("pc_need_province")
        .take(3)
        .map(|(pos, key)| (pos, key.len()))
        .collect::<Vec<_>>();
    for key in ["ROOT", "pc_choose"] {
        want.push((text.find(key).unwrap(), key.len()));
    }
    want.sort();
    assert_eq!(actual, want, "{ds:?}");
}

#[test]
fn a_valid_scope_argument_cannot_fix_an_incompatible_literal_root() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/relay.txt",
        "pc_province_root = { ROOT = { change_province_name = \"Place\" } }
         pc_nested = { pc_province_root = yes }
         pc_relay = { $AT$ = { pc_nested = yes } }",
    );
    // Changing the current scope keeps a country ROOT. The same capital
    // switch is legal when called through the owner of a province ROOT.
    let text = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            pc_relay = { AT = capital_scope }
            pc_relay = { AT = THIS }
        }
    }
    province_event = {
        id = 2 hidden = yes is_triggered_only = yes
        immediate = {
            owner = { pc_relay = { AT = capital_scope } }
            pc_relay = { AT = capital_scope }
        }
    }";
    let file = open(&mut host, "events/relay.txt", text);
    let ds = diagnostics(&host.snapshot(), &file);
    let mut expected = text.match_indices("pc_relay").take(2).collect::<Vec<_>>();
    expected.push((text.rfind("capital_scope").unwrap(), "capital_scope"));
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (start, token)) in ds.iter().zip(expected) {
        assert_eq!(d.code, DiagnosticCode::InvalidContext, "{d:?}");
        assert_eq!(d.range.start() as usize, start, "{d:?}");
        assert_eq!(d.range.len() as usize, token.len(), "{d:?}");
        let rejected = if token == "pc_relay" {
            "change_province_name"
        } else {
            "capital_scope"
        };
        assert!(d.message.contains(rejected), "{d:?}");
    }
}

#[test]
fn text_diagnostics_attribute_empty_contracts_to_the_effective_definition() {
    use text::{AbsPath, LogicalPath};

    let root = temp_root("contract-owner");
    let path = LogicalPath::parse("common/scripted_effects/override.txt").unwrap();
    let conflict = "seize = { set_capital = ROOT ROOT = { add_prestige = 1 } }";
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let mut roots = Vec::new();
    for (order, layer, kind, body) in [
        (
            0,
            "base",
            SourceRootKind::Vanilla,
            "seize = { add_prestige = 1 }",
        ),
        (1, "mod", SourceRootKind::Project, conflict),
    ] {
        let directory = root.join(layer);
        let file = directory.join(path.as_str());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
        roots.push(SourceRoot::new(
            SourceRootId::new(order),
            kind,
            AbsPath::normalize(&directory),
        ));
    }
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.refresh_source_roots().unwrap();
    let check = |snapshot: &AnalysisSnapshot, text: &str| {
        let ds = crate::text_diagnostics_with_cancellation(
            snapshot,
            &path,
            text,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            ds.iter()
                .filter(|d| d.code == DiagnosticCode::EmptyScopeContract)
                .count(),
            1,
            "{ds:?}"
        );
    };
    check(&host.snapshot(), conflict);
    let overlay = format!("# unsaved\n{conflict}");
    host.open_document(
        DocumentId::new("file:///mod/common/scripted_effects/override.txt"),
        1,
        overlay.clone(),
        Some(AbsPath::normalize(&root.join("mod").join(path.as_str()))),
    )
    .unwrap();
    check(&host.snapshot(), &overlay);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn completion_keeps_compatible_scope_pairs_and_unknown_roots() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/place.txt",
        "pcfx_claim = { add_claim = ROOT }
         pcfx_capital = { set_capital = ROOT }
         pcfx_nation = { ROOT = { add_prestige = 1 } }
         pcfx_impossible = { pcfx_capital = yes pcfx_nation = yes }
         pcfx_if_present = { [[ARG] set_capital = ROOT ] }",
    );
    let source = "country_event = {
        immediate = {
            pcfx_
            capital_scope = { pcfx_ }
            tooltip = { ROOT = { pcfx_ } }
        }
    }
    province_event = { immediate = { owner = { pcfx_ } } }";
    let file = open(&mut host, "events/places.txt", source);
    let script = "unbound = { pcfx_ }
        bounded = { set_capital = ROOT pcfx_ }";
    let open_root = open(&mut host, "common/scripted_effects/empty.txt", script);
    let snapshot = host.snapshot();
    let labels = |file, offset: usize| {
        let mut labels = complete(&snapshot, file, (offset + "pcfx_".len()) as u32)
            .items
            .into_iter()
            .map(|item| item.label)
            .filter(|label| label.starts_with("pcfx_"))
            .collect::<Vec<_>>();
        labels.sort();
        labels
    };
    let mut offsets = source.match_indices("pcfx_").map(|(at, _)| at);
    assert_eq!(
        labels(&file, offsets.next().unwrap()),
        ["pcfx_if_present", "pcfx_impossible", "pcfx_nation"]
    );
    assert_eq!(
        labels(&file, offsets.next().unwrap()),
        [
            "pcfx_claim",
            "pcfx_if_present",
            "pcfx_impossible",
            "pcfx_nation"
        ]
    );
    let province_root = [
        "pcfx_capital",
        "pcfx_claim",
        "pcfx_if_present",
        "pcfx_impossible",
    ];
    assert_eq!(
        labels(&file, offsets.next().unwrap()),
        [
            "pcfx_capital",
            "pcfx_claim",
            "pcfx_if_present",
            "pcfx_impossible",
            "pcfx_nation"
        ]
    );
    assert_eq!(labels(&file, offsets.next().unwrap()), province_root);
    // The same pair is inferred in a definition without any known callers.
    assert_eq!(
        labels(&open_root, script.rfind("pcfx_").unwrap()),
        province_root
    );
    assert_eq!(
        labels(&open_root, script.find("pcfx_").unwrap()),
        [
            "pcfx_capital",
            "pcfx_claim",
            "pcfx_if_present",
            "pcfx_impossible",
            "pcfx_nation"
        ]
    );
}

#[test]
fn expanded_calls_check_the_input_of_a_link_even_when_the_body_accepts_its_output() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/owner.txt",
        "pc_move = {
            owner = { add_prestige = $N$ }
            controller = { add_prestige = 1 }
            owner = { add_prestige = 2 }
            ROOT = { add_base_tax = 1 }
         }
         pc_link = { $LINK$ = { add_prestige = 1 } }",
    );
    let call = "province_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            pc_move = { N = 1 }
            pc_link = { LINK = owner }
            owner = {
                pc_move = { N = 2 }
                pc_link = { LINK = owner }
            }
        }
    }";
    let file = open(&mut host, "events/owner.txt", call);
    let ds = diagnostics(&host.snapshot(), &file);
    let scopes = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidContext)
        .map(|d| d.range.start() as usize)
        .collect::<Vec<_>>();
    let key = call.rfind("pc_move").unwrap();
    assert_eq!(scopes, [key, key, call.rfind("owner").unwrap()], "{ds:?}");
    assert_eq!(ds.len(), 3, "{ds:?}");
    for d in &ds {
        assert!(d.message.contains("`country`"), "{d:?}");
        assert_eq!(d.expected.as_deref(), Some("`province`"));
        assert!(d.fixes.is_empty(), "do not patch a projected token: {d:?}");
    }
    assert_ne!(ds[0].message, ds[1].message);
}

#[test]
fn scope_projection_does_not_cache_sibling_registers_on_a_callee() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/siblings.txt",
        "pc_leaf = { add_prestige = 1 }
         pc_outer = { pc_leaf = yes FROM = { add_prestige = 2 } }",
    );
    let snapshot = host.snapshot();
    let facts = crate::ir::semantic::WorkspaceFacts {
        snapshot: &snapshot,
    };
    let check = |name| {
        hir::template_scope::check_scope(
            snapshot.ir(),
            &facts,
            "scripted_effect",
            name,
            &Default::default(),
            hir::ScopeState::initial(hir::ScopeValue::known_single("country")),
            &mut || Ok::<_, ()>(()),
        )
        .unwrap()
    };
    assert!(!check("pc_outer").coverage.is_known());
    let leaf = check("pc_leaf");
    assert!(leaf.coverage.is_known(), "{leaf:?}");
    assert_eq!(leaf.value, hir::analysis::Validation::Valid);
}

#[test]
fn scope_projection_checks_inserted_script_in_executed_branches_only() {
    use hir::analysis::Validation::{Invalid, Unknown, Valid};
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/standalone.txt",
        "pc_capital = { set_capital = ROOT }
         pc_apply = { tooltip = { $action$ } hidden_effect = { $action$ } }
         pc_then = { $action$ add_prestige = 1 }
         pc_then_bad = { $action$ add_base_tax = 1 }
         pc_forward = { pc_apply = { action = \"$action$\" } }
         pc_info = { tooltip = { $action$ } }
         pc_optional = { [[show] $action$ ] }",
    );
    let snapshot = host.snapshot();
    let facts = crate::ir::semantic::WorkspaceFacts {
        snapshot: &snapshot,
    };
    let check = |name, root, value: Option<&str>| {
        let mut state = hir::ScopeState::initial(hir::ScopeValue::known_single("country"));
        state.root = hir::ScopeValue::known_single(root);
        let mut args = hir::template::BindingInputs::default();
        args.present.insert("action".into());
        if let Some(text) = value {
            args.values.insert("action".into(), text.into());
        }
        hir::template_scope::check_scope(
            snapshot.ir(),
            &facts,
            "scripted_effect",
            name,
            &args,
            state,
            &mut || Ok::<_, ()>(()),
        )
        .unwrap()
        .value
    };
    let action = Some("pc_capital = yes");
    for name in ["pc_apply", "pc_forward", "pc_apply"] {
        assert_eq!(check(name, "country", action), Invalid, "{name}");
        assert_eq!(check(name, "province", action), Valid);
        assert_eq!(check(name, "country", Some("add_prestige = 1")), Valid);
        assert_eq!(check(name, "country", None), Unknown);
    }
    assert_eq!(check("pc_info", "country", action), Valid);
    assert_eq!(check("pc_optional", "country", action), Valid);
    assert_eq!(check("pc_then", "province", action), Valid);
    assert_eq!(check("pc_then_bad", "province", action), Invalid);
    assert_eq!(
        check("pc_then", "country", Some("FROM = { add_prestige = 1 }")),
        Unknown
    );
    assert_eq!(
        check(
            "pc_apply",
            "country",
            Some("event_target:open = { add_base_tax = 1 }")
        ),
        Unknown
    );
}

#[test]
fn inferred_roots_stay_correlated_with_each_entry() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "test_core = { is_state_core = ROOT }
        held = { owned_by = root }
        find_place = { capital_scope = { held = yes test_core = yes } }
        seize = { find_place = yes }
        clash_root = { ROOT = { is_city = yes } ROOT = { is_subject = yes } }
        impossible = { subject_owns = ROOT ROOT = { is_subject = yes } }";
    let file = open(&mut host, "common/scripted_triggers/relation.txt", source);
    let snapshot = host.snapshot();
    let scope = |name| {
        hir::template_scope::entry_scopes(
            snapshot.ir(),
            &crate::ir::semantic::WorkspaceFacts {
                snapshot: &snapshot,
            },
            "scripted_trigger",
            name,
            &mut || Ok::<_, ()>(()),
        )
        .unwrap()
    };
    let core = scope("test_core");
    assert_eq!(core.value.roots_by_entry["country"], ["province"]);
    assert_eq!(
        core.value.roots_by_entry["province"],
        ["province", "country"]
    );
    let outer = scope("seize");
    assert!(outer.coverage.is_known(), "{outer:?}");
    assert_eq!(outer.value.possible, ["country"]);
    assert_eq!(
        outer.value.roots_by_entry["country"],
        ["province", "country"]
    );
    let ds = diagnostics(&snapshot, &file);
    assert_eq!(ds.len(), 2, "{ds:?}");
    for (d, name) in ds.iter().zip(["clash_root", "impossible"]) {
        assert_eq!(d.code, DiagnosticCode::EmptyScopeContract, "{d:?}");
        assert!(d.message.contains("ROOT"));
        assert_eq!(d.range.start(), source.find(name).unwrap() as u32);
    }
    let help = hover(&snapshot, &file, source.find("seize").unwrap() as u32 + 1)
        .unwrap()
        .contents;
    assert!(
        help.contains("Entry scope must be `country`. `ROOT` must be `province` or `country`."),
        "{help}"
    );
}

#[test]
fn nested_root_requirements_refresh_after_edits_and_respect_cancellation() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let inner = open(
        &mut host,
        "common/scripted_effects/inner.txt",
        "inner = { set_capital = ROOT }",
    );
    open(
        &mut host,
        "common/scripted_effects/outer.txt",
        "choose_place = { inner = yes }",
    );
    let text = "country_event = { id = 1 hidden = yes is_triggered_only = yes
        immediate = { choose_place = yes } }";
    let file = open(&mut host, "events/place.txt", text);
    let at = text.find("choose_place").unwrap() as u32;
    let check = |snapshot: &AnalysisSnapshot, expected: &str, allowed: bool| {
        let info = hover(snapshot, &file, at + 1).unwrap().contents;
        assert!(
            info.contains(&format!("`ROOT` must be `{expected}`.")),
            "{info}"
        );
        let result = complete(snapshot, &file, at + 6);
        assert_eq!(
            result.items.iter().any(|i| i.label == "choose_place"),
            allowed
        );
        let ds = diagnostics(snapshot, &file);
        assert_eq!(ds.len(), usize::from(!allowed), "{ds:?}");
        if let Some(d) = ds.first() {
            assert_eq!(d.code, DiagnosticCode::InvalidOperand);
            assert_eq!(d.range.start(), at);
        }
    };
    let original = host.snapshot();
    check(&original, "province", false);
    host.apply_document_changes(
        &inner,
        2,
        &[engine::TextChange {
            range: None,
            text: "inner = { ROOT = { add_prestige = 1 } }".into(),
        }],
    )
    .unwrap();
    let edited = host.snapshot();
    let cancelled = CancellationToken::cancel_after(8);
    assert!(
        crate::template::contracts::root_hover(
            &edited,
            "scripted_effect",
            "choose_place",
            &cancelled,
        )
        .is_err()
    );
    check(&edited, "country", true);
    check(&original, "province", false);
}

#[test]
fn forwarded_guard_is_unresolved_until_its_caller_selects_the_branch() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "gate = { ROOT = { add_prestige = 1 } [[!SKIP] set_capital = ROOT ] }
        relay = { gate = { [[ON] SKIP = yes ] } }
        nested = { relay = { [[FLAG] ON = yes ] } }
        inverse = { gate = { [[!ON] SKIP = yes ] } }
        destination = { set_capital = $ARG$ }
        optional_first = { ROOT = { add_prestige = 1 } destination = { [[ON] ARG = 1 ] ARG = ROOT } }
        display_only = { tooltip = { set_capital = ROOT } ROOT = { add_prestige = 1 } }";
    let owner = open(&mut host, "common/scripted_effects/conditional.txt", source);
    let text = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        immediate = {
            relay = { ON = yes }
            nested = { FLAG = yes }
            inverse = yes
            display_only = yes
            relay = yes
            nested = yes
            inverse = { ON = yes }
        }
    }";
    let file = open(&mut host, "events/conditional.txt", text);
    let snapshot = host.snapshot();
    let ds = diagnostics(&snapshot, &owner);
    assert!(
        ds.iter()
            .all(|d| d.code != DiagnosticCode::EmptyScopeContract),
        "{ds:?}"
    );
    let ds = diagnostics(&snapshot, &file);
    assert_eq!(ds.len(), 3, "{ds:?}");
    for (d, token) in ds.iter().zip(["relay", "nested", "inverse"]) {
        assert_eq!(d.code, DiagnosticCode::InvalidOperand, "{d:?}");
        assert_eq!(d.range.start(), text.rfind(token).unwrap() as u32, "{d:?}");
        assert_eq!(
            &text[d.range.start() as usize..d.range.end() as usize],
            token
        );
    }
}

#[test]
fn scalar_scope_operands_in_single_statement_scripts_follow_the_caller() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_triggers/roots.txt",
        "owns_root = { subject_owns = ROOT }
         state_core = { is_state_core = root }
         held = { owned_by = ROOT }",
    );
    open(
        &mut host,
        "common/scripted_effects/roots.txt",
        "move_to_root = { set_capital = root }
         through_wrapper = { move_to_root = yes }
         move_to_previous = { set_capital = PREV }",
    );
    let src = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        trigger = {
            owns_root = yes
            state_core = yes
            capital_scope = { held = yes state_core = yes }
        }
        immediate = {
            move_to_root = yes
            through_wrapper = yes
            capital_scope = { owner = { move_to_previous = yes } }
        }
    }
    province_event = {
        id = 2 hidden = yes is_triggered_only = yes
        trigger = {
            held = yes state_core = yes
            owner = { owns_root = yes state_core = yes }
        }
        immediate = {
            owner = { move_to_root = yes through_wrapper = yes move_to_previous = yes }
        }
    }";
    let file = open(&mut host, "events/roots.txt", src);
    let ds = diagnostics(&host.snapshot(), &file);
    let expected = [
        ("owns_root", "subject_owns"),
        ("state_core", "is_state_core"),
        ("move_to_root", "set_capital"),
        ("through_wrapper", "set_capital"),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for (d, (name, command)) in ds.iter().zip(expected) {
        assert_eq!(d.code, DiagnosticCode::InvalidOperand, "{d:?}");
        assert_eq!(d.range.start(), src.find(name).unwrap() as u32);
        assert!(d.message.contains(command), "{d:?}");
        assert!(d.message.contains("resolves to `country`"), "{d:?}");
    }
}
