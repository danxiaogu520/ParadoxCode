use super::*;

#[test]
fn watched_refresh_republishes_closed_file_diagnostics() {
    let (root, root_uri) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).expect("events directory");
    let source = events.join("watched-diagnostics.txt");
    fs::write(&source, "scope = nowhere\n").expect("invalid source");
    let untouched_source = events.join("untouched-diagnostics.txt");
    fs::write(&untouched_source, "scope = nowhere\n").expect("untouched invalid source");
    let changed_source = source.clone();
    let source_uri = canonical_uri(&source);
    let untouched_uri = canonical_uri(&untouched_source);
    // The watched change must land strictly after the initial (non-empty)
    // publication so the republication below is proven to come from the
    // refresh and not from a scan that raced the disk rewrite. Waiting for
    // the publication frame in the shared output makes the ordering causal
    // instead of timing-dependent.
    let output = SharedOutput::new();
    let wait_for_initial_publication = {
        let output = output.clone();
        let watched_uri = source_uri.clone();
        let unchanged_uri = untouched_uri.clone();
        move || {
            output.wait_for(|value| {
                value["method"] == "textDocument/publishDiagnostics"
                    && value["params"]["uri"] == watched_uri
                    && value["params"]["diagnostics"]
                        .as_array()
                        .is_some_and(|items| !items.is_empty())
            });
            output.wait_for(|value| {
                value["method"] == "textDocument/publishDiagnostics"
                    && value["params"]["uri"] == unchanged_uri
                    && value["params"]["diagnostics"]
                        .as_array()
                        .is_some_and(|items| !items.is_empty())
            });
            fs::write(changed_source, "").expect("write fixed source");
        }
    };
    let input = ScriptedReader::new([
        (
            json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"initialize",
                "params":{
                    "workspaceFolders":[{"uri":root_uri,"name":"test"}],
                    "capabilities":{},
                    "initializationOptions":{"diagnosticsScope":"workspace"}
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
                "params":{"changes":[{"uri":source_uri,"type":2}]}
            }),
            Some(Box::new(wait_for_initial_publication) as Box<dyn FnOnce() + Send>),
        ),
        (
            json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
            None,
        ),
        (json!({"jsonrpc":"2.0","method":"exit"}), None),
    ]);
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(input, output.clone())
        .expect("transport");
    let responses = decode_frames(&output.bytes());
    let publications = responses
        .iter()
        .filter(|value| {
            value["method"] == "textDocument/publishDiagnostics"
                && value["params"]["uri"] == source_uri
        })
        .collect::<Vec<_>>();
    assert_eq!(publications.len(), 2, "initial and watched publications");
    assert!(
        !server
            .workspace_published_diagnostics
            .contains_key(&source_uri),
        "a cleared watch result would be cleared again on the next full pass"
    );
    assert!(
        publications
            .last()
            .and_then(|value| value["params"]["diagnostics"].as_array())
            .is_some_and(Vec::is_empty)
    );
    let untouched_publications = responses
        .iter()
        .filter(|value| {
            value["method"] == "textDocument/publishDiagnostics"
                && value["params"]["uri"] == untouched_uri
        })
        .collect::<Vec<_>>();
    assert!(
        untouched_publications
            .iter()
            .all(|value| value["params"]["diagnostics"]
                .as_array()
                .is_some_and(|items| !items.is_empty())),
        "an incremental batch cleared an untouched file: {untouched_publications:?}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn changing_diagnostic_exclusions_only_clears_and_restores_affected_files() {
    let (root, root_uri) = temp_workspace_dir();
    fs::create_dir_all(root.join("events")).unwrap();
    let write_issue = |name| {
        let path = root.join("events").join(name);
        fs::write(&path, "scope = nowhere\n").unwrap();
        canonical_uri(&path)
    };
    let affected = write_issue("hidden.txt");
    let untouched = write_issue("visible.txt");
    let output = SharedOutput::new();
    let after_publication = |empty: bool| -> ReadAction {
        let output = output.clone();
        let uri = affected.clone();
        Some(Box::new(move || {
            output.wait_for(|message| {
                message["method"] == "textDocument/publishDiagnostics"
                    && message["params"]["uri"] == uri
                    && message["params"]["diagnostics"]
                        .as_array()
                        .is_some_and(|d| d.is_empty() == empty)
            })
        }))
    };
    let change = |exclude: &[&str]| {
        json!({
            "jsonrpc":"2.0","method":"workspace/didChangeConfiguration",
            "params":{"settings":{"diagnosticExcludeFiles":exclude}}
        })
    };
    let input = ScriptedReader::new([
        (
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "workspaceFolders":[{"uri":root_uri,"name":"test"}],
                "capabilities":{},"initializationOptions":{"diagnosticsScope":"workspace"}
            }}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            None,
        ),
        (change(&["events/hidden.txt"]), after_publication(false)),
        (change(&[]), after_publication(true)),
        (
            json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
            None,
        ),
        (json!({"jsonrpc":"2.0","method":"exit"}), None),
    ]);
    let mut server = eu4_server(InitializeOptions).unwrap();
    server.run_transport(input, output.clone()).unwrap();
    let frames = decode_frames(&output.bytes());
    let published = |uri: &str| {
        frames
            .iter()
            .filter(|m| {
                m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri
            })
            .map(|m| !m["params"]["diagnostics"].as_array().unwrap().is_empty())
            .collect::<Vec<_>>()
    };
    assert_eq!(published(&affected), [true, false, true]);
    assert_eq!(published(&untouched), [true]);
    fs::remove_dir_all(root).unwrap();
}

