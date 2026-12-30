//! Build per-file index shards from parsed source and HIR facts.

use super::{parse_source_with_cache, parser_kind};
use crate::documents::{FileState, ParsedSource};
use crate::index::{
    Definition, DynamicDefinitionSummary, DynamicParameterSignature, FileIndexShard, Reference,
};
use hir::HirFile;
use parser::ParsedFile;
use rules::ir::{RulesIr, SymbolFacts};
use rules::{GameProfile, RuleSet};
use std::collections::BTreeSet;
use std::sync::Arc;
use text::{LineIndex, PositionRange, TextRange};
use vfs::{ParseCache, SourceFile};

pub fn build_file_state(
    file: &SourceFile,
    source: String,
    revision: u64,
    rules: &RuleSet,
    profile: &GameProfile,
) -> FileState {
    build_file_state_with_cache(file, source, revision, rules, profile, None)
}

pub fn build_file_state_with_cache(
    file: &SourceFile,
    source: String,
    revision: u64,
    rules: &RuleSet,
    profile: &GameProfile,
    parse_cache: Option<&ParseCache>,
) -> FileState {
    build_file_state_impl(
        file,
        source.into(),
        revision,
        rules,
        profile,
        parse_cache,
        None,
        None,
        false,
    )
}

/// Materializes schema-driven HIR and its index shard.
pub fn build_file_state_with_ir(
    file: &SourceFile,
    source: String,
    revision: u64,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    parse_cache: Option<&ParseCache>,
) -> FileState {
    build_file_state_impl(
        file,
        source.into(),
        revision,
        rules,
        profile,
        parse_cache,
        Some(ir),
        None,
        false,
    )
}

