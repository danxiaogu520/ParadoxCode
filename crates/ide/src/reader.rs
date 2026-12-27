//! Descriptions shared by block hover and explanations of invalid forms.

use crate::hover::code_span;
use hir::reader::{BaseAdjustment, BlockRead, Inputs, Operand, Sample, numeric};
use rules::ir::RulesIr;
use rules::query::SiblingValue;

/// Hover can combine sibling blocks. Range diagnostics describe only the
/// base at each block's closing brace, before the multiplier is applied.
pub(crate) fn hover_summary(ir: &RulesIr, read: BlockRead<'_>) -> Option<String> {
    let mut text = summary(ir, read)?;
    if let BlockRead::BaseValue {
        post_multiplier: Some(multiplier),
        ..
    } = read
        && let Some(n) = numeric(ir, multiplier)
    {
        text.push_str(&format!(
            " After conditional modifiers, multiply by {}.",
            code_span(n)
        ));
    }
    Some(text)
}

pub(crate) fn summary(ir: &RulesIr, read: BlockRead<'_>) -> Option<String> {
    Some(match read {
        BlockRead::BaseValue {
            input,
            converted,
            unit,
            adjustment,
            ..
        } => {
            let raw = numeric(ir, input)?;
            let unit = unit.map_or_else(String::new, |s| format!(" ({s})"));
            let label = format!("Base value before modifiers{unit}");
            let source = converted.map_or_else(
                || code_span(raw),
                |(key, _)| code_span(&format!("{key} = {raw}")),
            );
            match adjustment {
                Some(BaseAdjustment::Fallback(n)) => format!(
                    "{source} is out of range after conversion. {label} falls back to {}.",
                    code_span(&n.to_string())
                ),
                Some(BaseAdjustment::Wrapped { stored, scale }) => {
                    let value = f64::from(stored) / f64::from(scale);
                    format!(
                        "{source} overflows the signed 32-bit field. {label} wraps to {}.",
                        code_span(&value.to_string())
                    )
                }
                None => match converted {
                    Some((_, number)) => format!(
                        "{label} is {} from {source}.",
                        code_span(&number.to_string())
                    ),
                    None => format!("{label} is {source}."),
                },
            }
        }
        BlockRead::Threshold {
            value,
            alternative,
            less_than,
        } => {
            let op = if less_than { "<" } else { ">=" };
            let rhs = match alternative {
                Some(label) => label,
                None => numeric(ir, value)?,
            };
            format!(
                "Effective comparison uses {}.",
                code_span(&format!("{op} {rhs}"))
            )
        }
        BlockRead::Operand { target, input } => {
            let source = match input {
                Operand::Named(s) => format!("variable {}", code_span(s.text)),
                Operand::Scoped(s) => {
                    format!("the same variable in scope {}", code_span(s.text))
                }
                Operand::Number(n) => code_span(numeric(ir, n)?),
            };
            format!("The operand for {} is {source}.", code_span(target.text))
        }
        BlockRead::Sample(sample) => match sample {
            Sample::All => "Visits every eligible object.".into(),
            Sample::Draw { count: 1, .. } => "Selects one object if any qualify.".into(),
            Sample::Draw {
                count,
                repeating: true,
            } => format!("Makes {count} draws with replacement if any objects qualify."),
            Sample::Draw {
                count,
                repeating: false,
            } => format!(
                "Makes {count} distinct draws if possible. With fewer eligible objects, draws with replacement from the start. An empty pool yields no draws."
            ),
        },
        BlockRead::Export {
            target,
            value,
            inputs,
            primary,
            secondary,
        } => {
            let SiblingValue::Scalar(spelling) = value.value else {
                return None;
            };
            let name = if inputs == Inputs::Constant {
                numeric(ir, value)?
            } else {
                spelling
            };
            let mut result = format!(
                "Exports {} to {} in the calling scope.",
                code_span(name),
                code_span(target.text)
            );
            match inputs {
                Inputs::Constant if primary.is_some() || secondary.is_some() => {
                    result.push_str(" A constant ignores both scope arguments.")
                }
                Inputs::Unary | Inputs::Binary => {
                    let first =
                        primary.map_or_else(|| "the calling scope".into(), |s| code_span(s.text));
                    result.push_str(&format!(" The primary input is {first}."));
                    if inputs == Inputs::Binary {
                        if let Some(second) = secondary {
                            result.push_str(&format!(
                                " The second input is {}.",
                                code_span(second.text)
                            ));
                        } else if primary.is_some() {
                            result.push_str(" The second input is the original calling scope.");
                        }
                    } else if secondary.is_some() {
                        result.push_str(" This value ignores the second input.");
                    }
                }
                _ => {}
            }
            result
        }
    })
}
