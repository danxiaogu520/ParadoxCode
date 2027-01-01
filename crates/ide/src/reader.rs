//! Descriptions shared by block hover and explanations of invalid forms.

use crate::hover::code_span;
use hir::reader::{BaseAdjustment, BlockRead, Inputs, Operand, Sample, numeric};
use rules::ir::RulesIr;
use rules::query::SiblingValue;

/// Hover can combine sibling blocks. Range diagnostics describe only the
/// base at each block's closing brace, before the multiplier is applied.
pub(crate) fn hover_summary(
    lang: text::UiLanguage,
    ir: &RulesIr,
    read: BlockRead<'_>,
) -> Option<String> {
    let mut text = ReadSummary::capture(ir, read)?.render(lang);
    if let BlockRead::BaseValue {
        post_multiplier: Some(multiplier),
        ..
    } = read
        && let Some(n) = numeric(ir, multiplier)
    {
        text.push_str(&text::localized!(
            lang,
            " After conditional modifiers, multiply by {}.",
            "应用条件修正后，再乘以 {}。",
            code_span(n)
        ));
    }
    Some(text)
}

/// The values chosen by a reader, without references to the parsed document.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ReadSummary {
    Base {
        raw: String,
        converted: Option<(String, i64)>,
        unit: Option<String>,
        adjustment: Option<BaseAdjustment>,
    },
    Threshold {
        rhs: String,
        less_than: bool,
    },
    Operand {
        target: String,
        input: Input,
    },
    Sample(Sample),
    Export {
        target: String,
        name: String,
        inputs: Inputs,
        primary: Option<String>,
        secondary: Option<String>,
    },
}
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Input {
    Named(String),
    Scoped(String),
    Number(String),
}

impl ReadSummary {
    pub(crate) fn payload_bytes(&self) -> usize {
        match self {
            Self::Base {
                raw,
                converted,
                unit,
                ..
            } => {
                raw.len()
                    + converted.as_ref().map_or(0, |p| p.0.len())
                    + unit.as_ref().map_or(0, String::len)
            }
            Self::Threshold { rhs, .. } => rhs.len(),
            Self::Operand {
                target,
                input: Input::Named(s) | Input::Number(s) | Input::Scoped(s),
            } => target.len() + s.len(),
            Self::Sample(_) => 0,
            Self::Export {
                target,
                name,
                primary,
                secondary,
                ..
            } => {
                target.len()
                    + name.len()
                    + primary.as_ref().map_or(0, String::len)
                    + secondary.as_ref().map_or(0, String::len)
            }
        }
    }

