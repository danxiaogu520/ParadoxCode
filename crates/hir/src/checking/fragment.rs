//! Check a rendered fragment against the selected schema and collect constraint evidence.

use super::{
    ConstraintEvidence, IssueKind, display_ranges, matcher_has_scope, matcher_has_value_query,
    matcher_key_label, operator_issue, query_selector_explanation, query_selector_failures,
    scalar_outcome_with_context, scalar_reader_warning, scalar_validation_cancellable_with_context,
    scalar_validation_with_context, scope_expression_allowed, script_token_issues,
};
use crate::ScopeValue;
use rules::ir::{FieldValue, Matcher, RulesIr, Shape, SymbolFacts};
use std::cell::LazyCell;

/// Checks a complete rendered script container with ordinary HIR facts and rule semantics.
pub fn check_fragment<E>(
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: &crate::template_text::RenderedTemplate,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<Vec<ConstraintEvidence>>, E> {
    check_fragment_localized(
        text::UiLanguage::English,
        ir,
        hir,
        facts,
        source,
        checkpoint,
    )
}

/// Check the same constraints with explanations in the requested language.
pub fn check_fragment_localized<E>(
    lang: text::UiLanguage,
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: &crate::template_text::RenderedTemplate,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<Vec<ConstraintEvidence>>, E> {
    use crate::analysis::{Analysis, ResidualReason, Validation};
    let mut coverage = hir.analysis_coverage().clone();
    // A parameter can grow a token past the reader limit after substitution.
    // Literal tokens were already checked in their source document.
    let mut result = script_token_issues(lang, ir, hir.syntax(), checkpoint)?;
    // The first structural gap invalidates the whole remaining suffix.
    // Find it once for the immutable rendering, not once per statement.
    let frontier = source.structural_frontier();
    let after_gap = |range: text::TextRange| frontier.is_some_and(|start| start <= range.end());
    let bindings = super::ContainerRanges::new(source.unresolved_bindings.clone());
    let excluded = super::unresolved_overload_ranges(hir);
    result.retain(|issue| {
        !source.has_hole(issue.range)
            && !source.has_uncertain_text(issue.range)
            && !after_gap(issue.range)
            && source.has_dependencies(issue.range)
    });
    for error in hir.syntax().errors() {
        if !source.has_hole(error.range)
            && !source.has_uncertain_text(error.range)
            && !after_gap(error.range)
        {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Syntax,
                range: error.range,
                explanation: error.localized_message(lang),
                container: hir.syntax().root().range(),
            });
        }
    }
    let display = display_ranges(ir, hir);
    // Invalid argument maps fail during compilation, including in tooltips.
    for issue in &source.binding_issues {
        checkpoint()?;
        if !source.has_hole(issue.range)
            && !source.has_uncertain_text(issue.range)
            && !after_gap(issue.range)
            && !excluded.contains(issue.range)
        {
            result.push(issue.clone());
        }
    }
    let query_unknown = source
        .trial_holes
        .iter()
        .copied()
        .chain(
            source
                .pieces
                .iter()
                .filter(|piece| piece.hole || piece.uncertain_text || piece.structural_hole)
                .map(|piece| piece.range),
        )
        .collect::<Vec<_>>();
    for overload in hir.overload_facts().iter().filter(|overload| {
        overload.validation == Validation::Invalid && !after_gap(overload.container)
    }) {
        result.push(ConstraintEvidence {
            severity: rules::source::Severity::Error,
            kind: IssueKind::Value,
            range: overload.range,
            explanation: lang
                .pick(
                    "no rule overload accepts this complete block",
                    "没有匹配整个代码块的规则",
                )
                .into(),
            container: overload.container,
        });
    }
    let schema_index = LazyCell::new(|| crate::query::SchemaFactIndex::new(hir.schema_facts()));
    let form_index = LazyCell::new(|| crate::query::PropertyQueryIndex::new(hir.properties()));
    for (scalar, assignment) in hir.values_with_assignment() {
        if assignment.is_some() {
            continue;
        }
        checkpoint()?;
        if (source.has_hole(scalar.range) || source.has_uncertain_text(scalar.range))
            || after_gap(scalar.range)
        {
            coverage.residuals.insert(ResidualReason::Binding);
            continue;
        }
        if bindings.contains(scalar.range) {
            continue;
        }
        let Some(context) = schema_index.containing(scalar.range, None) else {
            continue;
        };
        if excluded.contains(scalar.range) {
            continue;
        }
        if display.contains(scalar.range) || !form_index.is_direct_item(context.range, scalar.range)
        {
            continue;
        }
        let checked = ir.schema(context.schema).items.map_or_else(
            || {
                if ir.schema(context.schema).open {
                    Validation::Valid
                } else {
                    Validation::Invalid
                }
            },
            |matcher| {
                scalar_validation_with_context(
                    ir,
                    matcher,
                    &scalar.value,
                    &context.state,
                    facts,
                    &LazyCell::new(|| {
                        form_index
                            .in_container(context.range)
                            .with_unknown_ranges(&query_unknown)
                    }),
                )
            },
        );
        if checked == Validation::Invalid {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: if ir.schema(context.schema).assignments_only() {
                    IssueKind::Assignment
                } else {
                    IssueKind::Value
                },
                range: scalar.range,
                explanation: text::localized!(
                    lang,
                    "unkeyed value `{}` does not satisfy its container rule",
                    "无键值 `{}` 不符合所在代码块的规则",
                    scalar.value
                ),
                container: context.range,
            });
        } else if checked == Validation::Unknown {
            coverage.residuals.insert(ResidualReason::Binding);
        }
    }
    let mut selector_reported = std::collections::BTreeSet::new();
    let mut blocks = hir
        .schema_facts()
        .iter()
        .map(|_| crate::cardinality::BlockOccurrences::default())
        .collect::<Vec<_>>();
    for (property, field) in hir.properties_with_fields() {
        if bindings.contains(property.key_range) {
            continue;
        }
        if excluded.contains(property.key_range) {
            continue;
        }
        checkpoint()?;
        if display.contains_descendant(property.range) {
            continue;
        }
        if (source.has_hole(property.key_range) || source.has_uncertain_text(property.key_range))
            || after_gap(property.key_range)
        {
            coverage.residuals.insert(ResidualReason::Binding);
            continue;
        }
        if let Some(mut issue) = operator_issue(lang, ir, hir, property) {
            issue.container = property.range;
            result.push(issue);
            continue;
        }
        let Some(field) = field else {
            continue;
        };
        let Some((slot, parent)) =
            schema_index.containing_indexed(property.key_range, Some(field.schema))
        else {
            continue;
        };
        let query_context = LazyCell::new(|| {
            if hir.properties().len() <= 32 {
                crate::query::PropertyQueryContext::for_property(hir.properties(), property)
            } else {
                form_index.for_property(property)
            }
            .with_unknown_ranges(&query_unknown)
        });
        let candidates = field
            .fields
            .iter()
            .copied()
            .filter(|id| {
                let (matched, limit) = scalar_outcome_with_context(
                    ir,
                    ir.field(*id).key,
                    &property.key,
                    facts,
                    &query_context,
                );
                if limit.is_some() {
                    coverage
                        .limits
                        .insert(crate::analysis::AnalysisLimit::PatternSearch);
                } else if matched.is_none() {
                    coverage.residuals.insert(ResidualReason::Interpretation);
                }
                matched != Some(false)
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            let selector_failures = ir
                .lookup(
                    parent.schema,
                    &property.key,
                    if property.scalar.is_some() {
                        Shape::Scalar
                    } else {
                        Shape::Block
                    },
                )
                .flat_map(|field| {
                    query_selector_failures(ir, ir.field(field).key, facts, &query_context)
                })
                .collect::<Vec<_>>();
            if !selector_failures.is_empty() {
                for (selector, state) in selector_failures {
                    if selector_reported.insert((parent.range, selector)) {
                        result.push(ConstraintEvidence {
                            severity: rules::source::Severity::Error,
                            kind: IssueKind::Value,
                            range: query_context
                                .source_range(ir.strings().resolve(selector))
                                .unwrap_or(property.key_range),
                            explanation: query_selector_explanation(lang, ir, selector, state),
                            container: parent.range,
                        });
                    }
                }
                continue;
            }
            if ir.lookup_key(parent.schema, &property.key).any(|id| {
                scalar_outcome_with_context(
                    ir,
                    ir.field(id).key,
                    &property.key,
                    facts,
                    &query_context,
                )
                .0
                .is_none()
            }) {
                coverage.residuals.insert(ResidualReason::Interpretation);
                continue;
            }
            let recognized = ir.lookup_key(parent.schema, &property.key).any(|id| {
                scalar_outcome_with_context(
                    ir,
                    ir.field(id).key,
                    &property.key,
                    facts,
                    &query_context,
                )
                .0 == Some(true)
            });
            let value_query = ir
                .lookup(
                    parent.schema,
                    &property.key,
                    if property.scalar.is_some() {
                        Shape::Scalar
                    } else {
                        Shape::Block
                    },
                )
                .any(|field| matcher_has_value_query(ir, ir.field(field).key));
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: if recognized || value_query {
                    IssueKind::Value
                } else {
                    IssueKind::Key
                },
                range: property.key_range,
                explanation: if value_query {
                    text::localized!(
                        lang,
                        "`{}` does not satisfy its dependent value query",
                        "`{}` 不符合关联值查询的要求",
                        property.key
                    )
                } else if recognized {
                    text::localized!(
                        lang,
                        "`{}` has an incompatible value shape",
                        "`{}` 的值类型不匹配",
                        property.key
                    )
                } else {
                    text::localized!(lang, "unknown key `{}`", "未知的键 `{}`", property.key)
                },
                container: parent.range,
            });
            continue;
        }
        let scope_ok = |id| {
            let field = ir.field(id);
            // A link's input is declared on the link, not the schema field.
            // A valid output (e.g. country for owner) cannot prove its input.
            if matches!(ir.matcher(field.key), Matcher::Link)
                && !scope_expression_allowed(ir, &property.key, None, Some(&parent.state), facts)
            {
                return false;
            }
            field.scope.as_ref().is_none_or(|effect| {
                effect.scopes_in.is_empty()
                    || parent.state.current.first().is_none_or(|current| {
                        crate::lowering::scope_value_allows(ir, current, &effect.scopes_in)
                    })
            })
        };
        let scoped = candidates
            .iter()
            .copied()
            .filter(|id| scope_ok(*id))
            .collect::<Vec<_>>();
        if scoped.is_empty() {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Scope,
                range: property.key_range,
                explanation: text::localized!(
                    lang,
                    "`{}` is not valid in this scope",
                    "`{}` 在此作用域中无效",
                    property.key
                ),
                container: parent.range,
            });
            continue;
        }
        let mut accepted = false;
        let mut unknown = false;
        let mut pending = crate::analysis::AnalysisCoverage::default();
        let mut selected = scoped[0];
        for id in &scoped {
            let outcome =
                match (ir.field(*id).value, property.scalar.as_ref()) {
                    (FieldValue::Scalar(_), Some(scalar))
                        if (source.has_hole(scalar.range)
                            || source.has_uncertain_text(scalar.range)) =>
                    {
                        pending.residuals.insert(ResidualReason::Binding);
                        Validation::Unknown
                    }
                    // EU4's constant predicate reader (0xb98ca0) tests only for
                    // the yes token. An omitted argument forwarded as "" is false.
                    (FieldValue::Scalar(_), Some(scalar))
                        if scalar.value.is_empty()
                            && ir.field(*id).control.as_ref().is_some_and(|c| {
                                c.kind == rules::source::ControlKind::Constant
                            }) =>
                    {
                        Validation::Valid
                    }
                    (FieldValue::Scalar(matcher), Some(scalar)) => {
                        let checked = scalar_validation_cancellable_with_context(
                            ir,
                            matcher,
                            &scalar.value,
                            &parent.state,
                            facts,
                            &query_context,
                            checkpoint,
                        )?;
                        pending.merge(&checked.coverage);
                        checked.value
                    }
                    (FieldValue::Scalar(_), None) => Validation::Invalid,
                    (FieldValue::Block(_) | FieldValue::SelfBlock, None) => Validation::Valid,
                    _ => Validation::Invalid,
                };
            match outcome {
                Validation::Valid => {
                    accepted = true;
                    selected = *id;
                    break;
                }
                Validation::Unknown => unknown = true,
                Validation::Invalid => {}
            }
        }
        if !accepted {
            // One successful overload proves the value even if an earlier
            // alternative depended on the caller's as-yet unknown ROOT.
            coverage.merge(&pending);
        }
        let selector_failures = if !accepted && !unknown {
            scoped
                .iter()
                .flat_map(|field| match ir.field(*field).value {
                    FieldValue::Scalar(matcher) => {
                        query_selector_failures(ir, matcher, facts, &query_context)
                    }
                    _ => Vec::new(),
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if !selector_failures.is_empty() {
            for (selector, state) in selector_failures {
                if selector_reported.insert((parent.range, selector)) {
                    result.push(ConstraintEvidence {
                        severity: rules::source::Severity::Error,
                        kind: IssueKind::Value,
                        range: query_context
                            .source_range(ir.strings().resolve(selector))
                            .unwrap_or(property.key_range),
                        explanation: query_selector_explanation(lang, ir, selector, state),
                        container: parent.range,
                    });
                }
            }
        } else if !accepted && !unknown {
            let scope_operand = property.scalar.as_ref().is_some_and(|scalar| {
                matches!(ir.field(selected).value, FieldValue::Scalar(matcher)
                    if matcher_has_scope(ir, matcher) && crate::is_ir_scope_link(ir, &scalar.value))
            });
            result.push(ConstraintEvidence {
                severity: if scope_operand { IssueKind::Scope.severity() } else { ir.field(selected).severity },
                kind: if scope_operand { IssueKind::Scope } else { IssueKind::Value },
                range: property
                    .scalar
                    .as_ref()
                    .map_or(property.value_range.unwrap_or(property.range), |scalar| {
                        scalar.range
                    }),
                explanation: property.scalar.as_ref().map_or_else(
                    || text::localized!(lang, "value of `{}` does not satisfy its rule", "`{}` 的值不符合规则", property.key),
                    |scalar| {
                        let value = scalar.value.chars().take(160).collect::<String>();
                        let suffix = if value.len() < scalar.value.len() {
                            "..."
                        } else {
                            ""
                        };
                        if scope_operand {
                            if let Some(ScopeValue::Known(types)) =
                                crate::ir_scope_register_value(ir, &parent.state, &scalar.value)
                                && let [actual] = types.as_ref()
                            {
                                return text::localized!(lang, "`{value}{suffix}` resolves to `{actual}`, which `{}` cannot use as its operand in this call", "`{value}{suffix}` 解析为 `{actual}`，`{}` 在本次调用中不能将其用作操作数",
                                    property.key
                                );
                            }
                            return text::localized!(lang, "scope operand `{value}{suffix}` is not valid for `{}` in this call", "本次调用中的作用域操作数 `{value}{suffix}` 对 `{}` 无效",
                                property.key
                            );
                        }
                        text::localized!(lang, "value `{value}{suffix}` of `{}` does not satisfy its rule", "`{}` 的值 `{value}{suffix}` 不符合规则",
                            property.key
                        )
                    },
                ),
                container: parent.range,
            });
        }
        if accepted
            && let Some(scalar) = &property.scalar
            && let Some((range, explanation)) = scalar_reader_warning(
                lang,
                ir,
                rules::ir::ScalarRead::occurrence(selected, &scalar.value, scalar.range),
                &parent.state,
                facts,
                &query_context,
            )
        {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Warning,
                kind: IssueKind::Value,
                range,
                explanation,
                container: parent.range,
            });
        }
        blocks[slot].record(selected, property);
    }
    for (slot, context) in schema_index.blocks() {
        if source.shared_bodies.contains_key(&context.range) {
            // The earlier full block supplied the form and child counts. Its
            // enclosing assignment still participates in the parent's checks.
            continue;
        }
        if bindings.contains(context.range) {
            continue;
        }
        if excluded.contains(context.range) {
            continue;
        }
        checkpoint()?;
        if display.contains_descendant(context.range) {
            continue;
        }
        let partial = source.has_hole(context.range) || after_gap(context.range);
        if partial {
            coverage.residuals.insert(ResidualReason::Binding);
        }
        let schema = ir.schema(context.schema);
        let occurrences = &blocks[slot];
        if !partial
            && !schema.forms.is_empty()
            && ir.match_forms(
                &schema.forms,
                |id| occurrences.count(id),
                &LazyCell::new(|| {
                    form_index
                        .in_container(context.range)
                        .with_unknown_ranges(&query_unknown)
                        .defer_templates(true)
                }),
            ) == rules::ir::FormMatch::Mismatch
        {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Cardinality,
                range: text::TextRange::empty(context.range.start()),
                explanation: lang
                    .pick(
                        "container does not satisfy any allowed field form",
                        "代码块不符合任何允许的字段形式",
                    )
                    .into(),
                container: context.range,
            });
        }
        for issue in occurrences.violations(ir, context.schema, &context.state, partial) {
            let label = matcher_key_label(ir, ir.field(issue.field).key);
            let max = issue.maximum.map_or(String::new(), |max| {
                text::localized!(lang, ", maximum {max}", "，最多 {max} 个")
            });
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Cardinality,
                range: text::TextRange::empty(context.range.start()),
                explanation: text::localized!(lang, "container field count for `{label}` violates its rule: found {}, minimum {}{max}", "代码块中 `{label}` 的数量不符合规则，实际有 {} 个，至少需要 {} 个{max}",issue.count,issue.minimum),
                container: context.range,
            });
        }
    }
    result.extend(super::control::check_controls(
        lang,
        ir,
        hir,
        facts,
        Some(source),
        &display,
        checkpoint,
    )?);
    Ok(Analysis {
        value: result,
        coverage,
    })
}
