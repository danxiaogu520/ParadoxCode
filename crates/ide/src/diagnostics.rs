mod disk_cache;
mod localisation;

use crate::lua::{self, Input as LuaInput};
use crate::messages::did_you_mean;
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
use std::sync::Arc;
use text::TextRange;

/// Single finalization point for diagnostics emitted by syntax, semantic, and reference passes.
///
/// Keeping deduplication here prevents each producer from inventing slightly different identity
/// rules. Until every producer exposes a structured subject (the exact symbol or key), the
/// message remains part of identity so two independent symbol failures sharing a range survive.
#[derive(Default)]
struct DiagnosticCollector {
    values: Vec<Diagnostic>,
}

impl DiagnosticCollector {
    fn new(values: Vec<Diagnostic>) -> Self {
        Self { values }
    }

    fn push(&mut self, diagnostic: Diagnostic) {
        self.values.push(diagnostic);
    }

    fn finish(mut self) -> Vec<Diagnostic> {
        self.values.sort_by_key(|diagnostic| {
            (
                diagnostic.range.start(),
                diagnostic.range.end(),
                diagnostic.code,
                diagnostic.severity,
            )
        });
        // Different instructions in an expanded body can project to the same
        // token in A, B, A order. Preserve the first occurrence order of
        // distinct messages (notably the declaration order of required keys).
        for group in self
            .values
            .chunk_by_mut(|a, b| a.range == b.range && a.code == b.code)
        {
            if group.len() > 2 {
                let mut first = rustc_hash::FxHashMap::default();
                for (i, diagnostic) in group.iter().enumerate() {
                    first.entry(diagnostic.message.clone()).or_insert(i);
                }
                group.sort_by_key(|d| first[&d.message]);
            }
        }
        // Vec removes the first argument and retains the second.
        self.values.dedup_by(|right, left| {
            if left.code == right.code && left.range == right.range && left.message == right.message
            {
                for fix in right.fixes.drain(..) {
                    if !left.fixes.contains(&fix) {
                        left.fixes.push(fix);
                    }
                }
                for related in right.related.drain(..) {
                    if !left.related.contains(&related) {
                        left.related.push(related);
                    }
                }
                for note in right.notes.drain(..) {
                    if !left.notes.contains(&note) {
                        left.notes.push(note);
                    }
                }
                true
            } else {
                false
            }
        });
        self.values
    }
}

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
        let diagnostics = diagnostics.to_vec();
        cancellation.checkpoint()?;
        return Ok(diagnostics);
    }
    let diagnostics = disk_diagnostics(snapshot, file, cancellation)?;
    cancellation.checkpoint()?;
    if snapshot.file_state(file).is_some() {
        cache.remember(generation, file, &diagnostics);
    }
    Ok(diagnostics)
}

fn disk_diagnostics(
    snapshot: &AnalysisSnapshot,
    file: SourceFileId,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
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
        return Ok(lua::analyze(snapshot, LuaInput::File(file), cancellation)?
            .map(|analysis| analysis.diagnostics)
            .unwrap_or_default());
    };
    input_diagnostics(snapshot, &input, cancellation)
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
    input_diagnostics(snapshot, &input, cancellation)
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
    input_diagnostics(snapshot, &input, cancellation)
}

fn input_diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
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
    Ok(file_analysis(snapshot, input, semantic, diagnostics))
}

