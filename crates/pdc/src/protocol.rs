use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use engine::{AnalysisSnapshot, DocumentError, DocumentId};
use ide::{
    CancellationToken, Cancelled, CompletionKind, Diagnostic, DiagnosticCode, DiagnosticTag,
    Location, RelatedLocation, RenameError, RenameFailure, Severity, diagnostics_with_cancellation,
};
use lsp_types::{
    CancelParams, CompletionItemKind, Diagnostic as LspDiagnostic, DiagnosticSeverity,
    Location as LspLocation, MessageType, NumberOrString, Position as LspPosition,
    Range as LspRange, ShowMessageParams, SymbolKind, Uri,
};
use rules::RulesError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use text::{LineIndex, PositionRange, TextRange};

use crate::server::{InFlightInitialize, InFlightRequest};
use crate::uri::FileUri;
use crate::{
    INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, JSON_RPC_VERSION, MAX_PUBLISHED_DIAGNOSTICS,
    REQUEST_CANCELLED,
};

/// Errors raised by the server transport or process lifecycle.
#[derive(Debug)]
pub enum LspError {
    /// The underlying transport failed.
    Io(io::Error),
    /// A JSON message could not be decoded or encoded.
    Json(serde_json::Error),
    /// The message framing or process lifecycle was invalid.
    Protocol(String),
    /// The explicitly requested EU4 rules artifact failed validation.
    Rules(RulesError),
    /// The client exited without first sending `shutdown`.
    ExitWithoutShutdown,
}

impl fmt::Display for LspError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "LSP transport I/O error: {error}"),
            Self::Json(error) => write!(formatter, "invalid LSP JSON message: {error}"),
            Self::Protocol(message) => write!(formatter, "LSP protocol error: {message}"),
            Self::Rules(error) => write!(formatter, "LSP rules error: {error}"),
            Self::ExitWithoutShutdown => formatter.write_str("LSP exit received before shutdown"),
        }
    }
}

impl std::error::Error for LspError {}

