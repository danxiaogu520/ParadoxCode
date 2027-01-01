//! Only attach edits to live source tokens after resolving conflicts.
//! Never apply a projected expansion's edit offsets to the caller.
use super::{Finding, Reason};
use crate::support::{ParsedContent, ParsedInput};
use crate::{
    CancellationToken, Cancelled, DiagnosticCode as Code, FixApplicability, FixInput, Location,
    QuickFix, RelatedLocation,
};
use engine::AnalysisSnapshot;
use hir::checking::Explanation;
use rules::ir::{Matcher, Shape};
use text::TextRange;

pub(super) fn attach(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    findings: &mut [Finding],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let ir = snapshot.ir();
    let ParsedContent::Text(parsed) = &input.parsed;
    let newline = if input.source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut suggestions = 64;
    for d in findings {
        cancel.checkpoint()?;
        if let Reason::Syntax { error } = &d.message
            && d.code == Code::UnclosedBlock
            && error.range == d.range
            && parsed.errors().len() == 1
            && parsed.errors().first() == Some(error)
            && let Ok(end) = u32::try_from(input.source.len())
        {
            // The missing close may belong above a sibling. Offer a preview only.
            let replacement = if input.source.ends_with('\n') {
                format!("}}{newline}")
            } else {
                format!("{newline}}}")
            };
            d.fixes.push(QuickFix::replace(
                Reason::CloseBlock,
                TextRange::empty(end),
                replacement,
            ));
        }
        if let Reason::Localisation { name, suggestion } = &d.message
            && snapshot.rules().game_id() == "eu4"
            && !name.is_empty()
            && name.len() <= 256
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
        {
            if let Some(candidate) = suggestion
                && let Some(token) = input.source_text(d.range)
                && (token == name
                    || token.strip_prefix('"').and_then(|t| t.strip_suffix('"'))
                        == Some(name.as_str()))
                && candidate
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
            {
                let replacement = if token.starts_with('"') {
                    format!("\"{candidate}\"")
                } else {
                    candidate.clone()
                };
                d.fixes.push(QuickFix::suggestion(
                    Reason::Suggest {
                        text: candidate.clone(),
                    },
                    d.range,
                    replacement,
                ));
            }
            d.fixes.push(
                QuickFix::replace(
                    Reason::AddLocalisation { key: name.clone() },
                    d.range,
                    String::new(),
                )
                .with_applicability(FixApplicability::RequiresInput(
                    FixInput::Localisation {
                        key: name.clone(),
                        language: snapshot.localisation_preview_language().into(),
                    },
                )),
            );
        }
        let Some(hir) = input.hir.as_deref() else {
            continue;
        };
        if let Reason::Operand { value, actual, .. } = &d.message
            && value.eq_ignore_ascii_case("ROOT")
            && !actual.is_empty()
        {
            attach_scope_origin(input, hir, d, true);
        }
        let Some(property) = hir.property_at_key_range(d.range) else {
            continue;
        };
        match &d.message {
            Reason::Excess { name, max: 1 } if property.key.eq_ignore_ascii_case(name) => {
                // The cardinality proof anchors the first spelling. Restrict
                // the search to the same physical container and direct siblings.
                let Some(block) = hir.schema_at(property.key_range.start()) else {
                    continue;
                };
                if hir.has_parameter_conditional_in(block.range) {
                    continue;
                }
                let Some(other) = hir.properties_in_range(block.range).find(|item| {
                    item.key_range.start() > property.key_range.start()
                        && item.path.len() == property.path.len()
                        && item.key.eq_ignore_ascii_case(name)
                }) else {
                    continue;
                };
                d.related.push(RelatedLocation {
                    location: Location {
                        document: input.document.clone(),
                        file: input.file,
                        path: input.path.clone(),
                        range: other.key_range,
                    },
                    message: Reason::OtherOccurrence { name: name.clone() },
                });
                let remove = if d
                    .notes
                    .iter()
                    .any(|msg| matches!(msg, Reason::Effective { first: false, .. }))
                {
                    property
                } else if d
                    .notes
                    .iter()
                    .any(|msg| matches!(msg, Reason::Effective { first: true, .. }))
                    || input.source_text(property.range) == input.source_text(other.range)
                {
                    other
                } else {
                    continue;
                };
                if remove.scalar.is_some()
                    && remove.operator.as_deref() == Some("=")
                    && input
                        .source_text(remove.range)
                        .is_some_and(|s| !s.contains(['#', '$', '\r', '\n']))
                {
                    d.fixes.push(QuickFix::replace(
                        Reason::RemoveDuplicate { name: name.clone() },
                        remove.range,
                        String::new(),
                    ));
                }
            }
            Reason::UnknownKey { key, .. }
                if suggestions > 0 && key.len() <= 128 && key == property.key.as_ref() =>
            {
                let Some(fact) = hir.field_fact_at(d.range) else {
                    continue;
                };
                suggestions -= 1;
                let shape = if property.scalar.is_some() {
                    Shape::Scalar
                } else {
                    Shape::Block
                };
                let candidates = ir.fields(fact.schema).into_iter().filter_map(|id| {
                    if ir.shape(id).is_some_and(|s| s != shape) {
                        return None;
                    }
                    match ir.matcher(ir.field(id).key) {
                        Matcher::Literal(name) => Some(ir.strings().resolve(*name)),
                        _ => None,
                    }
                });
                if let Some(candidate) = crate::suggest::best_suggestion(key, candidates)
                    && !key.eq_ignore_ascii_case(candidate)
                {
                    d.fixes.push(QuickFix::suggestion(
                        Reason::Suggest {
                            text: candidate.into(),
                        },
                        d.range,
                        candidate.into(),
                    ));
                }
            }
            Reason::Constraint {
                template: None,
                explanation: Explanation::MissingGuard { guard, .. },
            } => {
                if let Some(range) = property.value_range
                    && let Some(raw) = input.source_text(range)
                    && let Some(inner) = raw.strip_prefix('{').and_then(|x| x.strip_suffix('}'))
                    && inner.len() <= 65536
                {
                    let indent = indentation(input, property.key_range);
                    let text = if raw.contains('\n') {
                        format!("{newline}{indent}\t{guard} = {{ }}")
                    } else {
                        format!(" {guard} = {{ }} ")
                    };
                    d.fixes.push(
                        QuickFix::replace(
                            Reason::AddLimit,
                            TextRange::empty(range.start() + 1),
                            text,
                        )
                        .with_applicability(FixApplicability::RequiresInput(FixInput::Condition)),
                    );
                    // Unwrapping a chain can detach an else or change a comment.
                    let next = hir
                        .properties()
                        .partition_point(|p| p.range.start() < property.range.end());
                    if property.key.eq_ignore_ascii_case("if")
                        && hir.properties().get(next).is_none_or(|p| {
                            !["else", "else_if"]
                                .iter()
                                .any(|k| p.key.eq_ignore_ascii_case(k))
                        })
                        && !inner.trim().is_empty()
                        && !inner.contains('#')
                        && input
                            .source_text(property.range)
                            .is_some_and(|s| !s.contains('#'))
                    {
                        d.fixes.push(QuickFix::replace(
                            Reason::RemoveIf,
                            property.range,
                            inner.trim().to_string(),
                        ));
                    }
                }
            }
            Reason::Constraint {
                template: None,
                explanation:
                    Explanation::InvalidContext {
                        key,
                        actual,
                        expected,
                    },
            } if key == property.key.as_ref() => {
                if snapshot.rules().game_id() == "eu4"
                    && actual == &["province"]
                    && matches!(expected.as_slice(), [id] if ir.strings().resolve(*id) == "country")
                    && hir::is_ir_scope_key(ir, "owner")
                    && let Some(fact) = hir.scope_fact_at(d.range)
                    && matches!(fact.context.as_str(), "effect" | "trigger")
                    && let Some(source) = input.source_text(property.range)
                    && !source.contains(['\n', '\r', '#'])
                    && source.len() <= 2048
                {
                    d.fixes.push(QuickFix::replace(
                        Reason::WrapOwner,
                        property.range,
                        format!("owner = {{ {source} }}"),
                    ));
                }
                attach_scope_origin(input, hir, d, false);
            }
            _ => {}
        }
    }
    Ok(())
}

fn indentation(input: &ParsedInput, range: TextRange) -> &str {
    input
        .source
        .get(..range.start() as usize)
        .unwrap_or_default()
        .rsplit('\n')
        .next()
        .filter(|s| s.trim().is_empty())
        .unwrap_or("")
}

fn attach_scope_origin(input: &ParsedInput, hir: &hir::HirFile, d: &mut Finding, root: bool) {
    let end = hir
        .properties()
        .partition_point(|p| p.key_range.start() < d.range.start());
    let Some(owner) = hir.properties()[..end].iter().rev().take(2048).find(|p| {
        p.value_range
            .is_some_and(|range| range.start() <= d.range.start() && d.range.end() <= range.end())
            && (p.top_level
                || (!root
                    && hir.scope_fact_at(p.key_range).is_some_and(|f| {
                        f.transition
                            .as_ref()
                            .is_some_and(|after| after.current != f.state.current)
                    })))
    }) else {
        return;
    };
    d.related.push(RelatedLocation {
        location: Location {
            document: input.document.clone(),
            file: input.file,
            path: input.path.clone(),
            range: owner.key_range,
        },
        message: Reason::ScopeOrigin {
            name: owner.key.to_string(),
        },
    });
}
