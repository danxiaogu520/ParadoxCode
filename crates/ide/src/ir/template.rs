//! Binding-aware Template queries over the shared compiled program.
//! Each usage is an intersection; overloads at one usage are alternatives.

mod candidates;
mod consumption;
mod memo;
mod parameters;
mod render;

pub(crate) use parameters::{ParameterSite, relational_candidates};

use candidates::{
    affixes, body_interpretations, candidate_matches, field_allowed, literal_root_command,
    render_candidate, rendered_value_matches,
};
pub(crate) use candidates::{
    candidate_interpretations, candidate_query_fields, validate_candidate,
};
pub(crate) use consumption::{
    ConsumedPosition, ConsumptionEditValidator, ConsumptionProjection, consumption_at,
    for_each_consumption,
};

use std::collections::{BTreeMap, BTreeSet};

use engine::AnalysisSnapshot;
use hir::analysis::Analysis;
use hir::{ScopeState, TemplateFragment, TemplateToken};
use rules::ir::{FieldId, Matcher, MatcherId};

use crate::ir::semantic::{self as ir_semantic, WorkspaceFacts};
use crate::types::{CancellationToken, Cancelled};

pub(crate) use hir::template::Domain;

pub(crate) type BodyAnalysis = hir::template_instance::TemplateInstance;
pub(crate) use render::boundary::prewarm as prewarm_template_boundary;

#[cfg(test)]
thread_local! {
    static REUSE_RENDERING: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[cfg(test)]
pub(crate) fn with_full_template_rendering<T>(run: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            REUSE_RENDERING.set(self.0);
        }
    }
    let _reset = Reset(REUSE_RENDERING.replace(false));
    run()
}

