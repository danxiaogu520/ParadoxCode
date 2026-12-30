//! File roots, block forms and scalar reader semantics.

use super::{
    Card, DefSpec, FieldId, FieldValue, Matcher, MatcherId, NoSymbolFacts, RefTarget, RulesIr,
    SchemaId, ScopeEffect, Symbol, SymbolFacts, float_matches,
};
use crate::matcher::FileMatcher;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// One `files` entry: which documents a rule selects and how their root is
/// described.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileRule {
    /// The entry name, a stable logical identity used for diagnostics.
    pub name: Symbol,
    /// Path/extension selection.
    pub matcher: FileMatcher,
    /// The document parser.
    pub parser: DocumentParser,
    /// Definition-priority policy.
    pub resolution: FileResolution,
    /// Whether the path does not recurse into subdirectories.
    pub strict: bool,
    /// What the document root is validated against.
    pub root: RootRule,
    /// References resolved eagerly by the loader for this file category.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub load_warnings: Box<[LoadWarning]>,
}

/// A loader-specific risk on a reference whose target is known.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoadWarning {
    /// Exact property key.
    pub key: Symbol,
    /// Matcher that confirms the target.
    pub target: MatcherId,
    /// Earlier alternatives in the same reader.
    pub unless: Option<MatcherId>,
    /// Additional check to apply to recognized values.
    #[serde(default)]
    pub condition: crate::source::LoadCondition,
    /// Explanation of the risk.
    pub message: Symbol,
}

impl LoadWarning {
    /// Match only an exact list of the declared symbol type. The item matcher
    /// may additionally restrict membership to a particular subtype.
    pub fn merged_items(
        &self,
        ir: &RulesIr,
        field: FieldId,
        schema: SchemaId,
    ) -> Option<MatcherId> {
        if self.condition != crate::source::LoadCondition::MergedList {
            return None;
        }
        let Matcher::Literal(key) = ir.matcher(ir.field(field).key) else {
            return None;
        };
        if !ir
            .strings()
            .resolve(*key)
            .eq_ignore_ascii_case(ir.strings().resolve(self.key))
        {
            return None;
        }
        let matcher = ir.schema(ir.child(field, schema)?).items?;
        match (ir.matcher(self.target), ir.matcher(matcher)) {
            (
                Matcher::Ref(RefTarget::Type { type_id, .. }),
                Matcher::Ref(RefTarget::Type { type_id: other, .. }),
            ) if type_id == other => Some(matcher),
            _ => None,
        }
    }
}

/// What the root of a selected document holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RootRule {
    /// The document root is a block described by this schema.
    Schema(SchemaId),
    /// The whole file is one symbol instance.
    Instance {
        /// The `def` declared at the file root.
        def: Option<DefSpec>,
        /// The instance body schema, when the root declares one.
        body: Option<SchemaId>,
        /// Scope registers and entry transition declared on the whole file.
        scope: Option<ScopeEffect>,
    },
    /// The parser has no script structure (`localisation`, `asset`,
    /// `syntax-only`), so no root is modelled.
    Opaque,
}

/// The document parser of a [`FileRule`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum DocumentParser {
    /// Paradox script.
    Script,
    /// `localisation/*.yml`.
    Localisation,
    /// Asset manifests.
    Asset,
    /// Structure only.
    SyntaxOnly,
    /// Literal Lua assignments and constructors, keyed by fully qualified names.
    LuaTable,
}

/// The definition-priority policy of a [`FileRule`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum FileResolution {
    /// Later paths shadow earlier ones per file path.
    ReplaceByPath,
    /// All definitions remain visible (the default).
    Merge,
}

/// Most field selections have one or two IDs. Keep both inline while
/// accepting longer lists and the same serialized sequence format.
pub type FieldIds = smallvec::SmallVec<[FieldId; 2]>;

/// One block description: exact fields, ordered patterns and bare-value items.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Schema {
    /// The declared schema name, folded. Every monomorphised instance shares
    /// it; [`Self::arguments`] tells the instances apart.
    pub name: Symbol,
    /// The actual arguments of this instance, empty for a plain schema.
    pub arguments: Box<[Symbol]>,
    /// Folded exact key → its shape overloads, in written order.
    pub exact: FxHashMap<Symbol, FieldIds>,
    /// Exact spelling and note for unknown keys. Not part of field dispatch.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub unmatched_key_docs: Box<[(Symbol, Symbol)]>,
    /// Non-exact keys, tried in written order.
    pub patterns: Box<[FieldId]>,
    /// The element matcher for bare values in a list block.
    pub items: Option<MatcherId>,
    /// Legal combinations of direct-field counts; empty means unrestricted.
    #[serde(default)]
    pub forms: Box<[BlockForm]>,
    /// Bound execution inputs for this instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<Box<crate::reader::BlockReader<FieldId, FieldId>>>,
    /// Whether undeclared keys are allowed.
    pub open: bool,
}

