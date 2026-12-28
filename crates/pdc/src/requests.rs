mod preview;
mod search;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use engine::{AnalysisSnapshot, DocumentId, GlobIncludePatterns, ParsedSource, SourceRootKind};
use game::mission::Severity;
use game::mission::geometry::{self, ArrowGlyph};
use ide::{
    CancellationToken, Cancelled, CompletionKind, LocalisationKeyMatch, SemanticToken,
    SemanticTokenType, complete_for_protocol_with_cancellation, completion_resolve,
    definition_with_cancellation, document_symbols_with_cancellation, hover_with_cancellation,
    localisation_search_page_with_cancellation, localisation_values_by_key,
    prepare_rename_with_cancellation, quick_fixes_with_cancellation, references_with_cancellation,
    rename_with_cancellation, semantic_tokens_in_range_with_cancellation,
    semantic_tokens_with_cancellation, source_file_diagnostics_with_cancellation,
    symbol_kinds_for_name, symbol_references_with_cancellation, text_diagnostics_with_cancellation,
    workspace_symbols_with_cancellation,
};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse,
    CompletionItem, CompletionList, CompletionResponse, CompletionTextEdit,
    DocumentFormattingParams, DocumentSymbol as LspDocumentSymbol, DocumentSymbolParams,
    Documentation, Hover as LspHover, HoverContents, InsertTextFormat, MarkupContent, MarkupKind,
    PrepareRenameResponse, ReferenceParams, RenameParams, SemanticToken as LspSemanticToken,
    SemanticTokens as LspSemanticTokens, SemanticTokensDelta, SemanticTokensDeltaParams,
    SemanticTokensEdit, SemanticTokensFullDeltaResult, SemanticTokensParams,
    SemanticTokensRangeParams, SemanticTokensRangeResult, SymbolInformation,
    TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit, WorkspaceSymbolParams,
};
use rules::ParserKind;
use serde::Deserialize;
use serde_json::{Value, json};
use text::{LineIndex, LogicalPath, Position, TextRange};
use transcode::Profile;

use crate::protocol::{
    RpcError, cancelled_error, completion_kind,
    diagnostic_values_for_text_with_ignored_and_overrides, disk_file_uri, location_range_to_lsp,
    location_to_lsp, range_to_lsp, range_to_lsp_for_location, rename_failure, symbol_kind,
    typed_params, typed_value,
};
use crate::server::SemanticTokensCache;
use crate::text::lsp_range_to_text_range;
use crate::uri::FileUri;
use crate::{
    INVALID_PARAMS, MAX_COMPLETION_RESULTS, MAX_WORKSPACE_DIAGNOSTIC_FILES,
    MAX_WORKSPACE_SYMBOL_RESULTS, METHOD_NOT_FOUND,
};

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

const DEFAULT_WORKSPACE_DIAGNOSTIC_FILES: usize = 16;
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

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct WorkspaceDiagnosticsParams {
    offset: usize,
    limit: Option<usize>,
    /// Restricts the response to these logical paths, applied before pagination so `total`
    /// reflects the filtered set.
    files: Option<Vec<String>>,
    /// Restricts the response to one parser zone; absent keeps both script and localisation
    /// files, matching the pre-existing behaviour.
    parser: Option<WorkspaceDiagnosticsParser>,
}

/// Parser-zone filter for `pdc/workspaceDiagnostics`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum WorkspaceDiagnosticsParser {
    Script,
    LuaTable,
    Localisation,
}

