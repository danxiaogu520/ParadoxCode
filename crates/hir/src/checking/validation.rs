//! Evaluate field candidates, scalar matchers, queries and scope constraints.

use super::Facts;
use crate::{ScopeState, ScopeValue};
use rules::ir::{Matcher, MatcherId, PatternPart, RefTarget, RulesIr, Shape, SymbolFacts};
use rules::query::{QueryContext, QueryState};

/// Shape/key dispatch shared by Template goals and ordinary lowering.
pub fn field_candidates(
    ir: &RulesIr,
    schema: rules::ir::SchemaId,
    key: &str,
    shape: Shape,
    facts: &dyn SymbolFacts,
) -> Vec<rules::ir::FieldId> {
    field_candidates_with_context(ir, schema, key, shape, facts, &rules::query::NoQueryContext)
}

/// Shape/key dispatch with the actual source container for sibling selectors.
pub fn field_candidates_with_context(
    ir: &RulesIr,
    schema: rules::ir::SchemaId,
    key: &str,
    shape: Shape,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Vec<rules::ir::FieldId> {
    let exact = ir.lookup_exact(schema, key, shape).filter(|id| matches!(ir.matcher(ir.field(*id).key), Matcher::Literal(name) if ir.strings().resolve(*name).eq_ignore_ascii_case(key))).collect::<Vec<_>>();
    let mut candidates = if exact.is_empty() {
        ir.lookup(schema, key, shape).collect::<Vec<_>>()
    } else {
        exact
    };
    candidates.retain(|id| {
        scalar_outcome_with_context(ir, ir.field(*id).key, key, facts, context).0 != Some(false)
    });
    candidates
}

/// Concrete selector failures within a rejected matcher. Deferred bindings are
/// omitted so definition-side templates remain incomplete until instantiation.
pub fn query_selector_failures(
    ir: &RulesIr,
    matcher: MatcherId,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Vec<(rules::ir::Symbol, QueryState)> {
    // Only these matchers evaluate a selector or project another matcher.
    if !matches!(
        ir.matcher(matcher),
        Matcher::Query(_) | Matcher::Union(_) | Matcher::Pattern(_)
    ) {
        return Vec::new();
    }
    let mut pending = vec![matcher];
    let mut result = Vec::new();
    let mut visited = std::collections::BTreeSet::new();
    while let Some(matcher) = pending.pop() {
        if !visited.insert(matcher) {
            continue;
        }
        match ir.matcher(matcher) {
            Matcher::Query(query) => {
                let resolution = ir.query_fields(query, &Facts(facts), context);
                if let Some(rules::ir::QuerySelector::Sibling(selector)) = query.selector
                    && matches!(
                        resolution.state,
                        QueryState::Missing | QueryState::Duplicate | QueryState::Invalid
                    )
                    && !result.iter().any(|(name, _)| *name == selector)
                {
                    result.push((selector, resolution.state));
                }
                for field in resolution.fields {
                    pending.extend(ir.query_projected_matcher(query, field));
                }
            }
            Matcher::Union(items) => pending.extend(items.iter().copied()),
            Matcher::Pattern(parts) => pending.extend(parts.iter().filter_map(|part| match part {
                PatternPart::Hole(matcher) => Some(*matcher),
                _ => None,
            })),
            _ => {}
        }
    }
    result
}

/// User-facing explanation shared by ordinary and instantiated query checking.
pub fn query_selector_explanation(
    lang: text::UiLanguage,
    ir: &RulesIr,
    selector: rules::ir::Symbol,
    state: QueryState,
) -> String {
    let name = ir.strings().resolve(selector);
    match state {
        QueryState::Missing => {
            text::localized!(
                lang,
                "missing sibling selector `{name}` for dependent field query",
                "依赖字段查询缺少同级选择器 `{name}`"
            )
        }
        QueryState::Duplicate => {
            text::localized!(
                lang,
                "duplicate sibling selector `{name}` for dependent field query",
                "依赖字段查询的同级选择器 `{name}` 重复"
            )
        }
        QueryState::Invalid => {
            text::localized!(
                lang,
                "sibling selector `{name}` must be a scalar naming a compatible field",
                "同级选择器 `{name}` 必须是指向兼容字段的标量"
            )
        }
        QueryState::Deferred => text::localized!(
            lang,
            "sibling selector `{name}` is not bound yet",
            "尚未绑定同级选择器 `{name}`"
        ),
        QueryState::Resolved => text::localized!(
            lang,
            "sibling selector `{name}` is resolved",
            "已解析同级选择器 `{name}`"
        ),
    }
}

/// Whether every block branch is already constrained by the same authored
/// dependent value query. A broader fallback or unrelated query cannot disable
/// the legacy control check.
pub fn schema_has_sibling_query(
    ir: &RulesIr,
    schema: rules::ir::SchemaId,
    selector_schema: rules::ir::SchemaId,
    selector: rules::ir::Symbol,
) -> bool {
    let branches = ir
        .fields(schema)
        .into_iter()
        .filter(|field| ir.shape(*field) == Some(Shape::Block))
        .collect::<Vec<_>>();
    !branches.is_empty()
        && branches.iter().all(|field| {
            matches!(ir.matcher(ir.field(*field).key), Matcher::Query(query)
        if query.projection == rules::ir::QueryProjection::Values
            && query.schema == selector_schema
            && query.selector == Some(rules::ir::QuerySelector::Sibling(selector)))
        })
}

/// A key may be a value-domain projection, including a query inside a Pattern hole.
pub fn matcher_has_value_query(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(query) => query.projection == rules::ir::QueryProjection::Values,
        Matcher::Union(items) => items.iter().any(|matcher| matcher_has_value_query(ir, *matcher)),
        Matcher::Pattern(parts) => parts.iter().any(|part| matches!(part, PatternPart::Hole(matcher) if matcher_has_value_query(ir, *matcher))),
        _ => false,
    }
}

/// Input-scope validation preserves unresolved ambient registers as Unknown.
pub fn field_scope_validation(
    ir: &RulesIr,
    id: rules::ir::FieldId,
    state: &ScopeState,
) -> crate::analysis::Validation {
    use crate::analysis::Validation;
    let Some(scope) = ir
        .field(id)
        .scope
        .as_ref()
        .filter(|scope| !scope.scopes_in.is_empty())
    else {
        return Validation::Valid;
    };
    match state.current.first() {
        Some(ScopeValue::Invalid) => Validation::Invalid,
        Some(ScopeValue::Known(names))
            if names.len() == 1 && !names[0].eq_ignore_ascii_case("any") =>
        {
            if crate::lowering::scope_value_allows(
                ir,
                state.current.first().expect("scope"),
                &scope.scopes_in,
            ) {
                Validation::Valid
            } else {
                Validation::Invalid
            }
        }
        _ => Validation::Unknown,
    }
}

/// Interprets a scalar matcher using the same reference-prefix and pattern policy everywhere.
pub fn scalar_matches(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
) -> bool {
    scalar_outcome(ir, matcher, value, facts).0 == Some(true)
}

fn scalar_primitive(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
) -> Option<bool> {
    let result = match ir.matcher(matcher) {
        Matcher::Link => crate::is_ir_scope_key(ir, value),
        Matcher::Def { .. } => !value.is_empty(),
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            if strip_prefix.is_some_and(|prefix| {
                value
                    .get(..ir.strings().resolve(prefix).len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(ir.strings().resolve(prefix)))
            }) {
                return Some(false);
            }
            let member = |candidate: &str| {
                let candidate = ir.type_info(*type_id).identifier(candidate);
                subtype.map_or_else(
                    || facts.type_member(*type_id, &candidate),
                    |subtype| facts.type_subtype_member(*type_id, subtype, &candidate),
                )
            };
            member(value)
                || strip_prefix.is_some_and(|prefix| {
                    member(&format!("{}{value}", ir.strings().resolve(prefix)))
                })
        }
        Matcher::Query(_) | Matcher::Union(_) | Matcher::Pattern(_) => {
            unreachable!("bounded container search")
        }
        _ => ir.scalar_matches(matcher, value, &Facts(facts)),
    };
    if !result && !facts.facts_complete() && matches!(ir.matcher(matcher), Matcher::Ref(_)) {
        None
    } else {
        Some(result)
    }
}