impl Schema {
    /// A closed set of fields with no list elements.
    #[must_use]
    pub fn assignments_only(&self) -> bool {
        !self.open && self.items.is_none()
    }
}

/// One alternative conjunction of direct-field counts and literal tests.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockForm {
    /// Each clause counts occurrences selected by any of these field ids.
    pub counts: Box<[(Box<[FieldId]>, Card)]>,
    /// Required values of unambiguous, single-occurrence fields.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub values: Box<[FormValue]>,
}

/// A literal test resolved against the effective schema after includes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FormValue {
    /// The single scalar field selected by the exact key.
    pub field: FieldId,
    /// Validated literal spelling in the rule string table.
    pub expected: Symbol,
}

/// Only a definite mismatch should produce a form diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormMatch {
    Match,
    Mismatch,
    Unknown,
}

pub(crate) fn int_matches(value: &str, min: Option<i64>, max: Option<i64>) -> bool {
    value
        .parse::<i64>()
        .is_ok_and(|n| min.is_none_or(|bound| n >= bound) && max.is_none_or(|bound| n <= bound))
}

/// Provenance of a scalar input. Rule defaults never have a script span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarOrigin {
    Explicit {
        field: FieldId,
        range: Option<text::TextRange>,
    },
    Default(FieldId),
}

/// A scalar read retains invalid, deferred and ambiguous states without
/// filling them with the default. No input means no source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScalarRead<'a> {
    pub value: crate::query::SiblingValue<'a>,
    pub origin: Option<ScalarOrigin>,
}

/// Numeric interpretation of a decimal reader. The original spelling and
/// provenance remain on ScalarRead, including when the result is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecimalRead<'a> {
    Exact(&'a str),
    Truncated { value: &'a str, places: u8 },
    UnsupportedExponent,
    MissingInteger,
    OctalInteger { digits: &'a str, value: u64 },
}

/// The integer scan stops before the decimal point. With a leading zero
/// it also stops at the first 8 or 9. Ignore padding that preserves the value.
pub(crate) fn integer_prefix_issue(raw: &str) -> Option<DecimalRead<'_>> {
    let unsigned = raw.strip_prefix(['-', '+']).unwrap_or(raw);
    if !unsigned.starts_with(['0', '.']) || unsigned.contains(['e', 'E']) {
        return None;
    }
    let digits = unsigned
        .split_once('.')
        .map_or(unsigned, |(whole, _)| whole);
    if digits.is_empty() {
        return raw
            .parse::<f64>()
            .is_ok()
            .then_some(DecimalRead::MissingInteger);
    }
    let decimal = digits.parse::<u64>().ok()?;
    let end = digits.find(['8', '9']).unwrap_or(digits.len());
    let value = u64::from_str_radix(&digits[..end], 8).ok()?;
    (decimal != value).then_some(DecimalRead::OctalInteger { digits, value })
}

pub(crate) fn read_decimal(raw: &str, places: u8) -> Option<DecimalRead<'_>> {
    // Union fields can also contain non-numeric alternatives.
    if !raw.parse::<f64>().is_ok_and(f64::is_finite) {
        return None;
    }
    if raw.contains(['e', 'E']) {
        return Some(DecimalRead::UnsupportedExponent);
    }
    let Some((whole, fraction)) = raw.split_once('.') else {
        return Some(DecimalRead::Exact(raw));
    };
    let n = usize::from(places);
    if fraction.trim_end_matches('0').len() <= n {
        return Some(DecimalRead::Exact(raw));
    }
    // Slice decimal digits directly to avoid binary rounding at boundaries.
    let value = if n == 0 {
        match whole {
            "" | "+" | "-" => "0",
            _ => whole,
        }
    } else {
        &raw[..whole.len() + 1 + n]
    };
    Some(DecimalRead::Truncated { value, places })
}

