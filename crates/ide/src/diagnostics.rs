pub(crate) mod code;
mod disk_cache;
mod finding;
pub(crate) mod policy;
mod render;
mod repairs;
pub(crate) mod suppression;
pub(crate) use finding::{Finding, LuaIssue, Reason};
mod localisation;

use crate::lua::{self, Input as LuaInput};
use crate::resolution::*;
use crate::semantic::*;
use crate::suggest::best_suggestion;
use crate::support::*;
use crate::template::contracts as template_contracts;
use crate::template::recursion as template_recursion;
use crate::types::*;
use engine::{AnalysisSnapshot, DocumentId, DocumentSource, SourceFileId};
use hir::Scope;
use parser::{FileFormat, SyntaxError};
use render::render;
use std::sync::Arc;
use text::TextRange;

fn file_analysis(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    semantic: SemanticFile,
    diagnostics: Vec<Diagnostic>,
) -> FileAnalysis {
    let mut coverage = input
        .hir
        .as_ref()
        .map(|hir| hir.analysis_coverage().clone())
        .unwrap_or_default();
    coverage.merge(&semantic.coverage);
    if !semantic.blocked_edits.is_empty() {
        coverage.limits.insert(hir::analysis::AnalysisLimit::Output);
    }
    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == DiagnosticCode::AnalysisIncomplete)
    {
        coverage
            .limits
            .insert(hir::analysis::AnalysisLimit::DependentQuery);
    }
    FileAnalysis {
        coverage,
        revision: snapshot.revision(),
        document: input.document.clone(),
        file: input.file,
        format: Some(input.format),
        scope: Scope::Unknown,
        diagnostics,
        symbols: semantic.definitions,
        references: semantic
            .references
            .into_iter()
            .map(|reference| {
                let location = reference.location();
                ReferenceInfo {
                    kind: reference.kind,
                    name: reference.name,
                    location,
                }
            })
            .collect(),
    }
}

/// Runs diagnostics for all open overlays.  Disk-only files are intentionally excluded from push
/// diagnostics; they still participate in navigation and workspace-symbol queries.
#[must_use]
pub fn analyze(snapshot: &AnalysisSnapshot) -> AnalysisResult {
    let mut diagnostics = Vec::new();
    for document in snapshot.documents().values() {
        if document.source() != DocumentSource::Overlay {
            continue;
        }
        if let Some(analysis) = analyze_document(snapshot, document.id()) {
            diagnostics.extend(analysis.diagnostics);
        }
    }
    diagnostics.sort_by_key(|diagnostic| {
        (
            diagnostic.range.start(),
            diagnostic.range.end(),
            diagnostic.code,
        )
    });
    AnalysisResult {
        revision: snapshot.revision(),
        scope: Scope::Unknown,
        diagnostics,
    }
}

/// Analyses one open or disk-backed document.
#[must_use]
pub fn analyze_document(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
) -> Option<FileAnalysis> {
    if let Some(input) = input_for_document(snapshot, document) {
        return Some(analyze_input(snapshot, &input));
    }
    uncancelled(lua::analyze(
        snapshot,
        LuaInput::Document(document),
        &CancellationToken::new(),
    ))
}

/// Analyses one indexed disk file.
#[must_use]
pub fn analyze_source_file(
    snapshot: &AnalysisSnapshot,
    file: SourceFileId,
) -> Option<FileAnalysis> {
    if let Some(input) = input_for_source_file(snapshot, file) {
        return Some(analyze_input(snapshot, &input));
    }
    uncancelled(lua::analyze(
        snapshot,
        LuaInput::File(file),
        &CancellationToken::new(),
    ))
}

