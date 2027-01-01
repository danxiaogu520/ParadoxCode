//! IDE queries backed directly by the lowered Rules IR.
//!
//! HIR owns the source-to-schema walk. This module only interprets its cached
//! facts and does not rebuild semantic context from paths or legacy rules.

mod arguments;
mod diagnostics;
mod origins;
mod values;

use arguments::{TemplateArguments, template_argument_diagnostics};
pub(crate) use diagnostics::diagnostics;
pub(crate) use values::{
    describe, has_field_query, projected_matchers, projected_source, query_spellings, spellings,
    spellings_with_context, value_documentation,
};
use values::{has_value_query, scope_expression_allowed};

use crate::diagnostics::{Finding, Reason};
use crate::support::ParsedInput;
use crate::types::{CancellationToken, Cancelled, DiagnosticCode, Severity};
use engine::AnalysisSnapshot;
use hir::{HirFile, ScopeState, ScopeValue};
use rules::ir::{FieldId, Matcher, MatcherId, RefTarget, RulesIr, SchemaId, Shape, SymbolFacts};
use rules::source::{ControlKind, Severity as RuleSeverity};

/// Restrict containment queries to a source-ordered window. Prefix maxima
/// keep outer declarations visible across shorter nested ranges. Preserve
/// input order for equal ranges and for facts produced out of source order.
struct EnclosingRanges<'a, T> {
    items: &'a [T],
    range: fn(&T) -> text::TextRange,
    max_ends: Vec<text::TextSize>,
}

impl<'a, T> EnclosingRanges<'a, T> {
    fn new(items: &'a [T], range: fn(&T) -> text::TextRange) -> Self {
        let mut max_ends = Vec::with_capacity(items.len());
        let mut start = 0;
        let mut end = 0;
        for item in items {
            let span = range(item);
            if span.start() < start {
                max_ends.clear();
                break;
            }
            start = span.start();
            end = end.max(span.end());
            max_ends.push(end);
        }
        Self {
            items,
            range,
            max_ends,
        }
    }

    fn containing(&self, span: text::TextRange) -> impl Iterator<Item = &'a T> {
        let first = self.max_ends.partition_point(|&end| end < span.end());
        let ordered = !self.max_ends.is_empty();
        let range = self.range;
        self.items[first..]
            .iter()
            .take_while(move |item| !ordered || range(item).start() <= span.start())
            .filter(move |item| {
                let outer = range(item);
                outer.start() <= span.start() && span.end() <= outer.end()
            })
    }
}

/// Workspace-backed symbol lookup for the IR's type and trait matchers.
pub(crate) type WorkspaceFacts<'a> = crate::ir::queries::SnapshotSymbolFacts<'a>;

/// Returns true when the selected document has an IR schema path with cached HIR facts.
pub(crate) fn has_ir_schema(snapshot: &AnalysisSnapshot, input: &ParsedInput) -> bool {
    let (Some(path), Some(hir)) = (input.path.as_ref(), input.hir.as_deref()) else {
        return false;
    };
    if !hir.uses_ir() || snapshot.ir().schemas.is_empty() {
        return false;
    }
    snapshot
        .ir()
        .file_rule(path)
        .is_some_and(|(_, rule)| rule.parser == rules::ir::DocumentParser::Script)
}

pub(crate) fn matcher_matches_in_snapshot(
    snapshot: &AnalysisSnapshot,
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &impl SymbolFacts,
) -> bool {
    let state = ScopeState::initial(ScopeValue::Unknown);
    matcher_matches_with_state(snapshot, ir, matcher, value, facts, &state)
}

pub(crate) fn matcher_matches_with_state(
    _snapshot: &AnalysisSnapshot,
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &impl SymbolFacts,
    state: &ScopeState,
) -> bool {
    hir::checking::scalar_validation(ir, matcher, value, state, facts)
        != hir::analysis::Validation::Invalid
}

