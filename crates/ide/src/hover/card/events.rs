//! Resolve event references and assemble event preview payloads.

use super::{
    CardAnchor, EventCardAssets, HoverCard, HoverCardAsset, HoverCardEvent, HoverCardEventOption,
    card_anchor_at, card_anchor_for_selection, sprite_asset, within,
};
use crate::resolution::{localisation_values_by_key, symbol_candidates_for_hover};
use crate::support::{ParsedInput, input_for_document};
use crate::types::{CancellationToken, Cancelled};
use engine::{AnalysisSnapshot, DocumentId};
use text::{TextRange, TextSize};

/// Opens a pinned event by identity so edits above the event cannot retarget the preview.
pub fn event_preview_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    id: &str,
    cancellation: &CancellationToken,
) -> Result<Option<HoverCard>, Cancelled> {
    cancellation.checkpoint()?;
    let Some(input) = input_for_document(snapshot, document) else {
        return Ok(None);
    };
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let mut definitions = hir
        .definitions()
        .iter()
        .filter(|d| d.kind.as_ref() == "event" && d.name.eq_ignore_ascii_case(id));
    let Some(definition) = definitions.next() else {
        return Ok(None);
    };
    if definitions.next().is_some() {
        return Ok(None);
    }
    let anchor = CardAnchor {
        kind: &definition.kind,
        name: Some(&definition.name),
        name_field: None,
        block_range: definition.range,
    };
    event_card_for_anchor(snapshot, &input, anchor, cancellation, true)
}

