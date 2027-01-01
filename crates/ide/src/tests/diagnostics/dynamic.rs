use super::*;

#[test]
fn runtime_branch_dynamic_accepts_the_amount_only_legitimacy_call() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-legitimacy-branch-{nonce}"));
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
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definition");
    let id = DocumentId::new("file:///tmp/events/legitimacy-branch.txt");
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
        "runtime branches cannot omit text substitutions outside activation chunks: {results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_invocation_diagnostics_report_precise_messages() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-messages-{nonce}"));
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&effects).expect("scripted effects directory");
    let definitions_body = concat!(
        "stable = { add_stability = $AMT$ }\n",
        "noargs = { add_prestige = 1 }\n",
        "dynamic_dispatch = { $action$ = yes }\n",
        "weird = { totally_unknown_effect_xyz = yes }\n",
    );
    fs::write(effects.join("00_messages.txt"), definitions_body).expect("definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    // Definition bodies must keep the generic unknown-key message: an unknown
    // statement inside a definition is an unknown effect, not a parameter.
    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/00_messages.txt");
    host.open_document(
        definitions.clone(),
        1,
        definitions_body.to_owned(),
        Some(AbsPath::normalize(&effects.join("00_messages.txt"))),
    )
    .expect("open definitions");
    let definition_results = diagnostics(&host.snapshot(), &definitions);
    let body_unknown: Vec<&Diagnostic> = definition_results
        .iter()
        .filter(|item| {
            item.code == DiagnosticCode::UnknownKey
                && item.message.contains("totally_unknown_effect_xyz")
        })
        .collect();
    assert!(
        !body_unknown.is_empty(),
        "unknown statements in definition bodies stay diagnosable: {definition_results:?}"
    );
    assert!(
        body_unknown
            .iter()
            .all(|item| item.message.contains("unknown key")),
        "definition bodies must not be mistaken for invocation argument blocks: {body_unknown:?}"
    );

    let id = DocumentId::new("file:///tmp/events/dynamic-messages.txt");
    host.open_document(
        id.clone(),
        1,
        concat!(
            "country_event = { id = batch.1 immediate = { ",
            "stable = yes ",
            "stable = { AMT = { 1 } } ",
            "stable = { BOGUS = 1 } ",
            "noargs = yes ",
            "no_such_call = { X = 1 } ",
            "dynamic_dispatch = { root_op = yes } ",
            "} }\n",
        )
        .to_owned(),
        None,
    )
    .expect("open call sites");

    let results = diagnostics(&host.snapshot(), &id);

    // #3: scalar invocation of a parameterized definition gets the dedicated
    // missing-parameter message, not the generic value mismatch.
    assert!(
        results.iter().any(|item| {
            item.code == DiagnosticCode::MissingArgument
                && item.message.contains(
                    "missing required parameter(s): `AMT`; provide them in a parameter block",
                )
        }),
        "scalar calls must explain the missing parameters: {results:?}"
    );
    assert!(
        results
            .iter()
            .all(|item| !(item.code == DiagnosticCode::InvalidArgument
                && item.message.contains("value of `stable` does not match"))),
        "the generic value mismatch must not duplicate the dynamic message: {results:?}"
    );

    // #4: block-for-scalar arguments report only the dedicated message.
    assert!(
        results.iter().any(|item| {
            item.message
                .contains("parameter `AMT` of scripted `stable` is used as a scalar value")
        }),
        "block-for-scalar keeps its dedicated message: {results:?}"
    );
    assert!(
        results
            .iter()
            .all(|item| !(item.code == DiagnosticCode::InvalidArgument
                && item.message.contains("value of `AMT` does not match"))),
        "argument shape mismatches belong to the dynamic layer only: {results:?}"
    );

    // #5: unknown parameters name their owner and the known parameters.
    assert!(
        results.iter().any(|item| {
            item.code == DiagnosticCode::UnknownArgument
                && item
                    .message
                    .contains("unexpected parameter `BOGUS` of scripted `stable` (known: AMT)")
        }),
        "unknown parameters must name the scripted definition: {results:?}"
    );

    // Zero-parameter definitions stay legal as scalars.
    assert!(
        results
            .iter()
            .all(|item| !item.message.contains("`noargs`")),
        "zero-parameter scalar calls remain legal: {results:?}"
    );

    // Unresolved invocations keep the generic unknown-key message.
    assert!(
        results.iter().any(|item| {
            item.code == DiagnosticCode::UnknownKey
                && item
                    .message
                    .contains(if host.snapshot().ir().schemas.is_empty() {
                        "unknown key `no_such_call` in a"
                    } else {
                        "unknown key `no_such_call`"
                    })
        }),
        "unresolved invocations keep the generic message: {results:?}"
    );

    {
        // $action$ in the body substitutes the value supplied under the action argument.
        // Supplying an unrelated argument does not bind that parameter.
        assert!(
            results
                .iter()
                .any(|item| item.message.contains("unexpected parameter `root_op`")),
            "{results:?}"
        );
        // The unknown argument aborts compilation before substitution.
        assert!(
            !results
                .iter()
                .any(|item| item.code == DiagnosticCode::MissingArgument
                    && item
                        .message
                        .contains("missing required parameter(s): `action`")),
            "{results:?}"
        );
    }

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dollar_tokens_outside_dynamic_definitions_remain_diagnosable() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/literal-dollar.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { immediate = { add_prestige = $PRESTIGE$ $EFFECT$ = yes } }\n".to_owned(),
        None,
    )
    .expect("open ordinary script");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(results.iter().any(|diagnostic| {
        diagnostic.code == DiagnosticCode::InvalidValue
            && diagnostic.message.contains("add_prestige")
    }));
    assert!(results.iter().any(|diagnostic| {
        diagnostic.code == DiagnosticCode::UnknownKey && diagnostic.message.contains("$EFFECT$")
    }));
}

