use super::*;
use crate::ir::{DefName, FileResolution, RefTarget, RootRule, ScopeRef, Shape};
use text::LogicalPath;

/// A miniature of the real `events` + `on_actions` + `decisions` sources:
/// every construct phase 3 lowers specially appears here in the shape the
/// migrated corpus spells it.
const SAMPLE: &str = r#"{
  "files": {
    "events": {
      "path": "events",
      "ext": "txt",
      "root": "event_file"
    },
    "on_actions": {
      "path": "common/on_actions",
      "ext": "txt",
      "resolution": "replace-by-path",
      "root": "on_actions_file"
    },
    "decisions": {
      "path": "decisions",
      "ext": "txt",
      "root": "decision_file"
    },
    "localisation": {
      "path": "localisation",
      "ext": "yml",
      "parser": "localisation"
    }
  },
  "enums": {
    "on_actions_country": [
      "on_startup"
    ],
    "on_actions_province": [
      "on_province_religion_converted"
    ],
    "on_actions_unit": [
      "on_battle_won_unit"
    ]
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
  "schemas": {
    "event_file": {
      "fields": {
        "namespace": {
          "value": "scalar",
          "card": "0..1"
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
        },
        "province_event": {
          "def": {
            "type": "event.province",
            "name": "field:id"
          },
          "scope": {
            "set": {
              "root": "province",
              "this": "province"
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
        "desc": [
          {
            "value": "loc",
            "card": "0..*"
          },
          {
            "body": "conditional_desc",
            "card": "0..*"
          }
        ]
      }
    },
    "event_option": {
      "fields": {
        "name": {
          "value": "loc",
          "card": "1"
        }
      }
    },
    "conditional_desc": {
      "fields": {
        "trigger": {
          "body": "trigger",
          "card": "0..1"
        },
        "desc": {
          "value": "loc",
          "card": "1"
        }
      }
    },
    "mtth": {
      "include": [
        "gated"
      ],
      "fields": {
        "months": {
          "value": "int[0..]",
          "card": "0..1"
        }
      }
    },
    "trigger": {
      "patterns": [
        {
          "key": "link",
          "body": "self",
          "card": "0..*"
        }
      ]
    },
    "effect": {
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
        {
          "key": "enum<on_actions_country>",
          "body": "on_action_body<country>",
          "card": "0..1"
        },
        {
          "key": "enum<on_actions_province>",
          "body": "on_action_body<province>",
          "card": "0..1"
        },
        {
          "key": "enum<on_actions_unit>",
          "body": "on_action_body<unit>",
          "card": "0..1"
        },
        {
          "key": "'on_harmonized_{scalar}'",
          "body": "on_action_body<country>",
          "card": "0..1"
        }
      ]
    },
    "on_action_body<S>": {
      "fields": {
        "events": {
          "list": "ref<event.$S>",
          "card": "0..*"
        },
        "random_events": {
          "body": "random_events<$S>",
          "card": "0..1"
        }
      }
    },
    "random_events<S>": {
      "patterns": [{"key":"int", "value":"ref<event.$S> | '0'", "card":"0..*"}]
    },
    "decision_entries": {
      "patterns": [{"key":"def<decision>", "body":"decision_body", "card":"0..*"}]
    },
    "decision_file": {
      "fields": {
        "country_decisions": {
          "body": "decision_entries",
          "card": "0..1"
        }
      }
    },
    "decision_body": {
      "fields": {
        "potential": {
          "body": "trigger",
          "card": "1"
        },
        "effect": {
          "body": "effect",
          "card": "1"
        },
        "major": {
          "value": "'yes'",
          "card": "0..1"
        },
        "color": {
          "list": "int[0..]",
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
    "event_target": {
      "open": true
    },
    "decision": {
      "impl": {
        "Localised": {
          "name": {
            "loc": "$_title",
            "required": true
          }
        }
      }
    },
    "scripted_effect": {
      "impl": {
        "Template": {
          "body": "effect"
        }
      }
    }
  },
  "traits": {
    "Localised": {},
    "Template": {}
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

fn sample() -> Vec<(String, RuleFile)> {
    vec![(
        "events.json".to_owned(),
        serde_json::from_str(SAMPLE).expect("the sample parses"),
    )]
}

fn lower_sample() -> RulesIr {
    let mut game = GameConfig::default();
    game.profile.game_id = "eu4".to_owned();
    lower(&sample(), game).expect("the sample lowers")
}

fn symbol(ir: &RulesIr, text: &str) -> Symbol {
    ir.strings().lookup_folded(text).expect("interned")
}

#[test]
fn file_instance_preserves_open_body_and_declared_entry_scope() {
    let source = serde_json::from_str::<RuleFile>(
        r#"{
  "scopes": {
    "types": [
      "country"
    ],
    "registers": {
      "root": {
        "role": "root"
      },
      "this": {
        "role": "current"
      }
    }
  },
  "files": {
    "history": {
      "path": "history/countries",
      "ext": "txt",
      "root": {
        "body": "history_body",
        "card": "1",
        "scope": {
          "set": {
            "root": "country",
            "this": "country"
          }
        }
      }
    }
  },
  "schemas": {
    "history_body": {
      "open": true
    }
  }
}"#,
    )
    .expect("source");
    let ir =
        lower(&[("history.json".into(), source)], GameConfig::default()).expect("checked lowering");
    let path = text::LogicalPath::parse("history/countries/Test.txt").unwrap();
    let (_, file) = ir.file_rule(&path).expect("file");
    let RootRule::Instance {
        body: Some(body),
        scope: Some(scope),
        ..
    } = &file.root
    else {
        panic!("file instance must preserve its scope and body");
    };
    assert!(ir.schema(*body).open);
    assert_eq!(scope.set.len(), 2);
    assert!(
        scope
            .set
            .iter()
            .all(|(_, value)| ir.strings().resolve(*value) == "country")
    );
    let bytes = serde_json::to_vec(&ir).expect("baked payload");
    let decoded = RulesIr::from_baked(&bytes).expect("decode");
    assert_eq!(decoded.file_rule(&path).unwrap().1.root, file.root);
    assert!(decoded.schema(*body).open);
}

#[test]
fn parameter_notes_survive_baking_without_creating_signature_or_symbol_entries() {
    let source: RuleFile = serde_json::from_str(r#"{
            "types":{"script":{"parameter_docs":{"direct":{"K":"Key."}, "linked":"fields"}}},
            "enums":{"seasons":{"members":["summer"], "docs":{"summer":"Hot."}}},
            "schemas":{"fields":{"fields":{"season":{"card":"1", "value":"enum<seasons>", "doc":"Time of year."}}}}
        }"#).unwrap();
    let ir = lower(&[("params.json".into(), source)], GameConfig::default()).unwrap();
    let ir = RulesIr::from_baked(&serde_json::to_vec(&ir).unwrap()).unwrap();
    assert_eq!(
        ir.parameter_doc("script", "DIRECT", "K", None),
        Some("Key.")
    );
    assert_eq!(ir.parameter_doc("script", "direct", "k", None), None);
    assert_eq!(ir.parameter_doc("script", "linked", "SEASON", None), None);
    assert_eq!(
        ir.parameter_doc("script", "linked", "season", None),
        Some("Time of year.")
    );
    assert_eq!(
        ir.parameter_doc("script", "linked", "season", Some("summer")),
        Some("Hot.")
    );
    assert_eq!(
        ir.parameter_doc("script", "linked", "season", Some("other")),
        Some("Time of year.")
    );
    let ty = ir.type_info(ir.type_by_name("script").unwrap());
    assert!(ty.builtin.is_empty() && ty.definition_suggestions.is_empty());
}

#[test]
fn instance_docs_survive_baking_and_follow_name_identity() {
    let source: RuleFile = serde_json::from_str(r#"{
            "files": {"examples": {"path":"examples", "ext":"txt", "root":"root"}},
            "types": {
                "script": {"case_sensitive": true, "docs": {"DoThis": "Exact."}, "suggest_documented_names": true,
                           "doc_prefixes": {"Do": "All actions.", "DoT": "Some actions."}},
                "numbered": {"numeric_id_max": 1000, "builtin": ["test.01"], "docs": {"test.02": "Number two."}},
                "exact": {"case_sensitive": true, "builtin": ["Fixed"]}
            },
            "enums": {
                "hook": {"members": ["onStart", "onEnd"], "docs": {"onStart": "At startup."}},
                "setting": {"case_sensitive": true, "members": ["Name"], "docs": {"Name": "Exact name."}}
            },
            "schemas": {"root": {"unmatched_key_docs": {"OldName": "No known reader."}, "patterns": [
                {"key":"enum<hook> | enum<setting>", "card":"0..*", "value":"scalar"}
            ]}}
        }"#).unwrap();
    let ir = lower(&[("data.json".into(), source)], GameConfig::default()).unwrap();
    let original_hash = ir.rule_hash();
    let ir = RulesIr::from_baked(&serde_json::to_vec(&ir).unwrap()).unwrap();
    assert_eq!(ir.rule_hash(), original_hash);
    assert_eq!(ir.symbol_doc("script", "DoThis"), Some("Exact."));
    assert_eq!(ir.symbol_doc("script", "dothis"), None);
    assert_eq!(ir.symbol_doc("script", "DoThat"), Some("Some actions."));
    assert_eq!(ir.symbol_doc("script", "DoOther"), Some("All actions."));
    assert_eq!(ir.symbol_doc("numbered", "TEST.+002"), Some("Number two."));
    let suggested = &ir
        .type_info(ir.type_by_name("script").unwrap())
        .definition_suggestions;
    assert_eq!(suggested.len(), 1);
    assert_eq!(ir.strings().resolve(suggested[0]), "DoThis");
    assert!(
        ir.type_info(ir.type_by_name("numbered").unwrap())
            .definition_suggestions
            .is_empty()
    );
    assert!(
        ir.type_info(ir.type_by_name("script").unwrap())
            .builtin
            .is_empty()
    );
    let numbered = ir.type_by_name("numbered").unwrap();
    assert!(ir.is_builtin_member(numbered, "TEST.1"));
    assert!(!ir.is_builtin_member(numbered, "test.2"));
    let exact = ir.type_by_name("exact").unwrap();
    assert!(ir.is_builtin_member(exact, "Fixed"));
    assert!(!ir.is_builtin_member(exact, "fixed"));
    assert!(!ir.is_builtin_member(ir.type_by_name("script").unwrap(), "DoThis"));
    let root_id = ir.schema_by_name("root").unwrap();
    assert_eq!(
        ir.unmatched_key_doc(root_id, "OldName"),
        Some("No known reader.")
    );
    assert_eq!(ir.unmatched_key_doc(root_id, "oldname"), None);
    let root = ir.schema(root_id);
    let key = ir.field(root.patterns[0]).key;
    assert_eq!(ir.member_doc(key, "ONSTART"), Some("At startup."));
    assert_eq!(ir.member_doc(key, "onEnd"), None);
    assert_eq!(ir.member_doc(key, "name"), None);
    assert_eq!(ir.member_doc(key, "Name"), Some("Exact name."));
}

#[test]
fn def_positions_are_collected_with_provenance() {
    let ir = lower_sample();
    let event = ir.type_by_name("event").expect("the event type");
    let event_file = ir.schema_by_name("event_file").expect("event_file");

    let country_event = ir
        .lookup(event_file, "country_event", Shape::Block)
        .next()
        .expect("the country_event def position");
    let def = ir.field(country_event).def.as_ref().expect("a def");
    assert_eq!(def.type_id, event);
    assert_eq!(def.subtype, Some(symbol(&ir, "country")));
    assert_eq!(def.name, DefName::Field(symbol(&ir, "id")));

    let provenance = ir.provenance_of(country_event).expect("provenance");
    assert_eq!(ir.strings().resolve(provenance.file), "events.json");
    assert_eq!(
        ir.strings().resolve(provenance.pointer),
        "/schemas/event_file/fields/country_event"
    );

    // A definition in a pattern key is reached through the child schema.
    let decision = ir.type_by_name("decision").expect("the decision type");
    let decision_file = ir.schema_by_name("decision_file").expect("decision_file");
    let wrapper = ir
        .lookup(decision_file, "country_decisions", Shape::Block)
        .next()
        .expect("the decision wrapper");
    let entries = ir
        .child(wrapper, decision_file)
        .expect("the decision schema");
    let entry = ir.schema(entries).patterns[0];
    let def = ir.field(entry).def.as_ref().expect("a pattern def");
    assert_eq!(def.type_id, decision);
    assert_eq!(def.subtype, None);
    assert_eq!(def.name, DefName::Key);
    assert!(matches!(
        ir.matcher(ir.field(entry).key),
        Matcher::Def { .. }
    ));

    // `include` expanded the mixin, and the field keeps the mixin's origin.
    let potential = ir
        .lookup(
            ir.schema_by_name("event_body").expect("event_body"),
            "potential",
            Shape::Block,
        )
        .next()
        .expect("the mixin field");
    assert_eq!(
        ir.strings()
            .resolve(ir.provenance_of(potential).expect("provenance").pointer),
        "/mixins/gated/fields/potential"
    );
    // The same mixin contributing to a second schema shares one field.
    let mtth = ir.schema_by_name("mtth").expect("mtth");
    assert_eq!(
        ir.lookup(mtth, "potential", Shape::Block).next(),
        Some(potential)
    );
}

#[test]
fn link_patterns_stay_self_blocks_and_resolve_scopes() {
    let ir = lower_sample();
    let province = symbol(&ir, "province");
    let unit = symbol(&ir, "unit");
    let country = symbol(&ir, "country");
    let district = symbol(&ir, "district");
    assert!(ir.scopes_compatible(district, province));
    assert!(!ir.scopes_compatible(province, district));

    let trigger = ir.schema_by_name("trigger").expect("trigger");
    let pattern = ir.schema(trigger).patterns[0];
    assert!(matches!(ir.matcher(ir.field(pattern).key), Matcher::Link));
    assert_eq!(ir.field(pattern).value, FieldValue::SelfBlock);
    assert_eq!(ir.child(pattern, trigger), Some(trigger));

    let owner = ir
        .scopes
        .link(ir.strings(), symbol(&ir, "owner"))
        .expect("owner");
    assert_eq!(
        owner.from.to_vec(),
        vec![ScopeRef::Type(province), ScopeRef::Type(unit)]
    );
    assert_eq!(owner.to, ScopeRef::Type(country));
    assert!(!owner.is_template());
    assert!(ir.scope_matches(Some(country), "owner"));
    assert!(!ir.scope_matches(Some(province), "owner"));

    let template = ir
        .scopes
        .links
        .iter()
        .find(|link| link.is_template())
        .expect("the event_target template link");
    assert_eq!(
        ir.strings().resolve(template.name),
        "event_target:{ref<event_target>}"
    );
    let [PatternPart::Text(prefix), PatternPart::Hole(hole)] = template.pattern.as_ref() else {
        panic!("the template is text + one hole");
    };
    assert_eq!(ir.strings().resolve(*prefix), "event_target:");
    assert!(matches!(
        ir.matcher(*hole),
        Matcher::Ref(RefTarget::Type { type_id, .. })
            if Some(*type_id) == ir.type_by_name("event_target")
    ));
}

#[test]
fn lookup_dispatches_by_shape() {
    let ir = lower_sample();
    let event_body = ir.schema_by_name("event_body").expect("event_body");

    // `desc` carries two overloads of different shapes (§3.2).
    let scalar = ir
        .lookup(event_body, "desc", Shape::Scalar)
        .collect::<Vec<_>>();
    let block = ir
        .lookup(event_body, "desc", Shape::Block)
        .collect::<Vec<_>>();
    assert_eq!(scalar.len(), 1);
    assert_eq!(block.len(), 1);
    assert_ne!(scalar[0], block[0]);
    assert!(matches!(ir.field(scalar[0]).value, FieldValue::Scalar(_)));
    assert!(matches!(ir.field(block[0]).value, FieldValue::Block(_)));
    assert_eq!(
        ir.lookup(event_body, "DESC", Shape::Scalar).count(),
        1,
        "keys are case-insensitive"
    );

    // A pattern answers only the shapes it describes.
    let trigger = ir.schema_by_name("trigger").expect("trigger");
    assert_eq!(ir.lookup(trigger, "owner", Shape::Block).count(), 1);
    assert_eq!(ir.lookup(trigger, "owner", Shape::Scalar).count(), 0);
    assert_eq!(
        ir.lookup(trigger, "owner", Shape::Block).next(),
        Some(ir.schema(trigger).patterns[0])
    );
}

#[test]
fn file_rules_select_the_root_schema() {
    let ir = lower_sample();
    let events = LogicalPath::parse("events/1.txt").expect("a logical path");
    assert_eq!(
        ir.root_schema(&events),
        ir.schema_by_name("event_file"),
        "the events root is the event_file schema"
    );

    let on_actions = LogicalPath::parse("common/on_actions/x.txt").expect("a logical path");
    let (index, rule) = ir.file_rule(&on_actions).expect("an on_actions rule");
    assert_eq!(rule.resolution, FileResolution::ReplaceByPath);
    assert_eq!(
        ir.files[index].root,
        RootRule::Schema(ir.schema_by_name("on_actions_file").unwrap())
    );

    let localisation = LogicalPath::parse("localisation/x.yml").expect("a logical path");
    assert!(matches!(
        ir.root_rule(&localisation),
        Some(RootRule::Opaque)
    ));
    assert_eq!(ir.root_schema(&localisation), None);
}

#[test]
fn lowering_refuses_erroring_sources() {
    let json = r#"{ "schemas": { "s": { "fields": {
          "a": { "value": "ref<missing>", "card": "0..1" } } } } }"#;
    let sources = vec![(
        "bad.json".to_owned(),
        serde_json::from_str(json).expect("parses"),
    )];
    let failure = lower(&sources, GameConfig::default()).expect_err("refuses to lower");
    assert!(failure.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == crate::compile::DiagnosticCode::UndefinedReference
    }));
}

