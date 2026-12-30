use super::support::*;
use text::AbsPath;

/// Opens `text` as the workspace-relative `path` in a first-party host and
/// returns the host (keep it bound), the document id, and a fresh snapshot.
fn first_party_document(path: &str, text: &str) -> (AnalysisHost, DocumentId, AnalysisSnapshot) {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(path))),
    )
    .expect("open document");
    let snapshot = host.snapshot();
    (host, id, snapshot)
}

#[test]
fn completion_preparation_recovers_from_cancellation_and_matches_serial_items() {
    let root = temp_root("prepare-completions");
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).unwrap();
    let contents = (0..300)
        .map(|i| {
            if i % 2 == 0 {
                format!("prepare_{i} = {{ add_prestige = 1 }}\n")
            } else {
                format!("prepare_{i} = {{ ROOT = {{ prepare_{} = yes }} }}\n", i - 1)
            }
        })
        .collect::<String>();
    std::fs::write(effects.join("a.txt"), contents).unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let id = DocumentId::new("file:///tmp/events/preparation.txt");
    let prefix = "country_event = { id = probe.1 immediate = { ";
    host.open_document(id.clone(), 1, format!("{prefix} }} }}"), None)
        .unwrap();
    let snapshot = host.snapshot();
    let reference = snapshot.with_transient_document(snapshot.document(&id).unwrap().clone());
    let token = CancellationToken::cancel_after(900);
    assert_eq!(
        crate::prewarm_completion_parallel(&snapshot, || token.checkpoint()),
        Err(Cancelled)
    );
    let count = crate::prewarm_completion_parallel(&snapshot, || Ok::<(), Cancelled>(())).unwrap();
    assert_eq!(count, 300);
    assert_eq!(
        crate::prewarm_completion(&reference, &mut || Ok::<(), Cancelled>(())).unwrap(),
        count
    );
    let position = u32::try_from(prefix.len()).unwrap();
    let result = complete(&snapshot, &id, position);
    assert!(result.items.iter().any(|item| item.label == "prepare_0"));
    assert_eq!(result, complete(&reference, &id, position));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn shared_keys_rank_as_local_only_in_their_own_schema() {
    for (block, label, expected) in [
        ("trigger", "always", 0),
        ("immediate", "add_prestige", 0),
        ("option", "add_prestige", 100),
    ] {
        let text = format!("country_event = {{ {block} = {{  }} }}");
        let (_host, id, snapshot) = first_party_document("events/shared-keys.txt", &text);
        let position = u32::try_from(text.find("  ").unwrap() + 1).unwrap();
        let result = complete(&snapshot, &id, position);
        let item = result
            .items
            .iter()
            .find(|item| item.label == label)
            .unwrap();
        assert_eq!(item.sort_score, expected, "{block}: {label}");
    }
}

#[test]
fn consumed_script_completes_an_existing_block_key_inside_a_loop() {
    for definition in [
        "loop_body = { $BODY$ }",
        "loop_body = { hidden_effect = { $BODY$ } }",
        "loop_body = { hidden_effect = { set_variable = { which = TestLoopCounter value = $COUNT$ } while = { limit = { check_variable = { which = TestLoopCounter value = 1 } } $BODY$ subtract_variable = { which = TestLoopCounter value = 1 } } } }",
    ] {
        let mut host = eu4_host(game::eu4::runtime_rules().unwrap());
        host.open_document(
            DocumentId::new("file:///tmp/common/religions/loop-completion.txt"),
            1,
            "test_group = { shiite = { } }".to_owned(),
            None,
        )
        .unwrap();
        host.open_document(
            DocumentId::new("file:///tmp/common/scripted_effects/loop-completion.txt"),
            1,
            definition.to_owned(),
            None,
        )
        .unwrap();
        let source = r#"country_event = { immediate = { loop_body = { COUNT = 1 BODY = "random_owned_province = { limit = { religion = shiite } spawn_rebels = { type = religious_rebels size = 1 } }" } } }"#
            .replace("COUNT = 1", if definition.contains("$COUNT$") { "COUNT = 1" } else { "" });
        for key in ["spawn_rebels", "spawn_reb"] {
            let source = source.replace("spawn_rebels", key);
            let id = DocumentId::new(format!("file:///tmp/events/loop-completion-{key}.txt"));
            host.open_document(id.clone(), 1, source.clone(), None)
                .unwrap();
            let position = (source.find(key).unwrap() + key.len()) as u32;
            let result = complete(&host.snapshot(), &id, position);
            assert!(
                result.items.iter().any(|item| item.label == "spawn_rebels"),
                "{definition}\n{result:#?}\n{:?}",
                diagnostics(&host.snapshot(), &id)
            );
        }
    }
}

