use super::*;

#[test]
fn block_forms_reject_missing_targets_invalid_bounds_and_empty_branches() {
    let diagnostics = run(&[(
        "forms.json",
        r#"{
            "files": {"test": {"path":"test", "root":"s"}},
            "schemas": {"s": {
                "fields": {"x": {"value":"int", "card":"0..1"}},
                "patterns": [{"key":"scalar", "value":"int", "card":"0..1"}],
                "forms": [
                    {"fields":{"missing":"1"}},
                    {"patterns":{"1":"1"}},
                    {"fields":{"x":"2..1"}},
                    {}
                ]
            }}
        }"#,
    )]);
    let errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 4, "{diagnostics:#?}");
    assert!(
        errors
            .iter()
            .all(|diagnostic| diagnostic.code == DiagnosticCode::Parse
                && diagnostic.pointer.starts_with("/schemas/s/forms/"))
    );
}

#[test]
fn reader_roles_require_unambiguous_compatible_inputs() {
    let source = serde_json::json!({
        "files":{"test":{"path":"test","root":"s"}},
        "types":{"var":{}},
        "enums":{"modes":["many","once"], "aliases":["target","output"],"stats":["x","y"]},
        "schemas":{"s":{
            "fields":{
                "flag":{"card":"0..1","value":"bool"},
                "less":{"card":"0..1","value":"bool"},
                "mode":{"card":"0..1","value":"enum<modes>"},
                "amount":{"card":"0..1","value":"int","repeat":"last"},
                "base":{"card":"0..*","value":"float","repeat":"last"},
                "fixed":{"card":"0..*","value":"float","repeat":"last","decimal_places":3},
                "initial":{"card":"0..1","value":"int","repeat":"last","default":"1"},
                "many":[{"card":"1","value":"bool"},{"card":"1","body":"s"}],
                "name":{"card":"0..2","value":"def<var>","repeat_as_reference":true},
                "untyped":{"card":"1","value":"enum<stats> | decimal | 'extra:{scalar}'"},
                "stat":{"card":"1","value":"enum<stats> | decimal | 'extra:{scalar}'","decimal_places":3}
            },
            "patterns":[{"key":"def<var>","value":"int","card":"1"},{"key":"enum<aliases>","value":"def<var>","card":"1"}]
        }}
    });
    for (reader, role) in [
        (
            serde_json::json!({"kind":"base_value","value":"flag","multiples":[{"field":"amount","multiplier":1}]}),
            "value",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[]}),
            "multiples",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"BASE","multiplier":1}]}),
            "multiples",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":0}]}),
            "multiples",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"amount","multiples":[{"field":"base","multiplier":1}]}),
            "multiples",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"initial","multiplier":1}]}),
            "multiples",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":1}],"unit":" "}),
            "unit",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":1}],"fixed_point":{"min":0,"max":10,"fallback":1}}),
            "fixed_point",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"fixed","multiples":[{"field":"amount","multiplier":1}],"fixed_point":{"min":0,"max":10,"fallback":-1}}),
            "fixed_point",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"fixed","multiples":[{"field":"amount","multiplier":1}],"fixed_point":{"min":0,"max":2147484,"fallback":0}}),
            "fixed_point",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"missing"}),
            "post_multiplier",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"AMOUNT"}),
            "post_multiplier",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"flag"}),
            "post_multiplier",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"fixed"}),
            "value",
        ),
        (
            serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"base","fixed_point":{"min":0,"max":10,"fallback":1}}),
            "fixed_point",
        ),
        (
            serde_json::json!({"kind":"threshold","value":"missing","use_alternative":"flag","alternative":"limit","less_than":"less"}),
            "value",
        ),
        (
            serde_json::json!({"kind":"threshold","value":"amount","use_alternative":"flag","alternative":"limit","less_than":"FLAG"}),
            "less_than",
        ),
        (
            serde_json::json!({"kind":"threshold","value":"amount","use_alternative":"many","alternative":"limit","less_than":"less"}),
            "use_alternative",
        ),
        (
            serde_json::json!({"kind":"threshold","value":"amount","use_alternative":"mode","alternative":"limit","less_than":"less"}),
            "use_alternative",
        ),
        (
            serde_json::json!({"kind":"operand","name":"name","value":"amount","shorthand":2,"scopes":[]}),
            "shorthand",
        ),
        (
            serde_json::json!({"kind":"operand","name":"flag","value":"amount","shorthand":0,"scopes":[]}),
            "name",
        ),
        (
            serde_json::json!({"kind":"operand","name":"name","value":"amount","shorthand":0,"scopes":["HERE","here"]}),
            "scopes",
        ),
        (
            serde_json::json!({"kind":"operand","name":"name","value":"amount","shorthand":0,"scopes":[]}),
            "shorthand",
        ),
        (
            serde_json::json!({"kind":"sample","entry":"s","amount":"amount","mode":"mode","distinct":"once","repeating":"unknown","fallback":"one"}),
            "mode",
        ),
        (
            serde_json::json!({"kind":"export","target":1,"value":"stat","primary":"flag","secondary":"less","retained_prefix":"extra:","unary":["x"],"binary":["x"]}),
            "binary",
        ),
        (
            serde_json::json!({"kind":"export","target":1,"value":"stat","primary":"flag","secondary":"less","retained_prefix":"other:","unary":[],"binary":[]}),
            "retained_prefix",
        ),
        (
            serde_json::json!({"kind":"export","target":1,"value":"untyped","primary":"flag","secondary":"less","retained_prefix":"extra:","unary":[],"binary":[]}),
            "value",
        ),
    ] {
        let mut case = source.clone();
        case["schemas"]["s"]["reader"] = reader;
        let ds = run(&[("reader.json", &case.to_string())]);
        assert!(
            ds.iter().any(|d| d.severity == Severity::Error
                && d.pointer == format!("/schemas/s/reader/{role}")),
            "{ds:?}"
        );
    }
}

