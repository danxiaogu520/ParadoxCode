//! Check proposed argument values against the interpretations of the rendered body.

use super::{BodyAnalysis, analyse_body_with_bindings, evidence_dependencies, needs_body_analysis};
use crate::ir::semantic::{self as ir_semantic, WorkspaceFacts};
use crate::types::{CancellationToken, Cancelled};
use engine::AnalysisSnapshot;
use hir::analysis::Analysis;
use hir::{ScopeState, TemplateFragment, TemplateToken};
use rules::ir::{FieldId, Matcher, MatcherId};
use std::collections::BTreeSet;

pub(super) fn literal_root_command(
    ir: &rules::ir::RulesIr,
    body: &BodyAnalysis,
    range: text::TextRange,
) -> bool {
    let Some(command) = body.hir.property_at_key_range(range) else {
        return false;
    };
    let Some(parent) = command.path.iter().rev().nth(1) else {
        return false;
    };
    if !ir
        .scopes
        .register(ir.strings(), parent)
        .is_some_and(|(reg, _)| reg.role == rules::source::RegisterRole::Root)
    {
        return false;
    }
    let props = body.hir.properties();
    let end = props.partition_point(|p| p.key_range.start() < range.start());
    let Some(block) = props[..end]
        .iter()
        .rev()
        .find(|p| p.range.end() >= range.end())
    else {
        return false;
    };
    body.rendered.pieces.iter().any(|piece| {
        piece.binding_name.is_none()
            && !piece.script
            && piece.range.start() <= block.key_range.start()
            && range.end() <= piece.range.end()
    })
}

pub(crate) fn validate_candidate(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    summary: &engine::DynamicDefinitionSummary,
    parameter: &str,
    witness: &hir::template_relations::Witness,
    cancellation: &CancellationToken,
) -> Result<Analysis<hir::analysis::Validation>, Cancelled> {
    use hir::analysis::Validation;
    if !needs_body_analysis(snapshot, summary) {
        return Ok(Analysis {
            value: Validation::Valid,
            coverage: Default::default(),
        });
    }
    let Some(body) =
        analyse_body_with_bindings(snapshot, source, invocation, witness, &[], cancellation)?
    else {
        return Ok(Analysis {
            value: Validation::Unknown,
            coverage: Default::default(),
        });
    };
    let rejected = body
        .evidence
        .iter()
        .filter(|evidence| {
            !matches!(
                evidence.kind,
                hir::checking::IssueKind::LogicalContainer
                    | hir::checking::IssueKind::ConditionalScope
                    | hir::checking::IssueKind::ConstantCondition
                    | hir::checking::IssueKind::MissingLimit
                    | hir::checking::IssueKind::EmptyBlock
            )
        })
        .any(|evidence| {
            evidence_dependencies(&body, evidence).contains(parameter)
                || evidence.kind == hir::checking::IssueKind::Syntax
                    && body
                        .rendered
                        .dependencies(evidence.range)
                        .contains(parameter)
        });
    let focus = parameter.to_owned();
    let related_hole = body
        .rendered
        .pieces
        .iter()
        .filter(|piece| piece.hole)
        .any(|piece| {
            body.hir.properties().iter().any(|parent| {
                parent.range.start() <= piece.range.start()
                    && piece.range.end() <= parent.range.end()
                    && body.rendered.dependencies(parent.range).contains(&focus)
            })
        });
    Ok(Analysis {
        value: if rejected {
            Validation::Invalid
        } else if related_hole
            || !body.coverage.is_complete()
            || body
                .coverage
                .residuals
                .contains(&hir::analysis::ResidualReason::TextInterpretation)
        {
            Validation::Unknown
        } else {
            Validation::Valid
        },
        coverage: body.coverage.clone(),
    })
}