impl From<io::Error> for LspError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for LspError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<RulesError> for LspError {
    fn from(error: RulesError) -> Self {
        Self::Rules(error)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum RequestId {
    Number(i64),
    String(String),
}

impl RequestId {
    pub(crate) fn parse(value: &Value) -> Result<Self, RpcError> {
        if let Some(number) = value.as_i64() {
            return Ok(Self::Number(number));
        }
        if let Some(string) = value.as_str() {
            return Ok(Self::String(string.to_owned()));
        }
        Err(RpcError::new(
            INVALID_REQUEST,
            "request id must be a string or integer",
        ))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}
pub(crate) fn diagnostic_result_counts(total: usize, maximum: usize) -> (usize, usize) {
    if total <= maximum {
        (total, 0)
    } else {
        let retained = maximum.saturating_sub(1);
        (retained, total - retained)
    }
}

pub(crate) fn is_snapshot_request(method: &str) -> bool {
    matches!(
        method,
        "textDocument/completion"
            | "completionItem/resolve"
            | "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/references"
            | "textDocument/prepareRename"
            | "textDocument/rename"
            | "textDocument/codeAction"
            | "textDocument/documentSymbol"
            | "textDocument/semanticTokens/full"
            | "textDocument/semanticTokens/full/delta"
            | "textDocument/semanticTokens/range"
            | "textDocument/formatting"
            | "workspace/symbol"
            | "pdc/workspaceDiagnostics"
            | "pdc/editorSearchContext"
            | "pdc/editorSearch"
            | "pdc/editorSearchReferences"
            | "pdc/editorSearchDetail"
            | "pdc/workspaceFiles"
            | "pdc/classifyPaths"
            | "pdc/textDiagnostics"
            | "pdc/transcodeDecode"
            | "pdc/transcodeEncode"
            | "pdc/missionPreview"
            | "pdc/hoverCard"
            | "pdc/guiPreview"
            | "pdc/eventTargets"
            | "pdc/eventPreview"
            | "pdc/ruleSearch"
            | "pdc/localisationSearch"
            | "pdc/symbolSearch"
            | "pdc/symbolReferences"
            | "pdc/workspaceSummary"
            | "pdc/analyzerInfo"
    )
}

pub(crate) fn is_snapshot_request_message(message: &Value) -> bool {
    message
        .as_object()
        .and_then(|object| object.get("method"))
        .and_then(Value::as_str)
        .is_some_and(is_snapshot_request)
}

pub(crate) fn is_execute_command_message(message: &Value) -> bool {
    message
        .as_object()
        .and_then(|object| object.get("method"))
        .and_then(Value::as_str)
        == Some("workspace/executeCommand")
}

pub(crate) fn is_initialize_control_message(message: &Value) -> bool {
    message
        .as_object()
        .and_then(|object| object.get("method"))
        .and_then(Value::as_str)
        .is_some_and(|method| matches!(method, "$/cancelRequest" | "exit"))
}

pub(crate) fn is_exit_notification(message: &Value) -> bool {
    message
        .as_object()
        .and_then(|object| object.get("method"))
        .and_then(Value::as_str)
        == Some("exit")
}

pub(crate) fn cancel_request_from_notification(
    message: &Value,
    in_flight: &HashMap<RequestId, InFlightRequest>,
) {
    let Some(object) = message.as_object() else {
        return;
    };
    if object.get("method").and_then(Value::as_str) != Some("$/cancelRequest") {
        return;
    }
    let Ok(params) = typed_params::<CancelParams>(object.get("params"), "cancel request") else {
        return;
    };
    let request_id = request_id_from_lsp(params.id);
    if let Some(request) = in_flight.get(&request_id) {
        request.cancellation.cancel();
    }
}

pub(crate) fn cancel_initialize_from_notification(
    message: &Value,
    in_flight: Option<&InFlightInitialize>,
) {
    let Some(in_flight) = in_flight else { return };
    let Some(object) = message.as_object() else {
        return;
    };
    if object.get("method").and_then(Value::as_str) != Some("$/cancelRequest") {
        return;
    }
    let Ok(params) = typed_params::<CancelParams>(object.get("params"), "cancel request") else {
        return;
    };
    if request_id_from_lsp(params.id) == in_flight.request_id {
        in_flight.cancellation.cancel();
    }
}

/// Converts diagnostics for one snapshot document while applying both category suppression and
/// user-selected severity remapping. The raw analysis values are adjusted before publication so
/// truncation and all downstream aggregate counts observe the effective severity.
pub(crate) fn diagnostic_values_with_ignored_and_overrides(
    snapshot: &AnalysisSnapshot,
    id: &DocumentId,
    cancellation: &CancellationToken,
    ignored: &HashSet<String>,
    overrides: &BTreeMap<String, Option<Severity>>,
) -> Option<Value> {
    let values = snapshot.document(id).map_or_else(Vec::new, |document| {
        let diagnostics = diagnostics_with_cancellation(snapshot, id, cancellation)
            .ok()
            .unwrap_or_default();
        diagnostic_values_for_text_with_ignored_and_overrides(
            diagnostics,
            Some(snapshot),
            document.line_index(),
            document.text(),
            ignored,
            overrides,
        )
    });
    serde_json::to_value(values).ok()
}

#[cfg(test)]
pub(crate) fn diagnostic_values_for_text(
    diagnostics: Vec<Diagnostic>,
    line_index: &LineIndex,
    text: &str,
) -> Vec<LspDiagnostic> {
    diagnostic_values_for_text_with_ignored_and_overrides(
        diagnostics,
        None,
        line_index,
        text,
        &HashSet::new(),
        &BTreeMap::new(),
    )
}

#[cfg(test)]
pub(crate) fn diagnostic_values_for_text_with_ignored(
    diagnostics: Vec<Diagnostic>,
    line_index: &LineIndex,
    text: &str,
    ignored: &HashSet<String>,
) -> Vec<LspDiagnostic> {
    diagnostic_values_for_text_with_ignored_and_overrides(
        diagnostics,
        None,
        line_index,
        text,
        ignored,
        &BTreeMap::new(),
    )
}

pub(crate) fn diagnostic_values_for_text_with_ignored_and_overrides(
    diagnostics: Vec<Diagnostic>,
    snapshot: Option<&AnalysisSnapshot>,
    line_index: &LineIndex,
    text: &str,
    ignored: &HashSet<String>,
    overrides: &BTreeMap<String, Option<Severity>>,
) -> Vec<LspDiagnostic> {
    let diagnostics = filter_diagnostics_with_ignored_and_overrides(
        diagnostics,
        line_index,
        text,
        ignored,
        overrides,
    );
    filtered_diagnostic_values(diagnostics, snapshot, line_index, text)
}

/// Render already-filtered results without re-reading source directives or
/// reapplying settings to each code action and workspace publication.
pub(crate) fn filtered_diagnostic_values(
    diagnostics: Vec<Diagnostic>,
    snapshot: Option<&AnalysisSnapshot>,
    line_index: &LineIndex,
    text: &str,
) -> Vec<LspDiagnostic> {
    let lang = snapshot
        .map(AnalysisSnapshot::ui_language)
        .unwrap_or_default();
    let (retained, omitted) =
        diagnostic_result_counts(diagnostics.len(), MAX_PUBLISHED_DIAGNOSTICS);
    let mut locations = snapshot.map(LocationRenderer::new);
    let mut values = diagnostics
        .into_iter()
        .take(retained)
        .map(|diagnostic| {
            let severity = match diagnostic.severity.lsp_number() {
                1 => Some(DiagnosticSeverity::ERROR),
                2 => Some(DiagnosticSeverity::WARNING),
                3 => Some(DiagnosticSeverity::INFORMATION),
                4 => Some(DiagnosticSeverity::HINT),
                _ => None,
            };
            let fix_data = diagnostic
                .fixes
                .iter()
                .map(|fix| {
                    json!({
                        "title": fix.title,
                        "range": range_to_lsp(line_index, text, fix.range),
                        "newText": fix.new_text,
                    })
                })
                .collect::<Vec<_>>();
            // Notes and the violated constraint render as extra message
            // lines; every editor shows them without extra machinery.
            let mut message = diagnostic.message;
            if let Some(expected) = diagnostic.expected.as_deref() {
                message.push_str(lang.pick("\nexpected ", "\n应为："));
                message.push_str(expected);
            }
            for note in &diagnostic.notes {
                message.push('\n');
                message.push_str(note);
            }
            let related_information =
                related_information_for(locations.as_mut(), &diagnostic.related);
            let mut value = LspDiagnostic::new(
                range_to_lsp(line_index, text, diagnostic.range),
                severity,
                Some(NumberOrString::String(diagnostic.code.as_str().to_owned())),
                Some("ide".to_owned()),
                message,
                related_information,
                None,
            );
            value.code_description = code_description_for(diagnostic.code);
            value.tags = lsp_tags(&diagnostic.tags);
            // Certainty is current client-facing metadata; internal rule provenance never
            // crosses the LSP boundary.
            let mut metadata = json!({
                "certainty": diagnostic.certainty.as_str(),
            });
            if !fix_data.is_empty() {
                metadata["fixes"] = Value::Array(fix_data);
            }
            value.data = Some(metadata);
            value
        })
        .collect::<Vec<_>>();
    if omitted > 0 {
        // Anchor the marker on the last retained diagnostic instead of (0,0):
        // a squiggle at the top of the file points at nothing.
        let anchor = values
            .last()
            .map_or(LspRange::default(), |value| value.range);
        values.push(LspDiagnostic::new(
            anchor,
            Some(DiagnosticSeverity::INFORMATION),
            Some(NumberOrString::String("DiagnosticsTruncated".to_owned())),
            Some("pdc".to_owned()),
            text::localized!(
                lang,
                "{omitted} more diagnostics were omitted (showing the first {retained})",
                "已省略另外 {omitted} 条诊断（仅显示前 {retained} 条）"
            ),
            None,
            None,
        ));
    }
    values
}

/// Converts related locations to LSP related information; unresolvable
/// locations (no snapshot, or an indexed file without a URI) are dropped so
/// the diagnostic still publishes.
fn related_information_for(
    locations: Option<&mut LocationRenderer<'_>>,
    related: &[RelatedLocation],
) -> Option<Vec<lsp_types::DiagnosticRelatedInformation>> {
    let locations = locations?;
    let values = related
        .iter()
        .filter_map(|item| {
            Some(lsp_types::DiagnosticRelatedInformation {
                location: locations.render(&item.location)?,
                message: item.message.clone(),
            })
        })
        .collect::<Vec<_>>();
    (values.len() == related.len()).then_some(values)
}

/// Base URL of the per-code diagnostic documentation; each code anchors to
/// its own section.
const DIAGNOSTIC_DOCS_URL: &str =
    "https://github.com/danxiaogu520/ParadoxCode/blob/main/crates/ide/DIAGNOSTICS.md";

/// Returns the documentation link editors show next to the diagnostic code.
fn code_description_for(code: DiagnosticCode) -> Option<lsp_types::CodeDescription> {
    static LINKS: std::sync::LazyLock<HashMap<DiagnosticCode, lsp_types::CodeDescription>> =
        std::sync::LazyLock::new(|| {
            DiagnosticCode::ALL
                .iter()
                .filter_map(|&code| {
                    let href = format!(
                        "{DIAGNOSTIC_DOCS_URL}#{}",
                        code.as_str().to_ascii_lowercase()
                    )
                    .parse::<Uri>()
                    .ok()?;
                    Some((code, lsp_types::CodeDescription { href }))
                })
                .collect()
        });
    LINKS.get(&code).cloned()
}

/// Converts editor-neutral tags to their wire representation.
fn lsp_tags(tags: &[DiagnosticTag]) -> Option<Vec<lsp_types::DiagnosticTag>> {
    (!tags.is_empty()).then(|| {
        tags.iter()
            .map(|tag| match tag {
                DiagnosticTag::Unnecessary => lsp_types::DiagnosticTag::UNNECESSARY,
                DiagnosticTag::Deprecated => lsp_types::DiagnosticTag::DEPRECATED,
            })
            .collect()
    })
}

/// Applies workspace and source-level diagnostic suppressions before publication. Keeping this
/// as a reusable raw-diagnostic pass lets workspace-wide validation aggregate the same filtered
/// categories without duplicating the inline-directive rules.
pub(crate) fn filter_diagnostics_with_ignored_and_overrides(
    diagnostics: Vec<Diagnostic>,
    line_index: &LineIndex,
    text: &str,
    ignored: &HashSet<String>,
    overrides: &BTreeMap<String, Option<Severity>>,
) -> Vec<Diagnostic> {
    let filter = DiagnosticFilter::new(line_index, text, ignored, overrides);
    diagnostics
        .into_iter()
        .filter_map(|d| filter.apply(d))
        .collect()
}

type InlineIgnores = HashMap<u32, HashSet<DiagnosticCode>>;

/// Reuse the same directive scan across diagnostics from the same source.
/// Empty batches and globally ignored codes never need the source scan.
pub(crate) struct DiagnosticFilter<'a> {
    line_index: &'a LineIndex,
    text: &'a str,
    ignored: &'a HashSet<String>,
    overrides: &'a BTreeMap<String, Option<Severity>>,
    inline: std::cell::OnceCell<Option<InlineIgnores>>,
}

impl<'a> DiagnosticFilter<'a> {
    pub(crate) fn new(
        line_index: &'a LineIndex,
        text: &'a str,
        ignored: &'a HashSet<String>,
        overrides: &'a BTreeMap<String, Option<Severity>>,
    ) -> Self {
        Self {
            line_index,
            text,
            ignored,
            overrides,
            inline: std::cell::OnceCell::new(),
        }
    }

    pub(crate) fn apply(&self, diagnostic: Diagnostic) -> Option<Diagnostic> {
        if self.ignored.contains(diagnostic.code.as_str()) {
            return None;
        }
        let diagnostic = apply_severity_override(diagnostic, self.overrides)?;
        if let Some(directives) = self
            .inline
            .get_or_init(|| extract_inline_ignored_codes(self.text))
            && let Some(position) = self
                .line_index
                .position(self.text, diagnostic.range.start())
            && inline_diagnostic_suppressed(
                directives,
                position.line.saturating_add(1),
                diagnostic.code,
            )
        {
            return None;
        }
        Some(diagnostic)
    }
}

fn apply_severity_override(
    mut diagnostic: Diagnostic,
    overrides: &BTreeMap<String, Option<Severity>>,
) -> Option<Diagnostic> {
    match overrides.get(diagnostic.code.as_str()) {
        Some(None) => None,
        Some(Some(severity)) => {
            diagnostic.severity = *severity;
            Some(diagnostic)
        }
        None => Some(diagnostic),
    }
}

/// The inline suppression directive accepted by CWTools-compatible source comments.
const INLINE_IGNORE_DIRECTIVE: &str = "cwtools-ignore";

/// Extracts one-based source-line directives without requiring comments to survive parsing.
/// Check directive names only at comment markers, including multiple markers on a line.
fn extract_inline_ignored_codes(text: &str) -> Option<InlineIgnores> {
    if !text.contains('#') {
        return None;
    }
    let mut directives = HashMap::new();
    for (line_index, line) in text.lines().enumerate() {
        let mut codes = None;
        for (index, _) in line.match_indices('#') {
            let rest = &line[index + 1..];
            let after = rest.trim_start();
            let Some(head) = after.get(..INLINE_IGNORE_DIRECTIVE.len()) else {
                continue;
            };
            if !head.eq_ignore_ascii_case(INLINE_IGNORE_DIRECTIVE) {
                continue;
            }
            let trailing = after
                .get(INLINE_IGNORE_DIRECTIVE.len()..)
                .unwrap_or_default();
            if trailing
                .chars()
                .next()
                .is_some_and(|character| !character.is_whitespace() && character != '#')
            {
                continue;
            }
            let values = trailing
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(DiagnosticCode::parse_name)
                .collect::<HashSet<_>>();
            codes = Some(values);
            break;
        }
        if let Some(codes) = codes {
            directives.insert(
                u32::try_from(line_index)
                    .unwrap_or(u32::MAX)
                    .saturating_add(1),
                codes,
            );
        }
    }
    (!directives.is_empty()).then_some(directives)
}

/// A directive on a line suppresses the named category on that line and its immediate neighbours.
/// This supports both trailing comments and a standalone comment beside the offending line.
fn inline_diagnostic_suppressed(
    directives: &InlineIgnores,
    line: u32,
    code: DiagnosticCode,
) -> bool {
    let start = line.saturating_sub(1);
    let end = line.saturating_add(1);
    let mut candidate = start;
    while candidate <= end {
        if directives
            .get(&candidate)
            .is_some_and(|codes| codes.contains(&code))
        {
            return true;
        }
        if candidate == u32::MAX {
            break;
        }
        candidate = candidate.saturating_add(1);
    }
    false
}

// json! serializes embedded Values into new trees. Move large payloads into
// their envelopes so the transport thread does not copy every leaf.
pub(crate) fn success_response(id: Value, result: Value) -> Value {
    let mut response = json!({"jsonrpc": JSON_RPC_VERSION, "id": id});
    response["result"] = result;
    response
}

pub(crate) fn diagnostics_notification(uri: &str, values: Value, version: Option<i64>) -> Value {
    let mut message = json!({
        "jsonrpc": JSON_RPC_VERSION,
        "method": "textDocument/publishDiagnostics",
        "params": {"uri": uri},
    });
    message["params"]["diagnostics"] = values;
    if let Some(version) = version {
        message["params"]["version"] = json!(version);
    }
    message
}

/// Same wire shape as [`diagnostics_notification`] for workspace publications
/// whose diagnostics the validation worker already serialized once; embedding
/// the `RawValue` avoids rebuilding a `Value` tree per published file.
pub(crate) fn raw_diagnostics_notification(
    uri: &str,
    diagnostics: &serde_json::value::RawValue,
) -> Value {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "method": "textDocument/publishDiagnostics",
        "params": {"uri": uri, "diagnostics": diagnostics},
    })
}

