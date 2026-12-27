//! Canonical source formatting and mechanical expansion of language defaults.

use serde_json::{Value, json};

use crate::source::RuleFile;

/// Formats one parsed source file without reordering overloads, patterns or enum members.
///
/// Expanded output spells out defaults; compact output omits them. Declaration names and
/// literal values are never treated as default-valued structure members.
pub fn render(source: &RuleFile, expanded: bool) -> Result<String, serde_json::Error> {
    let mut value = serde_json::to_value(source)?;
    for spec in value["files"]
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        if spec["root"].is_object() {
            field(&mut spec["root"], expanded);
        }
        defaults(
            spec,
            expanded,
            &[
                ("ext", Value::Null),
                ("file", Value::Null),
                ("strict", json!(false)),
                ("exclude", json!([])),
                ("load_warnings", json!([])),
                ("parser", json!("script")),
                ("root", Value::Null),
            ],
        );
    }
    for spec in value["schemas"]
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        if spec.get("list").is_none() {
            fields(&mut spec["fields"], expanded);
            for pattern in spec["patterns"].as_array_mut().into_iter().flatten() {
                field(pattern, expanded);
            }
            for form in spec["forms"].as_array_mut().into_iter().flatten() {
                defaults(
                    form,
                    expanded,
                    &[
                        ("fields", json!({})),
                        ("patterns", json!({})),
                        ("values", json!({})),
                    ],
                );
            }
            defaults(
                spec,
                expanded,
                &[
                    ("field_key_loc", Value::Null),
                    ("include", json!([])),
                    ("fields", json!({})),
                    ("patterns", json!([])),
                    ("items", Value::Null),
                    ("forms", json!([])),
                    ("reader", Value::Null),
                    ("open", json!(false)),
                ],
            );
        }
    }
    for spec in value["mixins"]
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        fields(&mut spec["fields"], expanded);
        defaults(
            spec,
            expanded,
            &[("fields", json!({})), ("field_key_loc", Value::Null)],
        );
    }
    for spec in value["types"]
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        for implementation in spec["impl"]
            .as_object_mut()
            .into_iter()
            .flat_map(|m| m.values_mut())
        {
            for binding in implementation
                .as_object_mut()
                .into_iter()
                .flat_map(|m| m.values_mut())
            {
                if binding.is_object() {
                    defaults(
                        binding,
                        expanded,
                        &[
                            ("loc", Value::Null),
                            ("sprite", Value::Null),
                            ("strip_prefix", Value::Null),
                            ("required", json!(false)),
                        ],
                    );
                }
            }
        }
        defaults(
            spec,
            expanded,
            &[
                ("resolution", json!("independent")),
                ("case_sensitive", json!(false)),
                ("capture_scope", json!(false)),
                ("track_callers", json!(false)),
                ("numeric_id_max", Value::Null),
                ("subtypes", json!({})),
                ("open", json!(false)),
                ("builtin", json!([])),
                ("impl", json!({})),
            ],
        );
    }
    if value["scopes"].is_object() {
        let scopes = &mut value["scopes"];
        for register in scopes["registers"]
            .as_object_mut()
            .into_iter()
            .flat_map(|m| m.values_mut())
        {
            defaults(register, expanded, &[("chain", json!(false))]);
        }
        for link in scopes["links"]
            .as_object_mut()
            .into_iter()
            .flat_map(|m| m.values_mut())
        {
            defaults(link, expanded, &[("value_only", json!(false))]);
        }
        defaults(
            scopes,
            expanded,
            &[
                ("single_link_keys", json!(false)),
                ("types", json!([])),
                ("registers", json!({})),
                ("links", json!({})),
                ("compat", json!([])),
            ],
        );
    }
    defaults(
        &mut value,
        expanded,
        &[
            ("files", json!({})),
            ("schemas", json!({})),
            ("mixins", json!({})),
            ("aliases", json!({})),
            ("types", json!({})),
            ("traits", json!({})),
            ("enums", json!({})),
            ("scopes", Value::Null),
        ],
    );
    value.sort_all_objects();
    Ok(serde_json::to_string_pretty(&value)? + "\n")
}

