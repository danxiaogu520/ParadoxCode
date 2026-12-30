//! Type, trait and enum metadata for compiled rules.

use super::{Interner, SchemaId, Symbol, TraitId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
