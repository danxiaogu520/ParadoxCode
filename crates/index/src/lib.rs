//! Workspace symbol index and the persistent `.pdcindex` cache.
//!
//! This layer lowers scanned files into per-file index shards, aggregates them into the
//! workspace index, and persists/loads whole-workspace `.pdcindex` caches. It also owns the
//! per-document analysis state (`FileState`, `DocumentSnapshot`) built by the pipeline.

use std::cell::Cell;

mod documents;
mod overlay;
mod stabilization;
pub use stabilization::{
    FactStabilizationReport, SymbolDependency, SymbolFactSource, affected_fact_readers,
    stabilize_symbol_dependent_files,
};
mod index;
pub use overlay::symbols::{OverlaySymbolMemo, OverlaySymbols};
mod pipeline;
pub use overlay::facts::{
    OverlayFactBudget, OverlayFactReport, OverlayFactTransaction, OverlayReplay,
    affected_overlay_fact_readers, affected_overlay_readers_with_shards, stabilize_overlay_facts,
    stabilize_overlay_facts_with_memo,
};

pub use documents::{DocumentSnapshot, FileState, ParsedSource, PreparedDocument};
pub use index::{
    Definition, DefinitionNameVersion, DynamicDefinitionSummary, DynamicParameterSignature,
    FileIndexShard, FlagWrite, FlagWriteIndex, FlagWriteMembership, LocalisationPreviewMap,
    LocalisationPreviewMapIter, PositionMap, PositionMapIter, Reference, WorkspaceIndex,
};
pub use pipeline::relower_document_snapshot;
pub use pipeline::{
    IndexSymbolFacts, SourceLoadContext, SourceReadJob, build_file_state,
    build_file_state_with_cache, build_file_state_with_ir, build_file_state_with_ir_and_facts,
    empty_file_state, load_source_files, load_source_files_if_changed, logical_path_for_document,
    parse_source, position_ranges_for_state, prepare_document_snapshot,
    prepare_document_snapshot_cancellable, prepare_document_snapshot_incremental_with_ir,
    prepare_document_snapshot_with_ir, prepare_document_snapshot_with_ir_and_facts,
    shard_for_source, staged_overlay_document, unparsed_document,
};

thread_local! {
    static PIPELINE_COUNTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

#[doc(hidden)]
pub fn record_pipeline_parse() {
    PIPELINE_COUNTS.with(|counts| {
        let (parses, lowers) = counts.get();
        counts.set((parses.saturating_add(1), lowers));
    });
}

#[doc(hidden)]
pub fn record_pipeline_lower() {
    PIPELINE_COUNTS.with(|counts| {
        let (parses, lowers) = counts.get();
        counts.set((parses, lowers.saturating_add(1)));
    });
}

#[doc(hidden)]
pub fn reset_pipeline_counts() {
    PIPELINE_COUNTS.set((0, 0));
}

#[doc(hidden)]
pub fn pipeline_counts() -> (usize, usize) {
    PIPELINE_COUNTS.get()
}
