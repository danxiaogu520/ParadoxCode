//! Parse source text and prepare document snapshots for indexing.

use crate::documents::{DocumentSnapshot, ParsedSource};
use crate::{record_pipeline_lower, record_pipeline_parse};
use hir::{
    HirFile, lower_shared, lower_shared_for_index_with_ir, lower_shared_with_ir,
    lower_shared_with_ir_and_facts, lower_shared_with_profile,
};
use parser::{FileFormat, ParsedFile, parse_shared};
use rules::ir::{DocumentParser, RulesIr, SymbolFacts};
use rules::{GameProfile, ParserKind, RuleSet};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use text::{AbsPath, LineIndex, LogicalPath};
use vfs::{DocumentId, DocumentSource, ParseCache, SourceFile, SourceRoot};

pub fn parse_source(
    parser: &ParserKind,
    source: &str,
    logical_path: Option<&LogicalPath>,
    rules: &RuleSet,
    profile: &GameProfile,
) -> (Option<ParsedSource>, Option<Arc<HirFile>>) {
    parse_source_with_cache(
        parser,
        source,
        logical_path,
        rules,
        profile,
        None,
        None,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn parse_source_with_cache(
    parser: &ParserKind,
    source: impl Into<Arc<str>>,
    logical_path: Option<&LogicalPath>,
    rules: &RuleSet,
    profile: &GameProfile,
    cache: Option<(&SourceFile, &ParseCache)>,
    ir: Option<&RulesIr>,
    facts: Option<&dyn SymbolFacts>,
    index_only: bool,
) -> (Option<ParsedSource>, Option<Arc<HirFile>>) {
    let Some(format) = text_format(parser) else {
        return (None, None);
    };
    let parsed = cached_or_parse(format, source.into(), cache);
    let hir = lower_parsed(&parsed, logical_path, rules, profile, ir, facts, index_only);
    (Some(ParsedSource::Text(parsed)), Some(Arc::new(hir)))
}

fn text_format(parser: &ParserKind) -> Option<FileFormat> {
    match parser {
        ParserKind::Script => Some(FileFormat::Script),
        ParserKind::Localisation => Some(FileFormat::Localisation),
        ParserKind::Asset | ParserKind::SyntaxOnly | ParserKind::LuaTable => None,
    }
}

fn lower_parsed(
    parsed: &Arc<ParsedFile>,
    logical_path: Option<&LogicalPath>,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: Option<&RulesIr>,
    facts: Option<&dyn SymbolFacts>,
    index_only: bool,
) -> HirFile {
    record_pipeline_lower();
    let Some(path) = logical_path else {
        return lower_shared(Arc::clone(parsed), rules);
    };
    let parsed = Arc::clone(parsed);
    match ir {
        Some(ir) if index_only => {
            lower_shared_for_index_with_ir(parsed, path, rules, profile, ir, facts)
        }
        Some(ir) => match facts {
            Some(facts) => lower_shared_with_ir_and_facts(parsed, path, rules, profile, ir, facts),
            None => lower_shared_with_ir(parsed, path, rules, profile, ir),
        },
        None => lower_shared_with_profile(parsed, path, rules, profile),
    }
}

fn cached_or_parse(
    format: FileFormat,
    source: Arc<str>,
    cache: Option<(&SourceFile, &ParseCache)>,
) -> Arc<ParsedFile> {
    if let Some((file, cache)) = cache
        && let Some(parsed) = cache.load_shared(file, format, &source)
    {
        return Arc::new(parsed);
    }
    record_pipeline_parse();
    let parsed = Arc::new(parse_shared(format, source));
    if let Some((file, cache)) = cache {
        // A cache write is an optimization only; a read-only or full disk cache must never make
        // the workspace scan fail after the source has already been parsed successfully.
        let _ = cache.store(file, format, parsed.source(), &parsed);
    }
    parsed
}

/// Resolves an editor document to the same rule path used for its parsing.
#[must_use]
pub fn logical_path_for_document(
    rules: &RuleSet,
    roots: &[SourceRoot],
    id: &DocumentId,
    path: Option<&Path>,
) -> Option<LogicalPath> {
    path.and_then(|path| {
        roots
            .iter()
            .filter_map(|root| path.strip_prefix(&root.path).ok())
            .filter_map(|relative| LogicalPath::parse(&relative.to_string_lossy()).ok())
            .min_by_key(|path| path.as_str().len())
    })
    .or_else(|| path.and_then(|path| rules.logical_path_for_uri(&path.to_string_lossy())))
    .or_else(|| rules.logical_path_for_uri(id.as_str()))
    .or_else(|| path.and_then(|path| LogicalPath::parse(&path.to_string_lossy()).ok()))
    .or_else(|| {
        id.as_str()
            .split(['/', '\\'])
            .next_back()
            .and_then(|name| LogicalPath::parse(name).ok())
    })
}

fn parser_for_document(
    ir: Option<&RulesIr>,
    rules: &RuleSet,
    profile: &GameProfile,
    roots: &[SourceRoot],
    id: &DocumentId,
    path: Option<&Path>,
) -> Option<(ParserKind, Option<LogicalPath>)> {
    let logical = logical_path_for_document(rules, roots, id, path);
    if logical
        .as_ref()
        .is_some_and(|path| profile.rejects_unlisted_root_file(path.as_str()))
    {
        return None;
    }
    if let Some(category) = logical
        .as_ref()
        .and_then(|path| ir.and_then(|ir| ir.file_rule(path).map(|(_, rule)| rule)))
    {
        return Some((parser_kind(category.parser), logical));
    }
    if ir.is_none_or(|ir| ir.files.is_empty())
        && let Some(category) = logical.as_ref().and_then(|path| rules.classify(path))
    {
        return Some((category.parser.clone(), logical));
    }
    let extension = path
        .and_then(Path::extension)
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .or_else(|| {
            logical.as_ref().and_then(|path| {
                path.as_str()
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
            })
        })?;
    let parser = match extension.as_str() {
        "yml" | "yaml"
            if profile.scan_extensions().is_empty()
                || profile
                    .scan_extensions()
                    .iter()
                    .any(|ext| ext.eq_ignore_ascii_case(&extension)) =>
        {
            ParserKind::Localisation
        }
        "txt" | "gui" | "gfx" | "asset" | "sfx" => ParserKind::Script,
        _ => return None,
    };
    Some((parser, logical))
}

pub fn prepare_document_snapshot(
    rules: &RuleSet,
    profile: &GameProfile,
    roots: &[SourceRoot],
    document: DocumentSnapshot,
) -> DocumentSnapshot {
    prepare_document_snapshot_impl(rules, profile, None, None, roots, document)
}

/// Prepares a document using the active schema arena.
pub fn prepare_document_snapshot_with_ir(
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    roots: &[SourceRoot],
    document: DocumentSnapshot,
) -> DocumentSnapshot {
    prepare_document_snapshot_impl(rules, profile, Some(ir), None, roots, document)
}

/// Uses an immutable base from the same analysis context for isolated scalar edits.
pub fn prepare_document_snapshot_incremental_with_ir(
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    roots: &[SourceRoot],
    document: DocumentSnapshot,
    previous: &HirFile,
) -> DocumentSnapshot {
    prepare_document_snapshot_cancellable(
        rules,
        profile,
        ir,
        roots,
        document,
        Some(previous),
        || false,
    )
    .expect("uninterrupted document preparation")
}

/// Prepares a staged overlay, checking for newer edits between parsing and
/// lowering. Only scripts with a compatible base can reuse a token edit.
pub fn prepare_document_snapshot_cancellable(
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    roots: &[SourceRoot],
    mut document: DocumentSnapshot,
    previous: Option<&HirFile>,
    cancelled: impl Fn() -> bool,
) -> Option<DocumentSnapshot> {
    let Some((format, path)) = parser_for_document(
        Some(ir),
        rules,
        profile,
        roots,
        &document.id,
        document.path.as_deref(),
    )
    .and_then(|(parser, path)| Some((text_format(&parser)?, path))) else {
        document.parsed = None;
        document.hir = None;
        return Some(document);
    };
    let previous = previous.filter(|_| format == FileFormat::Script && path.is_some());
    let edit = previous
        .and_then(|base| parser::prepare_script_token_edit(base.syntax(), document.text.clone()));
    let parsed = edit.as_ref().map_or_else(
        || cached_or_parse(format, document.text.clone(), None),
        |edit| edit.parsed(),
    );
    if cancelled() {
        return None;
    }
    let hir = previous
        .and_then(|base| match &edit {
            Some(edit) => hir::rebase_ignored_token_edit(base, edit).or_else(|| {
                hir::rebase_script_value_edit(base, edit, path.as_ref()?, profile, ir)
                    .inspect(|_| record_pipeline_lower())
            }),
            None => hir::rebase_ignored_quoted_scalar(base, parsed.clone()),
        })
        .unwrap_or_else(|| {
            lower_parsed(
                &parsed,
                path.as_ref(),
                rules,
                profile,
                Some(ir),
                None,
                false,
            )
        });
    document.parsed = Some(ParsedSource::Text(parsed));
    document.hir = Some(Arc::new(hir));
    Some(document)
}

/// Prepares a document using schema IR and candidate workspace symbol facts.
pub fn prepare_document_snapshot_with_ir_and_facts(
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    roots: &[SourceRoot],
    document: DocumentSnapshot,
) -> DocumentSnapshot {
    prepare_document_snapshot_impl(rules, profile, Some(ir), Some(facts), roots, document)
}

pub(super) fn parser_kind(parser: DocumentParser) -> ParserKind {
    match parser {
        DocumentParser::Script => ParserKind::Script,
        DocumentParser::Localisation => ParserKind::Localisation,
        DocumentParser::Asset => ParserKind::Asset,
        DocumentParser::SyntaxOnly => ParserKind::SyntaxOnly,
        DocumentParser::LuaTable => ParserKind::LuaTable,
    }
}

fn prepare_document_snapshot_impl(
    rules: &RuleSet,
    profile: &GameProfile,
    ir: Option<&RulesIr>,
    facts: Option<&dyn SymbolFacts>,
    roots: &[SourceRoot],
    mut document: DocumentSnapshot,
) -> DocumentSnapshot {
    let (parsed, hir) = parser_for_document(
        ir,
        rules,
        profile,
        roots,
        &document.id,
        document.path.as_deref(),
    )
    .map_or((None, None), |(parser, logical_path)| {
        parse_source_with_cache(
            &parser,
            document.text.clone(),
            logical_path.as_ref(),
            rules,
            profile,
            None,
            ir,
            facts,
            false,
        )
    });
    document.parsed = parsed;
    document.hir = hir;
    document
}

/// Reuses lexical facts from a document just prepared in this same rule
/// context. Its path, syntax tree, text and version must be unchanged.
pub fn relower_document_snapshot(
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    roots: &[SourceRoot],
    mut document: DocumentSnapshot,
    facts: Option<&dyn SymbolFacts>,
) -> DocumentSnapshot {
    let Some((_, Some(path))) = parser_for_document(
        Some(ir),
        rules,
        profile,
        roots,
        &document.id,
        document.path.as_deref(),
    ) else {
        return document;
    };
    let Some(ParsedSource::Text(parsed)) = &document.parsed else {
        return document;
    };
    if let (Some(facts), Some(base)) = (facts, &document.hir)
        && std::ptr::eq(base.syntax(), parsed.as_ref())
        && base.logical_path() == Some(&path)
        && base.base_symbol_facts_match(facts)
    {
        return document;
    }
    record_pipeline_lower();
    document.hir = Some(Arc::new(hir::relower_shared_with_ir(
        parsed.clone(),
        document.hir.as_deref(),
        &path,
        profile,
        ir,
        facts,
    )));
    document
}

pub fn unparsed_document(
    id: DocumentId,
    version: Option<i64>,
    text: String,
    source: DocumentSource,
    path: Option<AbsPath>,
) -> DocumentSnapshot {
    let line_index = LineIndex::new(&text);
    DocumentSnapshot {
        facts_tracked: false,
        fact_dependencies: BTreeSet::new(),
        fact_coverage: Default::default(),
        id,
        version,
        text: Arc::from(text),
        line_index,
        source,
        path,
        parsed: None,
        hir: None,
    }
}

pub fn staged_overlay_document(
    id: DocumentId,
    version: i64,
    text: String,
    path: Option<AbsPath>,
) -> DocumentSnapshot {
    unparsed_document(id, Some(version), text, DocumentSource::Overlay, path)
}
