use super::*;

#[test]
fn quoted_script_diagnostics_reuse_semantic_validation_with_exact_ranges() {
    let text = "trigger = { embedded = { BODY = \"\n foo = maybe\n unknown = yes\n\" } }\n";
    let (host, id) = quoted_script_snapshot(text);
    let diagnostics = diagnostics(&host.snapshot(), &id);
    let invalid = diagnostics
        .iter()
        .find(|item| item.code == DiagnosticCode::InvalidValue && item.message.contains("foo"))
        .expect("quoted child value diagnostic");
    assert_eq!(
        invalid.range.start(),
        u32::try_from(text.find("maybe").expect("maybe")).expect("offset")
    );
    let unknown = diagnostics
        .iter()
        .find(|item| item.code == DiagnosticCode::UnknownKey && item.message.contains("unknown"))
        .expect("quoted child key diagnostic");
    assert_eq!(
        unknown.range.start(),
        u32::try_from(text.find("unknown").expect("unknown")).expect("offset")
    );
}

#[test]
fn quoted_script_diagnostics_map_nested_escapes_and_recovered_syntax() {
    let text = "trigger = { embedded = { BODY = \"nested = { BODY = \\\"foo = maybe\\\" }\nbroken = {\" } }\n";
    let (host, id) = quoted_script_snapshot(text);
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().any(|item| {
            item.code == DiagnosticCode::InvalidValue
                && item.range.start()
                    == u32::try_from(text.find("maybe").expect("maybe")).expect("offset")
        }),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|item| {
            item.code == DiagnosticCode::Syntax
                && item.range.start()
                    >= u32::try_from(text.find("broken").expect("broken")).expect("offset")
        }),
        "{diagnostics:?}"
    );
}

#[test]
fn dynamic_bare_parameter_validates_quoted_effect_payload_at_call_site() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-quoted-diag-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(definitions.join("00_validate.txt"), "inject = { $BODY$ }\n")
        .expect("dynamic definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/dynamic-quoted-diagnostic.txt");
    let text = "country_event = { immediate = { inject = { BODY = \"definitely_unknown_effect = yes\" } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let expected_start =
        u32::try_from(text.find("definitely_unknown_effect").expect("key")).expect("range start");

    // Payload parameters are validated by parsing the quoted binding and
    // mapping diagnostics onto its in-string range, without an expansion
    // tree.
    let diagnostics = diagnostics(&host.snapshot(), &id);
    let unknown = diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::UnknownKey
                && diagnostic.message.contains("definitely_unknown_effect")
        })
        .unwrap_or_else(|| panic!("missing quoted payload diagnostic: {diagnostics:?}"));

    assert_eq!(unknown.range.start(), expected_start);
    assert_eq!(
        unknown.range.end(),
        expected_start + u32::try_from("definitely_unknown_effect".len()).expect("length")
    );
    assert!(!unknown.message.contains("in expansion of"));
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn quoted_payload_validates_at_render_site_context() {
    let (mut host, root) = quoted_payload_host(
        "site-context",
        "pay_limit = { every_owned_province = { limit = { $PAY$ } } }\n",
    );
    let id = DocumentId::new("file:///tmp/events/quoted-payload-site-context.txt");
    let text = concat!(
        "country_event = { immediate = { pay_limit = { PAY = \"add_base_tax = 1\" } } ",
        "option = { pay_limit = { PAY = \"always = yes\" } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    // `add_base_tax` is an effect; the parameter renders inside a `limit`
    // block, whose render site is a trigger context, so the payload must be
    // rejected there even though the definition's flat body context would
    // have accepted it.
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.message.contains("add_base_tax")
                && matches!(
                    diagnostic.code,
                    DiagnosticCode::UnknownKey | DiagnosticCode::InvalidValue
                )
        }),
        "effect key inside a trigger render site must be flagged: {diagnostics:?}"
    );
    // The trigger-shaped payload stays clean at the same site.
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("always = yes")),
        "valid trigger payload must pass: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn quoted_payload_scope_authority_at_render_site() {
    let (mut host, root) = quoted_payload_host(
        "site-scope",
        "prov_pay = { every_owned_province = { $PAY$ } }\n",
    );
    let id = DocumentId::new("file:///tmp/events/quoted-payload-site-scope.txt");
    let text = concat!(
        "country_event = { immediate = { prov_pay = { PAY = \"add_prestige = 1\" } } ",
        "option = { prov_pay = { PAY = \"add_base_tax = 1\" } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    // The render site runs in the pushed province scope; a country-only
    // effect is out of scope there, a province effect is not.
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("add_prestige")
                && diagnostic.code == DiagnosticCode::WrongScope),
        "country effect in a province render site must be scope-flagged: {diagnostics:?}"
    );
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("add_base_tax")),
        "province effect at the province render site must pass: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn quoted_payload_multi_site_union_accepts_any_valid_render_site() {
    let (mut host, root) = quoted_payload_host(
        "site-union",
        "dual_pay = { every_owned_province = { $PAY$ } if = { limit = { $PAY$ } } }\n",
    );
    let id = DocumentId::new("file:///tmp/events/quoted-payload-site-union.txt");
    let text = concat!(
        "country_event = { immediate = { dual_pay = { PAY = \"add_base_tax = 1\" } } ",
        "option = { dual_pay = { PAY = \"zzz_unknown_key_xyz = 1\" } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    {
        // Replacement renders both occurrences. The trigger occurrence must
        // reject an effect even though the other occurrence accepts it.
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == DiagnosticCode::UnknownKey
                    && diagnostic.message.contains("add_base_tax")
            }),
            "each distinct payload usage must accept the script: {diagnostics:?}"
        );
    }
    // A statement invalid at every render site is still reported.
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("zzz_unknown_key_xyz")),
        "a payload invalid at every render site must be flagged: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_definitions_preserve_literal_quoted_script_through_nested_calls() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-nested-quoted-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_validate.txt"),
        concat!(
            "inject = { $BODY$ }\n",
            "wrapper = { inject = { BODY = \"add_prestige = 1\" } }\n",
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
    let id = DocumentId::new("file:///tmp/events/dynamic-nested-quoted.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { immediate = { wrapper = yes } }\n".to_owned(),
        None,
    )
    .expect("open call");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().all(|diagnostic| {
            diagnostic.code != DiagnosticCode::InvalidValue
                || !diagnostic.message.contains("is not valid here")
        }),
        "nested quoted Script must be reparsed: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn first_party_mission_trigger_and_effect_reject_quoted_script_forms() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    let id = DocumentId::new("file:///tmp/missions/quoted_mission.txt");
    let text = concat!(
        "test_series = { slot = 1 generic = no ai = yes has_country_shield = no ",
        "test_mission = { icon = mission_unknown position = 1 required_missions = { } ",
        "trigger = \"definitely_unknown_trigger = yes\" ",
        "effect = \"definitely_unknown_effect = yes\" } }\n",
    );
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/missions/quoted_mission.txt",
        ))),
    )
    .expect("open mission");

    let diagnostics = diagnostics(&host.snapshot(), &id);

    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::UnknownKey
                && ["definitely_unknown_trigger", "definitely_unknown_effect"]
                    .iter()
                    .any(|key| diagnostic.range.start() == text.find(key).unwrap() as u32)),
        "{diagnostics:?}"
    );
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.message.contains("block"))
            .count(),
        2,
        "{diagnostics:?}"
    );
}

