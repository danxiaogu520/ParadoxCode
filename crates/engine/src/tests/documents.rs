use text::AbsPath;

use super::*;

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
fn staged_incremental_facts_match_full_replay_after_edits_and_seed_removal() {
    let mut host = eu4_host();
    let owner = DocumentId::new("file:///incremental/common/scripted_effects/owner.txt");
    let reader = DocumentId::new("file:///incremental/events/reader.txt");
    let unrelated = DocumentId::new("file:///incremental/events/unrelated.txt");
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
        unrelated,
        1,
        "country_event = { immediate = { add_stability = 1 } }".into(),
        None,
    )
    .unwrap();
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
fn watcher_filters_noise_and_closed_files_remain_bounded_and_reopenable() {
    let root = temp_root("bounded-disk-documents");
    fs::create_dir_all(root.join("events")).unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let path = |n| AbsPath::normalize(&root.join(format!("events/{n}.txt")));
    let id = |n| DocumentId::new(format!("file:///bounded/events/{n}.txt"));
    assert!(!host.watches_disk_change(&AbsPath::normalize(&root.join("noise.log"))));
    assert!(host.watches_disk_change(&path(0)));
    assert!(host.watches_disk_change(&AbsPath::normalize(&root.join("gfx/icon.dds"))));
    for n in 0..12 {
        fs::write(path(n), "country_event = {}").unwrap();
    }
    host.refresh_source_roots().unwrap();
    for n in 0..12 {
        host.open_document(id(n), 1, "unsaved".into(), Some(path(n)))
            .unwrap();
        if n != 0 {
            host.close_document(&id(n)).unwrap();
        }
    }
    let snapshot = host.snapshot();
    assert_eq!(snapshot.document(&id(0)).unwrap().text(), "unsaved");
    assert!(snapshot.documents().len() <= 9);
    let evicted = (1..12)
        .find(|&n| snapshot.document(&id(n)).is_none())
        .unwrap();
    assert!(host.open_disk_document(id(evicted), path(evicted)));
    assert_eq!(
        host.snapshot().document(&id(evicted)).unwrap().text(),
        "country_event = {}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn staging_an_overlay_does_not_relower_cached_disk_documents() {
    let root = temp_root("closed-document-staging");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    fs::write(
        root.join("common/scripted_effects/defs.txt"),
        "cached_effect = { add_prestige = 1 }",
    )
    .unwrap();
    let path = root.join("events/cached.txt");
    let source = "country_event = { immediate = { cached_effect = yes } }";
    fs::write(&path, source).unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let cached = DocumentId::new("file:///cached/events/cached.txt");
    host.open_document(
        cached.clone(),
        1,
        source.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .unwrap();
    host.close_document(&cached).unwrap();
    let disk_hir = host
        .snapshot()
        .document(&cached)
        .unwrap()
        .hir_handle()
        .unwrap();
    assert!(disk_hir.depends_on_symbol_facts());
    ::index::reset_pipeline_counts();
    host.stage_open_document(
        DocumentId::new("file:///cached/events/editing.txt"),
        1,
        "country_event = { immediate = { add_pre } }".to_owned(),
        None,
    )
    .unwrap();
    assert_eq!(
        ::index::pipeline_counts(),
        (0, 0),
        "closed files must not add semantic work to each staged edit"
    );
    let view = host.snapshot();
    let disk = view.document(&cached).unwrap();
    assert_eq!(disk.source(), DocumentSource::Disk);
    assert!(Arc::ptr_eq(&disk_hir, &disk.hir_handle().unwrap()));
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
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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
        &[super::TextChange {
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
        &[super::TextChange {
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
fn installing_ir_after_scan_finds_previously_unclassified_disk_files() {
    let root = temp_root("set-ir-reclassify");
    std::fs::create_dir_all(root.join("events")).expect("events directory");
    std::fs::write(
        root.join("events/test.txt"),
        "country_event = { id = set_ir.1 }\n",
    )
    .expect("event source");
    let mut host = AnalysisHost::with_profile(RuleSet::empty(), game::eu4::profile());
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots()
        .expect("initial empty-rules scan");
    assert!(host.snapshot().source_files().is_empty());

    host.set_ir(game::eu4::first_party_ir().expect("compiled IR"));
    let snapshot = host.snapshot();
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "events/test.txt")
    );
    assert_eq!(snapshot.scan_report().indexed_files, 1);
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn targeted_disk_changes_replace_one_shard_without_overwriting_an_overlay() {
    let root = temp_root("targeted-disk");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("fixture directory");
    let changed_path = events.join("changed.txt");
    let untouched_path = events.join("untouched.txt");
    fs::write(&changed_path, "country_event = { id = old.1 }\n").expect("changed fixture");
    fs::write(&untouched_path, "country_event = { id = untouched.1 }\n")
        .expect("untouched fixture");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");
    let before = host.snapshot();
    let changed_id = before
        .source_files()
        .values()
        .find(|file| file.physical_path.as_path() == changed_path)
        .expect("changed source")
        .id;
    let untouched_id = before
        .source_files()
        .values()
        .find(|file| file.physical_path.as_path() == untouched_path)
        .expect("untouched source")
        .id;
    let untouched_state = Arc::clone(before.file_states.get(&untouched_id).expect("state"));
    let document = DocumentId::new("file:///targeted/changed.txt");
    host.open_document(
        document.clone(),
        1,
        "country_event = { id = overlay.1 }\n".to_owned(),
        Some(AbsPath::normalize(&changed_path)),
    )
    .expect("open overlay");

    fs::write(&changed_path, "country_event = { id = new.1 }\n").expect("disk edit");
    ::index::reset_pipeline_counts();
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&changed_path.clone()),
        DiskFileChangeKind::Changed,
    )])
    .expect("targeted change");
    assert_eq!(::index::pipeline_counts(), (1, 1));
    let changed = host.snapshot();
    assert!(
        changed
            .index()
            .active_definition("event", "old.1")
            .is_none()
    );
    assert!(
        changed
            .index()
            .active_definition("event", "new.1")
            .is_some()
    );
    assert_eq!(
        changed.document(&document).expect("overlay remains").text(),
        "country_event = { id = overlay.1 }\n"
    );
    assert!(Arc::ptr_eq(
        changed
            .file_states
            .get(&untouched_id)
            .expect("untouched current state"),
        &untouched_state
    ));
    assert!(!Arc::ptr_eq(
        changed
            .file_states
            .get(&changed_id)
            .expect("changed current state"),
        before
            .file_states
            .get(&changed_id)
            .expect("changed old state")
    ));

    let created_path = events.join("created.txt");
    fs::write(&created_path, "country_event = { id = created.1 }\n").expect("created fixture");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&created_path),
        DiskFileChangeKind::Created,
    )])
    .expect("targeted create");
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "created.1")
            .is_some()
    );

    fs::remove_file(&changed_path).expect("delete changed fixture");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&changed_path),
        DiskFileChangeKind::Deleted,
    )])
    .expect("targeted delete");
    let deleted = host.snapshot();
    assert!(deleted.source_files().get(&changed_id).is_none());
    assert!(
        deleted
            .index()
            .active_definition("event", "new.1")
            .is_none()
    );
    assert_eq!(
        deleted
            .document(&document)
            .expect("overlay survives backing deletion")
            .text(),
        "country_event = { id = overlay.1 }\n"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn targeted_disk_changes_reindex_a_localisation_shard() {
    let root = temp_root("targeted-localisation");
    let localisation = root.join("localisation/nested");
    fs::create_dir_all(&localisation).expect("localisation fixture directory");
    let changed_path = localisation.join("test_l_english.yml");
    fs::write(&changed_path, "l_english:\nold_name:0 \"Old\"\n").expect("localisation fixture");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots()
        .expect("initial localisation scan");
    assert!(
        host.snapshot()
            .index()
            .active_definition("localisation", "old_name")
            .is_some()
    );

    fs::write(&changed_path, "l_english:\nnew_name:0 \"New\"\n").expect("localisation edit");
    ::index::reset_pipeline_counts();
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&changed_path),
        DiskFileChangeKind::Changed,
    )])
    .expect("targeted localisation change");
    assert_eq!(::index::pipeline_counts(), (1, 1));
    assert!(
        host.snapshot()
            .index()
            .active_definition("localisation", "old_name")
            .is_none()
    );
    assert!(
        host.snapshot()
            .index()
            .active_definition("localisation", "new_name")
            .is_some()
    );

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn source_file_ids_do_not_shift_when_an_earlier_path_is_added() {
    let root = temp_root("stable-ids");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("b.txt"), "country_event = { id = stable.b }\n").expect("b event");
    fs::write(events.join("c.txt"), "country_event = { id = stable.c }\n").expect("c event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");
    let before = host.snapshot();
    let b_before = before
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/b.txt")
        .expect("b source file")
        .id;
    let c_before = before
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/c.txt")
        .expect("c source file")
        .id;

    fs::write(events.join("a.txt"), "country_event = { id = stable.a }\n").expect("a event");
    host.refresh_source_roots().expect("second scan");
    let after = host.snapshot();
    let b_after = after
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/b.txt")
        .expect("b source file after insertion")
        .id;
    let c_after = after
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/c.txt")
        .expect("c source file after insertion")
        .id;

    assert_eq!(b_before, b_after);
    assert_eq!(c_before, c_after);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn unchanged_file_states_are_reused_and_only_changed_files_advance() {
    let root = temp_root("file-state");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("a.txt"), "country_event = { id = state.a }\n").expect("a event");
    fs::write(events.join("b.txt"), "country_event = { id = state.b }\n").expect("b event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");
    let first = host.snapshot();
    let a = first
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/a.txt")
        .expect("a file")
        .id;
    let b = first
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/b.txt")
        .expect("b file")
        .id;
    // The scan never retains closed-file frontends: shards, source text, and
    // cached positions stay, while parse trees and HIR are rebuilt on demand.
    let a_state = first.file_state(a).expect("a state");
    assert!(a_state.parsed().is_none());
    assert!(a_state.hir().is_none());
    assert!(
        a_state
            .shard()
            .definitions
            .iter()
            .any(|definition| { definition.kind.as_ref().eq_ignore_ascii_case("event") })
    );
    assert!(!a_state.source().is_empty());

    host.refresh_source_roots().expect("unchanged scan");
    let second = host.snapshot();
    assert_eq!(second.index(), first.index());
    assert!(Arc::ptr_eq(
        first.file_states.get(&a).expect("first a state"),
        second.file_states.get(&a).expect("second a state")
    ));
    assert!(Arc::ptr_eq(
        first.file_states.get(&b).expect("first b state"),
        second.file_states.get(&b).expect("second b state")
    ));
    let old_range = second
        .index()
        .active_definition("event", "state.b")
        .expect("old b definition")
        .range;
    // Project files deliberately have no position-table entries (the text
    // branch of the LSP conversions derives positions from the resident
    // state text); assert the derivation source is what stays available.
    assert!(!second.file_state(b).expect("b state").source().is_empty());
    assert!(old_range.start() <= old_range.end());

    fs::write(
        events.join("b.txt"),
        "country_event = { id = state.changed }\n",
    )
    .expect("changed b event");
    host.refresh_source_roots().expect("changed scan");
    let third = host.snapshot();
    assert!(Arc::ptr_eq(
        second.file_states.get(&a).expect("second a state"),
        third.file_states.get(&a).expect("third a state")
    ));
    assert!(!Arc::ptr_eq(
        second.file_states.get(&b).expect("second b state"),
        third.file_states.get(&b).expect("third b state")
    ));
    assert_eq!(
        third.file_state(b).expect("changed b state").revision(),
        second
            .file_state(b)
            .expect("old b state")
            .revision()
            .saturating_add(1)
    );
    assert_eq!(third.index().definitions("event", "state.changed").len(), 1);
    let new_range = third
        .index()
        .active_definition("event", "state.changed")
        .expect("new b definition")
        .range;
    assert!(third.index().position_for(b, old_range).is_none());
    assert!(
        !third
            .file_state(b)
            .expect("changed b state")
            .source()
            .is_empty()
    );
    assert!(new_range.start() <= new_range.end());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn one_overlay_edit_parses_and_lowers_exactly_once_in_a_populated_workspace() {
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
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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
    assert_eq!(::index::pipeline_counts(), (1, 1));
    assert!(host.commit_prepared_document(prepared));
    assert_eq!(
        ::index::pipeline_counts(),
        (1, 1),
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
                hir.definitions()
                    .iter()
                    .any(|definition| definition.name == "synthetic.changed")
            })
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn snapshots_share_immutable_state_and_preserve_old_revisions() {
    let mut host = AnalysisHost::new(RuleSet::empty());
    let first = host.snapshot();
    let second = host.snapshot();

    assert!(Arc::ptr_eq(&first.rules, &second.rules));
    assert!(Arc::ptr_eq(&first.ir, &second.ir));
    assert!(Arc::ptr_eq(&first.profile, &second.profile));
    assert!(Arc::ptr_eq(&first.roots, &second.roots));
    assert!(Arc::ptr_eq(&first.documents, &second.documents));
    assert!(Arc::ptr_eq(&first.source_files, &second.source_files));
    assert!(Arc::ptr_eq(&first.file_states, &second.file_states));
    assert!(Arc::ptr_eq(&first.index, &second.index));
    assert!(Arc::ptr_eq(&first.scan_report, &second.scan_report));

    let id = DocumentId::new("file:///tmp/snapshot.txt");
    host.open_document(id.clone(), 1, "one".to_owned(), None)
        .expect("open should succeed");
    let third = host.snapshot();

    assert!(first.document(&id).is_none());
    assert_eq!(
        third
            .document(&id)
            .expect("new snapshot sees document")
            .text(),
        "one"
    );
    assert!(!Arc::ptr_eq(&first.documents, &third.documents));
    assert!(Arc::ptr_eq(&first.roots, &third.roots));
    assert!(Arc::ptr_eq(&first.profile, &third.profile));
    assert!(Arc::ptr_eq(&first.source_files, &third.source_files));
    assert!(Arc::ptr_eq(&first.file_states, &third.file_states));
    assert!(Arc::ptr_eq(&first.index, &third.index));
    assert!(Arc::ptr_eq(&first.scan_report, &third.scan_report));
}

