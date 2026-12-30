use super::*;

#[test]
fn synchronous_edits_lower_independent_scripts_once_and_match_prepared_documents() {
    let id = DocumentId::new("file:///single/events/simple.txt");
    let mut sync = eu4_host();
    let mut staged = eu4_host();
    for (version, source) in [
        (
            1,
            "country_event = { id = a.1 immediate = { add_prestige = 1 } }",
        ),
        (2, "country_event = { id = a.2 }"),
        (
            3,
            "country_event = { id = a.2 trigger = { religion = missing_religion } }",
        ),
        (
            4,
            "country_event = { id = a.3 trigger = { religion = missing_religion } }",
        ),
    ] {
        ::index::reset_pipeline_counts();
        if version == 1 {
            sync.open_document(id.clone(), version, source.to_owned(), None)
                .unwrap();
        } else {
            sync.apply_document_changes(&id, version, &[TextChange::full(source)])
                .unwrap();
        }
        let counts = ::index::pipeline_counts();
        if version == 1 {
            staged
                .stage_open_document(id.clone(), version, source.to_owned(), None)
                .unwrap();
        } else {
            staged
                .stage_document_text(&id, version, source.to_owned())
                .unwrap();
        }
        let prepared = staged.snapshot().prepare_document(&id).unwrap();
        assert!(staged.commit_prepared_document(prepared));
        let snapshot = sync.snapshot();
        let hir = snapshot.document(&id).unwrap().hir().unwrap();
        assert_eq!(hir.depends_on_symbol_facts(), version >= 3);
        assert_eq!(Some(hir), staged.snapshot().document(&id).unwrap().hir());
        if version < 3 {
            assert_eq!(counts, (1, 1), "source {source}");
        }
        if version == 4 {
            assert_eq!(counts.0, 0, "a rename keeps the existing syntax structure");
        }
    }
}

#[test]
fn repeated_text_reuses_only_the_base_and_replays_current_definitions() {
    let mut host = eu4_host();
    let owner = DocumentId::new("file:///echo/common/scripted_effects/owner.txt");
    let reader = DocumentId::new("file:///echo/events/reader.txt");
    let source = "country_event = { immediate = { emit = { NAME = old_flag } } }";
    host.open_document(
        owner.clone(),
        1,
        "emit = { set_country_flag = $NAME$ }".into(),
        None,
    )
    .unwrap();
    host.stage_open_document(reader.clone(), 1, source.into(), None)
        .unwrap();
    let first = host.snapshot().prepare_document(&reader).unwrap();
    let base = first.document.hir_handle().unwrap();
    assert!(base.depends_on_symbol_facts());
    assert!(host.commit_prepared_document(first));
    let old = host.snapshot();
    host.stage_document_text(&reader, 2, source.into()).unwrap();
    assert!(
        host.snapshot()
            .document(&reader)
            .unwrap()
            .parsed()
            .is_none()
    );
    let second = host.snapshot().prepare_document(&reader).unwrap();
    assert!(Arc::ptr_eq(&base, &second.document.hir_handle().unwrap()));
    host.stage_document_text(&reader, 3, "country_event = { }".into())
        .unwrap();
    host.stage_document_text(&reader, 4, source.into()).unwrap();
    assert!(!host.commit_prepared_document(second));
    let snapshot = host.snapshot();
    assert!(
        snapshot
            .prepare_document_cancellable(&reader, || true)
            .is_none()
    );
    let prepared = snapshot.prepare_document(&reader).unwrap();
    assert_eq!(prepared.version(), Some(4));
    assert!(Arc::ptr_eq(&base, &prepared.document.hir_handle().unwrap()));
    host.apply_document_changes(
        &owner,
        2,
        &[TextChange::full("emit = { set_global_flag = $NAME$ }")],
    )
    .unwrap();
    assert!(host.commit_prepared_document(prepared));
    let current = host.snapshot();
    assert_ne!(
        old.document(&reader).unwrap().hir(),
        current.document(&reader).unwrap().hir()
    );
    host.audit_full_overlay_replay();
    assert_eq!(host.snapshot().documents(), current.documents());
    assert_eq!(old.document(&reader).unwrap().version(), Some(1));
}

#[test]
fn repeated_text_does_not_cross_rule_contexts() {
    let mut host = eu4_host();
    let id = DocumentId::new("file:///echo/events/event.txt");
    let source = "country_event = { id = plain.1 }";
    host.stage_open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let prepared = host.snapshot().prepare_document(&id).unwrap();
    let original = prepared.document.hir_handle().unwrap();
    assert!(host.commit_prepared_document(prepared));
    host.stage_document_text(&id, 2, source.into()).unwrap();
    let mut snapshot = host.snapshot();
    snapshot.roots = Arc::from(snapshot.roots.to_vec());
    let other = snapshot.prepare_document(&id).unwrap();
    assert!(!Arc::ptr_eq(
        &original,
        &other.document.hir_handle().unwrap()
    ));
    assert_eq!(other.document.hir(), Some(original.as_ref()));
}