/// The real first-party corpus lowers, and its key constructs survive.
#[test]
fn the_first_party_corpus_lowers() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/eu4");
    let sources = crate::bundle::load_directory(&directory).expect("first-party source directory");
    let ir = lower(&sources.files, sources.game).expect("rules/eu4 lowers");

    assert_eq!(
        ir.files.len(),
        sources
            .files
            .iter()
            .map(|(_, file)| file.files.len())
            .sum::<usize>(),
        "every `files` entry survives, including the dedicated .gfx rule"
    );
    let (_, gfx) = ir
        .file_rule(&LogicalPath::parse("interface/test.gfx").unwrap())
        .expect("interface .gfx files are classified");
    assert!(
        matches!(gfx.root, RootRule::Schema(schema) if ir.strings().resolve(ir.schema(schema).name) == "sprite_file")
    );
    assert!(ir.schemas.len() > 1_000, "{} schemas", ir.schemas.len());
    // Restored inherited patterns and explicit rebasing of wrapper `self`
    // bodies add authored positions beyond the initial conversion. Keep
    // a bounded arena budget so accidental flattening still fails loudly.
    assert!(
        (5_000..16_000).contains(&ir.fields.len()),
        "{} fields, including restored patterns and wrapper overrides",
        ir.fields.len()
    );
    assert!(
        ir.matchers.len() < 5_000,
        "the matcher arena deduplicates: {} matchers",
        ir.matchers.len()
    );
    assert_eq!(
        ir.provenance.len(),
        ir.fields.len(),
        "every field has one origin"
    );
    assert!(
        ir.strings().lookup_verbatim("$unbound").is_none(),
        "no instance argument is left unbound"
    );
    assert_eq!(
        ir.type_info(ir.type_by_name("event").expect("event"))
            .subtypes
            .len(),
        4
    );
    assert_eq!(
        ir.scopes.links.len(),
        21,
        "global scope links survive; context-specific iterators remain fields"
    );

    let values = ir
        .scopes
        .links
        .iter()
        .filter(|link| link.value_only)
        .map(|link| ir.strings().resolve(link.name))
        .collect::<Vec<_>>();
    assert_eq!(values, ["capital"]);
    assert!(ir.scopes.single_link_keys);

    // Authored scope groups instantiate the same parameterised body. Every
    // row stays covered exactly once, with its entry scope preserved.
    assert!(
        ir.enum_by_name("on_actions").is_none(),
        "unused column table is removed"
    );
    let file = ir
        .schema_by_name("on_actions_file")
        .expect("on_actions_file");
    let mut group_rows = std::collections::BTreeMap::new();
    let mut all_rows = std::collections::BTreeSet::new();
    let mut template_patterns = 0;
    for id in ir.schema(file).patterns.iter() {
        let field = ir.field(*id);
        // Static names and a dynamic fallback with the same scope use a
        // single field so an invalid child is diagnosed only once.
        let (id, shared) = match ir.matcher(field.key) {
            Matcher::Enum { id } => (*id, false),
            Matcher::Union(keys) => {
                let [names, template] = keys.as_ref() else {
                    panic!("expected an enum and a callback template");
                };
                assert!(matches!(ir.matcher(*template), Matcher::Pattern(_)));
                template_patterns += 1;
                let Matcher::Enum { id } = ir.matcher(*names) else {
                    panic!("expected a static callback group");
                };
                (*id, true)
            }
            other => panic!("unexpected on-action pattern {other:?}"),
        };
        let members = ir
            .enum_info(id)
            .rows
            .iter()
            .map(|row| row.name)
            .collect::<Vec<_>>();
        for member in &members {
            assert!(
                all_rows.insert(*member),
                "on-action groups must be disjoint"
            );
            let name = ir.strings().resolve(*member);
            assert!(
                ir.enum_doc(id, name).is_some(),
                "missing on-action note for {name}"
            );
        }
        let FieldValue::Block(body) = field.value else {
            panic!("a grouped pattern has a block body");
        };
        let schema = ir.schema(body);
        assert_eq!(ir.strings().resolve(schema.name), "on_action_body");
        let scope = field.scope.as_ref().expect("on-action entry scope");
        let registers: &[_] = if shared {
            &["root", "this", "from", "prev"]
        } else {
            &["root", "this"]
        };
        for &register in registers {
            assert!(scope.set.iter().any(|(name, value)| {
                ir.strings().resolve(*name) == register && *value == schema.arguments[0]
            }));
        }
        assert!(field.def.is_some(), "on-actions are indexed definitions");
        let group = ir.strings().resolve(ir.enum_info(id).name);
        assert_eq!(
            ir.strings().resolve(schema.arguments[0]),
            if matches!(group, "on_actions_province" | "on_actions_special_unit") {
                "province"
            } else {
                "country"
            }
        );
        assert_eq!(shared, group == "on_actions_country_self");
        if group == "on_actions_special_unit" {
            assert!(scope.set.iter().any(|(key, value)| {
                ir.strings().resolve(*key) == "from" && ir.strings().resolve(*value) == "country"
            }));
        }
        assert!(group_rows.insert(group, members.len()).is_none());
    }
    // Specific callbacks can set ROOT, THIS and FROM independently.
    for (&name, ids) in &ir.schema(file).exact {
        assert!(all_rows.insert(name), "callback also has a default scope");
        assert_eq!(ids.len(), 1);
        let field = ir.field(ids[0]);
        assert!(field.def.is_some());
        let FieldValue::Block(body) = field.value else {
            panic!("an on-action has a block body");
        };
        let schema = ir.schema(body);
        let scope = field.scope.as_ref().expect("callback entry scope");
        let current = scope
            .set
            .iter()
            .find(|(key, _)| ir.strings().resolve(*key) == "this")
            .unwrap()
            .1;
        if ir.strings().resolve(current) == "none" {
            assert_eq!(ir.strings().resolve(name), "on_trade_company_investment");
            assert_eq!(ir.strings().resolve(schema.name), "effect");
        } else {
            assert_eq!(ir.strings().resolve(schema.name), "on_action_body");
            assert_eq!(schema.arguments.as_ref(), &[current]);
        }
    }
    assert_eq!(all_rows.len(), 256, "all static callbacks survive");
    assert_eq!(
        template_patterns, 1,
        "the on_harmonized template stays one pattern"
    );
    assert_eq!(
        group_rows,
        std::collections::BTreeMap::from([
            ("on_actions_country", 52),
            ("on_actions_country_self", 11),
            ("on_actions_province", 13),
            ("on_actions_special_unit", 20),
        ]),
        "every on_actions row lands in exactly one group"
    );
    assert_eq!(ir.schema_instances("on_action_body").count(), 3);

    // Roots and scope links survive the corpus.
    assert!(
        ir.root_schema(&LogicalPath::parse("events/1.txt").unwrap())
            .is_some()
    );
    assert!(
        ir.root_schema(&LogicalPath::parse("decisions/a.txt").unwrap())
            .is_some()
    );
    let trigger = ir.schema_by_name("trigger").expect("the trigger schema");
    assert!(
        ir.schema(trigger)
            .patterns
            .iter()
            .any(|id| { matches!(ir.matcher(ir.field(*id).key), Matcher::Link) })
    );
    assert!(ir.scopes.links.iter().any(crate::ir::LinkInfo::is_template));
}

