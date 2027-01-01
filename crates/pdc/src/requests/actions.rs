//! Code actions and explicit, whole-document safe fixes use the same findings
//! and rule overrides as publication.
use super::SnapshotRequestContext;
use crate::INVALID_PARAMS;
use crate::protocol::{
    RpcError, cancelled_error, filter_diagnostics, filtered_diagnostic_values, range_to_lsp,
    typed_params,
};
use crate::text::lsp_range_to_text_range;
use engine::DocumentId;
use ide::{FixApplicability, FixInput};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse, Command,
    TextEdit, WorkspaceEdit,
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) const FIX_ALL: CodeActionKind = CodeActionKind::new("source.fixAll.paradoxcode");

fn requested(only: &[CodeActionKind], candidate: &CodeActionKind) -> bool {
    only.iter().any(|kind| {
        kind.as_str().is_empty()
            || kind == candidate
            || candidate
                .as_str()
                .strip_prefix(kind.as_str())
                .is_some_and(|s| s.starts_with('.'))
    })
}

pub(crate) fn input_data(input: &FixInput) -> Value {
    match input {
        FixInput::Condition => json!({"kind":"condition"}),
        FixInput::Localisation { key, language } => {
            json!({"kind":"localisation","key":key,"language":language})
        }
    }
}

impl SnapshotRequestContext {
    pub(super) fn code_action(
        &self,
        params: Option<&Value>,
    ) -> Result<CodeActionResponse, RpcError> {
        self.ensure_active()?;
        let params = typed_params::<CodeActionParams>(params, "code action")?;
        let only = params.context.only.as_deref();
        let single = only.is_none_or(|kinds| requested(kinds, &CodeActionKind::QUICKFIX));
        // Do not offer a source action on every caret movement.
        let batch = only.is_some_and(|kinds| requested(kinds, &FIX_ALL));
        if !single && !batch {
            return Ok(Vec::new());
        }
        let uri = params.text_document.uri;
        let id = DocumentId::new(uri.as_str());
        let lang = self.snapshot.ui_language();
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                lang.pick("document is not open", "文档尚未打开"),
            )
        })?;
        let lines = document.line_index();
        let source = document.text();
        let range = lsp_range_to_text_range(&params.range, lines, source)?;
        let diagnostics =
            ide::diagnostics_with_cancellation(&self.snapshot, &id, &self.cancellation)
                .map_err(cancelled_error)?;
        let diagnostics = filter_diagnostics(diagnostics, &self.diagnostic_rules);
        let mut actions = Vec::new();
        let edit = |range, new_text| TextEdit {
            range: range_to_lsp(lines, source, range),
            new_text,
        };
        let workspace = |edits| WorkspaceEdit::new(HashMap::from([(uri.clone(), edits)]));
        if batch {
            let edits = ide::safe_fixes(&diagnostics)
                .into_iter()
                .map(|fix| edit(fix.range, fix.new_text.clone()))
                .collect::<Vec<_>>();
            if !edits.is_empty() {
                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: lang
                        .pick(
                            "Fix all safe problems in this file",
                            "修复当前文件中所有可安全修复的问题",
                        )
                        .into(),
                    kind: Some(FIX_ALL),
                    data: Some(json!({"applicability":"safe","editCount":edits.len()})),
                    edit: Some(workspace(edits)),
                    ..Default::default()
                }));
            }
        }
        if single {
            for item in
                ide::quick_fixes_for_diagnostics(diagnostics, Some(range), &self.cancellation)
                    .map_err(cancelled_error)?
            {
                self.ensure_active()?;
                let fix = item.fix;
                let mut action = CodeAction {
                    kind: Some(CodeActionKind::QUICKFIX),
                    title: fix.title,
                    data: Some(json!({"applicability":fix.applicability.as_str()})),
                    diagnostics: Some(filtered_diagnostic_values(
                        vec![item.diagnostic],
                        Some(&self.snapshot),
                        lines,
                        source,
                        &self.diagnostic_rules,
                    )),
                    is_preferred: fix.preferred.then_some(true),
                    ..Default::default()
                };
                match fix.applicability {
                    FixApplicability::RequiresInput(input) => {
                        let Some(version) = document.version() else {
                            continue;
                        };
                        let mut payload = input_data(&input);
                        if let FixInput::Localisation { .. } = input {
                            let Some(path) = document.path() else {
                                continue;
                            };
                            let Some(root) = self
                                .snapshot
                                .source_roots()
                                .iter()
                                .filter(|root| path.starts_with(root.path.as_path()))
                                .max_by_key(|root| root.path.as_path().components().count())
                                .filter(|root| {
                                    root.writable && root.kind == engine::SourceRootKind::Project
                                })
                            else {
                                continue;
                            };
                            payload["directory"] = json!(crate::protocol::disk_file_uri(
                                &root.path.as_path().join("localisation")
                            )?);
                        }
                        action.command = Some(Command {
                            title: action.title.clone(),
                            command: "paradoxcode.promptDiagnosticFix".into(),
                            arguments: Some(vec![json!({
                                "uri":uri,"version":version,"input":payload,
                                "range":range_to_lsp(lines,source,fix.range),"template":fix.new_text,
                            })]),
                        });
                    }
                    FixApplicability::Safe | FixApplicability::RequiresReview => {
                        action.edit = Some(workspace(vec![edit(fix.range, fix.new_text)]));
                    }
                }
                actions.push(CodeActionOrCommand::CodeAction(action));
            }
        }
        self.ensure_active()?;
        Ok(actions)
    }
}
