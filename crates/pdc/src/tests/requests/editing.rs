use super::*;

#[test]
fn localisation_prose_does_not_publish_diagnostics_or_completion() {
    let (root, root_uri) = temp_workspace_dir();
    let localisation = root.join("localisation");
    fs::create_dir_all(&localisation).expect("create localisation directory");
    let file = localisation.join("quiet_l_english.yml");
    fs::write(&file, "").expect("create localisation file");
    let uri = canonical_uri(&file);
    let text = "l_english:\nplain text without localisation syntax\n";
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"localisation","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":5}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let completion = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("completion response");
    assert!(
        completion["result"]["items"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "localisation completion must be empty: {completion}"
    );
    let diagnostics = responses
        .iter()
        .find(|value| {
            value["method"] == "textDocument/publishDiagnostics"
                && value["params"]["uri"].as_str() == Some(uri.as_str())
        })
        .expect("diagnostic notification");
    assert!(
        diagnostics["params"]["diagnostics"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "localisation diagnostics must be empty: {diagnostics}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn memory_transport_negotiates_completion_snippet_support() {
    let (root_dir, root_uri) = temp_workspace_dir();
    let effects_dir = root_dir.join("common/scripted_effects");
    fs::create_dir_all(&effects_dir).expect("create scripted effects directory");
    fs::write(
        effects_dir.join("00_test.txt"),
        "apply = { value = $amount$ }\n",
    )
    .expect("scripted effect definition");
    let events_dir = root_dir.join("events");
    fs::create_dir_all(&events_dir).expect("create events dir");
    let file_path = events_dir.join("snippet-use.txt");
    fs::write(&file_path, "").expect("create placeholder file");
    let uri = canonical_uri(&file_path);
    let text = "country_event = { immediate = { ap";
    let run = |capabilities: Value| {
        let input = frames([
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri.clone(),"name":"test"}],"capabilities":capabilities}}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri.clone(),"languageId":"eu4","version":1,"text":text}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri.clone()},"position":{"line":0,"character":33}}}),
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ]);
        let mut output = Vec::new();
        let mut server = eu4_server(InitializeOptions).expect("embedded rules");
        server
            .run_transport(Cursor::new(input), &mut output)
            .expect("transport");
        decode_frames(&output)
    };
    let initialize =
        run(json!({"textDocument":{"completion":{"completionItem":{"snippetSupport":true}}}}));
    let capabilities = initialize
        .iter()
        .find(|value| value["id"] == 1)
        .expect("initialize response");
    assert_eq!(
        capabilities["result"]["capabilities"]["completionProvider"]["resolveProvider"],
        true
    );
    let snippet_items = initialize
        .iter()
        .find(|value| value["id"] == 2)
        .expect("snippet completion");
    let apply = snippet_items["result"]["items"]
        .as_array()
        .expect("completion items")
        .iter()
        .find(|item| item["label"] == "apply")
        .expect("scripted effect item");
    assert_eq!(apply["insertText"], "apply = {\n\tamount = $0\n}");
    assert_eq!(apply["insertTextFormat"], 2, "snippet format");

    let no_snippet = run(json!({}));
    let plain_items = no_snippet
        .iter()
        .find(|value| value["id"] == 2)
        .expect("plain completion");
    let apply = plain_items["result"]["items"]
        .as_array()
        .expect("completion items")
        .iter()
        .find(|item| item["label"] == "apply")
        .expect("scripted effect item");
    assert_eq!(apply["insertText"], "apply = {\n\tamount = \n}");
    assert_eq!(apply["insertTextFormat"], 1, "plain text fallback");
    assert!(
        apply["insertText"]
            .as_str()
            .is_some_and(|text| !text.contains('$')),
        "plain text fallback must not contain snippet placeholders"
    );
    fs::remove_dir_all(root_dir).expect("cleanup");
}

