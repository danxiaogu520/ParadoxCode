use super::*;

#[test]
fn decimal_read_preserves_exact_inputs_and_truncates_without_rounding() {
    use DecimalRead::*;
    for (raw, places, expected) in [
        ("30.5", 0, "30"),
        ("50.5", 0, "50"),
        ("-.5", 0, "0"),
        ("-0.1239", 3, "-0.123"),
        ("1.0019999999999999999", 3, "1.001"),
        ("0.0009", 3, "0.000"),
    ] {
        assert_eq!(
            read_decimal(raw, places),
            Some(Truncated {
                value: expected,
                places
            })
        );
    }
    for (raw, places) in [
        ("30.000", 0),
        ("-2147483.648", 3),
        ("0.123000", 3),
        ("1.1", 255),
    ] {
        assert_eq!(read_decimal(raw, places), Some(Exact(raw)));
    }
    assert_eq!(read_decimal("1e3", 3), Some(UnsupportedExponent));
    for raw in ["NaN", "inf", "modifier:foo", "$V$", "", "1.2x"] {
        assert_eq!(read_decimal(raw, 3), None);
    }
}

#[test]
fn form_values_use_direct_sibling_evidence_and_preserve_unknowns() {
    use crate::query::{QueryContext, SiblingValue};
    struct Context(SiblingValue<'static>);
    impl QueryContext for Context {
        fn sibling(&self, name: &str) -> SiblingValue<'_> {
            match name {
                "flag" => self.0,
                "mode" => SiblingValue::Scalar("B"),
                "kind" => SiblingValue::Scalar("X"),
                _ => panic!("unexpected selector {name}"),
            }
        }
    }
    let source = serde_json::from_str(
        r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "mixins":{"shared":{"fields":{"flag":{"value":"bool","card":"0..1"}}}},
            "enums":{"mode":{"case_sensitive":true,"members":["B","b"]}},
            "schemas":{"s":{"include":["shared"],"fields":{
              "mode":{"value":"enum<mode>","card":"1"},"kind":{"value":"'x'","card":"1"}},
              "forms":[{"values":{"FLAG":"yes","mode":"B","kind":"x"}},
                       {"values":{"flag":"no","mode":"b"}}]}}
        }"#,
    )
    .unwrap();
    let ir = crate::lower::lower(&[("forms.json".into(), source)], Default::default()).unwrap();
    let forms = &ir.schema(ir.schema_by_name("s").unwrap()).forms;
    let check = |value| ir.match_forms(forms, |_| 1, &Context(value));
    assert_eq!(check(SiblingValue::Scalar("YES")), FormMatch::Match);
    assert_eq!(check(SiblingValue::Scalar("no")), FormMatch::Mismatch);
    assert_eq!(check(SiblingValue::Missing), FormMatch::Mismatch);
    for value in [
        SiblingValue::Duplicate,
        SiblingValue::Invalid,
        SiblingValue::Deferred,
        SiblingValue::Scalar("maybe"),
    ] {
        assert_eq!(check(value), FormMatch::Unknown);
    }
}

#[test]
fn allocation_free_register_chains_match_the_original_folding() {
    let mut ir = RulesIr::empty();
    fn old<'a>(
        model: &'a ScopeModel,
        strings: &Interner,
        name: &str,
    ) -> Option<(&'a RegisterInfo, usize)> {
        model.registers.iter().find_map(|register| {
            let base = strings.resolve(register.name);
            if name.eq_ignore_ascii_case(base) {
                return Some((register, 1));
            }
            if !register.chain {
                return None;
            }
            let name = name.replace('_', "");
            let base = base.replace('_', "");
            (!base.is_empty()
                && !name.is_empty()
                && name.len().is_multiple_of(base.len())
                && name
                    .as_bytes()
                    .chunks(base.len())
                    .all(|part| part.eq_ignore_ascii_case(base.as_bytes())))
            .then(|| (register, name.len() / base.len()))
        })
    }
    for base in ["", "_", "ROOT", "pre_v", "é", "foo"] {
        let name = ir.strings.intern_folded(base);
        ir.scopes.registers = vec![RegisterInfo {
            name,
            role: crate::source::RegisterRole::Previous,
            chain: true,
            chain_separator: None,
        }]
        .into_boxed_slice();
        for candidate in [
            "",
            "_",
            "ROOT",
            "root",
            "rootroot",
            "_ROOT_root_",
            "prev",
            "pre_v",
            "prev_PREV",
            "é",
            "é_é",
            "É",
            "foo",
            "foofoo",
            "xfoo",
            "foox",
        ] {
            assert_eq!(
                ir.scopes.register(&ir.strings, candidate),
                old(&ir.scopes, &ir.strings, candidate),
                "{base:?}/{candidate:?}"
            );
        }
    }
}