/// Returns diagnostics for one indexed disk file while cooperatively observing cancellation.
pub fn source_file_diagnostics_with_cancellation(
    snapshot: &AnalysisSnapshot,
    file: SourceFileId,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    cancellation.checkpoint()?;
    let cache = disk_cache::DiskDiagnostics::for_snapshot(snapshot);
    let generation = snapshot.texture_catalog_generation();
    if let Some(diagnostics) = cache.get(generation, file) {
        let diagnostics = render(snapshot, diagnostics.to_vec());
        cancellation.checkpoint()?;
        return Ok(diagnostics);
    }
    let diagnostics = disk_diagnostics(snapshot, file, cancellation)?;
    cancellation.checkpoint()?;
    if snapshot.file_state(file).is_some() {
        cache.remember(generation, file, &diagnostics);
    }
    Ok(render(snapshot, diagnostics))
}

fn disk_diagnostics(
    snapshot: &AnalysisSnapshot,
    file: SourceFileId,
    cancellation: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    // Inline text diagnostics need syntax plus the snapshot's command index, not a full HIR.
    if snapshot.source_files().get(&file).is_some_and(|source| {
        snapshot
            .rules()
            .classify(&source.logical_path)
            .is_some_and(|category| category.parser == rules::ParserKind::Localisation)
    }) {
        let Some(input) = syntax_input_for_source_file(snapshot, file) else {
            return Ok(Vec::new());
        };
        return localisation::diagnostics(snapshot, &input, cancellation);
    }
    let Some(input) = crate::support::diagnostic_input_for_source_file(snapshot, file) else {
        return lua::file_findings(snapshot, file, cancellation);
    };
    input_findings(snapshot, &input, cancellation)
}

/// Returns diagnostics for caller-supplied text classified by its logical path.
///
/// The live workspace is never mutated. For unindexed text, declarations
/// participate in their own file's analysis in an isolated snapshot.
pub fn text_diagnostics_with_cancellation(
    snapshot: &AnalysisSnapshot,
    path: &text::LogicalPath,
    text: &str,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_text(snapshot, path, text) else {
        return Ok(
            lua::analyze(snapshot, LuaInput::Text(path, text), cancellation)?
                .map(|analysis| analysis.diagnostics)
                .unwrap_or_default(),
        );
    };
    if input.file.is_none()
        && input.document.is_none()
        && input.format == FileFormat::Script
        && let Some(hir) = input
            .hir
            .as_ref()
            .filter(|hir| !hir.definitions().is_empty())
    {
        let id = DocumentId::new(format!("pdc-input:///{}", path.as_str()));
        let ParsedContent::Text(parsed) = &input.parsed;
        let view = snapshot.with_transient_document(engine::DocumentSnapshot {
            id: id.clone(),
            version: None,
            path: None,
            text: input.source.clone(),
            line_index: text::LineIndex::new(text),
            source: DocumentSource::Overlay,
            parsed: Some(engine::ParsedSource::Text(parsed.clone())),
            hir: Some(hir.clone()),
            facts_tracked: false,
            fact_dependencies: Default::default(),
            fact_coverage: Default::default(),
        });
        let mut result = diagnostics_with_cancellation(&view, &id, cancellation)?;
        // The temporary document is not addressable by clients.
        for d in &mut result {
            for related in &mut d.related {
                if related.location.document.as_ref() == Some(&id) {
                    related.location.document = None;
                }
            }
        }
        return Ok(result);
    }
    Ok(render(
        snapshot,
        input_findings(snapshot, &input, cancellation)?,
    ))
}

/// Returns diagnostics for one document, or an empty vector for unsupported/nonexistent files.
#[must_use]
pub fn diagnostics(snapshot: &AnalysisSnapshot, document: &DocumentId) -> Vec<Diagnostic> {
    uncancelled(diagnostics_with_cancellation(
        snapshot,
        document,
        &CancellationToken::new(),
    ))
}

/// Returns diagnostics while cooperatively stopping when `cancellation` is marked.
pub fn diagnostics_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(
            lua::analyze(snapshot, LuaInput::Document(document), cancellation)?
                .map(|analysis| analysis.diagnostics)
                .unwrap_or_default(),
        );
    };
    Ok(render(
        snapshot,
        input_findings(snapshot, &input, cancellation)?,
    ))
}

