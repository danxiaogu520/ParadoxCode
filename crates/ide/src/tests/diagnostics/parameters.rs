use super::*;

#[test]
fn affixed_value_argument_validates_by_splicing_at_the_render_site() {
    let (mut host, root) = affixed_value_host(
        "splice",
        "spawn_reb_host = { spawn_rebels = { type = $RT$_rebels } }\n",
    );
    let id = DocumentId::new("file:///tmp/events/affixed-splice.txt");
    let text = concat!(
        "country_event = { immediate = { ",
        "spawn_reb_host = { RT = catholic } ",
        "spawn_reb_host = { RT = zzz } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    // `catholic` splices to `catholic_rebels`, a known rebel type: clean.
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("catholic")),
        "a spliced workspace member must not be flagged: {diagnostics:?}"
    );
    // `zzz` splices to `zzz_rebels`, which no matcher accepts.
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument
                && diagnostic.message.contains("renders as `zzz_rebels`")
        }),
        "an unsplicable affixed argument must be flagged with its rendered form: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_definitions_omit_missing_optional_forwarded_arguments() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-forwarded-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_validate.txt"),
        concat!(
            "inner = { [[optional] add_prestige = $optional$ ] }\n",
            "outer = { inner = { optional = \"$optional$\" } }\n",
            "composite = { set_country_flag = PREFIX_$optional$_END }\n",
            "protected = { [[optional] inner = { optional = \"$optional$\" } ] }\n",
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
    let id = DocumentId::new("file:///tmp/events/dynamic-forwarded.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { id = fixture.1 option = { outer = { } composite = { } protected = { } } }\n".to_owned(),
        None,
    )
    .expect("open call");

    let results = diagnostics(&host.snapshot(), &id);
    {
        // Forwarding "" still supplies the inner argument. Its numeric
        // consumer rejects the empty value, while a composite flag is valid.
        assert_eq!(results.len(), 1, "{results:?}");
        assert_eq!(results[0].code, DiagnosticCode::InvalidValue);
        assert!(results[0].message.contains("`outer`"), "{results:?}");
        assert!(results[0].message.contains("add_prestige"));
    }
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn cached_runtime_branch_dynamic_recomputes_optional_parameters_from_the_template() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-cached-legitimacy-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_legitimacy.txt"),
        concat!(
            "add_legitimacy_or_mil_power = { ",
            "if = { limit = { government = republic } ",
            "add_republican_tradition = $republican_tradition$ } ",
            "else = { add_legitimacy = $amount$ } }\n",
        ),
    )
    .expect("dynamic definition");
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut vanilla_host = eu4_host(rules.clone());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    vanilla_host
        .refresh_source_roots()
        .expect("scan definition");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    std::fs::remove_dir_all(&root).expect("discard source");

    let mut host = eu4_host(rules);
    host.install_index_cache(cache).expect("install cache");
    let id = DocumentId::new("file:///tmp/events/cached-legitimacy.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { immediate = { add_legitimacy_or_mil_power = { amount = 5 } } }\n"
            .to_owned(),
        None,
    )
    .expect("open call");

    let results = diagnostics(&host.snapshot(), &id);

    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::MissingArgument
                && diagnostic.message.contains("add_legitimacy_or_mil_power")
                && diagnostic.message.contains("republican_tradition")
        }),
        "cached templates must preserve required runtime-branch substitutions: {results:?}"
    );
}

#[test]
fn dynamic_calls_validate_required_and_duplicate_parameters() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-args-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    fs::create_dir_all(&definitions).expect("scripted effect directory");
    fs::write(
        definitions.join("definitions.txt"),
        "apply = { value = $amount$ [[optional] enabled = $optional$ ] }\n",
    )
    .expect("scripted effect definition");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/dynamic-arguments.txt");
    host.open_document(
        id.clone(),
        1,
        concat!(
            "country_event = { immediate = { ",
            "apply = { optional = yes } ",
            "apply = { amount = 1 amount = 2 } ",
            "} }\n",
        )
        .to_owned(),
        None,
    )
    .expect("open dynamic calls");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(results.iter().any(|item| {
        item.code == DiagnosticCode::MissingArgument
            && item
                .message
                .contains("missing required parameter(s): `amount`")
    }));
    assert!(results.iter().any(|item| {
        item.code == DiagnosticCode::DuplicateArgument
            && item.severity == 2
            && item
                .message
                .contains("parameter `amount` is provided more than once")
    }));

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_definition_parameters_do_not_trigger_value_or_key_diagnostics() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-placeholders-{nonce}"));
    let definition_path = root.join("common/scripted_effects/00_placeholders.txt");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let id = DocumentId::new("file:///tmp/common/scripted_effects/00_placeholders.txt");
    host.open_document(
        id.clone(),
        1,
        "probe = { add_prestige = $PRESTIGE$ $EFFECT$ = yes }\n".to_owned(),
        Some(AbsPath::normalize(&definition_path)),
    )
    .expect("open dynamic definition");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results.iter().all(|diagnostic| {
            !(diagnostic.code.is_value_issue() && diagnostic.message.contains("add_prestige"))
                && !(diagnostic.code == DiagnosticCode::UnknownKey
                    && diagnostic.message.contains("$EFFECT$"))
        }),
        "owner-local dynamic placeholders must defer binding-dependent checks: {results:?}"
    );
}

