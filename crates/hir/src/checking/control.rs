//! Check constant predicates and control-flow branches.

use super::{
    ConstraintEvidence, Facts, IssueKind, conditional, constant_control_value, display_ranges,
    logic_value, matcher_label, query_selector_explanation, scalar_outcome_with_context,
    schema_has_sibling_query,
};
use rules::ir::{Matcher, RulesIr, Shape, SymbolFacts};
use rules::query::{QueryContext, QueryState};
use rules::source::ControlKind;

/// A continuation with no chain of its own inherits the keys from the
/// preceding branch. Remember the last such lookup at each nesting depth.
#[derive(Clone, Copy)]
struct Continuation<'a> {
    position: usize,
    container: Option<text::TextRange>,
    keys: &'a [rules::ir::Symbol],
}

fn previous_chain<'a>(
    ir: &'a RulesIr,
    hir: &crate::HirFile,
    position: usize,
    container: Option<text::TextRange>,
    cached: Option<Continuation<'a>>,
) -> &'a [rules::ir::Symbol] {
    let property = &hir.properties()[position];
    let parent_path = property.path.split_last().map(|(_, path)| path);
    // Properties have distinct, source-ordered starts. Skip descendants and
    // unrelated paths, stopping at the first decisive sibling in this container.
    for (index, sibling) in hir.properties()[..position].iter().enumerate().rev() {
        if container.is_some_and(|c| sibling.range.start() < c.start()) {
            break;
        }
        if sibling.range.end() > property.range.start()
            || container.is_some_and(|c| sibling.range.end() > c.end())
            || sibling.path.split_last().map(|(_, path)| path) != parent_path
        {
            continue;
        }
        if let Some(last) = cached
            && last.position == index
            && last.container == container
        {
            return last.keys;
        }
        let Some(previous) = hir
            .field_fact_at(sibling.key_range)
            .and_then(|fact| fact.fields.first())
            .and_then(|id| ir.field(*id).control.as_ref())
        else {
            break;
        };
        match previous.kind {
            ControlKind::BranchContinue if previous.chain.is_empty() => continue,
            ControlKind::Branch | ControlKind::BranchContinue => return &previous.chain,
            _ => break,
        }
    }
    &[]
}

