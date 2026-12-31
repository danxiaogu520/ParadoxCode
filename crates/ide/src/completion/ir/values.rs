//! Generate template, path and scalar value suggestions.

use super::{contains, matcher_kind, prefix_rank};
use crate::ir::semantic::{self as ir_semantic};
use crate::support::ParsedInput;
use crate::types::{CancellationToken, Cancelled, CompletionItem, CompletionKind};
use engine::AnalysisSnapshot;
use hir::analysis::AnalysisCoverage;
use rules::ir::{FieldId, FieldValue, Matcher, MatcherId, RefTarget};
use std::collections::BTreeSet;
use text::{TextRange, TextSize};

#[allow(clippy::too_many_arguments)]
pub(super) fn append_template_value_items(
    snapshot: &AnalysisSnapshot,
    sites: &[crate::ir::template::ParameterSite],
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    summary: &engine::DynamicDefinitionSummary,
    coverage: &mut AnalysisCoverage,
    replacement_range: TextRange,
    prefix: &str,
    parameter: &str,
    cancellation: &CancellationToken,
    items: &mut Vec<CompletionItem>,
) -> Result<(), Cancelled> {
    let mut connected = sites.to_vec();
    let mut inputs = crate::ir::template::invocation_inputs(source, invocation);
    inputs.values.remove(parameter);
    for related in summary
        .parameters
        .iter()
        .filter(|related| related.name != parameter && !inputs.values.contains_key(&related.name))
    {
        let other = crate::ir::template::parameter_sites_for_inputs(
            snapshot,
            &summary.kind,
            &summary.name,
            &related.name,
            &inputs,
            crate::ir::template::invocation_state(source, invocation),
            cancellation,
        )?;
        coverage.merge(&other.coverage);
        connected.extend(other.value);
    }
    let sites = connected.as_slice();
    let relations = crate::ir::template::relational_candidates(
        snapshot,
        sites,
        parameter,
        prefix,
        cancellation,
    )?;
    coverage.merge(&relations.coverage);
    let mut emitted = BTreeSet::new();
    for mut witness in relations {
        cancellation.checkpoint()?;
        let Some(label) = witness.get(parameter).cloned() else {
            continue;
        };
        let Some(rank) = prefix_rank(&label, prefix) else {
            continue;
        };
        let mut checked = crate::ir::template::validate_candidate(
            snapshot,
            source,
            invocation,
            summary,
            parameter,
            &witness,
            cancellation,
        )?;
        let scalar_unknown = sites.iter().any(|site| {
            !matches!(site.domain, crate::ir::template::Domain::Template { .. })
                && site.witness_validation(snapshot, &witness) == hir::analysis::Validation::Unknown
        });
        if scalar_unknown && checked.value == hir::analysis::Validation::Valid {
            checked.value = hir::analysis::Validation::Unknown;
            checked
                .coverage
                .residuals
                .insert(hir::analysis::ResidualReason::Binding);
        }
        coverage.merge(&checked.coverage);
        if checked.value == hir::analysis::Validation::Invalid {
            continue;
        }
        let interpretations = crate::ir::template::candidate_interpretations(
            snapshot,
            source,
            invocation,
            summary,
            &witness,
            parameter,
            cancellation,
        )?;
        let query_sources = crate::ir::template::candidate_query_fields(
            snapshot,
            source,
            invocation,
            summary,
            &witness,
            parameter,
            cancellation,
        )?;
        let mut query_docs = query_sources
            .iter()
            .filter_map(|field| {
                super::super::field_documentation(
                    snapshot,
                    snapshot.ir().field(*field),
                    true,
                    &label,
                )
            })
            .collect::<Vec<_>>();
        let parameter_doc = snapshot
            .ir()
            .parameter_doc(&summary.kind, &summary.name, parameter, Some(&label))
            .map(|note| game::rule_documentation(snapshot.ui_language(), note));
        query_docs.extend(parameter_doc);
        query_docs.sort();
        query_docs.dedup();
        witness.remove(parameter);
        if !emitted.insert((label.clone(), witness.clone())) {
            continue;
        }
        let conditions = witness
            .iter()
            .map(|(name, value)| format!("`{name}` = `{value}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let detail = if !conditions.is_empty() {
            text::localized!(
                snapshot.ui_language(),
                "requires {conditions}",
                "需要 {conditions}"
            )
        } else if checked.value == hir::analysis::Validation::Unknown {
            text::localized!(
                snapshot.ui_language(),
                "unresolved value for Template parameter `{parameter}`",
                "模板参数 `{parameter}` 的未解析值"
            )
        } else {
            text::localized!(
                snapshot.ui_language(),
                "value for Template parameter `{parameter}`",
                "模板参数 `{parameter}` 的值"
            )
        };
        items.push(CompletionItem {
            is_snippet: false,
            template_evidence: Some(crate::types::TemplateCompletionEvidence {
                validation: checked.value,
                witness,
                interpretations,
            }),
            label: label.clone(),
            kind: CompletionKind::Value,
            detail,
            documentation: (!query_docs.is_empty()).then(|| query_docs.join("\n\n")),
            replacement_range,
            insert_text: if label.is_empty() {
                "\"\"".to_owned()
            } else {
                label
            },
            sort_score: rank,
            deprecated: query_sources
                .iter()
                .any(|field| snapshot.ir().field(*field).deprecated),
            resolve_data: query_sources
                .first()
                .filter(|_| parameter_doc.is_none())
                .map(|field| format!("ir-field:{}:{}", snapshot.ir_fingerprint(), field.index())),
        });
    }
    Ok(())
}

pub(super) fn template_invocation_at<'a>(
    ir: &rules::ir::RulesIr,
    snapshot: &AnalysisSnapshot,
    hir: &'a hir::HirFile,
    position: TextSize,
) -> Option<(&'a hir::HirProperty, engine::DynamicDefinitionSummary)> {
    let template = ir.trait_by_name("Template")?;
    hir.properties()
        .iter()
        .filter(|property| property.scalar.is_none() && contains(property.range, position))
        .filter_map(|property| {
            let fact = hir.field_fact_at(property.key_range)?;
            let kind = fact.fields.iter().find_map(|field_id| {
                let field = ir.field(*field_id);
                let rules::ir::Matcher::Ref(RefTarget::Type { type_id, .. }) =
                    ir.matcher(field.key)
                else {
                    return None;
                };
                let info = ir.type_info(*type_id);
                (info
                    .trait_impls
                    .iter()
                    .any(|implementation| implementation.trait_id == template))
                .then(|| ir.strings().resolve(info.name).to_owned())
            })?;
            if hir.definitions().iter().any(|definition| {
                definition.kind.eq_ignore_ascii_case(&kind)
                    && crate::resolution::same_symbol_name(
                        snapshot,
                        &kind,
                        &definition.name,
                        &property.key,
                    )
                    && definition.range.start() <= property.range.start()
                    && property.range.end() <= definition.range.end()
            }) {
                return None;
            }
            let summary =
                crate::semantic::dynamic_definition_summary(snapshot, &kind, &property.key)?;
            Some((property, summary))
        })
        .min_by_key(|(property, _)| property.range.len())
}

