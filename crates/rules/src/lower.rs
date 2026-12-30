//! Lowering: the rules-v2 source model → the runtime IR
//! (*check, expand, monomorphise,
//! index*).
//!
//! [`lower`] first runs the compile-time semantic checks ([`compile::check`])
//! and refuses to produce an IR while any of them is an error: the IR is a
//! *closed* arena, so it cannot represent an unresolved reference or an
//! unreachable overload. That refusal is the mandatory precondition of `bake`.
//!
//! Everything the language defers to compile time happens here:
//!
//! - `include` expands mixins into flat exact-key maps (§7.2);
//! - a parameterised schema is monomorphised once per argument tuple (§3.3);
//! - every mini-syntax string becomes an entry of one deduplicated matcher
//!   arena (§2.2);
//! - field provenance (source file + JSON pointer) is derived, never authored
//!   (§10.4).

mod expressions;
mod fields;
mod instances;
mod registration;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use rustc_hash::FxHashMap;

use crate::compile::{self, Aliases, Diagnostic, parse_card};
use crate::expr::{self};
use crate::ir::{
    Card, Control, DefSpec, EnumId, EnumInfo, Field, FieldId, FieldIds, FieldValue, FileRule,
    GameConfig, Interner, Matcher, MatcherId, PatternPart, Provenance, RefTarget, RulesIr, Schema,
    SchemaId, ScopeEffect, ScopeModel, Symbol, TraitId, TraitInfo, TypeId, TypeInfo, ValueType,
};
use crate::source::{FieldSpec, MixinSpec, RuleFile, SchemaSpec, ScopesSpec, Severity, TypeSpec};

/// Why lowering did not produce an IR.
#[derive(Debug)]
pub enum LowerError {
    /// The compile-time semantic checks reported errors; the IR would be
    /// ill-defined.
    Diagnostics(Vec<Diagnostic>),
}

impl LowerError {
    /// The errors that stopped lowering.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        match self {
            Self::Diagnostics(diagnostics) => diagnostics,
        }
    }
}

impl fmt::Display for LowerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostics(diagnostics) => {
                write!(
                    formatter,
                    "{} rule-source error(s) prevent lowering",
                    diagnostics.len()
                )
            }
        }
    }
}

impl std::error::Error for LowerError {}

/// Compiles merged rule sources into the runtime IR.
///
/// `sources` is `(source file name, parsed file)` in normalized relative-path order, and
/// `game` is the non-language `game.json` payload.
///
/// # Errors
///
/// Returns the error-severity diagnostics of [`compile::check`] when the
/// sources do not pass the compile-time semantic checks.
pub fn lower(sources: &[(String, RuleFile)], game: GameConfig) -> Result<RulesIr, LowerError> {
    let (diagnostics, aliases, check_queries) = compile::check_sources(sources);
    let mut errors = diagnostics
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect::<Vec<_>>();
    if !errors.is_empty() {
        compile::sort_diagnostics(&mut errors);
        return Err(LowerError::Diagnostics(errors));
    }
    Lowering::new(sources, &aliases, game).run(check_queries)
}

/// Validates projected matcher dependencies after source checks, without
/// recursively invoking the source checker. Ordinary block-body edges are not
/// matcher dependencies and therefore cannot create a query cycle.
pub(crate) fn check_queries(sources: &[(String, RuleFile)], aliases: &Aliases) -> Vec<Diagnostic> {
    let mut lowering = Lowering::new(sources, aliases, GameConfig::default());
    lowering.register();
    lowering.include_unused_schemas();
    query_cycle_diagnostics(&lowering.assemble())
}

