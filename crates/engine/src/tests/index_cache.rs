use super::*;
use text::AbsPath;

#[test]
fn ir_parameterized_symbol_membership_and_links_survive_cache_and_overlay_masking() {
    use ::index::IndexSymbolFacts;
    use rules::ir::SymbolFacts;
    let root = temp_root("ir-parameterized-symbols");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    let writer = root.join("common/scripted_effects/defs.txt");
    fs::write(&writer, "writer = { set_country_flag = PREFIX_$name$_END save_event_target_as = TARGET_$name$_END }").unwrap();
    fs::write(root.join("events/use.txt"), "country_event = { id = patterns.1 trigger = { has_country_flag = PREFIX_alpha_END } immediate = { event_target:TARGET_alpha_END = { set_country_flag = linked_pattern_flag } } }").unwrap();
    let ir = game::eu4::first_party_ir().unwrap();
    let mut host = AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.clone(),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&root).unwrap()),
    )]));
    host.refresh_source_roots().unwrap();
    let assert_patterns = |index: &WorkspaceIndex| {
        let facts = IndexSymbolFacts::new(&ir, index, &[]);
        for (kind, name) in [
            ("country_flag", "PREFIX_alpha_END"),
            ("event_target", "TARGET_alpha_END"),
        ] {
            assert!(facts.type_member(ir.type_by_name(kind).unwrap(), name));
            if !ir.type_info(ir.type_by_name(kind).unwrap()).open {
                assert!(!facts.type_member(ir.type_by_name(kind).unwrap(), "unrelated_name"));
            }
        }
        assert!(
            index
                .references_iter()
                .any(|(_, reference)| reference.kind.as_ref() == "event_target"
                    && reference.name.as_ref() == "TARGET_alpha_END")
        );
    };
    assert_patterns(host.snapshot().index());
    let path = root.join("cache.pdcindex");
    IndexCache::from_snapshot(&host.snapshot())
        .unwrap()
        .save(&path)
        .unwrap();
    let cache = IndexCache::load(&path).unwrap();
    assert_patterns(cache.index());
    let original_file = cache
        .index()
        .active_definition("scripted_effect", "writer")
        .unwrap()
        .file_id;
    let id = DocumentId::new(format!("file://{}", writer.display()));
    host.open_document(
        id.clone(),
        1,
        "writer = { }".into(),
        Some(AbsPath::normalize(&writer)),
    )
    .unwrap();
    let snapshot = host.snapshot();
    let overlays = vec![std::sync::Arc::new(
        snapshot.document(&id).unwrap().hir().unwrap().clone(),
    )];
    let hidden = std::collections::BTreeSet::from([original_file]);
    let facts = IndexSymbolFacts::with_overlay_files(&ir, cache.index(), &overlays, &hidden);
    assert!(!facts.type_member(ir.type_by_name("country_flag").unwrap(), "PREFIX_alpha_END"));
    drop(snapshot);
    host.close_document(&id).unwrap();
    assert_patterns(host.snapshot().index());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ir_template_payload_symbols_and_dependent_links_survive_cache_roundtrip() {
    let root = temp_root("ir-payload-symbols");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    fs::write(
        root.join("common/scripted_effects/defs.txt"),
        "writer = { $payload$ tooltip = { $payload$ } } reader = { if = { limit = { tag = $country$ } } }",
    )
    .unwrap();
    fs::write(root.join("events/defs.txt"), "country_event = { id = payload.1 immediate = { writer = { payload = \"set_country_flag = payload_flag save_event_target_as = payload_target\" } reader = { country = FRA } } }").unwrap();
    fs::write(root.join("events/use.txt"), format!("# {}\ncountry_event = {{ id = payload.2 trigger = {{ has_country_flag = payload_flag }} immediate = {{ event_target:payload_target = {{ set_country_flag = linked_flag }} }} }}", "padding ".repeat(40_000))).unwrap();
    for i in 0..40 {
        fs::write(root.join(format!("events/batch_{i}.txt")), format!(
            "country_event = {{ id = batch.{i} trigger = {{ has_country_flag = payload_flag }} }}",
        )).unwrap();
    }
    let ir = game::eu4::first_party_ir().unwrap();
    let rules = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(rules.clone(), ir.game.profile.clone(), ir.clone());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&root).unwrap()),
    )]));
    let mut serial_host = host.clone();
    let serial_limits = WorkspaceScanLimits {
        max_workers: 1,
        ..WorkspaceScanLimits::default()
    };
    serial_host
        .refresh_source_roots_with_limits(serial_limits)
        .unwrap();
    host.refresh_source_roots().unwrap();
    assert_eq!(host.snapshot().index(), serial_host.snapshot().index());
    let assert_symbols = |index: &WorkspaceIndex| {
        assert!(
            index
                .active_definition("scripted_effect", "writer")
                .is_some()
        );
        assert!(
            index.references_iter().any(|(_, reference)| {
                reference.kind.as_ref() == "scripted_effect" && reference.name.as_ref() == "writer"
            }),
            "cross-file calls must resolve against the scanned candidate definitions"
        );
        for (kind, name) in [
            ("country_flag", "payload_flag"),
            ("event_target", "payload_target"),
            ("country_flag", "linked_flag"),
        ] {
            assert_eq!(
                index
                    .definitions_iter()
                    .filter(|def| def.kind.as_ref() == kind && def.name.as_ref() == name)
                    .count(),
                1,
                "{kind}:{name}"
            );
        }
        assert!(
            index
                .references_iter()
                .any(|(_, reference)| reference.kind.as_ref() == "country_flag"
                    && reference.name.as_ref() == "payload_flag")
        );
        assert!(
            index
                .references_iter()
                .any(|(_, reference)| reference.kind.as_ref() == "event_target"
                    && reference.name.as_ref() == "payload_target")
        );
        assert_eq!(
            index
                .references_iter()
                .filter(|(_, reference)| reference.kind.as_ref() == "country_tag"
                    && reference.name.as_ref() == "FRA")
                .count(),
            1
        );
    };
    assert_symbols(host.snapshot().index());
    // Compare the optimized dependency replay against a full rebuild of every
    // file on every pass. The payload target unlocks a definition in another
    // file, so this also exercises propagation beyond the first replay.
    let snapshot = host.snapshot();
    let files = snapshot.source_files();
    let mut full = WorkspaceIndex::from_shards(files.values().map(|file| {
        ::index::build_file_state_with_ir(
            file,
            fs::read_to_string(&file.physical_path).unwrap(),
            1,
            &rules,
            &ir.game.profile,
            &ir,
            None,
        )
        .shard_handle()
    }));
    for pass in 0..32 {
        let facts = ::index::IndexSymbolFacts::new(&ir, &full, &[]);
        let rebuilt = WorkspaceIndex::from_shards(files.values().map(|file| {
            ::index::build_file_state_with_ir_and_facts(
                file,
                fs::read_to_string(&file.physical_path).unwrap(),
                1,
                &rules,
                &ir.game.profile,
                &ir,
                &facts,
                None,
            )
            .shard_handle()
        }));
        let stable = full
            .shards
            .iter()
            .all(|(id, shard)| shard.same_symbol_facts(&rebuilt.shards[id]));
        full = rebuilt;
        if stable {
            break;
        }
        assert!(pass < 31, "reference replay must stabilize");
    }
    assert_eq!(snapshot.index().shards, full.shards);
    drop(snapshot);
    let path = root.join("cache.pdcindex");
    IndexCache::from_snapshot(&host.snapshot())
        .unwrap()
        .save(&path)
        .unwrap();
    let cache = IndexCache::load(&path).unwrap();
    assert_symbols(cache.index());
    let refreshed = cache
        .refresh_with_ir(&rules, &ir.game.profile, &ir)
        .unwrap();
    assert_symbols(refreshed.index());
    fs::write(
        root.join("common/scripted_effects/defs.txt"),
        "writer = { custom_tooltip = $payload$ }",
    )
    .unwrap();
    let refreshed = refreshed
        .refresh_with_ir(&rules, &ir.game.profile, &ir)
        .unwrap();
    assert!(!refreshed.index().definitions_iter().any(|def| def.name.as_ref() == "payload_flag" || def.name.as_ref() == "payload_target"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cache_without_lsp_version_is_rejected_before_table_loading() {
    let root = temp_root("old-schema-cache");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("events")).expect("event directory");
    fs::write(
        vanilla.join("events/schema.txt"),
        "country_event = { id = schema.1 }\n",
    )
    .expect("schema fixture");

    let mut host = eu4_host_with(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
    )]));
    host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&host.snapshot()).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");

    let connection = rusqlite::Connection::open(&cache_path).expect("open cache metadata");
    connection
        .execute_batch("DELETE FROM metadata WHERE key = 'lsp_version'; DROP TABLE definitions;")
        .expect("mark cache as a previous format with incompatible rows");
    drop(connection);
    assert!(matches!(
        IndexCache::load(&cache_path),
        Err(IndexCacheError::InvalidMetadata("lsp_version"))
    ));
    assert_eq!(
        IndexCache::recorded_source_root(&cache_path).unwrap().path,
        AbsPath::normalize(&fs::canonicalize(&vanilla).unwrap())
    );
    fs::remove_dir_all(root).expect("cleanup");
}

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
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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
fn late_cache_installation_replays_literal_scope_keys_and_retains_handoffs() {
    let root = temp_root("late-capture");
    let vanilla = root.join("vanilla");
    let project = root.join("project");
    fs::create_dir_all(vanilla.join("common/country_tags")).unwrap();
    fs::create_dir_all(vanilla.join("events")).unwrap();
    fs::create_dir_all(project.join("events")).unwrap();
    fs::write(
        vanilla.join("common/country_tags/tags.txt"),
        "ABC = \"countries/Test.txt\"",
    )
    .unwrap();
    fs::write(vanilla.join("events/send.txt"),
        "country_event = { id = 1 immediate = { capital_scope = { save_event_target_as = proposed } country_event = { id = 2 } } }").unwrap();
    fs::write(project.join("events/choose.txt"),
        "country_event = { id = 2 is_triggered_only = yes immediate = {
            ABC = { save_event_target_as = candidate } FROM = { save_event_target_as = sender } }
         option = { trigger = { has_saved_event_target = candidate } event_target:candidate = { add_prestige = 1 } } }").unwrap();
    let scan = |path: &std::path::Path, id, kind| {
        let mut host = eu4_host();
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(id),
            kind,
            AbsPath::normalize(&fs::canonicalize(path).unwrap()),
        )]));
        host.refresh_source_roots().unwrap();
        host
    };
    let base = scan(&vanilla, 0, SourceRootKind::Vanilla);
    let path = root.join("game.pdcindex");
    IndexCache::from_snapshot(&base.snapshot())
        .unwrap()
        .save(&path)
        .unwrap();
    let mut host = scan(&project, 1, SourceRootKind::Project);
    let before = host.snapshot();
    assert!(
        before
            .index()
            .active_definition("event_target", "candidate")
            .is_none()
    );
    fs::rename(&vanilla, root.join("offline-game")).unwrap();
    fs::rename(&project, root.join("offline-project")).unwrap();
    host.install_index_cache(IndexCache::load(&path).unwrap())
        .unwrap();
    let after = host.snapshot();
    let capture = |name| {
        after
            .index()
            .active_definition_attributes("event_target", name)
            .and_then(|a| a.capture.as_deref())
            .unwrap()
    };
    assert_eq!(capture("proposed").scope, "province");
    assert_eq!(
        capture("proposed").receiver,
        Some(("event".into(), "2".into()))
    );
    assert_eq!(capture("candidate").scope, "country");
    assert_eq!(capture("sender").scope, "country");
    assert!(
        before
            .index()
            .active_definition_attributes("event_target", "sender")
            .unwrap()
            .capture
            .is_none()
    );
    assert!(
        before
            .index()
            .active_definition("event_target", "candidate")
            .is_none()
    );
    let saved = after
        .index()
        .active_definition("event_target", "candidate")
        .unwrap();
    assert!(
        after
            .index()
            .position_ranges()
            .get((saved.file_id, saved.range))
            .is_some()
    );
    // A pre-inference cache still provides navigation. Neither missing column
    // should be treated as proof that all callers or saves were collected.
    let legacy = root.join("legacy.pdcindex");
    fs::copy(&path, &legacy).unwrap();
    let db = rusqlite::Connection::open(&legacy).unwrap();
    db.execute_batch(
        "ALTER TABLE source_files DROP COLUMN scope_dispatches;
         ALTER TABLE definition_attributes DROP COLUMN scope_capture;",
    )
    .unwrap();
    drop(db);
    let old = IndexCache::load(&legacy).unwrap();
    let proposed = old
        .index()
        .active_definition("event_target", "proposed")
        .unwrap();
    assert!(
        old.index()
            .shard(proposed.file_id)
            .unwrap()
            .scope_dispatches
            .is_none()
    );
    assert!(
        old.index()
            .active_definition_attributes("event_target", "proposed")
            .unwrap()
            .capture
            .is_none()
    );

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE source_files SET scope_dispatches = ?1",
        [r#"[{"target":["event","2"],"root":{"Known":""}}]"#],
    )
    .unwrap();
    drop(db);
    assert!(matches!(
        IndexCache::load(&path),
        Err(IndexCacheError::InvalidData(_))
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn definition_attribute_summaries_survive_live_and_cached_indexing() {
    let root = temp_root("attr-cache");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("common/event_modifiers")).expect("modifier directory");
    fs::write(
        vanilla.join("common/event_modifiers/00_test.txt"),
        "war_mod = { global_tax_modifier = 0.1 local_unrest = -1 }
",
    )
    .expect("event modifier");

    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut host = eu4_host_with(rules);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
    )]));
    host.refresh_source_roots().expect("scan Vanilla");
    let snapshot = host.snapshot();
    let live = snapshot
        .index()
        .active_definition_attributes("event_modifier", "war_mod")
        .expect("live attribute summary")
        .clone();
    assert_eq!(
        live.attribute_keys,
        vec![
            std::sync::Arc::from("global_tax_modifier"),
            std::sync::Arc::from("local_unrest")
        ]
    );

    let cache = IndexCache::from_snapshot(&snapshot).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    let loaded = IndexCache::load(&cache_path).expect("load cache");
    assert_eq!(
        loaded
            .index()
            .active_definition_attributes("event_modifier", "war_mod")
            .expect("cached attribute summary"),
        &live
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
fn refreshed_cache_reindexes_changed_files_and_drops_deleted_ones() {
    let root = temp_root("refresh-cache");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("events")).expect("event directory");
    fs::create_dir_all(vanilla.join("common/scripted_effects"))
        .expect("scripted effects directory");
    fs::write(
        vanilla.join("events/a.txt"),
        "country_event = { id = refresh.1 }\n",
    )
    .expect("first fixture");
    fs::write(
        vanilla.join("events/b.txt"),
        "country_event = { id = refresh.2 }\n",
    )
    .expect("second fixture");
    fs::write(
        vanilla.join("common/scripted_effects/effect.txt"),
        "refresh_effect = { value = $amount$ }\n",
    )
    .expect("definition fixture");

    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut host = eu4_host_with(rules.clone());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
    )]));
    host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&host.snapshot()).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    let file_ids = cache.source_files().keys().copied().collect::<Vec<_>>();
    assert_eq!(file_ids.len(), 3);

    // Change one file, delete another, and add a third before refreshing.
    fs::write(
        vanilla.join("events/a.txt"),
        "country_event = { id = refresh.1b }\n",
    )
    .expect("modified fixture");
    fs::remove_file(vanilla.join("events/b.txt")).expect("remove fixture");
    fs::write(
        vanilla.join("events/c.txt"),
        "country_event = { id = refresh.3 }\n",
    )
    .expect("added fixture");
    let loaded = IndexCache::load(&cache_path).expect("load cache");
    let refreshed = loaded
        .refresh_with_ir(
            &rules,
            &game::eu4::profile(),
            &game::eu4::first_party_ir().unwrap(),
        )
        .expect("refresh");
    assert_eq!(refreshed.metadata().indexed_files, 3);
    assert_ne!(
        refreshed.metadata().source_fingerprint,
        loaded.metadata().source_fingerprint,
        "the tree fingerprint must track the changed content"
    );
    // The refreshed cache round-trips through a save and a full load, which derives the
    // symbol lookup maps exactly like a freshly built cache.
    let refreshed_path = root.join("cache/refreshed.pdcindex");
    refreshed
        .save(&refreshed_path)
        .expect("save refreshed cache");
    let reloaded = IndexCache::load(&refreshed_path).expect("load refreshed cache");
    assert_eq!(reloaded.metadata(), refreshed.metadata());
    let definitions = reloaded
        .index()
        .definitions_iter()
        .map(|definition| &*definition.name)
        .collect::<Vec<_>>();
    assert!(
        definitions.contains(&"refresh.1b"),
        "definitions: {definitions:?}"
    );
    assert!(
        definitions.contains(&"refresh.3"),
        "definitions: {definitions:?}"
    );
    assert!(
        !definitions.contains(&"refresh.1"),
        "definitions: {definitions:?}"
    );
    assert!(
        !definitions.contains(&"refresh.2"),
        "definitions: {definitions:?}"
    );
    assert!(
        reloaded
            .index()
            .active_dynamic_definition("scripted_effect", "refresh_effect")
            .is_some(),
        "unchanged dynamic definition must survive the refresh"
    );
    // The unchanged file keeps its identity and fingerprint.
    let unchanged = reloaded
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/a.txt")
        .expect("unchanged path stays indexed");
    assert!(file_ids.contains(&unchanged.id));
    assert!(reloaded.file_fingerprint(unchanged.id).is_some());
    assert!(
        reloaded.file_metadata_fingerprint(unchanged.id).is_some(),
        "metadata fingerprint enables a no-read refresh on supported filesystems"
    );
    // Positions must be retained for every surviving symbol.
    let definition = reloaded
        .index()
        .definitions_iter()
        .find(|definition| definition.file_id == unchanged.id)
        .expect("definition in refreshed file");
    assert!(
        reloaded
            .index()
            .position_for(unchanged.id, definition.range)
            .is_some()
    );
    // A refresh with no changes reproduces the same tree fingerprint.
    let refreshed_again = refreshed
        .refresh_with_ir(
            &rules,
            &game::eu4::profile(),
            &game::eu4::first_party_ir().unwrap(),
        )
        .expect("idempotent refresh");
    assert_eq!(
        refreshed_again.metadata().source_fingerprint,
        refreshed.metadata().source_fingerprint
    );
    assert_eq!(
        refreshed_again.metadata().indexed_files,
        refreshed.metadata().indexed_files
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn refresh_rejects_stale_builds_and_mismatched_games() {
    let root = temp_root("refresh-reject");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("events")).expect("event directory");
    fs::write(
        vanilla.join("events/a.txt"),
        "country_event = { id = reject.1 }\n",
    )
    .expect("fixture");

    let bootstrap = game::eu4::bootstrap_rules();
    let mut host = eu4_host_with(bootstrap.clone());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
    )]));
    host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&host.snapshot()).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    let loaded = IndexCache::load(&cache_path).expect("load cache");

    // Hashes are report identity only; the LSP version alone decides cache compatibility.
    let database = rusqlite::Connection::open(&cache_path).unwrap();
    for key in ["rule_hash", "ir_hash"] {
        database
            .execute(
                "UPDATE metadata SET value = ?1 WHERE key = ?2",
                rusqlite::params![b"report-only".as_slice(), key],
            )
            .unwrap();
    }
    let compatible = IndexCache::load(&cache_path).unwrap();
    assert!(
        compatible
            .refresh(&bootstrap, &game::eu4::profile())
            .is_ok()
    );
    database
        .execute(
            "UPDATE metadata SET value = ?1 WHERE key = 'lsp_version'",
            [b"0.0.0-old".as_slice()],
        )
        .unwrap();
    drop(database);
    // Even an incompatible row layout must be rejected by version before decoding.
    rusqlite::Connection::open(&cache_path)
        .unwrap()
        .execute_batch("DROP TABLE definitions")
        .unwrap();
    assert!(matches!(
        IndexCache::load(&cache_path),
        Err(IndexCacheError::LspVersionMismatch { .. })
    ));
    assert!(matches!(
        loaded.refresh(&RuleSet::empty(), &game::eu4::profile()),
        Err(IndexCacheError::GameMismatch { .. })
    ));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn save_reclaims_free_pages_when_rebuilding_a_smaller_cache() {
    let root = temp_root("shrink-cache");
    let cache_path = root.join("cache/vanilla.pdcindex");

    let rules = game::eu4::bootstrap_rules();
    let build_cache = |files: usize, suffix: &str| {
        let vanilla = root.join(format!("vanilla-{suffix}"));
        fs::create_dir_all(vanilla.join("events")).expect("event directory");
        let mut body = String::new();
        for index in 0..files {
            body.push_str(&format!(
                "country_event = {{ id = shrink.{suffix}.{index} }}\n"
            ));
        }
        fs::write(vanilla.join("events/a.txt"), body).expect("fixture");
        let mut host = eu4_host_with(rules.clone());
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
        )]));
        host.refresh_source_roots().expect("scan Vanilla");
        IndexCache::from_snapshot(&host.snapshot()).expect("build cache")
    };

    let large = build_cache(2, "large");
    large.save(&cache_path).expect("save large cache");
    let unpadded_len = fs::metadata(&cache_path)
        .expect("unpadded cache metadata")
        .len();
    // Exercise SQLite page reclamation directly instead of parsing 20,000
    // unrelated event definitions. Saving replaces the metadata table, so
    // this ballast becomes free pages during the same DROP-and-rebuild path.
    // Two MiB exceeds the production one-MiB trim threshold with room for
    // pages reused by the replacement cache.
    let ballast_bytes = 2 * 1024 * 1024;
    let connection = rusqlite::Connection::open(&cache_path).expect("open cache for ballast");
    connection
        .execute(
            "INSERT INTO metadata (key, value) VALUES ('test_page_ballast', zeroblob(?1))",
            [ballast_bytes],
        )
        .expect("allocate cache pages");
    drop(connection);
    let large_len = fs::metadata(&cache_path)
        .expect("large cache metadata")
        .len();
    assert!(large_len >= unpadded_len + ballast_bytes as u64);

    let small = build_cache(1, "small");
    small
        .save(&cache_path)
        .expect("overwrite with smaller cache");
    let small_len = fs::metadata(&cache_path)
        .expect("small cache metadata")
        .len();
    assert!(
        small_len < large_len,
        "rebuild must reclaim dropped pages: {small_len} bytes after {large_len} bytes"
    );
    assert!(
        large_len - small_len > 1024 * 1024,
        "the fixture must reclaim more than the production one-MiB trim threshold"
    );
    let connection = rusqlite::Connection::open(&cache_path).expect("open cache");
    let freelist: i64 = connection
        .query_row("PRAGMA freelist_count", [], |row| row.get(0))
        .expect("freelist count");
    assert_eq!(freelist, 0, "no free pages may remain after the rebuild");
    let auto_vacuum: i64 = connection
        .pragma_query_value(None, "auto_vacuum", |row| row.get(0))
        .expect("auto-vacuum mode");
    assert_eq!(
        auto_vacuum, 2,
        "fresh caches must run in incremental auto-vacuum"
    );
    drop(connection);
    IndexCache::load(&cache_path).expect("rebuilt cache loads");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn persistent_vanilla_cache_round_trips_and_is_never_rescanned() {
    let root = temp_root("vanilla-cache");
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    fs::create_dir_all(vanilla.join("events")).expect("Vanilla fixture directory");
    fs::create_dir_all(vanilla.join("localisation/nested/deeper"))
        .expect("Vanilla localisation fixture directory");
    fs::create_dir_all(current.join("events")).expect("current fixture directory");
    fs::write(
        vanilla.join("events/definitions.txt"),
        "country_event = { id = shared.1 }\ncountry_event = { id = vanilla.1 }\n",
    )
    .expect("Vanilla definitions");
    fs::write(
        vanilla.join("localisation/nested/deeper/test_l_english.yml"),
        "l_english:\nvanilla_name:0 \"Vanilla text\"\n",
    )
    .expect("Vanilla localisation");
    fs::write(
        current.join("events/definitions.txt"),
        "country_event = { id = shared.1 }\n",
    )
    .expect("current definition");

    let mut vanilla_host = eu4_host();
    vanilla_host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
        ),
    ]));
    vanilla_host
        .refresh_source_roots()
        .expect("scan Vanilla once");
    let vanilla_snapshot = vanilla_host.snapshot();
    assert!(vanilla_snapshot.source_files().keys().all(|file_id| {
        vanilla_snapshot
            .file_state(*file_id)
            .is_some_and(|state| state.parsed().is_none() && state.hir().is_none())
    }));
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    let vanilla_positions = cache.index().position_ranges().clone();
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    let cancelled = WorkspaceScanToken::new();
    cancelled.cancel();
    assert!(matches!(
        IndexCache::load_cancellable(&cache_path, &cancelled),
        Err(IndexCacheError::Cancelled)
    ));
    let loaded = IndexCache::load(&cache_path).expect("load cache");
    assert_eq!(loaded.metadata(), cache.metadata());
    assert_eq!(loaded.metadata().lsp_version, crate::LSP_VERSION);
    let metadata = rusqlite::Connection::open(&cache_path).unwrap();
    let retired_keys: i64 = metadata.query_row(
        "SELECT COUNT(*) FROM metadata WHERE key IN ('schema_version', 'build_id', 'transcode_version')",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(retired_keys, 0);
    assert_eq!(
        metadata
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(metadata);
    assert_eq!(loaded.source_files(), cache.source_files());
    assert_eq!(loaded.index(), cache.index());
    assert_eq!(
        loaded.localisation_previews(),
        cache.localisation_previews()
    );

    let foreign_path = root.join("foreign.sqlite");
    let foreign = rusqlite::Connection::open(&foreign_path).expect("foreign database");
    foreign
        .execute("CREATE TABLE marker(value TEXT)", [])
        .expect("foreign schema");
    drop(foreign);
    assert!(matches!(
        cache.save(&foreign_path),
        Err(IndexCacheError::NotIndexCache)
    ));
    let foreign = rusqlite::Connection::open(&foreign_path).expect("reopen foreign database");
    assert_eq!(
        foreign
            .query_row("SELECT count(*) FROM marker", [], |row| row
                .get::<_, i64>(0))
            .expect("foreign table remains"),
        0
    );
    drop(foreign);

    fs::rename(&vanilla, root.join("vanilla-moved")).expect("make original source unavailable");
    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(u32::MAX),
            SourceRootKind::Project,
            AbsPath::normalize(&fs::canonicalize(&current).expect("canonical current root")),
        ),
    ]));
    host.refresh_source_roots().expect("scan current root");
    let current_positions = host.snapshot().index().position_ranges().clone();
    host.install_index_cache(loaded)
        .expect("install cache without Vanilla source access");
    host.refresh_source_roots()
        .expect("refresh must skip unavailable Vanilla root");

    let snapshot = host.snapshot();
    assert_eq!(snapshot.source_roots()[0].kind, SourceRootKind::Vanilla);
    let shared = snapshot
        .index()
        .active_definition("event", "shared.1")
        .expect("current definition wins");
    assert_eq!(
        snapshot
            .source_files()
            .get(&shared.file_id)
            .expect("shared file")
            .root_id,
        SourceRootId::new(u32::MAX)
    );
    assert_eq!(
        snapshot.index().position_ranges().len(),
        vanilla_positions.len() + current_positions.len(),
        "install must retain both cached and live position ranges"
    );
    for (key, position) in vanilla_positions.iter().chain(current_positions.iter()) {
        assert_eq!(
            snapshot.index().position_ranges().get(key),
            Some(position),
            "position range must survive cache installation"
        );
    }
    assert!(
        snapshot
            .index()
            .active_definition("event", "vanilla.1")
            .is_none()
    );
    let replacement =
        AbsPath::normalize(&fs::canonicalize(current.join("events/definitions.txt")).unwrap());
    fs::remove_file(&replacement).unwrap();
    host.apply_disk_file_changes(&[DiskFileChange::new(
        replacement.clone(),
        DiskFileChangeKind::Deleted,
    )])
    .unwrap();
    let restored = host.snapshot();
    let vanilla_definition = restored
        .index()
        .active_definition("event", "vanilla.1")
        .expect("deleting the higher file reveals the still-offline Vanilla cache");
    assert_eq!(
        snapshot
            .source_files()
            .get(&vanilla_definition.file_id)
            .expect("Vanilla file metadata")
            .root_id,
        SourceRootId::new(0)
    );
    assert!(restored.file_state(vanilla_definition.file_id).is_none());
    fs::write(&replacement, "country_event = { id = shared.1 }\n").unwrap();
    host.apply_disk_file_changes(&[DiskFileChange::new(
        replacement,
        DiskFileChangeKind::Created,
    )])
    .unwrap();
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "vanilla.1")
            .is_none()
    );
    assert!(
        restored
            .index()
            .active_definition("event", "vanilla.1")
            .is_some()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "vanilla.1")
            .is_none()
    );
    let vanilla_localisation = snapshot
        .index()
        .active_definition("localisation", "vanilla_name")
        .expect("cached Vanilla localisation remains available");
    let preview = snapshot
        .localisation_preview(vanilla_localisation.file_id, vanilla_localisation.range)
        .expect("cached Vanilla localisation preview");
    assert_eq!(preview.language.as_deref(), Some("l_english"));
    assert_eq!(preview.value, "Vanilla text");
    assert!(snapshot.file_state(vanilla_localisation.file_id).is_none());

    // Installing another cache must retain positions from the first cache as well as the live
    // workspace.  The old per-file replacement loop discarded previously installed cache ranges.
    let dependency = root.join("dependency");
    fs::create_dir_all(dependency.join("events")).expect("dependency events directory");
    fs::write(
        dependency.join("events/dependency.txt"),
        "country_event = { id = dependency.1 }\n",
    )
    .expect("dependency definition");
    let dependency_root = SourceRoot::new(
        SourceRootId::new(7),
        SourceRootKind::Dependency,
        AbsPath::normalize(&fs::canonicalize(&dependency).expect("canonical dependency root")),
    );
    let mut dependency_builder = eu4_host();
    dependency_builder.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        dependency_root.clone(),
    ]));
    dependency_builder
        .refresh_source_roots()
        .expect("scan dependency");
    let dependency_cache =
        IndexCache::from_snapshot(&dependency_builder.snapshot()).expect("build dependency cache");
    let dependency_positions = dependency_cache.index().position_ranges().clone();
    let dependency_path = root.join("cache/dependency.pdcindex");
    dependency_cache
        .save(&dependency_path)
        .expect("save dependency cache");
    host.install_index_cache(IndexCache::load(&dependency_path).expect("load dependency cache"))
        .expect("install dependency cache");
    let after_dependency = host.snapshot();
    assert_eq!(
        after_dependency.index().position_ranges().len(),
        vanilla_positions.len() + current_positions.len() + dependency_positions.len(),
        "successive cache installs must retain all position ranges"
    );
    for (key, position) in vanilla_positions
        .iter()
        .chain(current_positions.iter())
        .chain(dependency_positions.iter())
    {
        assert_eq!(
            after_dependency.index().position_ranges().get(key),
            Some(position),
            "successive cache installation must preserve every position range"
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn vanilla_cache_retains_the_preview_language_and_command_names() {
    let root = temp_root("preview-retention");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("common/estates")).unwrap();
    fs::write(
        vanilla.join("common/estates/council.txt"),
        "estate_council = { icon = 1 }",
    )
    .unwrap();
    fs::create_dir_all(vanilla.join("localisation")).expect("fixture directory");
    fs::write(
        vanilla.join("localisation/test_l_english.yml"),
        "l_english:\nenglish_key:0 \"English text\"\n",
    )
    .expect("English localisation");
    fs::write(
        vanilla.join("localisation/test_l_french.yml"),
        "l_french:\nfrench_key:0 \"Texte francais\"\n estate_council:0 \"Conseil\"\n",
    )
    .expect("French localisation");
    fs::write(
        vanilla.join("localisation/unmarked.yml"),
        "l_english:\nplain_key:0 \"Unmarked file\"\nl_french:\nplain_french_key:0 \"Fichier sans suffixe\"\n",
    )
    .expect("localisation without a language marker in its path");
    fs::write(
        vanilla.join("localisation/other_l_english.yml"),
        "l_french:\nheader_key:0 \"Texte francais\"\n",
    )
    .expect("French header in a file with an English suffix");

    let mut builder = eu4_host();
    builder.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&fs::canonicalize(&vanilla).expect("canonical Vanilla root")),
        ),
    ]));
    builder.refresh_source_roots().expect("scan Vanilla");

    let install = |preferred: Vec<String>| {
        let mut host = eu4_host();
        host.set_preferred_localisation_languages(preferred);
        host.install_index_cache(IndexCache::from_snapshot(&builder.snapshot()).expect("cache"))
            .expect("install cache");
        host.snapshot()
    };

    let default_preferences = install(Vec::new());
    let preview_is_present = |snapshot: &AnalysisSnapshot, key: &str| {
        snapshot
            .index()
            .active_definition("localisation", key)
            .is_some_and(|definition| {
                snapshot
                    .localisation_preview(definition.file_id, definition.range)
                    .is_some()
            })
    };
    assert!(
        preview_is_present(&default_preferences, "english_key"),
        "English stays retained as the fallback language"
    );
    assert!(
        preview_is_present(&default_preferences, "plain_key"),
        "English entries in a file without a language suffix stay retained"
    );
    assert!(!preview_is_present(
        &default_preferences,
        "plain_french_key"
    ));
    assert!(!preview_is_present(&default_preferences, "header_key"));
    assert!(
        !preview_is_present(&default_preferences, "french_key"),
        "unpreferred languages are dropped at install while their definitions remain indexed"
    );
    assert!(
        default_preferences
            .index()
            .active_definition("localisation", "french_key")
            .is_some(),
        "dropping a preview must not drop the indexed definition"
    );

    assert!(preview_is_present(&default_preferences, "estate_council"));

    // Production starts from a language-filtered SQL query with raw shards.
    let path = root.join("cache/vanilla.pdcindex");
    let snapshot = builder.snapshot();
    IndexCache::from_snapshot(&snapshot)
        .unwrap()
        .save(&path)
        .unwrap();
    let lazy = IndexCache::load_cancellable_for_install_with_progress(
        &path,
        &WorkspaceScanToken::new(),
        None,
        Some(snapshot.rules()),
        &[],
    )
    .unwrap();
    let mut host = eu4_host();
    host.install_index_cache(lazy).unwrap();
    let installed = host.snapshot();
    assert!(preview_is_present(&installed, "estate_council"));
    assert!(!preview_is_present(&installed, "french_key"));

    let french_preferences = install(vec!["french".to_owned()]);
    assert!(
        preview_is_present(&french_preferences, "french_key"),
        "the target language (first configured preference) is retained"
    );
    assert!(
        !preview_is_present(&french_preferences, "english_key"),
        "only the target language is retained; English is the default, not a fallback"
    );
    assert!(!preview_is_present(&french_preferences, "plain_key"));
    assert!(preview_is_present(&french_preferences, "plain_french_key"));
    assert!(preview_is_present(&french_preferences, "header_key"));

    fs::remove_dir_all(root).expect("cleanup");
}

