//! Serializable profile declarations for file matching, definitions and editor capabilities.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Facts for the supported mission view; capability presence is explicit, independent of game id.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileMissionViewSpec {
    /// Logical paths served by this view.
    pub path: ProfileTextMatcher,
    /// Node symbol namespace for workspace references and localisation bindings.
    pub symbol_kind: String,
    /// Tree-level field spellings.
    pub tree_fields: ProfileMissionTreeFields,
    /// Node-level field spellings.
    pub node_fields: ProfileMissionNodeFields,
    /// Stable tree field role order used when writing a tree.
    pub tree_field_order: Vec<String>,
    /// Stable node field role order used when writing a node.
    pub node_field_order: Vec<String>,
}
/// Field spellings for a mission view, declared by its game package.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileMissionTreeFields {
    /// Script key for this field role.
    pub slot: String,
    /// Script key for this field role.
    pub generic: String,
    /// Script key for this field role.
    pub ai: String,
    /// Script key for this field role.
    pub has_country_shield: String,
    /// Script key for this field role.
    pub potential: String,
    /// Script key for this field role.
    pub potential_on_load: String,
}
/// Field spellings for a mission view, declared by its game package.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileMissionNodeFields {
    /// Script key for this field role.
    pub icon: String,
    /// Script key for this field role.
    #[serde(rename = "type")]
    pub node_type: String,
    /// Script key for this field role.
    pub provinces_to_highlight: String,
    /// Script key for this field role.
    pub required_missions: String,
    /// Script key for this field role.
    pub position: String,
    /// Script key for this field role.
    pub completed_by: String,
    /// Script key for this field role.
    pub trigger: String,
    /// Script key for this field role.
    pub effect: String,
}

/// Fallback policy for source files without a BOM or valid UTF-8.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceEncoding {
    /// No legacy encoding fallback, which is the generic engine default.
    #[default]
    Utf8,
    /// Legacy Windows-1252 source decoded to UTF-8 before parsing.
    #[serde(rename = "windows-1252")]
    Windows1252,
}
/// Matching mode for small, data-only game-profile selectors.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileMatchMode {
    /// Accepts every candidate.
    Any,
    /// Requires the whole candidate to match.
    Exact,
    /// Requires the candidate to start with the pattern.
    Prefix,
    /// Requires the candidate to end with the pattern.
    Suffix,
    /// Requires the candidate to contain the pattern.
    Contains,
    /// Requires a logical path's immediate parent directory to match the pattern.
    Directory,
}

/// A deterministic text selector used by built-in game-profile data.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileTextMatcher {
    /// Match operation.
    pub mode: ProfileMatchMode,
    /// Pattern used by every mode except [`ProfileMatchMode::Any`].
    pub pattern: String,
    /// Whether ASCII case is significant.
    pub case_sensitive: bool,
}

impl ProfileTextMatcher {
    /// Creates a case-insensitive selector.
    #[must_use]
    pub fn insensitive(mode: ProfileMatchMode, pattern: impl Into<String>) -> Self {
        Self {
            mode,
            pattern: pattern.into(),
            case_sensitive: false,
        }
    }

    /// Creates a selector that accepts every candidate.
    #[must_use]
    pub fn any() -> Self {
        Self::insensitive(ProfileMatchMode::Any, "")
    }

    /// Tests one candidate without allocating for case-insensitive matching.
    #[must_use]
    pub fn matches(&self, candidate: &str) -> bool {
        if self.mode == ProfileMatchMode::Any {
            return true;
        }
        if self.case_sensitive {
            return match self.mode {
                ProfileMatchMode::Any => true,
                ProfileMatchMode::Exact => candidate == self.pattern,
                ProfileMatchMode::Prefix => candidate.starts_with(&self.pattern),
                ProfileMatchMode::Suffix => candidate.ends_with(&self.pattern),
                ProfileMatchMode::Contains => candidate.contains(&self.pattern),
                ProfileMatchMode::Directory => {
                    candidate
                        .rsplit_once('/')
                        .map_or("", |(directory, _)| directory)
                        == self.pattern
                }
            };
        }
        match self.mode {
            ProfileMatchMode::Any => true,
            ProfileMatchMode::Exact => candidate.eq_ignore_ascii_case(&self.pattern),
            ProfileMatchMode::Prefix => candidate
                .get(..self.pattern.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&self.pattern)),
            ProfileMatchMode::Suffix => candidate
                .get(candidate.len().saturating_sub(self.pattern.len())..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(&self.pattern)),
            ProfileMatchMode::Contains => {
                self.pattern.is_empty()
                    || candidate
                        .as_bytes()
                        .windows(self.pattern.len())
                        .any(|window| window.eq_ignore_ascii_case(self.pattern.as_bytes()))
            }
            ProfileMatchMode::Directory => candidate
                .rsplit_once('/')
                .map_or("", |(directory, _)| directory)
                .eq_ignore_ascii_case(&self.pattern),
        }
    }
}

