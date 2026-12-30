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
                    "initializationOptions":{"workspaceWideDiagnostics":true}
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
    assert!(publications.len() >= 2, "initial and watched publications");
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
    fs::write(&source, "scope = nowhere\n").expect("invalid source");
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
                    "initializationOptions":{"workspaceWideDiagnostics":true}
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
                fs::write(changed_source, "").expect("write fixed source");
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
    let publications = responses
        .iter()
        .filter(|value| {
            value["method"] == "textDocument/publishDiagnostics"
                && value["params"]["uri"] == source_uri
        })
        .collect::<Vec<_>>();
    // The disk rewrite lands while the gated scan is still in flight, so the
    // watched-file batch and the queued ready pass both validate the same
    // final (fixed) source. Identical payloads are now suppressed on publish,
    // so a second frame is no longer guaranteed; what must hold is that at
    // least one publication happened before `exit` and that it reflects the
    // rewritten source.
    assert!(
        !publications.is_empty(),
        "the watched-file republication or the queued ready pass was skipped before `exit` ran"
    );
    assert!(
        publications
            .last()
            .is_some_and(|value| value["params"]["diagnostics"] == json!([])),
        "the final publication must reflect the rewritten fixed source: {publications:?}"
    );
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
