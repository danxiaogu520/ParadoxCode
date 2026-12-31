//! Shared rule interpretation for ordinary script and Template constraints.
//! Workspace capabilities are supplied through a read-only facts adapter.

mod conditional;
mod control;
mod fragment;
mod validation;

pub use fragment::{check_fragment, check_fragment_localized};

pub use control::{control_lints, control_lints_localized};
pub use validation::{
    field_candidates, field_candidates_with_context, field_scope_validation, matcher_has_scope,
    matcher_has_value_query, pattern_matches, query_selector_explanation, query_selector_failures,
    scalar_matches, scalar_outcome, scalar_outcome_with_context, scalar_validation,
    scalar_validation_cancellable, scalar_validation_cancellable_with_context,
    scalar_validation_with_context, schema_has_sibling_query, scope_expression_allowed,
    scope_validation,
};

use crate::{ScopeState, ScopeValue};
use rules::ir::{FieldValue, Matcher, MatcherId, RulesIr, SymbolFacts};
use rules::query::QueryContext;
use rules::source::ControlKind;

/// Inspect physical tokens, including keys, before schema dispatch. A long
/// identifier can otherwise resolve against its equally long declaration.
pub fn script_token_issues<E>(
    lang: text::UiLanguage,
    ir: &RulesIr,
    syntax: &parser::ParsedFile,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<ConstraintEvidence>, E> {
    use parser::TokenKind;
    use rules::source::Severity;
    let mut issues = Vec::new();
    let Some(limits) = ir.game.profile.script_token_limits else {
        return Ok(issues);
    };
    let utf8 = ir.game.profile.source_encoding == rules::SourceEncoding::Utf8
        || syntax.source().starts_with('\u{feff}');
    let min = limits.bare.min(limits.quoted.saturating_add(2));
    for chunk in syntax.tokens().chunks(1024) {
        checkpoint()?;
        for token in chunk {
            let range = token.range();
            if range.len() <= min {
                continue;
            }
            let Some(raw) = syntax.text(range) else {
                continue;
            };
            let (payload, limit, quoted) = match token.kind() {
                TokenKind::Bare => (raw, limits.bare, false),
                TokenKind::Quoted => {
                    let Some(s) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
                        continue;
                    };
                    (s, limits.quoted, true)
                }
                _ => continue,
            };
            // Editor buffers may have come from a single-byte file. Without
            // a BOM, only report excess bytes we can prove after decoding.
            let mut chars = payload.chars().peekable();
            let mut size = 0;
            while let Some(c) = chars.next() {
                if quoted && c == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
                    chars.next();
                }
                size += if utf8 { c.len_utf8() } else { 1 };
                if size > limit as usize {
                    let (severity, message) = if quoted {
                        (
                            Severity::Error,
                            text::localized!(
                                lang,
                                "the script reader discards quoted strings longer than {limit} bytes after decoding escapes",
                                "转义解码后超过 {limit} 字节的带引号字符串会被游戏丢弃"
                            ),
                        )
                    } else {
                        (
                            Severity::Warning,
                            text::localized!(
                                lang,
                                "the script reader keeps only the first {limit} bytes of this unquoted token",
                                "游戏只保留此无引号标记的前 {limit} 个字节"
                            ),
                        )
                    };
                    issues.push(ConstraintEvidence::new(
                        IssueKind::Value,
                        severity,
                        range,
                        message,
                    ));
                    break;
                }
            }
        }
    }
    Ok(issues)
}

/// Check the operator the script reader will consume. The shared CST also
/// represents operators from other games and recovers missing assignments.
pub fn operator_issue(
    lang: text::UiLanguage,
    ir: &RulesIr,
    hir: &crate::HirFile,
    property: &crate::HirProperty,
) -> Option<ConstraintEvidence> {
    let allowed = &ir.game.profile.script_operators;
    if ir
        .game
        .profile
        .accepts_script_operator(property.operator.as_deref())
    {
        return None;
    }
    let gap = text::TextRange::new(property.key_range.end(), property.value_range?.start())?;
    let raw = hir.syntax().text(gap)?;
    let Some(op) = property.operator.as_deref() else {
        // Some readers enter the next block without looking at the RHS.
        // Preserve headers in open containers and lists (e.g. GUI widgets).
        let parent = hir.schema_at(property.key_range.start())?;
        if !ir.schema(parent.schema).assignments_only() {
            return None;
        }
        // Invalid punctuation already has a parser diagnostic.
        return (raw.trim().is_empty() && allowed.iter().any(|s| s == "=")).then(|| {
            ConstraintEvidence::new(
                IssueKind::Assignment,
                rules::source::Severity::Warning,
                property.key_range,
                text::localized!(
                    lang,
                    "missing `=` after `{}`",
                    "`{}` 后缺少 `=`",
                    property.key
                ),
            )
        });
    };
    let offset = raw.find(op)?;
    let start = gap.start() + offset as u32;
    Some(ConstraintEvidence::new(
        IssueKind::Assignment,
        rules::source::Severity::Error,
        text::TextRange::new(start, start + op.len() as u32)?,
        text::localized!(
            lang,
            "unsupported script operator `{op}`, expected one of `{}`",
            "不支持脚本运算符 `{op}`，请使用以下运算符之一：`{}`",
            allowed.join("`, `")
        ),
    ))
}