pub(super) fn path_value_completion(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    hir: &hir::HirFile,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Vec<CompletionItem>>, Cancelled> {
    let ir = snapshot.ir();
    let Some((scalar, field, category)) = hir.properties().iter().find_map(|property| {
        let scalar = property.scalar.as_ref()?;
        if !contains(scalar.range, position) {
            return None;
        }
        let fact = hir.field_fact_at(property.key_range)?;
        fact.fields.iter().find_map(|id| {
            let field = ir.field(*id);
            let FieldValue::Scalar(matcher) = field.value else {
                return None;
            };
            let Matcher::Path(Some(category)) = ir.matcher(matcher) else {
                return None;
            };
            let category = ir.strings().resolve(*category);
            ir.game
                .profile
                .is_asset_category(category)
                .then_some((scalar, field, category))
        })
    }) else {
        return Ok(None);
    };
    let start = scalar.range.start() + u32::from(scalar.quoted);
    let Some(range) = TextRange::new(start, position) else {
        return Ok(Some(Vec::new()));
    };
    let prefix = input.source_text(range).unwrap_or_default();
    let rewrite = ir.game.profile.asset_path_rewrites.get(category);
    let prefix = ir.game.profile.asset_path(category, prefix);
    let children = snapshot.texture_catalog().children_with_prefix(&prefix);
    let mut items = Vec::new();
    for (labels, kind, detail) in [
        (
            children.directories,
            CompletionKind::Folder,
            snapshot.ui_language().pick("directory", "目录"),
        ),
        (
            children.files,
            CompletionKind::Value,
            if rewrite.is_some() {
                snapshot.ui_language().pick("asset path", "资源路径")
            } else {
                snapshot.ui_language().pick("texture path", "贴图路径")
            },
        ),
    ] {
        for label in labels {
            cancellation.checkpoint()?;
            if kind == CompletionKind::Value
                && rewrite.is_some_and(|rule| !label.ends_with(rule.to.as_str()))
            {
                continue;
            }
            items.push(CompletionItem {
                is_snippet: false,
                template_evidence: None,
                insert_text: label.to_owned(),
                label: label.to_owned(),
                kind,
                detail: detail.into(),
                documentation: field.doc.map(|id| {
                    game::rule_documentation(snapshot.ui_language(), ir.strings().resolve(id))
                        .to_owned()
                }),
                replacement_range: range,
                sort_score: u32::from(kind != CompletionKind::Folder),
                deprecated: field.deprecated,
                resolve_data: None,
            });
        }
    }
    Ok(Some(items))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_value_items(
    snapshot: &AnalysisSnapshot,
    ir: &rules::ir::RulesIr,
    matcher: MatcherId,
    field_id: FieldId,
    deprecated: bool,
    doc: Option<rules::ir::Symbol>,
    replacement_range: TextRange,
    prefix: &str,
    scope_state: Option<&hir::ScopeState>,
    query_context: &impl rules::query::QueryContext,
    cancellation: &CancellationToken,
    items: &mut Vec<CompletionItem>,
) -> Result<(), Cancelled> {
    // The name before `@` is supplied by the author. Complete the suffix
    // from this reader's matcher and keep the name in the actual edit.
    let suffix = ir.field(field_id).at_suffix.and_then(|matcher| {
        let (name, tail) = prefix.split_once('@')?;
        (!name.is_empty() && !tail.contains('@')).then_some((matcher, name, tail))
    });
    let (matcher, prefix) = suffix.map_or((matcher, prefix), |(id, _, tail)| (id, tail));
    for mut label in ir_semantic::spellings_with_context(
        ir,
        matcher,
        snapshot,
        prefix,
        scope_state,
        query_context,
    ) {
        cancellation.checkpoint()?;
        let Some(rank) = prefix_rank(&label, prefix) else {
            continue;
        };
        if let Some((_, name, _)) = suffix {
            label = format!("{name}@{label}");
        }
        let source_field_id =
            ir_semantic::projected_source(ir, matcher, &label, snapshot, query_context)
                .unwrap_or(field_id);
        let source_field = ir.field(source_field_id);
        let deprecated = deprecated || source_field.deprecated;
        items.push(CompletionItem {
            is_snippet: false,
            template_evidence: None,
            label: label.clone(),
            kind: matcher_kind(ir.matcher(matcher)),
            detail: if let Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(matcher)
                && ir.is_builtin_member(*type_id, &label)
            {
                text::localized!(
                    snapshot.ui_language(),
                    "built-in {}",
                    "内置 {}",
                    ir.strings().resolve(ir.type_info(*type_id).name)
                )
            } else {
                ir_semantic::describe(snapshot.ui_language(), ir, matcher)
            },
            documentation: super::super::field_documentation(snapshot, source_field, false, &label)
                .or_else(|| {
                    doc.map(|doc| {
                        game::rule_documentation(snapshot.ui_language(), ir.strings().resolve(doc))
                    })
                })
                .map(str::to_owned),
            replacement_range,
            insert_text: label,
            sort_score: rank + 1000 * u32::from(deprecated),
            deprecated,
            resolve_data: Some(format!(
                "ir-value:{}:{}",
                snapshot.ir_fingerprint(),
                source_field_id.index()
            )),
        });
    }
    Ok(())
}