#[test]
fn vanilla_cache_only_dynamic_validates_quoted_payload_at_exact_call_site_range() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-cached-quoted-diag-{nonce}"));
    let vanilla = root.join("vanilla");
    let definitions = vanilla.join("common/scripted_effects");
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
        AbsPath::normalize(&vanilla),
    )]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    let cache_path = root.join("cache/vanilla.pdcindex");
    cache.save(&cache_path).expect("save cache");
    std::fs::remove_dir_all(&vanilla).expect("discard Vanilla source");
    let cache = IndexCache::load(&cache_path).expect("load cache without source");

    let mut host = eu4_host(rules);
    host.install_index_cache(cache).expect("install cache");
    let id = DocumentId::new("file:///tmp/events/cached-quoted-diagnostic.txt");
    let text = "country_event = { immediate = { cached_inject = { BODY = \"definitely_unknown_effect = yes\" } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let expected_start =
        u32::try_from(text.find("definitely_unknown_effect").expect("key")).expect("range");

    // The persisted template marks BODY a payload parameter, so the
    // cache-only definition still gets row-driven payload validation at the
    // exact in-string range.
    let results = diagnostics(&host.snapshot(), &id);
    let unknown = results
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::UnknownKey
                && diagnostic.message.contains("definitely_unknown_effect")
        })
        .unwrap_or_else(|| panic!("missing cache-only quoted diagnostic: {results:?}"));
    assert_eq!(unknown.range.start(), expected_start);
    assert_eq!(
        unknown.range.end(),
        expected_start + u32::try_from("definitely_unknown_effect".len()).expect("length")
    );
    assert!(!unknown.message.contains("in expansion of"));
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn severity_review_quoted_names_and_non_instance_scalars_are_not_localisation() {
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    for (path, text, forbidden) in [
        (
            "/tmp/history/countries/FRA - France.txt",
            "FRA = {\n\tmonarch = {\n\t\tname = \"Charles VI\"\n\t\tname = Charles\n\t}\n\trevolt = { type = nationalist_rebels size = 2 name = \"Les Gueux\" }\n}\n",
            "localisation symbol",
        ),
        (
            "/tmp/interface/ages_view.gfx",
            "spriteTypes = { pdxmesh = { name = \"aow_reformation_reformed_mesh\" file = test.mesh } }\n",
            "localisation symbol",
        ),
        (
            "/tmp/common/religions/00_religion.txt",
            "christian = {\n\tdefender_of_faith = yes\n\tcan_form_personal_unions = yes\n}\n",
            "`defender_of_faith`",
        ),
    ] {
        let mut host = eu4_host(rules.clone());
        let id = DocumentId::new(format!("file://{path}"));
        host.open_document(
            id.clone(),
            1,
            text.to_owned(),
            Some(AbsPath::normalize(&std::path::PathBuf::from(path))),
        )
        .expect("open Vanilla-shaped fixture");
        let results = diagnostics(&host.snapshot(), &id);
        assert!(
            results.iter().all(|diagnostic| {
                !matches!(
                    diagnostic.code,
                    DiagnosticCode::InvalidValue | DiagnosticCode::UnknownLocalisationKey
                ) || (!diagnostic.message.contains(forbidden)
                    && !diagnostic.message.contains("`Charles`"))
            }),
            "{path} retained literal-text false positives: {results:?}"
        );
    }
}