fn input_findings(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    if input.format == FileFormat::Localisation {
        return localisation::diagnostics(snapshot, input, cancellation);
    }
    // Diagnostics only inspect semantic data. Avoid cloning every symbol
    // and constructing navigation locations that would be discarded.
    let semantic = shared_semantic_data(snapshot, input, cancellation)?;
    semantic_diagnostics(snapshot, input, &semantic, cancellation)
}
pub(crate) fn analyze_input(snapshot: &AnalysisSnapshot, input: &ParsedInput) -> FileAnalysis {
    uncancelled(analyze_input_with_cancellation(
        snapshot,
        input,
        &CancellationToken::new(),
    ))
}

pub(crate) fn analyze_input_with_cancellation(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<FileAnalysis, Cancelled> {
    cancellation.checkpoint()?;
    let semantic = semantic_data_with_cancellation(snapshot, input, cancellation)?;
    let diagnostics = if input.format == FileFormat::Localisation {
        localisation::diagnostics(snapshot, input, cancellation)?
    } else {
        semantic_diagnostics(snapshot, input, &semantic, cancellation)?
    };
    Ok(file_analysis(
        snapshot,
        input,
        semantic,
        render(snapshot, diagnostics),
    ))
}

fn semantic_diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    semantic: &SemanticFile,
    cancellation: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    cancellation.checkpoint()?;
    let resolution = DirectResolutionContext::new(snapshot);
    let mut diagnostics = syntax_diagnostics(input);
    let ir_schema_path = crate::ir::semantic::has_ir_schema(snapshot, input);
    {
        diagnostics.extend(template_contracts::template_contract_diagnostics(
            snapshot,
            input,
            cancellation,
        )?);
        diagnostics.extend(template_contracts::template_call_site_diagnostics(
            snapshot,
            input,
            cancellation,
        )?);
        diagnostics.extend(template_recursion::template_recursion_diagnostics(
            snapshot,
            input,
            cancellation,
        )?);
        diagnostics.extend(crate::ir::semantic::diagnostics(
            snapshot,
            input,
            cancellation,
        )?);
        diagnostics.extend(crate::ir::queries::modifier_scope_diagnostics(
            snapshot,
            input,
            cancellation,
        )?);
    }
    diagnostics.extend(crate::transcode::transcode_diagnostics(
        input,
        cancellation,
    )?);
    diagnostics.extend(crate::mission::mission_diagnostics(
        snapshot,
        input,
        cancellation,
    )?);
    let mut optional_localisation = std::collections::HashSet::new();
    let mut unbound = std::collections::HashSet::new();
    for reference in input.hir.iter().flat_map(|hir| hir.references()) {
        match reference.origin {
            hir::HirReferenceOrigin::OptionalLocalisation => {
                optional_localisation.insert(reference.range);
            }
            hir::HirReferenceOrigin::UnboundScope => {
                unbound.insert((
                    reference.range,
                    reference.kind.as_ref(),
                    reference.name.as_str(),
                ));
            }
            _ => {}
        }
    }
    // Build this set only for an unresolved reference on a schema path.
    // The HIR emits several candidate targets for some union readers.
    let mut explained_references = None;
    for reference in &semantic.references {
        cancellation.checkpoint()?;
        if reference.name.contains('$') {
            continue;
        }
        let is_localisation = reference.kind.eq_ignore_ascii_case("localisation");
        // Localisation-or-text fields and opaque template arguments can contain literal text.
        if is_localisation
            && (optional_localisation.contains(&reference.range)
                || localisation_reference_is_dynamic_argument(snapshot, input, reference.range))
        {
            continue;
        }
        if resolution.has_declaration(&reference.kind, &reference.name) {
            continue;
        }
        // An effective definition can have an empty value or belong to another language.
        if is_localisation {
            diagnostics.push(Finding::at(
                DiagnosticCode::UnknownLocalisationKey,
                reference.range,
                Reason::Localisation {
                    name: reference.name.to_string(),
                    suggestion: localisation_key_suggestion(snapshot, &reference.name),
                },
            ));
            continue;
        }
        // `on_trigger` and `_trigger`-suffixed carriers may name fixed builtin
        // triggers, not only workspace scripted triggers; likewise for effects.
        if (reference.kind.eq_ignore_ascii_case("scripted_trigger")
            && builtin_rule_has_key(snapshot, "trigger", &reference.name))
            || (reference.kind.eq_ignore_ascii_case("scripted_effect")
                && builtin_rule_has_key(snapshot, "effect", &reference.name))
        {
            continue;
        }
        if ir_schema_path
            && snapshot
                .ir()
                .type_by_name(&reference.kind)
                .is_some_and(|type_id| {
                    rules::ir::SymbolFacts::type_member(
                        &crate::ir::queries::SnapshotSymbolFacts { snapshot },
                        type_id,
                        &reference.name,
                    )
                })
        {
            continue;
        }
        // A possible link body supplies navigation, but has no field
        // facts until the enclosing parameter is bound. Let the
        // instantiated rule decide whether a missing name is an error.
        if unbound.contains(&(
            reference.range,
            reference.kind.as_str(),
            reference.name.as_str(),
        )) {
            continue;
        }
        if ir_schema_path {
            let explained = explained_references
                .get_or_insert_with(|| policy::explained_references(&diagnostics));
            if !explained.insert((reference.range, reference.name.to_string())) {
                continue;
            }
        }
        diagnostics.push(Finding::at(
            DiagnosticCode::UnresolvedReference,
            reference.range,
            Reason::Reference {
                kind: reference.kind.to_string(),
                name: reference.name.to_string(),
                suggestion: best_suggestion(
                    &reference.name,
                    effective_workspace_member_names(snapshot, &reference.kind)
                        .iter()
                        .map(String::as_str),
                )
                .map(str::to_owned),
            },
        ));
    }
    // Keep only collisions for this file. Most names have no predecessors.
    let mut conflicts = rustc_hash::FxHashMap::default();
    for definition in &semantic.definitions {
        cancellation.checkpoint()?;
        if definition.name.contains('$') {
            continue;
        }
        let Some(type_id) = snapshot.ir().type_by_name(&definition.kind) else {
            continue;
        };
        let ty = snapshot.ir().type_info(type_id);
        if let Some(max) = ty.numeric_id_max
            && !definition.name.is_empty()
            && definition.name.bytes().all(|b| b.is_ascii_digit())
            && !definition
                .name
                .parse::<u32>()
                .is_ok_and(|number| (1..=max).contains(&number))
        {
            diagnostics.push(Finding::new(
                DiagnosticCode::OutOfRange,
                Severity::Warning,
                definition.selection_range,
                Reason::NumericId {
                    kind: definition.kind.to_string(),
                    name: definition.name.to_string(),
                    max,
                },
            ));
        }
        // Definitions attached to structural keys may repeat in every instance.
        if ty.resolution == rules::ir::TypeResolution::Independent {
            continue;
        }
        let first = ty.resolution == rules::ir::TypeResolution::First;
        let key = (definition.kind.as_str(), definition.name.as_str());
        let group = match conflicts.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let Some(group) = resolution.conflicts(key.0, key.1, first) else {
                    continue;
                };
                entry.insert(group)
            }
        };
        if let Some(location) = group.get(&definition.location) {
            let diagnostic = Finding::at(
                DiagnosticCode::AmbiguousDefinition,
                definition.selection_range,
                Reason::Conflict {
                    kind: definition.kind.to_string(),
                    name: definition.name.to_string(),
                    first,
                },
            );
            diagnostics.push(diagnostic.with_related(RelatedLocation {
                location: location.clone(),
                message: Reason::Earlier {
                    name: definition.name.to_string(),
                },
            }));
        }
    }
    let mut diagnostics = policy::decide(snapshot.ir(), input.hir.as_deref(), diagnostics);
    let ParsedContent::Text(parsed) = &input.parsed;
    suppression::apply(parsed, &mut diagnostics, cancellation)?;
    repairs::attach(snapshot, input, &mut diagnostics, cancellation)?;
    cancellation.checkpoint()?;
    Ok(diagnostics)
}

