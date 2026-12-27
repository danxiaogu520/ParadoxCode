//! Shared rule interpretation for ordinary script and Template constraints.
//! Workspace capabilities are supplied through a read-only facts adapter.
use crate::{ScopeState, ScopeValue};
use rules::ir::{
    FieldValue, Matcher, MatcherId, PatternPart, RefTarget, RulesIr, Shape, SymbolFacts,
};
use rules::query::{QueryContext, QueryState};
use rules::source::ControlKind;
mod conditional_scope;

/// Inspect physical tokens, including keys, before schema dispatch. A long
/// identifier can otherwise resolve against its equally long declaration.
pub fn script_token_issues<E>(
    ir: &RulesIr,
    syntax: &parser::ParsedFile,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<ConstraintEvidence>, E> {
    use parser::TokenKind;
    use rules::source::Severity;
    let mut issues = Vec::new();
    let Some(limits) = ir.game.profile.script_token_limits else {
        return Ok(issues);
    };
    let utf8 = ir.game.profile.source_encoding == rules::SourceEncoding::Utf8
        || syntax.source().starts_with('\u{feff}');
    let min = limits.bare.min(limits.quoted.saturating_add(2));
    for chunk in syntax.tokens().chunks(1024) {
        checkpoint()?;
        for token in chunk {
            let range = token.range();
            if range.len() <= min {
                continue;
            }
            let Some(raw) = syntax.text(range) else {
                continue;
            };
            let (payload, limit, quoted) = match token.kind() {
                TokenKind::Bare => (raw, limits.bare, false),
                TokenKind::Quoted => {
                    let Some(s) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
                        continue;
                    };
                    (s, limits.quoted, true)
                }
                _ => continue,
            };
            // Editor buffers may have come from a single-byte file. Without
            // a BOM, only report excess bytes we can prove after decoding.
            let mut chars = payload.chars().peekable();
            let mut size = 0;
            while let Some(c) = chars.next() {
                if quoted && c == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
                    chars.next();
                }
                size += if utf8 { c.len_utf8() } else { 1 };
                if size > limit as usize {
                    let (severity, message) = if quoted {
                        (
                            Severity::Error,
                            format!(
                                "the script reader discards quoted strings longer than {limit} bytes after decoding escapes"
                            ),
                        )
                    } else {
                        (
                            Severity::Warning,
                            format!(
                                "the script reader keeps only the first {limit} bytes of this unquoted token"
                            ),
                        )
                    };
                    issues.push(ConstraintEvidence::new(
                        IssueKind::Value,
                        severity,
                        range,
                        message,
                    ));
                    break;
                }
            }
        }
    }
    Ok(issues)
}

/// Check the operator the script reader will consume. The shared CST also
/// represents operators from other games and recovers missing assignments.
pub fn operator_issue(
    ir: &RulesIr,
    hir: &crate::HirFile,
    property: &crate::HirProperty,
) -> Option<ConstraintEvidence> {
    let allowed = &ir.game.profile.script_operators;
    if ir
        .game
        .profile
        .accepts_script_operator(property.operator.as_deref())
    {
        return None;
    }
    let gap = text::TextRange::new(property.key_range.end(), property.value_range?.start())?;
    let raw = hir.syntax().text(gap)?;
    let Some(op) = property.operator.as_deref() else {
        // Some readers enter the next block without looking at the RHS.
        // Preserve headers in open containers and lists (e.g. GUI widgets).
        let parent = hir.schema_at(property.key_range.start())?;
        if !ir.schema(parent.schema).assignments_only() {
            return None;
        }
        // Invalid punctuation already has a parser diagnostic.
        return (raw.trim().is_empty() && allowed.iter().any(|s| s == "=")).then(|| {
            ConstraintEvidence::new(
                IssueKind::Assignment,
                rules::source::Severity::Warning,
                property.key_range,
                format!("missing `=` after `{}`", property.key),
            )
        });
    };
    let offset = raw.find(op)?;
    let start = gap.start() + offset as u32;
    Some(ConstraintEvidence::new(
        IssueKind::Assignment,
        rules::source::Severity::Error,
        text::TextRange::new(start, start + op.len() as u32)?,
        format!(
            "unsupported script operator `{op}`, expected one of `{}`",
            allowed.join("`, `")
        ),
    ))
}

struct Facts<'a>(&'a dyn SymbolFacts);
impl SymbolFacts for Facts<'_> {
    fn template_accepts_no_arguments(
        &self,
        ty: rules::ir::TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        self.0.template_accepts_no_arguments(ty, name, checkpoint)
    }
    fn asset_member(&self, category: &str, name: &str) -> Option<bool> {
        self.0.asset_member(category, name)
    }

    fn facts_complete(&self) -> bool {
        self.0.facts_complete()
    }
    fn type_member(&self, id: rules::ir::TypeId, name: &str) -> bool {
        self.0.type_member(id, name)
    }
    fn type_subtype_member(
        &self,
        id: rules::ir::TypeId,
        subtype: rules::ir::Symbol,
        name: &str,
    ) -> bool {
        self.0.type_subtype_member(id, subtype, name)
    }
}

/// Shape/key dispatch shared by Template goals and ordinary lowering.
pub fn field_candidates(
    ir: &RulesIr,
    schema: rules::ir::SchemaId,
    key: &str,
    shape: Shape,
    facts: &dyn SymbolFacts,
) -> Vec<rules::ir::FieldId> {
    field_candidates_with_context(ir, schema, key, shape, facts, &rules::query::NoQueryContext)
}

/// Shape/key dispatch with the actual source container for sibling selectors.
pub fn field_candidates_with_context(
    ir: &RulesIr,
    schema: rules::ir::SchemaId,
    key: &str,
    shape: Shape,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Vec<rules::ir::FieldId> {
    let exact = ir.lookup_exact(schema, key, shape).filter(|id| matches!(ir.matcher(ir.field(*id).key), Matcher::Literal(name) if ir.strings().resolve(*name).eq_ignore_ascii_case(key))).collect::<Vec<_>>();
    let mut candidates = if exact.is_empty() {
        ir.lookup(schema, key, shape).collect::<Vec<_>>()
    } else {
        exact
    };
    candidates.retain(|id| {
        scalar_outcome_with_context(ir, ir.field(*id).key, key, facts, context).0 != Some(false)
    });
    candidates
}

/// Concrete selector failures within a rejected matcher. Deferred bindings are
/// omitted so definition-side templates remain incomplete until instantiation.
pub fn query_selector_failures(
    ir: &RulesIr,
    matcher: MatcherId,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Vec<(rules::ir::Symbol, QueryState)> {
    let mut pending = vec![matcher];
    let mut result = Vec::new();
    let mut visited = std::collections::BTreeSet::new();
    while let Some(matcher) = pending.pop() {
        if !visited.insert(matcher) {
            continue;
        }
        match ir.matcher(matcher) {
            Matcher::Query(query) => {
                let resolution = ir.query_fields(query, &Facts(facts), context);
                if let Some(rules::ir::QuerySelector::Sibling(selector)) = query.selector
                    && matches!(
                        resolution.state,
                        QueryState::Missing | QueryState::Duplicate | QueryState::Invalid
                    )
                    && !result.iter().any(|(name, _)| *name == selector)
                {
                    result.push((selector, resolution.state));
                }
                for field in resolution.fields {
                    pending.extend(ir.query_projected_matcher(query, field));
                }
            }
            Matcher::Union(items) => pending.extend(items.iter().copied()),
            Matcher::Pattern(parts) => pending.extend(parts.iter().filter_map(|part| match part {
                PatternPart::Hole(matcher) => Some(*matcher),
                _ => None,
            })),
            _ => {}
        }
    }
    result
}

/// User-facing explanation shared by ordinary and instantiated query checking.
pub fn query_selector_explanation(
    ir: &RulesIr,
    selector: rules::ir::Symbol,
    state: QueryState,
) -> String {
    let name = ir.strings().resolve(selector);
    match state {
        QueryState::Missing => {
            format!("missing sibling selector `{name}` for dependent field query")
        }
        QueryState::Duplicate => {
            format!("duplicate sibling selector `{name}` for dependent field query")
        }
        QueryState::Invalid => {
            format!("sibling selector `{name}` must be a scalar naming a compatible field")
        }
        QueryState::Deferred => format!("sibling selector `{name}` is not bound yet"),
        QueryState::Resolved => format!("sibling selector `{name}` is resolved"),
    }
}

/// Whether every block branch is already constrained by the same authored
/// dependent value query. A broader fallback or unrelated query cannot disable
/// the legacy control check.
pub fn schema_has_sibling_query(
    ir: &RulesIr,
    schema: rules::ir::SchemaId,
    selector_schema: rules::ir::SchemaId,
    selector: rules::ir::Symbol,
) -> bool {
    let branches = ir
        .fields(schema)
        .into_iter()
        .filter(|field| ir.shape(*field) == Some(Shape::Block))
        .collect::<Vec<_>>();
    !branches.is_empty()
        && branches.iter().all(|field| {
            matches!(ir.matcher(ir.field(*field).key), Matcher::Query(query)
        if query.projection == rules::ir::QueryProjection::Values
            && query.schema == selector_schema
            && query.selector == Some(rules::ir::QuerySelector::Sibling(selector)))
        })
}

/// A key may be a value-domain projection, including a query inside a Pattern hole.
pub fn matcher_has_value_query(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Query(query) => query.projection == rules::ir::QueryProjection::Values,
        Matcher::Union(items) => items.iter().any(|matcher| matcher_has_value_query(ir, *matcher)),
        Matcher::Pattern(parts) => parts.iter().any(|part| matches!(part, PatternPart::Hole(matcher) if matcher_has_value_query(ir, *matcher))),
        _ => false,
    }
}

/// Input-scope validation preserves unresolved ambient registers as Unknown.
pub fn field_scope_validation(
    ir: &RulesIr,
    id: rules::ir::FieldId,
    state: &ScopeState,
) -> crate::analysis::Validation {
    use crate::analysis::Validation;
    let Some(scope) = ir
        .field(id)
        .scope
        .as_ref()
        .filter(|scope| !scope.scopes_in.is_empty())
    else {
        return Validation::Valid;
    };
    match state.current.first() {
        Some(ScopeValue::Invalid) => Validation::Invalid,
        Some(ScopeValue::Known(names))
            if names.len() == 1 && !names[0].eq_ignore_ascii_case("any") =>
        {
            if crate::ir_lowering::scope_value_allows(
                ir,
                state.current.first().expect("scope"),
                &scope.scopes_in,
            ) {
                Validation::Valid
            } else {
                Validation::Invalid
            }
        }
        _ => Validation::Unknown,
    }
}

/// Interprets a scalar matcher using the same reference-prefix and pattern policy everywhere.
pub fn scalar_matches(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
) -> bool {
    scalar_outcome(ir, matcher, value, facts).0 == Some(true)
}

fn scalar_primitive(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
) -> Option<bool> {
    let result = match ir.matcher(matcher) {
        Matcher::Link => crate::is_ir_scope_key(ir, value),
        Matcher::Def { .. } => !value.is_empty(),
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype,
            strip_prefix,
        }) => {
            if strip_prefix.is_some_and(|prefix| {
                value
                    .get(..ir.strings().resolve(prefix).len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(ir.strings().resolve(prefix)))
            }) {
                return Some(false);
            }
            let member = |candidate: &str| {
                let candidate = ir.type_info(*type_id).identifier(candidate);
                subtype.map_or_else(
                    || facts.type_member(*type_id, &candidate),
                    |subtype| facts.type_subtype_member(*type_id, subtype, &candidate),
                )
            };
            member(value)
                || strip_prefix.is_some_and(|prefix| {
                    member(&format!("{}{value}", ir.strings().resolve(prefix)))
                })
        }
        Matcher::Query(_) | Matcher::Union(_) | Matcher::Pattern(_) => {
            unreachable!("bounded container search")
        }
        _ => ir.scalar_matches(matcher, value, &Facts(facts)),
    };
    if !result && !facts.facts_complete() && matches!(ir.matcher(matcher), Matcher::Ref(_)) {
        None
    } else {
        Some(result)
    }
}