impl<'a> ScalarRead<'a> {
    /// Convert only a selected numeric input with a declared reader.
    pub fn decimal(self, ir: &RulesIr) -> Option<DecimalRead<'a>> {
        let crate::query::SiblingValue::Scalar(raw) = self.value else {
            return None;
        };
        let (ScalarOrigin::Explicit { field, .. } | ScalarOrigin::Default(field)) = self.origin?;
        let field = ir.field(field);
        if field.decimal_places.is_none() && !field.auto_radix {
            return None;
        }
        let FieldValue::Scalar(matcher) = field.value else {
            return None;
        };
        // Occurrence checks also see invalid values and non-numeric union branches.
        // Only a matching numeric branch has a meaningful precision.
        fn accepts(ir: &RulesIr, matcher: MatcherId, raw: &str, auto_radix: bool) -> bool {
            match ir.matcher(matcher) {
                Matcher::Int { min, max } if auto_radix => int_matches(raw, *min, *max),
                Matcher::Float { decimal, min, max } => float_matches(raw, *decimal, *min, *max),
                Matcher::Union(parts) => {
                    parts.iter().any(|part| accepts(ir, *part, raw, auto_radix))
                }
                _ => false,
            }
        }
        if !accepts(ir, matcher, raw, field.auto_radix) {
            return None;
        }
        if field.auto_radix
            && let Some(issue) = integer_prefix_issue(raw)
        {
            return Some(issue);
        }
        read_decimal(raw, field.decimal_places?)
    }

    /// Validation checks each written occurrence, even if a later one supersedes it.
    pub fn occurrence(field: FieldId, value: &'a str, range: text::TextRange) -> Self {
        Self {
            value: crate::query::SiblingValue::Scalar(value),
            origin: Some(ScalarOrigin::Explicit {
                field,
                range: Some(range),
            }),
        }
    }
}

impl RulesIr {
    /// Read a scalar slot, including its declared default on definite absence.
    /// This does not imply that the slot wins over other execution operands.
    pub fn read_scalar<'a>(
        &'a self,
        id: FieldId,
        context: &'a impl crate::query::QueryContext,
        facts: &impl SymbolFacts,
    ) -> ScalarRead<'a> {
        use crate::query::SiblingValue;
        let input = self.explicit_read(id, context, facts);
        if input.value == SiblingValue::Missing
            && let Some(default) = self.field(id).default
        {
            return ScalarRead {
                value: SiblingValue::Scalar(self.strings.resolve(default)),
                origin: Some(ScalarOrigin::Default(id)),
            };
        }
        input
    }

    /// Forms inspect only explicit input. Never synthesize an occurrence.
    pub fn effective_scalar<'a>(
        &self,
        id: FieldId,
        context: &'a impl crate::query::QueryContext,
        facts: &impl SymbolFacts,
    ) -> crate::query::SiblingValue<'a> {
        self.explicit_read(id, context, facts).value
    }

    fn explicit_read<'a>(
        &self,
        id: FieldId,
        context: &'a impl crate::query::QueryContext,
        facts: &impl SymbolFacts,
    ) -> ScalarRead<'a> {
        use crate::query::SiblingValue;
        let field = self.field(id);
        let (Matcher::Literal(name), FieldValue::Scalar(matcher)) =
            (self.matcher(field.key), field.value)
        else {
            return ScalarRead {
                value: SiblingValue::Invalid,
                origin: None,
            };
        };
        let (input, range) = context.scalar_input(self.strings.resolve(*name), field.repeat);
        let explicit =
            range.is_some() || matches!(input, SiblingValue::Scalar(_) | SiblingValue::Invalid);
        let value = if let SiblingValue::Scalar(value) = input {
            match self.scalar_outcome_with_context(matcher, value, facts, context) {
                Some(true) => input,
                Some(false) => SiblingValue::Invalid,
                None => SiblingValue::Deferred,
            }
        } else {
            input
        };
        ScalarRead {
            value,
            origin: explicit.then_some(ScalarOrigin::Explicit { field: id, range }),
        }
    }

    /// Alternatives are disjunctive. A false clause defeats an unknown one.
    pub fn match_forms(
        &self,
        forms: &[BlockForm],
        mut count: impl FnMut(FieldId) -> u32,
        context: &impl crate::query::QueryContext,
    ) -> FormMatch {
        use crate::query::SiblingValue;
        let mut result = FormMatch::Mismatch;
        'alternative: for form in forms {
            for (ids, card) in &form.counts {
                let n = ids
                    .iter()
                    .copied()
                    .map(&mut count)
                    .fold(0u32, u32::saturating_add);
                if n < card.min || card.max.is_some_and(|max| n > max) {
                    continue 'alternative;
                }
            }
            let mut unknown = false;
            for test in &form.values {
                let FieldValue::Scalar(matcher) = self.field(test.field).value else {
                    return FormMatch::Unknown;
                };
                let actual = match self.effective_scalar(test.field, context, &NoSymbolFacts) {
                    SiblingValue::Missing => continue 'alternative,
                    SiblingValue::Scalar(value) => value,
                    _ => {
                        unknown = true;
                        continue;
                    }
                };
                let expected = self.strings.resolve(test.expected);
                let exact = matches!(self.matcher(matcher), Matcher::Enum { id } if self.enum_info(*id).case_sensitive);
                let matches = if exact {
                    actual == expected
                } else {
                    actual.eq_ignore_ascii_case(expected)
                };
                if !matches {
                    continue 'alternative;
                }
            }
            if !unknown {
                return FormMatch::Match;
            }
            result = FormMatch::Unknown;
        }
        if forms.is_empty() {
            FormMatch::Match
        } else {
            result
        }
    }
}
