use super::*;

/// The examples of `crates/rules/LANGUAGE.md` folded into one fully
/// referenced document: it must produce zero diagnostics.
const CLEAN: &str = r#"{
  "files": {
    "events": {
      "path": "events",
      "ext": "txt",
      "root": "events_file"
    },
    "scripted_effects": {
      "path": "common/scripted_effects",
      "ext": "txt",
      "root": "scripted_effects_file"
    },
    "on_actions": {
      "path": "common/on_actions",
      "ext": "txt",
      "root": "on_actions_file"
    }
  },
  "schemas": {
    "events_file": {
      "fields": {
        "country_event": {
          "def": {
            "type": "event.country",
            "name": "field:id"
          },
          "scope": {
            "set": {
              "root": "country",
              "this": "country"
            }
          },
          "body": "event_body",
          "card": "0..*"
        }
      }
    },
    "event_body": {
      "include": [
        "gated"
      ],
      "fields": {
        "id": {
          "value": "scalar",
          "card": "1"
        },
        "title": {
          "value": "loc",
          "card": "0..1"
        },
        "is_triggered_only": {
          "value": "bool",
          "card": "0..1"
        },
        "mean_time_to_happen": {
          "body": "mtth",
          "card": "0..1"
        },
        "option": {
          "body": "event_option",
          "card": "0..*"
        },
        "picture": {
          "value": "ref<sprite> | enum<pictures>",
          "card": "0..*"
        }
      }
    },
    "event_option": {
      "fields": {
        "name": {
          "value": "loc",
          "card": "0..1"
        },
        "ai_chance": {
          "body": "mtth",
          "card": "0..1"
        }
      }
    },
    "mtth": {
      "fields": {
        "days": {
          "value": "int[0..]",
          "card": "0..1"
        },
        "factor": {
          "value": "float",
          "card": "0..1"
        }
      }
    },
    "scripted_effects_file": {
      "patterns": [{"key":"def<scripted_effect>","body":"effect","card":"0..*"}]
    },
    "effect": {
      "fields": {
        "add_prestige": {
          "value": "int",
          "card": "0..*"
        },
        "if": {
          "body": "self",
          "card": "0..*",
          "control": {
            "kind": "branch",
            "guard": "limit",
            "chain": [
              "else"
            ]
          }
        },
        "else": {
          "body": "self",
          "card": "0..*",
          "control": {
            "kind": "branch_continue"
          }
        },
        "limit": {
          "body": "trigger",
          "card": "0..1",
          "control": {
            "kind": "guard"
          }
        },
        "hidden_effect": {
          "body": "self",
          "card": "0..*",
          "control": {
            "kind": "transparent"
          }
        }
      },
      "patterns": [
        {
          "key": "link",
          "body": "self",
          "card": "0..*"
        }
      ]
    },
    "trigger": {
      "fields": {
        "always": {
          "value": "bool",
          "card": "0..1"
        },
        "has_country_modifier": {
          "value": "ref<event_modifier>",
          "card": "0..1"
        }
      },
      "patterns": [
        {
          "key": "link",
          "body": "self",
          "card": "0..*"
        }
      ]
    },
    "on_actions_file": {
      "patterns": [
        {"key": "enum<on_actions_country>", "body": "on_action_body<country>", "card": "0..*"},
        {"key": "enum<on_actions_province>", "body": "on_action_body<province>", "card": "0..*"}
      ]
    },
    "on_action_body<S>": {
      "fields": {
        "events": {
          "list": "ref<event.$S>",
          "card": "0..*"
        }
      }
    }
  },
  "mixins": {
    "gated": {
      "fields": {
        "potential": {
          "body": "trigger",
          "card": "0..1"
        }
      }
    }
  },
  "types": {
    "event": {
      "resolution": "replace",
      "subtypes": {
        "country": {},
        "province": {},
        "triggered": {}
      }
    },
    "scripted_effect": {
      "resolution": "replace",
      "impl": {
        "Template": {
          "body": "effect"
        }
      }
    },
    "event_modifier": {},
    "sprite": {}
  },
  "traits": {
    "Template": {}
  },
  "enums": {
    "pictures": [
      "one",
      "two"
    ],
    "on_actions_country": [
      "on_startup"
    ],
    "on_actions_province": [
      "on_province_religion_converted"
    ]
  },
  "scopes": {
    "types": [
      "country",
      "province"
    ],
    "registers": {
      "root": {
        "role": "root"
      },
      "this": {
        "role": "current"
      },
      "prev": {
        "role": "previous",
        "chain": true
      },
      "from": {
        "role": "from",
        "chain": true
      }
    },
    "links": {
      "owner": {
        "from": [
          "province"
        ],
        "to": "country"
      },
      "capital": {
        "from": [
          "country"
        ],
        "to": "province"
      }
    }
  }
}"#;

