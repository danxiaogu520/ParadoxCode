use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};

use engine::{DocumentId, SourceFileId};
use hir::Scope;
use parser::FileFormat;
use text::{LogicalPath, TextRange};

/// Shared cooperative-cancellation state for editor-neutral analysis queries.
///
/// Clones observe the same flag. Query implementations check it while traversing workspace and
/// semantic rule data so protocol adapters can stop obsolete work without introducing protocol types here.
#[derive(Clone, Debug)]
pub struct CancellationToken {
    pub(crate) cancelled: Arc<AtomicBool>,
    #[cfg(test)]
    pub(crate) remaining_checkpoints: Arc<AtomicUsize>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            remaining_checkpoints: Arc::new(AtomicUsize::new(usize::MAX)),
        }
    }
}

impl CancellationToken {
    /// Creates an uncancelled token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks this token and every clone as cancelled.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Reports whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn checkpoint(&self) -> Result<(), Cancelled> {
        #[cfg(test)]
        {
            // Keep this update compatible with the minimum supported Rust version.
            let mut remaining = self.remaining_checkpoints.load(Ordering::Acquire);
            while remaining != usize::MAX && remaining > 0 {
                match self.remaining_checkpoints.compare_exchange_weak(
                    remaining,
                    remaining - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(actual) => remaining = actual,
                }
            }
            if remaining == 0 {
                self.cancel();
            }
        }
        if self.is_cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    #[cfg(test)]
    pub(crate) fn cancel_after(checkpoints: usize) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            remaining_checkpoints: Arc::new(AtomicUsize::new(checkpoints)),
        }
    }
}

/// Marker returned when a cooperative analysis query stops early.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cancelled;

pub(crate) fn uncancelled<T>(result: Result<T, Cancelled>) -> T {
    match result {
        Ok(value) => value,
        Err(Cancelled) => unreachable!("a fresh cancellation token cannot be cancelled"),
    }
}

pub use crate::diagnostics::code::DiagnosticCode;

/// Severity used by editor-neutral diagnostics.
///
/// Keeping this as a domain type prevents rule/compiler integer values from leaking through the
/// analysis API. Conversion to the LSP's numeric representation happens in `pdc`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Severity {
    Error,
    Warning,
    Information,
    Hint,
}

impl Severity {
    /// Converts to the LSP diagnostic severity numbering.
    #[must_use]
    pub const fn lsp_number(self) -> u8 {
        match self {
            Self::Error => 1,
            Self::Warning => 2,
            Self::Information => 3,
            Self::Hint => 4,
        }
    }

    /// Converts a validated rule severity (1..=3), conservatively treating unknown values as
    /// errors at the analysis boundary.
    #[must_use]
    pub const fn from_rule_number(value: u8) -> Self {
        match value {
            2 => Self::Warning,
            3 => Self::Information,
            4 => Self::Hint,
            _ => Self::Error,
        }
    }

    /// Downgrades a diagnostic by one level, preserving the information/hint ceiling.
    #[must_use]
    pub const fn saturating_add(self, amount: u8) -> Self {
        let mut number = self.lsp_number();
        let mut remaining = amount;
        while remaining > 0 && number < 4 {
            number += 1;
            remaining -= 1;
        }
        match number {
            2 => Self::Warning,
            3 => Self::Information,
            4 => Self::Hint,
            _ => Self::Error,
        }
    }
}

impl PartialEq<u8> for Severity {
    fn eq(&self, other: &u8) -> bool {
        self.lsp_number() == *other
    }
}

impl PartialEq<Severity> for u8 {
    fn eq(&self, other: &Severity) -> bool {
        *self == other.lsp_number()
    }
}

/// Confidence in the diagnostic's semantic conclusion.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DiagnosticCertainty {
    /// The parser/rule set proves the issue for the current context.
    Certain,
    /// The conclusion depends on a known but context-sensitive scope transition.
    Contextual,
    /// The conclusion was inferred from a fallback, path, or dynamic symbol.
    Inferred,
    /// Analysis could not establish enough information to decide.
    Unresolved,
}

impl DiagnosticCertainty {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Certain => "certain",
            Self::Contextual => "contextual",
            Self::Inferred => "inferred",
            Self::Unresolved => "unresolved",
        }
    }
}

