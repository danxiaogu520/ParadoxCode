use super::*;

#[test]
fn vanilla_cache_preserves_dynamic_definition_references_without_hir() {
    let root = temp_root("vanilla-scripted-cache");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("common/scripted_effects"))
        .expect("scripted effects directory");
    fs::create_dir_all(vanilla.join("events")).expect("event directory");
    fs::write(
        vanilla.join("common/scripted_effects/defs.txt"),
        "cached_effect = { value = $amount$ [[optional] value = $optional$ ] }\n",
    )
    .expect("dynamic definitions");
    fs::write(
        vanilla.join("events/use.txt"),
        "country_event = { immediate = { cached_effect = { amount = 1 } } }\n",
    )
    .expect("dynamic call");

    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut host = eu4_host_with(rules);
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
        ),
    ]));
    host.refresh_source_roots().expect("scan Vanilla");
    let snapshot = host.snapshot();
    assert!(snapshot.source_files().keys().all(|file_id| {
        snapshot
            .file_state(*file_id)
            .is_some_and(|state| state.parsed().is_none() && state.hir().is_none())
    }));
    assert!(snapshot.index().references_iter().any(|(_, reference)| {
        reference.kind.as_ref() == "scripted_effect" && reference.name.as_ref() == "cached_effect"
    }));
    let signature = snapshot
        .index()
        .active_dynamic_definition("scripted_effect", "cached_effect")
        .expect("signature before caching");
    assert!(
        signature.template.is_some(),
        "live index omitted dynamic template"
    );
    assert_eq!(
        signature.parameters,
        vec![
            DynamicParameterSignature {
                name: "amount".to_owned(),
                required: true,
            },
            DynamicParameterSignature {
                name: "optional".to_owned(),
                required: false,
            },
        ]
    );

    let cache = IndexCache::from_snapshot(&snapshot).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    let loaded = IndexCache::load(&cache_path).expect("load cache");
    assert!(loaded.index().references_iter().any(|(_, reference)| {
        reference.kind.as_ref() == "scripted_effect" && reference.name.as_ref() == "cached_effect"
    }));
    assert_eq!(
        loaded
            .index()
            .active_dynamic_definition("scripted_effect", "cached_effect")
            .expect("signature after caching"),
        signature
    );
    let connection = rusqlite::Connection::open(&cache_path).expect("open cache for corruption");
    connection
        .execute(
            "UPDATE dynamic_definitions SET template_payload = ?1 WHERE name = ?2",
            rusqlite::params![b"{}".as_slice(), "cached_effect"],
        )
        .expect("corrupt template payload");
    drop(connection);
    assert!(matches!(
        IndexCache::load(&cache_path),
        Err(IndexCacheError::InvalidData(_))
    ));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn ir_cache_refresh_relower_unchanged_references_after_definition_appears() {
    let root = temp_root("ir-cache-cross-file-ref");
    let project = root.join("project");
    fs::create_dir_all(project.join("common/scripted_effects")).expect("definitions directory");
    fs::create_dir_all(project.join("events")).expect("events directory");
    fs::write(
        project.join("events/use.txt"),
        "country_event = { immediate = { newly_added_effect = { } } }\n",
    )
    .expect("write call before definition");
    let rules = game::eu4::runtime_rules().expect("first-party legacy rules");
    let ir = game::eu4::first_party_ir().expect("first-party rules IR");
    let mut host = AnalysisHost::with_ir(rules.clone(), game::eu4::profile(), ir.clone());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&fs::canonicalize(&project).expect("canonical project root")),
    )]));
    host.refresh_source_roots().expect("initial scan");
    let cache = IndexCache::from_snapshot(&host.snapshot()).expect("cache before definition");
    assert!(!cache.index().references_iter().any(|(_, reference)| {
        reference.kind.as_ref() == "scripted_effect"
            && reference.name.as_ref() == "newly_added_effect"
    }));

    fs::write(
        project.join("common/scripted_effects/new.txt"),
        "newly_added_effect = { add_treasury = 1 }\n",
    )
    .expect("write new definition");
    let refreshed = cache
        .refresh_with_ir(&rules, &game::eu4::profile(), &ir)
        .expect("refresh rebuilds cross-file facts");
    assert!(
        refreshed.index().references_iter().any(|(_, reference)| {
            reference.kind.as_ref() == "scripted_effect"
                && reference.name.as_ref() == "newly_added_effect"
        }),
        "unchanged call file must be re-lowered after workspace definitions change"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn corrupted_navigation_position_is_rejected_without_symbol_table_scans() {
    let root = temp_root("vanilla-position-cache");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("events")).expect("event directory");
    fs::write(
        vanilla.join("events/position.txt"),
        "country_event = { id = corrupted.position }",
    )
    .expect("vanilla event");

    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut host = eu4_host_with(rules);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
    )]));
    host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&host.snapshot()).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    assert!(IndexCache::load(&cache_path).is_ok(), "valid cache loads");

    let connection = rusqlite::Connection::open(&cache_path).expect("open cache for corruption");
    connection
        .execute("UPDATE navigation_positions SET payload = X'00'", [])
        .expect("corrupt navigation payload");
    drop(connection);
    assert!(matches!(
        IndexCache::load(&cache_path),
        Err(IndexCacheError::InvalidData(_))
    ));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn lazy_reference_load_serves_skipped_kinds_from_disk() {
    let root = temp_root("lazy-refs");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("events")).expect("events directory");
    fs::create_dir_all(vanilla.join("common/scripted_effects"))
        .expect("scripted effects directory");
    fs::write(
        vanilla.join("events/definitions.txt"),
        "country_event = { id = vanilla.1 }\n",
    )
    .expect("event definition");
    fs::write(
        vanilla.join("common/scripted_effects/fixture.txt"),
        "effect_a = { country_event = { id = vanilla.1 } }\n",
    )
    .expect("dynamic definition with a call site");

    let mut vanilla_host = eu4_host();
    vanilla_host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
        ),
    ]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let rules = vanilla_host.snapshot().rules().clone();
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");

    let full = IndexCache::load(&cache_path).expect("full load materializes all references");
    let lazy = IndexCache::load_cancellable_for_install_with_progress(
        &cache_path,
        &WorkspaceScanToken::new(),
        None,
        Some(&rules),
        &[],
    )
    .expect("lazy load");

    let materialized = |index: &crate::WorkspaceIndex| -> std::collections::BTreeSet<(String, String, u64, text::TextRange)> {
        index
            .references_iter()
            .map(|(file_id, reference)| {
                (
                    reference.kind.to_string(),
                    reference.name.to_string(),
                    file_id.get(),
                    reference.range,
                )
            })
            .collect()
    };
    let full_refs = materialized(full.index());
    assert!(
        !full_refs.is_empty(),
        "fixture must harvest at least one reference"
    );
    let lazy_refs = materialized(lazy.index());
    assert!(
        lazy_refs.len() < full_refs.len(),
        "lazy load must skip the non-dynamic reference kinds"
    );

    fs::create_dir_all(root.join("current/events")).expect("current directory");
    let mut host = eu4_host();
    host.apply_change(super::super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(u32::MAX),
            SourceRootKind::Project,
            AbsPath::normalize(
                &fs::canonicalize(root.join("current")).expect("canonical current root"),
            ),
        ),
    ]));
    host.install_index_cache(lazy).expect("install lazy cache");
    let snapshot = host.snapshot();
    let mut reconstructed = materialized(snapshot.index());
    for (kind, name, ..) in &full_refs {
        for (file_id, reference) in snapshot.lazy_references_for(kind, name) {
            reconstructed.insert((
                reference.kind.to_string(),
                reference.name.to_string(),
                file_id.get(),
                reference.range,
            ));
        }
    }
    assert_eq!(
        full_refs, reconstructed,
        "lazy store plus materialized dynamic references must reconstruct the full set"
    );

    let (kind, name, ..) = full_refs.iter().next().unwrap();
    let indexed = crate::index_cache::ReferenceIndexStore::new(&cache_path)
        .references_for(&kind.to_ascii_uppercase(), &name.to_ascii_uppercase());
    assert!(!indexed.is_empty());
    // Simulate the older layout and confirm the reader needs no schema writes.
    let connection = rusqlite::Connection::open(&cache_path).unwrap();
    connection
        .execute("DROP INDEX idx_symbol_references_kind_name", [])
        .unwrap();
    drop(connection);
    let bytes_before = fs::read(&cache_path).unwrap();
    let legacy =
        crate::index_cache::ReferenceIndexStore::new(&cache_path).references_for(kind, name);
    assert_eq!(legacy, indexed);
    assert_eq!(bytes_before, fs::read(&cache_path).unwrap());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn ir_catalog_lazy_cache_retains_template_references_for_the_call_graph() {
    let root = temp_root("ir-template-cache");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    fs::write(
        root.join("common/scripted_effects/test.txt"),
        "cached_effect = { add_prestige = 1 }",
    )
    .unwrap();
    fs::write(
        root.join("events/test.txt"),
        "country_event = { id = cache.1 title = cache.title immediate = { cached_effect = yes } }",
    )
    .unwrap();
    let ir = game::eu4::first_party_ir().unwrap();
    let rules = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(rules.clone(), ir.game.profile.clone(), ir);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&root).unwrap()),
    )]));
    host.refresh_source_roots().unwrap();
    let cache_path = root.join("vanilla.pdcindex");
    IndexCache::from_snapshot(&host.snapshot())
        .unwrap()
        .save(&cache_path)
        .unwrap();
    let cache = IndexCache::load_cancellable_for_install_with_progress(
        &cache_path,
        &WorkspaceScanToken::new(),
        None,
        Some(&rules),
        &[],
    )
    .unwrap();
    assert!(cache.index().references_iter().any(|(_, reference)| {
        reference.kind.as_ref() == "scripted_effect" && reference.name.as_ref() == "cached_effect"
    }));
    assert!(
        !cache
            .index()
            .references_iter()
            .any(|(_, reference)| { reference.kind.as_ref() == "localisation" }),
        "non-template references remain lazy"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unfinished_reference_discovery_survives_cache_round_trip_and_install() {
    let root = temp_root("reference-coverage");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    fs::write(
        root.join("common/scripted_effects/owned.txt"),
        "writer_owned = { set_country_flag = $A$$B$ }",
    )
    .unwrap();
    fs::write(root.join("events/owned.txt"),
        "country_event = { id = coverage.1 immediate = { writer_owned = { A = prefix B = suffix } } }").unwrap();
    let ir = game::eu4::first_party_ir().unwrap();
    let mut host = AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.clone(),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let snapshot = host.snapshot();
    let file = snapshot
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/owned.txt")
        .unwrap();
    assert!(
        !snapshot
            .index()
            .shard(file.id)
            .unwrap()
            .reference_coverage_known
    );
    let path = root.join("coverage.pdcindex");
    IndexCache::from_snapshot(&snapshot)
        .unwrap()
        .save(&path)
        .unwrap();
    let loaded = IndexCache::load(&path).unwrap();
    assert!(
        !loaded
            .index()
            .shard(file.id)
            .unwrap()
            .reference_coverage_known
    );
    let mut installed = AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir,
    );
    installed.install_index_cache(loaded).unwrap();
    assert!(
        !installed
            .snapshot()
            .index()
            .shard(file.id)
            .unwrap()
            .reference_coverage_known
    );
    assert!(installed.snapshot().file_state(file.id).is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn template_batches_preserve_owners_validate_payloads_and_honor_cancellation() {
    use std::fmt::Write as _;
    let root = temp_root("template-batches");
    let source = root.join("source");
    let effects = source.join("common/scripted_effects");
    fs::create_dir_all(&effects).unwrap();
    for file in 0..2 {
        let mut body = String::new();
        for i in 0..600 {
            writeln!(
                body,
                "batch_{file}_{i} = {{ value = $amount$ extra = {i} }}"
            )
            .unwrap();
        }
        fs::write(effects.join(format!("effects_{file}.txt")), body).unwrap();
    }
    let (_, expected) = build_dependency_cache(&root, &source, 7);
    let path = root.join("cache/dependency.pdcindex");
    let connection = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(connection.execute(
        "UPDATE dynamic_definitions SET template_payload = CAST(template_payload || ?1 AS BLOB)
         WHERE name = 'batch_0_19'",
        [" ".repeat(513 * 1024)],
    ).unwrap(),1);
    let loaded = IndexCache::load(&path).unwrap();
    assert_eq!(loaded.index(), expected.index());
    for file in 0..2 {
        for i in 0..600 {
            let name = format!("batch_{file}_{i}");
            let signature = loaded
                .index()
                .active_dynamic_definition("scripted_effect", &name)
                .unwrap();
            assert_eq!(
                signature.template.as_ref().unwrap().name.as_str(),
                name.as_str()
            );
            assert_eq!(signature.parameters[0].name, "amount");
        }
    }
    let cancellation = WorkspaceScanToken::new();
    let cancel_after_definitions = |done, _| {
        if done > 2 {
            cancellation.cancel();
        }
    };
    assert!(matches!(
        IndexCache::load_cancellable_for_install_with_progress(
            &path,
            &cancellation,
            Some(&cancel_after_definitions),
            None,
            &[],
        ),
        Err(IndexCacheError::Cancelled)
    ));
    assert_eq!(
        connection
            .execute(
                "UPDATE dynamic_definitions SET template_payload = (
            SELECT template_payload FROM dynamic_definitions WHERE name = 'batch_1_349'
         ) WHERE name = 'batch_0_349'",
                [],
            )
            .unwrap(),
        1
    );
    drop(connection);
    assert!(
        matches!(IndexCache::load(&path), Err(IndexCacheError::InvalidData(message))
        if message.contains("template identity"))
    );
    fs::remove_dir_all(root).unwrap();
}
