//! Walk schema containers and dispatch each property to its matching field.

use super::{
    FactsRef, IrFacts, collect_matcher_refs, definitely_non_reference, field_value_priority,
    inference, lower_field_candidate, lower_overload_branches, matcher_accepts_key,
    matcher_contains_query, matcher_has_pattern, reference_matches, roots, scope_value_allows,
    transition_with_capture,
};
use crate::reader::NameRole;
use crate::{
    FieldFact, HirProperty, HirReferenceOrigin, HirScalar, ScopeFact, ScopeState, ScopeValue,
};
use parser::ParsedFile;
use rules::ir::{FieldIds, Matcher, RulesIr, SchemaId, Shape, SubtypeSet, SymbolFacts};
use std::borrow::Cow;
use text::{LogicalPath, TextRange};

#[allow(clippy::too_many_arguments)]
pub(super) fn descend(
    ir: &RulesIr,
    path: &LogicalPath,
    props: &[HirProperty],
    bare_values: &[HirScalar],
    children: &[Vec<usize>],
    indices: &[usize],
    schema: SchemaId,
    subtypes: SubtypeSet,
    state: &ScopeState,
    facts: Option<&dyn SymbolFacts>,
    source: &ParsedFile,
    out: &mut IrFacts,
    seen: &mut std::collections::BTreeSet<(u32, u32)>,
    container_range: TextRange,
    branch_self_schema: Option<SchemaId>,
    receiver: Option<inference::Receiver>,
) {
    let needs_query=ir.prepared_schema_queries(schema).unwrap_or_else(|| {
        ir.schema(schema).items.is_some_and(|matcher|matcher_contains_query(ir,matcher))
            || ir.fields(schema).iter().any(|id| {
                let field=ir.field(*id);
                field.scope.as_ref().is_some_and(|scope|scope.set_by_bool.is_some())
                    || matcher_contains_query(ir,field.key)
                    || matches!(field.value,rules::ir::FieldValue::Scalar(matcher) if matcher_contains_query(ir,matcher))
            })
    });
    let query_context = if needs_query {
        crate::query::PropertyQueryContext::from_indices(props, indices)
            .with_unknown_ranges(&out.unknown_ranges)
            .defer_templates(out.in_template(container_range))
            .to_owned()
    } else {
        Default::default()
    };
    out.query_context = query_context.clone();
    if let Some(matcher) = ir.schema(schema).items {
        // Only direct list members use this matcher. Nested properties own
        // their values, even when they also contain unkeyed list elements.
        let start =
            bare_values.partition_point(|item| item.range.start() < container_range.start());
        let items = bare_values[start..]
            .iter()
            .take_while(|item| item.range.start() < container_range.end());
        // Both streams follow source order. Keep the furthest end of any
        // child that has started, including overlapping recovery ranges.
        let mut children = indices.iter().map(|i| props[*i].range).peekable();
        let mut child_end = None::<u32>;
        for item in items {
            while let Some(range) = children.next_if(|range| range.start() <= item.range.start()) {
                child_end = Some(child_end.unwrap_or(0).max(range.end()));
            }
            if item.range.end() <= container_range.end()
                && child_end.is_none_or(|end| end < item.range.end())
            {
                collect_matcher_refs(ir, matcher, &item.value, item.range, facts, out);
            }
        }
    }
    // A root whose definition depends on earlier siblings is not self-contained.
    let ordered_root = out.root_memo.is_some()
        && indices.first().is_some_and(|i| props[*i].top_level)
        && ir
            .fields(schema)
            .iter()
            .any(|id| ir.field(*id).repeat_as_reference);
    let mut ordinals = crate::cardinality::KeyOccurrences::default();
    let mut slots = crate::reader::OperandSlots::default();
    let mut next_sibling = 0;
    let start_attrs = out.definition_attributes.len();
    for (position, index) in indices.iter().copied().enumerate() {
        out.query_context = query_context.clone();
        let p = &props[index];
        // An unreadable operator cannot introduce a definition or contribute
        // a field to the enclosing block. Keep its property for the repair.
        if (p.operator.is_some() || ir.schema(schema).assignments_only())
            && !ir
                .game
                .profile
                .accepts_script_operator(p.operator.as_deref())
        {
            continue;
        }
        if p.top_level
            && let Some(base) = &mut out.base_misses
        {
            base.get_mut()
                .start_root(index, out.symbol_facts_dependency.get());
        }
        let mut role = slots.record(ir, schema, p);
        let root_metadata =
            (p.top_level && !needs_query && !ordered_root && out.root_memo.is_some())
                .then(|| roots::Metadata::take(out));
        // Resolve eligibility and hash a closed body only once, on both
        // hits and misses. Each root still has its own coverage and flags.
        let root_capture = if let (Some(metadata), Some(session), Some(facts)) =
            (&root_metadata, &out.root_memo, facts)
        {
            match session.probe(
                ir, path, source, p, schema, &subtypes, state, out, seen, facts,
            ) {
                Some(roots::Probe::Reuse(delta)) => {
                    delta.apply(out, seen);
                    metadata.restore(out);
                    continue;
                }
                Some(roots::Probe::Record(capture)) => Some(capture),
                None => None,
            }
        } else {
            None
        };
        let recording = root_capture
            .as_ref()
            .and_then(|_| facts.map(crate::memo::RecordingFacts::new));
        let facts = recording
            .as_ref()
            .map(|facts| facts as &dyn SymbolFacts)
            .or(facts);
        if let Some(hit) = out.prefix_memo.as_ref().and_then(|memo| {
            memo.lookup(
                props,
                bare_values,
                p,
                schema,
                &subtypes,
                state,
                branch_self_schema,
                out,
                seen,
            )
        }) {
            if let Some(memo) = &mut out.prefix_memo {
                memo.hits += 1;
            }
            hit.apply(out, seen);
            if let Some(metadata) = root_metadata {
                metadata.restore(out);
            }
            continue;
        }
        let capture = out.prefix_memo.as_ref().and_then(|memo| {
            memo.capture(
                ir,
                props,
                bare_values,
                p,
                schema,
                &subtypes,
                state,
                branch_self_schema,
                out,
                seen,
            )
        });
        let shape = if p.scalar.is_some() {
            Shape::Scalar
        } else {
            Shape::Block
        };
        // Exact fields of this shape shadow patterns. Keep ordinary
        // selections inline through filtering and overload resolution.
        let mut candidates = ir.lookup_exact(schema, &p.key, shape).collect::<FieldIds>();
        if candidates.is_empty() {
            candidates.extend(ir.schema(schema).patterns.iter().copied().filter(|id| {
                ir.shape(*id) == Some(shape)
                    && matcher_accepts_key(ir, ir.field(*id).key, &p.key, facts, out)
            }));
        }
        // Scope filtering falls back to all fields when none match. For
        // a single field either outcome therefore keeps the same choice.
        if candidates.len() > 1 {
            let in_scope = |id: &rules::ir::FieldId| {
                ir.field(*id).scope.as_ref().is_none_or(|effect| {
                    effect.scopes_in.is_empty()
                        || state.current.first().is_none_or(|current| {
                            scope_value_allows(ir, current, &effect.scopes_in)
                        })
                })
            };
            if candidates.iter().any(in_scope) {
                candidates.retain(|id| in_scope(id));
            }
            candidates.sort_by_key(|id| std::cmp::Reverse(field_value_priority(ir, *id)));
        }
        if let Some(scalar) = &p.scalar {
            for id in candidates.iter() {
                if let rules::ir::FieldValue::Scalar(matcher) = ir.field(*id).value
                    && matcher_has_pattern(ir, matcher)
                    && crate::checking::scalar_outcome(
                        ir,
                        matcher,
                        &scalar.value,
                        &FactsRef(facts, &out.symbol_facts_dependency),
                    )
                    .1
                    .is_some()
                {
                    out.pattern_search_incomplete.set(true);
                }
            }
        }
        let selected = p
            .scalar
            .as_ref()
            .and_then(|scalar| {
                candidates.iter().copied().find(|id| {
                    let rules::ir::FieldValue::Scalar(matcher) = ir.field(*id).value else {
                        return false;
                    };
                    // Untyped alternatives must not hide a malformed typed value.
                    field_value_priority(ir, *id) > 0
                        && (reference_matches(ir, matcher, &scalar.value, facts, out)
                            || definitely_non_reference(ir, matcher, &scalar.value)
                            || crate::checking::scalar_outcome_with_context(
                                ir,
                                matcher,
                                &scalar.value,
                                &FactsRef(facts, &out.symbol_facts_dependency),
                                &out.query_context,
                            )
                            .0 == Some(true))
                })
            })
            .or_else(|| candidates.first().copied());
        // A runtime target or preview can leave the current scope unknown. Keep
        // scalar overloads until the IDE can also check the value's registers;
        // a stateless ROOT match cannot choose country vs province here.
        let uncertain_scope = state.current.first().is_none_or(|scope| match scope {
            ScopeValue::Unknown => true,
            ScopeValue::Known(names) => names.len() != 1 || names[0].eq_ignore_ascii_case("any"),
            ScopeValue::Invalid => false,
        });
        if p.scalar.is_some() && !uncertain_scope && candidates.len() > 1 {
            candidates.clear();
            candidates.extend(selected);
        }
        let mut fork = false;
        if p.scalar.is_none() && candidates.len() > 1 {
            let template_text = out.in_template(p.range);
            let checked = crate::block_checking::select_overloads::<std::convert::Infallible>(
                ir,
                props,
                children,
                index,
                schema,
                state,
                &candidates,
                &FactsRef(facts, &out.symbol_facts_dependency),
                &out.unknown_ranges,
                template_text,
                &mut || Ok(()),
            )
            .expect("infallible checkpoint");
            out.analysis_coverage.merge(&checked.coverage);
            candidates.clear();
            candidates.extend_from_slice(&checked.value.fields);
            fork = checked.value.validation != crate::analysis::Validation::Valid;
            if out.retain_validation_facts {
                out.overload_facts.push(checked.value);
            }
        }
        // Scope alternatives remain in FieldFact for diagnostics. Symbol
        // collection must still respect each alternative's value domain: a
        // religion accepted by one overload is not an unresolved country tag
        // merely because another overload uses that namespace.
        let scalar_symbol_fields = p.scalar.as_ref().and_then(|scalar| {
            let matching = candidates
                .iter()
                .copied()
                .filter(|id| match ir.field(*id).value {
                    rules::ir::FieldValue::Scalar(matcher) => {
                        reference_matches(ir, matcher, &scalar.value, facts, out)
                            || definitely_non_reference(ir, matcher, &scalar.value)
                            || crate::checking::scalar_outcome_with_context(
                                ir,
                                matcher,
                                &scalar.value,
                                &FactsRef(facts, &out.symbol_facts_dependency),
                                &out.query_context,
                            )
                            .0 == Some(true)
                    }
                    _ => false,
                });
            // A sole alternative always contributes, but we must still
            // evaluate its matcher to record negative workspace lookups.
            if candidates.len() <= 1 {
                matching.for_each(drop);
                return None;
            }
            let matching = matching.collect::<FieldIds>();
            (!matching.is_empty()).then_some(matching)
        });
        if candidates.is_empty()
            && shape == Shape::Block
            && !crate::parameters::delimited_parameters(&p.key, p.key_range, '$').is_empty()
            && out.in_template(p.range)
        {
            // A replacement can supply a scope key. Retain symbols reachable through the
            // declared link body with unknown current scope; this is not a concrete field
            // selection, so defer structural/scope facts until invocation bindings exist.
            let schemas = ir
                .schema(schema)
                .patterns
                .iter()
                .filter_map(|field| {
                    matches!(ir.matcher(ir.field(*field).key), Matcher::Link)
                        .then(|| ir.child(*field, schema))
                        .flatten()
                })
                .collect::<std::collections::BTreeSet<_>>();
            for child_schema in schemas {
                let schema_start = out.schema_facts.len();
                let field_start = out.field_facts.len();
                let scope_start = out.scope_facts.len();
                let reference_start = out.references.len();
                let mut child_state = state.clone();
                child_state.current = vec![ScopeValue::Unknown];
                descend(
                    ir,
                    path,
                    props,
                    bare_values,
                    children,
                    &children[index],
                    child_schema,
                    subtypes.clone(),
                    &child_state,
                    facts,
                    source,
                    out,
                    seen,
                    p.value_range.unwrap_or(p.range),
                    None,
                    None,
                );
                out.schema_facts.truncate(schema_start);
                if let Some(merged) = &mut out.merge_state {
                    merged.truncate(schema_start, field_start, scope_start);
                }
                out.field_facts.truncate(field_start);
                out.scope_facts.truncate(scope_start);
                for reference in &mut out.references[reference_start..] {
                    if reference.origin == HirReferenceOrigin::SemanticTyped {
                        reference.origin = HirReferenceOrigin::UnboundScope;
                    }
                }
            }
        }
        let entry = if let [id] = candidates.as_slice()
            && let Some(effect) = &ir.field(*id).scope
            // Guards can only narrow a set to a nonempty strict subset.
            && effect.entry.len() > 1
            && let Some(body) = ir.child(*id, schema)
        {
            inference::guarded_entry(ir, body, &effect.entry, props, children, index)
        } else {
            None
        };
        let branch = if let [id] = candidates.as_slice()
            && out.definition_attributes.len() > start_attrs
        {
            inference::guarded_links(
                ir,
                schema,
                props,
                children,
                &indices[..position],
                index,
                *id,
                source,
                &out.definition_attributes[start_attrs..],
                state,
                facts,
                out,
            )
        } else {
            None
        };
        let state = branch.as_ref().unwrap_or(state);
        let captured = if shape == Shape::Block && !p.top_level && !out.in_template(container_range)
        {
            inference::captured_link(
                ir,
                schema,
                props,
                children,
                &indices[..position],
                &p.key,
                state,
                receiver,
                facts,
                out,
            )
        } else {
            None
        };
        let saved_scope = captured.as_ref();
        if out.retain_validation_facts {
            out.field_facts.push(FieldFact {
                range: p.key_range,
                schema,
                fields: candidates.clone(),
                subtypes: subtypes.clone(),
            });
        }
        if out.retain_validation_facts {
            out.scope_facts.push(ScopeFact::for_property(
                p.key_range,
                ir.strings().resolve(ir.schema(schema).name),
                state,
                candidates.first().map(|id| {
                    transition_with_capture(
                        ir,
                        Cow::Borrowed(state),
                        ir.field(*id).scope.as_ref(),
                        &p.key,
                        saved_scope,
                        entry.as_ref(),
                        Some((schema, &query_context)),
                    )
                }),
                &out.scope_facts,
            ));
        }
        // Advance only on demand. Include siblings replayed from a prefix memo,
        // without counting children or counting one property per overload.
        if role.is_none()
            && candidates
                .iter()
                .any(|id| ir.field(*id).repeat_as_reference)
        {
            let mut ordinal = 1;
            for sibling in &indices[next_sibling..=position] {
                ordinal = ordinals.record(&props[*sibling]);
            }
            if ordinal > 1 {
                role = Some(NameRole::Source);
            }
            next_sibling = position + 1;
        }
        if fork {
            lower_overload_branches(
                out,
                seen,
                p.range,
                &candidates,
                |branch, branch_seen, id| {
                    lower_field_candidate(
                        ir,
                        path,
                        props,
                        bare_values,
                        children,
                        index,
                        schema,
                        &subtypes,
                        state,
                        saved_scope,
                        entry.as_ref(),
                        None,
                        facts,
                        source,
                        branch,
                        branch_seen,
                        branch_self_schema,
                        scalar_symbol_fields.as_deref(),
                        role,
                        id,
                    );
                },
            );
        } else {
            // Only the first field's transition was recorded. Hold the
            // shared fact while recursion appends to the table, and compute
            // any other candidates in their own rule context.
            let recorded = if shape == Shape::Block && out.retain_validation_facts {
                out.scope_facts.last().cloned()
            } else {
                None
            };
            let mut transition = recorded.as_ref().and_then(|fact| fact.transition.as_ref());
            for &id in candidates.iter() {
                out.query_context = query_context.clone();
                lower_field_candidate(
                    ir,
                    path,
                    props,
                    bare_values,
                    children,
                    index,
                    schema,
                    &subtypes,
                    state,
                    saved_scope,
                    entry.as_ref(),
                    transition.take(),
                    facts,
                    source,
                    out,
                    seen,
                    branch_self_schema,
                    scalar_symbol_fields.as_deref(),
                    role,
                    id,
                );
            }
        }
        if let Some(capture) = capture
            && let Some(mut memo) = out.prefix_memo.take()
        {
            memo.remember(capture, out, seen);
            out.prefix_memo = Some(memo);
        }
        if let (Some(memo), Some(capture), Some(recording)) =
            (&out.root_memo, root_capture, recording)
        {
            memo.remember(capture, out, seen, recording.finish());
        }
        if let Some(metadata) = root_metadata {
            metadata.restore(out);
        }
    }
    // A literal tag in a template can establish the type of a possible save.
    // An uninstantiated template cannot by itself send that object anywhere.
    if indices.len() > 1
        && out.definition_attributes[start_attrs..]
            .iter()
            .any(|a| a.capture.is_some())
        && !out.in_template(container_range)
    {
        let attrs = &mut out.definition_attributes[start_attrs..];
        inference::record_handoffs(ir, schema, props, children, indices, attrs);
    }
}
