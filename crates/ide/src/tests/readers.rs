//! Regression cases from the 1.37.5 reader and execution checks.
use super::support::*;

mod assignments;
mod numeric;
mod scopes;
mod templates;
mod weights;

fn open(host: &mut AnalysisHost, path: &str, text: &str) -> DocumentId {
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(id.clone(), 1, text.into(), None)
        .unwrap();
    id
}

fn projections(directory: &str) -> impl FnMut(&str, &str) -> String {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = open(&mut host, &format!("common/{directory}/probe.txt"), "");
    let mut version = 1;
    move |key, arguments| {
        let text = format!("probe = {{ {key} = {{ {arguments} }} }}");
        let position = text.find(key).unwrap() as u32 + 1;
        version += 1;
        host.apply_document_changes(&id, version, &[engine::TextChange::full(text)])
            .unwrap();
        hover(&host.snapshot(), &id, position).unwrap().contents
    }
}

#[test]
fn threshold_selection_and_direction_use_effective_switches() {
    let mut projection = projections("scripted_triggers");
    for (args, expected) in [
        ("", ">= 0"),
        ("loyalty = 30.5", ">= 30"),
        ("higher_than_influence = no loyalty = 100", ">= 100"),
        (
            "loyalty = 100 higher_than_influence = yes",
            ">= estate influence",
        ),
        (
            "higher_than_influence = yes loyalty = 100 less_than = yes",
            "< estate influence",
        ),
        (
            "higher_than_influence = yes higher_than_influence = no loyalty = 100 loyalty = 0 less_than = yes",
            "< 0",
        ),
    ] {
        let h = projection("estate_loyalty", &format!("estate = all {args}"));
        assert!(h.contains(&format!("`{expected}`")), "{args} {h}");
    }
    let h = projection("estate_loyalty", "estate = all higher_than_influence = yes");
    assert!(!h.contains("loyalty = 0"), "{h}");
    assert!(h.contains("less_than = no"), "{h}");
    for args in [
        "loyalty = $N$",
        "[[BY_INFLUENCE] higher_than_influence = yes ] loyalty = 15",
        "higher_than_influence = invalid",
        "loyalty = 0 loyalty = 101",
    ] {
        let h = projection("estate_loyalty", &format!("estate = all {args}"));
        assert!(!h.contains("Effective comparison"), "{args} {h}");
    }
}

