//! Ordered reads from one physical block. The selected input describes a
//! runtime operand, never a replacement for the original binding or count.

use crate::{HirProperty, HirScalar, query::PropertyQueryContext};
use rules::ir::{
    DecimalRead, FieldId, FieldValue, Matcher, RulesIr, ScalarOrigin, ScalarRead, SchemaId, Shape,
    SymbolFacts,
};
use rules::query::SiblingValue;
use rules::reader::{BlockReader, Selection};
use text::TextRange;

/// A name can originate in a shorthand key or an ordinary scalar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    pub text: &'a str,
    pub range: TextRange,
}

/// Names and the numeric argument are separate inputs. The scope is relevant
/// only if a named source does not supersede it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operand<'a> {
    Named(Token<'a>),
    Scoped(Token<'a>),
    Number(ScalarRead<'a>),
}

/// Scope consumption proven for an export. Unknown callbacks keep their
/// arguments without asserting whether either one is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Inputs {
    Constant,
    Unary,
    Binary,
    Unknown,
}

/// Selection before the number of eligible candidates is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sample {
    All,
    Draw { count: u64, repeating: bool },
}

impl Sample {
    /// A request exceeding the population uses replacement from the first draw.
    pub fn for_population(self, candidates: u64) -> (u64, bool) {
        match self {
            Self::All => (candidates, false),
            Self::Draw { .. } if candidates == 0 => (0, false),
            Self::Draw { count, repeating } => (count, repeating || count > candidates),
        }
    }
}

/// Changes between the selected spelling and the stored base value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BaseAdjustment {
    /// The stored value was out of range when the block closed.
    Fallback(i32),
    /// Integer multiplication wrapped to a value inside the accepted range.
    Wrapped { stored: i32, scale: i32 },
}

/// Selected execution inputs. Numeric inputs retain source spelling and
/// provenance. No game state is evaluated here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockRead<'a> {
    BaseValue {
        input: ScalarRead<'a>,
        /// The selected integer key and its value converted to base units.
        converted: Option<(&'a str, i64)>,
        unit: Option<&'a str>,
        adjustment: Option<BaseAdjustment>,
        /// This input stays separate even if it follows the last base write.
        post_multiplier: Option<ScalarRead<'a>>,
    },
    Threshold {
        value: ScalarRead<'a>,
        alternative: Option<&'a str>,
        less_than: bool,
    },
    Operand {
        target: Token<'a>,
        input: Operand<'a>,
    },
    Sample(Sample),
    Export {
        target: Token<'a>,
        value: ScalarRead<'a>,
        inputs: Inputs,
        primary: Option<Token<'a>>,
        secondary: Option<Token<'a>>,
    },
}