struct Facts<'a>(&'a dyn SymbolFacts);
impl SymbolFacts for Facts<'_> {
    fn template_accepts_no_arguments(
        &self,
        ty: rules::ir::TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        self.0.template_accepts_no_arguments(ty, name, checkpoint)
    }
    fn asset_member(&self, category: &str, name: &str) -> Option<bool> {
        self.0.asset_member(category, name)
    }

    fn facts_complete(&self) -> bool {
        self.0.facts_complete()
    }
    fn type_member(&self, id: rules::ir::TypeId, name: &str) -> bool {
        self.0.type_member(id, name)
    }
    fn type_subtype_member(
        &self,
        id: rules::ir::TypeId,
        subtype: rules::ir::Symbol,
        name: &str,
    ) -> bool {
        self.0.type_subtype_member(id, subtype, name)
    }
}

/// Protocol-neutral reason a rendered container failed ordinary rule checking.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum IssueKind {
    /// The specialized source is syntactically malformed.
    Syntax,
    /// No field interpretation exists.
    Key,
    /// A value or shape is rejected.
    Value,
    /// A required assignment is missing or uses an unsupported operator.
    Assignment,
    /// Input scope is rejected.
    Scope,
    /// A filtered save can leave a different, incompatible initial target.
    ConditionalScope,
    /// Counts or a complete-container form is rejected.
    Cardinality,
    /// An unattached branch continuation.
    OrphanElse,
    /// A logical-container style or truth-table warning.
    LogicalContainer,
    /// A statically constant condition.
    ConstantCondition,
    /// A branch without its guard.
    MissingLimit,
    /// An empty control body.
    EmptyBlock,
}

/// Evidence relative to the rendered source, shared by all Template consumers.
#[derive(Clone, Debug)]
pub struct ConstraintEvidence {
    /// Rejection category.
    pub kind: IssueKind,
    /// Rule or control diagnostic severity.
    pub severity: rules::source::Severity,
    /// Range in rendered UTF-8 text.
    pub range: text::TextRange,
    /// Explanatory rule fact without protocol formatting.
    pub explanation: String,
    /// Context whose key/scope selected the failing statement.
    pub container: text::TextRange,
}

impl IssueKind {
    /// Default severity for ordinary control facts.
    pub fn severity(self) -> rules::source::Severity {
        match self {
            Self::ConditionalScope => rules::source::Severity::Info,
            Self::LogicalContainer
            | Self::ConstantCondition
            | Self::MissingLimit
            | Self::EmptyBlock => rules::source::Severity::Warning,
            _ => rules::source::Severity::Error,
        }
    }
}
impl ConstraintEvidence {
    fn new(
        kind: IssueKind,
        severity: rules::source::Severity,
        range: text::TextRange,
        explanation: String,
    ) -> Self {
        Self {
            kind,
            severity,
            range,
            explanation,
            container: range,
        }
    }
}

/// Reader-specific warnings shared by direct statements and rendered calls.
/// An unrecognized suffix leaves the complete spelling in the name table.
pub fn scalar_reader_warning(
    lang: text::UiLanguage,
    ir: &RulesIr,
    read: rules::ir::ScalarRead<'_>,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Option<(text::TextRange, String)> {
    let rules::ir::ScalarRead {
        origin:
            Some(rules::ir::ScalarOrigin::Explicit {
                field,
                range: Some(range),
            }),
        value: rules::query::SiblingValue::Scalar(value),
    } = read
    else {
        return None;
    };
    let message = reader_message(
        lang,
        ir,
        ir.field(field),
        value,
        read.decimal(ir),
        state,
        facts,
        context,
    )?;
    Some((range, message))
}

