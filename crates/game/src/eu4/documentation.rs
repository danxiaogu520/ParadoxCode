//! Display text for EU4 rules, independent of the language of game data.

use std::sync::LazyLock;
use text::UiLanguage;

/// Only consult this table for rule-author notes. Script identifiers and
/// localisation from game files can happen to use exactly the same spelling.
#[must_use]
pub fn rule_documentation(language: UiLanguage, source: &str) -> &str {
    static CHINESE: LazyLock<Vec<&str>> = LazyLock::new(|| {
        include_str!(concat!(env!("OUT_DIR"), "/eu4.zh-CN.txt"))
            .split('\0')
            .collect()
    });
    if language == UiLanguage::Chinese
        && let Ok(ir) = &*super::FIRST_PARTY_IR
        && let Some(symbol) = ir.strings().lookup_verbatim(source)
        && let Some(&translated) = CHINESE.get(symbol.index())
        && !translated.is_empty()
    {
        return translated;
    }
    source
}

/// Heading for a field's containing schema. Nested schemas share the outer
/// category. Unknown categories retain the editor's English display convention.
#[must_use]
pub fn rule_context_heading(language: UiLanguage, schema: &str) -> String {
    const CHINESE: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/eu4.zh-CN.contexts.rs"));
    let context = schema.split("__").next().unwrap_or(schema);
    let context = context
        .strip_suffix("_body")
        .or_else(|| context.strip_suffix("_file"))
        .unwrap_or(context);
    let context = context.strip_prefix("root:").unwrap_or(context);
    if language == UiLanguage::Chinese
        && let Ok(index) = CHINESE.binary_search_by_key(&context, |&(name, _)| name)
    {
        return CHINESE[index].1.to_owned();
    }
    let name = context.replace('_', " ");
    let mut characters = name.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => name,
    }
}
