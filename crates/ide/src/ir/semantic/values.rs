//! Describe matchers and enumerate values allowed by the current query context.

use super::WorkspaceFacts;
use crate::semantic::workspace_member_names_cached;
use engine::AnalysisSnapshot;
use hir::ScopeState;
use rules::ir::{
    FieldId, FieldValue, Matcher, MatcherId, PatternPart, RefTarget, RulesIr, SymbolFacts, TypeId,
};

/// Human-readable description of a complete IR matcher.
pub(crate) fn describe(lang: text::UiLanguage, ir: &RulesIr, matcher: MatcherId) -> String {
    match ir.matcher(matcher) {
        Matcher::Scalar => lang.pick("any scalar", "任意标量").into(),
        Matcher::Literal(value) if ir.strings().resolve(*value).is_empty() => {
            lang.pick("an empty string", "空字符串").into()
        }
        Matcher::Literal(value) => format!("`{}`", ir.strings().resolve(*value)),
        Matcher::Pattern(parts) => {
            text::localized!(lang, "template `{}`", "模板 `{}`", pattern_text(ir, parts))
        }
        Matcher::Int { min, max } => {
            describe_range(lang, lang.pick("an integer", "整数"), *min, *max)
        }
        Matcher::Float { decimal, min, max } => describe_range(
            lang,
            if *decimal {
                lang.pick("a decimal", "小数")
            } else {
                lang.pick("a number", "数值")
            },
            *min,
            *max,
        ),
        Matcher::Bool => lang.pick("yes or no", "yes 或 no").into(),
        Matcher::Date => lang.pick("a campaign date", "游戏日期").into(),
        Matcher::Loc => lang.pick("a localisation key", "本地化键").into(),
        Matcher::Path(None) => lang.pick("a file path", "文件路径").into(),
        Matcher::Path(Some(category)) => {
            text::localized!(
                lang,
                "a {} file path",
                "{} 文件路径",
                ir.strings().resolve(*category)
            )
        }
        Matcher::Ref(RefTarget::Type {
            type_id, subtype, ..
        }) => describe_type(lang, ir, *type_id, *subtype),

        Matcher::Def { type_id, subtype } => {
            text::localized!(
                lang,
                "a definition of {}",
                "{} 的定义",
                describe_type(lang, ir, *type_id, *subtype)
            )
        }
        Matcher::Enum { id } | Matcher::ScopedEnum { id, .. } => {
            let info = ir.enum_info(*id);
            // This label also appears on each completion row. Avoid repeating a
            // whole catalogue of e.g. picture IDs in front of the actual note.
            if info.rows.len() > 24 {
                return text::localized!(
                    lang,
                    "one of {} `{}` values",
                    "{0} 个 `{1}` 值之一",
                    info.rows.len(),
                    ir.strings().resolve(info.name)
                );
            }
            let values = info
                .rows
                .iter()
                .map(|row| ir.strings().resolve(row.spelling))
                .collect::<Vec<_>>();
            if values.is_empty() {
                text::localized!(
                    lang,
                    "a `{}` value",
                    "`{}` 值",
                    ir.strings().resolve(info.name)
                )
            } else {
                text::localized!(
                    lang,
                    "one of {}",
                    "以下之一：{}",
                    quoted_list(lang, &values)
                )
            }
        }
        Matcher::Scope(None) => lang
            .pick("a scope or scope link", "作用域或作用域链接")
            .into(),
        Matcher::Scope(Some(scope)) => text::localized!(
            lang,
            "a `{}` scope",
            "`{}` 作用域",
            ir.strings().resolve(*scope)
        ),
        Matcher::Link => lang
            .pick("a scope link or register", "作用域链接或寄存器")
            .into(),
        Matcher::Opaque => lang.pick("text", "文本").into(),
        Matcher::Query(query) => text::localized!(
            lang,
            "{} of `{}`",
            "`{1}` 的{0}",
            match query.projection {
                rules::ir::QueryProjection::Keys => lang.pick("field keys", "字段键"),
                rules::ir::QueryProjection::Values =>
                    lang.pick("selected field values", "选定字段值"),
            },
            ir.strings().resolve(ir.schema(query.schema).name),
        ),
        Matcher::Union(alternatives) => {
            let mut descriptions = alternatives
                .iter()
                .map(|id| describe(lang, ir, *id))
                .collect::<Vec<_>>();
            descriptions.dedup();
            descriptions.join(lang.pick(" or ", " 或 "))
        }
    }
}

