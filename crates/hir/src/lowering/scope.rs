//! Evaluate scope transitions, register captures and link keys.

use super::{FactsRef, IrFacts, reference_symbol_name};
use crate::{ScopeState, ScopeValue};
use rules::ir::{Matcher, MatcherId, RefTarget, RulesIr, SchemaId, SymbolFacts};
use std::borrow::Cow;

pub(crate) fn transition_state(
    ir: &RulesIr,
    state: ScopeState,
    effect: Option<&rules::ir::ScopeEffect>,
    key: &str,
) -> ScopeState {
    transition_with_capture(ir, Cow::Owned(state), effect, key, None, None, None).into_owned()
}

/// Most properties do not change any register. Keep the incoming state
/// borrowed until the property actually pushes, resets or writes a scope.
pub(super) fn transition_with_capture<'a>(
    ir: &RulesIr,
    mut state: Cow<'a, ScopeState>,
    effect: Option<&rules::ir::ScopeEffect>,
    key: &str,
    saved_scope: Option<&ScopeValue>,
    entry: Option<&ScopeValue>,
    parent: Option<(SchemaId, &crate::query::OwnedQueryContext)>,
) -> Cow<'a, ScopeState> {
    // A declared entry resets every register, including guarded links.
    // Only keys without an entry can observe the incoming transition.
    if let Some(e) = effect.filter(|e| !e.entry.is_empty()) {
        let value = entry.cloned().unwrap_or_else(|| known_scopes(ir, &e.entry));
        state = Cow::Owned(ScopeState::initial(value));
    } else {
        state = transition_key(ir, state, key, saved_scope);
    }
    if let Some(e) = effect {
        if let Some(push) = e.push {
            state
                .to_mut()
                .push_current(ScopeValue::known_single(ir.strings().resolve(push)));
        }
        let fixed = e.set.iter().map(|(reg, scope)| {
            let scope = ir.strings().resolve(*scope);
            let value = if scope == "any" {
                ScopeValue::Unknown
            } else {
                ScopeValue::known_single(scope)
            };
            (*reg, value)
        });
        let conditional = e.set_by_bool.as_ref().map(|choice| {
            let value =
                match parent.and_then(|(schema, context)| choice.select(ir, schema, context)) {
                    Some(scope) => ScopeValue::known_single(ir.strings().resolve(scope)),
                    None => known_scopes(ir, &[choice.yes, choice.no]),
                };
            (choice.register, value)
        });
        for (reg, value) in fixed.chain(conditional) {
            let name = ir.strings().resolve(reg);
            if let Some((register, depth)) = ir.scopes.register(ir.strings(), name) {
                let state = state.to_mut();
                match register.role {
                    rules::source::RegisterRole::Root => state.root = value,
                    rules::source::RegisterRole::Current => {
                        set_register(&mut state.current, 0, value)
                    }
                    rules::source::RegisterRole::Previous => {
                        set_register(&mut state.previous, depth - 1, value)
                    }
                    rules::source::RegisterRole::From => {
                        set_register(&mut state.from, depth - 1, value)
                    }
                }
            }
        }
    }
    state
}

pub(super) fn known_scopes(ir: &RulesIr, symbols: &[rules::ir::Symbol]) -> ScopeValue {
    ScopeValue::Known(
        symbols
            .iter()
            .map(|s| std::sync::Arc::from(ir.strings().resolve(*s)))
            .collect(),
    )
}

fn transition_key<'a>(
    ir: &RulesIr,
    mut state: Cow<'a, ScopeState>,
    key: &str,
    saved_scope: Option<&ScopeValue>,
) -> Cow<'a, ScopeState> {
    if key.contains('.') && link_or_register_matches(ir, key) {
        for segment in key.split('.') {
            state = transition_with_capture(ir, state, None, segment, None, None, None);
        }
    }
    if let Some((register, depth)) = ir.scopes.register(ir.strings(), key)
        && register.role != rules::source::RegisterRole::Current
    {
        let state = state.to_mut();
        let value = crate::register_value(state, register.role, depth)
            .cloned()
            .unwrap_or(ScopeValue::Unknown);

        state.push_current(value);
    }
    if let Some(link) = ir.scope_link_candidates(key).iter().find(|link| {
        template_key_matches(ir, &link.pattern, key)
            && link_from_matches(ir, link, state.current.first())
    }) {
        let state = state.to_mut();
        let value = match link.to {
            rules::ir::ScopeRef::Any => saved_scope
                .or_else(|| state.guarded_links.as_ref()?.get(key))
                .cloned()
                .unwrap_or(ScopeValue::Unknown),
            rules::ir::ScopeRef::Type(scope) => {
                ScopeValue::known_single(ir.strings().resolve(scope))
            }
        };
        state.push_current(value);
    }

    state
}

