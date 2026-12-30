use super::*;

#[test]
fn binding_plans_reuse_value_edits_and_distinguish_dispatch_keys_and_bodies() {
    struct Facts(std::sync::Arc<rules::template::TemplateMemo>);
    impl rules::ir::SymbolFacts for Facts {
        fn template_memo(&self) -> Option<std::sync::Arc<rules::template::TemplateMemo>> {
            Some(self.0.clone())
        }
    }
    let ir = game::eu4::first_party_ir().unwrap();
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    let definition = crate::lower_shared_with_ir(
        std::sync::Arc::new(parser::parse(
            parser::FileFormat::Script,
            "sample = { $COMMAND$ = $VALUE$ $BODY$ }",
        )),
        &text::LogicalPath::parse("common/scripted_effects/plan.txt").unwrap(),
        &catalog,
        &ir.game.profile,
        &ir,
    );
    let template = std::sync::Arc::new(definition.dynamic_templates()[0].clone());
    let schema =
        crate::template::template_body(&ir, ir.type_by_name("scripted_effect").unwrap()).unwrap();
    let facts = Facts(Default::default());
    let mut bindings = BTreeMap::from([
        ("COMMAND".into(), "add_prestige".into()),
        ("VALUE".into(), "1".into()),
        ("BODY".into(), "add_stability = 1".into()),
    ]);
    let scalar = binding_uses(&ir, &template, &bindings, schema, &facts);
    assert!(!scalar.scalar.is_empty());
    let mut reopened = (*template).clone();
    reopened.program = std::sync::Arc::new((*template.program).clone());
    assert!(std::sync::Arc::ptr_eq(
        &scalar,
        &binding_uses(
            &ir,
            &std::sync::Arc::new(reopened),
            &bindings,
            schema,
            &facts
        ),
    ));
    bindings.insert("VALUE".into(), "2".into());
    bindings.insert(
        "BODY".into(),
        "hidden_effect = { add_stability = 2 }".into(),
    );
    assert!(std::sync::Arc::ptr_eq(
        &scalar,
        &binding_uses(&ir, &template, &bindings, schema, &facts),
    ));
    bindings.insert("COMMAND".into(), "hidden_effect".into());
    let script = binding_uses(&ir, &template, &bindings, schema, &facts);
    assert!(!std::sync::Arc::ptr_eq(&scalar, &script));
    assert!(script.scalar.is_empty());
    assert!(script.script.len() > scalar.script.len());
    for command in [Some("add_prestige"), Some("hidden_effect"), Some(""), None] {
        if let Some(command) = command {
            bindings.insert("COMMAND".into(), command.into());
        } else {
            bindings.remove("COMMAND");
        }
        let cached = binding_uses(&ir, &template, &bindings, schema, &facts);
        let uncached =
            binding_use_positions(&ir, &template, &bindings, schema, &DispatchFacts(&facts));
        assert_eq!(
            (&cached.scalar, &cached.raw, &cached.script),
            (&uncached.0, &uncached.1, &uncached.2)
        );
    }
    bindings.insert("COMMAND".into(), "add_prestige".into());
    let other_view = binding_uses(
        &ir,
        &template,
        &bindings,
        schema,
        &Facts(Default::default()),
    );
    assert!(!std::sync::Arc::ptr_eq(&scalar, &other_view));
    let mut changed = (*template).clone();
    changed.program = std::sync::Arc::new(rules::template::TemplateProgram {
        blocks: vec![std::sync::Arc::from([])],
        parameters: Default::default(),
    });
    let changed = binding_uses(
        &ir,
        &std::sync::Arc::new(changed),
        &bindings,
        schema,
        &facts,
    );
    assert!(changed.scalar.is_empty() && changed.script.is_empty());
}

#[test]
fn composite_scalars_decode_carriers_and_bound_block_keys_retain_script_uncertainty() {
    let ir = game::eu4::first_party_ir().unwrap();
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    let schema =
        crate::template::template_body(&ir, ir.type_by_name("scripted_effect").unwrap()).unwrap();
    let render_case =
        |source: &str, bindings: BTreeMap<String, String>, raw: BTreeMap<String, String>| {
            let hir = crate::lower_shared_with_ir(
                std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
                &text::LogicalPath::parse("common/scripted_effects/owned.txt").unwrap(),
                &catalog,
                &ir.game.profile,
                &ir,
            );
            render_expanded::<std::convert::Infallible>(
                &ir,
                &rules::ir::NoSymbolFacts,
                std::sync::Arc::new(hir.dynamic_templates()[0].clone()),
                &bindings,
                &raw,
                &bindings.keys().cloned().collect(),
                schema,
                crate::ScopeState::initial(crate::ScopeValue::known_single("country")),
                1024 * 1024,
                &mut || Ok(()),
            )
            .unwrap()
        };
    let scalar = render_case(
        "owned = { set_country_flag = PREFIX_$P$_END }",
        BTreeMap::from([("P".to_owned(), "alpha".to_owned())]),
        BTreeMap::from([("P".to_owned(), "\"alpha\"".to_owned())]),
    );
    assert!(scalar.text.contains("PREFIX_alpha_END"), "{}", scalar.text);
    assert!(!scalar.text.contains('"'));
    let script = render_case(
        "owned = { $KEY$ = $BODY$ add_prestige = wrong }",
        BTreeMap::from([
            ("KEY".to_owned(), "if".to_owned()),
            (
                "BODY".to_owned(),
                "{ limit = { always = yes } } $LATER$".to_owned(),
            ),
        ]),
        Default::default(),
    );
    let end = script.text.find("add_prestige").unwrap() as u32;
    assert!(
        script
            .pieces
            .iter()
            .any(|piece| piece.script && piece.uncertain_text)
    );
    assert!(script.has_unresolved_structure(text::TextRange::new(end, end + 12).unwrap()));
}