fn run(sources: &[(&str, &str)]) -> Vec<Diagnostic> {
    let parsed = sources
        .iter()
        .map(|(name, json)| {
            (
                (*name).to_owned(),
                serde_json::from_str(&fill_cards(json)).expect("source parses"),
            )
        })
        .collect::<Vec<_>>();
    check(&parsed)
}

#[test]
fn reject_unknown_empty_and_ambiguous_member_docs() {
    let ds = run(&[(
        "notes.json",
        r#"{
            "enums": {"season": {"members": ["spring"], "docs": {"Spring":"Bad spelling.", "spring":" "}}},
            "types": {"event": {"numeric_id_max": 1000, "docs": {"x.01":"First.", "X.1":"Second."}}},
            "schemas": {"root": {"unmatched_key_docs": {"unused":" "}}}
        }"#,
    )]);
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::UndefinedReference
                && d.pointer == "/enums/season/docs/Spring"),
        "{ds:#?}"
    );
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::Parse && d.pointer == "/enums/season/docs/spring")
    );
    assert!(
        ds.iter().any(|d| d.code == DiagnosticCode::DuplicateName
            && d.pointer.starts_with("/types/event/docs/"))
    );
    assert!(ds.iter().any(|d| d.code == DiagnosticCode::Parse
        && d.pointer == "/schemas/root/unmatched_key_docs/unused"));
}

#[test]
fn value_doc_type_only_accepts_declared_types_on_scalar_fields() {
    let ds = run(&[(
        "names.json",
        r#"{
            "types": {"widget": {"docs": {"name1": "Example."}}},
            "schemas": {"parent": {"fields": {
                "name": {"value": "scalar", "value_doc_type": "widget"},
                "typo": {"value": "scalar", "value_doc_type": "missing"},
                "block": {"body": "parent", "value_doc_type": "widget"}
            }}}
        }"#,
    )]);
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::UndefinedReference
                && d.pointer.ends_with("/typo/value_doc_type")),
        "{ds:#?}"
    );
    assert!(
        ds.iter().any(
            |d| d.code == DiagnosticCode::Parse && d.pointer.ends_with("/block/value_doc_type")
        ),
        "{ds:#?}"
    );
    assert!(!ds.iter().any(|d| d.pointer.contains("/name/")), "{ds:#?}");
}

/// Fixtures predate the D14 mandatory `card`, so the corpus-neutral
/// `0..1` is filled in mechanically and each fixture only spells what it
/// is about. `missing_card_is_a_parse_error` covers the requirement.
fn fill_cards(json: &str) -> String {
    let mut value: serde_json::Value = serde_json::from_str(json).expect("fixture is JSON");
    fill_cards_in(&mut value);
    serde_json::to_string(&value).expect("fixture serializes")
}