pub(crate) fn log_message_notification(typ: MessageType, message: String) -> Value {
    let typ = match typ {
        MessageType::ERROR => 1,
        MessageType::WARNING => 2,
        MessageType::INFO => 3,
        MessageType::LOG => 4,
        _ => 3,
    };
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "method": "window/logMessage",
        "params": {"type": typ, "message": message},
    })
}

pub(crate) fn show_warning_notification(message: String) -> Value {
    let params = ShowMessageParams {
        typ: MessageType::WARNING,
        message,
    };
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "method": "window/showMessage",
        "params": params,
    })
}

pub(crate) fn show_info_notification(message: String) -> Value {
    let params = ShowMessageParams {
        typ: MessageType::INFO,
        message,
    };
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "method": "window/showMessage",
        "params": params,
    })
}

pub(crate) fn completion_kind(kind: CompletionKind) -> CompletionItemKind {
    match kind {
        CompletionKind::Key => CompletionItemKind::PROPERTY,
        CompletionKind::Command => CompletionItemKind::METHOD,
        // LSP has no dedicated dynamic-definition kind; scripted definitions are template functions.
        CompletionKind::DynamicDefinition => CompletionItemKind::FUNCTION,
        CompletionKind::Value => CompletionItemKind::VALUE,
        CompletionKind::EnumMember => CompletionItemKind::ENUM_MEMBER,
        CompletionKind::Scope => CompletionItemKind::VARIABLE,
        CompletionKind::Symbol => CompletionItemKind::FUNCTION,
        CompletionKind::Localisation => CompletionItemKind::REFERENCE,
        CompletionKind::DynamicParameter => CompletionItemKind::VARIABLE,
        CompletionKind::Folder => CompletionItemKind::FOLDER,
    }
}