#[test]
fn all_optional_dynamic_definition_accepts_scalar_invocation() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-optional-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    // `cost` appears only inside a `[[cost] ... ]` conditional, so the
    // definition runs like a parameterless one when invoked `= yes`.
    std::fs::write(
        definitions.join("00_optional.txt"),
        concat!(
            "rebuild = { [[cost] ROOT = { add_treasury = -$cost$ } ] add_prestige = 1 }\n",
            "helper = { add_stability = $AMT$ }\n",
        ),
    )
    .expect("dynamic definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definition");
    let id = DocumentId::new("file:///tmp/events/optional.txt");
    host.open_document(
        id.clone(),
        1,
        concat!(
            "country_event = { immediate = { ",
            "rebuild = yes ",
            "helper = yes",
            " } }\n",
        )
        .to_owned(),
        None,
    )
    .expect("open call");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        !results
            .iter()
            .any(|diagnostic| diagnostic.message.contains("rebuild")),
        "all-optional definitions must accept the scalar form: {results:?}"
    );
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::MissingArgument
                && diagnostic.message.contains("missing required parameter")
        }),
        "required parameters keep demanding a binding block: {results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_definitions_activate_conditionals_and_report_cycles() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-cycle-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_expand.txt"),
        concat!(
            "conditional = { [[ENABLED] add_prestige = $AMOUNT$ ] }\n",
            "first = { second = yes }\n",
            "second = { first = yes }\n",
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
    let id = DocumentId::new("file:///tmp/events/cycle.txt");
    let source = concat!(
        "country_event = { immediate = { ",
        "conditional = { } ",
        "conditional = { ENABLED = yes } ",
        "first = yes",
        " } }\n",
    );
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open calls");

    let results = diagnostics(&host.snapshot(), &id);
    // `ENABLED = yes` activates the branch, making `AMOUNT` required for
    // this invocation; the call without `AMOUNT` is rejected at the call
    // site, from the persisted template alone.
    let branch_call_start =
        u32::try_from(source.find("conditional = { ENABLED").expect("branch call")).expect("range");
    assert!(
        results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::MissingArgument
                && diagnostic.range.start() == branch_call_start
                && diagnostic
                    .message
                    .contains("requires parameter(s) `AMOUNT` in the active branch")
        }),
        "{results:?}"
    );
    // The guard-less invocation leaves the branch inactive and stays clean.
    let plain_call_start =
        u32::try_from(source.find("conditional = { }").expect("plain call")).expect("range");
    assert!(
        !results.iter().any(|diagnostic| {
            diagnostic.range.start() == plain_call_start
                && diagnostic.message.contains("active branch")
        }),
        "{results:?}"
    );
    // Statically known cycles are now rejected at the definitions themselves
    // (Rust-style definition-site checking); the call site must not duplicate.
    assert!(
        !results
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::DynamicDefinitionCycle),
        "call site must not duplicate the definition-site report: {results:?}"
    );
    let snapshot = host.snapshot();
    let definitions_file = snapshot
        .source_files()
        .iter()
        .find(|(_, file)| {
            file.logical_path
                .as_str()
                .ends_with("scripted_effects/00_expand.txt")
        })
        .map(|(id, _)| id)
        .expect("definitions file is indexed");
    let definition_results = crate::source_file_diagnostics_with_cancellation(
        &snapshot,
        *definitions_file,
        &CancellationToken::new(),
    )
    .expect("definition diagnostics");
    assert!(
        definition_results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::DynamicDefinitionCycle
                && diagnostic.message.contains("`first`")
                && diagnostic.message.contains("binding/scope state")
        }),
        "the cycle must be reported at the participating definitions: {definition_results:?}"
    );
    assert!(
        definition_results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::DynamicDefinitionCycle
                && diagnostic.message.contains("`second`")
                && diagnostic.message.contains("binding/scope state")
        }),
        "both participants report the rotated cycle walk: {definition_results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn deeply_nested_dynamic_rule_chains_validate_without_expansion_budgets() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-depth-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    let mut source = String::new();
    for depth in 0..34 {
        source.push_str(&format!(
            "nested_{depth} = {{ nested_{} = yes }}\n",
            depth + 1
        ));
    }
    source.push_str("nested_34 = { add_prestige = 1 }\n");
    std::fs::write(definitions.join("00_depth.txt"), source).expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/depth.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { immediate = { nested_0 = yes } }\n".to_owned(),
        None,
    )
    .expect("open call");

    let results = diagnostics(&host.snapshot(), &id);
    // Row derivation has no node/depth budgets: a 35-deep chain validates the
    // same as a shallow one.
    assert!(
        !results
            .iter()
            .any(|diagnostic| diagnostic.message.contains("incomplete")),
        "{results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn template_recursion_are_reported_at_definition_sites() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-cycles-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    std::fs::write(
        effects.join("00_cycles.txt"),
        concat!(
            "ping = { pong = yes }\n",
            "pong = { ping = yes }\n",
            "loop_self = { loop_self = yes }\n",
            "honest = { add_prestige = 1 }\n",
            "dispatch = { $action$ = yes }\n",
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

    // The dynamic dispatch cycle only closes through a call-site binding:
    // `dispatch` renders its key to `relay`, and `relay` calls `dispatch`.
    std::fs::write(
        effects.join("01_dispatch.txt"),
        "relay = { dispatch = { action = relay } }\n",
    )
    .expect("dispatch definition");
    host.refresh_source_roots().expect("rescan dispatch");

    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/00_cycles.txt");
    let definition_text = std::fs::read_to_string(effects.join("00_cycles.txt")).expect("text");
    host.open_document(
        definitions.clone(),
        1,
        definition_text.clone(),
        Some(AbsPath::normalize(&effects.join("00_cycles.txt"))),
    )
    .expect("open definitions");
    let all = diagnostics(&host.snapshot(), &definitions);
    let cycles: Vec<&Diagnostic> = all
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::DynamicDefinitionCycle)
        .collect();

    let ping_offset = u32::try_from(definition_text.find("ping = ").expect("ping")).expect("u32");
    assert!(
        cycles.iter().any(|diagnostic| {
            diagnostic.message.contains("`ping`")
                && diagnostic.message.contains("binding/scope state")
                && diagnostic.range.start() == ping_offset
        }),
        "mutual recursion must be reported at the definition site: {cycles:?}"
    );
    let pong_offset = u32::try_from(
        definition_text
            .find("\npong = ")
            .map(|offset| offset + 1)
            .expect("pong"),
    )
    .expect("u32");
    assert!(
        cycles
            .iter()
            .any(|diagnostic| diagnostic.range.start() == pong_offset),
        "both cycle participants are reported at their definitions: {cycles:?}"
    );
    let self_offset =
        u32::try_from(definition_text.find("loop_self = ").expect("self")).expect("u32");
    assert!(
        cycles.iter().any(|diagnostic| {
            diagnostic.message.contains("binding/scope state")
                && diagnostic.range.start() == self_offset
        }),
        "self-recursion must be reported at the definition site: {cycles:?}"
    );
    let dispatch_offset =
        u32::try_from(definition_text.find("dispatch = ").expect("dispatch")).expect("u32");
    assert!(
        !cycles.iter().any(|diagnostic| {
            diagnostic.message.contains("`dispatch`") && diagnostic.range.start() == dispatch_offset
        }),
        "an unbound dispatch has no proven recursive concrete state: {cycles:?}"
    );
    assert!(
        !cycles
            .iter()
            .any(|diagnostic| diagnostic.message.contains("`honest`")),
        "acyclic definitions stay unreported: {cycles:?}"
    );

    // The runtime expansion guard stays silent for statically known cycles;
    // call sites must not re-report what the definitions already say.
    let event = DocumentId::new("file:///tmp/events/cycle_call.txt");
    host.open_document(
        event.clone(),
        1,
        "country_event = { id = cycle.1 immediate = { ping = yes } }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/cycle_call.txt",
        ))),
    )
    .expect("open call site");
    let event_diagnostics = diagnostics(&host.snapshot(), &event);
    assert!(
        !event_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::DynamicDefinitionCycle),
        "call sites no longer duplicate definition-site cycle reports: {event_diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_call_sites_are_validated_against_entry_contracts() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-call-sites-{nonce}"));
    let effects_dir = root.join("common/scripted_effects");
    let events_dir = root.join("events");
    std::fs::create_dir_all(&effects_dir).expect("effects directory");
    std::fs::create_dir_all(&events_dir).expect("events directory");
    let effects = concat!(
        "country_helper = { add_prestige = 1 }\n",
        "province_helper = { change_province_name = \"X\" }\n",
        "unconstrained_helper = { custom_tooltip = some_tip }\n",
    );
    std::fs::write(effects_dir.join("00_effects.txt"), effects).expect("dynamic definitions");
    let events = concat!(
        "country_event = {\n",
        "    id = call_site_test.1\n",
        "    title = call_site_test.1.t\n",
        "    option = { name = ok_country\n",
        "        country_helper = yes\n",
        "    }\n",
        "}\n",
        "country_event = {\n",
        "    id = call_site_test.2\n",
        "    title = call_site_test.2.t\n",
        "    option = { name = bad_province_dynamic\n",
        "        province_helper = yes\n",
        "    }\n",
        "}\n",
        "country_event = {\n",
        "    id = call_site_test.3\n",
        "    title = call_site_test.3.t\n",
        "    option = { name = ok_unconstrained\n",
        "        unconstrained_helper = yes\n",
        "    }\n",
        "}\n",
        "province_event = {\n",
        "    id = call_site_test.4\n",
        "    title = call_site_test.4.t\n",
        "    option = { name = ok_province\n",
        "        province_helper = yes\n",
        "    }\n",
        "}\n",
        "province_event = {\n",
        "    id = call_site_test.5\n",
        "    title = call_site_test.5.t\n",
        "    option = { name = bad_country_dynamic\n",
        "        country_helper = yes\n",
        "    }\n",
        "}\n",
    );
    std::fs::write(events_dir.join("call_sites.txt"), events).expect("event document");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let document = DocumentId::new("file:///tmp/events/call_sites.txt");
    host.open_document(
        document.clone(),
        1,
        events.to_owned(),
        Some(AbsPath::normalize(&events_dir.join("call_sites.txt"))),
    )
    .expect("open events");
    let snapshot = host.snapshot();
    let all = diagnostics(&snapshot, &document);
    // Dynamic call-site scope mismatches fold into `WrongScope`; the entry-contract
    // wording keeps them distinguishable from rule-driven scope findings.
    let mismatches: Vec<&Diagnostic> = all
        .iter()
        .filter(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidContext
                && diagnostic.message.contains("requires entry scope")
        })
        .collect();
    assert_eq!(
        mismatches.len(),
        2,
        "only the two cross-scope dynamic calls are reported: {all:?}"
    );

    let key_after = |anchor: &str, key: &str| -> TextRange {
        let anchor_at = events.find(anchor).unwrap_or_else(|| panic!("{anchor}"));
        let key_at = anchor_at
            + events[anchor_at..]
                .find(key)
                .unwrap_or_else(|| panic!("{key}"));
        let start = u32::try_from(key_at).expect("u32");
        TextRange::new(start, start + u32::try_from(key.len()).expect("u32")).expect("range")
    };
    let bad_country = key_after("bad_country_dynamic", "country_helper");
    let bad_province = key_after("bad_province_dynamic", "province_helper");
    let country_case = mismatches
        .iter()
        .find(|diagnostic| diagnostic.range == bad_country)
        .expect("country_helper mismatch reported at its key");
    assert_eq!(country_case.severity, Severity::Error);
    assert_eq!(
        country_case.message,
        "dynamic definition `country_helper` requires entry scope country but is called in `province` scope"
    );
    let province_case = mismatches
        .iter()
        .find(|diagnostic| diagnostic.range == bad_province)
        .expect("province_helper mismatch reported at its key");
    assert_eq!(
        province_case.message,
        "dynamic definition `province_helper` requires entry scope province but is called in `country` scope"
    );

    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn template_present_editing_hole_activates_guard_without_becoming_a_missing_key() {
    let (mut host, id) = quoted_script_snapshot("trigger = { guarded = { P = } }");
    host.open_document(
        DocumentId::new("file:///tmp/guarded-template.txt"),
        1,
        "__templates = { guarded = { [[P] foo = $Q$ ] } }".to_owned(),
        None,
    )
    .unwrap();
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::MissingArgument
                && value.message.contains("`Q`")),
        "{values:?}"
    );
    assert!(
        !values
            .iter()
            .any(|value| value.code == DiagnosticCode::MissingArgument
                && value.message.contains("`P`")),
        "{values:?}"
    );
}
