//! Map argument edits into each consuming position and validate the resulting body.

use super::{
    ArgumentEdit, BodyAnalysis, analyse_body, analyse_body_with_argument_edit,
    body_interpretations, evidence_dependencies, needs_body_analysis, render, template_kind,
};
use crate::ir::semantic::WorkspaceFacts;
use crate::types::{CancellationToken, Cancelled};
use engine::AnalysisSnapshot;
use hir::analysis::Analysis;
use std::collections::{BTreeMap, BTreeSet};

/// One exact position of a root argument in its complete instantiated parent.
pub(crate) struct ConsumedPosition {
    pub(crate) generated: u32,
    pub(crate) piece: usize,
}
pub(crate) struct ConsumptionProjection {
    pub(crate) body: std::sync::Arc<BodyAnalysis>,
    pub(crate) positions: Vec<ConsumedPosition>,
    pub(crate) parameter: String,
    pub(crate) invocation: text::TextRange,
    argument: text::TextRange,
    pub(super) scalar: Option<hir::HirScalar>,
    pub(super) quote_map: Option<parser::QuotedScriptSourceMap>,
    insertion: u32,
}
impl ConsumptionProjection {
    pub(crate) fn edit(
        &self,
        point: &ConsumedPosition,
        range: text::TextRange,
        text: &str,
        snippet: bool,
    ) -> Option<(text::TextRange, String)> {
        let piece = self.body.rendered.pieces.get(point.piece)?;
        if range.start() < piece.range.start() || range.end() > piece.range.end() {
            return None;
        }
        let map = piece.binding_source.as_ref()?;
        let (start, end) = (
            *map.offsets
                .get((range.start() - piece.range.start()) as usize)?,
            *map.offsets
                .get((range.end() - piece.range.start()) as usize)?,
        );
        let relative = text::TextRange::new(start, end)?;
        let range = if let Some(scalar) = &self.scalar {
            let relative = self
                .quote_map
                .as_ref()
                .map_or(Some(relative), |map| map.decoded_range(relative))?;
            text::TextRange::new(
                scalar.range.start() + relative.start(),
                scalar.range.start() + relative.end(),
            )?
        } else {
            text::TextRange::empty(self.insertion)
        };
        let root_quoted = self.quote_map.is_some();
        let wrap = !root_quoted
            && (self.scalar.is_none()
                || text.chars().any(char::is_whitespace)
                || text.contains('{'));
        let mut encoded = text.to_owned();
        for _ in 0..map.quote_layers + usize::from(root_quoted || wrap) {
            encoded = crate::insertion::quoted_insertion(&encoded, snippet);
        }
        if wrap {
            encoded = format!("\"{encoded}\"");
        }
        Some((range, encoded))
    }
}