/// A scalar may use a documented symbol, a member of a closed set, or a
/// suffix with its own domain. Only the field authorises interpreting `@`.
pub(crate) fn value_documentation<'a>(
    ir: &'a RulesIr,
    field: &rules::ir::Field,
    spelling: &str,
) -> Option<&'a str> {
    if let Some(matcher) = field.at_suffix
        && let Some((base, suffix)) = spelling.split_once('@')
        && !base.is_empty()
        && !suffix.contains('@')
        && let Some(doc) = ir.member_doc(matcher, suffix)
    {
        return Some(doc);
    }
    let matcher = match field.value {
        FieldValue::Scalar(id) => Some(id),
        FieldValue::Block(id) => ir.schema(id).items,
        FieldValue::SelfBlock => None,
    };
    matcher
        .and_then(|id| ir.member_doc(id, spelling))
        .or_else(|| {
            field
                .value_doc_type
                .and_then(|id| ir.type_doc(id, spelling))
        })
}

/// Candidate spellings accepted by a matcher, using the current workspace index for refs.
pub(crate) fn spellings(
    ir: &RulesIr,
    matcher: MatcherId,
    snapshot: &AnalysisSnapshot,
    prefix: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    spellings_into(
        ir,
        matcher,
        snapshot,
        prefix,
        &rules::query::NoQueryContext,
        &mut out,
    );
    out.sort_by(|left, right| crate::support::ascii_case_cmp(left, right));
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

/// Enumerates query projections without erasing their source field identities.
pub(crate) fn projected_matchers(
    ir: &RulesIr,
    matcher: MatcherId,
    snapshot: &AnalysisSnapshot,
    context: &impl rules::query::QueryContext,
) -> Vec<(MatcherId, Option<FieldId>)> {
    fn collect(
        ir: &RulesIr,
        matcher: MatcherId,
        facts: &impl SymbolFacts,
        context: &impl rules::query::QueryContext,
        origin: Option<FieldId>,
        depth: usize,
        out: &mut Vec<(MatcherId, Option<FieldId>)>,
    ) {
        if depth >= 64 {
            return;
        }
        match ir.matcher(matcher) {
            Matcher::Query(query) => {
                let resolved = ir.query_fields(query, facts, context);
                if resolved.state != rules::query::QueryState::Resolved {
                    return;
                }
                for field in resolved.fields {
                    let projected = match query.projection {
                        rules::ir::QueryProjection::Keys => Some(ir.field(field).key),
                        rules::ir::QueryProjection::Values => match ir.field(field).value {
                            FieldValue::Scalar(value) => Some(value),
                            _ => None,
                        },
                    };
                    if let Some(projected) = projected {
                        collect(ir, projected, facts, context, Some(field), depth + 1, out);
                    }
                }
            }
            Matcher::Union(alternatives) => {
                for alternative in alternatives {
                    collect(ir, *alternative, facts, context, origin, depth + 1, out);
                }
            }
            _ => out.push((matcher, origin)),
        }
    }
    let mut out = Vec::new();
    collect(
        ir,
        matcher,
        &WorkspaceFacts { snapshot },
        context,
        None,
        0,
        &mut out,
    );
    out
}

/// Whether matcher interpretation needs query context, including Pattern holes.
pub(crate) fn has_field_query(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|id| has_field_query(ir, *id)),
        Matcher::Pattern(parts) => parts
            .iter()
            .any(|part| matches!(part, PatternPart::Hole(id) if has_field_query(ir, *id))),
        _ => false,
    }
}

pub(super) fn has_value_query(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(query) => query.projection == rules::ir::QueryProjection::Values,
        Matcher::Union(items) => items.iter().any(|id| has_value_query(ir, *id)),
        Matcher::Pattern(parts) => parts
            .iter()
            .any(|part| matches!(part, PatternPart::Hole(id) if has_value_query(ir, *id))),
        _ => false,
    }
}