pub fn control_lints<E>(
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: Option<&crate::template_text::RenderedTemplate>,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<ConstraintEvidence>, E> {
    control_lints_localized(
        text::UiLanguage::English,
        ir,
        hir,
        facts,
        source,
        checkpoint,
    )
}

/// Check the same constraints with explanations in the requested language.
pub fn control_lints_localized<E>(
    lang: text::UiLanguage,
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: Option<&crate::template_text::RenderedTemplate>,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<ConstraintEvidence>, E> {
    let display = display_ranges(ir, hir);
    check_controls(lang, ir, hir, facts, source, &display, checkpoint)
}

pub(super) fn check_controls<E>(
    lang: text::UiLanguage,
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: Option<&crate::template_text::RenderedTemplate>,
    display: &super::ContainerRanges,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<ConstraintEvidence>, E> {
    let mut diagnostics = Vec::new();
    let binding_dependent = |range| hir.parameter_references_in_range(range).next().is_some();
    let schemas =
        std::cell::LazyCell::new(|| crate::query::SchemaFactIndex::new(hir.schema_facts()));
    let mut continuations = Vec::new();
    let parents = std::cell::LazyCell::new(|| {
        crate::scope::property_parents(hir.properties()).collect::<Vec<_>>()
    });
    for (position, (property, field_fact)) in hir.properties_with_fields().enumerate() {
        if display.contains_descendant(property.range) {
            continue;
        }
        checkpoint()?;
        if source.is_some_and(|source| source.has_hole(property.range)) {
            continue;
        }
        let Some(fact) = field_fact else {
            continue;
        };
        let Some(field) = fact.fields.first().map(|field| ir.field(*field)) else {
            continue;
        };
        if matches!(ir.matcher(field.key), Matcher::Link)
            && let Some(issue) = conditional::check(lang, ir, hir, position, source)
        {
            diagnostics.push(issue);
        }
        let Some(control) = &field.control else {
            continue;
        };
        let direct_children = || {
            hir.properties_in_range(property.range).filter(|child| {
                child.path.len() == property.path.len() + 1
                    && child.path.starts_with(&property.path)
            })
        };
        match control.kind {
            ControlKind::Logic => {
                // Distinguish empty, single-condition and multi-condition logic.
                let count = direct_children().take(2).count();
                let op = control.op.map(|op| ir.strings().resolve(op));
                let is_not = op.is_some_and(|op| op.eq_ignore_ascii_case("not"));
                if count == 0 || (is_not && count > 1) {
                    diagnostics.push(ConstraintEvidence::new(
                        IssueKind::LogicalContainer,
                        IssueKind::LogicalContainer.severity(),
                        property.key_range,
                        if count == 0 {
                            let value = logic_value(op.unwrap_or("and"), std::iter::empty()).unwrap_or(true);
                            text::localized!(lang, "empty `{}` container is always {value}", "空的 `{}` 容器始终为 {value}", property.key)
                        } else {
                            lang.pick("`NOT` with multiple conditions is true only when none of them hold (an AND of NOTs).", "`NOT` 包含多个条件时，只有所有条件均不成立才为真。").into()
                        },
                    ));
                }
                if count == 1
                    && op.is_some_and(|op| {
                        op.eq_ignore_ascii_case("or") || op.eq_ignore_ascii_case("and")
                    })
                {
                    diagnostics.push(ConstraintEvidence::new(IssueKind::LogicalContainer, IssueKind::LogicalContainer.severity(), property.key_range,
                        text::localized!(lang, "`{}` with a single condition is equivalent to the condition itself; the wrapper can be removed", "`{}` 仅含一个条件，与该条件本身等价，可以移除外层代码块", property.key)));
                }
                if count > 0
                    && let Some(value) = constant_control_value(ir, hir, property)
                {
                    diagnostics.push(ConstraintEvidence::new(
                        IssueKind::ConstantCondition,
                        IssueKind::ConstantCondition.severity(),
                        property.range,
                        text::localized!(
                            lang,
                            "this logic container is always {}",
                            "此逻辑容器始终为 {}",
                            if value { "true" } else { "false" }
                        ),
                    ));
                }
            }
            ControlKind::Branch | ControlKind::BranchContinue => {
                if let Some(guard) = control.guard {
                    let guard_name = ir.strings().resolve(guard);
                    let mut children = direct_children().peekable();
                    let empty = children.peek().is_none();
                    let guard = children.find(|child| child.key.eq_ignore_ascii_case(guard_name));
                    if let Some(guard) = guard
                        && let Some(value) = constant_control_value(ir, hir, guard)
                    {
                        diagnostics.push(ConstraintEvidence::new(IssueKind::ConstantCondition, IssueKind::ConstantCondition.severity(), property.key_range,
                            if value { text::localized!(lang, "`{guard_name}` of this `{}` is always true; the branch wrapper is redundant", "此 `{}` 的 `{guard_name}` 恒为真，可以移除外层分支", property.key) }
                            else { text::localized!(lang, "`{guard_name}` of this `{}` is always false; the branch can never run", "此 `{}` 的 `{guard_name}` 恒为假，分支永远不会执行", property.key) }));
                    }
                    if guard.is_none() {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::MissingLimit,
                            IssueKind::MissingLimit.severity(),
                            property.key_range,
                            text::localized!(lang, "`{}` without `{guard_name}` executes its body unconditionally; the condition belongs in a `{guard_name}` block", "缺少 `{guard_name}` 时，`{}` 会无条件执行。请将条件放入 `{guard_name}` 块", property.key),
                        ));
                    }
                    if empty {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::EmptyBlock,
                            IssueKind::EmptyBlock.severity(),
                            property.key_range,
                            text::localized!(
                                lang,
                                "`{}` block has an empty body",
                                "`{}` 块的内容为空",
                                property.key
                            ),
                        ));
                    }
                }
                if control.kind == ControlKind::BranchContinue {
                    let container = schemas
                        .containing(text::TextRange::empty(property.key_range.start()), None)
                        .map(|fact| fact.range);
                    let depth = property.path.len();
                    if continuations.len() <= depth {
                        continuations.resize(depth + 1, None);
                    }
                    let keys = previous_chain(ir, hir, position, container, continuations[depth]);
                    continuations[depth] = Some(Continuation {
                        position,
                        container,
                        keys: if control.chain.is_empty() {
                            keys
                        } else {
                            &control.chain
                        },
                    });
                    let accepts = |names: &[rules::ir::Symbol]| {
                        names.iter().any(|name| {
                            ir.strings()
                                .resolve(*name)
                                .eq_ignore_ascii_case(&property.key)
                        })
                    };
                    let attached = accepts(keys)
                        || parents[position].is_some_and(|parent| {
                            hir.field_fact_at(hir.properties()[parent].key_range)
                                .is_some_and(|fact| {
                                    fact.fields.iter().any(|id| {
                                        ir.field(*id).control.as_ref().is_some_and(|control| {
                                            control.kind == ControlKind::Branch
                                                && accepts(&control.chain)
                                        })
                                    })
                                })
                        });
                    if !attached {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::OrphanElse,
                            IssueKind::OrphanElse.severity(),
                            property.key_range,
                            text::localized!(lang, "orphan `{}`: it must directly follow an `if`/`else_if` block or be nested inside one", "孤立的 `{}` 必须紧跟 `if` 或 `else_if` 块，或嵌套在其中", property.key),
                        ));
                    }
                }
            }
            ControlKind::Switch => {
                let (Some(on), Some(selector_schema)) = (control.on, control.selector_schema)
                else {
                    continue;
                };
                let on_key = ir.strings().resolve(on);
                let children = || {
                    hir.properties_in_range(property.range)
                        .filter(|child| child.path.len() == property.path.len() + 1)
                };
                let mut selectors =
                    children().filter(|child| child.key.eq_ignore_ascii_case(on_key));
                if let Some(selector) = selectors.next().and_then(|child| child.scalar.as_ref())
                    && selectors.next().is_none()
                    && !binding_dependent(selector.range)
                    && !source.is_some_and(|s| s.has_uncertain_text(property.range))
                    && !children().any(|c| binding_dependent(c.key_range))
                    && !hir.has_parameter_conditional_in(property.range)
                {
                    let mut fields =
                        ir.lookup_exact(selector_schema, &selector.value, Shape::Scalar);
                    let Some(selected) = fields.next() else {
                        continue;
                    };
                    if fields.next().is_some() {
                        continue;
                    }
                    // Parsing a case consumes the selector available at that point.
                    // The sibling query still checks its domain and supplies completions.
                    let cases = || {
                        children()
                            .filter(|child| child.scalar.is_none() && child.value_range.is_some())
                    };
                    if let Some(early) =
                        cases().find(|c| c.key_range.start() < selector.range.start())
                    {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::Value,
                            rules::source::Severity::Warning,
                            early.key_range,
                            text::localized!(lang, "place `{on_key}` before the first switch case so its key can be read", "请将 `{on_key}` 放在第一个 switch 分支前，以便游戏读取其键"),
                        ));
                        continue;
                    }
                    let predicate = ir.field(selected);
                    let constant = predicate
                        .control
                        .as_ref()
                        .is_some_and(|c| c.kind == ControlKind::Constant);
                    let stable = ir
                        .strings()
                        .lookup_folded(rules::source::STABLE_SELECTOR)
                        .is_some_and(|tag| predicate.capabilities.contains(&tag));
                    if constant || stable {
                        // Keep every body and its bindings. Only identical, deterministic
                        // tests can prove that an arm is unreachable.
                        let mut seen = std::collections::BTreeSet::new();
                        for child in cases() {
                            let key = if !constant {
                                child.key.as_ref()
                            } else if child.key.eq_ignore_ascii_case("yes") {
                                "yes"
                            } else if child.key.eq_ignore_ascii_case("no") {
                                "no"
                            } else {
                                continue;
                            };
                            if !seen.insert(key) {
                                diagnostics.push(ConstraintEvidence::new(
                                    IssueKind::ConstantCondition,
                                    IssueKind::ConstantCondition.severity(),
                                    child.key_range,
                                    text::localized!(lang, "duplicate `{}` branch is unreachable because the switch runs only the first match", "switch 仅执行第一个匹配项，因此重复的 `{}` 分支永远不会执行", child.key),
                                ));
                            }
                        }
                    }
                }
                if ir
                    .child(fact.fields[0], fact.schema)
                    .is_some_and(|schema| schema_has_sibling_query(ir, schema, selector_schema, on))
                {
                    // Authored dependent matchers own validation and diagnostics. Control
                    // metadata continues to describe flow, without checking branches twice.
                    continue;
                }
                let unknown = hir
                    .properties_in_range(property.range)
                    .flat_map(|child| {
                        [
                            child.key_range,
                            child
                                .scalar
                                .as_ref()
                                .map_or(child.key_range, |scalar| scalar.range),
                        ]
                    })
                    .filter(|range| {
                        binding_dependent(*range)
                            || source.is_some_and(|source| {
                                source.has_hole(*range) || source.has_uncertain_text(*range)
                            })
                    })
                    .collect::<Vec<_>>();
                let context = crate::query::PropertyQueryContext::in_container(
                    hir.properties(),
                    property.value_range.unwrap_or(property.range),
                )
                .with_unknown_ranges(&unknown);
                let mut query =
                    rules::ir::FieldQuery::new(selector_schema, rules::ir::QueryProjection::Values);
                query.shape = Some(Shape::Scalar);
                query.call_args_none = true;
                query.selector = Some(rules::ir::QuerySelector::Sibling(on));
                let resolution = ir.query_fields(&query, &Facts(facts), &context);
                match resolution.state {
                    QueryState::Deferred => continue,
                    QueryState::Missing | QueryState::Duplicate | QueryState::Invalid => {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::Value,
                            IssueKind::Value.severity(),
                            context
                                .source_range(ir.strings().resolve(on))
                                .unwrap_or(property.key_range),
                            query_selector_explanation(lang, ir, on, resolution.state),
                        ));
                        continue;
                    }
                    QueryState::Resolved => {}
                }
                let matchers = resolution
                    .fields
                    .into_iter()
                    .filter_map(|field| ir.query_projected_matcher(&query, field))
                    .collect::<Vec<_>>();
                let selector = match context.sibling(ir.strings().resolve(on)) {
                    rules::query::SiblingValue::Scalar(value) => value,
                    _ => continue,
                };
                for child in direct_children().filter(|child| child.scalar.is_none()) {
                    if binding_dependent(child.key_range) {
                        continue;
                    }
                    let outcomes = matchers
                        .iter()
                        .map(|matcher| {
                            scalar_outcome_with_context(ir, *matcher, &child.key, facts, &context).0
                        })
                        .collect::<Vec<_>>();
                    if outcomes.iter().all(|outcome| *outcome == Some(false)) {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::Value,
                            IssueKind::Value.severity(),
                            child.key_range,
                            text::localized!(
                                lang,
                                "expected {} for `{}` branch",
                                "`{1}` 分支需要 {0}",
                                matchers
                                    .iter()
                                    .map(|matcher| matcher_label(lang, ir, *matcher))
                                    .collect::<Vec<_>>()
                                    .join(lang.pick(" or ", " 或 ")),
                                selector
                            ),
                        ));
                    }
                }
            }
            ControlKind::Guard | ControlKind::DisplayOnly
                if property.scalar.is_none() && direct_children().next().is_none() =>
            {
                diagnostics.push(ConstraintEvidence::new(
                    IssueKind::EmptyBlock,
                    IssueKind::EmptyBlock.severity(),
                    property.range,
                    text::localized!(lang, "{} has an empty body", "{} 的内容为空", property.key),
                ));
            }
            _ => {}
        }
    }
    Ok(diagnostics)
}

#[test]
fn continuation_chains_respect_intervening_fields_and_physical_containers() {
    let ir = game::eu4::first_party_ir().unwrap();
    let source = r#"sample = {
        if = { limit = { tag = FRA } }
        else_if = { limit = { tag = ENG } }
        else_if = { limit = { tag = GER } }
        else = { }
        add_prestige = 1
        else = { }
        if = { limit = { tag = FRA } add_prestige = 1 else = { } }
        every_country = { if = { limit = { tag = FRA } } }
        every_country = { else = { } }
        if = { limit = { tag = FRA } }
    }
    sample = { else = { } }"#;
    let file = crate::lower_shared_with_ir(
        std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
        &text::LogicalPath::parse("common/scripted_effects/control.txt").unwrap(),
        &rules::RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let issues = control_lints(&ir, &file, &rules::ir::NoSymbolFacts, None, &mut || {
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    let orphan_offsets = issues
        .iter()
        .filter(|issue| issue.kind == IssueKind::OrphanElse)
        .map(|issue| issue.range.start() as usize)
        .collect::<Vec<_>>();
    let offsets = source
        .match_indices("else =")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    assert_eq!(orphan_offsets, [offsets[1], offsets[3], offsets[4]]);
}
