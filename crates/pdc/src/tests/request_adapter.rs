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
fn classify_paths_uses_profile_whitelist_and_diagnostic_parser_categories() {
    let (root, root_uri) = temp_workspace_dir();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/classifyPaths","params":{"paths":["events/test.txt","localisation/test_l_english.yml","ThirdPartyLicenses.txt","interface/test.gui","map/default.map","common/defines.lua","common/defines/patch.lua","common/other.lua","music/song.lua","map/test.map","localisation/test.yaml"]}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let classified = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("classification response");
    assert_eq!(
        classified["result"],
        json!([
            "events/test.txt",
            "localisation/test_l_english.yml",
            "interface/test.gui",
            "map/default.map",
            "common/defines.lua",
            "common/defines/patch.lua"
        ])
    );
    fs::remove_dir_all(root).expect("cleanup");
}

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
    assert!(
        files[0]["diagnostics"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["code"] == "InvalidValue"))
    );
    assert_eq!(files[1]["path"], "events/valid.txt");
    assert!(files[1]["diagnostics"].is_array());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn rule_search_matches_semantic_rules_with_bounded_results() {
    let (root, root_uri) = temp_workspace_dir();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/ruleSearch","params":{"key":"add_army_tradition"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/ruleSearch","params":{"context":"effect","scope":"country","limit":3}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/ruleSearch","params":{}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/ruleSearch","params":{"key":"army","limit":0}}),
        json!({"jsonrpc":"2.0","id":6,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let exact = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("exact key search response");
    let rules = exact["result"]["rules"].as_array().expect("rule entries");
    assert!(
        rules
            .iter()
            .any(|rule| rule["key"] == "add_army_tradition" && rule["context"] == "effect"),
        "expected the add_army_tradition effect rule: {exact}"
    );
    for rule in rules {
        assert!(
            rule["key"]
                .as_str()
                .is_some_and(|key| key.contains("add_army_tradition"))
        );
        assert!(rule["id"].as_str().is_some());
        assert!(rule["shape"].as_str().is_some());
        assert!(rule["allowedScopes"].is_array());
    }

    let bounded = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("bounded search response");
    let entries = bounded["result"]["rules"]
        .as_array()
        .expect("bounded entries");
    assert_eq!(entries.len(), 3);
    assert_eq!(bounded["result"]["truncated"], json!(true));
    for entry in entries {
        assert!(
            entry["context"]
                .as_str()
                .is_some_and(|context| context.to_ascii_lowercase().starts_with("effect"))
        );
        let scopes = entry["allowedScopes"].as_array().expect("allowed scopes");
        assert!(scopes.is_empty() || scopes.iter().any(|scope| scope == "country"));
    }

    let unfiltered = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("unfiltered search response");
    assert_eq!(unfiltered["error"]["code"], json!(INVALID_PARAMS));

    let zero_limit = responses
        .iter()
        .find(|value| value["id"] == 5)
        .expect("zero-limit search response");
    assert_eq!(zero_limit["error"]["code"], json!(INVALID_PARAMS));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_search_matches_indexed_keys_and_values() {
    let (root, root_uri) = temp_workspace_dir();
    let localisation = root.join("localisation");
    fs::create_dir_all(&localisation).expect("create localisation directory");
    fs::write(
        localisation.join("search_l_english.yml"),
        "l_english:\n search_greeting:0 \"Hello traveler\"\n search_farewell:0 \"Goodbye\"\n",
    )
    .expect("write localisation file");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/localisationSearch","params":{"key":"search_greet"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/localisationSearch","params":{"text":"goodbye"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/localisationSearch","params":{"key":"search_","text":"hello"}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/localisationSearch","params":{"key":"search","limit":1}}),
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/localisationSearch","params":{"key":"missing_key_xyz"}}),
        json!({"jsonrpc":"2.0","id":7,"method":"pdc/localisationSearch","params":{}}),
        json!({"jsonrpc":"2.0","id":8,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let by_key = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("key search response");
    let hits = by_key["result"]["hits"]
        .as_array()
        .expect("key search hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["key"], "search_greeting");
    assert_eq!(hits[0]["value"], "Hello traveler");
    assert_eq!(hits[0]["language"], "l_english");
    assert!(
        hits[0]["file"]
            .as_str()
            .is_some_and(|file| file.ends_with("search_l_english.yml"))
    );
    assert_eq!(by_key["result"]["truncated"], json!(false));

    let by_value = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("value search response");
    let hits = by_value["result"]["hits"]
        .as_array()
        .expect("value search hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["key"], "search_farewell");
    assert_eq!(hits[0]["value"], "Goodbye");

    let combined = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("combined search response");
    let hits = combined["result"]["hits"]
        .as_array()
        .expect("combined hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["key"], "search_greeting");

    let limited = responses
        .iter()
        .find(|value| value["id"] == 5)
        .expect("limited search response");
    assert_eq!(
        limited["result"]["hits"]
            .as_array()
            .expect("limited hits")
            .len(),
        1
    );
    assert_eq!(limited["result"]["truncated"], json!(true));

    let empty = responses
        .iter()
        .find(|value| value["id"] == 6)
        .expect("empty search response");
    assert_eq!(
        empty["result"]["hits"]
            .as_array()
            .expect("empty hits")
            .len(),
        0
    );
    assert_eq!(empty["result"]["truncated"], json!(false));

    let unfiltered = responses
        .iter()
        .find(|value| value["id"] == 7)
        .expect("unfiltered search response");
    assert_eq!(unfiltered["error"]["code"], json!(INVALID_PARAMS));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_search_key_match_modes_address_exact_and_prefix() {
    let (root, root_uri) = temp_workspace_dir();
    let localisation = root.join("localisation");
    fs::create_dir_all(&localisation).expect("create localisation directory");
    fs::write(
        localisation.join("modes_l_english.yml"),
        "l_english:\n modes.1.t:0 \"Title\"\n modes.1.d:0 \"Description\"\n modes.2.t:0 \"Other\"\n",
    )
    .expect("write localisation file");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/localisationSearch","params":{"key":"modes.1.t","keyMatch":"exact"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/localisationSearch","params":{"key":"modes.1","keyMatch":"exact"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/localisationSearch","params":{"key":"modes.1.","keyMatch":"prefix"}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/localisationSearch","params":{"key":"MODES.1.T","keyMatch":"exact"}}),
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/localisationSearch","params":{"key":"modes.1.t","keyMatch":"glob"}}),
        json!({"jsonrpc":"2.0","id":7,"method":"pdc/localisationSearch","params":{"key":"modes","limit":1}}),
        json!({"jsonrpc":"2.0","id":8,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let exact_hit = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("exact hit response");
    let hits = exact_hit["result"]["hits"].as_array().expect("exact hits");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["key"], "modes.1.t");
    assert_eq!(hits[0]["value"], "Title");

    let exact_miss = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("exact miss response");
    assert_eq!(
        exact_miss["result"]["hits"]
            .as_array()
            .expect("exact miss hits")
            .len(),
        0
    );

    let prefix = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("prefix response");
    let hits = prefix["result"]["hits"].as_array().expect("prefix hits");
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|hit| {
        hit["key"]
            .as_str()
            .is_some_and(|key| key.starts_with("modes.1."))
    }));
    assert_eq!(prefix["result"]["truncated"], json!(false));

    let case_insensitive = responses
        .iter()
        .find(|value| value["id"] == 5)
        .expect("case-insensitive exact response");
    assert_eq!(
        case_insensitive["result"]["hits"]
            .as_array()
            .expect("case-insensitive hits")
            .len(),
        1
    );

    let invalid_mode = responses
        .iter()
        .find(|value| value["id"] == 6)
        .expect("invalid key match response");
    assert_eq!(invalid_mode["error"]["code"], json!(INVALID_PARAMS));

    let default_substring = responses
        .iter()
        .find(|value| value["id"] == 7)
        .expect("default substring response");
    assert_eq!(default_substring["result"]["truncated"], json!(true));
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
fn symbol_search_finds_script_symbols_and_excludes_localisation_zone() {
    let (root, root_uri) = temp_workspace_dir();
    write_query_symbol_fixture(&root);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/symbolSearch","params":{"query":"query_sym"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/symbolSearch","params":{"query":"   "}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/symbolSearch","params":{"query":"query","limit":0}}),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let search = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("symbol search response");
    let symbols = search["result"]["symbols"].as_array().expect("symbols");
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol["name"] == "query_sym.1" && symbol["kind"] == "event"),
        "expected the fixture event symbol: {search}"
    );
    for symbol in symbols {
        assert_ne!(
            symbol["kind"], "localisation",
            "localisation definitions must stay outside symbol search: {search}"
        );
        assert!(symbol["uri"].as_str().is_some());
        assert!(symbol["line"].as_u64().is_some());
    }

    let blank = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("blank query response");
    assert_eq!(blank["error"]["code"], json!(INVALID_PARAMS));

    let zero_limit = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("zero-limit response");
    assert_eq!(zero_limit["error"]["code"], json!(INVALID_PARAMS));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn symbol_references_resolves_names_without_a_position() {
    let (root, root_uri) = temp_workspace_dir();
    write_query_symbol_fixture(&root);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/symbolReferences","params":{"name":"query_shared_effect"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/symbolReferences","params":{"name":"query_sym.1"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/symbolReferences","params":{"name":"query_dual_name"}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/symbolReferences","params":{"name":"query_sym.1","kind":"scripted_effect"}}),
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/symbolReferences","params":{"name":"does_not_exist_anywhere"}}),
        json!({"jsonrpc":"2.0","id":7,"method":"pdc/symbolReferences","params":{"name":"  "}}),
        json!({"jsonrpc":"2.0","id":8,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let by_name = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("name-driven references response");
    assert_eq!(by_name["result"]["matched"], json!(true), "{by_name}");
    assert_eq!(
        by_name["result"]["symbol"]["name"],
        "query_shared_effect".to_string()
    );
    assert_eq!(
        by_name["result"]["symbol"]["kind"],
        "scripted_effect".to_string()
    );
    assert!(
        by_name["result"]["symbol"]["definition"]["line"]
            .as_u64()
            .is_some(),
        "definition carries a 1-based line: {by_name}"
    );
    let references = by_name["result"]["references"]
        .as_array()
        .expect("references");
    assert!(
        references.iter().any(|reference| reference["uri"]
            .as_str()
            .is_some_and(|uri| uri.ends_with("query_symbol_caller.txt"))),
        "expected the caller file among references: {by_name}"
    );
    assert_eq!(by_name["result"]["truncated"], json!(false));

    let single_kind = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("single-kind name response");
    assert_eq!(
        single_kind["result"]["matched"],
        json!(true),
        "a name defined under one kind resolves without the kind parameter: {single_kind}"
    );
    assert_eq!(single_kind["result"]["symbol"]["kind"], "event".to_string());

    let ambiguous = responses
        .iter()
        .find(|value| value["id"] == 4)
        .expect("ambiguous name response");
    assert_eq!(ambiguous["result"]["matched"], json!(false));
    assert!(
        ambiguous["result"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("kind parameter")),
        "ambiguity explains the kind retry: {ambiguous}"
    );
    let candidates = ambiguous["result"]["candidates"]
        .as_array()
        .expect("candidates");
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate["kind"] == "scripted_effect")
            && candidates
                .iter()
                .any(|candidate| candidate["kind"] == "scripted_trigger"),
        "both defining kinds appear as candidates: {ambiguous}"
    );

    let narrowed = responses
        .iter()
        .find(|value| value["id"] == 5)
        .expect("kind-narrowed response");
    assert_eq!(
        narrowed["result"]["matched"],
        json!(false),
        "wrong kind must not match: {narrowed}"
    );

    let unknown = responses
        .iter()
        .find(|value| value["id"] == 6)
        .expect("unknown name response");
    assert_eq!(unknown["result"]["matched"], json!(false));
    assert!(
        unknown["result"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("no active script-zone definition")),
        "{unknown}"
    );

    let blank = responses
        .iter()
        .find(|value| value["id"] == 7)
        .expect("blank name response");
    assert_eq!(blank["error"]["code"], json!(INVALID_PARAMS));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn workspace_summary_reports_identity_roots_and_zone_counts() {
    let (root, root_uri) = temp_workspace_dir();
    write_query_symbol_fixture(&root);
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/workspaceSummary"}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/workspaceSummary","params":{"anything":true}}),
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);

    let summary = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("workspace summary response");
    assert_eq!(summary["result"]["gameId"], "eu4".to_string());
    assert!(
        summary["result"]["ruleHash"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())),
        "rule hash renders as 64 hex characters: {summary}"
    );
    assert!(summary["result"]["revision"].as_u64().is_some());
    let roots = summary["result"]["roots"].as_array().expect("roots");
    assert!(
        roots
            .iter()
            .any(|root| root["kind"] == "project" && root["writable"] == json!(true)),
        "the workspace folder registers as a writable project root: {summary}"
    );
    let counts = &summary["result"]["fileCounts"];
    assert!(counts["script"].as_u64().is_some_and(|count| count >= 3));
    assert!(
        counts["localisation"]
            .as_u64()
            .is_some_and(|count| count >= 1)
    );
    assert_eq!(
        counts["total"].as_u64(),
        Some(counts["script"].as_u64().unwrap() + counts["localisation"].as_u64().unwrap()),
        "fixture contributes only script and localisation files: {summary}"
    );
    let scan = &summary["result"]["scan"];
    assert!(
        scan["indexedFiles"]
            .as_u64()
            .is_some_and(|count| count >= 4)
    );
    let symbols = &summary["result"]["symbols"];
    assert_eq!(
        symbols["definitions"]["scripted_effect"].as_u64(),
        Some(2),
        "per-kind definition counts cover the fixture: {summary}"
    );
    assert!(
        symbols["definitions"]["event"]
            .as_u64()
            .is_some_and(|count| count >= 2)
    );
    assert!(
        symbols["references"]["scripted_effect"]
            .as_u64()
            .is_some_and(|count| count >= 1),
        "per-kind reference counts cover the caller: {summary}"
    );

    let rejected = responses
        .iter()
        .find(|value| value["id"] == 3)
        .expect("parameter rejection response");
    assert_eq!(rejected["error"]["code"], json!(INVALID_PARAMS));
    fs::remove_dir_all(root).expect("cleanup");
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
                        .any(|d| d["code"] == "UnknownLocalisationCommand" && d["range"] == range)
                }))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mission_preview_returns_renderer_ready_tree_data() {
    let (root, root_uri) = temp_workspace_dir();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{},"initializationOptions":{"preferredLocalisationLanguages":["french"]}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":format!("{root_uri}/localisation/titles_l_english.yml"),"languageId":"Localisation","version":1,"text":"l_english:\n a1_title:0 \"Alpha One\"\n a2_title:0 \"Alpha Two\"\n"}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":format!("{root_uri}/localisation/titles.yml"),"languageId":"Localisation","version":1,"text":"l_french:\n a1_title:0 \"Titre un\"\n a2_title:0 \"Titre deux\"\nl_english:\n a2_title:0 \"Another English title\"\n"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/missionPreview","params":{"path":"missions/test.txt","uri":format!("{root_uri}/missions/test.txt"),"version":7,"text":"main_tree = {\n\tslot = 1\n\ta1 = { position = 1 icon = mission_alpha }\n\ta2 = { position = 2 required_missions = { a1 } }\n}\n\nbranch_tree = {\n\tslot = 2\n\tb1 = { position = 1 required_missions = { external_id } }\n}\n"}}),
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
        .expect("mission preview response");
    let nodes = response["result"]["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 3);
    assert_eq!(
        response["result"]["documentUri"],
        format!("{root_uri}/missions/test.txt")
    );
    assert_eq!(response["result"]["documentVersion"], 7);
    // Pixel payloads are owned by the editor now: the preview response must
    // stay text-only while every node/arrow still carries its sprite identity
    // for the client-side textured run.
    assert!(
        response["result"].get("textures").is_none(),
        "the preview payload must not carry pixel data"
    );
    let arrows = response["result"]["arrows"].as_array().expect("arrows");
    assert!(
        arrows.iter().all(|arrow| arrow["texture"].is_string()),
        "every arrow must expose its sprite name"
    );
    assert!(
        arrows
            .iter()
            .all(|arrow| arrow["tree"] == 0 && arrow["from"] == 0),
        "the a1 -> a2 run must name both endpoint trees"
    );
    let a1 = nodes
        .iter()
        .find(|node| node["id"] == "a1")
        .expect("a1 node");
    assert!(a1["hasError"] == false);
    assert_eq!(a1["icon"], "mission_alpha");
    assert_eq!(a1["x"], 16.0);
    assert_eq!(a1["y"], 56.0);
    let a2 = nodes
        .iter()
        .find(|node| node["id"] == "a2")
        .expect("a2 node");
    assert!(a2["sourceRange"]["start"]["line"].is_u64());
    assert!(a2["sourceRange"]["start"]["character"].is_u64());
    assert!(a2["sourceRange"]["end"]["line"].is_u64());
    assert!(a2["sourceRange"]["end"]["character"].is_u64());
    assert_eq!(a2["required"], json!(["a1"]), "edges reachable from ids");
    // The entry's language header identifies both French titles in the open overlay.
    assert_eq!(a1["titleKey"], "a1_title");
    assert_eq!(a1["title"]["value"], "Titre un");
    assert_eq!(a1["title"]["language"], "l_french");
    let a2_title = nodes
        .iter()
        .find(|node| node["id"] == "a2")
        .expect("a2 node");
    assert_eq!(a2_title["title"]["value"], "Titre deux");
    let b1 = nodes
        .iter()
        .find(|node| node["id"] == "b1")
        .expect("b1 node");
    assert_eq!(b1["titleKey"], "b1_title");
    assert!(b1["title"].is_null(), "missing localisation key stays null");
    let arrows = response["result"]["arrows"].as_array().expect("arrows");
    assert_eq!(arrows.len(), 2, "a1->a2 vertical tiles plus end");
    assert!(arrows.iter().any(|a| a["glyph"] == "end"));
    let groups = response["result"]["groups"].as_array().expect("groups");
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().all(|group| {
        group["sourceRange"]["start"]["line"].is_u64()
            && group["sourceRange"]["end"]["character"].is_u64()
    }));
    // Cross-file prerequisite surfaces as an external stub, not a node.
    let external = response["result"]["external"].as_array().expect("external");
    assert_eq!(external.len(), 1);
    assert_eq!(external[0]["label"], "external_id");
    // The dangling cross-file reference is also reported as a diagnostic.
    let diagnostics = response["result"]["diagnostics"]
        .as_array()
        .expect("diagnostics");
    assert!(
        diagnostics
            .iter()
            .any(|d| d["mission"] == "b1" && d["severity"] == 1)
    );
    fs::remove_dir_all(root).expect("cleanup");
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
            .is_some_and(|items| items.iter().any(|item| item["code"] == "InvalidValue"))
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
                    .is_some_and(|items| items.iter().any(|item| item["code"] == "InvalidValue"))
        })
        .expect("diagnostic notification");
    assert!(
        diagnostics["params"]["diagnostics"]
            .as_array()
            .is_some_and(|items| { items.iter().any(|item| item["code"] == "InvalidValue") })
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
fn semantic_tokens_are_advertised_and_encoded_in_relative_order() {
    let (root, root_uri) = temp_workspace_dir();
    let uri = format!("{root_uri}/events/test.txt");
    let text = "@cost = 100\ncountry_event = { favorable = yes }\n";
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri.clone(),"languageId":"eu4","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":uri.clone()}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/semanticTokens/full/delta","params":{"textDocument":{"uri":uri.clone()},"previousResultId":"1"}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri.clone(),"version":2},"contentChanges":[{"text":"@cost = 200\ncountry_event = { favorable = no }\n"}]}}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/semanticTokens/full/delta","params":{"textDocument":{"uri":uri.clone()},"previousResultId":"2"}}),
        json!({"jsonrpc":"2.0","id":5,"method":"textDocument/semanticTokens/range","params":{"textDocument":{"uri":uri.clone()},"range":{"start":{"line":1,"character":0},"end":{"line":2,"character":0}}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":format!("{root_uri}/events/closed.txt")}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown","params":{}}),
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
    let provider = &initialize["result"]["capabilities"]["semanticTokensProvider"];
    let legend_types = provider["legend"]["tokenTypes"]
        .as_array()
        .expect("token types");
    assert!(legend_types.contains(&json!("comment")));
    assert!(legend_types.contains(&json!("function")));
    assert!(legend_types.contains(&json!("variable")));
    assert!(
        provider["legend"]["tokenModifiers"]
            .as_array()
            .is_some_and(|modifiers| modifiers.contains(&json!("definition")))
    );
    assert_eq!(provider["full"], json!({"delta": true}));
    assert_eq!(provider["range"], json!(true));

    let tokens: LspSemanticTokens = typed_result(&responses, 2);
    assert!(tokens.result_id.is_some());
    let index_of = |name: &str| {
        legend_types
            .iter()
            .position(|candidate| candidate == name)
            .expect("legend contains name") as u32
    };
    // `@cost` opens the document: line 0, column 0, length 5, variable + definition.
    assert_eq!(tokens.data[0].delta_line, 0);
    assert_eq!(tokens.data[0].delta_start, 0);
    assert_eq!(tokens.data[0].length, 5);
    assert_eq!(tokens.data[0].token_type, index_of("variable"));
    assert_eq!(tokens.data[0].token_modifiers_bitset, 1);
    // The `=` after `@cost` is on the same line, 6 characters in.
    assert_eq!(tokens.data[1].delta_line, 0);
    assert_eq!(tokens.data[1].delta_start, 6);
    assert_eq!(tokens.data[1].token_type, index_of("operator"));
    // `country_event` is a profile fallback key on the following line.
    let second_line = tokens
        .data
        .iter()
        .find(|token| token.delta_line == 1 && token.token_type == index_of("function"))
        .expect("second line function");
    assert_eq!(second_line.delta_start, 0);
    assert_eq!(second_line.length, 13);
    let _: LspSemanticToken = tokens.data[0];

    let delta: SemanticTokensFullDeltaResult = typed_result(&responses, 3);
    match delta {
        SemanticTokensFullDeltaResult::TokensDelta(delta) => {
            assert!(delta.result_id.is_some());
            assert!(
                delta.edits.is_empty(),
                "unchanged tokens should be empty delta"
            );
        }
        SemanticTokensFullDeltaResult::Tokens(tokens) => {
            // Requests are allowed to overlap in this in-memory transport. If the delta worker
            // wins the race before the full response populates the cache, it repairs the client
            // baseline with a legal complete response instead.
            assert!(tokens.result_id.is_some());
        }
        other => panic!("expected semantic token delta or full fallback, got {other:?}"),
    }

    // Editing the overlay invalidates the old baseline. The next delta request is therefore
    // allowed to return a complete token set, giving the client a fresh result id.
    let changed: SemanticTokensFullDeltaResult = typed_result(&responses, 4);
    match changed {
        SemanticTokensFullDeltaResult::Tokens(changed) => assert!(changed.result_id.is_some()),
        SemanticTokensFullDeltaResult::TokensDelta(changed) => {
            assert!(changed.result_id.is_some());
        }
        other => panic!("expected semantic token delta or full fallback after edit, got {other:?}"),
    }

    let ranged: SemanticTokensRangeResult = typed_result(&responses, 5);
    let ranged = match ranged {
        SemanticTokensRangeResult::Tokens(tokens) => tokens,
        other => panic!("expected complete ranged semantic tokens, got {other:?}"),
    };
    assert_eq!(
        ranged.data.first().map(|token| token.delta_line),
        Some(1),
        "the first ranged token should remain on the requested second line: {ranged:?}"
    );
    assert!(
        ranged
            .data
            .iter()
            .skip(1)
            .all(|token| token.delta_line == 0),
        "a one-line viewport should not contain tokens from another line: {ranged:?}"
    );
    assert!(
        !ranged.data.is_empty(),
        "the visible line should have tokens"
    );

    // An unopened document is rejected with invalid-params semantics.
    let unopened = responses
        .iter()
        .find(|value| value["id"] == 6)
        .expect("unopened document response");
    assert_eq!(unopened["error"]["code"], json!(INVALID_PARAMS));

    fs::remove_dir_all(root).expect("cleanup");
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
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri.clone(),"languageId":"eu4","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/codeAction","params":{"textDocument":{"uri":uri.clone()},"range":{"start":{"line":0,"character":0},"end":{"line":1,"character":0}},"context":{"diagnostics":[],"only":["quickfix"]}}}),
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
        initialize["result"]["capabilities"]["codeActionProvider"],
        json!(true)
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
fn memory_transport_rename_covers_project_disk_references() {
    let nonce = std::process::id();
    let root = std::env::temp_dir().join(format!("pdc-rename-{nonce}"));
    let target_path = root.join("events/target.txt");
    let references_path = root.join("events/references.txt");
    fs::create_dir_all(target_path.parent().expect("target parent")).expect("directories");
    fs::write(&target_path, "country_event = { id = cross.1 }\n").expect("target");
    fs::write(
        &references_path,
        "country_event = { id = caller.1 immediate = { country_event = { id = cross.1 } } }\n",
    )
    .expect("reference");
    let target_uri = canonical_uri(&target_path);
    let references_uri = canonical_uri(&references_path);
    let root_uri = canonical_uri(&dunce::canonicalize(&root).expect("canonical root"));
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":target_uri,"languageId":"eu4","version":1,"text":"country_event = { id = cross.1 }\n"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/rename","params":{"textDocument":{"uri":target_uri},"position":{"line":0,"character":25},"newName":"renamed.1"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("bundled rules should load");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport should finish");
    let responses = decode_frames(&output);
    let rename = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("rename response");
    assert!(rename["error"].is_null(), "rename response={rename}");
    let changes = rename["result"]["changes"]
        .as_object()
        .expect("workspace changes");
    assert_eq!(
        changes
            .get(&target_uri)
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        changes
            .get(&references_uri)
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert!(changes.values().all(|edits| {
        edits
            .as_array()
            .is_some_and(|edits| edits.iter().all(|edit| edit["newText"] == "renamed.1"))
    }));
    fs::remove_dir_all(root).expect("cleanup");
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

#[test]
fn hover_card_serves_mission_sprite_and_texture_payloads() {
    let (root, root_uri) = temp_workspace_dir();
    // The texture catalog resolves against on-disk files: ship the four
    // textures the fixture sprites reference as minimal placeholder files
    // (the catalog indexes by name and extension; pixels stay client-side).
    let textures = root.join("gfx").join("interface").join("missions");
    fs::create_dir_all(&textures).expect("create texture directory");
    for name in [
        "mission_alpha",
        "mission_icons_frame",
        "mission_trigger",
        "mission_effect",
    ] {
        fs::write(textures.join(format!("{name}.dds")), b"placeholder").expect("texture file");
    }
    let gfx_text = "spriteTypes = {\n\
\t\tspriteType = {\n\
\t\t\tname = \"mission_alpha\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_alpha.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_mission_icons_frame\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_icons_frame.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"gfx_mission_trigger\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_trigger.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"gfx_mission_effect\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_effect.dds\"\n\
\t\t\tnoOfFrames = 3\n\
\t\t}\n\
}\n";
    let gfx_uri = format!("{root_uri}/interface/test_sprites.gfx");
    let mission_text = "main_tree = {\n\tslot = 1\n\tprobe = {\n\t\tposition = 1\n\t\ticon = mission_alpha\n\t\trequired_missions = { probe_upstream probe_missing }\n\t\ttrigger = { always = yes }\n\t\teffect = { add_stability = 1 }\n\t}\n}\n";
    let mission_uri = format!("{root_uri}/missions/test.txt");
    // The `probe_upstream` prerequisite lives in a second missions file: the
    // call-site card resolves through the symbol layer, not the hovered file.
    let upstream_text =
        "other_tree = {\n\tslot = 2\n\tprobe_upstream = {\n\t\tposition = 1\n\t}\n}\n";
    let upstream_uri = format!("{root_uri}/missions/other.txt");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":gfx_uri,"languageId":"eu4","version":1,"text":gfx_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":mission_uri,"languageId":"eu4","version":1,"text":mission_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":upstream_uri,"languageId":"eu4","version":1,"text":upstream_text}}}),
        // On the `probe` block-name token: the mission card.
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":2,"character":4}}}),
        // On the `mission_alpha` sprite definition name in the open .gfx.
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/hoverCard","params":{"textDocument":{"uri":gfx_uri},"position":{"line":2,"character":12}}}),
        // Inside a texturefile value in the open .gfx.
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/hoverCard","params":{"textDocument":{"uri":gfx_uri},"position":{"line":3,"character":25}}}),
        // On the root key: nothing cardable.
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/hoverCard","params":{"textDocument":{"uri":gfx_uri},"position":{"line":0,"character":5}}}),
        // On the `probe_upstream` reference in `required_missions`: the
        // referenced mission's card, resolved across files.
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":5,"character":26}}}),
        // Inside the trigger body: nothing cardable.
        json!({"jsonrpc":"2.0","id":7,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":6,"character":16}}}),
        // On the `icon` value: the sprite card, not the mission card.
        json!({"jsonrpc":"2.0","id":8,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":4,"character":10}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/hover","params":{"textDocument":{"uri":mission_uri},"position":{"line":5,"character":26}}}),
        json!({"jsonrpc":"2.0","id":11,"method":"pdc/hoverCard","params":{"textureOnly":true,"textDocument":{"uri":mission_uri},"position":{"line":4,"character":10}}}),
        json!({"jsonrpc":"2.0","id":12,"method":"textDocument/hover","params":{"textDocument":{"uri":mission_uri},"position":{"line":2,"character":4}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let card = |id: i64| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap_or_else(|| panic!("hover card response {id}"))["result"]
            .clone()
    };

    assert_eq!(card(10)["pdcPreview"]["kind"], "mission");
    assert_eq!(card(10)["pdcPreview"]["location"]["uri"], upstream_uri);
    assert_eq!(card(10)["pdcPreview"]["id"], "probe_upstream");
    assert_eq!(
        card(12)["pdcPreview"]["prerequisiteIssues"],
        json!([["probe_missing", false]])
    );
    assert_eq!(card(11)["card"]["kind"], "sprite");

    // Mission card: the icon asset plus the fixed node chrome, all resolved
    // through the workspace catalog with project provenance.
    let mission = card(2);
    assert_eq!(mission["version"], 1);
    assert_eq!(mission["card"]["kind"], "mission");
    assert_eq!(mission["card"]["mission"]["id"], "probe");
    assert_eq!(mission["card"]["mission"]["icon"], "mission_alpha");
    assert_eq!(mission["card"]["mission"]["titleKey"], "probe_title");
    assert!(mission["card"]["mission"]["title"].is_null());
    assert_eq!(mission["card"]["asset"]["sprite"], "mission_alpha");
    assert!(
        mission["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path
                .replace('\\', "/")
                .ends_with("gfx/interface/missions/mission_alpha.dds"))
    );
    assert_eq!(mission["card"]["asset"]["rootKind"], "project");
    assert_eq!(mission["card"]["asset"]["extensionFallback"], false);
    assert!(
        mission["card"]["cardAssets"]["frame"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_icons_frame.dds"))
    );

    // Sprite card from the definition name.
    let sprite = card(3);
    assert_eq!(sprite["card"]["kind"], "sprite");
    assert_eq!(sprite["card"]["asset"]["sprite"], "mission_alpha");
    assert!(sprite["card"]["mission"].is_null());
    assert!(
        sprite["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_alpha.dds"))
    );

    // Texture card from a texturefile value.
    let texture = card(4);
    assert_eq!(texture["card"]["kind"], "texture");
    assert!(texture["card"]["asset"]["sprite"].is_null());
    assert!(
        texture["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_alpha.dds"))
    );
    assert_eq!(texture["card"]["asset"]["rootKind"], "project");

    // A non-asset position yields null, not an error.
    assert_eq!(card(5), serde_json::Value::Null);

    // The `probe_upstream` reference serves the referenced mission's card,
    // with the target's own icon facts from the other file.
    let upstream = card(6);
    assert_eq!(upstream["card"]["kind"], "mission");
    assert_eq!(upstream["card"]["mission"]["id"], "probe_upstream");
    assert!(upstream["card"]["mission"]["icon"].is_null());
    assert!(
        upstream["card"]["cardAssets"]["frame"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_icons_frame.dds"))
    );

    // A position inside the trigger body never cards.
    assert_eq!(card(7), serde_json::Value::Null);

    // The `icon` value falls through to the sprite card.
    let icon_sprite = card(8);
    assert_eq!(icon_sprite["card"]["kind"], "sprite");
    assert_eq!(icon_sprite["card"]["asset"]["sprite"], "mission_alpha");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn hover_card_serves_event_window_payload() {
    let (root, root_uri) = temp_workspace_dir();
    // Event-window chrome plus one event picture as placeholder files; the
    // second event's picture only exists under a GFX_-prefixed sprite name,
    // exercising the fallback probe.
    let interface = root.join("gfx").join("interface");
    let pictures = root.join("gfx").join("event_pictures");
    fs::create_dir_all(&interface).expect("create interface textures");
    fs::create_dir_all(&pictures).expect("create picture textures");
    for name in [
        "events_BG_top",
        "events_BG_middle",
        "events_BG_bottom_S",
        "events_BG_bottom_M",
        "events_BG_bottom_L",
        "event_button_547",
    ] {
        fs::write(interface.join(format!("{name}.dds")), b"placeholder").expect("texture file");
    }
    fs::write(pictures.join("demo_picture.dds"), b"placeholder").expect("texture file");
    let gfx_text = "spriteTypes = {\n\
\t\tspriteType = {\n\
\t\t\tname = \"demo_picture\"\n\
\t\t\ttexturefile = \"gfx/event_pictures/demo_picture.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_prefixed_picture\"\n\
\t\t\ttexturefile = \"gfx/event_pictures/demo_picture.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_top\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_top.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_middle\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_middle.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_bottom_S\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_bottom_S.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_bottom_M\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_bottom_M.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_bottom_L\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_bottom_L.dds\"\n\
\t\t}\n\
\t\ttextSpriteType = {\n\
\t\t\tname = \"GFX_event_button_547\"\n\
\t\t\ttexturefile = \"gfx/interface/event_button_547.dds\"\n\
\t\t}\n\
}\n";
    let event_text = "normal_or_historical_nations = yes\n\
country_event = {\n\
\tid = demo_event.1\n\
\ttitle = \"demo_event.1.t\"\n\
\tdesc = \"demo_event.1.d\"\n\
\tpicture = demo_picture\n\
\tis_triggered_only = yes\n\
\toption = {\n\
\t\tname = \"demo_event.1.a\"\n\
\t\tcountry_event = { id = demo_event.2 }\n\
\t}\n\
\toption = {\n\
\t\tname = \"demo_event.1.b\"\n\
\t}\n\
}\n\
country_event = {\n\
\tid = demo_event.2\n\
\tpicture = prefixed_picture\n\
\toption = {\n\
\t\tname = \"demo_event.2.a\"\n\
\t}\n\
}\n";
    let gfx_uri = format!("{root_uri}/interface/test_event_sprites.gfx");
    let event_uri = format!("{root_uri}/events/test_events.txt");
    let loc_uri = format!("{root_uri}/localisation/test_l_english.yml");
    let long_desc = "Long event text ".repeat(64);
    let loc_text =
        format!("l_english:\n demo_event.1.d:0 \"{long_desc}\"\n demo_event.1.t:0 \"A title\"\n");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":gfx_uri,"languageId":"eu4","version":1,"text":gfx_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":event_uri,"languageId":"eu4","version":1,"text":event_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":loc_uri,"languageId":"localisation","version":1,"text":loc_text}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/hover","params":{"textDocument":{"uri":event_uri},"position":{"line":2,"character":9}}}),
        json!({"jsonrpc":"2.0","id":11,"method":"pdc/eventPreview","params":{"textDocument":{"uri":event_uri},"id":"demo_event.1"}}),
        json!({"jsonrpc":"2.0","id":12,"method":"textDocument/hover","params":{"textDocument":{"uri":event_uri},"position":{"line":9,"character":event_text.lines().nth(9).unwrap().find("demo_event.2").unwrap()+1}}}),
        // On the first block's `country_event` token: its event card.
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":1,"character":5}}}),
        // On the second block's `country_event` token: picture resolves only
        // via GFX_ prefix.
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":15,"character":5}}}),
        // On the `demo_event.2` reference inside the option effect: the
        // referenced event's card.
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":9,"character":event_text.lines().nth(9).unwrap().find("demo_event.2").unwrap() + 1}}}),
        // On the `id` value inside the first block: nothing cardable.
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":2,"character":6}}}),
        // On the root scalar: nothing cardable.
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":0,"character":10}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let card = |id: i64| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap_or_else(|| panic!("hover card response {id}"))["result"]
            .clone()
    };

    assert_eq!(card(10)["pdcPreview"]["id"], "demo_event.1");
    assert_eq!(card(10)["pdcPreview"]["eventType"], "country_event");
    assert_eq!(card(10)["pdcPreview"]["title"], "A title");
    assert_eq!(
        card(10)["pdcPreview"]["titleSource"]["key"],
        "demo_event.1.t"
    );
    assert_eq!(
        card(10)["pdcPreview"]["missingLocalisation"],
        json!(["demo_event.1.a", "demo_event.1.b"])
    );
    let hover = card(10);
    let markdown = hover["contents"]["value"].as_str().unwrap();
    assert!(markdown.contains("| Field | Text |"), "{markdown}");
    assert!(
        markdown.contains(&format!("| [title]({loc_uri}#L3,2) | A title |")),
        "{markdown}"
    );
    assert!(
        markdown.ends_with(&format!(
            "Defined in [events/test_events.txt]({event_uri}#L3,7)"
        )),
        "{markdown}"
    );
    assert!(!markdown.contains("pdc-hover:"), "{markdown}");
    assert_eq!(card(12)["pdcPreview"]["id"], "demo_event.2");
    assert_eq!(card(11)["card"]["event"]["desc"]["value"], long_desc);
    assert_eq!(
        card(11)["card"]["event"]["sources"]["demo_event.1.d"]["uri"],
        loc_uri
    );

    // Event card: fields in source order, the picture asset, and the fixed
    // window chrome, all resolved through the workspace catalog.
    let event = card(2);
    assert_eq!(event["version"], 1);
    assert_eq!(event["card"]["kind"], "event");
    assert!(event["card"]["mission"].is_null());
    assert_eq!(event["card"]["event"]["id"], "demo_event.1");
    assert_eq!(event["card"]["event"]["picture"], "demo_picture");
    assert_eq!(event["card"]["event"]["titleKey"], "demo_event.1.t");
    assert_eq!(event["card"]["event"]["descKey"], "demo_event.1.d");
    let options = event["card"]["event"]["options"].as_array().unwrap();
    assert_eq!(options.len(), 2);
    assert_eq!(options[0]["nameKey"], "demo_event.1.a");
    assert_eq!(options[1]["nameKey"], "demo_event.1.b");
    assert_eq!(event["card"]["asset"]["sprite"], "demo_picture");
    assert!(event["card"]["asset"]["path"].as_str().is_some_and(|path| {
        path.replace('\\', "/")
            .ends_with("gfx/event_pictures/demo_picture.dds")
    }));
    assert_eq!(event["card"]["asset"]["rootKind"], "project");
    for (field, file) in [
        ("backgroundTop", "events_BG_top.dds"),
        ("backgroundMiddle", "events_BG_middle.dds"),
        ("backgroundBottomS", "events_BG_bottom_S.dds"),
        ("backgroundBottomM", "events_BG_bottom_M.dds"),
        ("backgroundBottomL", "events_BG_bottom_L.dds"),
        ("optionButton", "event_button_547.dds"),
    ] {
        assert!(
            event["card"]["cardAssets"][field]["path"]
                .as_str()
                .is_some_and(|path| path.contains(file)),
            "{field} must resolve to {file}"
        );
    }

    // The prefixed-picture fallback resolves through GFX_<name>.
    let fallback = card(3);
    assert_eq!(fallback["card"]["kind"], "event");
    assert_eq!(fallback["card"]["asset"]["sprite"], "GFX_prefixed_picture");
    // The event declares neither `title` nor `desc`: no keys are fabricated
    // for it — the <id>.t/<id>.d spellings are modder convention, not
    // engine defaults.
    assert!(fallback["card"]["event"]["titleKey"].is_null());
    assert!(fallback["card"]["event"]["descKey"].is_null());
    assert_eq!(
        fallback["card"]["event"]["options"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // The `demo_event.2` reference inside the option effect serves the
    // referenced event's card — the same payload as hovering its own block.
    let referenced = card(4);
    assert_eq!(referenced["card"]["kind"], "event");
    assert_eq!(referenced["card"]["event"]["id"], "demo_event.2");
    assert_eq!(
        referenced["card"]["asset"]["sprite"],
        "GFX_prefixed_picture"
    );

    // A position on the `id` value is the event definition's name token:
    // the generic icon card serves the bound picture texture there.
    let id_icon = card(5);
    assert_eq!(id_icon["card"]["kind"], "sprite");
    assert_eq!(id_icon["card"]["asset"]["sprite"], "demo_picture");
    // A non-event position yields null, not an error.
    assert_eq!(card(6), serde_json::Value::Null);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn hover_card_serves_icon_bound_definition_from_utf16_disk_source() {
    let (root, root_uri) = temp_workspace_dir();
    // One holy-order sprite with its texture on disk; the holy order
    // definition binds it through the icon binding family.
    let textures = root.join("gfx").join("interface").join("holy_orders");
    fs::create_dir_all(&textures).expect("create texture directory");
    fs::write(textures.join("golden_order_icon.dds"), b"placeholder").expect("texture file");
    let gfx_text = "# Éléments 🌍\nspriteTypes = {\n\
\t\tspriteType = {\n\
\t\t\tname = \"golden_order_icon\"\n\
\t\t\ttexturefile = \"gfx/interface/holy_orders/golden_order_icon.dds\"\n\
\t\t}\n\
}\n";
    fs::create_dir_all(root.join("interface")).expect("create interface directory");
    let gfx_bytes: Vec<_> = std::iter::once(0xfeff)
        .chain(gfx_text.encode_utf16())
        .flat_map(u16::to_be_bytes)
        .collect();
    fs::write(root.join("interface/test_icons.gfx"), gfx_bytes).expect("UTF-16BE sprites");
    let holy_text = "golden_order = {\n\ticon = golden_order_icon\n}\n";
    let holy_uri = format!("{root_uri}/common/holy_orders/holy.txt");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":holy_uri,"languageId":"eu4","version":1,"text":holy_text}}}),
        // On the `golden_order` definition token: the generic icon card.
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/hoverCard","params":{"textDocument":{"uri":holy_uri},"position":{"line":0,"character":3}}}),
        // On the `icon` value: the ordinary sprite card.
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/hoverCard","params":{"textDocument":{"uri":holy_uri},"position":{"line":1,"character":10}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let card = |id: i64| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap_or_else(|| panic!("hover card response {id}"))["result"]
            .clone()
    };

    let definition = card(2);
    assert_eq!(definition["version"], 1);
    assert_eq!(definition["card"]["kind"], "sprite");
    assert_eq!(definition["card"]["asset"]["sprite"], "golden_order_icon");
    assert!(
        definition["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path
                .replace('\\', "/")
                .ends_with("gfx/interface/holy_orders/golden_order_icon.dds"))
    );
    assert_eq!(definition["card"]["asset"]["rootKind"], "project");

    let value = card(3);
    assert_eq!(value["card"]["kind"], "sprite");
    assert_eq!(value["card"]["asset"]["sprite"], "golden_order_icon");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn editor_search_transport_reads_complete_values_headers_and_utf16_ranges() {
    let (root, root_uri) = temp_workspace_dir();
    fs::create_dir_all(root.join("localisation")).unwrap();
    let source = format!(
        "l_simp_chinese:\nkey:0 \"{} 🙂 §R帝国§! 改革尾部\"\n",
        "a".repeat(1400)
    );
    let path = root.join("localisation/header_l_english.yml");
    fs::write(&path, &source).unwrap();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/editorSearchContext","params":null}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"帝国 改革尾部","language":"simp_chinese"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"帝国","language":"english"}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/editorSearch","params":{"tab":"localisation","query":""}}),
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"帝国","offset":50,"revision":0}}),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    let responses = decode_frames(&output);
    let response = |id| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap()
            .clone()
    };
    assert!(
        response(2)["result"]["languages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|language| language == "simp_chinese")
    );
    let result = response(3);
    assert_eq!(result["result"]["totalMatches"], 1);
    let entry = &result["result"]["groups"][0]["versions"][0];
    assert_eq!(entry["name"], "key");
    assert_eq!(entry["precision"], "match");
    assert_eq!(entry["location"]["range"]["start"]["line"], 1);
    let start = source.lines().nth(1).unwrap().find("帝国").unwrap();
    let utf16 = source.lines().nth(1).unwrap()[..start]
        .encode_utf16()
        .count();
    assert_eq!(entry["location"]["range"]["start"]["character"], utf16);
    assert_eq!(response(4)["result"]["totalMatches"], 0);
    assert_eq!(response(5)["result"]["groups"], json!([]));
    assert_eq!(response(6)["error"]["code"], -32801);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn editor_search_transport_paginates_and_reports_missing_sources() {
    let (root, root_uri) = temp_workspace_dir();
    fs::create_dir_all(root.join("localisation")).unwrap();
    let mut source = "l_english:\n".to_owned();
    for index in 0..63 {
        source.push_str(&format!("key_{index:03}:0 \"needle\"\n"));
    }
    fs::write(root.join("localisation/paging_l_english.yml"), source).unwrap();
    fs::create_dir_all(root.join("notes")).unwrap();
    fs::write(root.join("notes/free.txt"), "# needle needle\n").unwrap();
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"needle"}}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"needle","roots":[999]}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"needle","roots":[]}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/editorSearch","params":{"tab":"text","query":"needle","include":["notes/**"]}}),
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/editorSearch","params":{"tab":"rules","query":"add_army_tradition","context":"effect","scope":"country"}}),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    let responses = decode_frames(&output);
    let response = |id| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap()
            .clone()
    };
    let first = response(2);
    assert_eq!(first["result"]["totalGroups"], 63);
    assert_eq!(first["result"]["groups"].as_array().unwrap().len(), 50);
    assert_eq!(first["result"]["nextOffset"], 50);
    assert_eq!(response(3)["error"]["code"], INVALID_PARAMS);
    assert_eq!(response(4)["result"]["totalMatches"], 0);
    assert_eq!(response(5)["result"]["totalGroups"], 1);
    assert_eq!(response(5)["result"]["totalMatches"], 2);
    assert!(
        response(6)["result"]["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| group["versions"][0]["name"] == "add_army_tradition")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn editor_search_transport_uses_unsaved_replacements_and_removes_deleted_entries() {
    let (root, root_uri) = temp_workspace_dir();
    fs::create_dir_all(root.join("localisation")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    let path = root.join("localisation/overlay_l_english.yml");
    let disk = "l_english:\nold_key:0 \"disk value\"\n";
    fs::write(&path, disk).unwrap();
    let uri = file_uri_string(&path);
    let event_uri = file_uri_string(&root.join("events/new.txt"));
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"localisation","version":1,"text":"l_simp_chinese:\nnew_key:0 \"新值\"\n"}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":event_uri,"languageId":"eu4","version":1,"text":"country_event = { id = unsaved.1 }\n"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/editorSearchContext"}),
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"新值","language":"simp_chinese"}}),
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"disk value"}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":"l_simp_chinese:\n"}]}}),
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/editorSearch","params":{"tab":"localisation","query":"新值"}}),
        json!({"jsonrpc":"2.0","id":6,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).unwrap();
    server
        .run_transport(Cursor::new(input), &mut output)
        .unwrap();
    let responses = decode_frames(&output);
    let response = |id| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(response(2)["result"]["languages"], json!(["simp_chinese"]));
    assert!(
        response(2)["result"]["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind == "event")
    );
    let result = response(3);
    assert_eq!(result["result"]["totalMatches"], 1);
    assert_eq!(
        result["result"]["groups"][0]["versions"][0]["name"],
        "new_key"
    );
    assert_eq!(result["result"]["groups"][0]["versions"][0]["version"], 1);
    assert_eq!(response(4)["result"]["totalMatches"], 0);
    assert_eq!(response(5)["result"]["totalMatches"], 0);
    assert_eq!(fs::read_to_string(path).unwrap(), disk);
    fs::remove_dir_all(root).unwrap();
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
    assert_eq!(disk[0]["code"], "InvalidValue", "{responses:?}");
    assert_eq!(disk, &result(3)[0]["diagnostics"]);
    assert_eq!(result(4), &json!([]));
    fs::remove_dir_all(root).expect("cleanup");
}