#[test]
fn dynamic_rule_call_site_validates_argument_values_and_dispatch_keys() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-expand-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_expand.txt"),
        concat!(
            "scaled = { add_prestige = $AMOUNT$ }\n",
            "dynamic = { $EFFECT$ = yes }\n",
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
    let id = DocumentId::new("file:///tmp/events/expanded.txt");
    let source = concat!(
        "country_event = { immediate = { ",
        "scaled = { AMOUNT = nope } ",
        "dynamic = { EFFECT = definitely_not_an_effect }",
        " } }\n",
    );
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open calls");

    let results = diagnostics(&host.snapshot(), &id);
    let amount_start = u32::try_from(source.find("nope").expect("amount value")).expect("range");
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument
                && diagnostic.range
                    == TextRange::new(amount_start, amount_start + 4).expect("amount range")
                && diagnostic
                    .message
                    .contains("for parameter `AMOUNT` of scripted `scaled`")
                && diagnostic
                    .message
                    .contains("does not match its usage in the definition body")
        }),
        "{results:?}"
    );
    let effect = "definitely_not_an_effect";
    let effect_start = u32::try_from(source.find(effect).expect("effect value")).expect("range");
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument
                && diagnostic.range
                    == TextRange::new(
                        effect_start,
                        effect_start + u32::try_from(effect.len()).expect("length"),
                    )
                    .expect("effect range")
                && diagnostic
                    .message
                    .contains("for parameter `EFFECT` of scripted `dynamic`")
                && diagnostic
                    .message
                    .contains("does not name a known effect key")
        }),
        "{results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_definitions_defer_parameterized_nested_invocations() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-forward-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    let definition_path = definitions.join("00_forward.txt");
    let definitions_source = concat!(
        "helper = { add_prestige = $AMOUNT$ }\n",
        "wrapper = { helper = $X$ }\n",
        "wrapper2 = { helper = { AMOUNT = $X$ } }\n",
        "wrapper3 = { helper = { $PARAM$ = $X$ } }\n",
        "numeric_helper = { [[1] always = $1$ ] }\n",
        "numeric_wrapper = { numeric_helper = { 1 = \"$1$\" } }\n",
    );
    std::fs::write(&definition_path, definitions_source).expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let definition_id = DocumentId::new("file:///tmp/common/scripted_effects/00_forward.txt");
    host.open_document(
        definition_id.clone(),
        1,
        definitions_source.to_owned(),
        Some(AbsPath::normalize(&definition_path)),
    )
    .expect("open definitions");

    let definition_diagnostics = diagnostics(&host.snapshot(), &definition_id);
    assert!(
        !definition_diagnostics.iter().any(|diagnostic| {
            diagnostic.message.contains("in expansion of `helper`")
                || diagnostic
                    .message
                    .contains("in expansion of `numeric_helper`")
                || diagnostic
                    .message
                    .contains("expansion requires parameter `AMOUNT`")
        }),
        "parameterized forwarding must be deferred: {definition_diagnostics:?}"
    );

    let call_id = DocumentId::new("file:///tmp/events/forward.txt");
    let call_source = concat!(
        "country_event = { immediate = { ",
        "wrapper2 = { X = nope }",
        " wrapper3 = { PARAM = AMOUNT X = nope }",
        " } }\n",
    );
    host.open_document(call_id.clone(), 1, call_source.to_owned(), None)
        .expect("open call");
    let call_diagnostics = diagnostics(&host.snapshot(), &call_id);
    // Forwarding edges borrow the callee parameter's own constraints: `X`
    // flows into `helper`'s `AMOUNT` (an `add_prestige` float site), so a
    // non-numeric binding is rejected at the outer call site.
    assert!(
        call_diagnostics.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument
                && diagnostic
                    .message
                    .contains("for parameter `X` of scripted `wrapper2`")
                && diagnostic
                    .message
                    .contains("does not match its usage in the definition body")
        }),
        "forwarded arguments inherit callee constraints: {call_diagnostics:?}"
    );
    assert!(
        call_diagnostics.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument
                && diagnostic
                    .message
                    .contains("for parameter `X` of scripted `wrapper3`")
        }),
        "rendered-key forwarding must also be constraint-checked: {call_diagnostics:?}"
    );
    // `$PARAM$ = $X$` inside `wrapper3` renders `helper`'s parameter NAME as a
    // key; argument blocks are not effect statements and must not dispatch.
    assert!(
        !call_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("does not name a known")),
        "argument-list keys are not dispatch keys: {call_diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_missing_required_parameter_is_reported_once() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-required-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_required.txt"),
        "helper = { add_prestige = $AMOUNT$ }\n",
    )
    .expect("dynamic definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definition");
    let id = DocumentId::new("file:///tmp/events/required.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { immediate = { helper = { } } }\n".to_owned(),
        None,
    )
    .expect("open call");

    let results = diagnostics(&host.snapshot(), &id);
    let missing = results
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == DiagnosticCode::MissingArgument
                && diagnostic.message.contains("AMOUNT")
        })
        .collect::<Vec<_>>();
    assert_eq!(missing.len(), 1, "{results:?}");
    assert!(missing[0].message.contains("missing required parameter"));
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_rule_arguments_reject_block_bindings_and_use_first_duplicate_scalar() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-binding-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_binding.txt"),
        "scaled = { add_prestige = $AMOUNT$ }\n",
    )
    .expect("dynamic definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definition");
    let id = DocumentId::new("file:///tmp/events/bindings.txt");
    let source = concat!(
        "country_event = { immediate = { ",
        "scaled = { AMOUNT = { foo = yes } } ",
        "scaled = { AMOUNT = nope AMOUNT = 1 }",
        " } }\n",
    );
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open calls");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument
                && diagnostic
                    .message
                    .contains("is used as a scalar value in its body")
                && diagnostic.message.contains("must be provided as one")
        }),
        "{results:?}"
    );
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::DuplicateArgument
                && diagnostic.severity == 2
                && diagnostic.message.contains("provided more than once")
        }),
        "{results:?}"
    );
    let first = source.find("nope").unwrap() as u32;
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidArgument && diagnostic.range.start() == first
        }),
        "only the first scalar is read: {results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn parameterized_flag_writes_admit_their_expansions() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-flag-patterns-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    // `built_dev_$building$` writes every expansion of `$building$`, so a
    // literal read of one expansion is reachable without a literal write.
    std::fs::write(
        effects.join("00_patterns.txt"),
        "unlock_building_dev = { set_province_flag = built_dev_$building$ }\n",
    )
    .expect("definition file");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/flag-patterns.txt");
    let text = "country_event = { id = pattern.1 trigger = { has_province_flag = built_dev_marketplace } immediate = { set_province_flag = built_$OTHER$ } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("built_dev_marketplace")),
        "a literal expansion of a parameterized write is reachable: {diagnostics:?}"
    );
}

