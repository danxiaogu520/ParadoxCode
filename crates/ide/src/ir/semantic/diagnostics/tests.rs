use super::*;
use crate::ir::semantic::has_ir_schema;
use engine::{AnalysisHost, DocumentId};
use hir::ScopeState;
use text::TextSize;

#[test]
fn enclosing_ranges_keep_nested_owners_and_original_order() {
    let mut ranges = [(0, 20), (2, 9), (2, 9), (4, 6), (7, 7), (20, 22)]
        .map(|(start, end)| TextRange::new(start, end).unwrap());
    for _ in 0..2 {
        let index = crate::ir::semantic::EnclosingRanges::new(&ranges, |r| *r);
        for start in 0..=23 {
            for end in start..=23 {
                let span = TextRange::new(start, end).unwrap();
                let expected = ranges
                    .iter()
                    .filter(|r| r.start() <= start && end <= r.end());
                assert!(index.containing(span).eq(expected), "{span:?}");
            }
        }
        ranges.reverse();
    }
}

#[test]
fn schema_range_index_preserves_linear_boundaries_filters_and_ties() {
    let ir = game::eu4::first_party_ir().unwrap();
    let effect = ir.schema_by_name("effect").unwrap();
    let trigger = ir.schema_by_name("trigger").unwrap();
    let facts = [
        (10, 20, effect),
        (0, 32, trigger),
        (5, 15, effect),
        (10, 20, trigger),
        (10, 10, effect),
        (21, 25, effect),
        (5, 15, effect),
        (32, 32, trigger),
    ]
    .map(|(start, end, schema)| hir::SchemaFact {
        range: TextRange::new(start, end).unwrap(),
        schema,
        subtypes: Default::default(),
        state: ScopeState::initial(ScopeValue::Unknown),
    });
    let repeated = facts.iter().cycle().take(40).cloned().collect::<Vec<_>>();
    let mut sorted = repeated.clone();
    sorted.sort_by_key(|fact| fact.range.start());
    let nested = (0..=32)
        .map(|start| hir::SchemaFact {
            range: TextRange::new(
                start,
                match start {
                    0 => 32,
                    1 | 9 | 17 | 25 => start + 7,
                    _ => start,
                },
            )
            .unwrap(),
            schema: if start % 3 == 0 { effect } else { trigger },
            subtypes: Default::default(),
            state: ScopeState::initial(ScopeValue::Unknown),
        })
        .collect::<Vec<_>>();
    let mut siblings = nested.clone();
    siblings.splice(3..3, [nested[2].clone(), nested[2].clone()]);
    siblings[3].schema = effect;
    let mut wide = nested.clone();
    wide.splice(3..3, std::iter::repeat_n(nested[2].clone(), 16));
    let mut crossing = nested.clone();
    crossing[6].range = TextRange::new(6, 10).unwrap();
    let mut touching = nested.clone();
    touching[1].range = TextRange::new(1, 9).unwrap();
    for facts in [
        facts.as_slice(),
        repeated.as_slice(),
        sorted.as_slice(),
        &nested,
        &siblings,
        &wide,
        &crossing,
        &touching,
    ] {
        let index = SchemaFactIndex::new(facts);
        for ((slot, entry), fact) in index.blocks().zip(facts) {
            assert!(std::ptr::eq(entry, fact));
            let first = facts
                .iter()
                .position(|f| f.range == fact.range && f.schema == fact.schema)
                .unwrap();
            assert_eq!(slot, first);
            assert_eq!(
                index
                    .containing_indexed(fact.range, Some(fact.schema))
                    .unwrap()
                    .0,
                first
            );
        }
        for position in 0..=33 {
            for schema in [None, Some(effect), Some(trigger)] {
                let expected = facts
                    .iter()
                    .filter(|fact| {
                        schema.is_none_or(|schema| fact.schema == schema)
                            && crate::support::contains(fact.range, position)
                    })
                    .min_by_key(|fact| fact.range.len());
                for end in position..=33 {
                    let span = TextRange::new(position, end).unwrap();
                    let enclosing = facts
                        .iter()
                        .filter(|fact| {
                            schema.is_none_or(|schema| fact.schema == schema)
                                && fact.range.start() <= position
                                && end <= fact.range.end()
                        })
                        .min_by_key(|fact| fact.range.len());
                    assert_eq!(
                        index.containing(span, schema).map(std::ptr::from_ref),
                        enclosing.map(std::ptr::from_ref),
                        "{span:?} {schema:?}"
                    );
                }
                let actual = index.at(position, schema);
                assert_eq!(
                    actual.map(std::ptr::from_ref),
                    expected.map(std::ptr::from_ref),
                    "{position} {schema:?}"
                );
            }
        }
    }
    assert!(SchemaFactIndex::new(&[]).at(0, None).is_none());
}

