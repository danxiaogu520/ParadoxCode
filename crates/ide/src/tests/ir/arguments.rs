use super::*;

#[test]
fn ir_all_localisation_bindings_are_visible_without_name_or_field_gates() {
    let mut host = host();
    let personalities = open(
        &mut host,
        "common/ai_personalities/phase5_bindings.txt",
        "ai_phase5 = { chance = { factor = 1 } icon = 2 } human = { chance = { factor = 0 } icon = 1 }",
    );
    let reform = open(
        &mut host,
        "common/imperial_reforms/phase5_bindings.txt",
        "phase5_reform = { empire = hre emperor = { } member = { } }",
    );
    let snapshot = host.snapshot();
    let names = |id: &DocumentId| {
        snapshot
            .document(id)
            .unwrap()
            .hir()
            .unwrap()
            .binding_references_for_hover()
            .iter()
            .filter(|r| r.kind.as_ref() == "localisation")
            .map(|r| r.name.to_string())
            .collect::<Vec<_>>()
    };
    let personality_names = names(&personalities);
    for name in [
        "ai_phase5",
        "ai_phase5_desc",
        "an_ai_phase5",
        "human",
        "human_desc",
        "an_human",
    ] {
        assert_eq!(
            personality_names.iter().filter(|n| *n == name).count(),
            1,
            "{personality_names:?}"
        );
    }
    let reform_names = names(&reform);
    for name in [
        "phase5_reform_emperor",
        "phase5_reform_member",
        "phase5_reform_elector",
        "phase5_reform_province",
    ] {
        assert_eq!(
            reform_names.iter().filter(|n| *n == name).count(),
            1,
            "{reform_names:?}"
        );
    }
}

#[test]
fn ir_hover_preserves_every_binding_label_for_identical_localisation_text() {
    let mut host = host();
    open(
        &mut host,
        "localisation/all-bindings.yml",
        "l_english:\nregion_one:0 \"Region One\"\nshort_region_one:0 \"Region One\"\n",
    );
    let id = open(
        &mut host,
        "common/colonial_regions/all-bindings.txt",
        "region_one = { }",
    );
    let result = hover(&host.snapshot(), &id, 1).expect("region hover");
    for label in ["name", "short"] {
        assert!(
            result
                .contents
                .lines()
                .any(|row| row.starts_with(&format!("| [{label}](pdc-hover:"))
                    && row.ends_with("| Region One |")),
            "{}",
            result.contents
        );
    }
    assert!(
        !diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|d| d.code == DiagnosticCode::UnknownLocalisationKey)
    );
}

#[test]
fn ir_scripted_helper_calls_and_scalar_bindings_navigate_to_actual_definitions() {
    let mut host = host();
    let country = open(
        &mut host,
        "common/country_tags/helper.txt",
        "FRA = \"countries/France.txt\"",
    );
    let trigger = open(
        &mut host,
        "common/scripted_triggers/helper.txt",
        "was_never_end_game_tag_trigger = { always = yes } is_or_was_tag = { OR = { tag = $tag$ was_tag = $tag$ } }",
    );
    let effect = open(
        &mut host,
        "common/scripted_effects/helper.txt",
        "restore_country_name_effect = { add_prestige = 1 save_event_target_as = phase5_route } route = { $where$ = { add_prestige = 1 } }",
    );
    let source = "country_event = { id = phase5.helper trigger = { was_never_end_game_tag_trigger = yes is_or_was_tag = { tag = FRA } } immediate = { restore_country_name_effect = yes route = { where = event_target:phase5_route } } }";
    let id = open(&mut host, "events/helper.txt", source);
    let snapshot = host.snapshot();
    for (name, target) in [
        ("was_never_end_game_tag_trigger", &trigger),
        ("is_or_was_tag", &trigger),
        ("restore_country_name_effect", &effect),
        ("FRA", &country),
        ("phase5_route", &effect),
    ] {
        let targets = definition(&snapshot, &id, source.find(name).unwrap() as u32 + 1);
        assert_eq!(targets.len(), 1, "{name}: {targets:?}");
        assert_eq!(targets[0].document.as_ref(), Some(target));
    }
    let references = snapshot.document(&id).unwrap().hir().unwrap().references();
    assert_eq!(
        references
            .iter()
            .filter(|r| r.kind.as_ref() == "country_tag" && r.name == "FRA")
            .count(),
        1,
        "{references:?}"
    );
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .all(|d| !(d.code.is_value_issue()
                || d.code.is_unknown_name()
                || d.code.is_scope_error()))
    );
}

