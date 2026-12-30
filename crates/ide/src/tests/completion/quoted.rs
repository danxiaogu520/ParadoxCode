use super::*;

#[test]
fn quoted_script_completion_distinguishes_keys_values_and_escapes_snippets() {
    let key_text = "trigger = { embedded = { BODY = \"\n fo\n\" } }\n";
    let (host, id) = quoted_script_snapshot(key_text);
    let key_position =
        u32::try_from(key_text.find("fo").expect("foo prefix") + 2).expect("position");
    let keys = complete(&host.snapshot(), &id, key_position);
    assert!(keys.items.iter().any(|item| item.label == "foo"));

    let value_text = "trigger = { embedded = { BODY = \"\n foo = \n\" } }\n";
    let (host, id) = quoted_script_snapshot(value_text);
    let value_position =
        u32::try_from(value_text.find("foo = ").expect("value") + 6).expect("position");
    let values = complete(&host.snapshot(), &id, value_position);
    assert!(values.items.iter().any(|item| item.label == "yes"));

    let blank_text = "trigger = { embedded = { BODY = \"\n \n\" } }\n";
    let (host, id) = quoted_script_snapshot(blank_text);
    let blank_position =
        u32::try_from(blank_text.find("\n \n").expect("blank") + 2).expect("position");
    let items = complete(&host.snapshot(), &id, blank_position);
    let embedded = items
        .items
        .iter()
        .find(|item| item.label == "embedded")
        .expect("recursive quoted Script key");
    assert!(embedded.insert_text.contains("{"));
}

#[test]
fn quoted_script_completion_does_not_reparse_unrelated_events_per_candidate() {
    let mut host = eu4_host(game::eu4::runtime_rules().unwrap());
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/completion-latency.txt"),
        1,
        "embedded = { $BODY$ }".to_owned(),
        None,
    )
    .unwrap();
    let id = DocumentId::new("file:///tmp/events/completion-latency.txt");
    let mut source =
        r#"country_event = { immediate = { embedded = { BODY = "add_pre" } } }"#.to_owned();
    let position = (source.find("add_pre").unwrap() + "add_pre".len()) as u32;
    source.push_str(&"\ncountry_event = { immediate = { add_prestige = 1 } }".repeat(2_000));
    host.open_document(id.clone(), 1, source, None).unwrap();
    // Parsing the unrelated events again consumes this allowance even for a
    // single candidate. Argument-local trials leave it available to the
    // Template interpreter and its validation of all uses of BODY.
    let cancellation = CancellationToken::cancel_after(8_000);
    let result = complete_with_cancellation(&host.snapshot(), &id, position, &cancellation)
        .expect("a parameter edit must not reparse the surrounding file per candidate");
    let item = result
        .items
        .iter()
        .find(|item| item.label == "add_prestige")
        .expect("semantic script completion");
    assert!(item.template_evidence.is_some());
    assert!(!cancellation.is_cancelled());
}

#[test]
fn quoted_script_completion_rebinds_only_the_edited_argument() {
    let mut host = eu4_host(game::eu4::runtime_rules().unwrap());
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/argument-trials.txt"),
        1,
        "embedded = { $BODY$ } both_scopes = { $BODY$ capital_scope = { $BODY$ } }".to_owned(),
        None,
    )
    .unwrap();
    // Bare tokens become quoted script arguments when a statement/snippet is
    // inserted. Duplicate names retain source order.
    for (index, arguments, expected) in [
        (0, "BODY = @", false),
        (1, "BODY = add_pre@", true),
        (2, "BODY = \"add_pre@\"", true),
        (3, "BODY = \"add_pre@\" BODY = \"add_stability = 1\"", true),
        (4, "BODY = \"add_stability = 1\" BODY = \"add_pre@\"", false),
    ] {
        let position = arguments.find('@').unwrap();
        let arguments = arguments.replace('@', "");
        let prefix = "country_event = { immediate = { embedded = { ";
        let source = format!("{prefix}{arguments} }} }} }}");
        let id = DocumentId::new(format!("file:///tmp/events/argument-trial-{index}.txt"));
        host.open_document(id.clone(), 1, source, None).unwrap();
        let result = complete(&host.snapshot(), &id, (prefix.len() + position) as u32);
        assert_eq!(
            result.items.iter().any(|item| item.label == "add_prestige"),
            expected,
            "case {index}: {result:?}"
        );
    }
    let source = r#"country_event = { immediate = { both_scopes = { BODY = "add_pre" } } }"#;
    let id = DocumentId::new("file:///tmp/events/argument-trial-scopes.txt");
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .unwrap();
    let result = complete(
        &host.snapshot(),
        &id,
        (source.find("add_pre").unwrap() + 7) as u32,
    );
    assert!(
        !result.items.iter().any(|item| item.label == "add_prestige"),
        "the edited argument must be valid at every consumption site: {result:?}"
    );
}