/// Locates script consumption using the shared instance and byte map, never by quoted-string guessing.
pub(crate) fn consumption_at(
    snapshot: &AnalysisSnapshot,
    input: &crate::support::ParsedInput,
    position: u32,
    cancellation: &CancellationToken,
) -> Result<Option<ConsumptionProjection>, Cancelled> {
    let Some(source) = input.hir.as_deref() else {
        return Ok(None);
    };
    for argument in source.properties().iter().filter(|argument| {
        argument.operator.is_some()
            && position > argument.key_range.end()
            && (argument.scalar.as_ref().is_some_and(|scalar| {
                scalar.range.start() <= position && position <= scalar.range.end()
            }) || argument.value_range.is_none()
                && argument.range.end() <= position
                && input
                    .source
                    .get(argument.range.end() as usize..position as usize)
                    .is_some_and(|gap| gap.trim().is_empty()))
    }) {
        let Some(invocation) = source
            .properties()
            .iter()
            .filter(|invocation| {
                invocation.path.len() + 1 == argument.path.len()
                    && argument.path.starts_with(&invocation.path)
                    && invocation.range.start() <= argument.range.start()
                    && argument.range.end() <= invocation.range.end()
            })
            .min_by_key(|invocation| invocation.range.len())
        else {
            continue;
        };
        let Some(field) = source.field_fact_at(invocation.key_range) else {
            continue;
        };
        let Some(kind) = field
            .fields
            .iter()
            .find_map(|id| template_kind(snapshot.ir(), snapshot.ir().field(*id).key))
        else {
            continue;
        };
        let Some(summary) =
            crate::semantic::dynamic_definition_summary(snapshot, &kind, &invocation.key)
        else {
            continue;
        };
        if !needs_body_analysis(snapshot, &summary) {
            continue;
        }
        if source.properties_in_range(invocation.range).any(|earlier| {
            earlier.key_range.start() < argument.key_range.start()
                && earlier.path == argument.path
                && earlier.key == argument.key
        }) {
            continue;
        }
        let scalar = argument.scalar.clone();
        let quote_map = scalar
            .as_ref()
            .filter(|scalar| scalar.quoted)
            .and_then(|scalar| source.syntax().text(scalar.range))
            .and_then(parser::decode_quoted_script)
            .map(|(_, map)| map);
        let offset = scalar
            .as_ref()
            .map_or(0, |scalar| position.saturating_sub(scalar.range.start()));
        let offset = quote_map
            .as_ref()
            .map_or(Some(offset), |map| map.source_offset(offset));
        let Some(offset) = offset else {
            continue;
        };
        let override_value = scalar.is_none().then_some((argument.key.as_ref(), ""));
        let Some(body) = analyse_body(snapshot, source, invocation, override_value, cancellation)?
        else {
            continue;
        };
        let mut positions = Vec::new();
        for (index, piece) in body
            .rendered
            .pieces
            .iter()
            .enumerate()
            .filter(|(_, piece)| piece.script)
        {
            let Some(map) = piece
                .binding_source
                .as_ref()
                .filter(|map| map.parameter == argument.key.as_ref())
            else {
                continue;
            };
            let boundary = map
                .offsets
                .partition_point(|boundary| *boundary <= offset)
                .saturating_sub(1);
            if map.offsets.get(boundary) == Some(&offset) {
                positions.push(ConsumedPosition {
                    generated: piece.range.start() + boundary as u32,
                    piece: index,
                });
            }
        }
        if positions.is_empty() {
            for call in &body.rendered.calls {
                let Some((parameter, range)) = &call.source else {
                    continue;
                };
                if parameter != argument.key.as_ref()
                    || offset < range.start()
                    || range.end() < offset
                {
                    continue;
                }
                let view = &call.site.view;
                let Some((index, piece)) = view.pieces.iter().enumerate().find(|(_, piece)| {
                    piece.range.start() <= call.site.key_range.start()
                        && call.site.key_range.end() <= piece.range.end()
                        && piece.script
                }) else {
                    continue;
                };
                let Some(map) = &piece.binding_source else {
                    continue;
                };
                let boundary = map
                    .offsets
                    .partition_point(|boundary| *boundary <= offset)
                    .saturating_sub(1);
                if map.offsets.get(boundary) != Some(&offset) {
                    continue;
                }
                let parsed =
                    match parser::parse_script_bounded(&view.text, Default::default(), &mut || {
                        cancellation.checkpoint()
                    })? {
                        Ok(parsed) => std::sync::Arc::new(parsed),
                        Err(_) => continue,
                    };
                let hir = hir::lower_ir_schema_with_holes(
                    parsed,
                    snapshot.ir(),
                    call.site.schema,
                    Default::default(),
                    call.site.state.clone(),
                    &WorkspaceFacts { snapshot },
                    &view.trial_holes,
                );
                let shadow = std::sync::Arc::new(BodyAnalysis {
                    rendered: view.as_ref().clone(),
                    hir,
                    evidence: Vec::new(),
                    coverage: body.coverage.clone(),
                });
                return Ok(Some(ConsumptionProjection {
                    body: shadow,
                    positions: vec![ConsumedPosition {
                        generated: piece.range.start() + boundary as u32,
                        piece: index,
                    }],
                    parameter: argument.key.to_string(),
                    invocation: invocation.key_range,
                    argument: argument.key_range,
                    scalar,
                    quote_map,
                    insertion: position,
                }));
            }
        }
        if !positions.is_empty() {
            return Ok(Some(ConsumptionProjection {
                body,
                positions,
                parameter: argument.key.to_string(),
                invocation: invocation.key_range,
                argument: argument.key_range,
                scalar,
                quote_map,
                insertion: position,
            }));
        }
    }
    Ok(None)
}