#[test]
fn prepared_quoted_base_rebasing_keeps_generated_fact_replay_identical() {
    let mut host = eu4_host();
    let owner = DocumentId::new("file:///rebasing/common/scripted_effects/defs.txt");
    host.open_document(owner, 1, "emit = { $BODY$ }".into(), None)
        .unwrap();
    let id = DocumentId::new("file:///rebasing/events/caller.txt");
    host.stage_open_document(
        id.clone(),
        1,
        "country_event = { immediate = { emit = { BODY = \"set_country_flag = old_flag\" } } }"
            .into(),
        None,
    )
    .unwrap();
    let prepared = host.snapshot().prepare_document(&id).unwrap();
    assert!(host.commit_prepared_document(prepared));
    for (i, value) in [
        "set_global_flag = new_flag",
        "set_country_flag = 中😀",
        "add_stability = 1",
    ]
    .into_iter()
    .enumerate()
    {
        let source =
            format!("country_event = {{ immediate = {{ emit = {{ BODY = \"{value}\" }} }} }}");
        host.stage_document_text(&id, (i + 2) as i64, source)
            .unwrap();
        let prepared = host.snapshot().prepare_document(&id).unwrap();
        assert!(host.commit_prepared_document(prepared));
        let incremental = host.snapshot().documents().clone();
        host.audit_full_overlay_replay();
        assert_eq!(host.snapshot().documents(), &incremental, "{value}");
    }
}

#[test]
fn eager_and_staged_facts_match_full_replay_after_edits_and_seed_removal() {
    let owner = DocumentId::new("file:///incremental/common/scripted_effects/owner.txt");
    let reader = DocumentId::new("file:///incremental/events/reader.txt");
    let unrelated = DocumentId::new("file:///incremental/events/unrelated.txt");
    let setup = || {
        let mut host = eu4_host();
        host.open_document(
            owner.clone(),
            1,
            "emit = { set_country_flag = $NAME$ }".into(),
            None,
        )
        .unwrap();
        host.open_document(
            reader.clone(),
            1,
            "country_event = { immediate = { emit = { NAME = old_flag } } }".into(),
            None,
        )
        .unwrap();
        host.open_document(
            unrelated.clone(),
            1,
            "country_event = { immediate = { add_stability = 1 } }".into(),
            None,
        )
        .unwrap();
        host
    };
    let mut host = setup();
    let mut eager = setup();
    host.audit_full_overlay_replay();
    assert_eq!(host.snapshot().documents(), eager.snapshot().documents());
    let cases = [
        (
            &reader,
            "country_event = { immediate = { emit = { NAME = new_flag } } }",
        ),
        (&owner, "emit = { set_global_flag = $NAME$ }"),
        (&owner, "renamed = { set_country_flag = $NAME$ }"),
        (&owner, "emit = { set_country_flag = $NAME$ }"),
    ];
    for (i, (id, source)) in cases.into_iter().enumerate() {
        eager
            .apply_document_changes(id, (i + 2) as i64, &[TextChange::full(source)])
            .unwrap();
        host.stage_document_text(id, (i + 2) as i64, source.into())
            .unwrap();
        let staged = host.snapshot().documents().clone();
        host.audit_full_overlay_replay();
        assert_eq!(host.snapshot().documents(), &staged, "staged case {i}");
        let prepared = host.snapshot().prepare_document(id).unwrap();
        assert!(host.commit_prepared_document(prepared));
        let incremental = host.snapshot().documents().clone();
        host.audit_full_overlay_replay();
        assert_eq!(
            host.snapshot().documents(),
            eager.snapshot().documents(),
            "eager case {i}"
        );
        assert_eq!(
            host.snapshot().documents(),
            &incremental,
            "committed case {i}"
        );
    }
}

