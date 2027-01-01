use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine::{
    GlobIncludePatterns, SourceRoot, SourceRootId, SourceRootKind, WorkspaceScanFilters,
    WorkspaceScanLimits, WorkspaceScanToken,
};
use ide::{DiagnosticCode, Severity};
use serde::Deserialize;
use serde_json::Value;
use text::AbsPath;

use crate::protocol::RpcError;
use crate::{INVALID_PARAMS, REQUEST_CANCELLED};

/// A zero interval disables the optional quiet background re-scan.  This mirrors the reference
/// server's opt-in behavior so existing clients never acquire an unexpected periodic disk walk.
pub(crate) const DEFAULT_BACKGROUND_REINDEX_INTERVAL_MINUTES: u64 = 0;
pub(crate) const DEFAULT_BACKGROUND_REINDEX_IDLE_SECONDS: u64 = 15;
/// Whole-workspace validation costs thousands of CPU-seconds on large mods and starves
/// interactive diagnostics while it churns, so it stays opt-in (matching the published VS Code
/// default). Clients that want the full problems panel set `diagnosticsScope: "workspace"`.
pub(crate) const DEFAULT_WORKSPACE_WIDE_DIAGNOSTICS: bool = false;
const MAX_BACKGROUND_REINDEX_INTERVAL_MINUTES: u64 = 7 * 24 * 60;
const MAX_BACKGROUND_REINDEX_IDLE_SECONDS: u64 = 24 * 60 * 60;
const MAX_DIAGNOSTIC_RULES: usize = 256;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum VanillaMode {
    /// Use explicit editor/user caches and the normal one-time automatic discovery path.
    #[default]
    Auto,
    /// Use an available cache, but never discover or build a new Vanilla cache automatically.
    CacheOnly,
    /// Do not install a Vanilla source root for this workspace.
    Disabled,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PerformanceProfile {
    /// Balanced parsing concurrency for ordinary workspaces.
    #[default]
    Balanced,
    /// Fewer parsing workers and tighter resource bounds for laptops or very large trees.
    Conservative,
    /// Use the engine's maximum bounded parsing concurrency.
    Fast,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct WorkspaceInitializationOptions {
    mod_directory: Option<PathBuf>,
    mod_descriptor: Option<PathBuf>,
    dependencies: Option<Vec<DependencyConfiguration>>,
    vanilla_index_cache: Option<PathBuf>,
    game_directory: Option<PathBuf>,
    #[serde(flatten)]
    live: LiveSettings,
    localisation_language: Option<String>,
    /// Vanilla symbol source policy. Defaults to automatic discovery/build.
    vanilla_mode: Option<String>,
    /// Workspace-relative script globs for clients using the conversion requests.
    /// The protocol default is `**/*.txt`. VS Code sends an empty list to opt out.
    transparent_script_globs: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize, Eq, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LiveSettings {
    diagnostics_scope: Option<DiagnosticsScope>,
    diagnostic_exclude_files: Option<Vec<String>>,
    max_workers: Option<usize>,
    /// Optional quiet workspace re-scan cadence. Zero disables it.
    background_reindex_interval_minutes: Option<u64>,
    /// Minimum editor-idle window before a quiet re-scan is allowed to start.
    background_reindex_idle_seconds: Option<u64>,
    /// Optional glob patterns for files excluded before workspace discovery.
    ignore_file_patterns: Option<Vec<String>>,
    /// Optional glob patterns for directories pruned before workspace discovery.
    ignore_directories: Option<Vec<String>>,
    /// Source-root layers eligible to contribute completion members.
    completion_source_layers: Option<Vec<String>>,
    /// Coarse bounded parsing-concurrency profile.
    performance_profile: Option<String>,
    /// Per-category diagnostic severity overrides (`error`, `warning`, `info`, `hint`, `off`).
    diagnostic_rules: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct DependencyConfiguration {
    id: String,
    path: PathBuf,
    #[serde(default)]
    descriptor: Option<PathBuf>,
    /// Optional persistent index cache for this dependency. When configured, the dependency is
    /// not scanned live; the cache is loaded (or built once in the background) instead.
    #[serde(default)]
    index: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ResolvedSourceRoots {
    pub(crate) live: LiveSettings,
    pub(crate) diagnostic_exclusions: WorkspaceScanFilters,
    pub(crate) diagnostics_off: bool,
    pub(crate) workspace_root: Option<AbsPath>,
    pub(crate) roots: Vec<SourceRoot>,
    pub(crate) descriptors: BTreeMap<AbsPath, AbsPath>,
    pub(crate) index_cache: Option<PathBuf>,
    pub(crate) vanilla_explicit: bool,
    /// Configured game installation root used by the mission-tree texture
    /// loader and editor-guided Vanilla setup, when the caller supplied one.
    pub(crate) game_directory: Option<PathBuf>,
    /// Dependencies configured with a persistent index cache. These roots are excluded from
    /// live scanning and are installed from their cache files instead.
    pub(crate) dependency_caches: Vec<DependencyIndexCache>,
    /// Cadence for the optional quiet background source-root re-scan.
    pub(crate) background_reindex_interval_minutes: u64,
    /// User-idle window required before a quiet background re-scan.
    pub(crate) background_reindex_idle_seconds: u64,
    /// Bounded file and directory globs applied to live source-root scans.
    pub(crate) scan_filters: WorkspaceScanFilters,
    /// Whether workspace refreshes publish diagnostics for closed Project files.
    pub(crate) workspace_wide_diagnostics: bool,
    /// Vanilla symbol source policy selected for this workspace.
    pub(crate) vanilla_mode: VanillaMode,
    /// Preferred localisation language order used by analysis queries.
    pub(crate) preferred_localisation_languages: Vec<String>,
    /// Include globs deciding which workspace-relative script files are eligible for the
    /// transparent-localisation view.
    pub(crate) transparent_script_globs: GlobIncludePatterns,
    /// Source-root layers eligible to contribute completion members.
    pub(crate) completion_source_layers: Vec<SourceRootKind>,
    /// Coarse bounded parsing-concurrency profile.
    pub(crate) performance_profile: PerformanceProfile,
    /// Resource limits derived from the selected performance profile.
    pub(crate) scan_limits: WorkspaceScanLimits,
    /// Per-category diagnostic severity overrides.
    pub(crate) diagnostic_rules: BTreeMap<String, Option<Severity>>,
}

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
enum DiagnosticsScope {
    Off,
    OpenFiles,
    Workspace,
}

pub(crate) struct EffectiveSettings {
    pub(crate) background_reindex_interval_minutes: u64,
    pub(crate) background_reindex_idle_seconds: u64,
    pub(crate) scan_filters: WorkspaceScanFilters,
    pub(crate) diagnostic_exclusions: WorkspaceScanFilters,
    pub(crate) diagnostics_off: bool,
    pub(crate) workspace_wide_diagnostics: bool,
    pub(crate) completion_source_layers: Vec<SourceRootKind>,
    pub(crate) performance_profile: PerformanceProfile,
    pub(crate) scan_limits: WorkspaceScanLimits,
    pub(crate) diagnostic_rules: BTreeMap<String, Option<Severity>>,
}

impl LiveSettings {
    // Merge into a candidate first so a bad glob or rule cannot partially apply a patch.
    pub(crate) fn patched(&self, patch: &serde_json::Map<String, Value>) -> Result<Self, RpcError> {
        let mut value = serde_json::to_value(self).expect("settings are JSON data");
        value
            .as_object_mut()
            .expect("settings object")
            .extend(patch.clone());
        serde_json::from_value(value).map_err(|e| RpcError::new(INVALID_PARAMS, e.to_string()))
    }

    pub(crate) fn resolve(&self) -> Result<EffectiveSettings, RpcError> {
        let project = self.clone();
        let background_reindex_interval_minutes = project
            .background_reindex_interval_minutes
            .unwrap_or(DEFAULT_BACKGROUND_REINDEX_INTERVAL_MINUTES);
        if background_reindex_interval_minutes > MAX_BACKGROUND_REINDEX_INTERVAL_MINUTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "backgroundReindexIntervalMinutes must be at most {MAX_BACKGROUND_REINDEX_INTERVAL_MINUTES}"
                ),
            ));
        }
        let background_reindex_idle_seconds = project
            .background_reindex_idle_seconds
            .unwrap_or(DEFAULT_BACKGROUND_REINDEX_IDLE_SECONDS);
        if background_reindex_idle_seconds > MAX_BACKGROUND_REINDEX_IDLE_SECONDS {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "backgroundReindexIdleSeconds must be at most {MAX_BACKGROUND_REINDEX_IDLE_SECONDS}"
                ),
            ));
        }
        let scan_filters = WorkspaceScanFilters::new(
            project.ignore_file_patterns.unwrap_or_default(),
            project.ignore_directories.unwrap_or_default(),
        )
        .map_err(|error| {
            RpcError::new(
                INVALID_PARAMS,
                format!("invalid workspace ignore filters: {error}"),
            )
        })?;
        let completion_source_layers = normalize_completion_source_layers(
            project.completion_source_layers.unwrap_or_default(),
        )?;
        let performance_profile =
            normalize_performance_profile(project.performance_profile.as_deref())?;
        let mut scan_limits = scan_limits_for_performance_profile(performance_profile);
        let diagnostic_rules =
            normalize_diagnostic_rules(project.diagnostic_rules.unwrap_or_default())?;

        let workers = project.max_workers.unwrap_or_default();
        if workers > 32 {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "maxWorkers must be between 0 and 32",
            ));
        }
        if workers != 0 {
            scan_limits.max_workers = workers;
        }
        let diagnostic_exclusions =
            WorkspaceScanFilters::new(project.diagnostic_exclude_files.unwrap_or_default(), vec![])
                .map_err(|error| {
                    RpcError::new(
                        INVALID_PARAMS,
                        format!("invalid diagnostic exclude filters: {error}"),
                    )
                })?;
        Ok(EffectiveSettings {
            background_reindex_interval_minutes,
            background_reindex_idle_seconds,
            scan_filters,
            diagnostic_exclusions,
            diagnostics_off: project.diagnostics_scope == Some(DiagnosticsScope::Off),
            workspace_wide_diagnostics: project.diagnostics_scope
                == Some(DiagnosticsScope::Workspace),
            completion_source_layers,
            performance_profile,
            scan_limits,
            diagnostic_rules,
        })
    }
}

