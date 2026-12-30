//! Collect source-ranged references from scalar, pattern and branch matchers.

use super::{
    FactsRef, IrFacts, inference, link_key_matches, link_or_register_matches, matcher_accepts_key,
    push_definition, reference_symbol_name, subtype_names,
};
use crate::{HirReference, HirReferenceOrigin};
use rules::ir::{Matcher, MatcherId, RefTarget, RulesIr, SymbolFacts};
use text::TextRange;

pub(super) fn collect_matcher_refs(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    range: TextRange,
    facts: Option<&dyn SymbolFacts>,
    out: &mut IrFacts,
) {
    collect_matcher_refs_with_definitions(ir, id, value, range, facts, out, true);
}

/// A literal empty fallback accepts an extra spelling but cannot contribute a
/// reference. Keep the same weak key semantics for all non-empty branches.
fn is_optional_localisation(ir: &RulesIr, items: &[MatcherId]) -> bool {
    let (mut scalar, mut localisation) = (false, false);
    for &item in items {
        match ir.matcher(item) {
            Matcher::Scalar => scalar = true,
            Matcher::Literal(s) if ir.strings().resolve(*s).is_empty() => {}
            Matcher::Ref(RefTarget::Type {
                type_id,
                subtype: None,
                strip_prefix: None,
            }) if ir.strings().resolve(ir.type_info(*type_id).name) == "localisation" => {
                localisation = true;
            }
            _ => return false,
        }
    }
    scalar && localisation
}

