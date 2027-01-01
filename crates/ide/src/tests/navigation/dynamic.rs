use super::*;

#[test]
fn deferred_definition_bindings_do_not_block_complete_call_rename() {
    let root =
        std::env::temp_dir().join(format!("template-rename-coverage-{}", std::process::id()));
    std::fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    let mut effects = String::from("rename_bool = { set_emperor = $P$ add_prestige = $N$ }\n");
    for depth in 0..40 {
        effects.push_str(&format!(
            "rename_chain{depth} = {{ rename_chain{} = {{ N = $N$ }} }}\n",
            depth + 1
        ));
    }
    effects.push_str("rename_chain40 = { add_prestige = $N$ }\n");
    let path = root.join("common/scripted_effects/owned.txt");
    std::fs::write(&path, &effects).unwrap();
    let mut host = eu4_host(game::eu4::runtime_rules().unwrap());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let text = "country_event = { immediate = { rename_bool = { P = yes N = 2 } } }";
    let id = DocumentId::new("file:///tmp/events/rename-coverage.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    let cursor = text.find("rename_bool").unwrap() as u32;
    let plan = rename(&host.snapshot(), &id, cursor, "changed_bool").unwrap();
    assert_eq!(
        plan.edits.len(),
        2,
        "disk declaration and complete invocation"
    );
    let defs = DocumentId::new(format!("file://{}", path.display()));
    host.open_document(defs, 1, effects, Some(AbsPath::normalize(&path)))
        .unwrap();
    let plan = rename(&host.snapshot(), &id, cursor, "changed_bool").unwrap();
    assert_eq!(
        plan.edits.len(),
        2,
        "overlay declaration retains the same closure"
    );
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            "country_event = { immediate = { rename_bool = { P = } } }",
        )],
    )
    .unwrap();
    assert_eq!(
        rename(&host.snapshot(), &id, cursor, "changed_bool").unwrap_err(),
        RenameError::Incomplete,
        "an actual invocation hole still has incomplete coverage"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn dynamic_calls_resolve_scalar_and_block_forms_with_overlay_priority() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-definition-{nonce}"));
    let definitions_dir = root.join("common/scripted_effects");
    let events_dir = root.join("events");
    fs::create_dir_all(&definitions_dir).expect("definitions directory");
    fs::create_dir_all(&events_dir).expect("events directory");
    let definitions_path = definitions_dir.join("definitions.txt");
    fs::write(&definitions_path, "disk_effect = { add_prestige = 1 }\n").expect("disk definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let definition_id = DocumentId::new("file:///tmp/definitions.txt");
    host.open_document(
        definition_id.clone(),
        1,
        concat!(
            "overlay_effect = { add_prestige = 1 }\n",
            "overlay_block_effect = { add_prestige = 1 }\n",
            "scalar_effect = { add_prestige = $amount$ }\n",
            "pair_effect = { add_prestige = $first$ add_stability = $second$ }\n",
        )
        .to_owned(),
        Some(AbsPath::normalize(&definitions_path.clone())),
    )
    .expect("open definition overlay");
    let use_path = events_dir.join("use.txt");
    let use_id = DocumentId::new("file:///tmp/use.txt");
    let use_text = "country_event = { immediate = { overlay_effect = yes overlay_block_effect = { } scalar_effect = { amount = 25 } pair_effect = { first = 1 second = 2 } disk_effect = yes } }\n";
    host.open_document(
        use_id.clone(),
        1,
        use_text.to_owned(),
        Some(AbsPath::normalize(&use_path)),
    )
    .expect("open use document");

    let snapshot = host.snapshot();
    let results = diagnostics(&snapshot, &use_id);
    assert!(
        !results.iter().any(|item| {
            item.code.is_unknown_name() && item.message.contains("`overlay_effect`")
        })
    );
    assert!(!results.iter().any(|item| {
        item.code.is_unknown_name() && item.message.contains("`overlay_block_effect`")
    }));
    assert!(results.iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`disk_effect`")
    }));

    let overlay_position =
        u32::try_from(use_text.find("overlay_effect = yes").expect("overlay call") + 1)
            .expect("position");
    let locations = definition(&snapshot, &use_id, overlay_position);
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0].document, Some(definition_id.clone()));
    let scalar_position = u32::try_from(
        use_text
            .find("scalar_effect = { amount = 25 }")
            .expect("parameter block call")
            + 1,
    )
    .expect("position");
    assert_eq!(
        definition(&snapshot, &use_id, scalar_position)[0].document,
        Some(definition_id.clone())
    );
    let scalar_hover = hover(&snapshot, &use_id, scalar_position).expect("dynamic signature hover");
    assert!(scalar_hover.contents.contains("#### Template signature"));
    assert!(scalar_hover.contents.contains("named parameter block"));
    assert!(
        scalar_hover
            .contents
            .contains("Required parameters: `amount`")
    );

    let invalid_use_id = DocumentId::new("file:///tmp/events/invalid-use.txt");
    let invalid_use_text = "country_event = { immediate = { overlay_effect = no overlay_effect = yes scalar_effect = 25 pair_effect = yes } }\n";
    host.open_document(invalid_use_id.clone(), 1, invalid_use_text.to_owned(), None)
        .expect("open invalid-value document");
    let invalid_snapshot = host.snapshot();
    let invalid_position = u32::try_from(
        invalid_use_text
            .find("overlay_effect = no")
            .expect("invalid dynamic call")
            + 1,
    )
    .expect("invalid position");
    assert!(definition(&invalid_snapshot, &invalid_use_id, invalid_position).is_empty());
    assert!(references(&invalid_snapshot, &invalid_use_id, invalid_position, true).is_empty());
    assert!(matches!(
        prepare_rename(&invalid_snapshot, &invalid_use_id, invalid_position),
        Err(RenameError::NoSymbol | RenameError::Unresolved)
    ));
    let invalid_pair = u32::try_from(
        invalid_use_text
            .find("pair_effect = yes")
            .expect("invalid pair call")
            + 1,
    )
    .expect("invalid pair position");
    assert!(definition(&invalid_snapshot, &invalid_use_id, invalid_pair).is_empty());
    let invalid_scalar = u32::try_from(
        invalid_use_text
            .find("scalar_effect = 25")
            .expect("invalid scalar parameter call")
            + 1,
    )
    .expect("invalid scalar position");
    assert!(
        definition(&invalid_snapshot, &invalid_use_id, invalid_scalar).is_empty(),
        "parameterized definitions require a named block"
    );
    assert!(
        diagnostics(&invalid_snapshot, &invalid_use_id)
            .iter()
            .any(|item| {
                item.code == DiagnosticCode::MissingArgument
                    && item.message.contains("`scalar_effect`")
                    && item
                        .message
                        .contains("missing required parameter(s): `amount`")
            }),
        "scalar calls of parameterized definitions report missing parameters: {:?}",
        diagnostics(&invalid_snapshot, &invalid_use_id)
    );

    host.close_document(&invalid_use_id)
        .expect("close invalid-value document");
    host.close_document(&definition_id)
        .expect("close definition overlay");
    let restored = host.snapshot();
    let restored_results = diagnostics(&restored, &use_id);
    assert!(restored_results.iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`overlay_effect`")
    }));
    assert!(
        !restored_results
            .iter()
            .any(|item| { item.code.is_unknown_name() && item.message.contains("`disk_effect`") })
    );

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn local_parameter_navigation_stays_within_its_scripted_definition() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-local-params-{nonce}"));
    let directory = root.join("common/scripted_effects");
    fs::create_dir_all(&directory).expect("scripted effect directory");
    let path = directory.join("parameters.txt");
    let text = concat!(
        "first = { value = $Amount$ again = $amount$ same = $amount$ ",
        "[[optional] enabled = yes ] }\n",
        "second = { value = $amount$ }\n",
    );
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let id = DocumentId::new("file:///tmp/parameters.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path.clone())),
    )
    .expect("open parameter document");
    let snapshot = host.snapshot();

    let second_use =
        u32::try_from(text.find("$amount$").expect("second use") + 1).expect("position");
    let first_name = TextRange::new(
        u32::try_from(text.find("amount").expect("first definition")).expect("start"),
        u32::try_from(text.find("amount").expect("first definition") + "amount".len())
            .expect("end"),
    )
    .expect("first name range");
    assert_eq!(definition(&snapshot, &id, second_use)[0].range, first_name);

    let local_references = references(&snapshot, &id, second_use, true);
    assert_eq!(local_references.len(), 2);
    assert!(local_references.iter().all(|location| {
        location.range.end()
            < u32::try_from(text.find("second").expect("second definition")).expect("offset")
    }));

    let optional =
        u32::try_from(text.find("optional").expect("conditional parameter")).expect("offset");
    let hover = hover(&snapshot, &id, optional).expect("parameter hover");
    assert!(hover.contents.starts_with("### parameter `optional`"));
    assert!(hover.contents.contains("parameter `optional`"));
    assert!(hover.contents.contains("Presence: `optional`"));

    let preparation = prepare_rename(&snapshot, &id, second_use).expect("prepare local rename");
    assert_eq!(preparation.placeholder, "amount");
    let rename_plan = rename(&snapshot, &id, second_use, "total").expect("local rename");
    assert_eq!(rename_plan.edits.len(), 2);
    assert!(rename_plan.edits.iter().all(|edit| {
        edit.new_text == "total"
            && edit.location.range.end()
                < u32::try_from(text.find("second").expect("second definition")).expect("offset")
    }));
    assert_eq!(
        rename(&snapshot, &id, optional, "feature")
            .expect("conditional rename")
            .edits
            .len(),
        1
    );
    assert_eq!(
        rename(&snapshot, &id, second_use, "optional"),
        Err(RenameError::Conflict)
    );
    assert_eq!(
        rename(&snapshot, &id, second_use, "$invalid$"),
        Err(RenameError::InvalidName)
    );

    let parameter_symbols = document_symbols(&snapshot, &id)
        .into_iter()
        .filter(|symbol| symbol.kind == "parameter")
        .collect::<Vec<_>>();
    assert_eq!(
        parameter_symbols
            .iter()
            .map(|symbol| symbol.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Amount", "amount", "optional", "amount"]
    );
    assert_ne!(parameter_symbols[0].selection_range, first_name);
    assert_eq!(parameter_symbols[1].selection_range, first_name);
    assert!(
        workspace_symbols(&snapshot, "amount")
            .iter()
            .all(|symbol| symbol.kind != "parameter")
    );

    let second_owner_use =
        u32::try_from(text.rfind("$amount$").expect("second owner use") + 1).expect("position");
    let second_target = definition(&snapshot, &id, second_owner_use);
    assert_eq!(second_target.len(), 1);
    assert!(second_target[0].range.start() > first_name.end());

    let mut read_only = eu4_host(game::eu4::bootstrap_rules());
    read_only.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(2),
        SourceRootKind::Dependency,
        AbsPath::normalize(&root),
    )]));
    let read_only_id = DocumentId::new("file:///tmp/read-only-parameters.txt");
    read_only
        .open_document(
            read_only_id.clone(),
            1,
            text.to_owned(),
            Some(AbsPath::normalize(&path)),
        )
        .expect("open dependency parameter document");
    let read_only_snapshot = read_only.snapshot();
    assert_eq!(
        prepare_rename(&read_only_snapshot, &read_only_id, second_use),
        Err(RenameError::ReadOnly)
    );
    assert_eq!(
        rename(&read_only_snapshot, &read_only_id, second_use, "total"),
        Err(RenameError::ReadOnly)
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn navigation_targets_event_id_inside_event_call_block() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/event-call.txt");
    let text = concat!(
        "country_event = { id = declared.1 }\n",
        "country_event = { id = caller.1 immediate = { ",
        "country_event = { id = declared.1 } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event call");

    let reference_start =
        u32::try_from(text.rfind("declared.1").expect("call id")).expect("reference offset");
    let definition_start =
        u32::try_from(text.find("declared.1").expect("definition id")).expect("definition offset");
    let locations = definition(&host.snapshot(), &id, reference_start + 1);
    assert_eq!(locations.len(), 1, "event call definition: {locations:?}");
    assert_eq!(
        locations[0].range,
        TextRange::new(definition_start, definition_start + 10).expect("definition range")
    );
}

