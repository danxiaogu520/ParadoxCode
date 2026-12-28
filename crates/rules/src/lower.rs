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

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use rustc_hash::FxHashMap;

use crate::compile::{
    self, Actual, Aliases, Diagnostic, SchemaRef, first_name, parse_card, parse_def_type,
    parse_schema_key, parse_schema_ref,
};
use crate::expr::{self, Argument, Expr, LiteralPart, Param, Primary, ScalarKind, Segment};
use crate::ir::{
    Binding, Card, Control, DefName, DefSpec, DocumentParser, EnumId, EnumInfo, EnumRow, Field,
    FieldId, FieldValue, FileResolution, FileRule, GameConfig, Interner, LinkInfo, Matcher,
    MatcherId, PatternPart, Provenance, RefTarget, RegisterInfo, RootRule, RulesIr, Schema,
    SchemaId, ScopeEffect, ScopeModel, ScopeRef, SubtypeInfo, Symbol, TraitArgument, TraitId,
    TraitImpl, TraitInfo, TypeId, TypeInfo, TypeResolution, ValueType,
};
use crate::matcher::FileMatcher;
use crate::source::{
    ControlSpec as SourceControl, DefSpec as SourceDef, Deprecation, EnumSpec, FieldOverloads,
    FieldSpec, ImplSpec, ImplValue, MixinSpec, RootSpec, RuleFile, SchemaSpec, ScopesSpec,
    Severity, SourceFileResolution, SourceParser, TraitSpec,
    TypeResolution as SourceTypeResolution, TypeSpec,
};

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
    let (diagnostics, aliases) = compile::check_with_aliases(sources);
    let errors = diagnostics
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect::<Vec<_>>();
    if !errors.is_empty() {
        return Err(LowerError::Diagnostics(errors));
    }
    Ok(Lowering::new(sources, &aliases, game).run())
}