/// Shared work and state limits distinguish exhausted search from a rejection.
pub fn scalar_outcome(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
) -> (Option<bool>, Option<rules::pattern::SearchLimit>) {
    scalar_outcome_with_context(ir, matcher, value, facts, &rules::query::NoQueryContext)
}

/// Scalar proof retaining same-container sibling selection.
pub fn scalar_outcome_with_context(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> (Option<bool>, Option<rules::pattern::SearchLimit>) {
    let mut no_cancel = || false;
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
    let matched = rules::pattern::evaluate_with_context(
        ir,
        matcher,
        value,
        &mut budget,
        &rules::query::QueryContextWithFacts::new(ir, facts, context),
        &mut |id, text| scalar_primitive(ir, id, text, facts),
    );
    (matched, budget.limit)
}

/// Scope-link Patterns use exactly the same bounded text search.
pub fn pattern_matches(
    ir: &RulesIr,
    parts: &[PatternPart],
    value: &str,
    facts: &dyn SymbolFacts,
) -> bool {
    let mut no_cancel = || false;
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut no_cancel);
    rules::pattern::search_with_context(
        ir,
        parts,
        value,
        &mut budget,
        &rules::query::QueryContextWithFacts::new(ir, facts, &rules::query::NoQueryContext),
        &mut |id, text| scalar_primitive(ir, id, text, facts),
    )
    .matched
        == Some(true)
}

/// Whether a scalar can consume a scope expression. A union may also accept
/// the spelling through a non-scope arm, so validate the whole matcher.
pub fn matcher_has_scope(ir: &RulesIr, matcher: MatcherId) -> bool {
    match ir.matcher(matcher) {
        Matcher::Scope(_) | Matcher::ScopedEnum { .. } | Matcher::Link => true,
        Matcher::Union(items) => items.iter().any(|id| matcher_has_scope(ir, *id)),
        _ => false,
    }
}

/// Checks scope links and registers against actual input/output scope context.
pub fn scope_expression_allowed(
    ir: &RulesIr,
    name: &str,
    expected: Option<rules::ir::Symbol>,
    state: Option<&ScopeState>,
    facts: &dyn SymbolFacts,
) -> bool {
    if name.contains('.') {
        let Some(mut current) = state.cloned() else {
            return crate::is_ir_scope_link(ir, name);
        };
        let parts = name.split('.').collect::<Vec<_>>();
        for (index, part) in parts.iter().enumerate() {
            if !scope_expression_allowed(
                ir,
                part,
                if index + 1 == parts.len() {
                    expected
                } else {
                    None
                },
                Some(&current),
                facts,
            ) {
                return false;
            }
            current = crate::transition_ir_scope(ir, current, None, part);
        }
        return true;
    }
    let current = state.and_then(|state| state.current.first());
    if let Some(link) = ir
        .scopes
        .links
        .iter()
        .find(|link| pattern_matches(ir, &link.pattern, name, facts))
    {
        let target = expected.is_none_or(|expected| match link.to {
            rules::ir::ScopeRef::Any => state
                .and_then(|s| s.guarded_links.as_ref()?.get(name))
                .is_none_or(|actual| {
                    crate::ir_lowering::scope_value_allows(ir, actual, &[expected])
                }),
            rules::ir::ScopeRef::Type(actual) => ir.scopes_compatible(actual, expected),
        });
        return target
            && current.is_none_or(|current| {
                matches!(current, ScopeValue::Unknown)
                    || link.from.iter().any(|from| match (from, current) {
                        (rules::ir::ScopeRef::Any, _) => true,
                        (rules::ir::ScopeRef::Type(expected), ScopeValue::Known(names)) => {
                            names.iter().any(|name| {
                                ir.strings()
                                    .lookup_folded(name)
                                    .is_some_and(|actual| ir.scopes_compatible(actual, *expected))
                            })
                        }
                        _ => false,
                    })
            });
    }
    if let Some(expected) = expected {
        if ir
            .strings()
            .lookup_folded(name)
            .is_some_and(|actual| ir.scopes_compatible(actual, expected))
        {
            return true;
        }
        return ir.scopes.register(ir.strings(), name).is_some()
            && state.is_none_or(
                |state| match crate::ir_scope_register_value(ir, state, name) {
                    Some(ScopeValue::Known(names)) => names.iter().any(|name| {
                        ir.strings()
                            .lookup_folded(name)
                            .is_some_and(|actual| ir.scopes_compatible(actual, expected))
                    }),
                    Some(ScopeValue::Invalid) => false,
                    _ => true,
                },
            );
    }
    ir.scope_matches(None, name) || ir.scopes.register(ir.strings(), name).is_some()
}

/// Three-valued scope expression checking, including actual register and link inputs.
pub fn scope_validation(
    ir: &RulesIr,
    name: &str,
    expected: Option<rules::ir::Symbol>,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
) -> crate::analysis::Validation {
    use crate::analysis::Validation;
    let parts = name.split('.').collect::<Vec<_>>();
    let mut current = state.clone();
    let mut unknown = false;
    for (index, part) in parts.iter().enumerate() {
        let expected = if index + 1 == parts.len() {
            expected
        } else {
            None
        };
        if !scope_expression_allowed(ir, part, expected, Some(&current), facts) {
            return Validation::Invalid;
        }
        if ir.scopes.register(ir.strings(),part).is_some() {
            match crate::ir_scope_register_value(ir,&current,part) {
                Some(ScopeValue::Invalid)=>return Validation::Invalid,
                Some(ScopeValue::Known(names)) if names.len()==1 && !names[0].eq_ignore_ascii_case("any")=>{},
                _=>unknown=true,
            }
        } else if let Some(link)=ir.scopes.links.iter().find(|link|pattern_matches(ir,&link.pattern,part,facts))
            && !link.from.iter().any(|scope|matches!(scope,rules::ir::ScopeRef::Any))
            && current.current.first().is_none_or(|scope|matches!(scope,ScopeValue::Unknown)|matches!(scope,ScopeValue::Known(names) if names.len()!=1 || names[0].eq_ignore_ascii_case("any"))) {
            unknown=true;
        }
        current = crate::transition_ir_scope(ir, current, None, part);
    }
    if unknown {
        Validation::Unknown
    } else {
        Validation::Valid
    }
}