/// Returns the original declaration supplying a concrete projected spelling.
pub(crate) fn projected_source(
    ir: &RulesIr,
    matcher: MatcherId,
    spelling: &str,
    snapshot: &AnalysisSnapshot,
    context: &impl rules::query::QueryContext,
) -> Option<FieldId> {
    if !has_field_query(ir, matcher) {
        return None;
    }
    fn source(
        ir: &RulesIr,
        matcher: MatcherId,
        spelling: &str,
        snapshot: &AnalysisSnapshot,
        context: &impl rules::query::QueryContext,
        depth: usize,
    ) -> Option<FieldId> {
        if depth >= 64 {
            return None;
        }
        match ir.matcher(matcher) {
            Matcher::Pattern(parts) => {
                let facts = WorkspaceFacts { snapshot };
                let mut no_cancel = || false;
                let mut budget =
                    rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
                let query_context = rules::query::QueryContextWithFacts::new(ir, &facts, context);
                let result = rules::pattern::unique_search_with_context(
                    ir,
                    parts,
                    spelling,
                    &mut budget,
                    &query_context,
                    &mut |id, text| {
                        hir::checking::scalar_outcome_with_context(ir, id, text, &facts, context).0
                    },
                );
                result.holes.into_iter().find_map(|(id, start, end)| {
                    spelling
                        .get(start..end)
                        .and_then(|value| source(ir, id, value, snapshot, context, depth + 1))
                })
            }
            Matcher::Union(items) => items
                .iter()
                .find_map(|id| source(ir, *id, spelling, snapshot, context, depth + 1)),
            Matcher::Query(query) => {
                let facts = WorkspaceFacts { snapshot };
                let resolved = if query.projection == rules::ir::QueryProjection::Keys
                    && query.selector.is_none()
                {
                    ir.query_selected_fields(query, spelling, &facts, context)
                } else {
                    ir.query_fields(query, &facts, context)
                };
                resolved.fields.into_iter().find(|field| {
                    ir.query_projected_matcher(query, *field)
                        .is_some_and(|projected| {
                            hir::checking::scalar_outcome_with_context(
                                ir, projected, spelling, &facts, context,
                            )
                            .0 == Some(true)
                        })
                })
            }
            _ => None,
        }
    }
    // Identity and provenance survive a rejected empty-argument invocation. This
    // context relaxes only call eligibility, never dispatch or source membership.
    let context = rules::query::ReferenceQueryContext::new(context);
    source(ir, matcher, spelling, snapshot, &context, 0)
}

/// Compatibility controls and authored query matchers share the same projection.
pub(crate) fn query_spellings(
    ir: &RulesIr,
    query: &rules::ir::FieldQuery,
    snapshot: &AnalysisSnapshot,
    prefix: &str,
    state: Option<&ScopeState>,
    context: &impl rules::query::QueryContext,
) -> Vec<(String, FieldId)> {
    let facts = WorkspaceFacts { snapshot };
    let resolution = ir.query_fields(query, &facts, context);
    if resolution.state != rules::query::QueryState::Resolved {
        return Vec::new();
    }
    let mut out = Vec::new();
    for field in resolution.fields {
        if let Some(matcher) = ir.query_projected_matcher(query, field) {
            out.extend(
                spellings_with_context(ir, matcher, snapshot, prefix, state, context)
                    .into_iter()
                    .filter(|value| {
                        let outcome = ir.query_outcome(query, value, &facts, context);
                        if query.call_args_none {
                            outcome == Some(true)
                        } else {
                            outcome != Some(false)
                        }
                    })
                    .map(|value| (value, field)),
            );
        }
    }
    out
}

