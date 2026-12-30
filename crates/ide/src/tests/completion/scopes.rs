use super::*;

#[test]
fn dynamic_argument_value_inference_handles_conditionals_scope_and_conflicts() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-value-kinds-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        concat!(
            "conditional = { [[FLAG] elector = $VALUE$ ] [[!FLAG] custom_tooltip = $VALUE$ ] }\n",
            "scoped = { join_trade_league = $WHO$ }\n",
            "nested_scoped = { owner = { join_trade_league = $WHO$ } }\n",
            "conflict = { elector = $VALUE$ custom_tooltip = $VALUE$ }\n",
            "cycle_a = { cycle_b = { VALUE = $VALUE$ } }\n",
            "cycle_b = { cycle_a = { VALUE = $VALUE$ } }\n",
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
    let localisation_id = DocumentId::new("file:///tmp/localisation/dynamic_l_english.yml");
    host.open_document(
        localisation_id,
        1,
        "l_english:\n dynamic_tip:0 \"Dynamic tip\"\n".to_owned(),
        None,
    )
    .expect("open localisation");

    let complete_argument = |host: &AnalysisHost, id_suffix: &str, body: &str| {
        let id = DocumentId::new(format!("file:///tmp/events/{id_suffix}.txt"));
        let text = format!("country_event = {{ immediate = {{ {body} }} }}\n");
        let mut host = host.clone();
        host.open_document(id.clone(), 1, text.clone(), None)
            .expect("open call");
        let position =
            u32::try_from(text.find("=  }").expect("empty target value") + 2).expect("position");
        complete(&host.snapshot(), &id, position).items
    };

    let active = complete_argument(
        &host,
        "conditional-active",
        "conditional = { FLAG = yes VALUE =  }",
    );
    assert!(active.iter().any(|item| item.label == "yes"), "{active:?}");
    assert!(active.iter().any(|item| item.label == "no"), "{active:?}");
    assert!(
        active.iter().all(|item| item.label != "dynamic_tip"),
        "inactive negative branch leaked: {active:?}"
    );

    let inactive = complete_argument(&host, "conditional-inactive", "conditional = { VALUE =  }");
    assert!(
        inactive.iter().any(|item| item.label == "dynamic_tip"),
        "negative branch localisation constraint missing: {inactive:?}"
    );
    assert!(
        inactive.iter().all(|item| item.label != "yes"),
        "inactive positive branch leaked: {inactive:?}"
    );

    let scoped = complete_argument(&host, "scoped", "scoped = { WHO =  }");
    assert!(
        scoped.iter().any(|item| item.label == "THIS"),
        "call-site scope candidates missing: {scoped:?}"
    );

    let nested_scope_id = DocumentId::new("file:///tmp/events/nested-scoped.txt");
    let nested_scope_text = "province_event = { immediate = { nested_scoped = { WHO =  } } }\n";
    host.open_document(
        nested_scope_id.clone(),
        1,
        nested_scope_text.to_owned(),
        None,
    )
    .expect("open nested scope call");
    let nested_scope_position =
        u32::try_from(nested_scope_text.find("=  }").expect("empty value") + 2).expect("position");
    let nested_scoped = complete(&host.snapshot(), &nested_scope_id, nested_scope_position).items;
    assert!(
        nested_scoped.iter().any(|item| item.label == "THIS"),
        "definition body scope transition was not applied: {nested_scoped:?}"
    );

    let conflict = complete_argument(&host, "conflict", "conflict = { VALUE =  }");
    assert!(
        conflict.is_empty(),
        "incompatible use-site constraints must not offer guesses: {conflict:?}"
    );
    let cycle = complete_argument(&host, "cycle", "cycle_a = { VALUE =  }");
    assert!(
        cycle.is_empty(),
        "unresolved recursion must not invent a scope domain: {cycle:?}"
    );
    assert!(
        cycle
            .iter()
            .all(|item| item.detail == "scope" || item.detail == "scope link"),
        "cyclic fallback must not guess unrelated value types: {cycle:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn vanilla_cache_dynamic_templates_preserve_nested_conditional_and_scope_semantics() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-cached-dynamic-semantics-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    let localisation = root.join("localisation");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::create_dir_all(&localisation).expect("localisation directory");
    std::fs::write(
        definitions.join("00_cached.txt"),
        concat!(
            "cached_inner = { elector = $VALUE$ }\n",
            "cached_outer = { cached_inner = { VALUE = $VALUE$ } }\n",
            "cached_conditional = { [[FLAG] elector = $VALUE$ ] [[!FLAG] custom_tooltip = $VALUE$ ] }\n",
            "cached_scoped = { owner = { join_trade_league = $WHO$ } }\n",
        ),
    )
    .expect("dynamic definitions");
    std::fs::write(
        localisation.join("cached_l_english.yml"),
        "l_english:\n cached_dynamic_tip:0 \"Cached dynamic tip\"\n",
    )
    .expect("localisation");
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
    let complete_argument = |host: &AnalysisHost, id_suffix: &str, event: &str, body: &str| {
        let id = DocumentId::new(format!("file:///tmp/events/{id_suffix}.txt"));
        let text = format!("{event} = {{ immediate = {{ {body} }} }}\n");
        let mut host = host.clone();
        host.open_document(id.clone(), 1, text.clone(), None)
            .expect("open call");
        let position =
            u32::try_from(text.find("=  }").expect("empty target value") + 2).expect("position");
        complete(&host.snapshot(), &id, position).items
    };

    let nested = complete_argument(
        &host,
        "cached-nested",
        "country_event",
        "cached_outer = { VALUE =  }",
    );
    assert!(nested.iter().any(|item| item.label == "yes"), "{nested:?}");

    let active = complete_argument(
        &host,
        "cached-conditional-active",
        "country_event",
        "cached_conditional = { FLAG = yes VALUE =  }",
    );
    assert!(active.iter().any(|item| item.label == "yes"), "{active:?}");
    assert!(
        active.iter().all(|item| item.label != "cached_dynamic_tip"),
        "inactive negative branch leaked from cached template: {active:?}"
    );

    let inactive = complete_argument(
        &host,
        "cached-conditional-inactive",
        "country_event",
        "cached_conditional = { VALUE =  }",
    );
    assert!(
        inactive
            .iter()
            .any(|item| item.label == "cached_dynamic_tip"),
        "negative branch was not restored from cached template: {inactive:?}"
    );
    assert!(
        inactive.iter().all(|item| item.label != "yes"),
        "inactive positive branch leaked from cached template: {inactive:?}"
    );

    let scoped = complete_argument(
        &host,
        "cached-scoped",
        "province_event",
        "cached_scoped = { WHO =  }",
    );
    assert!(
        scoped.iter().any(|item| item.label == "THIS"),
        "scope transition was not restored from cached template: {scoped:?}"
    );
}

#[test]
fn scope_value_completion_offers_intrinsics_links_and_chains() {
    let patch = serde_json::json!({"scopes":{"links":{"capital_scope":{"from":["country"],"to":"province"},"controller":{"from":["province"],"to":"country"},"emperor":{"from":["any"],"to":"country"}}},"schemas":{"trigger":{"fields":{"target":{"value":"scope<province>"},"country_target":{"value":"scope<country>"}}}}});
    let mut host = fixture_host(patch);
    for (index, key, expected, absent) in [
        (
            0,
            "target",
            vec!["THIS", "owner.capital_scope", "controller.capital_scope"],
            vec!["owner", "trade_node"],
        ),
        (
            1,
            "country_target",
            vec!["owner", "emperor"],
            vec!["trade_node"],
        ),
    ] {
        let id = DocumentId::new(format!("file:///tmp/scope-{index}.txt"));
        let text = format!("province_event = {{ trigger = {{ {key} = ");
        host.open_document(id.clone(), 1, text.clone(), None)
            .unwrap();
        let result = complete(&host.snapshot(), &id, u32::try_from(text.len()).unwrap());
        for name in expected {
            assert!(
                result.items.iter().any(|item| item.label == name),
                "{name}: {:?}",
                result.items
            );
        }
        for name in absent {
            assert!(
                result.items.iter().all(|item| item.label != name),
                "{name}: {:?}",
                result.items
            );
        }
    }
}

#[test]
fn dynamic_value_completion_covers_scope_expressions_and_same_named_enums() {
    let mut host = fixture_host(
        serde_json::json!({"enums": {"fixture_dynamic": ["member_a", "member_b"]}, "schemas": {"trigger": {"fields": {"dynamic_scope": {"value": "scope<any>"}, "dynamic_enum": {"value": "enum<fixture_dynamic>"}, "bool_value": {"value": "bool"}}}}}),
    );
    let id = DocumentId::new("file:///tmp/events/test.txt");

    // A scope-field dynamic value completes scope expressions and variable names.
    let scope_text = "trigger = { dynamic_scope = ";
    host.open_document(id.clone(), 1, scope_text.to_owned(), None)
        .expect("open scope document");
    let scope_result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(scope_text.len()).expect("position"),
    );
    assert!(
        scope_result.items.iter().any(|item| item.label == "ROOT"),
        "a dynamic scope value must complete scope expressions: {:?}",
        scope_result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        scope_result
            .items
            .iter()
            .filter(|item| item.label == "ROOT")
            .all(|item| item.kind == CompletionKind::Scope),
        "scope expressions must use the scope completion kind: {:?}",
        scope_result.items
    );

    // A dynamic value with a same-named static enum completes the enum members.
    let enum_text = "trigger = { dynamic_enum = memb";
    host.stage_document_text(&id, 2, enum_text.to_owned())
        .expect("stage enum document");
    let prepared = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare enum document");
    assert!(host.commit_prepared_document(prepared));
    let enum_result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(enum_text.find("memb").expect("prefix") + 2).expect("position"),
    );
    assert!(
        enum_result
            .items
            .iter()
            .any(|item| item.label == "member_a"),
        "a dynamic value must complete same-named static enum members: {:?}",
        enum_result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        enum_result
            .items
            .iter()
            .any(|item| item.label == "member_b")
    );
    assert!(
        enum_result
            .items
            .iter()
            .filter(|item| item.label == "member_a" || item.label == "member_b")
            .all(|item| item.kind == CompletionKind::EnumMember),
        "enum members must use the enum completion kind: {:?}",
        enum_result.items
    );

    // An ordinary value rule also completes when the cursor sits directly after `key = ` at
    // the end of the line (the half-open property range boundary).
    host.close_document(&id).expect("close enum document");
    let bool_text = "trigger = { bool_value = ";
    host.open_document(id.clone(), 1, bool_text.to_owned(), None)
        .expect("open bool document");
    let bool_result = complete(
        &host.snapshot(),
        &id,
        u32::try_from(bool_text.len()).expect("position"),
    );
    assert!(
        bool_result.items.iter().any(|item| item.label == "yes"),
        "a value rule must complete after an unfinished assignment: {:?}",
        bool_result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn scope_link_limit_clauses_complete_trigger_keys() {
    let limit_blocks = [
        "while = { limit = { has_glob } }",
        "else_if = { limit = { has_glob } }",
        "every_province = { limit = { has_glob } }",
        "random_owned_province = { limit = { has_glob } }",
    ];
    for line in limit_blocks {
        let text = format!("country_event = {{ option = {{ {line} }} }}\n");
        let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
        let id = DocumentId::new("file:///tmp/events/scope-link-limit.txt");
        host.open_document(id.clone(), 1, text.to_owned(), None)
            .expect("open");
        let snapshot = host.snapshot();
        let offset = text.find("has_glob").expect("completion prefix");
        let position = u32::try_from(offset).expect("position").saturating_add(8);
        let completion = complete(&snapshot, &id, position);
        assert!(
            completion
                .items
                .iter()
                .any(|item| item.label == "has_global_flag"),
            "limit clause under `{line}` must complete trigger keys: {:?}",
            completion
                .items
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn mission_potential_trigger_and_effect_blocks_enter_scoped_contexts() {
    let potential_text = concat!(
        "test_series = {\n",
        "  potential = {\n",
        "    \n",
        "  }\n",
        "  mission_a = {\n",
        "    icon = mission_unknown position = 1\n",
        "    trigger = {\n",
        "      \n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    // Series-level potential enters the generic trigger context; the instance-level
    // specialization rule must not leak into it.
    let (labels, ctx) = mission_probe(potential_text, "    \n", "missions/series-potential.txt");
    assert_mission_context(&ctx, "trigger");
    for label in ["ai", "always", "custom_trigger_tooltip", "has_country_flag"] {
        assert!(
            labels.iter().any(|item| item == label),
            "series potential must offer trigger `{label}`: {labels:?}"
        );
    }
    assert!(
        !labels.iter().any(|item| item == "mil_ideas"),
        "the mission-only specialization leaf must not appear in series potential: {labels:?}"
    );
    assert!(
        !labels.iter().any(|item| item == "slot"),
        "series keys must not leak into the trigger context: {labels:?}"
    );

    // Missions use the ordinary trigger reader, including loaded scripted triggers.
    let (labels, ctx) = mission_probe(potential_text, "      \n", "missions/instance-trigger.txt");
    assert_mission_context(&ctx, "trigger");
    for label in [
        "ai",
        "has_country_flag",
        "has_completed_idea_group_of_category",
    ] {
        assert!(
            labels.iter().any(|item| item == label),
            "instance trigger must offer `{label}`: {labels:?}"
        );
    }

    // The instance effect enters the effect context.
    let effect_text = concat!(
        "test_series = {\n",
        "  slot = 1\n",
        "  mission_a = {\n",
        "    icon = mission_unknown position = 1\n",
        "    effect = {\n",
        "      \n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let (labels, ctx) = mission_probe(effect_text, "      \n", "missions/instance-effect.txt");
    assert_mission_context(&ctx, "effect");
    for label in [
        "add_country_modifier",
        "country_event",
        "custom_tooltip",
        "define_advisor",
        "hidden_effect",
    ] {
        assert!(
            labels.iter().any(|item| item == label),
            "instance effect must offer `{label}`: {labels:?}"
        );
    }
    assert!(
        !labels.iter().any(|item| item == "slot"),
        "series keys must not leak into the effect context: {labels:?}"
    );
}

#[test]
fn dynamic_definition_completion_keeps_all_contracts_under_unknown_scope() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-unknown-scope-{nonce}"));
    let definitions = root.join("common/scripted_effects/00_defs.txt");
    let path = root.join("common/scripted_effects/00_open.txt");
    std::fs::create_dir_all(definitions.parent().expect("parent")).expect("definition directory");
    std::fs::write(
        &definitions,
        concat!(
            "prov_only = { add_base_tax = 1 }\n",
            "country_only = { join_trade_league = yes }\n",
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
    // A scripted-effect body has an unknown entry scope, so both contracts
    // stay offered while editing inside it.
    let id = DocumentId::new("file:///tmp/common/scripted_effects/00_open.txt");
    let text = "wrapper = {  }\n";
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open body");
    let completion = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.find("wrapper = { ").expect("anchor") + 12).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"prov_only") && labels.contains(&"country_only"),
        "unknown caller scope must not filter dynamic contracts: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_key_position_parameter_respects_site_scope() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-key-scope-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_complete.txt"),
        "scoped_dispatch = { every_owned_province = { $CMD$ = yes } }\n",
    )
    .expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/dynamic-key-scope.txt");
    let text = "country_event = { immediate = { scoped_dispatch = { CMD =  } } }\n";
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
        labels.contains(&"set_in_empire") && !labels.contains(&"add_base_tax"),
        "province-scoped keys must accept their fixed operand: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("add_prestige")),
        "country commands must be filtered at a province key site: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_body_completion_seeds_scope_from_own_contract() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-body-seed-{nonce}"));
    let definitions = root.join("common/scripted_effects/00_defs.txt");
    let path = root.join("common/scripted_effects/00_open.txt");
    std::fs::create_dir_all(definitions.parent().expect("parent")).expect("definition directory");
    std::fs::write(
        &definitions,
        concat!(
            "country_tool = { join_trade_league = yes }\n",
            "dual_tool = { every_owned_province = { add_base_tax = 1 } }\n",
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

    let id = DocumentId::new("file:///tmp/common/scripted_effects/00_open.txt");
    let text = "country_tool = {\n    join_trade_league = yes\n    \n}\n";
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open body");
    let completion = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.find("\n    \n}").expect("anchor") + 3).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"add_prestige"),
        "country-contract body must offer country commands: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("add_base_tax")),
        "province commands must be filtered inside a country-contract body: {labels:?}"
    );

    let dual_text = "dual_tool = {\n    every_owned_province = { add_base_tax = 1 }\n    \n}\n";
    host.close_document(&id).expect("close body");
    host.open_document(id.clone(), 2, dual_text.to_owned(), None)
        .expect("open dual body");
    let completion = complete(
        &host.snapshot(),
        &id,
        u32::try_from(dual_text.find("\n    \n}").expect("anchor") + 3).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"add_prestige") && labels.contains(&"add_base_tax"),
        "a multi-scope contract must not seed the body scope: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_trigger_body_completion_seeds_scope_from_own_contract() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-trigger-seed-{nonce}"));
    let path = root.join("common/scripted_triggers/00_complete.txt");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("definition directory");
    std::fs::write(&path, "country_gate = { num_of_cities = 1 }\n").expect("dynamic trigger");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan triggers");
    let id = DocumentId::new("file:///tmp/common/scripted_triggers/00_complete.txt");
    let text = "country_gate = {\n    num_of_cities = 1\n    \n}\n";
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("open body");
    let completion = complete(
        &host.snapshot(),
        &id,
        u32::try_from(text.find("\n    \n}").expect("anchor") + 3).expect("position"),
    );
    let labels = completion
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"always"),
        "any-scope triggers stay offered in a country-contract trigger body: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("has_building")),
        "province triggers must be filtered inside a country-contract trigger body: {labels:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}
