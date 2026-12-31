//! Check executable fragments only. Prose, runtime placeholders and caller-provided
//! targets have no closed vocabulary. Never diagnose them as missing static symbols.
use super::DiagnosticCollector;
use crate::localisation::content::{Commands, name_commands};
use crate::localisation::scripted_localisation_names_cached_with_cancellation;
use crate::messages::did_you_mean;
use crate::support::{ParsedContent, ParsedInput};
use crate::types::{
    CancellationToken, Cancelled, Diagnostic, DiagnosticCertainty, DiagnosticCode, QuickFix,
};
use engine::AnalysisSnapshot;
use hir::localisation::Vocabulary;
use parser::localisation_text::{Kind, fragments};
use text::TextRange;

pub(super) fn diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    let lang = snapshot.ui_language();
    let ParsedContent::Text(parsed) = &input.parsed;
    let words = Vocabulary::new(snapshot.ir());
    let mut names = None;
    let mut generated = None;
    let fallback = crate::resolution::localisation_language(input.path.as_ref());
    let mut language = fallback
        .as_deref()
        .unwrap_or_else(|| snapshot.localisation_preview_language());
    let mut report = DiagnosticCollector::new(
        parsed
            .errors()
            .iter()
            .filter(|e| e.kind == parser::SyntaxErrorKind::UnterminatedLocalisationString)
            .map(|error| super::diagnostic_from_syntax(lang, error))
            .collect(),
    );
    let mut suggestions_left = 128;
    for entry in parsed.root().children() {
        cancellation.checkpoint()?;
        if entry.kind() == parser::CstKind::LanguageHeader
            && let Some(header) = entry
                .children()
                .find(|n| n.kind() == parser::CstKind::LocalisationKey)
                .and_then(|n| parsed.text(n.range()))
        {
            language = header.strip_prefix("l_").unwrap_or(header);
        }
        for fragment in fragments(parsed, entry).filter(|f| f.kind == Kind::Dynamic) {
            cancellation.checkpoint()?;
            let body = fragment.body.text;
            // Bare brackets are also used for labels and numbers in ordinary translations.
            let mut parts = fragment.parts().peekable();
            let mut previous = None;
            let Some(last) = fragment.parts().last() else {
                continue;
            };
            let command = words.command(last.text);
            if !body.contains('.')
                && command.is_none()
                && !body.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("Get"))
                && words.scopes.get(body).is_none()
            {
                continue;
            }
            let malformed = DiagnosticCode::MalformedLocalisationExpression;
            if !fragment.closed {
                let mut d = Diagnostic::new(
                    malformed,
                    malformed.severity(),
                    fragment.range,
                    lang.pick(
                        "Missing closing `]` in localisation expression",
                        "本地化表达式缺少结束符 `]`",
                    )
                    .to_owned(),
                );
                if command.is_some() {
                    d = d.with_fix(QuickFix::replace(
                        lang.pick("Close localisation expression", "补全本地化表达式")
                            .to_owned(),
                        fragment.range,
                        format!("[{body}]"),
                    ));
                }
                report.push(d);
                continue;
            }
            let mut broken = false;
            while let Some(part) = parts.next() {
                if part.text.is_empty() {
                    let at = part.range.start();
                    let span = if at == fragment.body.range.start() {
                        TextRange::new(at, at.saturating_add(1))
                    } else {
                        TextRange::new(at.saturating_sub(1), at)
                    }
                    .unwrap_or(fragment.range);
                    report.push(Diagnostic::new(
                        malformed,
                        malformed.severity(),
                        span,
                        lang.pick(
                            "Expected a scope or command between delimiters",
                            "分隔符之间应填写作用域或命令",
                        )
                        .to_owned(),
                    ));
                    broken = true;
                    break;
                }
                if parts.peek().is_some() {
                    if words.command(part.text).is_some() && words.scopes.get(part.text).is_none() {
                        report.push(Diagnostic::new(
                            malformed,
                            malformed.severity(),
                            part.range,
                            text::localized!(
                                lang,
                                "Text command `{}` must end the expression",
                                "文本命令 `{}` 必须位于表达式末尾",
                                part.text
                            ),
                        ));
                        broken = true;
                        break;
                    }
                    if let Some(link) = words.scopes.get(part.text)
                        && let Some(receiver) =
                            previous.and_then(|name| words.receiver(name, part.text))
                        && !link.link_accepts(Some(receiver))
                    {
                        report.push(scope_mismatch(
                            lang,
                            part.range,
                            link.name,
                            link.inputs(),
                            receiver,
                        ));
                        broken = true;
                        break;
                    }
                    previous = Some(part.text);
                }
            }
            if broken {
                continue;
            }
            let receiver = previous.and_then(|name| words.receiver(name, last.text));
            if command.is_some_and(|cmd| cmd.accepts(receiver)) {
                continue;
            }
            if names.is_none() {
                names = Some(scripted_localisation_names_cached_with_cancellation(
                    snapshot,
                    cancellation,
                )?);
            }
            if generated.is_none() {
                generated = Some(name_commands(snapshot, cancellation)?);
            }
            let commands = Commands {
                words,
                scripted: names.as_deref().map(Vec::as_slice).unwrap_or_default(),
                generated: generated.as_deref().map(Vec::as_slice).unwrap_or_default(),
                language,
                receiver,
            };
            // Native lookup is per receiver. A name native to a different
            // object can still resolve through the scripted text table here.
            if commands.has_script(last.text) {
                continue;
            }
            if let Some(c) = commands.translated(last.text) {
                if let Some(scope) = receiver
                    && let Some(family) = words.name_commands.get(&c.family)
                    && !family.accepts(receiver)
                {
                    report.push(scope_mismatch(
                        lang,
                        last.range,
                        last.text,
                        family.scopes(),
                        scope,
                    ));
                }
                continue;
            }
            if let (Some(command), Some(scope)) = (command, receiver) {
                report.push(scope_mismatch(
                    lang,
                    last.range,
                    command.name,
                    command.scopes(),
                    scope,
                ));
                continue;
            }
            if words.scopes.get(last.text).is_some() {
                report.push(Diagnostic::new(
                    malformed,
                    malformed.severity(),
                    last.range,
                    text::localized!(
                        lang,
                        "Expected a text command after scope `{}`",
                        "作用域 `{}` 后需要文本命令",
                        last.text
                    ),
                ));
                continue;
            }
            let fuzzy = suggestions_left > 0 && last.text.len() <= 128;
            if fuzzy {
                suggestions_left -= 1;
            }
            let advice = commands.advice(lang, last.text, fuzzy);
            let suggestion = advice.replacement;
            let mut message = text::localized!(
                lang,
                "Unknown localisation command `{}`{}",
                "未知的本地化命令 `{}`{}",
                last.text,
                did_you_mean(lang, suggestion)
            );
            if let Some(reason) = advice.reason {
                message.push_str(if suggestion.is_some() {
                    lang.pick(" ", "")
                } else {
                    lang.pick(". ", "。")
                });
                message.push_str(&reason);
            }
            let code = DiagnosticCode::UnknownLocalisationCommand;
            let mut d = Diagnostic::new(code, code.severity(), last.range, message)
                .with_certainty(DiagnosticCertainty::Contextual);
            if let Some(candidate) = suggestion {
                d = d.with_fix(QuickFix::replace(
                    text::localized!(lang, "Replace with `{candidate}`", "替换为 `{candidate}`"),
                    last.range,
                    candidate.to_owned(),
                ));
            }
            report.push(d);
        }
    }
    Ok(report.finish())
}

fn scope_mismatch<'a>(
    lang: text::UiLanguage,
    range: TextRange,
    name: &str,
    expected: impl Iterator<Item = &'a str>,
    actual: &str,
) -> Diagnostic {
    let code = DiagnosticCode::LocalisationScopeMismatch;
    Diagnostic::new(
        code,
        code.severity(),
        range,
        text::localized!(
            lang,
            "`{name}` expects {} scope, found `{actual}`",
            "`{name}` 需要 {} 作用域，当前为 `{actual}`",
            expected.collect::<Vec<_>>().join(lang.pick(" or ", " 或 "))
        ),
    )
    .with_certainty(DiagnosticCertainty::Contextual)
}
