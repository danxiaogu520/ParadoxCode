//! Whole-container overload selection, shared by ordinary lowering and Template instances.
use crate::analysis::{Analysis, AnalysisCoverage, AnalysisLimit, ResidualReason, Validation};
use crate::{HirProperty, ScopeState};
use rules::ir::{FieldId, FieldValue, RulesIr, SchemaId, Shape, SymbolFacts};
use text::TextRange;

/// Possible interpretations of one physical block. Valid selection follows field priority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OverloadFact {
    /// Owning property key.
    pub range: TextRange,
    /// Complete container that was checked.
    pub container: TextRange,
    /// Parent rule context.
    pub schema: SchemaId,
    /// Remaining field interpretations; a proved selection contains one field.
    pub fields: Vec<FieldId>,
    /// Complete, rejected, or unresolved selection.
    pub validation: Validation,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Context<'a> {
    schema: SchemaId,
    range: TextRange,
    state: ScopeState,
    indices: &'a [usize],
    branch_self: Option<SchemaId>,
}
enum Task<'a> {
    Enter(Context<'a>, usize),
    Finish(Context<'a>, usize, usize),
}

// An All group needs one rejection to fail. An Any group needs one
// proof to succeed. Unknown wins only when no decisive result exists.
struct Group {
    parent: usize,
    decisive: Validation,
    value: Validation,
}

impl Group {
    fn all(parent: usize) -> Self {
        Self {
            parent,
            decisive: Validation::Invalid,
            value: Validation::Valid,
        }
    }

    fn any(parent: usize) -> Self {
        Self {
            parent,
            decisive: Validation::Valid,
            value: Validation::Invalid,
        }
    }

    fn record(&mut self, value: Validation) {
        if value == self.decisive || value == Validation::Unknown && self.value != self.decisive {
            self.value = value;
        }
    }
}

// Groups are appended after their parents. Each Enter owns the suffix
// added since its mark. Once its nested tasks finish, fold that suffix
// in reverse order and release it for the next sibling.
fn finish(groups: &mut Vec<Group>, target: usize, mark: usize) -> Validation {
    while groups.len() > mark {
        let group = groups.pop().expect("group beyond the mark");
        groups[group.parent].record(group.value);
    }
    groups[target].value
}

/// Checks every alternative against the same full block, rather than mixing their children.
#[allow(clippy::too_many_arguments)]
pub fn select_overloads<E>(
    ir: &RulesIr,
    props: &[HirProperty],
    children: &[Vec<usize>],
    index: usize,
    schema: SchemaId,
    state: &ScopeState,
    fields: &[FieldId],
    facts: &dyn SymbolFacts,
    unknown_ranges: &[TextRange],
    template_text: bool,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<OverloadFact>, E> {
    let property = &props[index];
    let range = property.value_range.unwrap_or(property.range);
    let mut coverage = AnalysisCoverage::default();
    let mut candidates = Vec::new();
    let mut remaining = 262_144usize;
    for field in fields {
        checkpoint()?;
        let Some(child) = ir.child(*field, schema) else {
            continue;
        };
        let next = crate::transition_ir_scope(
            ir,
            state.clone(),
            ir.field(*field).scope.as_ref(),
            &property.key,
        );
        let context = Context {
            schema: child,
            range,
            state: next,
            indices: &children[index],
            branch_self: None,
        };
        let check = check(
            ir,
            props,
            children,
            facts,
            context,
            unknown_ranges,
            template_text,
            &mut remaining,
            checkpoint,
        )?;
        coverage.merge(&check.coverage);
        candidates.push((*field, check.value));
    }
    let (validation, possible) = if let Some((field, _)) = candidates
        .iter()
        .find(|(_, result)| *result == Validation::Valid)
    {
        (Validation::Valid, vec![*field])
    } else {
        let unknown = candidates
            .iter()
            .filter(|(_, result)| *result == Validation::Unknown)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            (Validation::Unknown, unknown)
        } else {
            (Validation::Invalid, fields.to_vec())
        }
    };
    if validation == Validation::Unknown {
        coverage.residuals.insert(ResidualReason::Interpretation);
    }
    Ok(Analysis {
        value: OverloadFact {
            range: property.key_range,
            container: range,
            schema,
            fields: possible,
            validation,
        },
        coverage,
    })
}

#[allow(clippy::too_many_arguments)]
fn check<E>(
    ir: &RulesIr,
    props: &[HirProperty],
    children: &[Vec<usize>],
    facts: &dyn SymbolFacts,
    root: Context<'_>,
    unknown_ranges: &[TextRange],
    template_text: bool,
    remaining: &mut usize,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Analysis<Validation>, E> {
    let mut coverage = AnalysisCoverage::default();
    let mut groups = vec![Group::all(0)];
    let mut memo = std::collections::HashMap::new();
    let mut work = vec![Task::Enter(root, 0)];
    let hole = |range: TextRange| {
        unknown_ranges
            .iter()
            .any(|hole| hole.start() < range.end() && range.start() < hole.end())
    };
    while let Some(task) = work.pop() {
        checkpoint()?;
        if *remaining == 0 {
            coverage.limits.insert(AnalysisLimit::Nodes);
            break;
        }
        *remaining -= 1;
        match task {
            Task::Finish(context, target, mark) => {
                let value = finish(&mut groups, target, mark);
                if target == 0 {
                    return Ok(Analysis { value, coverage });
                }
                memo.insert(context, value);
            }
            Task::Enter(context, target) => {
                if let Some(value) = memo.get(&context) {
                    groups[target].record(*value);
                    continue;
                }
                work.push(Task::Finish(context.clone(), target, groups.len()));
                let query_context =
                    crate::query::PropertyQueryContext::from_indices(props, context.indices)
                        .with_unknown_ranges(unknown_ranges)
                        .defer_templates(template_text);
                let mut occurrences = crate::cardinality::BlockOccurrences::default();
                let mut partial = hole(context.range);
                for index in context.indices {
                    checkpoint()?;
                    if *remaining == 0 {
                        coverage.limits.insert(AnalysisLimit::Nodes);
                        break;
                    }
                    *remaining -= 1;
                    let property = &props[*index];
                    if hole(property.key_range) || template_text && property.key.contains('$') {
                        partial = true;
                        groups[target].record(Validation::Unknown);
                        continue;
                    }
                    let shape = if property.scalar.is_some() {
                        Shape::Scalar
                    } else {
                        Shape::Block
                    };
                    let fields = crate::checking::field_candidates_with_context(
                        ir,
                        context.schema,
                        &property.key,
                        shape,
                        facts,
                        &query_context,
                    );
                    if fields.is_empty() {
                        let unknown = property.value_range.is_none() || property.operator.is_none();
                        let result = if unknown {
                            partial = true;
                            Validation::Unknown
                        } else if ir.schema(context.schema).open {
                            Validation::Valid
                        } else {
                            Validation::Invalid
                        };
                        groups[target].record(result);
                        continue;
                    }
                    let alternatives = groups.len();
                    groups.push(Group::any(target));
                    let mut selected = None;
                    for field in fields {
                        let row = groups.len();
                        groups.push(Group::all(alternatives));
                        let spec = ir.field(field);
                        let (key, limit) = crate::checking::scalar_outcome_with_context(
                            ir,
                            spec.key,
                            &property.key,
                            facts,
                            &query_context,
                        );
                        if limit.is_some() {
                            coverage.limits.insert(AnalysisLimit::PatternSearch);
                        }
                        let key = if key.is_none() {
                            partial = true;
                            Validation::Unknown
                        } else {
                            Validation::Valid
                        };
                        groups[row].record(key);
                        let scope =
                            crate::checking::field_scope_validation(ir, field, &context.state);
                        groups[row].record(scope);
                        if scope == Validation::Invalid {
                            continue;
                        }
                        let result = match (spec.value, property.scalar.as_ref()) {
                            (FieldValue::Scalar(_), Some(value))
                                if hole(value.range)
                                    || template_text && value.value.contains('$') =>
                            {
                                Validation::Unknown
                            }
                            (FieldValue::Scalar(matcher), Some(value)) => {
                                let checked =
                                    crate::checking::scalar_validation_cancellable_with_context(
                                        ir,
                                        matcher,
                                        &value.value,
                                        &context.state,
                                        facts,
                                        &query_context,
                                        checkpoint,
                                    )?;
                                coverage.merge(&checked.coverage);
                                checked.value
                            }
                            (FieldValue::Scalar(_), None) => Validation::Invalid,
                            (_, Some(_)) => Validation::Invalid,
                            _ => Validation::Valid,
                        };
                        groups[row].record(result);
                        if result == Validation::Invalid {
                            continue;
                        }
                        if selected.is_none() {
                            selected = Some(field);
                        }
                        if scope == Validation::Unknown || result == Validation::Unknown {
                            coverage.residuals.insert(ResidualReason::Binding);
                        }
                        if property.scalar.is_none()
                            && !spec.control.as_ref().is_some_and(|control| {
                                control.kind == rules::source::ControlKind::DisplayOnly
                            })
                            && let Some(child) = if matches!(spec.value, FieldValue::SelfBlock) {
                                Some(context.branch_self.unwrap_or(context.schema))
                            } else {
                                ir.child(field, context.schema)
                            }
                        {
                            let state = crate::transition_ir_scope(
                                ir,
                                context.state.clone(),
                                spec.scope.as_ref(),
                                &property.key,
                            );
                            let branch_self = spec
                                .control
                                .as_ref()
                                .filter(|control| {
                                    matches!(
                                        control.kind,
                                        rules::source::ControlKind::Weighted
                                            | rules::source::ControlKind::Chance
                                            | rules::source::ControlKind::Switch
                                    )
                                })
                                .map(|_| context.schema);
                            work.push(Task::Enter(
                                Context {
                                    schema: child,
                                    range: property.value_range.unwrap_or(property.range),
                                    state,
                                    indices: &children[*index],
                                    branch_self,
                                },
                                row,
                            ));
                        }
                    }
                    if let Some(field) = selected {
                        occurrences.record(field, property);
                    }
                }
                let schema = ir.schema(context.schema);
                if !partial && !schema.forms.is_empty() {
                    let outcome =
                        ir.match_forms(&schema.forms, |id| occurrences.count(id), &query_context);
                    match outcome {
                        rules::ir::FormMatch::Mismatch => {
                            groups[target].record(Validation::Invalid);
                        }
                        rules::ir::FormMatch::Unknown => {
                            groups[target].record(Validation::Unknown);
                        }
                        rules::ir::FormMatch::Match => {}
                    }
                }
                if !occurrences
                    .violations(ir, context.schema, &context.state, partial)
                    .is_empty()
                {
                    groups[target].record(Validation::Invalid);
                }
            }
        }
    }
    // Only exhaustion of the node budget can skip the root Finish.
    // A proven failure still outweighs the unexplored remainder.
    groups[0].record(Validation::Unknown);
    Ok(Analysis {
        value: finish(&mut groups, 0, 1),
        coverage,
    })
}

#[test]
fn groups_preserve_disjunctions_across_nested_checks_and_partial_results() {
    use Validation::{Invalid, Unknown, Valid};
    // The first row is incomplete. The second succeeds if either of
    // its nested interpretations succeeds, independent of their order.
    for (a, b, expected) in [
        (Unknown, Valid, Valid),
        (Valid, Invalid, Valid),
        (Unknown, Invalid, Unknown),
        (Invalid, Invalid, Unknown),
    ] {
        let mut groups = vec![
            Group::all(0),
            Group::any(0),
            Group::all(1),
            Group::all(1),
            Group::any(3),
            Group::all(4),
            Group::all(4),
        ];
        groups[2].record(Unknown);
        groups[5].record(a);
        groups[6].record(b);
        finish(&mut groups, 3, 4);
        assert_eq!(groups.len(), 4);
        assert_eq!(finish(&mut groups, 0, 1), expected);
    }

    let mut groups = vec![Group::all(0), Group::any(0), Group::all(1)];
    groups[0].record(Unknown);
    groups[2].record(Invalid);
    groups[2].record(Unknown);
    assert_eq!(finish(&mut groups, 0, 1), Invalid);
}
