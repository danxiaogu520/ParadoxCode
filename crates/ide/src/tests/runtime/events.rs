use super::*;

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
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 6, "{ds:?}");
    assert_eq!(
        count(&ds, DiagnosticCode::UnresolvedReference) + count(&ds, DiagnosticCode::InvalidValue),
        2,
        "{ds:?}"
    );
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
        .filter(|d| d.code == DiagnosticCode::OutOfRange)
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
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 1, "{ds:?}");
    let call = text.rfind("57").unwrap() as u32;
    assert_eq!(
        definition(&snap, &id, call)[0].range.start() as usize,
        text.find("057").unwrap()
    );
}

#[test]
fn interleaved_event_conflicts_point_to_the_first_selection_for_each_name() {
    let text = "country_event = { id = a.1 }\ncountry_event = { id = b.1 }\n".repeat(12);
    let (host, id) = snapshot(&text);
    let ds = diagnostics(&host.snapshot(), &id);
    let duplicates = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::AmbiguousDefinition)
        .collect::<Vec<_>>();
    assert_eq!(duplicates.len(), 22, "{ds:?}");
    for d in duplicates {
        let key = &text[d.range.start() as usize..d.range.end() as usize];
        assert_eq!(d.related.len(), 1);
        assert_eq!(
            d.related[0].location.range.start() as usize,
            text.find(key).unwrap()
        );
    }
}

#[test]
fn event_references_keep_one_explanation_per_missing_value() {
    let source = (0..40).map(|i| format!(
        "country_event = {{ id = found.{i} title = title.{i} immediate = {{ country_event = {{ id = missing.{i} }} }} }}\n"
    )).collect::<String>();
    let (host, id) = snapshot(&source);
    let ds = diagnostics(&host.snapshot(), &id);
    for (code, prefix) in [
        (DiagnosticCode::UnknownLocalisationKey, "title."),
        (DiagnosticCode::UnresolvedReference, "missing."),
    ] {
        let values = ds
            .iter()
            .filter(|d| d.code == code)
            .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(values.len(), 40, "{ds:?}");
        for (i, value) in values.into_iter().enumerate() {
            assert_eq!(value, format!("{prefix}{i}"));
        }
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
        ds.iter().all(|d| d.code == DiagnosticCode::InvalidContext),
        "{ds:?}"
    );
    let actual: Vec<_> = ds.iter().map(|d| d.range.start() as usize).collect();
    assert_eq!(actual, expected);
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
            count(&ds, DiagnosticCode::InvalidContext),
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
            .filter(|d| d.code == DiagnosticCode::InvalidContext)
            .map(|d| &event[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(wrong, expected, "{i}, {before}: {ds:?}");
    }
}

#[test]
fn event_target_links_inherit_a_straight_line_save_only() {
    let effect =
        "save_event_target_as = peer add_prestige = 1 event_target:peer = { add_base_tax = 1 }";
    let ds = event("country", "", effect);
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 1, "{ds:?}");
    let ds = event(
        "province",
        "",
        "save_event_target_as = peer event_target:peer = { add_base_tax = 1 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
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
        assert_eq!(
            count(&ds, DiagnosticCode::InvalidContext),
            0,
            "{before} {ds:?}"
        );
    }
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
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 1, "{ds:?}");
    let ds = query(
        "country_event = { id = 4 immediate = { country_event = { id = 457 } } } country_event = { id = 00457 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 0, "{ds:?}");
    assert!(snap.documents().is_empty());
}

#[test]
fn event_subtypes_follow_the_active_disk_or_overlay_definition() {
    use text::AbsPath;
    let root = temp_root("event-type-changes");
    let path = root.join("events/targets.txt");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let targets = |wrong_parity| {
        (0..48)
            .map(|i| {
                let kind = if i % 2 == wrong_parity {
                    "province"
                } else {
                    "country"
                };
                format!("{kind}_event = {{ id = ref.{i} hidden = yes }}\n")
            })
            .collect::<String>()
    };
    std::fs::write(&path, targets(1)).unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let caller = DocumentId::new("file:///tmp/events/caller.txt");
    let calls = (0..48)
        .map(|i| format!("country_event = {{ id = ref.{i} }}\n"))
        .collect::<String>();
    let source =
        format!("country_event = {{ id = caller.1 hidden = yes immediate = {{ {calls} }} }}");
    host.open_document(
        caller.clone(),
        1,
        source.clone(),
        Some(AbsPath::normalize(&root.join("events/caller.txt"))),
    )
    .unwrap();
    let check = |snap: &engine::AnalysisSnapshot, parity| {
        let errors = diagnostics(snap, &caller);
        let wrong = errors
            .iter()
            .filter(|d| d.code == DiagnosticCode::UnresolvedReference)
            .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        let expected = (parity..48)
            .step_by(2)
            .map(|i| format!("ref.{i}"))
            .collect::<Vec<_>>();
        assert_eq!(wrong, expected, "{errors:?}");
    };
    let disk = host.snapshot();
    check(&disk, 1);
    let id = DocumentId::new("file:///tmp/events/targets.txt");
    host.open_document(id.clone(), 1, targets(0), Some(AbsPath::normalize(&path)))
        .unwrap();
    let edited = host.snapshot();
    check(&edited, 0);
    check(&disk, 1);
    host.close_document(&id).unwrap();
    check(&host.snapshot(), 1);
    check(&edited, 0);
    std::fs::remove_dir_all(root).unwrap();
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
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 1, "{ds:?}");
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
    assert_eq!(count(&ds, DiagnosticCode::UnresolvedReference), 0, "{ds:?}");
    assert_eq!(
        definition(&changed, &id, pos)[0].document.as_ref(),
        Some(&high)
    );
    assert!(definition(&snap, &id, pos)[0].document.is_none());
    fs::remove_dir_all(root).unwrap();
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
            .any(|d| d.code == DiagnosticCode::DuplicateField && d.message.contains("goto")),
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
        !ds.iter()
            .any(|d| d.code.is_field_count_issue()
                || d.message.contains("normal_or_historical_nations")),
        "{ds:?}"
    );
}
