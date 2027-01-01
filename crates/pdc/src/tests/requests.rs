use std::fs;
use std::io::Cursor;

use lsp_types::{
    CodeActionOrCommand, CodeActionResponse, CompletionItem, CompletionResponse, Diagnostic,
    DocumentSymbol, Hover, Location, PrepareRenameResponse, SemanticToken as LspSemanticToken,
    SemanticTokens as LspSemanticTokens, SemanticTokensFullDeltaResult, SemanticTokensRangeResult,
    SymbolInformation, WorkspaceEdit,
};
use serde_json::{Value, json};
use text::{LineIndex, Position};

use super::*;

#[test]
fn text_diagnostics_analyzes_caller_supplied_files_without_opening_overlays() {
    let (root, root_uri) = temp_workspace_dir();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/textDiagnostics","params":{"files":[
            {"path":"events/invalid.txt","text":"country_event = { id = text.1 trigger = { always = maybe } }\n"},
            {"path":"events/valid.txt","text":"country_event = { id = text.2 }\n"}
        ]}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let response = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("text diagnostics response");
    let files = response["result"].as_array().expect("file results");
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["path"], "events/invalid.txt");
    assert!(files[0]["diagnostics"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|item| item["code"] == "value.invalid-boolean")
    }));
    assert_eq!(files[1]["path"], "events/valid.txt");
    assert!(files[1]["diagnostics"].is_array());
    fs::remove_dir_all(root).expect("cleanup");
}

fn write_query_symbol_fixture(root: &std::path::Path) {
    let events = root.join("events");
    fs::create_dir_all(&events).expect("create events directory");
    fs::write(
        events.join("query_symbol_test.txt"),
        "country_event = { id = query_sym.1 title = query_sym.1.t desc = query_sym.1.d }\n",
    )
    .expect("write event file");
    let scripted = root.join("common").join("scripted_effects");
    fs::create_dir_all(&scripted).expect("create scripted effects directory");
    fs::write(
        scripted.join("query_effects.txt"),
        "query_shared_effect = { add_army_tradition = 1 }\nquery_dual_name = { add_army_tradition = 2 }\n",
    )
    .expect("write scripted effect file");
    let triggers = root.join("common").join("scripted_triggers");
    fs::create_dir_all(&triggers).expect("create scripted triggers directory");
    fs::write(
        triggers.join("query_triggers.txt"),
        "query_dual_name = { always = yes }\n",
    )
    .expect("write scripted trigger file");
    fs::write(
        events.join("query_symbol_caller.txt"),
        "country_event = { id = query_sym.2 option = { name = opt query_shared_effect = yes } }\n",
    )
    .expect("write caller file");
    let localisation = root.join("localisation");
    fs::create_dir_all(&localisation).expect("create localisation directory");
    fs::write(
        localisation.join("query_l_english.yml"),
        "l_english:\n query_sym.1.t:0 \"Title\"\n query_sym.1.d:0 \"Description\"\n",
    )
    .expect("write localisation file");
}

