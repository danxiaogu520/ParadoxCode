use super::*;

#[test]
fn field_scan_preserves_missing_properties_and_ambiguous_lookups() {
    let mut file = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Script,
            "country_event = { id = test.0 immediate = { add_prestige = 1 } hidden = yes }",
        )),
        &LogicalPath::parse("events/lookup.txt").unwrap(),
        &runtime_rules().unwrap(),
        &profile(),
        &first_party_ir().unwrap(),
    );
    let check = |file: &crate::HirFile| {
        let mut scan = file.properties_with_fields();
        for property in file.properties() {
            let (item, field) = scan.next().unwrap();
            assert!(std::ptr::eq(item, property));
            assert_eq!(
                field.map(std::ptr::from_ref),
                file.field_fact_at(property.key_range)
                    .map(std::ptr::from_ref)
            );
        }
        assert!(scan.next().is_none());
    };
    assert_eq!(file.field_facts().len(), 5);
    check(&file);
    Arc::make_mut(&mut file.facts).field_facts.remove(1);
    let mut other = file.facts.field_facts[1].clone();
    other.fields.clear();
    Arc::make_mut(&mut file.facts).field_facts.insert(1, other);
    check(&file);
    Arc::make_mut(&mut file.facts).field_facts.clear();
    check(&file);
}