#[test]
fn navigation_targets_event_id_in_an_indexed_definition_from_a_call_block() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-typed-event-index-{nonce}"));
    let events = root.join("events");
    fs::create_dir_all(&events).expect("create event directory");
    let definition_text = "country_event = { id = indexed_call.1 }\n";
    let definition_path = events.join("definitions.txt");
    fs::write(&definition_path, definition_text).expect("write event definition");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan event definition");

    let id = DocumentId::new("file:///tmp/events/use.txt");
    let text = concat!(
        "country_event = { id = caller.1 immediate = { ",
        "country_event = { id = indexed_call.1 } } }\n",
    );
    let position = u32::try_from(text.find("indexed_call.1").expect("event call")).expect("offset");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event call");

    let location = definition(&host.snapshot(), &id, position)
        .into_iter()
        .next()
        .expect("indexed event definition location");
    let name_start = u32::try_from(
        definition_text
            .find("indexed_call.1")
            .expect("definition name"),
    )
    .expect("offset");
    assert_eq!(
        location.range,
        TextRange::new(name_start, name_start + 14).expect("definition name range")
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn older_snapshot_keeps_template_resolution_after_new_definition_revision() {
    let (mut host, _) = snapshot("country_event = { immediate = { retained = { P = 1 } } }");
    let id = DocumentId::new("file:///tmp/common/scripted_effects/snapshot_nav.txt");
    host.open_document(
        id.clone(),
        1,
        "retained = { add_prestige = $P$ }".to_owned(),
        None,
    )
    .unwrap();
    let old = host.snapshot();
    let before =
        crate::semantic::dynamic_definition_summary(&old, "scripted_effect", "retained").unwrap();
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            "retained = { set_country_flag = $P$ }",
        )],
    )
    .unwrap();
    let fresh = crate::semantic::dynamic_definition_summary(
        &host.snapshot(),
        "scripted_effect",
        "retained",
    )
    .unwrap();
    assert_ne!(before.template, fresh.template);
    assert_eq!(
        before.template,
        crate::semantic::dynamic_definition_summary(&old, "scripted_effect", "retained")
            .unwrap()
            .template
    );
}