/// A dependency configured with a persistent index cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DependencyIndexCache {
    /// The configured dependency root with its caller-assigned identity and order.
    pub(crate) root: SourceRoot,
    /// Where the cache file is stored (or will be built).
    pub(crate) index_path: PathBuf,
}
pub(crate) fn resolve_source_roots(
    client_root: Option<&Path>,
    initialization_options: Option<Value>,
    cancellation: &WorkspaceScanToken,
) -> Result<ResolvedSourceRoots, RpcError> {
    if cancellation.is_cancelled() {
        return Err(RpcError::new(REQUEST_CANCELLED, "request was cancelled"));
    }
    let inline = initialization_options.map_or_else(
        || Ok(WorkspaceInitializationOptions::default()),
        |value| {
            serde_json::from_value::<WorkspaceInitializationOptions>(value).map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("invalid initializationOptions: {error}"),
                )
            })
        },
    )?;
    let base = client_root.map(Path::to_path_buf);
    let project = inline;
    let live = project.live;
    let effective = live.resolve()?;
    let vanilla_mode = normalize_vanilla_mode(project.vanilla_mode.as_deref())?;
    let preferred_localisation_languages = project
        .localisation_language
        .as_deref()
        .map(normalize_language)
        .transpose()?
        .into_iter()
        .collect();
    let transparent_script_globs = GlobIncludePatterns::new(
        project
            .transparent_script_globs
            .unwrap_or_else(|| vec!["**/*.txt".to_owned()]),
    )
    .map_err(|error| {
        RpcError::new(
            INVALID_PARAMS,
            format!("invalid transparentScriptGlobs: {error}"),
        )
    })?;
    // The Vanilla worker validates the game directory. An installation that
    // moved since the last session must not prevent the Mod from opening.
    let game_directory = project
        .game_directory
        .as_deref()
        .filter(|_| vanilla_mode == VanillaMode::Auto)
        .map(|path| resolve_configured_path(path, base.as_deref(), "gameDirectory"))
        .transpose()?
        .map(|path| dunce::canonicalize(&path).unwrap_or(path));
    let vanilla_index_cache = project
        .vanilla_index_cache
        .as_deref()
        .filter(|_| vanilla_mode != VanillaMode::Disabled)
        .map(|path| resolve_configured_path(path, base.as_deref(), "vanillaIndexCache"))
        .transpose()?;
    let vanilla_explicit = vanilla_index_cache.is_some();

    let project_mod = match project.mod_directory.as_deref() {
        Some(path) => Some(resolve_directory(path, base.as_deref(), "modDirectory")?),
        None => client_root
            .filter(|path| path.is_dir())
            .map(dunce::canonicalize)
            .transpose()
            .map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("cannot resolve workspace root: {error}"),
                )
            })?,
    };
    let mut configured = Vec::<(String, PathBuf, Option<PathBuf>)>::new();
    let mut root_ids = BTreeMap::<u32, String>::new();
    let mut descriptors = BTreeMap::new();
    let descriptor_path = |path: &Path| -> Result<AbsPath, RpcError> {
        let resolved = resolve_configured_path(path, base.as_deref(), "mod descriptor")?;
        if !resolved
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mod"))
            || resolved.is_dir()
        {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "mod descriptor must be a .mod file",
            ));
        }
        Ok(AbsPath::normalize(&resolved))
    };
    for dependency in project.dependencies.unwrap_or_default() {
        if dependency.id.trim().is_empty() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "dependency id must not be empty",
            ));
        }
        if dependency.id != dependency.id.trim() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "dependency id must not have surrounding whitespace: {}",
                    dependency.id
                ),
            ));
        }
        if configured
            .iter()
            .any(|(id, _, _)| id.eq_ignore_ascii_case(&dependency.id))
        {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("duplicate dependency id: {}", dependency.id),
            ));
        }
        // An indexed dependency may keep its source directory offline because the cache holds
        // all indexed data; the directory is validated again when a rebuild is needed. Live
        // dependencies must exist because they are scanned every session.
        let path = match dependency.index.as_ref() {
            Some(_) => {
                let path =
                    resolve_configured_path(&dependency.path, base.as_deref(), "dependency path")?;
                if path.is_dir() {
                    dunce::canonicalize(&path).map_err(|error| {
                        RpcError::new(
                            INVALID_PARAMS,
                            format!("cannot resolve dependency path: {error}"),
                        )
                    })?
                } else {
                    path
                }
            }
            None => resolve_directory(&dependency.path, base.as_deref(), "dependency path")?,
        };
        let index = match dependency.index {
            None => None,
            Some(index) => Some(resolve_configured_path(
                &index,
                base.as_deref(),
                "dependency index",
            )?),
        };
        let root_id = stable_dependency_root_id(&dependency.id);
        if let Some(descriptor) = dependency.descriptor {
            descriptors.insert(AbsPath::normalize(&path), descriptor_path(&descriptor)?);
        }
        if let Some(previous) = root_ids.insert(root_id, dependency.id.clone()) {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "dependency root id collision between {previous} and {}",
                    dependency.id
                ),
            ));
        }
        configured.push((dependency.id, path, index));
    }

    let mut paths = configured
        .iter()
        .map(|(_, path, _)| path)
        .collect::<Vec<_>>();
    if let Some(project_mod) = project_mod.as_ref() {
        paths.push(project_mod);
    }
    for (index, left) in paths.iter().enumerate() {
        for right in paths.iter().skip(index + 1) {
            if left.starts_with(right) || right.starts_with(left) {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!(
                        "source roots must not overlap: {} and {}",
                        left.display(),
                        right.display()
                    ),
                ));
            }
        }
    }

    let mut roots = Vec::with_capacity(configured.len().saturating_add(1));
    let mut dependency_caches = Vec::new();
    let dependency_count = configured.len();
    for (order, (id, path, index)) in configured.into_iter().enumerate() {
        // Orders are globally unique across all layers: 0 belongs to the Vanilla layer, live
        // dependencies and cached dependencies share the 1..=n range in configuration order,
        // and the Project takes n+1.
        let order = u32::try_from(order)
            .map_err(|_| {
                RpcError::new(
                    INVALID_PARAMS,
                    "too many dependency roots to assign stable order",
                )
            })?
            .saturating_add(1);
        let mut root = SourceRoot::new(
            SourceRootId::new(stable_dependency_root_id(&id)),
            SourceRootKind::Dependency,
            AbsPath::normalize(&path),
        );
        root.order = order;
        root.name = Some(id);
        match index {
            Some(index_path) => dependency_caches.push(DependencyIndexCache { root, index_path }),
            None => roots.push(root),
        }
    }
    if let Some(path) = project_mod.clone() {
        let mut current_root = SourceRoot::new(
            SourceRootId::new(u32::MAX),
            SourceRootKind::Project,
            AbsPath::normalize(&path),
        );
        current_root.order = u32::try_from(dependency_count)
            .map_err(|_| {
                RpcError::new(
                    INVALID_PARAMS,
                    "too many dependency roots to assign stable order",
                )
            })?
            .saturating_add(1);
        if let Some(path) = project.mod_descriptor {
            descriptors.insert(current_root.path.clone(), descriptor_path(&path)?);
        }
        roots.push(current_root);
    }
    Ok(ResolvedSourceRoots {
        live,
        diagnostic_exclusions: effective.diagnostic_exclusions,
        diagnostics_off: effective.diagnostics_off,
        workspace_root: project_mod
            .or(base)
            .map(|path| AbsPath::canonicalize(&path).unwrap_or_else(|_| AbsPath::normalize(&path))),
        roots,
        descriptors,
        index_cache: vanilla_index_cache,
        vanilla_explicit,
        game_directory,
        dependency_caches,
        background_reindex_interval_minutes: effective.background_reindex_interval_minutes,
        background_reindex_idle_seconds: effective.background_reindex_idle_seconds,
        scan_filters: effective.scan_filters,
        workspace_wide_diagnostics: effective.workspace_wide_diagnostics,
        vanilla_mode,
        preferred_localisation_languages,
        transparent_script_globs,
        completion_source_layers: effective.completion_source_layers,
        performance_profile: effective.performance_profile,
        scan_limits: effective.scan_limits,
        diagnostic_rules: effective.diagnostic_rules,
    })
}

