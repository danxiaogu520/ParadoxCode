//! Complete only a parsed inline slot. Never replace a neighbouring scope, delimiter or comment.
use crate::localisation::content::{
    Cursor, colour_doc, colours, cursor, document_language, name_commands,
};
use crate::localisation::scripted_localisation_names_cached_with_cancellation;
use crate::semantic::workspace_member_names_cached;
use crate::support::{ParsedInput, ascii_case_cmp};
use crate::types::{
    CancellationToken, Cancelled, CompletionItem, CompletionKind, CompletionResult,
};
use engine::AnalysisSnapshot;
use hir::localisation::Vocabulary;
use parser::localisation_text::Kind;
use text::TextSize;

pub(super) fn complete(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<CompletionResult, Cancelled> {
    let lang = snapshot.ui_language();
    let mut result = CompletionResult {
        revision: snapshot.revision(),
        coverage: Default::default(),
        items: Vec::new(),
    };
    let Some(slot) = cursor(input, position) else {
        return Ok(result);
    };
    let Some(prefix) = slot
        .part
        .text
        .get(..position.saturating_sub(slot.part.range.start()) as usize)
        .filter(|_| position >= slot.part.range.start())
    else {
        return Ok(result);
    };
    let mut list = Proposals {
        lang,
        ir: snapshot.ir(),
        slot: &slot,
        prefix,
        result: &mut result,
    };
    match slot.fragment.kind {
        Kind::Dynamic => {
            let words = Vocabulary::new(snapshot.ir());
            let receiver = slot
                .previous
                .and_then(|name| words.receiver(name, slot.part.text));
            if slot.next.is_none() {
                for command in words.commands.entries() {
                    if command.accepts(receiver) && list.matches(command.name) {
                        list.push(
                            command.name,
                            CompletionKind::Command,
                            1,
                            text::localized!(
                                lang,
                                "Text command · {}",
                                "文本命令 · {}",
                                command.scopes().collect::<Vec<_>>().join(" / ")
                            ),
                            command.doc,
                        );
                    }
                }
            }
            for scope in words.scopes.entries() {
                if scope.link_accepts(receiver) && list.matches(scope.name) {
                    list.push(
                        scope.name,
                        CompletionKind::Scope,
                        if slot.previous.is_none() { 0 } else { 2 },
                        text::localized!(
                            lang,
                            "Scope → {}",
                            "作用域 → {}",
                            scope.scopes().next().unwrap_or("any")
                        ),
                        scope.doc,
                    );
                }
            }
            if slot.next.is_none() {
                let language = document_language(snapshot, input, position);
                for command in name_commands(snapshot, cancellation)?.iter() {
                    if list.matches(&command.name)
                        && command.applies(&language)
                        && let Some(family) = words.name_commands.get(&command.family)
                        && family.accepts(receiver)
                    {
                        list.push(
                            &command.name,
                            CompletionKind::Command,
                            1,
                            format!("{} · {}", command.family, command.key),
                            family.doc,
                        );
                    }
                }
                list.names(
                    &scripted_localisation_names_cached_with_cancellation(snapshot, cancellation)?,
                    CompletionKind::DynamicDefinition,
                    3,
                    lang.pick(
                        "Scripted localisation · defined_text",
                        "脚本本地化 · defined_text",
                    ),
                    cancellation,
                )?;
            }
            // Vars can follow a country or province. A saved target or country tag
            // can also supply the initial scope, including in unsaved scripts.
            for (kind, detail) in [
                ("variable", lang.pick("Variable", "变量")),
                (
                    "event_target",
                    lang.pick("Saved event target", "已保存的事件目标"),
                ),
                (
                    "global_event_target",
                    lang.pick("Global event target", "全局事件目标"),
                ),
                ("country_tag", lang.pick("Country tag", "国家标签")),
                ("province_id", lang.pick("Province ID", "省份 ID")),
            ] {
                if kind != "variable" && slot.previous.is_some() {
                    continue;
                }
                if kind == "province_id"
                    && !prefix.as_bytes().first().is_some_and(u8::is_ascii_digit)
                {
                    continue;
                }
                if prefix.is_empty() && list.result.items.len() >= LIMIT {
                    break;
                }
                list.names(
                    &workspace_member_names_cached(snapshot, kind),
                    CompletionKind::Scope,
                    4,
                    detail,
                    cancellation,
                )?;
            }
        }
        Kind::Parameter => {
            list.names(
                &workspace_member_names_cached(snapshot, "localisation"),
                CompletionKind::Localisation,
                0,
                lang.pick("Localisation key", "本地化键"),
                cancellation,
            )?;
        }
        Kind::Colour => {
            for name in colours(snapshot) {
                if name.starts_with(prefix) {
                    list.push(
                        name,
                        CompletionKind::EnumMember,
                        0,
                        if name == "!" {
                            lang.pick("Restore previous colour", "恢复先前的颜色")
                        } else {
                            lang.pick("Text colour", "文字颜色")
                        }
                        .to_owned(),
                        colour_doc(snapshot, name),
                    );
                }
            }
        }
        Kind::Flag => {
            list.names(
                &workspace_member_names_cached(snapshot, "country_tag"),
                CompletionKind::Symbol,
                0,
                lang.pick("Country flag", "国家旗帜"),
                cancellation,
            )?;
        }
    }
    result.items.sort_by(|a, b| {
        a.sort_score
            .cmp(&b.sort_score)
            .then_with(|| ascii_case_cmp(&a.label, &b.label))
    });
    let mut seen = std::collections::HashSet::new();
    result.items.retain(|item| seen.insert(item.label.clone()));
    Ok(result)
}

// Bound each prefix window before allocating DTOs, even on the first keystroke in a large mod.
const LIMIT: usize = 512;
struct Proposals<'a> {
    lang: text::UiLanguage,
    ir: &'a rules::ir::RulesIr,
    slot: &'a Cursor<'a>,
    prefix: &'a str,
    result: &'a mut CompletionResult,
}

