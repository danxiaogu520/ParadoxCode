//! Compile-time semantic checks for rules-v2 sources
//! (`crates/rules/LANGUAGE.md` §10).
//!
//! [`check`] parses every mini-syntax string with provenance (source file +
//! JSON pointer + expression-internal column) and then runs the five
//! normative semantic checks of §10.1, plus the cross-source duplicate-name
//! rule of §1. Nothing here lowers to the runtime IR; the pass is the
//! `rulec check` payload.

mod blocks;
mod fields;
mod symbols;
mod syntax;
mod validation;

use syntax::{expr_params, first_param, is_ident};
pub(crate) use syntax::{
    first_name, ordinal_name_parts, parse_card, parse_def_name, parse_def_type, parse_schema_key,
    parse_schema_ref,
};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::expr::{self, Expr, Primary};
use crate::source::{
    EnumSpec, FieldOverloads, FieldSpec, ImplSpec, ImplValue, MixinSpec, RuleFile, SchemaSpec,
    Severity, TraitSpec, TypeSpec,
};

/// One compile diagnostic: provenance plus the finding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    /// Error, warning, or info.
    pub severity: Severity,
    /// Which check (or parse) reported the finding.
    pub code: DiagnosticCode,
    /// Human-readable description.
    pub message: String,
    /// Source file name in the loaded rule bundle.
    pub file: String,
    /// JSON pointer of the offending value.
    pub pointer: String,
    /// 1-based column within the expression, for parse errors only.
    pub column: Option<usize>,
}

/// The closed set of `rulec` compile diagnostics (`crates/rules/LANGUAGE.md`
/// §11). These are rule-source diagnostics, distinct from the script
/// diagnostics in `crates/ide/DIAGNOSTICS.md`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticCode {
    /// A mini-syntax string failed to parse.
    Parse,
    /// A name is defined twice across sources.
    DuplicateName,
    /// Check 1: a referenced definition does not exist.
    UndefinedReference,
    /// Check 1: a definition is never referenced.
    UnusedDefinition,
    /// Check 2: an include conflict.
    IncludeConflict,
    /// Check 3: an overload or pattern is fully shadowed.
    UnreachableOverload,
    /// Check 4: a formal parameter out of position, more than one parameter
    /// level, or more than 64 instances.
    ParameterError,
    /// Check 5: a scope name or link `from` violation.
    ScopeReferenceError,
    /// D14 card syntax lint (`0..0`, fixed-length tuples, card disagreement).
    CardLint,
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Parse => "Parse",
            Self::DuplicateName => "DuplicateName",
            Self::UndefinedReference => "UndefinedReference",
            Self::UnusedDefinition => "UnusedDefinition",
            Self::IncludeConflict => "IncludeConflict",
            Self::UnreachableOverload => "UnreachableOverload",
            Self::ParameterError => "ParameterError",
            Self::ScopeReferenceError => "ScopeReferenceError",
            Self::CardLint => "CardLint",
        })
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let column = self
            .column
            .map_or_else(String::new, |column| format!(":{column}"));
        write!(
            formatter,
            "{}{}{}: {} {}: {}",
            self.file, self.pointer, column, self.severity, self.code, self.message
        )
    }
}

/// Runs parsing and the six semantic checks over merged rule sources.
///
/// `sources` is `(source file name, parsed file)` in normalized relative-path order. The
/// returned diagnostics are sorted by `(file, pointer, code)` so runs are
/// deterministic.
pub fn check(sources: &[(String, RuleFile)]) -> Vec<Diagnostic> {
    let (mut diagnostics, aliases, check_queries) = check_sources(sources);
    if check_queries {
        diagnostics.extend(crate::lower::check_queries(sources, &aliases));
    }
    sort_diagnostics(&mut diagnostics);
    diagnostics
}

