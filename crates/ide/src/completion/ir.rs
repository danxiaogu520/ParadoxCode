mod projection;
mod values;

use projection::projected_consumption_completion;
use values::{
    append_template_value_items, append_value_items, path_value_completion, template_invocation_at,
};

use crate::ir::semantic::{self as ir_semantic, WorkspaceFacts};
use crate::support::{ParsedInput, word_range};
use crate::types::{CancellationToken, Cancelled, CompletionItem, CompletionKind};
use engine::AnalysisSnapshot;
use hir::analysis::{Analysis, AnalysisCoverage, AnalysisLimit};
use rules::ir::{FieldValue, Matcher, MatcherId, RefTarget, Shape};
use text::{TextRange, TextSize};

pub(crate) fn try_ir_completion(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    try_ir_completion_goal(snapshot, input, position, cancellation, false)
}
pub(crate) fn try_ir_completion_for_protocol(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    try_ir_completion_goal(snapshot, input, position, cancellation, true)
}
fn try_ir_completion_goal(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
    protocol: bool,
) -> Result<Option<Analysis<Vec<CompletionItem>>>, Cancelled> {
    if let Some(projected) =
        projected_consumption_completion(snapshot, input, position, cancellation, protocol)?
    {
        return Ok(Some(projected));
    }
    let mut coverage = AnalysisCoverage::default();
    let items = try_ir_completion_inner(snapshot, input, position, cancellation, 0, &mut coverage)?;
    Ok(items.map(|value| Analysis { value, coverage }))
}