/// Structured provenance attached to a semantic diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagnosticProvenance {
    pub rule_id: Option<String>,
    pub context: Option<String>,
    pub source_file: Option<String>,
    pub source_line: Option<u32>,
    /// JSON pointer of a compiled IR declaration.
    pub source_pointer: Option<String>,
}

/// Information that only the author can provide. No edit is applied until
/// the client has the answer and can check the source document version.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FixInput {
    /// Condition inside a new limit block.
    Condition,
    /// Text and destination in the author's localisation files.
    Localisation { key: String, language: String },
}

/// Whether a proposed edit can be applied without user input or review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FixApplicability {
    Safe,
    RequiresReview,
    RequiresInput(FixInput),
}

impl FixApplicability {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::RequiresReview => "requiresReview",
            Self::RequiresInput(_) => "requiresInput",
        }
    }
}

/// An editor-neutral source edit suggested by a diagnostic.
///
/// The analysis layer owns the semantic decision and only returns a bounded, explicit
/// replacement. Protocol adapters convert the UTF-8 range to the editor's native position
/// representation and never infer edits from the diagnostic message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuickFix<T = String> {
    /// Short action title shown by the editor.
    pub title: T,
    /// Source range to replace.
    pub range: TextRange,
    /// Replacement text, already escaped for the source language. For input
    /// actions this is a template, empty for a separate localisation file.
    pub new_text: String,
    /// Whether this is the single confident resolution, mapped to the
    /// protocol's preferred-action flag.
    pub preferred: bool,
    /// A preferred suggestion can still require human review.
    pub applicability: FixApplicability,
}

impl<T> QuickFix<T> {
    /// Creates a replacement edit.
    #[must_use]
    pub fn replace(title: T, range: TextRange, new_text: String) -> Self {
        Self {
            title,
            range,
            new_text,
            preferred: false,
            applicability: FixApplicability::RequiresReview,
        }
    }

    /// Creates a replacement edit that is the confident resolution of its
    /// diagnostic, such as a did-you-mean spelling correction.
    #[must_use]
    pub fn suggestion(title: T, range: TextRange, new_text: String) -> Self {
        Self {
            preferred: true,
            ..Self::replace(title, range, new_text)
        }
    }

    #[must_use]
    pub fn with_applicability(mut self, applicability: FixApplicability) -> Self {
        self.applicability = applicability;
        self
    }
}

/// Editor rendering hints, mirroring the protocol's diagnostic tags.
///
/// Tags change presentation only (strikethrough, dimming); they never
/// alter severity or suppress a finding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticTag {
    /// The flagged source is redundant, such as an occurrence past a quota.
    Unnecessary,
    /// The flagged usage belongs to a deprecated declaration.
    Deprecated,
}

impl DiagnosticTag {
    /// Returns the stable wire number (LSP tag values).
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Unnecessary => 1,
            Self::Deprecated => 2,
        }
    }
}

impl DiagnosticProvenance {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            rule_id: None,
            context: None,
            source_file: None,
            source_line: None,
            source_pointer: None,
        }
    }
}

/// An editor-neutral diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic<T = String> {
    /// Stable category.
    pub code: DiagnosticCode,
    /// Domain severity. Protocol adapters convert this to their wire representation.
    pub severity: Severity,
    /// Source range.
    pub range: TextRange,
    /// Structured reason during analysis, localized text after rendering.
    pub message: T,
    /// Confidence in the conclusion, independent of severity.
    pub certainty: DiagnosticCertainty,
    /// Secondary explanation lines; protocol adapters append these to the
    /// message as additional lines.
    pub notes: Vec<T>,
    /// The constraint the source violated, phrased for users and shared with
    /// hover labels (for example "a country scope").
    pub expected: Option<T>,
    /// Locations that give the finding context, such as the earlier
    /// definition a later one shadows.
    pub related: Vec<RelatedLocation<T>>,
    /// Editor rendering hints (redundant or deprecated source).
    pub tags: Vec<DiagnosticTag>,
    /// Optional internal rule/source provenance for explainability.
    pub provenance: Option<DiagnosticProvenance>,
    /// Proposed source edits that directly address this diagnostic.
    pub fixes: Vec<QuickFix<T>>,
}

