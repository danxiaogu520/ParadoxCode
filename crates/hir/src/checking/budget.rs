use super::*;
use crate::analysis::{AnalysisLimit, Validation};
use rules::ir::Shape;

#[test]
fn overlap_search_keeps_out_of_order_nested_and_empty_spans() {
    let range = |a, b| text::TextRange::new(a, b).unwrap();
    let spans = [
        range(23, 23),
        range(4, 18),
        range(7, 9),
        range(4, 7),
        range(1, 1),
    ];
    let errors = ContainerRanges::new(spans.to_vec());
    for first in 0..=25 {
        for last in first..=25 {
            assert_eq!(
                errors.touches(range(first, last)),
                spans.iter().any(|r| r.start() <= last && first <= r.end()),
                "{first}..{last}"
            );
        }
    }
    assert!(!ContainerRanges::new(Vec::new()).touches(range(0, 0)));
}

#[test]
fn display_containment_keeps_own_boundaries_and_nested_prefix_maxima() {
    let ranges = ContainerRanges::new(vec![
        text::TextRange::new(10, 100).unwrap(),
        text::TextRange::new(20, 30).unwrap(),
        text::TextRange::new(120, 140).unwrap(),
    ]);
    for (start, end, descendant) in [
        (10, 100, false),
        (20, 30, true),
        (40, 100, true),
        (40, 101, false),
        (101, 110, false),
        (120, 140, false),
        (121, 140, true),
    ] {
        let range = text::TextRange::new(start, end).unwrap();
        assert_eq!(ranges.contains_descendant(range), descendant);
    }
    assert!(ranges.contains(text::TextRange::new(10, 100).unwrap()));
    assert!(!ContainerRanges::new(Vec::new()).contains(text::TextRange::empty(0)));
}

#[test]
fn unfinished_pattern_preserves_unknown_and_an_independent_scalar_rejection() {
    let source = r#"{"files":{"owned":{"path":"events","ext":"txt","root":"root"}},"schemas":{"root":{"fields":{"needle":{"value":"'{scalar}{scalar}!'","card":"0..*"},"boolean":{"value":"bool","card":"0..*"}}}}}"#;
    let ir = rules::lower::lower(
        &[(
            "owned.json".to_owned(),
            serde_json::from_str(source).unwrap(),
        )],
        Default::default(),
    )
    .unwrap();
    let schema = ir.schema_by_name("root").unwrap();
    let value_matcher = |name| match ir
        .field(ir.lookup(schema, name, Shape::Scalar).next().unwrap())
        .value
    {
        FieldValue::Scalar(id) => id,
        _ => unreachable!(),
    };
    let pattern = value_matcher("needle");
    let boolean = value_matcher("boolean");
    let state = ScopeState::initial(ScopeValue::Unknown);
    let result = scalar_validation_cancellable::<std::convert::Infallible>(
        &ir,
        pattern,
        &"a".repeat(10_000),
        &state,
        &rules::ir::NoSymbolFacts,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(result.value, Validation::Unknown);
    assert!(
        result
            .coverage
            .limits
            .contains(&AnalysisLimit::PatternSearch)
    );
    assert_eq!(
        scalar_validation(&ir, boolean, "wrong", &state, &rules::ir::NoSymbolFacts),
        Validation::Invalid
    );
    assert_eq!(
        scalar_validation(&ir, pattern, "ab!", &state, &rules::ir::NoSymbolFacts),
        Validation::Valid
    );
    let mut calls = 0;
    let cancelled = scalar_validation_cancellable(
        &ir,
        pattern,
        &"a".repeat(10_000),
        &state,
        &rules::ir::NoSymbolFacts,
        &mut || {
            calls += 1;
            if calls > 20 { Err("cancelled") } else { Ok(()) }
        },
    );
    assert_eq!(cancelled.unwrap_err(), "cancelled");
}

#[test]
fn a_nested_reference_miss_in_uncommitted_facts_is_unknown() {
    struct Pending;
    impl SymbolFacts for Pending {
        fn facts_complete(&self) -> bool {
            false
        }
    }
    let source = r#"{"files":{"owned":{"path":"events","ext":"txt","root":"root"}},"types":{"node":{},"other":{}},"schemas":{"root":{"fields":{"needle":{"value":"'prefix_{ref<node> | ref<other>}'","card":"0..*"}}}}}"#;
    let ir = rules::lower::lower(
        &[(
            "owned.json".to_owned(),
            serde_json::from_str(source).unwrap(),
        )],
        Default::default(),
    )
    .unwrap();
    let schema = ir.schema_by_name("root").unwrap();
    let FieldValue::Scalar(pattern) = ir
        .field(ir.lookup(schema, "needle", Shape::Scalar).next().unwrap())
        .value
    else {
        unreachable!()
    };
    let state = ScopeState::initial(ScopeValue::Unknown);
    assert_eq!(
        scalar_validation(&ir, pattern, "prefix_missing", &state, &Pending),
        Validation::Unknown
    );
    assert_eq!(
        scalar_validation(&ir, pattern, "different_missing", &state, &Pending),
        Validation::Invalid
    );
}