impl BlockRead<'_> {
    /// Do not suggest an omitted numeric input if another source supplies it.
    pub fn hides_default(
        read: Option<Self>,
        ir: &RulesIr,
        schema: SchemaId,
        field: FieldId,
    ) -> bool {
        let Some(reader) = ir.schema(schema).reader.as_deref() else {
            return false;
        };
        match (read, reader) {
            // Repeated blocks can supply either input. A default computed from
            // one physical block can contradict the combined read.
            (
                _,
                BlockReader::BaseValue {
                    value,
                    post_multiplier,
                    ..
                },
            ) => *value == field || *post_multiplier == Some(field),
            (
                Some(Self::Threshold {
                    alternative: Some(_),
                    ..
                }),
                BlockReader::Threshold { value, .. },
            ) => *value == field,
            (Some(Self::Operand { input, .. }), BlockReader::Operand { value, .. }) => {
                *value == field
                    && !matches!(input, Operand::Number(n) if n.origin == Some(ScalarOrigin::Default(*value)))
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameRole {
    Target,
    Source,
    NonSymbol,
}

/// The lowering pass and the editor use the very same slot transitions.
/// Inspect even cached siblings before reusing their facts.
#[derive(Default)]
pub(crate) struct OperandSlots<'a> {
    target: Option<Token<'a>>,
    source: Option<Token<'a>>,
    scope: Option<Token<'a>>,
    // None means that a direct scalar read still selects the number, including
    // a rule default when there is no write.
    shorthand_number: Option<&'a HirScalar>,
}

impl<'a> OperandSlots<'a> {
    pub(crate) fn record(
        &mut self,
        ir: &RulesIr,
        schema: SchemaId,
        item: &'a HirProperty,
    ) -> Option<NameRole> {
        let BlockReader::Operand {
            name,
            value,
            scopes,
            ..
        } = ir.schema(schema).reader.as_deref()?
        else {
            return None;
        };
        let scalar = item.scalar.as_ref()?;
        let token = match ir.lookup_exact(schema, &item.key, Shape::Scalar).next() {
            Some(id) if id == *name => Token {
                text: &scalar.value,
                range: scalar.range,
            },
            Some(id) => {
                if id == *value {
                    self.shorthand_number = None;
                }
                return None;
            }
            // The compiler requires the shorthand to be the only catch-all
            // scalar pattern. Exact keys of this shape shadow it.
            None => {
                self.shorthand_number = Some(scalar);
                Token {
                    text: &item.key,
                    range: item.key_range,
                }
            }
        };
        if token.text.is_empty() {
            return Some(NameRole::NonSymbol);
        }
        if scopes
            .iter()
            .any(|scope| scope.eq_ignore_ascii_case(token.text))
        {
            self.scope = Some(token);
            return Some(NameRole::NonSymbol);
        }
        // A failed scope probe clears the scope flag before filling a name.
        self.scope = None;
        if self.target.is_none() {
            self.target = Some(token);
            Some(NameRole::Target)
        } else {
            self.source = Some(token);
            Some(NameRole::Source)
        }
    }
}

/// A numeric last write takes precedence over a retained callback. A later
/// ordinary callback replaces the text, but leaves the retained slot intact.
#[derive(Default)]
struct ExportValues<'a> {
    last: Option<ScalarRead<'a>>,
    retained: Option<ScalarRead<'a>>,
    special: bool,
}

impl<'a> ExportValues<'a> {
    fn record(
        &mut self,
        ir: &RulesIr,
        field: FieldId,
        token: Token<'a>,
        retained_prefix: &str,
    ) -> Option<()> {
        let read = ScalarRead::occurrence(field, token.text, token.range);
        let FieldValue::Scalar(matcher) = ir.field(field).value else {
            return None;
        };
        let Matcher::Union(parts) = ir.matcher(matcher) else {
            return None;
        };
        let ordinary = parts.iter().any(|part| match ir.matcher(*part) {
            Matcher::Enum { id } => ir.enum_contains(*id, token.text),
            _ => false,
        });
        let retained = token.text.starts_with(retained_prefix);
        let special = !ordinary && !retained && read.decimal(ir).is_none();
        // A separate callback such as a projected trigger has its own state.
        // We do not know its precedence relative to another write.
        if self.special || (special && self.last.is_some()) {
            return None;
        }
        self.special = special;
        self.last = Some(read);
        if retained {
            self.retained = Some(read);
        }
        Some(())
    }

    fn selected(self, ir: &RulesIr) -> Option<ScalarRead<'a>> {
        let last = self.last?;
        if last.decimal(ir).is_some() {
            numeric(ir, last)?;
            Some(last)
        } else {
            Some(self.retained.unwrap_or(last))
        }
    }
}

fn flag(read: ScalarRead<'_>) -> Option<bool> {
    match read.value {
        SiblingValue::Scalar(s) if s.eq_ignore_ascii_case("yes") => Some(true),
        SiblingValue::Scalar(s) if s.eq_ignore_ascii_case("no") => Some(false),
        _ => None,
    }
}

/// The spelling consumed by a numeric reader, after validation. Never turn
/// malformed input or unsupported exponent notation into a numeric default.
pub fn numeric<'a>(ir: &RulesIr, read: ScalarRead<'a>) -> Option<&'a str> {
    let SiblingValue::Scalar(raw) = read.value else {
        return None;
    };
    match read.decimal(ir) {
        Some(DecimalRead::Exact(s) | DecimalRead::Truncated { value: s, .. }) => Some(s),
        Some(
            DecimalRead::UnsupportedExponent
            | DecimalRead::MissingInteger
            | DecimalRead::OctalInteger { .. },
        ) => None,
        None => raw.parse::<f64>().is_ok_and(f64::is_finite).then_some(raw),
    }
}