/// One contextual location attached to a diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelatedLocation<T = String> {
    /// Where the related symbol or token lives.
    pub location: Location,
    /// Why the location matters, such as "earlier definition".
    pub message: T,
}

impl<T> Diagnostic<T> {
    /// Creates a diagnostic with the certainty appropriate to its category.
    #[must_use]
    pub fn new(code: DiagnosticCode, severity: Severity, range: TextRange, message: T) -> Self {
        Self {
            code,
            severity,
            range,
            message,
            certainty: match code {
                DiagnosticCode::ConditionalScope => DiagnosticCertainty::Contextual,
                DiagnosticCode::AnalysisIncomplete | DiagnosticCode::DynamicDefinitionCycle => {
                    DiagnosticCertainty::Unresolved
                }
                _ => DiagnosticCertainty::Certain,
            },
            notes: Vec::new(),
            expected: None,
            related: Vec::new(),
            tags: Vec::new(),
            provenance: None,
            fixes: Vec::new(),
        }
    }

    /// Sets the confidence independently from the severity.
    #[must_use]
    pub const fn with_certainty(mut self, certainty: DiagnosticCertainty) -> Self {
        self.certainty = certainty;
        self
    }

    /// Appends one secondary explanation line.
    #[must_use]
    pub fn with_note(mut self, note: T) -> Self {
        self.notes.push(note);
        self
    }

    /// States the constraint the source violated.
    #[must_use]
    pub fn with_expected(mut self, expected: T) -> Self {
        self.expected = Some(expected);
        self
    }

    /// Attaches one contextual location.
    #[must_use]
    pub fn with_related(mut self, related: RelatedLocation<T>) -> Self {
        self.related.push(related);
        self
    }

    /// Attaches one editor rendering hint.
    #[must_use]
    pub fn with_tag(mut self, tag: DiagnosticTag) -> Self {
        self.tags.push(tag);
        self
    }

    /// Attaches structured provenance.
    #[must_use]
    pub fn with_provenance(mut self, provenance: DiagnosticProvenance) -> Self {
        self.provenance = Some(provenance);
        self
    }

    /// Attaches one source edit to this diagnostic.
    #[must_use]
    pub fn with_fix(mut self, fix: QuickFix<T>) -> Self {
        self.fixes.push(fix);
        self
    }
}

/// An editor-neutral source location.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Location {
    /// The open document containing the location, when applicable.
    pub document: Option<DocumentId>,
    /// The indexed disk file containing the location, when applicable.
    pub file: Option<SourceFileId>,
    /// Logical path relative to its source root.
    pub path: Option<LogicalPath>,
    /// Source range of the location.
    pub range: TextRange,
}

/// A document or workspace symbol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Symbol {
    /// Symbol spelling.
    pub name: String,
    /// Rule-defined symbol kind, such as `event` or `localisation`.
    pub kind: String,
    /// Full symbol range.
    pub range: TextRange,
    /// Exact name range used by navigation.
    pub selection_range: TextRange,
    /// Symbol location.
    pub location: Location,
}

/// A completion item returned by the editor-neutral query layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionItem {
    /// Explicit protocol insertion semantics; literal dollar signs never imply a snippet.
    pub is_snippet: bool,
    /// Template validation and the shared conditional binding witness, when applicable.
    pub template_evidence: Option<TemplateCompletionEvidence>,
    /// Label shown to the user.
    pub label: String,
    /// Stable broad item kind.
    pub kind: CompletionKind,
    /// Short semantic detail.
    pub detail: String,
    /// Optional documentation.
    pub documentation: Option<String>,
    /// Range to replace.
    pub replacement_range: TextRange,
    /// Text inserted into the document.
    pub insert_text: String,
    /// Lower values sort first.
    pub sort_score: u32,
    /// Whether the item is deprecated.
    pub deprecated: bool,
    /// Opaque token used by `completionItem/resolve` to re-derive documentation on demand.
    pub resolve_data: Option<String>,
}