#[test]
fn template_presence_and_first_argument_are_independent_of_scalar_repeat() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_triggers/guarded.txt",
        "guarded = { [[SHOW] estate_loyalty = { estate = all loyalty = $N$ } ] }",
    );
    let text = "country_event = { id = 222 hidden = yes is_triggered_only = yes trigger = {
        guarded = { N = 21.5 }
        guarded = { SHOW = no N = 22.5 }
        guarded = { SHOW = yes N = 23.5 }
        guarded = { SHOW = no N = 24.5 N = 25 }
        guarded = { SHOW = no N = 26 N = 27.5 }
    } }";
    let id = open(&mut host, "events/guarded.txt", text);
    let ds = diagnostics(&host.snapshot(), &id);
    let readings = ds
        .iter()
        .filter(|d| d.message.contains("integer reader uses"))
        .map(|d| &text[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(readings, ["22.5", "23.5", "24.5"], "{ds:?}");
    assert_eq!(
        ds.iter()
            .filter(|d| d.code == DiagnosticCode::DuplicateArgument
                && d.message.contains("provided more than once"))
            .count(),
        2,
        "{ds:?}"
    );
}

#[test]
fn source_variable_overrides_numbers_in_either_order() {
    let mut projection = projections("scripted_effects");
    for name in ["set_variable", "change_variable", "random_variable"] {
        for (args, expected) in [
            ("which = a which = b value = 10", "variable `b`"),
            ("which = a value = 10 which = b", "variable `b`"),
            ("which = a which = b which = c", "variable `c`"),
            ("which = a which = c which = b", "variable `b`"),
            ("which = a value = 6 value = 8", "`8`"),
            ("which = a value = 8 value = 6", "`6`"),
            (
                "which = a which = PREV",
                "the same variable in scope `PREV`",
            ),
            ("which = a which = b which = PREV", "variable `b`"),
            ("which = ROOT which = a value = 3", "`3`"),
            ("a = 7 value = 3", "`3`"),
            ("value = 3 a = 7", "`7`"),
            ("a = -1.2345", "`-1.234`"),
            ("a = 1 which = b", "variable `b`"),
            ("which = a b = 1", "variable `b`"),
        ] {
            let h = projection(name, args);
            assert!(
                h.contains(&format!("operand for `a` is {expected}.")),
                "{name} {args} {h}"
            );
        }
    }
    let h = projection("set_variable", "which = a");
    assert!(
        h.contains("operand for `a` is `0`") && h.contains("value = 0"),
        "{h}"
    );
    for args in ["a = 5", "which = a which = b", "which = a which = ROOT"] {
        let h = projection("set_variable", args);
        assert!(!h.contains("value = 0"), "{args} {h}");
    }
    for (key, args) in [
        ("change_variable", "which = a"),
        ("set_variable", r#"which = "" value = 10"#),
        ("set_variable", "which = a value = bad"),
        ("set_variable", "which = a which = $SRC$ value = 10"),
    ] {
        assert!(!projection(key, args).contains("operand for"));
    }
}

#[test]
fn name_roles_are_shared_by_shorthand_keys_and_values_but_exclude_scopes() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "probe = {
        set_variable = { which = original value = 5 }
        set_variable = { which = ROOT which = dest which = original }
        change_variable = { which = other which = PREV }
        set_variable = { short = 1 which = original }
        random_variable = { which = third original = 10 }
    }";
    let id = open(&mut host, "common/scripted_effects/names.txt", text);
    let snap = host.snapshot();
    let hir = snap.document(&id).unwrap().hir().unwrap();
    let defs = hir
        .definitions()
        .iter()
        .filter(|d| d.kind.as_ref() == "variable")
        .map(|d| d.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(defs, ["original", "dest", "other", "short", "third"]);
    let refs = hir
        .references()
        .iter()
        .filter(|r| r.kind.as_ref() == "variable")
        .collect::<Vec<_>>();
    assert_eq!(refs.len(), 3, "{refs:?}");
    let first = text.find("original").unwrap() as u32;
    for r in refs {
        assert_eq!(r.name, "original");
        let targets = definition(&snap, &id, r.range.start() + 1);
        assert_eq!(targets.len(), 1, "{targets:?}");
        assert_eq!(targets[0].range.start(), first);
    }
    assert_eq!(references(&snap, &id, first + 1, false).len(), 3);
    assert_eq!(
        rename(&snap, &id, first + 1, "renamed")
            .unwrap()
            .edits
            .len(),
        4
    );
    assert!(
        diagnostics(&snap, &id)
            .iter()
            .any(|d| d.code == DiagnosticCode::DuplicateField && d.message.contains("at most 2"))
    );
}

#[test]
fn a_scope_edit_reassigns_the_unedited_name_to_the_correct_slot() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "probe = { set_variable = { which = ROOT which = next value = 7 } }";
    let id = open(&mut host, "common/scripted_effects/edit.txt", text);
    let key = text.find("set_variable").unwrap() as u32 + 1;
    let start = text.find("ROOT").unwrap() as u32;
    let range = TextRange::new(start, start + 4).unwrap();
    let check = |snapshot: &AnalysisSnapshot, dest: &str, input: &str, source: Option<&str>| {
        let hover = hover(snapshot, &id, key).unwrap().contents;
        assert!(
            hover.contains(&format!("operand for `{dest}` is {input}.")),
            "{hover}"
        );
        let hir = snapshot.document(&id).unwrap().hir().unwrap();
        let names = hir
            .definitions()
            .iter()
            .filter(|d| d.kind.as_ref() == "variable")
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, [dest]);
        let refs = hir
            .references()
            .iter()
            .filter(|r| r.kind.as_ref() == "variable")
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(refs, source.into_iter().collect::<Vec<_>>());
    };
    let before = host.snapshot();
    check(&before, "next", "`7`", None);
    host.apply_document_changes(&id, 2, &[engine::TextChange::ranged(range, "dest")])
        .unwrap();
    check(&host.snapshot(), "dest", "variable `next`", Some("next"));
    host.apply_document_changes(&id, 3, &[engine::TextChange::ranged(range, "PREV")])
        .unwrap();
    check(&host.snapshot(), "next", "`7`", None);
    check(&before, "next", "`7`", None);
}

