//! Editor-neutral semantic token queries.
//!
//! Highlighting is a deterministic single pass over the loss-aware CST plus a flat set of
//! rule-known keys and active dynamic definition names. Classification never depends on diagnostics
//! validity: a document with syntax errors still produces tokens from every recoverable node. The
//! stable legend contract lives in [`crate::SemanticTokenType`]; protocol adapters only convert
//! ranges and legend indices.

use rustc_hash::FxHashSet;
use std::sync::Arc;

use engine::{AnalysisSnapshot, DocumentId};
use parser::{CstKind, CstNode, FileFormat, ParsedFile};
use text::TextRange;

use crate::semantic::workspace_member_names_cached;
use crate::support::{ParsedContent, input_for_document};
use crate::types::{CancellationToken, Cancelled, SemanticToken, SemanticTokenType, uncancelled};

/// Returns semantic tokens for an open script document.
#[must_use]
pub fn semantic_tokens(snapshot: &AnalysisSnapshot, document: &DocumentId) -> Vec<SemanticToken> {
    uncancelled(semantic_tokens_with_cancellation(
        snapshot,
        document,
        &CancellationToken::new(),
    ))
}

/// Returns semantic tokens with cooperative cancellation checkpoints.
///
/// Script and localisation documents use their respective CST frontends.
pub fn semantic_tokens_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticToken>, Cancelled> {
    semantic_tokens_in_range_with_cancellation(snapshot, document, None, cancellation)
}

/// Returns semantic tokens intersecting `range` with cooperative cancellation.
///
/// The range is a UTF-8 byte span in the document.  CST nodes whose complete source range is
/// outside the viewport are skipped before descending, so a large generated file does not pay
/// the classification cost for entities the editor did not request.  Passing `None` is the full
/// document query used by [`semantic_tokens_with_cancellation`].
pub fn semantic_tokens_in_range_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    range: Option<TextRange>,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticToken>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(Vec::new());
    };
    if input.format == FileFormat::Localisation {
        let ParsedContent::Text(parsed) = &input.parsed;
        return localisation_tokens(snapshot, parsed, range, cancellation);
    }
    let keys = semantic_keys(snapshot);
    let profile = snapshot.game_profile();
    let ParsedContent::Text(parsed) = &input.parsed;
    let mut tokens = Vec::new();
    collect_tokens(
        parsed,
        parsed.root(),
        &keys,
        profile,
        &mut tokens,
        cancellation,
        range,
    )?;
    if let Some(hir) = input.hir.as_deref().filter(|hir| hir.uses_ir()) {
        for token in &mut tokens {
            if !matches!(
                token.token_type,
                SemanticTokenType::Variable | SemanticTokenType::Parameter
            ) && let Some(fact) = hir.field_fact_at(token.range)
            {
                let ir = snapshot.ir();
                token.token_type = if fact.fields.iter().any(|id| ir.field(*id).control.is_some()) {
                    SemanticTokenType::Keyword
                } else if !fact.fields.is_empty() {
                    SemanticTokenType::Function
                } else {
                    SemanticTokenType::Property
                };
            }
            if hir.definitions_at_selection(token.range).next().is_some() {
                token.definition = true;
            }
        }
    }
    let mut projected = std::collections::BTreeMap::<TextRange, Vec<SemanticToken>>::new();
    crate::ir::template::for_each_consumption(
        snapshot,
        &input,
        range,
        cancellation,
        &mut |source, invocation, body| {
            for call in &body.rendered.calls {
                let Some((parameter, relative)) = &call.source else {
                    continue;
                };
                let Some(mapped) = hir::template_instance::project_binding_range(
                    parameter,
                    *relative,
                    source.syntax(),
                    crate::ir::template::call_arguments(source, invocation),
                ) else {
                    continue;
                };
                if range.is_some_and(|requested| {
                    mapped.end() <= requested.start() || requested.end() <= mapped.start()
                }) {
                    continue;
                }
                projected.entry(mapped).or_default().push(SemanticToken {
                    range: mapped,
                    token_type: SemanticTokenType::Function,
                    definition: false,
                });
            }
            let parsed = body.hir.syntax();
            let mut nested = Vec::new();
            collect_tokens(
                parsed,
                parsed.root(),
                &keys,
                profile,
                &mut nested,
                cancellation,
                None,
            )?;
            for mut token in nested {
                cancellation.checkpoint()?;
                if !body.rendered.pieces.iter().any(|piece| {
                    (piece.script || piece.binding_source.as_ref().is_some_and(|map| map.script))
                        && piece.range.start() <= token.range.start()
                        && token.range.end() <= piece.range.end()
                }) {
                    continue;
                }
                if let Some(fact) = body.hir.field_fact_at(token.range) {
                    let controls = fact
                        .fields
                        .iter()
                        .filter(|id| snapshot.ir().field(**id).control.is_some())
                        .count();
                    token.token_type = if !fact.fields.is_empty() && controls == fact.fields.len() {
                        SemanticTokenType::Keyword
                    } else if controls > 0 || fact.fields.is_empty() {
                        SemanticTokenType::Property
                    } else {
                        SemanticTokenType::Function
                    };
                }
                token.definition = body
                    .hir
                    .definitions_at_selection(token.range)
                    .next()
                    .is_some();
                let Some(mapped) = crate::ir::template::project_source_range(
                    body,
                    token.range,
                    source,
                    invocation,
                ) else {
                    continue;
                };
                if range.is_some_and(|requested| {
                    mapped.end() <= requested.start() || requested.end() <= mapped.start()
                }) {
                    continue;
                }
                token.range = mapped;
                projected.entry(mapped).or_default().push(token);
            }
            Ok(())
        },
    )?;
    // Multiple consumption contexts must agree before publishing a token kind.
    let additions = projected
        .into_values()
        .filter_map(|choices| {
            let first = choices.first()?;
            choices
                .iter()
                .all(|choice| choice == first)
                .then(|| first.clone())
        })
        .collect::<Vec<_>>();
    if !additions.is_empty() {
        let mut merged = Vec::with_capacity(tokens.len() + additions.len());
        for token in tokens {
            if token.token_type != SemanticTokenType::String {
                merged.push(token);
                continue;
            }
            let mut start = token.range.start();
            // The projection map orders additions by (start, end). Only
            // additions inside this string can leave a gap in its coloring.
            let first = additions.partition_point(|item| item.range.start() < start);
            for addition in &additions[first..] {
                if addition.range.start() > token.range.end() {
                    break;
                }
                if token.range.end() < addition.range.end() {
                    continue;
                }
                if start < addition.range.start() {
                    let mut fragment = token.clone();
                    fragment.range =
                        TextRange::new(start, addition.range.start()).expect("ordered token gap");
                    merged.push(fragment);
                }
                start = start.max(addition.range.end());
            }
            if start < token.range.end() {
                let mut fragment = token;
                fragment.range =
                    TextRange::new(start, fragment.range.end()).expect("ordered token suffix");
                merged.push(fragment);
            }
        }
        merged.extend(additions);
        merged.sort_by_key(|token| token.range);
        merged.dedup();
        tokens = merged;
    }
    Ok(tokens)
}