pub(crate) fn spellings_with_context(
    ir: &RulesIr,
    matcher: MatcherId,
    snapshot: &AnalysisSnapshot,
    prefix: &str,
    state: Option<&ScopeState>,
    context: &impl rules::query::QueryContext,
) -> Vec<String> {
    if let Matcher::Query(query) = ir.matcher(matcher) {
        let mut values = projected_matchers(ir, matcher, snapshot, context)
            .into_iter()
            .flat_map(|(projected, _)| {
                spellings_with_context(ir, projected, snapshot, prefix, state, context)
            })
            .filter(|value| {
                let outcome = hir::checking::scalar_outcome_with_context(
                    ir,
                    matcher,
                    value,
                    &WorkspaceFacts { snapshot },
                    context,
                )
                .0;
                if query.call_args_none {
                    outcome == Some(true)
                } else {
                    outcome != Some(false)
                }
            })
            .collect::<Vec<_>>();
        values.sort_by(|left, right| crate::support::ascii_case_cmp(left, right));
        values.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        return values;
    }
    if let Matcher::Union(alternatives) = ir.matcher(matcher) {
        let mut values = alternatives
            .iter()
            .flat_map(|alternative| {
                spellings_with_context(ir, *alternative, snapshot, prefix, state, context)
            })
            .collect::<Vec<_>>();
        values.sort_by(|left, right| crate::support::ascii_case_cmp(left, right));
        values.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        return values;
    }
    let mut values = Vec::new();
    spellings_into(ir, matcher, snapshot, prefix, context, &mut values);
    values.sort_by(|left, right| crate::support::ascii_case_cmp(left, right));
    values.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if matches!(ir.matcher(matcher), Matcher::Scope(_))
        || (matches!(ir.matcher(matcher), Matcher::Link) && !ir.scopes.single_link_keys)
    {
        // Keep the default list bounded to pairs of static declared links. Dynamic
        // link operands are workspace-sized and must not form a Cartesian product.
        let links = ir
            .scopes
            .links
            .iter()
            .filter(|link| {
                link.pattern
                    .iter()
                    .all(|part| matches!(part, PatternPart::Text(_)))
            })
            .map(|link| pattern_text(ir, &link.pattern))
            .collect::<Vec<_>>();
        let expected = match ir.matcher(matcher) {
            Matcher::Scope(expected) => *expected,
            _ => None,
        };
        for first in &links {
            for second in &links {
                let name = format!("{first}.{second}");
                if name
                    .to_ascii_lowercase()
                    .contains(&prefix.to_ascii_lowercase())
                    && scope_expression_allowed(ir, snapshot, &name, expected, state)
                {
                    values.push(name);
                }
            }
        }
        values.sort_by(|left, right| crate::support::ascii_case_cmp(left, right));
        values.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    }
    if let Matcher::Scope(expected)
    | Matcher::ScopedEnum {
        scope: expected, ..
    } = ir.matcher(matcher)
    {
        values.retain(|name| scope_expression_allowed(ir, snapshot, name, *expected, state));
    } else if matches!(ir.matcher(matcher), Matcher::Link) {
        values.retain(|name| {
            hir::is_ir_scope_key(ir, name)
                && scope_expression_allowed(ir, snapshot, name, None, state)
        });
    }
    values
}

pub(super) fn scope_expression_allowed(
    ir: &RulesIr,
    snapshot: &AnalysisSnapshot,
    name: &str,
    expected: Option<rules::ir::Symbol>,
    state: Option<&ScopeState>,
) -> bool {
    hir::checking::scope_expression_allowed(ir, name, expected, state, &WorkspaceFacts { snapshot })
}

