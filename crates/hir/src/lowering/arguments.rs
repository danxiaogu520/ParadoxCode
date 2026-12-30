//! Lower template arguments and merge references from their possible interpretations.

use super::{IrFacts, inference};
use crate::{HirProperty, HirReference, ScopeState};
use parser::ParsedFile;
use rules::ir::{RulesIr, SymbolFacts};
use text::{LogicalPath, TextRange};

#[allow(clippy::too_many_arguments)]
pub(super) fn lower_template_arguments(
    ir: &RulesIr,
    source: &ParsedFile,
    _path: &LogicalPath,
    props: &[HirProperty],
    children: &[usize],
    kind: &str,
    name: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    out: &mut IrFacts,
    _seen: &mut std::collections::BTreeSet<(u32, u32)>,
) {
    // Unknown definition-side bindings remain holes. Concrete siblings still
    // contribute independently provable references.
    let symbolic_context = children
        .iter()
        .any(|index| out.in_template(props[*index].range));
    let Some(ty) = ir.type_by_name(kind) else {
        return;
    };
    let Some(template) = facts.template(ty, name) else {
        out.analysis_coverage
            .limits
            .insert(crate::analysis::AnalysisLimit::UnavailableTemplate);
        return;
    };
    let Some(schema) = crate::template::template_body(ir, ty) else {
        return;
    };
    let mut values = std::collections::BTreeMap::new();
    let mut raw = std::collections::BTreeMap::new();
    let mut present = std::collections::BTreeSet::new();
    for index in children {
        let property = &props[*index];
        let parameter = property.key.to_string();
        if !template.program.parameters.contains(parameter.as_str()) {
            // Unexpected arguments abort native compilation. Do not publish the
            // body’s writes or references as facts of this invocation.
            return;
        }
        if !present.insert(parameter.clone()) {
            continue;
        }
        if let Some(scalar) = &property.scalar {
            if symbolic_context && scalar.value.contains('$') {
                continue;
            }
            values.insert(
                parameter.clone(),
                crate::template::binding_value(source, scalar),
            );
            if let Some(text) = source.text(scalar.range) {
                raw.insert(parameter, text.to_owned());
            }
        }
    }
    let body = crate::template_instance::instantiate::<std::convert::Infallible>(
        ir,
        facts,
        template,
        &values,
        &raw,
        &present,
        schema,
        state.clone(),
        &[],
        crate::template_instance::InstanceGoal::Facts,
        &mut || Ok(()),
    )
    .expect("infallible checkpoint");
    let mut coverage = body.coverage.clone();
    if symbolic_context {
        // Definition-side parameters are deferred until an invocation supplies
        // them. Their expected holes do not make the declaration's lexical
        // references incomplete. Actual calls and resource/source frontiers
        // retain their coverage below.
        coverage
            .residuals
            .remove(&crate::analysis::ResidualReason::Binding);
    }
    out.analysis_coverage.merge(&coverage);
    let project = |range| {
        crate::template_instance::project_source_range(
            &body.rendered,
            range,
            source,
            children.iter().map(|index| &props[*index]),
        )
    };
    let reference_start = out.references.len();
    let mut affixed = std::collections::BTreeMap::<_, Option<HirReference>>::new();
    for call in &body.rendered.calls {
        let partial;
        let (parameter, relative) = if let Some(exact) = &call.source {
            exact
        } else {
            // A single inserted substring is useful for navigation. Keep
            // the incomplete edit coverage even if we can identify it.
            out.analysis_coverage
                .limits
                .insert(crate::analysis::AnalysisLimit::Output);
            let Some(source) = call.affixed_source() else {
                continue;
            };
            partial = source;
            &partial
        };
        let Some(range) = crate::template_instance::project_binding_range(
            parameter,
            *relative,
            source,
            children.iter().map(|index| &props[*index]),
        ) else {
            out.analysis_coverage
                .limits
                .insert(crate::analysis::AnalysisLimit::Output);
            continue;
        };
        let mut reference = HirReference {
            dispatch: ir
                .type_by_name(&call.kind)
                .and_then(|ty| inference::dispatch(ir, ty, &call.name, None)),
            kind: call.kind.clone().into(),
            name: call.name.clone(),
            range,
            origin: crate::HirReferenceOrigin::DynamicDefinition,
            subtype: None,
        };
        if let Some(dispatch) = &mut reference.dispatch {
            dispatch.root = inference::caller(out, state, range);
        }
        if call.source.is_some() {
            out.references.push(reference);
        } else {
            affixed
                .entry(range)
                .and_modify(|existing| {
                    if existing.as_ref() != Some(&reference) {
                        *existing = None;
                    }
                })
                .or_insert(Some(reference));
        }
    }
    let definition_start = out.definitions.len();
    let binding_start = out.binding_references.len();
    let mut origins = std::collections::BTreeMap::new();
    let frontier = std::cell::LazyCell::new(|| body.rendered.structural_frontier());
    for definition in body.hir.definitions() {
        if !body.rendered.has_dependencies(definition.selection_range) {
            continue;
        }
        if body.rendered.has_hole(definition.selection_range)
            || frontier.is_some_and(|start| start <= definition.selection_range.end())
        {
            continue;
        }
        let selection = match project(definition.selection_range) {
            Some(range) => range,
            None => {
                // Keep a generated identity for fact discovery, but an empty
                // selection cannot become a rename edit of an entire argument.
                out.analysis_coverage
                    .limits
                    .insert(crate::analysis::AnalysisLimit::Output);
                let dependencies = body.rendered.dependencies(definition.selection_range);
                let Some(scalar) = children
                    .iter()
                    .filter_map(|index| {
                        let arg = &props[*index];
                        dependencies
                            .contains(arg.key.as_ref())
                            .then_some(arg.scalar.as_ref())
                            .flatten()
                    })
                    .next()
                else {
                    continue;
                };
                TextRange::empty(scalar.range.start())
            }
        };
        let range = project(definition.range).unwrap_or(selection);
        origins.insert(definition.range, range);
        let mut projected = definition.clone();
        projected.range = range;
        projected.selection_range = selection;
        out.local_definitions.insert(&projected);
        out.definitions.push(projected);
    }
    for attributes in body.hir.definition_attributes() {
        if let Some(range) = origins.get(&attributes.definition_range) {
            let mut attrs = attributes.clone();
            attrs.definition_range = *range;
            out.local_definitions.insert_attributes(&attrs);
            out.definition_attributes.push(attrs);
        }
    }
    for (refs, destination) in [
        (body.hir.references(), &mut out.references),
        (
            body.hir.binding_references_for_hover(),
            &mut out.binding_references,
        ),
    ] {
        for reference in refs {
            if !body.rendered.has_dependencies(reference.range) {
                continue;
            }
            let Some(range) = project(reference.range) else {
                out.analysis_coverage
                    .limits
                    .insert(crate::analysis::AnalysisLimit::Output);
                continue;
            };
            let mut reference = reference.clone();
            reference.range = range;
            destination.push(reference);
        }
    }
    dedup_appended(&mut out.definitions, definition_start, |definition| {
        (
            definition.kind.clone(),
            definition.name.clone(),
            definition.range,
            definition.selection_range,
        )
    });
    if !affixed.is_empty() {
        // An exact reference takes precedence. Two different generated
        // names using the same argument have no unique cursor target.
        for reference in &out.references[reference_start..] {
            affixed.remove(&reference.range);
        }
        out.references.extend(affixed.into_values().flatten());
    }
    dedup_template_references(&mut out.references, reference_start);
    dedup_template_references(&mut out.binding_references, binding_start);
}