#[test]
fn inserted_parameter_markers_keep_local_uncertainty_and_independent_errors() {
    let text = "country_event = { trigger = { marker_check = { P = \"$Q$\" } } }";
    let (mut host, id) = snapshot(text);
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_triggers/marker_check.txt"),
        1,
        "marker_check = { AND = { always = $P$ always = wrong } }".to_owned(),
        None,
    )
    .unwrap();
    let analysis = crate::analyze_document(&host.snapshot(), &id).unwrap();
    assert!(
        analysis
            .coverage
            .residuals
            .contains(&hir::analysis::ResidualReason::TextInterpretation),
        "{:?}",
        analysis.coverage
    );
    assert!(
        !analysis
            .diagnostics
            .iter()
            .any(|d| d.message.contains("argument `$Q$`")),
        "{:?}",
        analysis.diagnostics
    );
    assert!(
        analysis
            .diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidBoolean && d.message.contains("always")),
        "{:?}",
        analysis.diagnostics
    );
}

#[test]
fn shared_instance_keeps_two_callers_source_ranges_separate() {
    let text = "country_event = { id = shared.1 immediate = { shared_use = { BODY = \"country_event = { id = shared.1 }\" } shared_use = { BODY = \"country_event = { id = shared.1 }\" } } }";
    let (mut host, id) = snapshot(text);
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/shared_ranges.txt"),
        1,
        "shared_use = { $BODY$ }".to_owned(),
        None,
    )
    .unwrap();
    let input = crate::support::input_for_document(&host.snapshot(), &id).unwrap();
    let hir = input.hir.as_ref().unwrap();
    let calls = hir
        .properties()
        .iter()
        .filter(|p| p.key.as_ref() == "shared_use")
        .collect::<Vec<_>>();
    let view = host.snapshot();
    let token = CancellationToken::new();
    let first = crate::ir::template::analyse_body(&view, hir, calls[0], None, &token)
        .unwrap()
        .unwrap();
    let second = crate::ir::template::analyse_body(&view, hir, calls[1], None, &token)
        .unwrap()
        .unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&first, &second),
        "equal bindings and scope should share semantic work"
    );
    let plan = rename(
        &view,
        &id,
        text.find("shared.1").unwrap() as u32,
        "changed.1",
    )
    .unwrap();
    assert_eq!(plan.edits.len(), 3, "{plan:?}");
    assert!(plan.edits.iter().all(|edit| &text
        [edit.location.range.start() as usize..edit.location.range.end() as usize]
        == "shared.1"));
}