/// Returns no projection for unknown inputs. This is independent of the
/// schema's legal forms, so over-limit but unambiguous inputs stay explainable.
pub fn read_block<'a>(
    ir: &'a RulesIr,
    schema: SchemaId,
    entry: &str,
    context: &'a PropertyQueryContext<'_>,
    facts: &impl SymbolFacts,
) -> Option<BlockRead<'a>> {
    let reader = ir.schema(schema).reader.as_deref()?;
    let items = context.known_entries()?;
    let read = |field| ir.read_scalar(field, context, facts);
    let accepts = |id: FieldId, raw: &str| {
        let FieldValue::Scalar(matcher) = ir.field(id).value else {
            return false;
        };
        ir.scalar_outcome_with_context(matcher, raw, facts, context) == Some(true)
    };
    match reader {
        BlockReader::BaseValue {
            value,
            multiples,
            unit,
            fixed_point,
            post_multiplier,
        } => {
            // Only direct writes compete. A factor in a nested modifier belongs
            // to that modifier, even when it follows the last base assignment.
            let mut selected = *value;
            let mut multiple = None;
            for item in items.iter().rev() {
                let Some(id) = ir.lookup_exact(schema, &item.key, Shape::Scalar).next() else {
                    continue;
                };
                if id == *value {
                    break;
                }
                if let Some(m) = multiples.iter().find(|m| m.field == id) {
                    selected = id;
                    multiple = Some((item.key.as_ref(), m.multiplier));
                    break;
                }
            }
            let input = read(selected);
            let raw = numeric(ir, input)?;
            let converted = match multiple {
                Some((key, scale)) => {
                    Some((key, raw.parse::<i64>().ok()?.checked_mul(i64::from(scale))?))
                }
                None => None,
            };
            let adjustment = if let Some(bounds) = fixed_point {
                let precision = ir.field(post_multiplier.unwrap_or(*value)).decimal_places?;
                let scale = 10i32.checked_pow(precision.into())?;
                let whole = match converted {
                    Some((_, whole)) => Some(whole),
                    None if post_multiplier.is_some() => Some(raw.parse::<i64>().ok()?),
                    None => None,
                };
                if let Some(whole) = whole {
                    // Integer inputs are multiplied directly into a
                    // signed 32-bit slot. Range checking follows that write.
                    let scaled = i128::from(whole) * i128::from(scale);
                    let stored = scaled as i32;
                    let allowed = bounds.min.checked_mul(scale)?..=bounds.max.checked_mul(scale)?;
                    if !allowed.contains(&stored) {
                        Some(BaseAdjustment::Fallback(bounds.fallback))
                    } else if i128::from(stored) != scaled {
                        Some(BaseAdjustment::Wrapped { stored, scale })
                    } else {
                        None
                    }
                } else {
                    let accepted = f64::from(bounds.min)..=f64::from(bounds.max);
                    (!accepted.contains(&raw.parse::<f64>().ok()?))
                        .then_some(BaseAdjustment::Fallback(bounds.fallback))
                }
            } else {
                None
            };
            Some(BlockRead::BaseValue {
                input,
                converted,
                unit: unit.as_deref(),
                adjustment,
                post_multiplier: post_multiplier.map(read),
            })
        }
        BlockReader::Threshold {
            value,
            use_alternative,
            alternative,
            less_than,
        } => {
            let switch = read(*use_alternative);
            let use_alternative = flag(switch)?;
            let value = if use_alternative {
                switch
            } else {
                let threshold = read(*value);
                numeric(ir, threshold)?;
                threshold
            };
            Some(BlockRead::Threshold {
                value,
                alternative: use_alternative.then_some(alternative),
                less_than: flag(read(*less_than))?,
            })
        }
        BlockReader::Sample {
            entry: expected,
            mode,
            amount,
            distinct,
            repeating,
            fallback,
        } => {
            if !entry.eq_ignore_ascii_case(expected) {
                return None;
            }
            let mut selected = read(*mode).value;
            if selected == SiblingValue::Invalid
                && ir.field(*mode).repeat == Some(rules::source::RepeatPolicy::Last)
            {
                // Only a recognized mode writes this slot. A bad literal still
                // receives its own diagnostic, but cannot undo a preceding write.
                for item in items.iter().rev() {
                    if ir.lookup_exact(schema, &item.key, Shape::Scalar).next() != Some(*mode) {
                        continue;
                    }
                    let raw = item.scalar.as_ref()?.value.as_ref();
                    if (raw.eq_ignore_ascii_case(distinct) || raw.eq_ignore_ascii_case(repeating))
                        && accepts(*mode, raw)
                    {
                        selected = SiblingValue::Scalar(raw);
                        break;
                    }
                }
            }
            let sample = match selected {
                SiblingValue::Missing => match fallback {
                    Selection::All => Sample::All,
                    Selection::One => Sample::Draw {
                        count: 1,
                        repeating: false,
                    },
                },
                SiblingValue::Scalar(s)
                    if s.eq_ignore_ascii_case(distinct) || s.eq_ignore_ascii_case(repeating) =>
                {
                    let count = match read(*amount).value {
                        SiblingValue::Missing => 1,
                        SiblingValue::Scalar(n) => n.parse::<i64>().ok()?.max(1) as u64,
                        _ => return None,
                    };
                    Sample::Draw {
                        count,
                        repeating: s.eq_ignore_ascii_case(repeating),
                    }
                }
                _ => return None,
            };
            Some(BlockRead::Sample(sample))
        }
        BlockReader::Operand {
            value, shorthand, ..
        } => {
            let mut slots = OperandSlots::default();
            for item in items {
                item.scalar.as_ref()?;
                slots.record(ir, schema, item);
            }
            let target = slots.target?;
            let input = if let Some(source) = slots.source {
                Operand::Named(source)
            } else if let Some(scope) = slots.scope {
                Operand::Scoped(scope)
            } else {
                let number = if let Some(s) = slots.shorthand_number {
                    if !accepts(*shorthand, &s.value) {
                        return None;
                    }
                    ScalarRead::occurrence(*shorthand, &s.value, s.range)
                } else {
                    read(*value)
                };
                numeric(ir, number)?;
                Operand::Number(number)
            };
            Some(BlockRead::Operand { target, input })
        }
        BlockReader::Export {
            target,
            value,
            primary,
            secondary,
            retained_prefix,
            unary,
            binary,
        } => {
            let mut destination = None;
            let mut values = ExportValues::default();
            let mut first_scope = None;
            let mut second_scope = None;
            for item in items {
                let scalar = item.scalar.as_ref()?;
                let token = Token {
                    text: &scalar.value,
                    range: scalar.range,
                };
                if token.text.is_empty() {
                    return None;
                }
                match ir.lookup_exact(schema, &item.key, Shape::Scalar).next() {
                    Some(id) if id == *primary => {
                        if first_scope.replace(token).is_some() {
                            return None;
                        }
                    }
                    Some(id) if id == *secondary => {
                        if second_scope.replace(token).is_some() {
                            return None;
                        }
                    }
                    Some(id) if id == *value => {
                        if !accepts(id, token.text) {
                            return None;
                        }
                        values.record(ir, id, token, retained_prefix)?;
                    }
                    None if ir.scalar_outcome(ir.field(*target).key, &item.key, facts)
                        == Some(true) =>
                    {
                        destination = Some(token)
                    }
                    _ => return None,
                }
            }
            let value = values.selected(ir)?;
            let SiblingValue::Scalar(raw) = value.value else {
                return None;
            };
            let inputs = if value.decimal(ir).is_some() {
                Inputs::Constant
            } else if unary.iter().any(|s| s == raw) {
                Inputs::Unary
            } else if binary.iter().any(|s| s == raw) {
                Inputs::Binary
            } else {
                Inputs::Unknown
            };
            Some(BlockRead::Export {
                target: destination?,
                value,
                inputs,
                primary: first_scope,
                secondary: second_scope,
            })
        }
    }
}
