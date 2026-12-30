use super::*;

#[test]
fn ir_symbol_fact_dependencies_include_missing_members_and_template_templates() {
    let ir = first_party_ir().unwrap();
    let rules = RuleSet::from_ir_catalog(&ir);
    for (path, format, source, dependency) in [
        (
            "localisation/test_l_english.yml",
            FileFormat::Localisation,
            "l_english:\n key:0 \"value\"\n",
            false,
        ),
        (
            "events/test.txt",
            FileFormat::Script,
            "country_event = { id = test.1 immediate = { add_prestige = 1 } }",
            false,
        ),
        (
            "events/test.txt",
            FileFormat::Script,
            "country_event = { id = test.1 trigger = { religion = missing_religion } }",
            true,
        ),
        (
            "events/test.txt",
            FileFormat::Script,
            "country_event = { id = test.1 immediate = { missing_effect = { payload = yes } } }",
            true,
        ),
        (
            "events/test.txt",
            FileFormat::Script,
            "country_event = { id = test.1 immediate = { event_target:missing_target = { add_prestige = 1 } } }",
            true,
        ),
    ] {
        let hir = lower_shared_with_ir(
            Arc::new(parse(format, source)),
            &LogicalPath::parse(path).unwrap(),
            &rules,
            &ir.game.profile,
            &ir,
        );
        assert_eq!(hir.depends_on_symbol_facts(), dependency, "{source}");
    }
}

#[test]
fn required_type_localisation_templates_expand_from_dynamic_members() {
    let path = LogicalPath::parse("missions/test.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "series = { mission_one = { potential = { always = yes } } }\n",
        ),
        &path,
        &runtime_rules().expect("first-party rules"),
        &profile(),
    );
    let derived = hir
        .references()
        .iter()
        .filter(|reference| reference.origin == HirReferenceOrigin::DerivedLocalisation)
        .map(|reference| reference.name.as_ref())
        .collect::<Vec<_>>();
    assert!(derived.contains(&"mission_one_title"));
    assert!(derived.contains(&"mission_one_desc"));
}

#[test]
fn sprite_bindings_expand_template_and_semantic_fields() {
    let rules = runtime_rules().expect("first-party rules");

    // aspects_and_blessings: the GFX_$ template binding generates the sprite
    // name from the aspect's own name (hover path; the binding is not
    // required, so it stays out of the lowered reference set).
    let path = LogicalPath::parse("common/church_aspects/test.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(FileFormat::Script, "my_aspect = { enable = yes }\n"),
        &path,
        &rules,
        &profile(),
    );
    let hover = super::super::derived_sprite_references_for_hover(&hir, &path, &rules);
    assert!(
        hover.iter().any(|reference| {
            reference.kind.as_ref() == "sprite"
                && reference.name == "GFX_my_aspect"
                && reference.origin == HirReferenceOrigin::DerivedSprite
        }),
        "the GFX_$ template must expand to the aspect name"
    );
    assert!(
        !hir.references()
            .iter()
            .any(|reference| reference.origin == HirReferenceOrigin::DerivedSprite),
        "non-required icon bindings stay out of the diagnostics reference set"
    );

    // building: the required GFX_$ template enters the lowered reference
    // set, so a missing building sprite is a diagnostic.
    let path = LogicalPath::parse("common/buildings/test.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(FileFormat::Script, "my_building = { cost = 1 }\n"),
        &path,
        &rules,
        &profile(),
    );
    assert!(
        hir.references().iter().any(|reference| {
            reference.origin == HirReferenceOrigin::DerivedSprite
                && reference.kind.as_ref() == "sprite"
                && reference.name == "GFX_my_building"
        }),
        "the required GFX_$ template must reach the diagnostics reference set"
    );
}

#[test]
fn lowering_retains_parameter_conditionals_with_polarity() {
    let source = "[[enabled] value = yes ]\n[[!disabled] other = no ]\n";
    let hir = lower(parse(FileFormat::Script, source), &RuleSet::empty());

    assert_eq!(hir.parameter_conditionals().len(), 2);
    assert_eq!(hir.parameter_conditionals()[0].name, "enabled");
    assert!(!hir.parameter_conditionals()[0].negated);
    assert_eq!(hir.parameter_conditionals()[1].name, "disabled");
    assert!(hir.parameter_conditionals()[1].negated);
    assert!(hir.parameter_conditionals().iter().all(|conditional| {
        conditional.range.start() <= conditional.condition_range.start()
            && conditional.condition_range.end() <= conditional.range.end()
    }));
}

