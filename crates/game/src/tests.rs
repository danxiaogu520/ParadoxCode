use std::fs;

use super::{
    CandidateSource, DiscoveredInstallation, DiscoveryOptions, DiscoveryOutcome, DiscoveryToken,
    GameInstallDescriptor, PlatformExecutablePaths, UserConfiguration, UserPaths,
    discover_installations, select_installation, validate_installation,
    validate_installation_for_source,
};

const TEST_GAME: GameInstallDescriptor = GameInstallDescriptor {
    game_id: "test",
    display_name: "Test Game",
    executable_paths: PlatformExecutablePaths {
        windows: &["test-game.exe"],
        linux: &["test-game"],
        macos: &["Test.app/Contents/MacOS/test-game"],
    },
    validation_directories: &["common", "events", "missions", "decisions", "localisation"],
    installation_directory_names: &["Test Game"],
    steam_app_id: Some(42),
};

fn fixture() -> tempfile::TempDir {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let root = temporary.path().join("library/Test Game");
    for directory in TEST_GAME.validation_directories {
        fs::create_dir_all(root.join(directory)).expect("validation directory");
    }
    let executable = super::join_portable(
        &root,
        TEST_GAME
            .executable_paths
            .current()
            .first()
            .expect("supported test platform"),
    );
    fs::create_dir_all(executable.parent().expect("executable parent"))
        .expect("executable parent directory");
    fs::write(executable, b"fixture").expect("executable marker");
    temporary
}

#[test]
fn validation_requires_the_executable_and_every_directory() {
    let temporary = fixture();
    let root = temporary.path().join("library/Test Game");
    assert!(validate_installation(&root, &TEST_GAME));
    fs::remove_dir_all(root.join("missions")).expect("remove required directory");
    assert!(!validate_installation(&root, &TEST_GAME));
}

#[test]
fn explicit_source_validation_accepts_a_foreign_platform_marker() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let root = temporary.path().join("foreign-platform");
    for directory in TEST_GAME.validation_directories {
        fs::create_dir_all(root.join(directory)).expect("validation directory");
    }
    let current = TEST_GAME.executable_paths.current();
    let foreign = TEST_GAME
        .executable_paths
        .windows
        .iter()
        .chain(TEST_GAME.executable_paths.linux)
        .chain(TEST_GAME.executable_paths.macos)
        .find(|path| !current.iter().any(|current| *path == current))
        .expect("descriptor has a foreign platform marker");
    let marker = root.join(foreign);
    if let Some(parent) = marker
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).expect("marker parent directory");
    }
    fs::write(marker, b"fixture").expect("foreign executable marker");

    assert!(!validate_installation(&root, &TEST_GAME));
    assert!(validate_installation_for_source(&root, &TEST_GAME));
}

#[test]
fn discovery_finds_only_valid_roots() {
    let temporary = fixture();
    let installation = dunce::canonicalize(temporary.path().join("library/Test Game"))
        .expect("canonical installation");
    let report = discover_installations(
        &TEST_GAME,
        &DiscoveryOptions {
            roots: vec![temporary.path().join("library")],
            include_platform_locations: false,
        },
        &DiscoveryToken::new(),
    );
    let found = report
        .installations
        .iter()
        .map(|installation| installation.path.clone())
        .collect::<Vec<_>>();
    // Discovered paths are stored without Windows verbatim prefixes so they stay
    // portable across configuration files, messages, and cross-platform mounts.
    assert_eq!(found, vec![installation]);
    assert_eq!(report.installations[0].source, CandidateSource::Explicit);
    assert!(report.installations[0].marker_modified.is_some());
}

#[test]
fn user_configuration_round_trips_attempt_and_paths() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let paths = UserPaths {
        config_file: temporary.path().join("config/config.toml"),
        cache_root: temporary.path().join("cache"),
    };
    let mut configuration = UserConfiguration::default();
    let game = configuration.games.entry("test".to_owned()).or_default();
    game.auto_discovery_attempted = true;
    game.discovery_outcome = Some(DiscoveryOutcome::Configured);
    game.vanilla_source = Some(temporary.path().join("source"));
    game.vanilla_cache = Some(paths.vanilla_cache("test"));
    game.resolved_via = Some("steam-appmanifest".to_owned());
    game.game_build = Some("1708067".to_owned());
    configuration
        .save(&paths.config_file)
        .expect("save configuration");
    assert_eq!(
        UserConfiguration::load(&paths.config_file).expect("load configuration"),
        configuration
    );
}