#[test]
fn stale_document_versions_are_rejected_atomically() {
    let mut host = AnalysisHost::new(RuleSet::empty());
    let id = DocumentId::new("file:///tmp/example.txt");
    host.open_document(id.clone(), 1, "a😀z".to_owned(), None)
        .expect("open should succeed");
    let first = host.snapshot();
    let first_document = first.document(&id).expect("first document");
    let Some(ParsedSource::Text(first_parse)) = first_document.parsed() else {
        panic!("txt overlay should retain a text parse");
    };
    assert!(std::ptr::eq(
        first_parse.as_ref(),
        first_document.hir().expect("overlay HIR").syntax()
    ));
    let range = TextRange::new(1, 5).expect("emoji range");
    let error = host
        .apply_document_changes(&id, 1, &[TextChange::ranged(range, "x")])
        .expect_err("same version must be rejected");
    assert!(matches!(error, super::DocumentError::StaleVersion { .. }));
    assert_eq!(
        host.snapshot()
            .document(&id)
            .expect("document exists")
            .text(),
        "a😀z"
    );
    host.apply_document_changes(&id, 2, &[TextChange::ranged(range, "x")])
        .expect("new version should succeed");
    let second = host.snapshot();
    let second_document = second.document(&id).expect("document exists");
    assert_eq!(second_document.text(), "axz");
    let Some(ParsedSource::Text(second_parse)) = second_document.parsed() else {
        panic!("changed txt overlay should retain a text parse");
    };
    assert!(!Arc::ptr_eq(first_parse, second_parse));
    assert_eq!(
        first
            .document(&id)
            .expect("old snapshot remains valid")
            .text(),
        "a😀z"
    );
}

