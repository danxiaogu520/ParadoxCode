//! The checked runtime IR consumed by HIR, indexing, and IDE queries.
//!
//! A [`RulesIr`] is a closed arena: every key, name, and template is an
//! interned [`Symbol`], every structure is an id-addressed entry, and all
//! expansion — mixin includes and parameterised-schema monomorphisation —
//! has already happened at compile time
//! (`crate::lower`). Consumers walk it by id and never re-derive a context
//! from a `(context, parent_path)` pair.
//!
//! Symbols come in two flavours, and the distinction is part of the contract:
//!
//! - **identity** symbols (schema, type, enum, trait, scope, register, field
//!   key, formal parameter) are interned *folded* to ASCII lowercase, because
//!   the language is case-insensitive everywhere, so a lookup needs no
//!   re-folding and two spellings cannot produce two identities;
//! - **text** symbols (literal matches, template text, documentation, binding
//!   templates) are interned verbatim, because their spelling is data.
//!
//! This module is deliberately free of any dependency on the legacy runtime
//! model: it is the shape phase 4 migrates the consumers onto and phase 5
//! keeps.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use text::LogicalPath;

use crate::matcher::{FileMatcher, is_eu4_date};
use crate::profile::GameProfile;
pub use crate::query::{FieldQuery, QueryProjection, QuerySelector, QueryValueKind};
use crate::source::{ControlKind, Severity};

/// One interned string.
///
/// Compare symbols for identity; resolve them through [`Interner::resolve`].
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
pub struct Symbol(u32);

impl Symbol {
    /// The dense index of this symbol in its interner, for compact side tables.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// An interner for [`Symbol`]s.
///
/// One interner is shared by every string in a [`RulesIr`]; interning order is
/// deterministic because lowering walks `BTreeMap`s and ordered slices.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Interner {
    strings: Vec<Box<str>>,
    #[serde(skip)]
    index: FxHashMap<Box<str>, Symbol>,
}

impl Interner {
    /// Interns `text` verbatim.
    pub fn intern_verbatim(&mut self, text: &str) -> Symbol {
        if let Some(existing) = self.index.get(text) {
            return *existing;
        }
        self.push(text.into())
    }

    /// Interns the ASCII-lowercased spelling of `text`, the identity form of
    /// every case-insensitive name in the language.
    pub fn intern_folded(&mut self, text: &str) -> Symbol {
        if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
            let folded = text.to_ascii_lowercase();
            if let Some(existing) = self.index.get(folded.as_str()) {
                return *existing;
            }
            self.push(folded.into_boxed_str())
        } else {
            self.intern_verbatim(text)
        }
    }

    fn push(&mut self, text: Box<str>) -> Symbol {
        let symbol = Symbol(u32::try_from(self.strings.len()).expect("interner overflow"));
        self.index.insert(text.clone(), symbol);
        self.strings.push(text);
        symbol
    }

    /// The symbol interned from exactly this spelling, if any.
    #[must_use]
    pub fn lookup_verbatim(&self, text: &str) -> Option<Symbol> {
        self.index.get(text).copied()
    }

    /// Resolves a symbol interned folded, accepting any casing.
    #[must_use]
    pub fn lookup_folded(&self, text: &str) -> Option<Symbol> {
        if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
            let folded = text.to_ascii_lowercase();
            self.index.get(folded.as_str()).copied()
        } else {
            self.index.get(text).copied()
        }
    }

    /// The text behind a symbol.
    ///
    /// # Panics
    ///
    /// Panics when the symbol came from a different interner.
    #[must_use]
    pub fn resolve(&self, symbol: Symbol) -> &str {
        &self.strings[symbol.index()]
    }

    /// The number of distinct strings interned so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// Whether nothing has been interned yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    /// Iterates every interned symbol with its text.
    pub fn iter(&self) -> impl Iterator<Item = (Symbol, &str)> {
        self.strings
            .iter()
            .enumerate()
            .map(|(index, text)| (Symbol(index as u32), text.as_ref()))
    }
}

/// Index of a [`Schema`] in [`RulesIr::schemas`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct SchemaId(pub(crate) u32);

impl SchemaId {
    /// The dense index of this id.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a [`Field`] in [`RulesIr::fields`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct FieldId(pub(crate) u32);

impl FieldId {
    /// The dense index of this id.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a [`Matcher`] in [`RulesIr::matchers`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct MatcherId(pub(crate) u32);

impl MatcherId {
    /// The dense index of this id.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a [`TypeInfo`] in [`RulesIr::types`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct TypeId(pub(crate) u32);

impl TypeId {
    /// The dense index of this id.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a [`TraitInfo`] in [`RulesIr::traits`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct TraitId(pub(crate) u32);

impl TraitId {
    /// The dense index of this id.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of an [`EnumInfo`] in [`RulesIr::enums`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct EnumId(pub(crate) u32);

impl EnumId {
    /// The dense index of this id.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A compiled rule set: the whole of §5.1.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RulesIr {
    /// The `game.json` identity this rule set was compiled for.
    pub game_id: Symbol,
    /// Path selection, ordered by entry name for a deterministic tie-break.
    pub files: Vec<FileRule>,
    /// Block descriptions, one entry per monomorphised instance.
    pub schemas: Vec<Schema>,
    /// Field specifications, shared by the schemas that declare them.
    pub fields: Vec<Field>,
    /// The interned, deduplicated matcher arena.
    pub matchers: Vec<Matcher>,
    /// Symbol namespaces and their traits.
    pub types: Vec<TypeInfo>,
    /// Named trait markers.
    pub traits: Vec<TraitInfo>,
    /// Enums with literal members.
    pub enums: Vec<EnumInfo>,
    /// The scope model.
    pub scopes: ScopeModel,
    /// Every string in the IR.
    pub strings: Interner,
    /// Per-field origin, sorted by [`FieldId`].
    pub provenance: Vec<Provenance>,
    /// The non-language `game.json` payload.
    pub game: GameConfig,
    #[serde(skip)]
    lookups: Lookups,
}

/// Name → id indexes, built once at the end of lowering.
#[derive(Debug, Default)]
struct Lookups {
    schemas: FxHashMap<Symbol, SchemaId>,
    types: FxHashMap<Symbol, TypeId>,
    traits: FxHashMap<Symbol, TraitId>,
    enums: FxHashMap<Symbol, EnumId>,
    prepared: std::sync::OnceLock<PreparedRules>,
}

impl Clone for Lookups {
    fn clone(&self) -> Self {
        Self {
            schemas: self.schemas.clone(),
            types: self.types.clone(),
            traits: self.traits.clone(),
            enums: self.enums.clone(),
            prepared: Default::default(),
        }
    }
}

#[derive(Debug)]
struct PreparedRules {
    owner: std::sync::Weak<RulesIr>,
    groups: Vec<Vec<Vec<FieldId>>>,
    schema_queries: Vec<bool>,
    template_kinds: std::sync::Arc<std::collections::BTreeSet<String>>,
}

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

/// One block description: exact fields, ordered patterns and bare-value items.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Schema {
    /// The declared schema name, folded. Every monomorphised instance shares
    /// it; [`Self::arguments`] tells the instances apart.
    pub name: Symbol,
    /// The actual arguments of this instance, empty for a plain schema.
    pub arguments: Box<[Symbol]>,
    /// Folded exact key → its shape overloads, in written order.
    pub exact: FxHashMap<Symbol, Box<[FieldId]>>,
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

/// Display-only documentation for one script's arguments.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ParameterDocs {
    /// Exact parameter name to note.
    Inline(BTreeMap<Symbol, Symbol>),
    /// Exact fields can also supply enum and symbol notes.
    Schema(SchemaId),
}

/// One symbol namespace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TypeInfo {
    /// The type name, folded.
    pub name: Symbol,
    /// Conflict behaviour.
    pub resolution: TypeResolution,
    /// Upper bound on plain decimal identifiers, also enabling numeric identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric_id_max: Option<u32>,
    /// Compare identifiers with their original casing.
    #[serde(default)]
    pub case_sensitive: bool,
    /// A direct scalar definition saves the current scope for later sibling links.
    #[serde(default)]
    pub capture_scope: bool,
    /// Collect direct callers for register inference.
    #[serde(default)]
    pub track_callers: bool,
    /// Named subtypes, in declaration order.
    pub subtypes: Vec<SubtypeInfo>,
    /// Open world: any name may exist.
    pub open: bool,
    /// Names the rules accept without a workspace declaration.
    pub builtin: Box<[Symbol]>,
    /// Notes for known names. These never participate in name resolution.
    /// Ordered for a stable rule fingerprint across bake and reload.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub docs: BTreeMap<Symbol, Symbol>,
    /// Per-script notes. These do not create parameters or constrain arguments.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameter_docs: BTreeMap<Symbol, ParameterDocs>,
    /// Literal prefixes and fallback notes, longest first.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub doc_prefixes: Box<[(Symbol, Symbol)]>,
    /// Original spellings offered only for new definitions. These are never builtins.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub definition_suggestions: Box<[Symbol]>,
    /// Traits implemented for every instance of this type.
    pub trait_impls: Vec<TraitImpl>,
}

impl TypeInfo {
    /// Compare two canonical identifiers in this namespace.
    pub fn same_name(&self, left: &str, right: &str) -> bool {
        left == right || (!self.case_sensitive && left.eq_ignore_ascii_case(right))
    }

