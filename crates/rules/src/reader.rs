//! Closed, optional block readers. Name binding is shared by the checker and
//! lowering so the runtime never resolves rule field spellings or pattern indices.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a selection block does when the mode is omitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    /// Visit every eligible object.
    All,
    /// Draw one eligible object.
    One,
}

/// An integer spelling for a shared numeric input, in multiples of its base unit.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Multiple<F> {
    pub field: F,
    pub multiplier: u32,
}

/// Inclusive bounds and replacement in whole units for a signed 32-bit
/// fixed-point slot. The decimal field supplies its precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FixedPointRange {
    pub min: i32,
    pub max: i32,
    pub fallback: i32,
}

/// Execution inputs for one block. Exact roles are field names, pattern
/// roles are zero-based indices. Both become field IDs in compiled rules.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "BlockReader")]
pub enum BlockReader<F = String, P = usize> {
    /// The last direct assignment sets the base value before conditional modifiers.
    BaseValue {
        value: F,
        multiples: Vec<Multiple<F>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fixed_point: Option<FixedPointRange>,
        /// A separate numeric field applied after conditional modifiers.
        #[serde(skip_serializing_if = "Option::is_none")]
        post_multiplier: Option<F>,
    },
    /// Choose a numeric threshold or the comparison object's own value.
    Threshold {
        value: F,
        use_alternative: F,
        alternative: String,
        less_than: F,
    },
    /// Ordered destination/source names compete with a numeric operand.
    Operand {
        name: F,
        value: F,
        shorthand: P,
        scopes: Vec<String>,
    },
    /// An iterator's entry point determines what an omitted mode does.
    Sample {
        entry: String,
        amount: F,
        mode: F,
        distinct: String,
        repeating: String,
        fallback: Selection,
    },
    /// Aliased destination and a computed input with optional scope arguments.
    Export {
        target: P,
        value: F,
        primary: F,
        secondary: F,
        retained_prefix: String,
        unary: Vec<String>,
        binary: Vec<String>,
    },
}

impl BlockReader {
    pub(crate) fn bind<T, E>(
        &self,
        mut field: impl FnMut(&'static str, &str) -> Result<T, E>,
        pattern: impl FnOnce(&'static str, usize) -> Result<T, E>,
    ) -> Result<BlockReader<T, T>, E> {
        Ok(match self {
            Self::BaseValue {
                value,
                multiples,
                unit,
                fixed_point,
                post_multiplier,
            } => BlockReader::BaseValue {
                value: field("value", value)?,
                multiples: multiples
                    .iter()
                    .map(|input| {
                        Ok(Multiple {
                            field: field("multiples", &input.field)?,
                            multiplier: input.multiplier,
                        })
                    })
                    .collect::<Result<_, E>>()?,
                unit: unit.clone(),
                fixed_point: *fixed_point,
                post_multiplier: post_multiplier
                    .as_ref()
                    .map(|name| field("post_multiplier", name))
                    .transpose()?,
            },
            Self::Threshold {
                value,
                use_alternative,
                alternative,
                less_than,
            } => BlockReader::Threshold {
                value: field("value", value)?,
                use_alternative: field("use_alternative", use_alternative)?,
                alternative: alternative.clone(),
                less_than: field("less_than", less_than)?,
            },
            Self::Operand {
                name,
                value,
                shorthand,
                scopes,
            } => BlockReader::Operand {
                name: field("name", name)?,
                value: field("value", value)?,
                shorthand: pattern("shorthand", *shorthand)?,
                scopes: scopes.clone(),
            },
            Self::Sample {
                entry,
                amount,
                mode,
                distinct,
                repeating,
                fallback,
            } => BlockReader::Sample {
                entry: entry.clone(),
                amount: field("amount", amount)?,
                mode: field("mode", mode)?,
                distinct: distinct.clone(),
                repeating: repeating.clone(),
                fallback: *fallback,
            },
            Self::Export {
                target,
                value,
                primary,
                secondary,
                retained_prefix,
                unary,
                binary,
            } => BlockReader::Export {
                target: pattern("target", *target)?,
                value: field("value", value)?,
                primary: field("primary", primary)?,
                secondary: field("secondary", secondary)?,
                retained_prefix: retained_prefix.clone(),
                unary: unary.clone(),
                binary: binary.clone(),
            },
        })
    }
}