#[test]
fn ir_template_quoted_payload_reports_parser_errors_at_argument() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/quoted-syntax.txt",
        "splice = { $body$ $body$ }",
    );
    for (index, payload) in [
        "if = { limit = { always = yes } add_prestige = 1",
        "add_prestige =",
        "log = \"界\" if = { limit = { always = yes } add_prestige = 1",
    ]
    .into_iter()
    .enumerate()
    {
        let raw = format!("\"{}\"", parser::encode_quoted_script_text(payload));
        let source = format!(
            "country_event = {{ id = syntax.{index} immediate = {{ splice = {{ body = {raw} }} }} }}"
        );
        let id = open(
            &mut host,
            &format!("events/quoted-syntax-{index}.txt"),
            &source,
        );
        let script = parser::parse_quoted_script(&raw).expect("quoted payload");
        assert!(!script.parsed().errors().is_empty(), "malformed fixture");
        let start = source.find(&raw).unwrap() as u32;
        let expected = script
            .parsed()
            .errors()
            .iter()
            .map(|error| {
                let relative = script.source_map().decoded_range(error.range).unwrap();
                text::TextRange::new(start + relative.start(), start + relative.end()).unwrap()
            })
            .collect::<Vec<_>>();
        let values = diagnostics(&host.snapshot(), &id);
        let actual = values
            .iter()
            .filter(|diagnostic| diagnostic.code.matches("syntax.*"))
            .map(|diagnostic| diagnostic.range)
            .collect::<Vec<_>>();
        assert_eq!(
            actual, expected,
            "each parser error is projected once: {values:?}"
        );
    }
}

#[test]
fn ir_parameterised_symbol_patterns_follow_overlay_edits_and_closes() {
    let mut host = host();
    let declaration = open(
        &mut host,
        "common/scripted_effects/pattern.txt",
        "pattern = { set_country_flag = PREFIX_$name$_END }",
    );
    let usage = open(
        &mut host,
        "events/pattern.txt",
        "country_event = { id = phase5.pattern trigger = { has_country_flag = PREFIX_one_END } }",
    );
    let invalid = |host: &AnalysisHost| {
        diagnostics(&host.snapshot(), &usage)
            .into_iter()
            .filter(|item| item.code == DiagnosticCode::UnresolvedReference)
            .collect::<Vec<_>>()
    };
    assert!(invalid(&host).is_empty());
    host.apply_document_changes(
        &declaration,
        2,
        &[engine::TextChange::full(
            "pattern = { set_country_flag = OTHER_$name$_END }",
        )],
    )
    .unwrap();
    assert!(
        !invalid(&host).is_empty(),
        "the previous pattern must not survive an overlay edit"
    );
    host.apply_document_changes(
        &declaration,
        3,
        &[engine::TextChange::full(
            "pattern = { set_country_flag = PREFIX_$name$_END }",
        )],
    )
    .unwrap();
    assert!(invalid(&host).is_empty());
    host.close_document(&declaration).unwrap();
    assert!(
        !invalid(&host).is_empty(),
        "closing the only declaration must remove its pattern"
    );
}

#[test]
fn ir_template_missing_substitutions_validate_the_remaining_text() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/embedded-parameters.txt",
        "composite = { set_country_flag = PREFIX_$optional$_END }\n\
         inner = { [[optional] add_prestige = $optional$ ] }\n\
         outer = { inner = { optional = \"$optional$\" } }\n\
         protected = { [[optional] inner = { optional = \"$optional$\" } ] }\n\
         preview = { tooltip = { set_country_flag = PREVIEW_$optional$ } }",
    );
    let source = "country_event = { id = phase5.params immediate = { composite = {} outer = {} protected = {} preview = {} } }";
    let id = open(&mut host, "events/embedded-parameters.txt", source);
    let items = diagnostics(&host.snapshot(), &id);
    let missing = items
        .iter()
        .filter(|item| {
            item.code == DiagnosticCode::InvalidCombination && item.message.contains("optional")
        })
        .collect::<Vec<_>>();
    assert!(missing.is_empty(), "{items:#?}");
    let errors = items
        .iter()
        .filter(|item| item.code == DiagnosticCode::InvalidValue)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1, "{items:#?}");
    assert_eq!(
        errors[0].range.start(),
        source.find("outer").unwrap() as u32
    );
    assert!(errors[0].message.contains("add_prestige"), "{items:#?}");
}

