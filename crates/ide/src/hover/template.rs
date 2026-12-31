//! Dynamic-definition hovers: call-site parameters and template signatures.

use super::render::{HoverModel, code_span};
use crate::support::{ParsedInput, contains};
use crate::types::{CancellationToken, Cancelled, Location};
use engine::AnalysisSnapshot;
use text::TextSize;

/// A direct call argument may have its own semantic hover or be projected
/// into the body of the active definition. Keep the argument's note in both.
struct Argument<'a> {
    property: &'a hir::HirProperty,
    invocation: &'a hir::HirProperty,
    reference: &'a hir::HirReference,
}

fn argument_at(hir: &hir::HirFile, position: TextSize) -> Option<Argument<'_>> {
    let properties = hir.properties();
    let end = properties.partition_point(|property| property.key_range.start() <= position);
    let (property, previous) = properties[..end].split_last()?;
    if !contains(property.key_range, position)
        && !property
            .scalar
            .as_ref()
            .is_some_and(|s| contains(s.range, position))
    {
        return None;
    }
    let invocation = previous.iter().rev().find(|p| {
        p.range.end() >= property.range.end() && p.path.len() + 1 == property.path.len()
    })?;
    let reference = hir
        .references()
        .iter()
        .find(|r| r.range == invocation.key_range)?;
    Some(Argument {
        property,
        invocation,
        reference,
    })
}

impl Argument<'_> {
    fn note<'ir>(&self, ir: &'ir rules::ir::RulesIr, position: TextSize) -> Option<&'ir str> {
        let value = self
            .property
            .scalar
            .as_ref()
            .filter(|s| contains(s.range, position))
            .map(|s| s.value.as_ref());
        ir.parameter_doc(
            &self.reference.kind,
            &self.reference.name,
            &self.property.key,
            value,
        )
    }
}

pub(super) fn push_argument_doc(
    model: &mut HoverModel,
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
) {
    if let Some(hir) = input.hir.as_deref()
        && let Some(arg) = argument_at(hir, position)
        && let Some(note) = arg.note(snapshot.ir(), position)
        && let Some(summary) = crate::semantic::dynamic_definition_summary(
            snapshot,
            &arg.reference.kind,
            &arg.reference.name,
        )
        && summary
            .parameters
            .iter()
            .any(|p| p.name == arg.property.key.as_ref())
    {
        model.push_documentation(note);
    }
}

