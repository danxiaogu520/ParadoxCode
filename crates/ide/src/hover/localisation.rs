//! Hover exactly the segment under the pointer, never the entire dotted chain.
use super::{HoverModel, code_span, symbol};
use crate::localisation::content::{
    Commands, colour_doc, colours, cursor, document_language, entries_from, member, name_commands,
};
use crate::localisation::scripted_localisation_names_cached_with_cancellation;
use crate::support::{ParsedContent, ParsedInput, contains};
use crate::types::{CancellationToken, Cancelled, Hover};
use engine::AnalysisSnapshot;
use hir::localisation::Vocabulary;
use parser::localisation_text::Kind;
use text::TextSize;

pub(super) fn inline_hover(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<Hover>, Cancelled> {
    let lang = snapshot.ui_language();
    let Some(slot) = cursor(input, position) else {
        return Ok(header_hover(snapshot, input, position));
    };
    let name = slot.part.text;
    if name.is_empty() {
        return Ok(None);
    }
    let words = Vocabulary::new(snapshot.ir());
    let mut range = slot.part.range;
    let symbol = |kind| {
        if kind == "defined_text" {
            let language = document_language(snapshot, input, position);
            symbol::hover_for_symbol_in_language(
                snapshot,
                kind,
                name,
                None,
                &language,
                cancellation,
            )
        } else {
            symbol::hover_for_symbol(snapshot, kind, name, None, cancellation)
        }
    };
    let mut model = HoverModel::new(snapshot.ui_language(), format!("### {}", code_span(name)));
    match slot.fragment.kind {
        Kind::Parameter => {
            range = slot.fragment.range;
            if member(snapshot, "localisation", name) {
                model = symbol("localisation")?;
            } else if member(snapshot, "defined_text", name) {
                model = symbol("defined_text")?;
            } else {
                model.push_section(lang.pick("Localisation variable placeholder, filled in by the calling context or the game engine.", "本地化变量占位符，由调用上下文或游戏引擎填充。").to_owned());
            }
        }
        Kind::Colour => {
            range = slot.fragment.range;
            if let Some(note) = colour_doc(snapshot, name) {
                model.push_documentation(note);
            }
            model.title = format!("### {}", code_span(&format!("§{name}")));
            model.push_section(
                if name == "!" {
                    lang.pick("Restore the previous text colour.", "恢复先前的文字颜色。")
                } else if colours(snapshot).any(|c| c == name) {
                    lang.pick(
                        "Set the text colour until the matching `§!`.",
                        "设置文字颜色，直到遇到对应的 `§!`。",
                    )
                } else {
                    lang.pick(
                        "Colour code outside the default palette.",
                        "此颜色代码不在默认调色板中。",
                    )
                }
                .to_owned(),
            );
        }
        Kind::Flag if slot.fragment.closed => model = symbol("country_tag")?,
        Kind::Flag => return Ok(None),
        Kind::Dynamic => {
            let receiver = slot.previous.and_then(|s| words.receiver(s, name));
            let command = words.command(name).filter(|_| slot.next.is_none());
            let scripted = slot.next.is_none()
                && !command.is_some_and(|c| c.accepts(receiver))
                && member(snapshot, "defined_text", name);
            if scripted {
                model = symbol("defined_text")?;
                model.push_section(lang.pick("Scripted localisation. The displayed text depends on the matching branches at runtime.", "脚本本地化。显示的文本由运行时匹配的分支决定。").to_owned());
            } else if let Some(rule) = command.or_else(|| words.scopes.get(name)) {
                let (kind, label) = if command.is_some() {
                    (
                        lang.pick("Text command", "文本命令"),
                        lang.pick("Accepted scopes", "适用作用域"),
                    )
                } else {
                    (lang.pick("Scope", "作用域"), lang.pick("Result", "结果"))
                };
                model.title = format!("### {kind} {}", code_span(rule.name));
                if let Some(doc) = rule.doc {
                    model.push_section(game::rule_documentation(lang, doc).to_owned());
                }
                let mut details = format!(
                    "{label} · {}",
                    rule.scopes().map(code_span).collect::<Vec<_>>().join(" / ")
                );
                if command.is_none() && rule.inputs().next().is_some() {
                    details.push_str(&text::localized!(
                        lang,
                        "  \nAccepted scopes · {}",
                        "  \n适用作用域 · {}",
                        rule.inputs().map(code_span).collect::<Vec<_>>().join(" / ")
                    ));
                }
                if let Some(receiver) = receiver {
                    details.push_str(&text::localized!(
                        lang,
                        "  \nCurrent scope · {}",
                        "  \n当前作用域 · {}",
                        code_span(receiver)
                    ));
                }
                model.push_section(details);
            } else if let Some(next) = slot.next {
                let kind = crate::localisation::content::binding_kind(
                    snapshot,
                    words.link_kind(name, next),
                    name,
                );
                if member(snapshot, kind, name) {
                    model = symbol(kind)?;
                } else {
                    model.push_section(text::localized!(
                        lang,
                        "Runtime scope · {}",
                        "运行时作用域 · {}",
                        code_span(kind)
                    ));
                }
            } else {
                let language = document_language(snapshot, input, position);
                let generated = name_commands(snapshot, cancellation)?;
                if let Some(command) = generated
                    .iter()
                    .find(|c| c.name == name && c.applies(&language))
                {
                    model.title = text::localized!(
                        lang,
                        "### Text command {}",
                        "### 文本命令 {}",
                        code_span(name)
                    );
                    if let Some(doc) = words.name_commands.get(&command.family).and_then(|f| f.doc)
                    {
                        model.push_section(game::rule_documentation(lang, doc).to_owned());
                    }
                    model.push_section(format!("{} · {}", command.family, code_span(&command.key)));
                } else if slot.previous.is_some() || name.starts_with("Get") {
                    if let Some(note) = snapshot.ir().symbol_doc("defined_text", name) {
                        model.push_documentation(note);
                    }
                    model.push_section(
                        lang.pick(
                            "No matching text command or visible `defined_text` in this context.",
                            "当前上下文没有匹配的文本命令或可见的 `defined_text`。",
                        )
                        .to_owned(),
                    );
                    let names = scripted_localisation_names_cached_with_cancellation(
                        snapshot,
                        cancellation,
                    )?;
                    let advice = Commands {
                        words,
                        scripted: &names,
                        generated: &generated,
                        language: &language,
                        receiver,
                    }
                    .advice(name, slot.fragment.closed && name.len() <= 128);
                    if let Some(target) = advice.replacement {
                        model.push_section(text::localized!(
                            lang,
                            "Did you mean {}?",
                            "你想输入的是 {} 吗？",
                            code_span(target)
                        ));
                    }
                    if let Some(reason) = crate::localisation::content::advice_reason(
                        lang,
                        advice.translated,
                        advice.case_choices.as_deref(),
                    ) {
                        model.push_section(reason);
                    }
                } else {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(model.into_hover_with_range(range)))
}

/// The parser identifies a language header even when the editor has already
/// removed the disk encoding marker. Show authoring guidance without inferring
/// an encoding diagnostic from the contents of an open buffer.
fn header_hover(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
) -> Option<Hover> {
    let ParsedContent::Text(parsed) = &input.parsed;
    let entry = entries_from(parsed, position).next()?;
    if entry.kind() != parser::CstKind::LanguageHeader {
        return None;
    }
    let range = entry
        .children()
        .find(|child| child.kind() == parser::CstKind::LocalisationKey)?
        .range();
    if !contains(range, position) {
        return None;
    }
    let ir = snapshot.ir();
    let (_, file) = ir.file_rule(input.path.as_ref()?)?;
    let rules::ir::RootRule::Schema(schema) = &file.root else {
        return None;
    };
    let field = ir
        .lookup_exact(*schema, "header", rules::ir::Shape::Scalar)
        .next()?;
    let mut model = HoverModel::new(
        snapshot.ui_language(),
        format!("### {}", code_span(parsed.text(range)?)),
    );
    model.push_documentation(ir.strings().resolve(ir.field(field).doc?));
    Some(model.into_hover_with_range(range))
}