pub(super) fn event_card(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<HoverCard>, Cancelled> {
    if input.format != parser::FileFormat::Script {
        return Ok(None);
    }
    cancellation.checkpoint()?;
    let Some(anchor) = card_anchor_at(input, position) else {
        return Ok(None);
    };
    event_card_for_anchor(snapshot, input, anchor, cancellation, false)
}

/// Renders the event card for a reference's target: the cardable block the
/// selection points into (see [`card_anchor_for_selection`]).
pub(super) fn event_card_for_reference(
    snapshot: &AnalysisSnapshot,
    target: &ParsedInput,
    selection: TextRange,
    cancellation: &CancellationToken,
) -> Result<Option<HoverCard>, Cancelled> {
    if target.format != parser::FileFormat::Script {
        return Ok(None);
    }
    let Some(anchor) = card_anchor_for_selection(target, selection.start()) else {
        return Ok(None);
    };
    event_card_for_anchor(snapshot, target, anchor, cancellation, false)
}

/// Renders one anchored definition as the event window. Field semantics are
/// not hardcoded here: which fields carry localisation keys or sprite names
/// is queried from the semantic rules of the card's declared context, and the
/// fixed chrome plus any sprite-name probes come from the profile's card
/// declaration. The renderer serves the `event` kind; other cardable kinds
/// route to their own renderers.
fn event_card_for_anchor(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    anchor: CardAnchor<'_>,
    cancellation: &CancellationToken,
    full_text: bool,
) -> Result<Option<HoverCard>, Cancelled> {
    if !anchor.kind.eq_ignore_ascii_case("event") {
        return Ok(None);
    }
    let profile = input.profile.as_ref();
    let Some(spec) = profile.hover_card(anchor.kind) else {
        return Ok(None);
    };
    let Some(hir) = input.hir.as_deref() else {
        return Ok(None);
    };
    let properties = hir.properties();
    // Direct children of the anchored block: paths include each property's
    // own key, so a child of the block has a two-element path.
    let child_scalar = |key: &str| -> Option<String> {
        properties
            .iter()
            .filter(|property| {
                property.path.len() == 2 && within(anchor.block_range, property.range)
            })
            .find(|property| property.key.eq_ignore_ascii_case(key))
            .and_then(|property| property.scalar.as_ref())
            .map(|scalar| scalar.value.to_string())
    };
    let Some(id) = anchor
        .name
        .map(str::to_owned)
        .or_else(|| anchor.name_field.and_then(child_scalar))
    else {
        return Ok(None);
    };
    // Only fields the rule set types as localisation keys are read as such:
    // a field whose typing disappears from the rules stops resolving here the
    // same moment validation stops checking it.
    let field_semantics = if hir.uses_ir() {
        let ir = snapshot.ir();
        fn typed(ir: &rules::ir::RulesIr, matcher: rules::ir::MatcherId, kind: &str) -> bool {
            match ir.matcher(matcher) {
                rules::ir::Matcher::Loc => kind == "localisation",
                rules::ir::Matcher::Ref(rules::ir::RefTarget::Type { type_id, .. }) => {
                    ir.strings.resolve(ir.type_info(*type_id).name) == kind
                }
                rules::ir::Matcher::Union(items) => items.iter().any(|id| typed(ir, *id, kind)),
                _ => false,
            }
        }
        let mut semantics = crate::semantic::ConstructFieldSemantics {
            localisation_fields: Vec::new(),
            sprite_fields: Vec::new(),
        };
        for property in properties.iter().filter(|property| {
            property.path.len() == 2 && within(anchor.block_range, property.range)
        }) {
            let Some(fact) = hir.field_fact_at(property.key_range) else {
                continue;
            };
            for id in &fact.fields {
                let rules::ir::FieldValue::Scalar(matcher) = ir.field(*id).value else {
                    continue;
                };
                if typed(ir, matcher, "localisation") {
                    semantics.localisation_fields.push(property.key.to_string());
                }
                if typed(ir, matcher, "sprite") {
                    semantics.sprite_fields.push(property.key.to_string());
                }
            }
        }
        Some(semantics)
    } else {
        None
    };
    let localisation_value = |field: &str| -> Option<String> {
        field_semantics
            .as_ref()
            .is_some_and(|semantics| {
                semantics
                    .localisation_fields
                    .iter()
                    .any(|typed| typed.eq_ignore_ascii_case(field))
            })
            .then(|| child_scalar(field))
            .flatten()
    };
    // Title and description keys are read verbatim from the fields: the
    // engine looks up whatever scalar the event declares. The near-universal
    // `<id>.t`/`<id>.d` spellings live inside those values as modder
    // convention, so an absent field (or a conditional `desc` block without
    // a single scalar) yields no key rather than a fabricated one.
    let title_key = localisation_value("title");
    let desc_key = localisation_value("desc");
    // Sprite-valued fields resolve the same way; the first typed field backs
    // the window's picture slot.
    let sprite_field = field_semantics
        .as_ref()
        .and_then(|semantics| semantics.sprite_fields.first());
    let picture = sprite_field.and_then(|field| child_scalar(field));
    // Option blocks: `option`-keyed direct children of this block; each
    // one's `name` is the matching three-element-path property inside it.
    let mut options: Vec<(TextRange, Option<String>)> = properties
        .iter()
        .filter(|property| {
            property.path.len() == 2
                && property.key.eq_ignore_ascii_case("option")
                && within(anchor.block_range, property.range)
        })
        .map(|property| {
            let name = properties
                .iter()
                .find(|nested| {
                    nested.path.len() == 3
                        && nested.key.eq_ignore_ascii_case("name")
                        && within(property.range, nested.range)
                })
                .and_then(|nested| nested.scalar.as_ref())
                .map(|scalar| scalar.value.to_string());
            (property.range, name)
        })
        .collect();
    options.sort_by_key(|(range, _)| range.start());
    cancellation.checkpoint()?;
    let mut keys: Vec<String> = title_key
        .clone()
        .into_iter()
        .chain(desc_key.clone())
        .chain(options.iter().filter_map(|(_, name)| name.clone()))
        .collect();
    keys.sort();
    keys.dedup();
    let lookup_keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut sources = std::collections::BTreeMap::new();
    let texts = if full_text {
        let mut texts = std::collections::HashMap::new();
        for key in lookup_keys {
            let candidates =
                symbol_candidates_for_hover(snapshot, "localisation", key, cancellation)?;
            if let Some(definition) =
                crate::resolution::effective_localisation_candidate(&candidates)
                && let Some(pair) =
                    crate::localisation::localisation_text_from_source(snapshot, definition)
                        .or_else(|| crate::localisation::localisation_preview(snapshot, definition))
                && vfs::preview_language_is_target(
                    pair.0.as_deref(),
                    snapshot.localisation_preview_language(),
                )
            {
                sources.insert(
                    key.to_owned(),
                    crate::resolution::definition_selection_location(definition),
                );
                texts.insert(key.to_owned(), pair);
            }
        }
        texts
    } else {
        localisation_values_by_key(snapshot, &lookup_keys, cancellation)?
    };
    let resolved = |key: &str| texts.get(key).cloned();
    let event = HoverCardEvent {
        sources,
        conditional_desc: properties
            .iter()
            .find(|p| {
                p.key.eq_ignore_ascii_case("desc")
                    && p.path.len() == 2
                    && p.scalar.is_none()
                    && within(anchor.block_range, p.range)
            })
            .map(|p| crate::support::local_location(input, p.key_range)),
        id: id.clone(),
        picture: picture.clone(),
        title_key: title_key.clone(),
        title: title_key.as_deref().and_then(resolved),
        desc: desc_key.as_deref().and_then(resolved),
        desc_key,
        options: options
            .into_iter()
            .map(|(_, name)| {
                let name_key = name.unwrap_or_default();
                HoverCardEventOption {
                    name: resolved(&name_key),
                    name_key,
                }
            })
            .collect(),
    };
    let picture_asset = match picture.as_deref() {
        Some(name) => sprite_asset(snapshot, name, cancellation)?,
        None => None,
    };
    // When the exact spelling misses, the field's declared probe prefix is
    // tried once (vanilla event pictures name their sprites bare; mods
    // sometimes define them prefixed). A value already carrying the prefix is
    // not probed again — every acceptance path would double-count it.
    let picture_asset = match picture_asset {
        Some(asset) => Some(asset),
        None => match (
            picture.as_deref(),
            sprite_field.and_then(|field| spec.sprite_probes.get(field)),
        ) {
            (Some(name), Some(prefix))
                if !name
                    .to_ascii_uppercase()
                    .starts_with(&prefix.to_ascii_uppercase()) =>
            {
                sprite_asset(snapshot, &format!("{prefix}{name}"), cancellation)?
            }
            _ => None,
        },
    };
    let chrome = |slot: &str| -> Result<Option<HoverCardAsset>, Cancelled> {
        match spec.chrome.get(slot) {
            Some(name) => sprite_asset(snapshot, name, cancellation),
            None => Ok(None),
        }
    };
    let background_top = chrome("background_top")?;
    if !full_text && picture_asset.is_none() && background_top.is_none() {
        return Ok(None);
    }
    let event_assets = EventCardAssets {
        background_top,
        background_middle: chrome("background_middle")?,
        background_bottom_s: chrome("background_bottom_s")?,
        background_bottom_m: chrome("background_bottom_m")?,
        background_bottom_l: chrome("background_bottom_l")?,
        option_button: chrome("option_button")?,
    };
    Ok(Some(HoverCard {
        kind: "event",
        asset: picture_asset,
        mission: None,
        card_assets: None,
        event: Some(event),
        event_assets: Some(event_assets),
    }))
}