impl WorkspaceDiagnosticsParser {
    fn accepts(self, parser: &ParserKind) -> bool {
        match self {
            WorkspaceDiagnosticsParser::LuaTable => matches!(parser, ParserKind::LuaTable),
            WorkspaceDiagnosticsParser::Script => matches!(parser, ParserKind::Script),
            WorkspaceDiagnosticsParser::Localisation => {
                matches!(parser, ParserKind::Localisation)
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ClassifyPathsParams {
    paths: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TextDiagnosticInput {
    path: String,
    text: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TextDiagnosticsParams {
    files: Vec<TextDiagnosticInput>,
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
        match method {
            "textDocument/completion" => self.completion(params),
            "completionItem/resolve" => self.completion_resolve(params),
            "textDocument/hover" => self.hover(params),
            "textDocument/definition" => self.definition(params),
            "textDocument/references" => self.references(params),
            "textDocument/prepareRename" => self.prepare_rename(params),
            "textDocument/rename" => self.rename(params),
            "textDocument/codeAction" => self.code_action(params),
            "textDocument/documentSymbol" => self.document_symbols(params),
            "textDocument/semanticTokens/full" => self.semantic_tokens(params),
            "textDocument/semanticTokens/full/delta" => self.semantic_tokens_delta(params),
            "textDocument/semanticTokens/range" => self.semantic_tokens_range(params),
            "textDocument/formatting" => self.formatting(params),
            "workspace/symbol" => self.workspace_symbols(params),
            "pdc/workspaceDiagnostics" => self.workspace_diagnostics(params),
            "pdc/workspaceFiles" => self.workspace_files(params),
            "pdc/editorSearchContext" => self.editor_search_context(params),
            "pdc/editorSearch" => self.editor_search(params),
            "pdc/editorSearchReferences" => self.editor_search_references(params),
            "pdc/editorSearchDetail" => self.editor_search_detail(params),
            "pdc/classifyPaths" => self.classify_paths(params),
            "pdc/textDiagnostics" => self.text_diagnostics(params),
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
    fn text_diagnostics(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<TextDiagnosticsParams>(params, "text diagnostics")?;
        if params.files.is_empty() || params.files.len() > MAX_TEXT_DIAGNOSTIC_FILES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("text diagnostics require between 1 and {MAX_TEXT_DIAGNOSTIC_FILES} files"),
            ));
        }
        let total_bytes = params
            .files
            .iter()
            .try_fold(0usize, |total, file| total.checked_add(file.text.len()))
            .ok_or_else(|| {
                RpcError::new(INVALID_PARAMS, "text diagnostics payload is too large")
            })?;
        if total_bytes > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("text diagnostics are limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes"),
            ));
        }

        let mut results = Vec::with_capacity(params.files.len());
        for file in params.files {
            self.ensure_active()?;
            if !self.snapshot.game_profile().allows_scan_file(&file.path) {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("path is outside the active game profile: {}", file.path),
                ));
            }
            let logical_path = LogicalPath::parse(&file.path).map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("invalid logical path {}: {error}", file.path),
                )
            })?;
            let diagnostics = text_diagnostics_with_cancellation(
                &self.snapshot,
                &logical_path,
                &file.text,
                &self.cancellation,
            )
            .map_err(cancelled_error)?;
            let line_index = LineIndex::new(&file.text);
            results.push(serde_json::json!({
                "path": file.path,
                "diagnostics": diagnostic_values_for_text_with_ignored_and_overrides(
                    diagnostics,
                    Some(&self.snapshot),
                    &line_index,
                    &file.text,
                    &self.ignored_diagnostic_codes,
                    &self.diagnostic_severity_overrides,
                ),
            }));
        }
        Ok(Value::Array(results))
    }

    /// Decodes escape triples throughout one file, including comments and bare
    /// text. Refusals contain no transformed output; damaged views retain original
    /// bytes for repair. Supplied buffer bytes take precedence over disk contents.
    fn transcode_decode(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<TranscodeDecodeParams>(params, "transcode decode")?;
        self.ensure_active()?;
        let path = transcode_target_path(&params.path)?;
        let Some(profile) = self.transcode_profile_for(&path) else {
            return Ok(json!({ "eligible": false }));
        };
        let bytes = match params.bytes.as_deref() {
            Some(hex) => decode_hex(hex).ok_or_else(|| {
                RpcError::new(INVALID_PARAMS, "bytes must be an even-length hex string")
            })?,
            None => std::fs::read(&path).map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("cannot read {}: {error}", params.path),
                )
            })?,
        };
        if bytes.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("transcode is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes per file"),
            ));
        }
        let profile_name = transcode_profile_name(profile);
        let has_markers = bytes.iter().any(|byte| (0x10..=0x13).contains(byte));
        let form = if !has_markers {
            "plain"
        } else if transcode::classify_file(&bytes, profile) == transcode::Classification::Escaped {
            "whole"
        } else {
            "mixed"
        };
        match transcode::decode_buffer(&bytes, profile) {
            Ok(decoded) => {
                let needs_encoding = !has_markers
                    && transcode::encode_buffer(&bytes, profile, transcode::EscapeSet::Paratranz)
                        .map_or(true, |encoded| encoded != bytes);
                Ok(json!({
                    "eligible": true, "profile": profile_name, "form": form,
                    "bytes": encode_hex(&decoded), "broken": 0,
                    "needsEncoding": needs_encoding,
                }))
            }
            Err(transcode::FileConversionError::InvalidUtf8) => Ok(json!({
                "eligible": true, "profile": profile_name, "form": "damaged",
                "error": "invalid-utf8", "refused": "invalidUtf8",
            })),
            Err(transcode::FileConversionError::BrokenEscape { byte_index }) => Ok(json!({
                "eligible": true, "profile": profile_name, "form": "damaged",
                "bytes": encode_hex(&bytes), "broken": 1, "damagedAt": byte_index,
                "needsEncoding": false, "refused": "brokenEscape", "offsets": [byte_index],
            })),
            Err(error) => Ok(file_conversion_result(Err(error))),
        }
    }

    /// Encodes readable content throughout the file, preserving valid existing
    /// triples. Invalid localisation UTF-8, damaged triples or unencodable text
    /// refuse the entire operation; nothing is written by the server.
    fn transcode_encode(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<TranscodeEncodeParams>(params, "transcode encode")?;
        self.ensure_active()?;
        let path = transcode_target_path(&params.path)?;
        let bytes = decode_hex(&params.bytes).ok_or_else(|| {
            RpcError::new(INVALID_PARAMS, "bytes must be an even-length hex string")
        })?;
        if bytes.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("transcode is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes per file"),
            ));
        }
        let Some(profile) = self.transcode_profile_for(&path) else {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("path is not eligible for transcoding: {}", params.path),
            ));
        };
        Ok(file_conversion_result(transcode::encode_buffer(
            &bytes,
            profile,
            transcode::EscapeSet::Paratranz,
        )))
    }

    /// Transparent-localisation eligibility of an absolute path: localisation yml under a
    /// `localisation/` directory always qualifies; other files qualify when their
    /// workspace-relative path matches the configured script globs. `None` means the file
    /// is not offered the transparent view at all.
    fn transcode_profile_for(&self, path: &std::path::Path) -> Option<Profile> {
        let normalized_lower = path.to_string_lossy().replace('\\', "/").to_lowercase();
        if normalized_lower.contains("/localisation/") && normalized_lower.ends_with(".yml") {
            return Some(Profile::Localisation);
        }
        let root = self.snapshot.workspace_root()?.as_path();
        let relative = path.strip_prefix(root).ok()?;
        let relative = relative.to_string_lossy().replace('\\', "/");
        self.transparent_script_globs
            .matches(&relative)
            .then_some(Profile::Script)
    }

    /// Bounded search over the embedded first-party semantic-rule database. Filters are
    /// case-insensitive: `context` matches exactly or by prefix, `key` matches the key
    /// matcher's display form by substring, and `scope` matches a listed allowed scope or the
    /// unrestricted declaration. Read-only with respect to workspace state: only the active
    /// rule set is consulted.
    fn rule_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<RuleSearchParams>(params, "rule search")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let context = trimmed_search_filter(params.context.as_deref());
        let key = trimmed_search_filter(params.key.as_deref());
        let scope = trimmed_search_filter(params.scope.as_deref());
        if context.is_none() && key.is_none() && scope.is_none() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "rule search requires at least one of context, key, or scope",
            ));
        }
        let limit = query_search_limit(params.limit)?;
        self.ensure_active()?;

        let context_query = context.map(str::to_ascii_lowercase);
        let key_query = key.map(str::to_ascii_lowercase);
        let scope_query = scope.map(str::to_ascii_lowercase);
        let mut entries = Vec::new();
        let mut truncated = false;
        let mut matched = 0usize;
        let ir = self.snapshot.ir();

        for schema in &ir.schemas {
            let context = ir.strings.resolve(schema.name);
            if context_query
                .as_deref()
                .is_some_and(|query| !context.starts_with(query))
            {
                continue;
            }
            let Some(schema_id) = ir
                .schema_instances(context)
                .find(|id| std::ptr::eq(ir.schema(*id), schema))
            else {
                continue;
            };
            let mut fields = schema
                .exact
                .values()
                .flatten()
                .copied()
                .chain(schema.patterns.iter().copied())
                .collect::<Vec<_>>();
            fields.sort_by_key(|field| field.index());
            fields.dedup();
            for field_id in fields {
                let field = ir.field(field_id);
                let label = match ir.matcher(field.key) {
                    rules::ir::Matcher::Literal(value) => ir.strings().resolve(*value).to_owned(),
                    _ => ide::ir_matcher_description(ir, field.key),
                };
                if key_query
                    .as_deref()
                    .is_some_and(|query| !label.to_ascii_lowercase().contains(query))
                {
                    continue;
                }
                let allowed = field
                    .scope
                    .as_ref()
                    .map(|scope| {
                        scope
                            .scopes_in
                            .iter()
                            .map(|name| ir.strings.resolve(*name))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if scope_query.as_deref().is_some_and(|query| {
                    !allowed.is_empty() && !allowed.iter().any(|allowed| allowed.contains(query))
                }) {
                    continue;
                }
                matched += 1;
                if matched <= params.offset {
                    continue;
                }
                if entries.len() == limit {
                    truncated = true;
                    break;
                }
                let source = ir.provenance_of(field_id).map(|source| serde_json::json!({"file":ir.strings.resolve(source.file),"pointer":ir.strings.resolve(source.pointer)}));
                entries.push(serde_json::json!({
                        "id": format!("ir:{}:{}", schema_id.index(), field_id.index()),
                        "context": context, "schema": schema_id.index(), "field":field_id.index(),
                        "key":label, "shape": ir.shape(field_id).map(|shape| format!("{shape:?}").to_ascii_lowercase()),
                        "allowedScopes":allowed, "pushScope": field.scope.as_ref().and_then(|scope| scope.push).map(|name| ir.strings.resolve(name)),
                        "deprecated":field.deprecated, "card":{"min":field.card.min,"max":field.card.max},
                        "documentation":field.doc.map(|doc| ir.strings.resolve(doc).chars().take(MAX_RULE_DOCUMENTATION_CHARS).collect::<String>()),"source":source
                    }));
            }
            if truncated {
                break;
            }
        }
        Ok(
            serde_json::json!({"revision":self.snapshot.revision(),"nextOffset":truncated.then_some(params.offset + entries.len()),"rules":entries,"truncated":truncated}),
        )
    }

    /// Bounded search over indexed localisation definitions by key and/or value substring.
    /// Hits carry the winning definition site of each key together with its bounded decoded
    /// preview and logical file path.
    fn localisation_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<LocalisationSearchParams>(params, "localisation search")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let key = trimmed_search_filter(params.key.as_deref());
        let text = trimmed_search_filter(params.text.as_deref());
        if key.is_none() && text.is_none() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "localisation search requires at least one of key or text",
            ));
        }
        let key_match = params
            .key_match
            .map_or(LocalisationKeyMatch::Substring, LocalisationKeyMatch::from);
        let limit = query_search_limit(params.limit)?;
        self.ensure_active()?;

        let result = localisation_search_page_with_cancellation(
            &self.snapshot,
            key,
            text,
            key_match,
            params.offset,
            limit,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        let hits = result
            .hits
            .iter()
            .map(|hit| {
                let file = self
                    .snapshot
                    .source_files()
                    .get(&hit.file_id)
                    .map(|file| file.logical_path.as_str());
                serde_json::json!({
                    "key": hit.key,
                    "language": hit.language,
                    "value": hit.value,
                    "file": file,
                })
            })
            .collect::<Vec<_>>();
        Ok(
            serde_json::json!({ "revision":self.snapshot.revision(), "nextOffset":result.truncated.then_some(params.offset + hits.len()), "hits": hits, "truncated": result.truncated }),
        )
    }

    /// One client-facing location: the file URI, a 1-based line, and the logical path when the
    /// location sits in an indexed disk file.
    fn location_value(&self, location: &ide::Location) -> Result<Value, RpcError> {
        let lsp = location_to_lsp(&self.snapshot, location).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                "location does not resolve to a workspace file",
            )
        })?;
        Ok(serde_json::json!({
            "uri": lsp.uri.as_str(),
            "line": lsp.range.start.line + 1,
            "range": lsp.range,
            "path": location.path.as_ref().map(|path| path.as_str()),
        }))
    }

    /// Bounded script-zone symbol discovery. Reuses the `workspace/symbol` scoring (prefix,
    /// substring, then fuzzy) while excluding localisation-file definitions, keeping client
    /// search in the script zone; scripted localisation (`defined_text`) stays searchable.
    fn symbol_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SymbolSearchParams>(params, "symbol search")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let query = trimmed_search_filter(Some(params.query.as_str()))
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "symbol search requires a query"))?;
        let limit = symbol_search_limit(params.limit)?;
        self.ensure_active()?;
        let symbols =
            workspace_symbols_with_cancellation(&self.snapshot, query, &self.cancellation)
                .map_err(cancelled_error)?;
        let mut hits = Vec::new();
        let mut truncated = false;
        let mut matched = 0usize;
        for symbol in symbols {
            if symbol.kind.eq_ignore_ascii_case("localisation") {
                continue;
            }
            let Some(lsp) = location_to_lsp(&self.snapshot, &symbol.location) else {
                continue;
            };
            matched += 1;
            if matched <= params.offset {
                continue;
            }
            if hits.len() == limit {
                truncated = true;
                break;
            }
            hits.push(serde_json::json!({
                "name": symbol.name,
                "kind": symbol.kind,
                "uri": lsp.uri.as_str(),
                "line": lsp.range.start.line + 1,
                "path": symbol.location.path.as_ref().map(|path| path.as_str()),
            }));
        }
        Ok(
            serde_json::json!({ "revision":self.snapshot.revision(), "nextOffset":truncated.then_some(params.offset + hits.len()), "symbols": hits, "truncated": truncated }),
        )
    }

    /// Name-addressed find-references for script-zone symbols: resolves the active winner for
    /// the given name (optionally disambiguated by kind), then returns its definition and
    /// reference locations without needing an open document or a cursor position.
    fn symbol_references(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SymbolReferencesParams>(params, "symbol references")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let name = trimmed_search_filter(Some(params.name.as_str()))
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "symbol references requires a name"))?;
        let kind = trimmed_search_filter(params.kind.as_deref());
        let limit = symbol_search_limit(params.limit)?;
        self.ensure_active()?;
        let kinds = kind.map_or_else(
            || symbol_kinds_for_name(&self.snapshot, name),
            |kind| vec![kind.to_owned()],
        );
        let mut matches = Vec::new();
        for kind in &kinds {
            match symbol_references_with_cancellation(
                &self.snapshot,
                kind,
                name,
                true,
                &self.cancellation,
            ) {
                Ok(Some((definition, references))) => {
                    matches.push((kind.clone(), definition, references));
                }
                Ok(None) => {}
                Err(Cancelled) => return Err(cancelled_error(Cancelled)),
            }
        }
        if matches.is_empty() {
            return Ok(serde_json::json!({
                "matched": false,
                "reason": if kinds.is_empty() {
                    "no active script-zone definition defines that name"
                } else {
                    "the kind and name do not resolve to a unique active definition"
                },
                "candidates": Vec::<Value>::new(),
            }));
        }
        if matches.len() > 1 {
            let candidates = matches
                .iter()
                .map(|(kind, definition, _)| {
                    Ok(serde_json::json!({
                        "kind": kind,
                        "name": name,
                        "definition": self.location_value(definition)?,
                    }))
                })
                .collect::<Result<Vec<_>, RpcError>>()?;
            return Ok(serde_json::json!({
                "matched": false,
                "reason": "several kinds define that name; retry with the kind parameter",
                "candidates": candidates,
            }));
        }
        let Some((kind, definition, references)) = matches.into_iter().next() else {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "symbol references matched nothing",
            ));
        };
        let total = references.len();
        let mut items = Vec::new();
        let mut truncated = false;
        for reference in references.iter().skip(params.offset) {
            if items.len() == limit {
                truncated = true;
                break;
            }
            items.push(self.location_value(reference)?);
        }
        Ok(serde_json::json!({
            "revision": self.snapshot.revision(),
            "nextOffset": truncated.then_some(params.offset + items.len()),
            "matched": true,
            "symbol": {
                "name": name,
                "kind": kind,
                "definition": self.location_value(&definition)?,
            },
            "references": items,
            "truncated": truncated,
            "total": total,
        }))
    }

    /// Client-facing workspace orientation: game identity, embedded rule hash, source roots,
    /// file counts by parser zone, and the last scan's counters. Intentionally parameterless
    /// like `pdc/workspaceFiles`.
    fn workspace_summary(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        if params.is_some() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "workspace summary does not accept parameters",
            ));
        }
        self.ensure_active()?;
        let roots = self
            .snapshot
            .source_roots()
            .iter()
            .map(|root| {
                let kind = match root.kind {
                    SourceRootKind::Vanilla => "vanilla",
                    SourceRootKind::Dependency => "dependency",
                    SourceRootKind::Project => "project",
                };
                serde_json::json!({
                    "id": root.id.get(),
                    "kind": kind,
                    "path": root.path,
                    "order": root.order,
                    "writable": root.writable,
                })
            })
            .collect::<Vec<_>>();
        let mut script_files = 0_usize;
        let mut localisation_files = 0_usize;
        for file in self.snapshot.source_files().values() {
            let Some(category) = self.snapshot.rules().classify(&file.logical_path) else {
                continue;
            };
            match &category.parser {
                ParserKind::Script | ParserKind::LuaTable => script_files += 1,
                ParserKind::Localisation => localisation_files += 1,
                ParserKind::Asset | ParserKind::SyntaxOnly => {}
            }
        }
        let scan = self.snapshot.scan_report();
        // Per-kind symbol counts let a Vanilla sweep compare definition and reference
        // coverage across rule changes, not just diagnostics.
        let mut definitions = BTreeMap::<&str, usize>::new();
        for definition in self.snapshot.index().definitions_iter() {
            *definitions.entry(&definition.kind).or_default() += 1;
        }
        let mut references = BTreeMap::<&str, usize>::new();
        for (_, reference) in self.snapshot.index().references_iter() {
            *references.entry(&reference.kind).or_default() += 1;
        }
        Ok(serde_json::json!({
            "gameId": self.snapshot.game_profile().game_id,
            "ruleHash": self.snapshot.rules().rule_hash().to_hex(),
            "irHash": self.snapshot.ir_fingerprint(),
            "revision": self.snapshot.revision(),
            "roots": roots,
            "fileCountsScope": "all indexed roots",
            "fileCounts": {
                "script": script_files,
                "localisation": localisation_files,
                "total": self.snapshot.source_files().len(),
            },
            "scan": {
                "scope": "live roots; installed caches excluded",
                "rootIds": scan.scanned_roots.iter().map(|root|root.get()).collect::<Vec<_>>(),
                "excludedFiles": scan.excluded_files,
                "omittedExclusions": scan.omitted_exclusions,
                "excludedEntries": scan.excluded_entries.iter().map(|issue| json!({"path":issue.path,"reason":format!("{:?}",issue.kind),"detail":issue.detail})).collect::<Vec<_>>(),
                "discoveredFiles": scan.discovered_files,
                "indexedFiles": scan.indexed_files,
                "legacyEncodedFiles": scan.legacy_encoded_files,
                "skippedEntries": scan.skipped_entries,
                "issues": scan.issues.len(),
                "omittedIssues": scan.omitted_issues,
                "details": scan.issues.iter().map(|issue| json!({"path":issue.path,"reason":format!("{:?}",issue.kind),"detail":issue.detail})).collect::<Vec<_>>(),
            },
            "symbols": {
                "definitions": definitions,
                "references": references,
            },
        }))
    }

    /// Mission-tree preview for caller-supplied document text: the same
    /// literal grid layout and EMT arrow geometry the game uses, returned as
    /// renderer-ready world coordinates and UTF-16 source ranges. This is the data
    /// behind the VSCode mission-tree webview; renderers never recompute
    /// layout semantics.
    fn mission_preview(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<MissionPreviewParams>(params, "mission preview")?;
        if params.text.is_empty() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "mission preview requires document text",
            ));
        }
        if params.text.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("mission preview is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes"),
            ));
        }
        self.ensure_active()?;
        if !self.snapshot.game_profile().allows_scan_file(&params.path) {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("path is outside the active game profile: {}", params.path),
            ));
        }
        let view = game::mission::view(self.snapshot.game_profile())
            .filter(|view| view.matches(&params.path))
            .ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    "the active package does not expose a mission view at this path",
                )
            })?;
        let loaded = view.parse(&params.text);
        let file = &loaded.file;
        let layout = geometry::layout_file(file);
        let diagnostics = view.validate(file, &HashSet::new());
        let line_index = LineIndex::new(&params.text);

        // Resolve every mission title key in one workspace pass with the same
        // configured language preference as hover; the keys come from the
        // mission `$_title` binding (the bindings JSON is the single source)
        // and missing keys simply fall back to the raw id in the renderer.
        // Different nodes can produce the same localisation key (and malformed
        // files may repeat ids). Deduplicating here avoids resolving the same
        // definition repeatedly while preserving the response for every node.
        let mut title_keys = Vec::with_capacity(layout.len());
        let mut seen_title_keys = HashSet::with_capacity(layout.len());
        for pos in &layout {
            let Some(key) = self.snapshot.localisation_template_key(
                "mission",
                "name",
                &file.trees[pos.tree_index].missions[pos.mission_index].id,
            ) else {
                continue;
            };
            if seen_title_keys.insert(key.clone()) {
                title_keys.push(key);
            }
        }
        let title_refs = title_keys.iter().map(String::as_str).collect::<Vec<_>>();
        let titles = localisation_values_by_key(&self.snapshot, &title_refs, &self.cancellation)
            .map_err(cancelled_error)?;

        // Build the mission-id and diagnostic lookup sets once. The previous
        // per-node closures scanned every tree and every diagnostic, which made
        // preview latency grow quadratically on large mission files.
        let in_file: HashSet<&str> = file
            .trees
            .iter()
            .flat_map(|tree| tree.missions.iter().map(|mission| mission.id.as_str()))
            .collect();
        let mut error_missions = HashSet::new();
        let mut warning_missions = HashSet::new();
        for diagnostic in &diagnostics {
            let Some(mission) = diagnostic.mission.as_deref() else {
                continue;
            };
            match diagnostic.severity {
                Severity::Error => {
                    error_missions.insert(mission);
                }
                Severity::Warning => {
                    warning_missions.insert(mission);
                }
            }
        }

        let nodes = layout
            .iter()
            .map(|pos| {
                let tree = &file.trees[pos.tree_index];
                let mission = &tree.missions[pos.mission_index];
                let (x, y) = geometry::world_position(pos);
                // The game renders the mission's bound title key; resolve it
                // through the active workspace localisation definition so mod
                // overrides and Vanilla keys both work. The raw id remains as
                // the fallback.
                let title_key = self
                    .snapshot
                    .localisation_template_key(&view.spec.symbol_kind, "name", &mission.id)
                    .unwrap_or_default();
                let title = titles.get(&title_key).map(
                    |(language, value)| serde_json::json!({ "language": language, "value": value }),
                );
                let source_range =
                    line_index
                        .position_range(&params.text, mission.span)
                        .map(|range| {
                            serde_json::json!({
                                "start": {
                                    "line": range.start.line,
                                    "character": range.start.character,
                                },
                                "end": {
                                    "line": range.end.line,
                                    "character": range.end.character,
                                },
                            })
                        });
                serde_json::json!({
                    "tree": pos.tree_index,
                    "mission": pos.mission_index,
                    "id": mission.id,
                    "icon": mission.icon,
                    "titleKey": title_key,
                    "title": title,
                    "required": mission.required,
                    "x": x,
                    "y": y,
                    "sourceRange": source_range,
                    "hasError": error_missions.contains(mission.id.as_str()),
                    "hasWarning": warning_missions.contains(mission.id.as_str()),
                })
            })
            .collect::<Vec<_>>();

        let segments = geometry::arrow_geometry(file, &layout);
        let arrows = segments
            .iter()
            .map(|segment| {
                serde_json::json!({
                    "glyph": glyph_name(segment.glyph),
                    "texture": geometry::arrow_sprite_name(glyph_name(segment.glyph)),
                    "tree": segment.tree,
                    "from": segment.from,
                    "x": segment.x,
                    "y": segment.y,
                })
            })
            .collect::<Vec<_>>();

        // Group labels above each column, stacked for same-column groups —
        // identical placement to the editor canvas.
        let mut per_column: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, tree) in file.trees.iter().enumerate() {
            per_column.entry(tree.slot).or_default().push(i);
        }
        let mut columns: Vec<(u32, Vec<usize>)> = per_column.into_iter().collect();
        columns.sort_by_key(|(slot, _)| *slot);
        let mut groups = Vec::new();
        for (slot, trees) in columns {
            for (i, tree_index) in trees.iter().enumerate() {
                let tree = &file.trees[*tree_index];
                let source_range =
                    line_index
                        .position_range(&params.text, tree.span)
                        .map(|range| {
                            serde_json::json!({
                                "start": {
                                    "line": range.start.line,
                                    "character": range.start.character,
                                },
                                "end": {
                                    "line": range.end.line,
                                    "character": range.end.character,
                                },
                            })
                        });
                groups.push(serde_json::json!({
                    "tree": *tree_index,
                    "label": tree.id,
                    "x": geometry::ORIGIN.0
                        + (slot - 1) as f32 * (geometry::NODE_WIDTH + geometry::GAP_X),
                    "y": geometry::ORIGIN.1 - 30.0 - i as f32 * 18.0,
                    "sourceRange": source_range,
                }));
            }
        }

        // Cross-file prerequisite stubs ("↥ id" above the dependent node).
        let mut external = Vec::new();
        for (tree_index, tree) in file.trees.iter().enumerate() {
            for (mission_index, mission) in tree.missions.iter().enumerate() {
                for required in &mission.required {
                    if !in_file.contains(required.as_str()) {
                        external.push(serde_json::json!({
                            "tree": tree_index,
                            "mission": mission_index,
                            "label": required,
                        }));
                    }
                }
            }
        }

        let diagnostics = diagnostics
            .iter()
            .map(|d| {
                serde_json::json!({
                    "severity": if d.severity == Severity::Error { 1 } else { 2 },
                    "code": d.code,
                    "message": d.message,
                    "tree": d.tree,
                    "mission": d.mission,
                })
            })
            .collect::<Vec<_>>();

        Ok(serde_json::json!({
            "documentUri": params.uri,
            "documentVersion": params.version,
            "nodes": nodes,
            "arrows": arrows,
            "groups": groups,
            "external": external,
            "diagnostics": diagnostics,
        }))
    }

    fn classify_paths(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<ClassifyPathsParams>(params, "path classification")?;
        if params.paths.len() > MAX_CLASSIFIED_PATHS {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("path classification is limited to {MAX_CLASSIFIED_PATHS} paths"),
            ));
        }
        let mut accepted = Vec::new();
        for path in params.paths {
            self.ensure_active()?;
            if !self.snapshot.game_profile().allows_scan_file(&path) {
                continue;
            }
            let Ok(logical) = LogicalPath::parse(&path) else {
                continue;
            };
            let Some(category) = self.snapshot.rules().classify(&logical) else {
                continue;
            };
            if matches!(
                category.parser,
                ParserKind::Script | ParserKind::LuaTable | ParserKind::Localisation
            ) {
                accepted.push(path);
            }
        }
        typed_value(accepted, "path classification response")
    }

    fn workspace_diagnostics(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = params.map_or_else(
            || Ok(WorkspaceDiagnosticsParams::default()),
            |value| {
                typed_params::<WorkspaceDiagnosticsParams>(Some(value), "workspace diagnostics")
            },
        )?;
        let limit = params.limit.unwrap_or(DEFAULT_WORKSPACE_DIAGNOSTIC_FILES);
        if limit == 0 || limit > MAX_WORKSPACE_DIAGNOSTIC_FILES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "workspace diagnostics limit must be between 1 and {MAX_WORKSPACE_DIAGNOSTIC_FILES}"
                ),
            ));
        }

        let current_root_ids = self
            .snapshot
            .source_roots()
            .iter()
            .filter(|root| root.kind == SourceRootKind::Project)
            .map(|root| root.id)
            .collect::<std::collections::BTreeSet<_>>();
        let files_filter = params.files.as_deref().map(|files| {
            files
                .iter()
                .map(|file| file.trim())
                .filter(|file| !file.is_empty())
                .collect::<std::collections::BTreeSet<_>>()
        });
        let mut files = self
            .snapshot
            .source_files()
            .values()
            .filter(|file| current_root_ids.contains(&file.root_id))
            .filter(|file| {
                // Frontends are evicted at scan time; parseability is a
                // property of the file's rule category, and evicted files
                // reparse transiently inside the per-file diagnostics call.
                self.snapshot.file_state(file.id).is_some()
                    && self
                        .snapshot
                        .rules()
                        .classify(&file.logical_path)
                        .is_some_and(|category| match params.parser {
                            None => matches!(
                                category.parser,
                                ParserKind::Script
                                    | ParserKind::LuaTable
                                    | ParserKind::Localisation
                            ),
                            Some(wanted) => wanted.accepts(&category.parser),
                        })
            })
            .filter(|file| {
                files_filter
                    .as_ref()
                    .is_none_or(|filter| filter.contains(file.logical_path.as_str()))
            })
            .collect::<Vec<_>>();
        files.sort_by(|left, right| {
            left.logical_path
                .as_str()
                .cmp(right.logical_path.as_str())
                .then_with(|| left.physical_path.cmp(&right.physical_path))
        });
        let total = files.len();
        let end = params.offset.saturating_add(limit).min(total);
        let mut items = Vec::with_capacity(end.saturating_sub(params.offset));
        if params.offset < total {
            for file in &files[params.offset..end] {
                self.ensure_active()?;
                let state = self
                    .snapshot
                    .file_state(file.id)
                    .expect("filtered source file has state");
                let diagnostics = source_file_diagnostics_with_cancellation(
                    &self.snapshot,
                    file.id,
                    &self.cancellation,
                )
                .map_err(cancelled_error)?;
                let line_index = LineIndex::new(state.source());
                let uri = disk_file_uri(&file.physical_path)?;
                items.push(serde_json::json!({
                    "uri": uri,
                    "logicalPath": file.logical_path.as_str(),
                    "diagnostics": diagnostic_values_for_text_with_ignored_and_overrides(
                        diagnostics,
                        Some(&self.snapshot),
                        &line_index,
                        state.source(),
                        &self.ignored_diagnostic_codes,
                        &self.diagnostic_severity_overrides,
                    ),
                }));
            }
        }
        self.ensure_active()?;
        Ok(serde_json::json!({
            "offset": params.offset,
            "nextOffset": (end < total).then_some(end),
            "total": total,
            "items": items,
        }))
    }

    /// Returns the immutable source-root/file view used by the VS Code Explorer contribution.
    /// The response contains no file contents: it is only a stable, read-only navigation model
    /// for project, dependency, and Vanilla roots.
    fn workspace_files(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        if params.is_some() {
            // Keep this request intentionally parameterless so clients cannot turn it into an
            // unbounded file enumeration protocol.
            return Err(RpcError::new(
                INVALID_PARAMS,
                "workspace files does not accept parameters",
            ));
        }
        self.ensure_active()?;
        let roots = self
            .snapshot
            .source_roots()
            .iter()
            .map(|root| {
                let kind = match root.kind {
                    SourceRootKind::Vanilla => "vanilla",
                    SourceRootKind::Dependency => "dependency",
                    SourceRootKind::Project => "project",
                };
                serde_json::json!({
                    "id": root.id.get(),
                    "kind": kind,
                    "path": root.path,
                    "order": root.order,
                    "writable": root.writable,
                })
            })
            .collect::<Vec<_>>();
        let mut files = self.snapshot.source_files().values().collect::<Vec<_>>();
        if files.len() > MAX_WORKSPACE_FILES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("workspace files are limited to {MAX_WORKSPACE_FILES} entries"),
            ));
        }
        files.sort_by(|left, right| {
            left.root_id
                .cmp(&right.root_id)
                .then_with(|| left.logical_path.as_str().cmp(right.logical_path.as_str()))
                .then_with(|| left.physical_path.cmp(&right.physical_path))
        });
        let mut resolved_paths = HashSet::new();
        let mut active_files = HashSet::new();
        for file in &files {
            if resolved_paths.insert(file.logical_path.clone()) {
                for candidate in self.snapshot.resolve(&file.logical_path) {
                    if candidate.active
                        && let Some(file_id) = candidate.file_id
                    {
                        active_files.insert(file_id);
                    }
                }
            }
        }
        let items = files
            .into_iter()
            .map(|file| -> Result<Value, RpcError> {
                let active = active_files.contains(&file.id);
                let uri = disk_file_uri(&file.physical_path)?;
                Ok(serde_json::json!({
                    "id": file.id.get(),
                    "rootId": file.root_id.get(),
                    "logicalPath": file.logical_path.as_str(),
                    "uri": uri,
                    "category": file.category_id,
                    "active": active,
                }))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::json!({
            "revision": self.snapshot.revision(),
            "roots": roots,
            "files": items,
        }))
    }

    fn completion(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        let result = complete_for_protocol_with_cancellation(
            &self.snapshot,
            &id,
            position,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        self.ensure_active()?;
        let (completion_items, truncated) = bounded_results(result.items, MAX_COMPLETION_RESULTS);
        let is_incomplete = truncated || !result.coverage.is_complete();
        let items = completion_items
            .into_iter()
            .enumerate()
            .map(|(ordinal, item)| {
                let snippet_supported = self.completion_preferences.snippets;
                let insert_text = if snippet_supported || !item.is_snippet {
                    item.insert_text
                } else {
                    let start = usize::try_from(item.replacement_range.start())
                        .unwrap_or(0)
                        .min(document.text().len());
                    let base_indent = line_base_indent(document.text(), start);
                    strip_snippet_placeholders(&item.insert_text, &base_indent)
                };
                CompletionItem {
                    label: item.label,
                    kind: Some(completion_kind(item.kind)),
                    detail: Some(item.detail),
                    documentation: item.documentation.map(|doc| self.completion_preferences.documentation(doc)),
                    deprecated: Some(item.deprecated),
                    // `sort_score` is a packed lexicographic rank. The ordinal makes the
                    // fixed-width sort key unique within a response, so clients cannot replace
                    // the analysis tie-break with a case-sensitive label comparison.
                    sort_text: Some(completion_sort_text(item.sort_score, ordinal)),
                    insert_text: Some(insert_text.clone()),
                    insert_text_format: Some(if snippet_supported && item.is_snippet {
                        InsertTextFormat::SNIPPET
                    } else {
                        InsertTextFormat::PLAIN_TEXT
                    }),
                    data: item.template_evidence.map_or_else(||item.resolve_data.clone().map(Value::String), |evidence|
                        Some(serde_json::json!({"template":{
                            "validation":match evidence.validation {ide::TemplateValidation::Valid=>"valid",ide::TemplateValidation::Invalid=>"invalid",ide::TemplateValidation::Unknown=>"unknown"},
                            "witness":evidence.witness,"interpretations":evidence.interpretations.iter().map(|proof|serde_json::json!({
                                "schema":proof.schema,"fields":proof.fields,"container":{"start":proof.container.start(),"end":proof.container.end()},"conditional":proof.conditional
                            })).collect::<Vec<_>>(),"revision":result.revision},"resolve":item.resolve_data}))),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: range_to_lsp(
                            document.line_index(),
                            document.text(),
                            item.replacement_range,
                        ),
                        new_text: insert_text,
                    })),
                    ..CompletionItem::default()
                }
            })
            .collect::<Vec<_>>();
        self.ensure_active()?;
        typed_value(
            CompletionResponse::List(CompletionList {
                is_incomplete,
                items,
            }),
            "completion response",
        )
    }

    fn completion_resolve(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<CompletionItem>(params, "completionItem/resolve")?;
        self.ensure_active()?;
        if params
            .data
            .as_ref()
            .and_then(|data| data.get("template"))
            .and_then(|data| data.get("revision"))
            .and_then(Value::as_u64)
            .is_some_and(|revision| revision != self.snapshot.revision())
        {
            return typed_value(params, "completionItem/resolve stale response");
        }
        let data = params
            .data
            .as_ref()
            .and_then(|value| {
                value
                    .as_str()
                    .or_else(|| value.get("resolve").and_then(Value::as_str))
            })
            .unwrap_or_default()
            .to_owned();
        let item = ide::CompletionItem {
            is_snippet: false,
            template_evidence: None,
            label: params.label.clone(),
            kind: CompletionKind::Key,
            detail: String::new(),
            documentation: None,
            replacement_range: TextRange::empty(0),
            insert_text: params.label.clone(),
            sort_score: 0,
            deprecated: false,
            resolve_data: (!data.is_empty()).then_some(data),
        };
        let mut resolved = completion_resolve(&self.snapshot, &item);
        if let Some(documentation) = resolved.documentation.take() {
            let mut result = params;
            result.documentation = Some(self.completion_preferences.documentation(documentation));
            return typed_value(result, "completionItem/resolve response");
        }
        typed_value(params, "completionItem/resolve response")
    }

    fn hover(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        let Some(value) =
            hover_with_cancellation(&self.snapshot, &id, position, &self.cancellation)
                .map_err(cancelled_error)?
        else {
            return Ok(Value::Null);
        };
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        self.ensure_active()?;
        let mut contents = value.contents;
        for link in value.links {
            let placeholder = format!("[{}]({})", link.label, link.destination);
            let rendered = location_to_lsp(&self.snapshot, &link.location)
                .filter(|location| {
                    let uri = location.uri.as_str();
                    uri.starts_with("file:") || uri.starts_with("pdcloc:")
                })
                .map_or_else(
                    || link.label.clone(),
                    |location| {
                        let uri = location
                            .uri
                            .as_str()
                            .replace('(', "%28")
                            .replace(')', "%29");
                        let start = location.range.start;
                        format!(
                            "[{}]({uri}#L{},{})",
                            link.label,
                            start.line + 1,
                            start.character + 1
                        )
                    },
                );
            contents = contents.replace(&placeholder, &rendered);
        }
        let mut response = typed_value(
            LspHover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: contents,
                }),
                range: value
                    .range
                    .map(|range| range_to_lsp(document.line_index(), document.text(), range)),
            },
            "hover response",
        )?;
        if let Some(target) = value.preview
            && let Some(location) = location_to_lsp(&self.snapshot, &target.location)
        {
            let title_source = target.title_source.as_ref().and_then(|(key, location)| {
                Some(json!({"key": key, "location": location_to_lsp(&self.snapshot, location)?}))
            });
            response["pdcPreview"] = json!({
                "kind": target.kind, "id": target.id, "title": target.title, "location": location,
                "path": target.location.path.as_ref().map(|p| p.as_str()),
                "titleSource": title_source,
                "missingLocalisation": target.missing_localisation,
                "language": self.snapshot.localisation_preview_language(),
                "eventType": target.event_type,
                "sourceName": target.source_name,
                "prerequisiteIssues": target.prerequisite_issues,
            });
        }
        Ok(response)
    }

    /// Structured hover-card payload for the extension's rendered previews:
    /// the client's hover middleware asks which asset a position references
    /// and composites the pixels itself, so the response carries paths and
    /// provenance only (the same "server sends names, client owns pixels"
    /// split as `pdc/missionPreview`).
    /// Wire shape of one resolved localisation value.
    fn loc_pair(pair: &(Option<String>, String)) -> Value {
        json!({"language": pair.0, "value": pair.1})
    }

    fn hover_card(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        self.ensure_active()?;
        let resolve = if params
            .and_then(|p| p.get("textureOnly"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            ide::texture_preview_with_cancellation
        } else {
            ide::hover_card_with_cancellation
        };
        let card =
            resolve(&self.snapshot, &id, position, &self.cancellation).map_err(cancelled_error)?;
        self.card_response(card)
    }

    fn event_preview(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct EventPreviewParams {
            text_document: lsp_types::TextDocumentIdentifier,
            id: String,
        }
        let params = typed_params::<EventPreviewParams>(params, "event preview")?;
        let document = DocumentId::new(params.text_document.uri.as_str());
        let card = ide::event_preview_with_cancellation(
            &self.snapshot,
            &document,
            &params.id,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        self.card_response(card)
    }

    fn card_response(&self, card: Option<ide::HoverCard>) -> Result<Value, RpcError> {
        let Some(card) = card else {
            return Ok(Value::Null);
        };
        let asset_json = |asset: &ide::HoverCardAsset| {
            json!({
                "sprite": asset.sprite,
                "path": asset.path,
                "logicalPath": asset.logical_path,
                "rootKind": asset.root_kind,
                "sourceName": asset.source_name,
                "extensionFallback": asset.extension_fallback,
                "archiveMember": asset.archive_member,
                "frames": asset.frames,
            })
        };
        let mut card_json = json!({
            "kind": card.kind,
            "asset": card.asset.as_ref().map(asset_json),
        });
        if let Some(mission) = card.mission.as_ref() {
            card_json["mission"] = json!({
                "id": mission.id,
                "icon": mission.icon,
                "titleKey": mission.title_key,
                "title": mission.title.as_ref().map(Self::loc_pair),
                "required": mission.required,
            });
        }
        if let Some(assets) = card.card_assets.as_ref() {
            card_json["cardAssets"] = json!({
                "frame": assets.frame.as_ref().map(asset_json),
            });
        }
        if let Some(event) = card.event.as_ref() {
            card_json["event"] = json!({
                "sources": event.sources.iter().filter_map(|(k,l)| Some((k, location_to_lsp(&self.snapshot,l)?))).collect::<BTreeMap<_,_>>(),
                "conditionalDesc": event.conditional_desc.as_ref().and_then(|l| location_to_lsp(&self.snapshot,l)),
                "id": event.id,
                "picture": event.picture,
                "titleKey": event.title_key,
                "title": event.title.as_ref().map(Self::loc_pair),
                "descKey": event.desc_key,
                "desc": event.desc.as_ref().map(Self::loc_pair),
                "options": event.options.iter().map(|option| {
                    json!({
                        "nameKey": option.name_key,
                        "name": option.name.as_ref().map(Self::loc_pair),
                    })
                }).collect::<Vec<_>>(),
            });
        }
        if let Some(assets) = card.event_assets.as_ref() {
            card_json["cardAssets"] = json!({
                "backgroundTop": assets.background_top.as_ref().map(asset_json),
                "backgroundMiddle": assets.background_middle.as_ref().map(asset_json),
                "backgroundBottomS": assets.background_bottom_s.as_ref().map(asset_json),
                "backgroundBottomM": assets.background_bottom_m.as_ref().map(asset_json),
                "backgroundBottomL": assets.background_bottom_l.as_ref().map(asset_json),
                "optionButton": assets.option_button.as_ref().map(asset_json),
            });
        }
        typed_value(
            json!({"version": 1, "card": card_json}),
            "hover card response",
        )
    }

    fn definition(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        let result =
            definition_with_cancellation(&self.snapshot, &id, position, &self.cancellation)
                .map_err(cancelled_error)?
                .into_iter()
                .filter_map(|location| location_to_lsp(&self.snapshot, &location))
                .collect::<Vec<_>>();
        self.ensure_active()?;
        typed_value(result, "definition response")
    }

    fn references(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<ReferenceParams>(params, "references")?;
        let (id, position) = self.offset_for(&params.text_document_position)?;
        let include_declaration = params.context.include_declaration;
        let result = references_with_cancellation(
            &self.snapshot,
            &id,
            position,
            include_declaration,
            &self.cancellation,
        )
        .map_err(cancelled_error)?
        .into_iter()
        .filter_map(|location| location_to_lsp(&self.snapshot, &location))
        .collect::<Vec<_>>();
        self.ensure_active()?;
        typed_value(result, "references response")
    }

    fn prepare_rename(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        let result =
            prepare_rename_with_cancellation(&self.snapshot, &id, position, &self.cancellation)
                .map_err(rename_failure)?;
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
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
    fn rename(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<RenameParams>(params, "rename")?;
        let (id, position) = self.offset_for(&params.text_document_position)?;
        let plan = rename_with_cancellation(
            &self.snapshot,
            &id,
            position,
            &params.new_name,
            &self.cancellation,
        )
        .map_err(rename_failure)?;
        let mut changes = HashMap::<Uri, Vec<TextEdit>>::new();
        for edit in plan.edits {
            self.ensure_active()?;
            let location = location_to_lsp(&self.snapshot, &edit.location).ok_or_else(|| {
                RpcError::new(INVALID_PARAMS, "rename target has no client-visible URI")
            })?;
            changes.entry(location.uri).or_default().push(TextEdit {
                range: location.range,
                new_text: edit.new_text,
            });
        }
        typed_value(WorkspaceEdit::new(changes), "rename response")
    }

    fn code_action(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<CodeActionParams>(params, "code action")?;
        if !code_action_kind_requested(params.context.only.as_deref(), &CodeActionKind::QUICKFIX) {
            self.ensure_active()?;
            return typed_value(Vec::<CodeActionOrCommand>::new(), "code action response");
        }
        let id = DocumentId::new(params.text_document.uri.as_str());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let range = lsp_range_to_text_range(&params.range, document.line_index(), document.text())?;
        let fixes =
            quick_fixes_with_cancellation(&self.snapshot, &id, Some(range), &self.cancellation)
                .map_err(cancelled_error)?;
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
                let associated = diagnostic_values_for_text_with_ignored_and_overrides(
                    vec![code_fix.diagnostic],
                    Some(&self.snapshot),
                    document.line_index(),
                    document.text(),
                    &self.ignored_diagnostic_codes,
                    &self.diagnostic_severity_overrides,
                )
                .pop()
                .map(|value| vec![value]);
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
        typed_value(actions, "code action response")
    }

    #[expect(deprecated)] // LSP response types retain this optional field for wire-shape completeness.
    fn document_symbols(&self, params: Option<&Value>) -> Result<Value, RpcError> {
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
        typed_value(result, "document symbols response")
    }

    fn semantic_tokens(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SemanticTokensParams>(params, "semantic tokens")?;
        let uri = params.text_document.uri.as_str().to_owned();
        let id = DocumentId::new(uri.clone());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let revision = self.snapshot.revision();
        if let Some(entry) = self.semantic_tokens_cache.get(&uri, revision) {
            self.ensure_active()?;
            return typed_value(
                LspSemanticTokens {
                    result_id: Some(entry.result_id),
                    data: entry.data,
                },
                "semantic tokens response",
            );
        }
        let result = semantic_tokens_with_cancellation(&self.snapshot, &id, &self.cancellation)
            .map_err(cancelled_error)?;
        self.ensure_active()?;
        let line_index = document.line_index();
        let text = document.text();
        let data = encode_semantic_tokens(line_index, text, &result);
        let result_id = self.semantic_tokens_cache.next_result_id();
        self.semantic_tokens_cache
            .insert(uri, revision, result_id.clone(), data.clone());
        self.ensure_active()?;
        typed_value(
            LspSemanticTokens {
                result_id: Some(result_id),
                data,
            },
            "semantic tokens response",
        )
    }

    fn semantic_tokens_delta(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SemanticTokensDeltaParams>(params, "semantic tokens delta")?;
        let uri = params.text_document.uri.as_str().to_owned();
        let id = DocumentId::new(uri.clone());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let revision = self.snapshot.revision();
        self.ensure_active()?;

        // A matching revision and result id means that no document/index change occurred since
        // the previous response. Return an empty edit without walking the semantic-token query.
        let cached = self.semantic_tokens_cache.get(&uri, revision);
        if let Some(entry) = cached.as_ref()
            && entry.result_id == params.previous_result_id
        {
            let result_id = self.semantic_tokens_cache.next_result_id();
            self.semantic_tokens_cache
                .insert(uri, revision, result_id.clone(), entry.data.clone());
            return typed_value(
                SemanticTokensFullDeltaResult::TokensDelta(SemanticTokensDelta {
                    result_id: Some(result_id),
                    edits: Vec::new(),
                }),
                "semantic tokens delta response",
            );
        }

        let result = semantic_tokens_with_cancellation(&self.snapshot, &id, &self.cancellation)
            .map_err(cancelled_error)?;
        self.ensure_active()?;
        let data = encode_semantic_tokens(document.line_index(), document.text(), &result);
        let result_id = self.semantic_tokens_cache.next_result_id();
        let response = if let Some(entry) =
            cached.filter(|entry| entry.result_id == params.previous_result_id)
        {
            SemanticTokensFullDeltaResult::TokensDelta(SemanticTokensDelta {
                result_id: Some(result_id.clone()),
                edits: semantic_tokens_delta_edits(&entry.data, &data),
            })
        } else {
            // The client may send an expired/unknown result id. The protocol permits a full
            // response in that case, which also repairs the client's baseline for later deltas.
            SemanticTokensFullDeltaResult::Tokens(LspSemanticTokens {
                result_id: Some(result_id.clone()),
                data: data.clone(),
            })
        };
        self.semantic_tokens_cache
            .insert(uri, revision, result_id, data);
        self.ensure_active()?;
        typed_value(response, "semantic tokens delta response")
    }

    fn semantic_tokens_range(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SemanticTokensRangeParams>(params, "semantic tokens range")?;
        let id = DocumentId::new(params.text_document.uri.as_str());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let range = lsp_range_to_text_range(&params.range, document.line_index(), document.text())?;
        let result = semantic_tokens_in_range_with_cancellation(
            &self.snapshot,
            &id,
            Some(range),
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        self.ensure_active()?;
        let data = encode_semantic_tokens(document.line_index(), document.text(), &result);
        typed_value(
            SemanticTokensRangeResult::Tokens(LspSemanticTokens {
                result_id: None,
                data,
            }),
            "semantic tokens range response",
        )
    }

    fn formatting(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<DocumentFormattingParams>(params, "document formatting")?;
        let id = DocumentId::new(params.text_document.uri.as_str());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        self.ensure_active()?;
        let Some(ParsedSource::Text(parsed)) = document.parsed() else {
            return typed_value(Vec::<TextEdit>::new(), "formatting response");
        };
        let _client_options = params.options;
        if skip_txt_formatting(params.text_document.uri.as_str(), document.text()) {
            return typed_value(Vec::<TextEdit>::new(), "formatting response");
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
        typed_value(edits, "formatting response")
    }

    #[expect(deprecated)] // LSP response types retain this optional field for wire-shape completeness.
    fn workspace_symbols(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<WorkspaceSymbolParams>(params, "workspace symbols")?;
        let result =
            workspace_symbols_with_cancellation(&self.snapshot, &params.query, &self.cancellation)
                .map_err(cancelled_error)?
                .into_iter()
                .filter_map(|symbol| {
                    Some(SymbolInformation {
                        name: symbol.name,
                        kind: symbol_kind(&symbol.kind),
                        tags: None,
                        deprecated: None,
                        location: location_to_lsp(&self.snapshot, &symbol.location)?,
                        container_name: None,
                    })
                })
                .take(MAX_WORKSPACE_SYMBOL_RESULTS)
                .collect::<Vec<_>>();
        self.ensure_active()?;
        typed_value(result, "workspace symbols response")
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
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        document
            .line_index()
            .offset(document.text(), position)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "position is not valid UTF-16"))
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

/// Encodes editor-neutral semantic tokens as LSP relative-encoding rows
/// (delta line, delta character, length, token type index, modifier bitmask).
/// Tokens are guaranteed single-line; any defensive multi-line token is skipped.
pub(crate) fn encode_semantic_tokens(
    line_index: &LineIndex,
    text: &str,
    tokens: &[SemanticToken],
) -> Vec<lsp_types::SemanticToken> {
    let mut data = Vec::with_capacity(tokens.len());
    let mut previous_line = 0u32;
    let mut previous_start = 0u32;
    for token in tokens {
        let (Some(start), Some(end)) = (
            line_index.position(text, token.range.start()),
            line_index.position(text, token.range.end()),
        ) else {
            continue;
        };
        if start.line != end.line {
            continue;
        }
        let delta_line = start.line.saturating_sub(previous_line);
        let delta_start = if start.line == previous_line {
            start.character.saturating_sub(previous_start)
        } else {
            start.character
        };
        let length = end.character.saturating_sub(start.character);
        data.push(lsp_types::SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type: semantic_token_type_index(token.token_type),
            token_modifiers_bitset: u32::from(token.definition),
        });
        previous_line = start.line;
        previous_start = start.character;
    }
    data
}

/// Computes one flat LSP semantic-token edit from the common token prefix/suffix. The wire format
/// stores five integers per token, so token-level comparison avoids decoding or copying the
/// unchanged portions while the offsets still use the protocol's flat integer units.
fn semantic_tokens_delta_edits(
    previous: &[LspSemanticToken],
    next: &[LspSemanticToken],
) -> Vec<SemanticTokensEdit> {
    if previous == next {
        return Vec::new();
    }
    let mut prefix = 0usize;
    while prefix < previous.len() && prefix < next.len() && previous[prefix] == next[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < previous.len().saturating_sub(prefix)
        && suffix < next.len().saturating_sub(prefix)
        && previous[previous.len() - 1 - suffix] == next[next.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let start = u32::try_from(prefix.saturating_mul(5)).unwrap_or(u32::MAX);
    let delete_count = u32::try_from(
        previous
            .len()
            .saturating_sub(prefix)
            .saturating_sub(suffix)
            .saturating_mul(5),
    )
    .unwrap_or(u32::MAX);
    let data = next[prefix..next.len() - suffix].to_vec();
    vec![SemanticTokensEdit {
        start,
        delete_count,
        data: (!data.is_empty()).then_some(data),
    }]
}

#[cfg(test)]
mod semantic_tokens_delta_tests {
    use super::{LspSemanticToken, semantic_tokens_delta_edits};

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
        assert!(semantic_tokens_delta_edits(&tokens, &tokens).is_empty());
    }

    #[test]
    fn delta_offsets_use_flat_five_integer_units() {
        let previous = vec![token(0), token(2), token(4)];
        let next = vec![token(0), token(7), token(4)];
        let edits = semantic_tokens_delta_edits(&previous, &next);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].start, 5);
        assert_eq!(edits[0].delete_count, 5);
        assert_eq!(edits[0].data.as_deref(), Some(&[token(7)][..]));
    }
}

fn semantic_token_type_index(token_type: SemanticTokenType) -> u32 {
    SemanticTokenType::ALL
        .iter()
        .position(|candidate| *candidate == token_type)
        .map_or(0, |index| u32::try_from(index).expect("legend fits u32"))
}

/// Removes LSP snippet placeholders (`$0`, `$1`, …) so a snippet-shaped insert text can be
/// delivered as plain text to clients without snippet support. Placeholder lines left empty by
/// the removal are dropped so the block skeleton stays tidy.
///
/// Snippet bodies carry relative indentation only, because snippet-capable clients re-indent
/// multi-line snippets to the insertion line. A plain-text edit has no such re-indenting, so the
/// absolute leading whitespace of the insertion line is re-applied to every continuation line.
pub(crate) fn strip_snippet_placeholders(text: &str, base_indent: &str) -> String {
    let stripped = ide::snippet_plain_text(text);
    stripped
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            if index == 0 {
                line.to_owned()
            } else {
                format!("{base_indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Returns the leading spaces and tabs on the line containing a byte offset.
fn line_base_indent(source: &str, position: usize) -> String {
    let mut position = position.min(source.len());
    while position > 0 && !source.is_char_boundary(position) {
        position -= 1;
    }
    let line_start = source[..position].rfind('\n').map_or(0, |index| index + 1);
    let prefix = &source[line_start..position];
    if prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
        prefix.to_owned()
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// Transparent localisation
// ---------------------------------------------------------------------------

/// Resolves a transcode request path: an absolute path, or a `file:`/`pdcloc:` URI sharing
/// `file:` path semantics (the extension addresses the decoded view by its real twin).
fn transcode_target_path(raw: &str) -> Result<std::path::PathBuf, RpcError> {
    let path = if raw.starts_with("file:") || raw.starts_with("pdcloc:") {
        FileUri::parse(raw)
            .and_then(|uri| uri.to_path())
            .map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("cannot parse transcode path URI {raw}: {error}"),
                )
            })?
    } else {
        std::path::PathBuf::from(raw)
    };
    if !path.is_absolute() {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("transcode path must be absolute: {raw}"),
        ));
    }
    Ok(path)
}

fn transcode_profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Localisation => "localisation",
        Profile::Script => "script",
    }
}

