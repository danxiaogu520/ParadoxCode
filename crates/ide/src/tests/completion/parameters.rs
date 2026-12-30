use super::*;

#[test]
fn scripted_definition_completion_snippet_includes_parameters() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let root = std::env::temp_dir().join(format!("ide-snippet-{}", std::process::id()));
    fs::create_dir_all(root.join("common/scripted_effects")).expect("effect directory");
    fs::create_dir_all(root.join("common/scripted_triggers")).expect("trigger directory");
    fs::write(
        root.join("common/scripted_effects/00_test.txt"),
        concat!(
            "apply = { value = $zeta$ [[alpha] enabled = yes ] }\n",
            "plain = { add_prestige = 1 }\n",
            "scalar = { add_prestige = $amount$ }\n",
            "optional_only = { [[value] add_prestige = $value$ ] }\n",
            "tier = { if = { limit = { always = yes } add_base_tax = $type$ } ",
            "else = { add_base_production = $type$ } }\n",
            "grand = { hire_advisor = { type = $type$ } [[skill] skill = $skill$ ] }\n",
            "both = { add_prestige = $zeta$ extend_province_modifier = ",
            "{ name = $MODIFIER$ duration = $DURATION$ } }\n",
        ),
    )
    .expect("scripted effect definition");
    fs::write(
        root.join("common/scripted_triggers/00_test.txt"),
        "check = { always = yes }\n",
    )
    .expect("scripted trigger definition");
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
    host.refresh_source_roots().expect("scan effect definition");
    let id = DocumentId::new("file:///tmp/events/snippet.txt");
    let text = "country_event = { immediate = { ap";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let position = u32::try_from(text.find("ap").expect("prefix") + 1).expect("position");
    let completion = complete(&host.snapshot(), &id, position);
    let snippet = completion
        .items
        .iter()
        .find(|item| item.label == "apply")
        .expect("scripted effect item");
    assert_eq!(snippet.kind, CompletionKind::DynamicDefinition);
    assert_eq!(snippet.insert_text, "apply = {\n\tzeta = $0\n}");

    let trigger_id = DocumentId::new("file:///tmp/events/snippet-trigger.txt");
    let trigger_text = "country_event = { trigger = { ch";
    host.open_document(trigger_id.clone(), 1, trigger_text.to_owned(), None)
        .expect("open trigger completion document");
    let trigger_completion = complete(
        &host.snapshot(),
        &trigger_id,
        u32::try_from(trigger_text.find("ch").expect("trigger prefix") + 1)
            .expect("trigger position"),
    );
    let trigger_dynamic = trigger_completion
        .items
        .iter()
        .find(|item| item.label == "check")
        .expect("scripted trigger item");
    assert_eq!(trigger_dynamic.kind, CompletionKind::DynamicDefinition);
    assert_eq!(
        crate::semantic::scripted_definition_snippet(&host.snapshot(), "scripted_effect", "plain"),
        "plain = yes"
    );
    assert_eq!(
        crate::semantic::scripted_definition_snippet(&host.snapshot(), "scripted_effect", "scalar"),
        "scalar = {\n\tamount = $0\n}"
    );
    assert_eq!(
        crate::semantic::scripted_definition_snippet(
            &host.snapshot(),
            "scripted_effect",
            "optional_only"
        ),
        // Every parameter sits inside a `[[optional]]` chunk, so the block
        // skeleton carries no tabstops; the scalar form stays reserved for
        // parameterless definitions.
        "optional_only = {\n\t$0\n}"
    );
    assert_eq!(
        crate::semantic::scripted_definition_snippet(&host.snapshot(), "scripted_effect", "tier"),
        // Runtime-branch-local uses are still effectively required: the game
        // substitutes the body textually regardless of which branch runs.
        "tier = {\n\ttype = $0\n}"
    );
    assert_eq!(
        crate::semantic::scripted_definition_snippet(&host.snapshot(), "scripted_effect", "grand"),
        // `type = $type$` relays into a builtin effect (not a dynamic
        // definition), so the same-named forwarding exemption does not apply.
        "grand = {\n\ttype = $0\n}"
    );
    assert_eq!(
        crate::semantic::scripted_definition_snippet(&host.snapshot(), "scripted_effect", "both"),
        // Multiple tabstops: numbering runs over the prefilled parameters,
        // with the final one doubling as the cursor's resting position.
        "both = {\n\tzeta = $1\n\tMODIFIER = $2\n\tDURATION = $0\n}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_call_blocks_complete_only_the_owners_parameter_keys() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-call-keys-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        concat!(
            "scaled = { add_prestige = $AMOUNT$ custom_tooltip = $TOOLTIP$ }\n",
            "other = { add_stability = $OTHER$ }\n",
        ),
    )
    .expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/dynamic-call-keys.txt");
    let text = "country_event = { immediate = { scaled = { AM } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let position = u32::try_from(text.find("AM }").expect("prefix") + 2).expect("position");

    let items = complete(&host.snapshot(), &id, position).items;
    let amount = items
        .iter()
        .find(|item| item.label == "AMOUNT")
        .unwrap_or_else(|| panic!("missing owner parameter completion: {items:?}"));
    assert_eq!(amount.kind, CompletionKind::DynamicParameter);
    assert_eq!(amount.detail, "parameter");
    assert!(items.iter().all(|item| item.label != "OTHER"), "{items:?}");
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_argument_values_follow_direct_and_nested_body_constraints() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-call-values-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        concat!(
            "direct_bool = { elector = $VALUE$ }\n",
            "direct_float = { add_prestige = $VALUE$ }\n",
            "inner_bool = { elector = $VALUE$ }\n",
            "outer_bool = { inner_bool = { VALUE = $OUTER$ } }\n",
        ),
    )
    .expect("dynamic definitions");
    let triggers = root.join("common/scripted_triggers");
    std::fs::create_dir_all(&triggers).expect("trigger definition directory");
    std::fs::write(
        triggers.join("00_complete.txt"),
        "bool_trigger = { uses_karma = $VALUE$ }\n",
    )
    .expect("dynamic trigger definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let cases = [
        ("direct_bool", "VALUE", &["yes", "no"][..]),
        ("direct_float", "VALUE", &[][..]),
        ("outer_bool", "OUTER", &["yes", "no"][..]),
    ];
    for (index, (definition_name, parameter, expected)) in cases.into_iter().enumerate() {
        let id = DocumentId::new(format!("file:///tmp/events/dynamic-value-{index}.txt"));
        let text = format!(
            "country_event = {{ immediate = {{ {definition_name} = {{ {parameter} =  }} }} }}\n"
        );
        host.open_document(id.clone(), 1, text.clone(), None)
            .expect("open call");
        let position =
            u32::try_from(text.find("=  }").expect("empty value") + 2).expect("position");
        let items = complete(&host.snapshot(), &id, position).items;
        let labels = items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>();
        for label in expected {
            assert!(
                labels.contains(label),
                "{definition_name}.{parameter} missing {label}: {items:?}"
            );
        }
        if definition_name == "direct_float" {
            assert!(
                labels.iter().all(|label| *label != "0"),
                "open-ended float dynamic arguments must not offer `0`: {items:?}"
            );
        }
    }
    let trigger_id = DocumentId::new("file:///tmp/events/dynamic-trigger-value.txt");
    let trigger_text = "country_event = { trigger = { bool_trigger = { VALUE =  } } }\n";
    host.open_document(trigger_id.clone(), 1, trigger_text.to_owned(), None)
        .expect("open trigger call");
    let trigger_position =
        u32::try_from(trigger_text.find("=  }").expect("empty value") + 2).expect("position");
    let trigger_items = complete(&host.snapshot(), &trigger_id, trigger_position).items;
    assert!(
        trigger_items.iter().any(|item| item.label == "yes"),
        "scripted trigger constraint missing: {trigger_items:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_affixed_value_arguments_complete_stripped_members() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-affixed-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_affixed.txt"),
        "spawn_reb_host = { spawn_rebels = { type = $RT$_rebels } }\n",
    )
    .expect("dynamic definitions");
    let rebel_types = root.join("common/rebel_types");
    std::fs::create_dir_all(&rebel_types).expect("rebel types directory");
    std::fs::write(
        rebel_types.join("00_test.txt"),
        concat!("catholic_rebels = { }\n", "sunni_rebels = { }\n",),
    )
    .expect("rebel types");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let id = DocumentId::new("file:///tmp/events/dynamic-affixed-value.txt");
    let text = "country_event = { immediate = { spawn_reb_host = { RT =  } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let position = u32::try_from(text.find("=  }").expect("empty value") + 2).expect("position");
    let items = complete(&host.snapshot(), &id, position).items;
    let labels = items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    // Members render as `<argument>_rebels`: candidates carry the bare name.
    assert!(
        labels.contains(&"catholic") && labels.contains(&"sunni"),
        "stripped workspace members missing: {items:?}"
    );
    // The exact alias `religious_rebels` strips to `religious`.
    assert!(
        labels.contains(&"religious"),
        "stripped exact alias missing: {items:?}"
    );
    assert!(
        !labels.iter().any(|label| label.ends_with("_rebels")),
        "candidates must be stripped of the render suffix: {items:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_bodies_complete_owner_local_dollar_parameters() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-param-complete-{nonce}"));
    let path = root.join("common/scripted_effects/00_complete.txt");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let id = DocumentId::new("file:///tmp/common/scripted_effects/00_complete.txt");
    let text =
        "probe = { add_prestige = $PRESTIGE$ custom_tooltip = $TOOLTIP$ add_stability = $ }\n";
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open dynamic definition");
    let position =
        u32::try_from(text.find("$ }").expect("incomplete parameter") + 1).expect("position");

    let result = complete(&host.snapshot(), &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(labels.contains(&"$PRESTIGE$"), "{labels:?}");
    assert!(labels.contains(&"$TOOLTIP$"), "{labels:?}");
    assert!(result.items.iter().all(|item| {
        item.replacement_range == TextRange::new(position - 1, position).expect("range")
    }));
}