pub(crate) fn scope_value_allows(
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

pub(super) fn matcher_accepts_key(
    ir: &RulesIr,
    matcher_id: MatcherId,
    key: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> bool {
    match ir.matcher(matcher_id) {
        Matcher::Scalar | Matcher::Def { .. } => true,
        Matcher::Literal(value) => ir.strings().resolve(*value).eq_ignore_ascii_case(key),
        Matcher::Enum { id } => ir
            .enum_info(*id)
            .rows
            .iter()
            .any(|row| ir.strings().resolve(row.name).eq_ignore_ascii_case(key)),
        Matcher::Int { min, max } => key.parse::<i64>().is_ok_and(|value| {
            min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
        }),
        Matcher::Date => {
            key.split('.').count() == 3 && key.split('.').all(|part| part.parse::<u32>().is_ok())
        }
        Matcher::Pattern(parts) => {
            let mut no_cancel = || false;
            let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
            let result = rules::pattern::search_with_context(
                ir,
                parts,
                key,
                &mut budget,
                &rules::query::QueryContextWithFacts::new(
                    ir,
                    &FactsRef(facts, &out.symbol_facts_dependency),
                    &out.query_context,
                ),
                &mut |matcher, text| Some(matcher_accepts_key(ir, matcher, text, facts, out)),
            );
            if budget.limit.is_some() {
                out.pattern_search_incomplete.set(true);
            }
            result.matched != Some(false)
        }
        Matcher::Union(items) => items
            .iter()
            .any(|item| matcher_accepts_key(ir, *item, key, facts, out)),
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            let Some(key) = reference_symbol_name(ir, *type_id, key, *strip_prefix) else {
                return false;
            };
            out.member(ir, facts, *type_id, *subtype, &key)
        }

        Matcher::Query(_) => {
            crate::checking::scalar_outcome_with_context(
                ir,
                matcher_id,
                key,
                &FactsRef(facts, &out.symbol_facts_dependency),
                &out.query_context,
            )
            .0 != Some(false)
        }
        Matcher::Scope(scope) => ir.scope_matches(*scope, key),
        Matcher::ScopedEnum { scope, id } => {
            ir.enum_contains(*id, key)
                && (ir.scope_matches(*scope, key)
                    || ir.scopes.register(ir.strings(), key).is_some())
        }
        Matcher::Link => link_key_matches(ir, key),
        Matcher::Opaque
        | Matcher::Loc
        | Matcher::Path(_)
        | Matcher::Bool
        | Matcher::Float { .. } => true,
    }
}

pub(super) fn field_value_priority(ir: &RulesIr, field: rules::ir::FieldId) -> u8 {
    let rules::ir::FieldValue::Scalar(matcher) = ir.field(field).value else {
        return 0;
    };
    matcher_value_priority(ir, matcher)
}

fn matcher_value_priority(ir: &RulesIr, matcher: MatcherId) -> u8 {
    match ir.matcher(matcher) {
        Matcher::Loc | Matcher::Ref(_) | Matcher::Enum { .. } | Matcher::Query(_) => 4,
        Matcher::Literal(_) | Matcher::Bool | Matcher::Int { .. } | Matcher::Date => 3,
        Matcher::Union(items) => items
            .iter()
            .map(|item| matcher_value_priority(ir, *item))
            .max()
            .unwrap_or(0),
        Matcher::Scalar | Matcher::Opaque | Matcher::Path(_) => 0,
        _ => 1,
    }
}
pub(super) fn template_key_matches(
    ir: &RulesIr,
    parts: &[rules::ir::PatternPart],
    key: &str,
) -> bool {
    if let [rules::ir::PatternPart::Text(text)] = parts {
        return key.eq_ignore_ascii_case(ir.strings().resolve(*text));
    }
    let mut cursor = 0;
    for (index, part) in parts.iter().enumerate() {
        match part {
            rules::ir::PatternPart::Text(text) => {
                let literal = ir.strings().resolve(*text);
                let offset = if index == 0 {
                    if !key[cursor..]
                        .get(..literal.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(literal))
                    {
                        return false;
                    }
                    0
                } else {
                    let Some(offset) = find_ascii_case_insensitive(&key[cursor..], literal) else {
                        return false;
                    };
                    offset
                };
                cursor += offset + literal.len();
            }
            rules::ir::PatternPart::Hole(_) => {
                if index + 1 == parts.len() {
                    cursor = key.len();
                } else if let rules::ir::PatternPart::Text(next) = parts[index + 1] {
                    let needle = ir.strings().resolve(next);
                    let Some(offset) = find_ascii_case_insensitive(&key[cursor..], needle) else {
                        return false;
                    };
                    cursor += offset;
                }
            }
        }
    }
    cursor == key.len()
}

pub(super) fn find_ascii_case_insensitive(text: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    text.as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

pub(crate) fn link_key_matches(ir: &RulesIr, key: &str) -> bool {
    link_expression_matches(ir, key, true)
}

pub(crate) fn link_or_register_matches(ir: &RulesIr, key: &str) -> bool {
    link_expression_matches(ir, key, false)
}

fn link_expression_matches(ir: &RulesIr, key: &str, as_key: bool) -> bool {
    let single = as_key && ir.scopes.single_link_keys;
    if key.contains('.') {
        return !single
            && key.split('.').all(|segment| {
                !segment.is_empty() && link_expression_matches(ir, segment, as_key)
            });
    }
    if let Some((_, depth)) = ir.scopes.register(ir.strings(), key) {
        return !single || depth == 1;
    }
    ir.scope_link_candidates(key)
        .iter()
        .any(|link| !(as_key && link.value_only) && template_key_matches(ir, &link.pattern, key))
}

fn set_register(registers: &mut Vec<ScopeValue>, index: usize, value: ScopeValue) {
    if registers.len() <= index {
        registers.resize(index + 1, ScopeValue::Unknown);
    }
    registers[index] = value;
}

fn link_from_matches(
    ir: &RulesIr,
    link: &rules::ir::LinkInfo,
    current: Option<&ScopeValue>,
) -> bool {
    let Some(current) = current else { return true };
    if matches!(current, ScopeValue::Unknown) || link.from.is_empty() {
        return true;
    }
    let ScopeValue::Known(current) = current else {
        return false;
    };
    link.from.iter().any(|from| match from {
        rules::ir::ScopeRef::Any => true,
        rules::ir::ScopeRef::Type(expected) => current.iter().any(|known| {
            ir.strings
                .lookup_folded(known)
                .is_some_and(|actual| ir.scopes_compatible(actual, *expected))
        }),
    })
}
