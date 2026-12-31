mod completion;
mod conversion;
mod hover;
mod preview;
mod queries;
mod reply;
mod search;
mod tokens;
mod workspace;
mod workspace_diagnostics;

#[cfg(test)]
pub(crate) use completion::strip_snippet_placeholders;
use conversion::transcode_target_path;

#[cfg(test)]
use tokens::semantic_tokens_delta_edits;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use engine::{AnalysisSnapshot, DocumentId, GlobIncludePatterns, ParsedSource, SourceRootKind};
use game::mission::geometry::ArrowGlyph;
use ide::{
    CancellationToken, Cancelled, LocalisationKeyMatch, definition_with_cancellation,
    document_symbols_with_cancellation, localisation_values_by_key,
    prepare_rename_with_cancellation, quick_fixes_with_cancellation, references_with_cancellation,
    rename_with_cancellation, symbol_references_with_cancellation,
    text_diagnostics_with_cancellation, visit_workspace_symbols,
};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse,
    DocumentFormattingParams, DocumentSymbol as LspDocumentSymbol, DocumentSymbolParams,
    Documentation, MarkupContent, MarkupKind, PrepareRenameResponse, ReferenceParams, RenameParams,
    SymbolInformation, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
    WorkspaceSymbolParams,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use text::{LineIndex, LogicalPath, Position, TextRange};

use crate::protocol::{
    LocationRenderer, RpcError, cancelled_error,
    diagnostic_values_for_text_with_ignored_and_overrides, disk_file_uri, location_range_to_lsp,
    range_to_lsp, range_to_lsp_for_location, rename_failure, symbol_kind, typed_params,
    typed_value,
};
use crate::server::SemanticTokensCache;
use crate::text::lsp_range_to_text_range;
use crate::uri::FileUri;
use crate::{INVALID_PARAMS, MAX_WORKSPACE_SYMBOL_RESULTS, METHOD_NOT_FOUND};

fn glyph_name(glyph: ArrowGlyph) -> &'static str {
    match glyph {
        ArrowGlyph::VerticalTile => "verticalTile",
        ArrowGlyph::VerticalSkipTier => "verticalSkipTier",
        ArrowGlyph::HorizontalSkipSlot => "horizontalSkipSlot",
        ArrowGlyph::LeftOut => "leftOut",
        ArrowGlyph::LeftIn => "leftIn",
        ArrowGlyph::RightOut => "rightOut",
        ArrowGlyph::RightIn => "rightIn",
        ArrowGlyph::End => "end",
    }
}

const MAX_CLASSIFIED_PATHS: usize = 4_096;
const MAX_WORKSPACE_FILES: usize = 32_768;
const MAX_TEXT_DIAGNOSTIC_FILES: usize = 16;
const MAX_TEXT_DIAGNOSTIC_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_QUERY_SEARCH_LIMIT: usize = 20;
const MAX_QUERY_SEARCH_LIMIT: usize = 50;
const MAX_SYMBOL_SEARCH_LIMIT: usize = 100;
const MAX_RULE_DOCUMENTATION_CHARS: usize = 400;

fn completion_sort_text(sort_score: u32, ordinal: usize) -> String {
    // `ordinal` preserves the analysis order when a client (such as VS Code) receives several
    // candidates with the same packed rank and applies its own label tie-breaker.
    format!("{sort_score:08}{ordinal:04}")
}

#[cfg(test)]
mod completion_sort_tests {
    use super::completion_sort_text;

    #[test]
    fn completion_sort_text_orders_rank_before_response_ordinal() {
        assert_eq!(completion_sort_text(22_010_000, 7), "220100000007");
        assert!(completion_sort_text(22_010_000, 0) < completion_sort_text(22_010_000, 1));
        assert!(completion_sort_text(22_010_000, 511) < completion_sort_text(22_010_001, 0));
    }
}