/// Shared work and state limits distinguish exhausted search from a rejection.
pub fn scalar_outcome(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
) -> (Option<bool>, Option<rules::pattern::SearchLimit>) {
    scalar_outcome_with_context(ir, matcher, value, facts, &rules::query::NoQueryContext)
}

/// Scalar proof retaining same-container sibling selection.
pub fn scalar_outcome_with_context(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> (Option<bool>, Option<rules::pattern::SearchLimit>) {
    let mut no_cancel = || false;
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
    let matched = rules::pattern::evaluate_with_context(
        ir,
        matcher,
        value,
        &mut budget,
        &rules::query::QueryContextWithFacts::new(ir, facts, context),
        &mut |id, text| scalar_primitive(ir, id, text, facts),
    );
    (matched, budget.limit)
}

/// Scope-link Patterns use exactly the same bounded text search.
pub fn pattern_matches(
    ir: &RulesIr,
    parts: &[PatternPart],
    value: &str,
    facts: &dyn SymbolFacts,
) -> bool {
    let mut no_cancel = || false;
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
    rules::pattern::search_with_context(
        ir,
        parts,
        value,
        &mut budget,
        &rules::query::QueryContextWithFacts::new(ir, facts, &rules::query::NoQueryContext),
        &mut |id, text| scalar_primitive(ir, id, text, facts),
    )
    .matched
        == Some(true)
}

/// Whether a scalar can consume a scope expression. A union may also accept
/// the spelling through a non-scope arm, so validate the whole matcher.
pub fn matcher_has_scope(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Scope(_) | Matcher::ScopedEnum { .. } | Matcher::Link => true,
        Matcher::Union(items) => items.iter().any(|id| matcher_has_scope(ir, *id)),
        _ => false,
    }
}