    /// Lookup key for a canonical identifier, preserving case when required.
    pub fn name_key<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        if self.case_sensitive || !name.bytes().any(|b| b.is_ascii_uppercase()) {
            name.into()
        } else {
            name.to_ascii_lowercase().into()
        }
    }

    /// Preserve source ranges separately. Only the lookup identity loses leading zeroes.
    pub fn identifier<'a>(&self, spelling: &'a str) -> std::borrow::Cow<'a, str> {
        Self::canonical_identifier(self.numeric_id_max, spelling)
    }

    pub(crate) fn canonical_identifier(
        numeric_id_max: Option<u32>,
        spelling: &str,
    ) -> std::borrow::Cow<'_, str> {
        use std::borrow::Cow;
        if numeric_id_max.is_none() {
            return Cow::Borrowed(spelling);
        }
        let (namespace, number) = spelling
            .split_once('.')
            .map_or((None, spelling), |(namespace, number)| {
                (Some(namespace), number)
            });
        let digits = number.strip_prefix('+').unwrap_or(number);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Cow::Borrowed(spelling);
        }
        let trimmed = digits.trim_start_matches('0');
        let normalized = if trimmed.is_empty() { "0" } else { trimmed };
        if normalized == number {
            Cow::Borrowed(spelling)
        } else if let Some(namespace) = namespace {
            Cow::Owned(format!("{namespace}.{normalized}"))
        } else {
            Cow::Borrowed(normalized)
        }
    }
}

/// The conflict behaviour of a symbol type.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TypeResolution {
    /// Later definitions shadow earlier ones.
    Replace,
    /// A duplicate identifier cannot replace the first registered definition.
    First,
    /// Structurally repeated keys stay independent (the default).
    Independent,
}

/// One named subtype.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubtypeInfo {
    /// The subtype name, folded.
    pub name: Symbol,
}

/// One trait implementation and its arguments.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraitImpl {
    /// The implemented trait.
    pub trait_id: TraitId,
    /// Arguments, sorted by argument name.
    pub arguments: Vec<(Symbol, TraitArgument)>,
}

/// One trait-implementation argument.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TraitArgument {
    /// A plain argument value (`Template`'s body schema name).
    Text(Symbol),
    /// One localisation or sprite binding contributed by the impl.
    Binding(Binding),
}

/// One trait binding: how a bound symbol's key or name is derived from an
/// instance name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    /// Affix removed before the instance name is substituted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip_prefix: Option<Symbol>,
    /// Localisation-key template; `$` is the instance name.
    pub loc: Option<Symbol>,
    /// Alternate localisation-key template for previews without primary text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_fallback: Option<Symbol>,
    /// Sprite-name template; `$` is the instance name.
    pub sprite: Option<Symbol>,
    /// Whether the bound symbol must resolve.
    pub required: bool,
}

impl Binding {
    /// Expand a binding with the same affix rules for indexing and presentation.
    pub fn expand(&self, strings: &Interner, template: Symbol, instance: &str) -> String {
        let name = self
            .strip_prefix
            .and_then(|prefix| {
                let prefix = strings.resolve(prefix);
                instance
                    .get(..prefix.len())
                    .filter(|head| head.eq_ignore_ascii_case(prefix))
                    .map(|_| &instance[prefix.len()..])
            })
            .unwrap_or(instance);
        expand_key_template(strings.resolve(template), name)
    }
}

/// Substitute the exact or uppercase name without re-expanding the replacement text.
pub fn expand_key_template(template: &str, name: &str) -> String {
    let mut result = String::with_capacity(template.len() + name.len());
    let mut rest = template;
    while let Some((literal, tail)) = rest.split_once('$') {
        result.push_str(literal);
        if let Some(after) = tail.strip_prefix("{upper}") {
            result.push_str(&name.to_ascii_uppercase());
            rest = after;
        } else {
            result.push_str(name);
            rest = tail;
        }
    }
    result.push_str(rest);
    result
}

/// One trait definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraitInfo {
    /// The trait name, folded.
    pub name: Symbol,
}

/// Shared numeric test for rule queries and HIR's non-reference fast path.
/// Decimal mode mirrors readers which reject exponents, a leading plus,
/// or an omitted integral part before conversion.
#[must_use]
pub fn float_matches(value: &str, decimal: bool, min: Option<f64>, max: Option<f64>) -> bool {
    if decimal {
        let unsigned = value.strip_prefix('-').unwrap_or(value);
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return false;
        }
    }
    value.parse::<f64>().is_ok_and(|n| {
        n.is_finite() && min.is_none_or(|bound| n >= bound) && max.is_none_or(|bound| n <= bound)
    })
}

/// One enum.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnumInfo {
    /// Match enum values using the exact spelling supplied by the rule.
    #[serde(default)]
    pub case_sensitive: bool,
    /// Documentation for specific enum members, under the enum's comparison policy.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub docs: BTreeMap<Symbol, Symbol>,
    /// Label and localisation-key template pairs for member previews.
    #[serde(default, skip_serializing_if = "<[_]>::is_empty")]
    pub localisation: Box<[(Symbol, Symbol)]>,
    /// The enum name, folded.
    pub name: Symbol,
    /// Rows, sorted by row name.
    pub rows: Box<[EnumRow]>,
}

impl EnumInfo {
    /// The index of a row by name.
    #[must_use]
    pub fn row(&self, name: Symbol) -> Option<usize> {
        self.rows.iter().position(|row| row.name == name)
    }
}

/// One literal member of an enum.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnumRow {
    /// The row name, folded.
    pub name: Symbol,
    /// The authored spelling offered by completion and documentation.
    pub spelling: Symbol,
}

/// The scope model.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScopeModel {
    /// In key position, require one link or one unchained register.
    #[serde(default)]
    pub single_link_keys: bool,
    /// Scope type names; `any` is not listed.
    pub types: Box<[Symbol]>,
    /// Registers.
    pub registers: Box<[RegisterInfo]>,
    /// Links, including templates.
    pub links: Box<[LinkInfo]>,
    /// Compatibility overrides.
    pub compat: Box<[(Symbol, Symbol)]>,
}

impl ScopeModel {
    /// Resolves a declared register spelling or chain, returning a one-based depth.
    #[must_use]
    pub fn register(&self, strings: &Interner, name: &str) -> Option<(&RegisterInfo, usize)> {
        self.registers.iter().find_map(|register| {
            let base = strings.resolve(register.name);
            if name.eq_ignore_ascii_case(base) {
                return Some((register, 1));
            }
            if !register.chain {
                return None;
            }
            if let Some(separator) = register.chain_separator {
                let mut rest = name;
                let mut depth = 0;
                while !base.is_empty()
                    && rest
                        .get(..base.len())
                        .is_some_and(|part| part.eq_ignore_ascii_case(base))
                {
                    depth += 1;
                    rest = &rest[base.len()..];
                    if rest.is_empty() {
                        return (depth > 1).then_some((register, depth));
                    }
                    rest = rest.strip_prefix(strings.resolve(separator))?;
                }
                return None;
            }
            let mut base_bytes = base.bytes().filter(|byte| *byte != b'_');
            let first = base_bytes.next()?;
            let mut name_bytes = name.bytes().filter(|byte| *byte != b'_');
            if !name_bytes.next()?.eq_ignore_ascii_case(&first) {
                return None;
            }
            let base_len = 1 + base_bytes.count();
            let name_len = 1 + name_bytes.count();
            (name_len.is_multiple_of(base_len)
                && name
                    .bytes()
                    .filter(|byte| *byte != b'_')
                    .zip(base.bytes().filter(|byte| *byte != b'_').cycle())
                    .all(|(actual, expected)| actual.eq_ignore_ascii_case(&expected)))
            .then_some((register, name_len / base_len))
        })
    }

    /// Whether `name` is a declared scope type or the reserved `any`.
    #[must_use]
    pub fn is_known_scope(&self, strings: &Interner, name: Symbol) -> bool {
        strings.resolve(name) == "any" || self.types.contains(&name)
    }