/// Validates projected matcher dependencies after source checks, without
/// recursively invoking the source checker. Ordinary block-body edges are not
/// matcher dependencies and therefore cannot create a query cycle.
pub(crate) fn check_queries(sources: &[(String, RuleFile)], aliases: &Aliases) -> Vec<Diagnostic> {
    let mut lowering = Lowering::new(sources, aliases, GameConfig::default());
    lowering.register_names();
    lowering.register_types();
    lowering.fill_types();
    lowering.fill_scopes();
    lowering.register_files();
    // Also validate unused declarations. Parameterized declarations are checked
    // for their reachable instantiations, as in the ordinary lowering pass.
    let bases: Vec<_> = lowering
        .schema_defs
        .iter()
        .filter_map(|(base, source)| source.formals.is_empty().then_some(*base))
        .collect();
    for base in bases {
        lowering.instance(base, Vec::new());
    }
    lowering.drain_jobs();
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
        }
    }

    fn run(mut self) -> RulesIr {
        self.register_names();
        self.register_types();
        self.fill_types();
        self.fill_scopes();
        self.register_files();
        self.drain_jobs();

        self.assemble()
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

    // ---- registration ----------------------------------------------------

    /// Merges the named sections of every source into one namespace each.
    fn register_names(&mut self) {
        let sources = self.sources;
        for (file_name, file) in sources {
            // Alias-only sources have no runtime provenance.
            if !file.aliases.is_empty()
                && file.schemas.is_empty()
                && file.traits.is_empty()
                && file.enums.is_empty()
                && file.mixins.is_empty()
                && file.types.is_empty()
                && file.scopes.is_none()
                && file.files.is_empty()
            {
                continue;
            }
            // A source file name is data, so it keeps its spelling.
            let file_symbol = self.strings.intern_verbatim(file_name);
            for (key, spec) in &file.schemas {
                let Ok((name, formals)) = parse_schema_key(key) else {
                    continue;
                };
                let base = self.strings.intern_folded(&name);
                let formals = formals
                    .iter()
                    .map(|formal| self.strings.intern_folded(formal))
                    .collect();
                self.schema_defs.entry(base).or_insert(SchemaSource {
                    spec,
                    formals,
                    at: At {
                        file: file_symbol,
                        pointer: format!("/schemas/{}", escape_pointer(key)),
                    },
                });
            }
            for (name, spec) in &file.traits {
                let symbol = self.strings.intern_folded(name);
                if self.trait_ids.contains_key(&symbol) {
                    continue;
                }
                let id = TraitId(u32::try_from(self.traits.len()).expect("trait overflow"));
                self.trait_ids.insert(symbol, id);
                let info = self.trait_info(symbol, spec);
                self.traits.push(info);
            }
            for (name, spec) in &file.enums {
                let symbol = self.strings.intern_folded(name);
                if self.enum_ids.contains_key(&symbol) {
                    continue;
                }
                let id = EnumId(u32::try_from(self.enums.len()).expect("enum overflow"));
                self.enum_ids.insert(symbol, id);
                let info = self.enum_info(symbol, spec);
                self.enums.push(info);
            }
            for (name, spec) in &file.mixins {
                let symbol = self.strings.intern_folded(name);
                let at = At {
                    file: file_symbol,
                    pointer: format!("/mixins/{}", escape_pointer(name)),
                };
                self.mixins.entry(symbol).or_insert((spec, at));
            }
            if let Some(scopes) = &file.scopes {
                self.scope_source.get_or_insert((
                    scopes,
                    At {
                        file: file_symbol,
                        pointer: "/scopes".to_owned(),
                    },
                ));
            }
            for (name, rule) in &file.files {
                self.file_defs.push((
                    self.strings.intern_folded(name),
                    rule,
                    At {
                        file: file_symbol,
                        pointer: format!("/files/{}", escape_pointer(name)),
                    },
                ));
            }
        }
    }

    fn trait_info(&mut self, name: Symbol, _spec: &TraitSpec) -> TraitInfo {
        TraitInfo { name }
    }

    fn binding(&mut self, spec: &crate::source::BindingSpec) -> Binding {
        let loc = spec
            .loc
            .as_deref()
            .map(|text| self.strings.intern_verbatim(text));
        let sprite = spec
            .sprite
            .as_deref()
            .map(|text| self.strings.intern_verbatim(text));
        Binding {
            strip_prefix: spec
                .strip_prefix
                .as_deref()
                .map(|s| self.strings.intern_verbatim(s)),
            loc,
            preview_fallback: spec
                .preview_fallback
                .as_deref()
                .map(|text| self.strings.intern_verbatim(text)),
            sprite,
            required: spec.required.unwrap_or(false),
        }
    }

    fn doc_key(&mut self, name: &str, exact: bool, numeric_id_max: Option<u32>) -> Symbol {
        let name = TypeInfo::canonical_identifier(numeric_id_max, name);
        if exact {
            self.strings.intern_verbatim(&name)
        } else {
            self.strings.intern_folded(&name)
        }
    }

    fn member_docs(
        &mut self,
        docs: &BTreeMap<String, String>,
        exact: bool,
        numeric_id_max: Option<u32>,
    ) -> BTreeMap<Symbol, Symbol> {
        docs.iter()
            .map(|(name, text)| {
                let key = self.doc_key(name, exact, numeric_id_max);
                (key, self.strings.intern_verbatim(text))
            })
            .collect()
    }

    fn enum_info(&mut self, name: Symbol, spec: &EnumSpec) -> EnumInfo {
        let localisation = match spec {
            EnumSpec::Members(_) => Box::default(),
            EnumSpec::Localised(spec) => spec
                .localisation
                .iter()
                .map(|(label, template)| {
                    (
                        self.strings.intern_verbatim(label),
                        self.strings.intern_verbatim(template),
                    )
                })
                .collect(),
        };
        let rows = spec
            .members()
            .iter()
            .map(|member| EnumRow {
                name: self.strings.intern_folded(member),
                spelling: self.strings.intern_verbatim(member),
            })
            .collect::<Vec<_>>();
        EnumInfo {
            case_sensitive: matches!(spec, EnumSpec::Localised(spec) if spec.case_sensitive),
            docs: match spec {
                EnumSpec::Members(_) => BTreeMap::default(),
                EnumSpec::Localised(spec) => {
                    self.member_docs(&spec.docs, spec.case_sensitive, None)
                }
            },
            localisation,
            name,
            rows: rows.into_boxed_slice(),
        }
    }

    /// Assigns every type id, then fills the contents that need matchers.
    fn register_types(&mut self) {
        let sources = self.sources;
        for (_file_name, file) in sources {
            for (name, spec) in &file.types {
                let symbol = self.strings.intern_folded(name);
                if self.type_ids.contains_key(&symbol) {
                    continue;
                }
                let id = TypeId(u32::try_from(self.types.len()).expect("type overflow"));
                self.type_ids.insert(symbol, id);
                self.type_defs.push((symbol, spec));
                let mut builtin = Vec::new();
                for member in spec.builtin.iter().flatten() {
                    builtin.push(self.strings.intern_verbatim(member));
                }
                let docs = self.member_docs(&spec.docs, spec.case_sensitive, spec.numeric_id_max);
                let definition_suggestions = if spec.suggest_documented_names {
                    spec.docs
                        .keys()
                        .map(|name| self.strings.intern_verbatim(name))
                        .collect()
                } else {
                    Box::default()
                };
                let mut prefixes: Vec<_> = spec.doc_prefixes.iter().collect();
                prefixes.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
                let doc_prefixes = prefixes
                    .into_iter()
                    .map(|(prefix, doc)| {
                        (
                            self.strings.intern_verbatim(prefix),
                            self.strings.intern_verbatim(doc),
                        )
                    })
                    .collect();
                self.types.push(TypeInfo {
                    name: symbol,
                    resolution: match spec.resolution {
                        Some(SourceTypeResolution::Replace) => TypeResolution::Replace,
                        Some(SourceTypeResolution::First) => TypeResolution::First,
                        _ => TypeResolution::Independent,
                    },
                    subtypes: Vec::new(),
                    numeric_id_max: spec.numeric_id_max,
                    case_sensitive: spec.case_sensitive,
                    capture_scope: spec.capture_scope,
                    track_callers: spec.track_callers,
                    open: spec.open.unwrap_or(false),
                    builtin: builtin.into_boxed_slice(),
                    docs,
                    parameter_docs: BTreeMap::new(),
                    doc_prefixes,
                    definition_suggestions,
                    trait_impls: Vec::new(),
                });
            }
        }
    }

    fn fill_types(&mut self) {
        let defs = self.type_defs.clone();
        for (name, spec) in defs {
            let Some(type_id) = self.type_ids.get(&name).copied() else {
                continue;
            };
            let mut subtypes = Vec::with_capacity(spec.subtypes.len());
            for subtype_name in spec.subtypes.keys() {
                subtypes.push(SubtypeInfo {
                    name: self.strings.intern_folded(subtype_name),
                });
            }
            let trait_impls = self.lower_trait_impls(&spec.trait_impls);
            let mut parameter_docs = BTreeMap::new();
            for (script, notes) in &spec.parameter_docs {
                let key = self.doc_key(script, spec.case_sensitive, spec.numeric_id_max);
                let docs = match notes {
                    crate::source::ParameterDocsSpec::Inline(notes) => {
                        crate::ir::ParameterDocs::Inline(self.member_docs(notes, true, None))
                    }
                    crate::source::ParameterDocsSpec::Schema(body) => {
                        let Some(id) = self.ensure_body(&FieldContext::closed(), body, None) else {
                            continue;
                        };
                        crate::ir::ParameterDocs::Schema(id)
                    }
                };
                parameter_docs.insert(key, docs);
            }
            let info = &mut self.types[type_id.index()];
            info.parameter_docs = parameter_docs;
            info.subtypes = subtypes;
            info.trait_impls = trait_impls;
        }
    }

    fn lower_trait_impls(&mut self, impls: &BTreeMap<String, ImplSpec>) -> Vec<TraitImpl> {
        let mut out = Vec::with_capacity(impls.len());
        for (trait_name, spec) in impls {
            let symbol = self.strings.intern_folded(trait_name);
            let Some(trait_id) = self.trait_ids.get(&symbol).copied() else {
                continue;
            };
            let mut arguments = Vec::with_capacity(spec.0.len());
            for (argument, value) in &spec.0 {
                let argument = self.strings.intern_folded(argument);
                let value = match value {
                    ImplValue::Text(text) => TraitArgument::Text(self.strings.intern_folded(text)),
                    ImplValue::Binding(binding) => TraitArgument::Binding(self.binding(binding)),
                };
                arguments.push((argument, value));
            }
            out.push(TraitImpl {
                trait_id,
                arguments,
            });
        }
        out
    }

    fn fill_scopes(&mut self) {
        let Some((spec, at)) = self.scope_source.clone() else {
            return;
        };
        let mut types = Vec::with_capacity(spec.types.len());
        for name in &spec.types {
            types.push(self.strings.intern_folded(name));
        }
        self.scopes.types = types.into_boxed_slice();
        let mut registers = Vec::with_capacity(spec.registers.len());
        for (name, register) in &spec.registers {
            let name = self.strings.intern_folded(name);
            registers.push(RegisterInfo {
                name,
                role: register.role,
                chain: register.chain.unwrap_or(false),
                chain_separator: register
                    .chain_separator
                    .as_deref()
                    .map(|separator| self.strings.intern_verbatim(separator)),
            });
        }
        self.scopes.registers = registers.into_boxed_slice();
        self.scopes.single_link_keys = spec.single_link_keys;
        let mut compat = Vec::with_capacity(spec.compat.len());
        for entry in &spec.compat {
            let actual = self.strings.intern_folded(&entry.actual);
            let expected = self.strings.intern_folded(&entry.expected);
            compat.push((actual, expected));
        }
        self.scopes.compat = compat.into_boxed_slice();
        let mut links = Vec::with_capacity(spec.links.len());
        for (name, link) in &spec.links {
            let Ok(parts) = expr::parse_template(name) else {
                continue;
            };
            let pattern = self.lower_template(&FieldContext::closed(), &parts, &at);
            let mut from = Vec::with_capacity(link.from.len());
            for scope in &link.from {
                from.push(self.scope_ref(scope));
            }
            let to = self.scope_ref(&link.to);
            links.push(LinkInfo {
                value_only: link.value_only,
                name: self.strings.intern_verbatim(name),
                pattern,
                from: from.into_boxed_slice(),
                to,
            });
        }
        self.scopes.links = links.into_boxed_slice();
    }

    fn scope_ref(&mut self, name: &str) -> ScopeRef {
        if name == "any" {
            ScopeRef::Any
        } else {
            ScopeRef::Type(self.strings.intern_folded(name))
        }
    }

    // ---- file rules ------------------------------------------------------

    fn register_files(&mut self) {
        let defs = self.file_defs.clone();
        let mut files = Vec::with_capacity(defs.len());
        for (name, rule, _at) in defs {
            let parser = match rule.parser.unwrap_or(SourceParser::Script) {
                SourceParser::Script => DocumentParser::Script,
                SourceParser::Localisation => DocumentParser::Localisation,
                SourceParser::Asset => DocumentParser::Asset,
                SourceParser::SyntaxOnly => DocumentParser::SyntaxOnly,
                SourceParser::LuaTable => DocumentParser::LuaTable,
            };
            let resolution = match rule
                .resolution
                .unwrap_or(self.game.profile.default_file_resolution)
            {
                SourceFileResolution::ReplaceByPath => FileResolution::ReplaceByPath,
                SourceFileResolution::Merge => FileResolution::Merge,
            };
            let matcher = FileMatcher {
                path_prefix: match (&rule.file, rule.path.as_str()) {
                    (Some(_), _) | (None, "") => None,
                    (None, path) => Some(path.to_owned()),
                },
                path_exact: rule.file.as_ref().map(|file| {
                    if rule.path.is_empty() {
                        file.clone()
                    } else {
                        format!("{}/{}", rule.path, file)
                    }
                }),
                extensions: rule
                    .ext
                    .iter()
                    .flat_map(|ext| ext.iter().map(ToOwned::to_owned))
                    .collect(),
                path_suffix: None,
                path_exclude_prefixes: rule.exclude.clone(),
                case_sensitive: false,
            };
            let root = self.lower_root(&rule.root);
            files.push(FileRule {
                name,
                matcher,
                parser,
                resolution,
                strict: rule.strict.unwrap_or(false),
                load_warnings: rule
                    .load_warnings
                    .iter()
                    .map(|warning| crate::ir::LoadWarning {
                        key: self.strings.intern_folded(&warning.key),
                        target: self.lower_expr_text(&FieldContext::closed(), &warning.target),
                        unless: warning
                            .unless
                            .as_deref()
                            .map(|raw| self.lower_expr_text(&FieldContext::closed(), raw)),
                        condition: warning.condition,
                        message: self.strings.intern_verbatim(&warning.message),
                    })
                    .collect(),
                root,
            });
        }
        let strings = &self.strings;
        files.sort_by(|left, right| strings.resolve(left.name).cmp(strings.resolve(right.name)));
        self.files = files;
    }

    fn lower_root(&mut self, root: &Option<RootSpec>) -> RootRule {
        match root {
            Some(RootSpec::Schema(name)) => {
                let reference = SchemaRef {
                    name: name.clone(),
                    args: Vec::new(),
                };
                match self.ensure_instance(&FieldContext::closed(), &reference) {
                    Some(schema) => RootRule::Schema(schema),
                    None => RootRule::Opaque,
                }
            }
            Some(RootSpec::Instance(field)) => {
                let context = FieldContext::closed();
                let body = field
                    .body
                    .as_deref()
                    .and_then(|body| self.ensure_body(&context, body, None));
                let def = field.def.as_ref().and_then(|def| self.lower_def(def));
                let scope = self.scope_effect(field.scope.as_ref());
                RootRule::Instance { def, body, scope }
            }
            None => RootRule::Opaque,
        }
    }

    // ---- instances -------------------------------------------------------

    fn drain_jobs(&mut self) {
        while let Some(job) = self.jobs.pop_front() {
            self.lower_instance(&job);
        }
    }

    /// Monomorphises one schema reference, queueing the instance when new.
    fn ensure_instance(
        &mut self,
        context: &FieldContext<'_>,
        reference: &SchemaRef,
    ) -> Option<SchemaId> {
        if reference.name == "self" {
            return None;
        }
        let base = self.strings.intern_folded(&reference.name);
        let source = self.schema_defs.get(&base)?.clone();
        let mut arguments = Vec::with_capacity(source.formals.len());
        for index in 0..source.formals.len() {
            let actual = reference
                .args
                .get(index)
                .and_then(|actual| self.resolve_actual(context, actual));
            arguments.push(actual);
        }
        Some(self.instance(base, arguments))
    }

    /// The schema one `body` string names, resolving `"self"` to `current`.
    fn ensure_body(
        &mut self,
        context: &FieldContext<'_>,
        body: &str,
        current: Option<SchemaId>,
    ) -> Option<SchemaId> {
        match parse_schema_ref(body) {
            Ok(reference) if reference.name == "self" => current,
            Ok(reference) => self.ensure_instance(context, &reference),
            Err(_) => None,
        }
    }

    fn instance(&mut self, base: Symbol, arguments: Vec<Option<Symbol>>) -> SchemaId {
        let key = (base, arguments.clone().into_boxed_slice());
        if let Some(existing) = self.instances.get(&key) {
            return *existing;
        }
        // `$unbound` is interned only when a source really left an argument
        // out, so its absence is a usable invariant on a valid corpus.
        let unbound = arguments
            .iter()
            .any(Option::is_none)
            .then(|| self.strings.intern_verbatim("$unbound"));
        let id = SchemaId(u32::try_from(self.schemas.len()).expect("schema overflow"));
        let rendered = match unbound {
            Some(symbol) => arguments
                .iter()
                .map(|argument| argument.unwrap_or(symbol))
                .collect(),
            None => arguments
                .iter()
                .map(|argument| argument.expect("a bound argument"))
                .collect(),
        };
        self.schemas.push(Schema {
            name: base,
            arguments: rendered,
            ..Schema::default()
        });
        self.instances.insert(key, id);
        let source = self.schema_defs.get(&base).cloned();
        let (formals, at) = match source {
            Some(source) => (source.formals, source.at),
            None => (
                Vec::new(),
                At {
                    file: self.game_id,
                    pointer: String::new(),
                },
            ),
        };
        let formals = formals.into_iter().zip(arguments).collect();
        self.jobs.push_back(Job {
            schema: id,
            base,
            formals,
            at,
        });
        id
    }

    fn lower_instance(&mut self, job: &Job) {
        let Some(source) = self.schema_defs.get(&job.base).cloned() else {
            return;
        };
        let context = FieldContext {
            formals: &job.formals,
        };
        let at = job.at.clone();
        let (exact, patterns, items, forms) = match source.spec {
            SchemaSpec::Block(block) => {
                let exact = self.lower_exact_fields(&context, job.schema, block, &at);
                let mut patterns = Vec::new();
                for (index, spec) in block.patterns.iter().enumerate() {
                    let field =
                        self.lower_pattern(&context, spec, &at.child("patterns").index(index));
                    patterns.push(field);
                }
                let items = block
                    .items
                    .as_deref()
                    .map(|items| self.lower_expr_text(&context, items));
                let forms = block
                    .forms
                    .iter()
                    .map(|form| {
                        let mut counts = Vec::new();
                        for (name, bounds) in &form.fields {
                            let symbol = self.strings.intern_folded(name);
                            if let Some(ids) = exact.get(&symbol) {
                                counts.push((ids.clone(), card(bounds)));
                            }
                        }
                        for (index, bounds) in &form.patterns {
                            if let Some(id) = index
                                .parse::<usize>()
                                .ok()
                                .and_then(|index| patterns.get(index))
                            {
                                counts.push((Box::new([*id]), card(bounds)));
                            }
                        }
                        let values = form
                            .values
                            .iter()
                            .map(|(key, expected)| {
                                let name = self.strings.intern_folded(key);
                                crate::ir::FormValue {
                                    field: exact[&name][0],
                                    expected: self.strings.intern_verbatim(expected),
                                }
                            })
                            .collect();
                        crate::ir::BlockForm {
                            values,
                            counts: counts.into_boxed_slice(),
                        }
                    })
                    .collect::<Vec<_>>();
                (exact, patterns, items, forms)
            }
            SchemaSpec::List { list } => {
                let items = self.lower_expr_text(&context, list);
                (FxHashMap::default(), Vec::new(), Some(items), Vec::new())
            }
        };
        let reader = match source.spec {
            SchemaSpec::Block(block) => block.reader.as_ref().and_then(|reader| {
                reader
                    .bind(
                        |_, key| {
                            let name = self.strings.intern_folded(key);
                            exact
                                .get(&name)
                                .and_then(|ids| ids.first())
                                .copied()
                                .ok_or(())
                        },
                        |_, index| patterns.get(index).copied().ok_or(()),
                    )
                    .ok()
                    .map(Box::new)
            }),
            SchemaSpec::List { .. } => None,
        };
        let unmatched_key_docs = match source.spec {
            SchemaSpec::Block(block) => block
                .unmatched_key_docs
                .iter()
                .map(|(key, text)| {
                    (
                        self.strings.intern_verbatim(key),
                        self.strings.intern_verbatim(text),
                    )
                })
                .collect(),
            SchemaSpec::List { .. } => Box::default(),
        };
        let schema = &mut self.schemas[job.schema.index()];
        schema.unmatched_key_docs = unmatched_key_docs;
        schema.reader = reader;
        schema.exact = exact;
        schema.patterns = patterns.into_boxed_slice();
        schema.items = items;
        schema.forms = forms.into_boxed_slice();
        schema.open = matches!(source.spec, SchemaSpec::Block(block) if block.open);
    }

    /// Lowers the exact `fields` of one block, expanding its `include` mixins
    /// first so the schema's own declaration overrides a mixin's (§7.2).
    fn lower_exact_fields(
        &mut self,
        context: &FieldContext<'_>,
        _schema: SchemaId,
        block: &crate::source::BlockSchema,
        at: &At,
    ) -> FxHashMap<Symbol, Box<[FieldId]>> {
        let mut merged = Vec::new();
        for mixin_name in &block.include {
            let symbol = self.strings.intern_folded(mixin_name);
            let Some((mixin, mixin_at)) = self.mixins.get(&symbol).cloned() else {
                continue;
            };
            for (key, overloads) in &mixin.fields {
                merged.push((
                    key.clone(),
                    overloads,
                    mixin_at.child("fields").child(key),
                    mixin.field_key_loc.as_deref(),
                ));
            }
        }
        for (key, overloads) in &block.fields {
            let position = merged
                .iter()
                .position(|(existing, _, _, _)| existing.eq_ignore_ascii_case(key));
            let entry = (
                key.clone(),
                overloads,
                at.child("fields").child(key),
                block
                    .field_key_loc
                    .as_deref()
                    .or_else(|| position.and_then(|i| merged[i].3)),
            );
            match position {
                Some(index) => merged[index] = entry,
                None => merged.push(entry),
            }
        }
        let mut exact: FxHashMap<Symbol, Box<[FieldId]>> = FxHashMap::default();
        for (key, overloads, key_at, template) in merged {
            let symbol = self.strings.intern_folded(&key);
            let list: &[FieldSpec] = match overloads {
                FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
                FieldOverloads::Many(fields) => fields.as_slice(),
            };
            let mut ids = Vec::with_capacity(list.len());
            for (index, spec) in list.iter().enumerate() {
                let mut spec_at = key_at.clone();
                if matches!(overloads, FieldOverloads::Many(_)) {
                    spec_at = spec_at.index(index);
                }
                let draft = FieldDraft {
                    spec,
                    key_loc: template.map(|pattern| crate::ir::expand_key_template(pattern, &key)),
                    key: DraftKey::Exact(&key),
                    at: spec_at,
                };
                ids.push(self.lower_field(context, &draft));
            }
            exact.insert(symbol, ids.into_boxed_slice());
        }
        exact
    }

    /// Lowers one authored pattern.
    fn lower_pattern(&mut self, context: &FieldContext<'_>, spec: &FieldSpec, at: &At) -> FieldId {
        let raw_key = spec.key.as_deref().expect("checked pattern key");
        let draft = FieldDraft {
            spec,
            key_loc: None,
            key: DraftKey::Expression(raw_key),
            at: at.clone(),
        };
        self.lower_field(context, &draft)
    }

    // ---- fields ----------------------------------------------------------

    fn lower_field(&mut self, context: &FieldContext<'_>, draft: &FieldDraft<'_>) -> FieldId {
        let spec = draft.spec;
        let key = match draft.key {
            DraftKey::Exact(text) => {
                let text = self.strings.intern_verbatim(text);
                self.intern_matcher(Matcher::Literal(text))
            }
            DraftKey::Expression(raw) => self.lower_expr_text(context, raw),
        };
        let mut value_types = Box::default();
        let value = if let Some(raw) = spec.value.as_deref() {
            let (matcher, types) = self.lower_scalar_value(context, raw);
            value_types = types;
            FieldValue::Scalar(matcher)
        } else if let Some(body) = spec.body.as_deref() {
            // `self` stays a self-reference so the arena needs no
            // self-referential schema edge; `child` resolves it against the
            // schema the field was matched in.
            match parse_schema_ref(body) {
                Ok(reference) if reference.name == "self" => FieldValue::SelfBlock,
                Ok(reference) => match self.ensure_instance(context, &reference) {
                    Some(schema) => FieldValue::Block(schema),
                    None => FieldValue::Scalar(self.opaque()),
                },
                Err(_) => FieldValue::Scalar(self.opaque()),
            }
        } else if let Some(list) = spec.list.as_deref() {
            let items = self.lower_expr_text(context, list);
            let inline = self.inline_schema("$list");
            self.schemas[inline.index()].items = Some(items);
            FieldValue::Block(inline)
        } else {
            FieldValue::Scalar(self.opaque())
        };
        let shorthand = self.field_shorthand(context, draft);
        let def = match (spec.def.as_ref(), shorthand) {
            (Some(source), _) => self.lower_def(source),
            (None, Some((type_id, subtype))) => Some(DefSpec {
                type_id,
                subtype,
                name: DefName::Key,
                strip_prefix: None,
                strip_suffix: None,
            }),
            (None, None) => None,
        };
        let scope = self.scope_effect(spec.scope.as_ref());
        let control = spec
            .control
            .as_ref()
            .map(|control| self.control(context, control));
        let doc = spec
            .doc
            .as_deref()
            .map(|doc| self.strings.intern_verbatim(doc));
        let field = Field {
            decimal_places: spec.decimal_places,
            auto_radix: spec.auto_radix,
            min_literal_id: spec.min_literal_id,
            at_suffix: spec
                .at_suffix
                .as_deref()
                .map(|raw| self.lower_expr_text(context, raw)),
            default: spec
                .default
                .as_deref()
                .map(|s| self.strings.intern_verbatim(s)),
            repeat: spec.repeat,
            repeat_as_reference: spec.repeat_as_reference,
            key_loc: spec
                .key_loc
                .as_deref()
                .or(draft.key_loc.as_deref())
                .map(|s| self.strings.intern_verbatim(s)),
            key,
            value,
            value_types,
            card: card(&spec.card),
            scope,
            def,
            control,
            doc,
            value_doc_type: spec.value_doc_type.as_deref().and_then(|name| {
                let key = self.strings.intern_folded(name);
                self.type_ids.get(&key).copied()
            }),
            severity: spec.severity.unwrap_or(Severity::Error),
            deprecated: matches!(
                spec.deprecated,
                Some(Deprecation::Enabled(true) | Deprecation::Silent)
            ),
            deprecation_diagnostic: (spec.deprecated == Some(Deprecation::Silent)).then_some(false),
            capabilities: spec
                .capabilities
                .iter()
                .map(|name| self.strings.intern_folded(name))
                .collect(),
        };
        let pointer = self.strings.intern_verbatim(&draft.at.pointer);
        let fingerprint = FieldKey {
            key_loc: field.key_loc,
            decimal_places: field.decimal_places,
            auto_radix: field.auto_radix,
            min_literal_id: field.min_literal_id,
            at_suffix: field.at_suffix,
            default: field.default,
            repeat: field.repeat,
            repeat_as_reference: field.repeat_as_reference,
            key: field.key,
            value: field.value,
            value_types: field.value_types.clone(),
            card: field.card,
            scope: field.scope.clone(),
            def: field.def.clone(),
            control: field.control.clone(),
            doc: field.doc,
            value_doc_type: field.value_doc_type,
            severity: field.severity,
            deprecated: field.deprecated,
            deprecation_diagnostic: field.deprecation_diagnostic,
            capabilities: field.capabilities.clone(),
            file: draft.at.file,
            pointer,
        };
        if let Some(existing) = self.field_index.get(&fingerprint) {
            return *existing;
        }
        let id = FieldId(u32::try_from(self.fields.len()).expect("field overflow"));
        self.fields.push(field);
        self.provenance.push(Provenance {
            field: id,
            file: draft.at.file,
            pointer,
        });
        self.field_index.insert(fingerprint, id);
        id
    }

    fn scope_effect(&mut self, source: Option<&crate::source::ScopeEffect>) -> Option<ScopeEffect> {
        let source = source?;
        let mut scopes_in = Vec::new();
        for name in source.scope_in.iter().flatten() {
            scopes_in.push(self.strings.intern_folded(name));
        }
        let push = source
            .push
            .as_deref()
            .map(|push| self.strings.intern_folded(push));
        let mut set = Vec::new();
        for (register, target) in source.set.iter().flatten() {
            let register = self.strings.intern_folded(register);
            let target = self.strings.intern_folded(target);
            set.push((register, target));
        }
        Some(ScopeEffect {
            scopes_in: scopes_in.into_boxed_slice(),
            entry: source
                .entry
                .iter()
                .flatten()
                .map(|name| self.strings.intern_folded(name))
                .collect(),
            push,
            set: set.into_boxed_slice(),
            set_by_bool: source.set_by_bool.as_ref().map(|choice| {
                Box::new(crate::ir::ScopeByBool {
                    field: self.strings.intern_folded(&choice.field),
                    register: self.strings.intern_folded(&choice.register),
                    yes: self.strings.intern_folded(&choice.yes),
                    no: self.strings.intern_folded(&choice.no),
                })
            }),
        })
    }

    fn control(&mut self, context: &FieldContext<'_>, control: &SourceControl) -> Control {
        let guard = control
            .guard
            .as_deref()
            .map(|guard| self.strings.intern_folded(guard));
        let mut chain = Vec::new();
        for link in control.chain.iter().flatten() {
            chain.push(self.strings.intern_folded(link));
        }
        let op = control
            .op
            .as_deref()
            .map(|op| self.strings.intern_folded(op));
        let on = control
            .on
            .as_deref()
            .map(|on| self.strings.intern_folded(on));
        Control {
            kind: control.kind,
            guard,
            chain: chain.into_boxed_slice(),
            op,
            on,
            selector_schema: control
                .selector_schema
                .as_deref()
                .and_then(|name| self.ensure_body(context, name, None)),
        }
    }

    /// A key-position `def<T>` defines the enclosing instance. Scalar and
    /// list `def<T>` matchers define their own values, not the field's key.
    fn field_shorthand(
        &mut self,
        context: &FieldContext<'_>,
        draft: &FieldDraft<'_>,
    ) -> Option<(TypeId, Option<Symbol>)> {
        if let DraftKey::Expression(raw) = draft.key
            && let Ok(parsed) = self.aliases.parse(raw)
            && let Some(shorthand) = self.def_shorthand(context, &parsed)
        {
            return Some(shorthand);
        }
        None
    }

    fn lower_def(&mut self, source: &SourceDef) -> Option<DefSpec> {
        let Ok((type_name, subtype)) = parse_def_type(&source.type_name) else {
            return None;
        };
        let symbol = self.strings.intern_folded(&type_name);
        let type_id = self.type_ids.get(&symbol).copied()?;
        let subtype = subtype.map(|subtype| self.strings.intern_folded(&subtype));
        let name = match source.name.as_deref().map(str::trim) {
            None | Some("key") => DefName::Key,
            Some("file") => DefName::File,
            Some(other) => {
                if let Some((field, separator)) = crate::compile::ordinal_name_parts(other) {
                    DefName::Ordinal {
                        field: self.strings.intern_folded(field),
                        separator: self.strings.intern_verbatim(separator),
                    }
                } else if let Some(field) = other.strip_prefix("field:") {
                    DefName::Field(self.strings.intern_folded(field.trim()))
                } else {
                    DefName::Key
                }
            }
        };
        let strip_prefix = source
            .strip_prefix
            .as_deref()
            .map(|prefix| self.strings.intern_folded(prefix));
        let strip_suffix = source
            .strip_suffix
            .as_deref()
            .map(|suffix| self.strings.intern_folded(suffix));
        Some(DefSpec {
            type_id,
            subtype,
            name,
            strip_prefix,
            strip_suffix,
        })
    }

    /// The `def<T>` shorthand of an expression, if it declares one.
    fn def_shorthand(
        &mut self,
        context: &FieldContext<'_>,
        parsed: &Expr,
    ) -> Option<(TypeId, Option<Symbol>)> {
        for alternative in &parsed.alternatives {
            let Primary::Def(argument) = alternative else {
                continue;
            };
            let segments = argument.segments()?;
            return self.lower_type_path(context, segments);
        }
        None
    }

    /// A synthetic schema standing in for an inline `list` payload. Its
    /// name is reserved (`$…`), so it can never be reached by name.
    fn inline_schema(&mut self, name: &str) -> SchemaId {
        let id = SchemaId(u32::try_from(self.schemas.len()).expect("schema overflow"));
        let name = self.strings.intern_verbatim(name);
        self.schemas.push(Schema {
            name,
            ..Schema::default()
        });
        id
    }

    // ---- expressions -----------------------------------------------------

    fn opaque(&mut self) -> MatcherId {
        self.intern_matcher(Matcher::Opaque)
    }

    fn intern_matcher(&mut self, matcher: Matcher) -> MatcherId {
        let key = matcher_key(&matcher);
        if let Some(existing) = self.matcher_index.get(&key) {
            return *existing;
        }
        let id = MatcherId(u32::try_from(self.matchers.len()).expect("matcher overflow"));
        self.matchers.push(matcher);
        self.matcher_index.insert(key, id);
        id
    }

    fn lower_expr_text(&mut self, context: &FieldContext<'_>, raw: &str) -> MatcherId {
        match self.aliases.parse(raw) {
            Ok(parsed) => self.lower_expr(context, &parsed),
            Err(_) => self.opaque(),
        }
    }

    fn lower_scalar_value(
        &mut self,
        context: &FieldContext<'_>,
        raw: &str,
    ) -> (MatcherId, Box<[ValueType]>) {
        let Ok(source) = expr::parse(raw) else {
            return (self.opaque(), Box::default());
        };
        if !source
            .alternatives
            .iter()
            .any(|part| matches!(part, Primary::Alias(_)))
        {
            let matcher = match self.aliases.expand(source) {
                Ok(parsed) => self.lower_expr(context, &parsed),
                Err(_) => self.opaque(),
            };
            return (matcher, Box::default());
        }

        let mut alternatives = Vec::new();
        let mut value_types = Vec::with_capacity(source.alternatives.len());
        for part in source.alternatives {
            if let Primary::Alias(name) = part {
                let Ok(target) = self.aliases.resolve(&name).cloned() else {
                    return (self.opaque(), Box::default());
                };
                alternatives.extend(
                    target
                        .alternatives
                        .iter()
                        .map(|part| self.lower_primary(context, part)),
                );
                value_types.push(ValueType::Alias(self.strings.intern_folded(&name)));
            } else {
                let Ok(parsed) = self.aliases.expand(Expr {
                    alternatives: vec![part],
                }) else {
                    return (self.opaque(), Box::default());
                };
                let matcher = self.lower_expr(context, &parsed);
                alternatives.push(matcher);
                value_types.push(ValueType::Matcher(matcher));
            }
        }
        (
            self.intern_union(alternatives),
            value_types.into_boxed_slice(),
        )
    }

    fn lower_expr(&mut self, context: &FieldContext<'_>, parsed: &Expr) -> MatcherId {
        if parsed.alternatives.len() == 1 {
            return self.lower_primary(context, &parsed.alternatives[0]);
        }
        let mut alternatives = Vec::with_capacity(parsed.alternatives.len());
        for alternative in &parsed.alternatives {
            alternatives.push(self.lower_primary(context, alternative));
        }
        self.intern_union(alternatives)
    }

    fn intern_union(&mut self, alternatives: Vec<MatcherId>) -> MatcherId {
        if let [only] = alternatives.as_slice() {
            return *only;
        }
        self.intern_matcher(Matcher::Union(alternatives.into_boxed_slice()))
    }

    fn lower_primary(&mut self, context: &FieldContext<'_>, primary: &Primary) -> MatcherId {
        let matcher = match primary {
            Primary::Scalar { kind, range } => match kind {
                ScalarKind::Scalar => Matcher::Scalar,
                ScalarKind::Int => Matcher::Int {
                    min: int_bound(*range, |range| range.min),
                    max: int_bound(*range, |range| range.max),
                },
                ScalarKind::Float | ScalarKind::Decimal => Matcher::Float {
                    decimal: *kind == ScalarKind::Decimal,
                    min: float_bound(*range, |range| range.min),
                    max: float_bound(*range, |range| range.max),
                },
                ScalarKind::Bool => Matcher::Bool,
                ScalarKind::Date => Matcher::Date,
                ScalarKind::Loc => Matcher::Loc,
                ScalarKind::Link => Matcher::Link,
            },
            Primary::Ref(argument) => self.lower_ref_argument(context, argument),
            Primary::Def(argument) => match argument.segments() {
                Some(segments) => match self.lower_type_path(context, segments) {
                    Some((type_id, subtype)) => Matcher::Def { type_id, subtype },
                    None => Matcher::Opaque,
                },
                None => Matcher::Opaque,
            },
            Primary::Enum(argument) => {
                let name = first_name(argument).unwrap_or_default();
                let symbol = self.strings.intern_folded(&name);
                match self.enum_ids.get(&symbol).copied() {
                    Some(id) => Matcher::Enum { id },
                    None => Matcher::Opaque,
                }
            }
            Primary::Scope(argument) => {
                let name = first_name(argument).unwrap_or_default();
                let scope = (name != "any").then(|| self.strings.intern_folded(&name));
                if let Some([_, Segment::Name(operands)]) = argument.segments() {
                    let symbol = self.strings.intern_folded(operands);
                    Matcher::ScopedEnum {
                        scope,
                        id: self.enum_ids[&symbol],
                    }
                } else {
                    Matcher::Scope(scope)
                }
            }
            Primary::Path { category } => Matcher::Path(
                category
                    .as_deref()
                    .map(|category| self.strings.intern_folded(category)),
            ),
            Primary::Literal(parts) => {
                let mut lowered = Vec::with_capacity(parts.len());
                for part in parts {
                    lowered.push(match part {
                        LiteralPart::Text(text) => {
                            PatternPart::Text(self.strings.intern_verbatim(text))
                        }
                        LiteralPart::Hole(hole) => {
                            PatternPart::Hole(self.lower_expr(context, hole))
                        }
                    });
                }
                match lowered.as_slice() {
                    [] => Matcher::Literal(self.strings.intern_verbatim("")),
                    [PatternPart::Text(text)] => Matcher::Literal(*text),
                    _ => Matcher::Pattern(lowered.into_boxed_slice()),
                }
            }
            Primary::Query(query) => {
                let reference = SchemaRef {
                    name: query.schema.clone(),
                    args: Vec::new(),
                };
                let Some(schema) = self.ensure_instance(context, &reference) else {
                    return self.opaque();
                };
                Matcher::Query(crate::query::FieldQuery {
                    schema,
                    projection: match query.projection {
                        expr::QueryProjection::Keys => crate::query::QueryProjection::Keys,
                        expr::QueryProjection::Values => crate::query::QueryProjection::Values,
                    },
                    selector: query.selector.as_ref().map(|selector| match selector {
                        expr::QuerySelector::Literal(key) => {
                            crate::query::QuerySelector::Literal(self.strings.intern_folded(key))
                        }
                        expr::QuerySelector::Sibling(name) => {
                            crate::query::QuerySelector::Sibling(self.strings.intern_folded(name))
                        }
                    }),
                    exact_case: query.exact_case,
                    scope_accepts: query
                        .scope_accepts
                        .as_ref()
                        .map(|scope| self.strings.intern_folded(scope)),
                    shape: query.shape.map(|shape| match shape {
                        expr::QueryShape::Scalar => crate::ir::Shape::Scalar,
                        expr::QueryShape::Block => crate::ir::Shape::Block,
                    }),
                    value_kind_any: query
                        .value_kind_any
                        .iter()
                        .map(|kind| match kind {
                            expr::QueryValueKind::Int => crate::query::QueryValueKind::Int,
                            expr::QueryValueKind::Float => crate::query::QueryValueKind::Float,
                            expr::QueryValueKind::Bool => crate::query::QueryValueKind::Bool,
                        })
                        .collect(),
                    call_args_none: query.call_args_none,
                    capability: query
                        .capability
                        .as_ref()
                        .map(|capability| self.strings.intern_folded(capability)),
                })
            }
            Primary::Param(param) => match self.resolve_param(context, param) {
                Some(symbol) => match self.type_ids.get(&symbol).copied() {
                    Some(type_id) => Matcher::Ref(RefTarget::Type {
                        type_id,
                        subtype: None,
                        strip_prefix: None,
                    }),
                    None => Matcher::Opaque,
                },
                None => Matcher::Opaque,
            },
            Primary::Alias(_) => unreachable!("aliases expand before lowering"),
        };
        self.intern_matcher(matcher)
    }

    fn lower_ref_argument(&mut self, context: &FieldContext<'_>, argument: &Argument) -> Matcher {
        match argument {
            Argument::Path(segments) => match self.lower_type_path(context, segments) {
                Some((type_id, subtype)) => Matcher::Ref(RefTarget::Type {
                    type_id,
                    subtype,
                    strip_prefix: None,
                }),
                None => Matcher::Opaque,
            },
            Argument::Stripped {
                segments,
                strip_prefix,
            } => {
                let strip_prefix = self.strings.intern_folded(strip_prefix);
                match self.lower_type_path(context, segments) {
                    Some((type_id, subtype)) => Matcher::Ref(RefTarget::Type {
                        type_id,
                        subtype,
                        strip_prefix: Some(strip_prefix),
                    }),
                    None => Matcher::Opaque,
                }
            }
        }
    }

    /// Resolves a dotted type path, substituting formal parameters.
    fn lower_type_path(
        &mut self,
        context: &FieldContext<'_>,
        segments: &[Segment],
    ) -> Option<(TypeId, Option<Symbol>)> {
        let mut names = Vec::with_capacity(segments.len());
        for segment in segments {
            match segment {
                Segment::Name(name) => names.push(self.strings.intern_folded(name)),
                Segment::Param(param) => names.push(self.resolve_param(context, param)?),
            }
        }
        let type_id = self.type_ids.get(names.first()?).copied()?;
        Some((type_id, names.get(1).copied()))
    }

    /// The concrete name a `$name` formal parameter stands for.
    fn resolve_param(&mut self, context: &FieldContext<'_>, param: &Param) -> Option<Symbol> {
        let name = self.strings.intern_folded(&param.name);
        context
            .formals
            .iter()
            .find(|(formal, _)| *formal == name)
            .and_then(|(_, value)| *value)
    }

    fn resolve_actual(&mut self, context: &FieldContext<'_>, actual: &Actual) -> Option<Symbol> {
        match actual {
            Actual::Name(name) => Some(self.strings.intern_folded(name)),
            Actual::Param { name } => self.resolve_param(context, &Param { name: name.clone() }),
        }
    }

    fn lower_template(
        &mut self,
        context: &FieldContext<'_>,
        parts: &[LiteralPart],
        at: &At,
    ) -> Box<[PatternPart]> {
        let _ = at;
        let mut lowered = Vec::with_capacity(parts.len());
        for part in parts {
            lowered.push(match part {
                LiteralPart::Text(text) => PatternPart::Text(self.strings.intern_verbatim(text)),
                LiteralPart::Hole(hole) => {
                    let matcher = match self.aliases.expand(hole.clone()) {
                        Ok(parsed) => self.lower_expr(context, &parsed),
                        Err(_) => self.opaque(),
                    };
                    PatternPart::Hole(matcher)
                }
            });
        }
        lowered.into_boxed_slice()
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
mod tests {
    use super::*;
    use crate::ir::{RefTarget, Shape};
    use text::LogicalPath;

    /// A miniature of the real `events` + `on_actions` + `decisions` sources:
    /// every construct phase 3 lowers specially appears here in the shape the
    /// migrated corpus spells it.
    const SAMPLE: &str = r#"{
  "files": {
    "events": {
      "path": "events",
      "ext": "txt",
      "root": "event_file"
    },
    "on_actions": {
      "path": "common/on_actions",
      "ext": "txt",
      "resolution": "replace-by-path",
      "root": "on_actions_file"
    },
    "decisions": {
      "path": "decisions",
      "ext": "txt",
      "root": "decision_file"
    },
    "localisation": {
      "path": "localisation",
      "ext": "yml",
      "parser": "localisation"
    }
  },
  "enums": {
    "on_actions_country": [
      "on_startup"
    ],
    "on_actions_province": [
      "on_province_religion_converted"
    ],
    "on_actions_unit": [
      "on_battle_won_unit"
    ]
  },
  "mixins": {
    "gated": {
      "fields": {
        "potential": {
          "body": "trigger",
          "card": "0..1"
        }
      }
    }
  },
  "schemas": {
    "event_file": {
      "fields": {
        "namespace": {
          "value": "scalar",
          "card": "0..1"
        },
        "country_event": {
          "def": {
            "type": "event.country",
            "name": "field:id"
          },
          "scope": {
            "set": {
              "root": "country",
              "this": "country"
            }
          },
          "body": "event_body",
          "card": "0..*"
        },
        "province_event": {
          "def": {
            "type": "event.province",
            "name": "field:id"
          },
          "scope": {
            "set": {
              "root": "province",
              "this": "province"
            }
          },
          "body": "event_body",
          "card": "0..*"
        }
      }
    },
    "event_body": {
      "include": [
        "gated"
      ],
      "fields": {
        "id": {
          "value": "scalar",
          "card": "1"
        },
        "is_triggered_only": {
          "value": "bool",
          "card": "0..1"
        },
        "mean_time_to_happen": {
          "body": "mtth",
          "card": "0..1"
        },
        "option": {
          "body": "event_option",
          "card": "0..*"
        },
        "desc": [
          {
            "value": "loc",
            "card": "0..*"
          },
          {
            "body": "conditional_desc",
            "card": "0..*"
          }
        ]
      }
    },
    "event_option": {
      "fields": {
        "name": {
          "value": "loc",
          "card": "1"
        }
      }
    },
    "conditional_desc": {
      "fields": {
        "trigger": {
          "body": "trigger",
          "card": "0..1"
        },
        "desc": {
          "value": "loc",
          "card": "1"
        }
      }
    },
    "mtth": {
      "include": [
        "gated"
      ],
      "fields": {
        "months": {
          "value": "int[0..]",
          "card": "0..1"
        }
      }
    },
    "trigger": {
      "patterns": [
        {
          "key": "link",
          "body": "self",
          "card": "0..*"
        }
      ]
    },
    "effect": {
      "patterns": [
        {
          "key": "link",
          "body": "self",
          "card": "0..*"
        }
      ]
    },
    "on_actions_file": {
      "patterns": [
        {
          "key": "enum<on_actions_country>",
          "body": "on_action_body<country>",
          "card": "0..1"
        },
        {
          "key": "enum<on_actions_province>",
          "body": "on_action_body<province>",
          "card": "0..1"
        },
        {
          "key": "enum<on_actions_unit>",
          "body": "on_action_body<unit>",
          "card": "0..1"
        },
        {
          "key": "'on_harmonized_{scalar}'",
          "body": "on_action_body<country>",
          "card": "0..1"
        }
      ]
    },
    "on_action_body<S>": {
      "fields": {
        "events": {
          "list": "ref<event.$S>",
          "card": "0..*"
        },
        "random_events": {
          "body": "random_events<$S>",
          "card": "0..1"
        }
      }
    },
    "random_events<S>": {
      "patterns": [{"key":"int", "value":"ref<event.$S> | '0'", "card":"0..*"}]
    },
    "decision_entries": {
      "patterns": [{"key":"def<decision>", "body":"decision_body", "card":"0..*"}]
    },
    "decision_file": {
      "fields": {
        "country_decisions": {
          "body": "decision_entries",
          "card": "0..1"
        }
      }
    },
    "decision_body": {
      "fields": {
        "potential": {
          "body": "trigger",
          "card": "1"
        },
        "effect": {
          "body": "effect",
          "card": "1"
        },
        "major": {
          "value": "'yes'",
          "card": "0..1"
        },
        "color": {
          "list": "int[0..]",
          "card": "0..1"
        }
      }
    }
  },
  "types": {
    "event": {
      "resolution": "replace",
      "subtypes": {
        "country": {},
        "province": {},
        "triggered": {}
      }
    },
    "event_target": {
      "open": true
    },
    "decision": {
      "impl": {
        "Localised": {
          "name": {
            "loc": "$_title",
            "required": true
          }
        }
      }
    },
    "scripted_effect": {
      "impl": {
        "Template": {
          "body": "effect"
        }
      }
    }
  },
  "traits": {
    "Localised": {},
    "Template": {}
  },
  "scopes": {
    "types": [
      "country",
      "province",
      "unit",
      "district"
    ],
    "registers": {
      "root": {
        "role": "root"
      },
      "this": {
        "role": "current"
      },
      "prev": {
        "role": "previous",
        "chain": true
      }
    },
    "links": {
      "owner": {
        "from": [
          "province",
          "unit"
        ],
        "to": "country"
      },
      "event_target:{ref<event_target>}": {
        "from": [
          "any"
        ],
        "to": "any"
      }
    },
    "compat": [
      {
        "actual": "district",
        "expected": "province"
      }
    ]
  }
}"#;

    fn sample() -> Vec<(String, RuleFile)> {
        vec![(
            "events.json".to_owned(),
            serde_json::from_str(SAMPLE).expect("the sample parses"),
        )]
    }

    fn lower_sample() -> RulesIr {
        let mut game = GameConfig::default();
        game.profile.game_id = "eu4".to_owned();
        lower(&sample(), game).expect("the sample lowers")
    }

    fn symbol(ir: &RulesIr, text: &str) -> Symbol {
        ir.strings().lookup_folded(text).expect("interned")
    }

    #[test]
    fn file_instance_preserves_open_body_and_declared_entry_scope() {
        let source = serde_json::from_str::<RuleFile>(
            r#"{
  "scopes": {
    "types": [
      "country"
    ],
    "registers": {
      "root": {
        "role": "root"
      },
      "this": {
        "role": "current"
      }
    }
  },
  "files": {
    "history": {
      "path": "history/countries",
      "ext": "txt",
      "root": {
        "body": "history_body",
        "card": "1",
        "scope": {
          "set": {
            "root": "country",
            "this": "country"
          }
        }
      }
    }
  },
  "schemas": {
    "history_body": {
      "open": true
    }
  }
}"#,
        )
        .expect("source");
        let ir = lower(&[("history.json".into(), source)], GameConfig::default())
            .expect("checked lowering");
        let path = text::LogicalPath::parse("history/countries/Test.txt").unwrap();
        let (_, file) = ir.file_rule(&path).expect("file");
        let RootRule::Instance {
            body: Some(body),
            scope: Some(scope),
            ..
        } = &file.root
        else {
            panic!("file instance must preserve its scope and body");
        };
        assert!(ir.schema(*body).open);
        assert_eq!(scope.set.len(), 2);
        assert!(
            scope
                .set
                .iter()
                .all(|(_, value)| ir.strings().resolve(*value) == "country")
        );
        let bytes = serde_json::to_vec(&ir).expect("baked payload");
        let decoded = RulesIr::from_baked(&bytes).expect("decode");
        assert_eq!(decoded.file_rule(&path).unwrap().1.root, file.root);
        assert!(decoded.schema(*body).open);
    }

    #[test]
    fn parameter_notes_survive_baking_without_creating_signature_or_symbol_entries() {
        let source: RuleFile = serde_json::from_str(r#"{
            "types":{"script":{"parameter_docs":{"direct":{"K":"Key."}, "linked":"fields"}}},
            "enums":{"seasons":{"members":["summer"], "docs":{"summer":"Hot."}}},
            "schemas":{"fields":{"fields":{"season":{"card":"1", "value":"enum<seasons>", "doc":"Time of year."}}}}
        }"#).unwrap();
        let ir = lower(&[("params.json".into(), source)], GameConfig::default()).unwrap();
        let ir = RulesIr::from_baked(&serde_json::to_vec(&ir).unwrap()).unwrap();
        assert_eq!(
            ir.parameter_doc("script", "DIRECT", "K", None),
            Some("Key.")
        );
        assert_eq!(ir.parameter_doc("script", "direct", "k", None), None);
        assert_eq!(ir.parameter_doc("script", "linked", "SEASON", None), None);
        assert_eq!(
            ir.parameter_doc("script", "linked", "season", None),
            Some("Time of year.")
        );
        assert_eq!(
            ir.parameter_doc("script", "linked", "season", Some("summer")),
            Some("Hot.")
        );
        assert_eq!(
            ir.parameter_doc("script", "linked", "season", Some("other")),
            Some("Time of year.")
        );
        let ty = ir.type_info(ir.type_by_name("script").unwrap());
        assert!(ty.builtin.is_empty() && ty.definition_suggestions.is_empty());
    }

    #[test]
    fn instance_docs_survive_baking_and_follow_name_identity() {
        let source: RuleFile = serde_json::from_str(r#"{
            "files": {"examples": {"path":"examples", "ext":"txt", "root":"root"}},
            "types": {
                "script": {"case_sensitive": true, "docs": {"DoThis": "Exact."}, "suggest_documented_names": true,
                           "doc_prefixes": {"Do": "All actions.", "DoT": "Some actions."}},
                "numbered": {"numeric_id_max": 1000, "builtin": ["test.01"], "docs": {"test.02": "Number two."}},
                "exact": {"case_sensitive": true, "builtin": ["Fixed"]}
            },
            "enums": {
                "hook": {"members": ["onStart", "onEnd"], "docs": {"onStart": "At startup."}},
                "setting": {"case_sensitive": true, "members": ["Name"], "docs": {"Name": "Exact name."}}
            },
            "schemas": {"root": {"unmatched_key_docs": {"OldName": "No known reader."}, "patterns": [
                {"key":"enum<hook> | enum<setting>", "card":"0..*", "value":"scalar"}
            ]}}
        }"#).unwrap();
        let ir = lower(&[("data.json".into(), source)], GameConfig::default()).unwrap();
        let original_hash = ir.rule_hash();
        let ir = RulesIr::from_baked(&serde_json::to_vec(&ir).unwrap()).unwrap();
        assert_eq!(ir.rule_hash(), original_hash);
        assert_eq!(ir.symbol_doc("script", "DoThis"), Some("Exact."));
        assert_eq!(ir.symbol_doc("script", "dothis"), None);
        assert_eq!(ir.symbol_doc("script", "DoThat"), Some("Some actions."));
        assert_eq!(ir.symbol_doc("script", "DoOther"), Some("All actions."));
        assert_eq!(ir.symbol_doc("numbered", "TEST.+002"), Some("Number two."));
        let suggested = &ir
            .type_info(ir.type_by_name("script").unwrap())
            .definition_suggestions;
        assert_eq!(suggested.len(), 1);
        assert_eq!(ir.strings().resolve(suggested[0]), "DoThis");
        assert!(
            ir.type_info(ir.type_by_name("numbered").unwrap())
                .definition_suggestions
                .is_empty()
        );
        assert!(
            ir.type_info(ir.type_by_name("script").unwrap())
                .builtin
                .is_empty()
        );
        let numbered = ir.type_by_name("numbered").unwrap();
        assert!(ir.is_builtin_member(numbered, "TEST.1"));
        assert!(!ir.is_builtin_member(numbered, "test.2"));
        let exact = ir.type_by_name("exact").unwrap();
        assert!(ir.is_builtin_member(exact, "Fixed"));
        assert!(!ir.is_builtin_member(exact, "fixed"));
        assert!(!ir.is_builtin_member(ir.type_by_name("script").unwrap(), "DoThis"));
        let root_id = ir.schema_by_name("root").unwrap();
        assert_eq!(
            ir.unmatched_key_doc(root_id, "OldName"),
            Some("No known reader.")
        );
        assert_eq!(ir.unmatched_key_doc(root_id, "oldname"), None);
        let root = ir.schema(root_id);
        let key = ir.field(root.patterns[0]).key;
        assert_eq!(ir.member_doc(key, "ONSTART"), Some("At startup."));
        assert_eq!(ir.member_doc(key, "onEnd"), None);
        assert_eq!(ir.member_doc(key, "name"), None);
        assert_eq!(ir.member_doc(key, "Name"), Some("Exact name."));
    }

    #[test]
    fn def_positions_are_collected_with_provenance() {
        let ir = lower_sample();
        let event = ir.type_by_name("event").expect("the event type");
        let event_file = ir.schema_by_name("event_file").expect("event_file");

        let country_event = ir
            .lookup(event_file, "country_event", Shape::Block)
            .next()
            .expect("the country_event def position");
        let def = ir.field(country_event).def.as_ref().expect("a def");
        assert_eq!(def.type_id, event);
        assert_eq!(def.subtype, Some(symbol(&ir, "country")));
        assert_eq!(def.name, DefName::Field(symbol(&ir, "id")));

        let provenance = ir.provenance_of(country_event).expect("provenance");
        assert_eq!(ir.strings().resolve(provenance.file), "events.json");
        assert_eq!(
            ir.strings().resolve(provenance.pointer),
            "/schemas/event_file/fields/country_event"
        );

        // A definition in a pattern key is reached through the child schema.
        let decision = ir.type_by_name("decision").expect("the decision type");
        let decision_file = ir.schema_by_name("decision_file").expect("decision_file");
        let wrapper = ir
            .lookup(decision_file, "country_decisions", Shape::Block)
            .next()
            .expect("the decision wrapper");
        let entries = ir
            .child(wrapper, decision_file)
            .expect("the decision schema");
        let entry = ir.schema(entries).patterns[0];
        let def = ir.field(entry).def.as_ref().expect("a pattern def");
        assert_eq!(def.type_id, decision);
        assert_eq!(def.subtype, None);
        assert_eq!(def.name, DefName::Key);
        assert!(matches!(
            ir.matcher(ir.field(entry).key),
            Matcher::Def { .. }
        ));

        // `include` expanded the mixin, and the field keeps the mixin's origin.
        let potential = ir
            .lookup(
                ir.schema_by_name("event_body").expect("event_body"),
                "potential",
                Shape::Block,
            )
            .next()
            .expect("the mixin field");
        assert_eq!(
            ir.strings()
                .resolve(ir.provenance_of(potential).expect("provenance").pointer),
            "/mixins/gated/fields/potential"
        );
        // The same mixin contributing to a second schema shares one field.
        let mtth = ir.schema_by_name("mtth").expect("mtth");
        assert_eq!(
            ir.lookup(mtth, "potential", Shape::Block).next(),
            Some(potential)
        );
    }

    #[test]
    fn link_patterns_stay_self_blocks_and_resolve_scopes() {
        let ir = lower_sample();
        let province = symbol(&ir, "province");
        let unit = symbol(&ir, "unit");
        let country = symbol(&ir, "country");
        let district = symbol(&ir, "district");
        assert!(ir.scopes_compatible(district, province));
        assert!(!ir.scopes_compatible(province, district));

        let trigger = ir.schema_by_name("trigger").expect("trigger");
        let pattern = ir.schema(trigger).patterns[0];
        assert!(matches!(ir.matcher(ir.field(pattern).key), Matcher::Link));
        assert_eq!(ir.field(pattern).value, FieldValue::SelfBlock);
        assert_eq!(ir.child(pattern, trigger), Some(trigger));

        let owner = ir
            .scopes
            .link(ir.strings(), symbol(&ir, "owner"))
            .expect("owner");
        assert_eq!(
            owner.from.to_vec(),
            vec![ScopeRef::Type(province), ScopeRef::Type(unit)]
        );
        assert_eq!(owner.to, ScopeRef::Type(country));
        assert!(!owner.is_template());
        assert!(ir.scope_matches(Some(country), "owner"));
        assert!(!ir.scope_matches(Some(province), "owner"));

        let template = ir
            .scopes
            .links
            .iter()
            .find(|link| link.is_template())
            .expect("the event_target template link");
        assert_eq!(
            ir.strings().resolve(template.name),
            "event_target:{ref<event_target>}"
        );
        let [PatternPart::Text(prefix), PatternPart::Hole(hole)] = template.pattern.as_ref() else {
            panic!("the template is text + one hole");
        };
        assert_eq!(ir.strings().resolve(*prefix), "event_target:");
        assert!(matches!(
            ir.matcher(*hole),
            Matcher::Ref(RefTarget::Type { type_id, .. })
                if Some(*type_id) == ir.type_by_name("event_target")
        ));
    }

    #[test]
    fn lookup_dispatches_by_shape() {
        let ir = lower_sample();
        let event_body = ir.schema_by_name("event_body").expect("event_body");

        // `desc` carries two overloads of different shapes (§3.2).
        let scalar = ir
            .lookup(event_body, "desc", Shape::Scalar)
            .collect::<Vec<_>>();
        let block = ir
            .lookup(event_body, "desc", Shape::Block)
            .collect::<Vec<_>>();
        assert_eq!(scalar.len(), 1);
        assert_eq!(block.len(), 1);
        assert_ne!(scalar[0], block[0]);
        assert!(matches!(ir.field(scalar[0]).value, FieldValue::Scalar(_)));
        assert!(matches!(ir.field(block[0]).value, FieldValue::Block(_)));
        assert_eq!(
            ir.lookup(event_body, "DESC", Shape::Scalar).count(),
            1,
            "keys are case-insensitive"
        );

        // A pattern answers only the shapes it describes.
        let trigger = ir.schema_by_name("trigger").expect("trigger");
        assert_eq!(ir.lookup(trigger, "owner", Shape::Block).count(), 1);
        assert_eq!(ir.lookup(trigger, "owner", Shape::Scalar).count(), 0);
        assert_eq!(
            ir.lookup(trigger, "owner", Shape::Block).next(),
            Some(ir.schema(trigger).patterns[0])
        );
    }

    #[test]
    fn file_rules_select_the_root_schema() {
        let ir = lower_sample();
        let events = LogicalPath::parse("events/1.txt").expect("a logical path");
        assert_eq!(
            ir.root_schema(&events),
            ir.schema_by_name("event_file"),
            "the events root is the event_file schema"
        );

        let on_actions = LogicalPath::parse("common/on_actions/x.txt").expect("a logical path");
        let (index, rule) = ir.file_rule(&on_actions).expect("an on_actions rule");
        assert_eq!(rule.resolution, FileResolution::ReplaceByPath);
        assert_eq!(
            ir.files[index].root,
            RootRule::Schema(ir.schema_by_name("on_actions_file").unwrap())
        );

        let localisation = LogicalPath::parse("localisation/x.yml").expect("a logical path");
        assert!(matches!(
            ir.root_rule(&localisation),
            Some(RootRule::Opaque)
        ));
        assert_eq!(ir.root_schema(&localisation), None);
    }

    #[test]
    fn lowering_refuses_erroring_sources() {
        let json = r#"{ "schemas": { "s": { "fields": {
          "a": { "value": "ref<missing>", "card": "0..1" } } } } }"#;
        let sources = vec![(
            "bad.json".to_owned(),
            serde_json::from_str(json).expect("parses"),
        )];
        let failure = lower(&sources, GameConfig::default()).expect_err("refuses to lower");
        assert!(failure.diagnostics().iter().any(|diagnostic| {
            diagnostic.code == crate::compile::DiagnosticCode::UndefinedReference
        }));
    }

    /// The real first-party corpus lowers, and its key constructs survive.
    #[test]
    fn the_first_party_corpus_lowers() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rules/eu4");
        let sources =
            crate::bundle::load_directory(&directory).expect("first-party source directory");
        let ir = lower(&sources.files, sources.game).expect("rules/eu4 lowers");

        assert_eq!(
            ir.files.len(),
            sources
                .files
                .iter()
                .map(|(_, file)| file.files.len())
                .sum::<usize>(),
            "every `files` entry survives, including the dedicated .gfx rule"
        );
        let (_, gfx) = ir
            .file_rule(&LogicalPath::parse("interface/test.gfx").unwrap())
            .expect("interface .gfx files are classified");
        assert!(
            matches!(gfx.root, RootRule::Schema(schema) if ir.strings().resolve(ir.schema(schema).name) == "sprite_file")
        );
        assert!(ir.schemas.len() > 1_000, "{} schemas", ir.schemas.len());
        // Restored inherited patterns and explicit rebasing of wrapper `self`
        // bodies add authored positions beyond the initial conversion. Keep
        // a bounded arena budget so accidental flattening still fails loudly.
        assert!(
            (5_000..16_000).contains(&ir.fields.len()),
            "{} fields, including restored patterns and wrapper overrides",
            ir.fields.len()
        );
        assert!(
            ir.matchers.len() < 5_000,
            "the matcher arena deduplicates: {} matchers",
            ir.matchers.len()
        );
        assert_eq!(
            ir.provenance.len(),
            ir.fields.len(),
            "every field has one origin"
        );
        assert!(
            ir.strings().lookup_verbatim("$unbound").is_none(),
            "no instance argument is left unbound"
        );
        assert_eq!(
            ir.type_info(ir.type_by_name("event").expect("event"))
                .subtypes
                .len(),
            4
        );
        assert_eq!(
            ir.scopes.links.len(),
            21,
            "global scope links survive; context-specific iterators remain fields"
        );

        let values = ir
            .scopes
            .links
            .iter()
            .filter(|link| link.value_only)
            .map(|link| ir.strings().resolve(link.name))
            .collect::<Vec<_>>();
        assert_eq!(values, ["capital"]);
        assert!(ir.scopes.single_link_keys);

        // Authored scope groups instantiate the same parameterised body. Every
        // row stays covered exactly once, with its entry scope preserved.
        assert!(
            ir.enum_by_name("on_actions").is_none(),
            "unused column table is removed"
        );
        let file = ir
            .schema_by_name("on_actions_file")
            .expect("on_actions_file");
        let mut group_rows = std::collections::BTreeMap::new();
        let mut all_rows = std::collections::BTreeSet::new();
        let mut template_patterns = 0;
        for id in ir.schema(file).patterns.iter() {
            let field = ir.field(*id);
            // Static names and a dynamic fallback with the same scope use a
            // single field so an invalid child is diagnosed only once.
            let (id, shared) = match ir.matcher(field.key) {
                Matcher::Enum { id } => (*id, false),
                Matcher::Union(keys) => {
                    let [names, template] = keys.as_ref() else {
                        panic!("expected an enum and a callback template");
                    };
                    assert!(matches!(ir.matcher(*template), Matcher::Pattern(_)));
                    template_patterns += 1;
                    let Matcher::Enum { id } = ir.matcher(*names) else {
                        panic!("expected a static callback group");
                    };
                    (*id, true)
                }
                other => panic!("unexpected on-action pattern {other:?}"),
            };
            let members = ir
                .enum_info(id)
                .rows
                .iter()
                .map(|row| row.name)
                .collect::<Vec<_>>();
            for member in &members {
                assert!(
                    all_rows.insert(*member),
                    "on-action groups must be disjoint"
                );
                let name = ir.strings().resolve(*member);
                assert!(
                    ir.enum_doc(id, name).is_some(),
                    "missing on-action note for {name}"
                );
            }
            let FieldValue::Block(body) = field.value else {
                panic!("a grouped pattern has a block body");
            };
            let schema = ir.schema(body);
            assert_eq!(ir.strings().resolve(schema.name), "on_action_body");
            let scope = field.scope.as_ref().expect("on-action entry scope");
            let registers: &[_] = if shared {
                &["root", "this", "from", "prev"]
            } else {
                &["root", "this"]
            };
            for &register in registers {
                assert!(scope.set.iter().any(|(name, value)| {
                    ir.strings().resolve(*name) == register && *value == schema.arguments[0]
                }));
            }
            assert!(field.def.is_some(), "on-actions are indexed definitions");
            let group = ir.strings().resolve(ir.enum_info(id).name);
            assert_eq!(
                ir.strings().resolve(schema.arguments[0]),
                if matches!(group, "on_actions_province" | "on_actions_special_unit") {
                    "province"
                } else {
                    "country"
                }
            );
            assert_eq!(shared, group == "on_actions_country_self");
            if group == "on_actions_special_unit" {
                assert!(scope.set.iter().any(|(key, value)| {
                    ir.strings().resolve(*key) == "from"
                        && ir.strings().resolve(*value) == "country"
                }));
            }
            assert!(group_rows.insert(group, members.len()).is_none());
        }
        // Specific callbacks can set ROOT, THIS and FROM independently.
        for (&name, ids) in &ir.schema(file).exact {
            assert!(all_rows.insert(name), "callback also has a default scope");
            assert_eq!(ids.len(), 1);
            let field = ir.field(ids[0]);
            assert!(field.def.is_some());
            let FieldValue::Block(body) = field.value else {
                panic!("an on-action has a block body");
            };
            let schema = ir.schema(body);
            let scope = field.scope.as_ref().expect("callback entry scope");
            let current = scope
                .set
                .iter()
                .find(|(key, _)| ir.strings().resolve(*key) == "this")
                .unwrap()
                .1;
            if ir.strings().resolve(current) == "none" {
                assert_eq!(ir.strings().resolve(name), "on_trade_company_investment");
                assert_eq!(ir.strings().resolve(schema.name), "effect");
            } else {
                assert_eq!(ir.strings().resolve(schema.name), "on_action_body");
                assert_eq!(schema.arguments.as_ref(), &[current]);
            }
        }
        assert_eq!(all_rows.len(), 256, "all static callbacks survive");
        assert_eq!(
            template_patterns, 1,
            "the on_harmonized template stays one pattern"
        );
        assert_eq!(
            group_rows,
            std::collections::BTreeMap::from([
                ("on_actions_country", 52),
                ("on_actions_country_self", 11),
                ("on_actions_province", 13),
                ("on_actions_special_unit", 20),
            ]),
            "every on_actions row lands in exactly one group"
        );
        assert_eq!(ir.schema_instances("on_action_body").count(), 3);

        // Roots and scope links survive the corpus.
        assert!(
            ir.root_schema(&LogicalPath::parse("events/1.txt").unwrap())
                .is_some()
        );
        assert!(
            ir.root_schema(&LogicalPath::parse("decisions/a.txt").unwrap())
                .is_some()
        );
        let trigger = ir.schema_by_name("trigger").expect("the trigger schema");
        assert!(
            ir.schema(trigger)
                .patterns
                .iter()
                .any(|id| { matches!(ir.matcher(ir.field(*id).key), Matcher::Link) })
        );
        assert!(ir.scopes.links.iter().any(crate::ir::LinkInfo::is_template));
    }
}
