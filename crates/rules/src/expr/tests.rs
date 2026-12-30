use super::*;

fn alts(source: &str) -> Expr {
    parse(source).expect("parses")
}

fn one(source: &str) -> Primary {
    let expression = alts(source);
    assert_eq!(
        expression.alternatives.len(),
        1,
        "{source} is one alternative"
    );
    expression.alternatives.into_iter().next().expect("one")
}

fn error(source: &str) -> ParseError {
    parse(source).expect_err("fails")
}

#[test]
fn scalar_primaries_parse() {
    assert_eq!(
        one("scalar"),
        Primary::Scalar {
            kind: ScalarKind::Scalar,
            range: None
        }
    );
    assert_eq!(
        one("bool"),
        Primary::Scalar {
            kind: ScalarKind::Bool,
            range: None
        }
    );
    assert_eq!(
        one("date"),
        Primary::Scalar {
            kind: ScalarKind::Date,
            range: None
        }
    );
    assert_eq!(
        one("loc"),
        Primary::Scalar {
            kind: ScalarKind::Loc,
            range: None
        }
    );
    assert_eq!(
        one("link"),
        Primary::Scalar {
            kind: ScalarKind::Link,
            range: None
        }
    );
    assert!(parse("opaque").is_err());
}

/// The legacy template parameter's `strip_prefix` is spelled on the hole.
#[test]
fn template_holes_may_strip_a_member_affix() {
    assert_eq!(
        one("ref<estate strip_prefix estate_>"),
        Primary::Ref(Argument::Stripped {
            segments: vec![Segment::Name("estate".to_owned())],
            strip_prefix: "estate_".to_owned(),
        })
    );
    assert_eq!(
        one("'{ref<estate strip_prefix estate_>}_loyalty_modifier'"),
        Primary::Literal(vec![
            LiteralPart::Hole(Expr {
                alternatives: vec![Primary::Ref(Argument::Stripped {
                    segments: vec![Segment::Name("estate".to_owned())],
                    strip_prefix: "estate_".to_owned(),
                })],
            }),
            LiteralPart::Text("_loyalty_modifier".to_owned()),
        ])
    );
}

#[test]
fn numeric_ranges_parse_with_open_bounds() {
    assert_eq!(
        one("int[1..10]"),
        Primary::Scalar {
            kind: ScalarKind::Int,
            range: Some(Range {
                min: Some(Number(1.0)),
                max: Some(Number(10.0))
            }),
        }
    );
    assert_eq!(
        one("float[0..]"),
        Primary::Scalar {
            kind: ScalarKind::Float,
            range: Some(Range {
                min: Some(Number(0.0)),
                max: None
            }),
        }
    );
    assert_eq!(
        one("int[..5]"),
        Primary::Scalar {
            kind: ScalarKind::Int,
            range: Some(Range {
                min: None,
                max: Some(Number(5.0))
            }),
        }
    );
    assert_eq!(
        one("int[-6..-1]"),
        Primary::Scalar {
            kind: ScalarKind::Int,
            range: Some(Range {
                min: Some(Number(-6.0)),
                max: Some(Number(-1.0))
            }),
        }
    );
}

#[test]
fn ctor_arguments_parse() {
    assert_eq!(
        one("ref<event>"),
        Primary::Ref(Argument::Path(vec![Segment::Name("event".to_owned())]))
    );
    assert_eq!(
        one("ref<event.country>"),
        Primary::Ref(Argument::Path(vec![
            Segment::Name("event".to_owned()),
            Segment::Name("country".to_owned()),
        ]))
    );
    assert_eq!(
        one("ref<event.$S>"),
        Primary::Ref(Argument::Path(vec![
            Segment::Name("event".to_owned()),
            Segment::Param(Param {
                name: "S".to_owned(),
            }),
        ]))
    );
    assert!(parse("ref<impl ModifierSource>").is_err());
    assert_eq!(
        one("def<country_flag>"),
        Primary::Def(Argument::Path(vec![Segment::Name(
            "country_flag".to_owned()
        )]))
    );
    assert_eq!(
        one("enum<country_tags>"),
        Primary::Enum(Argument::Path(vec![Segment::Name(
            "country_tags".to_owned()
        )]))
    );
    assert_eq!(
        one("scope<any>"),
        Primary::Scope(Argument::Path(vec![Segment::Name("any".to_owned())]))
    );
}

#[test]
fn quoted_constructor_is_rejected_with_consumption_guidance() {
    assert!(
        parse("quoted<trigger>")
            .unwrap_err()
            .message
            .contains("only by Templates")
    );
}

#[test]
fn path_categories_parse() {
    assert_eq!(one("path"), Primary::Path { category: None });
    assert_eq!(
        one("path<gfx>"),
        Primary::Path {
            category: Some("gfx".to_owned())
        }
    );
}