/// Trims a search filter and drops it when empty, so whitespace-only filters behave like
/// absent filters instead of matching everything (or nothing).
fn validate_query_page(
    snapshot: &AnalysisSnapshot,
    offset: usize,
    revision: Option<u64>,
) -> Result<(), RpcError> {
    if offset > 1_000_000 {
        return Err(RpcError::new(
            INVALID_PARAMS,
            "query offset exceeds 1000000",
        ));
    }
    if offset > 0 && revision != Some(snapshot.revision()) {
        return Err(RpcError::new(
            -32801,
            "workspace changed or revision missing; restart the query",
        ));
    }
    Ok(())
}

fn trimmed_search_filter(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Resolves the query-search limit: defaulted, bounded, and never zero.
fn query_search_limit(limit: Option<usize>) -> Result<usize, RpcError> {
    symbol_search_limit_inner(limit, MAX_QUERY_SEARCH_LIMIT)
}

/// Resolves the script-symbol search limit: defaulted, bounded to 100, and never zero.
fn symbol_search_limit(limit: Option<usize>) -> Result<usize, RpcError> {
    symbol_search_limit_inner(limit, MAX_SYMBOL_SEARCH_LIMIT)
}

fn symbol_search_limit_inner(limit: Option<usize>, max: usize) -> Result<usize, RpcError> {
    match limit {
        None => Ok(DEFAULT_QUERY_SEARCH_LIMIT),
        Some(0) => Err(RpcError::new(
            INVALID_PARAMS,
            "search limit must be at least 1",
        )),
        Some(limit) => Ok(limit.min(max)),
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ClassifyPathsParams {
    paths: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TextDiagnosticInput<'a> {
    path: &'a str,
    text: &'a str,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TextDiagnosticsParams<'a> {
    #[serde(borrow)]
    files: Vec<TextDiagnosticInput<'a>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TranscodeDecodeParams {
    /// Absolute path, `file:` URI, or `pdcloc:` URI of the file to classify and decode.
    path: String,
    /// Optional hex-encoded buffer to classify instead of the on-disk bytes — an
    /// unsaved editor buffer the caller wants judged before a save. The path
    /// still decides the transcoding profile; the response classifies exactly
    /// the supplied buffer.
    bytes: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TranscodeEncodeParams {
    /// Absolute path, `file:` URI, or `pdcloc:` URI of the file the text belongs to;
    /// it only decides the transcoding profile.
    path: String,
    /// Readable editor-buffer bytes as a hex string.
    bytes: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RuleSearchParams {
    #[serde(default)]
    offset: usize,
    revision: Option<u64>,
    context: Option<String>,
    key: Option<String>,
    scope: Option<String>,
    limit: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum LocalisationKeyMatchWire {
    Substring,
    Exact,
    Prefix,
}

impl From<LocalisationKeyMatchWire> for LocalisationKeyMatch {
    fn from(wire: LocalisationKeyMatchWire) -> Self {
        match wire {
            LocalisationKeyMatchWire::Substring => LocalisationKeyMatch::Substring,
            LocalisationKeyMatchWire::Exact => LocalisationKeyMatch::Exact,
            LocalisationKeyMatchWire::Prefix => LocalisationKeyMatch::Prefix,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LocalisationSearchParams {
    #[serde(default)]
    offset: usize,
    revision: Option<u64>,
    key: Option<String>,
    text: Option<String>,
    /// How `key` is matched: `substring` (default), `exact`, or `prefix`.
    #[serde(default)]
    key_match: Option<LocalisationKeyMatchWire>,
    limit: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SymbolSearchParams {
    #[serde(default)]
    offset: usize,
    revision: Option<u64>,
    query: String,
    limit: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SymbolReferencesParams {
    #[serde(default)]
    offset: usize,
    revision: Option<u64>,
    name: String,
    /// Optional symbol kind used to disambiguate names defined under several kinds.
    kind: Option<String>,
    limit: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MissionPreviewParams {
    path: String,
    text: String,
    /// The client document identity is echoed into the preview payload so a click can never
    /// accidentally navigate the currently focused, but unrelated, editor.
    uri: Option<String>,
    /// The client document version captured together with `text`.  The VS Code client uses this
    /// to discard a response that was computed for an older edit.
    version: Option<i32>,
}

/// Presentation preferences shared by immediate and resolved completion items.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CompletionPreferences {
    snippets: bool,
    markdown: bool,
}

impl CompletionPreferences {
    pub(crate) fn from_client(capabilities: &lsp_types::ClientCapabilities) -> Self {
        let item = capabilities
            .text_document
            .as_ref()
            .and_then(|text| text.completion.as_ref())
            .and_then(|completion| completion.completion_item.as_ref());
        Self {
            snippets: item.and_then(|item| item.snippet_support).unwrap_or(false),
            // The LSP lists supported markup formats in order of preference.
            markdown: item
                .and_then(|item| item.documentation_format.as_ref())
                .and_then(|formats| formats.first())
                == Some(&MarkupKind::Markdown),
        }
    }

    fn documentation(self, value: String) -> Documentation {
        if self.markdown {
            Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            })
        } else {
            Documentation::String(value)
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SnapshotRequestContext {
    snapshot: AnalysisSnapshot,
    cancellation: CancellationToken,
    completion_preferences: CompletionPreferences,
    /// Diagnostic categories hidden by workspace configuration.
    ignored_diagnostic_codes: Arc<HashSet<String>>,
    /// Per-category severity remapping applied before diagnostic publication.
    diagnostic_severity_overrides: Arc<BTreeMap<String, Option<ide::Severity>>>,
    /// Include globs deciding transparent-localisation script eligibility.
    transparent_script_globs: Arc<GlobIncludePatterns>,
    /// Shared bounded cache for semantic-token full/delta responses.
    semantic_tokens_cache: Arc<SemanticTokensCache>,
}

impl SnapshotRequestContext {
    pub(crate) fn new(
        snapshot: AnalysisSnapshot,
        cancellation: CancellationToken,
        completion_preferences: CompletionPreferences,
        ignored_diagnostic_codes: Arc<HashSet<String>>,
        diagnostic_severity_overrides: Arc<BTreeMap<String, Option<ide::Severity>>>,
        transparent_script_globs: Arc<GlobIncludePatterns>,
        semantic_tokens_cache: Arc<SemanticTokensCache>,
    ) -> Self {
        Self {
            snapshot,
            cancellation,
            completion_preferences,
            ignored_diagnostic_codes,
            diagnostic_severity_overrides,
            transparent_script_globs,
            semantic_tokens_cache,
        }
    }

    pub(crate) fn dispatch(&self, method: &str, params: Option<&Value>) -> Result<Value, RpcError> {
        self.dispatch_to(method, params, reply::Inline)
    }

    pub(crate) fn dispatch_encoded(
        &self,
        method: &str,
        params: Option<&Value>,
        id: &Value,
    ) -> Result<Vec<u8>, RpcError> {
        self.dispatch_to(method, params, reply::Stdio(id))
    }

    fn dispatch_to<R: reply::Reply>(
        &self,
        method: &str,
        params: Option<&Value>,
        reply: R,
    ) -> Result<R::Output, RpcError> {
        match method {
            "textDocument/completion" => {
                reply.typed(self.completion(params)?, "completion response")
            }
            "textDocument/definition" => {
                reply.typed(self.definition(params)?, "definition response")
            }
            "textDocument/references" => {
                reply.typed(self.references(params)?, "references response")
            }
            "textDocument/rename" => reply.typed(self.rename(params)?, "rename response"),
            "textDocument/documentSymbol" => {
                reply.typed(self.document_symbols(params)?, "document symbols response")
            }
            "textDocument/semanticTokens/full" => {
                reply.typed(self.semantic_tokens(params)?, "semantic tokens response")
            }
            "textDocument/semanticTokens/full/delta" => reply.typed(
                self.semantic_tokens_delta(params)?,
                "semantic tokens delta response",
            ),
            "textDocument/semanticTokens/range" => reply.typed(
                self.semantic_tokens_range(params)?,
                "semantic tokens range response",
            ),
            "textDocument/formatting" => {
                reply.typed(self.formatting(params)?, "formatting response")
            }
            "workspace/symbol" => reply.typed(
                self.workspace_symbols(params)?,
                "workspace symbols response",
            ),
            "pdc/workspaceFiles" => {
                reply.typed(self.workspace_files(params)?, "workspace files response")
            }
            "textDocument/codeAction" => {
                reply.typed(self.code_action(params)?, "code action response")
            }
            "pdc/workspaceDiagnostics" => reply.typed(
                self.workspace_diagnostics(params)?,
                "workspace diagnostics response",
            ),
            "pdc/textDiagnostics" => {
                reply.typed(self.text_diagnostics(params)?, "text diagnostics response")
            }
            _ => reply.json(self.json_request(method, params)?),
        }
    }

    fn json_request(&self, method: &str, params: Option<&Value>) -> Result<Value, RpcError> {
        match method {
            "completionItem/resolve" => self.completion_resolve(params),
            "textDocument/hover" => self.hover(params),
            "textDocument/prepareRename" => self.prepare_rename(params),
            "pdc/editorSearchContext" => self.editor_search_context(params),
            "pdc/editorSearch" => self.editor_search(params),
            "pdc/editorSearchReferences" => self.editor_search_references(params),
            "pdc/editorSearchDetail" => self.editor_search_detail(params),
            "pdc/classifyPaths" => self.classify_paths(params),
            "pdc/transcodeDecode" => self.transcode_decode(params),
            "pdc/transcodeEncode" => self.transcode_encode(params),
            "pdc/missionPreview" => self.mission_preview(params),
            "pdc/hoverCard" => self.hover_card(params),
            "pdc/guiPreview" => self.preview_objects(params, preview::PreviewKind::Gui),
            "pdc/eventTargets" => self.preview_objects(params, preview::PreviewKind::Events),
            "pdc/eventPreview" => self.event_preview(params),
            "pdc/ruleSearch" => self.rule_search(params),
            "pdc/localisationSearch" => self.localisation_search(params),
            "pdc/symbolSearch" => self.symbol_search(params),
            "pdc/symbolReferences" => self.symbol_references(params),
            "pdc/workspaceSummary" => self.workspace_summary(params),
            "pdc/analyzerInfo" => self.analyzer_info(params),
            _ => Err(RpcError::new(METHOD_NOT_FOUND, "method is not implemented")),
        }
    }

    fn analyzer_info(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        if params.is_some() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "analyzer info does not accept parameters",
            ));
        }
        self.ensure_active()?;
        let ir = self.snapshot.ir();
        let package: Value = serde_json::from_str(include_str!("../../../rules/eu4/game.json"))
            .map_err(|error| RpcError::new(crate::INTERNAL_ERROR, error.to_string()))?;
        Ok(
            json!({"version":engine::LSP_VERSION,"gameId":self.snapshot.rules().game_id(),"ruleHash":self.snapshot.rules().rule_hash().to_hex(),"irHash":self.snapshot.ir_fingerprint(),"sourceFormatVersion":package["source_format_version"],"targetGameVersion":package["target_game_version"],"schemaCount":ir.schemas.len(),"fieldCount":ir.fields.len(),"matcherCount":ir.matchers.len(),"fileCategoryCount":ir.files.len()}),
        )
    }
    fn diagnostics_for_text(
        &self,
        diagnostics: Vec<ide::Diagnostic>,
        text: &str,
    ) -> Vec<lsp_types::Diagnostic> {
        if diagnostics.is_empty() {
            return Vec::new();
        }
        diagnostic_values_for_text_with_ignored_and_overrides(
            diagnostics,
            Some(&self.snapshot),
            &LineIndex::new(text),
            text,
            &self.ignored_diagnostic_codes,
            &self.diagnostic_severity_overrides,
        )
    }

    fn text_diagnostics<'a>(
        &self,
        params: Option<&'a Value>,
    ) -> Result<impl Serialize + 'a, RpcError> {
        let lang = self.snapshot.ui_language();
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Diagnostics {
            Indexed(Arc<serde_json::value::RawValue>),
            Supplied(Vec<lsp_types::Diagnostic>),
        }
        #[derive(Serialize)]
        struct FileDiagnostics<'a> {
            path: &'a str,
            diagnostics: Diagnostics,
        }
        let params = typed_params::<TextDiagnosticsParams>(params, "text diagnostics")?;
        if params.files.is_empty() || params.files.len() > MAX_TEXT_DIAGNOSTIC_FILES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "text diagnostics require between 1 and {MAX_TEXT_DIAGNOSTIC_FILES} files",
                    "文本诊断需要 1 到 {MAX_TEXT_DIAGNOSTIC_FILES} 个文件"
                ),
            ));
        }
        let total_bytes = params
            .files
            .iter()
            .try_fold(0usize, |total, file| total.checked_add(file.text.len()))
            .ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    lang.pick("text diagnostics payload is too large", "文本诊断请求过大"),
                )
            })?;
        if total_bytes > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "text diagnostics are limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes",
                    "文本诊断最多支持 {MAX_TEXT_DIAGNOSTIC_BYTES} 字节"
                ),
            ));
        }

        let mut inputs = Vec::with_capacity(params.files.len());
        let mut indexed = Vec::new();
        for file in params.files {
            self.ensure_active()?;
            if !self.snapshot.game_profile().allows_scan_file(file.path) {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    text::localized!(
                        lang,
                        "path is outside the active game profile: {}",
                        "路径不在当前游戏配置范围内：{}",
                        file.path
                    ),
                ));
            }
            let logical_path = LogicalPath::parse(file.path).map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    text::localized!(
                        lang,
                        "invalid logical path {}: {error}",
                        "逻辑路径 {} 无效：{error}",
                        file.path
                    ),
                )
            })?;
            let slot = self
                .matching_diagnostic_source(&logical_path, file.text)
                .map(|id| {
                    // A batch may contain the same logical path with different
                    // supplied texts. Share only exact disk matches.
                    indexed
                        .iter()
                        .position(|other| *other == id)
                        .unwrap_or_else(|| {
                            indexed.push(id);
                            indexed.len() - 1
                        })
                });
            inputs.push((file, logical_path, slot));
        }
        let rendered = self.rendered_disk_diagnostics(&indexed)?;
        let mut results = Vec::with_capacity(inputs.len());
        for (file, logical_path, slot) in inputs {
            self.ensure_active()?;
            let diagnostics = if let Some(slot) = slot {
                Diagnostics::Indexed(Arc::clone(&rendered[slot]))
            } else {
                let diagnostics = text_diagnostics_with_cancellation(
                    &self.snapshot,
                    &logical_path,
                    file.text,
                    &self.cancellation,
                )
                .map_err(cancelled_error)?;
                Diagnostics::Supplied(self.diagnostics_for_text(diagnostics, file.text))
            };
            results.push(FileDiagnostics {
                path: file.path,
                diagnostics,
            });
        }
        self.ensure_active()?;
        Ok(results)
    }

    fn definition(&self, params: Option<&Value>) -> Result<Vec<lsp_types::Location>, RpcError> {
        let (id, position) = self.document_position(params)?;
        let mut locations = LocationRenderer::new(&self.snapshot);
        let result =
            definition_with_cancellation(&self.snapshot, &id, position, &self.cancellation)
                .map_err(cancelled_error)?
                .into_iter()
                .filter_map(|location| locations.render(&location))
                .collect::<Vec<_>>();
        self.ensure_active()?;
        Ok(result)
    }

    fn references(&self, params: Option<&Value>) -> Result<Vec<lsp_types::Location>, RpcError> {
        let params = typed_params::<ReferenceParams>(params, "references")?;
        let (id, position) = self.offset_for(&params.text_document_position)?;
        let include_declaration = params.context.include_declaration;
        let mut locations = LocationRenderer::new(&self.snapshot);
        let result = references_with_cancellation(
            &self.snapshot,
            &id,
            position,
            include_declaration,
            &self.cancellation,
        )
        .map_err(cancelled_error)?
        .into_iter()
        .filter_map(|location| locations.render(&location))
        .collect::<Vec<_>>();
        self.ensure_active()?;
        Ok(result)
    }

    fn prepare_rename(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        let result =
            prepare_rename_with_cancellation(&self.snapshot, &id, position, &self.cancellation)
                .map_err(|error| rename_failure(self.snapshot.ui_language(), error))?;
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("document is not open", "文档尚未打开"),
            )
        })?;
        self.ensure_active()?;
        typed_value(
            PrepareRenameResponse::RangeWithPlaceholder {
                range: range_to_lsp(document.line_index(), document.text(), result.range),
                placeholder: result.placeholder,
            },
            "prepare rename response",
        )
    }

    #[expect(clippy::mutable_key_type)] // URI is the protocol's stable document key; lsp_types::Uri contains an internal parse cache.
    fn rename(&self, params: Option<&Value>) -> Result<WorkspaceEdit, RpcError> {
        let params = typed_params::<RenameParams>(params, "rename")?;
        let (id, position) = self.offset_for(&params.text_document_position)?;
        let plan = rename_with_cancellation(
            &self.snapshot,
            &id,
            position,
            &params.new_name,
            &self.cancellation,
        )
        .map_err(|error| rename_failure(self.snapshot.ui_language(), error))?;
        let mut changes = HashMap::<Uri, Vec<TextEdit>>::new();
        let mut locations = LocationRenderer::new(&self.snapshot);
        for edit in plan.edits {
            self.ensure_active()?;
            let location = locations.render(&edit.location).ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    self.snapshot.ui_language().pick(
                        "rename target has no client-visible URI",
                        "客户端无法访问重命名目标的 URI",
                    ),
                )
            })?;
            changes.entry(location.uri).or_default().push(TextEdit {
                range: location.range,
                new_text: edit.new_text,
            });
        }
        Ok(WorkspaceEdit::new(changes))
    }

    fn code_action(&self, params: Option<&Value>) -> Result<CodeActionResponse, RpcError> {
        let params = typed_params::<CodeActionParams>(params, "code action")?;
        if !code_action_kind_requested(params.context.only.as_deref(), &CodeActionKind::QUICKFIX) {
            self.ensure_active()?;
            return Ok(Vec::new());
        }
        let id = DocumentId::new(params.text_document.uri.as_str());
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("document is not open", "文档尚未打开"),
            )
        })?;
        let range = lsp_range_to_text_range(&params.range, document.line_index(), document.text())?;
        let fixes =
            quick_fixes_with_cancellation(&self.snapshot, &id, Some(range), &self.cancellation)
                .map_err(cancelled_error)?;
        let filter = crate::protocol::DiagnosticFilter::new(
            document.line_index(),
            document.text(),
            &self.ignored_diagnostic_codes,
            &self.diagnostic_severity_overrides,
        );
        let actions = fixes
            .into_iter()
            .map(|code_fix| {
                let fix = code_fix.fix;
                let edit = WorkspaceEdit::new(HashMap::from([(
                    params.text_document.uri.clone(),
                    vec![TextEdit {
                        range: range_to_lsp(document.line_index(), document.text(), fix.range),
                        new_text: fix.new_text,
                    }],
                )]));
                // Editors group an action with its diagnostic (lightbulb on the
                // squiggle) when the wire form is attached; the paired
                // diagnostic goes through the same conversion as publication.
                let associated = filter.apply(code_fix.diagnostic).map(|diagnostic| {
                    crate::protocol::filtered_diagnostic_values(
                        vec![diagnostic],
                        Some(&self.snapshot),
                        document.line_index(),
                        document.text(),
                    )
                });
                CodeActionOrCommand::CodeAction(CodeAction {
                    title: fix.title,
                    kind: Some(CodeActionKind::QUICKFIX),
                    edit: Some(edit),
                    diagnostics: associated,
                    is_preferred: fix.preferred.then_some(true),
                    ..CodeAction::default()
                })
            })
            .collect::<CodeActionResponse>();
        self.ensure_active()?;
        Ok(actions)
    }

    #[expect(deprecated)] // LSP response types retain this optional field for wire-shape completeness.
    fn document_symbols(&self, params: Option<&Value>) -> Result<Vec<LspDocumentSymbol>, RpcError> {
        let params = typed_params::<DocumentSymbolParams>(params, "document symbols")?;
        let id = DocumentId::new(params.text_document.uri.as_str());
        let result = document_symbols_with_cancellation(&self.snapshot, &id, &self.cancellation)
            .map_err(cancelled_error)?
            .into_iter()
            .map(|symbol| LspDocumentSymbol {
                name: symbol.name,
                detail: None,
                kind: symbol_kind(&symbol.kind),
                tags: None,
                deprecated: None,
                range: location_range_to_lsp(&self.snapshot, &symbol.location),
                selection_range: range_to_lsp_for_location(
                    &self.snapshot,
                    &symbol.location,
                    symbol.selection_range,
                ),
                children: None,
            })
            .collect::<Vec<_>>();
        self.ensure_active()?;
        Ok(result)
    }

    fn formatting(&self, params: Option<&Value>) -> Result<Vec<TextEdit>, RpcError> {
        let params = typed_params::<DocumentFormattingParams>(params, "document formatting")?;
        let id = DocumentId::new(params.text_document.uri.as_str());
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("document is not open", "文档尚未打开"),
            )
        })?;
        self.ensure_active()?;
        let Some(ParsedSource::Text(parsed)) = document.parsed() else {
            return Ok(Vec::new());
        };
        let _client_options = params.options;
        if skip_txt_formatting(params.text_document.uri.as_str(), document.text()) {
            return Ok(Vec::new());
        }
        let logical_path = self.snapshot.logical_path_for_document(document);
        let result = game::eu4::format_document(parsed, logical_path.as_ref(), self.snapshot.ir());
        self.ensure_active()?;
        let edits = result
            .edits
            .into_iter()
            .map(|edit| TextEdit {
                range: range_to_lsp(document.line_index(), document.text(), edit.range),
                new_text: edit.replacement,
            })
            .collect::<Vec<_>>();
        Ok(edits)
    }

    #[expect(deprecated)] // LSP response types retain this optional field for wire-shape completeness.
    fn workspace_symbols(
        &self,
        params: Option<&Value>,
    ) -> Result<Vec<SymbolInformation>, RpcError> {
        let params = typed_params::<WorkspaceSymbolParams>(params, "workspace symbols")?;
        let mut locations = LocationRenderer::new(&self.snapshot);
        use std::ops::ControlFlow;
        let mut result = Vec::new();
        visit_workspace_symbols(
            &self.snapshot,
            &params.query,
            &self.cancellation,
            |symbol| {
                if let Some(location) = locations.render(&symbol.location) {
                    result.push(SymbolInformation {
                        name: symbol.name,
                        kind: symbol_kind(&symbol.kind),
                        tags: None,
                        deprecated: None,
                        location,
                        container_name: None,
                    });
                }
                if result.len() == MAX_WORKSPACE_SYMBOL_RESULTS {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        )
        .map_err(cancelled_error)?;
        self.ensure_active()?;
        Ok(result)
    }

    fn ensure_active(&self) -> Result<(), RpcError> {
        if self.cancellation.is_cancelled() {
            Err(cancelled_error(Cancelled))
        } else {
            Ok(())
        }
    }

    fn document_position(&self, params: Option<&Value>) -> Result<(DocumentId, u32), RpcError> {
        let params = typed_params::<TextDocumentPositionParams>(params, "document position")?;
        self.offset_for(&params)
    }

    fn offset_for(
        &self,
        params: &TextDocumentPositionParams,
    ) -> Result<(DocumentId, u32), RpcError> {
        let id = DocumentId::new(params.text_document.uri.as_str());
        let position = Position::new(params.position.line, params.position.character);
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("document is not open", "文档尚未打开"),
            )
        })?;
        document
            .line_index()
            .offset(document.text(), position)
            .ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    self.snapshot
                        .ui_language()
                        .pick("position is not valid UTF-16", "位置不是有效的 UTF-16 边界"),
                )
            })
            .map(|offset| (id, offset))
    }
}

