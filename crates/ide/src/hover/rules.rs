//! Semantic-rule hovers: property keys, scalar values, documentation, and provenance hints.

use super::render::{HoverModel, code_span};
use crate::support::{ParsedInput, contains};
use crate::types::{CancellationToken, Cancelled};
use engine::AnalysisSnapshot;
use rules::ir::{FieldId, FieldValue, Matcher, MatcherId, RefTarget, RulesIr, ValueType};
use std::collections::{BTreeMap, BTreeSet};
use text::TextSize;

/// Projects only actual Template script consumptions into ordinary rule hover.
pub(crate) fn template_consumption_hover(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    _word: &str,
    cancellation: &CancellationToken,
) -> Result<Option<HoverModel>, Cancelled> {
    let lang = snapshot.ui_language();
    let Some(projection) =
        crate::ir::template::consumption_at(snapshot, input, position, cancellation)?
    else {
        return Ok(None);
    };
    let mut models = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for point in &projection.positions {
        let word_range =
            crate::support::word_range(&projection.body.rendered.text, point.generated);
        let word = projection
            .body
            .hir
            .syntax()
            .text(word_range)
            .unwrap_or_default();
        let mut contexts = projection
            .body
            .hir
            .schema_facts()
            .iter()
            .filter(|context| contains(context.range, point.generated))
            .collect::<Vec<_>>();
        let shortest = contexts.iter().map(|context| context.range.len()).min();
        contexts.retain(|context| Some(context.range.len()) == shortest);
        for context in contexts {
            let parsed = std::sync::Arc::new(projection.body.hir.syntax().clone());
            let hir = hir::lower_ir_schema_in_range(
                parsed.clone(),
                snapshot.ir(),
                context.schema,
                context.subtypes.clone(),
                context.state.clone(),
                &crate::ir::semantic::WorkspaceFacts { snapshot },
                context.range,
            );
            let mut fragment = input.clone();
            fragment.source = parsed.source_handle();
            fragment.parsed = crate::support::ParsedContent::Text(parsed);
            fragment.hir = Some(std::sync::Arc::new(hir));
            let mut model = ir_field_hover(
                snapshot,
                &fragment,
                point.generated,
                word,
                true,
                cancellation,
            )?;
            if model.is_none() {
                model = ir_field_hover(
                    snapshot,
                    &fragment,
                    point.generated,
                    word,
                    false,
                    cancellation,
                )?;
            }
            if let Some(mut model) = model {
                model.coverage.merge(&projection.body.coverage);
                if seen.insert(model.render()) {
                    models.push(model);
                }
            }
        }
    }
    if models.len() == 1 {
        let mut model = models.pop().expect("one model");
        model.push_section(text::localized!(
            lang,
            "- Consumed through Template parameter `{}`",
            "- 通过模板参数 `{}` 使用",
            projection.parameter
        ));
        return Ok(Some(model));
    }
    if models.is_empty() {
        return Ok(None);
    }
    let mut model = HoverModel::new(
        snapshot.ui_language(),
        text::localized!(
            lang,
            "### Template consumption `{}`",
            "### 模板中的用法 `{}`",
            projection.parameter
        ),
    );
    model.coverage = projection.body.coverage.clone();
    for item in models {
        model.push_model(item);
    }
    Ok(Some(model))
}

/// Resolve the whole scalar before splitting the cursor into words. Display
/// names can contain spaces and script selectors can contain several colons.
/// This also preserves value notes if a symbol supplies the main hover.
pub(super) fn documented_value_at<'a>(
    ir: &'a RulesIr,
    hir: &hir::HirFile,
    position: TextSize,
) -> Option<(text::TextRange, &'a str)> {
    let properties = hir.properties();
    let end = properties.partition_point(|p| p.key_range.start() <= position);
    if let Some(property) = properties[..end].last()
        && let Some(scalar) = property.scalar.as_ref()
        && contains(scalar.range, position)
    {
        let fact = hir.field_fact_at(property.key_range)?;
        return fact.fields.iter().find_map(|id| {
            crate::ir::semantic::value_documentation(ir, ir.field(*id), &scalar.value)
                .map(|doc| (scalar.range, doc))
        });
    }

    // List entries have no property of their own. The enclosing schema may
    // also contain unknown child blocks, which must not inherit its item type.
    let values = hir.bare_values();
    let end = values.partition_point(|v| v.range.start() <= position);
    let scalar = values[..end]
        .last()
        .filter(|v| contains(v.range, position))?;
    let block = hir.schema_at(position)?;
    let matcher = ir.schema(block.schema).items?;
    let doc = ir.member_doc(matcher, &scalar.value)?;
    hir::query::PropertyQueryIndex::new(properties)
        .is_direct_item(block.range, scalar.range)
        .then_some((scalar.range, doc))
}