fn builtin_rule_has_key(snapshot: &AnalysisSnapshot, context: &str, key: &str) -> bool {
    let ir = snapshot.ir();
    ir.schema_by_name(context).is_some_and(|schema|{
        ir.lookup_key(schema, key).any(|id| matches!(ir.matcher(ir.field(id).key),
            rules::ir::Matcher::Literal(name) if ir.strings().resolve(*name).eq_ignore_ascii_case(key)))
    })
}

/// Returns whether a localisation-kind reference sits inside a dynamic definition
/// invocation, where scalar arguments are untyped parameter values.
fn localisation_reference_is_dynamic_argument(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    range: TextRange,
) -> bool {
    let Some(hir) = input.hir.as_deref() else {
        return false;
    };
    // Property starts are source ordered. Preserve the last containing
    // property even when the range belongs to a nested invocation.
    let properties = hir.properties();
    let end = properties.partition_point(|property| property.range.start() <= range.start());
    let Some(property) = properties[..end]
        .iter()
        .rfind(|property| range.end() <= property.range.end())
    else {
        return false;
    };
    // A definition body (path length 2) keeps localisation validation; only
    // nested invocations carry opaque dynamic arguments.
    if property.path.len() < 3 {
        return false;
    }
    let Some(parent_key) = property.path.iter().rev().nth(1) else {
        return false;
    };
    workspace_member(snapshot, "scripted_effect", parent_key)
        || workspace_member(snapshot, "scripted_trigger", parent_key)
}