/// Evidence for one Template completion proposal. A witness excludes the edited parameter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateCompletionEvidence {
    /// Valid, rejected, or unresolved under the current specialization.
    pub validation: hir::analysis::Validation,
    /// Other bindings that must be supplied for this proposal to satisfy all usage sites.
    pub witness: std::collections::BTreeMap<String, String>,
    /// Container interpretations supporting this proposal, within the returned revision.
    pub interpretations: Vec<TemplateInterpretation>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateInterpretation {
    pub schema: usize,
    pub fields: Vec<usize>,
    pub container: TextRange,
    pub conditional: bool,
}

/// Broad completion item categories independent of LSP enum values.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CompletionKind {
    /// A property or structural key.
    Key,
    /// A script command or trigger predicate.
    Command,
    /// A workspace-defined `scripted_effect` or `scripted_trigger` definition.
    DynamicDefinition,
    /// A scalar value without a more specific semantic category.
    Value,
    /// A member of a statically declared enum.
    EnumMember,
    /// A scope expression such as `this`, `root`, or a scope link.
    Scope,
    /// A symbol from the workspace index.
    Symbol,
    /// A localisation key.
    Localisation,
    /// A parameter declared by a dynamic definition.
    DynamicParameter,
    /// A directory offered while drilling down a path-shaped value.
    Folder,
}

/// Completion query output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletionResult {
    /// Snapshot revision used by the query.
    pub revision: u64,
    /// Replacement-aware candidates.
    pub items: Vec<CompletionItem>,
    /// Coverage of the requested candidate/semantic query.
    pub coverage: hir::analysis::AnalysisCoverage,
}

/// A resolved symbol an editor can preview on demand.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreviewTarget {
    /// Localised title already resolved for the text hover, when present.
    pub title: Option<String>,
    /// The key and exact location supplying the localized title.
    pub title_source: Option<(String, Location)>,
    /// Required localisation keys missing in the preview language.
    pub missing_localisation: Vec<String>,
    /// Event scope declared by the definition, when available.
    pub event_type: Option<String>,
    /// Source layer and dependency identity of the definition.
    pub source_name: String,
    /// Prerequisite ID and whether multiple definitions share its priority.
    pub prerequisite_issues: Vec<(String, bool)>,
    /// Event or mission symbol kind.
    pub kind: String,
    /// Identity within the definition file.
    pub id: String,
    /// Definition's selection range and source.
    pub location: Location,
}

/// Hover information returned by the query layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hover {
    /// Optional navigation action. Resolving this never loads visual assets.
    pub preview: Option<PreviewTarget>,
    /// Plain-text content; clients may render it as Markdown.
    pub contents: String,
    /// Source links whose ranges are converted by the editor protocol adapter.
    pub links: Vec<HoverLink>,
    /// Token range that produced the hover.
    pub range: Option<TextRange>,
    /// Coverage of the constraints explained by this hover.
    pub coverage: hir::analysis::AnalysisCoverage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HoverLink {
    pub label: String,
    pub destination: String,
    pub location: Location,
}

/// One source-ranged semantic token produced by the editor-neutral highlighting query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticToken {
    /// Source range covered by the token.
    pub range: TextRange,
    /// Stable classification used by the protocol legend.
    pub token_type: SemanticTokenType,
    /// Whether this token introduces a local definition (an `@name` variable in key position).
    pub definition: bool,
}

/// Stable semantic token types. The ordering of [`Self::ALL`] is the protocol legend contract:
/// protocol adapters must preserve it and must not invent additional types.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SemanticTokenType {
    /// A line comment.
    Comment,
    /// A quoted or bare scalar value.
    String,
    /// A numeric scalar.
    Number,
    /// A `yes`/`no` scalar.
    Boolean,
    /// A script operator such as `=` or `==`.
    Operator,
    /// A property key that is not a rule-known key.
    Property,
    /// A property key known to the rule database or profile.
    Function,
    /// A control-flow key such as `if`, `limit`, or `not`.
    Keyword,
    /// A header-block header such as `rgb { … }`.
    Type,
    /// An `@name` scripted variable.
    Variable,
    /// A `$name$` parameter or a parameter-block condition.
    Parameter,
}

impl SemanticTokenType {
    /// Legend order; clients receive indices into this list.
    pub const ALL: [Self; 11] = [
        Self::Comment,
        Self::String,
        Self::Number,
        Self::Boolean,
        Self::Operator,
        Self::Property,
        Self::Function,
        Self::Keyword,
        Self::Type,
        Self::Variable,
        Self::Parameter,
    ];