#[test]
fn embedded_flag_templates_do_not_constrain_the_argument() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-embedded-flag-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    // `$target$_exclude` reads the rendered flag name, not the bare argument.
    std::fs::write(
        effects.join("00_exclusions.txt"),
        concat!(
            "best_province = { any_owned_province = { ",
            "limit = { NOT = { has_province_flag = $target$_exclude } } ",
            "save_event_target_as = $target$ } }\n",
            "write_exclusion = { any_owned_province = { set_province_flag = mission_province_target_exclude } }\n",
        ),
    )
    .expect("definition file");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/embedded-flag.txt");
    let text = "country_event = { id = embedded.1 immediate = { write_exclusion = yes best_province = { target = mission_province_target } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("mission_province_target")),
        "embedded flag templates constrain the rendered name, not the bare argument: {diagnostics:?}"
    );
}

#[test]
fn embedded_modifier_templates_do_not_constrain_the_argument() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-embedded-modifier-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    // `$privilege$_loyal` names a runtime-rendered modifier; the bare
    // argument names an estate privilege, which no modifier row accepts.
    std::fs::write(
        effects.join("00_loyal.txt"),
        concat!(
            "grant_loyal = { add_country_modifier = { ",
            "name = $privilege$_loyal duration = -1 } }\n",
        ),
    )
    .expect("definition file");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/embedded-modifier.txt");
    let text = "country_event = { id = loyal.1 immediate = { grant_loyal = { privilege = estate_nobles_royal_court_tasks } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().all(|diagnostic| !diagnostic
            .message
            .contains("value `estate_nobles_royal_court_tasks`")),
        "embedded modifier templates constrain the rendered name, not the bare argument: {diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("value `estate_nobles_royal_court_tasks_loyal`")),
        "{diagnostics:?}"
    );
}

#[test]
fn unresolved_dynamic_placeholders_do_not_become_symbol_errors() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/common/scripted_triggers/placeholders.txt");
    let text = "wrapper = { $global_trigger$ = yes custom_trigger_tooltip = { tooltip = $tooltip$ always = yes } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open placeholder definition");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results.iter().all(|diagnostic| {
            !(diagnostic.code.is_value_issue()
                || diagnostic.code == DiagnosticCode::UnknownLocalisationKey)
                || !diagnostic.message.contains('$')
        }),
        "unbound definition parameters cannot be resolved before invocation: {results:?}"
    );
}