pub(crate) fn candidate_interpretations(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    summary: &engine::DynamicDefinitionSummary,
    witness: &hir::template_relations::Witness,
    parameter: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<crate::types::TemplateInterpretation>, Cancelled> {
    if !needs_body_analysis(snapshot, summary) {
        return Ok(Vec::new());
    }
    Ok(
        analyse_body_with_bindings(snapshot, source, invocation, witness, &[], cancellation)?
            .map(|body| body_interpretations(&body, parameter))
            .unwrap_or_default(),
    )
}

/// Original query declarations used by a concrete Template candidate.
pub(crate) fn candidate_query_fields(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    summary: &engine::DynamicDefinitionSummary,
    witness: &hir::template_relations::Witness,
    parameter: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<FieldId>, Cancelled> {
    if !needs_body_analysis(snapshot, summary) {
        return Ok(Vec::new());
    }
    let Some(body) =
        analyse_body_with_bindings(snapshot, source, invocation, witness, &[], cancellation)?
    else {
        return Ok(Vec::new());
    };
    let ir = snapshot.ir();
    let parameter = parameter.to_owned();
    let mut sources = BTreeSet::new();
    for property in body.hir.properties() {
        cancellation.checkpoint()?;
        let key = body
            .rendered
            .dependencies(property.key_range)
            .contains(&parameter);
        let value = property.scalar.as_ref().is_some_and(|scalar| {
            body.rendered
                .dependencies(scalar.range)
                .contains(&parameter)
        });
        if !key && !value {
            continue;
        }
        let Some(fact) = body.hir.field_fact_at(property.key_range) else {
            continue;
        };
        let context =
            hir::query::PropertyQueryContext::for_property(body.hir.properties(), property);
        for field in &fact.fields {
            let field = ir.field(*field);
            if key {
                sources.extend(ir_semantic::projected_source(
                    ir,
                    field.key,
                    &property.key,
                    snapshot,
                    &context,
                ));
            }
            if value
                && let (rules::ir::FieldValue::Scalar(matcher), Some(scalar)) =
                    (field.value, &property.scalar)
            {
                sources.extend(ir_semantic::projected_source(
                    ir,
                    matcher,
                    &scalar.value,
                    snapshot,
                    &context,
                ));
            }
        }
    }
    Ok(sources.into_iter().collect())
}

pub(super) fn body_interpretations(
    body: &BodyAnalysis,
    parameter: &str,
) -> Vec<crate::types::TemplateInterpretation> {
    body.hir
        .overload_facts()
        .iter()
        .filter(|fact| {
            body.rendered
                .dependencies(fact.container)
                .contains(parameter)
        })
        .map(|fact| crate::types::TemplateInterpretation {
            schema: fact.schema.index(),
            fields: fact.fields.iter().map(|field| field.index()).collect(),
            container: fact.container,
            conditional: fact.validation != hir::analysis::Validation::Valid,
        })
        .collect()
}

pub(super) fn candidate_matches(
    snapshot: &AnalysisSnapshot,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    context: &impl rules::query::QueryContext,
) -> bool {
    let ir = snapshot.ir();
    match ir.matcher(matcher) {
        Matcher::Loc => crate::semantic::workspace_member(snapshot, "localisation", value),
        Matcher::Union(items) => items
            .iter()
            .any(|item| candidate_matches(snapshot, *item, value, state, context)),
        _ => ir_semantic::matcher_matches_with_context(
            ir,
            matcher,
            value,
            &WorkspaceFacts { snapshot },
            state,
            context,
        ),
    }
}

pub(super) fn rendered_value_matches(
    snapshot: &AnalysisSnapshot,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    context: &impl rules::query::QueryContext,
    affixed: bool,
) -> bool {
    let ir = snapshot.ir();
    match ir.matcher(matcher) {
        Matcher::Ref(rules::ir::RefTarget::Type { type_id, .. }) if affixed => {
            let info = ir.type_info(*type_id);
            (info.builtin.is_empty()
                && !crate::semantic::workspace_kind_has_members(
                    snapshot,
                    ir.strings().resolve(info.name),
                ))
                || ir_semantic::matcher_matches_with_context(
                    ir,
                    matcher,
                    value,
                    &WorkspaceFacts { snapshot },
                    state,
                    context,
                )
        }
        Matcher::Union(items) => items
            .iter()
            .any(|item| rendered_value_matches(snapshot, *item, value, state, context, affixed)),
        _ => ir_semantic::matcher_matches_with_context(
            ir,
            matcher,
            value,
            &WorkspaceFacts { snapshot },
            state,
            context,
        ),
    }
}

pub(super) fn field_allowed(snapshot: &AnalysisSnapshot, id: FieldId, state: &ScopeState) -> bool {
    let ir = snapshot.ir();
    ir.field(id).scope.as_ref().is_none_or(|effect| {
        effect.scopes_in.is_empty()
            || state
                .current
                .first()
                .is_none_or(|current| ir_semantic::scope_allows(ir, current, &effect.scopes_in))
    })
}

pub(super) fn render_candidate(
    token: &TemplateToken,
    parameter: &str,
    value: &str,
) -> Option<String> {
    token
        .fragments
        .iter()
        .map(|fragment| match fragment {
            TemplateFragment::Literal(text) => Some(text.as_str()),
            TemplateFragment::Parameter { name, .. } if name.as_ref() == parameter => Some(value),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.concat())
}

pub(super) fn affixes(token: &TemplateToken, parameter: &str) -> Option<(String, String)> {
    let mut head = String::new();
    let mut tail = String::new();
    let mut found = false;
    for fragment in &token.fragments {
        match fragment {
            TemplateFragment::Literal(text) => {
                if found {
                    tail.push_str(text);
                } else {
                    head.push_str(text);
                }
            }
            TemplateFragment::Parameter { name, .. } if !found && name.as_ref() == parameter => {
                found = true
            }
            _ => return None,
        }
    }
    found.then_some((head, tail))
}