#[test]
fn incomplete_input_has_syntax_diagnostics_and_completion() {
    let text = "country_event = { id = test.1\n  mt";
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .any(|item| item.code == DiagnosticCode::Syntax)
    );
    let result = complete(
        &snapshot,
        &id,
        u32::try_from(text.find("mt").expect("prefix") + 1).expect("position"),
    );
    assert!(
        !result.items.is_empty(),
        "a partially typed key inside a covered block must still complete"
    );
}

#[test]
fn completion_traversal_uses_hir_to_disambiguate_nested_rule_contexts() {
    let text = concat!(
        "country_event = { mean_time_to_happen = { ",
        "modifier = { factor = 0.5 always = maybe }",
        " } }\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/completion_scope.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let position = u32::try_from(text.find("always").expect("trigger child")).expect("position");
    {
        assert_ir_context_keys(&snapshot, &input, position, &["always", "factor"]);
        let fact = input.hir.as_ref().unwrap().schema_at(position).unwrap();
        assert_eq!(
            fact.state.current.first(),
            Some(&hir::ScopeValue::known_single("country"))
        );
        assert!(
            input
                .hir
                .as_ref()
                .unwrap()
                .schema_facts()
                .iter()
                .any(|parent| snapshot
                    .ir()
                    .strings()
                    .resolve(snapshot.ir().schema(parent.schema).name)
                    == "base_time"
                    && parent.range.start() <= position
                    && position <= parent.range.end())
        );
    }
    let completion = complete(&snapshot, &id, position);
    assert!(
        completion.items.iter().any(|item| item.label == "always"),
        "trigger keys must be offered inside the disambiguated modifier block: {:?}",
        completion.items
    );
    let results = diagnostics(&snapshot, &id);
    assert!(
        results
            .iter()
            .all(|item| item.code != DiagnosticCode::UnknownKey),
        "structural modifier fields and nested trigger keys must both be recognized: {results:?}"
    );
    assert!(
        results.iter().any(|item| {
            item.code == DiagnosticCode::InvalidValue && item.message.contains("always")
        }),
        "the nested trigger context must validate `always`: {results:?}"
    );
}

#[test]
fn decision_completion_skips_type_instance_wrapper() {
    use std::path::PathBuf;

    let text = concat!(
        "country_decisions = {\n",
        "  my_decision = {\n",
        "    \n",
        "    potential = {\n",
        "      \n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/common/decisions/completion.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&PathBuf::from(
            "common/decisions/completion.txt",
        ))),
    )
    .expect("open decision document");
    let snapshot = host.snapshot();
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let position =
        u32::try_from(text.find("    \n").expect("blank decision body") + 4).expect("position");
    {
        assert_ir_context_keys(
            &snapshot,
            &input,
            position,
            &["potential", "allow", "effect"],
        );
    }

    let result = complete(&snapshot, &id, position);
    for label in ["potential", "allow", "effect"] {
        assert!(
            result.items.iter().any(|item| item.label == label),
            "decision key `{label}` was not completed: {:?}",
            result.items
        );
    }

    let nested_position = u32::try_from(text.find("      \n").expect("blank potential body") + 6)
        .expect("nested position");
    let nested_result = complete(&snapshot, &id, nested_position);
    assert!(
        nested_result
            .items
            .iter()
            .any(|item| item.label == "has_country_flag"),
        "potential must enter the trigger context: {:?}",
        nested_result.items
    );
}