pub(crate) fn symbol_kind(kind: &str) -> SymbolKind {
    match kind {
        "localisation" => SymbolKind::STRING,
        "event" => SymbolKind::FUNCTION,
        "scripted_effect" | "scripted_trigger" => SymbolKind::NAMESPACE,
        _ => SymbolKind::VARIABLE,
    }
}

pub(crate) fn range_to_lsp(index: &LineIndex, text: &str, range: TextRange) -> LspRange {
    let start = index.position(text, range.start()).unwrap_or_default();
    let end = index.position(text, range.end()).unwrap_or(start);
    LspRange::new(
        LspPosition::new(start.line, start.character),
        LspPosition::new(end.line, end.character),
    )
}

pub(crate) fn cached_position_range_to_lsp(range: PositionRange) -> LspRange {
    LspRange::new(
        LspPosition::new(range.start.line, range.start.character),
        LspPosition::new(range.end.line, range.end.character),
    )
}

pub(crate) fn location_range_to_lsp(snapshot: &AnalysisSnapshot, location: &Location) -> LspRange {
    range_to_lsp_for_location(snapshot, location, location.range)
}

pub(crate) fn range_to_lsp_for_location(
    snapshot: &AnalysisSnapshot,
    location: &Location,
    range: TextRange,
) -> LspRange {
    if let Some(document) = location.document.as_ref()
        && let Some(document) = snapshot.document(document)
    {
        return range_to_lsp(document.line_index(), document.text(), range);
    }
    if let Some(file) = location.file.and_then(|file| snapshot.source_text(file)) {
        let index = LineIndex::new(file);
        return range_to_lsp(&index, file, range);
    }
    if let Some(file) = location.file
        && let Some(position_range) = snapshot.index().position_for(file, range)
    {
        return cached_position_range_to_lsp(position_range);
    }
    LspRange::default()
}