fn spellings_into(
    ir: &RulesIr,
    matcher: MatcherId,
    snapshot: &AnalysisSnapshot,
    prefix: &str,
    context: &impl rules::query::QueryContext,
    out: &mut Vec<String>,
) {
    match ir.matcher(matcher) {
        Matcher::Literal(value) => out.push(ir.strings().resolve(*value).to_owned()),
        Matcher::Pattern(parts) => pattern_spellings(ir, parts, snapshot, prefix, context, out),
        Matcher::Bool => out.extend(["yes".into(), "no".into()]),
        Matcher::Date => {}
        Matcher::Enum { id } | Matcher::ScopedEnum { id, .. } => {
            let info = ir.enum_info(*id);
            out.extend(
                info.rows
                    .iter()
                    .map(|row| ir.strings().resolve(row.spelling).to_owned()),
            );
        }
        Matcher::Scope(scope) => {
            out.extend(
                ir.scopes
                    .types
                    .iter()
                    .copied()
                    .filter(|name| {
                        scope.is_none_or(|expected| ir.scopes_compatible(*name, expected))
                    })
                    .map(|name| ir.strings().resolve(name).to_owned()),
            );
            out.extend(
                scope_link_and_register_names(ir, snapshot)
                    .into_iter()
                    .filter(|name| {
                        ir.scopes.register(ir.strings(), name).is_some()
                            || scope.is_none_or(|expected| {
                                ir.scopes.links.iter().any(|link| {
                                    link.to.type_name().is_some_and(|actual| {
                                        ir.scopes_compatible(actual, expected)
                                    }) && scope_link_spellings(ir, link, snapshot)
                                        .iter()
                                        .any(|candidate| candidate.eq_ignore_ascii_case(name))
                                }) || name.eq_ignore_ascii_case(ir.strings().resolve(expected))
                            })
                    }),
            );
        }
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            let facts = WorkspaceFacts { snapshot };
            let name = ir.strings().resolve(ir.type_info(*type_id).name);
            let strip = strip_prefix.map(|prefix| ir.strings().resolve(prefix));
            if subtype.is_none() {
                out.extend(
                    ir.type_info(*type_id)
                        .builtin
                        .iter()
                        .map(|member| ir.strings().resolve(*member).to_owned()),
                );
            }
            out.extend(
                workspace_member_names_cached(snapshot, name)
                    .iter()
                    .filter(|member| {
                        let subtype_ok = subtype.is_none_or(|subtype| {
                            facts.type_subtype_member(*type_id, subtype, member)
                        });
                        subtype_ok
                            && crate::support::ascii_case_contains(
                                strip
                                    .and_then(|strip| strip_prefix_case_insensitive(member, strip))
                                    .unwrap_or(member),
                                prefix,
                            )
                            && strip.is_none_or(|strip| {
                                strip_prefix_case_insensitive(member, strip).is_some()
                            })
                    })
                    .map(|member| {
                        strip.map_or(member.clone(), |strip| {
                            strip_prefix_case_insensitive(member, strip)
                                .unwrap_or(member)
                                .to_owned()
                        })
                    }),
            );
        }

        Matcher::Def { type_id, .. } => {
            let info = ir.type_info(*type_id);
            let name = ir.strings().resolve(info.name);
            out.extend(
                workspace_member_names_cached(snapshot, name)
                    .iter()
                    .filter(|name| crate::support::ascii_case_contains(name, prefix))
                    .cloned(),
            );
            out.extend(
                info.builtin
                    .iter()
                    .chain(info.definition_suggestions.iter())
                    .map(|member| ir.strings().resolve(*member).to_owned()),
            );
        }
        Matcher::Loc => out.extend(
            workspace_member_names_cached(snapshot, "localisation")
                .iter()
                .filter(|name| crate::support::ascii_case_contains(name, prefix))
                .cloned(),
        ),
        Matcher::Union(items) => {
            for item in items {
                spellings_into(ir, *item, snapshot, prefix, context, out);
            }
        }
        Matcher::Query(_) => out.extend(spellings_with_context(
            ir, matcher, snapshot, prefix, None, context,
        )),
        Matcher::Scalar
        | Matcher::Int { .. }
        | Matcher::Float { .. }
        | Matcher::Path(_)
        | Matcher::Opaque => {}
        Matcher::Link => out.extend(scope_link_and_register_names(ir, snapshot)),
    }
}

fn pattern_spellings(
    ir: &RulesIr,
    parts: &[PatternPart],
    snapshot: &AnalysisSnapshot,
    prefix: &str,
    context: &impl rules::query::QueryContext,
    out: &mut Vec<String>,
) {
    let mut variants = vec![String::new()];
    for part in parts {
        let options = match part {
            PatternPart::Text(text) => vec![ir.strings().resolve(*text).to_owned()],
            PatternPart::Hole(matcher) => {
                let mut values = Vec::new();
                spellings_into(ir, *matcher, snapshot, "", context, &mut values);
                values.sort_by(|left, right| crate::support::ascii_case_cmp(left, right));
                values.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                values
            }
        };
        if options.is_empty() {
            return;
        }
        let mut next = Vec::new();
        'outer: for variant in &variants {
            for option in &options {
                if next.len() >= 2048 {
                    break 'outer;
                }
                next.push(format!("{variant}{option}"));
            }
        }
        variants = next;
    }
    out.extend(variants.into_iter().filter(|value| {
        value
            .to_ascii_lowercase()
            .contains(&prefix.to_ascii_lowercase())
    }));
}

