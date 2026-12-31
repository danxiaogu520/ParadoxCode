//! Check indexed schema facts and emit diagnostics at the relevant source depth.

use super::{
    TemplateAdvice, TemplateArguments, WorkspaceFacts, asset_category, control_lints, describe,
    diagnostic_description, diagnostic_from_constraint, field_diagnostic, field_provenance,
    form_failure_message, has_value_query, matcher_key_name, matcher_matches_with_context,
    numeric_range_overflow, projected_matchers, scope_allows, scope_expression_allowed, severity,
    spellings, template_argument_diagnostics, unknown_key_context,
};
use crate::support::ParsedInput;
use crate::types::{CancellationToken, Cancelled, Diagnostic, DiagnosticCode, Severity};
use engine::AnalysisSnapshot;
use hir::query::SchemaFactIndex;
use hir::{HirFile, ScopeValue};
use rules::ir::{FieldValue, Matcher, RulesIr, Shape};
use std::collections::BTreeSet;
use text::TextRange;

/// Runs schema-driven diagnostics for one parsed script.
pub(crate) fn diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    cancellation.checkpoint()?;
    let (Some(hir), Some(path)) = (input.hir.as_deref(), input.path.as_ref()) else {
        return Ok(Vec::new());
    };
    let ir = snapshot.ir();
    let Some((_, file_rule)) = ir.file_rule(path) else {
        return Ok(Vec::new());
    };
    if ir.schemas.is_empty() || file_rule.parser != rules::ir::DocumentParser::Script {
        return Ok(Vec::new());
    }

    let mut result = schema_diagnostics(snapshot, hir, cancellation)?;
    if !file_rule.load_warnings.is_empty() {
        result.extend(crate::warnings::check(
            snapshot,
            file_rule,
            path,
            hir,
            cancellation,
        )?);
    }
    Ok(result)
}

fn schema_diagnostics(
    snapshot: &AnalysisSnapshot,
    hir: &HirFile,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    let mut result = schema_diagnostics_at_depth(snapshot, hir, cancellation, 0, false)?;
    result.extend(
        hir::checking::script_token_issues(
            snapshot.ui_language(),
            snapshot.ir(),
            hir.syntax(),
            &mut || cancellation.checkpoint(),
        )?
        .into_iter()
        .map(diagnostic_from_constraint),
    );
    if hir
        .analysis_coverage()
        .limits
        .contains(&hir::analysis::AnalysisLimit::FactStability)
    {
        result.push(Diagnostic::new(
            DiagnosticCode::AnalysisIncomplete,
            Severity::Information,
            TextRange::empty(hir.syntax().root().range().start()),
            hir::analysis::AnalysisLimit::FactStability
                .localized_message(snapshot.ui_language())
                .to_owned(),
        ));
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn append_selector_errors(
    lang: text::UiLanguage,
    ir: &RulesIr,
    failures: impl IntoIterator<Item = (rules::ir::Symbol, rules::query::QueryState)>,
    source_range: impl Fn(&str) -> Option<TextRange>,
    container: TextRange,
    fallback: TextRange,
    seen: &mut BTreeSet<(TextRange, rules::ir::Symbol)>,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    let mut failed = false;
    for (selector, state) in failures {
        failed = true;
        if seen.insert((container, selector)) {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidValue,
                DiagnosticCode::InvalidValue.severity(),
                source_range(ir.strings().resolve(selector)).unwrap_or(fallback),
                hir::checking::query_selector_explanation(lang, ir, selector, state),
            ));
        }
    }
    failed
}

fn insert_equals(lang: text::UiLanguage, key: &str, gap: TextRange, text: &str) -> crate::QuickFix {
    let (range, replacement) = if text.contains(['\n', '\r']) {
        (TextRange::empty(gap.start()), " =")
    } else {
        (gap, " = ")
    };
    crate::QuickFix::suggestion(
        text::localized!(lang, "Insert `=` after `{key}`", "在 `{key}` 后插入 `=`"),
        range,
        replacement.to_owned(),
    )
}