fn try_ir_completion_inner(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
    depth: usize,
    coverage: &mut AnalysisCoverage,
) -> Result<Option<Vec<CompletionItem>>, Cancelled> {
    cancellation.checkpoint()?;
    if depth >= 8 {
        coverage.limits.insert(AnalysisLimit::ConsumptionDepth);
        return Ok(Some(Vec::new()));
    }
    if !ir_semantic::has_ir_schema(snapshot, input) {
        return Ok(None);
    }
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let ir = snapshot.ir();
    if let Some(items) = path_value_completion(snapshot, input, hir, position, cancellation)? {
        return Ok(Some(items));
    }
    let local_source = input.source.to_string();
    let local_position = position;
    let local_replacement = word_range(&local_source, local_position);
    let prefix = input.source_text(local_replacement).unwrap_or_default();
    let replacement_range = local_replacement;
    let cursor_schema = schema_fact_at_cursor(hir, position);
    // A projected fragment retains the original CST and its outer properties.
    // Only keys inside the active container can own the scalar being edited;
    // an enclosing block outside the fragment is not a scalar value context.
    let value_property = hir
        .properties()
        .iter()
        .filter(|property| {
            cursor_schema.is_none_or(|schema| {
                schema.range.start() <= property.key_range.start()
                    && property.key_range.end() <= schema.range.end()
            })
        })
        .find(|property| {
            position > property.key_range.end()
                && (position <= property.range.end()
                    || (property.value_range.is_none()
                        && input
                            .source
                            .get(property.range.end() as usize..position as usize)
                            .is_some_and(|gap| gap.trim().is_empty())))
                && property.operator.is_some()
                && !cursor_schema.is_some_and(|active| {
                    hir.field_fact_at(property.key_range).is_some_and(|field| {
                        !hir.schema_facts().iter().any(|parent| {
                            parent.schema == field.schema && parent.range == active.range
                        })
                    })
                })
                && !property.value_range.is_some_and(|range| {
                    !range.is_empty() && hir.schema_facts().iter().any(|fact| fact.range == range)
                })
        });
    let mut items = Vec::new();
    if let Some((invocation, summary)) = template_invocation_at(ir, snapshot, hir, position)
        && let Some(property) = value_property.filter(|property| {
            property.path.len() == invocation.path.len() + 1
                && property.path.starts_with(&invocation.path)
                && summary
                    .parameters
                    .iter()
                    .any(|parameter| parameter.name == property.key.as_ref())
        })
    {
        let constraints = crate::ir::template::parameter_sites_at(
            snapshot,
            hir,
            invocation,
            &summary.kind,
            &summary.name,
            &property.key,
            cancellation,
        )?;
        {
            coverage.merge(&constraints.coverage);
            append_template_value_items(
                snapshot,
                &constraints,
                hir,
                invocation,
                &summary,
                coverage,
                replacement_range,
                prefix,
                &property.key,
                cancellation,
                &mut items,
            )?;
            for item in &mut items {
                item.insert_text = scalar_insert_text(
                    &item.insert_text,
                    property.scalar.as_ref().is_some_and(|scalar| scalar.quoted),
                );
            }
            return Ok(Some(items));
        }
    }
    if value_property.is_none()
        && let Some((_, summary)) = template_invocation_at(ir, snapshot, hir, position)
    {
        for parameter in &summary.parameters {
            cancellation.checkpoint()?;
            if !parameter
                .name
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
            {
                continue;
            }
            items.push(CompletionItem {
                is_snippet: false,
                template_evidence: None,
                label: parameter.name.clone(),
                kind: CompletionKind::DynamicParameter,
                detail: snapshot.ui_language().pick("parameter", "参数").into(),
                documentation: ir
                    .parameter_doc(&summary.kind, &summary.name, &parameter.name, None)
                    .map(|note| game::rule_documentation(snapshot.ui_language(), note).to_owned()),
                replacement_range,
                insert_text: format!("{} = ", parameter.name),
                sort_score: u32::from(!parameter.required),
                deprecated: false,
                resolve_data: None,
            });
        }
        items.sort_by(|a, b| {
            a.sort_score
                .cmp(&b.sort_score)
                .then_with(|| crate::support::ascii_case_cmp(&a.label, &b.label))
        });
        return Ok(Some(items));
    }
    let mut scope_state = schema_fact_at_cursor(hir, position).map(|fact| fact.state.clone());
    if let Some(state) = &mut scope_state
        && state.current.first().is_none_or(|current| matches!(current, hir::ScopeValue::Unknown)
            || matches!(current, hir::ScopeValue::Known(scopes) if scopes.iter().all(|scope| scope.eq_ignore_ascii_case("any"))))
        && let Some(owner) = hir.definitions().iter().find(|definition| contains(definition.range, position)
            && crate::semantic::dynamic_definition_type(snapshot, &definition.kind))
    {
        crate::template::contracts::seed_definition_scope(
            snapshot, &owner.kind, &owner.name, state, cancellation,
        )?;
    }
    if let Some(property) = value_property {
        let Some(fact) = hir.field_fact_at(property.key_range) else {
            return Ok(Some(items));
        };
        let facts = WorkspaceFacts { snapshot };
        let query_context =
            hir::query::PropertyQueryContext::for_property(hir.properties(), property)
                .defer_templates(
                    hir.parameter_references()
                        .iter()
                        .any(|reference| contains(reference.owner_range, position)),
                );
        let mut candidates = hir::checking::field_candidates_with_context(
            ir,
            fact.schema,
            &property.key,
            Shape::Scalar,
            &facts,
            &query_context,
        );
        if candidates
            .iter()
            .any(|field| matches!(ir.matcher(ir.field(*field).key), Matcher::Literal(_)))
        {
            candidates
                .retain(|field| matches!(ir.matcher(ir.field(*field).key), Matcher::Literal(_)));
        }
        candidates.retain(|field_id| {
            ir.field(*field_id).scope.as_ref().is_none_or(|scope| {
                scope.scopes_in.is_empty()
                    || scope_state
                        .as_ref()
                        .and_then(|state| state.current.first())
                        .is_none_or(|current| {
                            ir_semantic::scope_allows(ir, current, &scope.scopes_in)
                        })
            })
        });
        if candidates.iter().any(|id| matches!(ir.field(*id).value, FieldValue::Scalar(matcher) if matches!(ir.matcher(matcher), Matcher::Scalar | Matcher::Opaque)))
            && let Some(schema) = schema_fact_at_cursor(hir, position)
            && let Some((on, mut query)) = legacy_switch_query(ir, hir, schema.range)
            && property.key.eq_ignore_ascii_case(ir.strings().resolve(on))
        {
            query.projection = rules::ir::QueryProjection::Keys;
            query.selector = None;
            for (label, source) in ir_semantic::query_spellings(ir, &query, snapshot, prefix, scope_state.as_ref(), &query_context) {
                let Some(rank) = prefix_rank(&label, prefix) else { continue; };
                let field = ir.field(source);
                items.push(CompletionItem {
                    is_snippet: false, template_evidence: None, label: label.clone(), kind: CompletionKind::Key,
                    detail: ir_semantic::field_context(ir, query.schema, source),
                    documentation: super::field_documentation(snapshot, field, true, &label).map(str::to_owned),
                    replacement_range, insert_text: label, sort_score: rank, deprecated: field.deprecated,
                    resolve_data: Some(format!("ir-field:{}:{}", snapshot.ir_fingerprint(), source.index())),
                });
            }
        }
        // A quoted multi-word option or a selector with colons must be
        // replaced as a unit. Keep delimiters outside the edit and avoid
        // crossing script boundaries in embedded or multi-line text.
        let (replacement_range, prefix) = property
            .scalar
            .as_ref()
            .and_then(|scalar| {
                if !contains(scalar.range, position)
                    || !(scalar.quoted || scalar.value.contains(':'))
                    || scalar.value.contains(['\n', '\r', '$'])
                {
                    return None;
                }
                let raw = input.source_text(scalar.range)?;
                let start = scalar.range.start() + u32::from(raw.starts_with('"'));
                let end = scalar.range.end() - u32::from(raw.len() > 1 && raw.ends_with('"'));
                let range = TextRange::new(start, end)?;
                if position > end {
                    return None;
                }
                // Text after the cursor may name a deleted or renamed symbol.
                let typed = input.source_text(TextRange::new(start, position)?)?;
                Some((range, typed))
            })
            .unwrap_or((replacement_range, prefix));
        // The current token may be incomplete or belong to another overload.
        // Offer every scalar overload available in the current scope.
        for field_id in candidates.iter().copied() {
            let field = ir.field(field_id);
            if let FieldValue::Scalar(matcher) = field.value {
                append_value_items(
                    snapshot,
                    ir,
                    matcher,
                    field_id,
                    field.deprecated,
                    field.doc,
                    replacement_range,
                    prefix,
                    scope_state.as_ref(),
                    &query_context,
                    cancellation,
                    &mut items,
                )?;
            }
        }
        if candidates.is_empty() {
            for field_id in ir.lookup(fact.schema, &property.key, Shape::Block) {
                let field = ir.field(field_id);
                let FieldValue::Block(schema) = field.value else {
                    continue;
                };
                let Some(matcher) = ir.schema(schema).items else {
                    continue;
                };
                let start = items.len();
                append_value_items(
                    snapshot,
                    ir,
                    matcher,
                    field_id,
                    field.deprecated,
                    field.doc,
                    replacement_range,
                    prefix,
                    scope_state.as_ref(),
                    &query_context,
                    cancellation,
                    &mut items,
                )?;
                for item in &mut items[start..] {
                    item.insert_text = format!("{{ {} }}", item.insert_text);
                }
            }
        }
    } else {
        let Some(schema_fact) = schema_fact_at_cursor(hir, position) else {
            return Ok(Some(items));
        };
        let state = scope_state.as_ref().expect("schema fact at cursor");
        let query_context =
            hir::query::PropertyQueryContext::in_container(hir.properties(), schema_fact.range)
                .defer_templates(
                    hir.parameter_references()
                        .iter()
                        .any(|reference| contains(reference.owner_range, position)),
                );
        if let Some(matcher) = ir.schema(schema_fact.schema).items {
            for label in ir_semantic::spellings_with_context(
                ir,
                matcher,
                snapshot,
                prefix,
                Some(state),
                &query_context,
            ) {
                cancellation.checkpoint()?;
                let Some(rank) = prefix_rank(&label, prefix) else {
                    continue;
                };
                items.push(CompletionItem {
                    is_snippet: false,
                    template_evidence: None,
                    label: label.clone(),
                    kind: matcher_kind(ir.matcher(matcher)),
                    detail: ir_semantic::describe(snapshot.ui_language(), ir, matcher),
                    documentation: ir.member_doc(matcher, &label).map(|note| {
                        game::rule_documentation(snapshot.ui_language(), note).to_owned()
                    }),
                    replacement_range,
                    insert_text: label,
                    sort_score: rank,
                    deprecated: false,
                    resolve_data: None,
                });
            }
        }
        let current_property = hir
            .properties()
            .iter()
            .find(|property| contains(property.key_range, position));
        // Cardinality only matters for bounded fields. Count the existing
        // (key, shape) pairs once instead of walking the document per candidate.
        let mut existing_counts = rustc_hash::FxHashMap::default();
        if ir
            .fields(schema_fact.schema)
            .iter()
            .any(|id| ir.field(*id).card.max.is_some())
        {
            for property in hir.properties().iter().filter(|property| {
                current_property.is_none_or(|current| current.key_range != property.key_range)
                    && crate::support::contains(schema_fact.range, property.key_range.start())
            }) {
                let Some(fact) = hir
                    .field_fact_at(property.key_range)
                    .filter(|fact| fact.schema == schema_fact.schema)
                else {
                    continue;
                };
                for shape in [None, Some(Shape::Scalar), Some(Shape::Block)] {
                    if fact.fields.iter().any(|id| ir.shape(*id) == shape) {
                        *existing_counts
                            .entry((property.key.to_ascii_lowercase(), shape))
                            .or_insert(0_u32) += 1;
                    }
                }
            }
        }
        // A schema's own keys__ bundle ranks like local declarations. Other
        // schemas borrowing the same bundle still prefer their local fields.
        let schema_name = ir.strings().resolve(ir.schema(schema_fact.schema).name);
        let preview = std::cell::LazyCell::new(|| {
            hir::checking::display_ranges(ir, hir).contains_descendant(TextRange::empty(position))
        });
        let local_fields = format!("/schemas/{schema_name}/fields/");
        let own_bundle = format!("/mixins/keys__{schema_name}/fields/");
        for field_id in ir.fields(schema_fact.schema) {
            cancellation.checkpoint()?;
            let field = ir.field(field_id);
            if field.scope.as_ref().is_some_and(|scope| {
                !scope.scopes_in.is_empty()
                    && state.current.first().is_some_and(|current| {
                        !ir_semantic::scope_allows(ir, current, &scope.scopes_in)
                    })
            }) && !*preview
            {
                continue;
            }
            let matcher = field.key;
            let compatibility = matches!(ir.matcher(matcher), Matcher::Scalar | Matcher::Opaque)
                .then(|| legacy_switch_query(ir, hir, schema_fact.range))
                .flatten();
            let compatibility_spellings = compatibility.as_ref().map(|(_, query)| {
                ir_semantic::query_spellings(
                    ir,
                    query,
                    snapshot,
                    prefix,
                    Some(state),
                    &query_context,
                )
            });
            let labels = compatibility_spellings.as_ref().map_or_else(
                || {
                    ir_semantic::spellings_with_context(
                        ir,
                        matcher,
                        snapshot,
                        prefix,
                        Some(state),
                        &query_context,
                    )
                },
                |items| items.iter().map(|(label, _)| label.clone()).collect(),
            );
            let template_kind = crate::ir::template::template_kind(ir, matcher);
            let detail = if let Matcher::Enum { id: enum_id } = ir.matcher(matcher) {
                ir.strings()
                    .resolve(ir.enums[enum_id.index()].name)
                    .to_owned()
            } else {
                ir_semantic::field_context(ir, schema_fact.schema, field_id)
            };
            let provenance_rank = 100
                * u32::from(ir.provenance_of(field_id).is_some_and(|origin| {
                    let pointer = ir.strings().resolve(origin.pointer);
                    !pointer.starts_with(&local_fields) && !pointer.starts_with(&own_bundle)
                }));
            for label in labels {
                cancellation.checkpoint()?;
                let Some(rank) = prefix_rank(&label, prefix) else {
                    continue;
                };
                if let Some(kind) = &template_kind
                    && !*preview
                    && !crate::template::contracts::allows_call(
                        snapshot,
                        kind,
                        &label,
                        state,
                        cancellation,
                    )?
                {
                    continue;
                }
                if field.card.max.is_some_and(|max| {
                    existing_counts
                        .get(&(label.to_ascii_lowercase(), ir.shape(field_id)))
                        .copied()
                        .unwrap_or(0)
                        >= max
                }) {
                    continue;
                }
                let assignment =
                    current_property.is_none_or(|property| property.operator.is_none());
                let label_text = key_insert_text(
                    snapshot,
                    ir,
                    matcher,
                    ir.shape(field_id),
                    &label,
                    assignment,
                );
                let label_text = if assignment
                    && matches!(field.value, FieldValue::Scalar(value) if matches!(ir.matcher(value), Matcher::Path(_)))
                {
                    format!("{} = \"$0\"", crate::insertion::snippet_literal(&label))
                } else {
                    label_text
                };
                let source_field_id = compatibility_spellings
                    .as_ref()
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(&label))
                            .map(|(_, field)| *field)
                    })
                    .or_else(|| {
                        ir_semantic::projected_source(ir, matcher, &label, snapshot, &query_context)
                    })
                    .unwrap_or(field_id);
                let source_field = ir.field(source_field_id);
                items.push(CompletionItem {
                    is_snippet: assignment
                        && (ir.shape(field_id) == Some(Shape::Block) || label_text.contains("$0")),
                    template_evidence: None,
                    label: label.clone(),
                    kind: if template_kind.is_some() {
                        CompletionKind::DynamicDefinition
                    } else if matches!(ir.matcher(matcher), Matcher::Literal(_)) {
                        CompletionKind::Key
                    } else {
                        matcher_kind(ir.matcher(matcher))
                    },
                    detail: detail.clone(),
                    documentation: super::field_documentation(snapshot, source_field, true, &label)
                        .map(str::to_owned),
                    replacement_range,
                    insert_text: label_text,
                    sort_score: rank
                        + 1000 * u32::from(field.deprecated || source_field.deprecated)
                        + provenance_rank,
                    deprecated: field.deprecated || source_field.deprecated,
                    resolve_data: Some(format!(
                        "ir-field:{}:{}",
                        snapshot.ir_fingerprint(),
                        source_field_id.index()
                    )),
                });
            }
        }
    }
    if let Some(property) = value_property.filter(|property| {
        property.scalar.is_some()
            || hir.field_fact_at(property.key_range).is_some_and(|field| {
                !hir::checking::field_candidates_with_context(
                    ir,
                    field.schema,
                    &property.key,
                    Shape::Scalar,
                    &WorkspaceFacts { snapshot },
                    &hir::query::PropertyQueryContext::for_property(hir.properties(), property),
                )
                .is_empty()
            })
    }) {
        for item in &mut items {
            if !item.is_snippet {
                item.insert_text = scalar_insert_text(
                    &item.insert_text,
                    property.scalar.as_ref().is_some_and(|scalar| scalar.quoted),
                );
            }
        }
    }
    items.sort_by_cached_key(|item| (item.sort_score, item.label.to_ascii_lowercase()));
    // Retain order is observable; the sets are only membership probes.
    let mut seen = rustc_hash::FxHashSet::default();
    let mut exact_labels = rustc_hash::FxHashSet::default();
    items.retain(|item| {
        let block = item
            .insert_text
            .split_once('=')
            .is_some_and(|(_, value)| value.trim_start().starts_with('{'));
        exact_labels.insert(item.label.clone())
            && seen.insert((item.label.to_ascii_lowercase(), block))
    });
    Ok(Some(items))
}

