//! Adapt completion items and snippets to client capabilities.

use super::{SnapshotRequestContext, bounded_results, completion_sort_text};
use crate::protocol::{
    RpcError, cancelled_error, completion_kind, range_to_lsp, typed_params, typed_value,
};
use crate::{INVALID_PARAMS, MAX_COMPLETION_RESULTS};
use ide::{CompletionKind, complete_for_protocol_with_cancellation, completion_resolve};
use lsp_types::{
    CompletionItem, CompletionList, CompletionResponse, CompletionTextEdit, InsertTextFormat,
    TextEdit,
};
use serde_json::Value;
use text::TextRange;

impl SnapshotRequestContext {
    pub(super) fn completion(
        &self,
        params: Option<&Value>,
    ) -> Result<CompletionResponse, RpcError> {
        let (id, position) = self.document_position(params)?;
        let result = complete_for_protocol_with_cancellation(
            &self.snapshot,
            &id,
            position,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("document is not open", "文档尚未打开"),
            )
        })?;
        self.ensure_active()?;
        let (completion_items, truncated) = bounded_results(result.items, MAX_COMPLETION_RESULTS);
        let is_incomplete = truncated || !result.coverage.is_complete();
        let items = completion_items
            .into_iter()
            .enumerate()
            .map(|(ordinal, item)| {
                let snippet_supported = self.completion_preferences.snippets;
                let insert_text = if snippet_supported || !item.is_snippet {
                    item.insert_text
                } else {
                    let start = usize::try_from(item.replacement_range.start())
                        .unwrap_or(0)
                        .min(document.text().len());
                    let base_indent = line_base_indent(document.text(), start);
                    strip_snippet_placeholders(&item.insert_text, &base_indent)
                };
                CompletionItem {
                    label: item.label,
                    kind: Some(completion_kind(item.kind)),
                    detail: Some(item.detail),
                    documentation: item.documentation.map(|doc| self.completion_preferences.documentation(doc)),
                    deprecated: Some(item.deprecated),
                    // `sort_score` is a packed lexicographic rank. The ordinal makes the
                    // fixed-width sort key unique within a response, so clients cannot replace
                    // the analysis tie-break with a case-sensitive label comparison.
                    sort_text: Some(completion_sort_text(item.sort_score, ordinal)),
                    insert_text: Some(insert_text.clone()),
                    insert_text_format: Some(if snippet_supported && item.is_snippet {
                        InsertTextFormat::SNIPPET
                    } else {
                        InsertTextFormat::PLAIN_TEXT
                    }),
                    data: item.template_evidence.map_or_else(||item.resolve_data.clone().map(Value::String), |evidence|
                        Some(serde_json::json!({"template":{
                            "validation":match evidence.validation {ide::TemplateValidation::Valid=>"valid",ide::TemplateValidation::Invalid=>"invalid",ide::TemplateValidation::Unknown=>"unknown"},
                            "witness":evidence.witness,"interpretations":evidence.interpretations.iter().map(|proof|serde_json::json!({
                                "schema":proof.schema,"fields":proof.fields,"container":{"start":proof.container.start(),"end":proof.container.end()},"conditional":proof.conditional
                            })).collect::<Vec<_>>(),"revision":result.revision},"resolve":item.resolve_data}))),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: range_to_lsp(
                            document.line_index(),
                            document.text(),
                            item.replacement_range,
                        ),
                        new_text: insert_text,
                    })),
                    ..CompletionItem::default()
                }
            })
            .collect::<Vec<_>>();
        self.ensure_active()?;
        Ok(CompletionResponse::List(CompletionList {
            is_incomplete,
            items,
        }))
    }

    pub(super) fn completion_resolve(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<CompletionItem>(params, "completionItem/resolve")?;
        self.ensure_active()?;
        if params
            .data
            .as_ref()
            .and_then(|data| data.get("template"))
            .and_then(|data| data.get("revision"))
            .and_then(Value::as_u64)
            .is_some_and(|revision| revision != self.snapshot.revision())
        {
            return typed_value(params, "completionItem/resolve stale response");
        }
        let data = params
            .data
            .as_ref()
            .and_then(|value| {
                value
                    .as_str()
                    .or_else(|| value.get("resolve").and_then(Value::as_str))
            })
            .unwrap_or_default()
            .to_owned();
        let item = ide::CompletionItem {
            is_snippet: false,
            template_evidence: None,
            label: params.label.clone(),
            kind: CompletionKind::Key,
            detail: String::new(),
            documentation: None,
            replacement_range: TextRange::empty(0),
            insert_text: params.label.clone(),
            sort_score: 0,
            deprecated: false,
            resolve_data: (!data.is_empty()).then_some(data),
        };
        let mut resolved = completion_resolve(&self.snapshot, &item);
        if let Some(documentation) = resolved.documentation.take() {
            let mut result = params;
            result.documentation = Some(self.completion_preferences.documentation(documentation));
            return typed_value(result, "completionItem/resolve response");
        }
        typed_value(params, "completionItem/resolve response")
    }
}

/// Removes LSP snippet placeholders (`$0`, `$1`, …) so a snippet-shaped insert text can be
/// delivered as plain text to clients without snippet support. Placeholder lines left empty by
/// the removal are dropped so the block skeleton stays tidy.
///
/// Snippet bodies carry relative indentation only, because snippet-capable clients re-indent
/// multi-line snippets to the insertion line. A plain-text edit has no such re-indenting, so the
/// absolute leading whitespace of the insertion line is re-applied to every continuation line.
pub(crate) fn strip_snippet_placeholders(text: &str, base_indent: &str) -> String {
    let stripped = ide::snippet_plain_text(text);
    stripped
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            if index == 0 {
                line.to_owned()
            } else {
                format!("{base_indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Returns the leading spaces and tabs on the line containing a byte offset.
fn line_base_indent(source: &str, position: usize) -> String {
    let mut position = position.min(source.len());
    while position > 0 && !source.is_char_boundary(position) {
        position -= 1;
    }
    let line_start = source[..position].rfind('\n').map_or(0, |index| index + 1);
    let prefix = &source[line_start..position];
    if prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
        prefix.to_owned()
    } else {
        String::new()
    }
}
