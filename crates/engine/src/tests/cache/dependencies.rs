use super::*;

#[test]
fn dependency_index_cache_installs_into_a_configured_root_without_rescanning() {
    let root = temp_root("dependency-cache");
    let dependency = root.join("dependency");
    fs::create_dir_all(dependency.join("common/scripted_effects"))
        .expect("scripted effects directory");
    fs::create_dir_all(dependency.join("events")).expect("event directory");
    fs::write(
        dependency.join("common/scripted_effects/dep_effects.txt"),
        "dep_cached_effect = { value = $amount$ }\n",
    )
    .expect("dynamic definitions");
    fs::write(
        dependency.join("events/dep_events.txt"),
        "country_event = { id = dep.1 immediate = { dep_cached_effect = { amount = 1 } } }\n",
    )
    .expect("dependency events");
    let (dependency_root, loaded) = build_dependency_cache(&root, &dependency, 42);

    // The cache restores the non-Vanilla root identity.
    assert_eq!(loaded.source_root().id, dependency_root.id);
    assert_eq!(loaded.source_root().kind, SourceRootKind::Dependency);

    // Install into a workspace where the dependency root is configured but not scanned.
    let mut host = eu4_host_with(game::eu4::runtime_rules().unwrap());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        dependency_root.clone(),
    ]));
    host.install_index_cache(loaded)
        .expect("install dependency cache");
    let snapshot = host.snapshot();
    let definition = snapshot
        .index()
        .active_definition("event", "dep.1")
        .expect("cached dependency definition is queryable");
    assert_eq!(
        snapshot
            .source_files()
            .get(&definition.file_id)
            .expect("dependency file metadata")
            .root_id,
        dependency_root.id
    );
    assert!(
        snapshot.file_state(definition.file_id).is_none(),
        "cached dependency files are never materialized"
    );
    assert!(snapshot.index().references_iter().any(|(_, reference)| {
        &*reference.kind == "scripted_effect" && &*reference.name == "dep_cached_effect"
    }));
    let dynamic_after_install = snapshot
        .index()
        .active_dynamic_definition("scripted_effect", "dep_cached_effect")
        .expect("cached dependency definition remains active");
    assert!(dynamic_after_install.template.is_some());
    let kinds = snapshot
        .index()
        .references_iter()
        .map(|(_, reference)| (&*reference.kind, &*reference.name))
        .collect::<Vec<_>>();
    assert!(
        kinds.contains(&("scripted_effect", "dep_cached_effect")),
        "scripted_effect references after install: {kinds:?}"
    );

    // A subsequent root refresh must skip the installed cache root.
    host.refresh_source_roots().expect("refresh workspace");
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "dep.1")
            .is_some()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dependency_index_cache_rejects_an_unrelated_configured_root() {
    let root = temp_root("dependency-mismatch");
    let dependency = root.join("dependency");
    fs::create_dir_all(dependency.join("events")).expect("event directory");
    fs::write(
        dependency.join("events/mismatch.txt"),
        "country_event = { id = mismatch.1 }\n",
    )
    .expect("dependency events");
    let (_, loaded) = build_dependency_cache(&root, &dependency, 7);

    // The configured root claims the same id but a different directory.
    let other = root.join("other");
    fs::create_dir_all(&other).expect("other directory");
    let mut host = eu4_host_with(game::eu4::runtime_rules().unwrap());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(7),
        SourceRootKind::Dependency,
        AbsPath::normalize(&fs::canonicalize(&other).expect("canonical other root")),
    )]));
    assert!(matches!(
        host.install_index_cache(loaded),
        Err(IndexCacheError::InvalidData(_))
    ));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn replace_path_masks_cache_disk_and_overlay_below_the_declaring_layer() {
    let root = temp_root("replace-path");
    let layer = |n, kind, name: &str| {
        let path = root.join(name);
        fs::create_dir_all(path.join("common/scripted_effects")).unwrap();
        fs::create_dir_all(path.join("events")).unwrap();
        fs::write(
            path.join(format!("common/scripted_effects/{name}.txt")),
            format!("{name}_effect = {{ set_country_flag = {name}_flag }}"),
        )
        .unwrap();
        fs::write(
            path.join("events/same.txt"),
            format!("country_event = {{ id = {name}.1 }}"),
        )
        .unwrap();
        SourceRoot::new(
            SourceRootId::new(n),
            kind,
            AbsPath::canonicalize(&path).unwrap(),
        )
    };
    let base = layer(0, SourceRootKind::Vanilla, "base");
    let dep = layer(1, SourceRootKind::Dependency, "dep");
    let project = layer(2, SourceRootKind::Project, "project");
    let mut builder = eu4_host();
    builder.apply_change(WorkspaceChange::SetSourceRoots(vec![base.clone()]));
    builder.refresh_source_roots().unwrap();
    let cache_path = root.join("vanilla.pdcindex");
    IndexCache::from_snapshot(&builder.snapshot())
        .unwrap()
        .save(&cache_path)
        .unwrap();
    let dep_descriptor = AbsPath::normalize(&dep.path.join("descriptor.mod"));
    let project_descriptor = AbsPath::normalize(&project.path.join("descriptor.mod"));
    let masks = r#"replace_path = "common/scripted_effects""#;
    fs::write(&dep_descriptor, masks).unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        dep.clone(),
        project.clone(),
    ]));
    host.refresh_source_roots().unwrap();
    host.install_index_cache(IndexCache::load(&cache_path).unwrap())
        .unwrap();
    let visible = |s: &AnalysisSnapshot, name: &str| {
        s.index()
            .active_definition("scripted_effect", name)
            .is_some()
    };
    let first = host.snapshot();
    assert!(!visible(&first, "base_effect"));
    assert!(visible(&first, "dep_effect"));
    assert!(visible(&first, "project_effect"));
    let hidden = LogicalPath::parse("common/scripted_effects/base.txt").unwrap();
    assert_eq!(first.resolve(&hidden).len(), 1);
    assert!(!first.resolve(&hidden)[0].active);
    let same = first.resolve(&LogicalPath::parse("events/same.txt").unwrap());
    assert!(
        same.iter()
            .any(|candidate| candidate.active && candidate.priority == 2)
    );
    let overlay = DocumentId::new("file:///overlay.txt");
    host.open_document(
        overlay.clone(),
        1,
        "overlay_only = { }".into(),
        Some(AbsPath::normalize(
            &dep.path.join("common/scripted_effects/new.txt"),
        )),
    )
    .unwrap();
    assert!(host.snapshot().source_is_effective(Some(&overlay), None));
    let descriptor = DocumentId::new("file:///project/descriptor.mod");
    host.stage_open_document(
        descriptor.clone(),
        1,
        masks.to_owned(),
        Some(project_descriptor.clone()),
    )
    .unwrap();
    let masked = host.snapshot();
    assert!(!visible(&masked, "dep_effect"));
    assert!(visible(&masked, "project_effect"));
    assert!(!masked.source_is_effective(Some(&overlay), None));
    assert!(masked.suppressed_overlay_documents().contains(&overlay));
    assert!(visible(&first, "dep_effect"), "immutable earlier snapshot");
    host.apply_document_changes(&descriptor, 2, &[TextChange::full("")])
        .unwrap();
    assert!(visible(&host.snapshot(), "dep_effect"));
    assert!(host.snapshot().source_is_effective(Some(&overlay), None));
    assert!(!visible(&host.snapshot(), "base_effect"));
    host.close_document(&descriptor).unwrap();
    fs::remove_file(&dep_descriptor).unwrap();
    host.apply_disk_file_changes(&[DiskFileChange::new(
        dep_descriptor,
        DiskFileChangeKind::Deleted,
    )])
    .unwrap();
    assert!(
        visible(&host.snapshot(), "base_effect"),
        "deleting the declaration reveals the retained cache"
    );
    assert!(host.snapshot().resolve(&hidden)[0].active);
    fs::write(&project_descriptor, masks).unwrap();
    host.apply_disk_file_changes(&[DiskFileChange::new(
        project_descriptor,
        DiskFileChangeKind::Created,
    )])
    .unwrap();
    assert!(!visible(&host.snapshot(), "base_effect"));
    assert!(!visible(&host.snapshot(), "dep_effect"));
    let launcher = AbsPath::normalize(&root.join("launch.mod"));
    fs::write(&launcher, "name = other").unwrap();
    host.set_mod_descriptors(BTreeMap::from([(project.path.clone(), launcher.clone())]));
    assert!(visible(&host.snapshot(), "base_effect"));
    assert!(visible(&host.snapshot(), "dep_effect"));
    fs::write(&launcher, masks).unwrap();
    host.apply_disk_file_changes(&[DiskFileChange::new(launcher, DiskFileChangeKind::Changed)])
        .unwrap();
    assert!(!visible(&host.snapshot(), "dep_effect"));
    assert!(visible(&host.snapshot(), "project_effect"));
    drop(host);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cached_dependency_retains_offline_replace_paths_without_using_its_id_as_order() {
    let root = temp_root("offline-descriptor");
    let mut host = eu4_host();
    let make_root = |name: &str, kind, id, order| {
        let p = root.join(name);
        fs::create_dir_all(p.join("common/scripted_effects")).unwrap();
        fs::write(
            p.join(format!("common/scripted_effects/{name}.txt")),
            format!("{name}_fx = {{ }}"),
        )
        .unwrap();
        let mut r = SourceRoot::new(
            SourceRootId::new(id),
            kind,
            AbsPath::canonicalize(&p).unwrap(),
        );
        r.name = Some(name.into());
        r.order = order;
        r
    };
    let project = make_root("project", SourceRootKind::Project, u32::MAX, 3);
    let base = make_root("base", SourceRootKind::Vanilla, 0, 0);
    let dep = make_root("dependency", SourceRootKind::Dependency, 4_000_000, 1);
    let higher = make_root("higher", SourceRootKind::Dependency, 5, 2);
    fs::write(
        dep.path.join("descriptor.mod"),
        "replace_path = common/scripted_effects",
    )
    .unwrap();
    let mut builder = eu4_host();
    builder.apply_change(WorkspaceChange::SetSourceRoots(vec![dep.clone()]));
    builder.refresh_source_roots().unwrap();
    let cache = root.join("dependency.pdcindex");
    IndexCache::from_snapshot(&builder.snapshot())
        .unwrap()
        .save(&cache)
        .unwrap();
    drop(builder);
    fs::rename(&dep.path, root.join("offline")).unwrap();
    let mut cached = IndexCache::load(&cache).unwrap();
    cached.configure_dependency(&dep).unwrap();
    assert_eq!(cached.source_root().order, 1);
    assert_eq!(cached.source_root().name.as_deref(), Some("dependency"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![base, higher, project]));
    host.refresh_source_roots().unwrap();
    host.install_index_cache(cached).unwrap();
    host.refresh_source_roots().unwrap();
    let snap = host.snapshot();
    assert!(
        snap.index()
            .active_definition("scripted_effect", "base_fx")
            .is_none()
    );
    for visible in ["dependency_fx", "higher_fx", "project_fx"] {
        assert!(
            snap.index()
                .active_definition("scripted_effect", visible)
                .is_some(),
            "{visible}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn live_rescans_with_installed_layers_match_fresh_builds() {
    let root = temp_root("cached-rescans");
    let dependency = root.join("dep");
    let project = root.join("mod");
    for base in [&dependency, &project] {
        fs::create_dir_all(base.join("common/scripted_effects")).unwrap();
        fs::create_dir_all(base.join("events")).unwrap();
    }
    fs::write(
        dependency.join("common/scripted_effects/base.txt"),
        "shared = { set_country_flag = base_flag }\nonly_dep = { add_prestige = 1 }\n",
    )
    .unwrap();
    fs::write(
        dependency.join("events/base.txt"),
        "country_event = { id = scenario.1 immediate = { shared = yes } }\n",
    )
    .unwrap();
    let (dep, cache) = build_dependency_cache(&root, &dependency, 1);
    let project_root = SourceRoot::new(
        SourceRootId::new(2),
        SourceRootKind::Project,
        AbsPath::canonicalize(&project).unwrap(),
    );
    let mut host = {
        let mut host = eu4_host_with(game::eu4::runtime_rules().unwrap());
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![
            dep,
            project_root.clone(),
        ]));
        host.install_index_cache(cache).unwrap();
        host
    };
    let initial = host.snapshot();
    let event = project.join("events/live.txt");
    let effects = project.join("common/scripted_effects/live.txt");
    let replacement = project.join("common/scripted_effects/base.txt");
    let descriptor = project.join("descriptor.mod");
    for step in 0..9 {
        let listing = host.snapshot().source_files_handle();
        match step {
            0 => fs::write(
                &event,
                "country_event = { id = scenario.2 immediate = { shared = yes } }\n",
            )
            .unwrap(),
            1 => fs::write(
                &effects,
                "shared = { set_country_flag = live_flag }\nshared = { add_prestige = 3 }\n",
            )
            .unwrap(),
            2 => fs::write(
                &event,
                "country_event = { id = scenario.2 immediate = { only_dep = yes } }\n",
            )
            .unwrap(),
            3 => fs::write(&effects, "renamed = { add_prestige = $amount$ }\n").unwrap(),
            4 => fs::write(
                &replacement,
                "new_effect = { set_country_flag = replacement_flag }",
            )
            .unwrap(),
            5 => fs::remove_file(&replacement).unwrap(),
            6 => fs::write(&descriptor, "replace_path = \"common/scripted_effects\"").unwrap(),
            7 => {
                fs::remove_file(&descriptor).unwrap();
                fs::remove_file(&effects).unwrap();
            }
            _ => fs::remove_file(&event).unwrap(),
        }
        let report = host.refresh_source_roots().unwrap();
        let current = host.snapshot();
        assert_eq!(
            Arc::ptr_eq(&listing, &current.source_files_handle()),
            matches!(step, 2 | 3 | 6),
            "metadata reuse at step {step}"
        );
        // Construct the expected index directly from the materialized live
        // states and original cache. No old candidate buckets participate.
        let cached = initial.index().shards.values().cloned();
        let live = current
            .source_files()
            .keys()
            .filter_map(|&id| current.file_state(id))
            .map(|state| state.shard_handle());
        let mut expected = WorkspaceIndex::from_shards_in_layers_resolved(
            cached.chain(live),
            current.index().directory_overrides().clone(),
            &vfs::scan::source_priorities(current.source_roots(), current.source_files()),
            &WorkspaceScanToken::new(),
        )
        .unwrap();
        expected.replace_all_position_ranges(current.index().position_ranges().clone());
        assert_eq!(current.index(), &expected, "step {step}");
        host.refresh_source_roots().unwrap();
        assert!(
            std::ptr::eq(current.index(), host.snapshot().index()),
            "unchanged step {step}"
        );
        assert!(
            initial
                .index()
                .active_definition("scripted_effect", "only_dep")
                .is_some()
        );
        assert_eq!(report.scanned_roots, vec![project_root.id]);
        if step == 1 {
            let before = host.snapshot();
            let token = WorkspaceScanToken::new();
            token.cancel();
            assert!(matches!(
                host.refresh_source_roots_cancellable(&token),
                Err(WorkspaceError::Cancelled)
            ));
            assert_eq!(host.snapshot().revision(), before.revision());
        }
    }
    assert_eq!(host.snapshot().index(), initial.index());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn diagnostics_context_tracks_same_path_cache_reinstalls_and_directory_masks() {
    let root = temp_root("diagnostics-layers");
    let dependency = root.join("dep");
    let project = root.join("mod");
    fs::create_dir_all(dependency.join("events")).unwrap();
    fs::create_dir_all(&project).unwrap();
    let file = dependency.join("events/base.txt");
    fs::write(&file, "country_event = { id = scenario.1 }\n").unwrap();
    let (dep, cache) = build_dependency_cache(&root, &dependency, 1);
    let mut host = eu4_host_with(game::eu4::runtime_rules().unwrap());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        dep,
        SourceRoot::new(
            SourceRootId::new(2),
            SourceRootKind::Project,
            AbsPath::canonicalize(&project).unwrap(),
        ),
    ]));
    host.install_index_cache(cache).unwrap();
    let fingerprint = |host: &AnalysisHost| crate::workspace_context_fingerprint(&host.snapshot());
    let before = fingerprint(&host);
    host.refresh_source_roots().unwrap();
    assert_eq!(before, fingerprint(&host));
    fs::write(&file, "country_event = { id = scenario.2 }\n").unwrap();
    let (_, new_cache) = build_dependency_cache(&root.join("new"), &dependency, 1);
    // Installed IDs cannot collide. Drop the dependency, then bring the
    // identical root list back with a replacement cache for the same paths.
    let roots = host.snapshot().source_roots().to_vec();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![roots[1].clone()]));
    host.refresh_source_roots().unwrap();
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.install_index_cache(new_cache).unwrap();
    let reinstalled = fingerprint(&host);
    assert_ne!(before, reinstalled);
    fs::write(project.join("descriptor.mod"), "replace_path = \"events\"").unwrap();
    host.refresh_source_roots().unwrap();
    assert_ne!(reinstalled, fingerprint(&host));
    fs::remove_dir_all(root).unwrap();
}
