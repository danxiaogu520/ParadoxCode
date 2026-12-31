//! Diagnose template arguments and map findings to their original key ranges.

use super::{WorkspaceFacts, constraint_code, severity};
use crate::template::parse::{TemplateParse, TemplateParseSession};
use crate::types::{CancellationToken, Cancelled, Diagnostic, DiagnosticCode, Severity};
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
) -> Result<Vec<Diagnostic>, Cancelled> {
    let lang = snapshot.ui_language();
    let ir = snapshot.ir();
    if ir.template_trait().is_none() {
        return Ok(Vec::new());
    }
    let mut diagnostics = Vec::new();
    if !hir.dynamic_templates().is_empty() {
        let mut end = 0;
        for guard in hir.parameter_conditionals() {
            if guard.range.start() < end {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidValue,
                    Severity::Error,
                    guard.condition_range,
                    lang.pick("optional script segments cannot nest because the first closing bracket ends the outer segment", "可选脚本片段不能嵌套，第一个右方括号就会结束外层片段").to_owned(),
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
        let Some(summary) =
            crate::semantic::dynamic_definition_summary(snapshot, kind, &property.key)
        else {
            continue;
        };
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
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::UnknownKey,
                    DiagnosticCode::UnknownKey.severity(),
                    argument.key_range,
                    text::localized!(
                        lang,
                        "unexpected parameter `{}` of scripted `{}` (known: {})",
                        "脚本 `{1}` 不接受参数 `{0}`（已知参数为 {2}）",
                        argument.key,
                        summary.name,
                        summary
                            .parameters
                            .iter()
                            .map(|parameter| parameter.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
        if unexpected {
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
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::AnalysisIncomplete,
                Severity::Information,
                property.key_range,
                required
                    .coverage
                    .localized_limit_description(snapshot.ui_language()),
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
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::AnalysisIncomplete,
                    Severity::Information,
                    property.key_range,
                    body.coverage
                        .localized_limit_description(snapshot.ui_language()),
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
                let code = constraint_code(evidence.kind);
                let range =
                    crate::ir::template::project_evidence_range(ir, &body, evidence, hir, property);
                let diagnostic = Diagnostic::new(
                    code,
                    severity(evidence.severity),
                    range,
                    text::localized!(
                        lang,
                        "Template `{}`: {}",
                        "模板 `{}`：{}",
                        summary.name,
                        evidence.explanation
                    ),
                );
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
                    diagnostics.push(Diagnostic::new(
                        DiagnosticCode::AnalysisIncomplete,
                        Severity::Information,
                        argument.key_range,
                        sites
                            .coverage
                            .localized_limit_description(snapshot.ui_language()),
                    ));
                }
                if !scalar.quoted
                    && sites.iter().any(|site| {
                        matches!(site.domain, crate::ir::template::Domain::Template { schema,.. } if ir.schema(schema).items.is_none())
                    })
                {
                    diagnostics.push(Diagnostic::new(DiagnosticCode::InvalidValue, Severity::Warning,
                        scalar.range, text::localized!(lang, "parameter `{}` of scripted `{}` is spliced into a quoted script payload; provide its value as a quoted script", "脚本 `{1}` 的参数 `{0}` 会拼接到带引号的脚本中，请使用带引号的脚本作为参数值", argument.key, summary.name)));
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
                            diagnostics.push(Diagnostic::new(
                                DiagnosticCode::AnalysisIncomplete,
                                Severity::Information,
                                scalar.range,
                                reason.localized_message(snapshot.ui_language()).to_owned(),
                            ));
                        }
                        if let TemplateParse::Parsed(script) = parsed_payload {
                            // Syntax belongs to the payload itself, independent of schema
                            // overloads or the number of sites that consume this argument.
                            for error in script.parsed().errors() {
                                cancellation.checkpoint()?;
                                let mut diagnostic =
                                    crate::diagnostics::diagnostic_from_syntax(lang, error);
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
                            Diagnostic,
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
                            .any(|item| item.2.code == DiagnosticCode::WrongScope && same(item))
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
                    let reason = key_site.map_or_else(
                        || {
                            lang.pick(
                                "does not match its usage in the definition body",
                                "与定义中的用法不符",
                            )
                            .to_owned()
                        },
                        |schema| {
                            text::localized!(
                                lang,
                                "does not name a known {} key",
                                "未指向已知的 {} 键",
                                ir.strings().resolve(ir.schema(schema).name)
                            )
                        },
                    );
                    let rendered = invalid.iter().find_map(|site| {
                        site.rendered_value(&argument.key, &scalar.value)
                            .filter(|value| value != scalar.value.as_ref())
                    });
                    let reason = rendered.map_or(reason.clone(), |rendered| {
                        text::localized!(
                            lang,
                            "renders as `{rendered}` at its usage site, which {reason}",
                            "在使用处展开为 `{rendered}`，{reason}"
                        )
                    });
                    diagnostics.push(Diagnostic::new(
                        DiagnosticCode::InvalidValue,
                        invalid
                            .iter()
                            .map(|site| severity(site.severity))
                            .min()
                            .unwrap_or(Severity::Error),
                        scalar.range,
                        text::localized!(
                            lang,
                            "argument `{}` for parameter `{}` of scripted `{}` {reason}",
                            "脚本 `{2}` 的参数 `{1}` 的值 `{0}` {reason}",
                            scalar.value,
                            argument.key,
                            summary.name
                        ),
                    ));
                }
            } else if !shadowed
                && argument.scalar.is_none()
                && argument.value_range.is_some_and(|range| {
                    hir.syntax()
                        .text(range)
                        .is_some_and(|text| text.trim_start().starts_with('{'))
                })
            {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::InvalidValue,
                    DiagnosticCode::InvalidValue.severity(),
                    argument.value_range.unwrap_or(argument.range),
                    text::localized!(lang, "parameter `{}` of scripted `{}` is used as a scalar value in its body and must be provided as one", "脚本 `{1}` 在定义中将参数 `{0}` 用作标量，请传入标量值", argument.key, summary.name),
                ));
            }
            let count = counts.entry(argument.key.to_string()).or_default();
            *count = count.saturating_add(1);
            if *count > 1 {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::Cardinality,
                    Severity::Warning,
                    argument.key_range,
                    text::localized!(lang, "dynamic parameter `{}` is provided more than once and only its first value is used", "动态参数 `{}` 重复传入，仅第一个值生效",
                        argument.key
                    ),
                ));
            }
        }
        diagnostics.extend(
            projected_rejections
                .into_iter()
                .map(|(_, _, diagnostic)| diagnostic),
        );
        for (callee, names) in &required.missing_in_calls {
            let listed = names
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ");
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::Cardinality,
                DiagnosticCode::Cardinality.severity(),
                property.key_range,
                text::localized!(
                    lang,
                    "scripted `{}` calls `{callee}` without required parameter(s) {listed}",
                    "脚本 `{}` 调用 `{callee}` 时缺少必填参数 {listed}",
                    summary.name
                ),
            ));
        }
        if !missing.is_empty() {
            let listed = missing
                .iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let message = if unconditional.is_empty() {
                text::localized!(
                    lang,
                    "dynamic definition `{}` requires parameter(s) {listed} in the active branch",
                    "动态定义 `{}` 的当前分支需要参数 {listed}",
                    summary.name
                )
            } else {
                text::localized!(
                    lang,
                    "dynamic definition `{}` is missing required parameter(s): {listed}{}",
                    "动态定义 `{}` 缺少必填参数 {listed}{}",
                    summary.name,
                    if property.scalar.is_some() {
                        lang.pick("; provide them in a parameter block", "，请在参数块中提供")
                    } else {
                        ""
                    }
                )
            };
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::Cardinality,
                DiagnosticCode::Cardinality.severity(),
                property.key_range,
                message,
            ));
        }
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
