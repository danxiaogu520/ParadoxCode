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

mod embedded;
mod fields;
mod lookup;
mod schema;
mod scopes;
mod types;

pub use embedded::EmbeddedParts;
pub use fields::{
    Card, Control, DefName, DefSpec, Field, FieldValue, Matcher, PatternPart, RefTarget,
    ScopeByBool, ScopeEffect, Shape, ValueType,
};
pub use schema::{
    BlockForm, DecimalRead, DocumentParser, FieldIds, FileResolution, FileRule, FormMatch,
    FormValue, LoadWarning, RootRule, ScalarOrigin, ScalarRead, Schema,
};
pub(crate) use schema::{int_matches, integer_prefix_issue, read_decimal};
pub use scopes::{LinkInfo, RegisterInfo, ScopeModel, ScopeRef};
pub use types::{
    Binding, EnumInfo, EnumRow, ParameterDocs, SubtypeInfo, TraitArgument, TraitImpl, TraitInfo,
    TypeInfo, TypeResolution, expand_key_template, float_matches,
};

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;

use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};

use crate::profile::GameProfile;
pub use crate::query::{FieldQuery, QueryProjection, QuerySelector, QueryValueKind};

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
    // The embedded arena can borrow unescaped spellings from the binary.
    // Compiler inputs and ordinary deserialization always own their text.
    strings: Vec<Cow<'static, str>>,
    #[serde(skip)]
    index: FxHashMap<Cow<'static, str>, Symbol>,
}

impl Interner {
    /// Interns `text` verbatim.
    pub fn intern_verbatim(&mut self, text: &str) -> Symbol {
        if let Some(existing) = self.index.get(text) {
            return *existing;
        }
        self.push(Cow::Owned(text.to_owned()))
    }

    /// Interns the ASCII-lowercased spelling of `text`, the identity form of
    /// every case-insensitive name in the language.
    pub fn intern_folded(&mut self, text: &str) -> Symbol {
        if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
            let folded = text.to_ascii_lowercase();
            if let Some(existing) = self.index.get(folded.as_str()) {
                return *existing;
            }
            self.push(Cow::Owned(folded))
        } else {
            self.intern_verbatim(text)
        }
    }

    fn restore_index(&mut self) {
        self.index = self
            .strings
            .iter()
            .enumerate()
            .map(|(index, text)| (text.clone(), Symbol(index as u32)))
            .collect();
    }

    fn push(&mut self, text: Cow<'static, str>) -> Symbol {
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
    template_trait: Option<TraitId>,
    enums: FxHashMap<Symbol, EnumId>,
    prepared: std::sync::OnceLock<PreparedRules>,
}

impl Clone for Lookups {
    fn clone(&self) -> Self {
        Self {
            schemas: self.schemas.clone(),
            types: self.types.clone(),
            traits: self.traits.clone(),
            template_trait: self.template_trait,
            enums: self.enums.clone(),
            prepared: Default::default(),
        }
    }
}

#[derive(Debug)]
struct PreparedRules {
    owner: std::sync::Weak<RulesIr>,
    groups: Vec<Vec<FieldIds>>,
    schema_queries: Vec<bool>,
    link_ranges: Option<Box<[std::ops::Range<usize>]>>,
    template_kinds: std::sync::Arc<std::collections::BTreeSet<String>>,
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
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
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