    pub(crate) fn capture(ir: &RulesIr, read: BlockRead<'_>) -> Option<Self> {
        Some(match read {
            BlockRead::BaseValue {
                input,
                converted,
                unit,
                adjustment,
                ..
            } => Self::Base {
                raw: numeric(ir, input)?.into(),
                converted: converted.map(|(s, n)| (s.into(), n)),
                unit: unit.map(str::to_owned),
                adjustment,
            },
            BlockRead::Threshold {
                value,
                alternative,
                less_than,
            } => Self::Threshold {
                rhs: alternative.or_else(|| numeric(ir, value))?.to_owned(),
                less_than,
            },
            BlockRead::Operand { target, input } => Self::Operand {
                target: target.text.into(),
                input: match input {
                    Operand::Named(s) => Input::Named(s.text.into()),
                    Operand::Scoped(s) => Input::Scoped(s.text.into()),
                    Operand::Number(n) => Input::Number(numeric(ir, n)?.into()),
                },
            },
            BlockRead::Sample(s) => Self::Sample(s),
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
                Self::Export {
                    target: target.text.into(),
                    name: name.into(),
                    inputs,
                    primary: primary.map(|s| s.text.into()),
                    secondary: secondary.map(|s| s.text.into()),
                }
            }
        })
    }

    pub(crate) fn render(self, lang: text::UiLanguage) -> String {
        match self {
            Self::Base {
                raw,
                converted,
                unit,
                adjustment,
            } => {
                let unit = unit.map_or_else(String::new, |s| format!(" ({s})"));
                let label = text::localized!(
                    lang,
                    "Base value before modifiers{unit}",
                    "应用修正前的基础值{unit}"
                );
                let source = converted.as_ref().map_or_else(
                    || code_span(&raw),
                    |(key, _)| code_span(&format!("{key} = {raw}")),
                );
                match adjustment {
                    Some(BaseAdjustment::Fallback(n)) => text::localized!(
                        lang,
                        "{source} is out of range after conversion. {label} falls back to {}.",
                        "{source} 转换后超出范围。{label}回退为 {}。",
                        code_span(&n.to_string())
                    ),
                    Some(BaseAdjustment::Wrapped { stored, scale }) => {
                        let value = f64::from(stored) / f64::from(scale);
                        text::localized!(
                            lang,
                            "{source} overflows the signed 32-bit field. {label} wraps to {}.",
                            "{source} 超出 32 位有符号整数范围。{label}溢出后变为 {}。",
                            code_span(&value.to_string())
                        )
                    }
                    None => match converted {
                        Some((_, number)) => text::localized!(
                            lang,
                            "{label} is {} from {source}.",
                            "{label}为 {}，由 {source} 换算而来。",
                            code_span(&number.to_string())
                        ),
                        None => {
                            text::localized!(lang, "{label} is {source}.", "{label}为 {source}。")
                        }
                    },
                }
            }
            Self::Threshold { rhs, less_than } => {
                let op = if less_than { "<" } else { ">=" };
                text::localized!(
                    lang,
                    "Effective comparison uses {}.",
                    "实际比较条件为 {}。",
                    code_span(&format!("{op} {rhs}"))
                )
            }
            Self::Operand { target, input } => {
                let source = match input {
                    Input::Named(s) => {
                        text::localized!(lang, "variable {}", "变量 {}", code_span(&s))
                    }
                    Input::Scoped(s) => {
                        text::localized!(
                            lang,
                            "the same variable in scope {}",
                            "作用域 {} 中的同名变量",
                            code_span(&s)
                        )
                    }
                    Input::Number(n) => code_span(&n),
                };
                text::localized!(
                    lang,
                    "The operand for {} is {source}.",
                    "{} 的操作数为{source}。",
                    code_span(&target)
                )
            }
            Self::Sample(sample) => match sample {
                Sample::All => lang
                    .pick("Visits every eligible object.", "遍历所有符合条件的对象。")
                    .into(),
                Sample::Draw { count: 1, .. } => lang
                    .pick(
                        "Selects one object if any qualify.",
                        "如果有符合条件的对象，则选择其中一个。",
                    )
                    .into(),
                Sample::Draw {
                    count,
                    repeating: true,
                } => text::localized!(
                    lang,
                    "Makes {count} draws with replacement if any objects qualify.",
                    "存在符合条件的对象时，有放回地抽取 {count} 次。"
                ),
                Sample::Draw {
                    count,
                    repeating: false,
                } => text::localized!(
                    lang,
                    "Makes {count} distinct draws if possible. With fewer eligible objects, draws with replacement from the start. An empty pool yields no draws.",
                    "尽可能抽取 {count} 个不同的对象。如果符合条件的对象数量不足，则从第一次起就允许重复抽取。没有符合条件的对象时不抽取。"
                ),
            },
            Self::Export {
                target,
                name,
                inputs,
                primary,
                secondary,
            } => {
                let mut result = text::localized!(
                    lang,
                    "Exports {} to {} in the calling scope.",
                    "将 {} 导出到调用作用域中的 {}。",
                    code_span(&name),
                    code_span(&target)
                );
                match inputs {
                    Inputs::Constant if primary.is_some() || secondary.is_some() => result
                        .push_str(lang.pick(
                            " A constant ignores both scope arguments.",
                            "常量会忽略两个作用域参数。",
                        )),
                    Inputs::Unary | Inputs::Binary => {
                        let first = primary.as_deref().map_or_else(
                            || lang.pick("the calling scope", "调用作用域").into(),
                            code_span,
                        );
                        result.push_str(&text::localized!(
                            lang,
                            " The primary input is {first}.",
                            "第一个输入为{first}。"
                        ));
                        if inputs == Inputs::Binary {
                            if let Some(second) = secondary {
                                result.push_str(&text::localized!(
                                    lang,
                                    " The second input is {}.",
                                    "第二个输入为 {}。",
                                    code_span(&second)
                                ));
                            } else if primary.is_some() {
                                result.push_str(lang.pick(
                                    " The second input is the original calling scope.",
                                    "第二个输入为原始调用作用域。",
                                ));
                            }
                        } else if secondary.is_some() {
                            result.push_str(lang.pick(
                                " This value ignores the second input.",
                                "此值忽略第二个输入。",
                            ));
                        }
                    }
                    _ => {}
                }
                result
            }
        }
    }
}
