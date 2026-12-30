use super::*;
use crate::ParsedSource;
use parser::FileFormat;
use rules::ParserKind;
use rules::{FileCategory, FileMatcher, FileResolutionPolicy};
use std::path::PathBuf;
use text::LogicalPath;
use vfs::{DocumentId, DocumentSource, SourceRoot};
use vfs::{SourceRootId, SourceRootKind, WorkspaceScanIssueKind};

fn strict_common_profile() -> GameProfile {
    let mut profile = GameProfile::empty("test");
    profile.scan_roots = vec!["common".to_owned()];
    profile.scan_root_max_depths.insert("common".to_owned(), 0);
    profile
        .scan_root_files
        .insert("common".to_owned(), vec!["technology.txt".to_owned()]);
    profile
}

fn generic_script_rules() -> RuleSet {
    RuleSet::from_catalog(
        "test".to_owned(),
        vec![FileCategory {
            id: "script".to_owned(),
            parser: ParserKind::Script,
            resolution: FileResolutionPolicy::ReplaceByRelativePath,
            matcher: FileMatcher {
                path_prefix: None,
                path_exact: None,
                extensions: vec!["txt".to_owned()],
                path_suffix: None,
                path_exclude_prefixes: Vec::new(),
                case_sensitive: false,
            },
        }],
        GameProfile::empty("test"),
    )
}

#[test]
fn strict_profile_prevents_generic_script_fallback_under_common() {
    let root = SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&PathBuf::from("C:/fixture")),
    );
    let profile = strict_common_profile();
    let rules = generic_script_rules();
    let unknown = unparsed_document(
        DocumentId::new("file:///fixture/common/unknown.txt"),
        None,
        "unknown = yes".to_owned(),
        DocumentSource::Disk,
        Some(AbsPath::normalize(&root.path.join("common/unknown.txt"))),
    );
    let prepared = prepare_document_snapshot(&rules, &profile, &[root], unknown);
    assert!(prepared.parsed.is_none());
    assert!(prepared.hir.is_none());
}

#[test]
fn strict_profile_keeps_an_exact_common_file_parseable() {
    let root = SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&PathBuf::from("C:/fixture")),
    );
    let profile = strict_common_profile();
    let rules = generic_script_rules();
    let known = unparsed_document(
        DocumentId::new("file:///fixture/common/technology.txt"),
        None,
        "technology_group = { adm_tech = 1 }".to_owned(),
        DocumentSource::Disk,
        Some(AbsPath::normalize(&root.path.join("common/technology.txt"))),
    );
    let prepared = prepare_document_snapshot(&rules, &profile, &[root], known);
    assert!(prepared.parsed.is_some());
    assert!(prepared.hir.is_some());
    assert!(Arc::ptr_eq(
        &prepared.text,
        &prepared.hir().unwrap().syntax().source_handle()
    ));
}

#[test]
fn disk_replay_reuses_immutable_text_with_and_without_a_frontend() {
    let file = fixture_source_file(SourceFileId::new(1), "events/sample.txt");
    let rules = generic_script_rules();
    let profile = GameProfile::empty("test");
    let ir = RulesIr::empty();
    let token = WorkspaceScanToken::new();
    let context = load_context(&rules, &profile, &token);
    let files = BTreeMap::from([(file.id, file.clone())]);
    let state = build_file_state(&file, "key = yes".into(), 42, &rules, &profile);
    let text = state.source_handle();
    let index = crate::WorkspaceIndex::default();
    let facts = IndexSymbolFacts::new(&ir, &index, &[]);
    for previous in [state.cache_only_from_existing(), state] {
        let retained = previous.parsed().is_some();
        let states = BTreeMap::from([(file.id, Arc::new(previous))]);
        let batch = relower_fact_readers(
            &files,
            &states,
            &ir,
            &facts,
            &BTreeSet::from([file.id]),
            &Default::default(),
            &context,
        )
        .unwrap();
        let next = &batch[&file.id];
        assert!(Arc::ptr_eq(&text, &next.source_handle()));
        assert_eq!(next.revision(), 42);
        assert_eq!(next.parsed().is_some(), retained);
        if let Some(hir) = next.hir() {
            assert!(Arc::ptr_eq(&text, &hir.syntax().source_handle()));
        }
    }
}