pub(crate) fn has_structural_reads(template: &hir::Template, snapshot: &AnalysisSnapshot) -> bool {
    use rules::template::{TemplateFragment, TemplateInstruction, TemplateOperand};
    let ir = snapshot.ir();
    let schema = ir
        .type_by_name(&template.kind)
        .and_then(|kind| hir::template::template_body(ir, kind));
    let facts = WorkspaceFacts { snapshot };
    template.source.contains("[[")
        || template
            .program
            .blocks
            .iter()
            .flat_map(|block| block.iter())
            .any(|node| {
                let TemplateInstruction::Dispatch(property) = node else {
                    return true;
                };
                let TemplateOperand::Scalar(value) = &property.value else {
                    return true;
                };
                let bound = value
                    .fragments
                    .iter()
                    .any(|part| matches!(part, TemplateFragment::Parameter { .. }));
                if bound && (value.quoted || value.fragments.len() > 1) {
                    return true;
                }
                let Some(key) = property
                    .key
                    .fragments
                    .iter()
                    .map(|part| match part {
                        TemplateFragment::Literal(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Option<String>>()
                else {
                    return true;
                };
                let Some(schema) = schema else { return false };
                let fields = hir::checking::field_candidates(
                    ir,
                    schema,
                    &key,
                    rules::ir::Shape::Scalar,
                    &facts,
                );
                if fields.is_empty() {
                    return !hir::checking::field_candidates(
                        ir,
                        schema,
                        &key,
                        rules::ir::Shape::Block,
                        &facts,
                    )
                    .is_empty();
                }
                fields.iter().any(|id| {
                    let field = ir.field(*id);
                    // A fixed operand such as ROOT is still supplied by the
                    // caller. Even a one-line script must check that register.
                    let scope_operand = matches!(field.value, rules::ir::FieldValue::Scalar(matcher)
                        if hir::checking::matcher_has_scope(ir, matcher)
                            && (bound || matches!(value.fragments.as_slice(),
                                [TemplateFragment::Literal(text)] if hir::is_ir_scope_link(ir, text))));
                    // A matcher alone cannot tell whether the consuming field
                    // truncates a number, changes its radix or ignores an ID.
                    scope_operand || (bound
                        && (field.decimal_places.is_some()
                            || field.auto_radix
                            || field.min_literal_id.is_some()
                            || field.at_suffix.is_some()))
                        || hir::template::template_kind(ir, field.key).is_some()
                        || ir_semantic::has_field_query(ir, field.key)
                        || matches!(field.value, rules::ir::FieldValue::Scalar(matcher)
                        if ir_semantic::has_field_query(ir, matcher))
                })
            })
}

pub(crate) fn needs_body_analysis(
    snapshot: &AnalysisSnapshot,
    summary: &engine::DynamicDefinitionSummary,
) -> bool {
    let Some(template) = summary.template.as_ref() else {
        return false;
    };
    let facts = WorkspaceFacts { snapshot };
    let memo = rules::ir::SymbolFacts::template_memo(&facts);
    let key = format!("body-policy:{:?}:{:?}", template.kind, template.name);
    if let Some(memo) = &memo
        && let Some(value) = memo.get::<bool>(&key)
    {
        return *value;
    }
    let value = has_structural_reads(template, snapshot);
    if let Some(memo) = memo {
        memo.insert(key, std::sync::Arc::new(value), 1);
    }
    value
}

/// Shared structural specialization for candidate filtering, diagnostics and explanations.
pub(crate) fn analyse_body(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    override_value: Option<(&str, &str)>,
    cancellation: &CancellationToken,
) -> Result<Option<std::sync::Arc<BodyAnalysis>>, Cancelled> {
    cancellation.checkpoint()?;
    let overrides = override_value
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    analyse_body_with_bindings(snapshot, source, invocation, &overrides, &[], cancellation)
}

fn analyse_body_with_bindings(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    overrides: &BTreeMap<String, String>,
    markers: &[String],
    cancellation: &CancellationToken,
) -> Result<Option<std::sync::Arc<BodyAnalysis>>, Cancelled> {
    analyse_body_with_argument_edit(
        snapshot,
        source,
        invocation,
        overrides,
        markers,
        None,
        cancellation,
        None,
    )
    .map(|body| {
        body.map(|body| match body {
            render::RenderValidation::Body(body) => body,
            render::RenderValidation::Rejected(_) => {
                unreachable!("ordinary validation retains its body")
            }
        })
    })
}

struct ArgumentEdit {
    key_range: text::TextRange,
    value: String,
    raw: String,
}

#[allow(clippy::too_many_arguments)]
fn analyse_body_with_argument_edit(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    overrides: &BTreeMap<String, String>,
    markers: &[String],
    edit: Option<&ArgumentEdit>,
    cancellation: &CancellationToken,
    reject_parameter: Option<&str>,
) -> Result<Option<render::RenderValidation>, Cancelled> {
    let ir = snapshot.ir();
    let Some(field) = source.field_fact_at(invocation.key_range) else {
        return Ok(None);
    };
    let Some(kind) = field
        .fields
        .iter()
        .find_map(|id| template_kind(ir, ir.field(*id).key))
    else {
        return Ok(None);
    };
    let facts = WorkspaceFacts { snapshot };
    let Some(type_id) = ir.type_by_name(&kind) else {
        return Ok(None);
    };
    let Some(template) = rules::ir::SymbolFacts::template(&facts, type_id, &invocation.key) else {
        return Ok(None);
    };
    let Some(schema) = hir::template::template_body(ir, type_id) else {
        return Ok(None);
    };
    let mut bindings = BTreeMap::new();
    let mut raw = BTreeMap::new();
    let mut present = BTreeSet::new();
    for argument in call_arguments(source, invocation) {
        let name = argument.key.to_string();
        if !present.insert(name.clone()) {
            continue;
        }
        if let Some(edit) = edit.filter(|edit| edit.key_range == argument.key_range) {
            bindings.insert(name.clone(), edit.value.clone());
            raw.insert(name, edit.raw.clone());
        } else if let Some(scalar) = &argument.scalar {
            bindings.insert(
                name.clone(),
                hir::template::binding_value(source.syntax(), scalar),
            );
            if let Some(value) = source.syntax().text(scalar.range) {
                raw.insert(name, value.to_owned());
            }
        }
    }
    if present
        .iter()
        .any(|name| !template.program.parameters.contains(name.as_str()))
    {
        return Ok(None);
    }
    for (parameter, value) in overrides {
        let name = parameter.clone();
        // An empty scalar requires quotes when it is a standalone argument.
        // Pasted uses still see its decoded value.
        let quoted = value.is_empty() || raw.get(&name).is_some_and(|raw| raw.starts_with('"'));
        raw.insert(
            name.clone(),
            if quoted {
                format!("\"{}\"", parser::encode_quoted_script_text(value))
            } else {
                value.to_owned()
            },
        );
        bindings.insert(name.clone(), value.to_owned());
        present.insert(name);
    }
    let state = invocation_state(source, invocation);
    // Instances keep root-relative byte maps. Caller locations are supplied at
    // projection time, so identical bindings/scope may share an instance.
    let memo = markers
        .is_empty()
        .then(|| rules::ir::SymbolFacts::template_memo(&facts))
        .flatten();
    let key = memo.as_ref().map(|_| {
        format!(
            "instance:{:?}:{kind}:{}:{schema:?}:{state:?}:{bindings:?}:{raw:?}:{present:?}",
            snapshot.ui_language(),
            invocation.key
        )
    });
    if let (Some(memo), Some(key)) = (&memo, &key)
        && let Some(body) = memo.get::<BodyAnalysis>(key)
    {
        return Ok(Some(render::RenderValidation::Body(body)));
    }
    let shared_work = if let (Some(memo), Some(key)) = (&memo, &key) {
        match memo::acquire(memo, key, cancellation)? {
            memo::Claim::Ready(body) => {
                return Ok(Some(render::RenderValidation::Body(body)));
            }
            memo::Claim::Build(builder) => Some(builder),
        }
    } else {
        None
    };
    let mut checkpoint = || cancellation.checkpoint();
    let body = if let Some(parameter) = reject_parameter {
        let Some(body) = hir::template_instance::instantiate_until_syntax_rejection(
            ir,
            &facts,
            template,
            &bindings,
            &raw,
            &present,
            schema,
            state,
            markers,
            parameter,
            &mut checkpoint,
        )?
        else {
            return Ok(Some(render::RenderValidation::Rejected(Default::default())));
        };
        std::sync::Arc::new(body)
    } else {
        std::sync::Arc::new(hir::template_instance::instantiate(
            ir,
            &facts,
            template,
            &bindings,
            &raw,
            &present,
            schema,
            state,
            markers,
            hir::template_instance::InstanceGoal::Validation,
            &mut || cancellation.checkpoint(),
        )?)
    };
    cancellation.checkpoint()?;
    if let (Some(memo), Some(key)) = (memo, key)
        && body.coverage.is_complete()
    {
        let bytes = body
            .rendered
            .text
            .len()
            .saturating_mul(4)
            .saturating_add(body.rendered.pieces.len().saturating_mul(128))
            .saturating_add(
                body.rendered
                    .pieces
                    .iter()
                    .filter_map(|p| p.binding_source.as_ref())
                    .map(|map| map.offsets.len().saturating_mul(4))
                    .sum::<usize>(),
            )
            .saturating_add(body.hir.syntax().tree().node_count().saturating_mul(256))
            .saturating_add(
                body.rendered
                    .calls
                    .iter()
                    .map(|call| call.kind.len() + call.name.len() + 128)
                    .sum::<usize>(),
            );
        let mut views = BTreeSet::new();
        let trace_bytes = body
            .rendered
            .calls
            .iter()
            .filter(|call| views.insert(std::sync::Arc::as_ptr(&call.site.view) as usize))
            .map(|call| {
                call.site
                    .view
                    .text
                    .len()
                    .saturating_mul(4)
                    .saturating_add(call.site.view.pieces.len().saturating_mul(128))
            })
            .sum::<usize>();
        memo.insert(key, body.clone(), bytes.saturating_add(trace_bytes));
    }
    if let Some(builder) = shared_work {
        builder.publish(body.clone());
    }
    Ok(Some(render::RenderValidation::Body(body)))
}

pub(crate) fn evidence_dependencies(
    body: &BodyAnalysis,
    evidence: &hir::checking::ConstraintEvidence,
) -> BTreeSet<String> {
    let mut dependencies = body.rendered.dependencies(evidence.range);
    for parent in body.hir.properties().iter().filter(|parent| {
        parent.range.start() <= evidence.range.start() && evidence.range.end() <= parent.range.end()
    }) {
        dependencies.extend(body.rendered.dependencies(parent.key_range));
    }
    if evidence.kind == hir::checking::IssueKind::Cardinality {
        for sibling in body.hir.properties().iter().filter(|property| {
            evidence.container.start() <= property.key_range.start()
                && property.key_range.end() <= evidence.container.end()
        }) {
            dependencies.extend(body.rendered.dependencies(sibling.key_range));
        }
    }
    dependencies
}

/// A usage that can be compared with a failure at the supplied argument.
pub(crate) enum RejectionSite {
    Field(FieldId),
    Key(rules::ir::SchemaId, rules::ir::Shape),
}

impl RejectionSite {
    pub(crate) fn matches(&self, site: &ParameterSite) -> bool {
        match self {
            Self::Field(id) => site.scalar_field == Some(*id),
            Self::Key(parent, expected) => matches!(site.domain, Domain::Key { schema, shape }
                if schema == *parent && shape == *expected),
        }
    }
}

/// A literal already checked in a definition needs no warning at every caller.
/// Leave overloads, selectors, dynamic suffixes and scope checks to the full
/// instance, where a different binding can change their meaning.
pub(crate) enum ArgumentProjection<'a> {
    CheckedAtDefinition,
    Rejection { site: RejectionSite, value: &'a str },
}

pub(crate) fn argument_projection<'a>(
    ir: &rules::ir::RulesIr,
    body: &'a BodyAnalysis,
    evidence: &hir::checking::ConstraintEvidence,
) -> Option<ArgumentProjection<'a>> {
    if matches!(
        evidence.kind,
        hir::checking::IssueKind::Key | hir::checking::IssueKind::Scope
    ) && let Some(property) = body.hir.property_at_key_range(evidence.range)
    {
        let fact = body.hir.field_fact_at(property.key_range)?;
        let shape = if property.scalar.is_some() {
            rules::ir::Shape::Scalar
        } else {
            rules::ir::Shape::Block
        };
        return Some(ArgumentProjection::Rejection {
            site: RejectionSite::Key(fact.schema, shape),
            value: &property.key,
        });
    }
    if !matches!(
        evidence.kind,
        hir::checking::IssueKind::Value | hir::checking::IssueKind::Scope
    ) {
        return None;
    }
    let properties = body.hir.properties();
    let end = properties.partition_point(|p| p.key_range.start() < evidence.range.start());
    let property = properties[..end].last()?;
    let scalar = property
        .scalar
        .as_ref()
        .filter(|v| v.range == evidence.range)?;
    let fact = body.hir.field_fact_at(property.key_range)?;
    // Scope selection can resolve a declared overload. Match that exact
    // field against the parameter consumer, including the rendered value.
    let selected = match &evidence.explanation {
        hir::checking::Explanation::Value { field, .. } => field.as_ref(),
        _ => None,
    };
    let id = if let Some(id) = selected {
        id
    } else if let [id] = fact.fields.as_slice() {
        id
    } else {
        return None;
    };
    let field = ir.field(*id);
    let rules::ir::FieldValue::Scalar(matcher) = field.value else {
        return None;
    };
    let reference = matches!(ir.matcher(matcher), Matcher::Ref(_));
    if field.at_suffix.is_some()
        || ir_semantic::has_field_query(ir, matcher)
        || (selected.is_none()
            && !ir
                .lookup_exact(fact.schema, &property.key, rules::ir::Shape::Scalar)
                .eq([*id]))
    {
        return None;
    }
    if evidence.severity == rules::source::Severity::Error {
        return Some(ArgumentProjection::Rejection {
            site: RejectionSite::Field(*id),
            value: &scalar.value,
        });
    }
    if evidence.severity != rules::source::Severity::Warning
        || (!reference
            && field.decimal_places.is_none()
            && !field.auto_radix
            && field.min_literal_id.is_none())
    {
        return None;
    }
    let pieces = &body.rendered.pieces;
    let start = pieces.partition_point(|p| p.range.end() <= property.range.start());
    let end = pieces.partition_point(|p| p.range.start() < property.range.end());
    let literal_call = start < end && pieces[start..end].iter().all(|p| p.from_literal_call);
    if (literal_call || body.rendered.is_literal(property.range))
        && evidence_dependencies(body, evidence).is_empty()
    {
        return Some(ArgumentProjection::CheckedAtDefinition);
    }
    reference.then_some(ArgumentProjection::Rejection {
        site: RejectionSite::Field(*id),
        value: &scalar.value,
    })
}

/// Exact inverse projection for semantic facts and edits. Display fallbacks are
/// deliberately excluded: a generated identifier may span several bindings.
/// Sibling calls share a property path. Keep substitutions and diagnostics
/// within the physical occurrence that produced them, in source order.
pub(crate) fn call_arguments<'a>(
    source: &'a hir::HirFile,
    invocation: &'a hir::HirProperty,
) -> impl DoubleEndedIterator<Item = &'a hir::HirProperty> + Clone {
    source
        .properties_in_range(invocation.range)
        .filter(move |arg| {
            arg.path.len() == invocation.path.len() + 1 && arg.path.starts_with(&invocation.path)
        })
}