#[test]
fn workspace_diagnostics_filters_by_parser_zone_and_logical_paths() {
    let (root, root_uri) = temp_workspace_dir();
    write_query_symbol_fixture(&root);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/workspaceDiagnostics","params":{"limit":32}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/workspaceDiagnostics","params":{"limit":32,"parser":"script"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/workspaceDiagnostics","params":{"limit":32,"parser":"localisation"}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/workspaceDiagnostics","params":{"limit":32,"files":["events/query_symbol_caller.txt"]}}),
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/workspaceDiagnostics","params":{"limit":32,"parser":"glob"}}),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let unfiltered = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("unfiltered response");
    let unfiltered_total = unfiltered["result"]["total"].as_u64().expect("total");

    let script_only = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("script-zone response");
    let script_items = script_only["result"]["items"].as_array().expect("items");
    assert!(
        script_items.iter().all(|item| item["logicalPath"]
            .as_str()
            .is_some_and(|path| !path.starts_with("localisation/"))),
        "script-zone diagnostics never include localisation files: {script_only}"
    );
    assert_eq!(
        script_only["result"]["total"].as_u64().unwrap(),
        unfiltered_total - 1,
        "exactly the one localisation file drops out: {script_only}"
    );

    let localisation_only = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("localisation-zone response");
    let localisation_items = localisation_only["result"]["items"]
        .as_array()
        .expect("items");
    assert_eq!(localisation_items.len(), 1);
    assert!(
        localisation_items[0]["logicalPath"]
            .as_str()
            .is_some_and(|path| path.starts_with("localisation/"))
    );

    let by_file = responses
        .iter()
        .find(|value| value["id"] == 5)
        .expect("file-filtered response");
    assert_eq!(by_file["result"]["total"], json!(1));
    assert_eq!(
        by_file["result"]["items"][0]["logicalPath"],
        "events/query_symbol_caller.txt".to_string()
    );

    let invalid_parser = responses
        .iter()
        .find(|value| value["id"] == 6)
        .expect("invalid parser response");
    assert_eq!(invalid_parser["error"]["code"], json!(INVALID_PARAMS));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_transport_scopes_edits_and_diagnostics_use_utf16() {
    let (root, root_uri) = temp_workspace_dir();
    let uri = format!("{root_uri}/localisation/inline_l_english.yml");
    let line = " test:0 \"🃏中文§O[Root.Monarch.GetNmae]§!\"";
    let start = line.split_once("GetNmae").unwrap().0.encode_utf16().count();
    let range = json!({"start":{"line":1,"character":start},"end":{"line":1,"character":start+7}});
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"localisation","version":1,"text":format!("l_english:\r\n{line}\r\n")}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":start+3}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":start-3}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/semanticTokens/range","params":{"textDocument":{"uri":uri},"range":range}}),
        json!({"jsonrpc":"2.0","id":5,"method":"textDocument/codeAction","params":{"textDocument":{"uri":uri},"range":range,"context":{"diagnostics":[]}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    eu4_server(InitializeOptions)
        .unwrap()
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    let responses = decode_frames(&output);
    let result = |id| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    let triggers = result(1)["capabilities"]["completionProvider"]["triggerCharacters"]
        .as_array()
        .unwrap();
    for trigger in ["[", ".", "§", "$"] {
        assert!(triggers.contains(&json!(trigger)));
    }
    let item = result(2)["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "GetName")
        .unwrap();
    assert_eq!(item["textEdit"], json!({"range":range,"newText":"GetName"}));
    assert!(
        result(3)["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Monarch")
    );
    let token = result(4)["data"].as_array().unwrap();
    assert_eq!(&token[..3], &[json!(1), json!(start), json!(7)]);
    assert!(result(5).to_string().contains("GetName"), "{}", result(5));
    assert!(
        responses
            .iter()
            .any(|r| r["method"] == "textDocument/publishDiagnostics"
                && r["params"]["diagnostics"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|d| d["code"] == "localisation.unknown-command" && d["range"] == range)
                }))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn workspace_diagnostics_batches_indexed_disk_files_without_opening_overlays() {
    let (root, root_uri) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).expect("events directory");
    fs::write(
        events.join("a.txt"),
        "country_event = { id = batch.1 trigger = { always = maybe } }\n",
    )
    .expect("first source");
    fs::write(events.join("b.txt"), "country_event = { id = batch.2 }\n").expect("second source");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/workspaceDiagnostics","params":{"offset":0,"limit":1}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/workspaceDiagnostics","params":{"offset":1,"limit":1}}),
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let first = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("first batch");
    assert_eq!(first["result"]["total"], 2);
    assert_eq!(first["result"]["nextOffset"], 1);
    assert_eq!(first["result"]["items"][0]["logicalPath"], "events/a.txt");
    assert!(
        first["result"]["items"][0]["diagnostics"]
            .as_array()
            .is_some_and(|items| items
                .iter()
                .any(|item| item["code"] == "value.invalid-boolean"))
    );
    let second = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("second batch");
    assert!(second["result"]["nextOffset"].is_null());
    assert_eq!(second["result"]["items"][0]["logicalPath"], "events/b.txt");
    assert!(second["result"]["items"][0]["diagnostics"].is_array());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn workspace_files_exposes_active_source_roots_without_contents() {
    let (root, root_uri) = temp_workspace_dir();
    let events = root.join("events");
    fs::create_dir_all(&events).expect("events directory");
    fs::write(
        events.join("loaded.txt"),
        "country_event = { id = loaded.1 }\n",
    )
    .expect("source file");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/workspaceFiles"}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let response = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("workspace files response");
    let roots = response["result"]["roots"].as_array().expect("roots");
    assert!(roots.iter().any(|root| root["kind"] == "project"));
    let files = response["result"]["files"].as_array().expect("files");
    let loaded = files
        .iter()
        .find(|file| file["logicalPath"] == "events/loaded.txt")
        .expect("loaded source file");
    assert!(loaded["active"].as_bool().unwrap_or(false));
    assert!(
        loaded["uri"]
            .as_str()
            .is_some_and(|uri| uri.starts_with("file:"))
    );
    assert!(
        loaded.get("text").is_none(),
        "workspace files must not return contents"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn workspace_inventory_pages_directories_and_explains_overrides() {
    let (temp, _) = temp_workspace_dir();
    let project = temp.join("project");
    let dep = temp.join("dep");
    for path in [&project, &dep] {
        fs::create_dir_all(path.join("events")).unwrap();
        fs::write(
            path.join("events/a.txt"),
            "country_event = { id = sample.1 }",
        )
        .unwrap();
    }
    fs::write(
        project.join("events/b.txt"),
        "country_event = { id = sample.2 } # damaged \u{7f}",
    )
    .unwrap();
    fs::write(project.join("descriptor.mod"), "replace_path = \"events\"").unwrap();
    fs::create_dir_all(project.join("events/skip")).unwrap();
    fs::write(project.join("events/ignored.txt"), "ignored = yes").unwrap();
    fs::write(project.join("events/skip/x.txt"), "ignored = yes").unwrap();
    let root_uri = file_uri_string(&project);
    let project_id = u32::MAX;
    let files = |id: i32, params: Value| json!({"jsonrpc":"2.0","id":id,"method":"pdc/workspaceFiles","params":params});
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "workspaceFolders":[{"uri":root_uri,"name":"project"}],"capabilities":{},
            "initializationOptions":{"dependencies":[{"id":"base","path":dep}],"vanillaMode":"disabled",
                "ignoreFilePatterns":["events/ignored.txt"],"ignoreDirectories":["events/skip"]}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        files(2, json!({"view":"roots"})),
        files(3, json!({"view":"directory","rootId":project_id})),
        files(
            4,
            json!({"view":"directory","rootId":project_id,"path":"events","limit":1}),
        ),
        files(5, json!({"view":"layers","path":"events/a.txt"})),
        files(
            6,
            json!({"view":"directory","rootId":project_id,"path":"events","offset":1,"revision":0}),
        ),
        files(
            7,
            json!({"view":"directory","rootId":project_id,"path":"events","filter":"overridden"}),
        ),
        files(
            8,
            json!({"view":"directory","rootId":project_id,"path":"events","query":"B.TXT"}),
        ),
        files(
            9,
            json!({"view":"directory","rootId":project_id,"path":"../outside"}),
        ),
        files(
            10,
            json!({"view":"directory","rootId":project_id,"limit":501}),
        ),
        files(11, json!({"view":"layers","path":"events/ignored.txt"})),
        files(12, json!({"view":"layers","path":"events/skip/x.txt"})),
        files(14, json!({"view":"layers","path":"events/b.txt"})),
        json!({"jsonrpc":"2.0","id":15,"method":"pdc/workspaceSummary"}),
        json!({"jsonrpc":"2.0","id":13,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    let frames = decode_frames(&output);
    assert!(
        !frames
            .iter()
            .any(|frame| frame["method"] == "window/showMessage" && frame["params"]["type"] == 2),
        "disabled Vanilla is an intentional selection"
    );
    let response = |id| frames.iter().find(|r| r["id"] == id).unwrap();
    let roots = response(2)["result"]["roots"].as_array().unwrap();
    assert!(
        roots
            .iter()
            .any(|r| r["name"] == "base" && r["source"] == "live")
    );
    assert!(roots.iter().any(|r| r["replacePaths"] == json!(["events"])));
    assert_eq!(
        response(3)["result"]["directories"][0],
        json!({"path":"events","count":2})
    );
    assert_eq!(response(4)["result"]["nextOffset"], 1);
    assert_eq!(
        response(4)["result"]["files"][0]["logicalPath"],
        "events/a.txt"
    );
    let chain = &response(5)["result"]["files"];
    assert_eq!(chain[0]["active"], true);
    assert_eq!(chain[1]["active"], false);
    assert_eq!(chain[1]["maskedBy"]["path"], "events");
    assert_eq!(response(6)["error"]["code"], -32801);
    assert_eq!(response(7)["result"]["total"], 0);
    assert_eq!(
        response(8)["result"]["files"][0]["logicalPath"],
        "events/b.txt"
    );
    for id in [9, 10] {
        assert_eq!(response(id)["error"]["code"], INVALID_PARAMS);
    }
    assert_eq!(response(14)["result"]["total"], 1);
    assert_eq!(response(14)["result"]["rejected"], json!([]));
    let scan = &response(15)["result"]["scan"];
    assert_eq!(scan["details"][0]["reason"], "EncodingRecovered");
    assert_eq!(scan["skippedEntries"], 0);
    assert_eq!(response(5)["result"]["excludedBy"], Value::Null);
    assert_eq!(response(11)["result"]["excludedBy"], "file");
    assert_eq!(response(12)["result"]["excludedBy"], "directory");
    for id in [11, 12] {
        assert_eq!(response(id)["result"]["total"], 0);
    }
    fs::remove_dir_all(temp).unwrap();
}

#[test]
fn noncanonical_document_uri_preserves_rule_path_context() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let container = std::env::temp_dir().join(format!("pdc-path-context-{nonce}"));
    let root = container.join("workspace");
    let decrees = root.join("common/decrees");
    fs::create_dir_all(&decrees).expect("decrees directory");
    fs::create_dir_all(container.join("detour")).expect("detour directory");
    let file = decrees.join("test.txt");
    fs::write(&file, "my_decree = { cost = 50 }\n").expect("decree source");

    let aliased_root = container.join("detour/../workspace");
    let aliased_file = aliased_root.join("common/decrees/test.txt");
    let root_uri = file_uri_string(&aliased_root);
    let uri = file_uri_string(&aliased_file);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"eu4","version":1,"text":"my_decree = { cost = 50 }\n"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":16}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let hover = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("hover response");
    assert!(
        hover["result"]["contents"]["value"]
            .as_str()
            .is_some_and(|contents| contents.contains("Cost in meritocracy of enacting")),
        "hover response={hover}"
    );
    fs::remove_dir_all(container).expect("cleanup");
}

#[test]
fn memory_transport_delegates_phase5_requests_to_analysis() {
    let (root_dir, root_uri) = temp_workspace_dir();
    let events_dir = root_dir.join("events");
    fs::create_dir_all(&events_dir).expect("create events dir");
    let file_path = events_dir.join("phase5.txt");
    fs::write(&file_path, "").expect("create placeholder file");
    let uri = canonical_uri(&file_path);
    let text = "country_event = { id = test.1 }\ncountry_event = { id = caller.1 trigger = { is_year = tomorrow } immediate = { country_event = { id = test.1 } } }\n";
    let reference_column = text.lines().nth(1).unwrap().find("test.1").unwrap() + 1;
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"eu4","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":19}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":reference_column}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/definition","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":reference_column}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"textDocument/references","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":reference_column},"context":{"includeDeclaration":true}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":uri}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"workspace/symbol","params":{"query":"test"}}),
        json!({"jsonrpc":"2.0","id":9,"method":"textDocument/prepareRename","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":reference_column}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/rename","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":reference_column},"newName":"renamed.1"}}),
        json!({"jsonrpc":"2.0","id":8,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("syntax-only server should initialize");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport should finish");
    let responses = decode_frames(&output);
    let completion = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("completion response");
    assert!(
        completion["result"]["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    );
    assert!(
        responses
            .iter()
            .find(|value| value["id"] == 3)
            .is_some_and(|value| value["result"]["contents"].is_object())
    );
    let definition = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("definition");
    assert_eq!(definition["result"].as_array().map(Vec::len), Some(1));
    assert_eq!(definition["result"][0]["range"]["start"]["line"], 0);
    assert_eq!(definition["result"][0]["range"]["start"]["character"], 23);
    assert_eq!(definition["result"][0]["range"]["end"]["character"], 29);
    assert_eq!(
        responses
            .iter()
            .find(|value| value["id"] == 5)
            .expect("references")["result"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    // Declared event instances contribute document symbols through IR bindings.
    assert!(
        responses
            .iter()
            .find(|value| value["id"] == 6)
            .expect("document symbols")["result"]
            .as_array()
            .is_some_and(|symbols| !symbols.is_empty())
    );
    assert_eq!(
        responses
            .iter()
            .find(|value| value["id"] == 7)
            .expect("workspace symbols")["result"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    let prepare = responses
        .iter()
        .find(|value| value["id"] == 9)
        .expect("prepare rename");
    assert_eq!(prepare["result"]["placeholder"], "test.1");
    let rename = responses
        .iter()
        .find(|value| value["id"] == 10)
        .expect("rename");
    assert_eq!(
        rename["result"]["changes"][uri.clone()]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert!(
        rename["result"]["changes"][uri.clone()]
            .as_array()
            .is_some_and(|edits| { edits.iter().all(|edit| edit["newText"] == "renamed.1") })
    );
    let diagnostics = responses
        .iter()
        .find(|value| {
            value["method"] == "textDocument/publishDiagnostics"
                && value["params"]["uri"].as_str() == Some(uri.as_str())
                && value["params"]["diagnostics"]
                    .as_array()
                    .is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| item["code"] == "value.invalid-number")
                    })
        })
        .expect("diagnostic notification");
    assert!(
        diagnostics["params"]["diagnostics"]
            .as_array()
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["code"] == "value.invalid-number")
            })
    );

    let _: CompletionResponse = typed_result(&responses, 2);
    let _: Hover = typed_result(&responses, 3);
    let _: Vec<Location> = typed_result(&responses, 4);
    let _: Vec<Location> = typed_result(&responses, 5);
    let _: Vec<DocumentSymbol> = typed_result(&responses, 6);
    let _: Vec<SymbolInformation> = typed_result(&responses, 7);
    let _: PrepareRenameResponse = typed_result(&responses, 9);
    let _: WorkspaceEdit = typed_result(&responses, 10);
    let _: Vec<Diagnostic> = serde_json::from_value(diagnostics["params"]["diagnostics"].clone())
        .expect("diagnostic notification should use the standard LSP shape");
    fs::remove_dir_all(root_dir).expect("cleanup");
}

#[test]
fn scope_inlay_hints_are_not_advertised_or_supported() {
    let (root, root_uri) = temp_workspace_dir();
    let uri = format!("{root_uri}/events/inlay.txt");
    let text = "country_event = { immediate = { capital_scope = { add_base_tax = 1 } } }\n";
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri.clone(),"languageId":"eu4","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri.clone()},"range":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let initialize = responses
        .iter()
        .find(|value| value["id"] == 1)
        .expect("initialize response");
    assert!(
        initialize["result"]["capabilities"]
            .get("inlayHintProvider")
            .is_none()
    );
    let response = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("unsupported inlay hint response");
    assert_eq!(response["error"]["code"], json!(crate::METHOD_NOT_FOUND));
    assert!(response.get("result").is_none());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
#[expect(clippy::mutable_key_type)]
fn code_actions_expose_rule_backed_enum_suggestions() {
    let (root, root_uri) = temp_workspace_dir();
    let uri = format!("{root_uri}/map/terrain.txt");
    let text = "categories = { demo = { type = foresst } }\n";
    let cursor = text.find("foresst").unwrap();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri.clone(),"languageId":"eu4","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/codeAction","params":{"textDocument":{"uri":uri.clone()},"range":{"start":{"line":0,"character":cursor},"end":{"line":0,"character":cursor+7}},"context":{"diagnostics":[],"only":["quickfix"]}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let initialize = responses
        .iter()
        .find(|value| value["id"] == 1)
        .expect("initialize response");
    assert_eq!(
        initialize["result"]["capabilities"]["codeActionProvider"]["codeActionKinds"],
        json!(["quickfix", "source.fixAll.paradoxcode"])
    );

    let actions: CodeActionResponse = typed_result(&responses, 2);
    assert_eq!(actions.len(), 1);
    let CodeActionOrCommand::CodeAction(action) = &actions[0] else {
        panic!("expected a code action");
    };
    assert_eq!(action.title, "Did you mean 'forest'?");
    assert_eq!(action.kind, Some(lsp_types::CodeActionKind::QUICKFIX));
    let edit = action.edit.as_ref().expect("quick fix edit");
    let changes = edit.changes.as_ref().expect("text edit changes");
    let edits = changes.get(&uri.parse().expect("URI")).expect("URI edits");
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].new_text, "\"forest\"");
    assert_eq!(edits[0].range.start.line, 0);
    assert_eq!(
        edits[0].range.start.character as usize,
        text.find("foresst").unwrap()
    );
    assert_eq!(
        edits[0].range.end.character as usize,
        text.find("foresst").unwrap() + "foresst".len()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn snippet_placeholders_are_stripped_for_plain_text_fallbacks() {
    assert_eq!(
        strip_snippet_placeholders("name = {\n    $0\n}", ""),
        "name = {\n}"
    );
    assert_eq!(
        strip_snippet_placeholders(
            "apply = {\n    amount = $1\n    optional = $2\n    $0\n}",
            ""
        ),
        "apply = {\n    amount = \n    optional = \n}"
    );
    assert_eq!(strip_snippet_placeholders("plain", ""), "plain");
    // The absolute line indent is re-applied to continuation lines so a plain-text edit that
    // starts at column 0 still produces an aligned block skeleton.
    assert_eq!(
        strip_snippet_placeholders("apply = {\n\t$0\n}", "\t\t"),
        "apply = {\n\t\t}"
    );
    assert_eq!(
        strip_snippet_placeholders("apply = {\n\tamount = $1\n\t$0\n}", "\t"),
        "apply = {\n\t\tamount = \n\t}"
    );
}

#[test]
fn initialize_reports_stages_via_log_message_and_work_done_progress() {
    let (root, root_uri) = temp_workspace_dir();
    let run = |capabilities: Value| {
        let input = frames([
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri.clone(),"name":"test"}],"capabilities":capabilities}}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ]);
        let mut output = Vec::new();
        let mut server = eu4_server(InitializeOptions)
            .expect("embedded rules")
            .with_startup_log(vec!["startup: first-party rules already loaded".to_owned()]);
        server
            .run_transport(Cursor::new(input), &mut output)
            .expect("transport");
        decode_frames(&output)
    };
    let responses = run(json!({"window":{"workDoneProgress":true}}));
    let logs = responses
        .iter()
        .filter(|value| value["method"] == "window/logMessage")
        .collect::<Vec<_>>();
    assert!(
        logs.iter().any(|log| {
            log["params"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("pdc initializing"))
        }),
        "initialize must log its start; got {logs:?}"
    );
    assert!(
        logs.iter().any(|log| {
            log["params"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("Initialization finished"))
        }),
        "initialize must log its completion; got {logs:?}"
    );
    for expected in [
        "startup: first-party rules already loaded",
        "initialize request accepted:",
        "Initialization phase: resolving editor configuration and source roots",
        "Initialization phase: scheduling background scan",
        "Workspace scan finished",
        "Source-root watcher registration prepared",
    ] {
        assert!(
            logs.iter().any(|log| {
                log["params"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(expected))
            }),
            "initialize log trail must include {expected:?}; got {logs:?}"
        );
    }
    let progress = responses
        .iter()
        .filter(|value| value["method"] == "$/progress")
        .collect::<Vec<_>>();
    let begin = progress
        .iter()
        .find(|value| value["params"]["value"]["kind"] == "begin")
        .expect("progress begin");
    assert_eq!(begin["params"]["value"]["message"], "Starting pdc…");
    assert_eq!(begin["params"]["value"]["title"], "ParadoxCode");
    let end = progress
        .iter()
        .find(|value| value["params"]["value"]["kind"] == "end")
        .expect("progress end");
    assert!(
        end["params"]["value"]["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Ready —")),
        "progress end must announce readiness: {:?}",
        end["params"]["value"]["message"]
    );
    // The create request must precede the begin report on the wire.
    let create_index = responses
        .iter()
        .position(|value| value["method"] == "window/workDoneProgress/create")
        .expect("create request");
    let begin_index = responses
        .iter()
        .position(|value| {
            value["method"] == "$/progress" && value["params"]["value"]["kind"] == "begin"
        })
        .expect("begin report");
    assert!(create_index < begin_index, "create must precede begin");

    // Without the window.workDoneProgress capability no $/progress is sent, but
    // the detailed window/logMessage trail must still reach the client.
    let plain = run(json!({}));
    assert!(
        !plain.iter().any(|value| value["method"] == "$/progress"),
        "no work-done-progress without the client capability"
    );
    assert!(
        plain
            .iter()
            .any(|value| value["method"] == "window/logMessage"),
        "log trail must be sent even without progress capability"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

mod search;

mod diagnostics;
mod editing;

mod previews;

mod tokens;
