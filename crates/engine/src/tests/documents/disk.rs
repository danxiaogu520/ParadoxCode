use super::*;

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
fn installing_ir_after_scan_finds_previously_unclassified_disk_files() {
    let root = temp_root("set-ir-reclassify");
    std::fs::create_dir_all(root.join("events")).expect("events directory");
    std::fs::write(
        root.join("events/test.txt"),
        "country_event = { id = set_ir.1 }\n",
    )
    .expect("event source");
    let mut host = AnalysisHost::with_profile(RuleSet::empty(), game::eu4::profile());
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots()
        .expect("initial empty-rules scan");
    assert!(host.snapshot().source_files().is_empty());

    let previous_memo = host.snapshot().entry_scope_memo();
    host.set_ir(game::eu4::first_party_ir().expect("compiled IR"));
    let snapshot = host.snapshot();
    assert!(!Arc::ptr_eq(&previous_memo, &snapshot.entry_scope_memo()));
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
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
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
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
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
fn close_restores_the_backing_disk_candidate() {
    let path = std::env::temp_dir().join(format!("engine-{}.txt", std::process::id()));
    fs::write(&path, "disk").expect("write fixture");
    let mut host = AnalysisHost::new(RuleSet::empty());
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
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
fn disk_requests_follow_writes_and_deletes_without_evicting_other_candidates() {
    let root = temp_root("closed-requests");
    fs::create_dir_all(root.join("events")).unwrap();
    let changed = AbsPath::normalize(&root.join("events/changed.txt"));
    let other = AbsPath::normalize(&root.join("events/other.txt"));
    let old = "country_event = { id = from.1 }";
    let new = "country_event = { id = from.2 }";
    fs::write(&changed, old).unwrap();
    fs::write(&other, old).unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let id = DocumentId::new("file:///events/changed.txt");
    let untouched = DocumentId::new("file:///events/other.txt");
    let overlay = DocumentId::new("pdcloc:///events/changed.txt");
    host.open_document(
        overlay.clone(),
        1,
        "unsaved".to_owned(),
        Some(changed.clone()),
    )
    .unwrap();
    assert!(host.open_disk_document(untouched.clone(), other));
    let saved = host
        .snapshot()
        .document(&untouched)
        .unwrap()
        .hir_handle()
        .unwrap();
    let write = DiskFileChange::new(changed.clone(), DiskFileChangeKind::Changed);
    for rescan in [false, true] {
        assert!(host.open_disk_document(id.clone(), changed.clone()));
        let previous = host.snapshot();
        fs::write(&changed, new).unwrap();
        if rescan {
            host.refresh_source_roots().unwrap();
        } else {
            host.apply_disk_file_changes(std::slice::from_ref(&write))
                .unwrap();
        }
        assert_eq!(previous.document(&id).unwrap().text(), old);
        assert!(host.snapshot().document(&id).is_none());
        assert!(host.open_disk_document(id.clone(), changed.clone()));
        assert_eq!(host.snapshot().document(&id).unwrap().text(), new);
        fs::remove_file(&changed).unwrap();
        if rescan {
            host.refresh_source_roots().unwrap();
        } else {
            host.apply_disk_file_changes(&[DiskFileChange::new(
                changed.clone(),
                DiskFileChangeKind::Deleted,
            )])
            .unwrap();
        }
        assert!(host.snapshot().document(&id).is_none());
        assert!(!host.open_disk_document(id.clone(), changed.clone()));
        assert_eq!(
            host.snapshot().document(&overlay).unwrap().text(),
            "unsaved"
        );
        assert!(Arc::ptr_eq(
            &saved,
            &host
                .snapshot()
                .document(&untouched)
                .unwrap()
                .hir_handle()
                .unwrap()
        ));
        fs::write(&changed, old).unwrap();
        host.refresh_source_roots().unwrap();

        // A candidate read during a transient write can be stale even
        // when the final bytes match the previous index exactly.
        fs::write(&changed, new).unwrap();
        assert!(host.open_disk_document(id.clone(), changed.clone()));
        fs::write(&changed, old).unwrap();
        let before = host.snapshot().revision();
        if rescan {
            host.refresh_source_roots().unwrap();
        } else {
            host.apply_disk_file_changes(std::slice::from_ref(&write))
                .unwrap();
        }
        assert!(host.snapshot().revision() > before);
        assert!(host.snapshot().document(&id).is_none());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn single_source_expands_on_collision_and_overlays_cover_all_physical_twins() {
    let root = temp_root("overlapping-owner-roots");
    fs::create_dir_all(root.join("events")).unwrap();
    let logical = text::LogicalPath::parse("events/owner.txt").unwrap();
    let path = AbsPath::normalize(&root.join(logical.as_str()));
    fs::write(&path, "country_event = { id = own.1 }").unwrap();
    let project = SourceRoot::new(
        SourceRootId::new(2),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    );
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![project.clone()]));
    host.refresh_source_roots().unwrap();
    let single = host.snapshot();
    let candidates = single.resolve(&logical);
    assert_eq!(candidates.len(), 1);
    assert!(candidates[0].active);
    assert_eq!(candidates[0].priority, vfs::root_priority(&project));
    let project_file = candidates[0].file_id.unwrap();
    assert_eq!(
        candidates[0].resolution,
        Some(single.source_files()[&project_file].resolution)
    );

    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Dependency,
            AbsPath::normalize(&root),
        ),
        project,
    ]));
    host.refresh_source_roots().unwrap();
    let layered = host.snapshot();
    let both = layered.resolve(&logical);
    assert_eq!(both.len(), 2);
    assert_eq!(both[0].file_id, Some(project_file));
    assert!(both[0].active);
    let id = DocumentId::new("file:///events/owner.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { id = own.2 }".into(),
        Some(path),
    )
    .unwrap();
    let overlay = host.snapshot();
    let resolved = overlay.resolve(&logical);
    assert_eq!(resolved.len(), 3);
    assert_eq!(resolved[0].document_id.as_ref(), Some(&id));
    assert!(resolved[0].active);
    assert!(
        overlay
            .source_files_with_activity()
            .all(|(_, active)| !active)
    );
    assert_eq!(single.resolve(&logical), candidates);
    assert_eq!(layered.resolve(&logical), both);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn watched_edits_retain_only_unchanged_template_inputs() {
    use crate::CacheDomain;
    let root = temp_root("watched-template-inputs");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    let script = AbsPath::normalize(&root.join("events/test.txt"));
    let effect = AbsPath::normalize(&root.join("common/scripted_effects/helper.txt"));
    let created = AbsPath::normalize(&root.join("events/new.txt"));
    fs::write(&script, "country_event = { id = test.1 }").unwrap();
    fs::write(&effect, "call_me = { add_prestige = $OLD$ }").unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();

    for (path, contents, retain) in [
        (script, "country_event = { id = test.2 }", true),
        (effect.clone(), "call_me = { add_prestige = $NEW$ }", false),
        (effect.clone(), "# removed", false),
        (effect, "call_me = { add_prestige = 2 }", false),
        (created, "country_event = { id = test.3 }", false),
    ] {
        let before = host.snapshot();
        let cache = before.query_cache();
        for (domain, key) in [
            (CacheDomain::Index, "index"),
            (CacheDomain::Documents, "text"),
            (CacheDomain::Definitions, "template"),
        ] {
            cache.insert(before.revision(), domain, key.into(), Arc::new(true));
        }
        fs::write(&path, contents).unwrap();
        host.apply_disk_file_changes(&[DiskFileChange::new(path, DiskFileChangeKind::Changed)])
            .unwrap();
        let after = host.snapshot();
        let rev = after.revision();
        assert!(rev > before.revision());
        assert!(cache.get::<bool>(rev, "index").is_none());
        assert!(cache.get::<bool>(rev, "text").is_none());
        assert_eq!(
            cache.get::<bool>(rev, "template").is_some(),
            retain,
            "{contents}"
        );
        cache.insert(
            before.revision(),
            CacheDomain::Definitions,
            "late".into(),
            Arc::new(true),
        );
        assert_eq!(
            cache.get::<bool>(rev, "late").is_some(),
            retain,
            "{contents}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
