use crate::resolution::*;
use crate::support::*;
use crate::types::*;
use engine::{AnalysisSnapshot, DocumentId, DocumentSource};
use text::TextSize;

/// Resolves the symbol at a position. Ambiguous and unresolved references deliberately return no
/// location so a client can never be sent to an arbitrary candidate.
#[must_use]
pub fn definition(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
) -> Vec<Location> {
    uncancelled(definition_with_cancellation(
        snapshot,
        document,
        position,
        &CancellationToken::new(),
    ))
}

/// Resolves a definition with cooperative cancellation checkpoints.
pub fn definition_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Vec<Location>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(Vec::new());
    };
    if let Some((definition, _)) = local_parameter_target(&input, position) {
        return Ok(vec![local_location(&input, definition.name_range)]);
    }
    // Definition navigation only needs the semantic facts at the cursor and the indexed
    // candidates for that one symbol. Building `all_semantics` here would clone every cached
    // Vanilla definition/reference into a temporary workspace before resolving a single target.
    let all = document_semantic_workspace(snapshot, document, &input, cancellation)?;
    let Some((kind, name)) = symbol_at(&all, document, position) else {
        return Ok(rule_localisation_locations(
            snapshot, &input, &all, position,
        ));
    };
    let resolution = resolve_symbol(snapshot, &all, &kind, &name);
    // Cache indexes contain the normal definition/reference shards. If a profile-specific
    // semantic definition exists only inside an unopened disk file (for example a quoted-script
    // construct that is intentionally not persisted), retain the old exhaustive fallback.
    let resolution = if matches!(&resolution, Resolution::Missing) {
        let exhaustive = all_semantics(snapshot, cancellation)?;
        resolve_symbol(snapshot, &exhaustive, &kind, &name)
    } else {
        resolution
    };
    Ok(match resolution {
        Resolution::Unique(definition) => vec![definition_selection_location(&definition)],
        Resolution::Missing => Vec::new(),
    })
}

/// Rule keys and enum literals can point to display text without becoming editable references.
fn rule_localisation_locations(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    workspace: &SemanticWorkspace,
    position: TextSize,
) -> Vec<Location> {
    let Some(hir) = input.hir.as_deref() else {
        return Vec::new();
    };
    for property in hir.properties() {
        let is_key = contains(property.key_range, position);
        let spelling = if is_key {
            &property.key
        } else if let Some(scalar) = property
            .scalar
            .as_ref()
            .filter(|v| contains(v.range, position))
        {
            &scalar.value
        } else {
            continue;
        };
        let Some(fact) = hir.field_fact_at(property.key_range) else {
            continue;
        };
        let mut locations = Vec::new();
        for id in &fact.fields {
            for (_, key) in snapshot.ir().field_localisation_keys(*id, is_key, spelling) {
                if let Resolution::Unique(def) =
                    resolve_symbol(snapshot, workspace, "localisation", &key)
                {
                    let location = definition_selection_location(&def);
                    if !locations.contains(&location) {
                        locations.push(location);
                    }
                }
            }
        }
        return locations;
    }
    Vec::new()
}

/// Returns resolved references for the symbol at a position.
#[must_use]
pub fn references(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    include_declaration: bool,
) -> Vec<Location> {
    uncancelled(references_with_cancellation(
        snapshot,
        document,
        position,
        include_declaration,
        &CancellationToken::new(),
    ))
}