#[test]
fn prepared_link_candidates_preserve_order_and_fall_back_for_dynamic_keys() {
    let mut ir = RulesIr::empty();
    ir.matchers.push(Matcher::Scalar);
    let links = ["East", "west", "event_target:", "中文", "prefix"].map(|spelling| {
        let name = ir.strings.intern_verbatim(spelling);
        let mut pattern = vec![PatternPart::Text(name)];
        if spelling.ends_with(':') {
            pattern.push(PatternPart::Hole(MatcherId(0)));
        }
        LinkInfo {
            name,
            pattern: pattern.into_boxed_slice(),
            from: Box::default(),
            to: ScopeRef::Any,
            value_only: false,
        }
    });
    ir.scopes.links = links.into();
    let mut ir = std::sync::Arc::new(ir);
    assert_eq!(ir.scope_link_candidates("absent").len(), 5);
    let _ = RulesIr::shared_rule_hash(&ir);
    for key in ["east", "EVENT_TARGET:foo"] {
        let candidates = ir.scope_link_candidates(key);
        assert_eq!(candidates.len(), 3);
        assert!(std::ptr::eq(candidates, &ir.scopes.links[..3]));
    }
    assert_eq!(ir.scope_link_candidates("中文").len(), 1);
    assert!(ir.scope_link_candidates("absent").is_empty());
    assert_eq!(ir.scope_link_candidates("").len(), 5);
    let mut dynamic = (*ir).clone();
    dynamic.scopes.links[0].pattern = Box::new([PatternPart::Hole(MatcherId(0))]);
    let dynamic = std::sync::Arc::new(dynamic);
    let _ = RulesIr::shared_rule_hash(&dynamic);
    assert_eq!(dynamic.scope_link_candidates("absent").len(), 5);
    std::sync::Arc::make_mut(&mut ir).scopes.links = Box::default();
    assert!(ir.scope_link_candidates("East").is_empty());
}

#[test]
fn prepared_cardinalities_do_not_survive_mutable_arena_changes() {
    let source = serde_json::from_str(
        r#"{
            "files":{"sample":{"path":"common/sample","root":"sample"}},
            "schemas":{"sample":{"fields":{
                "alpha":{"value":"scalar","card":"1"},
                "omega":{"value":"scalar","card":"0..*"}
            }}}
        }"#,
    )
    .unwrap();
    let mut ir = std::sync::Arc::new(
        crate::lower::lower(&[("sample.json".into(), source)], GameConfig::default()).unwrap(),
    );
    let schema = ir.schema_by_name("sample").unwrap();
    let alpha = ir.lookup(schema, "alpha", Shape::Scalar).next().unwrap();
    let _ = RulesIr::shared_rule_hash(&ir);
    assert_eq!(
        ir.constrained_field_families(schema).unwrap(),
        &[FieldIds::from_slice(&[alpha])]
    );
    // An unbounded overload participates when a sibling is constrained.
    // Repetition in the patterns must not duplicate it or affect the next schema.
    let mut mixed = (*ir).clone();
    let omega = ir.lookup(schema, "omega", Shape::Scalar).next().unwrap();
    mixed.fields[omega.index()].key = mixed.field(alpha).key;
    mixed.schemas[schema.index()].patterns = Box::new([omega, alpha, omega]);
    let mut next = mixed.schemas[schema.index()].clone();
    next.exact.clear();
    next.patterns = Box::new([omega]);
    mixed.schemas.push(next);
    let groups = mixed.constrained_groups();
    let mut family = FieldIds::from_slice(&[alpha, omega]);
    family.sort_unstable();
    assert_eq!(groups[schema.index()], [family]);
    assert!(groups.last().unwrap().is_empty());

    let mut cloned = (*ir).clone();
    cloned.fields[alpha.index()].card = Card { min: 0, max: None };
    assert!(cloned.constrained_field_families(schema).is_none());
    let cloned = std::sync::Arc::new(cloned);
    let _ = RulesIr::shared_rule_hash(&cloned);
    assert!(
        cloned
            .constrained_field_families(schema)
            .unwrap()
            .is_empty()
    );
    // With only weak owners, make_mut moves the arena without invoking
    // Clone. Its old prepared plan must still become unavailable.
    let before = std::sync::Arc::as_ptr(&ir);
    std::sync::Arc::make_mut(&mut ir).fields[alpha.index()].card = Card { min: 0, max: None };
    assert_ne!(before, std::sync::Arc::as_ptr(&ir));
    assert!(ir.constrained_field_families(schema).is_none());
}