    /// The first link whose template matches `key` exactly, when the key is a
    /// plain (hole-free) link name.
    #[must_use]
    pub fn link(&self, strings: &Interner, key: Symbol) -> Option<&LinkInfo> {
        let spelling = strings.resolve(key);
        self.links.iter().find(|link| {
            link.pattern.len() == 1
                && match link.pattern[0] {
                    PatternPart::Text(text) => strings.resolve(text).eq_ignore_ascii_case(spelling),
                    PatternPart::Hole(_) => false,
                }
        })
    }
}

/// One scope register.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegisterInfo {
    /// The register name, folded.
    pub name: Symbol,
    /// Game-independent scope slot selected by this spelling.
    pub role: crate::source::RegisterRole,
    /// Whether the register chains (`prev_prev`, `fromfrom`, …).
    pub chain: bool,
    /// Exact join spelling, if specified by the rule pack.
    pub chain_separator: Option<Symbol>,
}

/// One scope link.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkInfo {
    /// Only scalar operands may use this spelling.
    #[serde(default)]
    pub value_only: bool,
    /// The declared key text (template text), verbatim.
    pub name: Symbol,
    /// The key template.
    pub pattern: Box<[PatternPart]>,
    /// Scopes the link may start from.
    pub from: Box<[ScopeRef]>,
    /// The scope the link lands in.
    pub to: ScopeRef,
}

impl LinkInfo {
    /// Whether the link key carries holes.
    #[must_use]
    pub fn is_template(&self) -> bool {
        self.pattern
            .iter()
            .any(|part| matches!(part, PatternPart::Hole(_)))
    }
}

/// One end of a scope link: a concrete scope type, or `any`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ScopeRef {
    /// The reserved `any`.
    Any,
    /// A declared scope type.
    Type(Symbol),
}

impl ScopeRef {
    /// The named type, when this end is not `any`.
    #[must_use]
    pub const fn type_name(self) -> Option<Symbol> {
        match self {
            Self::Any => None,
            Self::Type(name) => Some(name),
        }
    }
}

/// Where one compiled field came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    /// The field.
    pub field: FieldId,
    /// The source file name in the loaded rule bundle.
    pub file: Symbol,
    /// The JSON pointer of the field specification.
    pub pointer: Symbol,
}

/// The non-language part of `game.json`.
///
/// Rule structure moved into the language (schemas, types, enums, scopes);
/// what remains is installation and presentation configuration, which stays
/// the [`GameProfile`] the composition root already selects.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GameConfig {
    /// Installation recognition, scan layout, source encoding, fallback keys, and hover cards.
    pub profile: GameProfile,
}

impl GameConfig {
    /// The game identity this configuration selects.
    #[must_use]
    pub fn game_id(&self) -> &str {
        &self.profile.game_id
    }

    /// Keys that are always considered known.
    #[must_use]
    pub fn fallback_keys(&self) -> &[String] {
        &self.profile.fallback_keys
    }
}

/// A typed local save and an optional, directly witnessed handoff to a named
/// definition. The receiver is (type name, canonical identifier).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScopeCapture {
    /// Concrete current scope at the save.
    pub scope: String,
    /// Optional direct handoff (type name, canonical identifier).
    pub receiver: Option<(String, String)>,
}

/// Source of the ROOT copied into an explicitly dispatched definition's FROM.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum CallerRoot {
    /// A list, an implicit call or an unresolved sender cannot prove a type.
    Unknown,
    /// Concrete sender ROOT, independent of the current scope at dispatch.
    Known(String),
    /// A scripted body runs with the ROOT of its own callers.
    Template(String, String),
}

/// One call or potentially conflicting reference to a tracked type.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct ScopeDispatch {
    /// The target type and its canonical name.
    pub target: (String, String),
    /// Required target subtype, if any.
    pub subtype: Option<String>,
    /// Known or deferred sender ROOT.
    pub root: CallerRoot,
}

impl ScopeDispatch {
    /// Estimated size of one retained call and its strings.
    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + self.target.0.len()
            + self.target.1.len()
            + self.subtype.as_ref().map_or(0, String::len)
            + match &self.root {
                CallerRoot::Unknown => 0,
                CallerRoot::Known(root) => root.len(),
                CallerRoot::Template(kind, name) => kind.len() + name.len(),
            }
    }
}

/// Workspace facts the IR cannot decide alone.
///
/// A `ref<…>` matcher may name a symbol that only the
/// workspace index knows, so the IR asks for it instead of guessing.
pub trait SymbolFacts {
    /// Visible dispatches. Missing information must never imply a unique caller.
    fn scope_dispatches(&self, _ty: TypeId, _name: &str) -> Option<Vec<ScopeDispatch>> {
        None
    }

    /// All visible saves of a literal symbol. An empty list proves absence,
    /// while missing evidence or even one untyped write returns `None`.
    fn scope_captures(&self, _ty: TypeId, _name: &str) -> Option<Vec<ScopeCapture>> {
        None
    }

    /// A dependency-validated memo that may outlive this fact view. Consumers
    /// must validate and replay every recorded read before reusing its values.
    fn shared_template_memo(&self) -> Option<std::sync::Arc<crate::template::TemplateMemo>> {
        None
    }
    /// The same immutable answers without dependency recording, for speculative
    /// cache validation. A successful hit must replay its reads through `self`.
    fn untracked_view(&self) -> Option<&dyn SymbolFacts> {
        None
    }
    /// False when a related discovery transaction has not committed stable facts.
    fn facts_complete(&self) -> bool {
        true
    }
    /// Asset visibility in the immutable view. None means the capability is unavailable.
    fn asset_member(&self, _category: &str, _name: &str) -> Option<bool> {
        None
    }
    /// Memoization within this immutable fact view; returning None disables cross-query reuse.
    fn template_memo(&self) -> Option<std::sync::Arc<crate::template::TemplateMemo>> {
        None
    }
    /// Whether a uniquely active Template can be invoked without arguments.
    /// None means unavailable or incomplete analysis, never an implicit approval.
    /// Implementations must stop when the shared query checkpoint returns true.
    fn template_accepts_no_arguments(
        &self,
        _type_id: TypeId,
        _name: &str,
        _checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        None
    }
    /// Source-ranged body of a uniquely active named Template.
    /// Missing or ambiguous definitions grant no payload interpretation.
    fn template(
        &self,
        type_id: TypeId,
        name: &str,
    ) -> Option<std::sync::Arc<crate::template::Template>> {
        let _ = (type_id, name);
        None
    }

    /// Whether `name` is a known member of `type_id`.
    fn type_member(&self, type_id: TypeId, name: &str) -> bool {
        let _ = (type_id, name);
        false
    }

    /// Whether this instance carries a particular declared subtype.
    /// A missing subtype fact is conservative: membership alone grants none.
    fn type_subtype_member(&self, type_id: TypeId, subtype: Symbol, name: &str) -> bool {
        let _ = (type_id, subtype, name);
        false
    }
}

/// Facts that know no workspace symbols.
///
/// Symbol-typed matchers then match nothing; consumers with a workspace index
/// pass their own [`SymbolFacts`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSymbolFacts;

impl SymbolFacts for NoSymbolFacts {}

/// The subtypes holding for one instance.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubtypeSet {
    entries: Vec<(TypeId, Symbol)>,
}

impl SubtypeSet {
    /// Adds one subtype, ignoring duplicates.
    pub fn insert(&mut self, type_id: TypeId, subtype: Symbol) {
        if !self.entries.contains(&(type_id, subtype)) {
            self.entries.push((type_id, subtype));
        }
    }

    /// Whether this exact `(type, subtype)` entry holds.
    #[must_use]
    pub fn contains(&self, type_id: TypeId, subtype: Symbol) -> bool {
        self.entries.contains(&(type_id, subtype))
    }

    /// Whether no subtype holds.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The number of holding subtypes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Iterates the holding `(type, subtype)` pairs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (TypeId, Symbol)> + '_ {
        self.entries.iter().copied()
    }
}

/// The fields a `(schema, key, shape)` lookup can match.
///
/// Exact-key overloads of the requested shape come first in written order,
/// then the schema's patterns in written order (§3.2).
pub struct Candidates<'ir> {
    ir: &'ir RulesIr,
    exact: std::slice::Iter<'ir, FieldId>,
    patterns: std::slice::Iter<'ir, FieldId>,
    shape: Option<Shape>,
}

impl Iterator for Candidates<'_> {
    type Item = FieldId;

    fn next(&mut self) -> Option<FieldId> {
        for id in self.exact.by_ref() {
            if self
                .shape
                .is_none_or(|shape| self.ir.shape(*id) == Some(shape))
            {
                return Some(*id);
            }
        }
        for id in self.patterns.by_ref() {
            if self
                .shape
                .is_none_or(|shape| self.ir.shape(*id) == Some(shape))
            {
                return Some(*id);
            }
        }
        None
    }
}