pub(crate) fn location_uri(snapshot: &AnalysisSnapshot, location: &Location) -> Option<Uri> {
    Some(if let Some(document) = location.document.as_ref() {
        document.as_str().parse::<Uri>().ok()?
    } else if let Some(file) = location
        .file
        .and_then(|file| snapshot.source_files().get(&file))
    {
        FileUri::from_path(&file.physical_path)
            .ok()?
            .as_str()
            .parse::<Uri>()
            .ok()?
    } else if let (Some(root), Some(path)) = (snapshot.workspace_root(), location.path.as_ref()) {
        FileUri::from_path(&root.join(path.as_str()))
            .ok()?
            .as_str()
            .parse::<Uri>()
            .ok()?
    } else {
        return None;
    })
}

pub(crate) fn location_to_lsp(
    snapshot: &AnalysisSnapshot,
    location: &Location,
) -> Option<LspLocation> {
    Some(LspLocation::new(
        location_uri(snapshot, location)?,
        location_range_to_lsp(snapshot, location),
    ))
}

/// Consecutive references and edits usually target one disk file. Keep just
/// that file's URI and line starts for this response, never across revisions.
pub(crate) struct LocationRenderer<'a> {
    snapshot: &'a AnalysisSnapshot,
    disk: Option<DiskLocations<'a>>,
}

