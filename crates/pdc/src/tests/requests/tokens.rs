use super::*;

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