fn query_cycle_diagnostics(ir: &RulesIr) -> Vec<Diagnostic> {
    let mut dependencies = vec![Vec::new(); ir.matchers.len()];
    for (index, matcher) in ir.matchers.iter().enumerate() {
        match matcher {
            Matcher::Union(branches) => {
                dependencies[index].extend(branches.iter().map(|id| id.index()))
            }
            Matcher::Pattern(parts) => {
                dependencies[index].extend(parts.iter().filter_map(|part| match part {
                    PatternPart::Hole(id) => Some(id.index()),
                    PatternPart::Text(_) => None,
                }))
            }
            Matcher::Query(query) => {
                let exact = match &query.selector {
                    Some(crate::query::QuerySelector::Literal(key)) => {
                        ir.schema(query.schema).exact.get(key).filter(|fields| {
                            fields.iter().any(|id| {
                                query.shape.is_none_or(|shape| ir.shape(*id) == Some(shape))
                            })
                        })
                    }
                    _ => None,
                };
                let fields = exact.map_or_else(|| ir.fields(query.schema), |ids| ids.to_vec());
                for field in fields {
                    if query
                        .shape
                        .is_some_and(|shape| ir.shape(field) != Some(shape))
                    {
                        continue;
                    }
                    // Lookup must resolve the actual source before applying
                    // filters, so all potentially tested key dependencies count.
                    dependencies[index].push(ir.field(field).key.index());
                    if ir.query_field_passes(query, field)
                        && let Some(projected) = ir.query_projected_matcher(query, field)
                    {
                        dependencies[index].push(projected.index());
                    }
                }
            }
            _ => {}
        }
        dependencies[index].sort_unstable();
        dependencies[index].dedup();
    }
    // Peel leaves iteratively. Remaining matchers depend on a cycle; no Rust
    // recursion or arbitrary body-depth restriction is needed for this check.
    let mut parents = vec![Vec::new(); dependencies.len()];
    let mut remaining: Vec<_> = dependencies.iter().map(Vec::len).collect();
    for (parent, children) in dependencies.iter().enumerate() {
        for child in children {
            parents[*child].push(parent);
        }
    }
    let mut pending: Vec<_> = remaining
        .iter()
        .enumerate()
        .filter_map(|(index, count)| (*count == 0).then_some(index))
        .collect();
    while let Some(child) = pending.pop() {
        for parent in &parents[child] {
            remaining[*parent] -= 1;
            if remaining[*parent] == 0 {
                pending.push(*parent);
            }
        }
    }
    let mut diagnostics = Vec::new();
    for (index, matcher) in ir.matchers.iter().enumerate() {
        let Matcher::Query(query) = matcher else {
            continue;
        };
        if remaining[index] == 0 {
            continue;
        }
        let owner = ir.fields.iter().enumerate().find(|(_, field)| {
            matcher_contains(ir, field.key, index) || matches!(field.value, FieldValue::Scalar(id) if matcher_contains(ir, id, index))
        }).and_then(|(index, _)| ir.provenance_of(FieldId(index as u32)));
        diagnostics.push(Diagnostic {
            code: compile::DiagnosticCode::Parse,
            severity: Severity::Error,
            message: format!(
                "schema query dependency cycle through `{}`",
                ir.strings.resolve(ir.schema(query.schema).name)
            ),
            file: owner.map_or_else(String::new, |origin| {
                ir.strings.resolve(origin.file).to_owned()
            }),
            pointer: owner.map_or_else(
                || {
                    format!(
                        "/schemas/{}",
                        ir.strings.resolve(ir.schema(query.schema).name)
                    )
                },
                |origin| ir.strings.resolve(origin.pointer).to_owned(),
            ),
            column: None,
        });
    }
    diagnostics
}

fn matcher_contains(ir: &RulesIr, root: MatcherId, target: usize) -> bool {
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if id.index() == target {
            return true;
        }
        match ir.matcher(id) {
            Matcher::Union(branches) => pending.extend(branches.iter().copied()),
            Matcher::Pattern(parts) => pending.extend(parts.iter().filter_map(|part| match part {
                PatternPart::Hole(id) => Some(*id),
                PatternPart::Text(_) => None,
            })),
            _ => {}
        }
    }
    false
}