/// Resolves references with cooperative cancellation checkpoints.
pub fn references_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    include_declaration: bool,
    cancellation: &CancellationToken,
) -> Result<Vec<Location>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(Vec::new());
    };
    if let Some((definition, _)) = local_parameter_target(&input, position) {
        let Some(hir) = input.hir.as_deref() else {
            return Ok(Vec::new());
        };
        let mut result = Vec::new();
        if include_declaration {
            result.push(local_location(&input, definition.name_range));
        }
        result.extend(
            hir.parameter_references_for_owner(definition.owner_range)
                .filter(|reference| {
                    reference.name == definition.name
                        && reference.name_range != definition.name_range
                })
                .map(|reference| local_location(&input, reference.name_range)),
        );
        return Ok(result);
    }
    // Determine the symbol under the cursor from this document's semantics
    // alone, then collect workspace semantics filtered to files whose shard
    // mentions that name. This bounds the query after syntax-tree eviction:
    // only candidate files are reparsed on demand.
    let Some(document_input) = input_for_document(snapshot, document) else {
        return Ok(Vec::new());
    };
    let document_all =
        document_semantic_workspace(snapshot, document, &document_input, cancellation)?;
    let Some((kind, name)) = symbol_at(&document_all, document, position) else {
        return Ok(Vec::new());
    };
    let all = all_semantics_for_symbol(snapshot, cancellation, &[name.as_str()])?;
    let Resolution::Unique(target) = resolve_symbol(snapshot, &all, &kind, &name) else {
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    if include_declaration {
        result.push(definition_selection_location(&target));
    }
    let mut consider_reference = |reference: &ReferenceInternal| -> Result<(), Cancelled> {
        cancellation.checkpoint()?;
        if &*reference.kind != kind.as_str()
            || !same_symbol_name(snapshot, &kind, &reference.name, &name)
        {
            return Ok(());
        }
        if let Resolution::Unique(candidate) =
            resolve_symbol(snapshot, &all, &kind, &reference.name)
            && same_location(&candidate.location, &target.location)
        {
            result.push(reference.location());
        }
        Ok(())
    };
    for reference in &all.references {
        consider_reference(reference)?;
    }
    for (file_id, reference) in snapshot.index().references_iter() {
        cancellation.checkpoint()?;
        if &*reference.kind != kind.as_str()
            || !same_symbol_name(snapshot, &kind, &reference.name, &name)
        {
            continue;
        }
        if let Some(reference) = indexed_reference(snapshot, file_id, reference) {
            consider_reference(&reference)?;
        }
    }
    // Installed caches may serve references lazily from disk; merge them so
    // find-references answers stay identical to a fully materialized index.
    for (file_id, reference) in snapshot.lazy_references_for(kind.as_str(), name.as_str()) {
        cancellation.checkpoint()?;
        if let Some(reference) = indexed_reference(snapshot, file_id, &reference) {
            consider_reference(&reference)?;
        }
    }
    result.sort_by_key(|location| {
        (
            location
                .path
                .as_ref()
                .map_or(String::new(), |path| path.as_str().to_owned()),
            location.range.start(),
        )
    });
    result.dedup();
    cancellation.checkpoint()?;
    Ok(result)
}

/// Script-zone definition kinds that currently define the given name, case-insensitively.
///
/// Localisation-file definitions are excluded so name-driven client queries stay in the script
/// zone; scripted localisation (`defined_text`) is a script-file definition and is retained.
#[must_use]
pub fn symbol_kinds_for_name(snapshot: &AnalysisSnapshot, name: &str) -> Vec<String> {
    let mut kinds = Vec::new();
    for definition in snapshot.index().definitions_iter() {
        if !definition.active
            || definition.kind.eq_ignore_ascii_case("localisation")
            || !definition.name.eq_ignore_ascii_case(name)
        {
            continue;
        }
        if !kinds
            .iter()
            .any(|kind: &String| kind.eq_ignore_ascii_case(&definition.kind))
        {
            kinds.push(definition.kind.to_string());
        }
    }
    kinds.sort();
    kinds
}