#[test]
fn ir_empty_rhs_and_template_parameters_complete() {
    let mut host = host();
    let source = "country_event = { id = phase4.1 is_triggered_only =  }";
    let id = open(&mut host, "events/rhs.txt", source);
    let items = complete(
        &host.snapshot(),
        &id,
        source.find("  }").unwrap() as u32 + 1,
    )
    .items;
    assert!(items.iter().any(|item| item.label == "yes"), "{items:?}");
    open(
        &mut host,
        "common/scripted_effects/phase4.txt",
        "phase4_effect = { add_prestige = $AMOUNT$ }",
    );
    let source = "country_event = { id = phase4.1 immediate = { phase4_effect = {  } } }";
    let id = open(&mut host, "events/call.txt", source);
    let items = complete(
        &host.snapshot(),
        &id,
        source.find("  }").unwrap() as u32 + 1,
    )
    .items;
    assert!(items.iter().any(|item| item.label == "AMOUNT"), "{items:?}");
}

#[test]
fn ir_template_arguments_follow_definition_value_constraints() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/typed.txt",
        "phase4_effect = { add_prestige = $AMOUNT$ }",
    );
    let source =
        "country_event = { id = phase4.1 immediate = { phase4_effect = { AMOUNT = bad } } }";
    let id = open(&mut host, "events/typed-call.txt", source);
    let start = source.find("bad").unwrap() as u32;
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::InvalidArgument
                && value.range.start() == start),
        "{values:#?}"
    );
}

#[test]
fn ir_switch_parameter_keys_use_the_selected_predicate_value_domain() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/parameter-switch.txt",
        "phase5_switch = { trigger_switch = { [[selector] on_trigger = $selector$ ] [[case] $case$ = { add_prestige = 1 } ] } }",
    );
    for value in ["yes", "no", "maybe"] {
        let source = format!(
            "country_event = {{ id = phase5.switch immediate = {{ phase5_switch = {{ selector = always case = {value} }} }} }}"
        );
        let id = open(&mut host, &format!("events/switch-{value}.txt"), &source);
        let invalid = diagnostics(&host.snapshot(), &id)
            .into_iter()
            .filter(|d| d.code == DiagnosticCode::InvalidValue)
            .collect::<Vec<_>>();
        assert_eq!(invalid.is_empty(), value != "maybe", "{value}: {invalid:?}");
    }
    let source = "country_event = { id = phase5.switch immediate = { phase5_switch = { selector = always case =  } } }";
    let id = open(&mut host, "events/switch-completion.txt", source);
    let items = complete(
        &host.snapshot(),
        &id,
        source.find("  }").unwrap() as u32 + 1,
    )
    .items;
    let values = items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert_eq!(values, ["no", "yes"], "{items:?}");
}

#[test]
fn ambiguous_callee_binding_maps_are_not_validated_as_statements() {
    // Use a template type without EU4's first-registration policy.
    let mut host = script_items_host();
    open(
        &mut host,
        "ambiguous.txt",
        "__templates = {
            ambiguous_leaf = { numbers = { $VALUE$ } }
            ambiguous_leaf = { numbers = { $VALUE$ } }
            relay_ambiguous = { ambiguous_leaf = { VALUE = 1 } }
        }",
    );
    let id = open(
        &mut host,
        "ambiguous-callee.txt",
        "__calls = { relay_ambiguous = {} }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|value| value.code.is_unknown_name() && value.message.contains("VALUE")),
        "{values:?}"
    );
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::AnalysisIncomplete),
        "{values:?}"
    );
}