/// Leave prose and escapes to the TextMate grammar. Tokens inside a value must never
/// overlap a covering string token or mask a neighbour in the same colour run.
fn localisation_tokens(
    snapshot: &AnalysisSnapshot,
    parsed: &ParsedFile,
    viewport: Option<TextRange>,
    cancellation: &CancellationToken,
) -> Result<Vec<SemanticToken>, Cancelled> {
    use crate::localisation::content::{entries_from, member};
    use SemanticTokenType as Ty;
    use parser::localisation_text::{Kind, fragments};
    let words = hir::localisation::Vocabulary::new(snapshot.ir());
    let mut tokens = Vec::new();
    let mut emit = |range: TextRange, ty, definition| {
        if !range.is_empty() {
            push_token_if_visible(&mut tokens, range, ty, definition, viewport);
        }
    };
    for entry in entries_from(parsed, viewport.map_or(0, |v| v.start())) {
        if viewport.is_some_and(|v| entry.range().start() >= v.end()) {
            break;
        }
        cancellation.checkpoint()?;
        if entry.kind() == CstKind::Comment {
            emit(entry.range(), Ty::Comment, false);
        }
        for child in entry.children() {
            match child.kind() {
                CstKind::LocalisationKey if entry.kind() == CstKind::LanguageHeader => {
                    emit(child.range(), Ty::Type, false)
                }
                CstKind::LocalisationKey => emit(child.range(), Ty::Property, true),
                CstKind::Version => emit(child.range(), Ty::Number, false),
                CstKind::Comment => emit(child.range(), Ty::Comment, false),
                CstKind::LocalisationString | CstKind::UnquotedValue => {
                    for fragment in fragments(parsed, entry) {
                        cancellation.checkpoint()?;
                        match fragment.kind {
                            Kind::Colour => emit(fragment.range, Ty::Keyword, false),
                            Kind::Flag => emit(fragment.body.range, Ty::Variable, false),
                            Kind::Parameter => {
                                let ty = if fragment.closed
                                    && member(snapshot, "localisation", fragment.body.text)
                                {
                                    Ty::Property
                                } else {
                                    Ty::Parameter
                                };
                                emit(fragment.range, ty, false);
                            }
                            Kind::Dynamic => {
                                for part in fragment.parts() {
                                    let ty = if part.range.end() == fragment.body.range.end()
                                        && (words.command(part.text).is_some()
                                            || words.scopes.get(part.text).is_none())
                                    {
                                        Ty::Function
                                    } else if words.scopes.get(part.text).is_some() {
                                        Ty::Type
                                    } else if part.text.bytes().all(|b| b.is_ascii_digit()) {
                                        Ty::Number
                                    } else {
                                        Ty::Variable
                                    };
                                    emit(part.range, ty, false);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(tokens)
}

/// Rule and profile keys exclude record table columns. The index domain
/// shares this vocabulary across document edits.
fn static_semantic_keys(snapshot: &AnalysisSnapshot) -> Arc<FxHashSet<String>> {
    let revision = snapshot.revision();
    const KEY: &str = "semantic-keys:static";
    if let Some(cached) = snapshot.query_cache().get(revision, KEY) {
        return cached;
    }
    let mut keys = snapshot
        .game_profile()
        .fallback_keys
        .iter()
        .map(|key| key.to_ascii_lowercase())
        .collect::<FxHashSet<_>>();
    let ir = snapshot.ir();
    for schema in &ir.schemas {
        for symbol in schema.exact.keys() {
            let name = ir.strings.resolve(*symbol);
            if !keys.contains(name) {
                keys.insert(name.to_owned());
            }
        }
    }
    let keys = Arc::new(keys);
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Index,
        KEY.to_owned(),
        Arc::clone(&keys),
    );
    keys
}

/// Keep the large rule vocabulary shared when overlays change. The smaller
/// dynamic vocabulary belongs only to the revision whose owners are visible.
struct SemanticKeys {
    rules: Arc<FxHashSet<String>>,
    dynamic: FxHashSet<String>,
}

impl SemanticKeys {
    fn contains(&self, text: &str) -> bool {
        let lower;
        let name = if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
            lower = text.to_ascii_lowercase();
            lower.as_str()
        } else {
            text
        };
        self.rules.contains(name) || self.dynamic.contains(name)
    }
}

fn semantic_keys(snapshot: &AnalysisSnapshot) -> Arc<SemanticKeys> {
    const KEY: &str = "semantic-keys:active";
    let revision = snapshot.revision();
    if let Some(cached) = snapshot.query_cache().get(revision, KEY) {
        return cached;
    }
    let ir = snapshot.ir();
    let mut dynamic = FxHashSet::default();
    // Use the same overlay- and priority-aware member view as completion.
    for info in &ir.types {
        let name = ir.strings.resolve(info.name);
        if crate::semantic::dynamic_definition_type(snapshot, name) {
            let members = workspace_member_names_cached(snapshot, name);
            dynamic.extend(members.iter().map(|member| member.to_ascii_lowercase()));
        }
    }
    let keys = Arc::new(SemanticKeys {
        rules: static_semantic_keys(snapshot),
        dynamic,
    });
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Documents,
        KEY.to_owned(),
        Arc::clone(&keys),
    );
    keys
}

/// Recursively classifies one CST node in source order.
fn collect_tokens(
    parsed: &ParsedFile,
    node: CstNode<'_>,
    keys: &SemanticKeys,
    profile: &rules::GameProfile,
    tokens: &mut Vec<SemanticToken>,
    cancellation: &CancellationToken,
    range: Option<TextRange>,
) -> Result<(), Cancelled> {
    cancellation.checkpoint()?;
    if let Some(viewport) = range
        && (node.range().end() <= viewport.start() || node.range().start() >= viewport.end())
    {
        return Ok(());
    }
    match node.kind() {
        CstKind::Comment => push_token_if_visible(
            tokens,
            node.range(),
            SemanticTokenType::Comment,
            false,
            range,
        ),
        CstKind::Key => {
            if let Some(text) = parsed.text(node.range()) {
                let (token_type, definition) = classify_identifier(text, true, keys, profile);
                push_token_if_visible(tokens, node.range(), token_type, definition, range);
            }
        }
        CstKind::Operator => push_token_if_visible(
            tokens,
            node.range(),
            SemanticTokenType::Operator,
            false,
            range,
        ),
        CstKind::HeaderBlock => {
            // The header is the leading scalar child; its block content follows.
            if let Some(header) = node.children().next() {
                if header.kind() == CstKind::BareValue {
                    push_token_if_visible(
                        tokens,
                        header.range(),
                        SemanticTokenType::Type,
                        false,
                        range,
                    );
                } else {
                    collect_tokens(parsed, header, keys, profile, tokens, cancellation, range)?;
                }
            }
            for child in node.children().skip(1) {
                collect_tokens(parsed, child, keys, profile, tokens, cancellation, range)?;
            }
        }
        CstKind::ParameterCondition => {
            // The condition name is a parameter selector such as `country` in `[[!country] … ]`.
            for child in node.children() {
                if child.kind() == CstKind::BareValue {
                    push_token_if_visible(
                        tokens,
                        child.range(),
                        SemanticTokenType::Parameter,
                        false,
                        range,
                    );
                } else {
                    collect_tokens(parsed, child, keys, profile, tokens, cancellation, range)?;
                }
            }
        }
        CstKind::BareValue | CstKind::QuotedString => {
            if let Some(text) = parsed.text(node.range()) {
                let (token_type, definition) = classify_identifier(text, false, keys, profile);
                push_token_if_visible(tokens, node.range(), token_type, definition, range);
            }
        }
        CstKind::Property
        | CstKind::Value
        | CstKind::Block
        | CstKind::ParameterBlock
        | CstKind::Document
        | CstKind::Error => {
            for child in node.children() {
                collect_tokens(parsed, child, keys, profile, tokens, cancellation, range)?;
            }
        }
        // The BOM and localisation node kinds never reach a Script document walk.
        CstKind::Bom
        | CstKind::LocalisationDocument
        | CstKind::LanguageHeader
        | CstKind::LocalisationEntry
        | CstKind::LocalisationKey
        | CstKind::Version
        | CstKind::LocalisationString
        | CstKind::UnquotedValue => {}
    }
    Ok(())
}

/// Classifies a scalar by spelling. `is_key` selects the key-position rules: quoted keys stay
/// data properties, `@name` keys are variable definitions, control-flow keys are keywords, and
/// rule-known keys are functions.
fn classify_identifier(
    text: &str,
    is_key: bool,
    keys: &SemanticKeys,
    profile: &rules::GameProfile,
) -> (SemanticTokenType, bool) {
    if text.starts_with('"') {
        return if is_key {
            (SemanticTokenType::Property, false)
        } else {
            (SemanticTokenType::String, false)
        };
    }
    if text.starts_with('@') {
        // `@name` in key position binds a scripted variable; value positions use it.
        return (SemanticTokenType::Variable, is_key);
    }
    if is_parameter_spelling(text) {
        return (SemanticTokenType::Parameter, false);
    }
    if is_key {
        if profile.is_control_flow_key(text) {
            return (SemanticTokenType::Keyword, false);
        }
        return if keys.contains(text) {
            (SemanticTokenType::Function, false)
        } else {
            (SemanticTokenType::Property, false)
        };
    }
    if is_number_spelling(text) {
        return (SemanticTokenType::Number, false);
    }
    if text.eq_ignore_ascii_case("yes")
        || text.eq_ignore_ascii_case("no")
        || text.eq_ignore_ascii_case("true")
        || text.eq_ignore_ascii_case("false")
    {
        return (SemanticTokenType::Boolean, false);
    }
    (SemanticTokenType::String, false)
}

/// Matches the `$name$` parameter spelling.
fn is_parameter_spelling(text: &str) -> bool {
    text.len() >= 3
        && text.starts_with('$')
        && text.ends_with('$')
        && !text[1..text.len() - 1].contains('$')
}

/// Matches the numeric scalar spelling `-?[0-9]+(\.[0-9]+)?`.
fn is_number_spelling(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let Some((integer, fraction)) = digits.split_once('.') else {
        return !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    };
    !integer.is_empty()
        && integer.bytes().all(|byte| byte.is_ascii_digit())
        && !fraction.is_empty()
        && fraction.bytes().all(|byte| byte.is_ascii_digit())
}

fn token(range: TextRange, token_type: SemanticTokenType, definition: bool) -> SemanticToken {
    SemanticToken {
        range,
        token_type,
        definition,
    }
}

fn push_token_if_visible(
    tokens: &mut Vec<SemanticToken>,
    token_range: TextRange,
    token_type: SemanticTokenType,
    definition: bool,
    viewport: Option<TextRange>,
) {
    if viewport
        .is_none_or(|range| token_range.end() > range.start() && token_range.start() < range.end())
    {
        tokens.push(token(token_range, token_type, definition));
    }
}
