use text::AbsPath;

use super::*;

#[test]
fn source_file_ids_do_not_shift_when_an_earlier_path_is_added() {
    let root = temp_root("stable-ids");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("b.txt"), "country_event = { id = stable.b }\n").expect("b event");
    fs::write(events.join("c.txt"), "country_event = { id = stable.c }\n").expect("c event");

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
    let b_before = before
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/b.txt")
        .expect("b source file")
        .id;
    let c_before = before
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/c.txt")
        .expect("c source file")
        .id;

    fs::write(events.join("a.txt"), "country_event = { id = stable.a }\n").expect("a event");
    host.refresh_source_roots().expect("second scan");
    let after = host.snapshot();
    let b_after = after
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/b.txt")
        .expect("b source file after insertion")
        .id;
    let c_after = after
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/c.txt")
        .expect("c source file after insertion")
        .id;

    assert_eq!(b_before, b_after);
    assert_eq!(c_before, c_after);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn unchanged_file_states_are_reused_and_only_changed_files_advance() {
    let root = temp_root("file-state");
    let events = root.join("events");
    fs::create_dir_all(&events).expect("event directory");
    fs::write(events.join("a.txt"), "country_event = { id = state.a }\n").expect("a event");
    fs::write(events.join("b.txt"), "country_event = { id = state.b }\n").expect("b event");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("initial scan");
    let first = host.snapshot();
    let a = first
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/a.txt")
        .expect("a file")
        .id;
    let b = first
        .source_files()
        .values()
        .find(|file| file.logical_path.as_str() == "events/b.txt")
        .expect("b file")
        .id;
    // The scan never retains closed-file frontends: shards, source text, and
    // cached positions stay, while parse trees and HIR are rebuilt on demand.
    let a_state = first.file_state(a).expect("a state");
    assert!(a_state.parsed().is_none());
    assert!(a_state.hir().is_none());
    assert!(
        a_state
            .shard()
            .definitions
            .iter()
            .any(|definition| { definition.kind.as_ref().eq_ignore_ascii_case("event") })
    );
    assert!(!a_state.source().is_empty());

    host.refresh_source_roots().expect("unchanged scan");
    let second = host.snapshot();
    assert_eq!(second.index(), first.index());
    assert!(Arc::ptr_eq(
        first.file_states.get(&a).expect("first a state"),
        second.file_states.get(&a).expect("second a state")
    ));
    assert!(Arc::ptr_eq(
        first.file_states.get(&b).expect("first b state"),
        second.file_states.get(&b).expect("second b state")
    ));
    let old_range = second
        .index()
        .active_definition("event", "state.b")
        .expect("old b definition")
        .range;
    // Project files deliberately have no position-table entries (the text
    // branch of the LSP conversions derives positions from the resident
    // state text); assert the derivation source is what stays available.
    assert!(!second.file_state(b).expect("b state").source().is_empty());
    assert!(old_range.start() <= old_range.end());

    fs::write(
        events.join("b.txt"),
        "country_event = { id = state.changed }\n",
    )
    .expect("changed b event");
    host.refresh_source_roots().expect("changed scan");
    let third = host.snapshot();
    assert!(Arc::ptr_eq(
        second.file_states.get(&a).expect("second a state"),
        third.file_states.get(&a).expect("third a state")
    ));
    assert!(!Arc::ptr_eq(
        second.file_states.get(&b).expect("second b state"),
        third.file_states.get(&b).expect("third b state")
    ));
    assert_eq!(
        third.file_state(b).expect("changed b state").revision(),
        second
            .file_state(b)
            .expect("old b state")
            .revision()
            .saturating_add(1)
    );
    assert_eq!(third.index().definitions("event", "state.changed").len(), 1);
    let new_range = third
        .index()
        .active_definition("event", "state.changed")
        .expect("new b definition")
        .range;
    assert!(third.index().position_for(b, old_range).is_none());
    assert!(
        !third
            .file_state(b)
            .expect("changed b state")
            .source()
            .is_empty()
    );
    assert!(new_range.start() <= new_range.end());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn snapshots_share_immutable_state_and_preserve_old_revisions() {
    let mut host = AnalysisHost::new(RuleSet::empty());
    let first = host.snapshot();
    let second = host.snapshot();

    assert!(Arc::ptr_eq(&first.rules, &second.rules));
    assert!(Arc::ptr_eq(&first.ir, &second.ir));
    assert!(Arc::ptr_eq(&first.profile, &second.profile));
    assert!(Arc::ptr_eq(&first.roots, &second.roots));
    assert!(Arc::ptr_eq(&first.documents, &second.documents));
    assert!(Arc::ptr_eq(&first.source_files, &second.source_files));
    assert!(Arc::ptr_eq(&first.file_states, &second.file_states));
    assert!(Arc::ptr_eq(&first.index, &second.index));
    assert!(Arc::ptr_eq(&first.scan_report, &second.scan_report));

    let id = DocumentId::new("file:///tmp/snapshot.txt");
    host.open_document(id.clone(), 1, "one".to_owned(), None)
        .expect("open should succeed");
    let third = host.snapshot();

    assert!(first.document(&id).is_none());
    assert_eq!(
        third
            .document(&id)
            .expect("new snapshot sees document")
            .text(),
        "one"
    );
    assert!(!Arc::ptr_eq(&first.documents, &third.documents));
    assert!(Arc::ptr_eq(&first.roots, &third.roots));
    assert!(Arc::ptr_eq(&first.profile, &third.profile));
    assert!(Arc::ptr_eq(&first.source_files, &third.source_files));
    assert!(Arc::ptr_eq(&first.file_states, &third.file_states));
    assert!(Arc::ptr_eq(&first.index, &third.index));
    assert!(Arc::ptr_eq(&first.scan_report, &third.scan_report));
}

#[test]
fn stale_document_versions_are_rejected_atomically() {
    let mut host = AnalysisHost::new(RuleSet::empty());
    let id = DocumentId::new("file:///tmp/example.txt");
    host.open_document(id.clone(), 1, "a😀z".to_owned(), None)
        .expect("open should succeed");
    let first = host.snapshot();
    let first_document = first.document(&id).expect("first document");
    let Some(ParsedSource::Text(first_parse)) = first_document.parsed() else {
        panic!("txt overlay should retain a text parse");
    };
    assert!(std::ptr::eq(
        first_parse.as_ref(),
        first_document.hir().expect("overlay HIR").syntax()
    ));
    let range = TextRange::new(1, 5).expect("emoji range");
    let error = host
        .apply_document_changes(&id, 1, &[TextChange::ranged(range, "x")])
        .expect_err("same version must be rejected");
    assert!(matches!(error, super::DocumentError::StaleVersion { .. }));
    assert_eq!(
        host.snapshot()
            .document(&id)
            .expect("document exists")
            .text(),
        "a😀z"
    );
    host.apply_document_changes(&id, 2, &[TextChange::ranged(range, "x")])
        .expect("new version should succeed");
    let second = host.snapshot();
    let second_document = second.document(&id).expect("document exists");
    assert_eq!(second_document.text(), "axz");
    let Some(ParsedSource::Text(second_parse)) = second_document.parsed() else {
        panic!("changed txt overlay should retain a text parse");
    };
    assert!(!Arc::ptr_eq(first_parse, second_parse));
    assert_eq!(
        first
            .document(&id)
            .expect("old snapshot remains valid")
            .text(),
        "a😀z"
    );
}

#[test]
fn prepared_document_commit_rejects_superseded_text_and_version() {
    let mut host = eu4_host();
    let id = DocumentId::new("file:///tmp/events/prepared.txt");
    host.stage_open_document(
        id.clone(),
        1,
        "country_event = { id = stale.1 }\n".to_owned(),
        None,
    )
    .expect("stage open");
    let staged = host.snapshot();
    assert!(
        staged
            .document(&id)
            .expect("staged document")
            .parsed()
            .is_none()
    );
    let stale = staged
        .prepare_document(&id)
        .expect("prepare stale candidate");

    host.stage_document_text(&id, 2, "country_event = { id = current.1 }\n".to_owned())
        .expect("stage newer text");
    assert!(!host.commit_prepared_document(stale));
    let current = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare current candidate");
    assert!(host.commit_prepared_document(current));

    let committed = host.snapshot();
    let document = committed.document(&id).expect("committed document");
    assert_eq!(document.version(), Some(2));
    assert!(document.parsed().is_some());
    assert!(document.hir().is_some_and(|hir| {
        hir.definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "event" && definition.name == "current.1")
    }));
}

