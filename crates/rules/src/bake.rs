//! Deterministic compilation for build-time embedding. Invalid sources never produce a payload.

use std::path::Path;

/// Checked arena and its deterministic serialized payload.
pub struct BakedRules {
    pub ir: crate::ir::RulesIr,
    pub bytes: Vec<u8>,
}

/// Checks and lowers a source bundle, then serializes its arena with sorted JSON object keys.
///
/// # Errors
/// Returns a source, semantic-check, or serialization error. No output is written on failure.
pub fn compile(directory: &Path) -> Result<BakedRules, String> {
    let ir = compile_arena(directory)?;
    let bytes = sorted_json(&ir).map_err(|error| error.to_string())?;
    Ok(BakedRules { ir, bytes })
}

// All maps need canonical key order, but keeping every field and schema as
// a JSON value until the end raises the peak working set.
// Sort one row at a time. Array order, including overloads, stays unchanged.
struct Sorted<'a, T>(&'a T);

impl<T: serde::Serialize> serde::Serialize for Sorted<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut value = serde_json::to_value(self.0).map_err(serde::ser::Error::custom)?;
        value.sort_all_objects();
        serde::Serialize::serialize(&value, serializer)
    }
}

pub(crate) struct Rows<'a, T>(pub &'a [T]);

impl<T: serde::Serialize> serde::Serialize for Rows<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Sorted))
    }
}

pub(crate) fn sorted_json(ir: &crate::ir::RulesIr) -> Result<Vec<u8>, serde_json::Error> {
    use serde::{Serializer, ser::SerializeMap};

    let mut bytes = Vec::new();
    let mut output = serde_json::Serializer::new(&mut bytes);
    let mut map = output.serialize_map(None)?;
    // Keep the same top-level order as Value::sort_all_objects. The bake
    // test compares these bytes to serializing the entire derived model.
    map.serialize_entry("enums", &Rows(&ir.enums))?;
    map.serialize_entry("fields", &Rows(&ir.fields))?;
    map.serialize_entry("files", &Rows(&ir.files))?;
    map.serialize_entry("game", &Sorted(&ir.game))?;
    map.serialize_entry("game_id", &ir.game_id)?;
    map.serialize_entry("matchers", &Rows(&ir.matchers))?;
    map.serialize_entry("provenance", &Rows(&ir.provenance))?;
    map.serialize_entry("schemas", &Rows(&ir.schemas))?;
    map.serialize_entry("scopes", &Sorted(&ir.scopes))?;
    // Only one key and an ordered list of spellings.
    map.serialize_entry("strings", &ir.strings)?;
    map.serialize_entry("traits", &Rows(&ir.traits))?;
    map.serialize_entry("types", &Rows(&ir.types))?;
    map.end()?;
    Ok(bytes)
}

/// Checks and lowers a source bundle without serializing it.
///
/// # Errors
/// Returns diagnostics if the bundle cannot be read, checked or lowered.
pub fn compile_arena(directory: &Path) -> Result<crate::ir::RulesIr, String> {
    let sources = crate::bundle::load_directory(directory).map_err(|error| error.to_string())?;
    let ir = crate::lower::lower(&sources.files, sources.game).map_err(|error| {
        let diagnostics = error
            .diagnostics()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        format!("{error}\n{diagnostics}")
    })?;
    if let Some(spec) = &ir.game.profile.mission_view
        && ir.type_by_name(&spec.symbol_kind).is_none()
    {
        return Err(format!(
            "mission_view.symbol_kind `{}` is not a declared type",
            spec.symbol_kind
        ));
    }
    Ok(ir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_aliases_bake_to_the_inline_matchers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("game.json"),
            r#"{"game_id":"test","source_format_version":15}"#,
        )
        .unwrap();
        let source = r#"{
            "files": {"test": {"path": "test", "root": "test"}},
            "schemas": {"test": {"fields": {
                "value": {"value": "'outer:{alias<choice>}' | int", "card": "0..1"}
            }}}
        }"#;
        let inline = source.replace("alias<choice>", "'first' | 'second' | bool");
        std::fs::write(root.join("rules.json"), inline).unwrap();
        let expected = compile(root).unwrap();

        std::fs::write(root.join("rules.json"), source).unwrap();
        std::fs::write(
            root.join("aliases.json"),
            r#"{"aliases": {"choice": "alias<words> | bool", "words": "'first' | 'second'"}}"#,
        )
        .unwrap();
        let actual = compile(root).unwrap();
        assert!(actual.bytes == expected.bytes);
    }

    #[test]
    fn representative_bake_is_reproducible_and_round_trips() {
        // Corpus acceptance remains covered by lower::tests and first_party_ir.
        // Reproducible serialization needs representative fields, not two full
        // first-party corpus compilations for each test run.
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::write(
            root.join("game.json"),
            r#"{"game_id":"test","source_format_version":15}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("rules.json"),
            r#"{
                "types": {"event": {}},
                "files": {"events": {"path": "events", "ext": "txt", "root": "on_actions_file"}},
                "schemas": {"on_actions_file": {"fields": {
                    "id": {"value": "def<event>", "card": "1"},
                    "enabled": {"value": "bool", "card": "0..1"}
                }}}
            }"#,
        )
        .unwrap();
        let first = compile(root).expect("bake");
        let second = compile(root).expect("rebake");
        assert_eq!(first.ir.fingerprint(), second.ir.fingerprint());
        assert_eq!(first.bytes, second.bytes);
        let mut canonical = serde_json::to_value(&first.ir).unwrap();
        canonical.sort_all_objects();
        assert_eq!(first.bytes, serde_json::to_vec(&canonical).unwrap());
        let ir = crate::ir::RulesIr::from_baked(&first.bytes).expect("decode");
        assert_eq!(ir.fingerprint(), first.ir.fingerprint());
        assert!(ir.schema_by_name("on_actions_file").is_some());
        assert!(ir.type_by_name("event").is_some());
        assert!(
            ir.file_rule(&text::LogicalPath::parse("events/example.txt").unwrap())
                .is_some()
        );
    }
}
