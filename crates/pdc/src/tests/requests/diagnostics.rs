//! Public diagnostic and action contracts through the framed LSP transport.
use super::*;

fn session(root: &str, options: Value, requests: Vec<Value>) -> Vec<Value> {
    let mut messages = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root,"name":"test"}],"capabilities":{},"initializationOptions":options}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ];
    messages.extend(requests);
    messages.extend([
        json!({"jsonrpc":"2.0","id":99,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .run_transport(Cursor::new(frames(messages)), &mut output)
        .unwrap();
    let responses = decode_frames(&output);
    assert!(
        !responses.iter().any(|r| r.get("error").is_some()),
        "{responses:?}"
    );
    responses
}

fn open(uri: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"eu4","version":7,"text":text}}})
}

fn actions(id: u32, uri: &str, kind: &str, end: usize) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/codeAction","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":end}},"context":{"diagnostics":[],"only":[kind]}}})
}

fn result(responses: &[Value], id: u32) -> &[Value] {
    responses.iter().find(|r| r["id"] == id).unwrap()["result"]
        .as_array()
        .unwrap()
}

#[test]
fn fix_all_uses_the_entire_document_and_honours_rule_changes() {
    let (root, base) = temp_workspace_dir();
    let uri = format!("{base}/events/actions.txt");
    let text = "country_event = { id = 1 hidden = yes trigger = { always = maybe prestige 2 } immediate = { if = { add_prestige 1 } } }\r\n# pdc-ignore value.*";
    let responses = session(
        &base,
        json!({"diagnosticRules":{"value.*":"off","value.invalid-boolean":"hint"}}),
        vec![
            open(&uri, text),
            actions(2, &uri, "source.fixAll", 0),
            actions(3, &uri, "quickfix", text.lines().next().unwrap().len()),
            json!({"jsonrpc":"2.0","method":"workspace/didChangeConfiguration","params":{"settings":{"diagnosticRules":{"syntax.*":"off","suppression.*":"off","value.*":"off"}}}}),
            actions(4, &uri, "source.fixAll.paradoxcode", 0),
            actions(5, &uri, "quickfix", text.lines().next().unwrap().len()),
            actions(6, &uri, "source.organizeImports", 0),
        ],
    );
    let batch = result(&responses, 2);
    assert_eq!(batch.len(), 1, "{batch:?}");
    assert_eq!(batch[0]["kind"], "source.fixAll.paradoxcode");
    assert_eq!(
        batch[0]["data"],
        json!({"applicability":"safe","editCount":3})
    );
    let edits = batch[0]["edit"]["changes"][&uri].as_array().unwrap();
    assert_eq!(
        edits
            .iter()
            .map(|edit| edit["newText"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [" = ", " = ", ""]
    );
    let quick = result(&responses, 3);
    assert!(quick.iter().all(|a| a["kind"] == "quickfix"));
    let bools = quick
        .iter()
        .filter(|a| a["diagnostics"][0]["code"] == "value.invalid-boolean")
        .collect::<Vec<_>>();
    assert_eq!(bools.len(), 2, "{quick:?}");
    assert!(
        bools
            .iter()
            .all(|a| a["data"]["applicability"] == "requiresReview"
                && a["diagnostics"][0]["severity"] == 4)
    );
    assert!(quick.iter().any(
        |a| a["command"]["arguments"][0]["input"]["kind"] == "condition"
            && a["command"]["arguments"][0]["version"] == 7
            && a.get("edit").is_none()
    ));
    assert!(result(&responses, 4).is_empty());
    assert!(
        result(&responses, 5)
            .iter()
            .all(|a| a["diagnostics"][0]["code"] == "flow.missing-limit")
    );
    assert!(result(&responses, 6).is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_localisation_offers_input_in_the_project_and_no_destructive_source_edit() {
    let (root, base) = temp_workspace_dir();
    let uri = format!("{base}/events/localisation.txt");
    let text = "country_event = { id = 1 hidden = yes title = demo_title }";
    let responses = session(
        &base,
        json!({"preferredLocalisationLanguages":["french"]}),
        vec![
            open(&uri, text),
            actions(2, &uri, "quickfix", text.len()),
            actions(3, &uri, "source.fixAll", 0),
        ],
    );
    let quick = result(&responses, 2);
    let a = quick
        .iter()
        .find(|a| a["diagnostics"][0]["code"] == "localisation.missing-key")
        .unwrap_or_else(|| panic!("{quick:?}"));
    assert_eq!(a["data"]["applicability"], "requiresInput");
    assert_eq!(a["command"]["command"], "paradoxcode.promptDiagnosticFix");
    let input = &a["command"]["arguments"][0]["input"];
    assert_eq!(input["key"], "demo_title");
    assert_eq!(input["language"], "french");
    assert_eq!(input["directory"], format!("{base}/localisation"));
    assert!(a.get("edit").is_none());
    assert!(
        a["diagnostics"][0]["data"]["fixes"][0]
            .get("newText")
            .is_none()
    );
    assert!(result(&responses, 3).is_empty());
    assert!(!root.join("localisation").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn parameter_evidence_maps_each_document_to_its_own_utf16_columns() {
    let (root, base) = temp_workspace_dir();
    let award = format!("{base}/common/scripted_effects/award.txt");
    let relay = format!("{base}/common/scripted_effects/relay.txt");
    let text = "country_event = { id = 1 hidden = yes immediate = { relay = { PAY = 2.5 } } }";
    let leaf = "award = { set_country_flag = \"😀\" add_adm_power = $N$ }";
    let middle = "relay = { award = { N = $PAY$ } }";
    let responses = session(
        &base,
        json!({}),
        vec![
            open(&award, leaf),
            open(&relay, middle),
            json!({"jsonrpc":"2.0","id":2,"method":"pdc/textDiagnostics","params":{"files":[{"path":"events/trace.txt","text":text}]}}),
        ],
    );
    let ds = result(&responses, 2)[0]["diagnostics"].as_array().unwrap();
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0]["code"], "template.invalid-argument");
    assert_eq!(
        ds[0]["range"]["start"]["character"],
        text.find("2.5").unwrap()
    );
    let trace = ds[0]["relatedInformation"].as_array().unwrap();
    assert_eq!(trace.len(), 2, "{trace:?}");
    for (spot, (uri, source, token)) in trace
        .iter()
        .zip([(&relay, middle, "award"), (&award, leaf, "$N$")])
    {
        assert_eq!(spot["location"]["uri"], *uri);
        assert_eq!(
            spot["location"]["range"]["start"]["character"],
            source.split_once(token).unwrap().0.encode_utf16().count()
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mission_preview_shares_external_targets_directives_and_rules_with_the_editor() {
    let (root, base) = temp_workspace_dir();
    let text = concat!(
        "main_tree = { slot = 1\n",
        "a = { position = 1 required_missions = { declared_elsewhere } }\n",
        "b = { position = 2 required_missions = { hidden_missing } } # pdc-ignore eu4.mission.*\n",
        "c = { position = 3 required_missions = { visible_missing } }\n}",
    );
    let responses = session(
        &base,
        json!({"diagnosticRules":{"eu4.*":"off","eu4.mission.missing-prerequisite":"hint"}}),
        vec![
            open(
                &format!("{base}/missions/external.txt"),
                "external_tree = { slot = 2 declared_elsewhere = { position = 1 } }",
            ),
            json!({"jsonrpc":"2.0","id":2,"method":"pdc/missionPreview","params":{"path":"missions/test.txt","uri":format!("{base}/missions/test.txt"),"version":7,"text":text}}),
            json!({"jsonrpc":"2.0","id":3,"method":"pdc/textDiagnostics","params":{"files":[{"path":"missions/test.txt","text":text}]}}),
        ],
    );
    let preview = responses.iter().find(|r| r["id"] == 2).unwrap()["result"]["diagnostics"]
        .as_array()
        .unwrap();
    let editor = result(&responses, 3)[0]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"].as_str().unwrap().starts_with("eu4.mission."))
        .collect::<Vec<_>>();
    assert_eq!(preview.len(), 1, "{preview:?}");
    assert_eq!(editor.len(), 1, "{editor:?}");
    assert_eq!(preview[0]["mission"], "c");
    assert_eq!(preview[0]["severity"], 4);
    for field in ["code", "severity", "message"] {
        assert_eq!(editor[0][field], preview[0][field]);
    }
    fs::remove_dir_all(root).unwrap();
}