#[allow(clippy::too_many_arguments)]
fn reader_message(
    lang: text::UiLanguage,
    ir: &RulesIr,
    field: &rules::ir::Field,
    value: &str,
    decimal: Option<rules::ir::DecimalRead<'_>>,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Option<String> {
    if let Some(matcher) = field.at_suffix
        && let Some((prefix, suffix)) = value.split_once('@')
        && !prefix.is_empty()
        && (suffix.is_empty()
            || suffix.contains('@')
            || scalar_validation_with_context(ir, matcher, suffix, state, facts, context)
                == crate::analysis::Validation::Invalid)
    {
        return Some(text::localized!(
            lang,
            "unrecognized scope suffix `@{suffix}` makes `{value}` a literal name",
            "无法识别作用域后缀 `@{suffix}`，`{value}` 会被当作字面名称"
        ));
    }
    if let Some(min) = field.min_literal_id
        && value.parse::<u32>().is_ok_and(|id| id < min)
        && let rules::ir::FieldValue::Scalar(matcher) = field.value
        && scalar_validation_with_context(ir, matcher, value, state, facts, context)
            != crate::analysis::Validation::Invalid
    {
        return Some(text::localized!(
            lang,
            "this reader ignores literal IDs below {min} and resolves a scope instead",
            "游戏会忽略小于 {min} 的字面 ID，转而解析作用域"
        ));
    }
    use rules::ir::DecimalRead;
    let reason = match decimal? {
        DecimalRead::Exact(_) => return None,
        DecimalRead::MissingInteger => {
            return Some(text::localized!(
                lang,
                "this reader requires an integer part before the decimal point in `{value}`",
                "`{value}` 的小数点前需要整数部分"
            ));
        }
        DecimalRead::OctalInteger {
            digits,
            value: parsed,
        } => {
            return Some(text::localized!(
                lang,
                "a leading zero selects octal, so this reader interprets the integer digits `{digits}` as `{parsed}`",
                "前导零表示八进制，因此游戏将整数部分 `{digits}` 读取为 `{parsed}`"
            ));
        }
        DecimalRead::UnsupportedExponent if field.decimal_places == Some(0) => lang
            .pick(
                "this integer reader does not accept exponent notation",
                "此处的整数不支持科学计数法",
            )
            .to_owned(),
        DecimalRead::UnsupportedExponent => lang
            .pick(
                "this fixed-point reader does not accept exponent notation",
                "此处的定点数不支持科学计数法",
            )
            .to_owned(),
        DecimalRead::Truncated {
            value: integer,
            places: 0,
        } => {
            text::localized!(
                lang,
                "this integer reader uses `{integer}`",
                "游戏只读取整数部分 `{integer}`"
            )
        }
        DecimalRead::Truncated {
            value: retained,
            places,
        } => {
            // Truncating a tiny negative input can produce "-0.000".
            // The game stores a signed integer and has only one zero.
            let retained = if retained.bytes().any(|b| matches!(b, b'1'..=b'9')) {
                retained
            } else {
                "0"
            };
            text::localized!(
                lang,
                "this fixed-point reader keeps only the first {places} fractional digits and reads `{retained}`",
                "游戏只保留小数点后的前 {places} 位，读取为 `{retained}`"
            )
        }
    };
    Some(text::localized!(
        lang,
        "`{value}` loses precision because {reason}",
        "`{value}` 会损失精度，原因是{reason}"
    ))
}

/// Prefix maxima answer containment without revisiting earlier containers.
#[derive(Clone)]
pub struct ContainerRanges(Vec<(text::TextSize, text::TextSize)>);

impl ContainerRanges {
    pub(crate) fn new(mut ranges: Vec<text::TextRange>) -> Self {
        ranges.sort_unstable_by_key(|range| range.start());
        let mut maximum = 0;
        Self(
            ranges
                .into_iter()
                .map(|range| {
                    maximum = maximum.max(range.end());
                    (range.start(), maximum)
                })
                .collect(),
        )
    }

    /// Excludes the container's own key, which still has to be valid.
    pub fn contains_descendant(&self, range: text::TextRange) -> bool {
        let end = self.0.partition_point(|(start, _)| *start < range.start());
        end.checked_sub(1)
            .is_some_and(|index| range.end() <= self.0[index].1)
    }

    /// Tests containment, including the container itself.
    pub fn contains(&self, range: text::TextRange) -> bool {
        let end = self.0.partition_point(|(start, _)| *start <= range.start());
        end.checked_sub(1)
            .is_some_and(|index| range.end() <= self.0[index].1)
    }

