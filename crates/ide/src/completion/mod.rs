use crate::support::*;
use crate::types::*;
use engine::{AnalysisSnapshot, DocumentId};
use parser::FileFormat;
use text::{TextRange, TextSize};

mod ir;
mod localisation;
mod preparation;
mod support;
mod workers;

pub use preparation::{prewarm_completion, prewarm_completion_parallel};
pub(crate) use support::*;

/// Computes key, value, localisation, and symbol completion.
#[must_use]
pub fn complete(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
) -> CompletionResult {
    uncancelled(complete_with_cancellation(
        snapshot,
        document,
        position,
        &CancellationToken::new(),
    ))
}

/// Computes completion with cooperative cancellation checkpoints.
pub fn complete_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<CompletionResult, Cancelled> {
    complete_goal(snapshot, document, position, cancellation, false)
}
/// Computes identical protocol items and the same incomplete/complete flag.
/// Once an actual frontier is known, independent rejection proofs need not
/// enumerate further frontier reasons for items that cannot be returned.
pub fn complete_for_protocol_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<CompletionResult, Cancelled> {
    complete_goal(snapshot, document, position, cancellation, true)
}
fn complete_goal(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
    protocol: bool,
) -> Result<CompletionResult, Cancelled> {
    cancellation.checkpoint()?;
    if let Some(lua) = crate::lua::document(snapshot, document) {
        return Ok(CompletionResult {
            coverage: Default::default(),
            revision: snapshot.revision(),
            items: lua.complete(position, cancellation)?,
        });
    }
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(CompletionResult {
            coverage: Default::default(),
            revision: snapshot.revision(),
            items: Vec::new(),
        });
    };
    if input.format == FileFormat::Localisation {
        return localisation::complete(snapshot, &input, position, cancellation);
    }
    if let Some(items) = dynamic_parameter_completion(snapshot, &input, position, cancellation)? {
        return Ok(CompletionResult {
            coverage: Default::default(),
            revision: snapshot.revision(),
            items,
        });
    }
    let result = if protocol {
        ir::try_ir_completion_for_protocol(snapshot, &input, position, cancellation)?
    } else {
        ir::try_ir_completion(snapshot, &input, position, cancellation)?
    };
    let (items, coverage) = result.map_or_else(
        || (Vec::new(), Default::default()),
        |result| (result.value, result.coverage),
    );
    Ok(CompletionResult {
        revision: snapshot.revision(),
        items,
        coverage,
    })
}

fn dynamic_parameter_completion(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<CompletionItem>>, Cancelled> {
    if input.format != FileFormat::Script {
        return Ok(None);
    }
    let Some((replacement_range, prefix)) = dollar_parameter_fragment(&input.source, position)
    else {
        return Ok(None);
    };
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let Some(owner) = hir.definitions().iter().find(|definition| {
        position >= definition.range.start()
            && position <= definition.range.end()
            && crate::semantic::dynamic_definition_type(snapshot, &definition.kind)
    }) else {
        return Ok(None);
    };
    let name_prefix = prefix.strip_prefix('$').unwrap_or_default();
    let value_context = completion_value_context(input, position);
    let mut items = Vec::new();
    for parameter in hir.parameter_definitions_for_owner(owner.range) {
        cancellation.checkpoint()?;
        if !completion_matches(&parameter.name, name_prefix) {
            continue;
        }
        let label = format!("${}$", parameter.name);
        items.push(CompletionItem {
            is_snippet: false,
            template_evidence: None,
            label: label.clone(),
            kind: CompletionKind::DynamicParameter,
            detail: if value_context {
                snapshot
                    .ui_language()
                    .pick("dynamic parameter (value)", "动态参数（值）")
                    .to_owned()
            } else {
                snapshot
                    .ui_language()
                    .pick("dynamic parameter (key)", "动态参数（键）")
                    .to_owned()
            },
            documentation: snapshot
                .ir()
                .parameter_doc(&owner.kind, &owner.name, &parameter.name, None)
                .map(|note| game::rule_documentation(snapshot.ui_language(), note).to_owned()),
            replacement_range,
            insert_text: label,
            sort_score: 0,
            deprecated: false,
            resolve_data: None,
        });
    }
    items.sort_by(|left, right| completion_label_cmp(&left.label, &right.label));
    items.dedup_by(|left, right| left.label.eq_ignore_ascii_case(&right.label));
    Ok(Some(items))
}

fn dollar_parameter_fragment(source: &str, position: TextSize) -> Option<(TextRange, String)> {
    let position = usize::try_from(position).ok()?.min(source.len());
    if !source.is_char_boundary(position) {
        return None;
    }
    let word = word_range(source, u32::try_from(position).ok()?);
    let word_start = usize::try_from(word.start()).ok()?;
    let word_end = usize::try_from(word.end()).ok()?;
    let before_cursor = source.get(word_start..position)?;
    let relative_dollar = before_cursor.rfind('$')?;
    let start = word_start.checked_add(relative_dollar)?;
    let prefix = source.get(start..position)?;
    if prefix[1..].contains('$') {
        return None;
    }
    let end = source
        .get(position..word_end)?
        .find('$')
        .map_or(word_end, |offset| position + offset + 1);
    Some((
        TextRange::new(u32::try_from(start).ok()?, u32::try_from(end).ok()?)?,
        prefix.to_owned(),
    ))
}

/// Alias with the noun used by several editor adapters.
#[must_use]
pub fn completion(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
) -> CompletionResult {
    complete(snapshot, document, position)
}

/// Use the member note in preference to the general contract. Keep key and
/// value positions distinct even if both sides of a rule accept the same text.
fn field_documentation<'a>(
    snapshot: &'a AnalysisSnapshot,
    field: &rules::ir::Field,
    is_key: bool,
    label: &str,
) -> Option<&'a str> {
    let ir = snapshot.ir();
    let member = if is_key {
        ir.member_doc(field.key, label)
    } else {
        crate::ir::semantic::value_documentation(ir, field, label)
    };
    member
        .or_else(|| field.doc.map(|doc| ir.strings().resolve(doc)))
        .map(|note| game::rule_documentation(snapshot.ui_language(), note))
}

/// Resolves documentation from the active compiled field.
#[must_use]
pub fn completion_resolve(snapshot: &AnalysisSnapshot, item: &CompletionItem) -> CompletionItem {
    let mut resolved = item.clone();
    if let Some((kind, token)) = item
        .resolve_data
        .as_deref()
        .and_then(|data| data.split_once(':'))
        && matches!(kind, "ir-field" | "ir-value")
        && let Some((hash, index)) = token.split_once(':')
        && hash == snapshot.ir_fingerprint()
        && let Ok(index) = index.parse::<usize>()
        && let Some(field) = snapshot.ir().fields.get(index)
        && let Some(doc) = field_documentation(snapshot, field, kind == "ir-field", &item.label)
    {
        resolved.documentation = Some(doc.to_owned());
    }
    resolved
}
