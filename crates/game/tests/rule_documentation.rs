//! Check source coverage, including notes in unused schemas omitted from the IR.

use std::{collections::BTreeSet, fs, path::Path};

use game::{first_party_ir, rule_context_heading, rule_documentation};
use rules::source::{EnumSpec, FieldOverloads, ParameterDocsSpec, RuleFile, SchemaSpec};
use text::UiLanguage::{Chinese, English};

fn collect<'a>(file: &'a RuleFile, notes: &mut BTreeSet<&'a str>) {
    let blocks = file.schemas.values().filter_map(|schema| match schema {
        SchemaSpec::Block(block) => Some(block),
        SchemaSpec::List { .. } => None,
    });
    for block in blocks.clone() {
        notes.extend(block.unmatched_key_docs.values().map(String::as_str));
        notes.extend(
            block
                .patterns
                .iter()
                .filter_map(|field| field.doc.as_deref()),
        );
    }
    let fields = blocks
        .map(|block| &block.fields)
        .chain(file.mixins.values().map(|mixin| &mixin.fields));
    for overload in fields.flat_map(|fields| fields.values()) {
        let variants = match overload {
            FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
            FieldOverloads::Many(fields) => fields.as_slice(),
        };
        notes.extend(variants.iter().filter_map(|field| field.doc.as_deref()));
    }
    for ty in file.types.values() {
        notes.extend(ty.docs.values().map(String::as_str));
        notes.extend(ty.doc_prefixes.values().map(String::as_str));
        for params in ty.parameter_docs.values() {
            if let ParameterDocsSpec::Inline(entries) = params {
                notes.extend(entries.values().map(String::as_str));
            }
        }
    }
    for group in file.enums.values() {
        if let EnumSpec::Localised(group) = group {
            notes.extend(group.docs.values().map(String::as_str));
        }
    }
    for category in file.files.values() {
        notes.extend(
            category
                .load_warnings
                .iter()
                .map(|warning| warning.message.as_str()),
        );
    }
}

fn code_spans(note: &str) -> Vec<&str> {
    let mut spans: Vec<_> = note.split('`').skip(1).step_by(2).collect();
    spans.sort_unstable();
    spans
}

fn has_chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn chinese_translations_cover_the_rule_sources_and_preserve_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules");
    let sources = rules::bundle::load_directory(&root.join("eu4")).unwrap();
    let mut missing = BTreeSet::new();
    for (_, file) in &sources.files {
        collect(file, &mut missing);
    }
    let ir = first_party_ir().unwrap();
    for entry in fs::read_dir(root.join("i18n/eu4/zh-CN/docs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let pairs: Vec<(String, String)> =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (source, translated) in pairs {
            assert!(
                missing.remove(source.as_str()),
                "{}: duplicate or stale source {source:?}",
                path.display()
            );
            assert_ne!(source, translated);
            assert!(has_chinese(&translated), "{source}");
            assert_eq!(code_spans(&source), code_spans(&translated), "{source}");
            assert_eq!(rule_documentation(English, &source), source);
            if ir.strings().lookup_verbatim(&source).is_some() {
                assert_eq!(rule_documentation(Chinese, &source), translated, "{source}");
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} untranslated notes, starting with {:?}",
        missing.len(),
        missing.first()
    );
    for fallback in ["Unknown rule note.", "add_prestige", ""] {
        assert_eq!(rule_documentation(Chinese, fallback), fallback);
    }
}

#[test]
fn field_context_headings_follow_the_client_language() {
    let ir = first_party_ir().unwrap();
    for schema in &ir.schemas {
        if schema.exact.is_empty() && schema.patterns.is_empty() {
            continue;
        }
        let name = ir.strings().resolve(schema.name);
        let heading = rule_context_heading(Chinese, name);
        assert!(has_chinese(&heading), "{name}");
    }
    for (schema, english, chinese) in [
        ("root:event_body__option", "Event", "事件"),
        ("trigger", "Trigger", "触发条件"),
        ("mission_series_file", "Mission series", "任务系列"),
        ("unknown_context", "Unknown context", "Unknown context"),
    ] {
        assert_eq!(rule_context_heading(English, schema), english);
        assert_eq!(rule_context_heading(Chinese, schema), chinese);
    }
}
