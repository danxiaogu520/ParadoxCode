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
//! placement issues because the game cannot render them cleanly.

use std::collections::HashSet;

use text::TextRange;

use super::graph;
use super::model::{MissionFile, MissionTree};

/// Untranslated operands for a mission graph violation.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Issue {
    DuplicateTree(String),
    DuplicateMission(String),
    ZeroPosition(String),
    Missing { mission: String, required: String },
    Placement { mission: String, required: String },
    Cycle(Vec<String>),
}

impl Issue {
    #[must_use]
    pub fn payload_bytes(&self) -> usize {
        match self {
            Self::DuplicateTree(s) | Self::DuplicateMission(s) | Self::ZeroPosition(s) => s.len(),
            Self::Missing { mission, required } | Self::Placement { mission, required } => {
                mission.len() + required.len()
            }
            Self::Cycle(names) => {
                std::mem::size_of_val(names.as_slice())
                    + names.iter().map(String::len).sum::<usize>()
            }
        }
    }

    #[must_use]
    pub fn render(&self, lang: text::UiLanguage) -> String {
        match self {
            Self::DuplicateTree(name) => text::localized!(
                lang,
                "duplicate mission tree `{name}`",
                "任务树 `{name}` 重复"
            ),
            Self::DuplicateMission(name) => text::localized!(
                lang,
                "duplicate mission id `{name}`",
                "任务 ID `{name}` 重复"
            ),
            Self::ZeroPosition(name) => text::localized!(
                lang,
                "mission `{name}` has position = 0; game columns start at 1",
                "任务 `{name}` 的 position = 0，游戏列号从 1 开始"
            ),
            Self::Missing { mission, required } => text::localized!(
                lang,
                "mission `{mission}` requires unknown mission `{required}`",
                "任务 `{mission}` 的前置任务 `{required}` 不存在"
            ),
            Self::Placement { mission, required } => text::localized!(
                lang,
                "mission `{mission}` requires `{required}`, but the prerequisite is not on the row directly above or directly above in the same column",
                "任务 `{mission}` 的前置任务 `{required}` 必须位于上一行或同列上方"
            ),
            Self::Cycle(names) => text::localized!(
                lang,
                "mission dependency cycle: {}",
                "任务存在循环依赖：{}",
                names.join(" -> ")
            ),
        }
    }
}

/// One structural problem found in a mission file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub issue: Issue,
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
    let mut diagnostics = Vec::new();
    let ids = focus.mission_ids();

    // Duplicate tree ids. The editor cannot keep two same-named trees apart, so
    // the shadower is called out; the game keeps loading the file.
    let mut seen_trees = HashSet::new();
    for tree in &focus.trees {
        if !seen_trees.insert(&tree.id) {
            diagnostics.push(tree_scoped(tree, Issue::DuplicateTree(tree.id.clone())));
        }
    }

    // Per-tree checks.
    for tree in &focus.trees {
        let mut seen = HashSet::new();
        for mission in &tree.missions {
            if !seen.insert(&mission.id) {
                diagnostics.push(mission_scoped(
                    tree,
                    mission,
                    mission.id_range,
                    Issue::DuplicateMission(mission.id.clone()),
                ));
            }
            if mission.position == Some(0) {
                diagnostics.push(mission_scoped(
                    tree,
                    mission,
                    mission.position_range.unwrap_or(mission.id_range),
                    Issue::ZeroPosition(mission.id.clone()),
                ));
            }
            for (index, required) in mission.required.iter().enumerate() {
                if !ids.contains_key(required.as_str()) && !universe_ids.contains(required) {
                    diagnostics.push(mission_scoped(
                        tree,
                        mission,
                        mission
                            .required_ranges
                            .get(index)
                            .copied()
                            .unwrap_or(mission.id_range),
                        Issue::Missing {
                            mission: mission.id.clone(),
                            required: required.clone(),
                        },
                    ));
                }
            }
        }
    }

    find_cycles(focus, &mut diagnostics);

    // Spatial edge legality: a prerequisite must sit on the row directly above
    // its dependent or directly above it in the same column. Vanilla files use
    // stacked/same-row layouts here and there and the game renders them, so
    // this is a warning, never an error.
    for violation in graph::spatial_violations(focus) {
        let tree = &focus.trees[violation.tree];
        let mission = &tree.missions[violation.mission];
        diagnostics.push(mission_scoped(
            tree,
            mission,
            mission
                .required_ranges
                .get(violation.required_index)
                .copied()
                .unwrap_or(mission.id_range),
            Issue::Placement {
                mission: mission.id.clone(),
                required: violation.required.to_string(),
            },
        ));
    }

    diagnostics
}

/// File-wide cycle detection over the full mission graph (cross-tree edges count).
fn find_cycles(file: &MissionFile, diagnostics: &mut Vec<Diagnostic>) {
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
            issue: Issue::Cycle(cycle.iter().map(|s| s.to_string()).collect()),
            range: mission.id_range,
            tree: tree.id.clone(),
            mission: Some(mission.id.clone()),
        });
    }
}

fn tree_scoped(tree: &MissionTree, issue: Issue) -> Diagnostic {
    Diagnostic {
        issue,
        range: tree.id_range,
        tree: tree.id.clone(),
        mission: None,
    }
}

fn mission_scoped(
    tree: &MissionTree,
    mission: &super::model::Mission,
    range: TextRange,
    issue: Issue,
) -> Diagnostic {
    Diagnostic {
        issue,
        range,
        tree: tree.id.clone(),
        mission: Some(mission.id.clone()),
    }
}