#[test]
fn auto_radix_requires_numbers_and_rejects_lossy_defaults() {
    let ds = run(&[(
        "radix.json",
        r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "schemas":{"s":{"fields":{
                "int_ok":{"value":"int","card":"1","auto_radix":true,"default":"007"},
                "float_ok":{"value":"float","card":"1","auto_radix":true,"default":"0.08"},
                "wrong_type":{"value":"bool","auto_radix":true},
                "octal":{"value":"int","card":"1","auto_radix":true,"default":"010"},
                "missing":{"value":"float","card":"1","auto_radix":true,"default":".5"}
            }}}
        }"#,
    )]);
    assert_eq!(errors(&ds).len(), 3, "{ds:?}");
    for pointer in ["wrong_type/auto_radix", "octal/default", "missing/default"] {
        assert!(ds.iter().any(|d| d.pointer.ends_with(pointer)), "{ds:?}");
    }
}

#[test]
fn defaults_must_survive_decimal_conversion() {
    let ds = run(&[(
        "defaults.json",
        r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "schemas":{"s":{"fields":{
                "exact":{"value":"float","card":"1","decimal_places":0,"default":"30.0"},
                "loss":{"value":"float","card":"1","decimal_places":0,"default":"30.5"},
                "exp":{"value":"float","card":"1","decimal_places":3,"default":"1e2"}
            }}}
        }"#,
    )]);
    assert_eq!(errors(&ds).len(), 2, "{ds:?}");
    for name in ["loss", "exp"] {
        assert!(
            ds.iter()
                .any(|d| d.pointer == format!("/schemas/s/fields/{name}/default")
                    && d.message.contains("exactly representable"))
        );
    }
}

#[test]
fn defaults_check_closed_domains_and_point_at_the_declaration() {
    let diagnostics = run(&[
        (
            "defaults.json",
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "types":{"var":{}},
            "schemas":{"s":{"fields":{
                "flag":{"value":"bool","card":"1","default":"true"},
                "mode":{"value":"enum<mode>","card":"1","default":"a"},
                "low":{"value":"int[1..]","card":"1","default":"0"},
                "num":{"value":"float[..5]","card":"1","default":"5.1"},
                "dec":{"value":"decimal","card":"1","default":"1e3"},
                "name":{"value":"def<var>","card":"1","default":"a"},
                "ref":{"value":"ref<var>","card":"1","default":"x"},
                "hole":{"value":"bool","card":"1","default":"$ARG$"},
                "child":{"body":"s","card":"1","default":"0"},
                "mixed":[{"value":"bool","card":"1","default":"yes"},{"body":"s","card":"1"}],
                "literal":{"value":"'ok'","card":"0..1","default":"OK"},
                "bounded":{"value":"decimal[-1..1]","card":"1","default":"-1.0"},
                "integer":{"value":"int[0..5]","card":"1","default":"5"},
                "good":{"value":"enum<mode>","card":"1","default":"A"}
            },"patterns":[{"key":"scalar","value":"int","card":"0..*","default":"1"}]}}
        }"#,
        ),
        (
            "later.json",
            r#"{"enums":{"mode":{"case_sensitive":true,"members":["A","B"]}}}"#,
        ),
    ]);
    for name in [
        "flag", "mode", "low", "num", "dec", "name", "ref", "hole", "child", "mixed/0",
    ] {
        assert!(
            diagnostics.iter().any(|d| d.severity == Severity::Error
                && d.pointer == format!("/schemas/s/fields/{name}/default")),
            "{diagnostics:#?}"
        );
    }
    assert!(
        diagnostics
            .iter()
            .any(|d| d.pointer == "/schemas/s/patterns/0/default")
    );
    assert_eq!(errors(&diagnostics).len(), 11, "{diagnostics:#?}");
}

