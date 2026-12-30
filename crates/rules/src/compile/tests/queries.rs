use super::*;

#[test]
fn conditional_scope_requires_a_boolean_sibling_and_a_distinct_valid_register() {
    let messages = run(&[(
        "core.json",
        r#"{
          "scopes":{"types":["a"],"registers":{"origin":{"role":"root"}}},
          "schemas":{"s":{"fields":{
            "mode":{"value":"int","card":"0..1"},
            "weights":{"body":"self","card":"0..1","scope":{
              "set":{"origin":"a"},
              "set_by_bool":{"field":"mode","register":"origin","yes":"a","no":"b"}
            }}
          }}}
        }"#,
    )]);
    for suffix in ["field", "register", "no"] {
        assert!(
            messages
                .iter()
                .any(|d| d.code == DiagnosticCode::ScopeReferenceError
                    && d.pointer.ends_with(&format!("set_by_bool/{suffix}"))),
            "{messages:?}"
        );
    }
}

#[test]
fn queries_resolve_schema_scope_and_reachability() {
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "scopes": { "types": ["country"] },
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": {
                "root": { "fields": { "selected": { "value": "keysof<source,scope_accepts=country,shape=scalar,value_kind_any=(int|float|bool),capability=exportable>" } } },
                "source": { "fields": { "value": { "value": "int" } } }
            }
        }"#,
    )]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let diagnostics = run(&[(
        "query.json",
        r#"{
            "schemas": { "root": { "items": "keysof<missing,scope_accepts=unknown>" } }
        }"#,
    )]);
    assert!(diagnostics.iter().any(|diagnostic| diagnostic.code
        == DiagnosticCode::UndefinedReference
        && diagnostic.message.contains("missing")));
    assert!(diagnostics.iter().any(|diagnostic| diagnostic.code
        == DiagnosticCode::ScopeReferenceError
        && diagnostic.message.contains("unknown")));
}

#[test]
fn queries_validate_dependent_siblings_in_fields_patterns_and_items() {
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": {
                "root": {
                    "include": ["selector"],
                    "fields": { "value": { "value": "valuesof<source,key=sibling<on_trigger>>" } },
                    "patterns": [{ "key": "valuesof<source,key=sibling<on_trigger>>", "value": "scalar" }],
                    "items": "valuesof<source,key=sibling<ON_TRIGGER>>"
                },
                "source": { "fields": { "value": { "value": "int" } } }
            },
            "mixins": { "selector": { "fields": { "on_trigger": { "value": "keysof<source>" } } } }
        }"#,
    )]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn queries_reject_undeclared_or_out_of_context_siblings() {
    for schema in [
        r#"{ "fields": { "value": { "value": "valuesof<source,key=sibling<missing>>" } } }"#,
        r#"{ "items": "valuesof<source,key=sibling<missing>>" }"#,
        r#"{ "list": "valuesof<source,key=sibling<missing>>" }"#,
        r#"{ "patterns": [{"key": "valuesof<source,key=sibling<missing>>", "value": "scalar"}] }"#,
        r#"{ "fields": { "on_trigger": { "value": "scalar" }, "value": { "list": "valuesof<source,key=sibling<on_trigger>>" } } }"#,
    ] {
        let json = format!(
            r#"{{ "schemas": {{ "root": {schema}, "source": {{ "fields": {{ "value": {{ "value": "int" }} }} }} }} }}"#
        );
        let diagnostics = run(&[("query.json", &json)]);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error
                    && diagnostic.message.contains("sibling")),
            "{schema}: {diagnostics:?}"
        );
    }
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": { "value": "valuesof<source,key=sibling<missing>>" } } },
            "schemas": { "source": { "fields": { "value": { "value": "int" } } } }
        }"#,
    )]);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error
                && diagnostic.message.contains("sibling")),
        "{diagnostics:?}"
    );
}

#[test]
fn queries_validate_mixin_siblings_in_each_including_schema() {
    let json = r#"{
            "schemas": {
                "good": { "include": ["dependent"], "fields": { "selector": { "value": "scalar" } } },
                "bad": { "include": ["dependent"] },
                "source": { "fields": { "value": { "value": "int" } } }
            },
            "mixins": { "dependent": { "fields": { "value": { "value": "valuesof<source,key=sibling<selector>>" } } } }
        }"#;
    let diagnostics = run(&[("query.json", json)]);
    assert!(
        diagnostics.iter().any(
            |diagnostic| diagnostic.code == DiagnosticCode::UndefinedReference
                && diagnostic.message.contains("selector")
        ),
        "{diagnostics:?}"
    );
    let valid = json.replace("\"bad\": { \"include\": [\"dependent\"] },", "");
    let diagnostics = run(&[("query.json", &valid)]);
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error),
        "{diagnostics:?}"
    );
}

#[test]
fn queries_in_template_holes_are_validated() {
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "schemas": { "root": { "fields": { "value": { "value": "'prefix_{keysof<missing>}'" } } } }
        }"#,
    )]);
    assert!(
        diagnostics.iter().any(
            |diagnostic| diagnostic.code == DiagnosticCode::UndefinedReference
                && diagnostic.message.contains("missing")
        ),
        "{diagnostics:?}"
    );
}

#[test]
fn queries_allow_non_dependent_self_schema_projection() {
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": { "root": { "fields": { "value": { "value": "keysof<root>" }, "nested": { "body": "self" } } } }
        }"#,
    )]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn queries_reject_value_projection_dependency_cycles() {
    for schemas in [
        r#"{ "root": { "fields": { "value": { "value": "valuesof<root,key=value>" } } } }"#,
        r#"{
                "root": { "fields": { "value": { "value": "valuesof<other,key=value>" } } },
                "other": { "fields": { "value": { "value": "valuesof<root,key=value>" } } }
            }"#,
        r#"{ "root": { "patterns": [{ "key": "keysof<root>", "value": "scalar" }] } }"#,
    ] {
        let json = format!(r#"{{ "schemas": {schemas} }}"#);
        let diagnostics = run(&[("query.json", &json)]);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error
                    && diagnostic.message.contains("cycl")),
            "{schemas}: {diagnostics:?}"
        );
    }
}

#[test]
fn queries_do_not_treat_unselected_values_as_dependencies() {
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": { "root": { "fields": {
                "selected": { "value": "int" },
                "value": { "value": "valuesof<root,key=selected>" },
                "nested": { "body": "self" }
            } } }
        }"#,
    )]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn queries_do_not_depend_on_filtered_out_key_matchers() {
    let diagnostics = run(&[(
        "query.json",
        r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": { "root": {
                "fields": { "value": { "value": "int" } },
                "patterns": [{ "key": "keysof<root,shape=scalar>", "body": "self" }]
            } }
        }"#,
    )]);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}