fn semantic_diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    semantic: &SemanticFile,
    cancellation: &CancellationToken,
) -> Result<Vec<Diagnostic>, Cancelled> {
    let lang = snapshot.ui_language();
    cancellation.checkpoint()?;
    let resolution = DirectResolutionContext::new(snapshot);
    let mut diagnostics = DiagnosticCollector::new(syntax_diagnostics(lang, input));
    let ir_schema_path = crate::ir::semantic::has_ir_schema(snapshot, input);
    {
        diagnostics
            .values
            .extend(template_contracts::template_contract_diagnostics(
                snapshot,
                input,
                cancellation,
            )?);
        diagnostics
            .values
            .extend(template_contracts::template_call_site_diagnostics(
                snapshot,
                input,
                cancellation,
            )?);
        diagnostics
            .values
            .extend(template_recursion::template_recursion_diagnostics(
                snapshot,
                input,
                cancellation,
            )?);
        diagnostics.values.extend(crate::ir::semantic::diagnostics(
            snapshot,
            input,
            cancellation,
        )?);
        diagnostics
            .values
            .extend(crate::ir::queries::modifier_scope_diagnostics(
                snapshot,
                input,
                cancellation,
            )?);
        // Direct fields and projected template calls share the outer display
        // boundary. Keep reader errors (including argument checks) intact.
        let scope_issue = |d: &Diagnostic| {
            matches!(
                d.code,
                DiagnosticCode::WrongScope | DiagnosticCode::ConditionalScope
            )
        };
        if let Some(hir) = input.hir.as_deref()
            && diagnostics.values.iter().any(scope_issue)
        {
            let display = hir::checking::display_ranges(snapshot.ir(), hir);
            diagnostics.values.retain(|d| {
                if !scope_issue(d) {
                    return true;
                }
                if display.contains_descendant(d.range) {
                    return false;
                }
                // A nested literal call lacks the outer path and can project
                // advice onto an unrelated argument. Emit it once at use.
                d.code != DiagnosticCode::ConditionalScope
                    || (!hir::checking::inactive_branch(snapshot.ir(), hir, d.range)
                        && !hir.dynamic_templates().iter().any(|t| {
                            t.body_range.start() <= d.range.start()
                                && d.range.end() <= t.body_range.end()
                        }))
            });
        }
    }
    diagnostics
        .values
        .extend(crate::transcode::transcode_diagnostics(
            lang,
            input,
            cancellation,
        )?);
    let mission = crate::mission::mission_diagnostics(snapshot, input, cancellation)?;
    if !mission.is_empty() {
        // The mission validator explains a dangling prerequisite with full
        // context ("mission A requires unknown mission B") and underlines the
        // exact prerequisite token; drop the generic bare-value complaint
        // covering the same token so users see one diagnostic per fault.
        let dependency_ranges: std::collections::HashSet<TextRange> = mission
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::InvalidDependency)
            .map(|diagnostic| diagnostic.range)
            .collect();
        diagnostics.values.retain(|diagnostic| {
            !(diagnostic.code == DiagnosticCode::InvalidValue
                && dependency_ranges.contains(&diagnostic.range))
        });
        diagnostics.values.extend(mission);
    }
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
    // Include newly emitted InvalidValue diagnostics in the same pass.
    let mut explained_ranges = None;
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
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::UnknownLocalisationKey,
                DiagnosticCode::UnknownLocalisationKey.severity(),
                reference.range,
                text::localized!(
                    lang,
                    "unknown localisation key `{}`{}",
                    "未知的本地化键 `{}`{}",
                    reference.name,
                    did_you_mean(
                        lang,
                        localisation_key_suggestion(snapshot, &reference.name).as_deref()
                    )
                ),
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
            let explained = explained_ranges.get_or_insert_with(|| {
                diagnostics
                    .values
                    .iter()
                    .filter(|d| {
                        matches!(
                            d.code,
                            DiagnosticCode::InvalidValue
                                | DiagnosticCode::WrongScope
                                | DiagnosticCode::InvalidDependency
                        )
                    })
                    .map(|d| d.range)
                    .collect::<rustc_hash::FxHashSet<_>>()
            });
            if !explained.insert(reference.range) {
                continue;
            }
        }
        diagnostics.push(Diagnostic::new(
            DiagnosticCode::InvalidValue,
            DiagnosticCode::InvalidValue.severity(),
            reference.range,
            text::localized!(
                lang,
                "unknown {} `{}`{}",
                "未知的 {} `{}`{}",
                reference.kind,
                reference.name,
                did_you_mean(
                    lang,
                    best_suggestion(
                        &reference.name,
                        effective_workspace_member_names(snapshot, &reference.kind)
                            .iter()
                            .map(String::as_str)
                    )
                )
            ),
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
            diagnostics.push(Diagnostic::new(
                DiagnosticCode::InvalidValue,
                Severity::Warning,
                definition.selection_range,
                text::localized!(
                    lang,
                    "plain {} ID `{}` is outside 1..={max}",
                    "{} 的纯数字 ID `{}` 超出了 1..={max} 的范围",
                    definition.kind,
                    definition.name
                ),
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
            let diagnostic = Diagnostic::new(
                DiagnosticCode::AmbiguousDefinition,
                DiagnosticCode::AmbiguousDefinition.severity(),
                definition.selection_range,
                if first {
                    text::localized!(
                        lang,
                        "duplicate {} ID `{}` is ignored because the first definition remains active",
                        "重复的 {} ID `{}` 已被忽略，首次定义仍然生效",
                        definition.kind,
                        definition.name
                    )
                } else {
                    text::localized!(
                        lang,
                        "definition `{}` shadows an earlier definition of the same name; the later definition takes effect",
                        "`{}` 覆盖了先前的同名定义，后定义的内容生效",
                        definition.name
                    )
                },
            );
            diagnostics.push(diagnostic.with_related(RelatedLocation {
                location: location.clone(),
                message: text::localized!(
                    lang,
                    "earlier definition of `{}`",
                    "`{}` 的先前定义",
                    definition.name
                ),
            }));
        }
    }
    let diagnostics = diagnostics.finish();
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

pub(crate) fn syntax_diagnostics(lang: text::UiLanguage, input: &ParsedInput) -> Vec<Diagnostic> {
    match &input.parsed {
        ParsedContent::Text(parsed) => parsed
            .errors()
            .iter()
            .map(|error| diagnostic_from_syntax(lang, error))
            .collect(),
    }
}

pub(crate) fn diagnostic_from_syntax(lang: text::UiLanguage, error: &SyntaxError) -> Diagnostic {
    Diagnostic::new(
        DiagnosticCode::Syntax,
        DiagnosticCode::Syntax.severity(),
        error.range,
        error.localized_message(lang),
    )
}