#[test]
fn profile_lowering_associates_local_parameter_definitions_and_uses() {
    let source = concat!(
        "first = { value = $amount$ again = $amount$ ",
        "[[optional] enabled = yes ] [[amount] guarded = $amount$ ] }\n",
        "second = { value = $amount$ }\n",
    );
    let path = LogicalPath::parse("common/scripted_effects/parameters.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(FileFormat::Script, source),
        &path,
        &bootstrap_rules(),
        &profile(),
    );

    assert_eq!(hir.parameter_definitions().len(), 3);
    assert_eq!(hir.parameter_references().len(), 6);
    assert_eq!(
        hir.parameter_definitions()
            .iter()
            .filter(|definition| definition.name == "amount")
            .count(),
        2
    );
    assert!(hir.parameter_definitions().iter().all(|definition| {
        hir.syntax().text(definition.name_range) == Some(definition.name.as_str())
            && definition.range.end() <= definition.owner_range.end()
    }));
    assert!(hir.parameter_references().iter().any(|reference| {
        reference.name == "optional" && reference.kind == HirParameterReferenceKind::Conditional
    }));
    assert_eq!(
        hir.parameter_references()
            .iter()
            .filter(|reference| reference.kind == HirParameterReferenceKind::Substitution)
            .count(),
        4
    );
    let first_owner = hir.parameter_definitions()[0].owner_range;
    assert_eq!(hir.parameter_definitions_for_owner(first_owner).count(), 2);
    assert_eq!(hir.parameter_references_for_owner(first_owner).count(), 5);
    assert!(hir.parameter_is_required(first_owner, "amount"));
    assert!(!hir.parameter_is_required(first_owner, "optional"));
    let optional_position =
        u32::try_from(source.find("optional").expect("optional parameter")).expect("position");
    assert_eq!(
        hir.parameter_reference_at(optional_position)
            .map(|reference| reference.name.as_str()),
        Some("optional")
    );
    assert!(hir.parameter_reference_at(first_owner.end()).is_none());

    let concatenated_source =
        "tooltip_name = { value = PREFIX_$optional$_SUFFIX required_value = $required$ }\n";
    let concatenated_hir = lower_with_profile(
        parse(FileFormat::Script, concatenated_source),
        &path,
        &bootstrap_rules(),
        &profile(),
    );
    let concatenated_owner = concatenated_hir.parameter_definitions()[0].owner_range;
    assert!(!concatenated_hir.parameter_is_required(concatenated_owner, "optional"));
    assert!(concatenated_hir.parameter_is_required(concatenated_owner, "required"));

    let conditional_source = "conditional = { [[feature] value = $amount$ ] }\n";
    let conditional_hir = lower_with_profile(
        parse(FileFormat::Script, conditional_source),
        &path,
        &bootstrap_rules(),
        &profile(),
    );
    let conditional_owner = conditional_hir.parameter_definitions()[0].owner_range;
    assert!(!conditional_hir.parameter_is_required(conditional_owner, "feature"));
    assert!(
        !conditional_hir.parameter_is_required(conditional_owner, "amount"),
        "a compact boolean signature must not treat a cross-conditional dependency as unconditional"
    );

    let runtime_branch_source = concat!(
        "branch = { if = { limit = { government = $limit_government$ } ",
        "add_republican_tradition = $republican_tradition$ } ",
        "else = { add_legitimacy = $amount$ } }\n",
    );
    let runtime_branch_hir = lower_with_profile(
        parse(FileFormat::Script, runtime_branch_source),
        &path,
        &bootstrap_rules(),
        &profile(),
    );
    let runtime_branch_owner = runtime_branch_hir.parameter_definitions()[0].owner_range;
    assert!(
        !runtime_branch_hir.parameter_is_required(runtime_branch_owner, "amount")
            && !runtime_branch_hir
                .parameter_is_required(runtime_branch_owner, "republican_tradition"),
        "mutually exclusive runtime branch values are optional at the dynamic call site"
    );
    assert!(
        runtime_branch_hir.parameter_is_required(runtime_branch_owner, "limit_government"),
        "a branch limit must still receive its parameter"
    );
}

