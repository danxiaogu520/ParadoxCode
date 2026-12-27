//! Editor-neutral diagnostics and language-feature queries.
//!
//! The analysis crate owns all semantic decisions. `pdc` only converts the DTOs in this
//! module to protocol values, which keeps the same behaviour available to the CLI and tests.

mod completion;
mod diagnostics;
mod hover;
mod hover_card;
mod insertion;
mod ir_queries;
mod ir_semantic;
mod ir_template;
mod load_warnings;
mod localisation;
mod localisation_text;
mod lua;
mod messages;
mod mission;
mod navigation;
mod quick_fix;
mod reader;
mod resolution;
pub mod search;
mod semantic;
mod semantic_tokens;
mod suggest;
mod support;
mod template_contracts;
mod template_parse;
mod template_presence;
mod template_recursion;
mod transcode;
mod types;

pub use completion::{
    complete, complete_for_protocol_with_cancellation, complete_with_cancellation, completion,
    completion_resolve,
};

/// Compiles entry constraints while the workspace is being prepared. Later
/// edits validate each cached result's positive and negative fact receipts.
pub fn prewarm_completion<E>(
    snapshot: &engine::AnalysisSnapshot,
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<usize, E> {
    let mut definitions = std::collections::BTreeSet::new();
    for definition in snapshot.index().definitions_iter() {
        checkpoint()?;
        if semantic::dynamic_definition_type(snapshot, &definition.kind) {
            definitions.insert(resolution::symbol_key(
                snapshot,
                &definition.kind,
                &definition.name,
            ));
        }
    }
    let facts = ir_semantic::WorkspaceFacts { snapshot };
    for (kind, name) in &definitions {
        checkpoint()?;
        hir::template_scope::entry_scopes(snapshot.ir(), &facts, kind, name, checkpoint)?;
        ir_template::prewarm_template_boundary(snapshot, kind, name, checkpoint)?;
        semantic::prewarm_definition_snippet(snapshot, kind, name);
    }
    Ok(definitions.len())
}
pub use diagnostics::{
    analyze, analyze_document, analyze_source_file, diagnostics, diagnostics_with_cancellation,
    source_file_diagnostics_with_cancellation, text_diagnostics_with_cancellation,
};
pub use hover::{hover, hover_with_cancellation};
pub use hover_card::{
    EventCardAssets, HoverCard, HoverCardAsset, HoverCardEvent, HoverCardEventOption,
    HoverCardMission, MissionCardAssets, event_preview_with_cancellation,
    hover_card_with_cancellation, texture_preview_with_cancellation,
};
pub use localisation::{
    LocalisationKeyMatch, LocalisationSearchHit, LocalisationSearchResult,
    localisation_search_page_with_cancellation, localisation_search_with_cancellation,
    scripted_localisation_names, scripted_localisation_names_with_cancellation,
};
pub use navigation::{
    definition, definition_with_cancellation, document_symbols, document_symbols_with_cancellation,
    prepare_rename, prepare_rename_with_cancellation, references, references_with_cancellation,
    rename, rename_with_cancellation, symbol_kinds_for_name, symbol_references_with_cancellation,
    workspace_symbols, workspace_symbols_with_cancellation,
};
pub use quick_fix::{CodeFix, MAX_QUICK_FIXES, quick_fixes_with_cancellation};
pub use resolution::localisation_values_by_key;
pub use semantic_tokens::{
    semantic_tokens, semantic_tokens_in_range_with_cancellation, semantic_tokens_with_cancellation,
};
/// Describes a compiled matcher for the protocol rule browser.
pub fn ir_matcher_description(ir: &rules::ir::RulesIr, matcher: rules::ir::MatcherId) -> String {
    ir_semantic::describe(ir, matcher)
}

pub use hir::analysis::Validation as TemplateValidation;

pub use types::{
    AnalysisResult, CancellationToken, Cancelled, CompletionItem, CompletionKind, CompletionResult,
    Diagnostic, DiagnosticCertainty, DiagnosticCode, DiagnosticProvenance, DiagnosticTag,
    FileAnalysis, Hover, Location, PrepareRenameResult, PreviewTarget, QuickFix, ReferenceInfo,
    RelatedLocation, RenameError, RenameFailure, SemanticToken, SemanticTokenType, Severity,
    Symbol, WorkspaceEditPlan, WorkspaceSymbol, WorkspaceTextEdit,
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