/// Validates a scalar against its physical sibling container.
pub(crate) fn matcher_matches_with_context(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &impl SymbolFacts,
    state: &ScopeState,
    context: &impl rules::query::QueryContext,
) -> bool {
    hir::checking::scalar_validation_with_context(ir, matcher, value, state, facts, context)
        != hir::analysis::Validation::Invalid
}

pub(crate) fn indefinite_article(name: &str) -> &'static str {
    if name.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}

/// Contexts and branch hints depend on the rule set, while the key
/// spelling is specific to each diagnostic. Cache only the former during
/// this pass, preserving type order when more than one context matches.
#[derive(Default)]
struct TemplateAdvice<'a> {
    contexts: Option<Vec<(&'a str, SchemaId)>>,
}

impl<'a> TemplateAdvice<'a> {
    fn misplaced_key(
        &mut self,
        snapshot: &'a AnalysisSnapshot,
        current: &'a str,
        key: &str,
    ) -> Option<Reason> {
        let ir = snapshot.ir();
        let contexts = self.contexts.get_or_insert_with(|| {
            ir.types
                .iter()
                .filter_map(|ty| {
                    let name = ir.strings().resolve(ty.name);
                    let other = snapshot.rules().dynamic_definition_context(name)?;
                    Some((other, ir.schema_by_name(other)?))
                })
                .collect()
        });
        for &(other, schema) in contexts.iter() {
            if other != current && ir.lookup_key(schema,key).any(|id| matches!(ir.matcher(ir.field(id).key), Matcher::Literal(name) if ir.strings().resolve(*name).eq_ignore_ascii_case(key))) {
                return Some(Reason::Misplaced{key:key.to_owned(),current:current.to_owned(),other:other.to_owned(),schema});
            }
        }
        None
    }
}

pub(crate) fn misplaced_template_hint(
    lang: text::UiLanguage,
    ir: &RulesIr,
    current: &str,
    other: &str,
    schema: SchemaId,
) -> String {
    let branch = ir.schema_by_name(current).and_then(|parent| {
        ir.fields(parent).into_iter().find_map(|id| {
            let field = ir.field(id);
            let control = field.control.as_ref()?;
            let Matcher::Literal(branch) = ir.matcher(field.key) else {
                return None;
            };
            if control.kind != ControlKind::Branch {
                return None;
            }
            let guard = ir.strings().resolve(control.guard?);
            let child = ir.child(id, parent)?;
            ir.lookup_exact(child, guard, Shape::Block)
                .any(|id| ir.child(id, child) == Some(schema))
                .then_some((ir.strings().resolve(*branch), guard))
        })
    });
    let other_article = indefinite_article(other);
    let current_article = indefinite_article(current);
    let mut message = text::localized!(
        lang,
        "is {other_article} {other} and cannot be used inside {current_article} {current} block",
        "属于 {other}，不能在 {current} 块内使用"
    );
    if let Some((branch, guard)) = branch {
        message.push_str(&text::localized!(
            lang,
            ". Put the condition in the `{guard}` block of an `{branch}` statement.",
            "。请将条件放入 `{branch}` 语句的 `{guard}` 块中。"
        ));
    }
    message
}

fn asset_category(ir: &RulesIr, matcher: MatcherId) -> Option<&str> {
    match ir.matcher(matcher) {
        Matcher::Path(Some(category)) => {
            let name = ir.strings().resolve(*category);
            ir.game.profile.is_asset_category(name).then_some(name)
        }
        Matcher::Union(items) => items.iter().find_map(|item| asset_category(ir, *item)),
        _ => None,
    }
}