/// Checks scope links and registers against actual input/output scope context.
pub fn scope_expression_allowed(
    ir: &RulesIr,
    name: &str,
    expected: Option<rules::ir::Symbol>,
    state: Option<&ScopeState>,
    facts: &dyn SymbolFacts,
) -> bool {
    if name.contains('.') {
        let Some(mut current) = state.cloned() else {
            return crate::is_ir_scope_link(ir, name);
        };
        let mut parts = name.split('.').peekable();
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            if !scope_part_allowed(
                ir,
                part,
                if last { expected } else { None },
                Some(&current),
                matching_link(ir, part, facts),
            ) {
                return false;
            }
            if !last {
                current = crate::transition_ir_scope(ir, current, None, part);
            }
        }
        return true;
    }
    scope_part_allowed(ir, name, expected, state, matching_link(ir, name, facts))
}

fn matching_link<'a>(
    ir: &'a RulesIr,
    name: &str,
    facts: &dyn SymbolFacts,
) -> Option<&'a rules::ir::LinkInfo> {
    ir.scopes
        .links
        .iter()
        .find(|link| pattern_matches(ir, &link.pattern, name, facts))
}

/// Explain a rejected field using the same link patterns as validation.
/// For a compound link, the rejected segment may see a different scope.
/// Avoid attributing that failure to the initial scope.
pub fn scope_mismatch(
    ir: &RulesIr,
    key: &str,
    fields: &[rules::ir::FieldId],
    state: &ScopeState,
    facts: &dyn SymbolFacts,
) -> super::Explanation {
    use rules::ir::ScopeRef;

    let mut expected = Vec::new();
    for &id in fields {
        let field = ir.field(id);
        if matches!(ir.matcher(field.key), Matcher::Link) {
            if key.contains('.') {
                return super::Explanation::InvalidContext {
                    key: key.to_owned(),
                    actual: Vec::new(),
                    expected: Vec::new(),
                };
            }
            if let Some(link) = matching_link(ir, key, facts)
                && !scope_part_allowed(ir, key, None, Some(state), Some(link))
            {
                for from in &link.from {
                    if let ScopeRef::Type(scope) = from
                        && !expected.contains(scope)
                    {
                        expected.push(*scope);
                    }
                }
                continue;
            }
        }
        if let Some(scope) = &field.scope {
            for entry in &scope.scopes_in {
                if !expected.contains(entry) {
                    expected.push(*entry);
                }
            }
        }
    }
    let actual = match state.current.first() {
        Some(ScopeValue::Known(names)) => names.iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    };
    super::Explanation::InvalidContext {
        key: key.to_owned(),
        actual,
        expected,
    }
}

