use std::fs;
use std::path::Path;
use std::sync::Arc;

use engine::{
    AnalysisHost, IndexCache, SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange,
    WorkspaceScanLimits,
};
use game::{
    CandidateSource, DiscoveredInstallation, DiscoveryOptions, DiscoveryOutcome, UserConfiguration,
    UserPaths, discover_installations, select_installation, validate_installation_for_source,
};
use lsp_types::{
    DidChangeWatchedFilesRegistrationOptions, FileSystemWatcher, GlobPattern, OneOf, Registration,
    RegistrationParams, RelativePattern, Uri, WatchKind,
};
use rules::ir::RulesIr;
use rules::{GameProfile, RuleSet};
use serde_json::{Value, json};
use text::AbsPath;

use crate::initialize::AutoVanillaConfiguration;
use crate::protocol::RpcError;
use crate::server::IndexSetupCancellation;
use crate::uri::FileUri;
use crate::workspace::{ResolvedSourceRoots, VanillaMode};
use crate::{
    INTERNAL_ERROR, JSON_RPC_VERSION, WATCHED_FILES_REGISTRATION_ID, WATCHED_FILES_REQUEST_ID,
};

pub(crate) struct IndexCacheLoadRequest<'a> {
    pub(crate) read_only: bool,
    pub(crate) lang: text::UiLanguage,
    pub(crate) path: &'a Path,
    pub(crate) rules: RuleSet,
    pub(crate) ir: Arc<RulesIr>,
    pub(crate) profile: GameProfile,
    pub(crate) auto_vanilla: Option<&'a AutoVanillaConfiguration>,
    pub(crate) log: Option<&'a (dyn Fn(&str) + Sync)>,
    pub(crate) progress: Option<&'a (dyn Fn(usize, usize) + Sync)>,
    pub(crate) scan_limits: WorkspaceScanLimits,
    pub(crate) preferred_localisation_languages: &'a [String],
    pub(crate) cancellation: &'a IndexSetupCancellation,
}

struct VanillaIndexContext<'a> {
    lang: text::UiLanguage,
    rules: &'a RuleSet,
    ir: Arc<RulesIr>,
    profile: &'a GameProfile,
    auto_vanilla: Option<&'a AutoVanillaConfiguration>,
    discovery_options: &'a DiscoveryOptions,
    log: Option<&'a (dyn Fn(&str) + Sync)>,
    progress: Option<&'a (dyn Fn(usize, usize) + Sync)>,
    scan_limits: WorkspaceScanLimits,
    cancellation: &'a IndexSetupCancellation,
}

pub(crate) fn run_index_cache_load(
    request: IndexCacheLoadRequest<'_>,
) -> Result<(IndexCache, String), String> {
    run_index_cache_load_with_options(request, &DiscoveryOptions::default())
}

