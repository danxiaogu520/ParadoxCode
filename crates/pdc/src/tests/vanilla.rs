use std::fs;
use std::io::Cursor;
use text::AbsPath;

use engine::{IndexCache, SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
use game::{DiscoveryOptions, DiscoveryOutcome, UserConfiguration, UserPaths};
use lsp_types::SymbolInformation;

use serde_json::{Value, json};

use super::*;

#[test]
fn background_reindex_options_are_bounded_and_default_to_opt_in() {
    let (root, _) = temp_workspace_dir();
    let defaults = resolve_source_roots(Some(&root), None, &engine::WorkspaceScanToken::new())
        .expect("default workspace roots");
    assert_eq!(defaults.background_reindex_interval_minutes, 0);
    assert_eq!(defaults.background_reindex_idle_seconds, 15);
    // Whole-workspace validation is opt-in: it costs thousands of CPU-seconds
    // on large mods and starves interactive diagnostics while it runs.
    assert!(!defaults.workspace_wide_diagnostics);

    let configured = resolve_source_roots(
        Some(&root),
        Some(json!({
            "backgroundReindexIntervalMinutes": 2,
            "backgroundReindexIdleSeconds": 30,
            "diagnosticsScope":"workspace"
        })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect("configured workspace roots");
    assert_eq!(configured.background_reindex_interval_minutes, 2);
    assert_eq!(configured.background_reindex_idle_seconds, 30);
    assert!(configured.workspace_wide_diagnostics);

    let advanced = resolve_source_roots(
        Some(&root),
        Some(json!({
            "vanillaMode": "cacheOnly",
            "localisationLanguage": "French",
            "completionSourceLayers": ["project", "dependencies"],
            "performanceProfile": "conservative",
            "diagnosticRules": {
                "scope.invalid-context": "warning",
                "scope.modifier-mismatch": "off"
            }
        })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect("advanced workspace settings");
    assert_eq!(
        advanced.vanilla_mode,
        crate::workspace::VanillaMode::CacheOnly
    );
    assert_eq!(
        advanced.preferred_localisation_languages,
        ["french".to_owned()]
    );
    assert_eq!(
        advanced.completion_source_layers,
        [SourceRootKind::Project, SourceRootKind::Dependency,]
    );
    assert_eq!(
        advanced.performance_profile,
        crate::workspace::PerformanceProfile::Conservative
    );
    assert_eq!(
        advanced.scan_limits.max_workers, 2,
        "conservative scans use the bounded worker profile"
    );
    assert_eq!(
        advanced.diagnostic_rules.get("scope.invalid-context"),
        Some(&Some(ide::Severity::Warning))
    );
    assert_eq!(
        advanced.diagnostic_rules.get("scope.modifier-mismatch"),
        Some(&None)
    );

    let filtered = resolve_source_roots(
        Some(&root),
        Some(json!({
            "ignoreFilePatterns": ["**/*.generated.txt"],
            "ignoreDirectories": ["generated", "common/ignored"]
        })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect("configured workspace filters");
    assert_eq!(
        filtered.scan_filters.ignore_file_patterns(),
        &["**/*.generated.txt".to_owned()]
    );
    assert_eq!(
        filtered.scan_filters.ignore_directory_patterns(),
        &["generated".to_owned(), "common/ignored".to_owned()]
    );

    let invalid_filters = resolve_source_roots(
        Some(&root),
        Some(json!({ "ignoreFilePatterns": ["x".repeat(1025)] })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect_err("oversized filters must be rejected");
    assert!(invalid_filters.message.contains("ignore filters"));

    let invalid = resolve_source_roots(
        Some(&root),
        Some(json!({ "backgroundReindexIntervalMinutes": 7 * 24 * 60 + 1 })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect_err("an unbounded interval must be rejected");
    assert!(invalid.message.contains("backgroundReindexIntervalMinutes"));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn initialization_rejects_retired_settings_and_aliases() {
    for options in [
        json!({"workspaceWideDiagnostics":true}),
        json!({"preferredLocalisationLanguages":["french"]}),
        json!({"ignoreDirs":["vendor"]}),
        json!({"ignoreFiles":["*.tmp"]}),
        json!({"completionSourceLayers":["dependency"]}),
        json!({"vanillaMode":"cache-only"}),
        json!({"vanillaMode":"off"}),
    ] {
        let error = resolve_source_roots(
            None,
            Some(options.clone()),
            &engine::WorkspaceScanToken::new(),
        )
        .expect_err("migration belongs in the extension");
        assert_eq!(error.code, INVALID_PARAMS, "{options}");
    }
}

#[test]
fn watched_file_registration_and_notification_update_the_disk_index() {
    let (root, root_uri) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).expect("events directory");
    let definition = events.join("watched.txt");
    fs::write(&definition, "country_event = { id = old.1 }\n").expect("initial definition");
    let definition_uri = canonical_uri(&definition);
    let changed_definition = definition.clone();
    let input = ScriptedReader::new([
        (
            json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"initialize",
                "params":{
                    "workspaceFolders":[{"uri":root_uri,"name":"test"}],
                    "capabilities":{
                        "workspace":{
                            "didChangeWatchedFiles":{
                                "dynamicRegistration":true,
                                "relativePatternSupport":true
                            }
                        }
                    }
                }
            }),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            None,
        ),
        (
            json!({
                "jsonrpc":"2.0",
                "method":"workspace/didChangeWatchedFiles",
                "params":{"changes":[{"uri":definition_uri,"type":2}]}
            }),
            Some(Box::new(move || {
                fs::write(
                    changed_definition,
                    "country_event = { id = watched-new.1 }\n",
                )
                .expect("write watched definition");
            }) as Box<dyn FnOnce() + Send>),
        ),
        (
            json!({
                "jsonrpc":"2.0",
                "id":2,
                "method":"workspace/symbol",
                "params":{"query":"watched-new"}
            }),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
            None,
        ),
        (json!({"jsonrpc":"2.0","method":"exit"}), None),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server.run_transport(input, &mut output).expect("transport");
    let responses = decode_frames(&output);

    let registration = responses
        .iter()
        .find(|value| value["method"] == "client/registerCapability")
        .expect("watched-file dynamic registration");
    let watcher = &registration["params"]["registrations"][0]["registerOptions"]["watchers"][0];
    assert_eq!(watcher["globPattern"]["baseUri"], root_uri);
    assert_eq!(watcher["globPattern"]["pattern"], "**/*");
    assert_eq!(watcher["kind"], 7);

    let symbols = typed_result::<Vec<SymbolInformation>>(&responses, 2);
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "watched-new.1");
    assert!(
        server
            .snapshot()
            .index()
            .active_definition("event", "old.1")
            .is_none()
    );
    assert!(
        server
            .snapshot()
            .index()
            .active_definition("event", "watched-new.1")
            .is_some()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn editor_options_load_ordered_dependencies_and_keep_them_read_only() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("pdc-editor-options-{nonce}"));
    let cache_dir = root.join("cache");
    let current = root.join("mod");
    let low = root.join("dependencies/low");
    let high = root.join("dependencies/high");
    let vanilla = root.join("vanilla");
    fs::create_dir_all(&cache_dir).expect("cache directory");
    for directory in [&current, &low, &high, &vanilla] {
        fs::create_dir_all(directory.join("events")).expect("fixture directory");
    }
    let canonical_root = dunce::canonicalize(&root).expect("canonical root");
    let current = dunce::canonicalize(&current).expect("canonical current");
    let low = dunce::canonicalize(&low).expect("canonical low");
    let high = dunce::canonicalize(&high).expect("canonical high");
    let vanilla = dunce::canonicalize(&vanilla).expect("canonical vanilla");
    let inline = super::resolve_source_roots(
        Some(&canonical_root),
        Some(json!({
            "modDirectory": "mod",
            "dependencies": [
                {"id": "low", "path": "dependencies/low"},
                {"id": "high", "path": "dependencies/high"}
            ]
        })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect("inline initializationOptions");
    assert_eq!(inline.roots.len(), 3);
    let overlap = super::resolve_source_roots(
        Some(&canonical_root),
        Some(json!({
            "modDirectory": "mod",
            "dependencies": [{"id": "nested", "path": "mod/events"}]
        })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect_err("nested source roots must be rejected");
    assert_eq!(overlap.code, INVALID_PARAMS);
    assert!(overlap.message.contains("must not overlap"));
    fs::write(
        vanilla.join("events/vanilla.txt"),
        "country_event = { id = vanilla.1 }\n",
    )
    .expect("Vanilla definition");
    let mut vanilla_host = first_party_host();
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&dunce::canonicalize(&vanilla).expect("canonical Vanilla root")),
    )]));
    vanilla_host
        .refresh_source_roots()
        .expect("scan Vanilla once");
    let vanilla_cache =
        IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build Vanilla cache");
    let vanilla_cache_path = cache_dir.join("vanilla.pdcindex");
    vanilla_cache
        .save(&vanilla_cache_path)
        .expect("save Vanilla cache");
    fs::rename(&vanilla, root.join("vanilla-moved"))
        .expect("make Vanilla source unavailable after caching");
    fs::write(
        low.join("events/definitions.txt"),
        concat!(
            "country_event = { id = shared.1 }\n",
            "country_event = { id = dependency-shared.1 }\n",
            "country_event = { id = masked.1 }\n"
        ),
    )
    .expect("low dependency");
    // Exact paths are masked as whole files. Keep the read-only reference
    // in a separate file so that both dependency layers are observable.
    fs::write(
        low.join("events/low.txt"),
        "country_event = { id = dependency.1 }\n",
    )
    .expect("visible low dependency");
    fs::write(
        high.join("events/definitions.txt"),
        "country_event = { id = shared.1 }\ncountry_event = { id = dependency-shared.1 }\n",
    )
    .expect("high dependency");
    fs::write(
        current.join("events/00_current.txt"),
        "country_event = { id = shared.1 }\n",
    )
    .expect("project");
    let reference_path = current.join("events/reference.txt");
    fs::write(&reference_path, "country_event = { id = caller.1 immediate = { country_event = { id = dependency.1 } } }\ncountry_event = { id = caller.2 immediate = { country_event = { id = vanilla.1 } } }\n")
        .expect("current reference");

    let reference_uri = canonical_uri(&reference_path);
    let root_uri = canonical_uri(&canonical_root);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{},"initializationOptions":{"modDirectory":"mod","vanillaIndexCache":"cache/vanilla.pdcindex","dependencies":[{"id":"low","path":"dependencies/low"},{"id":"high","path":"dependencies/high"}]}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":reference_uri,"languageId":"eu4","version":1,"text":"country_event = { id = caller.1 immediate = { country_event = { id = dependency.1 } } }\ncountry_event = { id = caller.2 immediate = { country_event = { id = vanilla.1 } } }\n"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/rename","params":{"textDocument":{"uri":reference_uri},"position":{"line":0,"character":70},"newName":"renamed.1"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/definition","params":{"textDocument":{"uri":reference_uri},"position":{"line":1,"character":70}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let snapshot = server.snapshot();
    let roots = snapshot.source_roots();
    assert_eq!(roots.len(), 4);
    assert_eq!(roots[0].kind, engine::SourceRootKind::Vanilla);
    assert_eq!(roots[0].order, 0);
    assert_eq!(roots[1].kind, engine::SourceRootKind::Dependency);
    assert_eq!(roots[1].order, 1);
    assert_eq!(roots[2].kind, engine::SourceRootKind::Dependency);
    assert_eq!(roots[2].order, 2);
    assert_eq!(roots[3].kind, engine::SourceRootKind::Project);
    assert_eq!(roots[3].order, 3);
    let active = snapshot
        .index()
        .active_definition("event", "shared.1")
        .expect("current definition should win");
    assert!(
        snapshot
            .source_files()
            .get(&active.file_id)
            .is_some_and(|file| file.physical_path.starts_with(&current))
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "masked.1")
            .is_none()
    );
    let active_dependency = snapshot
        .index()
        .active_definition("event", "dependency-shared.1")
        .expect("higher ordered dependency should win");
    assert!(
        snapshot
            .source_files()
            .get(&active_dependency.file_id)
            .is_some_and(|file| file.physical_path.starts_with(&high))
    );
    let vanilla_definition = snapshot
        .index()
        .active_definition("event", "vanilla.1")
        .expect("cached Vanilla definition");
    assert_eq!(
        snapshot
            .source_files()
            .get(&vanilla_definition.file_id)
            .expect("cached source metadata")
            .root_id,
        SourceRootId::new(0)
    );
    let vanilla_definition_response = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("Vanilla definition response");
    assert_eq!(vanilla_definition_response["error"], Value::Null);
    let vanilla_definition_uri = vanilla_definition_response["result"][0]["uri"]
        .as_str()
        .expect("Vanilla definition URI");
    assert!(vanilla_definition_uri.starts_with("file://"));
    #[cfg(windows)]
    {
        assert!(
            !vanilla_definition_uri.contains("%5C") && !vanilla_definition_uri.contains("%3F"),
            "definition URI must use a standard Windows file path: {vanilla_definition_uri}"
        );
    }
    assert_eq!(
        vanilla_definition_response["result"][0]["range"],
        json!({
            "start": {"line": 0, "character": 23},
            "end": {"line": 0, "character": 32}
        })
    );
    let rename = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("rename response");
    assert_eq!(rename["error"]["code"], INVALID_PARAMS);
    assert!(
        rename["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("read-only"))
    );
    fs::remove_dir_all(root).expect("cleanup");
}

fn fixture_vanilla_source(root: &std::path::Path) -> std::path::PathBuf {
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
    source
}

#[test]
fn automatic_discovery_resolves_multiple_candidates_deterministically() {
    let (root, _) = temp_workspace_dir();
    let older = fixture_vanilla_source(&root);
    let newer = {
        let source = root.join("library2/Europa Universalis IV");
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
        let file = fs::File::options()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&executable)
            .expect("executable marker");
        file.set_modified(
            std::time::SystemTime::now() + std::time::Duration::from_secs(60 * 60 * 24),
        )
        .expect("newer marker mtime");
        drop(file);
        fs::create_dir_all(source.join("events")).expect("indexed directory");
        fs::write(
            source.join("events/definitions.txt"),
            "country_event = { id = vanilla.1 }\n",
        )
        .expect("fixture source");
        source
    };
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file: root.join("user/config.toml"),
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };
    let options = DiscoveryOptions {
        roots: vec![root.join("library"), root.join("library2")],
        include_platform_locations: false,
    };
    let (_, message) = run_auto_vanilla_setup_with_options(
        &automatic,
        game::eu4::runtime_rules().expect("rules"),
        game::eu4::profile(),
        None,
        None,
        &IndexSetupCancellation::new(),
        &options,
    )
    .expect("multiple candidates must resolve instead of failing");
    let expected = dunce::canonicalize(&newer).expect("canonical");
    assert!(
        message.contains("Vanilla symbols are now enabled")
            && message.contains(expected.to_str().expect("utf-8 path"))
            && message.contains("other candidates"),
        "the newest installation wins and alternatives are reported: {message}"
    );
    let configuration =
        UserConfiguration::load(&automatic.user_paths.config_file).expect("configuration");
    let game = configuration.games.get("eu4").expect("EU4 configuration");
    assert_eq!(game.discovery_outcome, Some(DiscoveryOutcome::Configured));
    assert_eq!(
        game.vanilla_source.as_deref(),
        Some(expected.as_path()),
        "the {older:?} candidate must not be selected"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn selected_game_directory_retries_after_failed_automatic_discovery() {
    let (root, _) = temp_workspace_dir();
    let source = fixture_vanilla_source(&root);
    let config_file = root.join("user/config.toml");
    let mut configuration = UserConfiguration::default();
    let game = configuration.games.entry("eu4".to_owned()).or_default();
    game.auto_discovery_attempted = true;
    game.discovery_outcome = Some(DiscoveryOutcome::NotFound);
    configuration.save(&config_file).expect("configuration");

    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file,
            cache_root: root.join("user/cache"),
        },
        source_override: Some(source.clone()),
    };
    let options = DiscoveryOptions {
        roots: Vec::new(),
        include_platform_locations: false,
    };
    let (_, message) = run_auto_vanilla_setup_with_options(
        &automatic,
        game::eu4::runtime_rules().expect("rules"),
        game::eu4::profile(),
        None,
        None,
        &IndexSetupCancellation::new(),
        &options,
    )
    .expect("selected installation must retry setup");
    assert!(message.contains("Vanilla symbols are now enabled"));
    let configuration = UserConfiguration::load(&automatic.user_paths.config_file)
        .expect("configuration after setup");
    let game = configuration.games.get("eu4").expect("EU4 configuration");
    assert_eq!(game.discovery_outcome, Some(DiscoveryOutcome::Configured));
    assert_eq!(game.vanilla_source, Some(source));
    assert!(automatic.user_paths.vanilla_cache("eu4").is_file());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn initialize_game_directory_guides_a_previous_failed_discovery() {
    let (root, _) = temp_workspace_dir();
    let source = fixture_vanilla_source(&root);
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let config_file = root.join("user/config.toml");
    let cache_path = root.join("user/cache/eu4/vanilla.pdcindex");
    let mut configuration = UserConfiguration::default();
    let game = configuration.games.entry("eu4".to_owned()).or_default();
    game.auto_discovery_attempted = true;
    game.discovery_outcome = Some(DiscoveryOutcome::NotFound);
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
        json!({
            "jsonrpc":"2.0",
            "id":1,
            "method":"initialize",
            "params":{
                "workspaceFolders":[{"uri":file_uri_string(&workspace),"name":"test"}],
                "capabilities":{},
                "initializationOptions":{"gameDirectory":source}
            }
        }),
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
    assert!(
        responses.iter().any(|value| {
            value["method"] == "window/showMessage"
                && value["params"]["type"] == 3
                && value["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("Vanilla symbols are now enabled"))
        }),
        "the selected game directory must trigger a retry after a previous failure"
    );
    assert!(
        cache_path.is_file(),
        "guided setup must persist a Vanilla cache"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn unsuccessful_automatic_discovery_is_recorded_and_not_repeated() {
    let (root, _) = temp_workspace_dir();
    let automatic = AutoVanillaConfiguration {
        descriptor: game::eu4::INSTALL_DESCRIPTOR,
        user_paths: UserPaths {
            config_file: root.join("user/config.toml"),
            cache_root: root.join("user/cache"),
        },
        source_override: None,
    };
    let options = DiscoveryOptions {
        roots: Vec::new(),
        include_platform_locations: false,
    };
    let first = run_auto_vanilla_setup_with_options(
        &automatic,
        game::eu4::runtime_rules().expect("rules"),
        game::eu4::profile(),
        None,
        None,
        &IndexSetupCancellation::new(),
        &options,
    )
    .expect_err("empty search has no candidate");
    assert!(first.contains("was not found"));
    let configuration =
        UserConfiguration::load(&automatic.user_paths.config_file).expect("configuration");
    let game = configuration.games.get("eu4").expect("EU4 configuration");
    assert!(game.auto_discovery_attempted);
    assert_eq!(game.discovery_outcome, Some(DiscoveryOutcome::NotFound));

    let second = run_auto_vanilla_setup_with_options(
        &automatic,
        game::eu4::runtime_rules().expect("rules"),
        game::eu4::profile(),
        None,
        None,
        &IndexSetupCancellation::new(),
        &options,
    )
    .expect_err("failed automatic search is not repeated");
    assert!(second.contains("already attempted"));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn completion_source_layers_reject_non_canonical_spelling() {
    let (root, _) = temp_workspace_dir();
    let canonical_root = dunce::canonicalize(&root).expect("canonical root");
    for stale in ["currentmod", "current_mod", "current-mod", "CurrentMod"] {
        let error = super::resolve_source_roots(
            Some(&canonical_root),
            Some(json!({"completionSourceLayers": [stale]})),
            &engine::WorkspaceScanToken::new(),
        )
        .expect_err("non-canonical layer spelling must be rejected");
        assert_eq!(error.code, INVALID_PARAMS);
        assert!(
            error
                .message
                .contains("must be project, dependencies, or vanilla"),
            "unexpected error for {stale}: {}",
            error.message
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn indexed_dependencies_are_excluded_from_live_scanning() {
    let (root, _) = temp_workspace_dir();
    fs::create_dir_all(root.join("mod/events")).expect("current directory");
    fs::create_dir_all(root.join("deps/live/events")).expect("live dependency");
    fs::create_dir_all(root.join("deps/cached/events")).expect("cached dependency");
    let canonical_root = dunce::canonicalize(&root).expect("canonical root");
    let resolved = super::resolve_source_roots(
        Some(&canonical_root),
        Some(json!({
            "modDirectory": "mod",
            "dependencies": [
                {"id": "live-dep", "path": "deps/live"},
                {"id": "cached-dep", "path": "deps/cached", "index": "cache/cached-dep.pdcindex"}
            ]
        })),
        &engine::WorkspaceScanToken::new(),
    )
    .expect("inline initializationOptions");
    // Only the live dependency and the project participate in real-time scanning.
    assert_eq!(resolved.roots.len(), 2);
    assert!(
        resolved
            .roots
            .iter()
            .any(|root| root.kind == SourceRootKind::Dependency)
    );
    // The indexed dependency keeps its configured identity and moves to the cache list.
    assert_eq!(resolved.dependency_caches.len(), 1);
    let cached = &resolved.dependency_caches[0];
    assert_eq!(cached.root.kind, SourceRootKind::Dependency);
    assert_eq!(cached.root.order, 2);
    assert_eq!(
        cached.root.path.as_path(),
        canonical_root.join("deps/cached")
    );
    assert_eq!(
        cached.index_path,
        canonical_root.join("cache/cached-dep.pdcindex")
    );
    assert_eq!(resolved.roots[0].order, 1, "live dependency order");
    assert_eq!(resolved.roots[1].order, 3, "project order");
}

mod cache;