/// Legacy control metadata projects the same domains as authored field queries.
fn legacy_switch_query(
    ir: &rules::ir::RulesIr,
    hir: &hir::HirFile,
    container: TextRange,
) -> Option<(rules::ir::Symbol, rules::ir::FieldQuery)> {
    let parent = hir
        .properties()
        .iter()
        .find(|property| property.value_range == Some(container))?;
    let control = hir
        .field_fact_at(parent.key_range)?
        .fields
        .iter()
        .filter_map(|id| ir.field(*id).control.as_ref())
        .find(|control| control.kind == rules::source::ControlKind::Switch)?;
    let on = control.on?;
    let mut query =
        rules::ir::FieldQuery::new(control.selector_schema?, rules::ir::QueryProjection::Values);
    query.shape = Some(Shape::Scalar);
    query.call_args_none = true;
    query.selector = Some(rules::ir::QuerySelector::Sibling(on));
    Some((on, query))
}

fn scalar_insert_text(text: &str, quoted: bool) -> String {
    if quoted {
        return parser::encode_quoted_script_text(text);
    }
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '#' | '{' | '}' | '='))
    {
        format!("\"{}\"", parser::encode_quoted_script_text(text))
    } else {
        text.to_owned()
    }
}

fn matcher_kind(matcher: &Matcher) -> CompletionKind {
    match matcher {
        Matcher::Enum { .. } => CompletionKind::EnumMember,
        Matcher::Scope(_) | Matcher::ScopedEnum { .. } | Matcher::Link => CompletionKind::Scope,
        Matcher::Ref(RefTarget::Type { .. }) | Matcher::Def { .. } => CompletionKind::Symbol,
        _ => CompletionKind::Value,
    }
}