/// Finds a unique close indexed localisation key for a missing reference.
///
/// Memoized per snapshot revision for the same reason as
/// [`enum_value_suggestion`]: a bulk pass reports the same missing keys across
/// many files, and each lookup otherwise walks the whole localisation key
/// universe with bounded edit distance.
fn localisation_key_suggestion(snapshot: &AnalysisSnapshot, name: &str) -> Option<String> {
    let revision = snapshot.revision();
    let lowered = name.to_ascii_lowercase();
    if let Some(cached) = probe_query_cache::<Option<String>>(
        snapshot,
        revision,
        &["localisation-key-suggestion:", &lowered],
    ) {
        return cached.as_ref().clone();
    }
    let suggestion = best_suggestion(name, localisation_key_index(snapshot).candidates(name, 2))
        .map(str::to_owned);
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Documents,
        format!("localisation-key-suggestion:{}", lowered),
        Arc::new(suggestion.clone()),
    );
    suggestion
}

fn syntax_diagnostics(input: &ParsedInput) -> Vec<Finding> {
    let ParsedContent::Text(parsed) = &input.parsed;
    parsed.errors().iter().map(diagnostic_from_syntax).collect()
}

pub(crate) fn diagnostic_from_syntax(error: &SyntaxError) -> Finding {
    let code = syntax_code(error.kind);
    Finding::at(
        code,
        error.range,
        Reason::Syntax {
            error: error.clone(),
        },
    )
}

pub(crate) fn syntax_code(kind: parser::SyntaxErrorKind) -> DiagnosticCode {
    use parser::SyntaxErrorKind as Error;
    match kind {
        Error::UnexpectedToken => DiagnosticCode::UnexpectedToken,
        Error::MissingValue => DiagnosticCode::MissingValue,
        Error::UnterminatedString => DiagnosticCode::UnclosedString,
        Error::UnterminatedBlock => DiagnosticCode::UnclosedBlock,
        Error::UnterminatedParameterBlock => DiagnosticCode::UnclosedParameter,
        Error::InvalidLocalisationEntry => DiagnosticCode::InvalidLocalisationEntry,
        Error::UnterminatedLocalisationString => DiagnosticCode::UnclosedLocalisationString,
    }
}