/// Even intact EU4dll payloads can contain script punctuation. A text formatter
/// cannot verify their original bytes, so neither formatting path rewrites them.
pub(crate) fn skip_txt_formatting(path: &str, source: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("txt"))
        && source.contains(|ch| matches!(ch, '\u{10}'..='\u{13}' | '\u{fffd}'))
}

pub(crate) fn bounded_results<T>(mut values: Vec<T>, maximum: usize) -> (Vec<T>, bool) {
    let incomplete = values.len() > maximum;
    values.truncate(maximum);
    (values, incomplete)
}

fn code_action_kind_requested(only: Option<&[CodeActionKind]>, candidate: &CodeActionKind) -> bool {
    only.is_none_or(|kinds| {
        kinds.iter().any(|requested| {
            let requested = requested.as_str();
            let candidate = candidate.as_str();
            requested.is_empty()
                || requested == candidate
                || requested
                    .strip_prefix(candidate)
                    .is_some_and(|suffix| suffix.starts_with('.'))
                || candidate
                    .strip_prefix(requested)
                    .is_some_and(|suffix| suffix.starts_with('.'))
        })
    })
}

#[cfg(test)]
mod semantic_tokens_delta_tests {
    use super::semantic_tokens_delta_edits;
    use lsp_types::SemanticToken as LspSemanticToken;