/// Resolves the definition and references of a script-zone symbol addressed by kind and name,
/// without a cursor position. Mirrors `references_with_cancellation` once the symbol is known.
/// Returns `None` when the kind and name do not resolve to a unique active winner.
pub fn symbol_references_with_cancellation(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    include_declaration: bool,
    cancellation: &CancellationToken,
) -> Result<Option<(Location, Vec<Location>)>, Cancelled> {
    cancellation.checkpoint()?;
    let all = all_semantics_for_symbol(snapshot, cancellation, &[name])?;
    let Resolution::Unique(target) = resolve_symbol(snapshot, &all, kind, name) else {
        return Ok(None);
    };
    let definition = definition_selection_location(&target);
    let mut result = Vec::new();
    if include_declaration {
        result.push(definition.clone());
    }
    let mut consider_reference = |reference: &ReferenceInternal| -> Result<(), Cancelled> {
        cancellation.checkpoint()?;
        if &*reference.kind != kind || !same_symbol_name(snapshot, kind, &reference.name, name) {
            return Ok(());
        }
        if let Resolution::Unique(candidate) = resolve_symbol(snapshot, &all, kind, &reference.name)
            && same_location(&candidate.location, &target.location)
        {
            result.push(reference.location());
        }
        Ok(())
    };
    for reference in &all.references {
        consider_reference(reference)?;
    }
    for (file_id, reference) in snapshot.index().references_iter() {
        cancellation.checkpoint()?;
        if &*reference.kind != kind || !same_symbol_name(snapshot, kind, &reference.name, name) {
            continue;
        }
        if let Some(reference) = indexed_reference(snapshot, file_id, reference) {
            consider_reference(&reference)?;
        }
    }
    // Installed caches may serve references lazily from disk; merge them so name-driven
    // lookups stay identical to cursor-driven find-references.
    for (file_id, reference) in snapshot.lazy_references_for(kind, name) {
        cancellation.checkpoint()?;
        if let Some(reference) = indexed_reference(snapshot, file_id, &reference) {
            consider_reference(&reference)?;
        }
    }
    result.sort_by_key(|location| {
        (
            location
                .path
                .as_ref()
                .map_or(String::new(), |path| path.as_str().to_owned()),
            location.range.start(),
        )
    });
    result.dedup();
    cancellation.checkpoint()?;
    Ok(Some((definition, result)))
}

/// Returns the identifier range when the cursor is on a uniquely resolved, writable symbol.
pub fn prepare_rename(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
) -> Result<PrepareRenameResult, RenameError> {
    match prepare_rename_with_cancellation(snapshot, document, position, &CancellationToken::new())
    {
        Ok(result) => Ok(result),
        Err(RenameFailure::Rejected(error)) => Err(error),
        Err(RenameFailure::Cancelled) => {
            unreachable!("a fresh cancellation token cannot be cancelled")
        }
    }
}

/// Prepares a rename while allowing the caller to cancel semantic resolution.
pub fn prepare_rename_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<PrepareRenameResult, RenameFailure> {
    cancellation
        .checkpoint()
        .map_err(|Cancelled| RenameFailure::Cancelled)?;
    let input = input_for_document(snapshot, document).ok_or(RenameError::NoSymbol)?;
    if let Some((_, reference)) = local_parameter_target(&input, position) {
        if !writable_location(snapshot, &local_location(&input, reference.name_range)) {
            return Err(RenameError::ReadOnly.into());
        }
        return Ok(PrepareRenameResult {
            range: reference.name_range,
            placeholder: reference.name.clone(),
        });
    }
    let target = rename_target(snapshot, document, position, cancellation)?;
    if target.definition.selection_range.is_empty() {
        return Err(RenameError::Incomplete.into());
    }
    let placeholder = input
        .source_text(target.cursor_range)
        .ok_or(RenameError::NoSymbol)?
        .to_owned();
    Ok(PrepareRenameResult {
        range: target.cursor_range,
        placeholder,
    })
}

/// Builds a safe, editor-neutral WorkspaceEdit for a semantic rename.
pub fn rename(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    new_name: &str,
) -> Result<WorkspaceEditPlan, RenameError> {
    match rename_with_cancellation(
        snapshot,
        document,
        position,
        new_name,
        &CancellationToken::new(),
    ) {
        Ok(result) => Ok(result),
        Err(RenameFailure::Rejected(error)) => Err(error),
        Err(RenameFailure::Cancelled) => {
            unreachable!("a fresh cancellation token cannot be cancelled")
        }
    }
}