/// Keep the symbol's title, preview and navigation. Only use a matched key
/// at the cursor, never the surrounding block of an ID or a name value.
pub(super) fn push_declaration_docs(
    model: &mut HoverModel,
    ir: &RulesIr,
    hir: &hir::HirFile,
    position: TextSize,
    word: &str,
) {
    let Some(fact) = hir
        .field_facts()
        .iter()
        .find(|fact| contains(fact.range, position))
    else {
        return;
    };
    for id in &fact.fields {
        let field = ir.field(*id);
        if let Some(doc) = ir.member_doc(field.key, word) {
            model.push_documentation(doc);
        }
        if let Some(doc) = field.doc {
            model.push_documentation(ir.strings().resolve(doc));
        }
    }
}

pub(crate) fn semantic_rule_hover_at(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    word: &str,
    cancellation: &CancellationToken,
) -> Result<Option<HoverModel>, Cancelled> {
    ir_field_hover(snapshot, input, position, word, true, cancellation)
}

pub(crate) fn semantic_value_hover_at(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    word: &str,
    cancellation: &CancellationToken,
) -> Result<Option<HoverModel>, Cancelled> {
    ir_field_hover(snapshot, input, position, word, false, cancellation)
}

/// Keeps rule-query source documentation alongside the symbol reached through it.
pub(crate) fn query_source_hover(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    word: &str,
    cancellation: &CancellationToken,
) -> Result<Option<HoverModel>, Cancelled> {
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let Some(property) = hir
        .properties()
        .iter()
        .filter(|property| contains(property.range, position))
        .min_by_key(|property| property.range.len())
    else {
        return Ok(None);
    };
    let Some(fact) = hir.field_fact_at(property.key_range) else {
        return Ok(None);
    };
    let key = contains(property.key_range, position);
    let context = hir::query::PropertyQueryContext::for_property(hir.properties(), property);
    let spelling = if key {
        property.key.as_ref()
    } else {
        property
            .scalar
            .as_ref()
            .map_or(word, |scalar| scalar.value.as_ref())
    };
    let ir = snapshot.ir();
    let projected = fact.fields.iter().any(|id| {
        let field = ir.field(*id);
        let matcher = if key {
            Some(field.key)
        } else {
            match field.value {
                rules::ir::FieldValue::Scalar(matcher) => Some(matcher),
                _ => None,
            }
        };
        matcher.is_some_and(|matcher| {
            crate::ir::semantic::projected_source(ir, matcher, spelling, snapshot, &context)
                .is_some()
        })
    });
    if projected {
        ir_field_hover(snapshot, input, position, word, key, cancellation)
    } else {
        Ok(None)
    }
}

/// Shows the resolved game-relative path and any extension fallback.
fn texture_resolution_section(snapshot: &AnalysisSnapshot, value: &str) -> String {
    let lang = snapshot.ui_language();
    match snapshot.resolve_texture_path(value) {
        Some(resolution) => {
            let path = code_span(&resolution.logical_path);
            if resolution.extension_fallback {
                text::localized!(
                    lang,
                    "- resolved: {} → {path} (extension fallback)",
                    "- 解析结果：{} → {path}（使用备用扩展名）",
                    code_span(value)
                )
            } else {
                text::localized!(lang, "- resolved: {path}", "- 解析结果：{path}")
            }
        }
        None => lang
            .pick(
                "- resolved: not found in any mod, game, or DLC pack root",
                "- 解析结果：在模组、游戏和 DLC 根目录中均未找到",
            )
            .to_owned(),
    }
}