#[test]
fn key_lookup_preserves_pattern_matches_across_value_shapes() {
    let source = serde_json::json!({
        "files": {"sample": {"path": "common/sample", "root": "sample"}},
        "schemas": {"sample": {
            "fields": {
                "alpha": {"value": "scalar", "card": "0..1"},
                "omega": {"body": "sample", "card": "0..1"}
            },
            "patterns": [{"key": "int", "value": "scalar", "card": "0..1"}]
        }}
    });
    let ir = crate::lower::lower(
        &[(
            "sample.json".to_owned(),
            serde_json::from_value(source).unwrap(),
        )],
        GameConfig::default(),
    )
    .unwrap();
    let schema = ir.schema_by_name("sample").unwrap();
    for key in ["alpha", "ALPHA", "omega", "1234", "missing"] {
        let matches =
            |id: &FieldId| ir.scalar_outcome(ir.field(*id).key, key, &NoSymbolFacts) != Some(false);
        let mut reference = ir
            .fields(schema)
            .into_iter()
            .filter(matches)
            .collect::<Vec<_>>();
        let mut indexed = ir
            .lookup_key(schema, key)
            .filter(matches)
            .collect::<Vec<_>>();
        reference.sort_unstable();
        indexed.sort_unstable();
        assert_eq!(indexed, reference, "key {key}");
        for shape in [Shape::Scalar, Shape::Block] {
            assert_eq!(
                ir.lookup(schema, key, shape).collect::<Vec<_>>(),
                ir.lookup_key(schema, key)
                    .filter(|id| ir.shape(*id) == Some(shape))
                    .collect::<Vec<_>>()
            );
        }
    }
    assert_eq!(ir.lookup_key(schema, "alpha").count(), 2);
    assert_eq!(ir.lookup_key(schema, "omega").count(), 2);
    assert_eq!(ir.lookup(schema, "omega", Shape::Block).count(), 1);
    assert_eq!(ir.lookup_key(schema, "missing").count(), 1);
}

#[test]
fn shared_identity_cannot_survive_mutation_or_alias_another_arena() {
    let mut ir = std::sync::Arc::new(RulesIr::empty());
    let original = RulesIr::shared_rule_hash(&ir);
    assert_eq!(original, ir.rule_hash());
    assert_eq!(original, RulesIr::shared_rule_hash(&ir.clone()));
    assert!(std::sync::Arc::get_mut(&mut ir).is_none());
    let mutable = std::sync::Arc::make_mut(&mut ir);
    mutable.game_id = mutable.strings.intern_verbatim("changed");
    let changed = RulesIr::shared_rule_hash(&ir);
    assert_ne!(changed, original);
    assert_eq!(changed, ir.rule_hash());
    assert_eq!(
        RulesIr::shared_rule_hash(&std::sync::Arc::new(RulesIr::empty())),
        original
    );
}

#[test]
fn interning_folds_identity_and_keeps_text() {
    let mut interner = Interner::default();
    let folded = interner.intern_folded("Event");
    let verbatim = interner.intern_verbatim("Event");
    assert_eq!(interner.resolve(folded), "event");
    assert_eq!(interner.resolve(verbatim), "Event");
    assert_ne!(folded, verbatim, "identity and text symbols are distinct");
    assert_eq!(interner.lookup_folded("EVENT"), Some(folded));
    assert_eq!(interner.lookup_verbatim("Event"), Some(verbatim));
    assert_eq!(interner.lookup_folded("Event"), Some(folded));
    assert_eq!(interner.len(), 2);
}

#[test]
fn fingerprint_is_stable_and_distinguishes_empty_from_compiled_ir() {
    let empty = RulesIr::empty();
    assert_eq!(empty.fingerprint(), RulesIr::empty().fingerprint());

    let source = r#"{"files":{"sample":{"path":"common/sample","root":"sample"}},"schemas":{"sample":{"fields":{"alpha":{"value":"scalar","card":"0..1"},"omega":{"value":"scalar","card":"0..1"}}}}}"#;
    let files = vec![(
        "sample.json".to_owned(),
        serde_json::from_str(source).expect("rule source parses"),
    )];
    let compiled = crate::lower::lower(&files, GameConfig::default()).expect("lowers");
    assert_ne!(empty.fingerprint(), compiled.fingerprint());
    assert_eq!(compiled.fingerprint(), compiled.clone().fingerprint());

    let mut reordered = compiled.clone();
    let schema = &mut reordered.schemas[0];
    let mut entries = schema
        .exact
        .iter()
        .map(|(key, fields)| (*key, fields.clone()))
        .collect::<Vec<_>>();
    entries.reverse();
    schema.exact = FxHashMap::default();
    schema.exact.extend(entries);
    assert_eq!(compiled.fingerprint(), reordered.fingerprint());

    let alpha = compiled
        .lookup(SchemaId(0), "alpha", Shape::Scalar)
        .next()
        .unwrap();
    reordered.schemas[0].forms = vec![BlockForm {
        values: Box::default(),
        counts: vec![(
            vec![alpha].into_boxed_slice(),
            Card {
                min: 1,
                max: Some(1),
            },
        )]
        .into_boxed_slice(),
    }]
    .into_boxed_slice();
    assert_ne!(
        compiled.fingerprint(),
        reordered.fingerprint(),
        "changing block forms must invalidate index caches"
    );
    let decoded = RulesIr::from_baked(&serde_json::to_vec(&reordered).unwrap()).unwrap();
    assert_eq!(decoded.fingerprint(), reordered.fingerprint());
}