#[test]
fn iterator_fallback_depends_on_the_entry_and_respects_raw_forms() {
    let mut projection = projections("scripted_effects");
    use hir::reader::Sample;
    for (entry, expected) in [
        ("area", "every eligible"),
        ("region", "every eligible"),
        ("random_owned_province", "one object"),
    ] {
        let h = projection(entry, "amount = 2");
        assert!(h.contains(expected), "{entry} {h}");
        assert!(projection(entry, "type = random").contains("one object"));
        assert!(projection(entry, "type = random amount = 4").contains("4 distinct"));
        assert!(
            projection(entry, "amount = 5 type = random_repeating")
                .contains("5 draws with replacement")
        );
        assert!(
            projection(entry, "type = random type = invalid amount = 2")
                .contains("2 distinct draws")
        );
        assert!(
            projection(entry, "type = random type = random_repeating amount = 2")
                .contains("2 draws with replacement")
        );
        assert!(
            !projection(entry, "type = random type = $MODE$ amount = 2").contains("distinct draws")
        );
    }
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "probe = { area = { type = random type = invalid amount = 2 } }";
    let id = open(&mut host, "common/scripted_effects/modes.txt", text);
    let ds = diagnostics(&host.snapshot(), &id);
    assert!(
        ds.iter().any(|d| d.code == DiagnosticCode::InvalidEnum
            && d.range.start() == text.find("invalid").unwrap() as u32),
        "{ds:?}"
    );
    assert!(
        ds.iter().any(|d| d.code == DiagnosticCode::DuplicateField),
        "{ds:?}"
    );
    // Several EU4 effects share a shape but have different executors.
    assert!(
        !projection("random_target_province", "amount = 4").contains("one object if any qualify")
    );
    let sample = Sample::Draw {
        count: 4,
        repeating: false,
    };
    assert_eq!(sample.for_population(0), (0, false));
    assert_eq!(sample.for_population(4), (4, false));
    assert_eq!(sample.for_population(3), (4, true));
    assert_eq!(Sample::All.for_population(4), (4, false));
    assert_eq!(
        Sample::Draw {
            count: 2,
            repeating: true
        }
        .for_population(4),
        (2, true)
    );
}

#[test]
fn export_keeps_alias_order_separate_from_value_and_scope_priority() {
    let mut projection = projections("scripted_effects");
    for (args, expected) in [
        (
            "which = a variable_name = b value = 13",
            "Exports `13` to `b`",
        ),
        (
            "variable_name = b which = a value = 14",
            "Exports `14` to `a`",
        ),
        (
            "which = a value = 12.5 who = FRA with = ENG",
            "ignores both scope arguments",
        ),
        (
            "which = a value = war_exhaustion who = ENG with = FRA",
            "primary input is `ENG`. This value ignores",
        ),
        (
            "which = a value = opinion who = FRA",
            "second input is the original calling scope",
        ),
        (
            "which = a value = opinion who = FRA with = SCO",
            "second input is `SCO`",
        ),
        (
            "which = a value = capital_distance who = FRA with = ENG",
            "second input is `ENG`",
        ),
        (
            "which = a value = modifier:discipline value = prestige",
            "Exports `modifier:discipline`",
        ),
        (
            "which = a value = prestige value = modifier:discipline",
            "Exports `modifier:discipline`",
        ),
        (
            "which = a value = modifier:discipline value = 17",
            "Exports `17`",
        ),
        (
            "which = a value = 17 value = modifier:discipline",
            "Exports `modifier:discipline`",
        ),
    ] {
        let h = projection("export_to_variable", args);
        assert!(h.contains(expected), "{args} {h}");
    }
    for args in [
        "value = trigger_value:prestige value = 17",
        "value = 17 value = trigger_value:prestige",
        "value = $VALUE$",
    ] {
        let h = projection("export_to_variable", &format!("which = a {args}"));
        assert!(!h.contains("Exports `"), "{h}");
    }
}

#[test]
fn form_diagnostics_explain_the_selected_input_without_weakening_constraints() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = open(
        &mut host,
        "common/scripted_effects/inputs.txt",
        "probe = {
        set_variable = { which = b value = 4 }
        set_variable = { which = a value = 10 which = b }
        random_owned_province = { amount = 2 }
    }",
    );
    let ds = diagnostics(&host.snapshot(), &id);
    let forms = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidCombination && d.message.contains("forms"))
        .collect::<Vec<_>>();
    assert_eq!(forms.len(), 2, "{ds:?}");
    for fragment in ["operand for `a` is variable `b`", "one object"] {
        assert!(
            forms
                .iter()
                .any(|d| d.notes.iter().any(|n| n.contains(fragment))),
            "{forms:?}"
        );
    }
}

