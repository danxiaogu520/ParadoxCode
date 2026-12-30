use text::AbsPath;

use super::*;

#[test]
fn persistent_parse_cache_skips_reparsing_matching_disk_source() {
    let root = temp_root("parse-cache");
    let events = root.join("events");
    let cache = root.join("cache");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(
        events.join("cached.txt"),
        "country_event = { id = cached.1 }\n",
    )
    .expect("cached fixture");

    let configure = |host: &mut AnalysisHost| {
        host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
            SourceRoot::new(
                SourceRootId::new(1),
                SourceRootKind::Project,
                AbsPath::normalize(&root),
            ),
        ]));
    };
    let mut first = eu4_host().with_parse_cache_dir(cache.clone());
    configure(&mut first);
    ::index::reset_pipeline_counts();
    first.refresh_source_roots().expect("initial scan");
    assert_eq!(::index::pipeline_counts(), (1, 1));

    let mut second = eu4_host().with_parse_cache_dir(cache);
    configure(&mut second);
    ::index::reset_pipeline_counts();
    second.refresh_source_roots().expect("cached scan");
    assert_eq!(
        ::index::pipeline_counts(),
        (0, 1),
        "a matching persistent CST should skip parsing but still lower against active rules"
    );
    assert!(
        second
            .snapshot()
            .index()
            .active_definition("event", "cached.1")
            .is_some()
    );

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn full_rescan_reuses_only_unchanged_complete_disk_and_overlay_inputs() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = temp_root("rescan-proof");
    let events = root.join("events");
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&events).unwrap();
    fs::create_dir_all(&effects).unwrap();
    let declarations = effects.join("shared.txt");
    fs::write(&declarations, "shared = { set_country_flag = alpha }\n").unwrap();
    for i in 0..40 {
        fs::write(
            events.join(format!("{i}.txt")),
            format!("country_event = {{ id = check.{i} immediate = {{ shared = yes }} }}\n"),
        )
        .unwrap();
    }
    let scan = || {
        let mut host = eu4_host();
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        )]));
        host.refresh_source_roots().unwrap();
        host
    };
    let mut host = scan();
    let first = host.snapshot();
    let token = WorkspaceScanToken::new();
    let completed = AtomicUsize::new(0);
    let report = host
        .refresh_source_roots_cancellable_with_progress(
            &token,
            Some(&|_, total| {
                assert_eq!(total, 41);
                completed.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
    assert_eq!(completed.load(Ordering::Relaxed), 41);
    assert_eq!(report.indexed_files, 41);
    let reused = host.snapshot();
    assert!(reused.revision() > first.revision());
    assert!(std::ptr::eq(reused.index(), first.index()));
    assert!(Arc::ptr_eq(
        &reused.source_files_handle(),
        &first.source_files_handle()
    ));
    // Progress-triggered cancellation must leave even a verified candidate unpublished.
    let cancelled =
        host.refresh_source_roots_cancellable_with_progress(&token, Some(&|_, _| token.cancel()));
    assert!(matches!(cancelled, Err(WorkspaceError::Cancelled)));
    assert_eq!(host.snapshot().revision(), reused.revision());
    // Preserve the byte length while changing the effects exported to every caller.
    fs::write(&declarations, "shared = { set_country_flag = bravo }\n").unwrap();
    host.refresh_source_roots().unwrap();
    assert_eq!(host.snapshot().index(), scan().snapshot().index());
    assert_ne!(host.snapshot().index(), reused.index());
    assert!(Arc::ptr_eq(
        &host.snapshot().source_files_handle(),
        &reused.source_files_handle()
    ));
    fs::remove_file(events.join("3.txt")).unwrap();
    fs::write(
        events.join("other.txt"),
        "country_event = { id = check.3 }\n",
    )
    .unwrap();
    host.refresh_source_roots().unwrap();
    assert_eq!(host.snapshot().index(), scan().snapshot().index());

    assert!(!Arc::ptr_eq(
        &host.snapshot().source_files_handle(),
        &reused.source_files_handle()
    ));
    let document = DocumentId::new("file:///common/scripted_effects/shared.txt");
    host.open_document(
        document.clone(),
        1,
        "other = {}\n".to_owned(),
        Some(AbsPath::normalize(&declarations)),
    )
    .unwrap();
    let overlay = host.snapshot();
    host.refresh_source_roots().unwrap();
    assert!(!std::ptr::eq(host.snapshot().index(), overlay.index()));
    let before_close = host.snapshot();
    host.close_document(&document).unwrap();
    host.refresh_source_roots().unwrap();
    assert!(!std::ptr::eq(host.snapshot().index(), before_close.index()));
    assert_eq!(host.snapshot().index(), scan().snapshot().index());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn watched_seed_changes_reset_all_readers_and_reuse_their_text() {
    let root = temp_root("watched-readers");
    let events = root.join("events");
    fs::create_dir_all(&events).unwrap();
    let seed = events.join("seed.txt");
    fs::write(&seed, "seed = available").unwrap();
    for i in 0..40 {
        // Cover both the single-large-tree and parallel reader paths.
        let padding = if i == 0 {
            "x".repeat(270_000)
        } else {
            String::new()
        };
        fs::write(
            events.join(format!("{i}.txt")),
            format!("# {padding}\navailable = {{ write = child_{i} }}"),
        )
        .unwrap();
    }
    let spec = serde_json::from_value(serde_json::json!({
        "types": {"node": {}},
        "files": {"fanout": {"path":"events", "ext":"txt", "root":"root"}},
        "schemas": {
            "root": {"fields": {"seed":{"value":"def<node>", "card":"0..*"}},
                "patterns": [{"key":"ref<node>", "body":"next", "card":"0..*"}]},
            "next": {"fields": {"write":{"value":"def<node>", "card":"1"}}}
        }
    }))
    .unwrap();
    let ir = rules::lower::lower(
        &[("graph.json".to_owned(), spec)],
        rules::ir::GameConfig {
            profile: game::eu4::profile(),
        },
    )
    .unwrap();
    let mut host = AnalysisHost::with_ir(
        RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.into(),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let before = host.snapshot();
    let reader = before
        .source_file_id_for_path(&events.join("0.txt"))
        .unwrap();
    let original = before.file_state(reader).unwrap().source_handle();
    for (name, visible) in [("different", false), ("available", true)] {
        fs::write(&seed, format!("seed = {name}")).unwrap();
        host.apply_disk_file_changes(&[DiskFileChange::new(
            AbsPath::normalize(&seed),
            DiskFileChangeKind::Changed,
        )])
        .unwrap();
        let updated = host.snapshot();
        assert!(Arc::ptr_eq(
            &original,
            &updated.file_state(reader).unwrap().source_handle()
        ));
        for i in 0..40 {
            assert_eq!(
                updated
                    .index()
                    .active_definition("node", &format!("child_{i}"))
                    .is_some(),
                visible
            );
        }
    }
    assert_eq!(before.index(), host.snapshot().index());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn physical_path_lookup_follows_scan_and_targeted_disk_changes() {
    let root = temp_root("path-index");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("kept.txt"), "country_event = { id = kept.1 }\n").expect("kept file");
    fs::write(events.join("gone.txt"), "country_event = { id = gone.1 }\n").expect("gone file");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("scan");
    let snapshot = host.snapshot();
    assert!(
        snapshot
            .source_file_id_for_path(&events.join("kept.txt"))
            .is_some(),
        "scanned file is resolvable by physical path"
    );
    let gone_id = snapshot
        .source_file_id_for_path(&events.join("gone.txt"))
        .expect("scanned file is indexed");

    fs::remove_file(events.join("gone.txt")).expect("remove file");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&events.join("gone.txt")),
        DiskFileChangeKind::Deleted,
    )])
    .expect("apply deletion");
    let snapshot = host.snapshot();
    assert_eq!(
        snapshot.source_file_id_for_path(&events.join("gone.txt")),
        None,
        "deleted file leaves the path index"
    );
    assert!(
        snapshot.source_files().get(&gone_id).is_none(),
        "deleted file leaves the file table"
    );

    fs::write(events.join("new.txt"), "country_event = { id = new.1 }\n").expect("new file");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&events.join("new.txt")),
        DiskFileChangeKind::Created,
    )])
    .expect("apply creation");
    let snapshot = host.snapshot();
    assert!(
        snapshot
            .source_file_id_for_path(&events.join("new.txt"))
            .is_some(),
        "created file enters the path index"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn watched_content_shares_file_tables_and_mixed_changes_match_a_full_scan() {
    let root = temp_root("watched-transaction");
    let dep = root.join("dep");
    let project = root.join("project");
    for dir in [&dep, &project] {
        fs::create_dir_all(dir.join("events")).unwrap();
    }
    let base = dep.join("events/base.txt");
    let old = project.join("events/old.txt");
    let new = project.join("events/new.txt");
    let body = |name: &str| format!("country_event = {{ id = {name} }}\n");
    fs::write(&base, body("base.1")).unwrap();
    fs::write(&old, body("project.1")).unwrap();
    let roots = vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Dependency,
            AbsPath::normalize(&dep),
        ),
        SourceRoot::new(
            SourceRootId::new(2),
            SourceRootKind::Project,
            AbsPath::normalize(&project),
        ),
    ];
    let scan = || {
        let mut host = eu4_host();
        host.apply_change(WorkspaceChange::SetSourceRoots(roots.clone()));
        host.refresh_source_roots().unwrap();
        host
    };
    let mut host = scan();
    let before = host.snapshot();
    let edit = DiskFileChange::new(AbsPath::normalize(&old), DiskFileChangeKind::Changed);
    host.apply_disk_file_changes(std::slice::from_ref(&edit))
        .unwrap();
    let unchanged = host.snapshot();
    assert_eq!(unchanged.revision(), before.revision());
    assert!(Arc::ptr_eq(&unchanged.index, &before.index));
    fs::write(&old, body("base.1")).unwrap();
    host.apply_disk_file_changes(&[edit]).unwrap();
    let updated = host.snapshot();
    assert!(Arc::ptr_eq(&before.source_files, &updated.source_files));
    assert!(Arc::ptr_eq(
        &before.source_file_paths,
        &updated.source_file_paths
    ));
    assert!(
        before
            .index()
            .active_definition("event", "project.1")
            .is_some()
    );
    assert_eq!(updated.index(), scan().snapshot().index());

    fs::remove_file(&old).unwrap();
    fs::write(&base, format!("# moved\n{}", body("shared.1"))).unwrap();
    fs::write(&new, body("shared.1")).unwrap();
    host.apply_disk_file_changes(&[
        DiskFileChange::new(AbsPath::normalize(&old), DiskFileChangeKind::Deleted),
        DiskFileChange::new(AbsPath::normalize(&base), DiskFileChangeKind::Changed),
        DiskFileChange::new(AbsPath::normalize(&new), DiskFileChangeKind::Created),
    ])
    .unwrap();
    let final_snapshot = host.snapshot();
    let full = scan().snapshot();
    assert_eq!(final_snapshot.source_files(), full.source_files());
    assert_eq!(final_snapshot.index(), full.index());
    let base_id = final_snapshot.source_file_id_for_path(&base).unwrap();
    let positions = final_snapshot.index().position_ranges();
    assert!(!positions.is_empty());
    assert!(
        positions
            .iter()
            .all(|((file, _), position)| file == base_id && position.start.line == 1)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn recoverable_file_failures_do_not_abort_the_workspace_scan() {
    let root = temp_root("isolation");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("good.txt"), "country_event = { id = safe.1 }\n").expect("valid event");
    fs::write(events.join("invalid.txt"), [0xff, 0xfe, b'=']).expect("truncated UTF-16 event");
    fs::write(
        events.join("undefined-windows1252.txt"),
        b"country_event = { id = invalid.1 }\n# \x81\n",
    )
    .expect("invalid Windows-1252 event");
    fs::write(events.join("large.txt"), vec![b'x'; 65]).expect("oversized event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host
        .refresh_source_roots_with_limits(WorkspaceScanLimits {
            max_file_size: 64,
            ..WorkspaceScanLimits::default()
        })
        .expect("recoverable file failures should not abort scanning");

    assert_eq!(report.discovered_files, 4);
    assert_eq!(report.indexed_files, 2);
    assert_eq!(report.skipped_entries, 2);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind == WorkspaceScanIssueKind::InvalidUtf8)
    );
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind == WorkspaceScanIssueKind::EncodingRecovered)
    );
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind == WorkspaceScanIssueKind::FileTooLarge)
    );
    assert_eq!(host.snapshot().scan_report(), &report);
    assert_eq!(host.snapshot().source_files().len(), 2);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn eu4_script_encoding_is_detected_on_initial_scan_and_disk_change() {
    let root = temp_root("source-encoding");
    let events = root.join("events");
    let event = events.join("legacy.txt");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(
        &event,
        b"country_event = { id = legacy.1 }\n# caf\xe9 \x80\n",
    )
    .expect("legacy event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("legacy scan");

    assert_eq!(report.indexed_files, 1);
    assert_eq!(report.legacy_encoded_files, 1);
    assert_eq!(report.skipped_entries, 0);
    let file_id = host
        .snapshot()
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/legacy.txt")
        .expect("legacy source file")
        .id;
    assert_eq!(
        host.snapshot().source_text(file_id),
        Some("country_event = { id = legacy.1 }\n# café €\n")
    );
    assert_eq!(
        host.snapshot()
            .index()
            .definitions("event", "legacy.1")
            .len(),
        1
    );

    let updated = "country_event = { id = unicode.2 }\n# 中文 🌍\n";
    let bytes: Vec<_> = std::iter::once(0xfeff)
        .chain(updated.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(&event, bytes).expect("rewrite event in UTF-16LE");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&event),
        DiskFileChangeKind::Changed,
    )])
    .expect("apply encoding change");
    let snapshot = host.snapshot();
    assert_eq!(snapshot.source_text(file_id), Some(updated));
    assert!(
        snapshot
            .index()
            .active_definition("event", "unicode.2")
            .is_some()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "legacy.1")
            .is_none()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn game_encoded_text_with_control_characters_keeps_surrounding_definitions() {
    let root = temp_root("non-text");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(
        events.join("encoded.txt"),
        b"country_event = { id = encoded.1 }\n# \x0c\x02garbage\n",
    )
    .expect("game-encoded event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("game-encoded scan");

    assert_eq!(report.indexed_files, 1);
    assert_eq!(report.legacy_encoded_files, 0);
    assert_eq!(report.skipped_entries, 0);
    assert!(
        report.issues.iter().any(|issue| {
            issue.kind == super::WorkspaceScanIssueKind::EncodingRecovered
                && issue.path.ends_with("events/encoded.txt")
        }),
        "expected an EncodingRecovered issue: {:?}",
        report.issues
    );
    assert_eq!(host.snapshot().source_files().len(), 1);
    assert!(
        host.snapshot()
            .index()
            .definitions("event", "encoded.1")
            .len()
            == 1
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn malformed_characters_in_comments_do_not_activate_commented_braces() {
    let root = temp_root("encoded-comments");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(
        events.join("encoded.txt"),
        "country_event = { id = before.1 }\n\
# disabled = { # replacement: �\n\
# }\n\
country_event = { id = after_open.1 }\n\
# replacements: � � }\n\
country_event = { id = after_close.1 }\n",
    )
    .expect("encoded comments");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("encoded comment scan");

    assert_eq!(report.indexed_files, 1);
    assert_eq!(report.skipped_entries, 0);
    assert!(report.issues.iter().any(|issue| {
        issue.kind == super::WorkspaceScanIssueKind::EncodingRecovered
            && issue.path.ends_with("events/encoded.txt")
    }));
    let snapshot = host.snapshot();
    let source = snapshot
        .source_files()
        .values()
        .next()
        .expect("encoded source");
    let shard = snapshot.index().shard(source.id).expect("source shard");
    assert_eq!(shard.syntax_error_count, 0);
    for event_id in ["before.1", "after_open.1", "after_close.1"] {
        assert_eq!(
            snapshot.index().definitions("event", event_id).len(),
            1,
            "expected {event_id} to remain indexed"
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn malformed_quoted_value_does_not_discard_the_parent_or_sibling() {
    let root = temp_root("encoded-block");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(
        events.join("encoded.txt"),
        b"country_event = { id = parent.1 title = \"bad\x01value\" option = { name = ok } }\ncountry_event = { id = sibling.1 }\n",
    )
    .expect("encoded events");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("encoded scan");

    assert_eq!(report.indexed_files, 1);
    assert_eq!(report.skipped_entries, 0);
    let snapshot = host.snapshot();
    let index = snapshot.index();
    assert_eq!(index.definitions("event", "parent.1").len(), 1);
    assert_eq!(index.definitions("event", "sibling.1").len(), 1);
    let source = snapshot
        .source_files()
        .values()
        .next()
        .expect("encoded source");
    let text = snapshot.source_text(source.id).expect("source text");
    assert!(!text.contains('\u{1}'));
    assert!(text.contains("title = \""));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn depth_limit_skips_nested_subtrees_with_a_reported_issue() {
    let root = temp_root("depth");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("deep.txt"), "country_event = { id = deep.1 }\n").expect("deep event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host
        .refresh_source_roots_with_limits(WorkspaceScanLimits {
            max_depth: 0,
            ..WorkspaceScanLimits::default()
        })
        .expect("depth-limited scan");

    assert_eq!(report.indexed_files, 0);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind == WorkspaceScanIssueKind::DepthLimitExceeded)
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn file_limit_failure_preserves_the_previous_snapshot() {
    let root = temp_root("file-limit");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("a.txt"), "country_event = { id = limit.a }\n").expect("a event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");
    let before = host.snapshot();
    fs::write(events.join("b.txt"), "country_event = { id = limit.b }\n").expect("b event");

    let error = host
        .refresh_source_roots_with_limits(WorkspaceScanLimits {
            max_files: 1,
            ..WorkspaceScanLimits::default()
        })
        .expect_err("the total file limit must be enforced");
    assert!(matches!(
        error,
        super::WorkspaceError::FileLimitExceeded { limit: 1 }
    ));
    let after = host.snapshot();
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after.source_files(), before.source_files());
    assert_eq!(after.scan_report(), before.scan_report());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn cancelled_scan_preserves_the_previous_snapshot_atomically() {
    let root = temp_root("cancel-scan");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(
        events.join("baseline.txt"),
        "country_event = { id = baseline.1 }\n",
    )
    .expect("baseline event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");
    let before = host.snapshot();
    for index in 0..32 {
        fs::write(
            events.join(format!("new-{index:02}.txt")),
            format!("country_event = {{ id = cancelled.{index} }}\n"),
        )
        .expect("new event");
    }

    let cancellation = WorkspaceScanToken::cancel_after(5);
    let error = host
        .refresh_source_roots_cancellable(&cancellation)
        .expect_err("scan should stop at an internal checkpoint");
    assert!(matches!(error, WorkspaceError::Cancelled));
    assert!(cancellation.is_cancelled());

    let after = host.snapshot();
    assert_eq!(after.revision(), before.revision());
    assert!(Arc::ptr_eq(&after.source_files, &before.source_files));
    assert!(Arc::ptr_eq(&after.file_states, &before.file_states));
    assert!(Arc::ptr_eq(&after.index, &before.index));
    assert!(Arc::ptr_eq(&after.scan_report, &before.scan_report));
    assert!(after.index().definitions("event", "cancelled.0").is_empty());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn opaque_binary_assets_are_indexed_without_reading_them_as_utf8() {
    let root = temp_root("opaque-asset");
    fs::create_dir_all(root.join("gfx")).expect("asset directory");
    fs::write(root.join("gfx/icon.png"), [0_u8, 159, 146, 150]).expect("binary asset");

    let mut profile = game::eu4::profile();
    profile.scan_extensions.clear();
    let mut host = AnalysisHost::with_profile(game::eu4::bootstrap_rules(), profile);
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("scan asset");

    assert_eq!(report.discovered_files, 1);
    assert_eq!(report.indexed_files, 1);
    assert!(
        !report
            .issues
            .iter()
            .any(|issue| issue.kind == WorkspaceScanIssueKind::InvalidUtf8)
    );
    let snapshot = host.snapshot();
    let file = snapshot
        .source_files()
        .values()
        .next()
        .expect("asset source file");
    assert_eq!(file.logical_path.as_str(), "gfx/icon.png");
    assert!(snapshot.index().shard(file.id).is_some());
    assert!(
        snapshot.file_state(file.id).is_some_and(|state| {
            state.parsed().is_none() && state.shard().definitions.is_empty()
        })
    );

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn eu4_scan_uses_the_explicit_script_folder_whitelist() {
    let root = temp_root("whitelist");
    fs::create_dir_all(root.join("events")).expect("events directory");
    fs::create_dir_all(root.join("events/nested")).expect("nested events directory");
    fs::create_dir_all(root.join("common/countries")).expect("common directory");
    fs::create_dir_all(root.join("common/countries/nested")).expect("nested common directory");
    fs::create_dir_all(root.join("gfx")).expect("gfx directory");
    fs::create_dir_all(root.join("gfx/sprite_packs")).expect("nested gfx directory");
    fs::create_dir_all(root.join("map/lakes")).expect("map lakes directory");
    fs::create_dir_all(root.join("map/random/tiles")).expect("map generated directory");
    fs::create_dir_all(root.join("ignored")).expect("ignored directory");
    fs::write(
        root.join("events/allowed.txt"),
        "country_event = { id = whitelist.event }\n",
    )
    .expect("event fixture");
    fs::write(
        root.join("events/nested/allowed.txt"),
        "country_event = { id = whitelist.events_nested }\n",
    )
    .expect("nested event fixture");
    fs::write(
        root.join("common/technology.txt"),
        "country_event = { id = whitelist.technology }\n",
    )
    .expect("bare common fixture");
    fs::write(
        root.join("common/unknown.txt"),
        "country_event = { id = whitelist.unknown_bare }\n",
    )
    .expect("unknown bare common fixture");
    fs::write(
        root.join("common/countries/allowed.txt"),
        "country_event = { id = whitelist.common }\n",
    )
    .expect("common fixture");
    fs::write(
        root.join("common/countries/nested/ignored.txt"),
        "country_event = { id = whitelist.common_nested }\n",
    )
    .expect("nested common fixture");
    fs::write(
        root.join("gfx/icon.gfx"),
        "spriteType = { name = whitelist.gfx }\n",
    )
    .expect("gfx fixture");
    fs::write(
        root.join("gfx/sprite_packs/allowed.txt"),
        "country_event = { id = whitelist.gfx_nested }\n",
    )
    .expect("nested gfx fixture");
    fs::write(
        root.join("map/area.txt"),
        "country_event = { id = whitelist.map_area }\n",
    )
    .expect("map fixture");
    fs::write(
        root.join("map/lakes/00_lakes.txt"),
        "country_event = { id = whitelist.map_lakes }\n",
    )
    .expect("nested map fixture");
    fs::write(
        root.join("map/random/tiles/tile0.txt"),
        "country_event = { id = whitelist.map_generated }\n",
    )
    .expect("generated map fixture");
    fs::write(
        root.join("map/unknown.txt"),
        "country_event = { id = whitelist.map_unknown }\n",
    )
    .expect("unknown map fixture");
    fs::write(root.join("gfx/icon.png"), [0_u8, 159, 146, 150]).expect("asset fixture");
    fs::write(
        root.join("ignored/not_scanned.txt"),
        "country_event = { id = whitelist.ignored }\n",
    )
    .expect("ignored fixture");
    fs::write(
        root.join("root_level.txt"),
        "country_event = { id = whitelist.root }\n",
    )
    .expect("root-level fixture");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("whitelist scan");
    assert_eq!(report.discovered_files, 11);
    assert_eq!(report.indexed_files, 8);
    let snapshot = host.snapshot();
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.event")
            .is_some()
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "common/countries/allowed.txt")
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "common/technology.txt")
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "gfx/sprite_packs/allowed.txt")
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "map/area.txt")
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "map/lakes/00_lakes.txt")
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.unknown_bare")
            .is_none()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.common_nested")
            .is_none()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.events_nested")
            .is_some()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.map_generated")
            .is_none()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.map_unknown")
            .is_none()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.ignored")
            .is_none()
    );
    assert!(
        snapshot
            .index()
            .active_definition("event", "whitelist.root")
            .is_none()
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .any(|file| file.logical_path.as_str() == "gfx/icon.gfx")
    );
    assert!(
        snapshot
            .source_files()
            .values()
            .all(|file| file.logical_path.as_str() != "gfx/icon.png")
    );
    let ignored_change = root.join("ignored/created_after_scan.txt");
    fs::write(
        &ignored_change,
        "country_event = { id = whitelist.watched_ignored }\n",
    )
    .expect("ignored watched fixture");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&ignored_change),
        DiskFileChangeKind::Created,
    )])
    .expect("ignored watched change");
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "whitelist.watched_ignored")
            .is_none()
    );
    let ignored_extension_change = root.join("events/created_after_scan.png");
    fs::write(&ignored_extension_change, [0_u8, 159, 146, 150]).expect("ignored extension fixture");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&ignored_extension_change),
        DiskFileChangeKind::Created,
    )])
    .expect("ignored extension change");
    assert!(
        host.snapshot()
            .source_files()
            .values()
            .all(|file| { file.logical_path.as_str() != "events/created_after_scan.png" })
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(unix)]
#[test]
fn directory_symlinks_are_reported_and_never_followed() {
    use std::os::unix::fs::symlink;

    let root = temp_root("symlink-root");
    let outside = temp_root("symlink-outside");
    fs::create_dir_all(&root).expect("source root");
    fs::create_dir_all(&outside).expect("outside directory");
    fs::write(
        outside.join("leak.txt"),
        "country_event = { id = leak.1 }\n",
    )
    .expect("outside event");
    symlink(&outside, root.join("events")).expect("directory symlink");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("symlink-safe scan");

    assert_eq!(report.discovered_files, 0);
    assert_eq!(report.indexed_files, 0);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind == WorkspaceScanIssueKind::SymlinkSkipped)
    );
    fs::remove_dir_all(root).expect("cleanup root");
    fs::remove_dir_all(outside).expect("cleanup outside directory");
}

