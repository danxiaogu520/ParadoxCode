//! Field shapes, matcher variants and their scope and definition effects.

use super::{EnumId, MatcherId, NoSymbolFacts, RulesIr, SchemaId, Symbol, TypeId};
use crate::source::{ControlKind, Severity};
use serde::{Deserialize, Serialize};

/// One field specification.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Field {
    /// Effective localisation key for this exact rule field, when declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_loc: Option<Symbol>,
    /// Decimal precision of the scalar reader, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimal_places: Option<u8>,
    /// Whether a leading zero selects octal for the mandatory integer part.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_radix: bool,
    /// Smallest ID handled as a literal by a scope-or-ID reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_literal_id: Option<u32>,
    /// Optional matcher for a dynamic suffix following an at sign.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_suffix: Option<MatcherId>,
    /// Interned rule literal. Only a proven omission can select it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Symbol>,
    /// Explicit source-order selection for direct scalar reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<crate::source::RepeatPolicy>,
    /// Subsequent scalar definitions of this field refer to the same symbol type.
    #[serde(default)]
    pub repeat_as_reference: bool,
    /// The key matcher.
    pub key: MatcherId,
    /// What the value is.
    pub value: FieldValue,
    /// Display alternatives for a scalar expression with named groups.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub value_types: Box<[ValueType]>,
    /// Cardinality.
    pub card: Card,
    /// Scope effect.
    pub scope: Option<ScopeEffect>,
    /// Symbol instance defined at this position.
    pub def: Option<DefSpec>,
    /// Control-flow primitive.
    pub control: Option<Control>,
    /// Documentation text.
    pub doc: Option<Symbol>,
    /// Optional type whose name notes also describe this scalar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_doc_type: Option<TypeId>,
    /// Diagnostic severity for violations of this field.
    pub severity: Severity,
    /// Whether the field is deprecated.
    pub deprecated: bool,
    /// Whether using a deprecated field produces a diagnostic. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecation_diagnostic: Option<bool>,
    /// Opt-in tags for schema queries and stable switch selectors.
    #[serde(default)]
    pub capabilities: Box<[Symbol]>,
}

/// What a [`Field`]'s value is.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum FieldValue {
    /// A scalar described by this matcher.
    Scalar(MatcherId),
    /// A nested block described by this schema instance.
    Block(SchemaId),
    /// A nested block reusing the enclosing schema.
    SelfBlock,
}

/// One displayed alternative of a scalar field's value expression.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum ValueType {
    /// The name of an alias used by the field.
    Alias(Symbol),
    /// An alternative declared directly on the field.
    Matcher(MatcherId),
}

/// The shape a field's value takes, for §3.2 dispatch.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    /// A scalar.
    Scalar,
    /// A nested block.
    Block,
}

/// A cardinality `(min, max)`; `None` max means unbounded.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct Card {
    /// Minimum occurrences.
    pub min: u32,
    /// Maximum occurrences, `None` for unbounded.
    pub max: Option<u32>,
}

/// The scope effect of a field.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct ScopeEffect {
    /// Scopes the field is valid in; empty means any.
    pub scopes_in: Box<[Symbol]>,
    /// Initial ROOT/current alternatives before any explicit register writes.
    #[serde(default)]
    pub entry: Box<[Symbol]>,
    /// Scope entered by the nested block.
    pub push: Option<Symbol>,
    /// Registers replaced on entry, sorted by register name.
    pub set: Box<[(Symbol, Symbol)]>,
    /// Register selected by a sibling boolean, if any.
    #[serde(default)]
    pub set_by_bool: Option<Box<ScopeByBool>>,
}

/// Conditional register write. The field belongs to the parent schema.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct ScopeByBool {
    pub field: Symbol,
    pub register: Symbol,
    pub yes: Symbol,
    pub no: Symbol,
}

impl ScopeByBool {
    /// Omitted fields use their declared defaults. Invalid or deferred input
    /// leaves both possible scopes available to the caller.
    pub fn select(
        &self,
        ir: &RulesIr,
        schema: SchemaId,
        context: &impl crate::query::QueryContext,
    ) -> Option<Symbol> {
        let field = ir
            .lookup_exact(schema, ir.strings().resolve(self.field), Shape::Scalar)
            .next()?;
        let crate::query::SiblingValue::Scalar(value) =
            ir.read_scalar(field, context, &NoSymbolFacts).value
        else {
            return None;
        };
        if value.eq_ignore_ascii_case("yes") {
            Some(self.yes)
        } else if value.eq_ignore_ascii_case("no") {
            Some(self.no)
        } else {
            None
        }
    }
}