/// Checks the workspace-dependent form without granting missing environment capabilities a pass.
pub fn scalar_validation(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
) -> crate::analysis::Validation {
    scalar_validation_cancellable::<std::convert::Infallible>(
        ir,
        matcher,
        value,
        state,
        facts,
        &mut || Ok(()),
    )
    .unwrap()
    .value
}

/// Validates a value using its physical sibling properties.
pub fn scalar_validation_with_context(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> crate::analysis::Validation {
    scalar_validation_cancellable_with_context::<std::convert::Infallible>(
        ir,
        matcher,
        value,
        state,
        facts,
        context,
        &mut || Ok(()),
    )
    .expect("infallible checkpoint")
    .value
}

/// Cancellation and resource coverage belong to the same scalar goal as its proof.
pub fn scalar_validation_cancellable<E>(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<crate::analysis::Validation>, E> {
    scalar_validation_cancellable_with_context(
        ir,
        matcher,
        value,
        state,
        facts,
        &rules::query::NoQueryContext,
        checkpoint,
    )
}

/// Cancellation-aware proof with physical sibling selector context.
#[allow(clippy::too_many_arguments)]
pub fn scalar_validation_cancellable_with_context<E>(
    ir: &RulesIr,
    matcher: MatcherId,
    value: &str,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<crate::analysis::Validation>, E> {
    use crate::analysis::Validation;
    let mut error = None;
    let mut cancelled = || match checkpoint() {
        Ok(()) => false,
        Err(value) => {
            error = Some(value);
            true
        }
    };
    let mut budget = rules::pattern::SearchBudget::new(Default::default(), &mut cancelled);
    let mut unresolved_scope = false;
    let mut check_scope = |text: &str, expected| {
        let answer = scope_validation(ir, text, expected, state, facts);
        unresolved_scope |= answer == Validation::Unknown;
        validation_bool(answer)
    };
    let known = rules::pattern::evaluate_with_context(
        ir,
        matcher,
        value,
        &mut budget,
        &rules::query::QueryContextWithFacts::new(ir, facts, context),
        &mut |id, text| match ir.matcher(id) {
            Matcher::Path(Some(category))
                if ir
                    .game
                    .profile
                    .is_asset_category(ir.strings().resolve(*category)) =>
            {
                facts.asset_member(ir.strings().resolve(*category), text)
            }
            Matcher::ScopedEnum { id, .. } if !ir.enum_contains(*id, text) => Some(false),
            Matcher::Scope(expected)
            | Matcher::ScopedEnum {
                scope: expected, ..
            } => check_scope(text, *expected),
            Matcher::Link if !crate::is_ir_scope_key(ir, text) => Some(false),
            Matcher::Link => check_scope(text, None),
            _ => scalar_primitive(ir, id, text, facts),
        },
    );
    let limit = budget.limit;
    if let Some(error) = error {
        return Err(error);
    }
    let mut coverage = crate::analysis::AnalysisCoverage::default();
    if limit.is_some() {
        coverage
            .limits
            .insert(crate::analysis::AnalysisLimit::PatternSearch);
    } else if known.is_none() {
        coverage.residuals.insert(if unresolved_scope {
            crate::analysis::ResidualReason::Scope
        } else {
            crate::analysis::ResidualReason::Binding
        });
    }
    Ok(crate::analysis::Analysis {
        value: match known {
            Some(true) => Validation::Valid,
            Some(false) => Validation::Invalid,
            None => Validation::Unknown,
        },
        coverage,
    })
}

fn validation_bool(validation: crate::analysis::Validation) -> Option<bool> {
    match validation {
        crate::analysis::Validation::Valid => Some(true),
        crate::analysis::Validation::Invalid => Some(false),
        crate::analysis::Validation::Unknown => None,
    }
}

/// Protocol-neutral reason a rendered container failed ordinary rule checking.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum IssueKind {
    /// The specialized source is syntactically malformed.
    Syntax,
    /// No field interpretation exists.
    Key,
    /// A value or shape is rejected.
    Value,
    /// A required assignment is missing or uses an unsupported operator.
    Assignment,
    /// Input scope is rejected.
    Scope,
    /// A filtered save can leave a different, incompatible initial target.
    ConditionalScope,
    /// Counts or a complete-container form is rejected.
    Cardinality,
    /// An unattached branch continuation.
    OrphanElse,
    /// A logical-container style or truth-table warning.
    LogicalContainer,
    /// A statically constant condition.
    ConstantCondition,
    /// A branch without its guard.
    MissingLimit,
    /// An empty control body.
    EmptyBlock,
}

/// Evidence relative to the rendered source, shared by all Template consumers.
#[derive(Clone, Debug)]
pub struct ConstraintEvidence {
    /// Rejection category.
    pub kind: IssueKind,
    /// Rule or control diagnostic severity.
    pub severity: rules::source::Severity,
    /// Range in rendered UTF-8 text.
    pub range: text::TextRange,
    /// Explanatory rule fact without protocol formatting.
    pub explanation: String,
    /// Context whose key/scope selected the failing statement.
    pub container: text::TextRange,
}

impl IssueKind {
    /// Default severity for ordinary control facts.
    pub fn severity(self) -> rules::source::Severity {
        match self {
            Self::ConditionalScope => rules::source::Severity::Info,
            Self::LogicalContainer
            | Self::ConstantCondition
            | Self::MissingLimit
            | Self::EmptyBlock => rules::source::Severity::Warning,
            _ => rules::source::Severity::Error,
        }
    }
}
impl ConstraintEvidence {
    fn new(
        kind: IssueKind,
        severity: rules::source::Severity,
        range: text::TextRange,
        explanation: String,
    ) -> Self {
        Self {
            kind,
            severity,
            range,
            explanation,
            container: range,
        }
    }
}

/// Reader-specific warnings shared by direct statements and rendered calls.
/// An unrecognized suffix leaves the complete spelling in the name table.
pub fn scalar_reader_warning(
    ir: &RulesIr,
    read: rules::ir::ScalarRead<'_>,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Option<(text::TextRange, String)> {
    let rules::ir::ScalarRead {
        origin:
            Some(rules::ir::ScalarOrigin::Explicit {
                field,
                range: Some(range),
            }),
        value: rules::query::SiblingValue::Scalar(value),
    } = read
    else {
        return None;
    };
    let message = reader_message(
        ir,
        ir.field(field),
        value,
        read.decimal(ir),
        state,
        facts,
        context,
    )?;
    Some((range, message))
}

fn reader_message(
    ir: &RulesIr,
    field: &rules::ir::Field,
    value: &str,
    decimal: Option<rules::ir::DecimalRead<'_>>,
    state: &ScopeState,
    facts: &dyn SymbolFacts,
    context: &impl QueryContext,
) -> Option<String> {
    if let Some(matcher) = field.at_suffix
        && let Some((prefix, suffix)) = value.split_once('@')
        && !prefix.is_empty()
        && (suffix.is_empty()
            || suffix.contains('@')
            || scalar_validation_with_context(ir, matcher, suffix, state, facts, context)
                == crate::analysis::Validation::Invalid)
    {
        return Some(format!(
            "unrecognized scope suffix `@{suffix}` makes `{value}` a literal name"
        ));
    }
    if let Some(min) = field.min_literal_id
        && value.parse::<u32>().is_ok_and(|id| id < min)
        && let rules::ir::FieldValue::Scalar(matcher) = field.value
        && scalar_validation_with_context(ir, matcher, value, state, facts, context)
            != crate::analysis::Validation::Invalid
    {
        return Some(format!(
            "this reader ignores literal IDs below {min} and resolves a scope instead"
        ));
    }
    use rules::ir::DecimalRead;
    let reason = match decimal? {
        DecimalRead::Exact(_) => return None,
        DecimalRead::MissingInteger => {
            return Some(format!(
                "this reader requires an integer part before the decimal point in `{value}`"
            ));
        }
        DecimalRead::OctalInteger {
            digits,
            value: parsed,
        } => {
            return Some(format!(
                "a leading zero selects octal, so this reader interprets the integer digits `{digits}` as `{parsed}`"
            ));
        }
        DecimalRead::UnsupportedExponent if field.decimal_places == Some(0) => {
            "this integer reader does not accept exponent notation".to_owned()
        }
        DecimalRead::UnsupportedExponent => {
            "this fixed-point reader does not accept exponent notation".to_owned()
        }
        DecimalRead::Truncated {
            value: integer,
            places: 0,
        } => {
            format!("this integer reader uses `{integer}`")
        }
        DecimalRead::Truncated {
            value: retained,
            places,
        } => {
            // Truncating a tiny negative input can produce "-0.000".
            // The game stores a signed integer and has only one zero.
            let retained = if retained.bytes().any(|b| matches!(b, b'1'..=b'9')) {
                retained
            } else {
                "0"
            };
            format!(
                "this fixed-point reader keeps only the first {places} fractional digits and reads `{retained}`"
            )
        }
    };
    Some(format!("`{value}` loses precision because {reason}"))
}

/// Checks a complete rendered script container with ordinary HIR facts and rule semantics.
pub fn check_fragment<E>(
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: &crate::template_text::RenderedTemplate,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<crate::analysis::Analysis<Vec<ConstraintEvidence>>, E> {
    use crate::analysis::{Analysis, ResidualReason, Validation};
    let mut coverage = hir.analysis_coverage().clone();
    // A parameter can grow a token past the reader limit after substitution.
    // Literal tokens were already checked in their source document.
    let mut result = script_token_issues(ir, hir.syntax(), checkpoint)?;
    result.retain(|issue| {
        !source.has_hole(issue.range)
            && !source.has_uncertain_text(issue.range)
            && !source.has_unresolved_structure(issue.range)
            && !source.dependencies(issue.range).is_empty()
    });
    for error in hir.syntax().errors() {
        if !source.has_hole(error.range)
            && !source.has_uncertain_text(error.range)
            && !source.has_unresolved_structure(error.range)
        {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Syntax,
                range: error.range,
                explanation: error.message.clone(),
                container: hir.syntax().root().range(),
            });
        }
    }
    let display = display_ranges(ir, hir);
    // Invalid argument maps fail during compilation, including in tooltips.
    for issue in &source.binding_issues {
        checkpoint()?;
        if !source.has_hole(issue.range)
            && !source.has_uncertain_text(issue.range)
            && !source.has_unresolved_structure(issue.range)
            && !hir.overload_facts().iter().any(|overload| {
                overload.validation != Validation::Valid
                    && overload.container.start() <= issue.range.start()
                    && issue.range.end() <= overload.container.end()
            })
        {
            result.push(issue.clone());
        }
    }
    let query_unknown = source
        .trial_holes
        .iter()
        .copied()
        .chain(
            source
                .pieces
                .iter()
                .filter(|piece| piece.hole || piece.uncertain_text || piece.structural_hole)
                .map(|piece| piece.range),
        )
        .collect::<Vec<_>>();
    for overload in hir.overload_facts().iter().filter(|overload| {
        overload.validation == Validation::Invalid
            && !source.has_unresolved_structure(overload.container)
    }) {
        result.push(ConstraintEvidence {
            severity: rules::source::Severity::Error,
            kind: IssueKind::Value,
            range: overload.range,
            explanation: "no rule overload accepts this complete block".into(),
            container: overload.container,
        });
    }
    let form_index =
        std::cell::LazyCell::new(|| crate::query::PropertyQueryIndex::new(hir.properties()));
    for scalar in hir.bare_values() {
        let properties = hir.properties();
        let end = properties.partition_point(|p| p.key_range.start() < scalar.range.start());
        if properties[..end].last().is_some_and(|property| {
            property
                .scalar
                .as_ref()
                .is_some_and(|value| value.range == scalar.range)
        }) {
            continue;
        }
        checkpoint()?;
        if (source.has_hole(scalar.range) || source.has_uncertain_text(scalar.range))
            || source.has_unresolved_structure(scalar.range)
        {
            coverage.residuals.insert(ResidualReason::Binding);
            continue;
        }
        if source
            .unresolved_bindings
            .iter()
            .any(|range| range.start() <= scalar.range.start() && scalar.range.end() <= range.end())
        {
            continue;
        }
        let Some(context) = hir
            .schema_facts()
            .iter()
            .filter(|context| {
                context.range.start() <= scalar.range.start()
                    && scalar.range.end() <= context.range.end()
            })
            .min_by_key(|context| context.range.len())
        else {
            continue;
        };
        if hir.overload_facts().iter().any(|overload| {
            overload.validation != Validation::Valid
                && overload.container.start() <= scalar.range.start()
                && scalar.range.end() <= overload.container.end()
        }) {
            continue;
        }
        if display.contains(scalar.range) || !form_index.is_direct_item(context.range, scalar.range)
        {
            continue;
        }
        let checked = ir.schema(context.schema).items.map_or_else(
            || {
                if ir.schema(context.schema).open {
                    Validation::Valid
                } else {
                    Validation::Invalid
                }
            },
            |matcher| {
                scalar_validation_with_context(
                    ir,
                    matcher,
                    &scalar.value,
                    &context.state,
                    facts,
                    &crate::query::PropertyQueryContext::in_container(
                        hir.properties(),
                        context.range,
                    )
                    .with_unknown_ranges(&query_unknown),
                )
            },
        );
        if checked == Validation::Invalid {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: if ir.schema(context.schema).assignments_only() {
                    IssueKind::Assignment
                } else {
                    IssueKind::Value
                },
                range: scalar.range,
                explanation: format!(
                    "unkeyed value `{}` does not satisfy its container rule",
                    scalar.value
                ),
                container: context.range,
            });
        } else if checked == Validation::Unknown {
            coverage.residuals.insert(ResidualReason::Binding);
        }
    }
    let mut selector_reported = std::collections::BTreeSet::new();
    let mut blocks = std::collections::BTreeMap::<_, crate::cardinality::BlockOccurrences>::new();
    for property in hir.properties() {
        if source.unresolved_bindings.iter().any(|range| {
            range.start() <= property.key_range.start() && property.key_range.end() <= range.end()
        }) {
            continue;
        }
        if hir.overload_facts().iter().any(|overload| {
            overload.validation != Validation::Valid
                && overload.container.start() <= property.key_range.start()
                && property.key_range.end() <= overload.container.end()
        }) {
            continue;
        }
        checkpoint()?;
        if display.contains_descendant(property.range) {
            continue;
        }
        if (source.has_hole(property.key_range) || source.has_uncertain_text(property.key_range))
            || source.has_unresolved_structure(property.key_range)
        {
            coverage.residuals.insert(ResidualReason::Binding);
            continue;
        }
        if let Some(mut issue) = operator_issue(ir, hir, property) {
            issue.container = property.range;
            result.push(issue);
            continue;
        }
        let Some(field) = hir.field_fact_at(property.key_range) else {
            continue;
        };
        let Some(parent) = hir
            .schema_facts()
            .iter()
            .filter(|parent| {
                parent.schema == field.schema
                    && parent.range.start() <= property.key_range.start()
                    && property.key_range.end() <= parent.range.end()
            })
            .min_by_key(|parent| parent.range.len())
        else {
            continue;
        };
        let query_context =
            crate::query::PropertyQueryContext::for_property(hir.properties(), property)
                .with_unknown_ranges(&query_unknown);
        let candidates = field
            .fields
            .iter()
            .copied()
            .filter(|id| {
                let (matched, limit) = scalar_outcome_with_context(
                    ir,
                    ir.field(*id).key,
                    &property.key,
                    facts,
                    &query_context,
                );
                if limit.is_some() {
                    coverage
                        .limits
                        .insert(crate::analysis::AnalysisLimit::PatternSearch);
                } else if matched.is_none() {
                    coverage.residuals.insert(ResidualReason::Interpretation);
                }
                matched != Some(false)
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            let selector_failures = ir
                .lookup(
                    parent.schema,
                    &property.key,
                    if property.scalar.is_some() {
                        Shape::Scalar
                    } else {
                        Shape::Block
                    },
                )
                .flat_map(|field| {
                    query_selector_failures(ir, ir.field(field).key, facts, &query_context)
                })
                .collect::<Vec<_>>();
            if !selector_failures.is_empty() {
                for (selector, state) in selector_failures {
                    if selector_reported.insert((parent.range, selector)) {
                        result.push(ConstraintEvidence {
                            severity: rules::source::Severity::Error,
                            kind: IssueKind::Value,
                            range: query_context
                                .source_range(ir.strings().resolve(selector))
                                .unwrap_or(property.key_range),
                            explanation: query_selector_explanation(ir, selector, state),
                            container: parent.range,
                        });
                    }
                }
                continue;
            }
            if ir.lookup_key(parent.schema, &property.key).any(|id| {
                scalar_outcome_with_context(
                    ir,
                    ir.field(id).key,
                    &property.key,
                    facts,
                    &query_context,
                )
                .0
                .is_none()
            }) {
                coverage.residuals.insert(ResidualReason::Interpretation);
                continue;
            }
            let recognized = ir.lookup_key(parent.schema, &property.key).any(|id| {
                scalar_outcome_with_context(
                    ir,
                    ir.field(id).key,
                    &property.key,
                    facts,
                    &query_context,
                )
                .0 == Some(true)
            });
            let value_query = ir
                .lookup(
                    parent.schema,
                    &property.key,
                    if property.scalar.is_some() {
                        Shape::Scalar
                    } else {
                        Shape::Block
                    },
                )
                .any(|field| matcher_has_value_query(ir, ir.field(field).key));
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: if recognized || value_query {
                    IssueKind::Value
                } else {
                    IssueKind::Key
                },
                range: property.key_range,
                explanation: if value_query {
                    format!(
                        "`{}` does not satisfy its dependent value query",
                        property.key
                    )
                } else if recognized {
                    format!("`{}` has an incompatible value shape", property.key)
                } else {
                    format!("unknown key `{}`", property.key)
                },
                container: parent.range,
            });
            continue;
        }
        let scope_ok = |id| {
            let field = ir.field(id);
            // A link's input is declared on the link, not the schema field.
            // A valid output (e.g. country for owner) cannot prove its input.
            if matches!(ir.matcher(field.key), Matcher::Link)
                && !scope_expression_allowed(ir, &property.key, None, Some(&parent.state), facts)
            {
                return false;
            }
            field.scope.as_ref().is_none_or(|effect| {
                effect.scopes_in.is_empty()
                    || parent.state.current.first().is_none_or(|current| {
                        crate::ir_lowering::scope_value_allows(ir, current, &effect.scopes_in)
                    })
            })
        };
        let scoped = candidates
            .iter()
            .copied()
            .filter(|id| scope_ok(*id))
            .collect::<Vec<_>>();
        if scoped.is_empty() {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Scope,
                range: property.key_range,
                explanation: format!("`{}` is not valid in this scope", property.key),
                container: parent.range,
            });
            continue;
        }
        let mut accepted = false;
        let mut unknown = false;
        let mut pending = crate::analysis::AnalysisCoverage::default();
        let mut selected = scoped[0];
        for id in &scoped {
            let outcome =
                match (ir.field(*id).value, property.scalar.as_ref()) {
                    (FieldValue::Scalar(_), Some(scalar))
                        if (source.has_hole(scalar.range)
                            || source.has_uncertain_text(scalar.range)) =>
                    {
                        pending.residuals.insert(ResidualReason::Binding);
                        Validation::Unknown
                    }
                    // EU4's constant predicate reader (0xb98ca0) tests only for
                    // the yes token. An omitted argument forwarded as "" is false.
                    (FieldValue::Scalar(_), Some(scalar))
                        if scalar.value.is_empty()
                            && ir.field(*id).control.as_ref().is_some_and(|c| {
                                c.kind == rules::source::ControlKind::Constant
                            }) =>
                    {
                        Validation::Valid
                    }
                    (FieldValue::Scalar(matcher), Some(scalar)) => {
                        let checked = scalar_validation_cancellable_with_context(
                            ir,
                            matcher,
                            &scalar.value,
                            &parent.state,
                            facts,
                            &query_context,
                            checkpoint,
                        )?;
                        pending.merge(&checked.coverage);
                        checked.value
                    }
                    (FieldValue::Scalar(_), None) => Validation::Invalid,
                    (FieldValue::Block(_) | FieldValue::SelfBlock, None) => Validation::Valid,
                    _ => Validation::Invalid,
                };
            match outcome {
                Validation::Valid => {
                    accepted = true;
                    selected = *id;
                    break;
                }
                Validation::Unknown => unknown = true,
                Validation::Invalid => {}
            }
        }
        if !accepted {
            // One successful overload proves the value even if an earlier
            // alternative depended on the caller's as-yet unknown ROOT.
            coverage.merge(&pending);
        }
        let selector_failures = if !accepted && !unknown {
            scoped
                .iter()
                .flat_map(|field| match ir.field(*field).value {
                    FieldValue::Scalar(matcher) => {
                        query_selector_failures(ir, matcher, facts, &query_context)
                    }
                    _ => Vec::new(),
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if !selector_failures.is_empty() {
            for (selector, state) in selector_failures {
                if selector_reported.insert((parent.range, selector)) {
                    result.push(ConstraintEvidence {
                        severity: rules::source::Severity::Error,
                        kind: IssueKind::Value,
                        range: query_context
                            .source_range(ir.strings().resolve(selector))
                            .unwrap_or(property.key_range),
                        explanation: query_selector_explanation(ir, selector, state),
                        container: parent.range,
                    });
                }
            }
        } else if !accepted && !unknown {
            let scope_operand = property.scalar.as_ref().is_some_and(|scalar| {
                matches!(ir.field(selected).value, FieldValue::Scalar(matcher)
                    if matcher_has_scope(ir, matcher) && crate::is_ir_scope_link(ir, &scalar.value))
            });
            result.push(ConstraintEvidence {
                severity: if scope_operand { IssueKind::Scope.severity() } else { ir.field(selected).severity },
                kind: if scope_operand { IssueKind::Scope } else { IssueKind::Value },
                range: property
                    .scalar
                    .as_ref()
                    .map_or(property.value_range.unwrap_or(property.range), |scalar| {
                        scalar.range
                    }),
                explanation: property.scalar.as_ref().map_or_else(
                    || format!("value of `{}` does not satisfy its rule", property.key),
                    |scalar| {
                        let value = scalar.value.chars().take(160).collect::<String>();
                        let suffix = if value.len() < scalar.value.len() {
                            "..."
                        } else {
                            ""
                        };
                        if scope_operand {
                            if let Some(ScopeValue::Known(types)) =
                                crate::ir_scope_register_value(ir, &parent.state, &scalar.value)
                                && let [actual] = types.as_ref()
                            {
                                return format!(
                                    "`{value}{suffix}` resolves to `{actual}`, which `{}` cannot use as its operand in this call",
                                    property.key
                                );
                            }
                            return format!(
                                "scope operand `{value}{suffix}` is not valid for `{}` in this call",
                                property.key
                            );
                        }
                        format!(
                            "value `{value}{suffix}` of `{}` does not satisfy its rule",
                            property.key
                        )
                    },
                ),
                container: parent.range,
            });
        }
        if accepted
            && let Some(scalar) = &property.scalar
            && let Some((range, explanation)) = scalar_reader_warning(
                ir,
                rules::ir::ScalarRead::occurrence(selected, &scalar.value, scalar.range),
                &parent.state,
                facts,
                &query_context,
            )
        {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Warning,
                kind: IssueKind::Value,
                range,
                explanation,
                container: parent.range,
            });
        }
        blocks
            .entry((parent.range, parent.schema))
            .or_default()
            .record(selected, property);
    }
    for context in hir.schema_facts() {
        if source.shared_bodies.contains_key(&context.range) {
            // The earlier full block supplied the form and child counts. Its
            // enclosing assignment still participates in the parent's checks.
            continue;
        }
        if source.unresolved_bindings.iter().any(|range| {
            range.start() <= context.range.start() && context.range.end() <= range.end()
        }) {
            continue;
        }
        if hir.overload_facts().iter().any(|overload| {
            overload.validation != Validation::Valid
                && overload.container.start() <= context.range.start()
                && context.range.end() <= overload.container.end()
        }) {
            continue;
        }
        checkpoint()?;
        if display.contains_descendant(context.range) {
            continue;
        }
        if source.has_hole(context.range) || source.has_unresolved_structure(context.range) {
            coverage.residuals.insert(ResidualReason::Binding);
        }
        let schema = ir.schema(context.schema);
        let empty = crate::cardinality::BlockOccurrences::default();
        let occurrences = blocks
            .get(&(context.range, context.schema))
            .unwrap_or(&empty);
        let partial =
            source.has_hole(context.range) || source.has_unresolved_structure(context.range);
        if !partial
            && !schema.forms.is_empty()
            && ir.match_forms(
                &schema.forms,
                |id| occurrences.count(id),
                &form_index
                    .in_container(context.range)
                    .with_unknown_ranges(&query_unknown)
                    .defer_templates(true),
            ) == rules::ir::FormMatch::Mismatch
        {
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Cardinality,
                range: text::TextRange::empty(context.range.start()),
                explanation: "container does not satisfy any allowed field form".into(),
                container: context.range,
            });
        }
        for issue in occurrences.violations(ir, context.schema, &context.state, partial) {
            let label = matcher_key_label(ir, ir.field(issue.field).key);
            let max = issue
                .maximum
                .map_or(String::new(), |max| format!(", maximum {max}"));
            result.push(ConstraintEvidence {
                severity: rules::source::Severity::Error,
                kind: IssueKind::Cardinality,
                range: text::TextRange::empty(context.range.start()),
                explanation: format!("container field count for `{label}` violates its rule: found {}, minimum {}{max}",issue.count,issue.minimum),
                container: context.range,
            });
        }
    }
    result.extend(control_lints(ir, hir, facts, Some(source), checkpoint)?);
    Ok(Analysis {
        value: result,
        coverage,
    })
}