#[test]
fn parameter_arguments_parse() {
    assert_eq!(
        one("ref<$S>"),
        Primary::Ref(Argument::Path(vec![Segment::Param(Param {
            name: "S".to_owned(),
        })]))
    );
}

#[test]
fn literals_split_into_text_and_holes() {
    assert_eq!(
        one("'yes'"),
        Primary::Literal(vec![LiteralPart::Text("yes".to_owned())])
    );
    assert_eq!(one("''"), Primary::Literal(Vec::new()));
    assert_eq!(
        one("'monthly_{ref<government_mechanic_power>}'"),
        Primary::Literal(vec![
            LiteralPart::Text("monthly_".to_owned()),
            LiteralPart::Hole(Expr {
                alternatives: vec![Primary::Ref(Argument::Path(vec![Segment::Name(
                    "government_mechanic_power".to_owned(),
                )]))],
            }),
        ])
    );
}

#[test]
fn literal_escapes_and_nested_literals() {
    assert_eq!(
        one(r"'it\'s \{fine\} \\ here'"),
        Primary::Literal(vec![LiteralPart::Text("it's {fine} \\ here".to_owned())])
    );
    assert_eq!(
        one("'outer_{'inner_{ref<x>}'}'"),
        Primary::Literal(vec![
            LiteralPart::Text("outer_".to_owned()),
            LiteralPart::Hole(Expr {
                alternatives: vec![Primary::Literal(vec![
                    LiteralPart::Text("inner_".to_owned()),
                    LiteralPart::Hole(Expr {
                        alternatives: vec![Primary::Ref(Argument::Path(vec![Segment::Name(
                            "x".to_owned(),
                        )]))],
                    }),
                ])],
            }),
        ])
    );
}

#[test]
fn unions_keep_written_order() {
    let expression = alts("scalar | '0' | int[1..]");
    assert_eq!(expression.alternatives.len(), 3);
    assert_eq!(
        expression.alternatives[0],
        Primary::Scalar {
            kind: ScalarKind::Scalar,
            range: None
        }
    );
    assert_eq!(
        expression.alternatives[1],
        Primary::Literal(vec![LiteralPart::Text("0".to_owned())])
    );
}

#[test]
fn whitespace_between_tokens_is_insignificant() {
    assert_eq!(one("int[ 1 .. 10 ]"), one("int[1..10]"));
    assert_eq!(one("ref< event . country >"), one("ref<event.country>"));
    assert_eq!(alts("scalar | bool"), alts("scalar|bool"));
}

#[test]
fn errors_report_expression_columns() {
    let failure = error("it");
    assert_eq!(failure.column, 1);
    assert!(
        failure.message.contains("unknown type expression `it`"),
        "{failure}"
    );

    let failure = error("scalar | | bool");
    assert_eq!(failure.column, 10);
    assert!(
        failure.message.contains("expected a type expression"),
        "{failure}"
    );

    let failure = error("ref<event");
    assert_eq!(failure.column, 10);
    assert!(failure.message.contains("expected `>`"), "{failure}");

    let failure = error("int[1..10] oops");
    assert_eq!(failure.column, 12);
    assert!(
        failure.message.contains("unexpected trailing input"),
        "{failure}"
    );
}

#[test]
fn range_misuse_reports_columns() {
    let failure = error("bool[0..1]");
    assert_eq!(failure.column, 5);
    assert!(
        failure
            .message
            .contains("only allowed on `int`, `float` and `decimal`"),
        "{failure}"
    );

    let failure = error("int[1.5..2]");
    assert_eq!(failure.column, 5);
    assert!(failure.message.contains("whole numbers"), "{failure}");

    let failure = error("int[5..1]");
    assert_eq!(failure.column, 4);
    assert!(failure.message.contains("exceeds upper bound"), "{failure}");

    let failure = error("int[1...5]");
    assert_eq!(failure.column, 8);
    assert!(failure.message.contains("expected `]`"), "{failure}");
}

#[test]
fn literal_errors_report_the_opening_quote() {
    let failure = error("'unterminated");
    assert_eq!(failure.column, 1);
    assert!(
        failure.message.contains("unterminated literal"),
        "{failure}"
    );

    let failure = error("'bad \\q'");
    assert_eq!(failure.column, 6);
    assert!(failure.message.contains("invalid escape"), "{failure}");

    let failure = error("'empty_{}'");
    assert_eq!(failure.column, 9);
    assert!(
        failure.message.contains("expected a type expression"),
        "{failure}"
    );

    let failure = error("'unclosed_{ref<x>'");
    assert_eq!(failure.column, 18);
    assert!(failure.message.contains("expected `}`"), "{failure}");
}