// Source checks precede matcher dependency checks. Lowering can validate
// the latter against the arena it already builds for the caller.
pub(crate) fn check_sources(sources: &[(String, RuleFile)]) -> (Vec<Diagnostic>, Aliases, bool) {
    let mut diagnostics = Vec::new();
    let aliases = collect_aliases(sources, &mut diagnostics);
    let mut checker = Checker::new(sources, &aliases, diagnostics);
    checker.collect();
    checker.check_blocks();
    checker.check_include_conflicts();
    checker.check_unreachable_overloads();
    checker.check_parameters();
    checker.check_scopes();
    checker.check_queries();
    checker.check_card_disagreement();
    checker.check_undefined_references();
    checker.check_unused_definitions();
    let check_queries = !checker.queries.is_empty()
        && !checker
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error);
    (checker.diagnostics, aliases, check_queries)
}

pub(crate) fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|left, right| {
        (&left.file, &left.pointer, left.code, &left.message).cmp(&(
            &right.file,
            &right.pointer,
            right.code,
            &right.message,
        ))
    });
}

/// One definition's provenance.
#[derive(Clone, Debug)]
struct At {
    file: String,
    pointer: String,
}

impl At {
    fn child(&self, segment: &str) -> Self {
        Self {
            file: self.file.clone(),
            pointer: join_pointer(&self.pointer, segment),
        }
    }

    fn index(&self, index: usize) -> Self {
        self.child(&index.to_string())
    }
}

/// Appends one JSON-pointer segment with `~0`/`~1` escaping.
fn join_pointer(base: &str, segment: &str) -> String {
    let escaped = segment.replace('~', "~0").replace('/', "~1");
    format!("{base}/{escaped}")
}

#[derive(Default)]
pub(crate) struct Aliases(BTreeMap<String, Option<Expr>>);

pub(crate) enum ExpressionError {
    Parse(expr::ParseError),
    UndefinedAlias(String),
    InvalidAlias,
}

impl Aliases {
    pub(crate) fn parse(&self, raw: &str) -> Result<Expr, ExpressionError> {
        self.expand(expr::parse(raw).map_err(ExpressionError::Parse)?)
    }

    pub(crate) fn expand(&self, parsed: Expr) -> Result<Expr, ExpressionError> {
        parsed.expand_aliases(&mut |name| self.resolve(name).cloned())
    }

    pub(crate) fn resolve(&self, name: &str) -> Result<&Expr, ExpressionError> {
        match self.0.get(&name.to_ascii_lowercase()) {
            Some(Some(target)) => Ok(target),
            Some(None) => Err(ExpressionError::InvalidAlias),
            None => Err(ExpressionError::UndefinedAlias(name.to_owned())),
        }
    }
}

fn collect_aliases(sources: &[(String, RuleFile)], diagnostics: &mut Vec<Diagnostic>) -> Aliases {
    let mut pending = BTreeMap::new();
    for (file, source) in sources {
        for (name, raw) in &source.aliases {
            let at = At {
                file: file.clone(),
                pointer: join_pointer("/aliases", name),
            };
            if !is_ident(name) {
                report_parse(
                    diagnostics,
                    &at,
                    None,
                    format!("invalid alias name `{name}`"),
                );
                continue;
            }
            let name = name.to_ascii_lowercase();
            match pending.entry(name) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let parsed = match expr::parse(raw) {
                        Ok(parsed) => Some(parsed),
                        Err(failure) => {
                            report_parse(diagnostics, &at, Some(failure.column), failure.message);
                            None
                        }
                    };
                    entry.insert((at, parsed));
                }
                std::collections::btree_map::Entry::Occupied(entry) => report(
                    diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("alias `{}` is defined more than once", entry.key()),
                ),
            }
        }
    }

    let mut aliases = Aliases::default();
    let mut visiting = BTreeSet::new();
    while let Some(name) = pending.keys().next().cloned() {
        resolve_alias(
            &name,
            &mut pending,
            &mut aliases,
            &mut visiting,
            diagnostics,
        );
    }
    aliases
}