    fn token(delta_start: u32) -> LspSemanticToken {
        LspSemanticToken {
            delta_line: 0,
            delta_start,
            length: 1,
            token_type: 0,
            token_modifiers_bitset: 0,
        }
    }

    #[test]
    fn unchanged_tokens_produce_empty_delta() {
        let tokens = vec![token(0), token(2)];
        assert!(
            semantic_tokens_delta_edits(&tokens, &tokens)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn delta_offsets_use_flat_five_integer_units() {
        let previous = vec![token(0), token(2), token(4)];
        let next = vec![token(0), token(7), token(4)];
        let edits = semantic_tokens_delta_edits(&previous, &next).unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].start, 5);
        assert_eq!(edits[0].delete_count, 5);
        assert_eq!(edits[0].data.as_deref(), Some(&[token(7)][..]));
    }

    #[test]
    fn whole_replacement_uses_full_fallback_and_removal_needs_no_data() {
        let previous = vec![token(1), token(2), token(3)];
        assert!(semantic_tokens_delta_edits(&previous, &[token(9)]).is_none());
        let edits = semantic_tokens_delta_edits(&previous, &previous[1..]).unwrap();
        assert_eq!(edits[0].start, 0);
        assert_eq!(edits[0].delete_count, 5);
        assert!(edits[0].data.is_none());
    }
}

#[cfg(test)]
mod pagination;