    /// Returns the stable wire-facing legend name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Operator => "operator",
            Self::Property => "property",
            Self::Function => "function",
            Self::Keyword => "keyword",
            Self::Type => "type",
            Self::Variable => "variable",
            Self::Parameter => "parameter",
        }
    }
}

/// The exact identifier range accepted by a prepare-rename request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrepareRenameResult {
    /// The name token that the editor should select.
    pub range: TextRange,
    /// The current spelling shown in clients that support a placeholder.
    pub placeholder: String,
}

/// One editor-neutral text edit in a rename plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceTextEdit {
    /// The source location to replace.  Rename only produces locations in writable project
    /// files or open overlays.
    pub location: Location,
    /// The replacement identifier.
    pub new_text: String,
}

/// A complete, immutable rename transaction plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceEditPlan {
    /// Snapshot revision used to produce the plan.
    pub revision: u64,
    /// Non-overlapping edits, grouped by target by protocol adapters and ordered backwards within
    /// each target so a client can safely apply them.
    pub edits: Vec<WorkspaceTextEdit>,
}

/// Reasons a semantic rename is refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RenameError {
    /// Template reference discovery or inverse source mapping is unfinished.
    Incomplete,
    /// The cursor is not on a known definition or reference.
    NoSymbol,
    /// The cursor resolves to no definition.
    Unresolved,
    /// The cursor or a target name has multiple valid definitions.
    Ambiguous,
    /// The selected definition belongs to Vanilla, a dependency, or another read-only source.
    ReadOnly,
    /// The requested replacement is not a single PDX identifier token.
    InvalidName,
    /// The replacement would create a same-priority or otherwise disallowed definition conflict.
    Conflict,
}

/// Failure from a cancellable rename query.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenameFailure {
    /// The caller cancelled the query before it completed.
    Cancelled,
    /// Semantic safety checks rejected the requested rename.
    Rejected(RenameError),
}

impl From<Cancelled> for RenameFailure {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<RenameError> for RenameFailure {
    fn from(error: RenameError) -> Self {
        Self::Rejected(error)
    }
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Incomplete => "Template reference closure or source mapping is incomplete",
            Self::NoSymbol => "cursor is not on a renameable symbol",
            Self::Unresolved => "symbol has no unique definition",
            Self::Ambiguous => "symbol has multiple definitions",
            Self::ReadOnly => "symbol is defined in a read-only source",
            Self::InvalidName => "new name is not a valid PDX identifier",
            Self::Conflict => "new name conflicts with another definition",
        })
    }
}

/// A fully analysed file snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileAnalysis {
    /// Coverage of generated facts and diagnostic queries for this file.
    pub coverage: hir::analysis::AnalysisCoverage,
    /// Snapshot revision used by the query.
    pub revision: u64,
    /// Open document identity, if this is an overlay query.
    pub document: Option<DocumentId>,
    /// Disk file identity, if one exists.
    pub file: Option<SourceFileId>,
    /// Parsed frontend, if the file is a supported text frontend.
    pub format: Option<FileFormat>,
    /// Current conservative scope.
    pub scope: Scope,
    /// Diagnostics for this file.
    pub diagnostics: Vec<Diagnostic>,
    /// Definitions declared by this file.
    pub symbols: Vec<Symbol>,
    /// References found in this file.
    pub references: Vec<ReferenceInfo>,
}

/// A semantic reference exposed for tests and editor-neutral consumers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceInfo {
    /// Reference kind.
    pub kind: String,
    /// Referenced spelling.
    pub name: String,
    /// Source location.
    pub location: Location,
}

/// A workspace-symbol result with the same shape as a document symbol.
pub type WorkspaceSymbol = Symbol;

/// Result shell retained for compatibility with the original analysis facade.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnalysisResult {
    /// Snapshot revision used to produce the result.
    pub revision: u64,
    /// Conservative scope until a file is lowered.
    pub scope: Scope,
    /// Diagnostics from currently open overlays.
    pub diagnostics: Vec<Diagnostic>,
}