#[test]
fn expanded_script_keeps_named_template_call_navigation_and_rename() {
    let text = "country_event = { id = calls.1 immediate = { call_outer = { BODY = \"call_inner = yes\" } } }";
    let (mut host, id) = snapshot(text);
    let defs = DocumentId::new("file:///tmp/common/scripted_effects/call_nav.txt");
    let declarations = "call_outer = { $BODY$ } call_inner = { add_prestige = 1 }";
    host.open_document(defs.clone(), 1, declarations.to_owned(), None)
        .unwrap();
    let cursor = text.find("call_inner").unwrap() as u32;
    let locations = definition(&host.snapshot(), &id, cursor);
    assert_eq!(locations.len(), 1, "{locations:?}");
    assert_eq!(locations[0].document, Some(defs));
    let plan = rename(&host.snapshot(), &id, cursor, "call_renamed").unwrap();
    assert!(
        plan.edits
            .iter()
            .any(|edit| edit.location.document.as_ref() == Some(&id)
                && edit.location.range.start() == cursor),
        "{plan:?}"
    );
}

#[test]
fn expanded_named_call_key_still_completes_at_its_authored_position() {
    let text = "country_event = { id = calls.1 immediate = { call_outer = { BODY = \"call_inner = yes\" } } }";
    let (mut host, id) = snapshot(text);
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/call_complete.txt"),
        1,
        "call_outer = { $BODY$ } call_inner = { add_prestige = 1 }".to_owned(),
        None,
    )
    .unwrap();
    let cursor = text.find("call_inner").unwrap() as u32 + 6;
    let completion = complete(&host.snapshot(), &id, cursor);
    assert!(
        completion
            .items
            .iter()
            .any(|item| item.label == "call_inner"),
        "{:?}",
        completion.items
    );
}