impl Proposals<'_> {
    fn matches(&self, name: &str) -> bool {
        name.get(..self.prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(self.prefix))
    }

    fn names(
        &mut self,
        names: &[String],
        kind: CompletionKind,
        score: u32,
        detail: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancellation.checkpoint()?;
        let start = names.partition_point(|name| ascii_case_cmp(name, self.prefix).is_lt());
        for name in &names[start..] {
            if !self.matches(name) {
                break;
            }
            if self.result.items.len() >= LIMIT {
                self.result
                    .coverage
                    .limits
                    .insert(hir::analysis::AnalysisLimit::Output);
                break;
            }
            let doc = match kind {
                CompletionKind::DynamicDefinition => self.ir.symbol_doc("defined_text", name),
                CompletionKind::Localisation => self.ir.symbol_doc("localisation", name),
                _ => None,
            };
            self.push(name, kind, score, detail.to_owned(), doc);
        }
        Ok(())
    }

    fn push(
        &mut self,
        name: &str,
        kind: CompletionKind,
        score: u32,
        detail: String,
        doc: Option<&str>,
    ) {
        let fragment = self.slot.fragment;
        let suffix = match fragment.kind {
            Kind::Dynamic if self.slot.next.is_some() => "",
            Kind::Dynamic if kind == CompletionKind::Scope => ".",
            Kind::Dynamic if !fragment.closed => "]",
            Kind::Parameter
                if !fragment.closed && fragment.body.range.end() == fragment.range.end() =>
            {
                "$"
            }
            _ => "",
        };
        self.result.items.push(CompletionItem {
            label: name.to_owned(),
            kind,
            detail,
            documentation: doc.map(|note| game::rule_documentation(self.lang, note).to_owned()),
            replacement_range: self.slot.part.range,
            insert_text: format!("{name}{suffix}"),
            sort_score: score,
            deprecated: false,
            is_snippet: false,
            template_evidence: None,
            resolve_data: None,
        });
    }
}