#[test]
fn empty_mtth_block_completion_offers_all_base_inputs_and_modifiers() {
    let text = concat!(
        "country_event = {\n",
        "  mean_time_to_happen = {\n",
        "    \n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/empty-scope-completion.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let position = u32::try_from(text.find("    \n").expect("blank completion line"))
        .expect("position")
        .saturating_add(4);
    {
        assert_ir_context_keys(&snapshot, &input, position, &["days", "modifier"]);
    }
    let completion = complete(&snapshot, &id, position);
    for label in ["days", "months", "years", "factor", "modifier"] {
        assert_eq!(
            completion
                .items
                .iter()
                .filter(|item| item.label == label)
                .count(),
            1,
            "{label}"
        );
    }
}

#[test]
fn fuzzy_completion_prefers_prefix_over_substring_matches() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let root = std::env::temp_dir().join(format!("ide-fuzzy-{}", std::process::id()));
    fs::create_dir_all(root.join("common/scripted_effects")).expect("effect directory");
    fs::write(
        root.join("common/scripted_effects/00_fuzzy.txt"),
        concat!(
            "fuzz_name = { add_prestige = 1 }\n",
            "refuse_name = { add_prestige = 2 }\n",
        ),
    )
    .expect("scripted effect definitions");
    let rules = game::eu4::runtime_rules().expect("load first-party rules");
    let mut host = eu4_host(rules);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot {
        id: SourceRootId::new(1),
        kind: SourceRootKind::Project,
        name: None,
        path: AbsPath::normalize(&root),
        order: 0,
        writable: true,
    }]));
    host.refresh_source_roots()
        .expect("scan effect definitions");
    let id = DocumentId::new("file:///tmp/events/fuzzy.txt");
    let text = "country_event = { immediate = { fu";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let position = u32::try_from(text.find("fu").expect("prefix") + 1).expect("position");
    let result = complete(&host.snapshot(), &id, position);
    let prefix = result
        .items
        .iter()
        .position(|item| item.label == "fuzz_name")
        .expect("prefix match");
    let substring = result
        .items
        .iter()
        .position(|item| item.label == "refuse_name")
        .expect("substring match");
    assert!(
        prefix < substring,
        "prefix matches must sort before substring matches: {:?}",
        result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn semantic_context_unavailable_returns_empty_completion() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/events/test.txt");
    let text = "unknown_root = { eve";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.len()).expect("position"),
    );
    assert!(
        result.items.is_empty(),
        "an uncovered context must not fall back to unrelated candidates: {:?}",
        result.items
    );
}

#[test]
fn completion_detail_uses_bare_categories() {
    let trigger_text = "trigger = { fo";
    let (host, id) = semantic_snapshot(trigger_text);
    let result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(trigger_text.find("fo").expect("prefix") + 1).expect("position"),
    );
    let foo = result
        .items
        .iter()
        .find(|item| item.label == "foo")
        .expect("trigger rule item");
    assert_eq!(foo.detail, "trigger");
    assert_eq!(foo.kind, CompletionKind::Key);

    let effect_text = "effect = { ba";
    let mut host = fixture_host(
        serde_json::json!({"schemas":{"fixture_root":{"fields":{"effect":{"body":"effect"}}},"effect":{"fields":{"bar":{"value":"bool"}}}}}),
    );
    let id = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(id.clone(), 1, effect_text.to_owned(), None)
        .expect("open");
    let result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(effect_text.find("ba").expect("prefix") + 1).expect("position"),
    );
    let bar = result
        .items
        .iter()
        .find(|item| item.label == "bar")
        .expect("effect rule item");
    assert_eq!(bar.detail, "effect");
    assert_eq!(bar.kind, CompletionKind::Key);

    let root_text = "government_reform = { ba";
    let mut host = fixture_host(
        serde_json::json!({"schemas":{"fixture_root":{"fields":{"government_reform":{"body":"government_reform"}}},"government_reform":{"fields":{"baz":{"value":"bool"}}}}}),
    );
    let id = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(id.clone(), 1, root_text.to_owned(), None)
        .expect("open");
    let result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(root_text.find("ba").expect("prefix") + 1).expect("position"),
    );
    let baz = result
        .items
        .iter()
        .find(|item| item.label == "baz")
        .expect("root rule item");
    assert_eq!(baz.detail, "government_reform");
    assert_eq!(baz.kind, CompletionKind::Key);

    let enum_text = "trigger = { ";
    let mut host = fixture_host(
        serde_json::json!({"enums":{"fixture_enum":["member_a"]},"schemas":{"trigger":{"patterns":[{"key":"enum<fixture_enum>","value":"scalar"}]}}}),
    );
    let id = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(id.clone(), 1, enum_text.to_owned(), None)
        .expect("open");
    let result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(enum_text.len().saturating_sub(1)).expect("position"),
    );
    let member = result
        .items
        .iter()
        .find(|item| item.label == "member_a")
        .expect("enum member item");
    assert_eq!(member.detail, "fixture_enum");
    assert_eq!(member.kind, CompletionKind::EnumMember);
}

