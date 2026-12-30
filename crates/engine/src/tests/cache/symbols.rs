use super::*;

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