#[test]
fn quoted_script_completion_preserves_unicode_crlf_and_nested_carrier_edits() {
    for newline in ["\n", "\r\n"] {
        for depth in 0..4 {
            for unfinished in [false, true] {
                let mut payload = format!(r"# 中文😀 \\\ path{newline}foo = y{newline}");
                for _ in 0..depth {
                    payload = format!(
                        "nested = {{ BODY = \"{}\" }}",
                        parser::encode_quoted_script_text(&payload)
                    );
                }
                let encoded = parser::encode_quoted_script_text(&payload);
                let mut source =
                    format!("# 中文😀{newline}trigger = {{ embedded = {{ BODY = \"{encoded}");
                if !unfinished {
                    source.push_str("\" } }");
                }
                let position = (source.find("foo = y").unwrap() + "foo = y".len()) as u32;
                let (mut host, id) = quoted_script_snapshot(&source);
                let result = complete(&host.snapshot(), &id, position);
                let item = result
                    .items
                    .iter()
                    .find(|item| item.label == "yes")
                    .expect("nested boolean completion");
                assert!(source.is_char_boundary(item.replacement_range.start() as usize));
                assert!(source.is_char_boundary(item.replacement_range.end() as usize));
                assert_eq!(
                    &source[item.replacement_range.start() as usize
                        ..item.replacement_range.end() as usize],
                    "y"
                );
                if !unfinished {
                    source.replace_range(
                        item.replacement_range.start() as usize
                            ..item.replacement_range.end() as usize,
                        &item.insert_text,
                    );
                    host.apply_document_changes(&id, 2, &[engine::TextChange::full(source)])
                        .unwrap();
                    assert!(
                        !diagnostics(&host.snapshot(), &id)
                            .iter()
                            .any(|finding| matches!(
                                finding.code,
                                DiagnosticCode::Syntax
                                    | DiagnosticCode::InvalidValue
                                    | DiagnosticCode::UnknownKey
                            ))
                    );
                }
            }
        }
    }
}

#[test]
fn quoted_script_completion_bounds_edits_for_generated_damaged_utf8_inputs() {
    let fragments = [
        "fo",
        "foo = y",
        "foo = ",
        "foo = {",
        "$",
        "# 中文😀\r\nfoo = n",
        "foo = \"no",
        "nested = { BODY = ",
    ];
    let mut seed = 0x517c_c1b7_u32;
    for index in 0..128 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let fragment = fragments[seed as usize % fragments.len()];
        let mut payload = fragment.to_owned();
        for _ in 0..((seed >> 8) % 4) {
            payload = format!(
                "nested = {{ BODY = \"{}\" }}",
                parser::encode_quoted_script_text(&payload)
            );
        }
        let encoded = parser::encode_quoted_script_text(&payload);
        let source = format!(
            "# 中文😀\\\\{index}\r\ntrigger = {{ embedded = {{ BODY = \"{encoded}{}",
            if seed & 1 == 0 { "\" } }" } else { "" }
        );
        let cursor = source
            .find(fragment)
            .map(|offset| offset + fragment.len())
            .unwrap_or(source.len());
        let (host, id) = quoted_script_snapshot(&source);
        let result = complete_with_cancellation(
            &host.snapshot(),
            &id,
            cursor as u32,
            &CancellationToken::cancel_after(50_000),
        )
        .expect("bounded generated editing input");
        for item in result.items {
            let range =
                item.replacement_range.start() as usize..item.replacement_range.end() as usize;
            assert!(
                source.get(range.clone()).is_some(),
                "invalid UTF-8 edit for seed {seed}"
            );
            let mut applied = source.clone();
            applied.replace_range(range, &crate::snippet_plain_text(&item.insert_text));
            let _ = parser::parse(parser::FileFormat::Script, &applied);
        }
    }
}

#[test]
fn quoted_script_completion_survives_incomplete_payload_syntax() {
    let text = "trigger = { embedded = { BODY = \"\n foo = \n";
    let (host, id) = quoted_script_snapshot(text);
    let position = u32::try_from(text.len() - 1).expect("position");
    let result = complete(&host.snapshot(), &id, position);
    assert!(result.items.iter().any(|item| item.label == "yes"));
}

#[test]
fn dynamic_bare_parameter_infers_quoted_effect_completion_context() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-quoted-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(definitions.join("00_complete.txt"), "inject = { $BODY$ }\n")
        .expect("dynamic definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/dynamic-quoted.txt");
    let text = "country_event = { immediate = { inject = { BODY = \"add_pre\" } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let position =
        u32::try_from(text.find("add_pre").expect("prefix") + "add_pre".len()).expect("position");

    let items = complete(&host.snapshot(), &id, position).items;

    let add_prestige = items
        .iter()
        .find(|item| item.label == "add_prestige")
        .expect("quoted dynamic argument did not inherit effect completion");
    assert!(
        add_prestige.sort_score < 10_000_000,
        "dynamic-inferred candidates must retain the highest schema tier: {items:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn vanilla_cache_only_dynamic_completes_inside_quoted_effect_payload() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-cached-quoted-complete-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_cached.txt"),
        "cached_inject = { $BODY$ }\n",
    )
    .expect("dynamic definition");
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut vanilla_host = eu4_host(rules.clone());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    std::fs::remove_dir_all(&root).expect("discard Vanilla source");

    let mut host = eu4_host(rules);
    host.install_index_cache(cache).expect("install cache");
    let id = DocumentId::new("file:///tmp/events/cached-quoted-completion.txt");
    let text = "country_event = { immediate = { cached_inject = { BODY = \"add_pre\" } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let position =
        u32::try_from(text.find("add_pre").expect("prefix") + "add_pre".len()).expect("position");

    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "add_prestige"),
        "cache-only quoted dynamic argument did not inherit effect completion: {items:?}"
    );
}