/// Builds a rename plan with cooperative cancellation checkpoints.
pub fn rename_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    new_name: &str,
    cancellation: &CancellationToken,
) -> Result<WorkspaceEditPlan, RenameFailure> {
    cancellation
        .checkpoint()
        .map_err(|Cancelled| RenameFailure::Cancelled)?;
    if !valid_rename_name(new_name) {
        return Err(RenameError::InvalidName.into());
    }
    let input = input_for_document(snapshot, document).ok_or(RenameError::NoSymbol)?;
    if let Some((definition, _)) = local_parameter_target(&input, position) {
        if !valid_parameter_name(new_name) {
            return Err(RenameError::InvalidName.into());
        }
        if !writable_location(snapshot, &local_location(&input, definition.name_range)) {
            return Err(RenameError::ReadOnly.into());
        }
        let Some(hir) = input.hir.as_deref() else {
            return Err(RenameError::NoSymbol.into());
        };
        if hir
            .parameter_definitions_for_owner(definition.owner_range)
            .any(|candidate| {
                candidate.name_range != definition.name_range && candidate.name == new_name
            })
        {
            return Err(RenameError::Conflict.into());
        }
        let mut edits = Vec::new();
        for reference in hir
            .parameter_references_for_owner(definition.owner_range)
            .filter(|reference| reference.name == definition.name)
        {
            cancellation
                .checkpoint()
                .map_err(|Cancelled| RenameFailure::Cancelled)?;
            edits.push(WorkspaceTextEdit {
                location: local_location(&input, reference.name_range),
                new_text: new_name.to_owned(),
            });
        }
        edits.sort_by(|left, right| {
            right
                .location
                .range
                .start()
                .cmp(&left.location.range.start())
                .then_with(|| right.location.range.end().cmp(&left.location.range.end()))
        });
        edits.dedup_by(|left, right| left.location == right.location);
        return Ok(WorkspaceEditPlan {
            revision: snapshot.revision(),
            edits,
        });
    }
    let target = rename_target(snapshot, document, position, cancellation)?;
    if target.definition.selection_range.is_empty() {
        return Err(RenameError::Incomplete.into());
    }
    // Conflict checks must see both the old name (edits) and the new name
    // (collision detection), so both drive the shard prefilter.
    let all = all_semantics_for_symbol(snapshot, cancellation, &[target.name.as_str(), new_name])
        .map_err(|Cancelled| RenameFailure::Cancelled)?;
    if !all.coverage.is_known()
        || all.blocked_edits.contains(&(
            target.kind.to_ascii_lowercase(),
            target.name.to_ascii_lowercase(),
        ))
    {
        return Err(RenameError::Incomplete.into());
    }
    check_rename_conflict(snapshot, &all, &target, new_name, cancellation)?;

    let mut edits = vec![WorkspaceTextEdit {
        location: Location {
            range: target.definition.selection_range,
            ..target.definition.location.clone()
        },
        new_text: new_name.to_owned(),
    }];
    let overlay_files = overlay_file_ids(snapshot);
    let mut consider_reference = |reference: &ReferenceInternal| -> Result<(), RenameFailure> {
        cancellation
            .checkpoint()
            .map_err(|Cancelled| RenameFailure::Cancelled)?;
        if &*reference.kind != target.kind.as_str()
            || !same_symbol_name(snapshot, &target.kind, &reference.name, &target.name)
        {
            return Ok(());
        }
        // A document overlay replaces its disk candidate.  Do not return edits for the hidden
        // disk text as that would overwrite user changes when the client applies the WorkspaceEdit.
        if reference.document.is_none()
            && reference
                .file
                .is_some_and(|file| overlay_files.contains(&file))
        {
            return Ok(());
        }
        let Resolution::Unique(candidate) =
            resolve_symbol(snapshot, &all, &target.kind, &reference.name)
        else {
            return Ok(());
        };
        if !same_location(&candidate.location, &target.definition.location)
            || !writable_location(snapshot, &reference.location())
        {
            return Ok(());
        }
        if target.kind == "localisation"
            && location_source(snapshot, &reference.location())
                .is_none_or(|source| !range_spells_name(&source, reference.range, &target.name))
        {
            return Err(RenameError::Incomplete.into());
        }
        edits.push(WorkspaceTextEdit {
            location: reference.location(),
            new_text: new_name.to_owned(),
        });
        Ok(())
    };
    for reference in &all.references {
        consider_reference(reference)?;
    }
    for (file_id, reference) in snapshot.index().references_iter() {
        cancellation
            .checkpoint()
            .map_err(|Cancelled| RenameFailure::Cancelled)?;
        if &*reference.kind != target.kind.as_str()
            || !same_symbol_name(snapshot, &target.kind, &reference.name, &target.name)
        {
            continue;
        }
        if let Some(reference) = indexed_reference(snapshot, file_id, reference) {
            consider_reference(&reference)?;
        }
    }
    // Lazy installed-cache references participate in rename exactly as the
    // materialized ones above did.
    for (file_id, reference) in
        snapshot.lazy_references_for(target.kind.as_str(), target.name.as_str())
    {
        cancellation
            .checkpoint()
            .map_err(|Cancelled| RenameFailure::Cancelled)?;
        if let Some(reference) = indexed_reference(snapshot, file_id, &reference) {
            consider_reference(&reference)?;
        }
    }
    edits.sort_by(|left, right| {
        edit_target_key(&left.location)
            .cmp(&edit_target_key(&right.location))
            .then_with(|| {
                right
                    .location
                    .range
                    .start()
                    .cmp(&left.location.range.start())
            })
            .then_with(|| right.location.range.end().cmp(&left.location.range.end()))
    });
    edits
        .dedup_by(|left, right| left.location == right.location && left.new_text == right.new_text);
    cancellation
        .checkpoint()
        .map_err(|Cancelled| RenameFailure::Cancelled)?;
    Ok(WorkspaceEditPlan {
        revision: snapshot.revision(),
        edits,
    })
}