fn scope_part_allowed(
    ir: &RulesIr,
    name: &str,
    expected: Option<rules::ir::Symbol>,
    state: Option<&ScopeState>,
    link: Option<&rules::ir::LinkInfo>,
) -> bool {
    let current = state.and_then(|state| state.current.first());
    if let Some(link) = link {
        let target = expected.is_none_or(|expected| match link.to {
            rules::ir::ScopeRef::Any => state
                .and_then(|s| s.guarded_links.as_ref()?.get(name))
                .is_none_or(|actual| crate::lowering::scope_value_allows(ir, actual, &[expected])),
            rules::ir::ScopeRef::Type(actual) => ir.scopes_compatible(actual, expected),
        });
        return target
            && current.is_none_or(|current| {
                matches!(current, ScopeValue::Unknown)
                    || link.from.iter().any(|from| match (from, current) {
                        (rules::ir::ScopeRef::Any, _) => true,
                        (rules::ir::ScopeRef::Type(expected), ScopeValue::Known(names)) => {
                            names.iter().any(|name| {
                                ir.strings()
                                    .lookup_folded(name)
                                    .is_some_and(|actual| ir.scopes_compatible(actual, *expected))
                            })
                        }
                        _ => false,
                    })
            });
    }
    if let Some(expected) = expected {
        if ir
            .strings()
            .lookup_folded(name)
            .is_some_and(|actual| ir.scopes_compatible(actual, expected))
        {
            return true;
        }
        return ir.scopes.register(ir.strings(), name).is_some()
            && state.is_none_or(
                |state| match crate::ir_scope_register_value(ir, state, name) {
                    Some(ScopeValue::Known(names)) => names.iter().any(|name| {
                        ir.strings()
                            .lookup_folded(name)
                            .is_some_and(|actual| ir.scopes_compatible(actual, expected))
                    }),
                    Some(ScopeValue::Invalid) => false,
                    _ => true,
                },
            );
    }
    ir.scope_matches(None, name) || ir.scopes.register(ir.strings(), name).is_some()
}

/// Three-valued scope expression checking, including actual register and link inputs.
pub fn scope_validation(
    ir: &RulesIr,
    name: &str,
    expected: Option<rules::ir::Symbol>,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
) -> crate::analysis::Validation {
    use crate::analysis::Validation;
    // Only a following segment needs the transitioned state. The common
    // single-register expression can borrow the caller's entire stack.
    let mut current = std::borrow::Cow::Borrowed(state);
    let mut unknown = false;
    let mut parts = name.split('.').peekable();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        let expected = if last { expected } else { None };
        let link = matching_link(ir, part, facts);
        if !scope_part_allowed(ir, part, expected, Some(&current), link) {
            return Validation::Invalid;
        }
        if ir.scopes.register(ir.strings(), part).is_some() {
            match crate::ir_scope_register_value(ir, &current, part) {
                Some(ScopeValue::Invalid) => return Validation::Invalid,
                Some(ScopeValue::Known(names))
                    if names.len() == 1 && !names[0].eq_ignore_ascii_case("any") => {}
                _ => unknown = true,
            }
        } else if let Some(link) = link
            && !link
                .from
                .iter()
                .any(|scope| matches!(scope, rules::ir::ScopeRef::Any))
            && current.current.first().is_none_or(|scope| {
                matches!(scope, ScopeValue::Unknown)
                    || matches!(scope, ScopeValue::Known(names)
                    if names.len() != 1 || names[0].eq_ignore_ascii_case("any"))
            })
        {
            unknown = true;
        }
        if !last {
            current = std::borrow::Cow::Owned(crate::transition_ir_scope(
                ir,
                current.into_owned(),
                None,
                part,
            ));
        }
    }
    if unknown {
        Validation::Unknown
    } else {
        Validation::Valid
    }
}