/// A symbol instance definition.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct DefSpec {
    /// The defined type.
    pub type_id: TypeId,
    /// The subtype granted at this position, when the def names one.
    pub subtype: Option<Symbol>,
    /// How the instance name is derived.
    pub name: DefName,
    /// Affix removed from the derived instance name.
    pub strip_prefix: Option<Symbol>,
    /// Affix removed from the derived instance name.
    pub strip_suffix: Option<Symbol>,
}

/// How a [`DefSpec`] derives its instance name.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum DefName {
    /// The scalar key itself (the default).
    Key,
    /// The value of a sibling scalar field.
    Field(Symbol),
    /// The file name without its extension.
    File,
    /// Lowercase root field value, separator, and the zero-based ordinal of the block.
    Ordinal { field: Symbol, separator: Symbol },
}

/// The control-flow primitive attached to a field.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct Control {
    /// Which primitive this field implements.
    pub kind: ControlKind,
    /// Guard sub-block key.
    pub guard: Option<Symbol>,
    /// Sibling keys that may continue this chain.
    pub chain: Box<[Symbol]>,
    /// Logic operator for `logic` kinds.
    pub op: Option<Symbol>,
    /// Field name whose scalar values are the branch keys of a `switch`.
    pub on: Option<Symbol>,
    /// Schema supplying the switch selector's scalar keys.
    pub selector_schema: Option<SchemaId>,
}

/// One entry of the deduplicated matcher arena.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Matcher {
    /// Any scalar.
    Scalar,
    /// One constant scalar, compared case-insensitively.
    Literal(Symbol),
    /// Literal text with `{…}` holes.
    Pattern(Box<[PatternPart]>),
    /// An integer, optionally range-bounded.
    Int {
        /// Inclusive lower bound.
        min: Option<i64>,
        /// Inclusive upper bound.
        max: Option<i64>,
    },
    /// A float, optionally range-bounded.
    Float {
        /// Require a plain signed decimal spelling with a nonempty integral part.
        #[serde(default)]
        decimal: bool,
        /// Inclusive lower bound.
        min: Option<f64>,
        /// Inclusive upper bound.
        max: Option<f64>,
    },
    /// `yes` / `no`.
    Bool,
    /// A campaign date.
    Date,
    /// A localisation key.
    Loc,
    /// A file path, optionally of a named category.
    Path(Option<Symbol>),
    /// A symbol reference.
    Ref(RefTarget),
    /// A symbol *definition* in value position (`def<T>`, `def<T.subtype>`).
    Def {
        /// The defined type.
        type_id: TypeId,
        /// The subtype granted at this position.
        subtype: Option<Symbol>,
    },
    /// A literal member of an enum.
    Enum {
        /// The enum.
        id: EnumId,
    },
    /// A scope expression of the named scope type (`None` is `any`).
    Scope(Option<Symbol>),
    /// A scope operand limited to an enum of register and link spellings.
    ScopedEnum {
        /// Required target type, or any type.
        scope: Option<Symbol>,
        /// Operand spellings read by this particular consumer.
        id: EnumId,
    },
    /// Any scope link, register, or prefix link.
    Link,
    /// Unchecked text.
    Opaque,
    /// Alternatives, tried in written order.
    Union(Box<[MatcherId]>),
    /// A source-preserving schema field projection.
    Query(crate::query::FieldQuery),
}

/// One piece of a template.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PatternPart {
    /// Literal text.
    Text(Symbol),
    /// A `{…}` hole holding one matcher.
    Hole(MatcherId),
}

/// What a [`Matcher::Ref`] points at.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RefTarget {
    /// A symbol type, optionally qualified by a subtype, optionally stripping
    /// an affix from the resolved member name (the legacy template parameter's
    /// `strip_prefix`).
    Type {
        /// The referenced type.
        type_id: TypeId,
        /// The required subtype.
        subtype: Option<Symbol>,
        /// Affix removed from the resolved member name.
        strip_prefix: Option<Symbol>,
    },
}