/// Finding expectations preserve the public message contract. Hover can use
/// the more compact matcher description without changing diagnostic identities.
pub(crate) fn diagnostic_description(
    lang: text::UiLanguage,
    ir: &RulesIr,
    matcher: MatcherId,
) -> String {
    match ir.matcher(matcher) {
        Matcher::Ref(RefTarget::Type {
            type_id, subtype, ..
        }) => {
            let name = ir.strings().resolve(ir.type_info(*type_id).name);
            if let Some(subtype) = subtype {
                let subtype = ir.strings().resolve(*subtype);
                let article = indefinite_article(subtype);
                text::localized!(
                    lang,
                    "{article} `{subtype}` `{name}` name",
                    "`{subtype}` `{name}` 名称"
                )
            } else {
                let article = indefinite_article(name);
                text::localized!(lang, "{article} `{name}` name", "`{name}` 名称")
            }
        }
        Matcher::ScopedEnum {
            scope: Some(scope),
            id,
        } => {
            let target = ir.strings().resolve(*scope);
            let rows = &ir.enum_info(*id).rows;
            if rows.len() > 5 {
                text::localized!(
                    lang,
                    "a supported `{target}` scope",
                    "支持的 `{target}` 作用域"
                )
            } else {
                text::localized!(
                    lang,
                    "a `{target}` scope from {}",
                    "以下 `{target}` 作用域之一：{}",
                    describe(lang, ir, matcher)
                        .trim_start_matches(lang.pick("one of ", "以下之一："))
                )
            }
        }
        Matcher::Int { min, max } => {
            diagnostic_range(lang, lang.pick("whole number", "整数"), *min, *max)
        }
        Matcher::Float { decimal, min, max } => diagnostic_range(
            lang,
            if *decimal {
                lang.pick("decimal", "小数")
            } else {
                lang.pick("number", "数值")
            },
            *min,
            *max,
        ),
        Matcher::Enum { id } => text::localized!(
            lang,
            "one of {}",
            "以下之一：{}",
            ir.enum_info(*id)
                .rows
                .iter()
                .map(|row| format!("`{}`", ir.strings().resolve(row.spelling)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Matcher::Union(items) => items
            .iter()
            .map(|item| diagnostic_description(lang, ir, *item))
            .collect::<Vec<_>>()
            .join(lang.pick(", or ", "，或 ")),
        _ => describe(lang, ir, matcher),
    }
}

fn diagnostic_range<T: std::fmt::Display>(
    lang: text::UiLanguage,
    name: &str,
    min: Option<T>,
    max: Option<T>,
) -> String {
    match (min, max) {
        (Some(min), Some(max)) => text::localized!(
            lang,
            "a {name} between {min} and {max}",
            "{min} 到 {max} 之间的{name}"
        ),
        (Some(min), None) => {
            text::localized!(lang, "a {name} of at least {min}", "不小于 {min} 的{name}")
        }
        (None, Some(max)) => {
            text::localized!(lang, "a {name} of at most {max}", "不大于 {max} 的{name}")
        }
        (None, None) => text::localized!(lang, "a {name}", "{name}"),
    }
}

fn numeric_range_overflow(ir: &RulesIr, matcher: MatcherId, value: &str) -> bool {
    match ir.matcher(matcher) {
        Matcher::Int { min, max } => value.parse::<i64>().is_ok_and(|value| {
            min.is_some_and(|min| value < min) || max.is_some_and(|max| value > max)
        }),
        Matcher::Float { min, max, .. } => value.parse::<f64>().is_ok_and(|value| {
            value.is_finite()
                && (min.is_some_and(|min| value < min) || max.is_some_and(|max| value > max))
        }),
        Matcher::Union(items) => items
            .iter()
            .any(|item| numeric_range_overflow(ir, *item, value)),
        _ => false,
    }
}

fn field_provenance(
    ir: &RulesIr,
    schema: SchemaId,
    field: FieldId,
) -> Option<crate::DiagnosticProvenance> {
    let source = ir.provenance_of(field)?;
    Some(crate::DiagnosticProvenance {
        rule_id: Some(format!("ir:{}:{}", schema.index(), field.index())),
        context: Some(ir.strings().resolve(ir.schema(schema).name).to_owned()),
        source_file: Some(ir.strings().resolve(source.file).to_owned()),
        source_line: None,
        source_pointer: Some(ir.strings().resolve(source.pointer).to_owned()),
    })
}

fn field_diagnostic(
    ir: &RulesIr,
    schema: SchemaId,
    field: FieldId,
    mut diagnostic: Finding,
) -> Finding {
    diagnostic.provenance = field_provenance(ir, schema, field);
    diagnostic
}

pub(crate) fn scope_allows(
    ir: &RulesIr,
    current: &ScopeValue,
    expected: &[rules::ir::Symbol],
) -> bool {
    match current {
        ScopeValue::Unknown => true,
        ScopeValue::Invalid => false,
        ScopeValue::Known(names) => names.iter().any(|name| {
            ir.strings().lookup_folded(name).is_some_and(|actual| {
                expected
                    .iter()
                    .any(|expected| ir.scopes_compatible(actual, *expected))
            })
        }),
    }
}

fn severity(value: RuleSeverity) -> Severity {
    match value {
        RuleSeverity::Error => Severity::Error,
        RuleSeverity::Warning => Severity::Warning,
        RuleSeverity::Info => Severity::Information,
    }
}

pub(crate) fn form_failure_message(
    lang: text::UiLanguage,
    ir: &RulesIr,
    forms: &[rules::ir::BlockForm],
) -> String {
    // A required field with one literal exception can be explained directly.
    if let [left, right] = forms {
        let (required, exception) = if left.counts.is_empty() {
            (right, left)
        } else {
            (left, right)
        };
        if let [(ids, card)] = &*required.counts
            && required.values.is_empty()
            && card.min == 1
            && card.max.is_none()
            && let [id] = &**ids
            && let Matcher::Literal(name) = ir.matcher(ir.field(*id).key)
            && exception.counts.is_empty()
            && let [test] = &*exception.values
        {
            let field = ir.field(test.field);
            let selector = matcher_key_name(lang, ir, field.key);
            let expected = ir.strings().resolve(test.expected);
            let input = match field.repeat {
                Some(rules::source::RepeatPolicy::First) => lang.pick("the first", "第一个"),
                Some(rules::source::RepeatPolicy::Last) => lang.pick("the last", "最后一个"),
                None => lang.pick("the", ""),
            };
            let name = ir.strings().resolve(*name);
            return text::localized!(
                lang,
                "this block requires at least one `{name}` unless {input} `{selector}` value is `{expected}`",
                "除非{input} `{selector}` 的值为 `{expected}`，否则此代码块至少需要一个 `{name}`"
            );
        }
    }
    let forms = forms
        .iter()
        .map(|form| {
            form.counts
                .iter()
                .map(|(ids, card)| {
                    let name = ids
                        .first()
                        .map(|id| matcher_key_name(lang, ir, ir.field(*id).key))
                        .unwrap_or_default();
                    let bounds = match card.max {
                        Some(max) if max == card.min => card.min.to_string(),
                        Some(max) => format!("{}..{max}", card.min),
                        None => format!("{}..*", card.min),
                    };
                    format!("`{name}` × {bounds}")
                })
                .chain(form.values.iter().map(|test| {
                    let name = matcher_key_name(lang, ir, ir.field(test.field).key);
                    let prefix = match ir.field(test.field).repeat {
                        Some(rules::source::RepeatPolicy::First) => lang.pick("first ", "第一个 "),
                        Some(rules::source::RepeatPolicy::Last) => lang.pick("last ", "最后一个 "),
                        None => "",
                    };
                    format!("{prefix}`{name} = {}`", ir.strings.resolve(test.expected))
                }))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect::<Vec<_>>()
        .join(lang.pick("; or ", "；或 "));
    text::localized!(
        lang,
        "block must match one of these forms: {forms}",
        "此代码块必须符合以下形式之一：{forms}"
    )
}

pub(crate) fn matcher_key_name(lang: text::UiLanguage, ir: &RulesIr, matcher: MatcherId) -> String {
    match ir.matcher(matcher) {
        Matcher::Literal(value) => ir.strings().resolve(*value).to_owned(),
        _ => describe(lang, ir, matcher),
    }
}

pub(crate) fn field_context(ir: &RulesIr, schema: SchemaId, field: FieldId) -> String {
    let origin = ir
        .provenance_of(field)
        .map(|origin| ir.strings().resolve(origin.pointer));
    let name = origin
        .and_then(|pointer| {
            pointer
                .strip_prefix("/schemas/")
                .or_else(|| pointer.strip_prefix("/mixins/"))
        })
        .and_then(|path| path.split('/').next())
        .unwrap_or_else(|| ir.strings().resolve(ir.schema(schema).name));
    let name = name
        .strip_prefix("keys__")
        .unwrap_or(name)
        .strip_prefix("type_")
        .unwrap_or(name.strip_prefix("keys__").unwrap_or(name));
    let name = name.split("__").next().unwrap_or(name);
    name.strip_suffix("_body")
        .or_else(|| name.strip_suffix("_file"))
        .unwrap_or(name)
        .to_owned()
}

fn control_lints(
    ir: &RulesIr,
    hir: &HirFile,
    facts: &impl SymbolFacts,
    cancellation: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    hir::checking::control_lints(ir, hir, facts, None, &mut || cancellation.checkpoint()).map(
        |evidence| {
            evidence
                .into_iter()
                .map(diagnostic_from_constraint)
                .collect()
        },
    )
}

fn diagnostic_from_constraint(evidence: hir::checking::ConstraintEvidence) -> Finding {
    let code = constraint_code(&evidence);
    Finding::new(
        code,
        severity(evidence.severity),
        evidence.range,
        Reason::Constraint {
            template: None,
            explanation: evidence.explanation,
        },
    )
}

fn constraint_code(evidence: &hir::checking::ConstraintEvidence) -> DiagnosticCode {
    use DiagnosticCode as C;
    use hir::checking::{Explanation as E, IssueKind};
    match &evidence.explanation {
        E::Syntax(error) => return crate::diagnostics::syntax_code(error.kind),
        E::Operator(_) => return C::InvalidOperator,
        E::MissingOperator(_) => return C::MissingAssignment,
        E::Operand { .. } => return C::InvalidOperand,
        E::Count { count, max, .. } if max.is_some_and(|m| *count > m) => return C::DuplicateField,
        E::InvalidForm | E::NoOverload => return C::InvalidCombination,
        E::Selector { .. } | E::SelectorOrder(_) => return C::InvalidSelector,
        E::UnknownParameter { .. } => return C::UnknownArgument,
        E::MissingParameters { .. } => return C::MissingArgument,
        E::Unkeyed(_) => return C::UnexpectedItem,
        E::Shape(_) => return C::InvalidShape,
        E::TokenLimit { .. } => return C::TokenLimit,
        E::Suffix { .. }
        | E::LiteralId(_)
        | E::Octal { .. }
        | E::DecimalPoint(_)
        | E::Truncated { .. }
        | E::Exponent { .. } => return C::ReaderWarning,
        _ => {}
    }
    match evidence.kind {
        IssueKind::Syntax => DiagnosticCode::UnexpectedToken,
        IssueKind::Key => DiagnosticCode::UnknownKey,
        IssueKind::Value => DiagnosticCode::InvalidValue,
        IssueKind::Assignment => DiagnosticCode::MissingAssignment,
        IssueKind::Scope => DiagnosticCode::InvalidContext,
        IssueKind::ConditionalScope => DiagnosticCode::ConditionalScope,
        IssueKind::Cardinality => DiagnosticCode::MissingRequiredField,
        IssueKind::OrphanElse => DiagnosticCode::OrphanElse,
        IssueKind::LogicalContainer => DiagnosticCode::LogicalContainer,
        IssueKind::ConstantCondition => DiagnosticCode::ConstantCondition,
        IssueKind::MissingLimit => DiagnosticCode::MissingLimit,
        IssueKind::EmptyBlock => DiagnosticCode::EmptyBlock,
    }
}