#[test]
fn repeat_rejects_ambiguous_targets_and_impossible_counts() {
    let diagnostics = run(&[(
        "repeat.json",
        r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "types":{"var":{}},
            "schemas":{"s":{
                "fields":{
                    "node":{"body":"s","card":"0..1","repeat":"first"},
                    "mixed":[{"value":"bool","card":"0..1","repeat":"first"},{"body":"s","card":"0..1"}],
                    "which":{"value":"def<var>","card":"0..2","repeat":"last","repeat_as_reference":true},
                    "flag":{"value":"bool","card":"0..2","repeat":"last"}
                },
                "patterns":[{"key":"scalar","value":"int","card":"0..*","repeat":"last"}],
                "forms":[{"fields":{"flag":"3"},"values":{"flag":"yes"}}]
            }}
        }"#,
    )]);
    for path in [
        "fields/node/repeat",
        "fields/mixed/0/repeat",
        "fields/which/repeat",
        "patterns/0/repeat",
        "forms/0/values/flag",
    ] {
        assert!(
                diagnostics
                    .iter()
                    .any(|d| d.pointer == format!("/schemas/s/{path}")
                        && d.severity == Severity::Error),
                "{diagnostics:#?}"
            );
    }
}

#[test]
fn form_values_reject_invalid_targets_literals_and_bounds() {
    let diagnostics = run(&[(
        "forms.json",
        r#"{
          "files":{"test":{"path":"test","root":"s"}},
          "enums":{"mode":{"case_sensitive":true,"members":["A","B"]}},
          "schemas":{"s":{
            "fields":{"flag":{"value":"bool","card":"0..1"},"mode":{"value":"enum<mode>","card":"1"},
              "many":{"value":"bool","card":"0..*"},"child":{"body":"s","card":"0..1"},
              "mixed":[{"value":"bool","card":"0..1"},{"body":"s","card":"0..1"}]},
            "forms":[{"values":{"missing":"yes"}},{"values":{"flag":"maybe"}},
              {"values":{"mode":"a"}},{"values":{"many":"no"}},{"values":{"child":"ok"}},
              {"values":{"mixed":"yes"}},{"values":{"FLAG":"no"},"fields":{"flag":"0"}},
              {"values":{"flag":"no","FLAG":"yes"}}]
          }}
        }"#,
    )]);
    for index in 0..8 {
        assert!(
            diagnostics.iter().any(|d| d.severity == Severity::Error
                && d.pointer
                    .starts_with(&format!("/schemas/s/forms/{index}/values/"))),
            "{diagnostics:#?}"
        );
    }
}

#[test]
fn block_forms_resolve_case_insensitive_included_fields() {
    let diagnostics = run(&[(
        "forms.json",
        r#"{
            "files": {"test": {"path":"test", "root":"s"}},
            "schemas": {"s": {"include":["shared"], "forms":[{"fields":{"X":"1"}}]}},
            "mixins": {"shared": {"fields":{"x":{"value":"int","card":"0..1"}}}}
        }"#,
    )]);
    assert!(errors(&diagnostics).is_empty(), "{diagnostics:#?}");
}

#[test]
fn repeated_concrete_calls_share_one_instance_for_the_cap() {
    let fields = (0..100)
        .map(|index| format!("\"f{index}\": {{\"body\": \"boxed<scalar>\"}}"))
        .collect::<Vec<_>>()
        .join(",");
    let source = format!(
        r#"{{"files":{{"test":{{"path":"x","ext":"txt","root":"root"}}}},"schemas":{{"root":{{"fields":{{{fields}}}}},"boxed<S>":{{"fields":{{"value":{{"value":"$S"}}}}}}}}}}"#
    );
    let diagnostics = run(&[("core.json", &source)]);
    assert!(errors(&diagnostics).is_empty(), "{diagnostics:?}");
}