fn collect_matcher_refs_with_definitions(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    range: TextRange,
    facts: Option<&dyn SymbolFacts>,
    out: &mut IrFacts,
    allow_definitions: bool,
) {
    // Relaxed identity matching must never revive declarations from an invalid
    // outer Pattern. Query projections are always reference-only below.
    let allow_definitions = allow_definitions
        && match ir.matcher(id) {
            Matcher::Pattern(parts) if matcher_contains_query(ir, id) => {
                pattern_value_holes(ir, parts, value, facts, Some(out), false).is_some()
            }
            _ => true,
        };
    match ir.matcher(id) {
        Matcher::Query(query) => {
            if out.query_depth >= 64 {
                out.pattern_search_incomplete.set(true);
                return;
            }
            out.query_depth += 1;
            let resolution = if query.projection == rules::ir::QueryProjection::Keys
                && query.selector.is_none()
            {
                ir.query_selected_fields(
                    query,
                    value,
                    &FactsRef(facts, &out.symbol_facts_dependency),
                    &rules::query::ReferenceQueryContext::new(&out.query_context),
                )
            } else {
                ir.query_fields(
                    query,
                    &FactsRef(facts, &out.symbol_facts_dependency),
                    &rules::query::ReferenceQueryContext::new(&out.query_context),
                )
            };
            if resolution.state == rules::query::QueryState::Deferred {
                out.analysis_coverage
                    .residuals
                    .insert(crate::analysis::ResidualReason::Binding);
            }
            for field in resolution.fields {
                let projected = match query.projection {
                    rules::ir::QueryProjection::Keys => Some(ir.field(field).key),
                    rules::ir::QueryProjection::Values => match ir.field(field).value {
                        rules::ir::FieldValue::Scalar(matcher) => Some(matcher),
                        _ => None,
                    },
                };
                if let Some(projected) = projected {
                    // A query projects identity, never the source field's declaration effects.
                    collect_matcher_refs_with_definitions(
                        ir, projected, value, range, facts, out, false,
                    );
                }
            }
            out.query_depth -= 1;
        }
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            let Some(name) = reference_symbol_name(ir, *type_id, value, *strip_prefix) else {
                return;
            };
            out.references.push(HirReference {
                dispatch: inference::dispatch(ir, *type_id, &name, *subtype),
                kind: vfs::intern_shard_string(ir.strings().resolve(ir.type_info(*type_id).name)),
                name,
                range,
                origin: HirReferenceOrigin::SemanticTyped,
                subtype: subtype
                    .map(|subtype| vfs::intern_shard_string(ir.strings().resolve(subtype))),
            });
        }
        // Enum rows are declared literals, not workspace symbol references.
        // Membership is checked by the field matcher; resolving a row against
        // an unrelated symbol namespace would report valid literals as missing.
        Matcher::Enum { .. } => {}
        Matcher::Loc if value.trim().is_empty() => {}
        Matcher::Loc => out.references.push(HirReference {
            dispatch: None,
            kind: vfs::intern_shard_string("localisation"),
            name: value.into(),
            range,
            origin: HirReferenceOrigin::SemanticTyped,
            subtype: None,
        }),
        Matcher::Def { type_id, subtype } if allow_definitions => push_definition(
            ir,
            out,
            *type_id,
            value,
            range,
            range,
            std::iter::empty(),
            subtype_names(ir, *type_id, *subtype),
        ),
        Matcher::Union(items) => {
            // Keep possible weak references in disk shards even when their translation is
            // supplied later by a different root. Navigation resolves them against its snapshot.
            if is_optional_localisation(ir, items) {
                if !value.is_empty()
                    && value.parse::<f64>().is_err()
                    && value.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'$')
                    })
                {
                    out.references.push(HirReference {
                        dispatch: None,
                        kind: vfs::intern_shard_string("localisation"),
                        name: value.to_owned(),
                        range,
                        origin: HirReferenceOrigin::OptionalLocalisation,
                        subtype: None,
                    });
                }
                return;
            }
            let alternatives = items.to_vec();
            let definite = alternatives
                .iter()
                .copied()
                .filter(|item| {
                    definitely_non_reference(ir, *item, value) && !matcher_has_reference(ir, *item)
                })
                .collect::<Vec<_>>();
            if !definite.is_empty() {
                // Enum fallbacks can overlap actual symbols (for example installed
                // DLC sprites). Retain navigation when a declared ref resolves.
                if definite
                    .iter()
                    .all(|id| matches!(ir.matcher(*id), Matcher::Enum { .. }))
                {
                    for item in &alternatives {
                        if matcher_has_reference(ir, *item)
                            && branch_reference_matches(ir, *item, value, facts, out)
                        {
                            collect_branch_references(
                                ir,
                                *item,
                                value,
                                range,
                                facts,
                                out,
                                allow_definitions,
                            );
                        }
                    }
                } else {
                    // A scope expression may itself contain typed template holes.
                    for item in definite {
                        if matches!(
                            ir.matcher(item),
                            Matcher::Scope(_) | Matcher::ScopedEnum { .. } | Matcher::Link
                        ) {
                            collect_matcher_refs_with_definitions(
                                ir,
                                item,
                                value,
                                range,
                                facts,
                                out,
                                allow_definitions,
                            );
                        }
                    }
                }
                return;
            }
            let refs = alternatives
                .iter()
                .copied()
                .filter(|item| matcher_can_reference(ir, *item, value))
                .collect::<Vec<_>>();
            let matches = refs
                .iter()
                .copied()
                .filter(|item| branch_reference_matches(ir, *item, value, facts, out))
                .collect::<Vec<_>>();
            let typed_matches = matches
                .iter()
                .copied()
                .filter(|id| matcher_has_typed_reference(ir, *id))
                .collect::<Vec<_>>();
            if !typed_matches.is_empty() {
                // Overlapping subtypes and namespaces can both resolve. Keep
                // their real targets; HirFile deduplicates identical sites.
                for selected in typed_matches {
                    collect_branch_references(
                        ir,
                        selected,
                        value,
                        range,
                        facts,
                        out,
                        allow_definitions,
                    );
                }
            } else if !matches.is_empty() {
                for selected in matches {
                    collect_branch_references(
                        ir,
                        selected,
                        value,
                        range,
                        facts,
                        out,
                        allow_definitions,
                    );
                }
            } else if refs.len() == 1 && !alternatives.iter().any(|id| scalar_fallback(ir, *id)) {
                collect_branch_references(ir, refs[0], value, range, facts, out, allow_definitions);
            }
        }
        Matcher::Pattern(parts) => {
            if let Some(holes) = pattern_value_holes(ir, parts, value, facts, Some(out), true) {
                for (matcher, start, end) in holes {
                    collect_matcher_refs_with_definitions(
                        ir,
                        matcher,
                        &value[start..end],
                        subrange(range, value, start, end),
                        facts,
                        out,
                        allow_definitions,
                    );
                }
            }
        }
        Matcher::Link | Matcher::Scope(_) | Matcher::ScopedEnum { .. } => {
            let mut offset = 0;
            for segment in value.split('.') {
                let segment_range = subrange(range, value, offset, offset + segment.len());
                for link in &ir.scopes.links {
                    if let Some(holes) =
                        pattern_value_holes(ir, &link.pattern, segment, facts, Some(out), true)
                    {
                        for (matcher, start, end) in holes {
                            collect_matcher_refs_with_definitions(
                                ir,
                                matcher,
                                &segment[start..end],
                                subrange(segment_range, segment, start, end),
                                facts,
                                out,
                                allow_definitions,
                            );
                        }
                    }
                }
                offset += segment.len() + 1;
            }
        }
        _ => {}
    }
}