#[test]
fn quoted_payload_inside_if_limit_lints_multi_condition_not() {
    // C4a re-derivation: `complex_dynamic_effect`-style bodies splice a bare
    // payload parameter inside `if = { limit = { $PARAM$ } }` — a structural
    // sub-block of the definition body. The payload must validate as trigger
    // script at that render site, so a multi-condition `NOT` carries the
    // AND-of-NOTs lint (the two WoC mission catches).
    let (mut host, root) = quoted_payload_host(
        "cde-lint",
        "cde = { if = { limit = { $first_limit$ } custom_tooltip = cde_tt } }\n",
    );
    let id = DocumentId::new("file:///tmp/events/quoted-payload-cde-lint.txt");
    let text = concat!(
        "country_event = { immediate = { cde = { first_limit = ",
        "\"NOT = { has_gold = 5 monthly_mil = 10 }\" } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().any(
            |diagnostic| diagnostic.code == DiagnosticCode::LogicalContainer
                && diagnostic.message.contains("AND of NOTs")
        ),
        "multi-condition NOT inside a structural if/limit render site must be linted: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn quoted_payload_in_mission_effect_lints_multi_condition_not() {
    // Same scenario as the event test, but the invocation sits inside a
    // mission entry's `effect` block — the shape of the two WoC vanilla
    // catches.
    let (mut host, root) = quoted_payload_host(
        "cde-mission",
        "cde = { if = { limit = { $first_limit$ } custom_tooltip = cde_tt } }\n",
    );
    let id = DocumentId::new("file:///tmp/missions/quoted-payload-cde-mission.txt");
    let text = concat!(
        "probe_series = {\n",
        "    slot = 3\n",
        "    potential = { always = yes }\n",
        "    azt_probe = {\n",
        "        icon = mission_generic\n",
        "        position = 1\n",
        "        trigger = { always = yes }\n",
        "        effect = {\n",
        "            cde = { first_limit = \"NOT = { has_gold = 5 monthly_mil = 10 }\" }\n",
        "        }\n",
        "    }\n",
        "}\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().any(
            |diagnostic| diagnostic.code == DiagnosticCode::LogicalContainer
                && diagnostic.message.contains("AND of NOTs")
        ),
        "multi-condition NOT payload in a mission effect must be linted: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn quoted_payload_under_rendered_key_validates_at_its_real_site() {
    // `select_biggest_country_of_scope_type`-style bodies splice a payload
    // inside a block whose key is itself rendered from a parameter
    // (`$trigger_scope$ = { $limit$ }`). Dropping the subtree made the
    // payload fall back to the definition's flat effect context, flagging
    // every trigger in it (six false UnknownKey in vanilla
    // events/Governments.txt); the structural descent validates the payload
    // at its trigger-context render sites instead.
    let (mut host, root) = quoted_payload_host(
        "rendered-key",
        concat!(
            "pick_scope = {\n",
            "    if = {\n",
            "        limit = { $trigger_scope$ = { $limit$ } }\n",
            "        $effect_scope$ = { limit = { $limit$ } add_stability = 1 }\n",
            "    }\n",
            "}\n",
        ),
    );
    let id = DocumentId::new("file:///tmp/events/quoted-payload-rendered-key.txt");
    let text = concat!(
        "country_event = { immediate = { pick_scope = {\n",
        "    trigger_scope = any_country\n",
        "    effect_scope = random_country\n",
        "    limit = \"NOT = { has_gold = 5 monthly_mil = 10 }\"\n",
        "} } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    // The trigger payload is valid at its trigger-context render sites: no
    // effect-context false positives, and the AND-of-NOTs lint still fires.
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::UnknownKey
                && (diagnostic.message.contains("NOT")
                    || diagnostic.message.contains("monthly_mil"))),
        "trigger payload under a rendered key must not hit the effect-context floor: {diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(
            |diagnostic| diagnostic.code == DiagnosticCode::LogicalContainer
                && diagnostic.message.contains("AND of NOTs")
        ),
        "payload under a rendered key still lints: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}