fn fixture_source_file(id: SourceFileId, logical: &str) -> SourceFile {
    SourceFile {
        id,
        root_id: SourceRootId::new(3),
        physical_path: AbsPath::normalize(&PathBuf::from("C:/fixture").join(logical)),
        logical_path: LogicalPath::parse(logical).expect("logical path"),
        category_id: Some("script".to_owned()),
        resolution: FileResolutionPolicy::ReplaceByRelativePath,
    }
}

static NO_FILES: std::sync::LazyLock<BTreeMap<SourceFileId, SourceFile>> =
    std::sync::LazyLock::new(BTreeMap::new);
static NO_STATES: std::sync::LazyLock<BTreeMap<SourceFileId, Arc<FileState>>> =
    std::sync::LazyLock::new(BTreeMap::new);

fn load_context<'a>(
    rules: &'a RuleSet,
    profile: &'a GameProfile,
    cancellation: &'a WorkspaceScanToken,
) -> SourceLoadContext<'a> {
    SourceLoadContext {
        limits: WorkspaceScanLimits::default(),
        previous_files: &NO_FILES,
        previous_states: &NO_STATES,
        rules,
        profile,
        ir: None,
        parse_cache: None,
        cancellation,
        progress: None,
    }
}

#[test]
fn superseded_overlay_skips_lowering_after_the_parse() {
    let rules = generic_script_rules();
    let profile = GameProfile::empty("test");
    let ir = RulesIr::empty();
    for (file, text) in [
        ("events/example.txt", "country_event = { id = demo.1 }"),
        ("localisation/l_english.yml", "l_english:\nkey:0 \"text\"\n"),
    ] {
        let id = DocumentId::new(format!("file:///workspace/{file}"));
        // A change outside quoted tokens requires a fresh parse even with a base.
        let earlier = staged_overlay_document(id.clone(), 1, format!("{text}  "), None);
        let document = staged_overlay_document(id, 2, text.to_owned(), None);
        let initial = prepare_document_snapshot_with_ir(&rules, &profile, &ir, &[], earlier);
        let base = initial.hir().expect("initial document");
        for previous in [None, Some(base)] {
            crate::reset_pipeline_counts();
            let result = prepare_document_snapshot_cancellable(
                &rules,
                &profile,
                &ir,
                &[],
                document.clone(),
                previous,
                || true,
            );
            assert!(result.is_none());
            assert_eq!(crate::pipeline_counts(), (1, 0));
            let prepared = prepare_document_snapshot_cancellable(
                &rules,
                &profile,
                &ir,
                &[],
                document.clone(),
                previous,
                || false,
            )
            .unwrap();
            assert_eq!(crate::pipeline_counts(), (2, 1));
            assert!(Arc::ptr_eq(
                &document.text,
                &prepared.hir().unwrap().syntax().source_handle()
            ));
            assert_eq!(
                prepared.hir().unwrap().syntax().format(),
                base.syntax().format()
            );
            assert_eq!(prepared.hir().unwrap().definitions(), base.definitions());
        }
    }
}

#[test]
fn document_classification_falls_back_to_uri_names_and_rejects_unknown_extensions() {
    let rules = generic_script_rules();
    let profile = GameProfile::empty("test");

    // Without a path, the URI-derived name still selects the script parser.
    let document = unparsed_document(
        DocumentId::new("file:///workspace/events/alpha.txt"),
        None,
        "key = yes\n".to_owned(),
        DocumentSource::Disk,
        None,
    );
    let prepared = prepare_document_snapshot(&rules, &profile, &[], document);
    assert!(prepared.parsed.is_some());
    assert!(prepared.hir.is_some());

    // A yml name selects the localisation frontend.
    let document = unparsed_document(
        DocumentId::new("file:///workspace/localisation/l_english.yml"),
        None,
        "l_english:\nkey:0 \"text\"\n".to_owned(),
        DocumentSource::Disk,
        None,
    );
    let prepared = prepare_document_snapshot(&rules, &profile, &[], document);
    let Some(ParsedSource::Text(parsed)) = &prepared.parsed else {
        panic!("yml document must parse");
    };
    assert_eq!(parsed.format(), FileFormat::Localisation);

    // Unknown extensions never reach a frontend.
    let document = unparsed_document(
        DocumentId::new("file:///workspace/assets/icon.png"),
        None,
        "binary".to_owned(),
        DocumentSource::Disk,
        None,
    );
    let prepared = prepare_document_snapshot(&rules, &profile, &[], document);
    assert!(prepared.parsed.is_none());
    assert!(prepared.hir.is_none());
}