#[test]
fn completion_and_resolve_use_the_preferred_documentation_format() {
    let (root, root_uri) = temp_workspace_dir();
    let hooks = root.join("common/on_actions");
    fs::create_dir_all(&hooks).unwrap();
    let path = hooks.join("notes.txt");
    fs::write(&path, "on_cawa").unwrap();
    let uri = canonical_uri(&path);
    let request = |formats: Value, method: &str, params: Value| {
        let input = frames([
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "workspaceFolders":[{"uri":root_uri,"name":"test"}],
                "capabilities":{"textDocument":{"completion":{"completionItem":{"documentationFormat":formats}}}}
            }}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
                "uri":uri,"languageId":"eu4","version":1,"text":"on_cawa"
            }}}),
            json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}),
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ]);
        let mut output = Vec::new();
        let mut server = eu4_server(InitializeOptions).unwrap();
        server
            .run_transport(Cursor::new(input), &mut output)
            .unwrap();
        decode_frames(&output)
            .into_iter()
            .find(|r| r["id"] == 2)
            .unwrap()["result"]
            .clone()
    };
    let params = json!({"textDocument":{"uri":uri},"position":{"line":0,"character":7}});
    for (formats, markdown) in [
        (json!(["markdown", "plaintext"]), true),
        (json!(["plaintext", "markdown"]), false),
    ] {
        let result = request(formats.clone(), "textDocument/completion", params.clone());
        let mut item = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == "on_cawa_raised")
            .unwrap()
            .clone();
        let doc = item
            .as_object_mut()
            .unwrap()
            .remove("documentation")
            .unwrap();
        let text = if markdown {
            assert_eq!(doc["kind"], "markdown");
            &doc["value"]
        } else {
            &doc
        };
        assert!(text.as_str().unwrap().contains("recruitment province"));
        let resolved = request(formats, "completionItem/resolve", item);
        assert_eq!(resolved["documentation"], doc);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn memory_transport_resolves_completion_items_by_data() {
    let (root_dir, root_uri) = temp_workspace_dir();
    let events_dir = root_dir.join("events");
    fs::create_dir_all(&events_dir).expect("create events dir");
    let file_path = events_dir.join("resolve-completion.txt");
    fs::write(&file_path, "").expect("create placeholder file");
    let uri = canonical_uri(&file_path);
    let text = concat!(
        "country_event = {\n",
        "  mean_time_to_happen = {\n",
        "    modifier = {\n",
        "       # factor not assigned yet\n",
        "      \n",
        "      always = maybe\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"eu4","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":4,"character":6}}}),
        json!({"jsonrpc":"2.0","id":8,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let completion = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("completion response");
    let factor = completion["result"]["items"]
        .as_array()
        .expect("completion items")
        .iter()
        .find(|item| item["label"] == "factor")
        .expect("rule item");
    let data = factor["data"].as_str().expect("resolve data");
    assert!(
        data.starts_with("ir-field:"),
        "rule-backed items must carry a rule id: {data}"
    );

    let mut resolve_input = Vec::new();
    resolve_input.extend(frame(json!({
        "jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}
    })));
    resolve_input.extend(frame(
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ));
    resolve_input.extend(frame(json!({
        "jsonrpc":"2.0","id":3,"method":"completionItem/resolve",
        "params": factor.clone()
    })));
    resolve_input.extend(frame(
        json!({"jsonrpc":"2.0","id":9,"method":"shutdown","params":{}}),
    ));
    resolve_input.extend(frame(json!({"jsonrpc":"2.0","method":"exit"})));
    let mut resolve_output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(resolve_input), &mut resolve_output)
        .expect("transport");
    let resolve_responses = decode_frames(&resolve_output);
    let resolved = resolve_responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("resolve response");
    assert_eq!(resolved["result"]["label"], "factor");
    let _: CompletionItem = serde_json::from_value(resolved["result"].clone())
        .expect("resolve response must be a standard CompletionItem");
    fs::remove_dir_all(root_dir).expect("cleanup");
}

#[test]
fn memory_transport_formats_safe_text_and_refuses_recovered_syntax() {
    let valid_uri = "file:///tmp/missions/format-valid.txt";
    let unsafe_uri = "file:///tmp/format-unsafe.txt";
    let special_uri = "file:///tmp/format-encoded.TXT";
    let source = r#"root={task={name="汉😀" required_missions={a b a} effect="if={x=yes y=yes}"}}"#;
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":"file:///tmp","name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":valid_uri,"languageId":"eu4","version":1,"text":source}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/formatting","params":{"textDocument":{"uri":valid_uri},"options":{"tabSize":2,"insertSpaces":true}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":unsafe_uri,"languageId":"eu4","version":1,"text":"country_event = {"}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/formatting","params":{"textDocument":{"uri":unsafe_uri},"options":{"tabSize":4,"insertSpaces":true}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":special_uri,"languageId":"eu4","version":1,"text":"root={name=\"\u{10}-N\"}"}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/formatting","params":{"textDocument":{"uri":special_uri},"options":{"tabSize":4,"insertSpaces":true}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("server");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let edits = typed_result::<Vec<lsp_types::TextEdit>>(&responses, 2);
    let line_index = LineIndex::new(source);
    let mut formatted = source.to_owned();
    for edit in edits.iter().rev() {
        let start = line_index
            .offset(
                source,
                Position::new(edit.range.start.line, edit.range.start.character),
            )
            .expect("format edit start");
        let end = line_index
            .offset(
                source,
                Position::new(edit.range.end.line, edit.range.end.character),
            )
            .expect("format edit end");
        formatted.replace_range(start as usize..end as usize, &edit.new_text);
    }
    assert_eq!(
        formatted,
        concat!(
            "ROOT = {\n\ttask = {\n\t\tname = \"汉😀\"\n",
            "\t\trequired_missions = {\n\t\t\ta\n\t\t\tb\n\t\t\ta\n\t\t}\n",
            "\t\teffect = \"\n\t\t\tif = {\n\t\t\t\tx = yes\n\t\t\t\ty = yes\n\t\t\t}\n",
            "\t\t\"\n\t}\n}\n",
        )
    );
    let unsafe_edits = typed_result::<Vec<lsp_types::TextEdit>>(&responses, 3);
    assert!(unsafe_edits.is_empty());
    assert!(typed_result::<Vec<lsp_types::TextEdit>>(&responses, 4).is_empty());
}

#[test]
fn lua_define_diagnostics_are_available_on_disk_and_in_memory_without_formatting_lua() {
    let (root, root_uri) = temp_workspace_dir();
    fs::create_dir_all(root.join("common/defines")).unwrap();
    let path = "common/defines/probe.lua";
    let text = "NDefines.NGame.AGE_USHER_IN_TIME = false\n";
    fs::write(root.join(path), text).unwrap();
    let uri = canonical_uri(&root.join(path));
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{},"initializationOptions":{"modDirectory":"."}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/workspaceDiagnostics","params":{"limit":32,"parser":"lua-table"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/textDiagnostics","params":{"files":[{"path":path,"text":text}]}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"lua","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/formatting","params":{"textDocument":{"uri":uri},"options":{"tabSize":4,"insertSpaces":true}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    eu4_server(InitializeOptions)
        .unwrap()
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    let responses = decode_frames(&output);
    let result = |id: u64| &responses.iter().find(|r| r["id"] == id).unwrap()["result"];
    assert_eq!(result(2)["total"], 1, "{responses:?}");
    let disk = &result(2)["items"][0]["diagnostics"];
    assert_eq!(disk[0]["code"], "value.invalid-number", "{responses:?}");
    assert_eq!(disk, &result(3)[0]["diagnostics"]);
    assert_eq!(result(4), &json!([]));
    fs::remove_dir_all(root).expect("cleanup");
}