fn prefix_rank(label: &str, prefix: &str) -> Option<u32> {
    if label
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    {
        Some(0)
    } else if crate::support::ascii_case_contains(label, prefix) {
        Some(100)
    } else {
        None
    }
}

fn key_insert_text(
    snapshot: &AnalysisSnapshot,
    ir: &rules::ir::RulesIr,
    matcher: MatcherId,
    shape: Option<Shape>,
    label: &str,
    assignment: bool,
) -> String {
    if !assignment {
        return label.to_owned();
    }
    match shape {
        Some(Shape::Block) => template_snippet(snapshot, ir, matcher, label).unwrap_or_else(|| {
            format!(
                "{} = {{\n\t$0\n}}",
                crate::insertion::snippet_literal(label)
            )
        }),
        Some(Shape::Scalar) => template_snippet(snapshot, ir, matcher, label)
            .unwrap_or_else(|| format!("{} = $0", crate::insertion::snippet_literal(label))),
        None => format!("{label} = "),
    }
}

fn template_snippet(
    snapshot: &AnalysisSnapshot,
    ir: &rules::ir::RulesIr,
    matcher: MatcherId,
    name: &str,
) -> Option<String> {
    let rules::ir::Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(matcher) else {
        return None;
    };
    let template = ir.trait_by_name("Template")?;
    let info = ir.type_info(*type_id);
    if !info
        .trait_impls
        .iter()
        .any(|implementation| implementation.trait_id == template)
    {
        return None;
    }
    let kind = ir.strings().resolve(info.name);
    crate::semantic::definition_snippet_if_present(snapshot, kind, name)
}

fn contains(range: TextRange, position: TextSize) -> bool {
    if range.is_empty() {
        range.start() == position
    } else {
        position >= range.start() && position <= range.end()
    }
}

fn schema_fact_at_cursor(hir: &hir::HirFile, position: TextSize) -> Option<&hir::SchemaFact> {
    hir.schema_facts()
        .iter()
        .filter(|fact| {
            crate::support::contains(fact.range, position) || fact.range.end() == position
        })
        .min_by_key(|fact| fact.range.len())
}

#[cfg(test)]
mod tests;