/// Materializes an IR-driven file state using candidate workspace symbol facts.
#[allow(clippy::too_many_arguments)]
pub fn build_file_state_with_ir_and_facts(
    file: &SourceFile,
    source: String,
    revision: u64,
    rules: &RuleSet,
    profile: &GameProfile,
    ir: &RulesIr,
    facts: &dyn SymbolFacts,
    parse_cache: Option<&ParseCache>,
) -> FileState {
    build_file_state_impl(
        file,
        source.into(),
        revision,
        rules,
        profile,
        parse_cache,
        Some(ir),
        Some(facts),
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_file_state_impl(
    file: &SourceFile,
    source: Arc<str>,
    revision: u64,
    rules: &RuleSet,
    profile: &GameProfile,
    parse_cache: Option<&ParseCache>,
    ir: Option<&RulesIr>,
    facts: Option<&dyn SymbolFacts>,
    index_only: bool,
) -> FileState {
    let parser = if let Some(ir) = ir.filter(|ir| !ir.files.is_empty()) {
        ir.file_rule(&file.logical_path)
            .map(|(_, rule)| rule)
            .map(|category| parser_kind(category.parser))
    } else {
        rules
            .classify(&file.logical_path)
            .map(|category| category.parser.clone())
    };
    let Some(parser) = parser else {
        return FileState {
            revision,
            source,
            parsed: None,
            hir: None,
            fact_dependencies: BTreeSet::new(),
            symbol_facts_dependency: false,
            template_argument_owners: None,
            shard: Arc::new(FileIndexShard {
                file_id: file.id,
                definitions: Vec::new(),
                references: Vec::new(),
                dynamic_definitions: Vec::new(),
                definition_attributes: Vec::new(),
                scope_dispatches: Some(Box::default()),
                flag_writes: Vec::new(),
                reference_coverage_known: true,
                syntax_error_count: 0,
            }),
            cached_localisation_previews: None,
        };
    };
    let (parsed, hir) = parse_source_with_cache(
        &parser,
        source.clone(),
        Some(&file.logical_path),
        rules,
        profile,
        parse_cache.map(|cache| (file, cache)),
        ir,
        facts,
        index_only,
    );
    let shard = match (parsed.as_ref(), hir.as_deref()) {
        (Some(ParsedSource::Text(parsed)), Some(hir)) => shard_for_source(file, parsed, hir, rules),
        (Some(ParsedSource::Text(parsed)), None) => FileIndexShard {
            file_id: file.id,
            definitions: Vec::new(),
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: parsed.errors().len(),
        },
        (None, _) => FileIndexShard {
            file_id: file.id,
            definitions: Vec::new(),
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        },
    };
    FileState {
        revision,
        source,
        parsed,
        fact_dependencies: BTreeSet::new(),
        template_argument_owners: hir.as_deref().and_then(FileState::collect_argument_owners),
        symbol_facts_dependency: hir
            .as_ref()
            .is_some_and(|hir| hir.depends_on_symbol_facts()),
        hir,
        shard: Arc::new(shard),
        cached_localisation_previews: None,
    }
}

pub fn empty_file_state(file: &SourceFile, revision: u64) -> FileState {
    FileState {
        revision,
        source: Arc::from(""),
        parsed: None,
        hir: None,
        fact_dependencies: BTreeSet::new(),
        symbol_facts_dependency: false,
        template_argument_owners: None,
        shard: Arc::new(FileIndexShard {
            file_id: file.id,
            definitions: Vec::new(),
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: Vec::new(),
            reference_coverage_known: true,
            syntax_error_count: 0,
        }),
        cached_localisation_previews: None,
    }
}

pub fn position_ranges_for_state(state: &FileState) -> Vec<(TextRange, PositionRange)> {
    if state.shard().definitions.is_empty() && state.shard().references.is_empty() {
        return Vec::new();
    }
    let line_index = LineIndex::new(state.source());
    state
        .shard()
        .definitions
        .iter()
        .filter_map(|definition| {
            line_index
                .position_range(state.source(), definition.selection_range)
                .map(|position| (definition.range, position))
        })
        .chain(state.shard().references.iter().filter_map(|reference| {
            line_index
                .position_range(state.source(), reference.range)
                .map(|position| (reference.range, position))
        }))
        .collect()
}

/// Builds one disk shard from the same exported definitions used by
/// [`FileIndexShard::contribution_from_hir`] for open documents.
pub fn shard_for_source(
    file: &SourceFile,
    parsed: &ParsedFile,
    hir: &HirFile,
    rules: &RuleSet,
) -> FileIndexShard {
    let mut definitions = Vec::with_capacity(hir.definitions().len());
    let mut references = Vec::with_capacity(hir.references().len());
    collect_hir_semantics(file, hir, &mut definitions, &mut references);
    // Shards stay resident in the workspace index; exact-fit the vectors so
    // growth doubling does not leave ~2x slack per file.
    definitions.shrink_to_fit();
    references.shrink_to_fit();
    let mut flag_writes = collect_flag_writes(hir, rules);
    flag_writes.shrink_to_fit();
    let dynamic_definitions = collect_dynamic_definitions(hir, rules);
    FileIndexShard {
        file_id: file.id,
        definitions,
        references,
        dynamic_definitions,
        definition_attributes: hir.definition_attributes().to_vec(),
        scope_dispatches: Some(hir.scope_dispatches().cloned().collect()),
        flag_writes,
        reference_coverage_known: hir.analysis_coverage().is_known(),
        syntax_error_count: parsed.errors().len(),
    }
}

impl FileIndexShard {
    /// Fingerprint an open file without allocating a temporary shard.
    /// Definitions start active, just as in [`shard_for_source`].
    #[must_use]
    pub fn contribution_from_hir(hir: &HirFile, rules: &RuleSet) -> u64 {
        crate::index::hash_contribution(
            unique_definitions(hir).map(|d| (d.kind.as_ref(), d.name.as_str(), true)),
            &collect_dynamic_definitions(hir, rules),
            hir.definition_attributes(),
            Some(hir.scope_dispatches()),
            flag_definitions(hir).map(|d| (d.kind.as_ref(), d.name.as_str())),
        )
    }
}

fn flag_definitions(hir: &HirFile) -> impl Iterator<Item = &hir::HirDefinition> {
    hir.definitions()
        .iter()
        .filter(|d| d.range == d.selection_range)
}

fn collect_flag_writes(hir: &HirFile, _rules: &RuleSet) -> Vec<crate::index::FlagWrite> {
    flag_definitions(hir)
        .map(|d| crate::index::FlagWrite {
            kind: d.kind.clone(),
            name: vfs::intern_shard_string(&d.name),
            range: d.selection_range,
        })
        .collect()
}

fn collect_dynamic_definitions(hir: &HirFile, _rules: &RuleSet) -> Vec<DynamicDefinitionSummary> {
    let mut summaries = Vec::with_capacity(hir.dynamic_templates().len());
    if hir.dynamic_templates().is_empty() {
        return summaries;
    }
    for definition in hir.definitions() {
        let Some(template) =
            hir.dynamic_template(&definition.kind, &definition.name, definition.range)
        else {
            continue;
        };
        let parameters = hir
            .parameter_definitions_for_owner(definition.range)
            .map(|parameter| DynamicParameterSignature {
                name: parameter.name.clone(),
                required: hir.parameter_is_required(definition.range, &parameter.name),
            })
            .collect();
        summaries.push(DynamicDefinitionSummary {
            kind: definition.kind.clone(),
            name: definition.name.clone(),
            definition_range: definition.range,
            parameters,
            template: Some(Arc::new(template.clone())),
        });
    }
    summaries.sort_by_key(|summary| summary.definition_range);
    summaries.dedup_by(|left, right| {
        left.definition_range == right.definition_range
            && left.kind.eq_ignore_ascii_case(&right.kind)
            && left.name.eq_ignore_ascii_case(&right.name)
    });
    summaries
}

fn unique_definitions(hir: &HirFile) -> impl Iterator<Item = &hir::HirDefinition> {
    // Distinct ranges prove distinct sites. For projections and recovery
    // that can share a range, retain the first spelling of each exact
    // (kind, name, range) tuple before interning. The file is fixed here.
    let ordered = hir
        .definitions()
        .windows(2)
        .all(|pair| pair[0].range < pair[1].range);
    let mut seen = rustc_hash::FxHashSet::default();
    hir.definitions()
        .iter()
        .filter(move |&d| ordered || seen.insert((d.kind.as_ref(), d.name.as_str(), d.range)))
}

fn collect_hir_semantics(
    file: &SourceFile,
    hir: &HirFile,
    definitions: &mut Vec<Definition>,
    references: &mut Vec<Reference>,
) {
    for definition in unique_definitions(hir) {
        definitions.push(Definition {
            kind: vfs::intern_shard_string(&definition.kind),
            name: vfs::intern_shard_string(&definition.name),
            file_id: file.id,
            range: definition.range,
            selection_range: definition.selection_range,
            active: true,
        });
    }
    for reference in hir.references() {
        references.push(Reference {
            kind: vfs::intern_shard_string(&reference.kind),
            name: vfs::intern_shard_string(&reference.name),
            range: reference.range,
        });
    }
}