/// Returns symbols declared by one document.
#[must_use]
pub fn document_symbols(snapshot: &AnalysisSnapshot, document: &DocumentId) -> Vec<Symbol> {
    uncancelled(document_symbols_with_cancellation(
        snapshot,
        document,
        &CancellationToken::new(),
    ))
}

/// Returns document symbols with cooperative cancellation checkpoints.
pub fn document_symbols_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Vec<Symbol>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(Vec::new());
    };
    let data = semantic_data(snapshot, &input);
    let parameter_count = input
        .hir
        .as_deref()
        .map_or(0, |hir| hir.parameter_definitions().len());
    let mut result = Vec::with_capacity(data.definitions.len() + parameter_count);
    for definition in data.definitions {
        cancellation.checkpoint()?;
        result.push(definition.symbol);
    }
    if let Some(hir) = input.hir.as_deref() {
        for definition in hir.parameter_definitions() {
            cancellation.checkpoint()?;
            result.push(Symbol {
                name: definition.name.clone(),
                kind: "parameter".to_owned(),
                range: definition.range,
                selection_range: definition.name_range,
                location: local_location(&input, definition.range),
            });
        }
    }
    result.sort_by(|left, right| {
        left.range
            .start()
            .cmp(&right.range.start())
            .then_with(|| left.range.end().cmp(&right.range.end()))
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(result)
}

/// Returns active workspace symbols using deterministic prefix/fuzzy ranking.
#[must_use]
pub fn workspace_symbols(snapshot: &AnalysisSnapshot, query: &str) -> Vec<WorkspaceSymbol> {
    uncancelled(workspace_symbols_with_cancellation(
        snapshot,
        query,
        &CancellationToken::new(),
    ))
}

/// Returns workspace symbols with cooperative cancellation checkpoints.
pub fn workspace_symbols_with_cancellation(
    snapshot: &AnalysisSnapshot,
    query: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<WorkspaceSymbol>, Cancelled> {
    let all = all_semantics(snapshot, cancellation)?;
    let query = query.trim().to_ascii_lowercase();
    let mut result = Vec::new();
    for definition in &all.definitions {
        cancellation.checkpoint()?;
        let name = definition.name.to_ascii_lowercase();
        let score = if query.is_empty() {
            Some(20)
        } else if name.starts_with(&query) {
            Some(0)
        } else if name.contains(&query) {
            Some(10)
        } else if fuzzy_match(&name, &query) {
            Some(30)
        } else {
            None
        };
        if score.is_none() {
            continue;
        }
        if let Resolution::Unique(active) =
            resolve_symbol(snapshot, &all, &definition.kind, &definition.name)
            && same_location(&active.location, &definition.symbol.location)
        {
            result.push((score.unwrap_or(99), definition.symbol.clone()));
        }
    }
    for definition in snapshot.index().definitions_iter() {
        cancellation.checkpoint()?;
        let name = definition.name.to_ascii_lowercase();
        let score = if query.is_empty() {
            Some(20)
        } else if name.starts_with(&query) {
            Some(0)
        } else if name.contains(&query) {
            Some(10)
        } else if fuzzy_match(&name, &query) {
            Some(30)
        } else {
            None
        };
        let Some(score) = score else {
            continue;
        };
        let symbol = index_definition_info(snapshot, definition).symbol;
        if let Resolution::Unique(active) =
            resolve_symbol(snapshot, &all, &definition.kind, &definition.name)
            && same_location(&active.location, &symbol.location)
        {
            result.push((score, symbol));
        }
    }
    result.sort_by_key(|(score, symbol)| {
        (
            *score,
            symbol.name.to_ascii_lowercase(),
            symbol.kind.clone(),
        )
    });
    cancellation.checkpoint()?;
    Ok(result.into_iter().map(|(_, symbol)| symbol).collect())
}
pub(crate) fn rename_target(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<RenameTarget, RenameFailure> {
    cancellation
        .checkpoint()
        .map_err(|Cancelled| RenameFailure::Cancelled)?;
    let input = input_for_document(snapshot, document).ok_or(RenameError::NoSymbol)?;
    let all = document_semantic_workspace(snapshot, document, &input, cancellation)
        .map_err(|Cancelled| RenameFailure::Cancelled)?;
    let Some((kind, name)) = symbol_at(&all, document, position) else {
        return Err(RenameError::NoSymbol.into());
    };
    if input
        .hir
        .iter()
        .flat_map(|hir| hir.references())
        .any(|reference| {
            reference.origin == hir::HirReferenceOrigin::DerivedLocalisation
                && reference.name == name
                && contains(reference.range, position)
                && !range_spells_name(&input.source, reference.range, &name)
        })
    {
        return Err(RenameError::Incomplete.into());
    }
    // Renaming one of several visible duplicates would strand the others
    // under the old name, so duplicates stay unrenamable even though resolution
    // itself can select a winner.
    let candidates = symbol_candidates(snapshot, &all, &kind, &name);
    let mut ordered = ordered_declarations(
        candidates,
        first_registration(snapshot, &kind) || kind == "localisation",
    );
    let definition = match ordered.len() {
        0 => return Err(RenameError::Unresolved.into()),
        1 => ordered.pop().expect("one candidate"),
        _ => return Err(RenameError::Ambiguous.into()),
    };
    if !writable_location(snapshot, &definition.location) {
        return Err(RenameError::ReadOnly.into());
    }
    if !definition.selection_range.is_empty()
        && let Some(source) = location_source(snapshot, &definition.location)
        && !source
            .get(
                definition.selection_range.start() as usize
                    ..definition.selection_range.end() as usize,
            )
            .is_some_and(|raw| {
                same_symbol_name(
                    snapshot,
                    &kind,
                    &symbol_identity(snapshot, &kind, raw.trim_matches('"')),
                    &name,
                )
            })
    {
        // A generated identity such as a numbered technology has no editable name token.
        return Err(RenameError::Incomplete.into());
    }
    Ok(RenameTarget {
        kind,
        name,
        cursor_range: word_range(&input.source, position),
        definition,
    })
}

fn location_source(
    snapshot: &AnalysisSnapshot,
    location: &Location,
) -> Option<std::sync::Arc<str>> {
    if let Some(document) = &location.document {
        return snapshot.document(document).map(|d| d.text_handle());
    }
    snapshot
        .file_state(location.file?)
        .map(|state| state.source_handle())
}

fn range_spells_name(source: &str, range: text::TextRange, name: &str) -> bool {
    source
        .get(range.start() as usize..range.end() as usize)
        .is_some_and(|spelling| same_name(spelling.trim_matches('"'), name))
}

fn symbol_identity<'a>(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    raw: &'a str,
) -> std::borrow::Cow<'a, str> {
    let ir = snapshot.ir();
    ir.type_by_name(kind)
        .map_or(std::borrow::Cow::Borrowed(raw), |id| {
            ir.type_info(id).identifier(raw)
        })
}

pub(crate) fn check_rename_conflict(
    snapshot: &AnalysisSnapshot,
    all: &SemanticWorkspace,
    target: &RenameTarget,
    new_name: &str,
    cancellation: &CancellationToken,
) -> Result<(), RenameFailure> {
    let normalized = symbol_identity(snapshot, &target.kind, new_name);
    let new_name = normalized.as_ref();
    for definition in &all.definitions {
        cancellation
            .checkpoint()
            .map_err(|Cancelled| RenameFailure::Cancelled)?;
        if &*definition.kind != target.kind.as_str()
            || !same_symbol_name(snapshot, &target.kind, &definition.name, new_name)
        {
            continue;
        }
        if same_location(&definition.symbol.location, &target.definition.location) {
            continue;
        }
        let priority = definition_priority(snapshot, definition);
        // A same-or-higher-priority definition of the new name would shadow the renamed one.
        if priority >= target.definition.priority {
            return Err(RenameError::Conflict.into());
        }
    }
    for definition in snapshot.index().definitions_iter() {
        cancellation
            .checkpoint()
            .map_err(|Cancelled| RenameFailure::Cancelled)?;
        if &*definition.kind != target.kind.as_str()
            || !same_symbol_name(snapshot, &target.kind, &definition.name, new_name)
            || (Some(definition.file_id) == target.definition.location.file
                && definition.range == target.definition.location.range)
        {
            continue;
        }
        let priority = definition_priority_for_file(snapshot, definition.file_id);
        // A same-or-higher-priority definition of the new name would shadow the renamed one.
        if priority >= target.definition.priority {
            return Err(RenameError::Conflict.into());
        }
    }
    Ok(())
}

pub(crate) fn valid_rename_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_word_byte)
}