#[test]
fn switch_order_and_duplicate_checks_are_local_to_a_single_selector() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = "probe = {
        trigger_switch = { yes = { } on_trigger = always no = { } }
        trigger_switch = { on_trigger = religion catholic = { } protestant = { } catholic = { } }
        trigger_switch = { on_trigger = religion catholic = { } }
        trigger_switch = { on_trigger = always on_trigger = always yes = { } yes = { } }
        trigger_switch = { on_trigger = $SELECTOR$ yes = { } yes = { } }
        trigger_switch = { on_trigger = always [[FLAG] yes = { } ] yes = { } }
    }";
    let id = open(&mut host, "common/scripted_effects/switch.txt", source);
    let ds = diagnostics(&host.snapshot(), &id);
    let select = |fragment: &str| {
        ds.iter()
            .filter(|d| d.message.contains(fragment))
            .map(|d| d.range.start())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        select("before the first switch case"),
        [source.find("yes =").unwrap() as u32],
        "{ds:?}"
    );
    assert_eq!(
        select("first match"),
        [source.find("catholic = { } }").unwrap() as u32],
        "{ds:?}"
    );
}

#[test]
fn merging_on_actions_filters_only_incoming_ordinary_ids() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let event_text = "country_event = { id = action.1 } country_event = { id = action.2 }";
    let events = open(&mut host, "events/merge.txt", event_text);
    let text = "on_startup = {
        events = { action.1 action.001 action.2 }
        events = { action.2 }
        random_events = { 10 = action.1 10 = action.1 10 = 0 }
    }
    on_yearly_pulse = { events = { action.2 action.2 } }
    on_startup = { events = { action.1 } }";
    let later = open(&mut host, "common/on_actions/b.txt", text);
    let check = |snapshot: &AnalysisSnapshot, expected: &[&str]| {
        let ds = diagnostics(snapshot, &later);
        let warnings = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
            .map(|d| &text[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(warnings, expected, "{ds:#?}");
        let hir = snapshot.document(&later).unwrap().hir().unwrap();
        assert_eq!(
            hir.references()
                .iter()
                .filter(|r| r.kind.as_ref() == "event")
                .count(),
            9
        );
    };
    check(&host.snapshot(), &["action.1"]);
    let earlier = open(
        &mut host,
        "common/on_actions/a.txt",
        "on_startup = { events = { action.1 action.1 } }",
    );
    let snap = host.snapshot();
    assert!(
        !diagnostics(&snap, &earlier)
            .iter()
            .any(|d| d.code == DiagnosticCode::LoadTimeReference)
    );
    check(&snap, &["action.1", "action.001", "action.2", "action.1"]);
    let first = event_text.find("action.1").unwrap() as u32;
    for offset in [
        text.find("action.001").unwrap(),
        text.rfind("action.1").unwrap(),
    ] {
        let defs = definition(&snap, &later, offset as u32 + 1);
        assert_eq!(defs.len(), 1, "{defs:#?}");
        assert_eq!(defs[0].range.start(), first);
    }
    assert_eq!(references(&snap, &events, first + 1, false).len(), 7);
    assert_eq!(
        rename(&snap, &events, first + 1, "renamed.1")
            .unwrap()
            .edits
            .len(),
        8
    );
    host.apply_document_changes(
        &earlier,
        2,
        &[engine::TextChange::full(
            "on_startup = { random_events = { 10 = action.1 } }",
        )],
    )
    .unwrap();
    check(&host.snapshot(), &["action.001", "action.2", "action.1"]);
    host.apply_document_changes(&earlier, 3, &[engine::TextChange::full("")])
        .unwrap();
    check(&host.snapshot(), &["action.1"]);
}

#[test]
fn merge_checks_follow_the_live_overlay_and_restore_the_disk_definition() {
    use text::AbsPath;
    let root = temp_root("merged-lists");
    let dir = root.join("common/on_actions");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.txt");
    std::fs::write(&path, "on_startup = { events = { merge.1 } }").unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    open(
        &mut host,
        "events/merge.txt",
        "country_event = { id = merge.1 }",
    );
    let later = open(
        &mut host,
        "common/on_actions/b.txt",
        "on_startup = { events = { merge.1 } }",
    );
    let count = |snap: &AnalysisSnapshot| {
        diagnostics(snap, &later)
            .iter()
            .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
            .count()
    };
    assert_eq!(count(&host.snapshot()), 1);
    let overlay = DocumentId::new(format!("file://{}", path.display()));
    host.open_document(
        overlay.clone(),
        1,
        "on_startup = { }".into(),
        Some(AbsPath::normalize(&path)),
    )
    .unwrap();
    assert_eq!(count(&host.snapshot()), 0);
    host.close_document(&overlay).unwrap();
    assert_eq!(count(&host.snapshot()), 1);
    std::fs::remove_dir_all(root).unwrap();
}
