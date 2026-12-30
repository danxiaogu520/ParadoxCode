use super::*;

const EVENTS: &str = r#"{
  "files": {
    "events": {
      "path": "events",
      "ext": "txt",
      "root": "events_file"
    },
    "localisation": {
      "path": "localisation",
      "ext": "yml",
      "parser": "localisation"
    }
  },
  "schemas": {
    "events_file": {
      "fields": {
        "namespace": {
          "value": "scalar",
          "card": "0..*"
        },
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
    "on_action_body<S>": {
      "fields": {
        "events": {
          "list": "ref<event.$S>",
          "card": "0..*"
        },
        "random_events": {
          "body": "random_events<$S>",
          "card": "0..*"
        }
      }
    },
    "scripted_effects_file": {
      "patterns": [{"key": "def<scripted_effect>", "body": "effect", "card": "0..*"}]
    },
    "random_events<S>": {
      "patterns": [{"key":"int", "value":"ref<event.$S> | '0'", "card":"0..*"}]
    },
    "bare_list": {
      "list": "scalar"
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
        "triggered": {}
      }
    },
    "decision": {
      "impl": {
        "Localised": {
          "name": {
            "loc": "$_title",
            "required": true
          },
          "desc": {
            "loc": "$_desc"
          }
        }
      }
    }
  },
  "traits": {
    "Localised": {},
    "ModifierSource": {},
    "Template": {}
  },
  "enums": {
    "dlc_event_pictures": [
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
      "province",
      "unit",
      "district"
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
          "province",
          "unit"
        ],
        "to": "country"
      },
      "event_target:{ref<event_target>}": {
        "from": [
          "any"
        ],
        "to": "any"
      }
    },
    "compat": [
      {
        "actual": "district",
        "expected": "province"
      }
    ]
  }
}"#;

#[test]
fn design_examples_deserialize() {
    let file: RuleFile = serde_json::from_str(EVENTS).expect("deserializes");
    assert_eq!(file.files.len(), 2);
    assert_eq!(
        file.files["events"].parser, None,
        "parser defaults are not spelled"
    );
    assert_eq!(
        file.files["localisation"].parser,
        Some(SourceParser::Localisation)
    );
    assert!(matches!(
        file.files["events"].root,
        Some(RootSpec::Schema(ref name)) if name == "events_file"
    ));
    assert!(matches!(
        file.schemas["scripted_effects_file"],
        SchemaSpec::Block(_)
    ));
    assert!(matches!(file.schemas["bare_list"], SchemaSpec::List { .. }));
    let SchemaSpec::Block(actions) = &file.schemas["on_action_body<S>"] else {
        panic!("parameterized schema is a block schema");
    };
    assert_eq!(
        actions.fields["events"],
        FieldOverloads::One(Box::new(FieldSpec {
            key: None,
            key_loc: None,
            decimal_places: None,
            auto_radix: false,
            min_literal_id: None,
            at_suffix: None,
            default: None,
            repeat: None,
            repeat_as_reference: false,
            value: None,
            body: None,
            list: Some("ref<event.$S>".to_owned()),
            card: "0..*".to_owned(),
            scope: None,
            def: None,

            control: None,
            doc: None,
            value_doc_type: None,
            severity: None,
            deprecated: None,
            override_field: None,
            capabilities: Vec::new(),
        }))
    );
}

#[test]
fn enums_accept_literal_members() {
    let file: RuleFile = serde_json::from_str(EVENTS).expect("deserializes");
    assert_eq!(
        file.enums["dlc_event_pictures"],
        EnumSpec::Members(vec!["one".to_owned(), "two".to_owned()])
    );
}

#[test]
fn scopes_parse_links_and_compat() {
    let file: RuleFile = serde_json::from_str(EVENTS).expect("deserializes");
    let scopes = file.scopes.expect("scopes section");
    assert_eq!(scopes.types, ["country", "province", "unit", "district"]);
    assert_eq!(scopes.registers["prev"].chain, Some(true));
    assert_eq!(
        scopes.links["owner"],
        LinkSpec {
            value_only: false,
            from: vec!["province".to_owned(), "unit".to_owned()],
            to: "country".to_owned(),
        }
    );
    assert_eq!(
        scopes.compat,
        vec![CompatSpec {
            actual: "district".to_owned(),
            expected: "province".to_owned(),
        }]
    );
}

#[test]
fn types_and_traits_parse() {
    let file: RuleFile = serde_json::from_str(EVENTS).expect("deserializes");
    assert_eq!(
        file.types["event"].resolution,
        Some(TypeResolution::Replace)
    );
    assert!(file.types["event"].subtypes.contains_key("triggered"));
    // D19/Option A: a `Localised` impl enumerates its own bindings.
    let name = file.types["decision"].trait_impls["Localised"].0["name"]
        .binding()
        .expect("a binding argument");
    assert_eq!(name.loc.as_deref(), Some("$_title"));
    assert_eq!(name.required, Some(true));
    let desc = file.types["decision"].trait_impls["Localised"].0["desc"]
        .binding()
        .expect("a binding argument");
    assert_eq!(desc.loc.as_deref(), Some("$_desc"));
    assert_eq!(desc.required, None);
    assert!(file.traits.contains_key("Localised"));
}