fn document_semantic_workspace(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<SemanticWorkspace, Cancelled> {
    let semantic = semantic_data_with_cancellation(snapshot, input, cancellation)?;
    let mut all = SemanticWorkspace {
        coverage: semantic.coverage,
        blocked_edits: semantic.blocked_edits,
        definitions: semantic.definitions,
        references: semantic.references,
    };
    // Other open overlays can define the target (for example a scripted effect in one open file
    // referenced by another). Include those small, document-scoped semantic files without
    // materializing the complete cached workspace.
    for candidate in snapshot
        .documents()
        .values()
        .filter(|candidate| candidate.source() == DocumentSource::Overlay)
        .filter(|candidate| candidate.id() != document)
    {
        cancellation.checkpoint()?;
        let Some(candidate_input) = input_for_document(snapshot, candidate.id()) else {
            continue;
        };
        let candidate_semantic =
            semantic_data_with_cancellation(snapshot, &candidate_input, cancellation)?;
        all.definitions.extend(candidate_semantic.definitions);
        all.references.extend(candidate_semantic.references);
    }
    Ok(all)
}

pub(crate) fn valid_parameter_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte != b'$' && is_word_byte(byte))
}

pub(crate) fn writable_location(snapshot: &AnalysisSnapshot, location: &Location) -> bool {
    if let Some(file) = location.file
        && let Some(source_file) = snapshot.source_files().get(&file)
    {
        return snapshot
            .source_roots()
            .iter()
            .find(|root| root.id == source_file.root_id)
            .is_some_and(|root| matches!(root.kind, engine::SourceRootKind::Project));
    }
    if let Some(document_id) = location.document.as_ref()
        && let Some(document) = snapshot.document(document_id)
    {
        if document.source() != DocumentSource::Overlay {
            return false;
        }
        return document.path().is_none_or(|path| {
            root_for_path(snapshot, path)
                .is_some_and(|root| matches!(root.kind, engine::SourceRootKind::Project))
        });
    }
    false
}
pub(crate) fn edit_target_key(location: &Location) -> (u8, String) {
    if let Some(document) = location.document.as_ref() {
        return (0, document.as_str().to_owned());
    }
    if let Some(file) = location.file {
        return (1, file.get().to_string());
    }
    (
        2,
        location
            .path
            .as_ref()
            .map_or_else(String::new, |path| path.as_str().to_owned()),
    )
}

pub(crate) fn fuzzy_match(value: &str, query: &str) -> bool {
    let mut chars = value.chars();
    query
        .chars()
        .all(|wanted| chars.by_ref().any(|actual| actual == wanted))
}