#[test]
fn symbol_memo_validates_names_and_releases_closed_overlays() {
    let mut host = eu4_host();
    let id = DocumentId::new("file:///memo/events/main.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { id = memo.1 }".into(),
        None,
    )
    .unwrap();
    let memo = host.snapshot().overlay_symbol_memo();
    let lookup = |host: &AnalysisHost| {
        let snapshot = host.snapshot();
        let hir = snapshot.document(&id).unwrap().hir_handle().unwrap();
        let weak = Arc::downgrade(&hir);
        (memo.symbols(snapshot.ir(), &[hir]), weak)
    };
    let (before, _) = lookup(&host);
    assert!(before.member("event", "memo.1"));
    host.stage_document_text(&id, 2, "country_event = { id = memo.2 }".into())
        .unwrap();
    let prepared = host.snapshot().prepare_document(&id).unwrap();
    assert!(host.commit_prepared_document(prepared));
    let (after, hir) = lookup(&host);
    assert!(!after.member("event", "memo.1"));
    assert!(after.member("event", "memo.2"));
    assert!(Arc::ptr_eq(&after, &lookup(&host).0));
    host.close_document(&id).unwrap();
    assert!(hir.upgrade().is_none());
}

#[test]
fn opening_and_closing_replays_only_readers_of_visible_definitions() {
    let root = temp_root("overlay-reader-visibility");
    let directory = root.join("common/scripted_effects");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("effects.txt");
    fs::write(&path, "disk_only = { add_prestige = 1 }").unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let owner = DocumentId::new("file:///visibility/common/scripted_effects/effects.txt");
    let caller = DocumentId::new("file:///visibility/events/caller.txt");
    let other = DocumentId::new("file:///visibility/events/other.txt");
    let mut caller_base = None;
    for (id, effects) in [
        (&caller, "disk_only = yes live_only = yes"),
        (&other, "other_effect = yes"),
    ] {
        host.stage_open_document(
            id.clone(),
            1,
            format!("country_event = {{ immediate = {{ {effects} }} }}"),
            None,
        )
        .unwrap();
        let prepared = host.snapshot().prepare_document(id).unwrap();
        if id == &caller {
            caller_base = prepared.document.hir_handle();
        }
        assert!(host.commit_prepared_document(prepared));
    }
    let caller_base = caller_base.unwrap();
    let unrelated = host
        .snapshot()
        .document(&other)
        .unwrap()
        .hir_handle()
        .unwrap();
    let check = |host: &AnalysisHost, expected: &[&str]| {
        let snapshot = host.snapshot();
        let hir = snapshot.document(&caller).unwrap().hir().unwrap();
        let names: Vec<_> = hir
            .references()
            .iter()
            .filter(|r| r.kind.as_ref() == "scripted_effect")
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(names, expected);
        assert_eq!(
            std::ptr::eq(caller_base.as_ref(), hir),
            expected.is_empty(),
            "only the view with both names missing can reuse the original base"
        );
        assert!(std::sync::Arc::ptr_eq(
            &unrelated,
            &snapshot.document(&other).unwrap().hir_handle().unwrap(),
        ));
        let mut audit = host.clone();
        audit.audit_full_overlay_replay();
        assert_eq!(audit.snapshot().documents(), snapshot.documents());
    };
    check(&host, &["disk_only"]);
    for prepare in [true, false] {
        ::index::reset_pipeline_counts();
        host.stage_open_document(
            owner.clone(),
            1,
            "live_only = { add_prestige = 1 }".into(),
            Some(AbsPath::normalize(&path)),
        )
        .unwrap();
        assert_eq!(
            ::index::pipeline_counts(),
            (0, 0),
            "replay both missing names without lowering"
        );
        check(&host, &[]);
        if prepare {
            let prepared = host.snapshot().prepare_document(&owner).unwrap();
            assert!(host.commit_prepared_document(prepared));
            check(&host, &["live_only"]);
        }
        ::index::reset_pipeline_counts();
        host.close_document(&owner).unwrap();
        assert_eq!(::index::pipeline_counts().0, 1, "parse restored file once");
        check(&host, &["disk_only"]);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_unsaved_replacement_replays_the_readers_of_its_lower_layer() {
    let root = temp_root("new-overlay-readers");
    let dependency = root.join("dependency");
    let project = root.join("project");
    let relative = "common/scripted_effects/effects.txt";
    for dir in [&dependency, &project] {
        fs::create_dir_all(dir.join("common/scripted_effects")).unwrap();
    }
    fs::write(
        dependency.join(relative),
        "disk_only = { add_prestige = 1 }",
    )
    .unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Dependency,
            AbsPath::normalize(&dependency),
        ),
        SourceRoot::new(
            SourceRootId::new(2),
            SourceRootKind::Project,
            AbsPath::normalize(&project),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let caller = DocumentId::new("file:///project/events/reader.txt");
    host.stage_open_document(
        caller.clone(),
        1,
        "country_event = { immediate = { disk_only = yes } }".into(),
        None,
    )
    .unwrap();
    assert!(host.commit_prepared_document(host.snapshot().prepare_document(&caller).unwrap()));
    let check = |host: &AnalysisHost, visible| {
        let snapshot = host.snapshot();
        let hir = snapshot.document(&caller).unwrap().hir().unwrap();
        assert_eq!(
            hir.references()
                .iter()
                .any(|r| r.kind.as_ref() == "scripted_effect" && r.name.as_str() == "disk_only"),
            visible
        );
        let mut audit = host.clone();
        audit.audit_full_overlay_replay();
        assert_eq!(audit.snapshot().documents(), snapshot.documents());
    };
    check(&host, true);
    let replacement = DocumentId::new("file:///project/common/scripted_effects/effects.txt");
    let path = AbsPath::normalize(&project.join(relative));
    host.stage_open_document(replacement.clone(), 1, String::new(), Some(path.clone()))
        .unwrap();
    check(&host, false);
    host.refresh_source_roots().unwrap();
    check(&host, false);
    assert!(host.commit_prepared_document(host.snapshot().prepare_document(&replacement).unwrap()));
    check(&host, false);
    host.stage_document_text(&replacement, 2, String::new())
        .unwrap();
    check(&host, false);
    host.close_document(&replacement).unwrap();
    check(&host, true);
    host.open_document(replacement.clone(), 3, String::new(), Some(path))
        .unwrap();
    check(&host, false);
    host.close_document(&replacement).unwrap();
    check(&host, true);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn staged_sender_switches_and_restores_a_triggered_events_from_scope() {
    let mut host = eu4_host();
    let receiver = DocumentId::new("file:///dispatch/events/receive.txt");
    let sender = DocumentId::new("file:///dispatch/events/send.txt");
    host.stage_open_document(
        receiver.clone(), 1,
        "province_event = { id = pc.2 is_triggered_only = yes immediate = { FROM = { add_prestige = 1 } } }".into(),
        None,
    ).unwrap();
    assert!(host.commit_prepared_document(host.snapshot().prepare_document(&receiver).unwrap()));
    let scopes = |host: &AnalysisHost| {
        let mut audit = host.clone();
        audit.audit_full_overlay_replay();
        assert_eq!(audit.snapshot().documents(), host.snapshot().documents());
        host.snapshot()
            .document(&receiver)
            .unwrap()
            .hir()
            .unwrap()
            .scope_facts()
            .to_vec()
    };
    let initial = scopes(&host);
    host.stage_open_document(
        sender.clone(), 1,
        "country_event = { id = 1 immediate = { capital_scope = { province_event = { id = pc.2 } } } }".into(),
        None,
    ).unwrap();
    assert!(host.commit_prepared_document(host.snapshot().prepare_document(&sender).unwrap()));
    let country = scopes(&host);
    assert_ne!(country, initial);
    host.stage_document_text(
        &sender,
        2,
        "province_event = { id = 1 immediate = { province_event = { id = pc.2 } } }".into(),
    )
    .unwrap();
    assert_eq!(scopes(&host), initial);
    assert!(host.commit_prepared_document(host.snapshot().prepare_document(&sender).unwrap()));
    let province = scopes(&host);
    assert_ne!(country, province);
    assert_ne!(province, initial);
    host.close_document(&sender).unwrap();
    assert_eq!(scopes(&host), initial);
}

#[test]
fn watched_files_replay_positive_and_negative_overlay_lookups_only() {
    use vfs::{DiskFileChange, DiskFileChangeKind};
    let root = temp_root("watch-readers");
    let directory = root.join("common/scripted_effects");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("provider.txt");
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let caller = DocumentId::new("file:///watch/events/caller.txt");
    let other = DocumentId::new("file:///watch/events/other.txt");
    for (id, effect) in [
        (&caller, "watched_a = yes watched_b = yes"),
        (&other, "unrelated = yes"),
    ] {
        host.stage_open_document(
            id.clone(),
            1,
            format!("country_event = {{ immediate = {{ {effect} }} }}"),
            None,
        )
        .unwrap();
        assert!(host.commit_prepared_document(host.snapshot().prepare_document(id).unwrap()));
    }
    let unchanged = host
        .snapshot()
        .document(&other)
        .unwrap()
        .hir_handle()
        .unwrap();
    for (kind, name) in [
        (DiskFileChangeKind::Created, Some("watched_a")),
        (DiskFileChangeKind::Changed, Some("watched_b")),
        (DiskFileChangeKind::Deleted, None),
    ] {
        if let Some(effect) = name {
            fs::write(&path, format!("{effect} = {{ add_prestige = 1 }}")).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        host.apply_disk_file_changes(&[DiskFileChange::new(AbsPath::normalize(&path), kind)])
            .unwrap();
        let snapshot = host.snapshot();
        let calls = snapshot
            .document(&caller)
            .unwrap()
            .hir()
            .unwrap()
            .references()
            .iter()
            .filter(|r| r.kind.as_ref() == "scripted_effect")
            .map(|r| r.name.as_str());
        assert!(calls.eq(name));
        assert!(std::sync::Arc::ptr_eq(
            &unchanged,
            &snapshot.document(&other).unwrap().hir_handle().unwrap()
        ));
        let mut audit = host.clone();
        audit.audit_full_overlay_replay();
        assert_eq!(snapshot.documents(), audit.snapshot().documents());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn successive_unparsed_edits_do_not_repeat_overlay_fact_transactions() {
    let root = temp_root("coalesced-overlay-facts");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    let path = root.join("common/scripted_effects/defs.txt");
    let definition = "temporary_effect = { add_prestige = 1 }";
    fs::write(&path, definition).unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let owner = DocumentId::new("file:///coalesced/common/scripted_effects/defs.txt");
    let caller = DocumentId::new("file:///coalesced/events/caller.txt");
    host.open_document(
        owner.clone(),
        1,
        definition.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .unwrap();
    host.open_document(
        caller.clone(),
        1,
        "country_event = { immediate = { temporary_effect = yes } }".to_owned(),
        None,
    )
    .unwrap();
    host.stage_document_text(&owner, 2, "renamed_effect = { }".to_owned())
        .unwrap();
    assert!(
        !host
            .snapshot()
            .document(&caller)
            .unwrap()
            .hir()
            .unwrap()
            .references()
            .iter()
            .any(|reference| reference.name == "temporary_effect")
    );
    ::index::reset_pipeline_counts();
    host.stage_document_text(&owner, 3, definition.to_owned())
        .unwrap();
    assert_eq!(
        ::index::pipeline_counts(),
        (0, 0),
        "already-staged text supplies the same absent facts until preparation commits"
    );
    let prepared = host.snapshot().prepare_document(&owner).unwrap();
    assert!(host.commit_prepared_document(prepared));
    assert!(
        host.snapshot()
            .document(&caller)
            .unwrap()
            .hir()
            .unwrap()
            .references()
            .iter()
            .any(|reference| reference.name == "temporary_effect")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn overlay_definition_open_and_close_relower_other_overlay_references() {
    let root = temp_root("overlay-ir-facts");
    let scripted = root.join("common/scripted_effects");
    let events = root.join("events");
    std::fs::create_dir_all(&scripted).expect("scripted effects directory");
    std::fs::create_dir_all(&events).expect("events directory");
    std::fs::write(
        scripted.join("defs.txt"),
        "temporary_effect = { add_treasury = 1 }\n",
    )
    .expect("write disk definition");
    let definition_path = AbsPath::normalize(&scripted.join("defs.txt"));
    let caller_path = AbsPath::normalize(&events.join("caller.txt"));
    let mut host = AnalysisHost::with_ir(
        game::eu4::runtime_rules().expect("legacy rules"),
        game::eu4::profile(),
        game::eu4::first_party_ir().expect("compiled IR"),
    );
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("scan disk candidate");
    let caller_id = DocumentId::new("file:///overlay/events/caller.txt");
    let definition_id = DocumentId::new("file:///overlay/common/scripted_effects/defs.txt");
    host.open_document(
        caller_id.clone(),
        1,
        "country_event = { immediate = { temporary_effect = { } } }\n".to_owned(),
        Some(caller_path),
    )
    .expect("open caller overlay");
    assert!(
        host.snapshot()
            .document(&caller_id)
            .and_then(|document| document.hir())
            .is_some_and(|hir| hir.references().iter().any(|reference| {
                reference.kind.as_ref() == "scripted_effect" && reference.name == "temporary_effect"
            })),
        "disk definition should provide the initial workspace fact"
    );

    host.open_document(
        definition_id.clone(),
        1,
        "temporary_effect = { add_treasury = 1 }\n".to_owned(),
        Some(definition_path),
    )
    .expect("open definition overlay");
    assert!(
        host.snapshot()
            .document(&caller_id)
            .and_then(|document| document.hir())
            .is_some_and(|hir| hir.references().iter().any(|reference| {
                reference.kind.as_ref() == "scripted_effect" && reference.name == "temporary_effect"
            })),
        "opening a definition overlay should re-lower already-open caller HIR"
    );

    host.apply_document_changes(
        &definition_id,
        2,
        &[super::super::TextChange {
            range: None,
            text: "renamed_effect = { add_treasury = 1 }\n".to_owned(),
        }],
    )
    .expect("rename definition overlay");
    assert!(
        !host
            .snapshot()
            .document(&caller_id)
            .and_then(|document| document.hir())
            .is_some_and(|hir| hir.references().iter().any(|reference| {
                reference.kind.as_ref() == "scripted_effect" && reference.name == "temporary_effect"
            })),
        "editing a definition overlay should remove its prior fact from caller HIR"
    );

    host.apply_document_changes(
        &definition_id,
        3,
        &[super::super::TextChange {
            range: None,
            text: "temporary_effect = { add_treasury = 1 }\n".to_owned(),
        }],
    )
    .expect("restore definition name");
    assert!(
        host.snapshot()
            .document(&caller_id)
            .and_then(|document| document.hir())
            .is_some_and(|hir| hir.references().iter().any(|reference| {
                reference.kind.as_ref() == "scripted_effect" && reference.name == "temporary_effect"
            })),
        "restoring the overlay definition should restore the workspace fact"
    );

    host.close_document(&definition_id)
        .expect("close definition overlay");
    assert!(
        host.snapshot()
            .document(&caller_id)
            .and_then(|document| document.hir())
            .is_some_and(|hir| hir.references().iter().any(|reference| {
                reference.kind.as_ref() == "scripted_effect" && reference.name == "temporary_effect"
            })),
        "closing the overlay should restore the shadowed disk definition fact"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn one_overlay_edit_reuses_token_structure_but_relowers_a_renamed_event_once() {
    let root = temp_root("pipeline-count");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    for index in 0..8 {
        fs::write(
            events.join(format!("event-{index:02}.txt")),
            format!("country_event = {{ id = synthetic.{index} }}\n"),
        )
        .expect("event fixture");
    }

    let mut host = eu4_host();
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");

    let path = events.join("event-00.txt");
    let id = DocumentId::new("file:///synthetic/events/event-00.txt");
    host.stage_open_document(
        id.clone(),
        1,
        "country_event = { id = synthetic.0 }\n".to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("stage initial overlay");
    let initial = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare initial overlay");
    assert!(host.commit_prepared_document(initial));
    let before_edit = host.snapshot();

    ::index::reset_pipeline_counts();
    host.stage_document_text(
        &id,
        2,
        "country_event = { id = synthetic.changed }\n".to_owned(),
    )
    .expect("stage edit");
    assert_eq!(
        ::index::pipeline_counts(),
        (0, 0),
        "staging must not run semantic work"
    );

    let prepared = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare edited overlay");
    assert_eq!(::index::pipeline_counts(), (0, 1), "only the ID changed");
    assert!(host.commit_prepared_document(prepared));
    assert_eq!(
        ::index::pipeline_counts(),
        (0, 1),
        "commit must not repeat worker work"
    );

    let after_edit = host.snapshot();
    for file_id in before_edit.source_files().keys() {
        assert!(Arc::ptr_eq(
            before_edit
                .file_states
                .get(file_id)
                .expect("old disk state"),
            after_edit
                .file_states
                .get(file_id)
                .expect("current disk state"),
        ));
    }
    assert!(
        after_edit
            .document(&id)
            .expect("edited overlay")
            .hir()
            .is_some_and(|hir| {
                hir.definitions().iter().any(|definition| {
                    definition.name == "synthetic.changed"
                        && hir.syntax().text(definition.selection_range)
                            == Some("synthetic.changed")
                })
            })
    );

    ::index::reset_pipeline_counts();
    host.stage_document_text(
        &id,
        3,
        "country_event = { id = synthetic.final hide_window = yes }\n".into(),
    )
    .unwrap();
    let prepared = host.snapshot().prepare_document(&id).unwrap();
    assert_eq!(
        ::index::pipeline_counts(),
        (1, 1),
        "new property changes structure"
    );
    assert!(host.commit_prepared_document(prepared));
    assert_eq!(::index::pipeline_counts(), (1, 1));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn roots_overlay_and_shards_preserve_shadowed_semantic_definitions() {
    let root = temp_root("phase4");
    let vanilla = root.join("vanilla");
    let dependency = root.join("dependency");
    let current = root.join("current");
    for directory in [
        vanilla.join("events"),
        dependency.join("events"),
        dependency.join("common/scripted_effects"),
        current.join("events"),
        current.join("common/scripted_triggers"),
        current.join("localisation/nested/deeper"),
    ] {
        fs::create_dir_all(directory).expect("fixture directory");
    }
    fs::write(
        vanilla.join("events/foo.txt"),
        "country_event = { id = foo.1 }\n",
    )
    .expect("vanilla event");
    fs::write(
        dependency.join("events/foo.txt"),
        "country_event = { id = foo.1 }\n",
    )
    .expect("dependency event");
    fs::write(
        dependency.join("common/scripted_effects/effects.txt"),
        "heal_army = { add_manpower = 1 }\n",
    )
    .expect("effect");
    let current_event = current.join("events/foo.txt");
    fs::write(&current_event, "country_event = { id = foo.1 }\n").expect("current event");
    fs::write(
        current.join("common/scripted_triggers/triggers.txt"),
        "is_ready = { always = yes }\n",
    )
    .expect("trigger");
    fs::write(
        current.join("localisation/nested/deeper/test_l_english.yml"),
        "l_english:\n foo_name:0 \"Foo\"\n",
    )
    .expect("localisation");
    fs::write(
        current.join("outside.yml"),
        "l_english:\n ignored_name:0 \"Ignored\"\n",
    )
    .expect("outside localisation");

    let mut host = eu4_host();
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot {
            id: SourceRootId::new(1),
            kind: SourceRootKind::Vanilla,
            name: None,
            path: AbsPath::normalize(&vanilla),
            order: 0,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(2),
            kind: SourceRootKind::Dependency,
            name: None,
            path: AbsPath::normalize(&dependency),
            order: 1,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(3),
            kind: SourceRootKind::Project,
            name: None,
            path: AbsPath::normalize(&current),
            order: 2,
            writable: true,
        },
    ]));
    host.refresh_source_roots().expect("scan roots");
    let snapshot = host.snapshot();
    let event_definitions = snapshot.index().definitions("event", "foo.1");
    assert_eq!(event_definitions.len(), 1);
    // Only the winning physical file participates in registration. Keep all
    // shards for source inspection and revealing lower layers on removal.
    assert_eq!(
        snapshot
            .index()
            .shards
            .values()
            .flat_map(|s| &s.definitions)
            .filter(|d| d.kind.as_ref() == "event" && d.name.as_ref() == "foo.1")
            .count(),
        3
    );
    assert_eq!(
        snapshot
            .index()
            .active_definition("event", "foo.1")
            .expect("active event")
            .file_id,
        event_definitions[0].file_id
    );
    assert_eq!(
        snapshot
            .index()
            .definitions("scripted_effect", "heal_army")
            .len(),
        1
    );
    assert_eq!(
        snapshot
            .index()
            .definitions("scripted_trigger", "is_ready")
            .len(),
        1
    );
    assert_eq!(
        snapshot
            .index()
            .definitions("localisation", "foo_name")
            .len(),
        1
    );
    assert!(
        snapshot
            .index()
            .definitions("localisation", "ignored_name")
            .is_empty()
    );

    let logical = LogicalPath::parse("events/foo.txt").expect("path");
    assert_eq!(
        snapshot
            .resolve(&logical)
            .iter()
            .filter(|candidate| candidate.active)
            .count(),
        1
    );
    assert_eq!(snapshot.resolve(&logical).len(), 3);
    host.open_document(
        DocumentId::new("file:///current/foo.txt"),
        1,
        "country_event = { id = foo.1 }\n".to_owned(),
        Some(AbsPath::normalize(&current_event)),
    )
    .expect("overlay");
    let overlay_snapshot = host.snapshot();
    let resolved = overlay_snapshot.resolve(&logical);
    assert!(
        resolved
            .first()
            .and_then(|candidate| candidate.document_id.as_ref())
            .is_some()
    );
    assert!(resolved.first().is_some_and(|candidate| candidate.active));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn staged_opens_keep_index_cache_entries_across_revisions() {
    let mut host = eu4_host();
    let base = host.snapshot().revision();
    host.snapshot().query_cache().insert(
        base,
        crate::CacheDomain::Index,
        "context-rule-view:effect".to_owned(),
        std::sync::Arc::new(vec![1_u32]),
    );
    host.stage_open_document(
        DocumentId::new("file:///tmp/staged-open.txt"),
        1,
        "country_event = {}".to_owned(),
        None,
    )
    .expect("stage open");
    let advanced = host.snapshot().revision();
    assert!(advanced > base);
    // Staging swaps in an unparsed overlay: document state only. The index-domain
    // entry must stay visible to readers at both revisions — staging used to wipe
    // the whole cache and starve workspace passes still reading the base revision.
    for revision in [base, advanced] {
        assert!(
            host.snapshot()
                .query_cache()
                .get::<Vec<u32>>(revision, "context-rule-view:effect")
                .is_some(),
            "index entry must survive a staged open for revision {revision}"
        );
    }
}

#[test]
fn overlay_document_errors_report_their_specific_variant() {
    let mut host = AnalysisHost::new(RuleSet::empty());
    let id = DocumentId::new("file:///tmp/overlay-errors.txt");

    // Changes and closes before an open target no overlay.
    let error = host
        .apply_document_changes(&id, 2, &[TextChange::full("x")])
        .expect_err("change on an unopened document must fail");
    assert_eq!(error, super::super::DocumentError::NotOpen(id.clone()));
    let error = host
        .close_document(&id)
        .expect_err("close on an unopened document must fail");
    assert_eq!(error, super::super::DocumentError::NotOpen(id.clone()));

    host.open_document(id.clone(), 1, "a\u{1F600}z".to_owned(), None)
        .expect("open document");
    let error = host
        .open_document(id.clone(), 2, "again".to_owned(), None)
        .expect_err("reopening a live overlay must fail");
    assert_eq!(error, super::super::DocumentError::AlreadyOpen(id.clone()));

    // A newer version still cannot edit inside the four-byte emoji.
    let range = TextRange::new(1, 3).expect("emoji interior");
    let error = host
        .apply_document_changes(&id, 2, &[TextChange::ranged(range, "x")])
        .expect_err("code point splitting range must fail");
    assert_eq!(
        error,
        super::super::DocumentError::InvalidRange {
            document: id.clone(),
            range,
        }
    );

    // The rejected operations leave the overlay text untouched.
    assert_eq!(
        host.snapshot().document(&id).expect("document").text(),
        "a\u{1F600}z"
    );

    host.close_document(&id).expect("close document");
    let error = host
        .close_document(&id)
        .expect_err("closing twice must fail");
    assert_eq!(error, super::super::DocumentError::NotOpen(id));
}

#[test]
fn overlay_fact_chain_converges_and_retracts_after_seed_edit() {
    let mut host = overlay_fact_fixture(false);
    let seed = DocumentId::new("file:///tmp/events/seed.txt");
    for i in 1..=40 {
        host.open_document(
            DocumentId::new(format!("file:///tmp/events/step{i}.txt")),
            1,
            format!("chain_{} = {{ write = chain_{i} }}", i - 1),
            None,
        )
        .unwrap();
    }
    host.open_document(seed.clone(), 1, "seed = chain_0".to_owned(), None)
        .unwrap();
    let last = DocumentId::new("file:///tmp/events/step40.txt");
    assert!(
        host.snapshot()
            .document(&last)
            .unwrap()
            .hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|def| def.name == "chain_40")
    );
    host.apply_document_changes(&seed, 2, &[TextChange::full("")])
        .unwrap();
    assert!(
        host.snapshot()
            .documents()
            .values()
            .filter_map(|doc| doc.hir())
            .all(|hir| !hir
                .definitions()
                .iter()
                .any(|def| def.name.starts_with("chain_")))
    );
    host.apply_document_changes(&seed, 3, &[TextChange::full("seed = chain_0")])
        .unwrap();
    assert!(
        host.snapshot()
            .document(&last)
            .unwrap()
            .hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|def| def.name == "chain_40")
    );
    let from_zero = {
        let mut fresh = overlay_fact_fixture(false);
        for doc in host.snapshot().documents().values().rev() {
            fresh
                .open_document(
                    doc.id().clone(),
                    doc.version().unwrap(),
                    doc.text().to_owned(),
                    None,
                )
                .unwrap();
        }
        fresh
    };
    for (id, doc) in host.snapshot().documents() {
        assert_eq!(
            doc.hir().unwrap().definitions(),
            from_zero
                .snapshot()
                .document(id)
                .unwrap()
                .hir()
                .unwrap()
                .definitions()
        );
    }
}

#[test]
fn overlay_oscillation_keeps_new_syntax_but_discards_speculative_facts() {
    let mut host = overlay_fact_fixture(true);
    let id = DocumentId::new("file:///tmp/events/toggle.txt");
    host.open_document(id.clone(), 1, "seed = stable".to_owned(), None)
        .unwrap();
    let old = host.snapshot();
    host.apply_document_changes(
        &id,
        2,
        &[TextChange::full(
            "seed = stable toggle = { write = toggle }",
        )],
    )
    .unwrap();
    let view = host.snapshot();
    let doc = view.document(&id).unwrap();
    assert_eq!(doc.version(), Some(2));
    assert!(
        doc.fact_coverage
            .limits
            .contains(&hir::analysis::AnalysisLimit::FactStability)
    );
    assert_eq!(view.index(), old.index());
    assert!(
        !doc.hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|def| def.name == "toggle")
    );
    assert!(
        doc.hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|def| def.name == "stable")
    );
    // Base declarations are retained as syntax. The speculative solved rounds
    // cannot be mistaken for a complete reference/discovery result.
    assert!(!doc.hir().unwrap().analysis_coverage().is_complete());
    host.apply_document_changes(&id, 3, &[TextChange::full("seed = stable")])
        .unwrap();
    assert!(
        host.snapshot()
            .document(&id)
            .unwrap()
            .fact_coverage
            .is_known()
    );
}