impl fmt::Debug for Candidates<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Candidates").finish_non_exhaustive()
    }
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_debug(hasher: &mut Sha256, value: &impl fmt::Debug) {
    hash_bytes(hasher, format!("{value:?}").as_bytes());
}

impl RulesIr {
    /// Canonical identity of an immutable shared arena. Weak references ensure
    /// `Arc::get_mut`/`make_mut` cannot mutate a memoized allocation in place.
    /// Compiler-owned mutable arenas continue to use `rule_hash` directly.
    #[must_use]
    pub fn shared_rule_hash(ir: &std::sync::Arc<Self>) -> crate::RuleHash {
        Self::prepare_shared(ir, None)
    }

    /// Decode a trusted, embedded arena with the canonical identity computed
    /// by the same build script. External payloads must use `from_baked`.
    ///
    /// # Errors
    /// Returns a decoding error if the embedded arena is malformed.
    pub fn from_embedded(
        bytes: &'static [u8],
        identity: crate::RuleHash,
    ) -> Result<std::sync::Arc<Self>, serde_json::Error> {
        let ir = std::sync::Arc::new(Self::from_baked(bytes)?);
        Self::prepare_shared(&ir, Some(identity));
        Ok(ir)
    }

    fn prepare_shared(
        ir: &std::sync::Arc<Self>,
        identity: Option<crate::RuleHash>,
    ) -> crate::RuleHash {
        ir.lookups.prepared.get_or_init(|| {
            let groups = ir
                .schemas
                .iter()
                .map(|schema| {
                    let mut groups = std::collections::BTreeMap::<usize, Vec<FieldId>>::new();
                    for id in schema
                        .exact
                        .values()
                        .flatten()
                        .chain(schema.patterns.iter())
                        .copied()
                    {
                        groups.entry(ir.field(id).key.index()).or_default().push(id);
                    }
                    groups
                        .into_values()
                        .filter_map(|mut ids| {
                            ids.sort_unstable();
                            ids.dedup();
                            ids.iter()
                                .any(|id| {
                                    let card = ir.field(*id).card;
                                    card.min > 0 || card.max.is_some()
                                })
                                .then_some(ids)
                        })
                        .collect()
                })
                .collect();
            PreparedRules {
                owner: std::sync::Arc::downgrade(ir),
                schema_queries: ir.schemas.iter().map(|schema| {
                    schema.items.is_some_and(|matcher|ir.matcher_uses_query(matcher))
                        || schema.exact.values().flatten().chain(schema.patterns.iter()).any(|id| {
                            let field=ir.field(*id);
                            field.scope.as_ref().is_some_and(|scope| scope.set_by_bool.is_some())
                                || ir.matcher_uses_query(field.key) || matches!(field.value,FieldValue::Scalar(matcher) if ir.matcher_uses_query(matcher))
                        })
                }).collect(),
                groups,
                template_kinds: std::sync::Arc::new(ir.trait_by_name("Template").map_or_else(Default::default, |template| {
                    ir.types.iter().filter(|ty| ty.trait_impls.iter().any(|implementation| implementation.trait_id == template))
                        .map(|ty| ir.strings().resolve(ty.name).to_ascii_lowercase()).collect()
                })),
            }
        });
        type Entry = (std::sync::Weak<RulesIr>, crate::RuleHash);
        static IDENTITIES: std::sync::Mutex<Vec<Entry>> = std::sync::Mutex::new(Vec::new());
        let mut identities = IDENTITIES.lock().expect("rules identity lock poisoned");
        identities.retain(|(owner, _)| owner.strong_count() > 0);
        let owner = std::sync::Arc::downgrade(ir);
        if let Some((_, hash)) = identities
            .iter()
            .find(|(cached, _)| std::sync::Weak::ptr_eq(cached, &owner))
        {
            return *hash;
        }
        let hash = identity.unwrap_or_else(|| ir.rule_hash());
        if identities.len() >= 8 {
            identities.remove(0);
        }
        identities.push((owner, hash));
        hash
    }

    /// Shared constraints are valid only in the allocation frozen by
    /// `shared_rule_hash`. Clones and weak-dissociating `Arc::make_mut` calls
    /// must use current mutable fields instead of an old prepared plan.
    #[must_use]
    pub fn constrained_field_families(&self, schema: SchemaId) -> Option<&[Vec<FieldId>]> {
        let prepared = self.lookups.prepared.get()?;
        (std::ptr::eq(prepared.owner.as_ptr(), self) && prepared.owner.strong_count() > 0)
            .then(|| prepared.groups.get(schema.index()).map(Vec::as_slice))
            .flatten()
    }

    /// Whether selecting a direct field or list item can inspect siblings.
    /// A mutable or cloned arena must compute this from its current fields.
    #[must_use]
    pub fn prepared_schema_queries(&self, schema: SchemaId) -> Option<bool> {
        let prepared = self.lookups.prepared.get()?;
        (std::ptr::eq(prepared.owner.as_ptr(), self) && prepared.owner.strong_count() > 0)
            .then(|| prepared.schema_queries.get(schema.index()).copied())
            .flatten()
    }
    fn matcher_uses_query(&self, matcher: MatcherId) -> bool {
        match self.matcher(matcher) {
            Matcher::Query(_) => true,
            Matcher::Union(parts) => parts.iter().any(|id| self.matcher_uses_query(*id)),
            Matcher::Pattern(parts) => parts
                .iter()
                .any(|part| matches!(part,PatternPart::Hole(id) if self.matcher_uses_query(*id))),
            _ => false,
        }
    }

    /// Template kind names prepared in the same immutable arena as constraints.
    #[must_use]
    pub fn prepared_template_kinds(
        &self,
    ) -> Option<std::sync::Arc<std::collections::BTreeSet<String>>> {
        let prepared = self.lookups.prepared.get()?;
        (std::ptr::eq(prepared.owner.as_ptr(), self) && prepared.owner.strong_count() > 0)
            .then(|| prepared.template_kinds.clone())
    }