#[test]
fn repeated_mixin_reuses_closed_fields_but_not_inline_lists_or_overrides() {
    let source=serde_json::from_str(r#"{
        "files":{"test":{"path":"sample","root":"root"}},
        "mixins":{"details":{"fields":{
            "marker":{"value":"bool","card":"0..1"},
            "items":{"list":"int[0..]","card":"0..1"}
        }}},
        "schemas":{
            "root":{"fields":{
                "one":{"body":"one","card":"0..1"},
                "two":{"body":"two","card":"0..1"},
                "three":{"body":"three","card":"0..1"}
            }},
            "one":{"include":["details"]},
            "two":{"include":["details"]},
            "three":{"include":["details"],"fields":{"marker":{"value":"scalar","card":"0..1","override":true}}}
        }
    }"#).unwrap();
    let ir = lower(&[("shared.json".into(), source)], GameConfig::default()).unwrap();
    let find = |schema: &str, key: &str, shape| {
        ir.lookup(ir.schema_by_name(schema).unwrap(), key, shape)
            .next()
            .unwrap()
    };
    let marker = find("one", "marker", Shape::Scalar);
    assert_eq!(marker, find("two", "marker", Shape::Scalar));
    assert_ne!(marker, find("three", "marker", Shape::Scalar));
    let items = find("one", "items", Shape::Block);
    assert_ne!(
        ir.field(items).value,
        ir.field(find("two", "items", Shape::Block)).value
    );
}

