use super::*;

#[test]
fn parameter_notes_check_script_identity_names_and_schema_links() {
    let ds = run(&[(
        "parameters.json",
        r#"{"types":{"script":{"parameter_docs":{
                "foo":{"Name":"Valid."}, "FOO":{"kind":"Also a note."},
                "empty":{}, "blank":{"arg":" "}, "broken":"missing", "invalid":"self"
            }}}}"#,
    )]);
    for (name, code) in [
        ("foo", DiagnosticCode::DuplicateName),
        ("empty", DiagnosticCode::Parse),
        ("blank/arg", DiagnosticCode::Parse),
        ("broken", DiagnosticCode::UndefinedReference),
        ("invalid", DiagnosticCode::Parse),
    ] {
        assert!(
            ds.iter()
                .any(|d| d.code == code
                    && d.pointer == format!("/types/script/parameter_docs/{name}")),
            "{ds:#?}"
        );
    }
}

#[test]
fn duplicate_names_are_rejected() {
    let diagnostics = run(&[
        (
            "one.json",
            r#"{ "schemas": { "s": { "fields": { "a": { "value": "bool" } } } } }"#,
        ),
        (
            "two.json",
            r#"{ "schemas": { "s": { "fields": { "b": { "value": "bool" } } } } }"#,
        ),
    ]);
    assert_eq!(errors(&diagnostics), vec![DiagnosticCode::DuplicateName]);
}

#[test]
fn aliases_participate_in_unreachable_overload_checks() {
    let diagnostics = run(&[
        (
            "aliases.json",
            r#"{"aliases": {"base": "int | 'a'", "choice": "alias<BASE> | 'b'"}}"#,
        ),
        (
            "rules.json",
            r#"{
                "schemas": {"test": {"fields": {"a": [
                    {"value": "alias<choice>", "card": "0..1"},
                    {"value": "int | 'a' | 'b'", "card": "0..1"}
                ]}}}
            }"#,
        ),
    ]);
    assert_eq!(
        errors(&diagnostics),
        vec![DiagnosticCode::UnreachableOverload]
    );
}

#[test]
fn invalid_aliases_report_declarations_and_uses() {
    let diagnostics = run(&[
        (
            "aliases.json",
            r#"{"aliases": {"a": "alias<b>", "b": "'prefix:{alias<a>}'", "c": "alias<missing>"}}"#,
        ),
        (
            "rules.json",
            r#"{
                "aliases": {"A": "int"},
                "schemas": {"test": {"list": "alias<unknown>"}}
            }"#,
        ),
    ]);
    let diagnostics: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| {
            (
                diagnostic.file.as_str(),
                diagnostic.pointer.as_str(),
                diagnostic.code,
            )
        })
        .collect();
    assert_eq!(
        diagnostics,
        [
            ("aliases.json", "/aliases/b", DiagnosticCode::Parse),
            (
                "aliases.json",
                "/aliases/c",
                DiagnosticCode::UndefinedReference
            ),
            ("rules.json", "/aliases/A", DiagnosticCode::DuplicateName),
            (
                "rules.json",
                "/schemas/test/list",
                DiagnosticCode::UndefinedReference
            ),
        ]
    );
}

#[test]
fn undefined_references_are_errors() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "events_file" } },
              "schemas": {
                "events_file": { "include": ["missing_mixin"], "fields": {
                  "a": { "value": "ref<missing_type> | enum<missing_enum>" },
                  "b": { "body": "missing_schema" },
                  "c": { "def": { "type": "known.missing_subtype" }, "value": "scalar" }
                }},
                "known": { "fields": { "z": { "value": "bool" } } }
              },
              "types": { "known": {"impl":{"MissingTrait":{}}} }
            }"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![
            DiagnosticCode::UndefinedReference,
            DiagnosticCode::UndefinedReference,
            DiagnosticCode::UndefinedReference,
            DiagnosticCode::UndefinedReference,
            DiagnosticCode::UndefinedReference,
            DiagnosticCode::UndefinedReference,
        ],
        "{diagnostics:?}"
    );
}