fn ir_field_hover(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    word: &str,
    key: bool,
    cancellation: &CancellationToken,
) -> Result<Option<HoverModel>, Cancelled> {
    let lang = snapshot.ui_language();
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let fact = if key {
        // Quoted-script key facts already carry ranges mapped into the
        // containing document, even though the outer property list is flat.
        hir.field_facts()
            .iter()
            .find(|fact| contains(fact.range, position))
    } else {
        hir.properties()
            .iter()
            .find(|property| {
                property
                    .scalar
                    .as_ref()
                    .is_some_and(|scalar| contains(scalar.range, position))
            })
            .and_then(|property| hir.field_fact_at(property.key_range))
    };
    let ir = snapshot.ir();
    let Some(fact) = fact.filter(|f| !f.fields.is_empty()) else {
        if key
            && let Some(context) = hir.schema_at(position)
            && let Some(doc) = ir.unmatched_key_doc(context.schema, word)
            && hir
                .properties()
                .iter()
                .any(|p| contains(p.key_range, position) && p.key.as_ref() == word)
        {
            let mut model =
                HoverModel::new(snapshot.ui_language(), format!("### {}", code_span(word)));
            model.push_documentation(doc);
            return Ok(Some(model));
        }
        return Ok(None);
    };
    let property_key = if key {
        word
    } else {
        hir.properties()
            .iter()
            .find(|property| {
                property
                    .scalar
                    .as_ref()
                    .is_some_and(|scalar| contains(scalar.range, position))
            })
            .map_or(word, |property| property.key.as_ref())
    };
    let is_exact = |id: &FieldId| {
        matches!(ir.matcher(ir.field(*id).key), Matcher::Literal(value)
            if ir.strings().resolve(*value).eq_ignore_ascii_case(property_key))
    };
    let exact_fields = ir
        .lookup(
            fact.schema,
            property_key,
            ir.shape(fact.fields[0]).unwrap_or(rules::ir::Shape::Scalar),
        )
        .filter(is_exact)
        .collect::<rules::ir::FieldIds>();
    let fields = if exact_fields.is_empty() {
        &fact.fields
    } else {
        &exact_fields
    };
    let schema_name = ir.strings().resolve(ir.schema(fact.schema).name);
    let mut model = HoverModel::new(
        lang,
        format!(
            "### {}{} {}",
            game::rule_context_heading(lang, schema_name),
            if key {
                ""
            } else {
                lang.pick(" value", "的值")
            },
            code_span(word)
        ),
    );
    let states = hir
        .schema_facts()
        .iter()
        .filter(|parent| parent.schema == fact.schema && contains(parent.range, fact.range.start()))
        .collect::<Vec<_>>();
    let shortest = states.iter().map(|entry| entry.range.len()).min();
    let mut states = states
        .into_iter()
        .filter(|entry| Some(entry.range.len()) == shortest);
    let state = states
        .next()
        .map(|entry| &entry.state)
        .filter(|state| states.all(|entry| &entry.state == *state));
    let current = state.and_then(|state| state.current.first());
    let scope_name = |value: &hir::ScopeValue| match value {
        hir::ScopeValue::Known(scopes) => scopes
            .iter()
            .map(|value| value.as_ref())
            .collect::<Vec<_>>()
            .join(lang.pick(" or ", " 或 ")),
        hir::ScopeValue::Unknown => lang.pick("any", "任意").into(),
        hir::ScopeValue::Invalid => lang.pick("invalid", "无效").into(),
    };
    let applicable_fields = fields
        .iter()
        .copied()
        .filter(|id| {
            current.is_none_or(|current| {
                ir.field(*id).scope.as_ref().is_none_or(|scope| {
                    scope.scopes_in.is_empty()
                        || crate::ir::semantic::scope_allows(ir, current, &scope.scopes_in)
                })
            })
        })
        .collect::<Vec<_>>();
    let mut documents = Vec::new();
    let mut display_keys = BTreeSet::new();
    for id in fields {
        cancellation.checkpoint()?;
        let field = ir.field(*id);
        display_keys.extend(ir.field_localisation_keys(*id, key, word));
        if let Some(doc) = field.doc {
            documents.push(ir.strings.resolve(doc));
        }
        if field.deprecated {
            model.push_section(lang.pick("Deprecated", "已弃用").to_owned());
        }
        let query_matcher = if key {
            Some(field.key)
        } else {
            match field.value {
                FieldValue::Scalar(matcher) => Some(matcher),
                _ => None,
            }
        };
        if let Some(property) = hir
            .properties()
            .iter()
            .find(|property| property.key_range == fact.range)
        {
            let query_context =
                hir::query::PropertyQueryContext::for_property(hir.properties(), property)
                    .defer_templates(
                        hir.parameter_references()
                            .iter()
                            .any(|reference| contains(reference.owner_range, position)),
                    );
            if key
                && fields.len() == 1
                && let FieldValue::Block(child) = field.value
                && let Some(range) = property.value_range
                && !hir.has_parameter_conditional_in(range)
                && !hir
                    .syntax()
                    .errors()
                    .iter()
                    .any(|error| contains(range, error.range.start()))
            {
                // These are initial values of omitted fields, not execution results.
                let block = std::cell::LazyCell::new(|| {
                    hir::query::PropertyQueryContext::in_container(hir.properties(), range)
                        .defer_templates(true)
                });
                let repeated = std::cell::LazyCell::new(|| {
                    query_context.repeated_block_inputs(hir, &property.key, *id)
                });
                let execution = ir.schema(child).reader.as_deref().and_then(|reader| {
                    let inputs = match reader {
                        rules::reader::BlockReader::BaseValue { .. } => repeated.as_ref()?,
                        _ => &*block,
                    };
                    hir::reader::read_block(
                        ir,
                        child,
                        &property.key,
                        inputs,
                        &crate::ir::queries::SnapshotSymbolFacts { snapshot },
                    )
                });
                if let Some(summary) =
                    execution.and_then(|read| crate::reader::hover_summary(lang, ir, read))
                {
                    model.push_section(summary);
                }
                let mut defaults = Vec::new();
                for (name, ids) in &ir.schema(child).exact {
                    let [id] = ids.as_ref() else { continue };
                    if ir.field(*id).default.is_none()
                        || hir::reader::BlockRead::hides_default(execution, ir, child, *id)
                    {
                        continue;
                    }
                    let read = ir.read_scalar(
                        *id,
                        &*block,
                        &crate::ir::queries::SnapshotSymbolFacts { snapshot },
                    );
                    if let (
                        Some(rules::ir::ScalarOrigin::Default(_)),
                        rules::query::SiblingValue::Scalar(value),
                    ) = (read.origin, read.value)
                    {
                        defaults.push(code_span(&format!(
                            "{} = {value}",
                            ir.strings().resolve(*name)
                        )));
                    }
                }
                if !defaults.is_empty() {
                    defaults.sort();
                    model.push_section(text::localized!(
                        lang,
                        "Omitted field defaults: {}",
                        "省略字段的默认值：{}",
                        defaults.join(", ")
                    ));
                }
            }
            let spelling = if key {
                property.key.as_ref()
            } else {
                property
                    .scalar
                    .as_ref()
                    .map_or(word, |scalar| scalar.value.as_ref())
            };
            if let Some(source) = query_matcher.and_then(|matcher| {
                crate::ir::semantic::projected_source(
                    ir,
                    matcher,
                    spelling,
                    snapshot,
                    &query_context,
                )
            }) {
                let source_field = ir.field(source);
                if let Some(doc) = source_field.doc {
                    documents.push(ir.strings.resolve(doc));
                }
            }
        }
        let member = if key {
            ir.member_doc(field.key, word)
        } else {
            crate::ir::semantic::value_documentation(ir, field, word)
        };
        if let Some(doc) = member {
            model.push_documentation(doc);
        }
        if !key
            && let FieldValue::Scalar(matcher) = field.value
            && let Matcher::Path(category) = ir.matcher(matcher)
        {
            let value = hir
                .properties()
                .iter()
                .filter_map(|property| property.scalar.as_ref())
                .find(|scalar| contains(scalar.range, position))
                .map_or(word, |scalar| scalar.value.as_ref());
            let category = category.map_or("", |id| ir.strings().resolve(id));
            model.push_section(texture_resolution_section(
                snapshot,
                &ir.game.profile.asset_path(category, value),
            ));
        }
    }
    let mut problem = None;
    if let Some(current) = current
        && applicable_fields.is_empty()
    {
        let required = fields
            .iter()
            .filter_map(|id| ir.field(*id).scope.as_ref())
            .flat_map(|scope| scope.scopes_in.iter())
            .map(|scope| ir.strings().resolve(*scope))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(code_span)
            .collect::<Vec<_>>()
            .join(lang.pick(" or ", " 或 "));
        problem = Some(text::localized!(
            lang,
            "**Invalid scope.** {} requires {required}. Current scope is {}.",
            "**作用域无效。** {} 需要 {required}，当前作用域为 {}。",
            code_span(property_key),
            code_span(&scope_name(current)),
        ));
    } else if !key
        && let Some(scalar) = hir
            .properties()
            .iter()
            .filter_map(|property| property.scalar.as_ref())
            .find(|scalar| contains(scalar.range, position))
        && !applicable_fields
            .iter()
            .any(|id| match ir.field(*id).value {
                FieldValue::Scalar(matcher) => match state {
                    Some(state) => crate::ir::semantic::matcher_matches_with_state(
                        snapshot,
                        ir,
                        matcher,
                        &scalar.value,
                        &crate::ir::queries::SnapshotSymbolFacts { snapshot },
                        state,
                    ),
                    None => crate::ir::semantic::matcher_matches_in_snapshot(
                        snapshot,
                        ir,
                        matcher,
                        &scalar.value,
                        &crate::ir::queries::SnapshotSymbolFacts { snapshot },
                    ),
                },
                _ => true,
            })
    {
        let expected = applicable_fields
            .iter()
            .filter_map(|id| match ir.field(*id).value {
                FieldValue::Scalar(matcher) => Some(crate::ir::semantic::describe(
                    snapshot.ui_language(),
                    ir,
                    matcher,
                )),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(lang.pick(" or ", " 或 "));
        problem = Some(text::localized!(
            lang,
            "**Invalid value.** {} must be {expected}.",
            "**值无效。** {} 必须为{expected}。",
            code_span(&scalar.value),
        ));
    }
    let key_fields = key.then(|| {
        ir.lookup_key(fact.schema, property_key)
            .filter(is_exact)
            .collect::<Vec<_>>()
    });
    let displayed_fields = match key_fields.as_deref() {
        Some(exact) if !exact.is_empty() => exact,
        _ if key || applicable_fields.is_empty() => fields,
        _ => &applicable_fields,
    };
    model.sections.insert(
        0,
        value_scope_table(snapshot.ui_language(), ir, displayed_fields),
    );
    if let Some(problem) = problem {
        model.sections.insert(0, problem);
    }
    let mut rows = Vec::new();
    for (label, key) in display_keys {
        let previews =
            crate::localisation::localisation_previews_for_name(snapshot, &key, cancellation)?;
        rows.extend(crate::localisation::preview_rows(
            label.map(str::to_owned),
            &key,
            &previews,
            false,
        ));
    }
    model.push_localisation(&rows);
    documents.sort();
    documents.dedup();
    for document in documents {
        model.push_documentation(document);
    }
    if let Some(scope) = scope_section(lang, ir, hir, position) {
        model.push_section(scope);
    }
    Ok(Some(model))
}

fn value_scope_table(lang: text::UiLanguage, ir: &RulesIr, fields: &[FieldId]) -> String {
    // Collect every scope for each value before grouping rows. Shared alternatives
    // then appear once without granting a scope access to the other alternatives.
    let mut scopes_by_value = BTreeMap::<String, Option<BTreeSet<&str>>>::new();
    for id in fields {
        let field = ir.field(*id);
        let scopes = field
            .scope
            .iter()
            .flat_map(|scope| scope.scopes_in.iter())
            .map(|scope| ir.strings().resolve(*scope))
            .collect::<Vec<_>>();
        let unrestricted = scopes.is_empty() || scopes.contains(&"any");
        let mut add_value = |value| {
            let allowed = scopes_by_value
                .entry(value)
                .or_insert_with(|| Some(BTreeSet::new()));
            if unrestricted {
                *allowed = None;
            } else if let Some(allowed) = allowed {
                allowed.extend(scopes.iter().copied());
            }
        };
        if !field.value_types.is_empty() {
            for value_type in &field.value_types {
                add_value(match *value_type {
                    ValueType::Alias(name) => code_span(ir.strings().resolve(name)),
                    ValueType::Matcher(matcher) => value_label(lang, ir, matcher),
                });
            }
            continue;
        }
        match field.value {
            FieldValue::Scalar(matcher) => match ir.matcher(matcher) {
                Matcher::Union(alternatives) => {
                    for alternative in alternatives {
                        add_value(value_label(lang, ir, *alternative));
                    }
                }
                _ => add_value(value_label(lang, ir, matcher)),
            },
            FieldValue::Block(_) | FieldValue::SelfBlock => {
                add_value(lang.pick("script block", "脚本块").into())
            }
        }
    }

    let mut values_by_scope = BTreeMap::<_, Vec<_>>::new();
    for (value, scopes) in scopes_by_value {
        values_by_scope.entry(scopes).or_default().push(value);
    }
    let mut lines = vec![
        lang.pick(
            "| Valid scopes | Allowed values |",
            "| 有效作用域 | 允许的值 |",
        )
        .to_owned(),
        "| --- | --- |".to_owned(),
    ];
    for (scopes, values) in values_by_scope {
        let scopes = scopes.map_or_else(
            || lang.pick("Any", "任意").to_owned(),
            |scopes| {
                scopes
                    .into_iter()
                    .map(code_span)
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        );
        let values = values.join(" · ");
        lines.push(format!(
            "| {} | {} |",
            table_cell(&scopes),
            table_cell(&values)
        ));
    }
    lines.join("\n")
}

fn value_label(lang: text::UiLanguage, ir: &RulesIr, matcher: MatcherId) -> String {
    match ir.matcher(matcher) {
        Matcher::Bool => lang.pick("`yes` or `no`", "`yes` 或 `no`").to_owned(),
        Matcher::Ref(RefTarget::Type {
            type_id,
            subtype: None,
            ..
        }) => code_span(ir.strings().resolve(ir.type_info(*type_id).name)),
        _ => {
            let label = crate::ir::semantic::describe(lang, ir, matcher);
            label
                .strip_prefix("an ")
                .or_else(|| label.strip_prefix("a "))
                .map(str::to_owned)
                .unwrap_or(label)
        }
    }
}

fn table_cell(text: &str) -> String {
    text.replace(['\r', '\n'], " ").replace('|', "\\|")
}

/// Show only register types shared by every applicable scope at this position.
pub(crate) fn scope_section(
    lang: text::UiLanguage,
    ir: &rules::ir::RulesIr,
    hir: &hir::HirFile,
    position: TextSize,
) -> Option<String> {
    let body = hir.properties().iter().find_map(|property| {
        (property.scalar.is_none() && contains(property.key_range, position))
            .then_some(property.value_range)
            .flatten()
    });
    let mut scopes = body.map_or_else(Vec::new, |body| {
        hir.schema_facts()
            .iter()
            .filter(|fact| fact.range == body)
            .collect()
    });
    let title = if scopes.is_empty() {
        scopes = hir
            .schema_facts()
            .iter()
            .filter(|fact| contains(fact.range, position))
            .collect();
        let shortest = scopes.iter().map(|fact| fact.range.len()).min()?;
        scopes.retain(|fact| fact.range.len() == shortest);
        lang.pick("Scope", "作用域")
    } else {
        lang.pick("Scope inside this block", "此代码块内的作用域")
    };
    let known_register =
        |state: &hir::ScopeState, name| match hir::ir_scope_register_value(ir, state, name) {
            Some(hir::ScopeValue::Known(types))
                if types.len() == 1 && types[0].as_ref() != "any" =>
            {
                Some(types[0].clone())
            }
            _ => None,
        };
    let first = &scopes.first()?.state;
    let mut rows = Vec::new();
    for name in ["ROOT", "FROM", "THIS", "PREV", "PREV_PREV"] {
        if let Some(scope) = known_register(first, name)
            && scopes
                .iter()
                .skip(1)
                .all(|fact| known_register(&fact.state, name).as_ref() == Some(&scope))
        {
            let scope = table_cell(&code_span(&scope));
            rows.push(format!("| `{name}` | {scope} |"));
        }
    }
    (!rows.is_empty()).then(|| {
        text::localized!(
            lang,
            "#### {title}\n\n| Register | Scope |\n| --- | --- |\n{}",
            "#### {title}\n\n| 寄存器 | 作用域 |\n| --- | --- |\n{}",
            rows.join("\n")
        )
    })
}
