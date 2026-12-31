use super::*;

#[test]
fn missing_vanilla_cache_degrades_with_an_lsp_warning() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("pdc-missing-vanilla-cache-{nonce}"));
    fs::create_dir_all(root.join("events")).expect("workspace fixture");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":file_uri_string(&root),"name":"test"}],"capabilities":{},"initializationOptions":{"vanillaIndexCache":".pdc/missing.pdcindex"}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    assert!(
        responses
            .iter()
            .any(|value| value["id"] == 1 && value.get("result").is_some())
    );
    let warning = responses
        .iter()
        .find(|value| {
            value["method"] == "window/showMessage"
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("continuing without Vanilla symbols"))
        })
        .expect("missing cache warning");
    assert_eq!(warning["params"]["type"], 2);
    assert_eq!(server.snapshot().source_roots().len(), 1);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn stale_vanilla_cache_is_regenerated_with_an_explicit_notification() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let container = std::env::temp_dir().join(format!("pdc-regen-cache-{nonce}"));
    let cache_path = stale_cache_fixture(&container);
    assert!(matches!(
        IndexCache::load(&cache_path),
        Err(engine::IndexCacheError::LspVersionMismatch { .. })
    ));

    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":file_uri_string(&container.join("workspace")),"name":"test"}],"capabilities":{},"initializationOptions":{"vanillaIndexCache":cache_path}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    responses
        .iter()
        .find(|value| {
            value["method"] == "window/showMessage"
                && value["params"]["type"] == 3
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("regenerated"))
        })
        .expect("regeneration info notification");
    assert!(
        responses
            .iter()
            .any(|r| r["method"] == "pdc/ready" && r["params"]["vanillaReady"] == true),
        "ready must report the installed Vanilla root"
    );
    assert!(
        responses
            .iter()
            .any(|value| value["method"] == "window/showMessage"
                && value["params"]["type"] == 3
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("background"))),
        "without workDoneProgress the fallback start message keeps the user informed"
    );
    assert!(
        !responses.iter().any(|value| {
            value["method"] == "window/showMessage" && value["params"]["type"] == 2
        }),
        "no stale-cache warning should remain after a successful regeneration"
    );
    assert_eq!(
        IndexCache::load(&cache_path)
            .expect("regenerated cache reload")
            .metadata()
            .lsp_version,
        engine::LSP_VERSION,
        "the cache file on disk must be replaced with the current LSP version"
    );
    assert_eq!(server.snapshot().source_roots().len(), 2);
    fs::remove_dir_all(container).expect("cleanup");
}

#[test]
fn stale_vanilla_cache_reports_regeneration_failure_explicitly() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let container = std::env::temp_dir().join(format!("pdc-regen-failure-{nonce}"));
    let cache_path = stale_cache_fixture(&container);
    fs::remove_dir_all(container.join("vanilla")).expect("remove Vanilla directory");

    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":file_uri_string(&container.join("workspace")),"name":"test"}],"capabilities":{},"initializationOptions":{"vanillaIndexCache":cache_path}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = crate::LspServer::try_new_with_ir(
        InitializeOptions,
        game::eu4::runtime_rules().expect("embedded rules"),
        game::eu4::profile(),
        game::eu4::first_party_ir().expect("embedded rules IR"),
    )
    .expect("embedded rules and IR");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let warning = responses
        .iter()
        .find(|value| value["method"] == "window/showMessage" && value["params"]["type"] == 2)
        .expect("regeneration failure warning");
    let message = warning["params"]["message"]
        .as_str()
        .expect("warning message");
    assert!(
        message.contains("regeneration") && message.contains("refusing to install"),
        "the failed LSP-version rebuild must refuse the stale cache: {message}"
    );
    assert!(
        server
            .snapshot()
            .source_roots()
            .iter()
            .all(|root| root.kind != SourceRootKind::Vanilla),
        "a cache from another LSP version must not be installed after rebuild failure"
    );
    fs::remove_dir_all(container).expect("cleanup");
}