    /// Includes zero-width recovery errors at either endpoint.
    pub(crate) fn touches(&self, range: text::TextRange) -> bool {
        let end = self.0.partition_point(|(start, _)| *start <= range.end());
        end != 0 && self.0[end - 1].1 >= range.start()
    }
}

/// Containers where an unresolved or invalid overload already accounts
/// for the body. Both document and fragment checks suppress follow-on issues.
pub fn unresolved_overload_ranges(hir: &crate::HirFile) -> ContainerRanges {
    ContainerRanges::new(
        hir.overload_facts()
            .iter()
            .filter(|o| o.validation != crate::analysis::Validation::Valid)
            .map(|o| o.container)
            .collect(),
    )
}

/// Non-executing containers selected by the rules for this file or expansion.
pub fn display_ranges(ir: &RulesIr, hir: &crate::HirFile) -> ContainerRanges {
    ContainerRanges::new(
        hir.properties_with_fields()
            .filter(|(_, field)| {
                field.is_some_and(|fact| {
                    fact.fields.iter().any(|id| {
                        ir.field(*id)
                            .control
                            .as_ref()
                            .is_some_and(|control| control.kind == ControlKind::DisplayOnly)
                    })
                })
            })
            .map(|(property, _)| property.range)
            .collect(),
    )
}

