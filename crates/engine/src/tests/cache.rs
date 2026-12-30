use super::*;
use text::AbsPath;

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

mod symbols;

mod storage;

mod references;

mod dependencies;
