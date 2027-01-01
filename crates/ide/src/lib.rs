//! Editor-neutral diagnostics and language-feature queries.
//!
//! The analysis crate owns all semantic decisions. `pdc` only converts the DTOs in this
//! module to protocol values, which keeps the same behaviour available to the CLI and tests.

mod completion;
mod diagnostics;
mod hover;
mod insertion;
mod ir;
mod localisation;
mod lua;
mod messages;
mod mission;
pub use mission::mission_preview_diagnostics;
mod name_search;
mod navigation;
#[path = "diagnostics/fixes.rs"]
mod quick_fix;
mod reader;
mod resolution;
pub mod search;
mod semantic;
#[path = "semantic/tokens.rs"]
mod semantic_tokens;
mod suggest;
mod support;
mod template;
mod transcode;
mod types;
mod warnings;

pub use completion::{
    complete, complete_for_protocol_with_cancellation, complete_with_cancellation, completion,
    completion_resolve, prewarm_completion, prewarm_completion_parallel,
};

/// Releases this worker's local snapshot references after a request. Long-lived
/// threads can otherwise keep earlier overlay syntax trees alive while idle.
/// The host's shared caches remain available for subsequent requests.
pub fn release_worker_views() {
    ir::queries::release_local_facts();
    semantic::release_local_membership();
}

pub use diagnostics::{
    analyze, analyze_document, analyze_source_file, diagnostics, diagnostics_with_cancellation,
    source_file_diagnostics_with_cancellation, text_diagnostics_with_cancellation,
};
pub use hover::card::{
    EventCardAssets, HoverCard, HoverCardAsset, HoverCardEvent, HoverCardEventOption,
    HoverCardMission, MissionCardAssets, event_preview_with_cancellation,
    hover_card_with_cancellation, texture_preview_with_cancellation,
};
pub use hover::{hover, hover_with_cancellation};
pub use localisation::{
    LocalisationKeyMatch, LocalisationSearchHit, LocalisationSearchResult,
    localisation_search_page_with_cancellation, localisation_search_with_cancellation,
    scripted_localisation_names, scripted_localisation_names_with_cancellation,
};
pub use navigation::{
    definition, definition_with_cancellation, document_symbols, document_symbols_with_cancellation,
    prepare_rename, prepare_rename_with_cancellation, references, references_with_cancellation,
    rename, rename_with_cancellation, symbol_kinds_for_name, symbol_references_with_cancellation,
    visit_workspace_symbols, visit_workspace_symbols_by_kind, workspace_symbols,
    workspace_symbols_with_cancellation,
};
pub use quick_fix::{
    CodeFix, MAX_QUICK_FIXES, quick_fixes_for_diagnostics, quick_fixes_with_cancellation,
    safe_fixes,
};
pub use resolution::localisation_values_by_key;
pub use semantic_tokens::{
    semantic_tokens, semantic_tokens_in_range_with_cancellation, semantic_tokens_with_cancellation,
};
/// Describes a compiled matcher for the protocol rule browser.
pub fn ir_matcher_description(ir: &rules::ir::RulesIr, matcher: rules::ir::MatcherId) -> String {
    ir::semantic::describe(text::UiLanguage::English, ir, matcher)
}

pub use hir::analysis::Validation as TemplateValidation;

pub use types::{
    AnalysisResult, CancellationToken, Cancelled, CompletionItem, CompletionKind, CompletionResult,
    Diagnostic, DiagnosticCertainty, DiagnosticCode, DiagnosticProvenance, DiagnosticTag,
    FileAnalysis, FixApplicability, FixInput, Hover, Location, PrepareRenameResult, PreviewTarget,
    QuickFix, ReferenceInfo, RelatedLocation, RenameError, RenameFailure, SemanticToken,
    SemanticTokenType, Severity, Symbol, WorkspaceEditPlan, WorkspaceSymbol, WorkspaceTextEdit,
};

// These crate-visible re-exports keep the existing in-crate test and helper paths stable while
// allowing the implementation to live in responsibility-oriented modules.
#[cfg(test)]
pub(crate) use resolution::ALL_SEMANTICS_CALLS;
#[cfg(test)]
pub(crate) use support::input_for_document;
#[cfg(test)]
mod tests;

pub use insertion::snippet_plain_text;
