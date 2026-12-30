use super::*;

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
fn streaming_text_checks_cover_skipped_rows_and_preserve_unicode_limits() {
    let root = temp_root("streamed-text-limit");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::write(
        root.join("common/scripted_effects/defs.txt"),
        "sample_effect = { value = $amount$ }\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    fs::create_dir_all(root.join("localisation")).unwrap();
    fs::write(
        root.join("events/event.txt"),
        "country_event = { id = sample.1 title = sample_title }",
    )
    .unwrap();
    fs::write(
        root.join("localisation/row_l_english.yml"),
        "l_english:\n sample_title:0 \"Sample\"\n",
    )
    .unwrap();
    let rules = game::eu4::runtime_rules().unwrap();
    let mut host = eu4_host_with(rules.clone());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::canonicalize(&root).unwrap(),
    )]));
    host.refresh_source_roots().unwrap();
    let path = root.join("test.pdcindex");
    IndexCache::from_snapshot(&host.snapshot())
        .unwrap()
        .save(&path)
        .unwrap();
    let load = |lazy: bool| {
        IndexCache::load_cancellable_for_install_with_progress(
            &path,
            &WorkspaceScanToken::new(),
            None,
            lazy.then_some(&rules),
            &[],
        )
    };
    let db = rusqlite::Connection::open(&path).unwrap();
    let limit = 1024 * 1024;
    let wide = "语".repeat(limit / 2 + 1);
    db.execute("UPDATE localisation_previews SET value = ?1", [&wide])
        .unwrap();
    for lazy in [true, false] {
        load(lazy).expect("multibyte text within the SQLite character limit");
    }
    drop(db);
    for (table, field) in [
        ("definitions", "kind"),
        ("definitions", "name"),
        ("definition_attributes", "kind"),
        ("definition_attributes", "name"),
        ("definition_attributes", "attribute_keys"),
        ("definition_attributes", "subtypes"),
        ("dynamic_definitions", "kind"),
        ("dynamic_definitions", "name"),
        ("dynamic_parameters", "name"),
        ("symbol_references", "kind"),
        ("symbol_references", "name"),
        ("localisation_previews", "language"),
        ("localisation_previews", "value"),
    ] {
        let db = rusqlite::Connection::open(&path).unwrap();
        assert!(
            db.execute(
                &format!("UPDATE {table} SET {field} = ?1"),
                ["x".repeat(limit + 1)]
            )
            .unwrap()
                > 0
        );
        for lazy in [true, false] {
            assert!(
                matches!(
                    load(lazy),
                    Err(IndexCacheError::LimitExceeded("text field byte", _))
                ),
                "{table}.{field} lazy={lazy}"
            );
        }
        drop(db);
        IndexCache::from_snapshot(&host.snapshot())
            .unwrap()
            .save(&path)
            .unwrap();
    }
    fs::remove_dir_all(root).unwrap();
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
fn lazy_preferred_language_load_skips_other_languages() {
    let root = temp_root("lazy-previews");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("localisation")).expect("localisation directory");
    fs::write(
        vanilla.join("localisation/keys_l_english.yml"),
        "l_english:\nshared_key:0 \"English text\"\nother_key:0 \"Other text\"\n",
    )
    .expect("english localisation");
    fs::write(
        vanilla.join("localisation/keys_l_french.yml"),
        "l_french:\nshared_key:0 \"Texte francais\"\n",
    )
    .expect("french localisation");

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
    let headers: Vec<_> = lazy
        .localisation_previews()
        .iter()
        .map(|(_, preview)| preview.language.as_ref().unwrap())
        .collect();
    assert_eq!(headers.len(), 2);
    assert!(Arc::ptr_eq(headers[0], headers[1]));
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

    let change_language = |language: Option<&str>| {
        let db = rusqlite::Connection::open(&cache_path).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE localisation_previews SET language = ?1 WHERE value = 'Texte francais'",
                [language],
            )
            .unwrap(),
            1
        );
    };
    let load = |target: &str| {
        IndexCache::load_cancellable_for_install_with_progress(
            &cache_path,
            &WorkspaceScanToken::new(),
            None,
            Some(&rules),
            &[target.to_owned()],
        )
    };
    change_language(Some("l_FrEnCh"));
    assert_eq!(values(&load("FRENCH").unwrap()), french_values);
    assert_eq!(values(&load("english").unwrap()), lazy_values);
    for legacy in [None, Some(""), Some("legacy")] {
        change_language(legacy);
        assert_eq!(values(&load("english").unwrap()), full_values);
    }
    // Even a language excluded by the lazy query must pass the text limit.
    change_language(Some("l_french"));
    let db = rusqlite::Connection::open(&cache_path).unwrap();
    db.execute(
        "UPDATE localisation_previews SET value = ?1 WHERE language = 'l_french'",
        ["x".repeat(1024 * 1024 + 1)],
    )
    .unwrap();
    drop(db);
    assert!(matches!(
        load("english"),
        Err(crate::IndexCacheError::LimitExceeded("text field byte", _))
    ));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn cached_preview_and_navigation_ranges_belong_to_their_own_files() {
    let root = temp_root("file-range-ownership");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(vanilla.join("localisation")).unwrap();
    fs::write(
        vanilla.join("localisation/first_l_english.yml"),
        "l_english:\nfirst_key:0 \"First\"\n",
    )
    .unwrap();
    fs::write(
        vanilla.join("localisation/last_l_english.yml"),
        "l_english:\n# different offsets\nlast_key:0 \"Last\"\n",
    )
    .unwrap();
    let mut host = eu4_host();
    host.apply_change(crate::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&fs::canonicalize(&vanilla).unwrap()),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let rules = host.snapshot().rules().clone();
    let cache = IndexCache::from_snapshot(&host.snapshot()).unwrap();
    let path = root.join("cache/ranges.pdcindex");
    cache.save(&path).unwrap();
    let lazy = || {
        IndexCache::load_cancellable_for_install_with_progress(
            &path,
            &WorkspaceScanToken::new(),
            None,
            Some(&rules),
            &[],
        )
    };
    assert_eq!(lazy().unwrap().localisation_previews().len(), 2);
    assert_eq!(
        IndexCache::load(&path)
            .unwrap()
            .index()
            .position_ranges()
            .len(),
        2
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    // Both payloads are individually valid. Copying one to another file
    // must fail even though the original range exists elsewhere.
    assert_eq!(
        db.execute(
            "UPDATE navigation_positions SET payload = (
           SELECT payload FROM navigation_positions
           WHERE file_id = (SELECT file_id FROM localisation_previews WHERE value = 'Last')
         ) WHERE file_id = (SELECT file_id FROM localisation_previews WHERE value = 'First')",
            [],
        )
        .unwrap(),
        1
    );
    assert!(
        matches!(IndexCache::load(&path), Err(crate::IndexCacheError::InvalidData(message))
        if message.contains("navigation position references unknown range"))
    );
    // Lazy mode intentionally lacks full reference ownership information.
    assert!(lazy().is_ok());
    assert_eq!(
        db.execute(
            "UPDATE localisation_previews SET (range_start, range_end) = (
           SELECT range_start, range_end FROM localisation_previews WHERE value = 'Last'
         ) WHERE value = 'First'",
            [],
        )
        .unwrap(),
        1
    );
    drop(db);
    for result in [IndexCache::load(&path), lazy()] {
        assert!(
            matches!(result, Err(crate::IndexCacheError::InvalidData(message))
            if message.contains("not a localisation definition"))
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn verified_refresh_rechecks_the_listing_descriptors_and_cross_file_calls() {
    let root = temp_root("verified-dependency");
    let dependency = root.join("dependency");
    fs::create_dir_all(dependency.join("events")).unwrap();
    fs::create_dir_all(dependency.join("common/scripted_effects")).unwrap();
    fs::write(
        dependency.join("events/use.txt"),
        "country_event = { id = test.1 immediate = { verified_call = yes } }",
    )
    .unwrap();
    let pack = dependency.join("builtin_dlc/verified/interface/verified.gfx");
    fs::create_dir_all(pack.parent().unwrap()).unwrap();
    fs::write(&pack, r#"spriteTypes = { spriteType = { name = "GFX_verified" texturefile = "gfx/verify.dds" } }"#).unwrap();
    let mut host = eu4_host();
    host.apply_change(crate::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(17),
            SourceRootKind::Dependency,
            AbsPath::normalize(&fs::canonicalize(&dependency).unwrap()),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let ir = game::eu4::first_party_ir().unwrap();
    let rules = host.snapshot().rules().clone();
    let cache = IndexCache::from_snapshot(&host.snapshot()).unwrap();
    let path = root.join("index.pdcindex");
    cache.save(&path).unwrap();
    let mut loaded =
        IndexCache::load_cancellable_for_install(&path, &WorkspaceScanToken::new()).unwrap();
    let check = |cache: &mut IndexCache| {
        cache
            .refresh_if_changed_with_ir(
                &rules,
                &ir.game.profile,
                &ir,
                &WorkspaceScanToken::new(),
                None,
            )
            .unwrap()
    };
    let packed = |cache: &IndexCache| {
        cache
            .source_files()
            .values()
            .find(|f| f.logical_path.as_str() == "interface/verified.gfx")
            .unwrap()
            .physical_path
            .clone()
    };
    assert_ne!(packed(&loaded), packed(&cache));
    assert!(!check(&mut loaded));
    assert_eq!(packed(&loaded), packed(&cache));
    let original = loaded.clone();
    let cancellation = WorkspaceScanToken::new();
    assert!(matches!(
        loaded.refresh_if_changed_with_ir(
            &rules,
            &ir.game.profile,
            &ir,
            &cancellation,
            Some(&|_, _| cancellation.cancel())
        ),
        Err(crate::IndexCacheError::Cancelled)
    ));
    let call = |cache: &IndexCache| {
        cache.index().references_iter().any(|(_, reference)| {
            reference.kind.as_ref() == "scripted_effect"
                && reference.name.as_ref() == "verified_call"
        })
    };
    assert!(loaded == original);
    assert!(!call(&loaded));
    let definition = dependency.join("common/scripted_effects/verify.txt");
    fs::write(&definition, "verified_call = { add_prestige = 1 }").unwrap();
    assert!(check(&mut loaded), "a new declaration must refresh callers");
    assert!(call(&loaded));
    assert!(!check(&mut loaded));
    fs::remove_file(&definition).unwrap();
    assert!(
        check(&mut loaded),
        "removing the declaration must revoke the reference"
    );
    assert!(!call(&loaded));
    fs::write(
        dependency.join("descriptor.mod"),
        "replace_path = \"common/scripted_effects\"\n",
    )
    .unwrap();
    assert!(
        check(&mut loaded),
        "descriptor changes must refresh the cache"
    );
    assert_ne!(loaded.replacement_paths, original.replacement_paths);
    assert!(!check(&mut loaded));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn batch_verification_reports_ordered_progress_and_cancels_before_rebinding() {
    let root = temp_root("verified-batches");
    let dependency = root.join("dependency");
    let events = dependency.join("events");
    let asset = dependency.join("builtin_dlc/pack/interface/batch.gfx");
    fs::create_dir_all(asset.parent().unwrap()).unwrap();
    fs::write(&asset, "spriteTypes = { }").unwrap();
    fs::create_dir_all(&events).unwrap();
    const FILES: usize = 137;
    for i in 0..FILES - 1 {
        fs::write(
            events.join(format!("batch_{i}.txt")),
            format!("country_event = {{ id = batch.{i} }}"),
        )
        .unwrap();
    }
    let (_, mut cache) = build_dependency_cache(&root, &dependency, 19);
    assert_eq!(cache.source_files().len(), FILES);
    assert!(
        cache
            .source_files()
            .values()
            .any(|f| !f.physical_path.is_file())
    );
    let original = cache.clone();
    let ir = game::eu4::first_party_ir().unwrap();
    let rules = rules::RuleSet::from_ir_catalog(&ir);
    let cancellation = WorkspaceScanToken::new();
    let current = std::thread::current().id();
    let progress = std::sync::Mutex::new(Vec::new());
    let notify = |done, total| {
        assert_eq!(current, std::thread::current().id());
        progress.lock().unwrap().push((done, total));
    };
    assert!(matches!(
        cache.refresh_if_changed_with_ir(
            &rules,
            &ir.game.profile,
            &ir,
            &cancellation,
            Some(&|done, total| {
                notify(done, total);
                if done == 17 {
                    cancellation.cancel();
                }
            })
        ),
        Err(crate::IndexCacheError::Cancelled)
    ));
    assert!(cache == original);
    assert_eq!(progress.lock().unwrap().len(), 17);
    progress.lock().unwrap().clear();
    assert!(
        !cache
            .refresh_if_changed_with_ir(
                &rules,
                &ir.game.profile,
                &ir,
                &WorkspaceScanToken::new(),
                Some(&notify)
            )
            .unwrap()
    );
    assert_eq!(
        *progress.lock().unwrap(),
        (1..=FILES).map(|n| (n, FILES)).collect::<Vec<_>>()
    );
    assert!(
        cache
            .source_files()
            .values()
            .all(|f| f.physical_path.is_file())
    );
    fs::write(
        events.join("batch_83.txt"),
        "country_event = { id = batch.99 }",
    )
    .unwrap();
    assert!(
        cache
            .refresh_if_changed_with_ir(
                &rules,
                &ir.game.profile,
                &ir,
                &WorkspaceScanToken::new(),
                None
            )
            .unwrap()
    );
    assert_ne!(
        cache.metadata().source_fingerprint,
        original.metadata().source_fingerprint
    );
    fs::remove_dir_all(root).unwrap();
}