#[test]
fn condition_syntax_and_subtype_traits_are_rejected() {
    for key in ["when", "unless"] {
        let field = format!(r#"{{"value":"bool","card":"0..1","{key}":"enabled"}}"#);
        let error = serde_json::from_str::<FieldSpec>(&field).expect_err("removed field condition");
        assert!(error.to_string().contains(key), "{error}");
    }
    for subtype in [
        r#"{"when":{"enabled":"'yes'"}}"#,
        r#"{"impl":{"Localised":{"name":{"loc":"$"}}}}"#,
    ] {
        assert!(
            serde_json::from_str::<SubtypeSpec>(subtype).is_err(),
            "{subtype}"
        );
    }
}

#[test]
fn unused_trait_metadata_enum_tables_and_file_policy_are_rejected() {
    for metadata in [
        r#"{"params":{"body":"schema"}}"#,
        r#"{"bindings":{"name":{"loc":"$"}}}"#,
        r#"{"requires":{"include":"modifier"}}"#,
        r#"{"capabilities":["replacement"]}"#,
    ] {
        assert!(
            serde_json::from_str::<TraitSpec>(metadata).is_err(),
            "{metadata}"
        );
    }
    assert!(
        serde_json::from_str::<EnumSpec>(
            r#"{"columns":{"scope":"scope_type"},"rows":{"on_startup":{"scope":"country"}}}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<FileRule>(r#"{"path":"x","resolution":"replace-directory"}"#)
            .is_err()
    );
}

#[test]
fn unknown_fields_are_rejected() {
    let error = serde_json::from_str::<FileRule>(
        r#"{ "path": "events", "ext": "txt", "root": "events_file", "roots": {} }"#,
    )
    .expect_err("rejects unknown fields");
    assert!(error.to_string().contains("roots"), "{error}");
}

#[test]
fn schema_shorthands_and_overloads_deserialize() {
    let overloads: FieldOverloads = serde_json::from_str(
        r#"[ { "value": "loc", "card": "0..*" }, { "body": "conditional_desc", "card": "0..*" } ]"#,
    )
    .expect("deserializes");
    assert!(matches!(overloads, FieldOverloads::Many(ref items) if items.len() == 2));

    assert!(serde_json::from_str::<SchemaSpec>(r#"{"map":{"key":"int","body":"self"}}"#).is_err());
    for removed in [
        r#"{"map":{"key":"int","value":"bool"},"card":"1"}"#,
        r#"{"deprecation_diagnostic":false,"card":"1"}"#,
    ] {
        assert!(serde_json::from_str::<FieldSpec>(removed).is_err());
    }
}

#[test]
fn control_specs_parse_all_kinds() {
    let spec: ControlSpec = serde_json::from_str(
        r#"{ "kind": "branch", "guard": "limit", "chain": ["else_if", "else"] }"#,
    )
    .expect("deserializes");
    assert_eq!(spec.kind, ControlKind::Branch);
    let spec: ControlSpec = serde_json::from_str(
        r#"{ "kind": "switch", "on": "on_trigger", "selector_schema": "predicates" }"#,
    )
    .expect("deserializes");
    assert_eq!(spec.kind, ControlKind::Switch);
    assert_eq!(spec.selector_schema.as_deref(), Some("predicates"));
    let spec: ControlSpec =
        serde_json::from_str(r#"{ "kind": "display_only" }"#).expect("deserializes");
    assert_eq!(spec.kind, ControlKind::DisplayOnly);
}

#[test]
fn json_schema_generates_for_editors() {
    let rendered = json_schema_pretty();
    let value: serde_json::Value = serde_json::from_str(&rendered).expect("valid JSON");
    assert_eq!(value["title"], "RuleFile");
    for section in [
        "files", "schemas", "mixins", "types", "traits", "enums", "scopes",
    ] {
        assert!(
            value["properties"][section].is_object(),
            "`{section}` is described: {rendered}"
        );
    }
}

/// D14: `card` has no default, so a field spec without one is rejected
/// while parsing — not silently widened to `0..1`.
///
/// The direct `FieldSpec` parse carries the precise message; inside a
/// `RuleFile` the untagged `SchemaSpec` wrapper reports the mismatch
/// generically, so that case only asserts rejection.
#[test]
fn missing_card_is_a_parse_error() {
    let failure = serde_json::from_str::<FieldSpec>(r#"{ "value": "bool" }"#)
        .expect_err("a field spec must spell `card`");
    assert!(failure.to_string().contains("card"), "{failure}");
    assert!(
        serde_json::from_str::<RuleFile>(
            r#"{ "schemas": { "s": { "fields": { "a": { "value": "bool" } } } } }"#
        )
        .is_err(),
        "the document-level parse rejects a card-less field spec"
    );
}

/// Omitted resolution stays unset until the game profile is available.
#[test]
fn file_defaults_and_extension_lists() {
    let file: RuleFile = serde_json::from_str(
        r#"{
              "files": {
                "default": { "path": "a", "ext": ["txt", "gui"], "root": "s",
                             "exclude": ["a/vendor"] }
              },
              "schemas": { "s": { "fields": { "k": { "value": "bool", "card": "0..1" } } } }
            }"#,
    )
    .expect("deserializes");
    let rule = &file.files["default"];
    assert_eq!(rule.resolution, None);
    assert_eq!(rule.exclude, vec!["a/vendor".to_owned()]);
    let Some(ExtSpec::Many(exts)) = &rule.ext else {
        panic!("the extension list survives: {:?}", rule.ext);
    };
    assert_eq!(exts, &vec!["txt".to_owned(), "gui".to_owned()]);
}
