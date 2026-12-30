use super::*;

#[test]
fn localisation_only_checks_inline_expressions_in_values() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/localisation/quiet.yml");
    // No entry key, so none of these markers are part of a localisation value.
    let text = "l_english:\n没有键 [ROOT.MissingScripted] \u{10}\u{1f600}\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    assert!(
        diagnostics(&host.snapshot(), &id).is_empty(),
        "do not diagnose prose outside a localisation value"
    );
}

#[test]
fn invalid_enum_value_carries_one_unique_did_you_mean_fix() {
    let mut host = fixture_host(
        serde_json::json!({"enums": {"fixture_modes": ["historic", "dynamic"]}, "schemas": {"trigger": {"fields": {"mode": {"value": "enum<fixture_modes>", "card": "0..1"}}}}}),
    );

    let id = DocumentId::new("file:///tmp/events/enum-fix.txt");
    let text = "trigger = { mode = histori }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open enum fixture");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    let invalid = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue)
        .expect("invalid enum value diagnostic");
    assert_eq!(invalid.fixes.len(), 1);
    let fix = &invalid.fixes[0];
    assert_eq!(fix.title, "Did you mean 'historic'?");
    assert_eq!(fix.new_text, "\"historic\"");
    assert_eq!(
        fix.range.start(),
        u32::try_from(text.find("histori").expect("invalid value")).expect("offset")
    );
    let fixes = quick_fixes_with_cancellation(
        &host.snapshot(),
        &id,
        Some(fix.range),
        &CancellationToken::new(),
    )
    .expect("quick-fix query");
    assert_eq!(
        fixes
            .iter()
            .map(|code_fix| code_fix.fix.clone())
            .collect::<Vec<_>>(),
        vec![fix.clone()]
    );
}

#[test]
fn ambiguous_enum_suggestions_do_not_produce_a_fix() {
    let mut host = fixture_host(
        serde_json::json!({"enums": {"fixture_modes": ["alpha", "alphi"]}, "schemas": {"trigger": {"fields": {"mode": {"value": "enum<fixture_modes>", "card": "0..1"}}}}}),
    );

    let id = DocumentId::new("file:///tmp/events/enum-tie.txt");
    host.open_document(id.clone(), 1, "trigger = { mode = rat }\n".to_owned(), None)
        .expect("open enum tie fixture");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    let invalid = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue)
        .expect("invalid enum value diagnostic");
    assert!(
        invalid.fixes.is_empty(),
        "ambiguous values must not be auto-fixed"
    );
}

#[test]
fn semantic_value_clause_validates_bare_values_and_cardinality() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"fixture_root": {"fields": {"terrain": {"body": "terrain"}}}, "terrain": {"fields": {"color": {"body": "rgb", "card": "0..1"}}}, "rgb": {"items": "int[0..255]"}}}),
    );
    let id = DocumentId::new("file:///tmp/common/terrain/test.txt");
    host.open_document(
        id.clone(),
        1,
        "terrain = { color = { 1 2 300 } color = { 1 2 3 } }\n".to_owned(),
        None,
    )
    .expect("open");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidValue)
    );
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::Cardinality)
    );
}

#[test]
fn embedded_runtime_rules_drive_runtime_value_diagnostics() {
    let rules = game::eu4::runtime_rules().expect("load first-party rules");
    let ir = game::eu4::first_party_ir().unwrap();
    assert!(!ir.fields.is_empty());
    assert!(ir.fields.iter().any(|field| field.card.min == 1));
    let mut host = eu4_host(rules);
    let id = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { trigger = { ai = maybe definitely_not_a_trigger = yes } }\n".to_owned(),
        None,
    )
    .expect("open");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidValue)
    );
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::UnknownKey)
    );
}