fn fill_cards_in(value: &mut serde_json::Value) {
    let serde_json::Value::Object(document) = value else {
        return;
    };
    for (key, entry) in document.iter_mut() {
        match key.as_str() {
            "schemas" => {
                if let serde_json::Value::Object(schemas) = entry {
                    for schema in schemas.values_mut() {
                        fill_block_cards(schema);
                    }
                }
            }
            "mixins" => {
                if let serde_json::Value::Object(mixins) = entry {
                    for mixin in mixins.values_mut() {
                        if let Some(fields) = mixin.get_mut("fields") {
                            fill_field_cards(fields);
                        }
                    }
                }
            }
            "files" => {
                if let serde_json::Value::Object(files) = entry {
                    for rule in files.values_mut() {
                        if let Some(root) = rule.get_mut("root") {
                            fill_spec_cards(root);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Only list shorthand lacks a block description.
fn fill_block_cards(schema: &mut serde_json::Value) {
    let serde_json::Value::Object(block) = schema else {
        return;
    };
    if block.len() == 1 && block.contains_key("list") {
        return;
    }
    if let Some(fields) = block.get_mut("fields") {
        fill_field_cards(fields);
    }
    if let Some(serde_json::Value::Array(patterns)) = block.get_mut("patterns") {
        for pattern in patterns {
            fill_spec_cards(pattern);
        }
    }
}

fn fill_field_cards(fields: &mut serde_json::Value) {
    let serde_json::Value::Object(fields) = fields else {
        return;
    };
    for overloads in fields.values_mut() {
        match overloads {
            serde_json::Value::Array(specs) => {
                for spec in specs {
                    fill_spec_cards(spec);
                }
            }
            spec => fill_spec_cards(spec),
        }
    }
}

fn fill_spec_cards(spec: &mut serde_json::Value) {
    let serde_json::Value::Object(spec) = spec else {
        return;
    };
    let is_field_spec = ["value", "body", "list"]
        .iter()
        .any(|key| spec.contains_key(*key));
    if is_field_spec && !spec.contains_key("card") {
        spec.insert(
            "card".to_owned(),
            serde_json::Value::String("0..1".to_owned()),
        );
    }
}

fn errors(diagnostics: &[Diagnostic]) -> Vec<DiagnosticCode> {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| diagnostic.code)
        .collect()
}

#[test]
fn clean_document_produces_no_diagnostics() {
    assert_eq!(run(&[("core.json", CLEAN)]), Vec::new());
}

#[test]
fn register_chaining_depends_on_role_instead_of_spelling() {
    for role in ["root", "current", "previous", "from"] {
        let source = format!(
            r#"{{"scopes":{{"registers":{{"arbitrary":{{"role":"{role}","chain":true}}}}}}}}"#
        );
        let diagnostics = run(&[("registers.json", &source)]);
        assert_eq!(
            errors(&diagnostics),
            if matches!(role, "root" | "current") {
                vec![DiagnosticCode::ScopeReferenceError]
            } else {
                vec![]
            },
            "{role}: {diagnostics:?}"
        );
    }
}

#[test]
fn switch_control_requires_an_explicit_resolvable_selector_schema() {
    for (control, expected) in [
        (
            r#"{"kind":"switch","on":"selector","selector_schema":"predicates"}"#,
            None,
        ),
        (
            r#"{"kind":"switch","on":"selector"}"#,
            Some(DiagnosticCode::Parse),
        ),
        (
            r#"{"kind":"switch","selector_schema":"predicates"}"#,
            Some(DiagnosticCode::Parse),
        ),
        (
            r#"{"kind":"switch","on":"selector","selector_schema":"missing"}"#,
            Some(DiagnosticCode::UndefinedReference),
        ),
        (
            r#"{"kind":"switch","on":"selector","selector_schema":"self"}"#,
            Some(DiagnosticCode::Parse),
        ),
        (
            r#"{"kind":"transparent","selector_schema":"predicates"}"#,
            Some(DiagnosticCode::Parse),
        ),
    ] {
        let source = serde_json::json!({
            "files": {"f": {"path": "events", "root": "effect"}},
            "schemas": {
                "predicates": {"fields": {"fixed": {"value": "bool"}}},
                "effect": {"fields": {"dispatch": {
                    "body": "self",
                    "control": serde_json::from_str::<serde_json::Value>(control).unwrap()
                }}}
            }
        })
        .to_string();
        let diagnostics = run(&[("control.json", &source)]);
        assert_eq!(
            errors(&diagnostics),
            expected.into_iter().collect::<Vec<_>>(),
            "{control}: {diagnostics:?}"
        );
    }
}

#[test]
fn constant_control_requires_a_scalar_boolean_predicate() {
    let valid = run(&[(
        "constant.json",
        r#"{"schemas":{"predicate":{"fields":{
            "fixed":{"value":"bool","control":{"kind":"constant"}}
        }}}}"#,
    )]);
    assert!(errors(&valid).is_empty(), "{valid:?}");
    for payload in [r#""value":"int""#, r#""body":"self""#] {
        let source = format!(
            r#"{{"schemas":{{"predicate":{{"fields":{{"fixed":{{{payload},"control":{{"kind":"constant"}}}}}}}}}}}}"#
        );
        let invalid = run(&[("constant.json", &source)]);
        assert!(
            invalid
                .iter()
                .any(|item| item.severity == Severity::Error && item.pointer.ends_with("/control")),
            "{invalid:?}"
        );
    }
}

#[test]
fn list_merge_targets_and_switch_capabilities_require_compatible_types() {
    let source = serde_json::json!({
        "files":{"test":{"path":"test","root":"s","load_warnings":[{
            "key":"ids","condition":"merged_list","target":"int","message":"duplicate"
        }]}},
        "schemas":{"s":{"fields":{
            "ids":{"card":"0..1","list":"int","capabilities":["stable_selector"]}
        }}}
    });
    let ds = run(&[("reader.json", &source.to_string())]);
    for path in [
        "/files/test/load_warnings/0/target",
        "/schemas/s/fields/ids/capabilities",
    ] {
        assert!(
            ds.iter()
                .any(|d| d.severity == Severity::Error && d.pointer == path),
            "{ds:?}"
        );
    }
}

#[test]
fn parse_errors_report_expression_columns() {
    let diagnostics = run(&[(
        "core.json",
        r#"{ "schemas": { "s": { "fields": { "a": { "value": "int[1.5..2]" } } } } }"#,
    )]);
    assert_eq!(errors(&diagnostics), vec![DiagnosticCode::Parse]);
    let parse = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::Parse)
        .expect("parse diagnostic");
    assert_eq!(parse.column, Some(5), "{diagnostics:?}");
    assert_eq!(parse.pointer, "/schemas/s/fields/a/value");
}

#[test]
fn instantiation_cap_is_enforced() {
    let fields = (0..65)
        .map(|index| format!("\"f{index}\": {{\"body\": \"boxed<m{index}>\"}}"))
        .collect::<Vec<_>>()
        .join(",");
    let source = format!(
        r#"{{"files":{{"big":{{"path":"x","ext":"txt","root":"big_file"}}}},"schemas":{{"big_file":{{"fields":{{{fields}}}}},"boxed<S>":{{"fields":{{"x":{{"value":"scalar"}}}}}}}}}}"#
    );
    let diagnostics = run(&[("core.json", &source)]);
    assert_eq!(
        errors(&diagnostics),
        vec![DiagnosticCode::ParameterError],
        "{diagnostics:?}"
    );
    assert!(
        diagnostics[0].message.contains("64"),
        "{:?}",
        diagnostics[0]
    );
}

#[test]
fn diagnostics_are_sorted_deterministically() {
    let first = run(&[("core.json", CLEAN)]);
    let second = run(&[("core.json", CLEAN)]);
    assert_eq!(first, second);
}

/// D14: a `script` file entry without `root` validates nothing, so it is
/// rejected instead of silently accepted.
#[test]
fn script_files_must_declare_a_root() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "files": {
                "rooted":   { "path": "a", "ext": "txt", "root": "s" },
                "rootless": { "path": "b", "ext": "txt" },
                "localisation": { "path": "localisation", "ext": "yml", "parser": "localisation" }
              },
              "schemas": { "s": { "fields": { "k": { "value": "bool" } } } }
            }"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![DiagnosticCode::Parse],
        "{diagnostics:?}"
    );
    assert!(
        diagnostics[0].pointer.ends_with("rootless"),
        "{diagnostics:?}"
    );
}