/// One top-level symbol-definition interpretation supplied by a game profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileDefinitionRule {
    /// Logical-path selector.
    pub path: ProfileTextMatcher,
    /// Top-level property-key selector.
    pub key: ProfileTextMatcher,
    /// Stable symbol kind.
    pub kind: String,
    /// Optional nested scalar field that supplies the definition name.
    pub name_field: Option<String>,
    /// Whether parser recovery must have produced a value wrapper.
    pub requires_value: bool,
    /// Whether the index retains the definition body's direct attribute keys
    /// so analysis can classify them without re-reading the file.
    #[serde(default)]
    pub retain_attributes: bool,
}

/// One scalar-reference interpretation supplied by a game profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileReferenceRule {
    /// Property-key selector.
    pub key: ProfileTextMatcher,
    /// Stable target symbol kind.
    pub kind: String,
    /// Property keys that must not be interpreted as this reference kind.
    pub excluded_keys: Vec<String>,
    /// Logical paths where the property key must not be interpreted as this kind
    /// (for example history files where `name` is literal text, not localisation).
    pub excluded_paths: Vec<ProfileTextMatcher>,
}

/// One scalar value that declares a workspace symbol.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileValueDefinitionRule {
    /// Property-key selector.
    pub key: ProfileTextMatcher,
    /// Optional immediate parent-key selector.
    pub parent_key: Option<ProfileTextMatcher>,
    /// Stable declared symbol kind.
    pub kind: String,
}

/// One block-valued property whose nested name field declares a workspace symbol.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileContainerValueDefinitionRule {
    /// Property-key selector.
    pub key: ProfileTextMatcher,
    /// Nested scalar field that supplies the declared symbol name.
    pub name_field: String,
    /// Stable declared symbol kind.
    pub kind: String,
}

/// One suffix appended to member names when validating a dynamic value kind.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileMemberNameSuffixRule {
    /// Value kinds whose members also accept the suffixed spelling.
    pub kinds: Vec<String>,
    /// Suffix appended to a candidate name before the membership lookup.
    pub suffix: String,
}

/// One block whose direct child keys declare workspace symbols.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileContainerDefinitionRule {
    /// Logical-path selector.
    pub path: ProfileTextMatcher,
    /// Top-level container-key selector.
    pub key: ProfileTextMatcher,
    /// Stable child symbol kind.
    pub kind: String,
}

/// One definition emitted when nested scalar conditions are satisfied.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConditionalDefinitionRule {
    /// Logical-path selector.
    pub path: ProfileTextMatcher,
    /// Stable emitted symbol kind.
    pub kind: String,
    /// Nested scalar field that must exist.
    pub required_field: String,
    /// Required scalar spelling.
    pub required_value: String,
    /// Nested field that must be absent.
    pub absent_field: String,
}

/// One delimited identifier embedded in parser tokens.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileTokenDefinitionRule {
    /// Logical-path selector.
    pub path: ProfileTextMatcher,
    /// Opening and closing delimiter.
    pub delimiter: char,
    /// Kind emitted for the inner spelling.
    pub inner_kind: String,
    /// Kind emitted for the delimiter-wrapped spelling.
    pub wrapped_kind: String,
}

/// One root property that selects an initial semantic scope.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRootScopeRule {
    /// Root property-key selector.
    pub key: ProfileTextMatcher,
    /// Initial root/current scope.
    pub scope: String,
}