#[test]
fn prepared_document_commit_rejects_superseded_text_and_version() {
    let mut host = eu4_host();
    let id = DocumentId::new("file:///tmp/events/prepared.txt");
    host.stage_open_document(
        id.clone(),
        1,
        "country_event = { id = stale.1 }\n".to_owned(),
        None,
    )
    .expect("stage open");
    let staged = host.snapshot();
    assert!(
        staged
            .document(&id)
            .expect("staged document")
            .parsed()
            .is_none()
    );
    let stale = staged
        .prepare_document(&id)
        .expect("prepare stale candidate");

    host.stage_document_text(&id, 2, "country_event = { id = current.1 }\n".to_owned())
        .expect("stage newer text");
    assert!(!host.commit_prepared_document(stale));
    let current = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare current candidate");
    assert!(host.commit_prepared_document(current));

    let committed = host.snapshot();
    let document = committed.document(&id).expect("committed document");
    assert_eq!(document.version(), Some(2));
    assert!(document.parsed().is_some());
    assert!(document.hir().is_some_and(|hir| {
        hir.definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "event" && definition.name == "current.1")
    }));
}

#[test]
fn close_restores_the_backing_disk_candidate() {
    let path = std::env::temp_dir().join(format!("engine-{}.txt", std::process::id()));
    fs::write(&path, "disk").expect("write fixture");
    let mut host = AnalysisHost::new(RuleSet::empty());
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(path.parent().expect("temp parent")),
        ),
    ]));
    let id = DocumentId::new("file:///tmp/engine.txt");
    host.open_document(
        id.clone(),
        1,
        "overlay".to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open should succeed");
    host.close_document(&id).expect("close should succeed");
    let snapshot = host.snapshot();
    let document = snapshot.document(&id).expect("disk candidate exists");
    assert_eq!(document.source(), DocumentSource::Disk);
    assert_eq!(document.version(), None);
    assert_eq!(document.text(), "disk");
    fs::remove_file(path).expect("remove fixture");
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
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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
fn cloned_hosts_observe_live_revisions() {
    let mut host = eu4_host();
    let worker = host.clone();
    let base = worker.snapshot().revision();
    assert_eq!(worker.live_revision(), base);
    host.open_document(
        DocumentId::new("file:///tmp/live-revision.txt"),
        1,
        "country_event = {}".to_owned(),
        None,
    )
    .expect("open");
    // A cloned host's own snapshot revision stays frozen at the clone point while
    // the shared live counter advances, so background workers can detect that
    // their base revision was superseded.
    assert_eq!(worker.snapshot().revision(), base);
    assert!(worker.live_revision() > base);
}

#[test]
fn declaring_document_edits_move_the_definitions_cache_domain() {
    let root = temp_root("definitions-domain");
    let triggers = root.join("common/scripted_triggers");
    fs::create_dir_all(&triggers).expect("fixture directory");
    fs::write(triggers.join("base.txt"), "is_ready = { always = yes }\n").expect("trigger fixture");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("scan roots");

    let report_revision = host.snapshot().revision();
    host.snapshot().query_cache().insert(
        report_revision,
        crate::CacheDomain::Definitions,
        "dynamic-rule-rows".to_owned(),
        Arc::new(vec![1_u32]),
    );
    // Opening a document that only calls scripted definitions keeps the
    // definition-derived entry valid at the new revision.
    let caller = DocumentId::new("file:///tmp/calls-scripted.txt");
    host.open_document(
        caller,
        1,
        "country_event = { trigger = { is_ready = yes } }".to_owned(),
        None,
    )
    .expect("open caller");
    let caller_revision = host.snapshot().revision();
    assert!(
        host.snapshot()
            .query_cache()
            .get::<Vec<u32>>(caller_revision, "dynamic-rule-rows")
            .is_some(),
        "a non-declaring edit must not invalidate definition-derived entries"
    );
    // Opening an overlay that declares a scripted trigger moves the domain:
    // the entry is gone and the pre-edit reader is superseded.
    let declaring_path = triggers.join("overlay.txt");
    let declaring = DocumentId::new("file:///tmp/scripted_triggers/overlay.txt");
    host.open_document(
        declaring,
        1,
        "my_trigger = { always = yes }".to_owned(),
        Some(AbsPath::normalize(&declaring_path)),
    )
    .expect("open declaring overlay");
    let declaring_revision = host.snapshot().revision();
    assert!(
        host.snapshot()
            .query_cache()
            .get::<Vec<u32>>(declaring_revision, "dynamic-rule-rows")
            .is_none(),
        "a declaring commit must invalidate definition-derived entries"
    );
    assert!(
        host.snapshot()
            .query_cache()
            .is_superseded(crate::CacheDomain::Definitions, caller_revision),
        "the pre-commit reader must observe a superseded definition set"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn overlay_document_errors_report_their_specific_variant() {
    let mut host = AnalysisHost::new(RuleSet::empty());
    let id = DocumentId::new("file:///tmp/overlay-errors.txt");

    // Changes and closes before an open target no overlay.
    let error = host
        .apply_document_changes(&id, 2, &[TextChange::full("x")])
        .expect_err("change on an unopened document must fail");
    assert_eq!(error, super::DocumentError::NotOpen(id.clone()));
    let error = host
        .close_document(&id)
        .expect_err("close on an unopened document must fail");
    assert_eq!(error, super::DocumentError::NotOpen(id.clone()));

    host.open_document(id.clone(), 1, "a\u{1F600}z".to_owned(), None)
        .expect("open document");
    let error = host
        .open_document(id.clone(), 2, "again".to_owned(), None)
        .expect_err("reopening a live overlay must fail");
    assert_eq!(error, super::DocumentError::AlreadyOpen(id.clone()));

    // A newer version still cannot edit inside the four-byte emoji.
    let range = TextRange::new(1, 3).expect("emoji interior");
    let error = host
        .apply_document_changes(&id, 2, &[TextChange::ranged(range, "x")])
        .expect_err("code point splitting range must fail");
    assert_eq!(
        error,
        super::DocumentError::InvalidRange {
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
    assert_eq!(error, super::DocumentError::NotOpen(id));
}

fn overlay_fact_fixture(oscillating: bool) -> AnalysisHost {
    let schemas = if oscillating {
        serde_json::json!({
            "root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},"patterns":[{"key":"ref<node>","body":"known","card":"0..*"},{"key":"scalar","body":"next","card":"0..*"}]},
            "known":{"fields":{"write":{"value":"scalar","card":"1"}}},
            "next":{"fields":{"write":{"value":"def<node>","card":"1"}}}
        })
    } else {
        serde_json::json!({
            "root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},"patterns":[{"key":"ref<node>","body":"next","card":"0..*"}]},
            "next":{"fields":{"write":{"value":"def<node>","card":"1"}}}
        })
    };
    let file=serde_json::from_value(serde_json::json!({"types":{"node":{}},"files":{"fixture":{"path":"events","ext":"txt","root":"root"}},"schemas":schemas})).unwrap();
    let mut profile = game::eu4::first_party_ir().unwrap().game.profile.clone();
    profile.game_id = "fixture".to_owned();
    let ir = rules::lower::lower(
        &[("fixture.json".to_owned(), file)],
        rules::ir::GameConfig { profile },
    )
    .unwrap();
    AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.into(),
    )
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