#[test]
fn malformed_scripts_still_shard_partial_definitions_and_count_syntax_errors() {
    let file_spec=serde_json::from_value(serde_json::json!({"types":{"event":{}},"files":{"script":{"path":"events","ext":"txt","root":"root"}},"schemas":{"root":{"fields":{"country_event":{"body":"event_body","card":"0..*","def":{"type":"event","name":"field:id"}}}},"event_body":{"fields":{"id":{"value":"scalar","card":"1"}}}}})).unwrap();
    let profile = GameProfile::empty("test");
    let ir = rules::lower::lower(
        &[("fixture.json".to_owned(), file_spec)],
        rules::ir::GameConfig {
            profile: profile.clone(),
        },
    )
    .unwrap();
    let rules = RuleSet::from_ir_catalog(&ir);
    let file = fixture_source_file(SourceFileId::new(11), "events/broken.txt");
    let state = build_file_state_with_ir(
        &file,
        "country_event = { id = broken.1 }\ntrailing = {\n".to_owned(),
        4,
        &rules,
        &profile,
        &ir,
        None,
    );
    assert!(state.parsed().is_some());
    // The intact event definition survives next to the unterminated block.
    assert_eq!(state.shard().syntax_error_count, 1);
    let definitions = state
        .shard()
        .definitions
        .iter()
        .map(|definition| (&*definition.kind, &*definition.name))
        .collect::<Vec<_>>();
    assert_eq!(definitions, [("event", "broken.1")]);
}

#[test]
fn unclassified_paths_keep_an_empty_shard_and_the_raw_source() {
    let rules = generic_script_rules();
    let file = fixture_source_file(SourceFileId::new(12), "interface/unknown.gui");
    let state = build_file_state(
        &file,
        "unknown = yes\n".to_owned(),
        2,
        &rules,
        &GameProfile::empty("test"),
    );
    assert!(state.parsed().is_none());
    assert!(state.hir().is_none());
    assert_eq!(state.source(), "unknown = yes\n");
    assert!(state.shard().definitions.is_empty());
    assert!(state.shard().references.is_empty());
    assert_eq!(state.shard().syntax_error_count, 0);
}

#[test]
fn load_source_files_reports_vanished_files_without_failing_the_scan() {
    let rules = generic_script_rules();
    let profile = GameProfile::empty("test");
    let token = WorkspaceScanToken::new();
    let context = load_context(&rules, &profile, &token);
    let job = SourceReadJob {
        file: fixture_source_file(SourceFileId::new(13), "events/vanished.txt"),
        physical_path: AbsPath::normalize(&PathBuf::from(
            "C:/fixture/does-not-exist/events/vanished.txt",
        )),
        retain_frontend: false,
    };

    let mut files = BTreeMap::new();
    let mut states = BTreeMap::new();
    let mut report = WorkspaceScanReport::default();
    load_source_files(vec![job], &mut files, &mut states, &mut report, &context)
        .expect("a vanished file is a reported issue, not a scan failure");
    assert!(files.is_empty());
    assert!(states.is_empty());
    assert_eq!(report.issues.len(), 1);
    assert_eq!(
        report.issues[0].kind,
        WorkspaceScanIssueKind::FileUnreadable
    );
}