#[test]
fn list_references_skip_scalar_properties_and_nested_bodies_in_source_order() {
    let source = serde_json::from_value(serde_json::json!({
        "files":{"sample":{"path":"sample","root":"container"}},
        "types":{"item":{}},
        "schemas":{
            "container":{"items":"ref<item>","fields":{
                "nested":{"body":"inner","card":"0..*"},
                "label":{"value":"scalar","card":"0..*"}
            }},
            "inner":{"items":"scalar"}
        }
    }))
    .unwrap();
    let ir = rules::lower::lower(&[("list.json".into(), source)], Default::default()).unwrap();
    let text = "first label = skip second nested = { one two } \"第三\" nested = { ignored } last";
    let file = lower_shared_with_ir(
        Arc::new(parse(FileFormat::Script, text)),
        &LogicalPath::parse("sample/input.txt").unwrap(),
        &RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    assert_eq!(
        file.references()
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["first", "second", "第三", "last"]
    );
}

#[test]
fn lowering_retains_property_paths_scalars_and_top_level_identity() {
    let parsed = parse(
        FileFormat::Script,
        "root = { child = \"value\" nested = { leaf = yes } }\n",
    );
    let hir = lower(parsed, &RuleSet::empty());

    assert_eq!(hir.properties().len(), 4);
    assert!(hir.properties()[0].top_level);
    let path = |index: usize| {
        hir.properties()[index]
            .path
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<&str>>()
    };
    assert_eq!(path(0), ["root"]);
    assert_eq!(path(1), ["root", "child"]);
    assert!(hir.properties()[1].value_range.is_some());
    assert_eq!(
        hir.properties()[1]
            .scalar
            .as_ref()
            .expect("child scalar")
            .value
            .as_ref(),
        "value"
    );
    assert_eq!(path(3), ["root", "nested", "leaf"]);
    assert_eq!(
        hir.bare_values()
            .iter()
            .map(|value| value.value.as_ref())
            .collect::<Vec<_>>(),
        ["value", "yes"]
    );
}

#[test]
fn value_scan_distinguishes_assignments_from_identical_list_items() {
    let file = lower(
        parse(
            FileFormat::Script,
            r#"x = same list = { same inner = { "same" a = "same" } same } tail = "unfinished"#,
        ),
        &RuleSet::empty(),
    );
    let items = file
        .values_with_assignment()
        .map(|(value, assignment)| {
            if let Some(property) = assignment {
                assert_eq!(property.scalar.as_ref(), Some(value));
            }
            (value.value.as_ref(), assignment.map(|p| p.key.as_ref()))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        items,
        [
            ("same", Some("x")),
            ("same", None),
            ("same", None),
            ("same", Some("a")),
            ("same", None),
            ("unfinished", Some("tail"))
        ]
    );
}

#[test]
fn scalar_records_whether_the_value_was_quoted() {
    let parsed = parse(FileFormat::Script, "root = { a = \"x\" b = y }\n");
    let hir = lower(parsed, &RuleSet::empty());

    let a = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "a")
        .expect("a property");
    let b = hir
        .properties()
        .iter()
        .find(|property| property.key.as_ref() == "b")
        .expect("b property");
    for property in hir.properties() {
        assert!(Arc::ptr_eq(&property.key, property.path.last().unwrap()));
    }
    assert!(a.scalar.as_ref().expect("a scalar").quoted);
    assert!(!b.scalar.as_ref().expect("b scalar").quoted);
}

#[test]
fn quoted_string_values_are_not_localisation_references() {
    let path = LogicalPath::parse("events/test.txt").expect("logical path");
    let hir = lower_with_profile(
        parse(
            FileFormat::Script,
            concat!(
                "country_event = { id = a.1 option = { ",
                "name = option_a ",
                "custom_tooltip = \"\" ",
                "custom_tooltip = tooltip_key ",
                "} }\n",
            ),
        ),
        &path,
        &runtime_rules().expect("first-party rules"),
        &profile(),
    );
    let localisation = hir
        .references()
        .iter()
        .filter(|reference| reference.kind.as_ref() == "localisation")
        .map(|reference| reference.name.as_ref())
        .collect::<Vec<_>>();
    assert!(
        !localisation.contains(&" "),
        "quoted literals must not resolve as localisation symbols: {localisation:?}"
    );
    assert!(localisation.contains(&"tooltip_key"));
}

#[test]
fn lowering_retains_recovery_nodes_as_unknown_constructs() {
    let source = "root = { = broken good = yes }\n";
    let hir = lower(parse(FileFormat::Script, source), &RuleSet::empty());

    assert!(!hir.syntax().errors().is_empty());
    assert!(!hir.unknown_constructs().is_empty());
    assert!(
        hir.unknown_constructs().iter().all(|unknown| {
            unknown.range.end() <= u32::try_from(source.len()).unwrap_or(u32::MAX)
        })
    );
    assert!(
        hir.properties()
            .iter()
            .any(|property| property.key.as_ref() == "good")
    );
}

#[test]
fn ordinary_quoted_scalars_do_not_index_script_definitions() {
    let file=serde_json::from_value(serde_json::json!({"types":{"flag":{}},"files":{"fixture":{"path":"missions","ext":"txt","root":"root"}},"schemas":{"root":{"fields":{"execute":{"value":"scalar","card":"1"}}},"effect":{"fields":{"set_flag":{"value":"def<flag>","card":"0..*"}}}}})).unwrap();
    let ir = rules::lower::lower(
        &[("fixture.json".to_owned(), file)],
        rules::ir::GameConfig {
            profile: GameProfile::empty("fixture"),
        },
    )
    .unwrap();
    let source = "execute = \"set_flag = embedded_flag\"";
    let hir = lower_shared_with_ir(
        Arc::new(parse(FileFormat::Script, source)),
        &LogicalPath::parse("missions/quoted.txt").unwrap(),
        &RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    assert!(
        !hir.definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "flag")
    );
}

#[test]
fn relowering_reuses_only_matching_syntax_and_checks_negative_symbol_receipts() {
    struct Facts(bool);
    impl rules::ir::SymbolFacts for Facts {
        fn type_member(&self, _: rules::ir::TypeId, _: &str) -> bool {
            self.0
        }
    }
    let ir = first_party_ir().unwrap();
    let catalog = RuleSet::from_ir_catalog(&ir);
    let path = LogicalPath::parse("events/reuse.txt").unwrap();
    let text = "country_event = { id = test.1 trigger = { religion = missing_religion } }";
    let parsed = Arc::new(parse(FileFormat::Script, text));
    let original = super::super::lower_shared_with_ir_and_facts(
        parsed.clone(),
        &path,
        &catalog,
        &ir.game.profile,
        &ir,
        &Facts(false),
    );
    assert!(original.depends_on_symbol_facts());
    assert!(original.symbol_facts_match(&Facts(false)));
    assert!(!original.symbol_facts_match(&Facts(true)));
    let replay = super::super::relower_shared_with_ir(
        parsed.clone(),
        Some(&original),
        &path,
        &ir.game.profile,
        &ir,
        Some(&Facts(true)),
    );
    let fresh = super::super::lower_shared_with_ir_and_facts(
        parsed,
        &path,
        &catalog,
        &ir.game.profile,
        &ir,
        &Facts(true),
    );
    assert_eq!(replay, fresh);
    assert!(Arc::ptr_eq(&replay.properties, &original.properties));
    let changed = Arc::new(parse(
        FileFormat::Script,
        &text.replace("missing_religion", "different"),
    ));
    let replay = super::super::relower_shared_with_ir(
        changed.clone(),
        Some(&original),
        &path,
        &ir.game.profile,
        &ir,
        Some(&Facts(false)),
    );
    let fresh = super::super::lower_shared_with_ir_and_facts(
        changed,
        &path,
        &catalog,
        &ir.game.profile,
        &ir,
        &Facts(false),
    );
    assert_eq!(replay, fresh);
    assert!(!Arc::ptr_eq(&replay.properties, &original.properties));
}

#[test]
fn only_complete_membership_misses_can_reuse_the_base() {
    use rules::ir::{Symbol, SymbolFacts, TypeId};
    #[derive(Default)]
    struct Facts {
        incomplete: bool,
        member: bool,
        subtype: bool,
        reads: std::cell::RefCell<std::collections::BTreeSet<(TypeId, Option<Symbol>, String)>>,
    }
    impl SymbolFacts for Facts {
        fn facts_complete(&self) -> bool {
            !self.incomplete
        }
        fn type_member(&self, ty: TypeId, name: &str) -> bool {
            self.reads.borrow_mut().insert((ty, None, name.into()));
            self.member
        }
        fn type_subtype_member(&self, ty: TypeId, subtype: Symbol, name: &str) -> bool {
            self.reads
                .borrow_mut()
                .insert((ty, Some(subtype), name.into()));
            self.subtype
        }
    }

    let ir = first_party_ir().unwrap();
    let rules = RuleSet::from_ir_catalog(&ir);
    let path = LogicalPath::parse("events/misses.txt").unwrap();
    let lower = |effect: &str| {
        let source = format!("country_event = {{ immediate = {{ {effect} }} }}");
        lower_shared_with_ir(
            Arc::new(parse(FileFormat::Script, &source)),
            &path,
            &rules,
            &ir.game.profile,
            &ir,
        )
    };
    let base = lower("missing_effect = { ARG = yes }");
    assert!(base.depends_on_symbol_facts());
    let mut facts = Facts::default();
    assert!(base.base_symbol_facts_match(&facts));
    let reads = facts.reads.take();
    assert!(reads.iter().any(|(_, subtype, _)| subtype.is_some()));
    assert!(reads.iter().any(|(_, subtype, _)| subtype.is_none()));
    let cold = crate::lower_shared_with_ir_and_facts(
        base.syntax.clone(),
        &path,
        &rules,
        &ir.game.profile,
        &ir,
        &facts,
    );
    assert_eq!(base, cold);
    assert_eq!(reads, facts.reads.take());
    assert!(!cold.base_symbol_facts_match(&facts));
    facts.incomplete = true;
    assert!(!base.base_symbol_facts_match(&facts));
    facts.incomplete = false;
    facts.member = true;
    assert!(!base.base_symbol_facts_match(&facts));
    facts.member = false;
    facts.subtype = true;
    assert!(!base.base_symbol_facts_match(&facts));
    let many = lower(&"missing_effect = { ARG = yes } ".repeat(80));
    assert!(many.depends_on_symbol_facts());
    assert!(!many.base_symbol_facts_match(&Facts::default()));
}

#[test]
fn direct_workspace_lookup_only_replays_its_event() {
    use crate::lowering::replay::Plan;
    use rules::ir::{Symbol, SymbolFacts, TypeId};
    struct Facts {
        complete: bool,
        member: bool,
    }
    impl SymbolFacts for Facts {
        fn facts_complete(&self) -> bool {
            self.complete
        }
        fn type_member(&self, _: TypeId, name: &str) -> bool {
            self.member && name == "new_effect"
        }
        fn type_subtype_member(&self, ty: TypeId, _: Symbol, name: &str) -> bool {
            self.type_member(ty, name)
        }
    }
    let ir = first_party_ir().unwrap();
    let rules = runtime_rules().unwrap();
    let path = LogicalPath::parse("events/replay.txt").unwrap();
    for position in [0, 28, 55] {
        let source = (0..56)
            .map(|i| {
                let action = if i == position {
                    "new_effect = { ARG = yes }"
                } else {
                    "add_prestige = 1"
                };
                format!("country_event = {{ id = a.{i} immediate = {{ {action} }} }}\r\n")
            })
            .collect::<String>();
        let syntax = Arc::new(parse(FileFormat::Script, &source));
        let base = lower_shared_with_ir(syntax.clone(), &path, &rules, &ir.game.profile, &ir);
        let facts = Facts {
            complete: true,
            member: true,
        };
        assert!(Plan::workspace(&base, &ir, &path, &facts).is_some());
        assert!(Plan::workspace(&base, &(*ir).clone(), &path, &facts).is_none());
        assert!(
            Plan::workspace(
                &base,
                &ir,
                &LogicalPath::parse("events/other.txt").unwrap(),
                &facts
            )
            .is_none()
        );
        for (complete, member) in [(true, true), (true, false), (false, true)] {
            let facts = Facts { complete, member };
            assert_eq!(
                Plan::workspace(&base, &ir, &path, &facts).is_some(),
                complete
            );
            let partial = crate::relower_shared_with_ir(
                syntax.clone(),
                Some(&base),
                &path,
                &ir.game.profile,
                &ir,
                Some(&facts),
            );
            let cold = crate::lower_shared_with_ir_and_facts(
                syntax.clone(),
                &path,
                &rules,
                &ir.game.profile,
                &ir,
                &facts,
            );
            assert!(
                partial == cold,
                "position {position}, complete {complete}, member {member}"
            );
            assert!(partial.symbol_facts_match(&facts));
            assert!(Plan::workspace(&partial, &ir, &path, &facts).is_none());
        }
        let mut trimmed = base.clone();
        trimmed.discard_facts_in_ranges(&[base.definitions()[0].range]);
        assert!(Plan::workspace(&trimmed, &ir, &path, &facts).is_none());
    }
}

#[test]
fn caller_index_keeps_source_order_and_drops_removed_sites() {
    let ir = first_party_ir().unwrap();
    let file = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Script,
            "country_event = { id = test.1 immediate = {
            country_event = { id = test.4 }
            country_event = { id = test.3 }
            country_event = { id = test.4 }
        } } province_event = { id = test.2 immediate = {
            country_event = { id = test.4 }
        } }",
        )),
        &LogicalPath::parse("events/callers.txt").unwrap(),
        &runtime_rules().unwrap(),
        &profile(),
        &ir,
    );
    let sites = file.scope_dispatches().collect::<Vec<_>>();
    assert_eq!(sites.len(), 4);
    let target = &sites[0].target;
    assert_eq!(
        file.scope_dispatches_for(target).collect::<Vec<_>>(),
        [sites[0], sites[2], sites[3]]
    );
    assert_eq!(
        file.scope_dispatches_for(&sites[1].target)
            .collect::<Vec<_>>(),
        [sites[1]]
    );
    assert!(
        file.scope_dispatches_for(&(target.0.clone(), "missing".into()))
            .next()
            .is_none()
    );
    let mut trimmed = file.clone();
    trimmed.discard_facts_in_ranges(&[file.definitions()[0].range]);
    assert_eq!(
        trimmed.scope_dispatches_for(target).collect::<Vec<_>>(),
        [sites[3]]
    );
    assert_eq!(file.scope_dispatches_for(target).count(), 3);
}

