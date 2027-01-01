//! Suggest visible commands, respecting the current language and receiver.
use super::NameCommand;
use crate::suggest::best_spelling;
use crate::support::ascii_case_cmp;
use hir::localisation::Vocabulary;

pub(crate) struct Commands<'a> {
    pub words: Vocabulary<'a>,
    pub scripted: &'a [String],
    pub generated: &'a [NameCommand],
    pub language: &'a str,
    pub receiver: Option<&'a str>,
}

#[derive(Default)]
pub(crate) struct Advice<'a> {
    pub replacement: Option<&'a str>,
    pub translated: bool,
    pub case_choices: Option<Vec<String>>,
}

impl<'a> Commands<'a> {
    pub fn has_script(&self, name: &str) -> bool {
        self.scripted
            .binary_search_by(|candidate| {
                ascii_case_cmp(candidate, name).then_with(|| candidate.as_str().cmp(name))
            })
            .is_ok()
    }

    pub fn translated(&self, name: &str) -> Option<&'a NameCommand> {
        self.generated
            .iter()
            .find(|c| c.name == name && c.applies(self.language))
    }

    fn accepts(&self, cmd: &NameCommand) -> bool {
        self.words
            .name_commands
            .get(&cmd.family)
            .is_some_and(|f| f.accepts(self.receiver))
    }

    /// Call only for a command that did not resolve on this receiver.
    pub fn advice(&self, name: &str, fuzzy: bool) -> Advice<'a> {
        // Translate a foreign spelling by symbol identity. Distinct estates may
        // share a display name, in which case a replacement would be speculative.
        let mut foreign = self.generated.iter().filter(|c| c.name == name);
        if let Some(source) = foreign.next() {
            let replacement = if foreign.all(|c| c.family == source.family && c.key == source.key)
                && self.accepts(source)
            {
                self.generated
                    .iter()
                    .find(|c| {
                        c.family == source.family && c.key == source.key && c.applies(self.language)
                    })
                    .map(|c| c.name.as_str())
            } else {
                None
            };
            return Advice {
                replacement,
                translated: true,
                case_choices: None,
            };
        }
        let candidates = || {
            self.words
                .commands
                .entries()
                .filter(|c| c.accepts(self.receiver))
                .map(|c| c.name)
                .chain(
                    self.generated
                        .iter()
                        .filter(|c| c.applies(self.language) && self.accepts(c))
                        .map(|c| c.name.as_str()),
                )
                .chain(self.scripted.iter().map(String::as_str))
        };
        if fuzzy {
            let same_case_fold = || candidates().filter(|c| c.eq_ignore_ascii_case(name));
            let mut variants = same_case_fold();
            if let Some(first) = variants.next() {
                let replacement = if variants.all(|s| s == first) {
                    Some(first)
                } else {
                    best_spelling(name, same_case_fold())
                };
                let choices = if replacement.is_none() {
                    same_case_fold().take(4).map(str::to_owned).collect()
                } else {
                    Vec::new()
                };
                return Advice {
                    replacement,
                    translated: false,
                    case_choices: Some(choices),
                };
            }
            return Advice {
                replacement: best_spelling(name, candidates()),
                ..Default::default()
            };
        }
        Advice::default()
    }
}

/// Shared presentation for hover and diagnostics.
pub(crate) fn advice_reason(
    lang: text::UiLanguage,
    translated: bool,
    choices: Option<&[String]>,
) -> Option<String> {
    if translated {
        return Some(
            lang.pick(
                "This command is generated from the translated name in the current language.",
                "此命令由当前语言下的译名生成。",
            )
            .to_owned(),
        );
    }
    let choices = choices?;
    if choices.is_empty() {
        return Some(
            lang.pick(
                "Text command names are case-sensitive.",
                "文本命令名区分大小写。",
            )
            .into(),
        );
    }
    let choices = choices
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(text::localized!(
        lang,
        "Check the capitalisation against {choices}.",
        "请对照 {choices} 检查大小写。"
    ))
}