fn resolve_alias(
    name: &str,
    pending: &mut BTreeMap<String, (At, Option<Expr>)>,
    aliases: &mut Aliases,
    visiting: &mut BTreeSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Expr> {
    if let Some(resolved) = aliases.0.get(name) {
        return resolved.clone();
    }
    let (at, parsed) = pending.remove(name).expect("declared alias");
    visiting.insert(name.to_owned());
    let resolved = parsed.and_then(|parsed| {
        parsed
            .expand_aliases(&mut |target| {
                let folded = target.to_ascii_lowercase();
                if visiting.contains(&folded) {
                    report_parse(diagnostics, &at, None, format!("cyclic alias `{target}`"));
                    return Err(());
                }
                if !pending.contains_key(&folded) && !aliases.0.contains_key(&folded) {
                    report_undefined_alias(diagnostics, &at, target);
                    return Err(());
                }
                resolve_alias(&folded, pending, aliases, visiting, diagnostics).ok_or(())
            })
            .ok()
    });
    visiting.remove(name);
    aliases.0.insert(name.to_owned(), resolved.clone());
    resolved
}

fn report_undefined_alias(diagnostics: &mut Vec<Diagnostic>, at: &At, name: &str) {
    report(
        diagnostics,
        at,
        DiagnosticCode::UndefinedReference,
        Severity::Error,
        format!("alias `{name}` is not defined"),
    );
}

/// A schema reference spelled as a `body` string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SchemaRef {
    /// Schema name, or `"self"` for the enclosing schema.
    pub(crate) name: String,
    /// Actual arguments at the call site.
    pub(crate) args: Vec<Actual>,
}

/// One actual argument of a schema call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Actual {
    /// A concrete name.
    Name(String),
    /// `$name`: a formal parameter.
    Param {
        /// The formal parameter name.
        name: String,
    },
}

/// Where a definition lives and what it is called.
#[derive(Clone)]
struct Named<'a, T> {
    value: &'a T,
    at: At,
}

/// One schema, normalised over the full and shorthand forms.
#[derive(Clone)]
struct SchemaDef<'a> {
    formals: Vec<String>,
    at: At,
    include: &'a [String],
    fields: &'a BTreeMap<String, FieldOverloads>,
    patterns: &'a [FieldSpec],
}

/// The kind of name a reference points at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RefKind {
    Schema,
    Mixin,
    Type,
    Enum,
    Trait,
}

/// One name reference collected during the walk.
#[derive(Clone, Debug)]
struct Reference {
    kind: RefKind,
    name: String,
    /// Subtype qualifier of a type reference (`ref<event.country>`).
    subtype: Option<String>,
    /// Schema whose fields produced the reference, when any: schema
    /// reachability (check 1) walks only schema-owned references.
    owner: Option<String>,
    at: At,
}

/// One parameterised-schema call site.
#[derive(Clone, Debug)]
struct CallSite {
    callee: String,
    args: Vec<Actual>,
    caller: String,
}

/// One use of a formal parameter (`$name`).
#[derive(Clone, Debug)]
struct ParamUse {
    name: String,
    at: At,
    /// Formals of the enclosing parameterised schema.
    formals: Vec<String>,
    what: &'static str,
}

/// Context retained for dependent selectors until all schemas and mixins exist.
#[derive(Clone)]
enum QueryOwner {
    Schema(String),
    Mixin(String),
}

impl QueryOwner {
    fn name(&self) -> &str {
        match self {
            Self::Schema(name) | Self::Mixin(name) => name,
        }
    }
}

#[derive(Clone)]
struct QueryUse {
    query: expr::FieldQuery,
    at: At,
    owner: Option<QueryOwner>,
    siblings_allowed: bool,
}

