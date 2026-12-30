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