/// Candidate trials reuse collision-checked marker prefixes. Their validation
/// still rebinds the exact argument and checks every original consumption site.
#[derive(Clone)]
pub(crate) struct ConsumptionEditValidator<'a> {
    snapshot: &'a AnalysisSnapshot,
    input: &'a crate::support::ParsedInput,
    projection: &'a ConsumptionProjection,
    trial_prefixes: BTreeMap<u32, String>,
    render_plan: Option<render::RenderEdit<'a>>,
}

impl<'a> ConsumptionEditValidator<'a> {
    #[cfg(test)]
    pub(crate) fn has_render_plan(&self) -> bool {
        self.render_plan.is_some()
    }
    pub(crate) fn new(
        snapshot: &'a AnalysisSnapshot,
        input: &'a crate::support::ParsedInput,
        projection: &'a ConsumptionProjection,
    ) -> Self {
        Self {
            snapshot,
            input,
            projection,
            trial_prefixes: BTreeMap::new(),
            render_plan: render::RenderEdit::new(snapshot, input, projection),
        }
    }

    pub(crate) fn validate(
        &mut self,
        item: &crate::CompletionItem,
        interpretations: &mut Vec<crate::types::TemplateInterpretation>,
        cancellation: &CancellationToken,
    ) -> Result<Analysis<hir::analysis::Validation>, Cancelled> {
        validate_consumption_edit(
            self.snapshot,
            self.input,
            self.projection,
            item,
            interpretations,
            &mut self.trial_prefixes,
            self.render_plan.as_mut(),
            cancellation,
            false,
        )
    }
    pub(crate) fn validate_with_known_frontier(
        &mut self,
        item: &crate::CompletionItem,
        interpretations: &mut Vec<crate::types::TemplateInterpretation>,
        cancellation: &CancellationToken,
    ) -> Result<Analysis<hir::analysis::Validation>, Cancelled> {
        if self.render_plan.as_mut().is_some_and(|plan| {
            plan.reject_encoded(
                self.snapshot,
                self.input,
                self.projection,
                item,
                self.trial_prefixes
                    .get(&item.replacement_range.start())
                    .map(String::as_str),
            )
        }) {
            return Ok(Analysis {
                value: hir::analysis::Validation::Invalid,
                coverage: Default::default(),
            });
        }
        let epoch = self
            .render_plan
            .as_ref()
            .map_or(0, |plan| plan.syntax_epoch());
        let checked = validate_consumption_edit(
            self.snapshot,
            self.input,
            self.projection,
            item,
            interpretations,
            &mut self.trial_prefixes,
            self.render_plan.as_mut(),
            cancellation,
            true,
        )?;
        if let Some(plan) = &mut self.render_plan
            && plan.syntax_epoch() != epoch
        {
            plan.remember_encoded(item);
        }
        Ok(checked)
    }
}