#[test]
fn steam_discovery_accepts_legacy_numeric_library_entries() {
    let temporary = fixture();
    let steam = temporary.path().join("steam");
    let library = temporary.path().join("legacy-library");
    let installation = library.join("steamapps/common/Test Game");
    for directory in TEST_GAME.validation_directories {
        fs::create_dir_all(installation.join(directory)).expect("validation directory");
    }
    let executable = super::join_portable(
        &installation,
        TEST_GAME
            .executable_paths
            .current()
            .first()
            .expect("supported test platform"),
    );
    fs::create_dir_all(executable.parent().expect("executable parent"))
        .expect("executable parent directory");
    fs::write(executable, b"fixture").expect("executable marker");
    fs::create_dir_all(steam.join("steamapps")).expect("Steam metadata directory");
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(
            "\"LibraryFolders\"\n{{\n  \"1\" \"{}\"\n}}\n",
            library.display()
        ),
    )
    .expect("legacy library metadata");
    let candidates = super::steam_library_candidates(&steam, &TEST_GAME);
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.path == installation)
    );
}

#[test]
fn steam_libraries_are_parsed_from_current_vdf_path_fields() {
    let text = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"E:\\\\Games\\\\Steam\"\n\t}\n}\n";
    let libraries = super::parse_steam_libraries(text);
    assert_eq!(
        libraries,
        vec![
            std::path::PathBuf::from(r"D:\SteamLibrary"),
            std::path::PathBuf::from(r"E:\Games\Steam"),
        ]
    );
}

fn write_steam_installation(root: &std::path::Path) {
    let installation = root.join("steamapps/common/Test Game");
    for directory in TEST_GAME.validation_directories {
        fs::create_dir_all(installation.join(directory)).expect("validation directory");
    }
    let executable = super::join_portable(
        &installation,
        TEST_GAME
            .executable_paths
            .current()
            .first()
            .expect("supported test platform"),
    );
    fs::create_dir_all(executable.parent().expect("executable parent"))
        .expect("executable parent directory");
    fs::write(executable, b"fixture").expect("executable marker");
}

#[test]
fn an_installed_app_manifest_resolves_the_exact_steam_directory() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let steam = temporary.path().join("steam");
    write_steam_installation(&steam);
    fs::create_dir_all(steam.join("steamapps")).expect("Steam metadata directory");
    fs::write(
            steam.join("steamapps/appmanifest_42.acf"),
            "\"AppState\"\n{\n\t\"installdir\"\t\"Test Game\"\n\t\"StateFlags\"\t\"4\"\n\t\"buildid\"\t\"1708067\"\n}\n",
        )
        .expect("app manifest");

    let candidates = super::steam_library_candidates(&steam, &TEST_GAME);
    let [candidate] = candidates.as_slice() else {
        panic!("the manifest must resolve exactly one candidate: {candidates:?}");
    };
    assert_eq!(candidate.path, steam.join("steamapps/common/Test Game"));
    assert_eq!(candidate.source, CandidateSource::SteamManifest);
    assert_eq!(candidate.game_build.as_deref(), Some("1708067"));
}

#[test]
fn a_not_fully_installed_app_manifest_skips_the_library() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let steam = temporary.path().join("steam");
    write_steam_installation(&steam);
    fs::create_dir_all(steam.join("steamapps")).expect("Steam metadata directory");
    // StateFlags 2 (update required, not fully installed) must suppress the
    // directory-name guesses that would otherwise apply without a manifest.
    fs::write(
        steam.join("steamapps/appmanifest_42.acf"),
        "\"AppState\"\n{\n\t\"installdir\"\t\"Test Game\"\n\t\"StateFlags\"\t\"2\"\n}\n",
    )
    .expect("app manifest");

    let candidates = super::steam_library_candidates(&steam, &TEST_GAME);
    assert!(candidates.is_empty(), "{candidates:?}");
}