/// Recheck identities after the complete expansion has selected the actual
/// enclosing schemas. An overload, display boundary or a changed scope can
/// invalidate a match made by the preliminary per-frame dispatch.
pub(crate) fn shared_bodies_match<E>(
    ir: &RulesIr,
    hir: &crate::HirFile,
    shared: &std::collections::BTreeMap<text::TextRange, text::TextRange>,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    let display = display_ranges(ir, hir);
    let overloads =
        ContainerRanges::new(hir.overload_facts().iter().map(|o| o.container).collect());
    let needed: std::collections::HashSet<_> =
        shared.keys().chain(shared.values()).copied().collect();
    let mut contexts = std::collections::HashMap::new();
    for context in hir.schema_facts() {
        checkpoint()?;
        if needed.contains(&context.range) && contexts.insert(context.range, context).is_some() {
            return Ok(false);
        }
    }
    let mut fields = std::collections::HashMap::new();
    for property in hir.properties() {
        checkpoint()?;
        if let Some(range) = property.value_range
            && needed.contains(&range)
            && let Some(field) = hir.field_fact_at(property.key_range)
        {
            fields.insert(range, field);
        }
    }
    for (range, original) in shared {
        checkpoint()?;
        let (Some(left), Some(right), Some(a), Some(b)) = (
            contexts.get(range),
            contexts.get(original),
            fields.get(range),
            fields.get(original),
        ) else {
            return Ok(false);
        };
        if original.end() > range.start()
            || range.len() != 2
            || left.schema != right.schema
            || left.state != right.state
            || left.subtypes != right.subtypes
            || a.schema != b.schema
            || a.fields.len() != 1
            || a.fields != b.fields
            || a.subtypes != b.subtypes
            || display.contains(*range) != display.contains(*original)
            || overloads.contains(*range)
            || overloads.contains(*original)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn matcher_key_label(ir: &RulesIr, id: MatcherId) -> String {
    match ir.matcher(id) {
        Matcher::Literal(name) => ir.strings().resolve(*name).to_owned(),
        _ => "pattern".into(),
    }
}

/// EU4 NOT rejects the first true child. Unknown conditions only prevent
/// a verdict when none of the known children determines the result.
fn logic_value(op: &str, values: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let negate = op.eq_ignore_ascii_case("not") || op.eq_ignore_ascii_case("nor");
    let decisive = negate || op.eq_ignore_ascii_case("or");
    let mut unknown = false;
    for value in values {
        match value {
            Some(v) if v == decisive => return Some(v ^ negate),
            Some(_) => {}
            None => unknown = true,
        }
    }
    (!unknown).then_some(!decisive ^ negate)
}

fn constant_control_value(
    ir: &RulesIr,
    hir: &crate::HirFile,
    property: &crate::HirProperty,
) -> Option<bool> {
    fn evaluate(
        ir: &RulesIr,
        hir: &crate::HirFile,
        property: &crate::HirProperty,
        depth: usize,
    ) -> Option<bool> {
        if depth >= 64 {
            return None;
        }
        let control = hir
            .field_fact_at(property.key_range)?
            .fields
            .iter()
            .find_map(|id| ir.field(*id).control.as_ref())?;
        if control.kind == ControlKind::Constant {
            let value = &property.scalar.as_ref()?.value;
            return if value.eq_ignore_ascii_case("yes") {
                Some(true)
            } else if value.eq_ignore_ascii_case("no") {
                Some(false)
            } else {
                None
            };
        }
        if !matches!(control.kind, ControlKind::Logic | ControlKind::Guard) {
            return None;
        }
        let children = hir.properties_in_range(property.range).filter(|child| {
            child.path.len() == property.path.len() + 1
                && child.path.starts_with(&property.path)
                && property.range.start() <= child.range.start()
                && child.range.end() <= property.range.end()
        });
        let op = control
            .op
            .map(|op| ir.strings().resolve(op))
            .unwrap_or("and");
        logic_value(
            op,
            children.map(|child| evaluate(ir, hir, child, depth + 1)),
        )
    }
    evaluate(ir, hir, property, 0)
}

/// Suppress path-specific advice inside a disabled branch, including an
/// optional template path whose controlling constant received no value.
/// Ordinary rule errors are still checked when the game reads the script.
pub fn inactive_branch(ir: &RulesIr, hir: &crate::HirFile, range: text::TextRange) -> bool {
    hir.facts
        .runtime_parameter_guards
        .iter()
        .any(|(branch, guard)| {
            let Some(guard) = guard else { return false };
            if range.start() <= branch.start() || range.end() > branch.end() {
                return false;
            }
            let mut tests = hir.properties_in_range(*guard);
            let Some(limit) = tests.next() else {
                return false;
            };
            constant_control_value(ir, hir, limit) == Some(false)
                || tests.any(|test| {
                    test.path.len() == limit.path.len() + 1
                        && test
                            .scalar
                            .as_ref()
                            .is_some_and(|value| value.value.is_empty())
                        && hir.field_fact_at(test.key_range).is_some_and(|f| {
                            f.fields.iter().any(|id| {
                                ir.field(*id)
                                    .control
                                    .as_ref()
                                    .is_some_and(|c| c.kind == ControlKind::Constant)
                            })
                        })
                })
        })
}

fn matcher_label(lang: text::UiLanguage, ir: &RulesIr, id: MatcherId) -> String {
    match ir.matcher(id) {
        Matcher::Int { .. } => lang.pick("an integer", "整数").into(),
        Matcher::Float { .. } => lang.pick("a number", "数值").into(),
        Matcher::Bool => lang.pick("yes or no", "yes 或 no").into(),
        Matcher::Literal(name) => format!("`{}`", ir.strings().resolve(*name)),
        Matcher::Union(ids) => ids
            .iter()
            .map(|id| matcher_label(lang, ir, *id))
            .collect::<Vec<_>>()
            .join(lang.pick(" or ", " 或 ")),
        _ => lang.pick("a valid scalar value", "有效的标量值").into(),
    }
}

#[cfg(test)]
mod budget;

#[cfg(test)]
mod pattern_reference_tests {
    #[test]
    fn source_holes_follow_the_semantic_split_and_ambiguous_splits_are_unresolved() {
        let source = serde_json::json!({
            "types":{"node":{}},"files":{"owned":{"path":"events","ext":"txt","root":"root"}},
            "schemas":{"root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},
                "patterns":[{"key":"'pair_{ref<node>}_{ref<node>}'","value":"bool","card":"0..*"}]}}
        });
        let ir = rules::lower::lower(
            &[(
                "owned.json".to_owned(),
                serde_json::from_value(source).unwrap(),
            )],
            Default::default(),
        )
        .unwrap();
        let catalog = rules::RuleSet::from_ir_catalog(&ir);
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
                &text::LogicalPath::parse("events/owned.txt").unwrap(),
                &catalog,
                &ir.game.profile,
                &ir,
            )
        };
        let text = "seed = a_b seed = c pair_a_b_c = yes";
        let hir = lower(text);
        let names = hir
            .references()
            .iter()
            .filter(|r| r.kind.as_ref() == "node")
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["a_b", "c"]);
        for reference in hir.references() {
            assert_eq!(
                &text[reference.range.start() as usize..reference.range.end() as usize],
                reference.name
            );
        }
        let ambiguous = lower("seed = a seed = b_c seed = a_b seed = c pair_a_b_c = yes");
        assert!(
            ambiguous
                .references()
                .iter()
                .all(|r| r.kind.as_ref() != "node")
        );
        assert!(
            ambiguous
                .analysis_coverage()
                .residuals
                .contains(&crate::analysis::ResidualReason::Interpretation)
        );
    }
}