/// Prefix maxima answer containment without revisiting earlier containers.
pub struct ContainerRanges(Vec<(text::TextSize, text::TextSize)>);

impl ContainerRanges {
    fn new(mut ranges: Vec<text::TextRange>) -> Self {
        ranges.sort_by_key(|range| range.start());
        let mut maximum = 0;
        Self(
            ranges
                .into_iter()
                .map(|range| {
                    maximum = maximum.max(range.end());
                    (range.start(), maximum)
                })
                .collect(),
        )
    }

    /// Excludes the container's own key, which still has to be valid.
    pub fn contains_descendant(&self, range: text::TextRange) -> bool {
        let end = self.0.partition_point(|(start, _)| *start < range.start());
        end.checked_sub(1)
            .is_some_and(|index| range.end() <= self.0[index].1)
    }

    fn contains(&self, range: text::TextRange) -> bool {
        let end = self.0.partition_point(|(start, _)| *start <= range.start());
        end.checked_sub(1)
            .is_some_and(|index| range.end() <= self.0[index].1)
    }
}

/// Non-executing containers selected by the rules for this file or expansion.
pub fn display_ranges(ir: &RulesIr, hir: &crate::HirFile) -> ContainerRanges {
    ContainerRanges::new(
        hir.properties()
            .iter()
            .filter(|property| {
                hir.field_fact_at(property.key_range).is_some_and(|fact| {
                    fact.fields.iter().any(|id| {
                        ir.field(*id)
                            .control
                            .as_ref()
                            .is_some_and(|control| control.kind == ControlKind::DisplayOnly)
                    })
                })
            })
            .map(|property| property.range)
            .collect(),
    )
}