#[test]
fn forwarded_estate_reference_survives_separate_unknown_text_and_calls() {
    let (mut host, _) = snapshot("country_event = { id = estate_owned.1 }");
    host.open_document(
        DocumentId::new("file:///tmp/common/estates/owned.txt"),
        1,
        "estate_owned = { }".to_owned(),
        None,
    )
    .unwrap();
    host.open_document(DocumentId::new("file:///tmp/common/scripted_effects/estate_owned.txt"), 1,
        "outer_owned = { inner_owned = { ESTATE = $ESTATE$ } if = { limit = { has_country_flag = unknown_$FLAG$ } add_estate_loyalty = { estate = $ESTATE$ loyalty = -10 } } } inner_owned = { change_estate_land_share = { estate = $ESTATE$ share = -5 } }".to_owned(), None).unwrap();
    let source = "country_event = { id = estate_owned.2 immediate = { outer_owned = { ESTATE = estate_owned } } }";
    let id = DocumentId::new("file:///tmp/events/estate_owned.txt");
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .unwrap();
    let position = source.rfind("estate_owned").unwrap() as u32;
    assert_eq!(
        definition(&host.snapshot(), &id, position).len(),
        1,
        "an unrelated unresolved flag cannot erase a proved estate reference"
    );
}

#[test]
fn semantic_instance_survives_caller_edit_and_invalidates_a_negative_symbol_read() {
    let original = "country_event = { id = memo.1 immediate = { memo_outer = { N = 1 EVENT = missing.1 } add_prestige = 2 } }";
    let (mut host, id) = snapshot(original);
    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/memo.txt");
    host.open_document(
        definitions,
        1,
        "memo_outer = { add_prestige = $N$ country_event = { id = $EVENT$ days = 1 } }".to_owned(),
        None,
    )
    .unwrap();
    let analyse = |view: &engine::AnalysisSnapshot| {
        let input = crate::support::input_for_document(view, &id).unwrap();
        let hir = input.hir.as_ref().unwrap();
        let call = hir
            .properties()
            .iter()
            .find(|p| p.key.as_ref() == "memo_outer")
            .unwrap();
        crate::ir::template::analyse_body(view, hir, call, None, &CancellationToken::new())
            .unwrap()
            .unwrap()
    };
    let before = analyse(&host.snapshot());
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            "\n\n".to_owned() + &original.replace("add_prestige = 2", "add_prestige = 300"),
        )],
    )
    .unwrap();
    let after = analyse(&host.snapshot());
    assert!(
        std::sync::Arc::ptr_eq(&before, &after),
        "an unchanged environment and binding must reuse the proved instance"
    );
    assert!(
        after
            .evidence
            .iter()
            .any(|item| item.kind == hir::checking::IssueKind::Value),
        "the missing event must have a rejection witness"
    );
    host.open_document(
        DocumentId::new("file:///tmp/events/new.txt"),
        1,
        "country_event = { id = missing.1 }".to_owned(),
        None,
    )
    .unwrap();
    let view = host.snapshot();
    let resolved = analyse(&view);
    assert!(!std::sync::Arc::ptr_eq(&after, &resolved));
    assert!(
        !resolved
            .evidence
            .iter()
            .any(|item| item.kind == hir::checking::IssueKind::Value),
        "adding a formerly missing event must remove its rejection witness: {:?}",
        resolved.evidence
    );
}

#[test]
fn unresolved_composite_scalar_in_an_earlier_call_does_not_erase_later_script_references() {
    let text = "country_event = { id = scalar_hole.2 immediate = { scalar_outer = { BODY = \"country_event = { id = scalar_hole.1 }\" } } }";
    let (mut host, _) = snapshot("country_event = { id = scalar_hole.1 }");
    host.open_document(DocumentId::new("file:///tmp/common/scripted_effects/scalar_hole.txt"), 1,
        "scalar_outer = { scalar_inner = yes $BODY$ } scalar_inner = { custom_tooltip = OWNED_$OPTIONAL$_END }".to_owned(), None).unwrap();
    let id = DocumentId::new("file:///tmp/events/scalar_hole.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    assert_eq!(
        definition(
            &host.snapshot(),
            &id,
            text.rfind("scalar_hole.1").unwrap() as u32
        )
        .len(),
        1,
        "a scalar composition hole is local to its value context"
    );
}
