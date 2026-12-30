//! Generated definitions at disk call sites. Reuse the original script
//! frontend only after replaying its symbol reads against this snapshot.

use super::*;
use std::sync::Weak;

struct TemplateInputs {
    ir: Weak<rules::ir::RulesIr>,
    files: BTreeMap<SourceFileId, ParsedInput>,
    bytes: usize,
    properties: usize,
}

impl TemplateInputs {
    fn new(snapshot: &AnalysisSnapshot) -> Self {
        Self {
            ir: Arc::downgrade(&snapshot.ir_handle()),
            files: BTreeMap::new(),
            bytes: 0,
            properties: 0,
        }
    }

    fn validated(
        &self,
        snapshot: &AnalysisSnapshot,
        id: SourceFileId,
        state: &engine::FileState,
    ) -> Option<ParsedInput> {
        let previous = self.files.get(&id)?;
        if !std::ptr::eq(self.ir.as_ptr(), snapshot.ir())
            || !std::ptr::eq(previous.profile.as_ref(), snapshot.game_profile())
            || !Arc::ptr_eq(&state.source, &previous.source)
            || previous.path.as_ref()? != &snapshot.source_files().get(&id)?.logical_path
        {
            return None;
        }
        let facts = crate::ir::queries::SnapshotSymbolFacts { snapshot };
        previous
            .hir
            .as_ref()?
            .symbol_facts_match(&facts)
            .then(|| previous.clone())
    }

    fn retain(&mut self, id: SourceFileId, input: ParsedInput) {
        let Some(hir) = &input.hir else {
            return;
        };
        let bytes = self.bytes + input.source.len();
        let properties = self.properties + hir.properties().len();
        if self.files.len() < 16 && bytes <= 384 * 1024 && properties <= 16_384 {
            self.files.insert(id, input);
            self.bytes = bytes;
            self.properties = properties;
        }
    }
}

/// Include every possible template owner, even masked and duplicate definitions.
/// An extra candidate is harmless because the full analysis chooses the winner.
fn template_owner_keys(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<Option<rustc_hash::FxHashSet<u64>>, Cancelled> {
    let mut used = rustc_hash::FxHashSet::default();
    for (_, state) in snapshot.resident_file_states() {
        cancellation.checkpoint()?;
        if let Some(names) = &state.template_argument_owners {
            used.extend(names.iter().copied());
            if used.len() > 65_536 {
                return Ok(None);
            }
        }
    }
    let mut keys = rustc_hash::FxHashSet::default();
    if used.is_empty() {
        return Ok(Some(keys));
    }
    let disk = snapshot.index().shards.values().flat_map(|shard| {
        shard
            .dynamic_definitions
            .iter()
            .filter_map(|summary| Some((summary.name.as_str(), summary.template.as_deref()?)))
    });
    let open = snapshot
        .documents()
        .values()
        .filter_map(|doc| doc.hir())
        .flat_map(|hir| {
            hir.dynamic_templates()
                .iter()
                .map(|template| (template.name.as_str(), template))
        });
    for (name, template) in disk.chain(open) {
        cancellation.checkpoint()?;
        let key = engine::FileState::argument_owner_key(name);
        // The ordinary consumer also ignores templates without structural
        // reads. Test the actual body here, outside the active-owner memo:
        // duplicate definitions may have different bodies.
        if used.contains(&key)
            && !keys.contains(&key)
            && crate::ir::template::has_structural_reads(template, snapshot)
        {
            keys.insert(key);
        }
    }
    Ok(Some(keys))
}

/// Ordinary disk declarations are already indexed. Only the projected
/// declarations from consumed templates need a separate pass. With no open
/// documents all inputs belong to the index, including the template owners.
/// A live document can change both callers and owners, even without a file ID.
pub(crate) fn disk_template_definitions(
    snapshot: &AnalysisSnapshot,
    overlay_files: &BTreeSet<SourceFileId>,
    cancellation: &CancellationToken,
) -> Result<Arc<Vec<Symbol>>, Cancelled> {
    cancellation.checkpoint()?;
    let (domain, key) = if snapshot.documents().is_empty() {
        (
            engine::CacheDomain::Index,
            "workspace-symbols:disk-generated",
        )
    } else {
        (
            engine::CacheDomain::Documents,
            "workspace-symbols:generated",
        )
    };
    let revision = snapshot.revision();
    if let Some(definitions) = snapshot.query_cache().get(revision, key) {
        return Ok(definitions);
    }
    let previous = snapshot.query_cache().previous_input::<TemplateInputs>();
    let mut inputs = TemplateInputs::new(snapshot);
    let owners = template_owner_keys(snapshot, cancellation)?;
    let mut semantic = SemanticFile::default();
    // Sorting by the deduplication key is stable, so ties still retain the
    // earliest caller. Wait for the list to double between compactions to
    // bound temporary storage for repeated definitions and avoid quadratic
    // work across many small files.
    const MIN_BATCH: usize = 8192;
    let mut next_batch = MIN_BATCH;
    for (id, state) in snapshot.resident_file_states() {
        cancellation.checkpoint()?;
        // A generated definition is visible only if its selection can map
        // back to a scalar argument of an actual template invocation. Full
        // reference/rename queries must still inspect unmappable occurrences.
        if overlay_files.contains(&id) {
            continue;
        }
        if let (Some(keys), Some(names)) = (&owners, &state.template_argument_owners)
            && !names.iter().any(|name| keys.contains(name))
        {
            continue;
        }
        if let Some(input) = previous
            .as_ref()
            .and_then(|files| files.validated(snapshot, id, state))
            .or_else(|| input_for_source_file(snapshot, id))
            && input.format == parser::FileFormat::Script
        {
            append_template_semantics(
                snapshot,
                &input,
                &mut semantic,
                cancellation,
                Projection::Definitions,
            )?;
            if semantic.definitions.len() >= next_batch {
                sort_definitions(&mut semantic.definitions);
                next_batch = MIN_BATCH.max(semantic.definitions.len().saturating_mul(2));
            }
            inputs.retain(id, input);
        }
    }
    cancellation.checkpoint()?;
    sort_definitions(&mut semantic.definitions);
    cancellation.checkpoint()?;
    snapshot
        .query_cache()
        .retain_input(revision, Arc::new(inputs));
    let definitions = Arc::new(semantic.definitions);
    if !cacheable_definitions(&definitions) {
        return Ok(definitions);
    }
    cancellation.checkpoint()?;
    snapshot
        .query_cache()
        .insert(revision, domain, key.to_owned(), definitions.clone());
    Ok(definitions)
}