/// Recheck identities after the complete expansion has selected the actual
/// enclosing schemas. An overload, display boundary or a changed scope can
/// invalidate a match made by the preliminary per-frame dispatch.
pub(crate) fn shared_bodies_match<E>(
    ir: &RulesIr,
    hir: &crate::HirFile,
    shared: &std::collections::BTreeMap<text::TextRange, text::TextRange>,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    let display = display_ranges(ir, hir);
    let overloads =
        ContainerRanges::new(hir.overload_facts().iter().map(|o| o.container).collect());
    let needed: std::collections::HashSet<_> =
        shared.keys().chain(shared.values()).copied().collect();
    let mut contexts = std::collections::HashMap::new();
    for context in hir.schema_facts() {
        checkpoint()?;
        if needed.contains(&context.range) && contexts.insert(context.range, context).is_some() {
            return Ok(false);
        }
    }
    let mut fields = std::collections::HashMap::new();
    for property in hir.properties() {
        checkpoint()?;
        if let Some(range) = property.value_range
            && needed.contains(&range)
            && let Some(field) = hir.field_fact_at(property.key_range)
        {
            fields.insert(range, field);
        }
    }
    for (range, original) in shared {
        checkpoint()?;
        let (Some(left), Some(right), Some(a), Some(b)) = (
            contexts.get(range),
            contexts.get(original),
            fields.get(range),
            fields.get(original),
        ) else {
            return Ok(false);
        };
        if original.end() > range.start()
            || range.len() != 2
            || left.schema != right.schema
            || left.state != right.state
            || left.subtypes != right.subtypes
            || a.schema != b.schema
            || a.fields.len() != 1
            || a.fields != b.fields
            || a.subtypes != b.subtypes
            || display.contains(*range) != display.contains(*original)
            || overloads.contains(*range)
            || overloads.contains(*original)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn matcher_key_label(ir: &RulesIr, id: MatcherId) -> String {
    match ir.matcher(id) {
        Matcher::Literal(name) => ir.strings().resolve(*name).to_owned(),
        _ => "pattern".into(),
    }
}

/// EU4 NOT rejects the first true child. Unknown conditions only prevent
/// a verdict when none of the known children determines the result.
fn logic_value(op: &str, values: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let negate = op.eq_ignore_ascii_case("not") || op.eq_ignore_ascii_case("nor");
    let decisive = negate || op.eq_ignore_ascii_case("or");
    let mut unknown = false;
    for value in values {
        match value {
            Some(v) if v == decisive => return Some(v ^ negate),
            Some(_) => {}
            None => unknown = true,
        }
    }
    (!unknown).then_some(!decisive ^ negate)
}

fn constant_control_value(
    ir: &RulesIr,
    hir: &crate::HirFile,
    property: &crate::HirProperty,
) -> Option<bool> {
    fn evaluate(
        ir: &RulesIr,
        hir: &crate::HirFile,
        property: &crate::HirProperty,
        depth: usize,
    ) -> Option<bool> {
        if depth >= 64 {
            return None;
        }
        let control = hir
            .field_fact_at(property.key_range)?
            .fields
            .iter()
            .find_map(|id| ir.field(*id).control.as_ref())?;
        if control.kind == ControlKind::Constant {
            let value = &property.scalar.as_ref()?.value;
            return if value.eq_ignore_ascii_case("yes") {
                Some(true)
            } else if value.eq_ignore_ascii_case("no") {
                Some(false)
            } else {
                None
            };
        }
        if !matches!(control.kind, ControlKind::Logic | ControlKind::Guard) {
            return None;
        }
        let children = hir.properties_in_range(property.range).filter(|child| {
            child.path.len() == property.path.len() + 1
                && child.path.starts_with(&property.path)
                && property.range.start() <= child.range.start()
                && child.range.end() <= property.range.end()
        });
        let op = control
            .op
            .map(|op| ir.strings().resolve(op))
            .unwrap_or("and");
        logic_value(
            op,
            children.map(|child| evaluate(ir, hir, child, depth + 1)),
        )
    }
    evaluate(ir, hir, property, 0)
}

/// Suppress path-specific advice inside a disabled branch, including an
/// optional template path whose controlling constant received no value.
/// Ordinary rule errors are still checked when the game reads the script.
pub fn inactive_branch(ir: &RulesIr, hir: &crate::HirFile, range: text::TextRange) -> bool {
    hir.runtime_parameter_guards.iter().any(|(branch, guard)| {
        let Some(guard) = guard else { return false };
        if range.start() <= branch.start() || range.end() > branch.end() {
            return false;
        }
        let mut tests = hir.properties_in_range(*guard);
        let Some(limit) = tests.next() else {
            return false;
        };
        constant_control_value(ir, hir, limit) == Some(false)
            || tests.any(|test| {
                test.path.len() == limit.path.len() + 1
                    && test
                        .scalar
                        .as_ref()
                        .is_some_and(|value| value.value.is_empty())
                    && hir.field_fact_at(test.key_range).is_some_and(|f| {
                        f.fields.iter().any(|id| {
                            ir.field(*id)
                                .control
                                .as_ref()
                                .is_some_and(|c| c.kind == ControlKind::Constant)
                        })
                    })
            })
    })
}

pub fn control_lints<E>(
    ir: &RulesIr,
    hir: &crate::HirFile,
    facts: &dyn SymbolFacts,
    source: Option<&crate::template_text::RenderedTemplate>,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Vec<ConstraintEvidence>, E> {
    let mut diagnostics = Vec::new();
    let display = display_ranges(ir, hir);
    let binding_dependent = |range: text::TextRange| {
        hir.parameter_references().iter().any(|reference| {
            range.start() <= reference.range.start() && reference.range.end() <= range.end()
        })
    };
    for (position, property) in hir.properties().iter().enumerate() {
        if display.contains_descendant(property.range) {
            continue;
        }
        checkpoint()?;
        if source.is_some_and(|source| source.has_hole(property.range)) {
            continue;
        }
        let Some(fact) = hir.field_fact_at(property.key_range) else {
            continue;
        };
        let Some(field) = fact.fields.first().map(|field| ir.field(*field)) else {
            continue;
        };
        if matches!(ir.matcher(field.key), Matcher::Link)
            && let Some(issue) = conditional_scope::check(ir, hir, position, source)
        {
            diagnostics.push(issue);
        }
        let Some(control) = &field.control else {
            continue;
        };
        match control.kind {
            ControlKind::Logic => {
                let children = hir
                    .properties_in_range(property.range)
                    .filter(|child| {
                        child.path.len() == property.path.len() + 1
                            && child.path.starts_with(&property.path)
                            && property.range.start() <= child.range.start()
                            && child.range.end() <= property.range.end()
                    })
                    .collect::<Vec<_>>();
                let op = control.op.map(|op| ir.strings().resolve(op));
                let is_not = op.is_some_and(|op| op.eq_ignore_ascii_case("not"));
                if children.is_empty() || (is_not && children.len() > 1) {
                    diagnostics.push(ConstraintEvidence::new(
                        IssueKind::LogicalContainer,
                        IssueKind::LogicalContainer.severity(),
                        property.key_range,
                        if children.is_empty() {
                            let value = logic_value(op.unwrap_or("and"), std::iter::empty()).unwrap_or(true);
                            format!("empty `{}` container is always {value}", property.key)
                        } else {
                            "`NOT` with multiple conditions is true only when none of them hold (an AND of NOTs).".into()
                        },
                    ));
                }
                if children.len() == 1
                    && op.is_some_and(|op| {
                        op.eq_ignore_ascii_case("or") || op.eq_ignore_ascii_case("and")
                    })
                {
                    diagnostics.push(ConstraintEvidence::new(IssueKind::LogicalContainer, IssueKind::LogicalContainer.severity(), property.key_range,
                        format!("`{}` with a single condition is equivalent to the condition itself; the wrapper can be removed", property.key)));
                }
                if !children.is_empty()
                    && let Some(value) = constant_control_value(ir, hir, property)
                {
                    diagnostics.push(ConstraintEvidence::new(
                        IssueKind::ConstantCondition,
                        IssueKind::ConstantCondition.severity(),
                        property.range,
                        format!(
                            "this logic container is always {}",
                            if value { "true" } else { "false" }
                        ),
                    ));
                }
            }
            ControlKind::Branch | ControlKind::BranchContinue => {
                if let Some(guard) = control.guard {
                    let guard_name = ir.strings().resolve(guard);
                    if let Some(guard) = hir.properties_in_range(property.range).find(|child| {
                        child.path.len() == property.path.len() + 1
                            && child.path.starts_with(&property.path)
                            && property.range.start() <= child.range.start()
                            && child.range.end() <= property.range.end()
                            && child.key.eq_ignore_ascii_case(guard_name)
                    }) && let Some(value) = constant_control_value(ir, hir, guard)
                    {
                        diagnostics.push(ConstraintEvidence::new(IssueKind::ConstantCondition, IssueKind::ConstantCondition.severity(), property.key_range,
                            if value { format!("`{guard_name}` of this `{}` is always true; the branch wrapper is redundant", property.key) }
                            else { format!("`{guard_name}` of this `{}` is always false; the branch can never run", property.key) }));
                    }
                    if !hir.properties_in_range(property.range).any(|child| {
                        child.path.len() == property.path.len() + 1
                            && child.path.starts_with(&property.path)
                            && property.range.start() <= child.range.start()
                            && child.range.end() <= property.range.end()
                            && child.key.eq_ignore_ascii_case(guard_name)
                    }) {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::MissingLimit,
                            IssueKind::MissingLimit.severity(),
                            property.key_range,
                            format!("`{}` without `{guard_name}` executes its body unconditionally; the condition belongs in a `{guard_name}` block", property.key),
                        ));
                    }
                    if !hir.properties_in_range(property.range).any(|child| {
                        child.path.len() == property.path.len() + 1
                            && child.path.starts_with(&property.path)
                            && property.range.start() <= child.range.start()
                            && child.range.end() <= property.range.end()
                    }) {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::EmptyBlock,
                            IssueKind::EmptyBlock.severity(),
                            property.key_range,
                            format!("`{}` block has an empty body", property.key),
                        ));
                    }
                }
                if control.kind == ControlKind::BranchContinue {
                    let parent_path = property
                        .path
                        .get(..property.path.len().saturating_sub(1))
                        .unwrap_or(&[]);
                    let container = hir
                        .schema_at(property.key_range.start())
                        .map(|fact| fact.range);
                    let mut previous = hir
                        .properties()
                        .iter()
                        .filter(|sibling| {
                            sibling.path.len() == property.path.len()
                                && sibling.path.get(..sibling.path.len().saturating_sub(1))
                                    == Some(parent_path)
                                && sibling.range.end() <= property.range.start()
                                && container.is_none_or(|container| {
                                    container.start() <= sibling.range.start()
                                        && sibling.range.end() <= container.end()
                                })
                        })
                        .collect::<Vec<_>>();
                    previous.sort_by_key(|sibling| std::cmp::Reverse(sibling.range.start()));
                    let mut attached = false;
                    for sibling in previous {
                        let previous_control = hir
                            .field_fact_at(sibling.key_range)
                            .and_then(|fact| fact.fields.first())
                            .and_then(|id| ir.field(*id).control.as_ref());
                        match previous_control {
                            Some(previous)
                                if matches!(
                                    previous.kind,
                                    ControlKind::Branch | ControlKind::BranchContinue
                                ) =>
                            {
                                if !previous.chain.is_empty() {
                                    attached = previous.chain.iter().any(|key| {
                                        ir.strings()
                                            .resolve(*key)
                                            .eq_ignore_ascii_case(&property.key)
                                    });
                                    break;
                                }
                                if previous.kind == ControlKind::Branch {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                    if !attached {
                        attached = hir
                            .properties()
                            .iter()
                            .filter(|parent| {
                                parent.path.len() + 1 == property.path.len()
                                    && property.path.starts_with(&parent.path)
                                    && parent.range.start() <= property.range.start()
                                    && property.range.end() <= parent.range.end()
                            })
                            .any(|parent| {
                                hir.field_fact_at(parent.key_range).is_some_and(|fact| {
                                    fact.fields.iter().any(|id| {
                                        ir.field(*id).control.as_ref().is_some_and(|control| {
                                            control.kind == ControlKind::Branch
                                                && control.chain.iter().any(|name| {
                                                    ir.strings()
                                                        .resolve(*name)
                                                        .eq_ignore_ascii_case(&property.key)
                                                })
                                        })
                                    })
                                })
                            });
                    }
                    if !attached {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::OrphanElse,
                            IssueKind::OrphanElse.severity(),
                            property.key_range,
                            format!("orphan `{}`: it must directly follow an `if`/`else_if` block or be nested inside one", property.key),
                        ));
                    }
                }
            }
            ControlKind::Switch => {
                let (Some(on), Some(selector_schema)) = (control.on, control.selector_schema)
                else {
                    continue;
                };
                let on_key = ir.strings().resolve(on);
                let children = || {
                    hir.properties_in_range(property.range)
                        .filter(|child| child.path.len() == property.path.len() + 1)
                };
                let mut selectors =
                    children().filter(|child| child.key.eq_ignore_ascii_case(on_key));
                if let Some(selector) = selectors.next().and_then(|child| child.scalar.as_ref())
                    && selectors.next().is_none()
                    && !binding_dependent(selector.range)
                    && !source.is_some_and(|s| s.has_uncertain_text(property.range))
                    && !children().any(|c| binding_dependent(c.key_range))
                    && !hir.has_parameter_conditional_in(property.range)
                {
                    let mut fields =
                        ir.lookup_exact(selector_schema, &selector.value, Shape::Scalar);
                    let Some(selected) = fields.next() else {
                        continue;
                    };
                    if fields.next().is_some() {
                        continue;
                    }
                    // Parsing a case consumes the selector available at that point.
                    // The sibling query still checks its domain and supplies completions.
                    let cases = || {
                        children()
                            .filter(|child| child.scalar.is_none() && child.value_range.is_some())
                    };
                    if let Some(early) =
                        cases().find(|c| c.key_range.start() < selector.range.start())
                    {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::Value,
                            rules::source::Severity::Warning,
                            early.key_range,
                            format!("place `{on_key}` before the first switch case so its key can be read"),
                        ));
                        continue;
                    }
                    let predicate = ir.field(selected);
                    let constant = predicate
                        .control
                        .as_ref()
                        .is_some_and(|c| c.kind == ControlKind::Constant);
                    let stable = ir
                        .strings()
                        .lookup_folded(rules::source::STABLE_SELECTOR)
                        .is_some_and(|tag| predicate.capabilities.contains(&tag));
                    if constant || stable {
                        // Keep every body and its bindings. Only identical, deterministic
                        // tests can prove that an arm is unreachable.
                        let mut seen = std::collections::BTreeSet::new();
                        for child in cases() {
                            let key = if !constant {
                                child.key.as_str()
                            } else if child.key.eq_ignore_ascii_case("yes") {
                                "yes"
                            } else if child.key.eq_ignore_ascii_case("no") {
                                "no"
                            } else {
                                continue;
                            };
                            if !seen.insert(key) {
                                diagnostics.push(ConstraintEvidence::new(
                                    IssueKind::ConstantCondition,
                                    IssueKind::ConstantCondition.severity(),
                                    child.key_range,
                                    format!("duplicate `{}` branch is unreachable because the switch runs only the first match", child.key),
                                ));
                            }
                        }
                    }
                }
                if ir
                    .child(fact.fields[0], fact.schema)
                    .is_some_and(|schema| schema_has_sibling_query(ir, schema, selector_schema, on))
                {
                    // Authored dependent matchers own validation and diagnostics. Control
                    // metadata continues to describe flow, without checking branches twice.
                    continue;
                }
                let unknown = hir
                    .properties_in_range(property.range)
                    .flat_map(|child| {
                        [
                            child.key_range,
                            child
                                .scalar
                                .as_ref()
                                .map_or(child.key_range, |scalar| scalar.range),
                        ]
                    })
                    .filter(|range| {
                        binding_dependent(*range)
                            || source.is_some_and(|source| {
                                source.has_hole(*range) || source.has_uncertain_text(*range)
                            })
                    })
                    .collect::<Vec<_>>();
                let context = crate::query::PropertyQueryContext::in_container(
                    hir.properties(),
                    property.value_range.unwrap_or(property.range),
                )
                .with_unknown_ranges(&unknown);
                let mut query =
                    rules::ir::FieldQuery::new(selector_schema, rules::ir::QueryProjection::Values);
                query.shape = Some(Shape::Scalar);
                query.call_args_none = true;
                query.selector = Some(rules::ir::QuerySelector::Sibling(on));
                let resolution = ir.query_fields(&query, &Facts(facts), &context);
                match resolution.state {
                    QueryState::Deferred => continue,
                    QueryState::Missing | QueryState::Duplicate | QueryState::Invalid => {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::Value,
                            IssueKind::Value.severity(),
                            context
                                .source_range(ir.strings().resolve(on))
                                .unwrap_or(property.key_range),
                            query_selector_explanation(ir, on, resolution.state),
                        ));
                        continue;
                    }
                    QueryState::Resolved => {}
                }
                let matchers = resolution
                    .fields
                    .into_iter()
                    .filter_map(|field| ir.query_projected_matcher(&query, field))
                    .collect::<Vec<_>>();
                let selector = match context.sibling(ir.strings().resolve(on)) {
                    rules::query::SiblingValue::Scalar(value) => value,
                    _ => continue,
                };
                for child in hir.properties_in_range(property.range).filter(|child| {
                    child.path.len() == property.path.len() + 1
                        && child.path.starts_with(&property.path)
                        && property.range.start() <= child.range.start()
                        && child.range.end() <= property.range.end()
                        && child.scalar.is_none()
                }) {
                    if binding_dependent(child.key_range) {
                        continue;
                    }
                    let outcomes = matchers
                        .iter()
                        .map(|matcher| {
                            scalar_outcome_with_context(ir, *matcher, &child.key, facts, &context).0
                        })
                        .collect::<Vec<_>>();
                    if outcomes.iter().all(|outcome| *outcome == Some(false)) {
                        diagnostics.push(ConstraintEvidence::new(
                            IssueKind::Value,
                            IssueKind::Value.severity(),
                            child.key_range,
                            format!(
                                "expected {} for `{}` branch",
                                matchers
                                    .iter()
                                    .map(|matcher| matcher_label(ir, *matcher))
                                    .collect::<Vec<_>>()
                                    .join(" or "),
                                selector
                            ),
                        ));
                    }
                }
            }
            ControlKind::Guard | ControlKind::DisplayOnly => {
                let has_children = hir.properties_in_range(property.range).any(|child| {
                    child.path.len() == property.path.len() + 1
                        && child.path.starts_with(&property.path)
                        && property.range.start() <= child.range.start()
                        && child.range.end() <= property.range.end()
                });
                if property.scalar.is_none() && !has_children {
                    diagnostics.push(ConstraintEvidence::new(
                        IssueKind::EmptyBlock,
                        IssueKind::EmptyBlock.severity(),
                        property.range,
                        format!("{} has an empty body", property.key),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(diagnostics)
}

fn matcher_label(ir: &RulesIr, id: MatcherId) -> String {
    match ir.matcher(id) {
        Matcher::Int { .. } => "an integer".into(),
        Matcher::Float { .. } => "a number".into(),
        Matcher::Bool => "yes or no".into(),
        Matcher::Literal(name) => format!("`{}`", ir.strings().resolve(*name)),
        Matcher::Union(ids) => ids
            .iter()
            .map(|id| matcher_label(ir, *id))
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "a valid scalar value".into(),
    }
}

#[cfg(test)]
mod pattern_budget_tests {
    use super::*;
    use crate::analysis::{AnalysisLimit, Validation};

    #[test]
    fn display_containment_keeps_own_boundaries_and_nested_prefix_maxima() {
        let ranges = ContainerRanges::new(vec![
            text::TextRange::new(10, 100).unwrap(),
            text::TextRange::new(20, 30).unwrap(),
            text::TextRange::new(120, 140).unwrap(),
        ]);
        for (start, end, descendant) in [
            (10, 100, false),
            (20, 30, true),
            (40, 100, true),
            (40, 101, false),
            (101, 110, false),
            (120, 140, false),
            (121, 140, true),
        ] {
            let range = text::TextRange::new(start, end).unwrap();
            assert_eq!(ranges.contains_descendant(range), descendant);
        }
        assert!(ranges.contains(text::TextRange::new(10, 100).unwrap()));
        assert!(!ContainerRanges::new(Vec::new()).contains(text::TextRange::empty(0)));
    }

    #[test]
    fn unfinished_pattern_preserves_unknown_and_an_independent_scalar_rejection() {
        let source = r#"{"files":{"owned":{"path":"events","ext":"txt","root":"root"}},"schemas":{"root":{"fields":{"needle":{"value":"'{scalar}{scalar}!'","card":"0..*"},"boolean":{"value":"bool","card":"0..*"}}}}}"#;
        let ir = rules::lower::lower(
            &[(
                "owned.json".to_owned(),
                serde_json::from_str(source).unwrap(),
            )],
            Default::default(),
        )
        .unwrap();
        let schema = ir.schema_by_name("root").unwrap();
        let value_matcher = |name| match ir
            .field(ir.lookup(schema, name, Shape::Scalar).next().unwrap())
            .value
        {
            FieldValue::Scalar(id) => id,
            _ => unreachable!(),
        };
        let pattern = value_matcher("needle");
        let boolean = value_matcher("boolean");
        let state = ScopeState::initial(ScopeValue::Unknown);
        let result = scalar_validation_cancellable::<std::convert::Infallible>(
            &ir,
            pattern,
            &"a".repeat(10_000),
            &state,
            &rules::ir::NoSymbolFacts,
            &mut || Ok(()),
        )
        .unwrap();
        assert_eq!(result.value, Validation::Unknown);
        assert!(
            result
                .coverage
                .limits
                .contains(&AnalysisLimit::PatternSearch)
        );
        assert_eq!(
            scalar_validation(&ir, boolean, "wrong", &state, &rules::ir::NoSymbolFacts),
            Validation::Invalid
        );
        assert_eq!(
            scalar_validation(&ir, pattern, "ab!", &state, &rules::ir::NoSymbolFacts),
            Validation::Valid
        );
        let mut calls = 0;
        let cancelled = scalar_validation_cancellable(
            &ir,
            pattern,
            &"a".repeat(10_000),
            &state,
            &rules::ir::NoSymbolFacts,
            &mut || {
                calls += 1;
                if calls > 20 { Err("cancelled") } else { Ok(()) }
            },
        );
        assert_eq!(cancelled.unwrap_err(), "cancelled");
    }

    #[test]
    fn a_nested_reference_miss_in_uncommitted_facts_is_unknown() {
        struct Pending;
        impl SymbolFacts for Pending {
            fn facts_complete(&self) -> bool {
                false
            }
        }
        let source = r#"{"files":{"owned":{"path":"events","ext":"txt","root":"root"}},"types":{"node":{},"other":{}},"schemas":{"root":{"fields":{"needle":{"value":"'prefix_{ref<node> | ref<other>}'","card":"0..*"}}}}}"#;
        let ir = rules::lower::lower(
            &[(
                "owned.json".to_owned(),
                serde_json::from_str(source).unwrap(),
            )],
            Default::default(),
        )
        .unwrap();
        let schema = ir.schema_by_name("root").unwrap();
        let FieldValue::Scalar(pattern) = ir
            .field(ir.lookup(schema, "needle", Shape::Scalar).next().unwrap())
            .value
        else {
            unreachable!()
        };
        let state = ScopeState::initial(ScopeValue::Unknown);
        assert_eq!(
            scalar_validation(&ir, pattern, "prefix_missing", &state, &Pending),
            Validation::Unknown
        );
        assert_eq!(
            scalar_validation(&ir, pattern, "different_missing", &state, &Pending),
            Validation::Invalid
        );
    }
}

#[cfg(test)]
mod pattern_reference_tests {
    #[test]
    fn source_holes_follow_the_semantic_split_and_ambiguous_splits_are_unresolved() {
        let source = serde_json::json!({
            "types":{"node":{}},"files":{"owned":{"path":"events","ext":"txt","root":"root"}},
            "schemas":{"root":{"fields":{"seed":{"value":"def<node>","card":"0..*"}},
                "patterns":[{"key":"'pair_{ref<node>}_{ref<node>}'","value":"bool","card":"0..*"}]}}
        });
        let ir = rules::lower::lower(
            &[(
                "owned.json".to_owned(),
                serde_json::from_value(source).unwrap(),
            )],
            Default::default(),
        )
        .unwrap();
        let catalog = rules::RuleSet::from_ir_catalog(&ir);
        let lower = |source: &str| {
            crate::lower_shared_with_ir(
                std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
                &text::LogicalPath::parse("events/owned.txt").unwrap(),
                &catalog,
                &ir.game.profile,
                &ir,
            )
        };
        let text = "seed = a_b seed = c pair_a_b_c = yes";
        let hir = lower(text);
        let names = hir
            .references()
            .iter()
            .filter(|r| r.kind.as_ref() == "node")
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["a_b", "c"]);
        for reference in hir.references() {
            assert_eq!(
                &text[reference.range.start() as usize..reference.range.end() as usize],
                reference.name
            );
        }
        let ambiguous = lower("seed = a seed = b_c seed = a_b seed = c pair_a_b_c = yes");
        assert!(
            ambiguous
                .references()
                .iter()
                .all(|r| r.kind.as_ref() != "node")
        );
        assert!(
            ambiguous
                .analysis_coverage()
                .residuals
                .contains(&crate::analysis::ResidualReason::Interpretation)
        );
    }
}