pub(super) fn definitely_non_reference(ir: &RulesIr, id: MatcherId, value: &str) -> bool {
    match ir.matcher(id) {
        Matcher::Literal(expected)=>ir.strings().resolve(*expected).eq_ignore_ascii_case(value),
        Matcher::Bool=>value.eq_ignore_ascii_case("yes")||value.eq_ignore_ascii_case("no"),
        Matcher::Int{min,max}=>value.parse::<i64>().is_ok_and(|n|min.is_none_or(|min|n>=min)&&max.is_none_or(|max|n<=max)),
        Matcher::Float{decimal,min,max}=>rules::ir::float_matches(value,*decimal,*min,*max),
        Matcher::Date=>value.split('.').count()==3&&value.split('.').all(|part|part.parse::<u32>().is_ok()),
        Matcher::Enum { id } | Matcher::ScopedEnum { id, .. } => ir.enum_contains(*id, value),
        Matcher::Scalar | Matcher::Loc => false,
        Matcher::Scope(expected)=>ir.scope_matches(*expected,value)||link_or_register_matches(ir,value),
        Matcher::Link=>link_key_matches(ir,value),
        Matcher::Opaque|Matcher::Path(_)|Matcher::Def{..}=>true,
        Matcher::Pattern(parts)=>pattern_value_holes(ir,parts,value,None,None,false).is_some()&&!parts.iter().any(|part|matches!(part,rules::ir::PatternPart::Hole(m) if matcher_has_reference(ir,*m))),
        Matcher::Union(items)=>items.iter().any(|item|definitely_non_reference(ir,*item,value)),
        Matcher::Ref(_)|Matcher::Query(_)=>false,
    }
}
// A fixed prefix such as event_target: cannot consume a bare tag. Keep
// unresolved references in a union when only one branch has the right shape.
// Queries and ambiguous multi-hole patterns still require full resolution.
fn matcher_can_reference(ir: &RulesIr, id: MatcherId, value: &str) -> bool {
    match ir.matcher(id) {
        Matcher::Union(items) => items
            .iter()
            .any(|item| matcher_can_reference(ir, *item, value)),
        Matcher::Pattern(parts)
            if !matcher_contains_query(ir, id)
                && parts
                    .iter()
                    .filter(|part| matches!(part, rules::ir::PatternPart::Hole(_)))
                    .count()
                    == 1 =>
        {
            matcher_has_reference(ir, id)
                && pattern_value_holes(ir, parts, value, None, None, true).is_some()
        }
        _ => matcher_has_reference(ir, id),
    }
}

fn matcher_has_reference(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Ref(_) | Matcher::Loc | Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|item| matcher_has_reference(ir, *item)),
        Matcher::Pattern(parts) => parts.iter().any(
            |part| matches!(part,rules::ir::PatternPart::Hole(m) if matcher_has_reference(ir,*m)),
        ),
        _ => false,
    }
}

pub(super) fn matcher_has_pattern(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Pattern(_) => true,
        Matcher::Union(items) => items.iter().any(|id| matcher_has_pattern(ir, *id)),
        _ => false,
    }
}
fn scalar_fallback(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Scalar => true,
        Matcher::Union(items) => items.iter().any(|item| scalar_fallback(ir, *item)),
        _ => false,
    }
}
fn matcher_has_typed_reference(ir: &RulesIr, id: MatcherId) -> bool {
    match ir.matcher(id) {
        Matcher::Ref(_) | Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|item| matcher_has_typed_reference(ir, *item)),
        Matcher::Pattern(parts) => parts.iter().any(
            |part| matches!(part, rules::ir::PatternPart::Hole(m) if matcher_has_typed_reference(ir, *m)),
        ),
        _ => false,
    }
}
fn branch_reference_matches(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> bool {
    match ir.matcher(id) {
        Matcher::Query(_) => {
            crate::checking::scalar_outcome_with_context(
                ir,
                id,
                value,
                &FactsRef(facts, &out.symbol_facts_dependency),
                &rules::query::ReferenceQueryContext::new(&out.query_context),
            )
            .0 == Some(true)
        }
        Matcher::Ref(_) => reference_matches(ir, id, value, facts, out),
        Matcher::Loc => true,
        Matcher::Pattern(parts) => pattern_value_holes(ir, parts, value, facts, Some(out), true)
            .is_some_and(|holes| {
                holes.iter().any(|(matcher, start, end)| {
                    matcher_has_reference(ir, *matcher)
                        && branch_reference_matches(ir, *matcher, &value[*start..*end], facts, out)
                })
            }),
        Matcher::Union(items) => items
            .iter()
            .any(|item| branch_reference_matches(ir, *item, value, facts, out)),
        _ => false,
    }
}
fn collect_branch_references(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    range: TextRange,
    facts: Option<&dyn SymbolFacts>,
    out: &mut IrFacts,
    allow_definitions: bool,
) {
    match ir.matcher(id) {
        Matcher::Ref(_) | Matcher::Loc | Matcher::Query(_) => {
            collect_matcher_refs_with_definitions(
                ir,
                id,
                value,
                range,
                facts,
                out,
                allow_definitions,
            )
        }
        Matcher::Pattern(parts) => {
            if let Some(holes) = pattern_value_holes(ir, parts, value, facts, Some(out), true) {
                for (matcher, start, end) in holes {
                    if matcher_has_reference(ir, matcher) {
                        collect_branch_references(
                            ir,
                            matcher,
                            &value[start..end],
                            subrange(range, value, start, end),
                            facts,
                            out,
                            allow_definitions,
                        );
                    }
                }
            }
        }
        Matcher::Union(items) => {
            for item in items.iter() {
                collect_branch_references(ir, *item, value, range, facts, out, allow_definitions)
            }
        }
        _ => {}
    }
}
pub(super) fn reference_matches(
    ir: &RulesIr,
    id: MatcherId,
    value: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> bool {
    let Matcher::Ref(target) = ir.matcher(id) else {
        return false;
    };
    match target {
        RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        } => {
            let Some(value) = reference_symbol_name(ir, *type_id, value, *strip_prefix) else {
                return false;
            };
            out.member(ir, facts, *type_id, *subtype, &value)
        }
    }
}
pub(super) fn matcher_contains_query(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(_) => true,
        Matcher::Union(items) => items.iter().any(|matcher| matcher_contains_query(ir, *matcher)),
        Matcher::Pattern(parts) => parts.iter().any(|part| matches!(part, rules::ir::PatternPart::Hole(matcher) if matcher_contains_query(ir, *matcher))),
        _ => false,
    }
}

