//! Diagnose template arguments and map findings to their original key ranges.

use super::{WorkspaceFacts, constraint_code, severity};
use crate::diagnostics::{Finding, Reason};
use crate::template::parse::{TemplateParse, TemplateParseSession};
use crate::types::{CancellationToken, Cancelled, DiagnosticCode, Severity};
use engine::AnalysisSnapshot;
use hir::HirFile;
use rules::ir::{Matcher, MatcherId, RefTarget, RulesIr, TraitId};
use rules::source::Severity as RuleSeverity;
use std::collections::{BTreeMap, BTreeSet};
use text::TextRange;

/// Checks parameter bindings on blocks invoking a symbol backed by the IR's `Template` trait.
/// The signature comes from HIR's definition/parameter facts; no legacy semantic rule table is
/// consulted on the IR path.
pub(super) fn template_argument_diagnostics(
    snapshot: &AnalysisSnapshot,
    hir: &HirFile,
    arguments: TemplateArguments<'_>,
    cancellation: &CancellationToken,
    depth: usize,
) -> Result<Vec<Finding>, Cancelled> {
    let ir = snapshot.ir();
    if ir.template_trait().is_none() {
        return Ok(Vec::new());
    }
    let mut diagnostics = Vec::new();
    if !hir.dynamic_templates().is_empty() {
        let mut end = 0;
        for guard in hir.parameter_conditionals() {
            if guard.range.start() < end {
                diagnostics.push(Finding::at(
                    DiagnosticCode::NestedConditional,
                    guard.condition_range,
                    Reason::NestedConditional,
                ));
            }
            end = end.max(guard.range.end());
        }
    }
    for (property, kind) in arguments.calls {
        cancellation.checkpoint()?;
        if hir
            .parameter_references_in_range(property.range)
            .next()
            .is_some()
        {
            continue;
        }
        let Some(resolved) =
            crate::semantic::resolve_dynamic_definition(snapshot, kind, &property.key)
        else {
            continue;
        };
        let summary = resolved.summary;
        let start = diagnostics.len();
        let state = crate::ir::template::invocation_state(hir, property);
        let child_path_len = property.path.len() + 1;
        let arguments = hir
            .properties_in_range(property.range)
            .filter(|child| {
                child.path.len() == child_path_len
                    && child.path.starts_with(&property.path)
                    && property.range.start() <= child.range.start()
                    && child.range.end() <= property.range.end()
            })
            .collect::<Vec<_>>();
        // The argument check precedes optional segment selection and text rendering.
        // Unknown arguments abort this invocation, so a missing-value diagnostic
        // from a hypothetical expansion would be misleading.
        let mut unexpected = false;
        for argument in &arguments {
            if !summary
                .parameters
                .iter()
                .any(|parameter| parameter.name == argument.key.as_ref())
            {
                unexpected = true;
                diagnostics.push(Finding::at(
                    DiagnosticCode::UnknownArgument,
                    argument.key_range,
                    Reason::UnknownParameter {
                        parameter: argument.key.to_string(),
                        name: summary.name.clone(),
                        known: summary.parameters.iter().map(|p| p.name.clone()).collect(),
                    },
                ));
            }
        }
        if unexpected {
            super::origins::definition(
                &mut diagnostics[start..],
                &summary.name,
                &resolved.location,
            );
            continue;
        }
        let inputs = crate::ir::template::invocation_inputs(hir, property);
        let required = hir::template::required_parameters_with_inputs(
            snapshot.ir(),
            &WorkspaceFacts { snapshot },
            kind,
            &property.key,
            &inputs,
            state,
            &mut || cancellation.checkpoint(),
        )?;
        if !required.coverage.is_complete() {
            diagnostics.push(Finding::at(
                DiagnosticCode::AnalysisIncomplete,
                property.key_range,
                Reason::limits(&required.coverage),
            ));
        }
        let mut unconditional = required.unconditional.clone();
        let mut missing = required.missing.clone();
        // Preserve signature-only diagnostics when the Template representation is unavailable.
        // Concrete Template invocations and callable queries share the HIR inference above.
        if summary.template.is_none() {
            unconditional.extend(
                summary
                    .parameters
                    .iter()
                    .filter(|parameter| {
                        parameter.required && !inputs.present.contains(&parameter.name)
                    })
                    .map(|parameter| parameter.name.clone()),
            );
            missing.extend(unconditional.iter().cloned());
        }
        let mut projected_rejections = Vec::new();
        // A missing stand-alone operand can swallow the following key when
        // reparsed. Report the binding once, then validate supplied arguments
        // against their definition sites independently.
        if missing.is_empty()
            && required.missing_in_calls.is_empty()
            && crate::ir::template::needs_body_analysis(snapshot, &summary)
            && let Some(body) =
                crate::ir::template::analyse_body(snapshot, hir, property, None, cancellation)?
        {
            if !body.coverage.is_complete() {
                diagnostics.push(Finding::at(
                    DiagnosticCode::AnalysisIncomplete,
                    property.key_range,
                    Reason::limits(&body.coverage),
                ));
            }
            for evidence in &body.evidence {
                // A missing assignment can be created by argument splicing.
                // Only deduplicate when the entire container is literal.
                if evidence.kind == hir::checking::IssueKind::Assignment
                    && body.rendered.is_literal(evidence.container)
                    && crate::ir::template::evidence_dependencies(&body, evidence).is_empty()
                {
                    continue;
                }
                // An intact logic block can be checked at its source unless
                // a parameter determines which schema contains it.
                if evidence.kind == hir::checking::IssueKind::LogicalContainer
                    && body
                        .hir
                        .property_at_key_range(evidence.range)
                        .is_some_and(|p| body.rendered.is_literal(p.range))
                    && crate::ir::template::evidence_dependencies(&body, evidence).is_empty()
                {
                    continue;
                }
                if evidence.kind == hir::checking::IssueKind::Syntax {
                    let dependencies = crate::ir::template::evidence_dependencies(&body, evidence);
                    let already_in_payload = arguments.iter().any(|argument| {
                        dependencies.contains(argument.key.as_ref())
                            && argument.scalar.as_ref().is_some_and(|scalar| {
                                scalar.quoted
                                    && hir
                                        .syntax()
                                        .text(scalar.range)
                                        .and_then(parser::parse_quoted_script)
                                        .is_some_and(|script| !script.parsed().errors().is_empty())
                            })
                    });
                    if already_in_payload {
                        continue;
                    }
                }
                use crate::ir::template::ArgumentProjection;
                let projection = crate::ir::template::argument_projection(ir, &body, evidence);
                if matches!(projection, Some(ArgumentProjection::CheckedAtDefinition)) {
                    continue;
                }
                let code = constraint_code(evidence);
                let range =
                    crate::ir::template::project_evidence_range(ir, &body, evidence, hir, property);
                let mut diagnostic = Finding::new(
                    code,
                    severity(evidence.severity),
                    range,
                    Reason::Constraint {
                        template: Some(summary.name.clone()),
                        explanation: evidence.explanation.clone(),
                    },
                );
                // Preserve the selected field after expansion. An ambiguous
                // overload has no single expected matcher and keeps the general code.
                if let hir::checking::Explanation::Value {
                    value: Some(value),
                    field: Some(field),
                    ..
                } = &evidence.explanation
                    && let rules::ir::FieldValue::Scalar(matcher) = ir.field(*field).value
                {
                    diagnostic.code = super::diagnostics::value_code(ir, matcher, value);
                    diagnostic.expected = Some(Reason::Matchers { ids: vec![matcher] });
                }
                super::origins::expansion(snapshot, &mut diagnostic, &body, evidence.range);
                if let Some(ArgumentProjection::Rejection { site, value }) = projection {
                    projected_rejections.push((site, value.to_owned(), diagnostic));
                } else {
                    diagnostics.push(diagnostic);
                }
            }
        }
        let mut counts = BTreeMap::<String, u32>::new();
        for argument in &arguments {
            cancellation.checkpoint()?;
            // Native lookup walks the argument list from the beginning.
            let shadowed = counts.contains_key(argument.key.as_ref());
            if let Some(scalar) = argument.scalar.as_ref().filter(|_| !shadowed) {
                let sites = crate::ir::template::parameter_sites_at(
                    snapshot,
                    hir,
                    property,
                    kind,
                    &property.key,
                    &argument.key,
                    cancellation,
                )?;
                if !sites.coverage.is_complete() {
                    diagnostics.push(Finding::at(
                        DiagnosticCode::AnalysisIncomplete,
                        argument.key_range,
                        Reason::limits(&sites.coverage),
                    ));
                }
                if !scalar.quoted
                    && sites.iter().any(|site| {
                        matches!(site.domain, crate::ir::template::Domain::Template { schema,.. } if ir.schema(schema).items.is_none())
                    })
                {
                diagnostics.push(Finding::new(
                    DiagnosticCode::InvalidArgument,
                    Severity::Warning,
                    scalar.range,
                    Reason::QuotedParameter {
                        parameter: argument.key.to_string(),
                        name: summary.name.clone(),
                    },
                ));
                }
                if scalar.quoted
                    && sites.iter().any(|site| {
                        matches!(site.domain, crate::ir::template::Domain::Template { .. })
                    })
                {
                    let source = hir.syntax().source();
                    if let Some(raw) =
                        source.get(scalar.range.start() as usize..scalar.range.end() as usize)
                    {
                        let mut session = TemplateParseSession::new(cancellation);
                        let parsed_payload = session.parse(raw, depth)?;
                        if let TemplateParse::Limited(reason) = &parsed_payload {
                            diagnostics.push(Finding::at(
                                DiagnosticCode::AnalysisIncomplete,
                                scalar.range,
                                Reason::ParseLimit { limit: *reason },
                            ));
                        }
                        if let TemplateParse::Parsed(script) = parsed_payload {
                            // Syntax belongs to the payload itself, independent of schema
                            // overloads or the number of sites that consume this argument.
                            for error in script.parsed().errors() {
                                cancellation.checkpoint()?;
                                let mut diagnostic =
                                    crate::diagnostics::diagnostic_from_syntax(error);
                                if let Some(relative) =
                                    script.source_map().decoded_range(diagnostic.range)
                                    && let Some(range) = TextRange::new(
                                        scalar.range.start() + relative.start(),
                                        scalar.range.start() + relative.end(),
                                    )
                                {
                                    diagnostic.range = range;
                                    diagnostics.push(diagnostic);
                                }
                            }
                        }
                    }
                }
                let invalid = sites
                    .iter()
                    .filter(|site| !site.accepts(snapshot, &argument.key, &scalar.value))
                    // The argument and the rendered body can reject the same
                    // occurrence. Only merge equal ranges, values and fields.
                    // Keep field-specific reference warnings and parameter errors.
                    .filter(|site| {
                        let same = |(usage, value, projected): &(
                            crate::ir::template::RejectionSite,
                            String,
                            Finding,
                        )| {
                            projected.range == scalar.range
                                && projected.severity == severity(site.severity)
                                && usage.matches(site)
                                && site.rendered_value(&argument.key, &scalar.value).as_ref()
                                    == Some(value)
                        };
                        // A known command or register can fail solely because
                        // of its caller. Keep that reason instead of reporting
                        // a second, misleading unknown-key/value error.
                        if projected_rejections
                            .iter()
                            .any(|item| item.2.code.depends_on_scope() && same(item))
                        {
                            false
                        } else if site.severity == RuleSeverity::Warning {
                            !projected_rejections.iter().any(same)
                        } else {
                            projected_rejections.retain(|item| !same(item));
                            true
                        }
                    })
                    .collect::<Vec<_>>();
                if !invalid.is_empty() {
                    let key_site = invalid.iter().find_map(|site| match site.domain {
                        crate::ir::template::Domain::Key { schema, .. } => Some(schema),
                        _ => None,
                    });
                    let rendered = invalid.iter().find_map(|site| {
                        site.rendered_value(&argument.key, &scalar.value)
                            .filter(|value| value != scalar.value.as_ref())
                    });
                    let mut finding = Finding::new(
                        DiagnosticCode::InvalidArgument,
                        invalid
                            .iter()
                            .map(|site| severity(site.severity))
                            .min()
                            .unwrap_or(Severity::Error),
                        scalar.range,
                        Reason::Argument {
                            value: scalar.value.to_string(),
                            parameter: argument.key.to_string(),
                            name: summary.name.clone(),
                            schema: key_site,
                            rendered,
                        },
                    );
                    let mut ids = invalid
                        .iter()
                        .filter_map(|site| {
                            let id = site.scalar_field?;
                            match ir.field(id).value {
                                rules::ir::FieldValue::Scalar(matcher) => Some(matcher),
                                _ => None,
                            }
                        })
                        .collect::<Vec<_>>();
                    ids.sort_unstable();
                    ids.dedup();
                    if !ids.is_empty() {
                        finding.expected = Some(Reason::Matchers { ids });
                    }
                    for site in invalid {
                        super::origins::parameter(snapshot, &mut finding, site, &argument.key);
                    }
                    diagnostics.push(finding);
                }
            } else if !shadowed
                && argument.scalar.is_none()
                && argument.value_range.is_some_and(|range| {
                    hir.syntax()
                        .text(range)
                        .is_some_and(|text| text.trim_start().starts_with('{'))
                })
            {
                diagnostics.push(Finding::at(
                    DiagnosticCode::InvalidArgument,
                    argument.value_range.unwrap_or(argument.range),
                    Reason::ScalarParameter {
                        parameter: argument.key.to_string(),
                        name: summary.name.clone(),
                    },
                ));
            }
            let count = counts.entry(argument.key.to_string()).or_default();
            *count = count.saturating_add(1);
            if *count > 1 {
                diagnostics.push(Finding::at(
                    DiagnosticCode::DuplicateArgument,
                    argument.key_range,
                    Reason::RepeatedParameter {
                        parameter: argument.key.to_string(),
                    },
                ));
            }
        }
        diagnostics.extend(
            projected_rejections
                .into_iter()
                .map(|(_, _, diagnostic)| diagnostic),
        );
        for (callee, names) in &required.missing_in_calls {
            diagnostics.push(Finding::at(
                DiagnosticCode::MissingArgument,
                property.key_range,
                Reason::MissingCall {
                    name: summary.name.clone(),
                    callee: callee.to_string(),
                    missing: names.iter().cloned().collect(),
                },
            ));
        }
        if !missing.is_empty() {
            diagnostics.push(Finding::at(
                DiagnosticCode::MissingArgument,
                property.key_range,
                Reason::MissingParameters {
                    name: summary.name.clone(),
                    missing: missing.into_iter().collect(),
                    conditional: unconditional.is_empty(),
                    scalar: property.scalar.is_some(),
                },
            ));
        }
        super::origins::definition(&mut diagnostics[start..], &summary.name, &resolved.location);
    }
    Ok(diagnostics)
}