/// Manual conversion is all-or-nothing; refusal metadata never carries output bytes.
fn file_conversion_result(result: Result<Vec<u8>, transcode::FileConversionError>) -> Value {
    match result {
        Ok(bytes) => json!({ "bytes": encode_hex(&bytes) }),
        Err(transcode::FileConversionError::InvalidUtf8) => {
            json!({ "refused": "invalidUtf8" })
        }
        Err(transcode::FileConversionError::BrokenEscape { byte_index }) => {
            json!({ "refused": "brokenEscape", "offsets": [byte_index] })
        }
        Err(transcode::FileConversionError::Unencodable { error }) => json!({
            "refused": "unencodable",
            "points": error.unencodable.iter().map(|point| json!({
                "codePoint": point.code_point,
                "byteIndex": point.byte_index,
            })).collect::<Vec<_>>(),
        }),
    }
}

/// Lowercases hex, matching the differential-vector wire convention used across the
/// transcode tooling.
fn encode_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        output.push(HEX_DIGITS[usize::from(byte & 0x0F)] as char);
    }
    output
}

/// Strict even-length lowercase-or-uppercase hex decoder.
fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(pairs.len());
    for &[high, low] in pairs {
        let high = (high as char).to_digit(16)?;
        let low = (low as char).to_digit(16)?;
        output.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(output)
}
#[cfg(test)]
mod pagination_tests {
    use super::*;
    use crate::tests::{first_party_host, temp_workspace_dir};
    use engine::{SourceRoot, SourceRootId, WorkspaceChange};
    use text::AbsPath;