pub(crate) fn normalize_vanilla_mode(value: Option<&str>) -> Result<VanillaMode, RpcError> {
    match value.unwrap_or("auto").trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(VanillaMode::Auto),
        "cacheonly" => Ok(VanillaMode::CacheOnly),
        "disabled" => Ok(VanillaMode::Disabled),
        value => Err(RpcError::new(
            INVALID_PARAMS,
            format!("vanillaMode must be auto, cacheOnly, or disabled (got {value})"),
        )),
    }
}

pub(crate) fn normalize_performance_profile(
    value: Option<&str>,
) -> Result<PerformanceProfile, RpcError> {
    match value
        .unwrap_or("balanced")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "balanced" => Ok(PerformanceProfile::Balanced),
        "conservative" => Ok(PerformanceProfile::Conservative),
        "fast" => Ok(PerformanceProfile::Fast),
        value => Err(RpcError::new(
            INVALID_PARAMS,
            format!("performanceProfile must be conservative, balanced, or fast (got {value})"),
        )),
    }
}

pub(crate) fn scan_limits_for_performance_profile(
    profile: PerformanceProfile,
) -> WorkspaceScanLimits {
    WorkspaceScanLimits {
        max_workers: match profile {
            PerformanceProfile::Conservative => 2,
            PerformanceProfile::Balanced => 8,
            PerformanceProfile::Fast => 12,
        },
        ..WorkspaceScanLimits::default()
    }
}