/// A field payload and a trait binding each select one shape.
#[test]
fn fields_and_bindings_reject_conflicting_shapes() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "s" } },
              "schemas": { "s": { "fields": {
                "both":  { "value":"bool", "body":"s" },
                "conflict": { "value":"bool", "list":"bool" }
              }}},
              "traits": {"T": {}},
              "types": {"test": {"impl": {"T": {
                "both": {"loc": "$", "sprite": "$"},
                "neither": {}
              }}}}
            }"#,
    )]);
    assert_eq!(
        errors(&diagnostics),
        vec![
            DiagnosticCode::Parse,
            DiagnosticCode::Parse,
            DiagnosticCode::Parse,
            DiagnosticCode::Parse
        ],
        "{diagnostics:?}"
    );
}

/// D14 card lint: `0..0` disables a field, `N..N` is a tuple, and
/// overloads of one key must agree on the cardinality.
#[test]
fn card_lints_flag_disabling_tuples_and_disagreement() {
    let diagnostics = run(&[(
        "core.json",
        r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "s" } },
              "schemas": { "s": { "fields": {
                "disabled": { "value": "bool", "card": "0..0" },
                "tuple":    { "value": "scalar", "card": "3..3" },
                "mixed": [
                  { "value": "scalar", "card": "1" },
                  { "body": "s", "card": "0..*" }
                ]
              }}}
            }"#,
    )]);
    let card_lints: Vec<&Diagnostic> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::CardLint)
        .collect();
    assert_eq!(card_lints.len(), 3, "{diagnostics:?}");
    assert_eq!(
        card_lints
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Warning)
            .count(),
        1,
        "{diagnostics:?}"
    );
}

