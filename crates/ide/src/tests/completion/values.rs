use super::*;

#[test]
fn leaf_value_exact_literals_and_date_keys_avoid_arbitrary_samples() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"trigger": {"fields": {"container": {"body": "container", "card": "0..*"}}}, "container": {"fields": {"exact_block": [{"list": "'leader'", "card": "0..*"}, {"value": "'leader'", "card": "0..*"}]}, "patterns": [{"key": "date", "value": "bool", "card": "0..*"}]}}}),
    );

    let id = DocumentId::new("file:///tmp/events/test.txt");

    // Inside the leaf-value container the exact literal completes as a key.
    let block_text = "trigger = { container = { exact_block = { lea } } }";
    host.open_document(id.clone(), 1, block_text.to_owned(), None)
        .expect("open block document");
    let block_position =
        u32::try_from(block_text.find("lea").expect("literal prefix") + 2).expect("position");
    let block_result = complete(&host.snapshot(), &id, block_position);
    assert!(
        block_result.items.iter().any(|item| item.label == "leader"),
        "an exact leaf-value container must complete the literal: {:?}",
        block_result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );

    // A bare value of the value_clause inherits the leaf-value literal as well.
    let bare_text = "trigger = { container = { exact_block = lea } }";
    host.stage_document_text(&id, 2, bare_text.to_owned())
        .expect("stage bare document");
    let prepared = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare bare document");
    assert!(host.commit_prepared_document(prepared));
    let bare_position =
        u32::try_from(bare_text.find("lea").expect("literal prefix") + 2).expect("position");
    let bare_result = complete(&host.snapshot(), &id, bare_position);
    assert!(
        bare_result.items.iter().any(|item| item.label == "leader"),
        "a value_clause bare value must complete the leaf-value literal: {:?}",
        bare_result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );

    // Date-keyed rules validate the key shape, but do not offer an arbitrary campaign date.
    let date_text = "trigger = { container = {  } }";
    host.stage_document_text(&id, 3, date_text.to_owned())
        .expect("stage date document");
    let prepared = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare date document");
    assert!(host.commit_prepared_document(prepared));
    let date_result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(
            date_text.find("container = {").expect("container block") + "container = {".len() + 1,
        )
        .expect("position"),
    );
    assert!(
        date_result
            .items
            .iter()
            .all(|item| item.label != "1444.11.11"),
        "date-keyed rules must not offer an arbitrary campaign date: {:?}",
        date_result.items
    );
}

#[test]
fn open_ended_value_types_do_not_offer_arbitrary_samples() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"trigger": {"fields": {"fixture_int_value": {"value": "int[1..10]"}, "fixture_float_value": {"value": "float[1.5..2.5]"}, "fixture_date_value": {"value": "date"}}}}}),
    );
    for (index, key) in [
        "fixture_int_value",
        "fixture_float_value",
        "fixture_date_value",
    ]
    .into_iter()
    .enumerate()
    {
        let id = DocumentId::new(format!("file:///tmp/events/open-ended-{index}.txt"));
        let text = format!("trigger = {{ {key} = ");
        host.open_document(id.clone(), 1, text.clone(), None)
            .expect("open document");
        let result = complete(
            &host.snapshot(),
            &id,
            u32::try_from(text.len()).expect("position"),
        );
        assert!(
            result.items.is_empty(),
            "{key} must not offer arbitrary numeric/date samples: {:?}",
            result.items
        );
    }
}

#[test]
fn semantic_rules_drive_value_completion_and_hover() {
    let (host, id) = semantic_snapshot("trigger = { foo = yes }\n");
    let snapshot = host.snapshot();
    let value = u32::try_from("trigger = { foo = ".len()).expect("offset");
    let result = complete(&snapshot, &id, value);
    assert!(result.items.iter().any(|item| item.label == "yes"));
    let property = u32::try_from("trigger = { ".len() + 1).expect("offset");
    let property_hover = hover(&snapshot, &id, property).expect("semantic hover");
    assert!(property_hover.contents.contains("### Trigger `foo`"));
    assert!(property_hover.contents.starts_with("### Trigger `foo`"));
    assert!(property_hover.contents.contains("| Any | `yes` or `no` |"));

    assert!(!property_hover.contents.contains("context: `trigger`"));
    assert!(!property_hover.contents.contains("shape: `scalar`"));
    assert!(!property_hover.contents.contains("Provenance"));

    let value_position = u32::try_from("trigger = { foo = yes".find("yes").expect("value") + 1)
        .expect("value offset");
    let value_hover = hover(&snapshot, &id, value_position).expect("value hover");
    assert!(value_hover.contents.contains("### Trigger value `yes`"));
    assert!(value_hover.contents.starts_with("### Trigger value `yes`"));
    assert!(!value_hover.contents.contains("Invalid value"));

    let (invalid_host, invalid_id) = semantic_snapshot("trigger = { foo = maybe }\n");
    let invalid_text = "trigger = { foo = maybe }\n";
    let invalid_position = u32::try_from(invalid_text.find("maybe").expect("invalid value") + 1)
        .expect("invalid offset");
    let invalid_hover = hover(&invalid_host.snapshot(), &invalid_id, invalid_position)
        .expect("invalid value hover");
    assert!(
        invalid_hover
            .contents
            .contains("**Invalid value.** `maybe` must be yes or no.")
    );
}

