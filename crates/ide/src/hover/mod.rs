//! Hover pipeline: dispatch from a document position to a structured hover model.
//!
//! Producers live in responsibility modules (`symbol`, `rules`, `template`) and all return
//! [`HoverModel`] values; Markdown rendering is owned by [`render`].

pub(crate) mod card;
mod localisation;
mod render;
mod rules;
mod symbol;
mod template;

pub(crate) use self::render::{HoverModel, code_span};
use crate::resolution::{local_parameter_target, shared_semantic_data};
use crate::support::{contains, input_for_document, word_range};
use crate::types::{CancellationToken, Cancelled, Hover, uncancelled};
use engine::{AnalysisSnapshot, DocumentId};
use text::TextSize;

/// Computes hover information without reading the full contents of another file.
#[must_use]
pub fn hover(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
) -> Option<Hover> {
    uncancelled(hover_with_cancellation(
        snapshot,
        document,
        position,
        &CancellationToken::new(),
    ))
}

/// Computes hover information with cooperative cancellation checkpoints.
pub fn hover_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Hover>, Cancelled> {
    let lang = snapshot.ui_language();
    cancellation.checkpoint()?;
    if let Some(lua) = crate::lua::document(snapshot, document) {
        return lua.hover(position, cancellation);
    }
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(None);
    };
    if let Some((definition, reference)) = local_parameter_target(&input, position) {
        // The owner name lives directly on the HIR definition with the same range; going through
        // A semantic projection here would lower the whole file just to recover one spelling.
        let owner = input.hir.as_deref().and_then(|hir| {
            hir.definitions()
                .iter()
                .find(|candidate| candidate.range == definition.owner_range)
                .map(|candidate| (candidate.kind.clone(), candidate.name.clone()))
        });
        let (owner_kind, owner_name) = owner.as_ref().map_or((None, None), |(kind, name)| {
            (Some(kind.as_ref()), Some(name.as_str()))
        });
        // Presence uses the invocation-form model (activation scoping) when the
        // owning definition resolves with a template, so the definition-site
        // hover agrees with the completion snippet's tabstops.
        let optional = match (owner_kind, owner_name) {
            (Some(kind), Some(name)) => {
                template::parameter_presence_required(snapshot, kind, name, &definition.name)
                    .map(|required| !required)
                    .unwrap_or_else(|| {
                        input.hir.as_deref().is_some_and(|hir| {
                            !hir.parameter_is_required(definition.owner_range, &definition.name)
                        })
                    })
            }
            _ => input.hir.as_deref().is_some_and(|hir| {
                !hir.parameter_is_required(definition.owner_range, &definition.name)
            }),
        };
        let syntax = match reference.kind {
            hir::HirParameterReferenceKind::Substitution => lang.pick("substitution", "替换"),
            hir::HirParameterReferenceKind::KeySubstitution => {
                lang.pick("key substitution", "键替换")
            }
            hir::HirParameterReferenceKind::OpaqueTextSubstitution => {
                lang.pick("opaque text substitution", "原样文本替换")
            }
            hir::HirParameterReferenceKind::Conditional => lang.pick("conditional", "条件"),
        };
        let owner = owner_name.map_or_else(
            || lang.pick("scripted definition", "脚本定义").to_owned(),
            |name| {
                text::localized!(
                    lang,
                    "scripted definition {}",
                    "脚本定义 {}",
                    code_span(name)
                )
            },
        );
        let mut section = text::localized!(
            lang,
            "- Local to {owner}\n- Presence: `{}`\n- Syntax: `{syntax}`",
            "- 仅在{owner}中有效\n- 参数要求：`{}`\n- 语法：`{syntax}`",
            if optional {
                lang.pick("optional", "可选")
            } else {
                lang.pick("required/inferred", "必填或由推断确定")
            },
        );
        let mut coverage = hir::analysis::AnalysisCoverage::default();
        if let Some(owner) = owner_name
            && let Some(contract) = template::template_parameter_contract_lines(
                snapshot,
                owner_kind,
                owner,
                &definition.name,
                cancellation,
            )?
        {
            section.push('\n');
            section.push_str(&contract.value);
            coverage.merge(&contract.coverage);
        }
        let mut model = HoverModel::new(
            snapshot.ui_language(),
            text::localized!(
                lang,
                "### parameter {}",
                "### 参数 {}",
                code_span(&definition.name)
            ),
        );
        model.coverage = coverage;
        model.push_section(section);
        if let (Some(kind), Some(name)) = (owner_kind, owner_name)
            && let Some(note) = snapshot
                .ir()
                .parameter_doc(kind, name, &definition.name, None)
        {
            model.push_documentation(note);
        }
        if let (Some(hir), Some(name)) = (input.hir.as_deref(), owner_name) {
            rules::push_declaration_docs(
                &mut model,
                snapshot.ir(),
                hir,
                definition.owner_range.start(),
                name,
            );
        }
        return Ok(Some(model.into_hover_with_range(reference.name_range)));
    }
    if input.format == parser::FileFormat::Localisation
        && let Some(hover) = localisation::inline_hover(snapshot, &input, position, cancellation)?
    {
        return Ok(Some(hover));
    }
    let documented = input
        .hir
        .as_deref()
        .and_then(|hir| rules::documented_value_at(snapshot.ir(), hir, position));
    let range = documented
        .map(|(range, _)| range)
        .unwrap_or_else(|| word_range(&input.source, position));
    let Some(word) = input
        .source_text(range)
        .map(|word| word.trim_matches('"').to_owned())
    else {
        return Ok(None);
    };
    if word.is_empty() {
        return Ok(None);
    }
    let semantic = shared_semantic_data(snapshot, &input, cancellation)?;
    // A generated binding may share a definition's selection range. Hovering
    // the declaration still describes its owning type and all its bindings.
    if let Some(definition) = semantic.definitions.iter().find(|definition| {
        definition.location.document.as_ref() == Some(document)
            && (contains(definition.selection_range, position)
                || (definition.kind == "event"
                    && definition.location.range.start() == range.start()))
    }) {
        let mut model = symbol::hover_for_symbol(
            snapshot,
            &definition.kind,
            &definition.name,
            Some(crate::resolution::ResolutionDefinition {
                location: definition.location.clone(),
                selection_range: definition.selection_range,
                priority: 0,
            }),
            cancellation,
        )?;
        if let Some(hir) = input.hir.as_deref() {
            rules::push_declaration_docs(&mut model, snapshot.ir(), hir, position, &word);
            if let Some((_, note)) = documented {
                model.push_documentation(note);
            }
            if let Some(scope) = rules::scope_section(lang, snapshot.ir(), hir, position) {
                model.push_section(scope);
            }
        }
        return Ok(Some(model.into_hover_with_range(range)));
    }
    // Bare prerequisite list members may have no semantic reference. Use the
    // already lowered list ranges so hovering a mission file never reparses it.
    if let Some(spec) = input.profile.mission_view.as_ref()
        && crate::mission::is_mission_path(&input.profile, input.path.as_ref())
        && let Some(hir) = input.hir.as_deref()
        && hir.properties().iter().any(|p| {
            p.key.as_ref() == spec.node_fields.required_missions
                && p.path.len() == 3
                && p.value_range.is_some_and(|r| contains(r, position))
        })
        && let Some(member) = hir
            .bare_values()
            .iter()
            .find(|v| contains(v.range, position))
    {
        let model = symbol::hover_for_symbol(
            snapshot,
            &spec.symbol_kind,
            &member.value,
            None,
            cancellation,
        )?;
        return Ok(Some(model.into_hover_with_range(member.range)));
    }
    let mut references = semantic.references.iter().filter(|reference| {
        reference.document.as_ref() == Some(document) && contains(reference.range, position)
    });
    if let Some(first) = references.next() {
        let mut best =
            symbol::hover_for_symbol(snapshot, &first.kind, &first.name, None, cancellation)?;
        if !best.has_localisation_preview {
            for reference in references {
                let hover = symbol::hover_for_symbol(
                    snapshot,
                    &reference.kind,
                    &reference.name,
                    None,
                    cancellation,
                )?;
                if hover.has_localisation_preview {
                    best = hover;
                    break;
                }
            }
        }
        if let Some((_, note)) = documented {
            best.push_documentation(note);
        }
        template::push_argument_doc(&mut best, snapshot, &input, position);
        if let Some(source) =
            rules::query_source_hover(snapshot, &input, position, &word, cancellation)?
        {
            best.push_model(source);
        } else if let Some(scope) = input
            .hir
            .as_deref()
            .and_then(|hir| rules::scope_section(lang, snapshot.ir(), hir, position))
        {
            best.push_section(scope);
        }
        return Ok(Some(best.into_hover_with_range(range)));
    }
    cancellation.checkpoint()?;
    if let Some(mut model) =
        rules::template_consumption_hover(snapshot, &input, position, &word, cancellation)?
    {
        template::push_argument_doc(&mut model, snapshot, &input, position);
        return Ok(Some(model.into_hover_with_range(range)));
    }
    let parameter_hover =
        template::ir_invocation_parameter_hover(snapshot, &input, position, cancellation)?;
    if let Some(model) = parameter_hover {
        return Ok(Some(model.into_hover_with_range(range)));
    }
    if let Some(model) =
        rules::semantic_rule_hover_at(snapshot, &input, position, &word, cancellation)?
    {
        return Ok(Some(model.into_hover_with_range(range)));
    }
    if let Some(model) =
        rules::semantic_value_hover_at(snapshot, &input, position, &word, cancellation)?
    {
        return Ok(Some(model.into_hover_with_range(range)));
    }
    if let Some((range, note)) = documented {
        let mut model =
            HoverModel::new(snapshot.ui_language(), format!("### {}", code_span(&word)));
        model.push_documentation(note);
        if let Some(hir) = input.hir.as_deref()
            && let Some(scope) = rules::scope_section(lang, snapshot.ir(), hir, position)
        {
            model.push_section(scope);
        }
        return Ok(Some(model.into_hover_with_range(range)));
    }

    // Do not manufacture a tooltip for every bare word in a script or comment.  A hover is only
    // useful when the parser/HIR/rules have established a semantic role for the token.
    Ok(None)
}