#[test]
fn key_recovery_keeps_other_shapes_patterns_and_context() {
    let mut host = AnalysisHost::with_ir(
        game::eu4::runtime_rules().unwrap(),
        game::eu4::profile(),
        game::eu4::first_party_ir().unwrap(),
    );
    let id = DocumentId::new("file:///tmp/events/key-recovery.txt");
    let source = "country_event = { id = sample.1 hidden = yes unknown_event_key = 1 immediate = { ADD_prestige = { } has_country_flag = abc } }";
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .unwrap();
    let diagnostics = crate::diagnostics::diagnostics(&host.snapshot(), &id);
    for (key, code, hint) in [
        (
            "unknown_event_key",
            DiagnosticCode::UnknownKey,
            "in an `event` definition",
        ),
        (
            "ADD_prestige",
            DiagnosticCode::InvalidShape,
            "expects a scalar value",
        ),
        (
            "has_country_flag",
            DiagnosticCode::UnknownKey,
            "is a trigger and cannot be used inside an effect block",
        ),
    ] {
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == code && d.message.contains(key) && d.message.contains(hint)),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn misplaced_keys_keep_their_own_spelling_and_context() {
    let host = AnalysisHost::with_ir(
        game::eu4::runtime_rules().unwrap(),
        game::eu4::profile(),
        game::eu4::first_party_ir().unwrap(),
    );
    let snapshot = host.snapshot();
    let mut advice = TemplateAdvice::default();
    for key in ["has_country_flag", "HAS_COUNTRY_FLAG", "is_year"] {
        let message = advice
            .misplaced_key(&snapshot, "effect", key)
            .unwrap()
            .render(snapshot.ir(), snapshot.ui_language());
        assert!(
            message.starts_with(&format!("`{key}` is a trigger")),
            "{message}"
        );
        assert!(message.contains("in the `limit` block"), "{message}");
    }
    let message = advice
        .misplaced_key(&snapshot, "trigger", "add_prestige")
        .unwrap()
        .render(snapshot.ir(), snapshot.ui_language());
    assert!(message.contains("is an effect"), "{message}");
    assert!(
        advice
            .misplaced_key(&snapshot, "effect", "unknown_bench_name")
            .is_none()
    );
}

#[test]
fn production_diagnostics_and_completion_use_first_party_ir_facts() {
    let ir = game::eu4::first_party_ir().expect("first-party IR");
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let profile = game::eu4::profile();
    let mut host = AnalysisHost::with_ir(rules, profile, ir);
    let id = DocumentId::new("file:///tmp/common/events/phase4-ir-test.txt");
    host.open_document(
        id.clone(),
        1,
        "\nunrecognized_phase4_key = yes".to_owned(),
        None,
    )
    .expect("open fixture");
    let snapshot = host.snapshot();
    let input = crate::support::input_for_document(&snapshot, &id).expect("parsed fixture");
    assert!(has_ir_schema(&snapshot, &input));

    let diagnostics = crate::diagnostics::diagnostics(&snapshot, &id);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::UnknownKey)
    );

    let completion = crate::completion::complete(&snapshot, &id, TextSize::from(0_u32));
    assert!(!completion.items.is_empty());

    let value_id = DocumentId::new("file:///tmp/common/events/phase4-empty-rhs.txt");
    let value_source =
        "country_event = { id = phase4.empty_rhs option = { name = phase4.option } hidden = ";
    host.open_document(value_id.clone(), 2, value_source.to_owned(), None)
        .expect("open incomplete scalar fixture");
    let value_snapshot = host.snapshot();
    let value_cursor = u32::try_from(value_source.len()).expect("source position");
    let value_completion =
        crate::completion::complete(&value_snapshot, &value_id, TextSize::from(value_cursor));
    assert!(
        value_completion
            .items
            .iter()
            .any(|item| item.label == "yes"),
        "empty scalar RHS should offer matcher completions: {:?}",
        value_completion.items
    );

    let template_definition =
        DocumentId::new("file:///tmp/common/scripted_effects/phase4-template.txt");
    host.open_document(
        template_definition,
        1,
        "phase4_template = { add_prestige = $AMOUNT$ }".to_owned(),
        None,
    )
    .expect("open Template definition");
    let call_source = "country_event = { id = phase4.call immediate = { phase4_template = {  } } option = { name = phase4.option } }";
    let call_id = DocumentId::new("file:///tmp/common/events/phase4-template-site.txt");
    host.open_document(call_id.clone(), 2, call_source.to_owned(), None)
        .expect("open Template invocation");
    let call_diagnostics = crate::diagnostics::diagnostics(&host.snapshot(), &call_id);
    assert!(
        call_diagnostics.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::MissingArgument
                && diagnostic.message.contains("AMOUNT")
        }),
        "required Template parameter should be diagnosed: {call_diagnostics:#?}"
    );

    let valid_id = DocumentId::new("file:///tmp/common/events/phase4-valid-event.txt");
    let valid_source = "country_event = { id = phase4.valid is_triggered_only = yes option = { name = phase4.option } immediate = {  } }";
    host.open_document(valid_id.clone(), 3, valid_source.to_owned(), None)
        .expect("open valid fixture");
    let valid_snapshot = host.snapshot();
    let valid_diagnostics = crate::diagnostics::diagnostics(&valid_snapshot, &valid_id);
    assert!(
        !valid_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.is_value_issue()
                || diagnostic.code.is_unknown_name()
                || diagnostic.code == DiagnosticCode::MissingArgument),
        "unexpected IR diagnostics for a valid event: {valid_diagnostics:#?}"
    );
    let cursor = u32::try_from(valid_source.find("  }").expect("empty immediate block") + 1)
        .expect("source position");
    let nested = crate::completion::complete(&valid_snapshot, &valid_id, TextSize::from(cursor));
    assert!(nested.items.iter().any(|item| item.label == "add_prestige"));
}