pub(crate) fn project_source_range(
    body: &BodyAnalysis,
    range: text::TextRange,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
) -> Option<text::TextRange> {
    hir::template_instance::project_source_range(
        &body.rendered,
        range,
        source.syntax(),
        call_arguments(source, invocation),
    )
}

pub(crate) fn project_evidence_range(
    ir: &rules::ir::RulesIr,
    body: &BodyAnalysis,
    evidence: &hir::checking::ConstraintEvidence,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
) -> text::TextRange {
    for piece in &body.rendered.pieces {
        if piece.range.start() > evidence.range.start() || evidence.range.end() > piece.range.end()
        {
            continue;
        }
        let Some(mapping) = &piece.binding_source else {
            continue;
        };
        let Some(argument) = call_arguments(source, invocation)
            .find(|argument| argument.key.as_ref() == mapping.parameter)
        else {
            continue;
        };
        let Some(scalar) = &argument.scalar else {
            continue;
        };
        let (Some(start), Some(end)) = (
            mapping
                .offsets
                .get((evidence.range.start() - piece.range.start()) as usize),
            mapping
                .offsets
                .get((evidence.range.end() - piece.range.start()) as usize),
        ) else {
            continue;
        };
        let Some(relative) = text::TextRange::new(*start, *end) else {
            continue;
        };
        let mapped = if scalar.quoted {
            source
                .syntax()
                .text(scalar.range)
                .and_then(parser::parse_quoted_script)
                .and_then(|script| script.source_map().decoded_range(relative))
        } else {
            Some(relative)
        };
        if let Some(mapped) = mapped {
            return text::TextRange::new(
                scalar.range.start() + mapped.start(),
                scalar.range.start() + mapped.end(),
            )
            .unwrap_or(scalar.range);
        }
    }
    // A supplied operand has priority above. Otherwise a spliced call can
    // disappear from the expansion entirely. Recover its own key before
    // falling back to the first argument influencing the surrounding block.
    if matches!(
        evidence.kind,
        hir::checking::IssueKind::Scope | hir::checking::IssueKind::ConditionalScope
    ) {
        if let Some((parameter, relative)) = body.rendered.enclosing_call_source(evidence.range)
            && let Some(range) = hir::template_instance::project_binding_range(
                &parameter,
                relative,
                source.syntax(),
                call_arguments(source, invocation),
            )
        {
            return range;
        }
        // A presence guard may enable a literal ROOT block. Its value does
        // not supply the register or the command and cannot fix the caller.
        if literal_root_command(ir, body, evidence.range) {
            return invocation.key_range;
        }
    }
    let dependencies = evidence_dependencies(body, evidence);
    let argument = call_arguments(source, invocation)
        .find(|argument| dependencies.contains(argument.key.as_ref()));
    let Some(argument) = argument else {
        return invocation.key_range;
    };
    if let Some(scalar) = &argument.scalar {
        let root = argument.key.to_string();
        if let Some(piece) = body.rendered.pieces.iter().find(|piece| {
            piece.parameters.len() == 1
                && piece.parameters.contains(&root)
                && piece.range.start() <= evidence.range.start()
                && evidence.range.end() <= piece.range.end()
        }) {
            let rendered = body
                .rendered
                .text
                .get(piece.range.start() as usize..piece.range.end() as usize);
            if rendered == Some(scalar.value.as_ref()) {
                let relative = text::TextRange::new(
                    evidence.range.start() - piece.range.start(),
                    evidence.range.end() - piece.range.start(),
                )
                .expect("piece-relative evidence");
                if scalar.quoted {
                    if let Some(raw) = source.syntax().text(scalar.range)
                        && let Some(decoded) = parser::parse_quoted_script(raw)
                        && let Some(mapped) = decoded.source_map().decoded_range(relative)
                    {
                        return text::TextRange::new(
                            scalar.range.start() + mapped.start(),
                            scalar.range.start() + mapped.end(),
                        )
                        .unwrap_or(scalar.range);
                    }
                } else {
                    return text::TextRange::new(
                        scalar.range.start() + relative.start(),
                        scalar.range.start() + relative.end(),
                    )
                    .unwrap_or(scalar.range);
                }
            }
        }
        scalar.range
    } else {
        argument.value_range.unwrap_or(argument.range)
    }
}