fn fields(value: &mut Value, expanded: bool) {
    for overloads in value
        .as_object_mut()
        .into_iter()
        .flat_map(|m| m.values_mut())
    {
        if let Some([only]) = overloads.as_array_mut().map(Vec::as_mut_slice) {
            *overloads = only.take();
        }
        if let Some(overloads) = overloads.as_array_mut() {
            for spec in overloads {
                field(spec, expanded);
            }
        } else {
            field(overloads, expanded);
        }
    }
}

fn field(value: &mut Value, expanded: bool) {
    if value["scope"].is_object() {
        defaults(
            &mut value["scope"],
            expanded,
            &[
                ("entry", json!([])),
                ("in", json!([])),
                ("push", Value::Null),
                ("set", json!({})),
            ],
        );
    }
    if value["def"].is_object() {
        defaults(
            &mut value["def"],
            expanded,
            &[
                ("name", json!("key")),
                ("strip_prefix", Value::Null),
                ("strip_suffix", Value::Null),
            ],
        );
    }
    if value["control"].is_object() {
        defaults(
            &mut value["control"],
            expanded,
            &[
                ("guard", Value::Null),
                ("chain", json!([])),
                ("op", Value::Null),
                ("on", Value::Null),
                ("selector_schema", Value::Null),
            ],
        );
    }
    defaults(
        value,
        expanded,
        &[
            ("key", Value::Null),
            ("key_loc", Value::Null),
            ("decimal_places", Value::Null),
            ("auto_radix", json!(false)),
            ("min_literal_id", Value::Null),
            ("at_suffix", Value::Null),
            ("default", Value::Null),
            ("repeat", Value::Null),
            ("repeat_as_reference", json!(false)),
            ("value", Value::Null),
            ("body", Value::Null),
            ("list", Value::Null),
            ("scope", Value::Null),
            ("def", Value::Null),
            ("control", Value::Null),
            ("doc", Value::Null),
            ("severity", json!("error")),
            ("deprecated", json!(false)),
            ("override", json!(false)),
        ],
    );
}