#[test]
fn formal_parameters_parse_and_attributes_are_rejected() {
    assert_eq!(
        one("$S"),
        Primary::Param(Param {
            name: "S".to_owned()
        })
    );
    assert_eq!(
        one("ref<event.$S>"),
        Primary::Ref(Argument::Path(vec![
            Segment::Name("event".to_owned()),
            Segment::Param(Param {
                name: "S".to_owned()
            })
        ]))
    );
    for removed in ["$key.scope", "$S.scope", "ref<impl ModifierSource>"] {
        assert!(parse(removed).is_err(), "{removed}");
    }
}

#[test]
fn parameter_errors_report_columns() {
    let failure = error("$");
    assert_eq!(failure.column, 2);
    assert!(
        failure.message.contains("expected an identifier"),
        "{failure}"
    );

    let failure = error("$key.");
    assert_eq!(failure.column, 5);
    assert!(
        failure
            .message
            .contains("parameter attributes are not supported"),
        "{failure}"
    );
}

#[test]
fn link_key_templates_parse_without_quotes() {
    assert_eq!(
        parse_template("event_target:{ref<event_target>}").expect("parses"),
        vec![
            LiteralPart::Text("event_target:".to_owned()),
            LiteralPart::Hole(Expr {
                alternatives: vec![Primary::Ref(Argument::Path(vec![Segment::Name(
                    "event_target".to_owned(),
                )]))],
            }),
        ]
    );
    assert_eq!(
        parse_template("owner").expect("parses"),
        vec![LiteralPart::Text("owner".to_owned())]
    );
}
#[test]
fn schema_field_queries_parse() {
    assert_eq!(
        one("keysof<source>"),
        Primary::Query(FieldQuery {
            schema: "source".into(),
            projection: QueryProjection::Keys,
            selector: None,
            scope_accepts: None,
            exact_case: false,
            shape: None,
            value_kind_any: vec![],
            capability: None,
            call_args_none: false,
        })
    );
    let Primary::Query(query) = one(
        "keysof<source, scope_accepts=country, shape=scalar, value_kind_any=(int|float|bool), capability=exportable, call_args=none>",
    ) else {
        panic!("query");
    };
    assert_eq!(query.scope_accepts.as_deref(), Some("country"));
    assert_eq!(query.shape, Some(QueryShape::Scalar));
    assert_eq!(
        query.value_kind_any,
        vec![
            QueryValueKind::Int,
            QueryValueKind::Float,
            QueryValueKind::Bool
        ]
    );
    assert_eq!(query.capability.as_deref(), Some("exportable"));
    assert!(query.call_args_none);
}

#[test]
fn query_literal_and_sibling_selectors_parse() {
    for (source, expected) in [
        (
            "valuesof<source,key=selected>",
            QuerySelector::Literal("selected".into()),
        ),
        (
            "valuesof<source,key='selected.key'>",
            QuerySelector::Literal("selected.key".into()),
        ),
        (
            "valuesof<source,key=sibling<on_trigger>,shape=scalar>",
            QuerySelector::Sibling("on_trigger".into()),
        ),
    ] {
        let Primary::Query(query) = one(source) else {
            panic!("query");
        };
        assert_eq!(query.projection, QueryProjection::Values);
        assert_eq!(query.selector, Some(expected));
    }
    assert_eq!(
        alts("keysof<source> | valuesof<source,key='yes'>")
            .alternatives
            .len(),
        2
    );
    assert!(matches!(
        one("'prefix_{keysof<source>}'"),
        Primary::Literal(_)
    ));
}

#[test]
fn malformed_query_filters_are_errors() {
    for source in [
        "valuesof<source>",
        "valuesof<source,key=x,shape=block>",
        "keysof<source,unknown=true>",
        "keysof<source,shape=scalar,shape=block>",
        "keysof<source,scope_accepts=country,scope_accepts=province>",
        "valuesof<source,key=a,key=b>",
        "keysof<source,capability=exportable,capability=exportable>",
        "keysof<source,value_kind_any=(int),value_kind_any=(bool)>",
        "keysof<source,shape=number>",
        "keysof<source,call_args=none>",
        "keysof<source,shape=block,call_args=none>",
        "keysof<source,shape=scalar,call_args=all>",
        "keysof<source,shape=scalar,call_args=none,call_args=none>",
        "keysof<source,value_kind_any=(number)>",
        "keysof<source,value_kind_any=(int|date)>",
        "keysof<source,value_kind_any=()>",
        "keysof<source,value_kind_any=int>",
        "keysof<source,value_kind_any=(int|)>",
        "valuesof<source,key=sibling<>>",
        "valuesof<source,key='a_{int}'>",
        "keysof<source,>",
        "keysof<source,shape=scalar",
        "sibling<selected>",
    ] {
        assert!(parse(source).is_err(), "{source}");
    }
}