pub(super) fn pattern_value_holes(
    ir: &RulesIr,
    parts: &[rules::ir::PatternPart],
    value: &str,
    facts: Option<&dyn SymbolFacts>,
    out: Option<&IrFacts>,
    reference_only: bool,
) -> Option<Vec<(MatcherId, usize, usize)>> {
    let mut no_cancel = || false;
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
    let multiple = parts
        .iter()
        .filter(|part| matches!(part, rules::ir::PatternPart::Hole(_)))
        .count()
        > 1;
    let mut primitive = |matcher, text: &str| {
        out.map_or(Some(true), |out| {
            Some(matcher_accepts_key(ir, matcher, text, facts, out))
        })
    };
    let empty = crate::query::OwnedQueryContext {
        unknown_key: true,
        ..Default::default()
    };
    let context = out.map_or(&empty, |out| &out.query_context);
    let local_dependency = std::cell::Cell::new(false);
    let query_facts = FactsRef(
        facts,
        out.map_or(&local_dependency, |out| &out.symbol_facts_dependency),
    );
    let references = rules::query::ReferenceQueryContext::new(context);
    // Only reference extraction may retain an invalid call target. The
    // definitely_non_reference path also uses this search for field candidacy.
    let context: &dyn rules::query::QueryContext =
        if reference_only { &references } else { context };
    let context = rules::query::QueryContextWithFacts::new(ir, &query_facts, context);
    let query_hole = parts.iter().any(|part| match part {
        rules::ir::PatternPart::Hole(matcher) => matcher_contains_query(ir, *matcher),
        _ => false,
    });
    let result = if multiple {
        rules::pattern::unique_search_with_context(
            ir,
            parts,
            value,
            &mut budget,
            &context,
            &mut primitive,
        )
    } else if query_hole {
        rules::pattern::search_with_context(ir, parts, value, &mut budget, &context, &mut primitive)
    } else {
        rules::pattern::search_with_context(ir, parts, value, &mut budget, &context, &mut |_, _| {
            Some(true)
        })
    };
    if result.matched.is_none()
        && budget.limit.is_none()
        && let Some(out) = out
    {
        out.pattern_ambiguous.set(true);
    }
    if budget.limit.is_some()
        && let Some(out) = out
    {
        out.pattern_search_incomplete.set(true);
    }
    (result.matched == Some(true)).then_some(result.holes)
}
pub(super) fn subrange(range: TextRange, value: &str, from: usize, to: usize) -> TextRange {
    if usize::try_from(range.len()).ok() == Some(value.len()) {
        let Some(start) = u32::try_from(from)
            .ok()
            .and_then(|offset| range.start().checked_add(offset))
        else {
            return range;
        };
        let Some(end) = u32::try_from(to)
            .ok()
            .and_then(|offset| range.start().checked_add(offset))
        else {
            return range;
        };
        TextRange::new(start, end).unwrap_or(range)
    } else {
        range
    }
}