fn defaults(value: &mut Value, expanded: bool, defaults: &[(&str, Value)]) {
    let object = value.as_object_mut().expect("source structure object");
    for (key, default) in defaults {
        if expanded {
            if object.get(*key).is_none_or(Value::is_null) {
                object.insert((*key).to_owned(), default.clone());
            }
        } else if object
            .get(*key)
            .is_some_and(|v| v.is_null() || v == default)
        {
            object.remove(*key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::GameConfig;
    use crate::{GameProfile, lower};

    #[test]
    fn file_policy_and_deprecation_survive_both_formatting_modes() {
        use crate::ir::FileResolution::{Merge, ReplaceByPath};
        use crate::source::SourceFileResolution;
        let source: RuleFile = serde_json::from_value(json!({
            "files": {
                "inherited": {"path":"a", "root":"s"},
                "merged": {"path":"b", "root":"s", "resolution":"merge"},
                "replaced": {"path":"c", "root":"s", "resolution":"replace-by-path"}
            },
            "schemas":{"s":{"fields":{
                "current":{"value":"bool","card":"1"},
                "old":{"value":"bool","card":"1","deprecated":true},
                "quiet":{"value":"bool","card":"1","deprecated":"silent"}
            }}}
        }))
        .unwrap();
        for expanded in [false, true] {
            let rendered = render(&source, expanded).unwrap();
            let parsed: RuleFile = serde_json::from_str(&rendered).unwrap();
            for (name, rule) in &source.files {
                assert_eq!(parsed.files[name].resolution, rule.resolution);
            }
            for policy in [
                SourceFileResolution::Merge,
                SourceFileResolution::ReplaceByPath,
            ] {
                let mut profile = GameProfile::empty("test");
                profile.default_file_resolution = policy;
                let ir = lower::lower(
                    &[("test.json".into(), parsed.clone())],
                    GameConfig { profile },
                )
                .unwrap();
                let inherited = if policy == SourceFileResolution::Merge {
                    Merge
                } else {
                    ReplaceByPath
                };
                for (name, expected) in [
                    ("inherited", inherited),
                    ("merged", Merge),
                    ("replaced", ReplaceByPath),
                ] {
                    let file = ir
                        .files
                        .iter()
                        .find(|f| ir.strings().resolve(f.name) == name)
                        .unwrap();
                    assert_eq!(file.resolution, expected);
                }
                let schema = ir.schema(ir.schema_by_name("s").unwrap());
                for (name, marked, diagnostic) in [
                    ("current", false, None),
                    ("old", true, None),
                    ("quiet", true, Some(false)),
                ] {
                    let field =
                        ir.field(schema.exact[&ir.strings().lookup_folded(name).unwrap()][0]);
                    assert_eq!(
                        (field.deprecated, field.deprecation_diagnostic),
                        (marked, diagnostic)
                    );
                }
            }
        }
    }

    #[test]
    fn readers_bind_included_fields_and_roundtrip_as_part_of_the_rule_hash() {
        let mut hashes = Vec::new();
        for fallback in ["all", "one"] {
            let source: RuleFile = serde_json::from_value(json!({
                "files":{"test":{"path":"test","root":"s"}},
                "enums":{"kinds":["distinct","again"]},
                "mixins":{"m":{"fields":{"n":{"value":"int","card":"0..1"}}}},
                "schemas":{"s":{"include":["m"],"fields":{"select":{"value":"enum<kinds>","card":"0..1","repeat":"last"}},
                    "reader":{"kind":"sample","entry":"sample","amount":"N","mode":"select","distinct":"distinct","repeating":"again","fallback":fallback}}}
            })).unwrap();
            for expanded in [false, true] {
                let rendered = render(&source, expanded).unwrap();
                let parsed: RuleFile = serde_json::from_str(&rendered).unwrap();
                assert_eq!(render(&parsed, expanded).unwrap(), rendered);
                let ir =
                    lower::lower(&[("sample.json".into(), parsed)], GameConfig::default()).unwrap();
                let schema = ir.schema_by_name("s").unwrap();
                let Some(crate::reader::BlockReader::Sample { amount, .. }) =
                    ir.schema(schema).reader.as_deref()
                else {
                    panic!("missing reader")
                };
                assert_eq!(
                    Some(*amount),
                    ir.lookup_exact(schema, "n", crate::ir::Shape::Scalar)
                        .next()
                );
                hashes.push(ir.rule_hash());
            }
        }
        assert_eq!(hashes[0], hashes[1]);
        assert_eq!(hashes[2], hashes[3]);
        assert_ne!(hashes[0], hashes[2]);
    }

    #[test]
    fn scalar_defaults_survive_formatting_and_affect_the_rule_hash() {
        let mut hashes = Vec::new();
        for value in ["yes", "no"] {
            let source:RuleFile=serde_json::from_value(json!({
                "files":{"test":{"path":"test","root":"s"}},
                "schemas":{"s":{"fields":{"default":{"value":"bool","card":"0..1","default":value}}}}
            })).unwrap();
            for expanded in [false, true] {
                let rendered = render(&source, expanded).unwrap();
                let parsed: RuleFile = serde_json::from_str(&rendered).unwrap();
                assert_eq!(render(&parsed, expanded).unwrap(), rendered);
                let ir =
                    lower::lower(&[("test.json".into(), parsed)], GameConfig::default()).unwrap();
                let schema = ir.schema(ir.schema_by_name("s").unwrap());
                let field =
                    ir.field(schema.exact[&ir.strings.lookup_folded("default").unwrap()][0]);
                assert_eq!(ir.strings.resolve(field.default.unwrap()), value);
                hashes.push(ir.rule_hash());
            }
        }
        assert_eq!(hashes[0], hashes[1]);
        assert_eq!(hashes[2], hashes[3]);
        assert_ne!(hashes[0], hashes[2]);
    }

    #[test]
    fn repeat_policy_roundtrips_and_invalidates_rule_hash() {
        let mut hashes = Vec::new();
        for policy in ["first", "last"] {
            let source: RuleFile = serde_json::from_value(json!({
                "files":{"test":{"path":"test","root":"s"}},
                "schemas":{"s":{"fields":{"flag":{"value":"bool","card":"0..*","repeat":policy}},
                    "forms":[{"fields":{"flag":"2"},"values":{"flag":"yes"}}]}}
            }))
            .unwrap();
            for expanded in [false, true] {
                let parsed: RuleFile =
                    serde_json::from_str(&render(&source, expanded).unwrap()).unwrap();
                assert_eq!(
                    render(&parsed, expanded).unwrap(),
                    render(&source, expanded).unwrap()
                );
                let ir =
                    lower::lower(&[("test.json".into(), parsed)], GameConfig::default()).unwrap();
                hashes.push(ir.rule_hash());
            }
        }
        assert_eq!(hashes[0], hashes[1]);
        assert_eq!(hashes[2], hashes[3]);
        assert_ne!(hashes[0], hashes[2]);
    }

    #[test]
    fn singleton_overloads_format_as_plain_fields() {
        let spec = json!({"value": "bool", "card": "0..1", "override": true});
        let source: RuleFile = serde_json::from_value(json!({
            "schemas": {"s": {"fields": {"foo": [spec]}}},
            "mixins": {"m": {"fields": {"bar": [spec]}}}
        }))
        .unwrap();
        for expanded in [false, true] {
            let rendered = render(&source, expanded).unwrap();
            let value: Value = serde_json::from_str(&rendered).unwrap();
            for field in [
                &value["schemas"]["s"]["fields"]["foo"],
                &value["mixins"]["m"]["fields"]["bar"],
            ] {
                assert_eq!(field["value"], "bool");
                assert_eq!(field["card"], "0..1");
                assert_eq!(field["override"], true);
            }
            let parsed = serde_json::from_str(&rendered).unwrap();
            assert_eq!(render(&parsed, expanded).unwrap(), rendered);
        }
    }

    #[test]
    fn formatting_preserves_ir_and_order_in_both_modes() {
        let source: RuleFile = serde_json::from_value(json!({
            "files": {"test": {"path":"test", "root":"s"}},
            "schemas": {"s": {"fields": {
                "open": {"value":"bool", "card":"0..1", "deprecated":false},
                "items": [{"value":"int", "card":"0..*"}, {"value":"'other'", "card":"0..*"}],
                "decl": {"value":"enum<choices>", "card":"0..*"}
            }, "patterns":[{"key":"'z'", "value":"int", "card":"0..*"},
                           {"key":"'a'", "value":"int", "card":"0..*"}]}},
            "types": {"thing": {"impl":{"Localised":{"name":{"loc":"$"}}}}},
            "traits": {"Localised":{}}, "enums":{"choices":["z","a"]}
        }))
        .unwrap();
        let compile = |source| {
            lower::lower(
                &[("test.json".into(), source)],
                GameConfig {
                    profile: GameProfile::empty("test"),
                },
            )
            .unwrap()
            .fingerprint()
        };
        let expected = compile(source.clone());
        for expanded in [false, true] {
            let rendered = render(&source, expanded).unwrap();
            let parsed: RuleFile = serde_json::from_str(&rendered).unwrap();
            assert_eq!(compile(parsed.clone()), expected);
            assert_eq!(render(&parsed, expanded).unwrap(), rendered);
            let value: Value = serde_json::from_str(&rendered).unwrap();
            assert!(value["schemas"]["s"]["fields"]["open"].is_object());
            assert_eq!(value["schemas"]["s"]["patterns"][0]["key"], "'z'");
            assert_eq!(value["schemas"]["s"]["fields"]["items"][0]["value"], "int");
            assert_eq!(value["enums"]["choices"], json!(["z", "a"]));
            assert_eq!(value["traits"]["Localised"], json!({}));
            assert_eq!(value["files"]["test"].get("parser").is_some(), expanded);
            assert_eq!(
                value["types"]["thing"]["impl"]["Localised"]["name"]
                    .get("required")
                    .is_some(),
                expanded
            );
        }
    }
}