#[test]
fn query_validation_includes_unused_schemas_without_exporting_them() {
    let source=serde_json::from_str(r#"{
        "files":{"sample":{"path":"test","root":"root"}},
        "schemas":{
            "root":{"fields":{"value":{"value":"valuesof<listed,key=kind>","card":"0..1"}}},
            "listed":{"fields":{"kind":{"value":"bool","card":"0..1"}}},
            "detached":{"fields":{"unused_key":{"list":"int[0..]","card":"0..*","doc":"validation only"}}}
        }
    }"#).unwrap();
    let sources = vec![("query.json".into(), source)];
    let (_, aliases, check) = compile::check_sources(&sources);
    assert!(check);
    let plain = Lowering::new(&sources, &aliases, GameConfig::default())
        .run(false)
        .unwrap();
    let verified = lower(&sources, GameConfig::default()).unwrap();
    assert_eq!(
        crate::bake::sorted_json(&plain).unwrap(),
        crate::bake::sorted_json(&verified).unwrap()
    );
    assert!(verified.schema_by_name("detached").is_none());
    assert!(
        verified
            .strings()
            .lookup_verbatim("validation only")
            .is_none()
    );
    assert!(verified.strings().lookup_verbatim("unused_key").is_none());
    for (id, spelling) in verified.strings().iter() {
        assert_eq!(verified.strings().lookup_verbatim(spelling), Some(id));
    }
}

#[test]
fn query_cycle_errors_match_checker_even_in_unreachable_schemas() {
    let source = serde_json::from_str(
        r#"{
        "files":{"sample":{"path":"test","root":"root"}},
        "schemas":{
            "root":{"fields":{"value":{"value":"bool","card":"0..1"}}},
            "unused":{"fields":{"value":{"value":"valuesof<other,key=value>","card":"0..1"}}},
            "other":{"fields":{"value":{"value":"valuesof<unused,key=value>","card":"0..1"}}}
        }
    }"#,
    )
    .unwrap();
    let sources = vec![("cycle.json".into(), source)];
    let expected = compile::check(&sources)
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .collect::<Vec<_>>();
    assert!(expected.iter().any(|d| d.message.contains("cycle")));
    let LowerError::Diagnostics(errors) = lower(&sources, GameConfig::default()).unwrap_err();
    assert_eq!(errors, expected);
}