/// Provenance of one source position.
#[derive(Clone, Debug)]
struct At {
    file: Symbol,
    pointer: String,
}

impl At {
    fn child(&self, segment: &str) -> Self {
        Self {
            file: self.file,
            pointer: format!("{}/{}", self.pointer, escape_pointer(segment)),
        }
    }

    fn index(&self, index: usize) -> Self {
        self.child(&index.to_string())
    }
}

/// Appends one JSON-pointer segment with `~0`/`~1` escaping.
fn escape_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// One declared schema, keyed by its base name.
#[derive(Clone)]
struct SchemaSource<'a> {
    spec: &'a SchemaSpec,
    formals: Vec<Symbol>,
    at: At,
}

/// The identity of one monomorphised schema instance: its declared base name
/// and its actual arguments (`None` for an argument the source left unbound).
type InstanceKey = (Symbol, Box<[Option<Symbol>]>);

/// One schema instance waiting to be expanded.
struct Job {
    schema: SchemaId,
    base: Symbol,
    formals: Vec<(Symbol, Option<Symbol>)>,
    at: At,
}

/// The formal parameters in scope while lowering a field.
struct FieldContext<'c> {
    formals: &'c [(Symbol, Option<Symbol>)],
}

impl FieldContext<'static> {
    fn closed() -> Self {
        Self { formals: &[] }
    }
}

/// Where a draft field takes its key from.
#[derive(Clone, Copy)]
enum DraftKey<'d> {
    /// An exact `fields` key.
    Exact(&'d str),
    /// A `patterns` key type expression.
    Expression(&'d str),
}

/// One field specification about to be lowered.
struct FieldDraft<'d> {
    key_loc: Option<String>,
    spec: &'d FieldSpec,
    key: DraftKey<'d>,
    at: At,
}

/// A hashable fingerprint of a [`Field`] and its origin, so one declaration —
/// the same mixin contributing to a hundred schemas — is stored once.
///
/// Origin is part of the fingerprint, so two independently spelled but
/// structurally identical fields in different schemas keep their own
/// provenance and are *not* merged.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct FieldKey {
    key_loc: Option<Symbol>,
    decimal_places: Option<u8>,
    auto_radix: bool,
    min_literal_id: Option<u32>,
    at_suffix: Option<MatcherId>,
    default: Option<Symbol>,
    repeat: Option<crate::source::RepeatPolicy>,
    repeat_as_reference: bool,
    key: MatcherId,
    value: FieldValue,
    value_types: Box<[ValueType]>,
    card: Card,
    scope: Option<ScopeEffect>,
    def: Option<DefSpec>,
    control: Option<Control>,
    doc: Option<Symbol>,
    value_doc_type: Option<TypeId>,
    severity: Severity,
    deprecated: bool,
    deprecation_diagnostic: Option<bool>,
    capabilities: Box<[Symbol]>,
    file: Symbol,
    pointer: Symbol,
}

/// A hashable fingerprint of a [`Matcher`], for arena deduplication.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum MatcherKey {
    Scalar,
    Literal(Symbol),
    Pattern(Vec<PatternKey>),
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Float {
        decimal: bool,
        min: Option<u64>,
        max: Option<u64>,
    },
    Bool,
    Date,
    Loc,
    Path(Option<Symbol>),
    Ref(RefKey),
    Def {
        type_id: u32,
        subtype: Option<Symbol>,
    },
    Enum {
        id: u32,
    },
    Scope(Option<Symbol>),
    ScopedEnum(Option<Symbol>, EnumId),
    Link,
    Opaque,
    Union(Vec<u32>),
    Query(crate::query::FieldQuery),
}

/// A hashable fingerprint of one [`PatternPart`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum PatternKey {
    Text(Symbol),
    Hole(u32),
}

/// A hashable fingerprint of a [`RefTarget`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum RefKey {
    Type {
        type_id: u32,
        subtype: Option<Symbol>,
        strip_prefix: Option<Symbol>,
    },
}