#[test]
fn unused_definitions_warn() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "root_schema" } },
              "schemas": {
                "root_schema": { "fields": { "a": { "value": "bool" } } },
                "orphan": { "fields": { "b": { "value": "bool" } } }
              },
              "mixins": { "unused_mixin": { "fields": { "c": { "value": "bool" } } } },
              "types": { "unused_type": {} },
              "enums": { "unused_enum": ["x"] },
              "traits": { "UnusedTrait": {} }
            }"#,
    )]);
    let warnings = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Warning)
        .map(|diagnostic| diagnostic.message.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        warnings,
        vec![
            "enum `unused_enum` is never referenced",
            "mixin `unused_mixin` is never included",
            "schema `orphan` is never referenced",
            "trait `UnusedTrait` is never implemented",
            "type `unused_type` is never referenced",
        ],
        "{diagnostics:?}"
    );
    assert_eq!(errors(&diagnostics), Vec::new());
}

#[test]
fn include_conflicts_require_explicit_override() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "mixins": {
                "one":   { "fields": { "shared": { "value": "bool" } } },
                "two":   { "fields": { "shared": { "value": "bool" } } },
                "other": { "fields": { "taken": { "value": "bool" } } }
              },
              "schemas": {
                "bad":  { "include": ["one", "two", "other"],
                          "fields": { "taken": { "value": "bool" } } },
                "good": { "include": ["other"], "fields": {
                  "taken": { "value": "bool", "override": true }
                }}
              }
            }"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![
            DiagnosticCode::IncludeConflict,
            DiagnosticCode::IncludeConflict,
        ],
        "{diagnostics:?}"
    );
}

#[test]
fn unreachable_overloads_and_covered_patterns_are_errors() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "schemas": {
                "s": {
                  "fields": {
                    "a": [ { "value": "loc" }, { "value": "loc" }, { "value": "bool" } ]
                  },
                  "patterns": [
                    { "key": "'x'", "value": "loc" },
                    { "key": "'x'", "value": "loc" },
                    { "key": "'y'", "value": "loc" }
                  ]
                }
              }
            }"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![
            DiagnosticCode::UnreachableOverload,
            DiagnosticCode::UnreachableOverload,
        ],
        "{diagnostics:?}"
    );
}

#[test]
fn parameter_positions_and_names_are_checked() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "schemas": {
                "free": {
                  "fields": {
                    "a": { "value": "$key" },
                    "b": { "value": "scalar", "scope": { "push": "$S" } }
                  }
                },
                "box<S>": {
                  "fields": { "c": { "value": "ref<$Other>" } }
                }
              }
            }"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![
            DiagnosticCode::ParameterError,
            DiagnosticCode::ParameterError,
            DiagnosticCode::ParameterError,
        ],
        "{diagnostics:?}"
    );
}

#[test]
fn scope_names_and_link_from_lists_are_checked() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
  "schemas": {
    "s": {
      "fields": {
        "a": {
          "value": "bool",
          "scope": {
            "in": [
              "nowhere"
            ],
            "push": "any",
            "set": {
              "ghost": "country",
              "root": "nowhere"
            }
          }
        }
      }
    }
  },
  "scopes": {
    "types": [
      "country",
      "any",
      "country"
    ],
    "registers": {
      "root": {
        "role": "root"
      }
    },
    "links": {
      "empty": {
        "from": [],
        "to": "country"
      },
      "stray": {
        "from": [
          "nowhere"
        ],
        "to": "country"
      }
    },
    "compat": [
      {
        "actual": "nowhere",
        "expected": "country"
      }
    ]
  }
}"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::ScopeReferenceError,
            DiagnosticCode::DuplicateName,
        ],
        "{diagnostics:?}"
    );
}