#[test]
fn a_failed_rescan_proof_restores_clean_symbol_reader_bases_from_verified_text() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("index-rescan-bases-{nonce}"));
    std::fs::create_dir_all(root.join("events")).unwrap();
    let mut file = fixture_source_file(SourceFileId::new(1), "events/reader.txt");
    file.physical_path = AbsPath::normalize(&root.join("events/reader.txt"));
    std::fs::write(&file.physical_path, "key = yes").unwrap();
    let rules = generic_script_rules();
    let profile = GameProfile::empty("test");
    let ir = RulesIr::empty();
    let token = WorkspaceScanToken::new();
    let mut state = build_file_state(&file, "key = yes".into(), 42, &rules, &profile).cache_only();
    state.symbol_facts_dependency = true;
    // This stale contribution must disappear even when the only changed
    // input is external, such as a descriptor or an overlay.
    Arc::make_mut(&mut state.shard).syntax_error_count = 50;
    let previous_files = BTreeMap::from([(file.id, file.clone())]);
    let previous_states = BTreeMap::from([(file.id, Arc::new(state))]);
    let context = SourceLoadContext {
        previous_files: &previous_files,
        previous_states: &previous_states,
        ir: Some(&ir),
        ..load_context(&rules, &profile, &token)
    };
    for confirmed in [true, false] {
        let mut states = BTreeMap::new();
        let same = load_source_files_if_changed(
            vec![SourceReadJob {
                file: file.clone(),
                physical_path: file.physical_path.clone(),
                retain_frontend: false,
            }],
            &mut BTreeMap::new(),
            &mut states,
            &mut WorkspaceScanReport::default(),
            &context,
            Some(&|| confirmed),
        )
        .unwrap();
        assert_eq!(same, confirmed);
        let next = &states[&file.id];
        let old = &previous_states[&file.id];
        assert_eq!(Arc::ptr_eq(old, next), confirmed);
        assert!(Arc::ptr_eq(&next.source, &old.source));
        assert_eq!(
            next.shard().syntax_error_count,
            if confirmed { 50 } else { 0 }
        );
        assert_eq!(next.revision(), if confirmed { 42 } else { 43 });
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn load_source_files_rejects_colliding_file_identities_and_cancellation() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("index-pipeline-collision-{nonce}"));
    std::fs::create_dir_all(root.join("events")).expect("events directory");
    std::fs::write(root.join("events/first.txt"), "key = 1\n").expect("first source");
    std::fs::write(root.join("events/second.txt"), "key = 2\n").expect("second source");

    let rules = generic_script_rules();
    let profile = GameProfile::empty("test");
    let token = WorkspaceScanToken::new();
    let context = load_context(&rules, &profile, &token);
    let shared_id = SourceFileId::new(14);
    let jobs = vec![
        SourceReadJob {
            file: fixture_source_file(shared_id, "events/first.txt"),
            physical_path: AbsPath::normalize(&root.join("events/first.txt")),
            retain_frontend: false,
        },
        SourceReadJob {
            file: SourceFile {
                id: shared_id,
                root_id: SourceRootId::new(3),
                physical_path: AbsPath::normalize(&root.join("events/second.txt")),
                logical_path: LogicalPath::parse("events/second.txt").expect("logical path"),
                category_id: Some("script".to_owned()),
                resolution: FileResolutionPolicy::ReplaceByRelativePath,
            },
            physical_path: AbsPath::normalize(&root.join("events/second.txt")),
            retain_frontend: false,
        },
    ];

    let mut files = BTreeMap::new();
    let mut states = BTreeMap::new();
    let error = load_source_files(
        jobs,
        &mut files,
        &mut states,
        &mut WorkspaceScanReport::default(),
        &context,
    )
    .expect_err("two physical files sharing one identity must fail");
    assert!(matches!(
        &error,
        WorkspaceError::FileIdCollision { first, second }
            if first.ends_with("events/first.txt") && second.ends_with("events/second.txt")
    ));

    let cancelled = WorkspaceScanToken::new();
    cancelled.cancel();
    let context = load_context(&rules, &profile, &cancelled);
    let error = load_source_files(
        vec![SourceReadJob {
            file: fixture_source_file(SourceFileId::new(15), "events/first.txt"),
            physical_path: AbsPath::normalize(&root.join("events/first.txt")),
            retain_frontend: false,
        }],
        &mut files,
        &mut states,
        &mut WorkspaceScanReport::default(),
        &context,
    )
    .expect_err("a cancelled token stops source loading");
    assert_eq!(error.to_string(), "workspace scan was cancelled");
    std::fs::remove_dir_all(root).expect("cleanup");
}