fn schema_diagnostics_at_depth(
    snapshot: &AnalysisSnapshot,
    hir: &HirFile,
    cancellation: &CancellationToken,
    template_depth: usize,
    partial_root: bool,
) -> Result<Vec<Diagnostic>, Cancelled> {
    let lang = snapshot.ui_language();
    let ir = snapshot.ir();
    let facts = WorkspaceFacts { snapshot };
    let schema_index = SchemaFactIndex::new(hir.schema_facts());
    let mut diagnostics = Vec::new();
    let definitions = super::EnclosingRanges::new(hir.definitions(), |d| d.range);
    let template_arguments = TemplateArguments::collect(snapshot, hir, &definitions, cancellation)?;
    let mut blocks = hir
        .schema_facts()
        .iter()
        .map(|_| hir::cardinality::BlockOccurrences::default())
        .collect::<Vec<_>>();
    let mut unbound_keys = BTreeSet::new();
    let mut selector_errors = BTreeSet::new();
    let mut advice = TemplateAdvice::default();
    let properties = hir.properties();
    let query_index = std::cell::LazyCell::new(|| hir::query::PropertyQueryIndex::new(properties));
    let excluded = hir::checking::unresolved_overload_ranges(hir);
    for overload in hir
        .overload_facts()
        .iter()
        .filter(|overload| overload.validation == hir::analysis::Validation::Invalid)
    {
        diagnostics.push(Diagnostic::new(
            DiagnosticCode::InvalidValue,
            Severity::Error,
            overload.range,
            lang.pick(
                "no rule overload accepts this complete block",
                "没有匹配整个代码块的规则",
            )
            .to_owned(),
        ));
    }
    for (property, field_fact) in hir.properties_with_fields() {
        cancellation.checkpoint()?;
        if let Some(issue) = hir::checking::operator_issue(lang, ir, hir, property) {
            let mut diagnostic = diagnostic_from_constraint(issue);
            if property.operator.is_none()
                && let Some(value) = property.value_range
                && let Some(gap) = TextRange::new(property.key_range.end(), value.start())
                && let Some(text) = hir.syntax().text(gap)
            {
                diagnostic = diagnostic.with_fix(insert_equals(lang, &property.key, gap, text));
            }
            diagnostics.push(diagnostic);
            continue;
        }
        let owner_range = (!hir.parameter_references().is_empty())
            .then(|| {
                definitions
                    .containing(property.range)
                    .find(|definition| {
                        crate::semantic::dynamic_definition_type(snapshot, &definition.kind)
                    })
                    .map(|definition| definition.range)
            })
            .flatten();
        let binding_dependent = |range: TextRange| {
            owner_range.is_some_and(|owner| {
                hir.parameter_references_in_range(range)
                    .any(|reference| reference.owner_range == owner)
            })
        };
        if binding_dependent(property.key_range) {
            if let Some(field) = field_fact
                && let Some(parent) =
                    schema_index.at(property.key_range.start(), Some(field.schema))
            {
                unbound_keys.insert((parent.range, parent.schema));
            }
            continue;
        }
        if template_arguments.is_argument(property) {
            continue;
        }
        if excluded.contains(property.key_range) {
            continue;
        }
        let Some(field_fact) = field_fact else {
            continue;
        };
        let Some((slot, parent_schema)) =
            schema_index.at_indexed(property.key_range.start(), Some(field_fact.schema))
        else {
            continue;
        };
        // Most scalar readers never ask for a sibling. Keep the physical
        // container lookup lazy through selector diagnostics as well.
        let context = std::cell::LazyCell::new(|| {
            query_index
                .for_property(property)
                .defer_templates(owner_range.is_some())
        });
        let candidates = &field_fact.fields;
        if candidates.is_empty() {
            // Unrelated exact literals cannot be selectors or match this key.
            // Keep every pattern and every shape for recovery, in the same
            // FieldId order as the complete schema's diagnostic tie-breaks.
            let mut keys = ir
                .lookup_key(field_fact.schema, &property.key)
                .collect::<Vec<_>>();
            keys.sort_unstable();
            keys.dedup();
            let failures = keys.iter().copied().flat_map(|id| {
                hir::checking::query_selector_failures(ir, ir.field(id).key, &facts, &context)
            });
            if append_selector_errors(
                lang,
                ir,
                failures,
                |name| context.source_range(name),
                parent_schema.range,
                property.key_range,
                &mut selector_errors,
                &mut diagnostics,
            ) {
                continue;
            }
            if keys.iter().copied().any(|id| {
                hir::checking::scalar_outcome_with_context(
                    ir,
                    ir.field(id).key,
                    &property.key,
                    &facts,
                    &context,
                )
                .0
                .is_none()
            }) {
                continue;
            }
            let known = keys.iter().copied().find(|id| {
                matcher_matches_with_context(
                    ir,
                    ir.field(*id).key,
                    &property.key,
                    &facts,
                    &parent_schema.state,
                    &context,
                )
            });
            if let Some(id) = known {
                let expected = match ir.shape(id) {
                    Some(Shape::Scalar) => lang.pick("a scalar value", "一个标量值"),
                    Some(Shape::Block) => lang.pick("a block", "一个代码块"),
                    None => lang.pick("the declared value shape", "声明的值类型"),
                };
                diagnostics.push(field_diagnostic(
                    ir,
                    field_fact.schema,
                    id,
                    Diagnostic::new(
                        DiagnosticCode::InvalidValue,
                        severity(ir.field(id).severity),
                        property.value_range.unwrap_or(property.key_range),
                        text::localized!(
                            lang,
                            "`{}` expects {expected}",
                            "`{}` 需要{expected}",
                            property.key
                        ),
                    ),
                ));
            } else if !ir.schema(field_fact.schema).open
                && let Some(query_matcher) = keys
                    .iter()
                    .copied()
                    .map(|field| ir.field(field).key)
                    .find(|matcher| has_value_query(ir, *matcher))
            {
                let expected = projected_matchers(ir, query_matcher, snapshot, &context)
                    .into_iter()
                    .map(|(matcher, _)| diagnostic_description(lang, ir, matcher))
                    .collect::<Vec<_>>()
                    .join(lang.pick(" or ", " 或 "));
                diagnostics.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidValue,
                        DiagnosticCode::InvalidValue.severity(),
                        property.key_range,
                        text::localized!(
                            lang,
                            "invalid branch value `{}`",
                            "无效的分支值 `{}`",
                            property.key
                        ),
                    )
                    .with_expected(if expected.is_empty() {
                        describe(lang, ir, query_matcher)
                    } else {
                        expected
                    }),
                );
            } else if !ir.schema(field_fact.schema).open {
                let expected = ir
                    .schema(field_fact.schema)
                    .exact
                    .is_empty()
                    .then(|| {
                        keys.iter().copied().find_map(|id| {
                            let key = ir.field(id).key;
                            matches!(ir.matcher(key), Matcher::Ref(_) | Matcher::Enum { .. })
                                .then(|| describe(lang, ir, key))
                        })
                    })
                    .flatten();
                let template = keys.iter().find_map(|&id| {
                    let kind = crate::ir::template::template_kind(ir, ir.field(id).key)?;
                    snapshot.rules().dynamic_definition_context(&kind)
                });
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::UnknownKey,
                    DiagnosticCode::UnknownKey.severity(),
                    property.key_range,
                    template
                        .and_then(|current| advice.misplaced_key(snapshot, current, &property.key))
                        .unwrap_or_else(|| {
                            text::localized!(
                                lang,
                                "unknown key `{}`{}{}",
                                "未知的键 `{}`{}{}",
                                property.key,
                                unknown_key_context(lang, &definitions, template, property),
                                expected.map_or(String::new(), |expected| text::localized!(
                                    lang,
                                    "; expected {expected}",
                                    "，应为{expected}"
                                ))
                            )
                        }),
                ));
            }
            continue;
        }
        // A lone field is selected even when its scalar is invalid. Its
        // cancellable validation below supplies both coverage and the verdict.
        let selected = property
            .scalar
            .as_ref()
            .filter(|_| candidates.len() > 1)
            .and_then(|scalar| {
                candidates
                    .iter()
                    .copied()
                    .find(|candidate| match ir.field(*candidate).value {
                        FieldValue::Scalar(matcher) => matcher_matches_with_context(
                            ir,
                            matcher,
                            &scalar.value,
                            &facts,
                            &parent_schema.state,
                            &context,
                        ),
                        _ => false,
                    })
            })
            .unwrap_or(candidates[0]);
        let field = ir.field(selected);
        // Built-in EU4 callbacks are looked up by their exact name, even
        // though the ordinary property matcher is case-insensitive.
        if property.top_level
            && snapshot.rules().game_id() == "eu4"
            && ir.strings().resolve(ir.schema(field_fact.schema).name) == "on_actions_file"
            && property.key.bytes().any(|b| b.is_ascii_uppercase())
        {
            let mut spelling = property.key.to_ascii_lowercase();
            // An enum and a data-driven name can share one scope rule.
            // Preserve a mod's identifier, but still fix known callbacks.
            let dynamic = match ir.matcher(field.key) {
                Matcher::Pattern(_) => true,
                Matcher::Union(ids) => !ids.iter().any(|&id| {
                    matches!(ir.matcher(id), Matcher::Enum { id } if ir.enum_contains(*id, &spelling))
                }),
                _ => false,
            };
            if dynamic
                && spelling.starts_with("on_harmonized_")
                && let Some(suffix) = property.key.get("on_harmonized_".len()..)
            {
                spelling = format!("on_harmonized_{suffix}");
            }
            if spelling != property.key.as_ref() {
                diagnostics.push(Diagnostic::new(
                    DiagnosticCode::UnknownKey,
                    Severity::Warning,
                    property.key_range,
                    text::localized!(lang, "On-action names are case-sensitive. Use {spelling} to bind this callback.", "On-action 名称区分大小写。请使用 {spelling} 绑定此回调。"),
                ).with_fix(crate::QuickFix::suggestion(
                    text::localized!(lang, "Change to {spelling}", "改为 {spelling}"), property.key_range, spelling,
                )));
            }
        }
        let invalid_scalar =
            if let (FieldValue::Scalar(matcher), Some(scalar)) = (field.value, &property.scalar) {
                let checked = hir::checking::scalar_validation_cancellable_with_context(
                    ir,
                    matcher,
                    &scalar.value,
                    &parent_schema.state,
                    &facts,
                    &context,
                    &mut || cancellation.checkpoint(),
                )?;
                if !checked.coverage.is_complete() {
                    diagnostics.push(Diagnostic::new(
                        DiagnosticCode::AnalysisIncomplete,
                        Severity::Information,
                        scalar.range,
                        checked
                            .coverage
                            .localized_limit_description(snapshot.ui_language()),
                    ));
                }
                checked.value == hir::analysis::Validation::Invalid
            } else {
                false
            };
        blocks[slot].record(selected, property);
        if field.deprecated && field.deprecation_diagnostic.unwrap_or(true) {
            let mut diagnostic = Diagnostic::new(
                DiagnosticCode::InvalidValue,
                severity(field.severity),
                property.key_range,
                text::localized!(lang, "`{}` is deprecated", "`{}` 已弃用", property.key),
            );
            diagnostic
                .tags
                .push(crate::types::DiagnosticTag::Deprecated);
            diagnostics.push(diagnostic);
        }
        if let (Some(scope), Some(current)) = (&field.scope, parent_schema.state.current.first())
            && !scope.scopes_in.is_empty()
            && !scope_allows(ir, current, &scope.scopes_in)
        {
            let actual = match current {
                ScopeValue::Known(names) => names
                    .iter()
                    .map(|name| name.as_ref())
                    .collect::<Vec<_>>()
                    .join("/"),
                _ => lang.pick("any", "任意").to_owned(),
            };
            let expected = scope
                .scopes_in
                .iter()
                .map(|scope| format!("`{}`", ir.strings().resolve(*scope)))
                .collect::<Vec<_>>()
                .join(lang.pick(" or ", " 或 "));
            diagnostics.push(
                Diagnostic::new(
                    DiagnosticCode::WrongScope,
                    DiagnosticCode::WrongScope.severity(),
                    property.key_range,
                    text::localized!(
                        lang,
                        "`{}` is not available in scope `{actual}`",
                        "`{}` 在 `{actual}` 作用域中不可用",
                        property.key
                    ),
                )
                .with_expected(expected),
            );
        }
        if matches!(ir.matcher(field.key), Matcher::Link)
            && !scope_expression_allowed(
                ir,
                snapshot,
                &property.key,
                None,
                Some(&parent_schema.state),
            )
        {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::WrongScope,
                DiagnosticCode::WrongScope.severity(),
                property.key_range,
                text::localized!(
                    lang,
                    "`{}` is not valid in this scope",
                    "`{}` 在此作用域中无效",
                    property.key
                ),
            ));
        }
        if let Some(scalar) = &property.scalar
            && !binding_dependent(scalar.range)
            && let Some((range, message)) = hir::checking::scalar_reader_warning(
                lang,
                ir,
                rules::ir::ScalarRead::occurrence(selected, &scalar.value, scalar.range),
                &parent_schema.state,
                &facts,
                &context,
            )
        {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidValue,
                Severity::Warning,
                range,
                message,
            ));
        }
        if let (FieldValue::Scalar(matcher), Some(scalar)) = (field.value, property.scalar.as_ref())
            && !binding_dependent(scalar.range)
            && invalid_scalar
        {
            let failures = hir::checking::query_selector_failures(ir, matcher, &facts, &context);
            if append_selector_errors(
                lang,
                ir,
                failures,
                |name| context.source_range(name),
                parent_schema.range,
                scalar.range,
                &mut selector_errors,
                &mut diagnostics,
            ) {
                continue;
            }
            let wrong_scope = hir::checking::matcher_has_scope(ir, matcher)
                && hir::is_ir_scope_link(ir, &scalar.value);
            let texture = asset_category(ir, matcher);
            let mut diagnostic = Diagnostic::new(
                if wrong_scope {
                    DiagnosticCode::WrongScope
                } else if texture.is_some() {
                    DiagnosticCode::UnknownTexturePath
                } else {
                    DiagnosticCode::InvalidValue
                },
                if wrong_scope {
                    DiagnosticCode::WrongScope.severity()
                } else {
                    severity(field.severity)
                },
                scalar.range,
                if let Some(category) = texture {
                    let path = ir.game.profile.asset_path(category, &scalar.value);
                    let kind = if category.eq_ignore_ascii_case("gfx") {
                        lang.pick("texture", "贴图")
                    } else {
                        category
                    };
                    text::localized!(
                        lang,
                        "{kind} file `{path}` not found in any mod, game, or DLC pack root",
                        "在模组、游戏和 DLC 根目录中均未找到{kind}文件 `{path}`"
                    )
                } else {
                    text::localized!(
                        lang,
                        "invalid value `{}` for `{}`",
                        "`{1}` 的值 `{0}` 无效",
                        scalar.value,
                        property.key
                    )
                },
            );
            if texture.is_none() {
                diagnostic = diagnostic.with_expected(diagnostic_description(lang, ir, matcher));
            }
            if matches!(ir.matcher(matcher), Matcher::Enum { .. }) {
                let names = spellings(ir, matcher, snapshot, "");
                if let Some(candidate) =
                    crate::suggest::best_suggestion(&scalar.value, names.iter().map(String::as_str))
                {
                    diagnostic
                        .message
                        .push_str(&crate::messages::did_you_mean(lang, Some(candidate)));
                    diagnostic = diagnostic.with_fix(crate::QuickFix::suggestion(
                        text::localized!(
                            lang,
                            "Did you mean '{candidate}'?",
                            "是否改为“{candidate}”？"
                        ),
                        scalar.range,
                        format!("\"{}\"", parser::encode_quoted_script_text(candidate)),
                    ));
                }
            }
            diagnostics.push(diagnostic);
        }
    }
    for (slot, fact) in schema_index.blocks() {
        if excluded.contains(fact.range) {
            continue;
        }
        cancellation.checkpoint()?;
        let schema = ir.schema(fact.schema);
        // A substituted key can satisfy a required field or pattern only after
        // binding. Keep this deferral local to its immediate enclosing schema.
        let partial = unbound_keys.contains(&(fact.range, fact.schema))
            || (partial_root
                && fact.range.start() == 0
                && fact.range.end() as usize == hir.syntax().source().len());
        let occurrences = &blocks[slot];
        let owner_range = || {
            query_index
                .owner(fact.range)
                .map_or(TextRange::empty(fact.range.start()), |owner| {
                    owner.key_range
                })
        };
        let context =
            std::cell::LazyCell::new(|| query_index.in_container(fact.range).defer_templates(true));
        let execution = std::cell::LazyCell::new(|| {
            schema.reader.as_ref()?;
            let owner = query_index.owner(fact.range)?;
            if hir.has_parameter_conditional_in(fact.range)
                || hir.syntax().errors().iter().any(|error| {
                    fact.range.start() <= error.range.start()
                        && error.range.start() <= fact.range.end()
                })
            {
                return None;
            }
            hir::reader::read_block(ir, fact.schema, &owner.key, &context, &facts)
        });
        if !partial
            && matches!(
                schema.reader.as_deref(),
                Some(rules::reader::BlockReader::BaseValue {
                    fixed_point: Some(_),
                    ..
                })
            )
            && let Some(
                read @ hir::reader::BlockRead::BaseValue {
                    input,
                    adjustment: Some(_),
                    ..
                },
            ) = *execution
            && let Some(rules::ir::ScalarOrigin::Explicit {
                range: Some(range), ..
            }) = input.origin
            && let Some(message) = crate::reader::summary(lang, ir, read)
        {
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidValue,
                Severity::Warning,
                range,
                message,
            ));
        }
        if !partial
            && !schema.forms.is_empty()
            && ir.match_forms(&schema.forms, |id| occurrences.count(id), &*context)
                == rules::ir::FormMatch::Mismatch
        {
            let mut diagnostic = Diagnostic::new(
                DiagnosticCode::Cardinality,
                DiagnosticCode::Cardinality.severity(),
                owner_range(),
                form_failure_message(lang, ir, &schema.forms),
            );
            if let Some(read) = *execution
                && let Some(note) = crate::reader::summary(lang, ir, read)
            {
                diagnostic.notes.push(note);
            }
            diagnostics.push(diagnostic);
        }
        for issue in occurrences.violations(ir, fact.schema, &fact.state, partial) {
            let field = ir.field(issue.field);
            let (range, message) = if let Some((name, anchor)) = issue.excess {
                let max = issue.maximum.expect("excess has a finite maximum");
                let times = if max == 1 { "time" } else { "times" };
                (
                    anchor,
                    text::localized!(
                        lang,
                        "`{name}` may occur at most {max} {times}",
                        "`{name}` 最多可出现 {max} 次"
                    ),
                )
            } else {
                let name = matcher_key_name(lang, ir, field.key);
                let min = issue.minimum;
                let message = if min == 1 {
                    text::localized!(
                        lang,
                        "this block is missing required key `{name}`",
                        "此代码块缺少必填键 `{name}`"
                    )
                } else {
                    text::localized!(
                        lang,
                        "`{name}` must occur at least {min} times",
                        "`{name}` 至少要出现 {min} 次"
                    )
                };
                (owner_range(), message)
            };
            let mut diagnostic = Diagnostic::new(
                DiagnosticCode::Cardinality,
                severity(field.severity),
                range,
                message,
            );
            if issue.maximum.is_some_and(|max| issue.count > max)
                && let Some(repeat) = field.repeat
                && !partial
                && !hir.has_parameter_conditional_in(fact.range)
                && let rules::query::SiblingValue::Scalar(value) =
                    ir.effective_scalar(issue.field, &*context, &facts)
            {
                let order = match repeat {
                    rules::source::RepeatPolicy::First => lang.pick("first", "第一次"),
                    rules::source::RepeatPolicy::Last => lang.pick("last", "最后一次"),
                };
                let key = matcher_key_name(lang, ir, field.key);
                let selected = crate::hover::code_span(&format!("{key} = {value}"));
                diagnostic.notes.push(text::localized!(
                    lang,
                    "The game reads the {order} assignment, {selected}.",
                    "游戏采用{order}赋值 {selected}。"
                ));
            }
            diagnostics.push(field_diagnostic(ir, fact.schema, issue.field, diagnostic));
        }
    }
    // Keep the original token adjacency for missing-operator repairs.
    let mut values = hir.values_with_assignment().peekable();
    while let Some((value, assignment)) = values.next() {
        cancellation.checkpoint()?;
        if assignment.is_some() {
            continue;
        }
        let Some(fact) = schema_index.at(value.range.start(), None) else {
            continue;
        };
        if !query_index.is_direct_item(fact.range, value.range) {
            continue;
        }
        let schema = ir.schema(fact.schema);
        let Some(matcher) = schema.items else {
            if schema.open
                || value.value.contains('$')
                || hir.parameter_conditionals().iter().any(|guard| {
                    guard.range.start() <= value.range.start()
                        && value.range.end() <= guard.range.end()
                })
                || excluded.contains(value.range)
            {
                continue;
            }
            // Offer a single repair only for a known key followed on the
            // same line by a compatible value. Leave list syntax alone.
            if !value.quoted
                && let Some((next, _)) = values.peek()
                && !next.value.contains('$')
                && let Some(gap) = TextRange::new(value.range.end(), next.range.start())
                && let Some(text) = hir.syntax().text(gap)
                && !text.is_empty()
                && text.bytes().all(|b| matches!(b, b' ' | b'\t'))
                && query_index.is_direct_item(fact.range, next.range)
                && ir
                    .lookup_exact(fact.schema, &value.value, Shape::Scalar)
                    .any(|id| {
                        let FieldValue::Scalar(matcher) = ir.field(id).value else {
                            return false;
                        };
                        matcher_matches_with_context(
                            ir,
                            matcher,
                            &next.value,
                            &facts,
                            &fact.state,
                            &query_index.in_container(fact.range),
                        )
                    })
            {
                diagnostics.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidValue,
                        Severity::Error,
                        value.range,
                        text::localized!(
                            lang,
                            "missing `=` after `{}`",
                            "`{}` 后缺少 `=`",
                            value.value
                        ),
                    )
                    .with_fix(insert_equals(lang, &value.value, gap, text)),
                );
                values.next();
                continue;
            }
            diagnostics.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidValue,
                    Severity::Error,
                    value.range,
                    text::localized!(
                        lang,
                        "unexpected unkeyed value `{}`",
                        "此处不应出现无键值 `{}`",
                        value.value
                    ),
                )
                .with_expected(
                    lang.pick(
                        "an assignment such as `key = value`",
                        "形如 `key = value` 的赋值语句",
                    )
                    .to_owned(),
                ),
            );
            continue;
        };
        let context = std::cell::LazyCell::new(|| query_index.in_container(fact.range));
        if !matcher_matches_with_context(ir, matcher, &value.value, &facts, &fact.state, &context) {
            let failures = hir::checking::query_selector_failures(ir, matcher, &facts, &context);
            if append_selector_errors(
                lang,
                ir,
                failures,
                |name| context.source_range(name),
                fact.range,
                value.range,
                &mut selector_errors,
                &mut diagnostics,
            ) {
                continue;
            }
            let overflow = numeric_range_overflow(ir, matcher, &value.value);
            diagnostics.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidValue,
                    if overflow {
                        Severity::Warning
                    } else {
                        DiagnosticCode::InvalidValue.severity()
                    },
                    value.range,
                    if overflow {
                        text::localized!(
                            lang,
                            "value `{}` is out of range",
                            "值 `{}` 超出范围",
                            value.value
                        )
                    } else {
                        text::localized!(
                            lang,
                            "value `{}` is not valid here",
                            "值 `{}` 在此处无效",
                            value.value
                        )
                    },
                )
                .with_expected(diagnostic_description(lang, ir, matcher)),
            );
        }
    }
    diagnostics.extend(control_lints(lang, ir, hir, &facts, cancellation)?);
    if template_depth < 8 {
        diagnostics.extend(template_argument_diagnostics(
            snapshot,
            hir,
            template_arguments,
            cancellation,
            template_depth,
        )?);
    } else {
        diagnostics.push(Diagnostic::new(
            DiagnosticCode::AnalysisIncomplete,
            Severity::Information,
            hir.syntax().root().range(),
            lang.pick(
                "Template consumption exceeded the analysis depth limit",
                "模板展开超出了分析深度限制",
            )
            .to_owned(),
        ));
    }
    let owners = std::cell::LazyCell::new(|| super::EnclosingRanges::new(properties, |p| p.range));
    for diagnostic in &mut diagnostics {
        if diagnostic.provenance.is_some() || diagnostic.code == DiagnosticCode::UnknownKey {
            continue;
        }
        let owner = owners
            .containing(diagnostic.range)
            .min_by_key(|property| property.range.len());
        if let Some(fact) = owner.and_then(|property| hir.field_fact_at(property.key_range))
            && let Some(id) = fact.fields.first()
        {
            diagnostic.provenance = field_provenance(ir, fact.schema, *id);
        }
    }
    Ok(diagnostics)
}

#[cfg(test)]
mod tests;