/// Regression test for a Linux CI flake in the same family as the ready-pass
/// one. A watched-file change pending while the initial scan ran meant the
/// post-ready workspace pass stayed queued behind the disk batch; two
/// independent holes then dropped it before `exit` ran. First, the
/// deferred-replay gate waited for the disk worker and the scan but not for
/// the pass their completions had queued, so the replayed `exit` skipped its
/// publication. Second, publishing the incremental watched-file batch
/// cleared the queued-pass flag even though that batch covers only the files
/// it touched. A deferred `exit` must wait for every worker the shutdown
/// drain waits on, and only a whole-workspace validation may consume the
/// queued pass.
///
/// The interleaving is forced deterministically: the scan gate parks the
/// finished scan until the shutdown response has been written, and the
/// watched-file notification is only delivered once the worker is parked —
/// so the disk change verifiably pends while the scan is in flight, which is
/// what queues the ready pass behind the disk batch.
#[test]
fn deferred_exit_waits_for_the_ready_pass_queued_behind_a_disk_change() {
    let (root, root_uri) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).expect("events directory");
    let source = events.join("deferred-exit-refresh.txt");
    fs::write(&source, "# clean\n").expect("initial clean source");
    let untouched = events.join("ready-pass-only.txt");
    fs::write(&untouched, "scope = nowhere\n").expect("invalid source");
    let untouched_uri = canonical_uri(&untouched);
    let changed_source = source.clone();
    let source_uri = canonical_uri(&source);
    let output = SharedOutput::new();
    let (gate, parked) = scan_completion_gate(&output, response_written(2));
    let wait_for_scan_parked: ReadAction = Some(Box::new(move || parked.wait()));
    let input = ScriptedReader::new([
        (
            json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"initialize",
                "params":{
                    "workspaceFolders":[{"uri":root_uri,"name":"test"}],
                    "capabilities":{"window":{"workDoneProgress":true}},
                    "initializationOptions":{"diagnosticsScope":"workspace"}
                }
            }),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            wait_for_scan_parked,
        ),
        (
            json!({
                "jsonrpc":"2.0",
                "method":"workspace/didChangeWatchedFiles",
                "params":{"changes":[{"uri":source_uri,"type":2}]}
            }),
            Some(Box::new(move || {
                fs::write(changed_source, "scope = nowhere\n").expect("write invalid source");
            }) as Box<dyn FnOnce() + Send>),
        ),
        (
            json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
            None,
        ),
        (json!({"jsonrpc":"2.0","method":"exit"}), None),
    ]);
    let mut server = eu4_server(InitializeOptions)
        .expect("embedded rules")
        .with_scan_gate(gate);
    server
        .run_transport(input, output.clone())
        .expect("transport");
    let responses = decode_frames(&output.bytes());
    let shutdown_at = responses
        .iter()
        .position(|value| value["id"] == 2 && value.get("result").is_some())
        .expect("shutdown response");
    let scan_end_at = responses
        .iter()
        .position(|value| {
            value["method"] == "$/progress"
                && value["params"]["token"]
                    .as_str()
                    .is_some_and(|token| token.starts_with("pdc-scan-"))
                && value["params"]["value"]["kind"] == "end"
        })
        .expect("scan completion progress frame");
    assert!(
        shutdown_at < scan_end_at,
        "the scan gate must keep the initial scan in flight until `shutdown` is answered"
    );
    // The watched batch only covers the rewritten source. The other file
    // proves that the queued full pass also ran before exit. An unchanged
    // diagnostic must appear only once across both passes.
    for uri in [source_uri, untouched_uri] {
        let publications = responses
            .iter()
            .filter(|value| {
                value["method"] == "textDocument/publishDiagnostics"
                    && value["params"]["uri"] == uri
            })
            .collect::<Vec<_>>();
        assert_eq!(publications.len(), 1, "expected one publication for {uri}");
        assert!(
            publications[0]["params"]["diagnostics"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn watched_file_bulk_burst_falls_back_to_a_full_rescan() {
    let (root, root_uri) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).expect("events directory");

    // Keep one file outside the watcher batch. A bulk rescan must discover its edit too; a
    // targeted pass over the 201 reported paths would leave this definition stale.
    let paths = (0..=WATCHED_BULK_CAP + 1)
        .map(|index| events.join(format!("burst-{index}.txt")))
        .collect::<Vec<_>>();
    for (index, path) in paths.iter().enumerate() {
        fs::write(
            path,
            format!("country_event = {{ id = burst-old-{index} }}\n"),
        )
        .expect("initial burst source");
    }
    let changed_path = paths[0].clone();
    let unreported_path = paths[WATCHED_BULK_CAP + 1].clone();
    let changes = paths[..=WATCHED_BULK_CAP]
        .iter()
        .map(|path| json!({"uri": canonical_uri(path), "type": 2}))
        .collect::<Vec<_>>();
    let input = ScriptedReader::new([
        (
            json!({
                "jsonrpc":"2.0",
                "id":1,
                "method":"initialize",
                "params":{
                    "workspaceFolders":[{"uri":root_uri,"name":"test"}],
                    "capabilities":{}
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
                "params":{"changes":changes}
            }),
            Some(Box::new(move || {
                fs::write(changed_path, "country_event = { id = burst-reported }\n")
                    .expect("reported burst edit");
                fs::write(
                    unreported_path,
                    "country_event = { id = burst-unreported }\n",
                )
                .expect("unreported burst edit");
            }) as Box<dyn FnOnce() + Send>),
        ),
        (
            json!({
                "jsonrpc":"2.0",
                "id":2,
                "method":"workspace/symbol",
                "params":{"query":"burst-unreported"}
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
    let symbols = typed_result::<Vec<lsp_types::SymbolInformation>>(&responses, 2);
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "burst-unreported");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn published_workspace_follows_watched_additions_after_ready() {
    let (root, root_uri) = temp_workspace_dir();
    fs::create_dir_all(root.join("events")).unwrap();
    let file = root.join("events/added.txt");
    let uri = file_uri_string(&file);
    let output = SharedOutput::new();
    let wait = |method: &'static str| {
        let output = output.clone();
        move || {
            let start = std::time::Instant::now();
            while !output.frames().iter().any(|item| item["method"] == method) {
                assert!(
                    start.elapsed().as_secs() < 30,
                    "timeout waiting for {method}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    };
    let ready = wait("pdc/ready");
    let changed = wait("pdc/workspaceChanged");
    let input = ScriptedReader::new([
        (
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{},
            "initializationOptions":{"vanillaMode":"disabled"}}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles",
            "params":{"changes":[{"uri":uri,"type":1}]}}),
            Some(Box::new(move || {
                ready();
                fs::write(file, "country_event = { id = added.1 }\n").unwrap();
            }) as Box<dyn FnOnce() + Send>),
        ),
        (
            json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}),
            Some(Box::new(changed)),
        ),
        (json!({"jsonrpc":"2.0","method":"exit"}), None),
    ]);
    let mut server = eu4_server(InitializeOptions).unwrap();
    server.run_transport(input, &mut output.clone()).unwrap();
    let frames = output.frames();
    let params =
        |method: &str| &frames.iter().find(|item| item["method"] == method).unwrap()["params"];
    assert_eq!(params("pdc/ready")["sourceFiles"], 0);
    assert_eq!(params("pdc/ready")["skippedEntries"], 0);
    assert_eq!(params("pdc/workspaceChanged")["sourceFiles"], 1);
    assert_eq!(params("pdc/workspaceChanged")["projectScanned"], true);
    assert_eq!(params("pdc/workspaceChanged")["roots"][0]["source"], "live");
    fs::remove_dir_all(root).unwrap();
}