    /// Storage for entry-scope summaries whose complete positive and negative
    /// reads are replayed on each hit. This can survive disk index changes
    /// within one rules IR. Other memo users retain their normal lifetimes.
    fn entry_scope_memo(&self) -> Option<std::sync::Arc<crate::template::TemplateMemo>> {
        self.shared_template_memo()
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
    entries: smallvec::SmallVec<[(TypeId, Symbol); 1]>,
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

    fn constrained_groups(&self) -> Vec<Vec<FieldIds>> {
        // Most keys accept any number of occurrences. A bound on one
        // overload constrains the whole family, including unbounded members.
        let mut bounded = vec![false; self.matchers.len()];
        let mut fields = Vec::new();
        let mut result = Vec::with_capacity(self.schemas.len());
        for schema in &self.schemas {
            fields.clear();
            for &id in schema.exact.values().flatten().chain(&schema.patterns) {
                let field = self.field(id);
                if field.card.min > 0 || field.card.max.is_some() {
                    bounded[field.key.index()] = true;
                }
                fields.push((field.key, id));
            }
            fields.retain(|(key, _)| bounded[key.index()]);
            // Preserve matcher order, then unique field IDs in numeric order.
            fields.sort_unstable();
            fields.dedup();
            let groups = fields
                .chunk_by(|a, b| a.0 == b.0)
                .map(|group| {
                    bounded[group[0].0.index()] = false;
                    group.iter().map(|&(_, id)| id).collect()
                })
                .collect();
            result.push(groups);
        }
        result
    }

    fn prepare_shared(
        ir: &std::sync::Arc<Self>,
        identity: Option<crate::RuleHash>,
    ) -> crate::RuleHash {
        ir.lookups.prepared.get_or_init(|| PreparedRules {
            owner: std::sync::Arc::downgrade(ir),
            link_ranges: ir.scope_link_ranges(),
            schema_queries: ir
                .schemas
                .iter()
                .map(|schema| ir.schema_reads_siblings(schema))
                .collect(),
            groups: ir.constrained_groups(),
            template_kinds: std::sync::Arc::new(ir.template_trait().map_or_else(
                Default::default,
                |template| {
                    ir.types
                        .iter()
                        .filter(|ty| {
                            ty.trait_impls
                                .iter()
                                .any(|implementation| implementation.trait_id == template)
                        })
                        .map(|ty| ir.strings().resolve(ty.name).to_ascii_lowercase())
                        .collect()
                },
            )),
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

    fn prepared(&self) -> Option<&PreparedRules> {
        let prepared = self.lookups.prepared.get()?;
        (std::ptr::eq(prepared.owner.as_ptr(), self) && prepared.owner.strong_count() > 0)
            .then_some(prepared)
    }

    /// Identity of the sealed allocation for validating derived facts. Holding
    /// a weak handle prevents a recycled arena address from matching.
    #[must_use]
    pub fn prepared_owner(&self) -> Option<std::sync::Weak<Self>> {
        Some(self.prepared()?.owner.clone())
    }

    /// Shared constraints are valid only in the allocation frozen by
    /// `shared_rule_hash`. Clones and weak-dissociating `Arc::make_mut` calls
    /// must use current mutable fields instead of an old prepared plan.
    #[must_use]
    pub fn constrained_field_families(&self, schema: SchemaId) -> Option<&[FieldIds]> {
        self.prepared()?
            .groups
            .get(schema.index())
            .map(Vec::as_slice)
    }

    /// Whether selecting a direct field or list item can inspect siblings.
    /// A mutable or cloned arena must compute this from its current fields.
    #[must_use]
    pub fn prepared_schema_queries(&self, schema: SchemaId) -> Option<bool> {
        self.prepared()?.schema_queries.get(schema.index()).copied()
    }
    fn schema_reads_siblings(&self, schema: &Schema) -> bool {
        schema.items.is_some_and(|matcher|self.matcher_uses_query(matcher))
            || schema.exact.values().flatten().chain(&schema.patterns).any(|id| {
                let field=self.field(*id);
                field.scope.as_ref().is_some_and(|scope|scope.set_by_bool.is_some())
                    || self.matcher_uses_query(field.key)
                    || matches!(field.value, FieldValue::Scalar(matcher) if self.matcher_uses_query(matcher))
            })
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
        Some(self.prepared()?.template_kinds.clone())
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
        let trait_lookup: FxHashMap<_, _> = traits
            .iter()
            .enumerate()
            .map(|(index, info)| (info.name, TraitId(index as u32)))
            .collect();
        let lookups = Lookups {
            prepared: Default::default(),
            schemas: schema_lookup,
            types: types
                .iter()
                .enumerate()
                .map(|(index, info)| (info.name, TypeId(index as u32)))
                .collect(),
            template_trait: strings
                .lookup_folded("template")
                .and_then(|name| trait_lookup.get(&name).copied()),
            traits: trait_lookup,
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
        ir.strings.restore_index();
        Ok(ir.restore_lookups())
    }

    // Schema jobs append these four tables, with one origin per field.
    // Discard the extra declarations used only by the query cycle check.
    pub(crate) fn retain_reachable(
        mut self,
        schemas: usize,
        fields: usize,
        matchers: usize,
        strings: usize,
    ) -> Self {
        if self.schemas.len() == schemas {
            return self;
        }
        self.schemas.truncate(schemas);
        self.fields.truncate(fields);
        self.provenance.truncate(fields);
        self.matchers.truncate(matchers);
        for spelling in self.strings.strings.drain(strings..) {
            self.strings.index.remove(&spelling);
        }
        self.restore_lookups()
    }

    fn restore_lookups(self) -> Self {
        Self::new(
            self.game_id,
            self.files,
            self.schemas,
            self.fields,
            self.matchers,
            self.types,
            self.traits,
            self.enums,
            self.scopes,
            self.strings,
            self.provenance,
            self.game,
        )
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
}

#[cfg(test)]
mod tests;