#[test]
fn key_completion_inserts_equals_for_scalars_and_skeletons_for_blocks() {
    let patch = serde_json::json!({"schemas": {"trigger": {"fields": {"foo": {"value": "scalar"}, "bar": {"body": "trigger"}}}}});
    let scalar = "trigger = { fo";
    let (scalar_host, scalar_id) = {
        let mut host = fixture_host(patch.clone());
        let id = DocumentId::new("file:///tmp/events/test.txt");
        host.open_document(id.clone(), 1, scalar.to_owned(), None)
            .expect("open");
        (host, id)
    };
    let scalar_result = complete(
        &scalar_host.snapshot(),
        &scalar_id,
        u32::try_from(scalar.find("fo").expect("prefix") + 1).expect("position"),
    );
    let foo = scalar_result
        .items
        .iter()
        .find(|item| item.label == "foo")
        .expect("scalar rule item");
    assert_eq!(crate::snippet_plain_text(&foo.insert_text), "foo = ");

    let existing = "trigger = { ba = yes }";
    let mut existing_host = fixture_host(patch.clone());
    let existing_id = DocumentId::new("file:///tmp/events/test.txt");
    existing_host
        .open_document(existing_id.clone(), 1, existing.to_owned(), None)
        .expect("open existing assignment");
    let existing_result = complete(
        &existing_host.snapshot(),
        &existing_id,
        u32::try_from(existing.find("ba").expect("existing key") + 1).expect("position"),
    );
    let replacement = existing_result
        .items
        .iter()
        .find(|item| item.label == "bar")
        .expect("replacement key item");
    assert_eq!(replacement.insert_text, "bar");

    let block = "trigger = {\n\tba";
    let mut block_host = fixture_host(patch);
    let block_id = DocumentId::new("file:///tmp/events/test.txt");
    block_host
        .open_document(block_id.clone(), 1, block.to_owned(), None)
        .expect("open");
    let block_result = complete(
        &block_host.snapshot(),
        &block_id,
        u32::try_from(block.find("ba").expect("prefix") + 1).expect("position"),
    );
    let bar = block_result
        .items
        .iter()
        .find(|item| item.label == "bar")
        .expect("block rule item");
    assert_eq!(bar.insert_text, "bar = {\n\t$0\n}");
}

#[test]
fn limit_clause_value_position_completes_bool_values() {
    let text = concat!(
        "country_event = {\n",
        "  option = {\n",
        "    if = {\n",
        "      limit = { always = \n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/limit-value.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let offset = text.find("always = ").expect("value position");
    let position = u32::try_from(offset).expect("position").saturating_add(9);
    let completion = complete(&snapshot, &id, position);
    assert!(
        completion.items.iter().any(|item| item.label == "yes"),
        "bool value must complete after a trigger key inside a limit clause: {:?}",
        completion
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn value_position_with_prefix_still_completes_values() {
    let (host, id) = semantic_snapshot("trigger = { foo = ye }\n");
    let position = u32::try_from("trigger = { foo = ye".len()).expect("position");
    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "yes")
            && !items.iter().any(|item| item.label == "no"),
        "a genuine value position with a typed prefix must keep completing values: {items:?}"
    );
}

#[test]
fn export_to_variable_completes_numeric_trigger_value_references() {
    let text = "country_event = { trigger = {\n\tvariable_arithmetic_trigger = {\n\t\texport_to_variable = {\n\t\t\twhich = guards\n\t\t\tvalue = trigger_value:num_of_rev\n\t\t}\n\t\t}\n} }\n";
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let position = u32::try_from(text.find("num_of_rev").expect("prefix") + "num_of_rev".len())
        .expect("completion position");
    let completion = complete(&host.snapshot(), &id, position);
    assert!(
        completion
            .items
            .iter()
            .any(|item| item.label == "trigger_value:num_of_revolutionary_guard"),
        "typed-prefix value completion must offer numeric triggers: {:?}",
        completion
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}
