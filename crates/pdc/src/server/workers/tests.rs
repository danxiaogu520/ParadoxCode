use super::*;

#[test]
fn background_reindex_wait_is_disabled_until_armed() {
    let mut server = LspServer::try_new(InitializeOptions).expect("identity server");
    server.state = ServerState::Initialized;
    assert!(server.background_reindex_wait(true, None, false).is_none());

    server.background_reindex_interval_minutes = 1;
    server.background_reindex_due = Some(Instant::now());
    server.background_reindex_idle_seconds = 0;
    assert_eq!(
        server.background_reindex_wait(true, None, false),
        Some(Duration::ZERO)
    );
    assert_eq!(
        server.background_reindex_wait(true, None, true),
        Some(Duration::from_secs(1))
    );
}

#[test]
fn arm_background_reindex_respects_zero_interval() {
    let mut server = LspServer::try_new(InitializeOptions).expect("identity server");
    server.arm_background_reindex();
    assert!(server.background_reindex_due.is_none());

    server.background_reindex_interval_minutes = 1;
    server.arm_background_reindex();
    assert!(server.background_reindex_due.is_some());
}

#[test]
fn watched_changes_reset_a_bounded_trailing_window() {
    let mut server = LspServer::try_new(InitializeOptions).expect("identity server");
    server.queue_watched_disk_change(
        AbsPath::normalize(&PathBuf::from("events/one.txt")),
        DiskFileChangeKind::Changed,
    );
    let first_due = server.pending_disk_changes_due.expect("debounce deadline");
    assert!(server.has_pending_disk_changes());
    assert!(
        server
            .pending_disk_change_wait(None)
            .is_some_and(|wait| { wait <= WATCHED_FILE_DEBOUNCE && wait > Duration::ZERO })
    );

    server.queue_watched_disk_change(
        AbsPath::normalize(&PathBuf::from("events/two.txt")),
        DiskFileChangeKind::Changed,
    );
    let second_due = server.pending_disk_changes_due.expect("reset deadline");
    assert!(second_due >= first_due);
    assert_eq!(server.pending_disk_changes.len(), 2);
    assert!(!server.pending_disk_changes_rescan);
}

#[test]
fn watched_change_bulk_cap_switches_to_one_full_rescan() {
    let mut server = LspServer::try_new(InitializeOptions).expect("identity server");
    for index in 0..=WATCHED_BULK_CAP {
        server.queue_watched_disk_change(
            AbsPath::normalize(&PathBuf::from(format!("events/{index}.txt"))),
            DiskFileChangeKind::Changed,
        );
    }
    assert!(server.pending_disk_changes_rescan);
    assert!(server.pending_disk_changes.is_empty());
    assert!(server.has_pending_disk_changes());
    assert!(server.pending_disk_change_wait(None).is_some());
}

#[test]
fn save_during_parse_skips_committed_text_and_retries_unparsed_edits() {
    let mut server = LspServer::try_new(InitializeOptions).expect("identity server");
    let id = DocumentId::new("file:///events/one.txt");
    server
        .host
        .stage_open_document(id.clone(), 1, "x = yes".to_owned(), None)
        .unwrap();
    server.schedule_parse(id.as_str());
    let first = server.host.snapshot().prepare_document(&id).unwrap();
    assert!(server.host.commit_prepared_document(first));
    assert!(
        server
            .host
            .snapshot()
            .document(&id)
            .unwrap()
            .parsed()
            .is_some()
    );

    std::thread::scope(|scope| {
        let mut workers = InteractiveWorkers::new(scope);
        let (sender, _receiver) = mpsc::channel();
        let mut in_flight = BTreeMap::new();
        server.spawn_pending_parses(&mut workers, &sender, &mut in_flight);
        assert!(server.pending_parses.is_empty());
        assert!(in_flight.is_empty());

        server
            .host
            .stage_document_text(&id, 2, "x = no".to_owned())
            .unwrap();
        server.schedule_parse(id.as_str());
        server.spawn_pending_parses(&mut workers, &sender, &mut in_flight);
        assert_eq!(in_flight.get(&id).unwrap().version, 2);
    });
}