struct DiskLocations<'a> {
    id: engine::SourceFileId,
    uri: Uri,
    source: &'a str,
    lines: LineIndex,
}

impl<'a> LocationRenderer<'a> {
    pub(crate) fn new(snapshot: &'a AnalysisSnapshot) -> Self {
        Self {
            snapshot,
            disk: None,
        }
    }

    pub(crate) fn render(&mut self, location: &Location) -> Option<LspLocation> {
        if location.document.is_none()
            && let Some(id) = location.file
        {
            if let Some(disk) = &self.disk
                && disk.id == id
            {
                return Some(LspLocation::new(
                    disk.uri.clone(),
                    range_to_lsp(&disk.lines, disk.source, location.range),
                ));
            }
            if let Some(source) = self.snapshot.source_text(id)
                && self.snapshot.source_files().contains_key(&id)
            {
                let uri = location_uri(self.snapshot, location)?;
                let lines = LineIndex::new(source);
                let range = range_to_lsp(&lines, source, location.range);
                self.disk = Some(DiskLocations {
                    id,
                    uri: uri.clone(),
                    source,
                    lines,
                });
                return Some(LspLocation::new(uri, range));
            }
        }
        // Overlays already carry a line index. Textless dependencies use
        // persisted positions and path-only locations retain their fallback.
        location_to_lsp(self.snapshot, location)
    }
}