/// Scans `dependency` (already populated) as a dependency root with the given
/// id, then round-trips the snapshot through disk so the returned cache is the
/// installed artifact, not the in-memory builder state.
fn build_dependency_cache(
    root: &std::path::Path,
    dependency: &std::path::Path,
    root_id: u32,
) -> (SourceRoot, IndexCache) {
    let dependency_path = fs::canonicalize(dependency).expect("canonical dependency root");
    let dependency_root = SourceRoot::new(
        SourceRootId::new(root_id),
        SourceRootKind::Dependency,
        AbsPath::normalize(&dependency_path),
    );
    let mut builder = eu4_host_with(game::eu4::runtime_rules().expect("first-party rules"));
    builder.apply_change(WorkspaceChange::SetSourceRoots(vec![
        dependency_root.clone(),
    ]));
    builder.refresh_source_roots().expect("scan dependency");
    let cache = IndexCache::from_snapshot(&builder.snapshot()).expect("build cache");
    let cache_path = root.join("cache/dependency.pdcindex");
    cache.save(&cache_path).expect("save cache");
    let loaded = IndexCache::load(&cache_path).expect("load cache");
    (dependency_root, loaded)
}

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
    vanilla_host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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
fn lazy_preferred_language_load_skips_other_languages() {
    let root = temp_root("lazy-previews");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("localisation")).expect("localisation directory");
    fs::write(
        vanilla.join("localisation/keys_l_english.yml"),
        "l_english:\nshared_key:0 \"English text\"\n",
    )
    .expect("english localisation");
    fs::write(
        vanilla.join("localisation/keys_l_french.yml"),
        "l_french:\nshared_key:0 \"Texte francais\"\n",
    )
    .expect("french localisation");

    let mut vanilla_host = eu4_host();
    vanilla_host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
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

    let full = IndexCache::load(&cache_path).expect("full load keeps every language");
    let values = |cache: &IndexCache| -> Vec<String> {
        cache
            .localisation_previews()
            .iter()
            .map(|(_, preview)| preview.value.clone())
            .collect()
    };
    let full_values = values(&full);
    assert!(full_values.iter().any(|value| value == "English text"));
    assert!(full_values.iter().any(|value| value == "Texte francais"));

    let lazy = IndexCache::load_cancellable_for_install_with_progress(
        &cache_path,
        &WorkspaceScanToken::new(),
        None,
        Some(&rules),
        &[],
    )
    .expect("lazy load with default preference keeps english only");
    let lazy_values = values(&lazy);
    assert!(lazy_values.iter().any(|value| value == "English text"));
    assert!(
        lazy_values.iter().all(|value| value != "Texte francais"),
        "non-preferred languages must be skipped at load time"
    );

    let preferred_french = IndexCache::load_cancellable_for_install_with_progress(
        &cache_path,
        &WorkspaceScanToken::new(),
        None,
        Some(&rules),
        &["french".to_owned()],
    )
    .expect("lazy load honoring an explicit preference");
    let french_values = values(&preferred_french);
    assert!(french_values.iter().any(|value| value == "Texte francais"));
    assert!(
        french_values.iter().all(|value| value != "English text"),
        "only the target language is read; English is the default, not a fallback"
    );
    assert_eq!(french_values.len(), 1);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn fact_discovery_crosses_32_rounds_and_retracts_after_root_removal() {
    let root = temp_root("fact-chain");
    fs::create_dir_all(root.join("events")).unwrap();
    fs::write(root.join("events/seed.txt"), "seed = chain_0").unwrap();
    for i in 1..=40 {
        fs::write(
            root.join(format!("events/step_{i}.txt")),
            format!("chain_{} = {{ write = chain_{i} }}", i - 1),
        )
        .unwrap();
    }
    fs::write(
        root.join("events/unrelated.txt"),
        "unrelated = { write = outsider }",
    )
    .unwrap();
    let file = serde_json::from_value(serde_json::json!({
        "types": {"node": {}},
        "files": {"fixture": {"path": "events", "ext": "txt", "root": "root"}},
        "schemas": {
            "root": {"fields": {"seed": {"value": "def<node>", "card": "0..*"}}, "patterns": [{"key": "ref<node>", "body": "next", "card": "0..*"}]},
            "next": {"fields": {"write": {"value": "def<node>", "card": "1"}}}
        }
    })).unwrap();
    let mut profile = game::eu4::first_party_ir().unwrap().game.profile.clone();
    profile.game_id = "fixture".to_owned();
    let ir = rules::lower::lower(
        &[("fixture.json".to_owned(), file)],
        rules::ir::GameConfig { profile },
    )
    .unwrap();
    let rules = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(rules, ir.game.profile.clone(), ir.into());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    assert!(
        host.snapshot()
            .index()
            .active_definition("node", "chain_40")
            .is_some()
    );
    let unrelated = host
        .snapshot()
        .source_file_id_for_path(&AbsPath::normalize(&root.join("events/unrelated.txt")))
        .unwrap();
    let untouched = host
        .snapshot()
        .file_state(unrelated)
        .unwrap()
        .source_handle();
    fs::remove_file(root.join("events/seed.txt")).unwrap();
    host.apply_disk_file_changes(&[DiskFileChange {
        path: AbsPath::normalize(&root.join("events/seed.txt")),
        kind: DiskFileChangeKind::Deleted,
    }])
    .unwrap();
    assert!(
        host.snapshot()
            .index()
            .active_definition("node", "chain_40")
            .is_none(),
        "generated facts must not sustain each other after the seed is removed"
    );
    assert!(
        std::sync::Arc::ptr_eq(
            &untouched,
            &host
                .snapshot()
                .file_state(unrelated)
                .unwrap()
                .source_handle()
        ),
        "an unrelated negative lookup must not relower after deleting the seed"
    );
    let incremental = host.snapshot();
    host.refresh_source_roots().unwrap();
    assert_eq!(incremental.index().shards, host.snapshot().index().shards);
    fs::write(root.join("events/seed.txt"), "seed = chain_0").unwrap();
    host.apply_disk_file_changes(&[DiskFileChange {
        path: AbsPath::normalize(&root.join("events/seed.txt")),
        kind: DiskFileChangeKind::Created,
    }])
    .unwrap();
    assert!(
        host.snapshot()
            .index()
            .active_definition("node", "chain_40")
            .is_some(),
        "negative lookup insertion must invalidate the entire dependent component"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn oscillating_generated_facts_do_not_commit_a_candidate_index() {
    let root = temp_root("fact-oscillation");
    fs::create_dir_all(root.join("events")).unwrap();
    fs::write(root.join("events/stable.txt"), "seed = stable").unwrap();
    let file = serde_json::from_value(serde_json::json!({
        "types":{"node":{}}, "files":{"fixture":{"path":"events","ext":"txt","root":"root"}},
        "schemas":{
            "root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},"patterns":[
                {"key":"ref<node>","body":"known","card":"0..*"},
                {"key":"scalar","body":"missing","card":"0..*"}
            ]},
            "known":{"fields":{"write":{"value":"scalar","card":"1"}}},
            "missing":{"fields":{"write":{"value":"def<node>","card":"1"}}}
        }
    }))
    .unwrap();
    let mut profile = game::eu4::first_party_ir().unwrap().game.profile.clone();
    profile.game_id = "fixture".to_owned();
    let ir = rules::lower::lower(
        &[("fixture.json".to_owned(), file)],
        rules::ir::GameConfig { profile },
    )
    .unwrap();
    let mut host = AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.into(),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let before = host.snapshot();
    fs::write(
        root.join("events/toggle.txt"),
        "toggle = { write = toggle }",
    )
    .unwrap();
    let error = host.refresh_source_roots().unwrap_err();
    assert!(error.to_string().contains("oscillat"), "{error}");
    assert_eq!(host.snapshot().revision(), before.revision());
    assert_eq!(host.snapshot().index(), before.index());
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
fn first_event_subtype_follows_the_merged_file_listing_in_cache_and_overlays() {
    use ::index::IndexSymbolFacts;
    use rules::ir::SymbolFacts;
    let root = temp_root("first-event-subtype");
    let base = root.join("base");
    let project = root.join("current");
    fs::create_dir_all(base.join("events/aaa")).unwrap();
    fs::create_dir_all(project.join("events")).unwrap();
    fs::write(
        base.join("events/aaa/first.txt"),
        "province_event = { id = pdc.1 }",
    )
    .unwrap();
    fs::write(base.join("events/b.txt"), "country_event = { id = pdc.001 } province_event = { id = pdc.1 } province_event = { id = PDC.1 }").unwrap();
    fs::write(
        project.join("events/z.txt"),
        "province_event = { id = pdc.1 }",
    )
    .unwrap();
    let ir = game::eu4::first_party_ir().unwrap();
    let event = ir.type_by_name("event").unwrap();
    let subtype = |name| {
        ir.type_info(event)
            .subtypes
            .iter()
            .find(|s| ir.strings.resolve(s.name) == name)
            .unwrap()
            .name
    };
    let check = |facts: &dyn SymbolFacts, country: bool| {
        assert_eq!(
            facts.type_subtype_member(event, subtype("country"), "pdc.1"),
            country
        );
        assert_eq!(
            facts.type_subtype_member(event, subtype("province"), "pdc.1"),
            !country
        );
        assert!(facts.type_subtype_member(event, subtype("province"), "PDC.1"));
    };
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::canonicalize(&base).unwrap(),
    )]));
    host.refresh_source_roots().unwrap();
    let before = host.snapshot();
    check(&IndexSymbolFacts::new(&ir, before.index(), &[]), true);
    let cache = root.join("base.pdcindex");
    IndexCache::from_snapshot(&before)
        .unwrap()
        .save(&cache)
        .unwrap();
    let loaded = IndexCache::load(&cache).unwrap();
    check(&IndexSymbolFacts::new(&ir, loaded.index(), &[]), true);
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::canonicalize(&project).unwrap(),
    )]));
    host.refresh_source_roots().unwrap();
    host.install_index_cache(loaded).unwrap();
    check(
        &IndexSymbolFacts::new(&ir, host.snapshot().index(), &[]),
        true,
    );
    let mut overlays = Vec::new();
    for (name, category, country) in [
        ("y", "province", true),
        ("a", "province", false),
        ("0", "country", true),
    ] {
        let path = AbsPath::normalize(&project.join(format!("events/{name}.txt")));
        let id = DocumentId::new(format!("file://{}", path.display()));
        host.open_document(
            id.clone(),
            1,
            format!("{category}_event = {{ id = pdc.1 }}"),
            Some(path),
        )
        .unwrap();
        let snap = host.snapshot();
        overlays.push(snap.document(&id).unwrap().hir_handle().unwrap());
        check(
            &IndexSymbolFacts::new(&ir, snap.index(), &overlays),
            country,
        );
    }
    fs::remove_dir_all(root).unwrap();
}