#[test]
fn deprecated_semantic_rules_are_flagged_and_sorted_below() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"trigger": {"fields": {"foo": {"value": "bool", "card": "0..1"}, "foobar": {"value": "bool", "card": "0..1", "deprecated": true}}}}}),
    );

    let id = DocumentId::new("file:///tmp/events/test.txt");
    let text = "trigger = { foo";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.find("foo").expect("prefix") + 1).expect("position"),
    );
    let current = result
        .items
        .iter()
        .find(|item| item.label == "foo")
        .expect("current rule item");
    assert!(!current.deprecated, "current rules must not be flagged");
    let deprecated_item = result
        .items
        .iter()
        .find(|item| item.label == "foobar")
        .expect("deprecated rule item");
    assert!(
        deprecated_item.deprecated,
        "deprecated rules must be flagged"
    );
    let current_index = result
        .items
        .iter()
        .position(|item| item.label == "foo")
        .expect("current index");
    let deprecated_index = result
        .items
        .iter()
        .position(|item| item.label == "foobar")
        .expect("deprecated index");
    assert!(
        current_index < deprecated_index,
        "deprecated rules must sort below current rules: {:?}",
        result.items
    );
}

#[test]
fn if_limit_trigger_context_completes_trigger_keys() {
    let text = concat!(
        "country_event = {\n",
        "  trigger = {\n",
        "    if = {\n",
        "      limit = {\n",
        "        has_glob\n",
        "      }\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/if-limit-trigger.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let offset = text.find("has_glob").expect("completion prefix");
    let position = u32::try_from(offset).expect("position").saturating_add(8);
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let context = input.hir.as_ref().and_then(|hir| hir.schema_at(position));
    {
        assert_ir_context_keys(&snapshot, &input, position, &["has_global_flag", "always"]);
    }
    let completion = complete(&snapshot, &id, position);
    assert!(
        completion
            .items
            .iter()
            .any(|item| item.label == "has_global_flag"),
        "trigger-side if/limit block must complete trigger keys: context={:?} items={:?}",
        context,
        completion
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn if_limit_effect_context_completes_trigger_keys() {
    let text = concat!(
        "country_event = {\n",
        "  option = {\n",
        "    if = {\n",
        "      limit = {\n",
        "        has_glob\n",
        "      }\n",
        "      add_prestige = 1\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/if-limit-effect.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let offset = text.find("has_glob").expect("completion prefix");
    let position = u32::try_from(offset).expect("position").saturating_add(8);
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let context = input.hir.as_ref().and_then(|hir| hir.schema_at(position));
    {
        assert_ir_context_keys(&snapshot, &input, position, &["has_global_flag", "always"]);
    }
    let completion = complete(&snapshot, &id, position);
    assert!(
        completion
            .items
            .iter()
            .any(|item| item.label == "has_global_flag"),
        "effect-side if/limit trigger block must complete trigger keys: context={:?} items={:?}",
        context,
        completion
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn if_block_key_completion_still_offers_limit_clause() {
    let text = concat!(
        "country_event = {\n",
        "  option = {\n",
        "    if = {\n",
        "      li\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/if-level-key.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let offset = text.find("li").expect("completion prefix");
    let position = u32::try_from(offset).expect("position").saturating_add(2);
    let completion = complete(&snapshot, &id, position);
    assert!(
        completion.items.iter().any(|item| item.label == "limit"),
        "key completion inside an `if` block (before its body) must still offer `limit`: {:?}",
        completion
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}

#[derive(Debug)]
enum MissionContext {
    Ir(String),
}

fn assert_mission_context(actual: &MissionContext, schema: &str) {
    let MissionContext::Ir(actual) = actual;
    assert_eq!(actual, schema, "compiled mission cursor schema");
}

fn mission_probe(text: &str, needle: &str, path: &str) -> (Vec<String>, MissionContext) {
    use std::path::PathBuf;

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    {
        // This is a Vanilla scripted helper, not an engine command. Its
        // candidate requires the same definition evidence as other Templates.
        host.open_document(
            DocumentId::new("file:///tmp/common/scripted_triggers/mission-helper.txt"),
            1,
            "has_completed_idea_group_of_category = { always = yes }".to_owned(),
            Some(AbsPath::normalize(&PathBuf::from(
                "common/scripted_triggers/mission-helper.txt",
            ))),
        )
        .expect("open mission helper");
    }
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&PathBuf::from(path))),
    )
    .expect("open mission document");
    let snapshot = host.snapshot();
    let position =
        u32::try_from(text.find(needle).expect("needle") + needle.len()).expect("position");
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let ctx = {
        let fact = input
            .hir
            .as_ref()
            .unwrap()
            .schema_at(position)
            .expect("compiled mission context");
        MissionContext::Ir(
            snapshot
                .ir()
                .strings()
                .resolve(snapshot.ir().schema(fact.schema).name)
                .to_owned(),
        )
    };
    let result = complete(&snapshot, &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.clone())
        .collect::<Vec<_>>();
    (labels, ctx)
}

fn assert_sorted_labels_eq(labels: &[String], expected: &[&str], what: &str) {
    let mut actual = labels.to_vec();
    actual.sort();
    let mut want = expected.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    want.sort();
    assert_eq!(actual, want, "{what}: {labels:?}");
}

#[test]
fn single_line_block_trailing_whitespace_completes_statement_keys() {
    let text = "country_event = { option = { add_prestige = 1  } }\n";
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/single-line-statement.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let position =
        u32::try_from(text.find("1  }").expect("trailing whitespace") + 2).expect("position");
    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "add_prestige"),
        "whitespace after a complete statement inside a single-line block must complete keys: {:?}",
        items
            .iter()
            .map(|item| item.label.as_str())
            .take(30)
            .collect::<Vec<_>>()
    );
}

#[test]
fn same_line_second_statement_completion_filters_by_prefix() {
    let text = "country_event = { option = { add_prestige = 1 add_pr } }\n";
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/same-line-continuation.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let position =
        u32::try_from(text.find("add_pr }").expect("continuation prefix") + 6).expect("position");
    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "add_prestige"),
        "a same-line second statement must complete prefix-matched keys: {:?}",
        items
            .iter()
            .map(|item| item.label.as_str())
            .take(30)
            .collect::<Vec<_>>()
    );
    assert!(
        !items.iter().any(|item| item.label == "random_list"),
        "keys outside the continuation prefix must stay filtered out: {:?}",
        items
            .iter()
            .map(|item| item.label.as_str())
            .take(30)
            .collect::<Vec<_>>()
    );
}

mod cache;

mod roots;

mod values;

mod quoted;

mod assets;

mod parameters;

mod scopes;

mod dynamic;
