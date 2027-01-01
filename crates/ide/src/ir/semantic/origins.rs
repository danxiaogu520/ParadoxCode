//! Resolve proof locations against the same winning definitions as the analysis.
//! All template ranges here are definition-side, never generated text offsets.
use crate::{
    Location, RelatedLocation,
    diagnostics::{Finding, Reason},
    ir::template::{BodyAnalysis, ParameterSite},
};
use engine::AnalysisSnapshot;
use text::TextRange;

fn add(finding: &mut Finding, location: Location, message: Reason) {
    if finding.related.len() < 24 && !finding.related.iter().any(|site| site.location == location) {
        finding.related.push(RelatedLocation { location, message });
    }
}

pub(super) fn definition(findings: &mut [Finding], name: &str, location: &Location) {
    for finding in findings {
        if finding.related.is_empty() {
            add(
                finding,
                location.clone(),
                Reason::TemplateOrigin {
                    name: name.into(),
                    parameter: None,
                },
            );
        }
    }
}

fn at(
    snapshot: &AnalysisSnapshot,
    origin: &(String, String),
    range: TextRange,
) -> Option<Location> {
    let resolved = crate::semantic::resolve_dynamic_definition(snapshot, &origin.0, &origin.1)?;
    let span = resolved.summary.definition_range;
    if range.start() < span.start() || range.end() > span.end() {
        return None;
    }
    Some(Location {
        range,
        ..resolved.location
    })
}

pub(super) fn parameter(
    snapshot: &AnalysisSnapshot,
    finding: &mut Finding,
    site: &ParameterSite,
    parameter: &str,
) {
    for (index, call) in site.via.iter().enumerate().rev() {
        if let Some(location) = at(snapshot, &call.origin, call.range) {
            let callee = if index == 0 {
                &site.origin.1
            } else {
                &site.via[index - 1].origin.1
            };
            add(
                finding,
                location,
                Reason::Forwarded {
                    caller: call.origin.1.clone(),
                    callee: callee.clone(),
                },
            );
        }
    }
    if let Some(location) = at(snapshot, &site.origin, site.token.range) {
        add(
            finding,
            location,
            Reason::TemplateOrigin {
                name: site.origin.1.clone(),
                parameter: Some(parameter.to_owned()),
            },
        );
    }
}

pub(super) fn expansion(
    snapshot: &AnalysisSnapshot,
    finding: &mut Finding,
    body: &BodyAnalysis,
    range: TextRange,
) {
    let pieces = &body.rendered.pieces;
    let index = pieces.partition_point(|piece| piece.range.end() <= range.start());
    let Some(piece) = pieces.get(index) else {
        return;
    };
    if piece.range.start() > range.start() || piece.range.end() < range.end() {
        return;
    }
    let mut original = piece.definition_range;
    if piece.binding_name.is_none() && piece.range.len() == original.len() {
        original = TextRange::new(
            original.start() + (range.start() - piece.range.start()),
            original.start() + (range.end() - piece.range.start()),
        )
        .unwrap_or(original);
    }
    if let Some(location) = at(snapshot, &piece.origin, original) {
        add(
            finding,
            location,
            Reason::ExpandedAt {
                name: piece.origin.1.clone(),
            },
        );
    }
}