/// The field check and the argument diagnostics must agree on which keys
/// are template invocations, including ambiguous owners with no signature.
#[derive(Default)]
pub(super) struct TemplateArguments<'a> {
    paths: BTreeSet<&'a [std::sync::Arc<str>]>,
    calls: Vec<(&'a hir::HirProperty, &'a str)>,
}

impl<'a> TemplateArguments<'a> {
    pub(super) fn collect(
        snapshot: &'a AnalysisSnapshot,
        hir: &'a HirFile,
        definitions: &super::EnclosingRanges<'_, hir::HirDefinition>,
        cancellation: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let ir = snapshot.ir();
        let mut arguments = Self::default();
        let Some(template) = ir.template_trait() else {
            return Ok(arguments);
        };
        for (property, field) in hir.properties_with_fields() {
            cancellation.checkpoint()?;
            let Some(field) = field else { continue };
            let Some(kind) = field
                .fields
                .iter()
                .find_map(|id| template_target(ir, ir.field(*id).key, template))
            else {
                continue;
            };
            if definitions.containing(property.range).any(|definition| {
                definition.kind.eq_ignore_ascii_case(kind)
                    && crate::resolution::same_symbol_name(
                        snapshot,
                        kind,
                        &definition.name,
                        &property.key,
                    )
            }) {
                continue;
            }
            if property.scalar.is_none() {
                arguments.paths.insert(property.path.as_ref());
            }
            arguments.calls.push((property, kind));
        }
        Ok(arguments)
    }

    pub(super) fn is_argument(&self, property: &hir::HirProperty) -> bool {
        !self.paths.is_empty()
            && property
                .path
                .split_last()
                .is_some_and(|(_, parent)| self.paths.contains(parent))
    }
}

// Argument validation also considers definition matchers. Preserve the
// first Template implementation in field order and then union order.
fn template_target(ir: &RulesIr, matcher: MatcherId, template: TraitId) -> Option<&str> {
    match ir.matcher(matcher) {
        Matcher::Ref(RefTarget::Type { type_id, .. }) | Matcher::Def { type_id, .. } => {
            let info = ir.type_info(*type_id);
            info.trait_impls
                .iter()
                .any(|item| item.trait_id == template)
                .then(|| ir.strings().resolve(info.name))
        }
        Matcher::Union(alternatives) => alternatives
            .iter()
            .find_map(|id| template_target(ir, *id, template)),
        _ => None,
    }
}