mod names;

mod forms;

mod queries;

#[test]
fn shared_mixin_references_follow_reachable_owners_only() {
    let diagnostics = run(&[(
        "example.json",
        r#"{
        "files":{"sample":{"path":"events","root":"root"}},
        "mixins":{
            "shared":{"fields":{"child":{"body":"reachable"}}},
            "isolated":{"fields":{"child":{"body":"detached"}}}
        },
        "schemas":{
            "root":{"include":["shared"],"fields":{"entry":{"body":"another"}}},
            "another":{"include":["shared"]},
            "reachable":{"fields":{"back":{"body":"root"}}},
            "unused":{"include":["isolated"]},
            "detached":{"fields":{"back":{"body":"unused"}}}
        }
    }"#,
    )]);
    assert!(
        diagnostics
            .iter()
            .all(|d| d.code == DiagnosticCode::UnusedDefinition),
        "{diagnostics:?}"
    );
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    for name in ["unused", "detached"] {
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message == format!("schema `{name}` is never referenced"))
        );
    }
}

#[test]
fn include_conflicts_count_all_mixins_even_with_a_local_override() {
    let diagnostics = run(&[(
        "example.json",
        r#"{
        "files":{"sample":{"path":"events","root":"root"}},
        "mixins":{
            "a":{"fields":{"x":{"value":"bool"},"y":{"value":"scalar"}}},
            "b":{"fields":{"x":{"value":"scalar"}}}
        },
        "schemas":{"root":{"include":["a","b"],"fields":{
           "x":{"value":"bool","override":true},"y":{"value":"bool"}
        }}}
    }"#,
    )]);
    let conflicts = diagnostics
        .iter()
        .filter(|d| d.code == DiagnosticCode::IncludeConflict)
        .collect::<Vec<_>>();
    assert_eq!(conflicts.len(), 2, "{diagnostics:?}");
    assert!(
        conflicts
            .iter()
            .any(|d| d.message.contains("declared by 2 mixins"))
    );
    assert!(
        conflicts
            .iter()
            .any(|d| d.message.contains("both a mixin and the schema"))
    );
}
