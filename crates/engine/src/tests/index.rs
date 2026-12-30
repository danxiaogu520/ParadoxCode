use super::*;
use text::AbsPath;

#[test]
fn cached_workspace_fingerprint_tracks_overlay_bodies_and_disk_replacement() {
    let root = temp_root("context-fingerprint");
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&effects).unwrap();
    let path = effects.join("effect.txt");
    let source = "shared_effect = { add_prestige = 1 }\n";
    fs::write(&path, source).unwrap();
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let fingerprint = |host: &AnalysisHost| crate::workspace_context_fingerprint(&host.snapshot());
    let disk = fingerprint(&host);
    assert_eq!(disk, fingerprint(&host));
    let id = DocumentId::new("file:///overlay/common/scripted_effects/effect.txt");
    host.open_document(
        id.clone(),
        1,
        source.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .unwrap();
    assert_eq!(
        disk,
        fingerprint(&host),
        "opening unchanged source preserves the exported context"
    );
    let old = host.snapshot();
    host.apply_document_changes(
        &id,
        2,
        &[TextChange::full("shared_effect = { add_prestige = 2 }\n")],
    )
    .unwrap();
    assert_ne!(
        disk,
        fingerprint(&host),
        "a Template body edit invalidates cross-file diagnostics"
    );
    assert_eq!(disk, crate::workspace_context_fingerprint(&old));
    host.close_document(&id).unwrap();
    assert_eq!(disk, fingerprint(&host));
    fs::write(&path, "replacement_effect = { }\n").unwrap();
    host.refresh_source_roots().unwrap();
    assert_ne!(
        disk,
        fingerprint(&host),
        "an index change discards closed-file contributions"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn borrowed_exports_match_disk_shards_for_scripts_and_localisation() {
    let root = temp_root("borrowed-exports");
    for (path, text) in [
        (
            "common/scripted_effects/ports.txt",
            "port = { add_prestige = $GAIN$ [[EXTRA] add_treasury = $EXTRA$ ] }",
        ),
        (
            "events/ports.txt",
            "country_event = { id = port.1 immediate = { set_country_flag = visited save_event_target_as = sender port = { GAIN = 1 } country_event = { id = port.2 } } } province_event = { id = port.2 }",
        ),
        (
            "localisation/ports_l_english.yml",
            "\u{feff}l_english:\n port_title:0 \"Port $port_name$\"\n port_name:0 \"Harbour\"\n",
        ),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut host = eu4_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    assert_eq!(host.refresh_source_roots().unwrap().indexed_files, 3);
    let snapshot = host.snapshot();
    assert_eq!(snapshot.resident_file_states().count(), 3);
    for (file, state) in snapshot.resident_file_states() {
        let source = &snapshot.source_files()[&file];
        let id = DocumentId::new(format!("file:///{}", source.logical_path.as_str()));
        host.open_document(
            id.clone(),
            1,
            fs::read_to_string(source.physical_path.as_path()).unwrap(),
            Some(source.physical_path.clone()),
        )
        .unwrap();
        let opened = host.snapshot();
        let hir = opened.document(&id).unwrap().hir().unwrap();
        assert!(!hir.definitions().is_empty());
        assert_eq!(
            FileIndexShard::contribution_from_hir(hir, snapshot.rules()),
            state.shard().contribution_fingerprint()
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn replayed_index_matches_full_rebuild_for_references_flags_and_shadowing() {
    let first = SourceFileId::new(1);
    let second = SourceFileId::new(2);
    let range = TextRange::new(0, 3).unwrap();
    let shard = |file_id| {
        Arc::new(FileIndexShard {
            file_id,
            definitions: vec![Definition {
                kind: "event".into(),
                name: "shared.1".into(),
                file_id,
                range,
                selection_range: range,
                active: true,
            }],
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        })
    };
    let priorities = BTreeMap::from([(first, 10), (second, 20)]);
    let mut index = WorkspaceIndex::from_shards([shard(first), shard(second)]);
    index.resolve_priorities(&priorities);
    for step in 0..3 {
        let mut replacement = (*index.shards[&second]).clone();
        replacement.references.push(Reference {
            kind: "event".into(),
            name: "use.1".into(),
            range,
        });
        if step == 1 {
            replacement.definitions[0].name = "new.1".into();
            replacement.flag_writes.push(::index::FlagWrite {
                kind: "country_flag".into(),
                name: "FLAG_$name$_END".into(),
                range,
            });
        } else if step == 2 {
            replacement.flag_writes.clear();
        }
        index
            .replace_replayed_shards_cancellable(
                [Arc::new(replacement)],
                &priorities,
                &WorkspaceScanToken::new(),
            )
            .unwrap();
        let mut rebuilt = WorkspaceIndex::from_shards(index.shards.values().cloned());
        rebuilt.resolve_priorities(&priorities);
        assert_eq!(index, rebuilt, "replay step {step}");
    }
}

#[test]
fn grouped_position_map_keeps_sorted_lookup_and_replacement_semantics() {
    let first = SourceFileId::new(1);
    let second = SourceFileId::new(2);
    let first_range = TextRange::new(10, 14).expect("range");
    let second_range = TextRange::new(2, 8).expect("range");
    let first_position = PositionRange::new(Position::new(1, 2), Position::new(1, 6));
    let replacement = PositionRange::new(Position::new(4, 0), Position::new(4, 4));
    let second_position = PositionRange::new(Position::new(0, 2), Position::new(0, 8));

    let mut map = PositionMap::from_entries([
        ((first, first_range), first_position),
        ((first, first_range), replacement),
        ((second, second_range), second_position),
    ]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get((first, first_range)), Some(&replacement));
    assert_eq!(map.get((second, second_range)), Some(&second_position));

    let snapshot = map.clone();
    assert!(std::ptr::eq(
        map.get((first, first_range)).unwrap(),
        snapshot.get((first, first_range)).unwrap()
    ));
    map.merge(PositionMap::from_entries([(
        (first, first_range),
        first_position,
    )]));
    assert_eq!(map.get((first, first_range)), Some(&first_position));
    assert_eq!(snapshot.get((first, first_range)), Some(&replacement));
    assert!(std::ptr::eq(
        map.get((second, second_range)).unwrap(),
        snapshot.get((second, second_range)).unwrap()
    ));

    map.replace_file(first, [(first_range, first_position)]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get((first, first_range)), Some(&first_position));
    map.remove_file(second);
    assert_eq!(map.len(), 1);
    assert!(map.get((second, second_range)).is_none());
}

#[test]
fn grouped_localisation_preview_map_keeps_sorted_lookup_and_replacement_semantics() {
    let first = SourceFileId::new(1);
    let second = SourceFileId::new(2);
    let first_range = TextRange::new(10, 14).expect("range");
    let second_range = TextRange::new(2, 8).expect("range");
    let first_preview = LocalisationPreview {
        language: Some("english".into()),
        value: "first".to_owned(),
    };
    let replacement = LocalisationPreview {
        language: Some("french".into()),
        value: "replacement".to_owned(),
    };
    let second_preview = LocalisationPreview {
        language: None,
        value: "second".to_owned(),
    };

    let mut map = LocalisationPreviewMap::from_entries([
        ((first, first_range), first_preview.clone()),
        ((first, first_range), replacement.clone()),
        ((second, second_range), second_preview.clone()),
    ]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get((first, first_range)), Some(&replacement));
    assert_eq!(map.get((second, second_range)), Some(&second_preview));

    map.replace_file(first, [(first_range, first_preview.clone())]);
    assert_eq!(map.len(), 2);
    assert_eq!(map.get((first, first_range)), Some(&first_preview));
    map.remove_file(second);
    assert_eq!(map.len(), 1);
    assert!(map.get((second, second_range)).is_none());
}

#[test]
fn type_per_file_definition_is_emitted_once_without_generic_pseudo_members() {
    let root = temp_root("type-per-file");
    let countries = root.join("common/countries");
    fs::create_dir_all(&countries).expect("country directory");
    fs::write(
        countries.join("AAA.txt"),
        "country = { color = { 1 2 3 } }\n",
    )
    .expect("country fixture");

    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut host = eu4_host_with(rules);
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("scan country file");

    let snapshot = host.snapshot();
    let definitions = snapshot.index().definitions("country_file", "AAA");
    assert_eq!(definitions.len(), 1);
    assert_eq!(
        snapshot
            .index()
            .definitions_for_kind("country_file")
            .count(),
        1
    );
    assert!(
        snapshot
            .index()
            .definitions("country_file", "country")
            .is_empty()
    );
    assert!(
        snapshot
            .index()
            .active_definition("country_file", "AAA")
            .is_some()
    );
    let file_id = definitions[0].file_id;
    // Frontends are evicted at scan time; the shard itself must carry the
    // name token so navigation works without reparsing the file.
    let state = snapshot.file_state(file_id).expect("country state");
    assert!(state.hir().is_none());
    let shard_definition = state
        .shard()
        .definitions
        .iter()
        .find(|definition| definition.kind.as_ref() == "country_file" && &*definition.name == "AAA")
        .expect("shard country definition");
    assert_eq!(definitions[0].range, shard_definition.range);
    assert!(
        shard_definition.selection_range.is_empty(),
        "filename-derived symbols navigate to the file start"
    );
    fs::remove_dir_all(
        countries
            .parent()
            .and_then(std::path::Path::parent)
            .expect("fixture root"),
    )
    .expect("cleanup");
}

#[test]
fn identity_only_host_does_not_leak_eu4_dynamic_symbols() {
    let root = temp_root("generic-profile");
    let cultures = root.join("common/cultures");
    let scripted_effects = root.join("common/scripted_effects");
    for directory in [&cultures, &scripted_effects] {
        fs::create_dir_all(directory).expect("fixture directory");
    }
    fs::write(
        cultures.join("cultures.txt"),
        "germanic = { set_country_flag = generic_flag }\n",
    )
    .expect("culture fixture");
    fs::write(
        scripted_effects.join("effects.txt"),
        "example = { value = $AMOUNT$ }\n",
    )
    .expect("scripted effect fixture");

    let mut host = AnalysisHost::new(game::eu4::bootstrap_rules());
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("scan roots");
    let snapshot = host.snapshot();

    assert!(
        snapshot
            .index()
            .definitions("culture", "germanic")
            .is_empty()
    );
    assert!(
        snapshot
            .index()
            .definitions("country_flag", "generic_flag")
            .is_empty()
    );
    assert!(
        snapshot
            .index()
            .definitions("scripted_effect_param", "AMOUNT")
            .is_empty()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn shard_replacement_updates_only_its_definition_and_reference_buckets() {
    let first_file = SourceFileId::new(1);
    let second_file = SourceFileId::new(2);
    let range = TextRange::new(0, 3).expect("range");
    let definition = |file_id, name: &str| Definition {
        kind: "event".into(),
        name: name.into(),
        file_id,
        range,
        selection_range: range,
        active: true,
    };
    let reference = |name: &str| Reference {
        kind: "event".into(),
        name: name.into(),
        range,
    };
    let mut index = WorkspaceIndex::from_shards([
        FileIndexShard {
            file_id: first_file,
            definitions: vec![definition(first_file, "old.1")],
            references: vec![reference("old.1")],
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        },
        FileIndexShard {
            file_id: second_file,
            definitions: vec![definition(second_file, "untouched.1")],
            references: vec![reference("untouched.1")],
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        },
    ]);

    index.replace_shard(FileIndexShard {
        file_id: first_file,
        definitions: vec![definition(first_file, "new.1")],
        references: vec![reference("new.1")],
        dynamic_definitions: Vec::new(),
        definition_attributes: Vec::new(),
        scope_dispatches: Some(Box::default()),
        flag_writes: Vec::new(),
        reference_coverage_known: true,
        syntax_error_count: 1,
    });

    assert!(index.definitions("event", "old.1").is_empty());
    assert_eq!(index.definitions("event", "new.1").len(), 1);
    assert_eq!(index.definitions("event", "untouched.1").len(), 1);
    assert_eq!(index.references(first_file)[0].name.as_ref(), "new.1");
    assert_eq!(
        index.references(second_file)[0].name.as_ref(),
        "untouched.1"
    );
    assert_eq!(
        index
            .shard(first_file)
            .expect("replacement shard")
            .syntax_error_count,
        1
    );

    index.remove_shard(first_file);
    assert!(index.definitions("event", "new.1").is_empty());
    assert!(index.references(first_file).is_empty());
    assert_eq!(index.definitions("event", "untouched.1").len(), 1);
}

#[test]
fn replacement_re_resolves_only_affected_symbol_buckets_without_hiding_ties() {
    let first_file = SourceFileId::new(1);
    let second_file = SourceFileId::new(2);
    let range = TextRange::new(0, 3).expect("range");
    let definition = |file_id| Definition {
        kind: "event".into(),
        name: "shared.1".into(),
        file_id,
        range,
        selection_range: range,
        active: true,
    };
    let mut index = WorkspaceIndex::from_shards([
        FileIndexShard {
            file_id: first_file,
            definitions: vec![definition(first_file)],
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        },
        FileIndexShard {
            file_id: second_file,
            definitions: vec![definition(second_file)],
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        },
    ]);
    // Bulk construction retains both shards and case-insensitive lookup entries.
    assert!(index.shard(first_file).is_some());
    assert!(index.shard(second_file).is_some());
    assert_eq!(index.definitions("event", "SHARED.1").len(), 2);
    let tied = BTreeMap::from([(first_file, 10), (second_file, 10)]);
    index.resolve_priorities(&tied);
    assert_eq!(
        index
            .definitions("event", "shared.1")
            .iter()
            .filter(|item| item.active)
            .count(),
        2
    );
    assert!(index.active_definition("event", "shared.1").is_none());

    let ordered = BTreeMap::from([(first_file, 10), (second_file, 20)]);
    index.resolve_priorities(&ordered);
    assert_eq!(
        index
            .definition_identities()
            .filter_map(|(definition, active)| active.then_some(definition.file_id))
            .collect::<Vec<_>>(),
        vec![second_file],
        "bulk identity iteration must expose pointer-owned resolution state"
    );
    assert_eq!(
        index
            .definitions_for_kind_with_state("event")
            .filter_map(|(definition, active)| active.then_some(definition.file_id))
            .collect::<Vec<_>>(),
        vec![second_file]
    );
    assert_eq!(
        index
            .definitions_for_file_with_state(first_file)
            .map(|(_definition, active)| active)
            .collect::<Vec<_>>(),
        vec![false]
    );
    assert_eq!(
        index
            .active_definition("event", "shared.1")
            .expect("higher priority definition")
            .file_id,
        second_file
    );
    index.remove_shard_resolved(second_file, &ordered);
    assert_eq!(
        index
            .active_definition("event", "shared.1")
            .expect("remaining definition")
            .file_id,
        first_file
    );
}

#[test]
fn identical_collector_records_resolve_as_one_physical_definition() {
    let file_id = SourceFileId::new(1);
    let range = TextRange::new(4, 12).expect("range");
    let definition = Definition {
        kind: "scripted_effect".into(),
        name: "apply".into(),
        file_id,
        range,
        selection_range: range,
        active: true,
    };
    let index = WorkspaceIndex::from_shards([FileIndexShard {
        file_id,
        definitions: vec![definition.clone(), definition],
        references: Vec::new(),
        dynamic_definitions: Vec::new(),
        definition_attributes: Vec::new(),
        scope_dispatches: Some(Box::default()),
        flag_writes: Vec::new(),
        reference_coverage_known: true,
        syntax_error_count: 0,
    }]);

    assert_eq!(
        index
            .active_definition("scripted_effect", "apply")
            .expect("identical records are one physical definition")
            .range,
        range
    );

    let distinct_range = TextRange::new(20, 28).expect("distinct range");
    let distinct = WorkspaceIndex::from_shards([FileIndexShard {
        file_id,
        definitions: vec![
            Definition {
                kind: "scripted_effect".into(),
                name: "apply".into(),
                file_id,
                range,
                selection_range: range,
                active: true,
            },
            Definition {
                kind: "scripted_effect".into(),
                name: "apply".into(),
                file_id,
                range: distinct_range,
                selection_range: distinct_range,
                active: true,
            },
        ],
        references: Vec::new(),
        dynamic_definitions: Vec::new(),
        definition_attributes: Vec::new(),
        scope_dispatches: Some(Box::default()),
        flag_writes: Vec::new(),
        reference_coverage_known: true,
        syntax_error_count: 0,
    }]);
    assert!(
        distinct
            .active_definition("scripted_effect", "apply")
            .is_none()
    );
}

#[test]
fn flag_write_membership_distinguishes_literals_patterns_and_open_kinds() {
    let file_id = SourceFileId::new(7);
    let range = TextRange::new(4, 12).expect("range");
    let write = |kind: &str, name: &str| FlagWrite {
        kind: kind.into(),
        name: name.into(),
        range,
    };
    let index = WorkspaceIndex::from_shards([FileIndexShard {
        file_id,
        definitions: Vec::new(),
        references: Vec::new(),
        dynamic_definitions: Vec::new(),
        definition_attributes: Vec::new(),
        scope_dispatches: Some(Box::default()),
        flag_writes: vec![
            write("country_flag", "rebels_defeated"),
            write("country_flag", "built_dev_$building$"),
            write("province_flag", "$PARAM$"),
        ],
        reference_coverage_known: true,
        syntax_error_count: 0,
    }]);

    assert_eq!(
        index.flag_write_membership("country_flag", "rebels_defeated"),
        FlagWriteMembership::Literal
    );
    // Case-folded on both sides.
    assert_eq!(
        index.flag_write_membership("COUNTRY_FLAG", "Rebels_Defeated"),
        FlagWriteMembership::Literal
    );
    assert_eq!(
        index.flag_write_membership("country_flag", "built_dev_marketplace"),
        FlagWriteMembership::Pattern
    );
    // A pattern must match both anchor segments; the bare prefix is not enough.
    assert_eq!(
        index.flag_write_membership("country_flag", "built_dev"),
        FlagWriteMembership::Unknown
    );
    assert_eq!(
        index.flag_write_membership("country_flag", "unrelated"),
        FlagWriteMembership::Unknown
    );
    // A fully parameterized write makes the kind's membership undecidable.
    assert_eq!(
        index.flag_write_membership("province_flag", "anything"),
        FlagWriteMembership::Open
    );
    // Kinds without writes are unknown, not open.
    assert_eq!(
        index.flag_write_membership("consort_flag", "anything"),
        FlagWriteMembership::Unknown
    );
}