#[test]
fn value_keyed_branch_containers_do_not_dispatch_validate() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-branch-dispatch-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    // `random_list` branches on a rendered weight and `trigger_switch` on the
    // `on_trigger` value; the rendered branch keys are values, not rule keys.
    std::fs::write(
        effects.join("00_branches.txt"),
        concat!(
            "pick_branch = { random_list = { ",
            "$weight$ = { set_country_flag = picked } } ",
            "trigger_switch = { on_trigger = primary_culture ",
            "$culture$ = { change_primary_culture = $culture$ } } }\n",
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
    let id = DocumentId::new("file:///tmp/events/branch-dispatch.txt");
    let text = "country_event = { id = branch.1 immediate = { pick_branch = { weight = 0 culture = prussian } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("does not name a known")),
        "value-keyed branch keys must not resolve through the rule key index: {diagnostics:?}"
    );
}

#[test]
fn severity_review_fallback_unknown_keys_and_unknown_bare_values_are_errors() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));

    // `natives_test` is selected through the path-only type fallback. That uncertainty must not
    // turn a key the game ignores into a warning.
    let unknown_key = DocumentId::new("file:///tmp/common/natives/unknown-key.txt");
    host.open_document(
        unknown_key.clone(),
        1,
        "natives_test = { definitely_wrong = yes }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/common/natives/unknown-key.txt",
        ))),
    )
    .expect("open fallback-context key fixture");
    let key_diagnostics = diagnostics(&host.snapshot(), &unknown_key);
    let unknown = key_diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::UnknownKey
                && diagnostic.message.contains("definitely_wrong")
        })
        .unwrap_or_else(|| panic!("unknown key must be reported: {key_diagnostics:?}"));
    assert_eq!(unknown.severity, 1, "unknown keys are errors");

    // A numeric range overflow is an intentional first-party warning, but a non-numeric value
    // that cannot be understood by the same leaf-value clause is an error.
    let unknown_bare = DocumentId::new("file:///tmp/common/natives/unknown-bare.txt");
    host.open_document(
        unknown_bare.clone(),
        1,
        "natives_test = { color = { not_a_color_component } }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/common/natives/unknown-bare.txt",
        ))),
    )
    .expect("open unknown bare value fixture");
    let bare_diagnostics = diagnostics(&host.snapshot(), &unknown_bare);
    let bare = bare_diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.message.contains("not_a_color_component")
        })
        .unwrap_or_else(|| panic!("unknown bare value must be reported: {bare_diagnostics:?}"));
    assert_eq!(bare.severity, 1, "unknown bare values are errors");
}

#[test]
fn export_to_variable_accepts_numeric_and_boolean_trigger_value_references() {
    // The issue-34 shape: `value = trigger_value:<trigger>` under `variable_arithmetic_trigger`.
    // The whitelist enum keeps covering its 34 spellings; the typed-prefix rule additionally
    // accepts any trigger alias with a numeric or boolean compare form (here: the int-only
    // `num_of_revolutionary_guard`, the multi-form `land_forcelimit`, and the bare
    // `modifier:` spelling, which stays open through the runtime-value prefix).
    let (host, id) = first_party_trigger_snapshot(
        "trigger = {
	variable_arithmetic_trigger = {
		export_to_variable = {
			which = aet_guards
			value = trigger_value:num_of_revolutionary_guard
		}
		export_to_variable = {
			which = aet_limit
			value = trigger_value:land_forcelimit
		}
		export_to_variable = {
			which = aet_modifier
			value = modifier:allowed_rev_guard_fraction
		}
	}
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue),
        "trigger_value references to numeric triggers must validate: {diagnostics:?}"
    );
}

#[test]
fn export_to_variable_rejects_non_numeric_trigger_value_references() {
    let (host, id) = first_party_trigger_snapshot(
        "trigger = {
	variable_arithmetic_trigger = {
		export_to_variable = {
			which = guard_culture
			value = trigger_value:primary_culture
		}
	}
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    let invalid = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue)
        .expect("token-returning triggers stay rejected under trigger_value:");
    assert!(
        invalid.message.contains("trigger_value:"),
        "the message should name the accepted prefix spelling: {invalid:?}"
    );
}

