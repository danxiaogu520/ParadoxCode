//! Resolve mission prerequisites and assemble mission preview payloads.

use super::{HoverCard, HoverCardMission, MissionCardAssets, sprite_asset};
use crate::resolution::localisation_values_by_key;
use crate::support::{ParsedInput, contains, input_for_document, input_for_source_file};
use crate::types::{CancellationToken, Cancelled, Location};
use engine::AnalysisSnapshot;
use text::{TextRange, TextSize};

/// The `required_missions` member under `position`, if any: bare block
/// members carry no semantic reference, so the parse model's prerequisite
/// token ranges are the anchor.
pub(super) fn required_mission_at(input: &ParsedInput, position: TextSize) -> Option<String> {
    let loaded = game::mission::view(&input.profile)?.parse(&input.source);
    for mission in loaded
        .file
        .trees
        .iter()
        .flat_map(|tree| tree.missions.iter())
    {
        for (index, range) in mission.required_ranges.iter().enumerate() {
            if contains(*range, position) {
                return mission.required.get(index).cloned();
            }
        }
    }
    None
}

/// Loads the parsed input behind a definition location: the open overlay
/// when one backs it (freshest text), else the indexed disk file.
pub(super) fn input_for_location(
    snapshot: &AnalysisSnapshot,
    location: &Location,
) -> Option<ParsedInput> {
    if let Some(document) = location.document.as_ref()
        && let Some(input) = input_for_document(snapshot, document)
    {
        return Some(input);
    }
    let file = location.file.as_ref()?;
    input_for_source_file(snapshot, *file)
}

pub(super) fn mission_card(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
    cancellation: &CancellationToken,
) -> Result<Option<HoverCard>, Cancelled> {
    if input.format != parser::FileFormat::Script
        || !crate::mission::is_mission_path(&input.profile, input.path.as_ref())
    {
        return Ok(None);
    }
    cancellation.checkpoint()?;
    let loaded = game::mission::view(&input.profile)
        .expect("mission path has a declared view")
        .parse(&input.source);
    let Some(mission) = loaded
        .file
        .trees
        .iter()
        .flat_map(|tree| tree.missions.iter())
        .find(|mission| contains(mission.id_range, position))
    else {
        return Ok(None);
    };
    mission_card_for_mission(snapshot, mission, cancellation)
}

/// Renders the mission card for a reference's target: the mission in `target`
/// whose key token is the definition selection, else the first with a
/// matching id (name-keyed definitions and parsed ids share spelling).
pub(super) fn mission_card_for_reference(
    snapshot: &AnalysisSnapshot,
    target: &ParsedInput,
    selection: TextRange,
    name: &str,
    cancellation: &CancellationToken,
) -> Result<Option<HoverCard>, Cancelled> {
    if !crate::mission::is_mission_path(&target.profile, target.path.as_ref()) {
        return Ok(None);
    }
    cancellation.checkpoint()?;
    let loaded = game::mission::view(&target.profile)
        .expect("mission path has a declared view")
        .parse(&target.source);
    let mut by_name = None;
    for mission in loaded
        .file
        .trees
        .iter()
        .flat_map(|tree| tree.missions.iter())
    {
        if contains(mission.id_range, selection.start()) {
            return mission_card_for_mission(snapshot, mission, cancellation);
        }
        if by_name.is_none() && mission.id.eq_ignore_ascii_case(name) {
            by_name = Some(mission);
        }
    }
    match by_name {
        Some(mission) => mission_card_for_mission(snapshot, mission, cancellation),
        None => Ok(None),
    }
}

/// Renders the mission card for one parsed mission: localised title, icon
/// texture, and the fixed node chrome.
fn mission_card_for_mission(
    snapshot: &AnalysisSnapshot,
    mission: &game::mission::Mission,
    cancellation: &CancellationToken,
) -> Result<Option<HoverCard>, Cancelled> {
    // The title key comes from the mission's `$_title` binding — the JSON is
    // the single source; an absent binding degrades to no title (the client
    // falls back to the raw id).
    let title_key = snapshot
        .localisation_template_key(
            &snapshot
                .game_profile()
                .mission_view
                .as_ref()
                .expect("declared view")
                .symbol_kind,
            "name",
            &mission.id,
        )
        .unwrap_or_default();
    let titles = localisation_values_by_key(snapshot, &[title_key.as_str()], cancellation)?;
    let title = titles.get(&title_key).cloned();
    let icon = mission.icon.clone();
    let icon_asset = match icon.as_deref() {
        Some(name) => sprite_asset(snapshot, name, cancellation)?,
        None => None,
    };
    // The frame sprite is card chrome: it comes from the profile's mission
    // card declaration, not from this renderer.
    let frame = match snapshot
        .game_profile()
        .hover_card(
            &snapshot
                .game_profile()
                .mission_view
                .as_ref()
                .expect("declared view")
                .symbol_kind,
        )
        .and_then(|spec| spec.chrome.get("frame"))
    {
        Some(name) => sprite_asset(snapshot, name, cancellation)?,
        None => None,
    };
    if icon_asset.is_none() && frame.is_none() {
        // Nothing renders without at least a frame; a text-only hover is
        // already served by the semantic pipeline.
        return Ok(None);
    }
    Ok(Some(HoverCard {
        kind: "mission",
        asset: icon_asset,
        mission: Some(HoverCardMission {
            id: mission.id.clone(),
            icon,
            title_key,
            title,
            required: mission.required.clone(),
        }),
        card_assets: Some(MissionCardAssets { frame }),
        event: None,
        event_assets: None,
    }))
}
