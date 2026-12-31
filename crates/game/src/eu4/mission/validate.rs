//! Structural validation of a mission file.
//!
//! Checks are file-local: duplicate ids, dangling `required_missions` references,
//! dependency cycles, and suspicious layout values. [`validate_in`] additionally
//! resolves dangling references against a universe of other files (the mod's
//! mission files), because cross-file references are legitimate EU4 1.35+;
//! [`validate_with_universe_ids`] accepts the universe as a precomputed id set,
//! which is how the language-server pipeline shares one parse across files.
//! The editor renders these as in-canvas markers and a panel list; it never
//! fixes them silently.
//!
//! Every diagnostic carries the byte range of the offending token, so callers
//! can underline exactly the id, prerequisite, or value at fault.
//!
//! Cross-tree `required_missions` are a legitimate EU4 1.35+ feature (branching
//! missions) and are not diagnosed — but edges whose prerequisite is not on the
//! row directly above or directly above in the same column are flagged as
//! warnings (`illegal-edge-placement`): the game cannot render them cleanly.

use std::collections::HashSet;

use text::TextRange;

use super::graph;
use super::model::{MissionFile, MissionTree};

/// Severity of a validation diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    Error,
    Warning,
}

/// One structural problem found in a mission file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    /// Byte range of the offending token in the source file.
    pub range: TextRange,
    /// Tree the problem belongs to.
    pub tree: String,
    /// Mission the problem belongs to, when mission-scoped.
    pub mission: Option<String>,
}

/// Validates the whole file and returns diagnostics in a stable order.
#[must_use]
pub fn validate(file: &MissionFile) -> Vec<Diagnostic> {
    validate_in(file, &[])
}

/// Validates `focus` with dangling references resolved against `universe` (the
/// other mission files of the mod). Diagnostics are only reported for `focus`;
/// spatial edge checks are evaluated on `focus` alone because effective
/// positions are file-local.
#[must_use]
pub fn validate_in(focus: &MissionFile, universe: &[&MissionFile]) -> Vec<Diagnostic> {
    let mut universe_ids: HashSet<String> = HashSet::new();
    for file in universe {
        for (id, _) in file.mission_ids() {
            universe_ids.insert((*id).to_owned());
        }
    }
    validate_with_universe_ids(focus, &universe_ids)
}

/// Validates `focus` against a precomputed universe of mission ids (typically
/// every mission id reachable in the workspace, including other files).
#[must_use]
pub fn validate_with_universe_ids(
    focus: &MissionFile,
    universe_ids: &HashSet<String>,
) -> Vec<Diagnostic> {
    validate_localized(focus, universe_ids, text::UiLanguage::English)
}

pub(crate) fn validate_localized(
    focus: &MissionFile,
    universe_ids: &HashSet<String>,
    lang: text::UiLanguage,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let ids = focus.mission_ids();

    // Duplicate tree ids. The editor cannot keep two same-named trees apart, so
    // the shadower is called out; the game keeps loading the file.
    let mut seen_trees = HashSet::new();
    for tree in &focus.trees {
        if !seen_trees.insert(&tree.id) {
            diagnostics.push(tree_scoped(
                Severity::Warning,
                "duplicate-tree-id",
                tree,
                text::localized!(
                    lang,
                    "duplicate mission tree `{}`",
                    "任务树 `{}` 重复",
                    tree.id
                ),
            ));
        }
    }

    // Per-tree checks.
    for tree in &focus.trees {
        let mut seen = HashSet::new();
        for mission in &tree.missions {
            if !seen.insert(&mission.id) {
                diagnostics.push(mission_scoped(
                    Severity::Warning,
                    "duplicate-mission-id",
                    tree,
                    mission,
                    mission.id_range,
                    text::localized!(
                        lang,
                        "duplicate mission id `{}`",
                        "任务 ID `{}` 重复",
                        mission.id
                    ),
                ));
            }
            if mission.position == Some(0) {
                diagnostics.push(mission_scoped(
                    Severity::Warning,
                    "zero-position",
                    tree,
                    mission,
                    mission.position_range.unwrap_or(mission.id_range),
                    text::localized!(
                        lang,
                        "mission `{}` has position = 0; game columns start at 1",
                        "任务 `{}` 的 position = 0，游戏列号从 1 开始",
                        mission.id
                    ),
                ));
            }
            for (index, required) in mission.required.iter().enumerate() {
                if !ids.contains_key(required.as_str()) && !universe_ids.contains(required) {
                    diagnostics.push(mission_scoped(
                        Severity::Error,
                        "dangling-required",
                        tree,
                        mission,
                        mission
                            .required_ranges
                            .get(index)
                            .copied()
                            .unwrap_or(mission.id_range),
                        text::localized!(
                            lang,
                            "mission `{}` requires unknown mission `{}`",
                            "任务 `{}` 的前置任务 `{}` 不存在",
                            mission.id,
                            required
                        ),
                    ));
                }
            }
        }
    }

    find_cycles(lang, focus, &mut diagnostics);

    // Spatial edge legality: a prerequisite must sit on the row directly above
    // its dependent or directly above it in the same column. Vanilla files use
    // stacked/same-row layouts here and there and the game renders them, so
    // this is a warning, never an error.
    for violation in graph::spatial_violations(focus) {
        let tree = &focus.trees[violation.tree];
        let mission = &tree.missions[violation.mission];
        diagnostics.push(mission_scoped(
            Severity::Warning,
            "illegal-edge-placement",
            tree,
            mission,
            mission
                .required_ranges
                .get(violation.required_index)
                .copied()
                .unwrap_or(mission.id_range),
            text::localized!(lang, "mission `{}` requires `{}`, but the prerequisite is not on the row directly above or directly above in the same column", "任务 `{}` 的前置任务 `{}` 必须位于上一行或同列上方",
                mission.id, violation.required
            ),
        ));
    }

    diagnostics
}

/// File-wide cycle detection over the full mission graph (cross-tree edges count).
fn find_cycles(lang: text::UiLanguage, file: &MissionFile, diagnostics: &mut Vec<Diagnostic>) {
    let nodes = file
        .trees
        .iter()
        .flat_map(|tree| tree.missions.iter())
        .map(|mission| {
            (
                mission.id.as_str(),
                mission.required.iter().map(String::as_str).collect(),
            )
        })
        .collect::<Vec<_>>();
    let graph = engine::structure::DependencyGraph::new(&nodes);
    let mission_of = file.mission_ids();
    for cycle in graph.cycles() {
        let id = cycle[0];
        let (tree, mission) = mission_of[id];
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            code: "dependency-cycle",
            message: text::localized!(
                lang,
                "mission dependency cycle: {}",
                "任务存在循环依赖：{}",
                cycle.join(" -> ")
            ),
            range: mission.id_range,
            tree: tree.id.clone(),
            mission: Some(mission.id.clone()),
        });
    }
}

fn tree_scoped(
    severity: Severity,
    code: &'static str,
    tree: &MissionTree,
    message: String,
) -> Diagnostic {
    Diagnostic {
        severity,
        code,
        message,
        range: tree.id_range,
        tree: tree.id.clone(),
        mission: None,
    }
}

fn mission_scoped(
    severity: Severity,
    code: &'static str,
    tree: &MissionTree,
    mission: &super::model::Mission,
    range: TextRange,
    message: String,
) -> Diagnostic {
    Diagnostic {
        severity,
        code,
        message,
        range,
        tree: tree.id.clone(),
        mission: Some(mission.id.clone()),
    }
}