#[test]
fn unavailable_explicit_cache_is_rebuilt_from_discovered_source() {
    let (root, _) = temp_workspace_dir();
    fixture_vanilla_source(&root);
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file: root.join("user/config.toml"),
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };
    let rules = game::eu4::runtime_rules().expect("rules");
    let explicit = root.join("explicit/vanilla.pdcindex");
    fs::create_dir_all(explicit.parent().expect("cache parent")).expect("cache directory");
    fs::write(&explicit, b"not a vanilla cache").expect("corrupt cache fixture");
    let cancellation = IndexSetupCancellation::new();

    let discovery_options = DiscoveryOptions {
        roots: vec![root.join("library")],
        include_platform_locations: false,
    };
    let (cache, message) = run_index_cache_load_with_options(
        IndexCacheLoadRequest {
            lang: text::UiLanguage::English,
            path: &explicit,
            rules: rules.clone(),
            ir: std::sync::Arc::new(rules::ir::RulesIr::empty()),
            profile: game::eu4::profile(),
            auto_vanilla: Some(&automatic),
            log: None,
            progress: None,
            scan_limits: engine::WorkspaceScanLimits::default(),
            preferred_localisation_languages: &[],
            cancellation: &cancellation,
        },
        &discovery_options,
    )
    .expect("unavailable cache must rebuild");
    assert!(
        message.contains("rebuilt from the discovered installation"),
        "the rebuild must be explicit: {message}"
    );
    assert_eq!(cache.metadata().game_id, "eu4");
    let reloaded = IndexCache::load(&explicit).expect("rebuilt cache loads");
    assert_eq!(reloaded.metadata().rule_hash, rules.rule_hash().to_hex());

    // A second start finds a matching cache and loads it directly.
    let (_, second) = run_index_cache_load_with_options(
        IndexCacheLoadRequest {
            lang: text::UiLanguage::English,
            path: &explicit,
            rules: rules.clone(),
            ir: std::sync::Arc::new(rules::ir::RulesIr::empty()),
            profile: game::eu4::profile(),
            auto_vanilla: Some(&automatic),
            log: None,
            progress: None,
            scan_limits: engine::WorkspaceScanLimits::default(),
            preferred_localisation_languages: &[],
            cancellation: &cancellation,
        },
        &discovery_options,
    )
    .expect("rebuilt cache loads");
    assert!(second.contains("loaded from"), "{second}");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn unavailable_configured_cache_is_rebuilt_from_configured_source() {
    let (root, _) = temp_workspace_dir();
    let source = fixture_vanilla_source(&root);
    let cache_path = root.join("user/cache/eu4/vanilla.pdcindex");
    let config_file = root.join("user/config.toml");
    let mut configuration = UserConfiguration::default();
    let game = configuration.games.entry("eu4".to_owned()).or_default();
    game.vanilla_source = Some(source);
    game.vanilla_cache = Some(cache_path.clone());
    game.auto_discovery_attempted = true;
    configuration.save(&config_file).expect("configuration");
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file,
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };

    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":file_uri_string(&root.join("workspace")),"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions)
        .expect("embedded rules")
        .with_auto_vanilla(automatic);
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    responses
        .iter()
        .find(|value| {
            value["method"] == "window/showMessage"
                && value["params"]["type"] == 3
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("rebuilt"))
        })
        .expect("rebuild info notification");
    assert!(
        !responses.iter().any(|value| {
            value["method"] == "window/showMessage" && value["params"]["type"] == 2
        }),
        "an unavailable configured cache must rebuild rather than warn"
    );
    let reloaded = IndexCache::load(&cache_path).expect("rebuilt cache loads");
    assert_eq!(
        reloaded.metadata().rule_hash,
        game::eu4::runtime_rules()
            .expect("rules")
            .rule_hash()
            .to_hex()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn unavailable_user_level_cache_rebuild_records_the_resolved_source() {
    let (root, _) = temp_workspace_dir();
    fixture_vanilla_source(&root);
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file: root.join("user/config.toml"),
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };
    // The cache path is the user-level location, so the recovery rebuild must record
    // the resolved source and never need to search a second time.
    let cache_path = automatic.user_paths.vanilla_cache("eu4");
    fs::create_dir_all(cache_path.parent().expect("cache parent")).expect("cache directory");
    fs::write(&cache_path, b"not a vanilla cache").expect("corrupt cache fixture");
    let cancellation = IndexSetupCancellation::new();
    let discovery_options = DiscoveryOptions {
        roots: vec![root.join("library")],
        include_platform_locations: false,
    };
    let rules = game::eu4::runtime_rules().expect("rules");
    let (cache, message) = run_index_cache_load_with_options(
        IndexCacheLoadRequest {
            lang: text::UiLanguage::English,
            path: &cache_path,
            rules: rules.clone(),
            ir: std::sync::Arc::new(rules::ir::RulesIr::empty()),
            profile: game::eu4::profile(),
            auto_vanilla: Some(&automatic),
            log: None,
            progress: None,
            scan_limits: engine::WorkspaceScanLimits::default(),
            preferred_localisation_languages: &[],
            cancellation: &cancellation,
        },
        &discovery_options,
    )
    .expect("user-level rebuild succeeds");
    assert!(
        message.contains("rebuilt from the discovered installation"),
        "{message}"
    );
    assert_eq!(cache.metadata().game_id, "eu4");
    let configuration =
        UserConfiguration::load(&automatic.user_paths.config_file).expect("configuration");
    let game = configuration.games.get("eu4").expect("EU4 configuration");
    let expected =
        dunce::canonicalize(root.join("library/Europa Universalis IV")).expect("canonical source");
    assert_eq!(game.vanilla_source.as_deref(), Some(expected.as_path()));
    assert_eq!(game.vanilla_cache.as_deref(), Some(cache_path.as_path()));
    // A caller-driven rebuild never marks the one-time automatic attempt as done.
    assert!(!game.auto_discovery_attempted);
    assert!(game.discovery_outcome.is_none());

    // With the source recorded, a second unavailable-cache recovery reads the
    // configuration instead of searching.
    fs::write(&cache_path, b"not a vanilla cache").expect("corrupt cache again");
    let (_, second) = run_index_cache_load_with_options(
        IndexCacheLoadRequest {
            lang: text::UiLanguage::English,
            path: &cache_path,
            rules: rules.clone(),
            ir: std::sync::Arc::new(rules::ir::RulesIr::empty()),
            profile: game::eu4::profile(),
            auto_vanilla: Some(&automatic),
            log: None,
            progress: None,
            scan_limits: engine::WorkspaceScanLimits::default(),
            preferred_localisation_languages: &[],
            cancellation: &cancellation,
        },
        // No roots this time: only the recorded configuration may resolve the source.
        &DiscoveryOptions {
            roots: Vec::new(),
            include_platform_locations: false,
        },
    )
    .expect("recorded source rebuilds without searching");
    assert!(
        second.contains("rebuilt from the discovered installation"),
        "{second}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn automatic_vanilla_setup_builds_cache_and_records_single_attempt() {
    let (root, _) = temp_workspace_dir();
    let source = root.join("library/Europa Universalis IV");
    for directory in game::eu4::INSTALL_DESCRIPTOR.validation_directories {
        fs::create_dir_all(source.join(directory)).expect("validation directory");
    }
    #[cfg(target_os = "windows")]
    let executable = source.join("eu4.exe");
    #[cfg(target_os = "linux")]
    let executable = source.join("eu4");
    #[cfg(target_os = "macos")]
    let executable = source.join("Europa Universalis IV.app/Contents/MacOS/eu4");
    fs::create_dir_all(executable.parent().expect("executable parent"))
        .expect("executable parent directory");
    fs::write(executable, b"fixture executable").expect("executable marker");
    fs::create_dir_all(source.join("events")).expect("indexed directory");
    fs::write(
        source.join("events/definitions.txt"),
        "country_event = { id = vanilla.1 }\n",
    )
    .expect("fixture source");
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file: root.join("user/config.toml"),
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };
    let options = DiscoveryOptions {
        roots: vec![root.join("library")],
        include_platform_locations: false,
    };
    let (cache, message) = run_auto_vanilla_setup_with_options(
        &automatic,
        game::eu4::runtime_rules().expect("rules"),
        game::eu4::profile(),
        None,
        None,
        &IndexSetupCancellation::new(),
        &options,
    )
    .expect("automatic setup");
    assert!(message.contains("Vanilla symbols are now enabled"));
    assert_eq!(cache.metadata().game_id, "eu4");
    assert!(automatic.user_paths.vanilla_cache("eu4").is_file());
    let configuration =
        UserConfiguration::load(&automatic.user_paths.config_file).expect("configuration");
    let game = configuration.games.get("eu4").expect("EU4 configuration");
    assert!(game.auto_discovery_attempted);
    assert_eq!(game.discovery_outcome, Some(DiscoveryOutcome::Configured));

    let repeated = run_auto_vanilla_setup_with_options(
        &automatic,
        game::eu4::runtime_rules().expect("rules"),
        game::eu4::profile(),
        None,
        None,
        &IndexSetupCancellation::new(),
        &options,
    )
    .expect_err("automatic setup only runs once");
    assert!(repeated.contains("already attempted"));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn explicit_cache_precedes_user_discovery_configuration() {
    let (root, _) = temp_workspace_dir();
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file: root.join("user/config.toml"),
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };
    let mut configuration = UserConfiguration::default();
    let game = configuration.games.entry("eu4".to_owned()).or_default();
    game.auto_discovery_attempted = true;
    game.discovery_outcome = Some(DiscoveryOutcome::Configured);
    game.vanilla_cache = Some(root.join("user/cache/eu4/vanilla.pdcindex"));
    configuration
        .save(&automatic.user_paths.config_file)
        .expect("save user configuration");

    let explicit_cache = root.join("cache/vanilla.pdcindex");
    let mut resolved = ResolvedSourceRoots {
        workspace_root: None,
        roots: Vec::new(),
        index_cache: Some(explicit_cache.clone()),
        vanilla_explicit: true,
        game_directory: None,
        dependency_caches: Vec::new(),
        background_reindex_interval_minutes: 0,
        background_reindex_idle_seconds: 15,
        scan_filters: engine::WorkspaceScanFilters::default(),
        ignored_diagnostic_codes: Vec::new(),
        workspace_wide_diagnostics: true,
        ..ResolvedSourceRoots::default()
    };
    let mut warnings = Vec::new();
    let setup = apply_user_vanilla_configuration(
        text::UiLanguage::English,
        &mut resolved,
        Some(&automatic),
        "eu4",
        &mut warnings,
    );
    assert!(setup.is_none());
    assert_eq!(resolved.index_cache, Some(explicit_cache));
    assert!(warnings.is_empty());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn existing_dependency_index_cache_is_installed_in_the_background() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let container = std::env::temp_dir().join(format!("pdc-dep-cache-load-{nonce}"));
    let workspace = container.join("workspace");
    let dependency = container.join("dependency");
    fs::create_dir_all(workspace.join("events")).expect("workspace fixture");
    fs::create_dir_all(dependency.join("events")).expect("dependency fixture");
    fs::write(
        dependency.join("events/dep_events.txt"),
        "country_event = { id = dep.1 }\n",
    )
    .expect("dependency definition");
    let dependency = dunce::canonicalize(&dependency).expect("canonical dependency");
    let dependency_root = SourceRoot::new(
        SourceRootId::new(42),
        SourceRootKind::Dependency,
        AbsPath::normalize(&dependency),
    );
    let mut builder = first_party_host();
    builder.apply_change(WorkspaceChange::SetSourceRoots(vec![
        dependency_root.clone(),
    ]));
    builder.refresh_source_roots().expect("scan dependency");
    let cache = IndexCache::from_snapshot(&builder.snapshot()).expect("build dependency cache");
    let cache_path = container.join("dependency.pdcindex");
    cache.save(&cache_path).expect("save dependency cache");
    fs::remove_dir_all(&dependency).expect("make dependency source unavailable after caching");

    let reference = workspace.join("events/reference.txt");
    fs::write(
        &reference,
        "country_event = { id = caller.1 immediate = { country_event = { id = dep.1 } } }\n",
    )
    .expect("workspace reference");
    let reference_uri = canonical_uri(&reference);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":canonical_uri(&workspace),"name":"test"}],"capabilities":{},"initializationOptions":{"modDirectory":".","dependencies":[{"id":"dep-a","path":dependency,"index":cache_path}]}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":reference_uri,"languageId":"eu4","version":1,"text":"country_event = { id = caller.1 immediate = { country_event = { id = dep.1 } } }\n"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/definition","params":{"textDocument":{"uri":reference_uri},"position":{"line":0,"character":70}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let definition = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("definition response");
    assert_eq!(definition["error"], Value::Null);
    assert_eq!(
        definition["result"][0]["range"],
        json!({
            "start": {"line": 0, "character": 23},
            "end": {"line": 0, "character": 28}
        })
    );
    assert!(
        responses.iter().any(|value| {
            value["method"] == "window/showMessage"
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("symbols loaded from"))
        }),
        "expected a cache-load notification"
    );
    assert!(
        responses.iter().any(|value| {
            value["method"] == "window/logMessage"
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.starts_with("Dependency indexes installed in "))
        }),
        "expected one batched dependency-install timing log"
    );
    assert!(
        server
            .snapshot()
            .index()
            .active_definition("event", "dep.1")
            .is_some(),
        "cached dependency definition is queryable after install"
    );
    fs::remove_dir_all(container).expect("cleanup");
}