#[test]
fn workspace_scan_skips_tool_generated_directories() {
    let root = temp_root("ignored-tools");
    let events = root.join("events");
    let generated_events = root.join("target/debug/events");
    fs::create_dir_all(&events).expect("events directory");
    fs::create_dir_all(&generated_events).expect("generated events directory");
    fs::write(
        events.join("indexed.txt"),
        "country_event = { id = indexed.1 }\n",
    )
    .expect("indexed fixture");
    fs::write(
        generated_events.join("ignored.txt"),
        "country_event = { id = ignored.1 }\n",
    )
    .expect("ignored fixture");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host.refresh_source_roots().expect("bounded workspace scan");

    assert_eq!(report.discovered_files, 1);
    assert_eq!(report.indexed_files, 1);
    assert!(
        host.snapshot()
            .index()
            .definitions("event", "indexed.1")
            .len()
            == 1
    );
    assert!(
        host.snapshot()
            .index()
            .definitions("event", "ignored.1")
            .is_empty()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn workspace_scan_filters_prune_files_before_budget_and_targeted_updates() {
    let root = temp_root("scan-filters");
    let events = root.join("events");
    let generated = root.join("generated/nested");
    let ignored_tree = root.join("common/ignored");
    fs::create_dir_all(&events).expect("events directory");
    fs::create_dir_all(&generated).expect("generated directory");
    fs::create_dir_all(&ignored_tree).expect("ignored directory");
    fs::write(
        events.join("kept.txt"),
        "country_event = { id = filters.kept }\n",
    )
    .expect("kept fixture");
    fs::write(
        events.join("skip.generated.txt"),
        "country_event = { id = filters.file }\n",
    )
    .expect("ignored file fixture");
    fs::write(
        generated.join("nested.txt"),
        "country_event = { id = filters.generated }\n",
    )
    .expect("ignored subtree fixture");
    fs::write(
        ignored_tree.join("nested.txt"),
        "country_event = { id = filters.common }\n",
    )
    .expect("ignored nested fixture");

    let filters = WorkspaceScanFilters::new(
        vec!["**/*.generated.txt".to_owned()],
        vec!["generated".to_owned(), "common/ignored".to_owned()],
    )
    .expect("valid filters");
    assert!(filters.ignores_file("events/skip.generated.txt"));
    assert!(filters.ignores_file("generated/nested/nested.txt"));
    assert!(filters.ignores_directory("common/ignored"));
    assert!(!filters.ignores_file("events/kept.txt"));

    let mut host = eu4_host();
    host.set_scan_filters(filters);
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    let report = host
        .refresh_source_roots_with_limits(WorkspaceScanLimits {
            max_files: 1,
            ..WorkspaceScanLimits::default()
        })
        .expect("filtered scan");
    assert_eq!(
        report.discovered_files, 1,
        "ignored files do not consume budget"
    );
    assert_eq!(report.indexed_files, 1);
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "filters.kept")
            .is_some()
    );
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "filters.file")
            .is_none()
    );
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "filters.generated")
            .is_none()
    );

    fs::write(
        events.join("new.generated.txt"),
        "country_event = { id = filters.new }\n",
    )
    .expect("ignored watched fixture");
    host.apply_disk_file_changes(&[DiskFileChange::new(
        AbsPath::normalize(&events.join("new.generated.txt")),
        DiskFileChangeKind::Created,
    )])
    .expect("ignored targeted update");
    assert!(
        host.snapshot()
            .index()
            .active_definition("event", "filters.new")
            .is_none()
    );

    fs::remove_dir_all(root).expect("cleanup");
}
