//! Search rule documentation for the editor.

use crate::{CancellationToken, Cancelled};
use engine::AnalysisSnapshot;

#[derive(Clone, Debug)]
pub struct EditorRule {
    pub id: String,
    pub name: String,
    pub context: String,
    pub documentation: String,
    pub allowed_scopes: Vec<String>,
    pub push_scope: Option<String>,
    pub value_requirement: String,
    pub minimum: u32,
    pub maximum: Option<u32>,
    pub deprecated: bool,
}

/// Query the current first-party IR, retaining same-named contracts in distinct schemas
/// and discoverable pattern keys. Scope filtering includes unrestricted declarations.
pub fn editor_rule_search(
    snapshot: &AnalysisSnapshot,
    query: &str,
    context: Option<&str>,
    scope: Option<&str>,
    cancellation: &CancellationToken,
) -> Result<Vec<EditorRule>, Cancelled> {
    let ir = snapshot.ir();
    let lang = snapshot.ui_language();
    let query = query.to_lowercase();
    // Schemas share fields. Test each contract once, but render every matching
    // occurrence in its own context (notably for SelfBlock and result IDs).
    let mut matches = vec![None; ir.fields.len()];
    let mut result = Vec::new();
    for (schema_index, schema) in ir.schemas.iter().enumerate() {
        cancellation.checkpoint()?;
        let name = ir.strings.resolve(schema.name);
        if context.is_some_and(|context| context != name) {
            continue;
        }
        let mut fields = Vec::new();
        for id in schema
            .exact
            .values()
            .flatten()
            .copied()
            .chain(schema.patterns.iter().copied())
        {
            cancellation.checkpoint()?;
            if *matches[id.index()].get_or_insert_with(|| {
                let field = ir.field(id);
                if scope.is_some_and(|scope| {
                    field.scope.as_ref().is_some_and(|effect| {
                        !effect.scopes_in.is_empty()
                            && !effect
                                .scopes_in
                                .iter()
                                .any(|s| ir.strings.resolve(*s) == scope)
                    })
                }) {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                let label_matches = match ir.matcher(field.key) {
                    rules::ir::Matcher::Literal(value) => {
                        ir.strings.resolve(*value).to_lowercase().contains(&query)
                    }
                    _ => crate::ir_matcher_description(ir, field.key)
                        .to_lowercase()
                        .contains(&query),
                };
                label_matches
                    || field.doc.is_some_and(|doc| {
                        let source = ir.strings.resolve(doc);
                        // Existing English queries still find their rules in a Chinese UI.
                        source.to_lowercase().contains(&query)
                            || (lang == text::UiLanguage::Chinese
                                && game::rule_documentation(lang, source)
                                    .to_lowercase()
                                    .contains(&query))
                    })
            }) {
                fields.push(id);
            }
        }
        fields.sort_by_key(|field| field.index());
        fields.dedup();
        for field_id in fields {
            cancellation.checkpoint()?;
            let field = ir.field(field_id);
            let label = match ir.matcher(field.key) {
                rules::ir::Matcher::Literal(value) => ir.strings.resolve(*value).to_owned(),
                _ => crate::ir_matcher_description(ir, field.key),
            };
            let doc = field
                .doc
                .map(|doc| game::rule_documentation(lang, ir.strings.resolve(doc)))
                .unwrap_or("");
            let allowed = field
                .scope
                .as_ref()
                .map(|scope| {
                    scope
                        .scopes_in
                        .iter()
                        .map(|name| ir.strings.resolve(*name).to_owned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let requirement = match field.value {
                rules::ir::FieldValue::Scalar(matcher) => {
                    crate::ir::semantic::describe(snapshot.ui_language(), ir, matcher)
                }
                rules::ir::FieldValue::Block(schema) => {
                    text::localized!(
                        snapshot.ui_language(),
                        "block: {}",
                        "代码块：{}",
                        ir.strings.resolve(ir.schema(schema).name)
                    )
                }
                rules::ir::FieldValue::SelfBlock => {
                    text::localized!(snapshot.ui_language(), "block: {name}", "代码块：{name}")
                }
            };
            result.push(EditorRule {
                id: format!("ir:{schema_index}:{}", field_id.index()),
                name: label,
                context: name.to_owned(),
                documentation: doc.to_owned(),
                allowed_scopes: allowed,
                push_scope: field
                    .scope
                    .as_ref()
                    .and_then(|scope| scope.push)
                    .map(|name| ir.strings.resolve(name).to_owned()),
                value_requirement: requirement,
                minimum: field.card.min,
                maximum: field.card.max,
                deprecated: field.deprecated,
            });
        }
    }
    Ok(result)
}