#[test]
fn dynamic_lowering_keeps_body_context_calls_and_local_parameter_uses() {
    let rules = runtime_rules().expect("first-party rules");
    let path = LogicalPath::parse("common/scripted_effects/rewrite.txt").expect("logical path");
    let source = concat!(
        "apply_effect = { value = yes }\n",
        "wrapper = { ",
        "apply_effect = yes ",
        "$TARGET$ = { value = $AMOUNT$ } ",
        "effect = \"$PROVINCE$ = { add = $AMOUNT$ }\" ",
        "[[optional] value = $AMOUNT$ ] }\n",
    );
    let hir = lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile());

    assert!(hir.references().iter().any(|reference| {
        reference.origin == HirReferenceOrigin::SemanticTyped
            && reference.kind.as_ref() == "scripted_effect"
            && reference.name == "apply_effect"
    }));
    let body_property = hir
        .properties()
        .iter()
        .find(|property| {
            property.key.as_ref() == "apply_effect"
                && property
                    .path
                    .first()
                    .is_some_and(|root| root.as_ref() == "wrapper")
        })
        .expect("definition body property");
    let body_fact = hir
        .scope_facts()
        .iter()
        .find(|fact| fact.range == body_property.key_range)
        .expect("definition body scope fact");
    assert_eq!(body_fact.context, "effect");

    assert!(
        hir.parameter_definitions().iter().any(|definition| {
            definition.name == "TARGET" && definition.owner_range == body_property.range
        }) || hir
            .parameter_definitions()
            .iter()
            .any(|definition| definition.name == "TARGET")
    );
    assert!(hir.parameter_references().iter().any(|reference| {
        reference.name == "TARGET" && reference.kind == HirParameterReferenceKind::KeySubstitution
    }));
    assert!(hir.parameter_references().iter().any(|reference| {
        reference.name == "PROVINCE"
            && reference.kind == HirParameterReferenceKind::OpaqueTextSubstitution
    }));
    assert!(
        hir.parameter_references()
            .iter()
            .any(|reference| reference.kind == HirParameterReferenceKind::Conditional)
    );

    let trigger_path =
        LogicalPath::parse("common/scripted_triggers/rewrite.txt").expect("trigger path");
    let trigger_hir = lower_with_profile(
        parse(
            FileFormat::Script,
            "apply_trigger = { always = yes }\nwrapper_trigger = { apply_trigger = yes }\n",
        ),
        &trigger_path,
        &rules,
        &profile(),
    );
    let trigger_root = trigger_hir
        .scope_facts()
        .iter()
        .find(|fact| fact.context == "trigger")
        .expect("trigger body fact");
    assert_eq!(trigger_root.context, "trigger");
    assert!(trigger_hir.references().iter().any(|reference| {
        reference.origin == HirReferenceOrigin::SemanticTyped
            && reference.kind.as_ref() == "scripted_trigger"
            && reference.name == "apply_trigger"
    }));
}

#[test]
fn repeated_template_parameters_stay_with_their_own_declaration() {
    let path = LogicalPath::parse("common/scripted_effects/repeat.txt").unwrap();
    let source = (0..256)
        .map(|n| {
            format!(
                "owner_{n} = {{ add_prestige = $A$ [[OPT] add_treasury = $OPT$ ] $KEY$ = $A$ }}\n"
            )
        })
        .collect::<String>();
    let hir = lower_with_profile(
        parse(FileFormat::Script, &source),
        &path,
        &bootstrap_rules(),
        &profile(),
    );
    assert_eq!(hir.dynamic_templates().len(), 256);
    for (n, template) in hir.dynamic_templates().iter().enumerate() {
        let range = template.definition_range;
        let name = format!("OWNER_{n}");
        assert_eq!(
            hir.dynamic_template("scripted_effect", &name, range),
            Some(template)
        );
        assert!(
            hir.dynamic_template("scripted_effect", "missing", range)
                .is_none()
        );
        assert_eq!(hir.parameter_definitions_for_owner(range).count(), 3);
        assert_eq!(hir.parameter_references_for_owner(range).count(), 5);
        assert!(hir.parameter_is_required(range, "A"));
        assert!(!hir.parameter_is_required(range, "OPT"));
        assert!(
            hir.parameter_references_for_owner(range)
                .any(|r| r.name == "KEY" && r.kind == HirParameterReferenceKind::KeySubstitution)
        );
    }
}

#[test]
fn dynamic_templates_preserve_order_conditionals_and_token_fragments() {
    let rules = runtime_rules().expect("first-party rules");
    let path = LogicalPath::parse("common/scripted_effects/template.txt").expect("logical path");
    let source = concat!(
        "wrapper = { ",
        "prefix_$TARGET$ = $VALUE$ ",
        "[[OPTION] add_prestige = $VALUE$ ] ",
        "[[!SKIP] FRA GER ] ",
        "nested = { $KEY$ = yes }",
        " }\n",
    );
    let hir = lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile());

    let template = hir
        .dynamic_template(
            "scripted_effect",
            "wrapper",
            hir.definitions()
                .iter()
                .find(|definition| definition.name == "wrapper")
                .expect("wrapper definition")
                .range,
        )
        .expect("dynamic template");
    assert_eq!(template.items.len(), 4);

    let TemplateItem::Property(first) = &template.items[0] else {
        panic!("first item must be a property");
    };
    assert_eq!(
        first.key.fragments,
        [
            TemplateFragment::Literal("prefix_".into()),
            TemplateFragment::Parameter {
                name: "TARGET".into(),
                range: hir
                    .parameter_references()
                    .iter()
                    .find(|reference| reference.name == "TARGET")
                    .expect("target reference")
                    .range,
            },
        ]
    );
    let TemplateValue::Scalar(value) = &first.value else {
        panic!("first value must be scalar");
    };
    assert!(matches!(
        value.fragments.as_slice(),
        [TemplateFragment::Parameter { name, .. }] if name.as_ref() == "VALUE"
    ));

    let TemplateItem::Conditional(optional) = &template.items[1] else {
        panic!("second item must be conditional");
    };
    assert_eq!(optional.name.as_ref(), "OPTION");
    assert!(!optional.negated);
    assert!(matches!(
        optional.items.as_slice(),
        [TemplateItem::Property(_)]
    ));

    let TemplateItem::Conditional(skipped) = &template.items[2] else {
        panic!("third item must be conditional");
    };
    assert_eq!(skipped.name.as_ref(), "SKIP");
    assert!(skipped.negated);
    assert!(matches!(
        skipped.items.as_slice(),
        [TemplateItem::BareValue(_), TemplateItem::BareValue(_)]
    ));

    let TemplateItem::Property(nested) = &template.items[3] else {
        panic!("fourth item must be nested property");
    };
    assert!(matches!(nested.value, TemplateValue::Block { .. }));
}

