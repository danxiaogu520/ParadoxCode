//! Compile-time semantic checks for rules-v2 sources
//! (`crates/rules/LANGUAGE.md` §10).
//!
//! [`check`] parses every mini-syntax string with provenance (source file +
//! JSON pointer + expression-internal column) and then runs the five
//! normative semantic checks of §10.1, plus the cross-source duplicate-name
//! rule of §1. Nothing here lowers to the runtime IR; the pass is the
//! `rulec check` payload.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::expr::{self, Expr, Param, Primary, Segment};
use crate::source::{
    EnumSpec, ExtSpec, FieldOverloads, FieldSpec, ImplSpec, ImplValue, MixinSpec, RootSpec,
    RuleFile, SchemaSpec, Severity, SourceParser, TraitSpec, TypeSpec,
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
    check_with_aliases(sources).0
}

pub(crate) fn check_with_aliases(sources: &[(String, RuleFile)]) -> (Vec<Diagnostic>, Aliases) {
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
    if !checker.queries.is_empty()
        && !checker
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
    {
        checker
            .diagnostics
            .extend(crate::lower::check_queries(sources, &aliases));
    }
    let Checker {
        mut diagnostics, ..
    } = checker;
    diagnostics.sort_by(|left, right| {
        (&left.file, &left.pointer, left.code, &left.message).cmp(&(
            &right.file,
            &right.pointer,
            right.code,
            &right.message,
        ))
    });
    (diagnostics, aliases)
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

    fn collect_scopes(&mut self) {
        let mut link_names = BTreeSet::new();
        let mut register_names = BTreeSet::new();
        for (file_name, file) in self.sources {
            let Some(scopes) = file.scopes.as_ref() else {
                continue;
            };
            let base = At {
                file: file_name.clone(),
                pointer: "/scopes".to_owned(),
            };
            for (index, name) in scopes.types.iter().enumerate() {
                let at = base.child("types").index(index);
                self.forbid_params(&at, name, "a scope type name");
                if name == "any" {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        "`any` is reserved and must not be declared as a scope type".to_owned(),
                    );
                }
                if !self.scope_types.insert(name.clone()) {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::DuplicateName,
                        Severity::Error,
                        format!("scope type `{name}` is declared more than once"),
                    );
                }
            }
            for (name, register) in &scopes.registers {
                let at = base.child("registers").child(name);
                self.forbid_params(&at, name, "a register name");
                if !register_names.insert(name.clone()) {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::DuplicateName,
                        Severity::Error,
                        format!("register `{name}` is declared more than once"),
                    );
                }
                self.registers.insert(name.clone());
                if register.chain_separator.is_some() && register.chain != Some(true) {
                    report(
                        &mut self.diagnostics,
                        &at.child("chain_separator"),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        "a chain separator requires chain: true".to_owned(),
                    );
                }
                if register.chain == Some(true)
                    && matches!(
                        register.role,
                        crate::source::RegisterRole::Root | crate::source::RegisterRole::Current
                    )
                {
                    report(
                        &mut self.diagnostics,
                        &at.child("chain"),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        "only previous/from register roles can chain".to_owned(),
                    );
                }
            }
            for (name, link) in &scopes.links {
                let at = base.child("links").child(name);
                self.forbid_params(&at, name, "a link name");
                if !link_names.insert(name.clone()) {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::DuplicateName,
                        Severity::Error,
                        format!("link `{name}` is declared more than once"),
                    );
                }
                match expr::parse_template(name) {
                    Ok(parts) => {
                        for part in parts {
                            if let expr::LiteralPart::Hole(hole) = part {
                                match self.aliases.expand(hole) {
                                    Ok(parsed) => {
                                        self.collect_queries(&at, &parsed, &ParamCtx::closed())
                                    }
                                    Err(error) => self.report_expression_error(&at, error),
                                }
                            }
                        }
                    }
                    Err(failure) => report_parse(
                        &mut self.diagnostics,
                        &at,
                        Some(failure.column),
                        failure.message,
                    ),
                }
                if link.from.is_empty() {
                    report(
                        &mut self.diagnostics,
                        &at,
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        format!("link `{name}` has an empty `from` list"),
                    );
                }
                for scope in &link.from {
                    self.forbid_params(&at, scope, "a link `from` entry");
                }
                self.forbid_params(&at, &link.to, "a link `to` entry");
            }
            for (index, compat) in scopes.compat.iter().enumerate() {
                let at = base.child("compat").index(index);
                self.forbid_params(&at, &compat.actual, "a compat entry");
                self.forbid_params(&at, &compat.expected, "a compat entry");
            }
        }
    }

    fn collect_file(&mut self, file_name: &str, file: &'a RuleFile) {
        for (entry_name, rule) in &file.files {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/files", entry_name),
            };
            self.forbid_params(&at, &rule.path, "a files path");
            if let Some(ext) = &rule.ext {
                let ext_at = at.child("ext");
                for (index, value) in ext.iter().enumerate() {
                    let spec_at = match ext {
                        ExtSpec::One(_) => ext_at.clone(),
                        ExtSpec::Many(_) => ext_at.index(index),
                    };
                    self.forbid_params(&spec_at, value, "a files extension");
                }
            }
            if let Some(name) = &rule.file {
                self.forbid_params(&at.child("file"), name, "a files file name");
            }
            for (index, prefix) in rule.exclude.iter().enumerate() {
                self.forbid_params(
                    &at.child("exclude").index(index),
                    prefix,
                    "a files exclusion",
                );
            }
            // D14: a `script` entry without a root would silently validate
            // nothing, which the no-guessing rule forbids; `localisation` and
            // `asset` files have no script structure to declare.
            if rule.parser.unwrap_or(SourceParser::Script) == SourceParser::Script
                && rule.root.is_none()
            {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "a `script` file entry must declare `root`".to_owned(),
                );
            }
            for (index, warning) in rule.load_warnings.iter().enumerate() {
                let at = at.child("load_warnings").index(index);
                self.forbid_params(&at.child("key"), &warning.key, "a load warning key");
                for (field, raw) in [
                    ("target", Some(&warning.target)),
                    ("unless", warning.unless.as_ref()),
                ] {
                    if let Some(raw) = raw
                        && let Some(parsed) = self.expr(&at.child(field), raw, &ParamCtx::closed())
                    {
                        if field == "target"
                            && matches!(
                                warning.condition,
                                crate::source::LoadCondition::AlreadyLoaded
                                    | crate::source::LoadCondition::MergedList
                            )
                            && !matches!(
                                parsed.alternatives.as_slice(),
                                [Primary::Ref(expr::Argument::Path(_))]
                            )
                        {
                            report(
                                &mut self.diagnostics,
                                &at.child(field),
                                DiagnosticCode::Parse,
                                Severity::Error,
                                match warning.condition {
                                    crate::source::LoadCondition::MergedList => {
                                        "merged_list requires a single ref<T> target"
                                    }
                                    _ => "already_loaded requires a single ref<T> target",
                                }
                                .to_owned(),
                            );
                        }
                        self.collect_refs_from_expr(&at.child(field), &parsed, None);
                    }
                }
            }
            if rule.parser == Some(SourceParser::LuaTable)
                && !matches!(rule.root, Some(RootSpec::Schema(_)))
            {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "a lua-table file requires a named root schema".to_owned(),
                );
            }
            match rule.root.as_ref() {
                Some(RootSpec::Schema(name)) => {
                    self.references.push(Reference {
                        kind: RefKind::Schema,
                        name: name.clone(),
                        subtype: None,
                        owner: None,
                        at: at.child("root"),
                    });
                    self.root_schemas.push(name.clone());
                }
                Some(RootSpec::Instance(field)) => {
                    self.collect_field_payload(
                        &at.child("root"),
                        "",
                        &ParamCtx::closed(),
                        field,
                        false,
                    );
                }
                None => {}
            }
        }

        for (key, spec) in &file.schemas {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/schemas", key),
            };
            let (name, formals) = match parse_schema_key(key) {
                Ok(parsed) => parsed,
                Err(failure) => {
                    report_parse(&mut self.diagnostics, &at, None, failure);
                    continue;
                }
            };
            for formal in &formals {
                self.forbid_params(&at, formal, "a formal parameter list");
            }
            let formals_for_fields = formals.clone();
            let def = SchemaDef {
                formals,
                at: at.clone(),
                include: &[],
                fields: &EMPTY_FIELDS,
                patterns: &[],
            };
            if self.schemas.contains_key(&name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("schema `{name}` is defined more than once"),
                );
            }
            match spec {
                SchemaSpec::Block(block) => {
                    let def = SchemaDef {
                        include: &block.include,
                        fields: &block.fields,
                        patterns: &block.patterns,
                        ..def
                    };
                    self.schemas.insert(name.clone(), def);
                    for mixin in &block.include {
                        self.references.push(Reference {
                            kind: RefKind::Mixin,
                            name: mixin.clone(),
                            subtype: None,
                            owner: Some(name.clone()),
                            at: at.child("include"),
                        });
                    }
                    self.collect_schema_fields(&at, &name, &formals_for_fields, block);
                }
                SchemaSpec::List { list } => {
                    self.schemas.insert(name.clone(), def);
                    if let Some(parsed) = self.expr(
                        &at.child("list"),
                        list,
                        &ParamCtx::schema(&[], &name, false),
                    ) {
                        self.collect_refs_from_expr(&at.child("list"), &parsed, Some(&name));
                    }
                }
            }
        }

        for (name, mixin) in &file.mixins {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/mixins", name),
            };
            self.forbid_params(&at, name, "a mixin name");
            if self.mixins.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("mixin `{name}` is defined more than once"),
                );
            }
            self.mixins.insert(
                name.clone(),
                Named {
                    value: mixin,
                    at: at.clone(),
                },
            );
            self.collect_field_map(
                &at,
                name,
                &ParamCtx {
                    formals: &[],
                    query_owner: Some(QueryOwner::Mixin(name.clone())),
                    siblings_allowed: true,
                },
                &mixin.fields,
            );
        }

        for (name, spec) in &file.types {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/types", name),
            };
            self.forbid_params(&at, name, "a type name");
            if self.types.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("type `{name}` is defined more than once"),
                );
            }
            self.types.insert(
                name.clone(),
                Named {
                    value: spec,
                    at: at.clone(),
                },
            );
            for builtin in spec.builtin.iter().flatten() {
                self.forbid_params(&at.child("builtin"), builtin, "a builtin member");
            }
            self.check_member_docs(
                &at.child("docs"),
                &spec.docs,
                spec.case_sensitive,
                spec.numeric_id_max,
            );
            self.check_member_docs(
                &at.child("doc_prefixes"),
                &spec.doc_prefixes,
                spec.case_sensitive,
                None,
            );
            let params = at.child("parameter_docs");
            self.check_doc_keys(
                &params,
                spec.parameter_docs.iter().map(|(name, docs)| {
                    let empty = match docs {
                        crate::source::ParameterDocsSpec::Inline(notes) => notes.is_empty(),
                        crate::source::ParameterDocsSpec::Schema(schema) => {
                            schema.trim().is_empty()
                        }
                    };
                    (name, empty)
                }),
                spec.case_sensitive,
                spec.numeric_id_max,
            );
            for (name, docs) in &spec.parameter_docs {
                let at = params.child(name);
                match docs {
                    crate::source::ParameterDocsSpec::Inline(notes) => {
                        self.check_member_docs(&at, notes, true, None);
                    }
                    crate::source::ParameterDocsSpec::Schema(schema) => {
                        if parse_schema_ref(schema)
                            .is_ok_and(|referenced| referenced.name == "self")
                        {
                            report(
                                &mut self.diagnostics,
                                &at,
                                DiagnosticCode::Parse,
                                Severity::Error,
                                "parameter documentation must name a schema".to_owned(),
                            );
                        } else {
                            self.collect_body_ref(&at, schema, &ParamCtx::closed(), None);
                        }
                    }
                }
            }
            self.collect_trait_impls(&at, &spec.trait_impls);
            for subtype_name in spec.subtypes.keys() {
                self.forbid_params(
                    &at.child("subtypes").child(subtype_name),
                    subtype_name,
                    "a subtype name",
                );
            }
        }

        for (name, spec) in &file.traits {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/traits", name),
            };
            self.forbid_params(&at, name, "a trait name");
            if self.traits.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("trait `{name}` is defined more than once"),
                );
            }
            self.traits.insert(
                name.clone(),
                Named {
                    value: spec,
                    at: at.clone(),
                },
            );
        }
    }

    fn check_member_docs(
        &mut self,
        at: &At,
        docs: &BTreeMap<String, String>,
        exact: bool,
        numeric_id_max: Option<u32>,
    ) {
        self.check_doc_keys(
            at,
            docs.iter()
                .map(|(name, text)| (name, text.trim().is_empty())),
            exact,
            numeric_id_max,
        );
    }

    fn check_doc_keys<'d>(
        &mut self,
        at: &At,
        docs: impl Iterator<Item = (&'d String, bool)>,
        exact: bool,
        numeric_id_max: Option<u32>,
    ) {
        let mut names = BTreeSet::new();
        for (name, empty) in docs {
            let at = at.child(name);
            if name.trim().is_empty() || empty {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "documentation requires a non-empty name and text".to_owned(),
                );
            }
            let member = crate::ir::TypeInfo::canonical_identifier(numeric_id_max, name);
            let key = if exact {
                member.into_owned()
            } else {
                member.to_ascii_lowercase()
            };
            if !names.insert(key) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("duplicate documentation for `{name}`"),
                );
            }
        }
    }

    fn collect_enums(&mut self, file_name: &str, file: &'a RuleFile) {
        for (name, spec) in &file.enums {
            let at = At {
                file: file_name.to_owned(),
                pointer: join_pointer("/enums", name),
            };
            self.forbid_params(&at, name, "an enum name");
            if self.enums.contains_key(name) {
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::DuplicateName,
                    Severity::Error,
                    format!("enum `{name}` is defined more than once"),
                );
            }
            self.enums.insert(
                name.clone(),
                Named {
                    value: spec,
                    at: at.clone(),
                },
            );
            for (index, member) in spec.members().iter().enumerate() {
                self.forbid_params(&at.index(index), member, "an enum member");
            }
            if let EnumSpec::Localised(spec) = spec
                && !spec.docs.is_empty()
            {
                self.check_member_docs(&at.child("docs"), &spec.docs, spec.case_sensitive, None);
                let members = spec.members.iter().collect::<BTreeSet<_>>();
                for member in spec.docs.keys() {
                    if !members.contains(member) {
                        report(
                            &mut self.diagnostics,
                            &at.child("docs").child(member),
                            DiagnosticCode::UndefinedReference,
                            Severity::Error,
                            format!(
                                "documentation names unknown member `{member}` of enum `{name}`"
                            ),
                        );
                    }
                }
            }
        }
    }

    /// Validate cross-field constraints after mixins and aliases are available.
    fn check_blocks(&mut self) {
        for (file, source) in self.sources {
            for (name, schema) in &source.schemas {
                if let SchemaSpec::Block(block) = schema {
                    let at = At {
                        file: file.clone(),
                        pointer: join_pointer("/schemas", name),
                    };
                    self.check_block(&at, block);
                }
            }
        }
    }

    fn check_block(&mut self, at: &At, block: &crate::source::BlockSchema) {
        self.check_member_docs(
            &at.child("unmatched_key_docs"),
            &block.unmatched_key_docs,
            true,
            None,
        );
        // The schema's own declaration takes precedence over an included field.
        let lookup = |key: &str| {
            block
                .fields
                .iter()
                .chain(
                    block
                        .include
                        .iter()
                        .filter_map(|name| self.mixins.get(name))
                        .flat_map(|mixin| &mixin.value.fields),
                )
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, field)| field)
        };
        if let Some(reader) = block.reader.as_deref() {
            let mut names = BTreeSet::new();
            let resolved = reader.bind(
                |role, key| {
                    if !names.insert(key.to_ascii_lowercase()) {
                        return Err((role, "reader roles must use distinct fields"));
                    }
                    let field = match lookup(key) {
                        Some(FieldOverloads::One(f)) => f.as_ref(),
                        Some(FieldOverloads::Many(fields)) if fields.len() == 1 => &fields[0],
                        _ => {
                            return Err((
                                role,
                                "reader requires one declared, non-overloaded field",
                            ));
                        }
                    };
                    field
                        .value
                        .is_some()
                        .then_some(field)
                        .ok_or((role, "reader requires a scalar field"))
                },
                |role, index| {
                    block
                        .patterns
                        .get(index)
                        .filter(|f| f.value.is_some())
                        .ok_or((role, "reader requires an existing scalar pattern"))
                },
            );
            if let Err((role, message)) = resolved.and_then(|r| {
                self.check_reader(r)?;
                if matches!(reader, crate::reader::BlockReader::Operand { .. })
                    && block.patterns.iter().filter(|p| p.value.is_some()).count() > 1
                {
                    return Err((
                        "shorthand",
                        "operand shorthand must be the only scalar pattern",
                    ));
                }
                Ok(())
            }) {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("reader").child(role),
                    None,
                    message.into(),
                );
            }
        }
        for (index, form) in block.forms.iter().enumerate() {
            let at = at.child("forms").index(index);
            if form.fields.is_empty() && form.patterns.is_empty() && form.values.is_empty() {
                report_parse(
                    &mut self.diagnostics,
                    &at,
                    None,
                    "a block form must constrain at least one field or pattern".into(),
                );
            }
            let mut seen = BTreeSet::new();
            for (key, expected) in &form.values {
                let path = at.child("values").child(key);
                let error = if !seen.insert(key.to_ascii_lowercase()) {
                    Some("duplicate form selector")
                } else if let Some(overloads) = lookup(key) {
                    let bounds = form
                        .fields
                        .iter()
                        .filter(|(name, _)| name.eq_ignore_ascii_case(key))
                        .filter_map(|(_, raw)| parse_card(raw).ok());
                    self.check_form_value(overloads, expected, bounds)
                } else {
                    Some("form value names an undeclared field")
                };
                if let Some(message) = error {
                    report_parse(
                        &mut self.diagnostics,
                        &path,
                        None,
                        format!("{message}: `{key}` = `{expected}`"),
                    );
                }
            }
            for (key, card) in &form.fields {
                let at = at.child("fields").child(key);
                if lookup(key).is_none() {
                    report_parse(
                        &mut self.diagnostics,
                        &at,
                        None,
                        format!("block form names undeclared field `{key}`"),
                    );
                }
                if let Err(message) = parse_card(card) {
                    report_parse(&mut self.diagnostics, &at, None, message);
                }
            }
            for (index, card) in &form.patterns {
                let at = at.child("patterns").child(index);
                if index
                    .parse::<usize>()
                    .ok()
                    .is_none_or(|index| index >= block.patterns.len())
                {
                    report_parse(
                        &mut self.diagnostics,
                        &at,
                        None,
                        format!("block form names undeclared pattern {index}"),
                    );
                }
                if let Err(message) = parse_card(card) {
                    report_parse(&mut self.diagnostics, &at, None, message);
                }
            }
        }
    }

    fn check_reader(
        &self,
        reader: crate::reader::BlockReader<&FieldSpec, &FieldSpec>,
    ) -> Result<(), (&'static str, &'static str)> {
        use crate::expr::ScalarKind;
        use crate::reader::BlockReader;
        let parsed = |spec: Option<&str>| {
            spec.and_then(|s| self.aliases.parse(s).ok())
                .map(|e| e.alternatives)
                .unwrap_or_default()
        };
        let scalar = |f: &FieldSpec| parsed(f.value.as_deref());
        let number = |f: &FieldSpec| {
            matches!(
                scalar(f).as_slice(),
                [Primary::Scalar {
                    kind: ScalarKind::Int | ScalarKind::Float | ScalarKind::Decimal,
                    ..
                }]
            )
        };
        let boolean = |f: &FieldSpec| {
            matches!(
                scalar(f).as_slice(),
                [Primary::Scalar {
                    kind: ScalarKind::Bool,
                    ..
                }]
            )
        };
        let mut seen = BTreeSet::new();
        let mut unique = |s: &str| {
            !s.trim().is_empty() && !s.contains('$') && seen.insert(s.to_ascii_lowercase())
        };
        match reader {
            BlockReader::BaseValue {
                value,
                multiples,
                unit,
                fixed_point,
                post_multiplier,
            } => {
                let last = Some(crate::source::RepeatPolicy::Last);
                let integer = |f: &FieldSpec| {
                    matches!(
                        scalar(f).as_slice(),
                        [Primary::Scalar {
                            kind: ScalarKind::Int,
                            ..
                        }]
                    )
                };
                if !number(value) || value.repeat != last {
                    return Err((
                        "value",
                        "base value requires a numeric field with repeat last",
                    ));
                }
                if unit.is_some_and(|s| s.trim().is_empty()) {
                    return Err(("unit", "a display unit cannot be empty"));
                }
                if let Some(multiplier) = post_multiplier {
                    if !integer(value) {
                        return Err(("value", "a separate multiplier requires an integer base"));
                    }
                    if !number(multiplier) || multiplier.repeat != last {
                        return Err((
                            "post_multiplier",
                            "expected a numeric multiplier with repeat last",
                        ));
                    }
                }
                if let Some(bounds) = fixed_point {
                    let scale = post_multiplier
                        .unwrap_or(value)
                        .decimal_places
                        .and_then(|places| 10i32.checked_pow(places.into()));
                    if !(bounds.min..=bounds.max).contains(&bounds.fallback)
                        || !scale.is_some_and(|scale| {
                            bounds.min.checked_mul(scale).is_some()
                                && bounds.max.checked_mul(scale).is_some()
                        })
                    {
                        return Err((
                            "fixed_point",
                            "expected decimal_places, signed 32-bit scaled bounds and an in-range fallback",
                        ));
                    }
                }
                if multiples.is_empty() {
                    return Err(("multiples", "expected at least one alternative base input"));
                }
                for input in multiples {
                    if input.multiplier == 0
                        || input.field.repeat != last
                        || input.field.default.is_some()
                        || !integer(input.field)
                    {
                        return Err((
                            "multiples",
                            "expected integer fields with repeat last, no default and a positive multiplier",
                        ));
                    }
                }
            }
            BlockReader::Threshold {
                value,
                use_alternative,
                alternative,
                less_than,
            } => {
                if !number(value) {
                    return Err(("value", "threshold requires a numeric field"));
                }
                if !boolean(use_alternative) {
                    return Err(("use_alternative", "threshold switch must be boolean"));
                }
                if !boolean(less_than) {
                    return Err(("less_than", "comparison switch must be boolean"));
                }
                if alternative.trim().is_empty() {
                    return Err(("alternative", "an alternative threshold needs a label"));
                }
            }
            BlockReader::Operand {
                name,
                value,
                shorthand,
                scopes,
            } => {
                if !name.repeat_as_reference {
                    return Err(("name", "operand name must use repeat_as_reference"));
                }
                if !number(value) || value.repeat != Some(crate::source::RepeatPolicy::Last) {
                    return Err(("value", "numeric operand must select the last occurrence"));
                }
                if parsed(shorthand.key.as_deref()) != scalar(name)
                    || scalar(value) != scalar(shorthand)
                    || value.decimal_places != shorthand.decimal_places
                    || value.auto_radix != shorthand.auto_radix
                    || shorthand.def.is_some()
                {
                    return Err((
                        "shorthand",
                        "shorthand needs the same name definition and numeric reader",
                    ));
                }
                if !scopes.iter().all(|s| unique(s)) {
                    return Err(("scopes", "scope tokens must be distinct nonempty literals"));
                }
            }
            BlockReader::Sample {
                entry,
                amount,
                mode,
                distinct,
                repeating,
                ..
            } => {
                if entry.trim().is_empty() || entry.contains('$') {
                    return Err(("entry", "entry must name a literal block key"));
                }
                if !matches!(
                    scalar(amount).as_slice(),
                    [Primary::Scalar {
                        kind: ScalarKind::Int,
                        ..
                    }]
                ) {
                    return Err(("amount", "sample size must be an integer"));
                }
                if !unique(&distinct)
                    || !unique(&repeating)
                    || self.literal_matches(mode, &distinct, false) != Some(true)
                    || self.literal_matches(mode, &repeating, false) != Some(true)
                {
                    return Err((
                        "mode",
                        "sampling modes must be distinct members of the mode field",
                    ));
                }
            }
            BlockReader::Export {
                target,
                value,
                retained_prefix,
                unary,
                binary,
                ..
            } => {
                if !matches!(scalar(target).as_slice(), [Primary::Def(_)])
                    || !matches!(parsed(target.key.as_deref()).as_slice(), [Primary::Enum(_)])
                {
                    return Err((
                        "target",
                        "export target must define a symbol under an enum key",
                    ));
                }
                let values = scalar(value);
                let has_prefix = values.iter().any(|item| {
                    let Primary::Literal(parts) = item else {
                        return false;
                    };
                    matches!(parts.as_slice(),
                        [expr::LiteralPart::Text(prefix), expr::LiteralPart::Hole(_), ..]
                        if prefix == &retained_prefix)
                });
                if retained_prefix.trim().is_empty() || !has_prefix {
                    return Err((
                        "retained_prefix",
                        "expected a literal prefix of the value matcher",
                    ));
                }
                if value.decimal_places.is_none()
                    || !values.iter().any(|item| {
                        matches!(
                            item,
                            Primary::Scalar {
                                kind: ScalarKind::Float | ScalarKind::Decimal,
                                ..
                            }
                        )
                    })
                {
                    return Err((
                        "value",
                        "export constants need a numeric branch with decimal_places",
                    ));
                }
                for (role, keys) in [("unary", unary), ("binary", binary)] {
                    for key in keys {
                        if !unique(&key)
                            || !values.iter().any(|item| match item {
                                Primary::Enum(arg) => first_name(arg)
                                    .and_then(|name| self.enums.get(&name))
                                    .is_some_and(|e| e.value.members().contains(&key)),
                                _ => false,
                            })
                        {
                            return Err((
                                role,
                                "export arities must name distinct members of the value enum",
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn check_form_value(
        &self,
        overloads: &FieldOverloads,
        expected: &str,
        bounds: impl Iterator<Item = (u32, Option<u32>)>,
    ) -> Option<&'static str> {
        let field = match overloads {
            FieldOverloads::One(field) => field.as_ref(),
            FieldOverloads::Many(fields) if fields.len() == 1 => &fields[0],
            FieldOverloads::Many(_) => return Some("form selector cannot be overloaded"),
        };
        let (mut min, mut max) = parse_card(&field.card).ok()?;
        if field.repeat.is_none() && max != Some(1) {
            return Some("a repeated form selector requires an explicit repeat policy");
        }
        min = min.max(1);
        for (lower, upper) in bounds {
            min = min.max(lower);
            if let Some(upper) = upper {
                max = Some(max.map_or(upper, |limit| limit.min(upper)));
            }
        }
        if max.is_some_and(|limit| limit < min) {
            return Some("form value conflicts with the occurrence bounds");
        }
        match self.literal_matches(field, expected, false) {
            Some(true) => None,
            Some(false) => Some("invalid form literal"),
            None => Some("form selector requires a bool, enum or literal field"),
        }
    }

    // Both features use closed scalar domains. Forms additionally exclude numbers.
    fn literal_matches(
        &self,
        field: &FieldSpec,
        expected: &str,
        allow_numbers: bool,
    ) -> Option<bool> {
        let expr = self.aliases.parse(field.value.as_ref()?).ok()?;
        let valid = match expr.alternatives.as_slice() {
            [
                Primary::Scalar {
                    kind: expr::ScalarKind::Int,
                    range,
                },
            ] if allow_numbers => {
                let min = range.and_then(|r| r.min).map(|n| n.0 as i64);
                let max = range.and_then(|r| r.max).map(|n| n.0 as i64);
                crate::ir::int_matches(expected, min, max)
            }
            [
                Primary::Scalar {
                    kind: kind @ (expr::ScalarKind::Float | expr::ScalarKind::Decimal),
                    range,
                },
            ] if allow_numbers => crate::ir::float_matches(
                expected,
                *kind == expr::ScalarKind::Decimal,
                range.and_then(|r| r.min).map(|n| n.0),
                range.and_then(|r| r.max).map(|n| n.0),
            ),

            [
                Primary::Scalar {
                    kind: expr::ScalarKind::Bool,
                    ..
                },
            ] => expected.eq_ignore_ascii_case("yes") || expected.eq_ignore_ascii_case("no"),
            [Primary::Enum(arg)] => first_name(arg)
                .and_then(|name| self.enums.get(&name))
                .is_some_and(|info| {
                    let exact =
                        matches!(info.value, EnumSpec::Localised(spec) if spec.case_sensitive);
                    info.value.members().iter().any(|member| {
                        if exact {
                            member == expected
                        } else {
                            member.eq_ignore_ascii_case(expected)
                        }
                    })
                }),
            [Primary::Literal(parts)] => {
                matches!(parts.as_slice(), [expr::LiteralPart::Text(lit)] if lit.eq_ignore_ascii_case(expected))
            }
            _ => return None,
        };
        Some(valid)
    }

    fn collect_schema_fields(
        &mut self,
        at: &At,
        name: &str,
        formals: &[String],
        block: &crate::source::BlockSchema,
    ) {
        let ctx = ParamCtx::schema(formals, name, true);
        self.collect_field_map(at, name, &ctx, &block.fields);
        for (index, pattern) in block.patterns.iter().enumerate() {
            let pattern_at = at.child("patterns").index(index);
            if pattern.key.is_none() {
                report(
                    &mut self.diagnostics,
                    &pattern_at,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "a pattern must declare a `key` type expression".to_owned(),
                );
            }
            self.collect_field_payload(&pattern_at, name, &ctx, pattern, false);
        }
        if let Some(items) = &block.items
            && let Some(parsed) = self.expr(&at.child("items"), items, &ctx)
        {
            self.collect_refs_from_expr(&at.child("items"), &parsed, Some(name));
        }
    }

    fn collect_field_map(
        &mut self,
        at: &At,
        schema: &str,
        ctx: &ParamCtx,
        fields: &BTreeMap<String, FieldOverloads>,
    ) {
        for (key, overloads) in fields {
            self.forbid_params(&at.child("fields").child(key), key, "an exact field key");
            let (list, indexed) = match overloads {
                FieldOverloads::One(field) => (std::slice::from_ref(field.as_ref()), false),
                FieldOverloads::Many(fields) => (fields.as_slice(), true),
            };
            for (index, field) in list.iter().enumerate() {
                let mut field_at = at.child("fields").child(key);
                if indexed {
                    field_at = field_at.index(index);
                }
                self.collect_field_payload(&field_at, schema, ctx, field, list.len() == 1);
            }
        }
    }

    /// Collects one field specification's mini-syntax, references, calls,
    /// params, and def positions.
    fn collect_field_payload(
        &mut self,
        at: &At,
        schema: &str,
        ctx: &ParamCtx,
        field: &FieldSpec,
        single_exact: bool,
    ) {
        if let Some(value) = &field.default {
            let error = if !single_exact || field.value.is_none() {
                Some("default requires one exact, non-overloaded scalar field")
            } else if value.contains('$') {
                Some("default cannot depend on a template parameter")
            } else {
                match self.literal_matches(field, value, true) {
                    Some(true)
                        if field.auto_radix && crate::ir::integer_prefix_issue(value).is_some() =>
                    {
                        Some("default must preserve its integer part under base autodetection")
                    }
                    Some(true)
                        if field.decimal_places.is_some_and(|places| {
                            !matches!(
                                crate::ir::read_decimal(value, places),
                                Some(crate::ir::DecimalRead::Exact(_))
                            )
                        }) =>
                    {
                        Some(
                            "default must be exactly representable at the declared decimal precision",
                        )
                    }
                    Some(true) => None,
                    Some(false) => Some("default does not match the field type or bounds"),
                    None => {
                        Some("default requires a bool, int, float, decimal, enum or literal field")
                    }
                }
            };
            if let Some(message) = error {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("default"),
                    None,
                    message.into(),
                );
            }
        }
        if field
            .capabilities
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(crate::source::STABLE_SELECTOR))
            && field.value.is_none()
        {
            report_parse(
                &mut self.diagnostics,
                &at.child("capabilities"),
                None,
                "stable_selector requires a scalar value".into(),
            );
        }
        if field.repeat.is_some() {
            if !single_exact || field.value.is_none() {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("repeat"),
                    None,
                    "repeat requires one exact, non-overloaded scalar field".into(),
                );
            } else if field.repeat_as_reference {
                report_parse(
                    &mut self.diagnostics,
                    &at.child("repeat"),
                    None,
                    "repeat cannot be combined with repeat_as_reference".into(),
                );
            }
        }
        let owner = (!schema.is_empty()).then_some(schema);
        if let Some(control) = &field.control {
            if let Some(selector_schema) = &control.selector_schema {
                if selector_schema == "self" {
                    report(
                        &mut self.diagnostics,
                        &at.child("control").child("selector_schema"),
                        DiagnosticCode::Parse,
                        Severity::Error,
                        "selector_schema must name a schema explicitly".to_owned(),
                    );
                }
                self.collect_body_ref(
                    &at.child("control").child("selector_schema"),
                    selector_schema,
                    ctx,
                    owner,
                );
            }
            if control.kind == crate::source::ControlKind::Switch
                && (control.on.is_none() || control.selector_schema.is_none())
            {
                report(
                    &mut self.diagnostics,
                    &at.child("control"),
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "switch control requires on and selector_schema".to_owned(),
                );
            } else if control.kind != crate::source::ControlKind::Switch
                && control.selector_schema.is_some()
            {
                report(
                    &mut self.diagnostics,
                    &at.child("control"),
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "selector_schema is only valid on switch control".to_owned(),
                );
            }
        }
        if field
            .control
            .as_ref()
            .is_some_and(|control| control.kind == crate::source::ControlKind::Constant)
            && !field.value.as_deref().is_some_and(|raw| {
                self.aliases.parse(raw).is_ok_and(|expr| {
                    matches!(
                        expr.alternatives.as_slice(),
                        [Primary::Scalar {
                            kind: expr::ScalarKind::Bool,
                            range: None
                        }]
                    )
                })
            })
        {
            report(
                &mut self.diagnostics,
                &at.child("control"),
                DiagnosticCode::Parse,
                Severity::Error,
                "a constant predicate must have a scalar bool value".to_owned(),
            );
        }
        if let Some(raw) = &field.at_suffix
            && let Some(parsed) = self.expr(&at.child("at_suffix"), raw, ctx)
        {
            self.collect_refs_from_expr(&at.child("at_suffix"), &parsed, owner);
        }
        if field.at_suffix.is_some() && field.value.is_none() {
            report(
                &mut self.diagnostics,
                &at.child("at_suffix"),
                DiagnosticCode::Parse,
                Severity::Error,
                "at_suffix requires a scalar value".to_owned(),
            );
        }
        if field.repeat_as_reference
            && !field.value.as_ref().is_some_and(|raw| {
                self.aliases
                    .parse(raw)
                    .is_ok_and(|expr| matches!(expr.alternatives.as_slice(), [Primary::Def(_)]))
            })
        {
            report(
                &mut self.diagnostics,
                &at.child("repeat_as_reference"),
                DiagnosticCode::Parse,
                Severity::Error,
                "repeat_as_reference requires a single def<T> value".to_owned(),
            );
        }
        if field.min_literal_id.is_some()
            && !field.value.as_ref().is_some_and(|raw| {
                self.aliases.parse(raw).is_ok_and(|expr| {
                    expr.alternatives
                        .iter()
                        .any(|item| matches!(item, Primary::Ref(_)))
                })
            })
        {
            report(
                &mut self.diagnostics,
                &at.child("min_literal_id"),
                DiagnosticCode::Parse,
                Severity::Error,
                "min_literal_id requires a reference alternative".to_owned(),
            );
        }
        if (field.decimal_places.is_some() || field.auto_radix)
            && !field.value.as_ref().is_some_and(|raw| {
                self.aliases.parse(raw).is_ok_and(|expr| {
                    expr.alternatives.iter().any(|item| {
                        use expr::ScalarKind::{Decimal, Float, Int};
                        match item {
                            Primary::Scalar {
                                kind: Float | Decimal,
                                ..
                            } => true,
                            Primary::Scalar { kind: Int, .. } => field.decimal_places.is_none(),
                            _ => false,
                        }
                    })
                })
            })
        {
            let (key, expected) = if field.decimal_places.is_some() {
                ("decimal_places", "a float or decimal alternative")
            } else {
                ("auto_radix", "a numeric alternative")
            };
            report(
                &mut self.diagnostics,
                &at.child(key),
                DiagnosticCode::Parse,
                Severity::Error,
                format!("{key} requires {expected}"),
            );
        }
        if let Some(key) = &field.key
            && let Some(parsed) = self.expr(&at.child("key"), key, ctx)
        {
            self.collect_refs_from_expr(&at.child("key"), &parsed, owner);
        }
        let mut payload_count = 0usize;
        if let Some(value) = &field.value {
            payload_count += 1;
            if let Some(parsed) = self.expr(&at.child("value"), value, ctx) {
                self.collect_refs_from_expr(&at.child("value"), &parsed, owner);
            }
        }
        if let Some(body) = &field.body {
            payload_count += 1;
            self.collect_body_ref(&at.child("body"), body, ctx, owner);
        }
        if let Some(list) = &field.list {
            payload_count += 1;
            if let Some(parsed) = self.expr(&at.child("list"), list, &ctx.without_siblings()) {
                self.collect_refs_from_expr(&at.child("list"), &parsed, owner);
            }
        }
        if payload_count > 1 {
            report(
                &mut self.diagnostics,
                at,
                DiagnosticCode::Parse,
                Severity::Error,
                "a field must declare exactly one of `value` / `body` / `list`".to_owned(),
            );
        }
        self.forbid_params(&at.child("card"), &field.card, "a card");
        if let Err(failure) = parse_card(&field.card) {
            report_parse(&mut self.diagnostics, &at.child("card"), None, failure);
        } else {
            self.lint_card(&at.child("card"), &field.card);
        }
        if let Some(scope) = &field.scope {
            let scope_at = at.child("scope");
            for (key, scopes) in [("in", &scope.scope_in), ("entry", &scope.entry)] {
                for (index, name) in scopes.iter().flatten().enumerate() {
                    self.forbid_params(&scope_at.child(key).index(index), name, "a scope effect");
                }
            }
            if let Some(push) = &scope.push {
                self.forbid_params(&scope_at.child("push"), push, "a scope effect");
            }
            for (register, target) in &scope.set.clone().unwrap_or_default() {
                self.forbid_params(
                    &scope_at.child("set").child(register),
                    register,
                    "a scope effect",
                );
                self.forbid_params(
                    &scope_at.child("set").child(register),
                    target,
                    "a scope effect",
                );
            }
        }
        if let Some(name) = &field.value_doc_type {
            let note = at.child("value_doc_type");
            if field.value.is_none() {
                report(
                    &mut self.diagnostics,
                    &note,
                    DiagnosticCode::Parse,
                    Severity::Error,
                    "value_doc_type requires a scalar field".to_owned(),
                );
            }
            self.references.push(Reference {
                kind: RefKind::Type,
                name: name.clone(),
                subtype: None,
                owner: None,
                at: note,
            });
        }
        if let Some(def) = &field.def {
            let def_at = at.child("def");
            self.forbid_params(&def_at.child("type"), &def.type_name, "a def type");
            match parse_def_type(&def.type_name) {
                Ok((type_name, subtype)) => {
                    self.references.push(Reference {
                        kind: RefKind::Type,
                        name: type_name.clone(),
                        subtype,
                        owner: owner.map(ToOwned::to_owned),
                        at: def_at.child("type"),
                    });
                }
                Err(failure) => {
                    report_parse(&mut self.diagnostics, &def_at.child("type"), None, failure)
                }
            }
            if let Some(name) = &def.name {
                self.forbid_params(&def_at.child("name"), name, "a def name source");
                if let Err(failure) = parse_def_name(name) {
                    report_parse(&mut self.diagnostics, &def_at.child("name"), None, failure);
                }
            }
        }
    }

    /// Collects the reference and call site of one `body` string.
    fn collect_body_ref(&mut self, at: &At, raw: &str, ctx: &ParamCtx, owner: Option<&str>) {
        let Some(reference) = self.schema_ref(at, raw, ctx) else {
            return;
        };
        if reference.name != "self" {
            self.references.push(Reference {
                kind: RefKind::Schema,
                name: reference.name.clone(),
                subtype: None,
                owner: owner.map(ToOwned::to_owned),
                at: at.clone(),
            });
        }
        if !reference.args.is_empty() {
            self.calls.push(CallSite {
                callee: reference.name.clone(),
                args: reference.args.clone(),
                caller: owner.unwrap_or_default().to_owned(),
            });
        }
    }

    /// Collects the type/enum/schema references of one parsed expression.
    fn collect_refs_from_expr(&mut self, at: &At, parsed: &Expr, owner: Option<&str>) {
        for alternative in &parsed.alternatives {
            match alternative {
                Primary::Ref(argument) | Primary::Def(argument) => match argument {
                    expr::Argument::Path(segments) | expr::Argument::Stripped { segments, .. } => {
                        let names = segments
                            .iter()
                            .filter_map(|segment| match segment {
                                Segment::Name(name) => Some(name.clone()),
                                Segment::Param(_) => None,
                            })
                            .collect::<Vec<_>>();
                        if let Some(type_name) = names.first() {
                            self.references.push(Reference {
                                kind: RefKind::Type,
                                name: type_name.clone(),
                                subtype: names.get(1).cloned(),
                                owner: owner.map(ToOwned::to_owned),
                                at: at.clone(),
                            });
                        }
                    }
                },
                Primary::Scope(argument) => {
                    if let Some([Segment::Name(scope), Segment::Name(name)]) = argument.segments() {
                        if scope != "any" && !self.scope_types.contains(scope) {
                            report(
                                &mut self.diagnostics,
                                at,
                                DiagnosticCode::ScopeReferenceError,
                                Severity::Error,
                                format!("undeclared operand scope {scope}"),
                            );
                        }
                        self.references.push(Reference {
                            kind: RefKind::Enum,
                            name: name.clone(),
                            subtype: None,
                            owner: owner.map(ToOwned::to_owned),
                            at: at.clone(),
                        });
                    }
                }
                Primary::Enum(argument) => {
                    if let Some(name) = first_name(argument) {
                        self.references.push(Reference {
                            kind: RefKind::Enum,
                            name,
                            subtype: None,
                            owner: owner.map(ToOwned::to_owned),
                            at: at.clone(),
                        });
                    }
                }
                Primary::Literal(parts) => {
                    for part in parts {
                        if let expr::LiteralPart::Hole(hole) = part {
                            self.collect_refs_from_expr(at, hole, owner);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Check 2: include conflicts.
    fn check_include_conflicts(&mut self) {
        let schema_names = self.schemas.keys().cloned().collect::<Vec<_>>();
        for name in schema_names {
            let Some(schema) = self.schemas.get(&name) else {
                continue;
            };
            if schema.include.is_empty() {
                continue;
            }
            let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for mixin_name in schema.include {
                if let Some(mixin) = self.mixins.get(mixin_name) {
                    for key in mixin.value.fields.keys() {
                        owners
                            .entry(key.clone())
                            .or_default()
                            .push(mixin_name.clone());
                    }
                }
            }
            for key in schema.fields.keys() {
                owners.entry(key.clone()).or_default().push(String::new());
            }
            for (key, sources) in owners {
                let mixins_only = sources.iter().filter(|source| !source.is_empty()).count();
                let body = sources.iter().any(|source| source.is_empty());
                if mixins_only > 1 {
                    report(
                        &mut self.diagnostics,
                        &schema.at.child("include"),
                        DiagnosticCode::IncludeConflict,
                        Severity::Error,
                        format!("field `{key}` is declared by {} mixins", mixins_only),
                    );
                    continue;
                }
                if mixins_only == 1 && body && !self.body_overrides(schema, &key) {
                    report(
                        &mut self.diagnostics,
                        &schema.at.child("fields").child(&key),
                        DiagnosticCode::IncludeConflict,
                        Severity::Error,
                        format!(
                            "field `{key}` is declared by both a mixin and the schema; \
                             mark the schema field `\"override\": true` to take over"
                        ),
                    );
                }
            }
        }
    }

    fn body_overrides(&self, schema: &SchemaDef<'_>, key: &str) -> bool {
        schema
            .fields
            .get(key)
            .is_some_and(|overloads| match overloads {
                FieldOverloads::One(field) => field.override_field == Some(true),
                FieldOverloads::Many(fields) => fields
                    .iter()
                    .any(|field| field.override_field == Some(true)),
            })
    }

    /// Check 3: unreachable overloads and covered patterns.
    fn check_unreachable_overloads(&mut self) {
        let schema_names = self.schemas.keys().cloned().collect::<Vec<_>>();
        for name in schema_names {
            let Some(schema) = self.schemas.get(&name) else {
                continue;
            };
            for (key, overloads) in schema.fields {
                let list: &[FieldSpec] = match overloads {
                    FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
                    FieldOverloads::Many(fields) => fields.as_slice(),
                };
                for later in 1..list.len() {
                    for earlier in 0..later {
                        if field_structure_eq(self.aliases, &list[earlier], &list[later]) {
                            report(
                                &mut self.diagnostics,
                                &schema.at.child("fields").child(key).index(later),
                                DiagnosticCode::UnreachableOverload,
                                Severity::Error,
                                format!(
                                    "overload {later} of `{key}` is fully shadowed by overload {earlier}"
                                ),
                            );
                            break;
                        }
                    }
                }
            }
            for later in 1..schema.patterns.len() {
                for earlier in 0..later {
                    if field_structure_eq(
                        self.aliases,
                        &schema.patterns[earlier],
                        &schema.patterns[later],
                    ) {
                        report(
                            &mut self.diagnostics,
                            &schema.at.child("patterns").index(later),
                            DiagnosticCode::UnreachableOverload,
                            Severity::Error,
                            format!("pattern {later} is fully covered by pattern {earlier}"),
                        );
                        break;
                    }
                }
            }
        }
    }

    /// Check 4: parameter position, one level, and the instantiation cap.
    fn check_parameters(&mut self) {
        for use_site in &self.params {
            let known = use_site
                .formals
                .iter()
                .any(|formal| formal == &use_site.name);
            if !known {
                let reason = format!(
                    "parameter `${}` is not a formal of the enclosing schema ({})",
                    use_site.name, use_site.what
                );
                report(
                    &mut self.diagnostics,
                    &use_site.at,
                    DiagnosticCode::ParameterError,
                    Severity::Error,
                    reason,
                );
            }
        }
        self.check_instantiation_cap();
    }

    /// Check 4c: the 64-instance cap, statically approximated. Each call
    /// site contributes the product of its argument domain sizes; concrete
    /// names count 1, and a forwarded formal counts the caller's instances. Sites with
    /// unresolvable domains cannot prove an excess and are not counted.
    fn check_instantiation_cap(&mut self) {
        let mut counts: BTreeMap<String, u64> = self
            .schemas
            .iter()
            .filter(|(_, schema)| !schema.formals.is_empty())
            .map(|(name, _)| (name.clone(), 0u64))
            .collect();
        for _ in 0..32 {
            // Each round recomputes every callee as the sum over its call
            // sites from the previous round (a fixpoint, not an accumulation).
            let mut next: BTreeMap<String, u64> =
                counts.keys().map(|name| (name.clone(), 0u64)).collect();
            let mut concrete_calls = BTreeSet::new();
            for call in &self.calls {
                if !counts.contains_key(&call.callee) {
                    continue;
                }
                // Repeated concrete tuples lower to the same arena instance,
                // regardless of how many fields call them.
                if let Some(arguments) = call
                    .args
                    .iter()
                    .map(|argument| match argument {
                        Actual::Name(name) => Some(name.as_str()),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    && !concrete_calls.insert((call.callee.as_str(), arguments))
                {
                    continue;
                }
                let Some(product) = self.call_domain_product(call, &counts) else {
                    continue;
                };
                let entry = next.entry(call.callee.clone()).or_insert(0);
                *entry = (*entry + product).min(INSTANTIATION_CAP);
            }
            if next == counts {
                break;
            }
            counts = next;
        }
        for (name, count) in counts {
            if count > 64 {
                let Some(schema) = self.schemas.get(&name) else {
                    continue;
                };
                let at = schema.at.clone();
                report(
                    &mut self.diagnostics,
                    &at,
                    DiagnosticCode::ParameterError,
                    Severity::Error,
                    format!("schema `{name}` has {count} instances, over the limit of 64"),
                );
            }
        }
    }

    fn call_domain_product(&self, call: &CallSite, counts: &BTreeMap<String, u64>) -> Option<u64> {
        let mut product = 1u64;
        for argument in &call.args {
            let domain = match argument {
                Actual::Name(_) => 1u64,
                Actual::Param { name, .. } => {
                    // A forwarded formal instantiates once per caller instance.
                    let caller = self.schemas.get(&call.caller)?;
                    if !caller.formals.iter().any(|formal| formal == name) {
                        return None;
                    }
                    *counts.get(&call.caller)?
                }
            };
            product = product.saturating_mul(domain.max(1)).min(INSTANTIATION_CAP);
        }
        Some(product)
    }

    /// Check 5: scope names and link `from` lists.
    fn check_scopes(&mut self) {
        let declared = self.scope_types.clone();
        let scope_names = |name: &str| name == "any" || declared.contains(name);
        for (file_name, file) in self.sources {
            for (entry_name, rule) in &file.files {
                if let Some(RootSpec::Instance(field)) = rule.root.as_ref() {
                    let at = At {
                        file: file_name.clone(),
                        pointer: join_pointer("/files", entry_name),
                    };
                    self.check_scope_effect(&at.child("root"), field, &scope_names, None);
                }
            }
            for (key, spec) in &file.schemas {
                let at = At {
                    file: file_name.clone(),
                    pointer: join_pointer("/schemas", key),
                };
                match spec {
                    SchemaSpec::Block(block) => {
                        self.check_scope_fields(&at, &block.fields, &block.patterns, &scope_names);
                    }
                    SchemaSpec::List { .. } => {}
                }
            }
            for (name, mixin) in &file.mixins {
                let at = At {
                    file: file_name.clone(),
                    pointer: join_pointer("/mixins", name),
                };
                self.check_scope_fields(&at, &mixin.fields, &[], &scope_names);
            }
            if let Some(scopes) = &file.scopes {
                let at = At {
                    file: file_name.clone(),
                    pointer: "/scopes".to_owned(),
                };
                for (name, link) in &scopes.links {
                    let link_at = at.child("links").child(name);
                    for scope in &link.from {
                        if !scope_names(scope) {
                            report(
                                &mut self.diagnostics,
                                &link_at,
                                DiagnosticCode::ScopeReferenceError,
                                Severity::Error,
                                format!("link `{name}` has undeclared `from` scope `{scope}`"),
                            );
                        }
                    }
                    if !scope_names(&link.to) {
                        report(
                            &mut self.diagnostics,
                            &link_at,
                            DiagnosticCode::ScopeReferenceError,
                            Severity::Error,
                            format!("link `{name}` has undeclared `to` scope `{}`", link.to),
                        );
                    }
                }
                for (index, compat) in scopes.compat.iter().enumerate() {
                    let compat_at = at.child("compat").index(index);
                    for name in [&compat.actual, &compat.expected] {
                        if !scope_names(name) {
                            report(
                                &mut self.diagnostics,
                                &compat_at,
                                DiagnosticCode::ScopeReferenceError,
                                Severity::Error,
                                format!("compat names undeclared scope `{name}`"),
                            );
                        }
                    }
                }
            }
        }
    }

    fn check_scope_fields(
        &mut self,
        at: &At,
        fields: &BTreeMap<String, FieldOverloads>,
        patterns: &[FieldSpec],
        scope_names: &impl Fn(&str) -> bool,
    ) {
        for (key, overloads) in fields {
            let list: &[FieldSpec] = match overloads {
                FieldOverloads::One(field) => std::slice::from_ref(field.as_ref()),
                FieldOverloads::Many(fields) => fields.as_slice(),
            };
            for field in list {
                self.check_scope_effect(
                    &at.child("fields").child(key),
                    field,
                    scope_names,
                    Some(fields),
                );
            }
        }
        for (index, pattern) in patterns.iter().enumerate() {
            self.check_scope_effect(
                &at.child("patterns").index(index),
                pattern,
                scope_names,
                Some(fields),
            );
        }
    }

    fn check_scope_effect(
        &mut self,
        at: &At,
        field: &FieldSpec,
        scope_names: &impl Fn(&str) -> bool,
        siblings: Option<&BTreeMap<String, FieldOverloads>>,
    ) {
        let Some(scope) = &field.scope else {
            return;
        };
        let scope_at = at.child("scope");
        for (key, scopes) in [("in", &scope.scope_in), ("entry", &scope.entry)] {
            for (index, name) in scopes.iter().flatten().enumerate() {
                if first_param(name).is_some() {
                    continue;
                }
                if !scope_names(name) {
                    report(
                        &mut self.diagnostics,
                        &scope_at.child(key).index(index),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        format!("`scope.{key}` names undeclared scope `{name}`"),
                    );
                }
            }
        }
        if let Some(push) = &scope.push
            && first_param(push).is_none()
            && !scope_names(push)
        {
            report(
                &mut self.diagnostics,
                &scope_at.child("push"),
                DiagnosticCode::ScopeReferenceError,
                Severity::Error,
                format!("`scope.push` names undeclared scope `{push}`"),
            );
        }
        if let Some(choice) = &scope.set_by_bool {
            let choice_at = scope_at.child("set_by_bool");
            let selector = match siblings.and_then(|fields| fields.get(&choice.field)) {
                Some(FieldOverloads::One(field)) => Some(field.as_ref()),
                Some(FieldOverloads::Many(fields)) if fields.len() == 1 => fields.first(),
                _ => None,
            };
            if field.body.is_none() || selector.and_then(|f| f.value.as_deref()) != Some("bool") {
                report(
                    &mut self.diagnostics,
                    &choice_at.child("field"),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    "`scope.set_by_bool` requires a block and one direct, non-overloaded boolean sibling".to_owned(),
                );
            }
            if !self.registers.contains(&choice.register)
                || scope
                    .set
                    .iter()
                    .flatten()
                    .any(|(name, _)| name.eq_ignore_ascii_case(&choice.register))
            {
                report(
                    &mut self.diagnostics,
                    &choice_at.child("register"),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!(
                        "`scope.set_by_bool` requires a declared register not already assigned by `scope.set`, got `{}`",
                        choice.register
                    ),
                );
            }
            for (key, target) in [("yes", &choice.yes), ("no", &choice.no)] {
                if target == "any" || !scope_names(target) {
                    report(
                        &mut self.diagnostics,
                        &choice_at.child(key),
                        DiagnosticCode::ScopeReferenceError,
                        Severity::Error,
                        format!(
                            "`scope.set_by_bool.{key}` requires a concrete declared scope, got `{target}`"
                        ),
                    );
                }
            }
        }
        for (register, target) in scope.set.iter().flatten() {
            if first_param(register).is_some() || first_param(target).is_some() {
                continue;
            }
            if !self.registers.contains(register) {
                report(
                    &mut self.diagnostics,
                    &scope_at.child("set").child(register),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!("`scope.set` names undeclared register `{register}`"),
                );
            }
            if !scope_names(target) {
                report(
                    &mut self.diagnostics,
                    &scope_at.child("set").child(register),
                    DiagnosticCode::ScopeReferenceError,
                    Severity::Error,
                    format!("`scope.set` assigns undeclared scope `{target}`"),
                );
            }
        }
    }

    /// Check 1 (errors): every collected reference must resolve.
    fn check_undefined_references(&mut self) {
        for reference in &self.references {
            let missing = match reference.kind {
                RefKind::Schema => !self.schemas.contains_key(&reference.name),
                RefKind::Mixin => !self.mixins.contains_key(&reference.name),
                RefKind::Type => !self.types.contains_key(&reference.name),
                RefKind::Enum => !self.enums.contains_key(&reference.name),
                RefKind::Trait => !self.traits.contains_key(&reference.name),
            };
            if missing {
                report(
                    &mut self.diagnostics,
                    &reference.at,
                    DiagnosticCode::UndefinedReference,
                    Severity::Error,
                    format!(
                        "{} `{}` is not defined",
                        reference.kind.label(),
                        reference.name
                    ),
                );
                continue;
            }
            if let Some(subtype) = &reference.subtype
                && let Some(type_def) = self.types.get(&reference.name)
                && !type_def.value.subtypes.contains_key(subtype)
            {
                report(
                    &mut self.diagnostics,
                    &reference.at,
                    DiagnosticCode::UndefinedReference,
                    Severity::Error,
                    format!(
                        "subtype `{subtype}` is not defined on type `{}`",
                        reference.name
                    ),
                );
            }
        }
    }

    /// Check 1 (warnings): definitions never referenced.
    fn check_unused_definitions(&mut self) {
        let mut used_schemas = BTreeSet::new();
        let mut queue = self.root_schemas.clone();
        queue.extend(
            self.references
                .iter()
                .filter(|reference| reference.kind == RefKind::Schema && reference.owner.is_none())
                .map(|reference| reference.name.clone()),
        );
        while let Some(name) = queue.pop() {
            if !used_schemas.insert(name.clone()) {
                continue;
            }
            let includes = self
                .schemas
                .get(&name)
                .map(|schema| schema.include.to_vec())
                .unwrap_or_default();
            queue.extend(
                self.references
                    .iter()
                    .filter(|reference| {
                        reference.kind == RefKind::Schema
                            && reference.owner.as_deref().is_some_and(|owner| {
                                owner == name || includes.iter().any(|include| include == owner)
                            })
                    })
                    .map(|reference| reference.name.clone()),
            );
        }
        let mut used_mixins = BTreeSet::new();
        for schema in self.schemas.values() {
            used_mixins.extend(schema.include.iter().cloned());
        }

        let used_types = self
            .references
            .iter()
            .filter(|reference| reference.kind == RefKind::Type)
            .map(|reference| reference.name.clone())
            .collect::<BTreeSet<_>>();
        let used_enums = self
            .references
            .iter()
            .filter(|reference| reference.kind == RefKind::Enum)
            .map(|reference| reference.name.clone())
            .collect::<BTreeSet<_>>();
        let used_traits = self
            .references
            .iter()
            .filter(|reference| reference.kind == RefKind::Trait)
            .map(|reference| reference.name.clone())
            .collect::<BTreeSet<_>>();

        for (name, schema) in &self.schemas {
            if !used_schemas.contains(name) {
                report(
                    &mut self.diagnostics,
                    &schema.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("schema `{name}` is never referenced"),
                );
            }
        }
        for (name, mixin) in &self.mixins {
            if !used_mixins.contains(name) {
                report(
                    &mut self.diagnostics,
                    &mixin.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("mixin `{name}` is never included"),
                );
            }
        }
        for (name, type_def) in &self.types {
            if !used_types.contains(name) {
                report(
                    &mut self.diagnostics,
                    &type_def.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("type `{name}` is never referenced"),
                );
            }
        }
        for (name, enum_def) in &self.enums {
            if !used_enums.contains(name) {
                report(
                    &mut self.diagnostics,
                    &enum_def.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("enum `{name}` is never referenced"),
                );
            }
        }
        for (name, trait_def) in &self.traits {
            if !used_traits.contains(name) {
                report(
                    &mut self.diagnostics,
                    &trait_def.at,
                    DiagnosticCode::UnusedDefinition,
                    Severity::Warning,
                    format!("trait `{name}` is never implemented"),
                );
            }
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

/// The first named segment of a constructor argument.
pub(crate) fn first_name(argument: &expr::Argument) -> Option<String> {
    match argument {
        expr::Argument::Path(segments) | expr::Argument::Stripped { segments, .. } => {
            segments.iter().find_map(|segment| match segment {
                Segment::Name(name) => Some(name.clone()),
                Segment::Param(_) => None,
            })
        }
    }
}

/// All formal parameters appearing in a parsed expression.
fn expr_params(parsed: &Expr) -> Vec<Param> {
    fn walk(parsed: &Expr, out: &mut Vec<Param>) {
        for alternative in &parsed.alternatives {
            match alternative {
                Primary::Param(param) => out.push(param.clone()),
                Primary::Ref(argument)
                | Primary::Def(argument)
                | Primary::Enum(argument)
                | Primary::Scope(argument) => {
                    if let Some(segments) = argument.segments() {
                        for segment in segments {
                            if let Segment::Param(param) = segment {
                                out.push(param.clone());
                            }
                        }
                    }
                }
                Primary::Literal(parts) => {
                    for part in parts {
                        if let expr::LiteralPart::Hole(hole) = part {
                            walk(hole, out);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(parsed, &mut out);
    out
}

/// The first `$name` spelled in a raw string, if any.
fn first_param(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'$' {
            continue;
        }
        let next = bytes.get(index + 1)?;
        if next.is_ascii_alphabetic() || *next == b'_' {
            let rest = &raw[index + 1..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            return Some(rest[..end].to_owned());
        }
    }
    None
}

/// Parses `Name`, `Name<F1,F2>`.
pub(crate) fn parse_schema_key(raw: &str) -> Result<(String, Vec<String>), String> {
    let raw = raw.trim();
    let Some(open) = raw.find('<') else {
        if is_ident(raw) {
            return Ok((raw.to_owned(), Vec::new()));
        }
        return Err(format!("`{raw}` is not a schema name"));
    };
    if !raw.ends_with('>') {
        return Err(format!("schema name `{raw}` is missing its closing `>`"));
    }
    let name = raw[..open].trim();
    if !is_ident(name) {
        return Err(format!("`{name}` is not a schema name"));
    }
    let mut formals = Vec::new();
    for formal in raw[open + 1..raw.len() - 1].split(',') {
        let formal = formal.trim();
        if !is_ident(formal) {
            return Err(format!("`{formal}` is not a formal parameter name"));
        }
        formals.push(formal.to_owned());
    }
    if formals.is_empty() {
        return Err(format!("schema `{name}` has an empty parameter list"));
    }
    Ok((name.to_owned(), formals))
}

/// Parses `self`, `Name`, or `Name<arg, arg>`.
pub(crate) fn parse_schema_ref(raw: &str) -> Result<SchemaRef, String> {
    let raw = raw.trim();
    if raw == "self" {
        return Ok(SchemaRef {
            name: "self".to_owned(),
            args: Vec::new(),
        });
    }
    let Some(open) = raw.find('<') else {
        if is_ident(raw) {
            return Ok(SchemaRef {
                name: raw.to_owned(),
                args: Vec::new(),
            });
        }
        return Err(format!("`{raw}` is not a schema reference"));
    };
    if !raw.ends_with('>') {
        return Err(format!(
            "schema reference `{raw}` is missing its closing `>`"
        ));
    }
    let name = raw[..open].trim();
    if !is_ident(name) {
        return Err(format!("`{name}` is not a schema name"));
    }
    let mut args = Vec::new();
    for argument in raw[open + 1..raw.len() - 1].split(',') {
        let argument = argument.trim();
        if argument.is_empty() {
            return Err(format!("schema `{name}` has an empty argument"));
        }
        if let Some(parameter) = argument.strip_prefix('$') {
            if !is_ident(parameter) {
                return Err(format!("`{argument}` is not a schema argument"));
            }
            args.push(Actual::Param {
                name: parameter.to_owned(),
            });
        } else if is_ident(argument) {
            args.push(Actual::Name(argument.to_owned()));
        } else {
            return Err(format!(
                "`{argument}` is not a schema argument (only names and `$parameters` qualify)"
            ));
        }
    }
    Ok(SchemaRef {
        name: name.to_owned(),
        args,
    })
}

/// Parses `1`, `0..1`, `1..*`, `2..5`.
pub(crate) fn parse_card(raw: &str) -> Result<(u32, Option<u32>), String> {
    let raw = raw.trim();
    let (lower, upper) = raw.split_once("..").unwrap_or((raw, raw));
    let lower = lower.trim();
    let upper = upper.trim();
    let min = lower
        .parse::<u32>()
        .map_err(|_| format!("`{raw}` is not a card"))?;
    let max = if upper == "*" {
        None
    } else {
        Some(
            upper
                .parse::<u32>()
                .map_err(|_| format!("`{raw}` is not a card"))?,
        )
    };
    if max.is_some_and(|max| max < min) {
        return Err(format!(
            "card `{raw}` has a lower bound above its upper bound"
        ));
    }
    Ok((min, max))
}

/// Extract the root discriminator and separator for zero-based repeated block names.
pub(crate) fn ordinal_name_parts(raw: &str) -> Option<(&str, &str)> {
    let (field, separator) = raw.strip_prefix("ordinal:")?.split_once(':')?;
    (is_ident(field)
        && !separator.is_empty()
        && separator
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some((field, separator))
}

/// Checks the supported definition name sources.
pub(crate) fn parse_def_name(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw == "key" || raw == "file" || ordinal_name_parts(raw).is_some() {
        return Ok(());
    }
    if let Some(field) = raw.strip_prefix("field:")
        && is_ident(field.trim())
    {
        return Ok(());
    }
    Err(format!("`{raw}` is not a def name source"))
}

/// Parses `T` or `T.subtype`.
pub(crate) fn parse_def_type(raw: &str) -> Result<(String, Option<String>), String> {
    let raw = raw.trim();
    match raw.split_once('.') {
        Some((type_name, subtype)) if is_ident(type_name.trim()) && is_ident(subtype.trim()) => {
            Ok((type_name.trim().to_owned(), Some(subtype.trim().to_owned())))
        }
        None if is_ident(raw) => Ok((raw.to_owned(), None)),
        _ => Err(format!("`{raw}` is not a def type")),
    }
}

fn is_ident(raw: &str) -> bool {
    let mut chars = raw.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
        && chars.all(|next| next.is_ascii_alphanumeric() || next == '_')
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
mod tests {
    use super::*;

    /// The examples of `crates/rules/LANGUAGE.md` folded into one fully
    /// referenced document: it must produce zero diagnostics.
    const CLEAN: &str = r#"{
  "files": {
    "events": {
      "path": "events",
      "ext": "txt",
      "root": "events_file"
    },
    "scripted_effects": {
      "path": "common/scripted_effects",
      "ext": "txt",
      "root": "scripted_effects_file"
    },
    "on_actions": {
      "path": "common/on_actions",
      "ext": "txt",
      "root": "on_actions_file"
    }
  },
  "schemas": {
    "events_file": {
      "fields": {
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
        "title": {
          "value": "loc",
          "card": "0..1"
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
        "picture": {
          "value": "ref<sprite> | enum<pictures>",
          "card": "0..*"
        }
      }
    },
    "event_option": {
      "fields": {
        "name": {
          "value": "loc",
          "card": "0..1"
        },
        "ai_chance": {
          "body": "mtth",
          "card": "0..1"
        }
      }
    },
    "mtth": {
      "fields": {
        "days": {
          "value": "int[0..]",
          "card": "0..1"
        },
        "factor": {
          "value": "float",
          "card": "0..1"
        }
      }
    },
    "scripted_effects_file": {
      "patterns": [{"key":"def<scripted_effect>","body":"effect","card":"0..*"}]
    },
    "effect": {
      "fields": {
        "add_prestige": {
          "value": "int",
          "card": "0..*"
        },
        "if": {
          "body": "self",
          "card": "0..*",
          "control": {
            "kind": "branch",
            "guard": "limit",
            "chain": [
              "else"
            ]
          }
        },
        "else": {
          "body": "self",
          "card": "0..*",
          "control": {
            "kind": "branch_continue"
          }
        },
        "limit": {
          "body": "trigger",
          "card": "0..1",
          "control": {
            "kind": "guard"
          }
        },
        "hidden_effect": {
          "body": "self",
          "card": "0..*",
          "control": {
            "kind": "transparent"
          }
        }
      },
      "patterns": [
        {
          "key": "link",
          "body": "self",
          "card": "0..*"
        }
      ]
    },
    "trigger": {
      "fields": {
        "always": {
          "value": "bool",
          "card": "0..1"
        },
        "has_country_modifier": {
          "value": "ref<event_modifier>",
          "card": "0..1"
        }
      },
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
        {"key": "enum<on_actions_country>", "body": "on_action_body<country>", "card": "0..*"},
        {"key": "enum<on_actions_province>", "body": "on_action_body<province>", "card": "0..*"}
      ]
    },
    "on_action_body<S>": {
      "fields": {
        "events": {
          "list": "ref<event.$S>",
          "card": "0..*"
        }
      }
    }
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
  "types": {
    "event": {
      "resolution": "replace",
      "subtypes": {
        "country": {},
        "province": {},
        "triggered": {}
      }
    },
    "scripted_effect": {
      "resolution": "replace",
      "impl": {
        "Template": {
          "body": "effect"
        }
      }
    },
    "event_modifier": {},
    "sprite": {}
  },
  "traits": {
    "Template": {}
  },
  "enums": {
    "pictures": [
      "one",
      "two"
    ],
    "on_actions_country": [
      "on_startup"
    ],
    "on_actions_province": [
      "on_province_religion_converted"
    ]
  },
  "scopes": {
    "types": [
      "country",
      "province"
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
      },
      "from": {
        "role": "from",
        "chain": true
      }
    },
    "links": {
      "owner": {
        "from": [
          "province"
        ],
        "to": "country"
      },
      "capital": {
        "from": [
          "country"
        ],
        "to": "province"
      }
    }
  }
}"#;

    fn run(sources: &[(&str, &str)]) -> Vec<Diagnostic> {
        let parsed = sources
            .iter()
            .map(|(name, json)| {
                (
                    (*name).to_owned(),
                    serde_json::from_str(&fill_cards(json)).expect("source parses"),
                )
            })
            .collect::<Vec<_>>();
        check(&parsed)
    }

    #[test]
    fn reject_unknown_empty_and_ambiguous_member_docs() {
        let ds = run(&[(
            "notes.json",
            r#"{
            "enums": {"season": {"members": ["spring"], "docs": {"Spring":"Bad spelling.", "spring":" "}}},
            "types": {"event": {"numeric_id_max": 1000, "docs": {"x.01":"First.", "X.1":"Second."}}},
            "schemas": {"root": {"unmatched_key_docs": {"unused":" "}}}
        }"#,
        )]);
        assert!(
            ds.iter()
                .any(|d| d.code == DiagnosticCode::UndefinedReference
                    && d.pointer == "/enums/season/docs/Spring"),
            "{ds:#?}"
        );
        assert!(
            ds.iter().any(
                |d| d.code == DiagnosticCode::Parse && d.pointer == "/enums/season/docs/spring"
            )
        );
        assert!(ds.iter().any(|d| d.code == DiagnosticCode::DuplicateName
            && d.pointer.starts_with("/types/event/docs/")));
        assert!(ds.iter().any(|d| d.code == DiagnosticCode::Parse
            && d.pointer == "/schemas/root/unmatched_key_docs/unused"));
    }

    #[test]
    fn parameter_notes_check_script_identity_names_and_schema_links() {
        let ds = run(&[(
            "parameters.json",
            r#"{"types":{"script":{"parameter_docs":{
                "foo":{"Name":"Valid."}, "FOO":{"kind":"Also a note."},
                "empty":{}, "blank":{"arg":" "}, "broken":"missing", "invalid":"self"
            }}}}"#,
        )]);
        for (name, code) in [
            ("foo", DiagnosticCode::DuplicateName),
            ("empty", DiagnosticCode::Parse),
            ("blank/arg", DiagnosticCode::Parse),
            ("broken", DiagnosticCode::UndefinedReference),
            ("invalid", DiagnosticCode::Parse),
        ] {
            assert!(
                ds.iter().any(|d| d.code == code
                    && d.pointer == format!("/types/script/parameter_docs/{name}")),
                "{ds:#?}"
            );
        }
    }

    #[test]
    fn value_doc_type_only_accepts_declared_types_on_scalar_fields() {
        let ds = run(&[(
            "names.json",
            r#"{
            "types": {"widget": {"docs": {"name1": "Example."}}},
            "schemas": {"parent": {"fields": {
                "name": {"value": "scalar", "value_doc_type": "widget"},
                "typo": {"value": "scalar", "value_doc_type": "missing"},
                "block": {"body": "parent", "value_doc_type": "widget"}
            }}}
        }"#,
        )]);
        assert!(
            ds.iter()
                .any(|d| d.code == DiagnosticCode::UndefinedReference
                    && d.pointer.ends_with("/typo/value_doc_type")),
            "{ds:#?}"
        );
        assert!(
            ds.iter()
                .any(|d| d.code == DiagnosticCode::Parse
                    && d.pointer.ends_with("/block/value_doc_type")),
            "{ds:#?}"
        );
        assert!(!ds.iter().any(|d| d.pointer.contains("/name/")), "{ds:#?}");
    }

    /// Fixtures predate the D14 mandatory `card`, so the corpus-neutral
    /// `0..1` is filled in mechanically and each fixture only spells what it
    /// is about. `missing_card_is_a_parse_error` covers the requirement.
    fn fill_cards(json: &str) -> String {
        let mut value: serde_json::Value = serde_json::from_str(json).expect("fixture is JSON");
        fill_cards_in(&mut value);
        serde_json::to_string(&value).expect("fixture serializes")
    }

    fn fill_cards_in(value: &mut serde_json::Value) {
        let serde_json::Value::Object(document) = value else {
            return;
        };
        for (key, entry) in document.iter_mut() {
            match key.as_str() {
                "schemas" => {
                    if let serde_json::Value::Object(schemas) = entry {
                        for schema in schemas.values_mut() {
                            fill_block_cards(schema);
                        }
                    }
                }
                "mixins" => {
                    if let serde_json::Value::Object(mixins) = entry {
                        for mixin in mixins.values_mut() {
                            if let Some(fields) = mixin.get_mut("fields") {
                                fill_field_cards(fields);
                            }
                        }
                    }
                }
                "files" => {
                    if let serde_json::Value::Object(files) = entry {
                        for rule in files.values_mut() {
                            if let Some(root) = rule.get_mut("root") {
                                fill_spec_cards(root);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Only list shorthand lacks a block description.
    fn fill_block_cards(schema: &mut serde_json::Value) {
        let serde_json::Value::Object(block) = schema else {
            return;
        };
        if block.len() == 1 && block.contains_key("list") {
            return;
        }
        if let Some(fields) = block.get_mut("fields") {
            fill_field_cards(fields);
        }
        if let Some(serde_json::Value::Array(patterns)) = block.get_mut("patterns") {
            for pattern in patterns {
                fill_spec_cards(pattern);
            }
        }
    }

    fn fill_field_cards(fields: &mut serde_json::Value) {
        let serde_json::Value::Object(fields) = fields else {
            return;
        };
        for overloads in fields.values_mut() {
            match overloads {
                serde_json::Value::Array(specs) => {
                    for spec in specs {
                        fill_spec_cards(spec);
                    }
                }
                spec => fill_spec_cards(spec),
            }
        }
    }

    fn fill_spec_cards(spec: &mut serde_json::Value) {
        let serde_json::Value::Object(spec) = spec else {
            return;
        };
        let is_field_spec = ["value", "body", "list"]
            .iter()
            .any(|key| spec.contains_key(*key));
        if is_field_spec && !spec.contains_key("card") {
            spec.insert(
                "card".to_owned(),
                serde_json::Value::String("0..1".to_owned()),
            );
        }
    }

    fn errors(diagnostics: &[Diagnostic]) -> Vec<DiagnosticCode> {
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .map(|diagnostic| diagnostic.code)
            .collect()
    }

    #[test]
    fn clean_document_produces_no_diagnostics() {
        assert_eq!(run(&[("core.json", CLEAN)]), Vec::new());
    }

    #[test]
    fn register_chaining_depends_on_role_instead_of_spelling() {
        for role in ["root", "current", "previous", "from"] {
            let source = format!(
                r#"{{"scopes":{{"registers":{{"arbitrary":{{"role":"{role}","chain":true}}}}}}}}"#
            );
            let diagnostics = run(&[("registers.json", &source)]);
            assert_eq!(
                errors(&diagnostics),
                if matches!(role, "root" | "current") {
                    vec![DiagnosticCode::ScopeReferenceError]
                } else {
                    vec![]
                },
                "{role}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn switch_control_requires_an_explicit_resolvable_selector_schema() {
        for (control, expected) in [
            (
                r#"{"kind":"switch","on":"selector","selector_schema":"predicates"}"#,
                None,
            ),
            (
                r#"{"kind":"switch","on":"selector"}"#,
                Some(DiagnosticCode::Parse),
            ),
            (
                r#"{"kind":"switch","selector_schema":"predicates"}"#,
                Some(DiagnosticCode::Parse),
            ),
            (
                r#"{"kind":"switch","on":"selector","selector_schema":"missing"}"#,
                Some(DiagnosticCode::UndefinedReference),
            ),
            (
                r#"{"kind":"switch","on":"selector","selector_schema":"self"}"#,
                Some(DiagnosticCode::Parse),
            ),
            (
                r#"{"kind":"transparent","selector_schema":"predicates"}"#,
                Some(DiagnosticCode::Parse),
            ),
        ] {
            let source = serde_json::json!({
                "files": {"f": {"path": "events", "root": "effect"}},
                "schemas": {
                    "predicates": {"fields": {"fixed": {"value": "bool"}}},
                    "effect": {"fields": {"dispatch": {
                        "body": "self",
                        "control": serde_json::from_str::<serde_json::Value>(control).unwrap()
                    }}}
                }
            })
            .to_string();
            let diagnostics = run(&[("control.json", &source)]);
            assert_eq!(
                errors(&diagnostics),
                expected.into_iter().collect::<Vec<_>>(),
                "{control}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn constant_control_requires_a_scalar_boolean_predicate() {
        let valid = run(&[(
            "constant.json",
            r#"{"schemas":{"predicate":{"fields":{
            "fixed":{"value":"bool","control":{"kind":"constant"}}
        }}}}"#,
        )]);
        assert!(errors(&valid).is_empty(), "{valid:?}");
        for payload in [r#""value":"int""#, r#""body":"self""#] {
            let source = format!(
                r#"{{"schemas":{{"predicate":{{"fields":{{"fixed":{{{payload},"control":{{"kind":"constant"}}}}}}}}}}}}"#
            );
            let invalid = run(&[("constant.json", &source)]);
            assert!(
                invalid
                    .iter()
                    .any(|item| item.severity == Severity::Error
                        && item.pointer.ends_with("/control")),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn block_forms_reject_missing_targets_invalid_bounds_and_empty_branches() {
        let diagnostics = run(&[(
            "forms.json",
            r#"{
            "files": {"test": {"path":"test", "root":"s"}},
            "schemas": {"s": {
                "fields": {"x": {"value":"int", "card":"0..1"}},
                "patterns": [{"key":"scalar", "value":"int", "card":"0..1"}],
                "forms": [
                    {"fields":{"missing":"1"}},
                    {"patterns":{"1":"1"}},
                    {"fields":{"x":"2..1"}},
                    {}
                ]
            }}
        }"#,
        )]);
        let errors = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .collect::<Vec<_>>();
        assert_eq!(errors.len(), 4, "{diagnostics:#?}");
        assert!(
            errors
                .iter()
                .all(|diagnostic| diagnostic.code == DiagnosticCode::Parse
                    && diagnostic.pointer.starts_with("/schemas/s/forms/"))
        );
    }

    #[test]
    fn list_merge_targets_and_switch_capabilities_require_compatible_types() {
        let source = serde_json::json!({
            "files":{"test":{"path":"test","root":"s","load_warnings":[{
                "key":"ids","condition":"merged_list","target":"int","message":"duplicate"
            }]}},
            "schemas":{"s":{"fields":{
                "ids":{"card":"0..1","list":"int","capabilities":["stable_selector"]}
            }}}
        });
        let ds = run(&[("reader.json", &source.to_string())]);
        for path in [
            "/files/test/load_warnings/0/target",
            "/schemas/s/fields/ids/capabilities",
        ] {
            assert!(
                ds.iter()
                    .any(|d| d.severity == Severity::Error && d.pointer == path),
                "{ds:?}"
            );
        }
    }

    #[test]
    fn reader_roles_require_unambiguous_compatible_inputs() {
        let source = serde_json::json!({
            "files":{"test":{"path":"test","root":"s"}},
            "types":{"var":{}},
            "enums":{"modes":["many","once"], "aliases":["target","output"],"stats":["x","y"]},
            "schemas":{"s":{
                "fields":{
                    "flag":{"card":"0..1","value":"bool"},
                    "less":{"card":"0..1","value":"bool"},
                    "mode":{"card":"0..1","value":"enum<modes>"},
                    "amount":{"card":"0..1","value":"int","repeat":"last"},
                    "base":{"card":"0..*","value":"float","repeat":"last"},
                    "fixed":{"card":"0..*","value":"float","repeat":"last","decimal_places":3},
                    "initial":{"card":"0..1","value":"int","repeat":"last","default":"1"},
                    "many":[{"card":"1","value":"bool"},{"card":"1","body":"s"}],
                    "name":{"card":"0..2","value":"def<var>","repeat_as_reference":true},
                    "untyped":{"card":"1","value":"enum<stats> | decimal | 'extra:{scalar}'"},
                    "stat":{"card":"1","value":"enum<stats> | decimal | 'extra:{scalar}'","decimal_places":3}
                },
                "patterns":[{"key":"def<var>","value":"int","card":"1"},{"key":"enum<aliases>","value":"def<var>","card":"1"}]
            }}
        });
        for (reader, role) in [
            (
                serde_json::json!({"kind":"base_value","value":"flag","multiples":[{"field":"amount","multiplier":1}]}),
                "value",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[]}),
                "multiples",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"BASE","multiplier":1}]}),
                "multiples",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":0}]}),
                "multiples",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"amount","multiples":[{"field":"base","multiplier":1}]}),
                "multiples",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"initial","multiplier":1}]}),
                "multiples",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":1}],"unit":" "}),
                "unit",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":1}],"fixed_point":{"min":0,"max":10,"fallback":1}}),
                "fixed_point",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"fixed","multiples":[{"field":"amount","multiplier":1}],"fixed_point":{"min":0,"max":10,"fallback":-1}}),
                "fixed_point",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"fixed","multiples":[{"field":"amount","multiplier":1}],"fixed_point":{"min":0,"max":2147484,"fallback":0}}),
                "fixed_point",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"missing"}),
                "post_multiplier",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"AMOUNT"}),
                "post_multiplier",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"flag"}),
                "post_multiplier",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"base","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"fixed"}),
                "value",
            ),
            (
                serde_json::json!({"kind":"base_value","value":"initial","multiples":[{"field":"amount","multiplier":1}],"post_multiplier":"base","fixed_point":{"min":0,"max":10,"fallback":1}}),
                "fixed_point",
            ),
            (
                serde_json::json!({"kind":"threshold","value":"missing","use_alternative":"flag","alternative":"limit","less_than":"less"}),
                "value",
            ),
            (
                serde_json::json!({"kind":"threshold","value":"amount","use_alternative":"flag","alternative":"limit","less_than":"FLAG"}),
                "less_than",
            ),
            (
                serde_json::json!({"kind":"threshold","value":"amount","use_alternative":"many","alternative":"limit","less_than":"less"}),
                "use_alternative",
            ),
            (
                serde_json::json!({"kind":"threshold","value":"amount","use_alternative":"mode","alternative":"limit","less_than":"less"}),
                "use_alternative",
            ),
            (
                serde_json::json!({"kind":"operand","name":"name","value":"amount","shorthand":2,"scopes":[]}),
                "shorthand",
            ),
            (
                serde_json::json!({"kind":"operand","name":"flag","value":"amount","shorthand":0,"scopes":[]}),
                "name",
            ),
            (
                serde_json::json!({"kind":"operand","name":"name","value":"amount","shorthand":0,"scopes":["HERE","here"]}),
                "scopes",
            ),
            (
                serde_json::json!({"kind":"operand","name":"name","value":"amount","shorthand":0,"scopes":[]}),
                "shorthand",
            ),
            (
                serde_json::json!({"kind":"sample","entry":"s","amount":"amount","mode":"mode","distinct":"once","repeating":"unknown","fallback":"one"}),
                "mode",
            ),
            (
                serde_json::json!({"kind":"export","target":1,"value":"stat","primary":"flag","secondary":"less","retained_prefix":"extra:","unary":["x"],"binary":["x"]}),
                "binary",
            ),
            (
                serde_json::json!({"kind":"export","target":1,"value":"stat","primary":"flag","secondary":"less","retained_prefix":"other:","unary":[],"binary":[]}),
                "retained_prefix",
            ),
            (
                serde_json::json!({"kind":"export","target":1,"value":"untyped","primary":"flag","secondary":"less","retained_prefix":"extra:","unary":[],"binary":[]}),
                "value",
            ),
        ] {
            let mut case = source.clone();
            case["schemas"]["s"]["reader"] = reader;
            let ds = run(&[("reader.json", &case.to_string())]);
            assert!(
                ds.iter().any(|d| d.severity == Severity::Error
                    && d.pointer == format!("/schemas/s/reader/{role}")),
                "{ds:?}"
            );
        }
    }

    #[test]
    fn auto_radix_requires_numbers_and_rejects_lossy_defaults() {
        let ds = run(&[(
            "radix.json",
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "schemas":{"s":{"fields":{
                "int_ok":{"value":"int","card":"1","auto_radix":true,"default":"007"},
                "float_ok":{"value":"float","card":"1","auto_radix":true,"default":"0.08"},
                "wrong_type":{"value":"bool","auto_radix":true},
                "octal":{"value":"int","card":"1","auto_radix":true,"default":"010"},
                "missing":{"value":"float","card":"1","auto_radix":true,"default":".5"}
            }}}
        }"#,
        )]);
        assert_eq!(errors(&ds).len(), 3, "{ds:?}");
        for pointer in ["wrong_type/auto_radix", "octal/default", "missing/default"] {
            assert!(ds.iter().any(|d| d.pointer.ends_with(pointer)), "{ds:?}");
        }
    }

    #[test]
    fn defaults_must_survive_decimal_conversion() {
        let ds = run(&[(
            "defaults.json",
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "schemas":{"s":{"fields":{
                "exact":{"value":"float","card":"1","decimal_places":0,"default":"30.0"},
                "loss":{"value":"float","card":"1","decimal_places":0,"default":"30.5"},
                "exp":{"value":"float","card":"1","decimal_places":3,"default":"1e2"}
            }}}
        }"#,
        )]);
        assert_eq!(errors(&ds).len(), 2, "{ds:?}");
        for name in ["loss", "exp"] {
            assert!(
                ds.iter()
                    .any(|d| d.pointer == format!("/schemas/s/fields/{name}/default")
                        && d.message.contains("exactly representable"))
            );
        }
    }

    #[test]
    fn defaults_check_closed_domains_and_point_at_the_declaration() {
        let diagnostics = run(&[
            (
                "defaults.json",
                r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "types":{"var":{}},
            "schemas":{"s":{"fields":{
                "flag":{"value":"bool","card":"1","default":"true"},
                "mode":{"value":"enum<mode>","card":"1","default":"a"},
                "low":{"value":"int[1..]","card":"1","default":"0"},
                "num":{"value":"float[..5]","card":"1","default":"5.1"},
                "dec":{"value":"decimal","card":"1","default":"1e3"},
                "name":{"value":"def<var>","card":"1","default":"a"},
                "ref":{"value":"ref<var>","card":"1","default":"x"},
                "hole":{"value":"bool","card":"1","default":"$ARG$"},
                "child":{"body":"s","card":"1","default":"0"},
                "mixed":[{"value":"bool","card":"1","default":"yes"},{"body":"s","card":"1"}],
                "literal":{"value":"'ok'","card":"0..1","default":"OK"},
                "bounded":{"value":"decimal[-1..1]","card":"1","default":"-1.0"},
                "integer":{"value":"int[0..5]","card":"1","default":"5"},
                "good":{"value":"enum<mode>","card":"1","default":"A"}
            },"patterns":[{"key":"scalar","value":"int","card":"0..*","default":"1"}]}}
        }"#,
            ),
            (
                "later.json",
                r#"{"enums":{"mode":{"case_sensitive":true,"members":["A","B"]}}}"#,
            ),
        ]);
        for name in [
            "flag", "mode", "low", "num", "dec", "name", "ref", "hole", "child", "mixed/0",
        ] {
            assert!(
                diagnostics.iter().any(|d| d.severity == Severity::Error
                    && d.pointer == format!("/schemas/s/fields/{name}/default")),
                "{diagnostics:#?}"
            );
        }
        assert!(
            diagnostics
                .iter()
                .any(|d| d.pointer == "/schemas/s/patterns/0/default")
        );
        assert_eq!(errors(&diagnostics).len(), 11, "{diagnostics:#?}");
    }

    #[test]
    fn repeat_rejects_ambiguous_targets_and_impossible_counts() {
        let diagnostics = run(&[(
            "repeat.json",
            r#"{
            "files":{"test":{"path":"test","root":"s"}},
            "types":{"var":{}},
            "schemas":{"s":{
                "fields":{
                    "node":{"body":"s","card":"0..1","repeat":"first"},
                    "mixed":[{"value":"bool","card":"0..1","repeat":"first"},{"body":"s","card":"0..1"}],
                    "which":{"value":"def<var>","card":"0..2","repeat":"last","repeat_as_reference":true},
                    "flag":{"value":"bool","card":"0..2","repeat":"last"}
                },
                "patterns":[{"key":"scalar","value":"int","card":"0..*","repeat":"last"}],
                "forms":[{"fields":{"flag":"3"},"values":{"flag":"yes"}}]
            }}
        }"#,
        )]);
        for path in [
            "fields/node/repeat",
            "fields/mixed/0/repeat",
            "fields/which/repeat",
            "patterns/0/repeat",
            "forms/0/values/flag",
        ] {
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.pointer == format!("/schemas/s/{path}")
                        && d.severity == Severity::Error),
                "{diagnostics:#?}"
            );
        }
    }

    #[test]
    fn form_values_reject_invalid_targets_literals_and_bounds() {
        let diagnostics = run(&[(
            "forms.json",
            r#"{
          "files":{"test":{"path":"test","root":"s"}},
          "enums":{"mode":{"case_sensitive":true,"members":["A","B"]}},
          "schemas":{"s":{
            "fields":{"flag":{"value":"bool","card":"0..1"},"mode":{"value":"enum<mode>","card":"1"},
              "many":{"value":"bool","card":"0..*"},"child":{"body":"s","card":"0..1"},
              "mixed":[{"value":"bool","card":"0..1"},{"body":"s","card":"0..1"}]},
            "forms":[{"values":{"missing":"yes"}},{"values":{"flag":"maybe"}},
              {"values":{"mode":"a"}},{"values":{"many":"no"}},{"values":{"child":"ok"}},
              {"values":{"mixed":"yes"}},{"values":{"FLAG":"no"},"fields":{"flag":"0"}},
              {"values":{"flag":"no","FLAG":"yes"}}]
          }}
        }"#,
        )]);
        for index in 0..8 {
            assert!(
                diagnostics.iter().any(|d| d.severity == Severity::Error
                    && d.pointer
                        .starts_with(&format!("/schemas/s/forms/{index}/values/"))),
                "{diagnostics:#?}"
            );
        }
    }

    #[test]
    fn block_forms_resolve_case_insensitive_included_fields() {
        let diagnostics = run(&[(
            "forms.json",
            r#"{
            "files": {"test": {"path":"test", "root":"s"}},
            "schemas": {"s": {"include":["shared"], "forms":[{"fields":{"X":"1"}}]}},
            "mixins": {"shared": {"fields":{"x":{"value":"int","card":"0..1"}}}}
        }"#,
        )]);
        assert!(errors(&diagnostics).is_empty(), "{diagnostics:#?}");
    }

    #[test]
    fn parse_errors_report_expression_columns() {
        let diagnostics = run(&[(
            "core.json",
            r#"{ "schemas": { "s": { "fields": { "a": { "value": "int[1.5..2]" } } } } }"#,
        )]);
        assert_eq!(errors(&diagnostics), vec![DiagnosticCode::Parse]);
        let parse = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == DiagnosticCode::Parse)
            .expect("parse diagnostic");
        assert_eq!(parse.column, Some(5), "{diagnostics:?}");
        assert_eq!(parse.pointer, "/schemas/s/fields/a/value");
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let diagnostics = run(&[
            (
                "one.json",
                r#"{ "schemas": { "s": { "fields": { "a": { "value": "bool" } } } } }"#,
            ),
            (
                "two.json",
                r#"{ "schemas": { "s": { "fields": { "b": { "value": "bool" } } } } }"#,
            ),
        ]);
        assert_eq!(errors(&diagnostics), vec![DiagnosticCode::DuplicateName]);
    }

    #[test]
    fn aliases_participate_in_unreachable_overload_checks() {
        let diagnostics = run(&[
            (
                "aliases.json",
                r#"{"aliases": {"base": "int | 'a'", "choice": "alias<BASE> | 'b'"}}"#,
            ),
            (
                "rules.json",
                r#"{
                "schemas": {"test": {"fields": {"a": [
                    {"value": "alias<choice>", "card": "0..1"},
                    {"value": "int | 'a' | 'b'", "card": "0..1"}
                ]}}}
            }"#,
            ),
        ]);
        assert_eq!(
            errors(&diagnostics),
            vec![DiagnosticCode::UnreachableOverload]
        );
    }

    #[test]
    fn invalid_aliases_report_declarations_and_uses() {
        let diagnostics = run(&[
            (
                "aliases.json",
                r#"{"aliases": {"a": "alias<b>", "b": "'prefix:{alias<a>}'", "c": "alias<missing>"}}"#,
            ),
            (
                "rules.json",
                r#"{
                "aliases": {"A": "int"},
                "schemas": {"test": {"list": "alias<unknown>"}}
            }"#,
            ),
        ]);
        let diagnostics: Vec<_> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .map(|diagnostic| {
                (
                    diagnostic.file.as_str(),
                    diagnostic.pointer.as_str(),
                    diagnostic.code,
                )
            })
            .collect();
        assert_eq!(
            diagnostics,
            [
                ("aliases.json", "/aliases/b", DiagnosticCode::Parse),
                (
                    "aliases.json",
                    "/aliases/c",
                    DiagnosticCode::UndefinedReference
                ),
                ("rules.json", "/aliases/A", DiagnosticCode::DuplicateName),
                (
                    "rules.json",
                    "/schemas/test/list",
                    DiagnosticCode::UndefinedReference
                ),
            ]
        );
    }

    #[test]
    fn undefined_references_are_errors() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "events_file" } },
              "schemas": {
                "events_file": { "include": ["missing_mixin"], "fields": {
                  "a": { "value": "ref<missing_type> | enum<missing_enum>" },
                  "b": { "body": "missing_schema" },
                  "c": { "def": { "type": "known.missing_subtype" }, "value": "scalar" }
                }},
                "known": { "fields": { "z": { "value": "bool" } } }
              },
              "types": { "known": {"impl":{"MissingTrait":{}}} }
            }"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![
                DiagnosticCode::UndefinedReference,
                DiagnosticCode::UndefinedReference,
                DiagnosticCode::UndefinedReference,
                DiagnosticCode::UndefinedReference,
                DiagnosticCode::UndefinedReference,
                DiagnosticCode::UndefinedReference,
            ],
            "{diagnostics:?}"
        );
    }

    #[test]
    fn unused_definitions_warn() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "root_schema" } },
              "schemas": {
                "root_schema": { "fields": { "a": { "value": "bool" } } },
                "orphan": { "fields": { "b": { "value": "bool" } } }
              },
              "mixins": { "unused_mixin": { "fields": { "c": { "value": "bool" } } } },
              "types": { "unused_type": {} },
              "enums": { "unused_enum": ["x"] },
              "traits": { "UnusedTrait": {} }
            }"#,
        )]);
        let warnings = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Warning)
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            warnings,
            vec![
                "enum `unused_enum` is never referenced",
                "mixin `unused_mixin` is never included",
                "schema `orphan` is never referenced",
                "trait `UnusedTrait` is never implemented",
                "type `unused_type` is never referenced",
            ],
            "{diagnostics:?}"
        );
        assert_eq!(errors(&diagnostics), Vec::new());
    }

    #[test]
    fn include_conflicts_require_explicit_override() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "mixins": {
                "one":   { "fields": { "shared": { "value": "bool" } } },
                "two":   { "fields": { "shared": { "value": "bool" } } },
                "other": { "fields": { "taken": { "value": "bool" } } }
              },
              "schemas": {
                "bad":  { "include": ["one", "two", "other"],
                          "fields": { "taken": { "value": "bool" } } },
                "good": { "include": ["other"], "fields": {
                  "taken": { "value": "bool", "override": true }
                }}
              }
            }"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![
                DiagnosticCode::IncludeConflict,
                DiagnosticCode::IncludeConflict,
            ],
            "{diagnostics:?}"
        );
    }

    #[test]
    fn unreachable_overloads_and_covered_patterns_are_errors() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "schemas": {
                "s": {
                  "fields": {
                    "a": [ { "value": "loc" }, { "value": "loc" }, { "value": "bool" } ]
                  },
                  "patterns": [
                    { "key": "'x'", "value": "loc" },
                    { "key": "'x'", "value": "loc" },
                    { "key": "'y'", "value": "loc" }
                  ]
                }
              }
            }"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![
                DiagnosticCode::UnreachableOverload,
                DiagnosticCode::UnreachableOverload,
            ],
            "{diagnostics:?}"
        );
    }

    #[test]
    fn parameter_positions_and_names_are_checked() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "schemas": {
                "free": {
                  "fields": {
                    "a": { "value": "$key" },
                    "b": { "value": "scalar", "scope": { "push": "$S" } }
                  }
                },
                "box<S>": {
                  "fields": { "c": { "value": "ref<$Other>" } }
                }
              }
            }"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![
                DiagnosticCode::ParameterError,
                DiagnosticCode::ParameterError,
                DiagnosticCode::ParameterError,
            ],
            "{diagnostics:?}"
        );
    }

    #[test]
    fn instantiation_cap_is_enforced() {
        let fields = (0..65)
            .map(|index| format!("\"f{index}\": {{\"body\": \"boxed<m{index}>\"}}"))
            .collect::<Vec<_>>()
            .join(",");
        let source = format!(
            r#"{{"files":{{"big":{{"path":"x","ext":"txt","root":"big_file"}}}},"schemas":{{"big_file":{{"fields":{{{fields}}}}},"boxed<S>":{{"fields":{{"x":{{"value":"scalar"}}}}}}}}}}"#
        );
        let diagnostics = run(&[("core.json", &source)]);
        assert_eq!(
            errors(&diagnostics),
            vec![DiagnosticCode::ParameterError],
            "{diagnostics:?}"
        );
        assert!(
            diagnostics[0].message.contains("64"),
            "{:?}",
            diagnostics[0]
        );
    }

    #[test]
    fn repeated_concrete_calls_share_one_instance_for_the_cap() {
        let fields = (0..100)
            .map(|index| format!("\"f{index}\": {{\"body\": \"boxed<scalar>\"}}"))
            .collect::<Vec<_>>()
            .join(",");
        let source = format!(
            r#"{{"files":{{"test":{{"path":"x","ext":"txt","root":"root"}}}},"schemas":{{"root":{{"fields":{{{fields}}}}},"boxed<S>":{{"fields":{{"value":{{"value":"$S"}}}}}}}}}}"#
        );
        let diagnostics = run(&[("core.json", &source)]);
        assert!(errors(&diagnostics).is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn conditional_scope_requires_a_boolean_sibling_and_a_distinct_valid_register() {
        let messages = run(&[(
            "core.json",
            r#"{
          "scopes":{"types":["a"],"registers":{"origin":{"role":"root"}}},
          "schemas":{"s":{"fields":{
            "mode":{"value":"int","card":"0..1"},
            "weights":{"body":"self","card":"0..1","scope":{
              "set":{"origin":"a"},
              "set_by_bool":{"field":"mode","register":"origin","yes":"a","no":"b"}
            }}
          }}}
        }"#,
        )]);
        for suffix in ["field", "register", "no"] {
            assert!(
                messages
                    .iter()
                    .any(|d| d.code == DiagnosticCode::ScopeReferenceError
                        && d.pointer.ends_with(&format!("set_by_bool/{suffix}"))),
                "{messages:?}"
            );
        }
    }

    #[test]
    fn scope_names_and_link_from_lists_are_checked() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
  "schemas": {
    "s": {
      "fields": {
        "a": {
          "value": "bool",
          "scope": {
            "in": [
              "nowhere"
            ],
            "push": "any",
            "set": {
              "ghost": "country",
              "root": "nowhere"
            }
          }
        }
      }
    }
  },
  "scopes": {
    "types": [
      "country",
      "any",
      "country"
    ],
    "registers": {
      "root": {
        "role": "root"
      }
    },
    "links": {
      "empty": {
        "from": [],
        "to": "country"
      },
      "stray": {
        "from": [
          "nowhere"
        ],
        "to": "country"
      }
    },
    "compat": [
      {
        "actual": "nowhere",
        "expected": "country"
      }
    ]
  }
}"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::ScopeReferenceError,
                DiagnosticCode::DuplicateName,
            ],
            "{diagnostics:?}"
        );
    }

    #[test]
    fn diagnostics_are_sorted_deterministically() {
        let first = run(&[("core.json", CLEAN)]);
        let second = run(&[("core.json", CLEAN)]);
        assert_eq!(first, second);
    }

    /// D14: a `script` file entry without `root` validates nothing, so it is
    /// rejected instead of silently accepted.
    #[test]
    fn script_files_must_declare_a_root() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "files": {
                "rooted":   { "path": "a", "ext": "txt", "root": "s" },
                "rootless": { "path": "b", "ext": "txt" },
                "localisation": { "path": "localisation", "ext": "yml", "parser": "localisation" }
              },
              "schemas": { "s": { "fields": { "k": { "value": "bool" } } } }
            }"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![DiagnosticCode::Parse],
            "{diagnostics:?}"
        );
        assert!(
            diagnostics[0].pointer.ends_with("rootless"),
            "{diagnostics:?}"
        );
    }

    /// A field payload and a trait binding each select one shape.
    #[test]
    fn fields_and_bindings_reject_conflicting_shapes() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "s" } },
              "schemas": { "s": { "fields": {
                "both":  { "value":"bool", "body":"s" },
                "conflict": { "value":"bool", "list":"bool" }
              }}},
              "traits": {"T": {}},
              "types": {"test": {"impl": {"T": {
                "both": {"loc": "$", "sprite": "$"},
                "neither": {}
              }}}}
            }"#,
        )]);
        assert_eq!(
            errors(&diagnostics),
            vec![
                DiagnosticCode::Parse,
                DiagnosticCode::Parse,
                DiagnosticCode::Parse,
                DiagnosticCode::Parse
            ],
            "{diagnostics:?}"
        );
    }

    /// D14 card lint: `0..0` disables a field, `N..N` is a tuple, and
    /// overloads of one key must agree on the cardinality.
    #[test]
    fn card_lints_flag_disabling_tuples_and_disagreement() {
        let diagnostics = run(&[(
            "core.json",
            r#"{
              "files": { "e": { "path": "e", "ext": "txt", "root": "s" } },
              "schemas": { "s": { "fields": {
                "disabled": { "value": "bool", "card": "0..0" },
                "tuple":    { "value": "scalar", "card": "3..3" },
                "mixed": [
                  { "value": "scalar", "card": "1" },
                  { "body": "s", "card": "0..*" }
                ]
              }}}
            }"#,
        )]);
        let card_lints: Vec<&Diagnostic> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::CardLint)
            .collect();
        assert_eq!(card_lints.len(), 3, "{diagnostics:?}");
        assert_eq!(
            card_lints
                .iter()
                .filter(|diagnostic| diagnostic.severity == Severity::Warning)
                .count(),
            1,
            "{diagnostics:?}"
        );
    }
    #[test]
    fn queries_resolve_schema_scope_and_reachability() {
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "scopes": { "types": ["country"] },
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": {
                "root": { "fields": { "selected": { "value": "keysof<source,scope_accepts=country,shape=scalar,value_kind_any=(int|float|bool),capability=exportable>" } } },
                "source": { "fields": { "value": { "value": "int" } } }
            }
        }"#,
        )]);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");

        let diagnostics = run(&[(
            "query.json",
            r#"{
            "schemas": { "root": { "items": "keysof<missing,scope_accepts=unknown>" } }
        }"#,
        )]);
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.code
            == DiagnosticCode::UndefinedReference
            && diagnostic.message.contains("missing")));
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.code
            == DiagnosticCode::ScopeReferenceError
            && diagnostic.message.contains("unknown")));
    }

    #[test]
    fn queries_validate_dependent_siblings_in_fields_patterns_and_items() {
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": {
                "root": {
                    "include": ["selector"],
                    "fields": { "value": { "value": "valuesof<source,key=sibling<on_trigger>>" } },
                    "patterns": [{ "key": "valuesof<source,key=sibling<on_trigger>>", "value": "scalar" }],
                    "items": "valuesof<source,key=sibling<ON_TRIGGER>>"
                },
                "source": { "fields": { "value": { "value": "int" } } }
            },
            "mixins": { "selector": { "fields": { "on_trigger": { "value": "keysof<source>" } } } }
        }"#,
        )]);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn queries_reject_undeclared_or_out_of_context_siblings() {
        for schema in [
            r#"{ "fields": { "value": { "value": "valuesof<source,key=sibling<missing>>" } } }"#,
            r#"{ "items": "valuesof<source,key=sibling<missing>>" }"#,
            r#"{ "list": "valuesof<source,key=sibling<missing>>" }"#,
            r#"{ "patterns": [{"key": "valuesof<source,key=sibling<missing>>", "value": "scalar"}] }"#,
            r#"{ "fields": { "on_trigger": { "value": "scalar" }, "value": { "list": "valuesof<source,key=sibling<on_trigger>>" } } }"#,
        ] {
            let json = format!(
                r#"{{ "schemas": {{ "root": {schema}, "source": {{ "fields": {{ "value": {{ "value": "int" }} }} }} }} }}"#
            );
            let diagnostics = run(&[("query.json", &json)]);
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.severity == Severity::Error
                        && diagnostic.message.contains("sibling")),
                "{schema}: {diagnostics:?}"
            );
        }
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": { "value": "valuesof<source,key=sibling<missing>>" } } },
            "schemas": { "source": { "fields": { "value": { "value": "int" } } } }
        }"#,
        )]);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error
                    && diagnostic.message.contains("sibling")),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn queries_validate_mixin_siblings_in_each_including_schema() {
        let json = r#"{
            "schemas": {
                "good": { "include": ["dependent"], "fields": { "selector": { "value": "scalar" } } },
                "bad": { "include": ["dependent"] },
                "source": { "fields": { "value": { "value": "int" } } }
            },
            "mixins": { "dependent": { "fields": { "value": { "value": "valuesof<source,key=sibling<selector>>" } } } }
        }"#;
        let diagnostics = run(&[("query.json", json)]);
        assert!(
            diagnostics.iter().any(|diagnostic| diagnostic.code
                == DiagnosticCode::UndefinedReference
                && diagnostic.message.contains("selector")),
            "{diagnostics:?}"
        );
        let valid = json.replace("\"bad\": { \"include\": [\"dependent\"] },", "");
        let diagnostics = run(&[("query.json", &valid)]);
        assert!(
            !diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn queries_in_template_holes_are_validated() {
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "schemas": { "root": { "fields": { "value": { "value": "'prefix_{keysof<missing>}'" } } } }
        }"#,
        )]);
        assert!(
            diagnostics.iter().any(|diagnostic| diagnostic.code
                == DiagnosticCode::UndefinedReference
                && diagnostic.message.contains("missing")),
            "{diagnostics:?}"
        );
    }

    #[test]
    fn queries_allow_non_dependent_self_schema_projection() {
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": { "root": { "fields": { "value": { "value": "keysof<root>" }, "nested": { "body": "self" } } } }
        }"#,
        )]);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    #[test]
    fn queries_reject_value_projection_dependency_cycles() {
        for schemas in [
            r#"{ "root": { "fields": { "value": { "value": "valuesof<root,key=value>" } } } }"#,
            r#"{
                "root": { "fields": { "value": { "value": "valuesof<other,key=value>" } } },
                "other": { "fields": { "value": { "value": "valuesof<root,key=value>" } } }
            }"#,
            r#"{ "root": { "patterns": [{ "key": "keysof<root>", "value": "scalar" }] } }"#,
        ] {
            let json = format!(r#"{{ "schemas": {schemas} }}"#);
            let diagnostics = run(&[("query.json", &json)]);
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.severity == Severity::Error
                        && diagnostic.message.contains("cycl")),
                "{schemas}: {diagnostics:?}"
            );
        }
    }

    #[test]
    fn queries_do_not_treat_unselected_values_as_dependencies() {
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": { "root": { "fields": {
                "selected": { "value": "int" },
                "value": { "value": "valuesof<root,key=selected>" },
                "nested": { "body": "self" }
            } } }
        }"#,
        )]);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    #[test]
    fn queries_do_not_depend_on_filtered_out_key_matchers() {
        let diagnostics = run(&[(
            "query.json",
            r#"{
            "files": { "test": { "path": "test", "ext": "txt", "root": "root" } },
            "schemas": { "root": {
                "fields": { "value": { "value": "int" } },
                "patterns": [{ "key": "keysof<root,shape=scalar>", "body": "self" }]
            } }
        }"#,
        )]);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
}