    fn context(host: &engine::AnalysisHost) -> SnapshotRequestContext {
        SnapshotRequestContext::new(
            host.snapshot(),
            CancellationToken::new(),
            Default::default(),
            Arc::new(HashSet::new()),
            Arc::new(BTreeMap::new()),
            Arc::new(GlobIncludePatterns::default()),
            Arc::new(SemanticTokensCache::default()),
        )
    }

    #[test]
    fn named_queries_page_without_repeating_winners_and_reject_stale_revisions() {
        let (root, _) = temp_workspace_dir();
        for directory in [
            "common/scripted_effects",
            "events",
            "localisation",
            "common/custom_gui",
        ] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        let definitions = (0..55)
            .map(|n| format!("query_page_effect_{n} = {{ add_prestige = 1 }}\n"))
            .collect::<String>();
        std::fs::write(root.join("common/scripted_effects/pages.txt"), definitions).unwrap();
        let localisation = format!(
            "\u{feff}l_english:\n{}",
            (0..55)
                .map(|n| format!(" query_page_{n}:0 \"Page {n}\"\n"))
                .collect::<String>()
        );
        std::fs::write(root.join("localisation/pages_l_english.yml"), localisation).unwrap();
        std::fs::write(root.join("common/custom_gui/empty.txt"), "").unwrap();
        std::fs::write(root.join("events/outside_profile.md"), "Notes").unwrap();
        std::fs::write(
            root.join("events/caller.txt"),
            format!(
                "country_event = {{ id = query_page.1 hidden = yes immediate = {{ {} }} }}",
                "query_page_effect_0 = yes ".repeat(60)
            ),
        )
        .unwrap();
        let mut host = first_party_host();
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        )]));
        host.refresh_source_roots().unwrap();
        let query = context(&host);
        let revision = query.snapshot.revision();
        for (method, base, array, expected) in [
            (
                "pdc/symbolSearch",
                json!({"query":"query_page_effect","limit":17}),
                "symbols",
                55,
            ),
            (
                "pdc/localisationSearch",
                json!({"key":"query_page_","keyMatch":"prefix","limit":17}),
                "hits",
                55,
            ),
            (
                "pdc/symbolReferences",
                json!({"name":"query_page_effect_0","kind":"scripted_effect","limit":17}),
                "references",
                61,
            ),
        ] {
            let mut params = base;
            let mut found = Vec::new();
            loop {
                let page = query.dispatch(method, Some(&params)).unwrap();
                found.extend(page[array].as_array().unwrap().iter().cloned());
                let Some(next) = page["nextOffset"].as_u64() else {
                    break;
                };
                params["offset"] = json!(next);
                params["revision"] = json!(revision);
            }
            assert_eq!(found.len(), expected, "{method}");
            let unique = found
                .iter()
                .map(Value::to_string)
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(unique.len(), expected, "{method}");
            params["offset"] = json!(1);
            params["revision"] = json!(revision + 1);
            assert_eq!(
                query.dispatch(method, Some(&params)).unwrap_err().code,
                -32801
            );
        }
        let first = query
            .dispatch(
                "pdc/ruleSearch",
                Some(&json!({"context":"effect","key":"add_prestige","limit":1})),
            )
            .unwrap();
        let next = first["nextOffset"]
            .as_u64()
            .expect("multiple applicable rules");
        let second = query.dispatch("pdc/ruleSearch", Some(&json!({"context":"effect","key":"add_prestige","limit":1,"offset":next,"revision":revision}))).unwrap();
        assert_ne!(first["rules"][0]["id"], second["rules"][0]["id"]);
        let summary = query.dispatch("pdc/workspaceSummary", None).unwrap();
        assert_eq!(summary["roots"][0]["id"], 1);
        assert_eq!(summary["scan"]["rootIds"], json!([1]));
        assert!(
            summary["scan"]["excludedEntries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| std::path::Path::new(item["path"].as_str().unwrap())
                    .ends_with(std::path::Path::new("events").join("outside_profile.md")))
        );
        let files = query.dispatch("pdc/workspaceFiles", None).unwrap();
        assert!(
            files["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["logicalPath"] == "common/custom_gui/empty.txt")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