#[test]
fn missing_dependency_index_cache_is_built_in_the_background() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let container = std::env::temp_dir().join(format!("pdc-dep-cache-build-{nonce}"));
    let workspace = container.join("workspace");
    let dependency = container.join("dependency");
    fs::create_dir_all(workspace.join("events")).expect("workspace fixture");
    fs::create_dir_all(dependency.join("events")).expect("dependency fixture");
    fs::write(
        dependency.join("events/dep_events.txt"),
        "country_event = { id = dep.2 }\n",
    )
    .expect("dependency definition");
    let cache_path = container.join("missing/dependency.pdcindex");
    let reference = workspace.join("events/reference.txt");
    fs::write(&reference, "event = dep.2\n").expect("workspace reference");
    let reference_uri = canonical_uri(&reference);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":canonical_uri(&workspace),"name":"test"}],"capabilities":{},"initializationOptions":{"modDirectory":".","dependencies":[{"id":"dep-b","path":dependency,"index":cache_path}]}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":reference_uri,"languageId":"eu4","version":1,"text":"event = dep.2\n"}}}),
        json!({"jsonrpc":"2.0","method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    assert!(
        responses.iter().any(|value| {
            value["method"] == "window/showMessage"
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("was built and loaded"))
        }),
        "expected a background-build notification"
    );
    assert!(cache_path.is_file(), "cache file was materialized");
    assert!(
        server
            .snapshot()
            .index()
            .active_definition("event", "dep.2")
            .is_some(),
        "built dependency definition is queryable after install"
    );
    fs::remove_dir_all(container).expect("cleanup");
}