pub(crate) fn normalize_language(value: &str) -> Result<String, RpcError> {
    let language = value.trim().to_ascii_lowercase();
    if language.is_empty()
        || !language
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("invalid localisation language: {language}"),
        ));
    }
    Ok(language)
}

pub(crate) fn normalize_completion_source_layers(
    values: Vec<String>,
) -> Result<Vec<SourceRootKind>, RpcError> {
    if values.is_empty() {
        return Ok(vec![
            SourceRootKind::Project,
            SourceRootKind::Dependency,
            SourceRootKind::Vanilla,
        ]);
    }
    let mut normalized = Vec::with_capacity(values.len());
    for value in values {
        let layer = match value.trim().to_ascii_lowercase().as_str() {
            "project" => SourceRootKind::Project,
            "dependencies" => SourceRootKind::Dependency,
            "vanilla" => SourceRootKind::Vanilla,
            value => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!(
                        "completionSourceLayers entries must be project, dependencies, or vanilla (got {value})"
                    ),
                ));
            }
        };
        if !normalized.contains(&layer) {
            normalized.push(layer);
        }
    }
    Ok(normalized)
}

/// Resolve selectors once per configuration change. The most specific
/// domain wins and an exact code always outranks a domain.
pub(crate) fn normalize_diagnostic_rules(
    values: BTreeMap<String, String>,
) -> Result<BTreeMap<String, Option<Severity>>, RpcError> {
    if values.len() > MAX_DIAGNOSTIC_RULES {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("diagnosticRules accepts at most {MAX_DIAGNOSTIC_RULES} entries"),
        ));
    }
    let mut rules = Vec::with_capacity(values.len());
    for (selector, level) in values {
        if !DiagnosticCode::valid_selector(&selector) {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("unknown diagnostic selector in diagnosticRules: {selector}"),
            ));
        }
        let severity = match level.as_str() {
            "error" => Some(Severity::Error),
            "warning" => Some(Severity::Warning),
            "info" => Some(Severity::Information),
            "hint" => Some(Severity::Hint),
            "off" => None,
            _ => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!(
                        "diagnosticRules values must be error, warning, info, hint, or off (got {level})"
                    ),
                ));
            }
        };
        rules.push((selector, severity));
    }
    let mut normalized = BTreeMap::new();
    for code in DiagnosticCode::ALL {
        if let Some((_, level)) = rules
            .iter()
            .filter(|(selector, _)| code.matches(selector))
            .max_by_key(|(selector, _)| (selector == code.as_str(), selector.len()))
        {
            normalized.insert(code.as_str().to_owned(), *level);
        }
    }
    Ok(normalized)
}