#[test]
fn registry_value_output_is_parsed_with_spaces_preserved() {
    let output = "\nHKEY_CURRENT_USER\\Software\\Valve\\Steam\n    SteamPath    REG_SZ    C:\\Program Files (x86)\\Steam\n\n";
    let value = super::parse_registry_value(output, "SteamPath").expect("SteamPath value");
    assert_eq!(value, r"C:\Program Files (x86)\Steam");
    assert!(super::parse_registry_value(output, "Absent").is_none());
}

#[test]
fn gog_registry_entries_are_matched_by_executable_name() {
    let output = "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\GOG.com\\Games\\1207658924\n\
            gameID    REG_SZ    1207658924\n\
            name    REG_SZ    Some Other Game\n\
            path    REG_SZ    D:\\GOG Games\\Some Other Game\n\
            exe    REG_SZ    D:\\GOG Games\\Some Other Game\\other.exe\n\
            HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\GOG.com\\Games\\1444474061\n\
            gameID    REG_SZ    1444474061\n\
            name    REG_SZ    Test Game\n\
            path    REG_SZ    D:\\GOG Games\\Test Game\n\
            exe    REG_SZ    D:\\GOG Games\\Test Game\\TEST-GAME.EXE\n";
    let candidates = super::gog_installs_from_registry(output, &TEST_GAME);
    let [candidate] = candidates.as_slice() else {
        panic!("exactly the matching entry resolves: {candidates:?}");
    };
    assert_eq!(
        candidate.path,
        std::path::PathBuf::from(r"D:\GOG Games\Test Game")
    );
    assert_eq!(candidate.source, CandidateSource::Gog);
}

#[test]
fn epic_manifests_are_matched_by_launch_executable() {
    let matched = r#"{"DisplayName":"Test Game","LaunchExecutable":"TestFolder/test-game.exe","InstallLocation":"C:/Epic Games/TestFolder"}"#;
    assert_eq!(
        super::epic_install_location(matched, &TEST_GAME),
        Some(std::path::PathBuf::from("C:/Epic Games/TestFolder"))
    );
    let display_only =
        r#"{"DisplayName":"Test Game","InstallLocation":"C:/Epic Games/TestFolder"}"#;
    assert_eq!(
        super::epic_install_location(display_only, &TEST_GAME),
        Some(std::path::PathBuf::from("C:/Epic Games/TestFolder"))
    );
    let other = r#"{"DisplayName":"Other Game","LaunchExecutable":"other.exe","InstallLocation":"C:/Epic Games/Other"}"#;
    assert_eq!(super::epic_install_location(other, &TEST_GAME), None);
}

#[test]
fn selection_prefers_explicit_then_metadata_then_freshness() {
    let explicit = DiscoveredInstallation {
        path: std::path::PathBuf::from("/explicit"),
        source: CandidateSource::Explicit,
        game_build: None,
        marker_modified: Some(std::time::SystemTime::UNIX_EPOCH),
    };
    let fresh_manifest = DiscoveredInstallation {
        path: std::path::PathBuf::from("/fresh"),
        source: CandidateSource::SteamManifest,
        game_build: None,
        marker_modified: Some(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100),
        ),
    };
    let stale_manifest = DiscoveredInstallation {
        path: std::path::PathBuf::from("/stale"),
        source: CandidateSource::SteamManifest,
        game_build: None,
        marker_modified: Some(std::time::SystemTime::UNIX_EPOCH),
    };
    let guess = DiscoveredInstallation {
        path: std::path::PathBuf::from("/guess"),
        source: CandidateSource::Guessed,
        game_build: None,
        marker_modified: Some(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(9_999),
        ),
    };
    let all = [
        guess.clone(),
        stale_manifest.clone(),
        fresh_manifest.clone(),
        explicit.clone(),
    ];
    let selection = select_installation(&all).expect("a selection exists");
    assert_eq!(selection.selected.path, explicit.path);
    assert_eq!(selection.alternatives.len(), 3);

    let metadata_only_set = [guess, stale_manifest, fresh_manifest.clone()];
    let metadata_only = select_installation(&metadata_only_set).expect("a selection exists");
    assert_eq!(metadata_only.selected.path, fresh_manifest.path);
    assert_eq!(metadata_only.alternatives.len(), 2);

    assert!(select_installation(&[]).is_none());
}