/// Template argument keys and scalar values share the call's binding-aware evidence.
pub(crate) fn ir_invocation_parameter_hover(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<HoverModel>, Cancelled> {
    let lang = snapshot.ui_language();
    cancellation.checkpoint()?;
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let Some(arg) = argument_at(hir, position) else {
        return Ok(None);
    };
    let Argument {
        property: argument,
        invocation,
        reference,
    } = arg;
    let Some(summary) =
        crate::semantic::dynamic_definition_summary(snapshot, &reference.kind, &reference.name)
    else {
        return Ok(None);
    };
    let Some(parameter) = summary
        .parameters
        .iter()
        .find(|parameter| parameter.name == argument.key.as_ref())
    else {
        return Ok(None);
    };
    let mut model = HoverModel::new(
        snapshot.ui_language(),
        text::localized!(
            lang,
            "### parameter {} of scripted {}",
            "### 脚本 {1} 的参数 {0}",
            code_span(&parameter.name),
            code_span(&summary.name)
        ),
    );
    if let Some(note) = arg.note(snapshot.ir(), position) {
        model.push_documentation(note);
    }
    let mut section = text::localized!(
        lang,
        "- Presence: `{}`",
        "- 参数要求：`{}`",
        if crate::template::presence::parameter_effectively_required(snapshot, &summary, parameter)
        {
            lang.pick("required", "必填")
        } else {
            lang.pick("optional", "可选")
        }
    );
    let sites = crate::ir::template::parameter_sites_at(
        snapshot,
        hir,
        invocation,
        &reference.kind,
        &reference.name,
        &parameter.name,
        cancellation,
    )?;
    model.coverage.merge(&sites.coverage);
    if let Some(lines) = ir_parameter_contract_lines(snapshot, &summary, &parameter.name, &sites) {
        section.push('\n');
        section.push_str(&lines);
    }
    if let Some(scalar) = &argument.scalar {
        let rejected = sites
            .iter()
            .any(|site| !site.accepts(snapshot, &parameter.name, &scalar.value));
        let witness =
            std::collections::BTreeMap::from([(parameter.name.clone(), scalar.value.to_string())]);
        let body = crate::ir::template::validate_candidate(
            snapshot,
            hir,
            invocation,
            &summary,
            &parameter.name,
            &witness,
            cancellation,
        )?;
        model.coverage.merge(&body.coverage);
        if rejected || body.value == hir::analysis::Validation::Invalid {
            model.push_section(text::localized!(
                lang,
                "**Invalid argument.** {} fails a constraint where the script uses this parameter.",
                "**参数值无效。** {} 不符合脚本使用该参数时的要求。",
                code_span(&scalar.value),
            ));
        }
    }
    if !model.coverage.is_complete() {
        section.push_str(&text::localized!(
            lang,
            "\n- Analysis incomplete: {}",
            "\n- 分析未完成：{}",
            model
                .coverage
                .localized_limit_description(snapshot.ui_language())
        ));
    }
    model.push_section(section);
    Ok(Some(model))
}

/// Shared contract lines for a dynamic parameter at its definition site:
/// resolves the row by kind (or name alone when the caller does not know the
/// kind) and replays the parameter's usage-site rows under an any-scope,
/// showing every conditional branch.
pub(crate) fn template_parameter_contract_lines(
    snapshot: &AnalysisSnapshot,
    owner_kind: Option<&str>,
    owner_name: &str,
    parameter_name: &str,
    cancellation: &CancellationToken,
) -> Result<Option<hir::analysis::Analysis<String>>, Cancelled> {
    let lang = snapshot.ui_language();
    cancellation.checkpoint()?;

    let summary = if let Some(kind) = owner_kind {
        crate::semantic::dynamic_definition_summary(snapshot, kind, owner_name)
    } else {
        snapshot.ir().types.iter().find_map(|info| {
            let kind = snapshot.ir().strings().resolve(info.name);
            crate::semantic::dynamic_definition_type(snapshot, kind)
                .then(|| crate::semantic::dynamic_definition_summary(snapshot, kind, owner_name))
                .flatten()
        })
    };
    let Some(summary) = summary else {
        return Ok(None);
    };
    let sites = crate::ir::template::definition_parameter_sites(
        snapshot,
        &summary.kind,
        owner_name,
        parameter_name,
        cancellation,
    )?;
    let coverage = sites.coverage.clone();
    let mut lines = ir_parameter_contract_lines(snapshot, &summary, parameter_name, &sites);
    if !coverage.is_complete() {
        let line = text::localized!(
            lang,
            "- Analysis incomplete: {}",
            "- 分析未完成：{}",
            coverage.localized_limit_description(snapshot.ui_language())
        );
        if let Some(lines) = &mut lines {
            lines.push('\n');
            lines.push_str(&line);
        } else {
            lines = Some(line);
        }
    }
    Ok(lines.map(|value| hir::analysis::Analysis { value, coverage }))
}

fn ir_parameter_contract_lines(
    snapshot: &AnalysisSnapshot,
    summary: &engine::DynamicDefinitionSummary,
    parameter: &str,
    sites: &[crate::ir::template::ParameterSite],
) -> Option<String> {
    let lang = snapshot.ui_language();
    use crate::ir::template::Domain;
    summary
        .parameters
        .iter()
        .find(|item| item.name == parameter)?;
    let mut lines = Vec::new();
    if sites
        .iter()
        .any(|site| matches!(site.domain, Domain::Template { .. }))
    {
        lines.push(
            lang.pick(
                "- Pass script inside quotes. Its contents are inserted into the script body.",
                "- 请用引号包住脚本，其内容会插入脚本主体。",
            )
            .into(),
        );
    }
    if sites
        .iter()
        .any(|site| matches!(site.domain, Domain::Key { .. }))
    {
        lines.push(
            lang.pick(
                "- This parameter becomes a statement key in the script body.",
                "- 此参数在脚本主体中用作语句的键。",
            )
            .into(),
        );
    }
    let mut values = Vec::new();
    for site in sites {
        match &site.domain {
            Domain::Value(matchers) => {
                let expected = matchers
                    .iter()
                    .map(|id| ir_parameter_value_label(snapshot.ui_language(), snapshot.ir(), *id))
                    .collect::<Vec<_>>()
                    .join(lang.pick(" or ", " 或 "));
                let rendered = site
                    .rendered_value(parameter, "…")
                    .unwrap_or_else(|| "…".into());
                if rendered == "…" {
                    values.push(expected);
                } else {
                    lines.push(text::localized!(lang, "- Renders as `{rendered}` at its usage site, where the value must be {expected}", "- 在使用处展开为 `{rendered}`，此处的值必须为{expected}"));
                }
            }
            Domain::Key { .. } => {
                if let Some(rendered) = site.rendered_value(parameter, "…")
                    && rendered != "…"
                {
                    lines.push(text::localized!(
                        lang,
                        "- Renders as statement key `{rendered}` in the body",
                        "- 在主体中展开为语句的键 `{rendered}`"
                    ));
                }
            }
            Domain::Template { .. } | Domain::Unresolved => {}
        }
    }
    if !values.is_empty() {
        lines.push(text::localized!(
            lang,
            "- Inferred value constraints (per usage site): {}",
            "- 根据各处用法推断的值约束：{}",
            values.join("; ")
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn ir_parameter_value_label(
    lang: text::UiLanguage,
    ir: &rules::ir::RulesIr,
    id: rules::ir::MatcherId,
) -> String {
    match ir.matcher(id) {
        rules::ir::Matcher::Ref(rules::ir::RefTarget::Type { type_id, .. }) => {
            let info = ir.type_info(*type_id);
            let examples = info
                .builtin
                .iter()
                .take(8)
                .map(|value| code_span(ir.strings().resolve(*value)))
                .collect::<Vec<_>>()
                .join(", ");
            text::localized!(
                lang,
                "symbol type `{}`{}",
                "符号类型 `{}`{}",
                ir.strings().resolve(info.name),
                if examples.is_empty() {
                    String::new()
                } else {
                    text::localized!(lang, " (including {examples})", "（包括 {examples}）")
                }
            )
        }
        rules::ir::Matcher::Union(items) => items
            .iter()
            .map(|id| ir_parameter_value_label(lang, ir, *id))
            .collect::<Vec<_>>()
            .join(lang.pick(" or ", " 或 ")),
        _ => crate::ir::semantic::describe(lang, ir, id),
    }
}

/// Show nearby author comments only from the resolved source in this snapshot.
/// Cache-only definitions may have no text. A hover never reads files from disk.
pub(super) fn definition_comment(
    snapshot: &AnalysisSnapshot,
    location: &Location,
) -> Option<String> {
    let lang = snapshot.ui_language();
    let source = if let Some(id) = &location.document {
        snapshot.document(id)?.text()
    } else {
        snapshot.source_text(location.file?)?
    };
    let before = source.get(..location.range.start() as usize)?;
    let after = source.get(location.range.end() as usize..)?;
    let notes = preceding_notes(before).or_else(|| opening_notes(after))?;
    // Indented code keeps arbitrary mod text, links and fences inert.
    Some(text::localized!(
        lang,
        "#### Definition comments\n\n    {}",
        "#### 定义注释\n\n    {}",
        notes.join("\n    ")
    ))
}

const MAX_COMMENT_BYTES: usize = 2048;
const MAX_COMMENT_LINES: usize = 8;

fn comment_line(line: &str) -> Option<&str> {
    Some(
        line.trim()
            .strip_prefix('#')?
            .trim_start_matches('#')
            .trim(),
    )
}

fn preceding_notes(before: &str) -> Option<Vec<&str>> {
    // Bound the scan even for a huge single-line file. Drop any partial line
    // at the beginning of the window instead of splitting a Unicode character.
    let before = if before.len() > MAX_COMMENT_BYTES {
        let start = before.len() - MAX_COMMENT_BYTES;
        let newline = before.as_bytes()[start..]
            .iter()
            .position(|b| *b == b'\n')?;
        &before[start + newline + 1..]
    } else {
        before.trim_start_matches('\u{feff}')
    };
    let mut lines = before.rsplit('\n');
    if !lines.next()?.trim().is_empty() {
        return None;
    }
    let mut notes = lines
        .take(MAX_COMMENT_LINES)
        .map_while(comment_line)
        .filter(|comment| comment.chars().any(char::is_alphanumeric))
        .collect::<Vec<_>>();
    if notes.is_empty() {
        return None;
    }
    notes.reverse();
    Some(notes)
}

/// A script can put its parameter notes just inside the opening brace.
/// Stop before blank lines, disabled script blocks and ordinary statements.
fn opening_notes(after: &str) -> Option<Vec<&str>> {
    let after = if after.len() > MAX_COMMENT_BYTES {
        let end = after.as_bytes()[..MAX_COMMENT_BYTES]
            .iter()
            .rposition(|b| *b == b'\n')?;
        &after[..end]
    } else {
        after
    };
    let body = after
        .trim_start()
        .strip_prefix('=')?
        .trim_start()
        .strip_prefix('{')?;
    let body = body.trim_start_matches([' ', '\t', '\r']);
    let notes: Vec<_> = body
        .strip_prefix('\n')
        .unwrap_or(body)
        .lines()
        .take(MAX_COMMENT_LINES)
        .map_while(comment_line)
        .take_while(|line| {
            !line.split_once('=').is_some_and(|(_, rhs)| {
                let rhs = rhs.trim();
                rhs.starts_with('{') || matches!(rhs, "yes" | "no") || rhs.parse::<f64>().is_ok()
            })
        })
        .filter(|comment| comment.chars().any(char::is_alphanumeric))
        .collect();
    (!notes.is_empty()).then_some(notes)
}

/// Renders the `#### Template signature` section for a dynamic definition symbol hover.
///
/// The invocation form matches the completion snippet's model: scalar only
/// for parameterless definitions, otherwise a named parameter block. Required
/// and optional group by activation scoping — the same partition that picks
/// snippet tabstops — so hover, completion, and diagnostics agree on which
/// parameters an invocation may omit.
pub(crate) fn template_signature_hover(
    snapshot: &AnalysisSnapshot,
    summary: &engine::DynamicDefinitionSummary,
) -> String {
    let lang = snapshot.ui_language();
    let invocation = match summary.parameters.len() {
        0 => format!("`{} = yes`", summary.name),
        _ => lang.pick("named parameter block", "命名参数块").to_owned(),
    };
    let required_presence = |parameter: &engine::DynamicParameterSignature| {
        crate::template::presence::parameter_effectively_required(snapshot, summary, parameter)
    };
    let required = summary
        .parameters
        .iter()
        .filter(|parameter| required_presence(parameter))
        .map(|parameter| format!("`{}`", parameter.name))
        .collect::<Vec<_>>();
    let optional = summary
        .parameters
        .iter()
        .filter(|parameter| !required_presence(parameter))
        .map(|parameter| format!("`{}`", parameter.name))
        .collect::<Vec<_>>();
    let mut lines = vec![text::localized!(
        lang,
        "- Invocation: {invocation}",
        "- 调用方式：{invocation}"
    )];
    if !required.is_empty() {
        lines.push(text::localized!(
            lang,
            "- Required parameters: {}",
            "- 必填参数：{}",
            required.join(", ")
        ));
    }
    if !optional.is_empty() {
        lines.push(text::localized!(
            lang,
            "- Optional parameters: {}",
            "- 可选参数：{}",
            optional.join(", ")
        ));
    }
    if summary.parameters.is_empty() {
        lines.push(lang.pick("- Parameters: none", "- 无参数").to_owned());
    }
    text::localized!(
        lang,
        "#### Template signature\n\n{}",
        "#### 模板签名\n\n{}",
        lines.join("\n")
    )
}

/// Presence of one parameter of a resolved dynamic definition under the
/// invocation-form model. Returns `None` when the definition or its template
/// cannot be resolved, leaving callers to fall back to the indexed `required`
/// flag.
pub(crate) fn parameter_presence_required(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    parameter: &str,
) -> Option<bool> {
    let template = crate::semantic::resolve_dynamic_definition(snapshot, kind, name)?
        .summary
        .template;
    let template = template.as_ref()?;
    Some(!crate::template::presence::parameter_is_activation_scoped(
        snapshot, template, parameter,
    ))
}