fn resolve_configured_path(
    path: &Path,
    base: Option<&Path>,
    field: &'static str,
) -> Result<PathBuf, RpcError> {
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    let base = base.ok_or_else(|| {
        RpcError::new(
            INVALID_PARAMS,
            format!("relative {field} requires a workspace root"),
        )
    })?;
    Ok(base.join(path))
}

fn resolve_directory(
    path: &Path,
    base: Option<&Path>,
    field: &'static str,
) -> Result<PathBuf, RpcError> {
    let path = resolve_path(path, base, field)?;
    if !path.is_dir() {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("{field} is not a directory: {}", path.display()),
        ));
    }
    Ok(path)
}

fn resolve_path(
    path: &Path,
    base: Option<&Path>,
    field: &'static str,
) -> Result<PathBuf, RpcError> {
    let candidate = if path.is_absolute() {
        path.to_owned()
    } else {
        let base = base.ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                format!("relative {field} requires a workspace root"),
            )
        })?;
        base.join(path)
    };
    dunce::canonicalize(&candidate).map_err(|error| {
        RpcError::new(
            INVALID_PARAMS,
            format!("cannot resolve {field} {}: {error}", candidate.display()),
        )
    })
}

pub fn stable_dependency_root_id(id: &str) -> u32 {
    let mut value = 0x811c9dc5_u32;
    for byte in id.bytes().map(|byte| byte.to_ascii_lowercase()) {
        value = (value ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    if matches!(value, 0 | u32::MAX) {
        value ^ 0x8000_0000
    } else {
        value
    }
}