#[test]
fn dollar_completion_does_not_leak_parameters_between_dynamic_owners() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-param-owner-{nonce}"));
    let path = root.join("common/scripted_effects/00_complete.txt");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let id = DocumentId::new("file:///tmp/common/scripted_effects/00_complete.txt");
    let text = concat!(
        "first = { add_prestige = $FIRST$ }\n",
        "second = { add_prestige = $SECOND$ add_stability = $ }\n",
    );
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open dynamic definitions");
    let position =
        u32::try_from(text.rfind("$ }").expect("incomplete parameter") + 1).expect("position");

    let labels = complete(&host.snapshot(), &id, position)
        .items
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>();
    assert!(labels.iter().any(|label| label == "$SECOND$"), "{labels:?}");
    assert!(!labels.iter().any(|label| label == "$FIRST$"), "{labels:?}");
}

#[test]
fn dynamic_key_position_parameter_completes_command_names() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-key-cmd-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        "dispatch = { $CMD$ = yes }\n",
    )
    .expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/dynamic-key-cmd.txt");
    let text = "country_event = { immediate = { dispatch = { CMD =  } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let completion = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.find("CMD = ").expect("anchor") + 6).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"set_emperor") && !labels.contains(&"add_prestige"),
        "whole-key candidates must accept the actual `yes` operand: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.starts_with("all_") || label.starts_with("any_")),
        "scope-link garbage must not leak into key-dispatched arguments: {labels:?}"
    );
    assert!(
        !completion
            .items
            .iter()
            .any(|item| item.detail == "scope link" || item.detail == "scope"),
        "scope-expression candidates must not survive the fallback suppression: {:?}",
        completion.items
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_affixed_key_parameter_completes_stripped_key_members() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-key-affix-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        concat!(
            "stat_change = { change_$STAT$ = 1 add_$STAT$_power = 100 }\n",
            "single_affix = { change_$STAT$ = 1 }\n",
        ),
    )
    .expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let id = DocumentId::new("file:///tmp/events/dynamic-key-affix.txt");
    let text = "country_event = { immediate = { stat_change = { STAT =  } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let completion = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.find("STAT = ").expect("anchor") + 7).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    for expected in ["adm", "dip", "mil"] {
        assert!(
            labels.contains(&expected),
            "affixed key sites must derive {expected}: {labels:?}"
        );
    }
    // `change_heir_adm` matches the first affix, but `add_heir_adm_power` does
    // not exist, so the intersection must drop it.
    assert!(
        !labels.iter().any(|label| label.contains("heir")),
        "candidates failing one affixed site must be intersected away: {labels:?}"
    );
    assert!(
        !labels.contains(&"yes"),
        "affixed key sites offer rendered names only: {labels:?}"
    );

    let single_id = DocumentId::new("file:///tmp/events/dynamic-key-affix-single.txt");
    let single_text = "country_event = { immediate = { single_affix = { STAT =  } } }\n";
    host.open_document(single_id.clone(), 1, single_text.to_owned(), None)
        .expect("open single call");
    let completion = complete(
        &host.snapshot(),
        &single_id,
        u32::try_from(single_text.find("STAT = ").expect("anchor") + 7).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"adm") && labels.iter().any(|label| label.contains("heir")),
        "a single affixed site keeps every matching middle segment: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}