#[test]
fn definition_lookups_preserve_order_and_survive_fact_filtering() {
    let mut file = lower_shared_with_ir(
        Arc::new(parse(
            FileFormat::Script,
            "country_event={id=Test.2 immediate={save_event_target_as=Target}} country_event={id=test.2} country_event={id=A.1} country_event={id=Test.2}",
        )),
        &LogicalPath::parse("events/captures.txt").unwrap(),
        &runtime_rules().unwrap(),
        &profile(),
        &first_party_ir().unwrap(),
    );
    assert!(file.definition_attributes().len() >= 3);
    // Exercise out-of-order summaries and two symbols sharing a site.
    let attrs = &mut Arc::make_mut(&mut file.facts).definition_attributes;
    attrs.reverse();
    let mut copy = attrs[0].clone();
    copy.name = "extra".into();
    attrs.push(copy);
    let check = |file: &crate::HirFile| {
        for name in ["TEST.2", "test.2", "Target", "a.1", "absent"] {
            assert!(
                file.definitions_named_ignore_ascii_case(name).eq(file
                    .definitions()
                    .iter()
                    .filter(|d| d.name.eq_ignore_ascii_case(name)))
            );
        }
        for def in file.definitions() {
            assert!(
                file.definition_attributes_at(def.range).eq(file
                    .definition_attributes()
                    .iter()
                    .filter(|a| a.definition_range == def.range))
            );
        }
    };
    check(&file);
    let original = file.clone();
    assert_eq!(
        file.definitions_named_ignore_ascii_case("TEST.2").count(),
        3
    );
    file.discard_facts_in_ranges(&[file.definitions()[0].range]);
    assert_eq!(
        file.definitions_named_ignore_ascii_case("TEST.2").count(),
        2
    );
    check(&file);
    check(&original);
}