/// The lowering pass's working state.
struct Lowering<'a> {
    sources: &'a [(String, RuleFile)],
    aliases: &'a Aliases,
    game: GameConfig,
    strings: Interner,
    game_id: Symbol,

    schema_defs: BTreeMap<Symbol, SchemaSource<'a>>,
    mixins: BTreeMap<Symbol, (&'a MixinSpec, At)>,
    type_defs: Vec<(Symbol, &'a TypeSpec)>,
    file_defs: Vec<(Symbol, &'a crate::source::FileRule, At)>,
    scope_source: Option<(&'a ScopesSpec, At)>,

    type_ids: FxHashMap<Symbol, TypeId>,
    trait_ids: FxHashMap<Symbol, TraitId>,
    enum_ids: FxHashMap<Symbol, EnumId>,

    schemas: Vec<Schema>,
    fields: Vec<Field>,
    matchers: Vec<Matcher>,
    types: Vec<TypeInfo>,
    traits: Vec<TraitInfo>,
    enums: Vec<EnumInfo>,
    scopes: ScopeModel,
    provenance: Vec<Provenance>,
    files: Vec<FileRule>,

    instances: FxHashMap<InstanceKey, SchemaId>,
    jobs: VecDeque<Job>,
    matcher_index: FxHashMap<MatcherKey, MatcherId>,
    field_index: FxHashMap<FieldKey, FieldId>,
    // Source mixin and field ordinal in its immutable declaration.
    closed_mixin_fields: FxHashMap<(Symbol, usize), FieldIds>,
}

impl<'a> Lowering<'a> {
    fn new(sources: &'a [(String, RuleFile)], aliases: &'a Aliases, game: GameConfig) -> Self {
        let identity = game.game_id().to_owned();
        let mut strings = Interner::default();
        let game_id = strings.intern_folded(&identity);
        Self {
            sources,
            aliases,
            game,
            strings,
            game_id,
            schema_defs: BTreeMap::new(),
            mixins: BTreeMap::new(),
            type_defs: Vec::new(),
            file_defs: Vec::new(),
            scope_source: None,
            type_ids: FxHashMap::default(),
            trait_ids: FxHashMap::default(),
            enum_ids: FxHashMap::default(),
            schemas: Vec::new(),
            fields: Vec::new(),
            matchers: Vec::new(),
            types: Vec::new(),
            traits: Vec::new(),
            enums: Vec::new(),
            scopes: ScopeModel::default(),
            provenance: Vec::new(),
            files: Vec::new(),
            instances: FxHashMap::default(),
            jobs: VecDeque::new(),
            matcher_index: FxHashMap::default(),
            field_index: FxHashMap::default(),
            closed_mixin_fields: FxHashMap::default(),
        }
    }

    fn register(&mut self) {
        self.register_names();
        self.register_types();
        self.fill_types();
        self.fill_scopes();
        self.register_files();
    }

    // Also validate unused declarations. Parameterized declarations are
    // checked for their reachable instantiations.
    fn include_unused_schemas(&mut self) {
        let bases: Vec<_> = self
            .schema_defs
            .iter()
            .filter_map(|(base, source)| source.formals.is_empty().then_some(*base))
            .collect();
        for base in bases {
            self.instance(base, Vec::new());
        }
        self.drain_jobs();
    }

    fn run(mut self, validate: bool) -> Result<RulesIr, LowerError> {
        self.register();
        self.drain_jobs();
        if !validate {
            return Ok(self.assemble());
        }

        // Complete every reachable job first. Validation-only jobs can now
        // append declarations without changing any published IDs or origins.
        let (schemas, fields, matchers, strings) = (
            self.schemas.len(),
            self.fields.len(),
            self.matchers.len(),
            self.strings.len(),
        );
        self.include_unused_schemas();
        let (sources, aliases) = (self.sources, self.aliases);
        let ir = self.assemble();
        if !query_cycle_diagnostics(&ir).is_empty() {
            // A shared matcher can have several source locations. On failure
            // use the checker's declaration order to select the same one.
            let mut errors = check_queries(sources, aliases);
            if !errors.is_empty() {
                compile::sort_diagnostics(&mut errors);
                return Err(LowerError::Diagnostics(errors));
            }
        }
        Ok(ir.retain_reachable(schemas, fields, matchers, strings))
    }

    fn assemble(mut self) -> RulesIr {
        RulesIr::new(
            self.game_id,
            std::mem::take(&mut self.files),
            std::mem::take(&mut self.schemas),
            std::mem::take(&mut self.fields),
            std::mem::take(&mut self.matchers),
            std::mem::take(&mut self.types),
            std::mem::take(&mut self.traits),
            std::mem::take(&mut self.enums),
            std::mem::take(&mut self.scopes),
            std::mem::take(&mut self.strings),
            std::mem::take(&mut self.provenance),
            self.game,
        )
    }
}

/// One bound of a numeric range.
fn int_bound(
    range: Option<expr::Range>,
    bound: fn(&expr::Range) -> Option<expr::Number>,
) -> Option<i64> {
    bound(&range?).map(|number| number.0 as i64)
}

/// One bound of a numeric range, as a float.
fn float_bound(
    range: Option<expr::Range>,
    bound: fn(&expr::Range) -> Option<expr::Number>,
) -> Option<f64> {
    bound(&range?).map(|number| number.0)
}

fn card(raw: &str) -> Card {
    match parse_card(raw) {
        Ok((min, max)) => Card { min, max },
        Err(_) => Card { min: 0, max: None },
    }
}

/// A hashable fingerprint of one matcher.
fn matcher_key(matcher: &Matcher) -> MatcherKey {
    match matcher {
        Matcher::Query(query) => MatcherKey::Query(query.clone()),
        Matcher::Scalar => MatcherKey::Scalar,
        Matcher::Literal(text) => MatcherKey::Literal(*text),
        Matcher::Pattern(parts) => MatcherKey::Pattern(
            parts
                .iter()
                .map(|part| match part {
                    PatternPart::Text(text) => PatternKey::Text(*text),
                    PatternPart::Hole(hole) => PatternKey::Hole(hole.index() as u32),
                })
                .collect(),
        ),
        Matcher::Int { min, max } => MatcherKey::Int {
            min: *min,
            max: *max,
        },
        Matcher::Float { decimal, min, max } => MatcherKey::Float {
            decimal: *decimal,
            min: min.map(f64::to_bits),
            max: max.map(f64::to_bits),
        },
        Matcher::Bool => MatcherKey::Bool,
        Matcher::Date => MatcherKey::Date,
        Matcher::Loc => MatcherKey::Loc,
        Matcher::Path(category) => MatcherKey::Path(*category),
        Matcher::Ref(target) => MatcherKey::Ref(match target {
            RefTarget::Type {
                type_id,
                subtype,
                strip_prefix,
            } => RefKey::Type {
                type_id: type_id.index() as u32,
                subtype: *subtype,
                strip_prefix: *strip_prefix,
            },
        }),
        Matcher::Def { type_id, subtype } => MatcherKey::Def {
            type_id: type_id.index() as u32,
            subtype: *subtype,
        },
        Matcher::Enum { id } => MatcherKey::Enum {
            id: id.index() as u32,
        },
        Matcher::Scope(scope) => MatcherKey::Scope(*scope),
        Matcher::ScopedEnum { scope, id } => MatcherKey::ScopedEnum(*scope, *id),
        Matcher::Link => MatcherKey::Link,
        Matcher::Opaque => MatcherKey::Opaque,
        Matcher::Union(alternatives) => MatcherKey::Union(
            alternatives
                .iter()
                .map(|alternative| alternative.index() as u32)
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests;