/// Checks the workspace-dependent form without granting missing environment capabilities a pass.
pub fn scalar_validation(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
) -> crate::analysis::Validation {
    scalar_validation_cancellable::<std::convert::Infallible>(
        ir,
        matcher,
        value,
        state,
        facts,
        &mut || Ok(()),
    )
    .unwrap()
    .value
}

/// Validates a value using its physical sibling properties.
pub fn scalar_validation_with_context(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> crate::analysis::Validation {
    scalar_validation_cancellable_with_context::<std::convert::Infallible>(
        ir,
        matcher,
        value,
        state,
        facts,
        context,
        &mut || Ok(()),
    )
    .expect("infallible checkpoint")
    .value
}

/// Cancellation and resource coverage belong to the same scalar goal as its proof.
pub fn scalar_validation_cancellable<E>(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<crate::analysis::Validation>, E> {
    scalar_validation_cancellable_with_context(
        ir,
        matcher,
        value,
        state,
        facts,
        &rules::query::NoQueryContext,
        checkpoint,
    )
}

/// Cancellation-aware proof with physical sibling selector context.
#[allow(clippy::too_many_arguments)]
pub fn scalar_validation_cancellable_with_context<E>(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<crate::analysis::Validation>, E> {
    use crate::analysis::Validation;
    let mut error = None;
    let mut cancelled = || match checkpoint() {
        Ok(()) => false,
        Err(value) => {
            error = Some(value);
            true
        }
    };
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut cancelled);
    let mut unresolved_scope = false;
    let mut check_scope = |text: &str, expected| {
        let answer = scope_validation(ir, text, expected, state, facts);
        unresolved_scope |= answer == Validation::Unknown;
        validation_bool(answer)
    };
    let known = rules::pattern::evaluate_with_context(
        ir,
        matcher,
        value,
        &mut budget,
        &rules::query::QueryContextWithFacts::new(ir, facts, context),
        &mut |id, text| match ir.matcher(id) {
            Matcher::Path(Some(category))
                if ir
                    .game
                    .profile
                    .is_asset_category(ir.strings().resolve(*category)) =>
            {
                facts.asset_member(ir.strings().resolve(*category), text)
            }
            Matcher::ScopedEnum { id, .. } if !ir.enum_contains(*id, text) => Some(false),
            Matcher::Scope(expected)
            | Matcher::ScopedEnum {
                scope: expected, ..
            } => check_scope(text, *expected),
            Matcher::Link if !crate::is_ir_scope_key(ir, text) => Some(false),
            Matcher::Link => check_scope(text, None),
            _ => scalar_primitive(ir, id, text, facts),
        },
    );
    let limit = budget.limit;
    if let Some(error) = error {
        return Err(error);
    }
    let mut coverage = crate::analysis::AnalysisCoverage::default();
    if limit.is_some() {
        coverage
            .limits
            .insert(crate::analysis::AnalysisLimit::PatternSearch);
    } else if known.is_none() {
        coverage.residuals.insert(if unresolved_scope {
            crate::analysis::ResidualReason::Scope
        } else {
            crate::analysis::ResidualReason::Binding
        });
    }
    Ok(crate::analysis::Analysis {
        value: match known {
            Some(true) => Validation::Valid,
            Some(false) => Validation::Invalid,
            None => Validation::Unknown,
        },
        coverage,
    })
}

fn validation_bool(validation: crate::analysis::Validation) -> Option<bool> {
    match validation {
        crate::analysis::Validation::Valid => Some(true),
        crate::analysis::Validation::Invalid => Some(false),
        crate::analysis::Validation::Unknown => None,
    }
}