fn map_sites(sites: Analysis<Vec<hir::template::ParameterSite>>) -> Analysis<Vec<ParameterSite>> {
    let coverage = sites.coverage;
    let value = sites
        .value
        .into_iter()
        .map(|site| ParameterSite {
            origin: site.origin,
            via: site.via,
            scalar_field: site.scalar_field,
            domain: site.domain,
            severity: site.severity,
            token: site.token,
            state: site.state,
            query_context: site.query_context,
        })
        .collect();
    Analysis { value, coverage }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn parameter_sites(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    parameter: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    cancellation: &CancellationToken,
) -> Result<Analysis<Vec<ParameterSite>>, Cancelled> {
    hir::template::parameter_sites(
        snapshot.ir(),
        &WorkspaceFacts { snapshot },
        kind,
        name,
        parameter,
        bindings,
        state,
        &mut || cancellation.checkpoint(),
    )
    .map(map_sites)
}
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn parameter_sites_with_budget(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    parameter: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    nodes: usize,
    cancellation: &CancellationToken,
) -> Result<Analysis<Vec<ParameterSite>>, Cancelled> {
    hir::template::parameter_sites_with_budget(
        snapshot.ir(),
        &WorkspaceFacts { snapshot },
        kind,
        name,
        parameter,
        bindings,
        state,
        nodes,
        &mut || cancellation.checkpoint(),
    )
    .map(map_sites)
}
pub(crate) fn definition_parameter_sites(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    parameter: &str,
    cancellation: &CancellationToken,
) -> Result<Analysis<Vec<ParameterSite>>, Cancelled> {
    hir::template::definition_parameter_sites(
        snapshot.ir(),
        &WorkspaceFacts { snapshot },
        kind,
        name,
        parameter,
        &mut || cancellation.checkpoint(),
    )
    .map(map_sites)
}

pub(crate) fn missing_parameters(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    bindings: &BTreeMap<String, String>,
    state: ScopeState,
    cancellation: &CancellationToken,
) -> Result<Analysis<BTreeSet<String>>, Cancelled> {
    hir::template::missing_parameters(
        snapshot.ir(),
        &WorkspaceFacts { snapshot },
        kind,
        name,
        bindings,
        state,
        &mut || cancellation.checkpoint(),
    )
}
pub(crate) fn template_kind(ir: &rules::ir::RulesIr, matcher: MatcherId) -> Option<String> {
    hir::template::template_kind(ir, matcher)
}

pub(crate) fn invocation_inputs(
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
) -> hir::template::BindingInputs {
    let mut inputs = hir::template::BindingInputs::default();
    for argument in call_arguments(source, invocation) {
        let name = argument.key.to_string();
        if !inputs.present.insert(name.clone()) {
            continue;
        }
        if let Some(scalar) = &argument.scalar {
            inputs
                .values
                .insert(name, hir::template::binding_value(source.syntax(), scalar));
        }
    }
    inputs
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn parameter_sites_for_inputs(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    parameter: &str,
    inputs: &hir::template::BindingInputs,
    state: ScopeState,
    cancellation: &CancellationToken,
) -> Result<Analysis<Vec<ParameterSite>>, Cancelled> {
    hir::template::parameter_sites_with_inputs(
        snapshot.ir(),
        &WorkspaceFacts { snapshot },
        kind,
        name,
        parameter,
        inputs,
        state,
        false,
        &mut || cancellation.checkpoint(),
    )
    .map(map_sites)
}

pub(crate) fn parameter_sites_at(
    snapshot: &AnalysisSnapshot,
    source: &hir::HirFile,
    invocation: &hir::HirProperty,
    kind: &str,
    name: &str,
    parameter: &str,
    cancellation: &CancellationToken,
) -> Result<Analysis<Vec<ParameterSite>>, Cancelled> {
    hir::template::parameter_sites_with_inputs(
        snapshot.ir(),
        &WorkspaceFacts { snapshot },
        kind,
        name,
        parameter,
        &invocation_inputs(source, invocation),
        invocation_state(source, invocation),
        false,
        &mut || cancellation.checkpoint(),
    )
    .map(map_sites)
}

pub(crate) fn invocation_state(hir: &hir::HirFile, invocation: &hir::HirProperty) -> ScopeState {
    hir.scope_fact_at(invocation.key_range)
        .map(|fact| fact.state.clone())
        .unwrap_or_else(|| ScopeState::initial(hir::ScopeValue::Unknown))
}

#[cfg(test)]
mod argument_tests {
    use super::consumption::closed_argument_value;
    #[test]
    fn closed_carrier_matches_full_parser_including_unicode_and_escapes() {
        let alphabet = ['a', '"', '\\', '\n', '中', '😀', '$', '{', '=', '}'];
        let mut seed = 17u64;
        for n in 0..4096 {
            let mut raw = String::from("\"");
            for _ in 0..n % 24 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                raw.push(alphabet[(seed >> 32) as usize % alphabet.len()]);
            }
            raw.push('"');
            let Some(value) = closed_argument_value(&raw) else {
                continue;
            };
            let source = format!("value = {raw}");
            let parsed = parser::parse(parser::FileFormat::Script, &source);
            assert!(parsed.errors().is_empty(), "{raw:?}");
            let quoted = parsed
                .tokens()
                .iter()
                .find(|token| token.kind() == parser::TokenKind::Quoted)
                .unwrap();
            assert_eq!(parsed.text(quoted.range()), Some(raw.as_str()));
            assert_eq!(
                value,
                parser::decode_quoted_script(parsed.text(quoted.range()).unwrap())
                    .unwrap()
                    .0
            );
        }
        for raw in ["\"unterminated", "\"a\" extra", "not_quoted"] {
            assert!(closed_argument_value(raw).is_none());
        }
    }
}