pub(crate) fn document_error(error: DocumentError) -> RpcError {
    RpcError {
        code: INVALID_PARAMS,
        message: error.to_string(),
    }
}

pub(crate) fn rename_error(lang: text::UiLanguage, error: RenameError) -> RpcError {
    let message = match lang {
        text::UiLanguage::English => format!("rename unavailable: {error}"),
        text::UiLanguage::Chinese => {
            let reason = match error {
                RenameError::Incomplete => "模板引用或源位置映射不完整",
                RenameError::NoSymbol => "光标未指向可重命名的符号",
                RenameError::Unresolved => "找不到符号的唯一定义",
                RenameError::Ambiguous => "符号有多个定义",
                RenameError::ReadOnly => "符号定义在只读源中",
                RenameError::InvalidName => "新名称不是有效的 PDX 标识符",
                RenameError::Conflict => "新名称与其他定义冲突",
            };
            format!("无法重命名：{reason}")
        }
    };
    RpcError {
        code: INVALID_PARAMS,
        message,
    }
}

pub(crate) fn cancelled_error(_: Cancelled) -> RpcError {
    RpcError::new(REQUEST_CANCELLED, "request was cancelled")
}

pub(crate) fn rename_failure(lang: text::UiLanguage, error: RenameFailure) -> RpcError {
    match error {
        RenameFailure::Cancelled => cancelled_error(Cancelled),
        RenameFailure::Rejected(error) => rename_error(lang, error),
    }
}

pub(crate) fn typed_params<'a, T: Deserialize<'a>>(
    params: Option<&'a Value>,
    context: &'static str,
) -> Result<T, RpcError> {
    T::deserialize(params.unwrap_or(&Value::Null)).map_err(|error| RpcError {
        code: INVALID_PARAMS,
        message: format!("invalid {context} params: {error}"),
    })
}

pub(crate) fn typed_value<T: Serialize>(
    value: T,
    context: &'static str,
) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|error| RpcError {
        code: INTERNAL_ERROR,
        message: format!("failed to serialize {context}: {error}"),
    })
}

pub(crate) fn request_id_from_lsp(id: NumberOrString) -> RequestId {
    match id {
        NumberOrString::Number(value) => RequestId::Number(i64::from(value)),
        NumberOrString::String(value) => RequestId::String(value),
    }
}

pub(crate) fn parse_file_uri_str(uri: &str) -> Result<PathBuf, RpcError> {
    FileUri::parse(uri)
        .and_then(|uri| uri.to_path())
        .map_err(|_| {
            RpcError::new(
                INVALID_PARAMS,
                "only file:// and pdcloc:// URIs are supported",
            )
        })
}

/// Builds the serialized `file://` URI of a scanned source file.
pub(crate) fn disk_file_uri(path: &Path) -> Result<String, RpcError> {
    FileUri::from_path(path)
        .map(FileUri::into_string)
        .map_err(|error| {
            RpcError::new(
                INTERNAL_ERROR,
                format!("source path has no file URI: {error}"),
            )
        })
}

impl RpcError {
    pub(crate) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn response(&self, id: Value) -> Value {
        json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": id,
            "error": {"code": self.code, "message": self.message},
        })
    }
}

#[cfg(test)]
mod tests;