fn dedup_template_references(references: &mut Vec<HirReference>, previous: usize) {
    dedup_appended(references, previous, |reference| {
        (
            reference.kind.clone(),
            reference.name.clone(),
            reference.range,
        )
    });
}

// A call only deduplicates its own contributions. Preserve their first
// occurrence without walking all declarations emitted by earlier calls.
fn dedup_appended<T, K: Ord>(values: &mut Vec<T>, start: usize, key: impl Fn(&T) -> K) {
    if values.len() <= start + 1 {
        return;
    }
    let mut keys = std::collections::BTreeSet::new();
    let mut keep = start;
    for index in start..values.len() {
        if keys.insert(key(&values[index])) {
            if keep != index {
                values.swap(keep, index);
            }
            keep += 1;
        }
    }
    values.truncate(keep);
}

#[test]
fn deduplication_preserves_the_prefix_and_the_first_item_per_key() {
    let mut calls = [
        (1, "old"),
        (1, "old"),
        (1, "first"),
        (1, "again"),
        (2, "b"),
        (1, "last"),
        (3, "c"),
    ]
    .to_vec();
    dedup_appended(&mut calls, 2, |item| item.0);
    assert_eq!(
        calls,
        [(1, "old"), (1, "old"), (1, "first"), (2, "b"), (3, "c")]
    );
}