/// The collected world the checks reason over.
struct Checker<'a> {
    sources: &'a [(String, RuleFile)],
    aliases: &'a Aliases,
    diagnostics: Vec<Diagnostic>,
    schemas: BTreeMap<String, SchemaDef<'a>>,
    mixins: BTreeMap<String, Named<'a, MixinSpec>>,
    types: BTreeMap<String, Named<'a, TypeSpec>>,
    traits: BTreeMap<String, Named<'a, TraitSpec>>,
    enums: BTreeMap<String, Named<'a, EnumSpec>>,
    scope_types: BTreeSet<String>,
    registers: BTreeSet<String>,
    references: Vec<Reference>,
    calls: Vec<CallSite>,
    params: Vec<ParamUse>,
    queries: Vec<QueryUse>,
    /// Files `root` schema names, for schema reachability.
    root_schemas: Vec<String>,
}

impl<'a> Checker<'a> {
    fn new(
        sources: &'a [(String, RuleFile)],
        aliases: &'a Aliases,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        Self {
            sources,
            aliases,
            diagnostics,
            schemas: BTreeMap::new(),
            mixins: BTreeMap::new(),
            types: BTreeMap::new(),
            traits: BTreeMap::new(),
            enums: BTreeMap::new(),
            scope_types: BTreeSet::new(),
            registers: BTreeSet::new(),
            references: Vec::new(),
            calls: Vec::new(),
            params: Vec::new(),
            queries: Vec::new(),
            root_schemas: Vec::new(),
        }
    }

    /// Parses one type expression, recording parse errors (including the
    /// union-shape rule) and collecting parameter uses.
    fn expr(&mut self, at: &At, raw: &str, ctx: &ParamCtx) -> Option<Expr> {
        match self.aliases.parse(raw) {
            Ok(parsed) => {
                for param in expr_params(&parsed) {
                    self.params.push(ParamUse {
                        name: param.name,
                        at: at.clone(),
                        formals: ctx.formals.to_vec(),

                        what: "a type expression",
                    });
                }
                self.collect_queries(at, &parsed, ctx);
                Some(parsed)
            }
            Err(error) => {
                self.report_expression_error(at, error);
                None
            }
        }
    }

    fn report_expression_error(&mut self, at: &At, error: ExpressionError) {
        match error {
            ExpressionError::Parse(failure) => report_parse(
                &mut self.diagnostics,
                at,
                Some(failure.column),
                failure.message,
            ),
            ExpressionError::UndefinedAlias(name) => {
                report_undefined_alias(&mut self.diagnostics, at, &name);
            }
            ExpressionError::InvalidAlias => {}
        }
    }

    fn collect_queries(&mut self, at: &At, parsed: &Expr, ctx: &ParamCtx) {
        for alternative in &parsed.alternatives {
            match alternative {
                Primary::Query(query) => {
                    self.references.push(Reference {
                        kind: RefKind::Schema,
                        name: query.schema.clone(),
                        subtype: None,
                        owner: ctx
                            .query_owner
                            .as_ref()
                            .map(|owner| owner.name().to_owned()),
                        at: at.clone(),
                    });
                    self.queries.push(QueryUse {
                        query: query.clone(),
                        at: at.clone(),
                        owner: ctx.query_owner.clone(),
                        siblings_allowed: ctx.siblings_allowed,
                    });
                }
                Primary::Literal(parts) => {
                    for part in parts {
                        if let expr::LiteralPart::Hole(hole) = part {
                            self.collect_queries(at, hole, ctx);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Validate query-specific names and dependent selectors after collection.
    fn check_queries(&mut self) {
        for usage in &self.queries {
            if let Some(scope) = &usage.query.scope_accepts
                && scope != "any"
                && !self.scope_types.contains(scope)
            {
                report(
                    &mut self.diagnostics,
                    &usage.at,
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!("query scope `{scope}` is not declared"),
                );
            }
            if self
                .schemas
                .get(&usage.query.schema)
                .is_some_and(|schema| !schema.formals.is_empty())
            {
                report(
                    &mut self.diagnostics,
                    &usage.at,
                    DiagnosticCode::ParameterError,
                    Severity::Error,
                    format!(
                        "query schema `{}` must be non-parameterized",
                        usage.query.schema
                    ),
                );
            }
            let Some(expr::QuerySelector::Sibling(sibling)) = &usage.query.selector else {
                continue;
            };
            if !usage.siblings_allowed || usage.owner.is_none() {
                report_parse(
                    &mut self.diagnostics,
                    &usage.at,
                    None,
                    "a sibling selector requires a schema field or items context".into(),
                );
                continue;
            }
            let declared = match &usage.owner {
                Some(QueryOwner::Schema(name)) => self.schema_has_field(name, sibling),
                Some(QueryOwner::Mixin(name)) => {
                    let owners = self
                        .schemas
                        .iter()
                        .filter(|(_, schema)| schema.include.contains(name));
                    let mut any_owner = false;
                    let mut all_declared = true;
                    for (schema, _) in owners {
                        any_owner = true;
                        all_declared &= self.schema_has_field(schema, sibling);
                    }
                    if any_owner {
                        all_declared
                    } else {
                        self.mixins.get(name).is_some_and(|mixin| {
                            mixin
                                .value
                                .fields
                                .keys()
                                .any(|key| key.eq_ignore_ascii_case(sibling))
                        })
                    }
                }
                None => false,
            };
            if !declared {
                report(
                    &mut self.diagnostics,
                    &usage.at,
                    DiagnosticCode::UndefinedReference,
                    Severity::Error,
                    format!("sibling selector names undeclared exact field `{sibling}`"),
                );
            }
        }
    }

    fn schema_has_field(&self, schema: &str, field: &str) -> bool {
        self.schemas.get(schema).is_some_and(|schema| {
            schema
                .fields
                .keys()
                .any(|key| key.eq_ignore_ascii_case(field))
                || schema.include.iter().any(|name| {
                    self.mixins.get(name).is_some_and(|mixin| {
                        mixin
                            .value
                            .fields
                            .keys()
                            .any(|key| key.eq_ignore_ascii_case(field))
                    })
                })
        })
    }

    /// Parses one schema reference (`body` string).
    fn schema_ref(&mut self, at: &At, raw: &str, ctx: &ParamCtx) -> Option<SchemaRef> {
        match parse_schema_ref(raw) {
            Ok(reference) => {
                for argument in &reference.args {
                    if let Actual::Param { name, .. } = argument {
                        self.params.push(ParamUse {
                            name: name.clone(),
                            at: at.clone(),
                            formals: ctx.formals.to_vec(),

                            what: "a schema argument",
                        });
                    }
                }
                Some(reference)
            }
            Err(failure) => {
                report_parse(&mut self.diagnostics, at, None, failure);
                None
            }
        }
    }

    /// Scans a non-expression string for `$name` parameters, which are only
    /// legal in type expressions and schema arguments.
    fn forbid_params(&mut self, at: &At, raw: &str, what: &str) {
        if let Some(name) = first_param(raw) {
            report(
                &mut self.diagnostics,
                at,
                DiagnosticCode::ParameterError,
                Severity::Error,
                format!("formal parameter `${name}` is not allowed in {what}"),
            );
        }
    }

    /// D14 card lints: `0..0` disables rather than bounds, `N..N` is a
    /// fixed-length tuple better written as `list` plus the arity, and two
    /// overloads of one key disagreeing on the card deserve a look.
    fn lint_card(&mut self, at: &At, raw: &str) {
        let Ok((min, max)) = parse_card(raw) else {
            return;
        };
        if max == Some(0) {
            report(
                &mut self.diagnostics,
                at,
                DiagnosticCode::CardLint,
                Severity::Warning,
                format!("card `{raw}` disables the field; write nothing instead"),
            );
        } else if max == Some(min) && min > 1 {
            report(
                &mut self.diagnostics,
                at,
                DiagnosticCode::CardLint,
                Severity::Info,
                format!(
                    "card `{raw}` is a fixed-length tuple; prefer `\"list\"` plus card `\"{min}\"`"
                ),
            );
        }
    }

    /// D14: two overloads of one key with different cards are worth a look.
    fn check_card_disagreement(&mut self) {
        let sources = self.sources;
        let mut diagnostics = Vec::new();
        for (file_name, file) in sources {
            for (schema_name, schema) in &file.schemas {
                let at = At {
                    file: file_name.clone(),
                    pointer: join_pointer("/schemas", schema_name),
                };
                let SchemaSpec::Block(block) = schema else {
                    continue;
                };
                lint_field_cards(&mut diagnostics, &at.child("fields"), &block.fields);
            }
            for (mixin_name, mixin) in &file.mixins {
                let at = At {
                    file: file_name.clone(),
                    pointer: join_pointer("/mixins", mixin_name),
                };
                lint_field_cards(&mut diagnostics, &at.child("fields"), &mixin.fields);
            }
        }
        self.diagnostics.extend(diagnostics);
    }

    /// Records the trait references of one `impl` map and validates each
    /// binding argument: exactly one of `loc` / `sprite`, matching the trait
    /// (a `Localised` binding is a localisation key, a `HasIcon` binding is a
    /// sprite).
    fn collect_trait_impls(&mut self, at: &At, impls: &'a BTreeMap<String, ImplSpec>) {
        for (trait_name, spec) in impls {
            let impl_at = at.child("impl").child(trait_name);
            self.references.push(Reference {
                kind: RefKind::Trait,
                name: trait_name.clone(),
                subtype: None,
                owner: None,
                at: impl_at.clone(),
            });
            for (binding_name, value) in &spec.0 {
                let binding_at = impl_at.child(binding_name);
                let ImplValue::Binding(binding) = value else {
                    if let ImplValue::Text(text) = value {
                        self.forbid_params(&binding_at, text, "a trait argument");
                    }
                    continue;
                };
                if binding.loc.is_some() == binding.sprite.is_some() {
                    report(
                        &mut self.diagnostics,
                        &binding_at,
                        DiagnosticCode::Parse,
                        Severity::Error,
                        format!(
                            "trait binding `{binding_name}` must declare exactly one of \
                             `loc` / `sprite`"
                        ),
                    );
                }
                if binding.preview_fallback.is_some() && binding.loc.is_none() {
                    report(
                        &mut self.diagnostics,
                        &binding_at.child("preview_fallback"),
                        DiagnosticCode::Parse,
                        Severity::Error,
                        "`preview_fallback` requires a primary `loc` template".to_owned(),
                    );
                }
                if trait_name == "Localised" && binding.sprite.is_some() {
                    report(
                        &mut self.diagnostics,
                        &binding_at,
                        DiagnosticCode::Parse,
                        Severity::Error,
                        format!(
                            "trait binding `{binding_name}` is a `Localised` binding; spell it \
                             with `loc`"
                        ),
                    );
                }
                if trait_name == "HasIcon" && binding.loc.is_some() {
                    report(
                        &mut self.diagnostics,
                        &binding_at,
                        DiagnosticCode::Parse,
                        Severity::Error,
                        format!(
                            "trait binding `{binding_name}` is a `HasIcon` binding; spell it \
                             with `sprite`"
                        ),
                    );
                }
                // `loc` / `sprite` are instance-name templates (`$` is the
                // placeholder), not type expressions, so `$name` is legal.
            }
        }
    }

    fn collect(&mut self) {
        self.collect_scopes();
        // Field defaults may refer to enums declared in any source file.
        for (file_name, file) in self.sources {
            self.collect_enums(file_name, file);
        }
        for (file_name, file) in self.sources {
            self.collect_file(file_name, file);
        }
    }
}

/// Parameter scope of one walk position.
struct ParamCtx<'a> {
    formals: &'a [String],
    query_owner: Option<QueryOwner>,
    siblings_allowed: bool,
}

impl<'a> ParamCtx<'a> {
    fn schema(formals: &'a [String], name: &str, siblings_allowed: bool) -> Self {
        Self {
            formals,
            query_owner: Some(QueryOwner::Schema(name.to_owned())),
            siblings_allowed,
        }
    }

    fn without_siblings(&self) -> Self {
        Self {
            formals: self.formals,
            query_owner: self.query_owner.clone(),
            siblings_allowed: false,
        }
    }
}

impl ParamCtx<'static> {
    fn closed() -> Self {
        Self {
            formals: &[],
            query_owner: None,
            siblings_allowed: false,
        }
    }
}

static EMPTY_FIELDS: BTreeMap<String, FieldOverloads> = BTreeMap::new();

/// Saturation point and limit of the parameterised-schema instance count
/// (`crates/rules/LANGUAGE.md` §10.1, check 4): counts saturate one above the
/// limit so "over 64" stays provable under saturating arithmetic.
const INSTANTIATION_CAP: u64 = 65;

impl RefKind {
    fn label(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::Mixin => "mixin",
            Self::Type => "type",
            Self::Enum => "enum",
            Self::Trait => "trait",
        }
    }
}

/// Structural equality of two field specifications, ignoring documentation,
/// diagnostic settings, deprecation metadata, and overrides. Expressions compare
/// as parsed syntax, so `'a|b'` and `'a | b'` are identical.
fn field_structure_eq(aliases: &Aliases, left: &FieldSpec, right: &FieldSpec) -> bool {
    let expr_eq = |left: Option<&str>, right: Option<&str>| match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => {
            left == right
                || match (aliases.parse(left), aliases.parse(right)) {
                    (Ok(left), Ok(right)) => left == right,
                    _ => false,
                }
        }
        _ => false,
    };
    expr_eq(left.key.as_deref(), right.key.as_deref())
        && expr_eq(left.value.as_deref(), right.value.as_deref())
        && expr_eq(left.at_suffix.as_deref(), right.at_suffix.as_deref())
        && left.decimal_places == right.decimal_places
        && left.auto_radix == right.auto_radix
        && left.min_literal_id == right.min_literal_id
        && left.default == right.default
        && left.repeat == right.repeat
        && left.repeat_as_reference == right.repeat_as_reference
        && left.body == right.body
        && expr_eq(left.list.as_deref(), right.list.as_deref())
        && left.card == right.card
        && left.scope == right.scope
        && left.def == right.def
        && left.control == right.control
}

/// Records one semantic diagnostic.
fn report(
    diagnostics: &mut Vec<Diagnostic>,
    at: &At,
    code: DiagnosticCode,
    severity: Severity,
    message: String,
) {
    diagnostics.push(Diagnostic {
        severity,
        code,
        message,
        file: at.file.clone(),
        pointer: at.pointer.clone(),
        column: None,
    });
}

/// Records one mini-syntax parse error.
fn report_parse(
    diagnostics: &mut Vec<Diagnostic>,
    at: &At,
    column: Option<usize>,
    message: String,
) {
    diagnostics.push(Diagnostic {
        severity: Severity::Error,
        code: DiagnosticCode::Parse,
        message,
        file: at.file.clone(),
        pointer: at.pointer.clone(),
        column,
    });
}

/// D14 card lint for one field map: shape overloads of one key must agree on
/// the cardinality upper bound, or one of them is almost certainly wrong.
///
/// Only the upper bound is compared: the legacy corpus has 576 overload pairs
/// that differ solely in the leaf-versus-node default (`0..1` versus `1`),
/// which is a migration artefact rather than a finding.
fn lint_field_cards(
    diagnostics: &mut Vec<Diagnostic>,
    at: &At,
    fields: &BTreeMap<String, FieldOverloads>,
) {
    for (key, overloads) in fields {
        let FieldOverloads::Many(specs) = overloads else {
            continue;
        };
        let maxima: BTreeSet<Option<u32>> = specs
            .iter()
            .filter_map(|spec| parse_card(&spec.card).ok().map(|(_, max)| max))
            .collect();
        if maxima.len() > 1 {
            report(
                diagnostics,
                &at.child(key),
                DiagnosticCode::CardLint,
                Severity::Info,
                format!(
                    "overloads of `{key}` disagree on the `card` upper bound ({}); \
                     check the arity",
                    specs
                        .iter()
                        .map(|spec| spec.card.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests;