#[test]
fn dynamic_templates_retain_syntax_damaged_owners() {
    let rules = runtime_rules().expect("first-party rules");
    let path = LogicalPath::parse("common/scripted_effects/broken.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(FileFormat::Script, "broken = { add_prestige = $VALUE$\n"),
        &path,
        &rules,
        &profile(),
    );
    assert_eq!(hir.dynamic_templates().len(), 1);
    assert!(!hir.syntax().errors().is_empty());
    assert!(
        hir.dynamic_templates()[0]
            .program
            .parameters
            .iter()
            .any(|name| name.eq_ignore_ascii_case("value"))
    );
}

#[test]
fn dynamic_lowering_retains_scalar_candidates_for_signature_resolution() {
    let rules = runtime_rules().expect("first-party rules");
    let path =
        LogicalPath::parse("common/scripted_effects/value_matchers.txt").expect("logical path");
    let source = "wrapper = { apply_effect = no apply_effect = yes }\n";
    let hir = lower_with_profile(parse(FileFormat::Script, source), &path, &rules, &profile());

    let apply_effect_properties = hir
        .properties()
        .iter()
        .filter(|property| property.key.as_ref() == "apply_effect")
        .collect::<Vec<_>>();
    assert_eq!(apply_effect_properties.len(), 2);
    let yes_property = apply_effect_properties
        .iter()
        .find(|property| {
            property
                .scalar
                .as_ref()
                .is_some_and(|scalar| scalar.value.as_ref() == "yes")
        })
        .expect("yes dynamic call");
    let no_property = apply_effect_properties
        .iter()
        .find(|property| {
            property
                .scalar
                .as_ref()
                .is_some_and(|scalar| scalar.value.as_ref() == "no")
        })
        .expect("no dynamic call");

    let references = hir
        .references()
        .iter()
        .filter(|reference| {
            reference.origin == HirReferenceOrigin::SemanticTyped
                && reference.kind.as_ref() == "scripted_effect"
                && reference.name == "apply_effect"
        })
        .collect::<Vec<_>>();
    assert_eq!(references.len(), 2);
    assert!(
        references
            .iter()
            .any(|reference| reference.range == yes_property.key_range)
    );
    assert!(
        references
            .iter()
            .any(|reference| reference.range == no_property.key_range)
    );
}

#[test]
fn ir_template_presence_uses_declared_branch_and_guard_keys() {
    let mut ir = (*first_party_ir().unwrap()).clone();
    for (old, new) in [("if", "choose"), ("limit", "guard")] {
        let old = ir.strings.lookup_folded(old).unwrap();
        let new = ir.strings.intern_folded(new);
        for matcher in &mut ir.matchers {
            if matches!(matcher, rules::ir::Matcher::Literal(name) if *name == old) {
                *matcher = rules::ir::Matcher::Literal(new);
            }
        }
        for schema in &mut ir.schemas {
            if let Some(fields) = schema.exact.remove(&old) {
                schema.exact.insert(new, fields);
            }
        }
        for field in &mut ir.fields {
            if let Some(control) = &mut field.control
                && control.guard == Some(old)
            {
                control.guard = Some(new);
            }
        }
    }
    let source =
        "test_effect = { choose = { guard = { always = $GATE$ } add_prestige = $AMOUNT$ } }";
    let path = LogicalPath::parse("common/scripted_effects/presence.txt").unwrap();
    let hir = lower_shared_with_ir(
        Arc::new(parse(FileFormat::Script, source)),
        &path,
        &RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let owner = hir
        .definitions()
        .iter()
        .find(|definition| definition.name == "test_effect")
        .unwrap()
        .range;
    assert!(hir.parameter_is_required(owner, "GATE"));
    assert!(!hir.parameter_is_required(owner, "AMOUNT"));
}
