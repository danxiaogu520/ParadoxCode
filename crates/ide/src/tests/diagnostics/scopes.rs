use super::*;

#[test]
fn scalar_invocation_demands_activation_scoped_parameters_but_spares_pure_chunks() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-scalar-branch-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_scalar_branch.txt"),
        concat!(
            // `type` is used only inside runtime branches, but the scalar
            // form substitutes nothing, so the call cannot omit it.
            "tiered = { ",
            "if = { limit = { always = yes } add_base_tax = $type$ } ",
            "else = { add_base_production = $type$ } }\n",
            // Every parameter sits inside an activation chunk; the scalar
            // form runs the definition with the chunk dropped.
            "chunked = { [[value] add_prestige = $value$ ] }\n",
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
    let id = DocumentId::new("file:///tmp/events/scalar-branch.txt");
    let text = concat!(
        "country_event = { id = fixture.1 immediate = { ",
        "tiered = yes chunked = yes tiered = { } } ",
        "option = { always = yes } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open calls");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results.iter().any(|item| item.message.contains(
            "dynamic definition `tiered` is missing required parameter(s): `type`; provide them in a parameter block"
        )),
        "scalar call must demand the runtime-branch-local parameter: {results:?}"
    );
    assert!(
        results
            .iter()
            .filter(|item| item.message.contains("chunked"))
            .all(|item| !item.message.contains("missing required parameter")),
        "purely activation-scoped parameters stay omittable by the scalar form: {results:?}"
    );
    assert!(
        results
            .iter()
            .filter(|item| item.message.contains("missing required parameter"))
            .count()
            == if host.snapshot().ir().schemas.is_empty() {
                1
            } else {
                2
            },
        "IR requires runtime-branch substitutions in both scalar and block calls; legacy retains its lenient block contract: {results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn unknown_key_and_unknown_scope_are_independent_diagnostics() {
    let (host, id) = scope_fixture_snapshot("trigger = { unknown_key = yes scope = nowhere }\n");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::UnknownKey)
    );
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidValue)
    );
    assert_eq!(
        diagnostics
            .iter()
            .filter(|item| item.code == DiagnosticCode::InvalidValue)
            .count(),
        1
    );
}

#[test]
fn dynamic_rule_dispatch_accepts_known_keys_and_scope_registers() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-dispatch-ok-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_dispatch.txt"),
        concat!(
            "handler = { $EFFECT$ = yes }\n",
            "scoped = { $SCOPE$ = { add_prestige = 1 } }\n",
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
    let id = DocumentId::new("file:///tmp/events/dispatch-ok.txt");
    let source = concat!(
        "country_event = { immediate = { ",
        "handler = { EFFECT = add_prestige } ",
        "scoped = { SCOPE = ROOT }",
        " } }\n",
    );
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open calls");

    // Rendered keys that name real effects or scope registers must pass the
    // dispatch check without instantiation.
    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        !results.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.message.contains("does not name a known")
        }),
        "{results:?}"
    );
    let snapshot = host.snapshot();
    let handler =
        crate::semantic::dynamic_definition_summary(&snapshot, "scripted_effect", "handler")
            .expect("handler row");
    assert!(
        handler
            .parameters
            .iter()
            .any(|parameter| parameter.name == "EFFECT"),
        "{handler:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn named_event_targets_are_valid_scope_values_and_wrappers() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/named-event-targets.txt");
    let text = "country_event = { id = target.1 trigger = { war_with = event_target:agenda_country event_target:agenda_country = { exists = yes } } immediate = { event_target:agenda_province = { add_base_tax = 1 } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().all(|diagnostic| {
            !diagnostic.message.contains("event_target:agenda_country")
                && !diagnostic.message.contains("event_target:agenda_province")
        }),
        "named event targets should stay conservative until runtime: {diagnostics:?}"
    );
}

#[test]
fn runtime_event_targets_and_exiled_characters_remain_valid() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/runtime-targets.txt");
    let text = concat!(
        "country_event = { id = target.2 ",
        "trigger = { has_saved_event_target = engine_supplied_target } ",
        "immediate = { exile_ruler_as = { name = saved_ruler } set_ruler = saved_ruler ",
        "exile_heir_as = saved_heir set_heir = saved_heir } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().all(|diagnostic| {
            diagnostic.code != DiagnosticCode::InvalidValue
                || (!diagnostic.message.contains("has_saved_event_target")
                    && !diagnostic.message.contains("set_ruler")
                    && !diagnostic.message.contains("set_heir"))
        }),
        "runtime targets and locally exiled characters must validate: {diagnostics:?}"
    );
}