#[test]
fn export_to_variable_rejects_unknown_trigger_value_references() {
    let (host, id) = first_party_trigger_snapshot(
        "trigger = {
	variable_arithmetic_trigger = {
		export_to_variable = {
			which = guards
			value = trigger_value:no_such_trigger
		}
	}
}
",
    );
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue),
        "unknown trigger names stay rejected under trigger_value:"
    );
}

#[test]
fn effect_context_export_to_variable_accepts_numeric_trigger_value_references() {
    let (host, id) = first_party_snapshot(
        "country_event = {
	id = issue_34.1
	immediate = {
		export_to_variable = {
			which = guard_count
			value = trigger_value:num_of_revolutionary_guard
		}
	}
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue),
        "effect-context export_to_variable must accept numeric trigger_value references: {diagnostics:?}"
    );
}

#[test]
fn export_to_variable_accepts_wiki_bare_export_values() {
    // The Exportable Values tables carry bare spellings (monarch_age, base_tax, …) that
    // never made it into the imported enum; the enum now carries the wiki union.
    let (host, id) = first_party_trigger_snapshot(
        "trigger = {
	variable_arithmetic_trigger = {
		export_to_variable = { which = wv_a value = monarch_age }
		export_to_variable = { which = wv_b value = war_exhaustion }
		export_to_variable = { which = wv_c value = base_tax }
		export_to_variable = { which = wv_d value = navy_tradition }
		export_to_variable = { which = wv_e value = trigger_value:ruler_age }
	}
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue),
        "bare wiki export spellings must validate cleanly: {diagnostics:?}"
    );
    let (host, id) = first_party_trigger_snapshot(
        "trigger = { variable_arithmetic_trigger = { export_to_variable = { which = invalid_age value = ruler_age } } }",
    );
    assert!(
        crate::diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.message.contains("ruler_age"))
    );
}

#[test]
fn variable_arithmetic_declared_variables_cover_check_variable_without_enum() {
    // Two native modifiers keep this a test of variable roles. Data-driven
    // estate modifiers require an active definition in estates_preload.
    let (host, id) = first_party_snapshot_at(
        "common/scripted_triggers/pronoia.txt",
        "my_pronoia_check = {
	variable_arithmetic_trigger = {
		export_to_variable = {
			variable_name = wv_current_amount
			value = modifier:global_tax_modifier
		}
		export_to_variable = {
			variable_name = wv_max_amount
			value = modifier:discipline
		}
		check_variable = {
			which = wv_current_amount
			which = wv_max_amount
		}
	}
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.is_empty(),
        "in-document variable declarations must cover later which references: {diagnostics:?}"
    );
}

#[test]
fn sibling_variable_arithmetic_effects_parse_value_as_a_number_even_for_known_names() {
    // This script pattern occurs in shipped data. The reader parses the literal
    // numerically, so declaring a variable with that name cannot make it a copy.
    let (host, id) = first_party_snapshot(
        "country_event = {
	id = issue_34.5
	immediate = {
		export_to_variable = {
			which = ArmyTradtionOfFROM
			value = army_tradition
			who = FROM
		}
		export_to_variable = {
			which = OpinionOfFROM
			value = opinion
			who = FROM
		}
		divide_variable = {
			which = OpinionOfFROM
			value = 200
		}
		multiply_variable = {
			which = ArmyTradtionOfFROM
			value = OpinionOfFROM
		}
		subtract_variable = {
			which = current_amount_of_pronoiars
			value = max_amount_of_pronoiars
		}
		change_variable = {
			which = ArmyTradtionOfFROM
			value = OpinionOfFROM
		}
	}
	option = {
		trigger = { always = yes }
	}
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    assert!(
        diagnostics
            .iter()
            .all(|d| d.code == DiagnosticCode::InvalidValue)
    );
}