/// One asymmetric scope compatibility accepted by a game profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileScopeCompatibility {
    /// Actual current scope.
    pub actual: String,
    /// Rule-expected scope accepted for the actual scope.
    pub expected: String,
}

/// A root entry source tells the generic completion engine where a file-root type's legal entry
/// names come from.  First-party rules already describe the file path and semantic container;
/// this small profile-level discriminator covers the cases where entries are static enum values
/// or workspace-defined members rather than a `type_root_keys` list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProfileRootEntrySource {
    /// Read the names from the type descriptor's `type_root_keys` declaration.
    TypeRootKeys,
    /// Read the names from a semantic enum, including profile/workspace extensions.
    Enum { enum_name: String },
    /// Read the names from workspace definitions of the given semantic type.
    Workspace { type_name: String },
}

/// Text shape inserted for a file-root completion item.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileRootEntryInsertion {
    /// Insert `name = { ... }`.
    #[default]
    Block,
    /// Insert a bare scalar such as `westerngfx`.
    Bare,
    /// Insert `name = ` and leave the value to the user.
    Assignment,
    /// Insert `name = "$0"` for a quoted scalar mapping.
    QuotedAssignment,
}

/// Completion metadata for one `TypeDescriptor.root_entries` container.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRootEntrySpec {
    /// Source of legal root entry names.
    pub source: ProfileRootEntrySource,
    /// Snippet shape used when inserting a selected entry.
    #[serde(default)]
    pub insertion: ProfileRootEntryInsertion,
    /// Whether the same root entry may be declared more than once in a file.
    #[serde(default)]
    pub repeatable: bool,
}

/// Rendered hover-card declaration for one definition kind.
///
/// A spec carries only presentation facts the rule set cannot express: the
/// fixed chrome sprites of the rendered window (keyed by renderer slot) and
/// per-field sprite-name probe prefixes. Field semantics — which fields hold
/// localisation keys or sprite names — stay in the semantic rules and are
/// queried at hover time, so cards and validation share one source of truth.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileHoverCardSpec {
    /// Rule context whose leaf fields the card summarizes, when the anchored
    /// kind has one (for example `root:event`).
    pub context: Option<String>,
    /// Fixed chrome sprites keyed by the renderer's slot name.
    pub chrome: BTreeMap<String, String>,
    /// Probe prefixes by sprite-valued field name: when the field's exact
    /// spelling misses, the prefixed spelling is tried before giving up
    /// (vanilla event pictures name their sprites without `GFX_`, mods
    /// sometimes define them with it).
    pub sprite_probes: BTreeMap<String, String>,
}

/// Installation recognition facts; platform discovery itself remains game independent.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileInstallSpec {
    /// Human-readable installation name.
    pub display_name: String,
    /// Executable markers relative to an installation root.
    pub executable_paths: ProfileExecutablePaths,
    /// Directories required below an installation root.
    pub validation_directories: Vec<String>,
    /// Directory names used by launcher and common-location discovery.
    pub installation_directory_names: Vec<String>,
    /// Optional Steam application identity.
    #[serde(default)]
    pub steam_app_id: Option<u32>,
}

/// Executable markers for each supported discovery platform.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileExecutablePaths {
    /// Windows executable markers.
    pub windows: Vec<String>,
    /// Linux executable markers.
    pub linux: Vec<String>,
    /// macOS executable markers.
    pub macos: Vec<String>,
}

/// Descriptors for ordered mod roots. Paths are relative to the declaring root.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModDescriptorProfile {
    /// Conventional filename at a mod root.
    pub file: String,
    /// Repeated top-level property replacing a lower directory.
    pub replacement_key: String,
}

/// A single, case-sensitive substitution made before asset lookup.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AssetPathRewrite {
    /// First literal substring to replace.
    pub from: String,
    /// String used in the runtime path.
    pub to: String,
}

/// Largest script tokens the game can read without changing their contents.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptTokenLimits {
    /// Bytes in one unquoted token, excluding its NUL terminator.
    pub bare: u32,
    /// Bytes after removing delimiters and decoding quoted escapes.
    pub quoted: u32,
}