// A single closed quoted token cannot create a parse frontier or another
// property. Avoid building a throwaway CST before decoding this common carrier;
// malformed, unquoted and long edits retain the ordinary bounded parse.
pub(super) fn closed_argument_value(raw: &str) -> Option<String> {
    if raw.len() > 64 * 1024 {
        return None;
    }
    let mut chars = raw.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\' {
            chars.next()?;
        } else if ch == '"' {
            return (offset + 1 == raw.len())
                .then(|| parser::decode_quoted_script_text(raw))
                .flatten();
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn validate_consumption_edit(
    snapshot: &AnalysisSnapshot,
    input: &crate::support::ParsedInput,
    projection: &ConsumptionProjection,
    item: &crate::CompletionItem,
    interpretations: &mut Vec<crate::types::TemplateInterpretation>,
    trial_prefixes: &mut BTreeMap<u32, String>,
    render_plan: Option<&mut render::RenderEdit<'_>>,
    cancellation: &CancellationToken,
    known_incomplete: bool,
) -> Result<Analysis<hir::analysis::Validation>, Cancelled> {
    use hir::analysis::Validation;
    cancellation.checkpoint()?;
    let Some(original) = input.hir.as_deref() else {
        return Ok(Analysis {
            value: Validation::Unknown,
            coverage: Default::default(),
        });
    };
    let Some(invocation) = original.property_at_key_range(projection.invocation) else {
        return Ok(Analysis {
            value: Validation::Invalid,
            coverage: Default::default(),
        });
    };
    // Only the argument's token changes. Keep the caller's schema, scope,
    // siblings and other bindings rather than lowering the whole file for
    // every candidate. Nested carriers still pass through the same decoder
    // and Template instance validation below.
    let range = projection
        .scalar
        .as_ref()
        .map_or(text::TextRange::empty(projection.insertion), |scalar| {
            scalar.range
        });
    if item.replacement_range.start() < range.start() || item.replacement_range.end() > range.end()
    {
        return Ok(Analysis {
            value: Validation::Invalid,
            coverage: Default::default(),
        });
    }
    let mut raw = input.source_text(range).unwrap_or_default().to_owned();
    let prefix = trial_prefixes
        .entry(item.replacement_range.start())
        .or_insert_with(|| {
            let mut salt = 0;
            loop {
                let prefix = format!("__pdc_trial_{}_{}", item.replacement_range.start(), salt);
                if !input.source.contains(&prefix) {
                    break prefix;
                }
                salt += 1;
            }
        });
    let (text, markers) = if item.is_snippet {
        crate::insertion::snippet_trial(&item.insert_text, prefix)
    } else {
        (item.insert_text.clone(), Vec::new())
    };
    if input.source.len().saturating_add(text.len()) > parser::ScriptParseBudget::default().bytes {
        return Ok(Analysis {
            value: Validation::Unknown,
            coverage: hir::analysis::AnalysisCoverage {
                limits: BTreeSet::from([hir::analysis::AnalysisLimit::TextBytes]),
                residuals: Default::default(),
            },
        });
    }
    raw.replace_range(
        (item.replacement_range.start() - range.start()) as usize
            ..(item.replacement_range.end() - range.start()) as usize,
        &text,
    );
    let (raw, value) = if let Some(value) = closed_argument_value(&raw) {
        (raw, value)
    } else {
        let source = format!("value = {raw}");
        let parsed = match parser::parse_script_bounded(&source, Default::default(), &mut || {
            cancellation.checkpoint()
        })? {
            Ok(parsed) => parsed,
            Err(limit) => {
                return Ok(Analysis {
                    value: Validation::Unknown,
                    coverage: hir::analysis::AnalysisCoverage {
                        limits: BTreeSet::from([hir::template_text::parse_limit(limit)]),
                        residuals: Default::default(),
                    },
                });
            }
        };
        let scalar = parsed
            .root()
            .children()
            .find(|node| node.kind() == parser::CstKind::Property)
            .and_then(|node| {
                node.children()
                    .find(|node| node.kind() == parser::CstKind::Value)
            })
            .and_then(|node| {
                node.children().find(|node| {
                    matches!(
                        node.kind(),
                        parser::CstKind::BareValue | parser::CstKind::QuotedString
                    )
                })
            });
        let Some(scalar) = scalar else {
            return Ok(Analysis {
                value: Validation::Unknown,
                coverage: Default::default(),
            });
        };
        let raw = parsed.text(scalar.range()).unwrap_or_default().to_owned();
        let value = parser::decode_quoted_script_text(&raw).unwrap_or_else(|| raw.clone());
        (raw, value)
    };
    let edit = ArgumentEdit {
        key_range: projection.argument,
        value,
        raw,
    };
    let reused = if let Some(plan) = render_plan {
        plan.validate(
            snapshot,
            &edit,
            &item.label,
            &markers,
            cancellation,
            known_incomplete,
        )?
    } else {
        None
    };
    let result = if reused.is_some() {
        reused
    } else {
        analyse_body_with_argument_edit(
            snapshot,
            original,
            invocation,
            &BTreeMap::new(),
            &markers,
            Some(&edit),
            cancellation,
            known_incomplete.then_some(projection.parameter.as_str()),
        )?
    };
    let body = match result {
        Some(render::RenderValidation::Rejected(coverage)) => {
            return Ok(Analysis {
                value: Validation::Invalid,
                coverage,
            });
        }
        Some(render::RenderValidation::Body(body)) => body,
        None => {
            return Ok(Analysis {
                value: Validation::Unknown,
                coverage: Default::default(),
            });
        }
    };
    *interpretations = body_interpretations(&body, &projection.parameter);
    let rejected = body
        .evidence
        .iter()
        .filter(|evidence| {
            !matches!(
                evidence.kind,
                hir::checking::IssueKind::LogicalContainer
                    | hir::checking::IssueKind::ConditionalScope
                    | hir::checking::IssueKind::ConstantCondition
                    | hir::checking::IssueKind::MissingLimit
                    | hir::checking::IssueKind::EmptyBlock
            )
        })
        .any(|evidence| evidence_dependencies(&body, evidence).contains(&projection.parameter));
    Ok(Analysis {
        value: if rejected {
            Validation::Invalid
        } else if markers.is_empty() && body.coverage.is_known() {
            Validation::Valid
        } else {
            Validation::Unknown
        },
        coverage: body.coverage.clone(),
    })
}

/// Visits actual script-consuming instances for navigation, coloring and hints.
pub(crate) fn for_each_consumption(
    snapshot: &AnalysisSnapshot,
    input: &crate::support::ParsedInput,
    viewport: Option<text::TextRange>,
    cancellation: &CancellationToken,
    visit: &mut impl FnMut(&hir::HirFile, &hir::HirProperty, &BodyAnalysis) -> Result<(), Cancelled>,
) -> Result<(), Cancelled> {
    let Some(source) = input.hir.as_deref() else {
        return Ok(());
    };
    for (invocation, field) in source.properties_with_fields() {
        cancellation.checkpoint()?;
        // Projections use only arguments contained in this invocation. An
        // enclosing invocation can start before the requested viewport.
        if let Some(range) = viewport {
            if invocation.range.start() >= range.end() {
                break;
            }
            if invocation.range.end() <= range.start() {
                continue;
            }
        }
        let Some(fact) = field else {
            continue;
        };
        let Some(kind) = fact
            .fields
            .iter()
            .find_map(|id| template_kind(snapshot.ir(), snapshot.ir().field(*id).key))
        else {
            continue;
        };
        if source
            .parameter_references_in_range(invocation.range)
            .next()
            .is_some()
            || source
                .definitions_at_selection(invocation.key_range)
                .any(|d| d.kind.eq_ignore_ascii_case(&kind))
        {
            continue;
        }
        let Some(summary) =
            crate::semantic::dynamic_definition_summary(snapshot, &kind, &invocation.key)
        else {
            continue;
        };
        if !needs_body_analysis(snapshot, &summary) {
            continue;
        }
        if let Some(body) = analyse_body(snapshot, source, invocation, None, cancellation)? {
            visit(source, invocation, &body)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