fn scope_link_and_register_names(ir: &RulesIr, snapshot: &AnalysisSnapshot) -> Vec<String> {
    let mut names = Vec::new();
    for link in ir.scopes.links.iter() {
        names.extend(scope_link_spellings(ir, link, snapshot));
    }
    for register in ir.scopes.registers.iter() {
        let name = ir.strings().resolve(register.name).to_ascii_uppercase();
        names.push(name.clone());
        if register.chain {
            for depth in 2..=4 {
                names.push(name.repeat(depth));
                names.push(
                    std::iter::repeat_n(name.as_str(), depth)
                        .collect::<Vec<_>>()
                        .join("_"),
                );
            }
        }
    }
    names
}

fn scope_link_spellings(
    ir: &RulesIr,
    link: &rules::ir::LinkInfo,
    snapshot: &AnalysisSnapshot,
) -> Vec<String> {
    let mut names = vec![String::new()];
    for part in link.pattern.iter() {
        let options = match part {
            PatternPart::Text(text) => vec![ir.strings().resolve(*text).to_owned()],
            PatternPart::Hole(matcher) => {
                let mut options = Vec::new();
                match ir.matcher(*matcher) {
                    Matcher::Scope(scope) => options.extend(
                        ir.scopes
                            .types
                            .iter()
                            .filter(|name| scope.is_none_or(|scope| scope == **name))
                            .map(|name| ir.strings().resolve(*name).to_owned()),
                    ),
                    Matcher::Link => options.extend(
                        ir.scopes
                            .registers
                            .iter()
                            .map(|register| ir.strings().resolve(register.name).to_owned()),
                    ),
                    _ => spellings_into(
                        ir,
                        *matcher,
                        snapshot,
                        "",
                        &rules::query::NoQueryContext,
                        &mut options,
                    ),
                }
                options.sort_by_key(|value| value.to_ascii_lowercase());
                options.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                options
            }
        };
        if options.is_empty() {
            return Vec::new();
        }
        let mut next = Vec::new();
        'outer: for prefix in &names {
            for option in &options {
                if next.len() >= 2048 {
                    break 'outer;
                }
                next.push(format!("{prefix}{option}"));
            }
        }
        names = next;
    }
    names
}

fn strip_prefix_case_insensitive<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .and_then(|_| value.get(prefix.len()..))
}

fn describe_type(
    lang: text::UiLanguage,
    ir: &RulesIr,
    type_id: TypeId,
    subtype: Option<rules::ir::Symbol>,
) -> String {
    let name = ir.strings().resolve(ir.type_info(type_id).name);
    subtype.map_or_else(
        || text::localized!(lang, "a `{name}` instance", "`{name}` 实例"),
        |subtype| {
            text::localized!(
                lang,
                "a `{}` `{name}` instance",
                "`{}` `{name}` 实例",
                ir.strings().resolve(subtype)
            )
        },
    )
}

fn describe_range<T: std::fmt::Display>(
    lang: text::UiLanguage,
    name: &str,
    min: Option<T>,
    max: Option<T>,
) -> String {
    match (min, max) {
        (Some(min), Some(max)) => text::localized!(
            lang,
            "{name} from {min} to {max}",
            "{min} 到 {max} 之间的{name}"
        ),
        (Some(min), None) => {
            text::localized!(lang, "{name} of at least {min}", "不小于 {min} 的{name}")
        }
        (None, Some(max)) => {
            text::localized!(lang, "{name} of at most {max}", "不大于 {max} 的{name}")
        }
        (None, None) => name.to_owned(),
    }
}

fn pattern_text(ir: &RulesIr, parts: &[PatternPart]) -> String {
    parts
        .iter()
        .map(|part| match part {
            PatternPart::Text(text) => ir.strings().resolve(*text).to_owned(),
            PatternPart::Hole(_) => "{…}".into(),
        })
        .collect()
}

fn quoted_list(lang: text::UiLanguage, values: &[&str]) -> String {
    match values {
        [] => String::new(),
        [one] => format!("`{one}`"),
        [one, two] => text::localized!(lang, "`{one}` or `{two}`", "`{one}` 或 `{two}`"),
        many => text::localized!(
            lang,
            "{} or `{}`",
            "{} 或 `{}`",
            many[..many.len() - 1]
                .iter()
                .map(|v| format!("`{v}`"))
                .collect::<Vec<_>>()
                .join(", "),
            many[many.len() - 1]
        ),
    }
}