#[test]
fn cloned_hosts_observe_live_revisions() {
    let mut host = eu4_host();
    let worker = host.clone();
    let base = worker.snapshot().revision();
    assert_eq!(worker.live_revision(), base);
    host.open_document(
        DocumentId::new("file:///tmp/live-revision.txt"),
        1,
        "country_event = {}".to_owned(),
        None,
    )
    .expect("open");
    // A cloned host's own snapshot revision stays frozen at the clone point while
    // the shared live counter advances, so background workers can detect that
    // their base revision was superseded.
    assert_eq!(worker.snapshot().revision(), base);
    assert!(worker.live_revision() > base);
}

#[test]
fn concurrent_host_writers_only_advance_the_shared_cache_once() {
    let base = eu4_host();
    let start = std::sync::Barrier::new(4);
    let original = base.snapshot();
    let mut hosts = std::thread::scope(|scope| {
        let workers = (0usize..4)
            .map(|branch| {
                let mut writer = base.clone();
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    writer.apply_change(WorkspaceChange::SetWorkspaceRoot(None));
                    let snapshot = writer.snapshot();
                    snapshot.query_cache().insert(
                        snapshot.revision(),
                        crate::CacheDomain::Index,
                        "branch".to_owned(),
                        Arc::new(branch),
                    );
                    writer
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut identities = std::collections::BTreeSet::new();
    for (branch, host) in hosts.iter_mut().enumerate() {
        let snapshot = host.snapshot();
        assert_eq!(snapshot.revision(), original.revision() + 1);
        assert!(identities.insert(snapshot.host_identity()));
        let observer = host.clone();
        host.open_document(
            DocumentId::new("file:///tmp/branch.txt"),
            1,
            String::new(),
            None,
        )
        .unwrap();
        let edited = host.snapshot();
        assert_eq!(edited.host_identity(), snapshot.host_identity());
        assert_eq!(observer.live_revision(), edited.revision());
        assert_eq!(
            edited
                .query_cache()
                .get::<usize>(edited.revision(), "branch")
                .as_deref(),
            Some(&branch),
        );
    }
    assert!(identities.contains(&original.host_identity()));
}

#[test]
fn declaring_document_edits_move_the_definitions_cache_domain() {
    let root = temp_root("definitions-domain");
    let triggers = root.join("common/scripted_triggers");
    fs::create_dir_all(&triggers).expect("fixture directory");
    fs::write(triggers.join("base.txt"), "is_ready = { always = yes }\n").expect("trigger fixture");

    let mut host = eu4_host();
    host.apply_change(super::WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().expect("scan roots");

    let report_revision = host.snapshot().revision();
    host.snapshot().query_cache().insert(
        report_revision,
        crate::CacheDomain::Definitions,
        "dynamic-rule-rows".to_owned(),
        Arc::new(vec![1_u32]),
    );
    // Opening a document that only calls scripted definitions keeps the
    // definition-derived entry valid at the new revision.
    let caller = DocumentId::new("file:///tmp/calls-scripted.txt");
    host.open_document(
        caller,
        1,
        "country_event = { trigger = { is_ready = yes } }".to_owned(),
        None,
    )
    .expect("open caller");
    let caller_revision = host.snapshot().revision();
    assert!(
        host.snapshot()
            .query_cache()
            .get::<Vec<u32>>(caller_revision, "dynamic-rule-rows")
            .is_some(),
        "a non-declaring edit must not invalidate definition-derived entries"
    );
    // Opening an overlay that declares a scripted trigger moves the domain:
    // the entry is gone and the pre-edit reader is superseded.
    let declaring_path = triggers.join("overlay.txt");
    let declaring = DocumentId::new("file:///tmp/scripted_triggers/overlay.txt");
    host.open_document(
        declaring,
        1,
        "my_trigger = { always = yes }".to_owned(),
        Some(AbsPath::normalize(&declaring_path)),
    )
    .expect("open declaring overlay");
    let declaring_revision = host.snapshot().revision();
    assert!(
        host.snapshot()
            .query_cache()
            .get::<Vec<u32>>(declaring_revision, "dynamic-rule-rows")
            .is_none(),
        "a declaring commit must invalidate definition-derived entries"
    );
    assert!(
        host.snapshot()
            .query_cache()
            .is_superseded(crate::CacheDomain::Definitions, caller_revision),
        "the pre-commit reader must observe a superseded definition set"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

fn overlay_fact_fixture(oscillating: bool) -> AnalysisHost {
    let schemas = if oscillating {
        serde_json::json!({
            "root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},"patterns":[{"key":"ref<node>","body":"known","card":"0..*"},{"key":"scalar","body":"next","card":"0..*"}]},
            "known":{"fields":{"write":{"value":"scalar","card":"1"}}},
            "next":{"fields":{"write":{"value":"def<node>","card":"1"}}}
        })
    } else {
        serde_json::json!({
            "root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},"patterns":[{"key":"ref<node>","body":"next","card":"0..*"}]},
            "next":{"fields":{"write":{"value":"def<node>","card":"1"}}}
        })
    };
    let file=serde_json::from_value(serde_json::json!({"types":{"node":{}},"files":{"fixture":{"path":"events","ext":"txt","root":"root"}},"schemas":schemas})).unwrap();
    let mut profile = game::eu4::first_party_ir().unwrap().game.profile.clone();
    profile.game_id = "fixture".to_owned();
    let ir = rules::lower::lower(
        &[("fixture.json".to_owned(), file)],
        rules::ir::GameConfig { profile },
    )
    .unwrap();
    AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.into(),
    )
}

mod overlays;

mod disk;