pub(crate) fn run_index_cache_load_with_options(
    request: IndexCacheLoadRequest<'_>,
    discovery_options: &DiscoveryOptions,
) -> Result<(IndexCache, String), String> {
    let IndexCacheLoadRequest {
        read_only,
        lang,
        path,
        rules,
        ir,
        profile,
        auto_vanilla,
        log,
        progress,
        scan_limits,
        preferred_localisation_languages,
        cancellation,
    } = request;
    let context = VanillaIndexContext {
        lang,
        rules: &rules,
        ir: Arc::clone(&ir),
        profile: &profile,
        auto_vanilla,
        discovery_options,
        log,
        progress,
        scan_limits,
        cancellation,
    };
    let started = std::time::Instant::now();
    let result = (|| {
        let load_started = std::time::Instant::now();
        if let Some(log) = log {
            let size = fs::metadata(path)
                .ok()
                .filter(|metadata| metadata.is_file())
                .map_or_else(
                    || "size unknown".to_owned(),
                    |metadata| format!("{} bytes", metadata.len()),
                );
            log(&format!(
                "Vanilla cache phase: opening SQLite index {} ({size}); validating schema, metadata, and indexed rows",
                path.display()
            ));
        }
        let selected = auto_vanilla
            .filter(|_| !read_only)
            .and_then(|config| config.source_override.as_deref());
        let loaded = match IndexCache::load_cancellable_for_install_with_progress(
            path,
            &cancellation.workspace,
            progress,
            Some(&rules),
            preferred_localisation_languages,
        ) {
            Ok(loaded) => loaded,
            Err(error) if read_only => return Err(format!("{}: {error}", path.display())),
            Err(error) => {
                if let Some(log) = log {
                    log(&format!(
                        "Vanilla cache {} could not be loaded ({error}); attempting a rebuild",
                        path.display()
                    ));
                }
                // Read only stable source metadata from an older release, never its shards.
                // Keep the previous file until a complete rebuild can replace it atomically.
                if let Ok(recorded) = IndexCache::recorded_source_root(path) {
                    if recorded.kind != SourceRootKind::Vanilla {
                        return Err(wrong_cache_kind(lang, path));
                    }
                    let source = selected.unwrap_or(&recorded.path);
                    if let Some(log) = log {
                        log(&format!(
                            "Vanilla cache regeneration: rebuilding {} for LSP version {} from source {}",
                            path.display(),
                            engine::LSP_VERSION,
                            source.display()
                        ));
                    }
                    let rebuilt = build_cache_from_source(
                        source,
                        path,
                        &context,
                        lang.pick("Vanilla cache regeneration", "重新生成原版缓存"),
                    ).map_err(|rebuild_error| text::localized!(lang, "{rebuild_error}; refusing to install the unavailable Vanilla cache: {error}", "{rebuild_error}，无法安装原版缓存：{error}"
                    ))?;
                    return Ok((
                        rebuilt,
                        text::localized!(
                            lang,
                            "Vanilla cache was regenerated for LSP version {} and loaded from {}",
                            "已为语言服务器版本 {} 重新生成原版缓存，并从 {} 加载",
                            engine::LSP_VERSION,
                            path.display()
                        ),
                    ));
                }
                // Missing or unreadable source metadata falls back to installation discovery.
                if let Some(rebuilt) = rebuild_unavailable_cache(path, &context)? {
                    return Ok((
                        rebuilt,
                        text::localized!(
                            lang,
                            "Vanilla cache {} was unavailable and has been rebuilt from the discovered installation",
                            "原版缓存 {} 不可用，已根据找到的游戏安装目录重建",
                            path.display()
                        ),
                    ));
                }
                return Err(text::localized!(
                    lang,
                    "Vanilla cache {} could not be loaded; continuing without Vanilla symbols: {error}",
                    "无法加载原版缓存 {}，将继续运行但不提供原版符号：{error}",
                    path.display()
                ));
            }
        };
        if loaded.source_root().kind != SourceRootKind::Vanilla {
            return Err(wrong_cache_kind(lang, path));
        }
        if let Some(source) = selected
            && loaded.source_root().path.as_path() != source
        {
            drop(loaded);
            let rebuilt = build_cache_from_source(
                source,
                path,
                &context,
                lang.pick("Vanilla cache rebuild", "重建原版缓存"),
            )?;
            return Ok((
                rebuilt,
                text::localized!(
                    lang,
                    "Vanilla cache {} was rebuilt for the selected game directory {}",
                    "已按所选游戏目录 {1} 重建原版缓存 {0}",
                    path.display(),
                    source.display()
                ),
            ));
        }
        if let Some(log) = log {
            log(&format!(
                "Vanilla cache decode: {:.1} ms ({} file(s), {} position(s) loaded)",
                load_started.elapsed().as_secs_f64() * 1000.0,
                loaded.source_files().len(),
                loaded.index().position_ranges().len(),
            ));
        }
        if let Some(log) = log {
            log(&format!(
                "Vanilla cache phase: LSP version {} matches; no rebuild required",
                engine::LSP_VERSION,
            ));
        }
        Ok((
            loaded,
            text::localized!(
                lang,
                "Vanilla symbols loaded from {}",
                "已从 {} 加载原版符号",
                path.display()
            ),
        ))
    })();
    if let Some(log) = log {
        log(&format!(
            "Vanilla cache worker total: {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    result
}

fn wrong_cache_kind(lang: text::UiLanguage, path: &Path) -> String {
    text::localized!(
        lang,
        "{} is not a Vanilla index",
        "{} 不是原版索引",
        path.display()
    )
}

/// Rebuilds an explicit cache path when the cache file itself cannot be loaded.
///
/// Returns `Ok(None)` when automatic discovery is unavailable or declines to
/// participate; `Ok(Some(cache))` after a successful rebuild. Discovery outcomes and
/// the one-time attempt flag are never recorded here, because an explicit cache path
/// is a caller-owned location and must not mark the user-level automatic setup as
/// attempted. When the rebuilt path is the user-level cache location, the resolved
/// source is recorded so a later rebuild reuses it without searching again.
fn rebuild_unavailable_cache(
    path: &Path,
    context: &VanillaIndexContext<'_>,
) -> Result<Option<IndexCache>, String> {
    let lang = context.lang;
    let Some(auto_vanilla) = context.auto_vanilla else {
        return Ok(None);
    };
    if context.cancellation.workspace.is_cancelled() {
        return Err(lang
            .pick("Vanilla cache rebuild was cancelled", "已取消重建原版缓存")
            .to_owned());
    }
    let discovery_started = std::time::Instant::now();
    if let Some(log) = context.log {
        log("Vanilla cache rebuild phase: resolving a usable game installation");
    }
    let configured_source = auto_vanilla.source_override.clone().or_else(|| {
        UserConfiguration::load(&auto_vanilla.user_paths.config_file)
            .ok()
            .and_then(|configuration| {
                configuration
                    .games
                    .get(auto_vanilla.descriptor.game_id)
                    .and_then(|game| game.vanilla_source.clone())
            })
            .filter(|source| source.is_dir())
    });
    let source = match configured_source {
        Some(source) => source,
        None => {
            let report = discover_installations(
                &auto_vanilla.descriptor,
                context.discovery_options,
                &context.cancellation.discovery,
            );
            if report.cancelled {
                return Err(lang
                    .pick(
                        "Vanilla cache rebuild discovery was cancelled",
                        "重建原版缓存时已取消查找游戏",
                    )
                    .to_owned());
            }
            let Some(selection) = select_installation(&report.installations) else {
                return Ok(None);
            };
            if !selection.alternatives.is_empty()
                && let Some(log) = context.log
            {
                let listed = selection
                    .alternatives
                    .iter()
                    .map(|candidate| candidate.path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                log(&format!(
                    "Vanilla cache rebuild found {} installation(s); selected {} ({}) over: {listed}",
                    report.installations.len(),
                    selection.selected.path.display(),
                    selection.selected.source.label(),
                ));
            }
            selection.selected.path.clone()
        }
    };
    if let Some(log) = context.log {
        log(&format!(
            "Vanilla cache rebuild source resolved in {:.1} ms: {}",
            discovery_started.elapsed().as_secs_f64() * 1000.0,
            source.display()
        ));
    }
    // A broken index cannot be updated by SQLite in place. Stage a complete
    // replacement next to it, keeping the original on failure or cancellation.
    if path.exists()
        && !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdcindex"))
    {
        return Err(text::localized!(
            lang,
            "Refusing to replace an unrecognized file at {}. Choose a .pdcindex path.",
            "无法确认 {} 是索引文件，已保留原文件。请指定 .pdcindex 路径。",
            path.display()
        ));
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let pending = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("{}: {e}", parent.display()))?
        .into_temp_path();
    let cache = build_cache_from_source(
        &source,
        &pending,
        context,
        lang.pick("Vanilla cache rebuild", "重建原版缓存"),
    )?;
    context
        .cancellation
        .workspace
        .checkpoint()
        .map_err(|e| e.to_string())?;
    pending
        .persist(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    // A rebuild of the user-level cache records the resolved source so the recovery
    // path never needs to search twice; explicit caller-owned paths stay untouched.
    if path
        == auto_vanilla
            .user_paths
            .vanilla_cache(auto_vanilla.descriptor.game_id)
    {
        let recorded = UserConfiguration::load(&auto_vanilla.user_paths.config_file).and_then(
            |mut configuration| {
                let game = configuration
                    .games
                    .entry(auto_vanilla.descriptor.game_id.to_owned())
                    .or_default();
                game.vanilla_source = Some(source.clone());
                game.vanilla_cache = Some(path.to_owned());
                configuration.save(&auto_vanilla.user_paths.config_file)
            },
        );
        if let Err(error) = recorded
            && let Some(log) = context.log
        {
            log(&format!(
                "Vanilla cache rebuild could not record the resolved source in {}: {error}",
                auto_vanilla.user_paths.config_file.display()
            ));
        }
    }
    Ok(Some(cache))
}

fn validate_selected_installation(
    source: &Path,
    descriptor: &game::GameInstallDescriptor,
    lang: text::UiLanguage,
) -> Result<(), String> {
    if !validate_installation_for_source(source, descriptor) {
        return Err(text::localized!(
            lang,
            "the selected {} directory is not a valid installation: {}",
            "选择的 {} 目录不是有效的安装目录：{}",
            descriptor.display_name,
            source.display()
        ));
    }
    Ok(())
}

fn build_cache_from_source(
    source: &Path,
    path: &Path,
    context: &VanillaIndexContext<'_>,
    activity: &str,
) -> Result<IndexCache, String> {
    let lang = context.lang;
    if let Some(config) = context.auto_vanilla
        && config.source_override.is_some()
    {
        validate_selected_installation(source, &config.descriptor, lang)?;
    }
    let mut host = cache_build_host(
        context.rules,
        Arc::clone(&context.ir),
        context.profile,
        context.auto_vanilla,
        context.scan_limits,
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(source),
    )]));
    if let Some(log) = context.log {
        log(&format!(
            "{activity} phase: scanning and parsing whitelisted files under {}",
            source.display()
        ));
    }
    let scan_started = std::time::Instant::now();
    let scan_report = host
        .refresh_source_roots_cancellable_with_progress(
            &context.cancellation.workspace,
            context.progress,
        )
        .map_err(|error| {
            text::localized!(
                lang,
                "{activity} failed while indexing {source:?}: {error}",
                "{activity}时无法为 {source:?} 建立索引：{error}"
            )
        })?;
    if let Some(log) = context.log {
        log(&format!(
            "{activity}: scanned in {:.1} ms (discovered={}, indexed={}, legacy-encoded={}, skipped={}, issues={}, active={})",
            scan_started.elapsed().as_secs_f64() * 1000.0,
            scan_report.discovered_files,
            scan_report.indexed_files,
            scan_report.legacy_encoded_files,
            scan_report.skipped_entries,
            scan_report.issues.len() + scan_report.omitted_issues,
            host.snapshot().source_files().len(),
        ));
    }
    let build_started = std::time::Instant::now();
    let cache = IndexCache::from_snapshot(&host.snapshot()).map_err(|error| {
        text::localized!(
            lang,
            "{activity} failed: {error}",
            "{activity}失败：{error}"
        )
    })?;
    // The cache owns only the compact source metadata and index shards.  Release the temporary
    // parse/HIR-heavy Vanilla host before SQLite serialization so cache materialization does not
    // keep the full source tree live alongside the artifact.
    drop(host);
    if let Some(log) = context.log {
        log(&format!(
            "{activity}: cache built in {:.1} ms",
            build_started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    let save_started = std::time::Instant::now();
    cache
        .save_with_progress(path, context.progress)
        .map_err(|error| {
            text::localized!(
                lang,
                "{activity} could not be saved to {}: {error}",
                "{activity}时无法保存到 {}：{error}",
                path.display()
            )
        })?;
    if let Some(log) = context.log {
        log(&format!(
            "{activity}: saved to {} in {:.1} ms",
            path.display(),
            save_started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    Ok(cache)
}

/// Creates the temporary Vanilla indexing host with the same persistent parse-cache namespace
/// used by initialization. Entries from another LSP version are misses, so a release update
/// reparses and reindexes source files. Same-version source rebuilds may reuse matching entries.
fn cache_build_host(
    rules: &RuleSet,
    ir: Arc<RulesIr>,
    profile: &GameProfile,
    auto_vanilla: Option<&AutoVanillaConfiguration>,
    scan_limits: WorkspaceScanLimits,
) -> AnalysisHost {
    let mut host = AnalysisHost::with_ir(rules.clone(), profile.clone(), ir);
    host.set_scan_limits(scan_limits);
    let Some(auto_vanilla) = auto_vanilla else {
        return host;
    };
    host.with_parse_cache_dir(
        auto_vanilla
            .user_paths
            .cache_root
            .join(auto_vanilla.descriptor.game_id)
            .join("parse-cache"),
    )
}

pub(crate) fn watched_files_registration(
    roots: &[SourceRoot],
    descriptors: &[std::path::PathBuf],
    capability: Option<&lsp_types::DidChangeWatchedFilesClientCapabilities>,
) -> Result<Option<Value>, RpcError> {
    let Some(capability) =
        capability.filter(|capability| capability.dynamic_registration == Some(true))
    else {
        return Ok(None);
    };
    let live_roots = roots
        .iter()
        .filter(|root| {
            matches!(
                root.kind,
                SourceRootKind::Project | SourceRootKind::Dependency
            )
        })
        .collect::<Vec<_>>();
    let external = descriptors
        .iter()
        .filter_map(|path| path.parent())
        .filter(|path| !live_roots.iter().any(|root| path.starts_with(&root.path)))
        .collect::<std::collections::BTreeSet<_>>();
    if live_roots.is_empty() && external.is_empty() {
        return Ok(None);
    }

    let kind = WatchKind::Create | WatchKind::Change | WatchKind::Delete;
    let watchers = if capability.relative_pattern_support == Some(true) {
        live_roots
            .into_iter()
            .map(|root| (root.path.as_path(), "**/*"))
            .chain(external.into_iter().map(|parent| (parent, "*.mod")))
            .map(|(path, pattern)| {
                let error = || {
                    RpcError::new(
                        INTERNAL_ERROR,
                        format!("source root has no valid file URI: {}", path.display()),
                    )
                };
                let uri = FileUri::from_path(path)
                    .map_err(|_| error())?
                    .as_str()
                    .parse::<Uri>()
                    .map_err(|_| error())?;
                Ok(FileSystemWatcher {
                    glob_pattern: GlobPattern::Relative(RelativePattern {
                        base_uri: OneOf::Right(uri),
                        pattern: pattern.to_owned(),
                    }),
                    kind: Some(kind),
                })
            })
            .collect::<Result<Vec<_>, RpcError>>()?
    } else {
        vec![FileSystemWatcher {
            glob_pattern: GlobPattern::String("**/*".to_owned()),
            kind: Some(kind),
        }]
    };
    let options = serde_json::to_value(DidChangeWatchedFilesRegistrationOptions { watchers })
        .map_err(|error| RpcError {
            code: INTERNAL_ERROR,
            message: format!("failed to serialize watched-file registration: {error}"),
        })?;
    let params = RegistrationParams {
        registrations: vec![Registration {
            id: WATCHED_FILES_REGISTRATION_ID.to_owned(),
            method: "workspace/didChangeWatchedFiles".to_owned(),
            register_options: Some(options),
        }],
    };
    Ok(Some(json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": WATCHED_FILES_REQUEST_ID,
        "method": "client/registerCapability",
        "params": params,
    })))
}

pub(crate) fn apply_user_vanilla_configuration(
    lang: text::UiLanguage,
    resolved: &mut ResolvedSourceRoots,
    auto_vanilla: Option<&AutoVanillaConfiguration>,
    active_game_id: &str,
    warnings: &mut Vec<String>,
) -> Option<AutoVanillaConfiguration> {
    let auto_vanilla = auto_vanilla?;
    if resolved.vanilla_explicit || auto_vanilla.descriptor.game_id != active_game_id {
        return None;
    }
    let configuration = match UserConfiguration::load(&auto_vanilla.user_paths.config_file) {
        Ok(configuration) => configuration,
        Err(error) => {
            warnings.push(text::localized!(lang, "ParadoxCode user configuration {} could not be loaded; automatic Vanilla discovery is disabled: {error}", "无法加载 ParadoxCode 用户配置 {}，已禁用自动查找原版游戏：{error}",
                auto_vanilla.user_paths.config_file.display()
            ));
            return None;
        }
    };
    let game = configuration.games.get(active_game_id);
    if resolved.vanilla_mode == VanillaMode::CacheOnly {
        resolved.index_cache = game.and_then(|game| game.vanilla_cache.clone());
        return None;
    }
    let Some(game) = game else {
        return Some(auto_vanilla.clone());
    };
    if let Some(source) = &auto_vanilla.source_override
        && game.vanilla_source.as_deref() != Some(source.as_path())
    {
        return Some(auto_vanilla.clone());
    }
    if let Some(cache) = game.vanilla_cache.as_ref() {
        resolved.index_cache = Some(cache.clone());
        return None;
    }
    if game.auto_discovery_attempted && auto_vanilla.source_override.is_none() {
        warnings.push(text::localized!(lang, "Automatic {} discovery was already attempted without a usable cache; set the game directory in your editor settings (VS Code: `paradoxcode.game.directory`) and reload", "已尝试自动查找 {}，但没有可用缓存。请在编辑器设置中指定游戏目录（VS Code 中为 `paradoxcode.game.directory`），然后重新加载",
            auto_vanilla.descriptor.display_name
        ));
        None
    } else {
        Some(auto_vanilla.clone())
    }
}

#[cfg(test)]
pub(crate) fn run_auto_vanilla_setup_with_options(
    auto_vanilla: &AutoVanillaConfiguration,
    rules: RuleSet,
    profile: GameProfile,
    log: Option<&(dyn Fn(&str) + Sync)>,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    cancellation: &IndexSetupCancellation,
    discovery_options: &DiscoveryOptions,
) -> Result<(IndexCache, String), String> {
    run_auto_vanilla_setup_with_options_and_limits(
        text::UiLanguage::English,
        auto_vanilla,
        rules,
        Arc::new(RulesIr::empty()),
        profile,
        log,
        progress,
        cancellation,
        discovery_options,
        WorkspaceScanLimits::default(),
    )
}

/// Variant used by the language-server event loop so cache builds honor the same bounded scan
/// profile as the live workspace. The compatibility wrapper above keeps CLI/test callers on the
/// historical default profile.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_auto_vanilla_setup_with_options_and_limits(
    lang: text::UiLanguage,
    auto_vanilla: &AutoVanillaConfiguration,
    rules: RuleSet,
    ir: Arc<RulesIr>,
    profile: GameProfile,
    log: Option<&(dyn Fn(&str) + Sync)>,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    cancellation: &IndexSetupCancellation,
    discovery_options: &DiscoveryOptions,
    scan_limits: WorkspaceScanLimits,
) -> Result<(IndexCache, String), String> {
    let started = std::time::Instant::now();
    let result = (|| {
        let descriptor = auto_vanilla.descriptor;
        if let Some(log) = log {
            log(&format!(
                "Vanilla setup phase: loading user configuration from {}",
                auto_vanilla.user_paths.config_file.display()
            ));
        }
        let mut configuration = UserConfiguration::load(&auto_vanilla.user_paths.config_file)
            .map_err(|error| {
                text::localized!(
                    lang,
                    "automatic Vanilla discovery could not load user configuration: {error}",
                    "自动查找原版游戏时无法加载用户配置：{error}"
                )
            })?;
        if configuration
            .games
            .get(descriptor.game_id)
            .is_some_and(|game| game.auto_discovery_attempted)
            && auto_vanilla.source_override.is_none()
        {
            return Err(text::localized!(
                lang,
                "automatic {} discovery was skipped because it was already attempted",
                "已尝试自动查找 {}，本次跳过",
                descriptor.display_name
            ));
        }
        let mut alternatives: Vec<std::path::PathBuf> = Vec::new();
        let selected = if let Some(source) = auto_vanilla.source_override.as_ref() {
            if let Some(log) = log {
                log(&format!(
                    "Vanilla setup phase: validating explicitly selected installation {}",
                    source.display()
                ));
            }
            validate_selected_installation(source, &descriptor, lang)?;
            DiscoveredInstallation {
                path: source.clone(),
                source: CandidateSource::Explicit,
                game_build: None,
                marker_modified: None,
            }
        } else {
            if let Some(log) = log {
                log(&format!(
                    "Vanilla setup phase: discovering {} installation locations",
                    descriptor.display_name
                ));
            }
            let discovery_started = std::time::Instant::now();
            let report =
                discover_installations(&descriptor, discovery_options, &cancellation.discovery);
            if let Some(log) = log {
                log(&format!(
                    "Vanilla discovery: {:.1} ms ({} candidate(s) found)",
                    discovery_started.elapsed().as_secs_f64() * 1000.0,
                    report.installations.len()
                ));
            }
            if report.cancelled {
                return Err(text::localized!(
                    lang,
                    "automatic {} discovery was cancelled",
                    "已取消自动查找 {}",
                    descriptor.display_name
                ));
            }
            let selection = match select_installation(&report.installations) {
                Some(selection) => selection,
                None => {
                    record_discovery_outcome(
                        lang,
                        &mut configuration,
                        descriptor.game_id,
                        DiscoveryOutcome::NotFound,
                        &auto_vanilla.user_paths,
                    )?;
                    return Err(text::localized!(
                        lang,
                        "{} (game `{}`) was not found in known installation locations; point the game directory setting at your installation (VS Code: `paradoxcode.game.directory`) and reload",
                        "在已知安装位置中找不到 {}（游戏 `{}`）。请指定游戏安装目录（VS Code 中为 `paradoxcode.game.directory`），然后重新加载",
                        descriptor.display_name,
                        descriptor.game_id
                    ));
                }
            };
            if !selection.alternatives.is_empty() {
                let listed = selection
                    .alternatives
                    .iter()
                    .map(|candidate| candidate.path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                if let Some(log) = log {
                    log(&format!(
                        "Vanilla discovery found {} installation(s); selected {} ({}) over: {listed}",
                        report.installations.len(),
                        selection.selected.path.display(),
                        selection.selected.source.label(),
                    ));
                }
                alternatives = selection
                    .alternatives
                    .iter()
                    .map(|candidate| candidate.path.clone())
                    .collect();
            }
            selection.selected.clone()
        };
        let source = selected.path.clone();
        if let Some(log) = log {
            log(&format!(
                "Vanilla setup phase: selected source {} ({})",
                source.display(),
                selected.source.label()
            ));
        }

        let mut host = cache_build_host(
            &rules,
            Arc::clone(&ir),
            &profile,
            Some(auto_vanilla),
            scan_limits,
        );
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(0),
            SourceRootKind::Vanilla,
            AbsPath::normalize(&source),
        )]));
        let setup = (|| {
            if let Some(log) = log {
                log(&format!(
                    "Vanilla setup phase: scanning and parsing whitelisted files under {}",
                    source.display()
                ));
            }
            let scan_started = std::time::Instant::now();
            let scan_report = host
                .refresh_source_roots_cancellable_with_progress(&cancellation.workspace, progress)
                .map_err(|error| {
                    text::localized!(
                        lang,
                        "Vanilla indexing failed: {error}",
                        "建立原版索引失败：{error}"
                    )
                })?;
            if let Some(log) = log {
                log(&format!(
                    "Vanilla scan finished in {:.1} ms: discovered={}, indexed={}, legacy-encoded={}, skipped={}, issues={}, active={}",
                    scan_started.elapsed().as_secs_f64() * 1000.0,
                    scan_report.discovered_files,
                    scan_report.indexed_files,
                    scan_report.legacy_encoded_files,
                    scan_report.skipped_entries,
                    scan_report.issues.len() + scan_report.omitted_issues,
                    host.snapshot().source_files().len(),
                ));
            }
            if let Some(log) = log {
                log("Vanilla setup phase: materializing the in-memory index cache");
            }
            let build_started = std::time::Instant::now();
            let cache = IndexCache::from_snapshot(&host.snapshot()).map_err(|error| {
                text::localized!(
                    lang,
                    "Vanilla cache creation failed: {error}",
                    "创建原版缓存失败：{error}"
                )
            })?;
            // The returned cache does not retain source text, parsed CSTs, or HIR. Drop the
            // temporary full Vanilla host before saving and handing the cache to the event loop.
            drop(host);
            if let Some(log) = log {
                log(&format!(
                    "Vanilla cache built in {:.1} ms",
                    build_started.elapsed().as_secs_f64() * 1000.0
                ));
            }
            let cache_path = auto_vanilla.user_paths.vanilla_cache(descriptor.game_id);
            if let Some(log) = log {
                log(&format!(
                    "Vanilla setup phase: writing persistent cache to {}",
                    cache_path.display()
                ));
            }
            let save_started = std::time::Instant::now();
            cache
                .save_with_progress(&cache_path, progress)
                .map_err(|error| {
                    text::localized!(
                        lang,
                        "Vanilla cache could not be saved: {error}",
                        "无法保存原版缓存：{error}"
                    )
                })?;
            if let Some(log) = log {
                log(&format!(
                    "Vanilla cache saved to {} in {:.1} ms",
                    cache_path.display(),
                    save_started.elapsed().as_secs_f64() * 1000.0
                ));
            }
            Ok::<_, String>((cache, cache_path))
        })();
        match setup {
            Ok((cache, cache_path)) => {
                let game = configuration
                    .games
                    .entry(descriptor.game_id.to_owned())
                    .or_default();
                game.auto_discovery_attempted = true;
                game.discovery_outcome = Some(DiscoveryOutcome::Configured);
                game.vanilla_source = Some(source.clone());
                game.vanilla_cache = Some(cache_path.clone());
                game.resolved_via = Some(selected.source.label().to_owned());
                game.game_build = selected.game_build.clone();
                configuration
                    .save(&auto_vanilla.user_paths.config_file)
                    .map_err(|error| {
                        text::localized!(lang, "Vanilla cache was built but user configuration could not be saved: {error}", "原版缓存已构建，但无法保存用户配置：{error}"
                        )
                    })?;
                if let Some(log) = log {
                    log(&format!(
                        "Vanilla setup phase: recorded the selected source and cache in {}",
                        auto_vanilla.user_paths.config_file.display()
                    ));
                }
                let mut message = text::localized!(
                    lang,
                    "{} Vanilla symbols are now enabled from {} ({})",
                    "已从 {1}（{2}）启用 {0} 的原版符号",
                    descriptor.display_name,
                    source.display(),
                    selected.source.label()
                );
                if !alternatives.is_empty() {
                    message.push_str(&text::localized!(
                        lang,
                        "; other candidates: {} (override via the game directory setting)",
                        "。其他候选目录：{}（可通过游戏目录设置更改）",
                        alternatives
                            .iter()
                            .map(|path| path.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                Ok((cache, message))
            }
            Err(error) => {
                if cancellation.discovery.is_cancelled() || cancellation.workspace.is_cancelled() {
                    return Err(text::localized!(
                        lang,
                        "automatic {} setup was cancelled",
                        "已取消自动配置 {}",
                        descriptor.display_name
                    ));
                }
                let game = configuration
                    .games
                    .entry(descriptor.game_id.to_owned())
                    .or_default();
                game.auto_discovery_attempted = true;
                game.discovery_outcome = Some(DiscoveryOutcome::Failed);
                game.vanilla_source = Some(source);
                let save_error = configuration
                    .save(&auto_vanilla.user_paths.config_file)
                    .err();
                match save_error {
                    Some(save_error) => Err(text::localized!(
                        lang,
                        "{error}; failed to record the attempt: {save_error}",
                        "{error}，无法记录本次尝试：{save_error}"
                    )),
                    None => Err(error),
                }
            }
        }
    })();
    if let Some(log) = log {
        log(&format!(
            "Vanilla cache worker total: {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    result
}

fn record_discovery_outcome(
    lang: text::UiLanguage,
    configuration: &mut UserConfiguration,
    game_id: &str,
    outcome: DiscoveryOutcome,
    paths: &UserPaths,
) -> Result<(), String> {
    let game = configuration.games.entry(game_id.to_owned()).or_default();
    game.auto_discovery_attempted = true;
    game.discovery_outcome = Some(outcome);
    configuration.save(&paths.config_file).map_err(|error| {
        text::localized!(
            lang,
            "automatic discovery result could not be saved: {error}",
            "无法保存自动查找结果：{error}"
        )
    })
}