    /// Returns a stable SHA-256 fingerprint of the compiled rules-v2 content.
    ///
    /// Arena order is preserved where it is semantically observable. The
    /// schema exact-key lookup map is sorted by resolved key because its hash
    /// iteration order is an implementation detail. The digest includes the
    /// interned text table and game profile, so an empty IR and any populated
    /// IR have distinct identities and strings cannot alias by symbol index.
    /// Arena fields remain publicly mutable for compiler tooling, so this
    /// method computes the digest from the current content on each call.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        self.rule_hash().to_hex()
    }

    /// The canonical identity shared by the runtime catalog and index caches.
    #[must_use]
    pub fn rule_hash(&self) -> crate::RuleHash {
        let mut hasher = Sha256::new();
        hasher.update(b"paradoxcode/rules-v2-ir/v1\0");
        hash_debug(&mut hasher, &self.game_id);
        for (symbol, text) in self.strings.iter() {
            hash_debug(&mut hasher, &(symbol, text));
        }
        hash_debug(&mut hasher, &self.files);
        hash_debug(&mut hasher, &self.fields);
        hash_debug(&mut hasher, &self.matchers);
        hash_debug(&mut hasher, &self.types);
        hash_debug(&mut hasher, &self.traits);
        hash_debug(&mut hasher, &self.enums);
        hash_debug(&mut hasher, &self.scopes);
        hash_debug(&mut hasher, &self.provenance);
        for schema in &self.schemas {
            hash_debug(&mut hasher, &schema.name);
            hash_debug(&mut hasher, &schema.arguments);
            let mut exact = schema
                .exact
                .iter()
                .map(|(key, fields)| (self.strings.resolve(*key), fields))
                .collect::<Vec<_>>();
            exact.sort_by(|left, right| left.0.cmp(right.0));
            hash_debug(&mut hasher, &exact);
            if !schema.unmatched_key_docs.is_empty() {
                hash_debug(&mut hasher, &schema.unmatched_key_docs);
            }
            hash_debug(&mut hasher, &schema.patterns);
            hash_debug(&mut hasher, &schema.items);
            hash_debug(&mut hasher, &schema.forms);
            // An absent reader has no serialized state. Preserve the identity of
            // older rules that do not opt in to block execution semantics.
            if let Some(reader) = &schema.reader {
                hash_debug(&mut hasher, reader);
            }
            hash_debug(&mut hasher, &schema.open);
        }
        let profile =
            serde_json::to_vec(&self.game.profile).expect("game profiles are serializable");
        hash_bytes(&mut hasher, &profile);
        crate::RuleHash::from_bytes(hasher.finalize().into())
    }

    /// Assembles a rule set from already-lowered parts and builds its name
    /// indexes.
    ///
    /// `crate::lower` is the only caller: the parts are validated while they
    /// are lowered, not here, so an arbitrary set of parts would produce an
    /// arena whose ids do not mean what they claim.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        game_id: Symbol,
        files: Vec<FileRule>,
        schemas: Vec<Schema>,
        fields: Vec<Field>,
        matchers: Vec<Matcher>,
        types: Vec<TypeInfo>,
        traits: Vec<TraitInfo>,
        enums: Vec<EnumInfo>,
        scopes: ScopeModel,
        strings: Interner,
        mut provenance: Vec<Provenance>,
        game: GameConfig,
    ) -> Self {
        provenance.sort_by_key(|entry| entry.field);
        // A declared schema name may have several monomorphised instances; the
        // name index keeps the first, then prefers the argument-free instance,
        // which is the one a name (rather than a call site) means.
        let mut schema_lookup: FxHashMap<Symbol, SchemaId> = FxHashMap::default();
        for (index, schema) in schemas.iter().enumerate() {
            schema_lookup
                .entry(schema.name)
                .or_insert(SchemaId(index as u32));
        }
        for (index, schema) in schemas.iter().enumerate() {
            if schema.arguments.is_empty() {
                schema_lookup.insert(schema.name, SchemaId(index as u32));
            }
        }
        let lookups = Lookups {
            prepared: Default::default(),
            schemas: schema_lookup,
            types: types
                .iter()
                .enumerate()
                .map(|(index, info)| (info.name, TypeId(index as u32)))
                .collect(),
            traits: traits
                .iter()
                .enumerate()
                .map(|(index, info)| (info.name, TraitId(index as u32)))
                .collect(),
            enums: enums
                .iter()
                .enumerate()
                .map(|(index, info)| (info.name, EnumId(index as u32)))
                .collect(),
        };
        Self {
            game_id,
            files,
            schemas,
            fields,
            matchers,
            types,
            traits,
            enums,
            scopes,
            strings,
            provenance,
            game,
            lookups,
        }
    }

    /// Decodes a trusted compiler-produced arena and restores its lookup indexes.
    ///
    /// # Errors
    /// Returns an error if the embedded payload is not valid compiled JSON.
    pub fn from_baked(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        let mut ir: Self = serde_json::from_slice(bytes)?;
        ir.strings.index = ir
            .strings
            .strings
            .iter()
            .enumerate()
            .map(|(index, text)| (text.clone(), Symbol(index as u32)))
            .collect();
        Ok(Self::new(
            ir.game_id,
            ir.files,
            ir.schemas,
            ir.fields,
            ir.matchers,
            ir.types,
            ir.traits,
            ir.enums,
            ir.scopes,
            ir.strings,
            ir.provenance,
            ir.game,
        ))
    }

    /// An empty rule set: the state a host starts in before a bundle is
    /// installed. Every arena is empty, so a lookup finds nothing rather than
    /// panicking.
    #[must_use]
    pub fn empty() -> Self {
        let mut strings = Interner::default();
        let game_id = strings.intern_folded("");
        Self::new(
            game_id,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            ScopeModel::default(),
            strings,
            Vec::new(),
            GameConfig::default(),
        )
    }

    /// The game identity this rule set was compiled for.
    #[must_use]
    pub fn game_id(&self) -> &str {
        self.strings.resolve(self.game_id)
    }

    /// The interner behind every symbol in this rule set.
    #[must_use]
    pub const fn strings(&self) -> &Interner {
        &self.strings
    }

    /// One schema by id.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn schema(&self, id: SchemaId) -> &Schema {
        &self.schemas[id.index()]
    }

    /// One field by id.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn field(&self, id: FieldId) -> &Field {
        &self.fields[id.index()]
    }

    /// One matcher by id.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn matcher(&self, id: MatcherId) -> &Matcher {
        &self.matchers[id.index()]
    }

    /// The schema declared under `name`, if any.
    ///
    /// Matches case-insensitively and prefers the argument-free instance of a
    /// parameterised schema; use [`Self::schema_instances`] to reach every
    /// monomorphised instance.
    #[must_use]
    pub fn schema_by_name(&self, name: &str) -> Option<SchemaId> {
        let symbol = self.strings.lookup_folded(name)?;
        self.lookups.schemas.get(&symbol).copied()
    }

    /// Every monomorphised instance declared under `name`, in creation order.
    pub fn schema_instances(&self, name: &str) -> impl Iterator<Item = SchemaId> + '_ {
        let symbol = self.strings.lookup_folded(name);
        self.schemas
            .iter()
            .enumerate()
            .filter(move |(_, schema)| Some(schema.name) == symbol)
            .map(|(index, _)| SchemaId(index as u32))
    }

    /// The type declared under `name`, if any.
    #[must_use]
    pub fn type_by_name(&self, name: &str) -> Option<TypeId> {
        self.strings
            .lookup_folded(name)
            .and_then(|symbol| self.lookups.types.get(&symbol).copied())
    }

    /// Expands an unconditional Localised template binding for one instance.
    #[must_use]
    pub fn localisation_template_key(
        &self,
        type_name: &str,
        binding_name: &str,
        instance: &str,
    ) -> Option<String> {
        let ty = self.type_info(self.type_by_name(type_name)?);
        let localised = self.trait_by_name("Localised")?;
        let implementation = ty
            .trait_impls
            .iter()
            .find(|implementation| implementation.trait_id == localised)?;
        implementation
            .arguments
            .iter()
            .find_map(|(name, argument)| {
                if !self
                    .strings
                    .resolve(*name)
                    .eq_ignore_ascii_case(binding_name)
                {
                    return None;
                }
                match argument {
                    TraitArgument::Binding(binding) => binding
                        .loc
                        .map(|template| binding.expand(&self.strings, template, instance)),
                    _ => None,
                }
            })
    }

    /// The trait declared under `name`, if any.
    #[must_use]
    pub fn trait_by_name(&self, name: &str) -> Option<TraitId> {
        self.strings
            .lookup_folded(name)
            .and_then(|symbol| self.lookups.traits.get(&symbol).copied())
    }

    /// The enum declared under `name`, if any.
    #[must_use]
    pub fn enum_by_name(&self, name: &str) -> Option<EnumId> {
        self.strings
            .lookup_folded(name)
            .and_then(|symbol| self.lookups.enums.get(&symbol).copied())
    }

    /// One type's information.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn type_info(&self, id: TypeId) -> &TypeInfo {
        &self.types[id.index()]
    }

    /// One trait's information.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn trait_info(&self, id: TraitId) -> &TraitInfo {
        &self.traits[id.index()]
    }

    /// One enum's information.
    ///
    /// # Panics
    ///
    /// Panics when the id does not belong to this rule set.
    #[must_use]
    pub fn enum_info(&self, id: EnumId) -> &EnumInfo {
        &self.enums[id.index()]
    }

    /// The origin of one compiled field, when it has one.
    #[must_use]
    pub fn provenance_of(&self, field: FieldId) -> Option<&Provenance> {
        self.provenance
            .binary_search_by_key(&field, |entry| entry.field)
            .ok()
            .map(|index| &self.provenance[index])
    }

    /// The file rule selecting `path`, if any, with the rule's index.
    ///
    /// The most specific matcher wins; equally specific matchers resolve to the
    /// last rule in entry-name order, mirroring the legacy catalog scan.
    #[must_use]
    pub fn file_rule(&self, path: &LogicalPath) -> Option<(usize, &FileRule)> {
        self.files
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matcher.matches(path))
            .max_by_key(|(_, rule)| rule.matcher.specificity())
    }

    /// The root schema of the document at `path`, for roots that are schemas.
    #[must_use]
    pub fn root_schema(&self, path: &LogicalPath) -> Option<SchemaId> {
        match self.file_rule(path)?.1.root {
            RootRule::Schema(schema) => Some(schema),
            RootRule::Instance { .. } | RootRule::Opaque => None,
        }
    }

    /// What the document root at `path` holds.
    #[must_use]
    pub fn root_rule(&self, path: &LogicalPath) -> Option<&RootRule> {
        Some(&self.file_rule(path)?.1.root)
    }

    /// The shape of a field's value, for §3.2 dispatch.
    ///
    /// Quoted text remains scalar; only Template consumers interpret its content.
    #[must_use]
    pub fn shape(&self, field: FieldId) -> Option<Shape> {
        match self.field(field).value {
            FieldValue::Scalar(matcher) => self.matcher_shape(matcher),
            FieldValue::Block(_) | FieldValue::SelfBlock => Some(Shape::Block),
        }
    }

    fn matcher_shape(&self, matcher: MatcherId) -> Option<Shape> {
        match self.matcher(matcher) {
            Matcher::Union(alternatives) => {
                let mut shape = None;
                for alternative in alternatives {
                    let candidate = self.matcher_shape(*alternative)?;
                    match shape {
                        None => shape = Some(candidate),
                        Some(existing) if existing == candidate => {}
                        Some(_) => return None,
                    }
                }
                shape.or(Some(Shape::Scalar))
            }
            _ => Some(Shape::Scalar),
        }
    }

    /// Looks up a key in a schema: exact overloads of `shape` in written
    /// order, then the schema's patterns in written order.
    #[must_use]
    pub fn lookup(&self, schema: SchemaId, key: &str, shape: Shape) -> Candidates<'_> {
        let mut candidates = self.lookup_key(schema, key);
        candidates.shape = Some(shape);
        candidates
    }

    /// Exact dispatch entries only, with the ordinary shape filter.
    #[must_use]
    pub fn lookup_exact(&self, schema: SchemaId, key: &str, shape: Shape) -> Candidates<'_> {
        let mut candidates = self.lookup(schema, key, shape);
        candidates.patterns = [].iter();
        candidates
    }

    /// Exact overloads for this key followed by patterns, regardless of value
    /// shape. Unrelated exact literals cannot match and need no scalar search.
    #[must_use]
    pub fn lookup_key(&self, schema: SchemaId, key: &str) -> Candidates<'_> {
        let schema = self.schema(schema);
        let exact = self
            .strings
            .lookup_folded(key)
            .and_then(|symbol| schema.exact.get(&symbol))
            .map_or(&[][..], |fields| fields.as_ref());
        Candidates {
            ir: self,
            exact: exact.iter(),
            patterns: schema.patterns.iter(),
            shape: None,
        }
    }

    /// The schema a block-valued field lowers to, resolving `self` against the
    /// schema the field was matched in.
    #[must_use]
    pub fn child(&self, field: FieldId, current: SchemaId) -> Option<SchemaId> {
        match self.field(field).value {
            FieldValue::Block(schema) => Some(schema),
            FieldValue::SelfBlock => Some(current),
            FieldValue::Scalar(_) => None,
        }
    }

    /// All fields of a schema, deterministically
    /// ordered by [`FieldId`] — the completion surface.
    #[must_use]
    pub fn fields(&self, schema: SchemaId) -> Vec<FieldId> {
        let schema = self.schema(schema);
        let mut ids = Vec::with_capacity(schema.exact.len() + schema.patterns.len());
        for overloads in schema.exact.values() {
            ids.extend(overloads.iter().copied());
        }
        ids.extend(schema.patterns.iter().copied());
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Whether a scalar value matches a matcher.
    ///
    /// Decidable from the IR alone except for symbol-typed matchers, which
    /// delegate to `facts`.
    #[must_use]
    pub fn scalar_matches(
        &self,
        matcher: MatcherId,
        value: &str,
        facts: &impl SymbolFacts,
    ) -> bool {
        self.scalar_outcome(matcher, value, facts) == Some(true)
    }

    /// Three-valued matching: unfinished searches and missing unstable facts are unknown.
    pub fn scalar_outcome(
        &self,
        matcher: MatcherId,
        value: &str,
        facts: &impl SymbolFacts,
    ) -> Option<bool> {
        self.scalar_outcome_with_context(matcher, value, facts, &())
    }

    /// Context-aware scalar evaluation, including dependent schema projections.
    pub fn scalar_outcome_with_context(
        &self,
        matcher: MatcherId,
        value: &str,
        facts: &impl SymbolFacts,
        context: &impl crate::query::QueryContext,
    ) -> Option<bool> {
        let mut no_cancel = || false;
        let mut budget = crate::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
        crate::pattern::evaluate_with_context(
            self,
            matcher,
            value,
            &mut budget,
            &crate::query::QueryContextWithFacts::new(self, facts, context),
            &mut |id, text| self.scalar_primitive_outcome(id, text, facts),
        )
    }

    pub(crate) fn scalar_primitive_outcome(
        &self,
        id: MatcherId,
        text: &str,
        facts: &impl SymbolFacts,
    ) -> Option<bool> {
        let result = self.scalar_primitive(id, text, facts);
        if !result
            && !facts.facts_complete()
            && matches!(self.matcher(id), Matcher::Ref(_) | Matcher::Def { .. })
        {
            None
        } else {
            Some(result)
        }
    }

    fn scalar_primitive(&self, matcher: MatcherId, value: &str, facts: &impl SymbolFacts) -> bool {
        match self.matcher(matcher) {
            Matcher::Scalar | Matcher::Opaque | Matcher::Loc | Matcher::Path(_) | Matcher::Link => {
                !value.is_empty()
            }
            Matcher::Literal(text) => self.strings.resolve(*text).eq_ignore_ascii_case(value),
            Matcher::Pattern(_) | Matcher::Union(_) | Matcher::Query(_) => {
                unreachable!("container matchers use bounded search")
            }
            Matcher::Int { min, max } => int_matches(value, *min, *max),
            Matcher::Float { decimal, min, max } => float_matches(value, *decimal, *min, *max),
            Matcher::Bool => {
                let folded = value.to_ascii_lowercase();
                folded == "yes" || folded == "no"
            }
            Matcher::Date => is_eu4_date(value),
            Matcher::Ref(target) => match target {
                RefTarget::Type {
                    type_id,
                    subtype,
                    strip_prefix,
                } => {
                    let restored;
                    let name = if let Some(prefix) = strip_prefix {
                        restored = format!("{}{value}", self.strings.resolve(*prefix));
                        restored.as_str()
                    } else {
                        value
                    };
                    let name = self.type_info(*type_id).identifier(name);
                    subtype.map_or_else(
                        || facts.type_member(*type_id, &name),
                        |subtype| facts.type_subtype_member(*type_id, subtype, &name),
                    )
                }
            },
            Matcher::Def { type_id, .. } => facts.type_member(*type_id, value),
            Matcher::Enum { id } => self.enum_contains(*id, value),
            Matcher::Scope(scope) => self.scope_matches(*scope, value),
            Matcher::ScopedEnum { scope, id } => {
                self.enum_contains(*id, value) && self.scope_matches(*scope, value)
            }
        }
    }

    /// Whether `value` is a literal member of an enum.
    #[must_use]
    pub fn enum_contains(&self, id: EnumId, value: &str) -> bool {
        let info = self.enum_info(id);
        let Some(symbol) = self.strings.lookup_folded(value) else {
            return false;
        };
        if info.case_sensitive {
            info.rows
                .iter()
                .any(|row| row.name == symbol && self.strings.resolve(row.spelling) == value)
        } else {
            info.row(symbol).is_some()
        }
    }

    /// Only explicit built-ins resolve without a definition in a closed type.
    /// Authored examples and prefix notes are deliberately absent from this check.
    pub fn is_builtin_member(&self, id: TypeId, spelling: &str) -> bool {
        let info = self.type_info(id);
        if info.builtin.is_empty() {
            return false;
        }
        let name = info.identifier(spelling);
        info.builtin
            .iter()
            .any(|&symbol| info.same_name(&info.identifier(self.strings.resolve(symbol)), &name))
    }

    /// Look up a note for a known instance without treating the note as a declaration.
    pub fn symbol_doc(&self, kind: &str, name: &str) -> Option<&str> {
        self.type_doc(self.type_by_name(kind)?, name)
    }

    /// Looks up a known spelling without consulting workspace definitions.
    pub fn type_doc(&self, id: TypeId, name: &str) -> Option<&str> {
        let info = self.type_info(id);
        if info.docs.is_empty() && info.doc_prefixes.is_empty() {
            return None;
        }
        let name = info.identifier(name);
        self.lookup_doc(&info.docs, info.case_sensitive, &name)
            .or_else(|| {
                info.doc_prefixes.iter().find_map(|&(prefix, doc)| {
                    let prefix = self.strings.resolve(prefix);
                    info.same_name(name.get(..prefix.len())?, prefix)
                        .then(|| self.strings.resolve(doc))
                })
            })
    }

    /// Look up a parameter of an already identified script. The script follows
    /// its namespace's policy, while parameter substitutions match exact case.
    pub fn parameter_doc(
        &self,
        kind: &str,
        script: &str,
        parameter: &str,
        value: Option<&str>,
    ) -> Option<&str> {
        let info = self.type_info(self.type_by_name(kind)?);
        if info.parameter_docs.is_empty() {
            return None;
        }
        let key = self.doc_key(info.case_sensitive, &info.identifier(script))?;
        match info.parameter_docs.get(&key)? {
            ParameterDocs::Inline(notes) => self.lookup_doc(notes, true, parameter),
            ParameterDocs::Schema(schema) => {
                let fields = self
                    .schema(*schema)
                    .exact
                    .get(&self.strings.lookup_folded(parameter)?)?;
                fields.iter().find_map(|&id| {
                    let field = self.field(id);
                    if !matches!(self.matcher(field.key), Matcher::Literal(name)
                        if self.strings.resolve(*name) == parameter)
                    {
                        return None;
                    }
                    if let (Some(value), FieldValue::Scalar(matcher)) = (value, field.value)
                        && let Some(note) = self.member_doc(matcher, value)
                    {
                        return Some(note);
                    }
                    field.doc.map(|text| self.strings.resolve(text))
                })
            }
        }
    }

    fn doc_key(&self, exact: bool, name: &str) -> Option<Symbol> {
        if exact {
            self.strings.lookup_verbatim(name)
        } else {
            self.strings.lookup_folded(name)
        }
    }

    fn lookup_doc(&self, docs: &BTreeMap<Symbol, Symbol>, exact: bool, name: &str) -> Option<&str> {
        if docs.is_empty() {
            return None;
        }
        let key = self.doc_key(exact, name)?;
        docs.get(&key).map(|text| self.strings.resolve(*text))
    }

    /// A hover hint for a spelling that did not match any field in this block.
    pub fn unmatched_key_doc(&self, schema: SchemaId, spelling: &str) -> Option<&str> {
        self.schema(schema)
            .unmatched_key_docs
            .iter()
            .find_map(|&(key, doc)| {
                (self.strings.resolve(key) == spelling).then(|| self.strings.resolve(doc))
            })
    }

    /// Returns the note for this member, preserving the enum's case policy.
    pub fn enum_doc(&self, id: EnumId, spelling: &str) -> Option<&str> {
        let info = self.enum_info(id);
        self.lookup_doc(&info.docs, info.case_sensitive, spelling)
    }

    /// A spelling-specific note for a matched key or value. When a union has
    /// multiple applicable notes, keep the first in the rule's written order.
    pub fn member_doc(&self, matcher: MatcherId, spelling: &str) -> Option<&str> {
        match self.matcher(matcher) {
            Matcher::Enum { id } | Matcher::ScopedEnum { id, .. } => self.enum_doc(*id, spelling),
            Matcher::Def { type_id, .. } => self.type_doc(*type_id, spelling),
            Matcher::Ref(RefTarget::Type {
                type_id,
                strip_prefix,
                ..
            }) => {
                if let Some(prefix) = strip_prefix {
                    let info = self.type_info(*type_id);
                    if info.docs.is_empty() && info.doc_prefixes.is_empty() {
                        return None;
                    }
                    self.type_doc(
                        *type_id,
                        &format!("{}{spelling}", self.strings.resolve(*prefix)),
                    )
                } else {
                    self.type_doc(*type_id, spelling)
                }
            }
            Matcher::Union(items) => items.iter().find_map(|id| self.member_doc(*id, spelling)),
            _ => None,
        }
    }

    /// Optional display keys contributed by an exact field or a matched enum member.
    pub fn field_localisation_keys(
        &self,
        id: FieldId,
        is_key: bool,
        spelling: &str,
    ) -> Vec<(Option<&str>, String)> {
        let field = self.field(id);
        let matcher = if is_key {
            if let Some(key) = field.key_loc {
                return vec![(None, self.strings.resolve(key).to_owned())];
            }
            field.key
        } else if let FieldValue::Scalar(matcher) = field.value {
            matcher
        } else {
            return Vec::new();
        };
        let mut keys = Vec::new();
        self.enum_localisation_keys(matcher, spelling, &mut keys);
        keys
    }

    fn enum_localisation_keys<'a>(
        &'a self,
        matcher: MatcherId,
        spelling: &str,
        keys: &mut Vec<(Option<&'a str>, String)>,
    ) {
        match self.matcher(matcher) {
            Matcher::Enum { id } => {
                let info = self.enum_info(*id);
                if info.localisation.is_empty() {
                    return;
                }
                let Some(row) = self
                    .strings
                    .lookup_folded(spelling)
                    .and_then(|symbol| info.row(symbol))
                else {
                    return;
                };
                let member = self.strings.resolve(info.rows[row].spelling);
                keys.extend(info.localisation.iter().map(|(label, template)| {
                    (
                        Some(self.strings.resolve(*label)),
                        expand_key_template(self.strings.resolve(*template), member),
                    )
                }));
            }
            Matcher::Union(items) => {
                for item in items {
                    self.enum_localisation_keys(*item, spelling, keys);
                }
            }
            _ => {}
        }
    }

    /// Whether an actual scope satisfies an expected scope, including declared overrides.
    #[must_use]
    pub fn scopes_compatible(&self, actual: Symbol, expected: Symbol) -> bool {
        actual == expected
            || self.strings.resolve(actual) == "any"
            || self.strings.resolve(expected) == "any"
            || self.scopes.compat.contains(&(actual, expected))
    }

    /// Whether a scope expression matches the named scope type.
    ///
    /// Decidable from the IR when the value is the scope type itself or a
    /// plain link name (through the scope model). A register or a template
    /// link has no statically known scope, so it does not match — the same
    /// under-granting rule as [`SymbolFacts`].
    #[must_use]
    pub fn scope_matches(&self, expected: Option<Symbol>, value: &str) -> bool {
        let Some(symbol) = self.strings.lookup_folded(value) else {
            return false;
        };
        if expected.is_none() {
            return self.scopes.types.contains(&symbol)
                || self.scopes.link(&self.strings, symbol).is_some();
        }
        if expected.is_some_and(|expected| self.scopes_compatible(symbol, expected)) {
            return true;
        }
        if let Some(link) = self.scopes.link(&self.strings, symbol) {
            return match link.to {
                ScopeRef::Any => true,
                ScopeRef::Type(actual) => {
                    expected.is_some_and(|expected| self.scopes_compatible(actual, expected))
                }
            };
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_read_preserves_exact_inputs_and_truncates_without_rounding() {
        use DecimalRead::*;
        for (raw, places, expected) in [
            ("30.5", 0, "30"),
            ("50.5", 0, "50"),
            ("-.5", 0, "0"),
            ("-0.1239", 3, "-0.123"),
            ("1.0019999999999999999", 3, "1.001"),
            ("0.0009", 3, "0.000"),
        ] {
            assert_eq!(
                read_decimal(raw, places),
                Some(Truncated {
                    value: expected,
                    places
                })
            );
        }
        for (raw, places) in [
            ("30.000", 0),
            ("-2147483.648", 3),
            ("0.123000", 3),
            ("1.1", 255),
        ] {
            assert_eq!(read_decimal(raw, places), Some(Exact(raw)));
        }
        assert_eq!(read_decimal("1e3", 3), Some(UnsupportedExponent));
        for raw in ["NaN", "inf", "modifier:foo", "$V$", "", "1.2x"] {
            assert_eq!(read_decimal(raw, 3), None);
        }
    }

    #[test]
    fn form_values_use_direct_sibling_evidence_and_preserve_unknowns() {
        use crate::query::{QueryContext, SiblingValue};
        struct Context(SiblingValue<'static>);
        impl QueryContext for Context {
            fn sibling(&self, name: &str) -> SiblingValue<'_> {
                match name {
                    "flag" => self.0,
                    "mode" => SiblingValue::Scalar("B"),
                    "kind" => SiblingValue::Scalar("X"),
                    _ => panic!("unexpected selector {name}"),
                }
            }
        }
        let source = serde_json::from_str(
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "mixins":{"shared":{"fields":{"flag":{"value":"bool","card":"0..1"}}}},
            "enums":{"mode":{"case_sensitive":true,"members":["B","b"]}},
            "schemas":{"s":{"include":["shared"],"fields":{
              "mode":{"value":"enum<mode>","card":"1"},"kind":{"value":"'x'","card":"1"}},
              "forms":[{"values":{"FLAG":"yes","mode":"B","kind":"x"}},
                       {"values":{"flag":"no","mode":"b"}}]}}
        }"#,
        )
        .unwrap();
        let ir = crate::lower::lower(&[("forms.json".into(), source)], Default::default()).unwrap();
        let forms = &ir.schema(ir.schema_by_name("s").unwrap()).forms;
        let check = |value| ir.match_forms(forms, |_| 1, &Context(value));
        assert_eq!(check(SiblingValue::Scalar("YES")), FormMatch::Match);
        assert_eq!(check(SiblingValue::Scalar("no")), FormMatch::Mismatch);
        assert_eq!(check(SiblingValue::Missing), FormMatch::Mismatch);
        for value in [
            SiblingValue::Duplicate,
            SiblingValue::Invalid,
            SiblingValue::Deferred,
            SiblingValue::Scalar("maybe"),
        ] {
            assert_eq!(check(value), FormMatch::Unknown);
        }
    }

    #[test]
    fn allocation_free_register_chains_match_the_original_folding() {
        let mut ir = RulesIr::empty();
        fn old<'a>(
            model: &'a ScopeModel,
            strings: &Interner,
            name: &str,
        ) -> Option<(&'a RegisterInfo, usize)> {
            model.registers.iter().find_map(|register| {
                let base = strings.resolve(register.name);
                if name.eq_ignore_ascii_case(base) {
                    return Some((register, 1));
                }
                if !register.chain {
                    return None;
                }
                let name = name.replace('_', "");
                let base = base.replace('_', "");
                (!base.is_empty()
                    && !name.is_empty()
                    && name.len().is_multiple_of(base.len())
                    && name
                        .as_bytes()
                        .chunks(base.len())
                        .all(|part| part.eq_ignore_ascii_case(base.as_bytes())))
                .then(|| (register, name.len() / base.len()))
            })
        }
        for base in ["", "_", "ROOT", "pre_v", "é", "foo"] {
            let name = ir.strings.intern_folded(base);
            ir.scopes.registers = vec![RegisterInfo {
                name,
                role: crate::source::RegisterRole::Previous,
                chain: true,
                chain_separator: None,
            }]
            .into_boxed_slice();
            for candidate in [
                "",
                "_",
                "ROOT",
                "root",
                "rootroot",
                "_ROOT_root_",
                "prev",
                "pre_v",
                "prev_PREV",
                "é",
                "é_é",
                "É",
                "foo",
                "foofoo",
                "xfoo",
                "foox",
            ] {
                assert_eq!(
                    ir.scopes.register(&ir.strings, candidate),
                    old(&ir.scopes, &ir.strings, candidate),
                    "{base:?}/{candidate:?}"
                );
            }
        }
    }

    #[test]
    fn prepared_cardinalities_do_not_survive_mutable_arena_changes() {
        let source = serde_json::from_str(
            r#"{
            "files":{"sample":{"path":"common/sample","root":"sample"}},
            "schemas":{"sample":{"fields":{
                "alpha":{"value":"scalar","card":"1"},
                "omega":{"value":"scalar","card":"0..*"}
            }}}
        }"#,
        )
        .unwrap();
        let mut ir = std::sync::Arc::new(
            crate::lower::lower(&[("sample.json".into(), source)], GameConfig::default()).unwrap(),
        );
        let schema = ir.schema_by_name("sample").unwrap();
        let alpha = ir.lookup(schema, "alpha", Shape::Scalar).next().unwrap();
        let _ = RulesIr::shared_rule_hash(&ir);
        assert_eq!(
            ir.constrained_field_families(schema).unwrap(),
            &[vec![alpha]]
        );
        let mut cloned = (*ir).clone();
        cloned.fields[alpha.index()].card = Card { min: 0, max: None };
        assert!(cloned.constrained_field_families(schema).is_none());
        let cloned = std::sync::Arc::new(cloned);
        let _ = RulesIr::shared_rule_hash(&cloned);
        assert!(
            cloned
                .constrained_field_families(schema)
                .unwrap()
                .is_empty()
        );
        // With only weak owners, make_mut moves the arena without invoking
        // Clone. Its old prepared plan must still become unavailable.
        let before = std::sync::Arc::as_ptr(&ir);
        std::sync::Arc::make_mut(&mut ir).fields[alpha.index()].card = Card { min: 0, max: None };
        assert_ne!(before, std::sync::Arc::as_ptr(&ir));
        assert!(ir.constrained_field_families(schema).is_none());
    }

    #[test]
    fn key_lookup_preserves_pattern_matches_across_value_shapes() {
        let source = serde_json::json!({
            "files": {"sample": {"path": "common/sample", "root": "sample"}},
            "schemas": {"sample": {
                "fields": {
                    "alpha": {"value": "scalar", "card": "0..1"},
                    "omega": {"body": "sample", "card": "0..1"}
                },
                "patterns": [{"key": "int", "value": "scalar", "card": "0..1"}]
            }}
        });
        let ir = crate::lower::lower(
            &[(
                "sample.json".to_owned(),
                serde_json::from_value(source).unwrap(),
            )],
            GameConfig::default(),
        )
        .unwrap();
        let schema = ir.schema_by_name("sample").unwrap();
        for key in ["alpha", "ALPHA", "omega", "1234", "missing"] {
            let matches = |id: &FieldId| {
                ir.scalar_outcome(ir.field(*id).key, key, &NoSymbolFacts) != Some(false)
            };
            let mut reference = ir
                .fields(schema)
                .into_iter()
                .filter(matches)
                .collect::<Vec<_>>();
            let mut indexed = ir
                .lookup_key(schema, key)
                .filter(matches)
                .collect::<Vec<_>>();
            reference.sort_unstable();
            indexed.sort_unstable();
            assert_eq!(indexed, reference, "key {key}");
            for shape in [Shape::Scalar, Shape::Block] {
                assert_eq!(
                    ir.lookup(schema, key, shape).collect::<Vec<_>>(),
                    ir.lookup_key(schema, key)
                        .filter(|id| ir.shape(*id) == Some(shape))
                        .collect::<Vec<_>>()
                );
            }
        }
        assert_eq!(ir.lookup_key(schema, "alpha").count(), 2);
        assert_eq!(ir.lookup_key(schema, "omega").count(), 2);
        assert_eq!(ir.lookup(schema, "omega", Shape::Block).count(), 1);
        assert_eq!(ir.lookup_key(schema, "missing").count(), 1);
    }

    #[test]
    fn shared_identity_cannot_survive_mutation_or_alias_another_arena() {
        let mut ir = std::sync::Arc::new(RulesIr::empty());
        let original = RulesIr::shared_rule_hash(&ir);
        assert_eq!(original, ir.rule_hash());
        assert_eq!(original, RulesIr::shared_rule_hash(&ir.clone()));
        assert!(std::sync::Arc::get_mut(&mut ir).is_none());
        let mutable = std::sync::Arc::make_mut(&mut ir);
        mutable.game_id = mutable.strings.intern_verbatim("changed");
        let changed = RulesIr::shared_rule_hash(&ir);
        assert_ne!(changed, original);
        assert_eq!(changed, ir.rule_hash());
        assert_eq!(
            RulesIr::shared_rule_hash(&std::sync::Arc::new(RulesIr::empty())),
            original
        );
    }

    #[test]
    fn interning_folds_identity_and_keeps_text() {
        let mut interner = Interner::default();
        let folded = interner.intern_folded("Event");
        let verbatim = interner.intern_verbatim("Event");
        assert_eq!(interner.resolve(folded), "event");
        assert_eq!(interner.resolve(verbatim), "Event");
        assert_ne!(folded, verbatim, "identity and text symbols are distinct");
        assert_eq!(interner.lookup_folded("EVENT"), Some(folded));
        assert_eq!(interner.lookup_verbatim("Event"), Some(verbatim));
        assert_eq!(interner.lookup_folded("Event"), Some(folded));
        assert_eq!(interner.len(), 2);
    }

    #[test]
    fn fingerprint_is_stable_and_distinguishes_empty_from_compiled_ir() {
        let empty = RulesIr::empty();
        assert_eq!(empty.fingerprint(), RulesIr::empty().fingerprint());

        let source = r#"{"files":{"sample":{"path":"common/sample","root":"sample"}},"schemas":{"sample":{"fields":{"alpha":{"value":"scalar","card":"0..1"},"omega":{"value":"scalar","card":"0..1"}}}}}"#;
        let files = vec![(
            "sample.json".to_owned(),
            serde_json::from_str(source).expect("rule source parses"),
        )];
        let compiled = crate::lower::lower(&files, GameConfig::default()).expect("lowers");
        assert_ne!(empty.fingerprint(), compiled.fingerprint());
        assert_eq!(compiled.fingerprint(), compiled.clone().fingerprint());

        let mut reordered = compiled.clone();
        let schema = &mut reordered.schemas[0];
        let mut entries = schema
            .exact
            .iter()
            .map(|(key, fields)| (*key, fields.clone()))
            .collect::<Vec<_>>();
        entries.reverse();
        schema.exact = FxHashMap::default();
        schema.exact.extend(entries);
        assert_eq!(compiled.fingerprint(), reordered.fingerprint());

        let alpha = compiled
            .lookup(SchemaId(0), "alpha", Shape::Scalar)
            .next()
            .unwrap();
        reordered.schemas[0].forms = vec![BlockForm {
            values: Box::default(),
            counts: vec![(
                vec![alpha].into_boxed_slice(),
                Card {
                    min: 1,
                    max: Some(1),
                },
            )]
            .into_boxed_slice(),
        }]
        .into_boxed_slice();
        assert_ne!(
            compiled.fingerprint(),
            reordered.fingerprint(),
            "changing block forms must invalidate index caches"
        );
        let decoded = RulesIr::from_baked(&serde_json::to_vec(&reordered).unwrap()).unwrap();
        assert_eq!(decoded.fingerprint(), reordered.fingerprint());
    }
}
