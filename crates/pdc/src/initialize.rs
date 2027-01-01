use lsp_types::{
    CodeActionProviderCapability, CompletionOptions, ExecuteCommandOptions,
    HoverProviderCapability, InitializeParams, InitializeResult, OneOf, RenameOptions,
    SemanticTokenModifier as LspSemanticTokenModifier, SemanticTokenType as LspSemanticTokenType,
    SemanticTokensFullOptions, SemanticTokensLegend, SemanticTokensOptions,
    SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, WorkDoneProgressOptions,
};
use std::path::PathBuf;

use engine::{AnalysisHost, WorkspaceChange, WorkspaceScanToken};
use game::{GameInstallDescriptor, UserPaths};
use ide::SemanticTokenType;

use crate::protocol::{RpcError, parse_file_uri_str};
use crate::requests::CompletionPreferences;
use crate::server::PreparedInitialize;
use crate::vanilla::{apply_user_vanilla_configuration, watched_files_registration};
use crate::workspace::{VanillaMode, resolve_source_roots};
use crate::{INTERNAL_ERROR, INVALID_PARAMS, REQUEST_CANCELLED};

/// Explicit process-level options passed by an editor or CLI.
///
/// Rules are intentionally absent: official composition roots supply their compiled first-party
/// [`rules::RuleSet`] directly and no user-controlled path can replace it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InitializeOptions;

/// Machine-local automatic Vanilla discovery supplied by a game composition root.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutoVanillaConfiguration {
    /// Data-only installation facts for the selected profile.
    pub descriptor: GameInstallDescriptor,
    /// Machine-local user configuration and cache locations.
    pub user_paths: UserPaths,
    /// Optional user-selected installation root from an editor-guided setup. This takes
    /// precedence over one-time platform discovery.
    pub source_override: Option<PathBuf>,
}
/// Progress-reporting callbacks for the initialize worker. Each is optional so
/// in-memory transport paths (tests) can pass none; the stdio worker supplies
/// both. `stage` feeds the work-done-progress bar and `log` the
/// `window/logMessage` trail. The workspace-scan file counter lives on the
/// background scan worker, which owns the scan after the initialize response.
pub(crate) struct InitializeCallbacks<'a> {
    pub(crate) stage: Option<&'a (dyn Fn(&str) + Sync)>,
    pub(crate) log: Option<&'a (dyn Fn(&str) + Sync)>,
}

/// LSP clients may omit locale. VS Code supplies its display language as a
/// BCP 47 tag, for example `zh-cn`. All Chinese variants share one translation.
pub(crate) fn ui_language(locale: Option<&str>) -> text::UiLanguage {
    match locale.and_then(|tag| tag.trim().split(['-', '_']).next()) {
        Some(primary) if primary.eq_ignore_ascii_case("zh") => text::UiLanguage::Chinese,
        _ => text::UiLanguage::English,
    }
}

pub(crate) fn prepare_initialize_candidate(
    mut host: AnalysisHost,
    params: InitializeParams,
    scan_workspace: bool,
    auto_vanilla: Option<&AutoVanillaConfiguration>,
    cancellation: &WorkspaceScanToken,
    callbacks: &InitializeCallbacks<'_>,
) -> Result<PreparedInitialize, RpcError> {
    if cancellation.is_cancelled() {
        return Err(RpcError::new(REQUEST_CANCELLED, "request was cancelled"));
    }
    let lang = ui_language(params.locale.as_deref());
    host.set_ui_language(lang);
    let started = std::time::Instant::now();
    let (rule_hash, game_id) = {
        let snapshot = host.snapshot();
        let rules = snapshot.rules();
        (rules.rule_hash().to_hex(), rules.game_id().to_owned())
    };
    if let Some(log) = callbacks.log {
        log(&format!(
            "pdc initializing (game profile '{game_id}', rules hash {rule_hash})"
        ));
    }
    let initialization_options = params.initialization_options.clone();
    let workspace_root = params
        .workspace_folders
        .as_ref()
        .and_then(|folders| folders.first())
        .map(|folder| parse_file_uri_str(folder.uri.as_str()))
        .transpose()?
        .ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                lang.pick("initialize requires at least one workspace folder; rootUri-only clients are not supported", "初始化至少需要一个工作区文件夹，不支持只提供 rootUri 的客户端"),
            )
    })?;
    let client_root = workspace_root;
    if let Some(configuration) = auto_vanilla {
        let parse_cache = configuration
            .user_paths
            .cache_root
            .join(game_id.as_str())
            .join("parse-cache");
        host.set_parse_cache_dir(Some(parse_cache.clone()));
        if let Some(log) = callbacks.log {
            log(&format!(
                "Persistent syntax-tree cache enabled at {}",
                parse_cache.display()
            ));
        }
    }
    let watched_files_capability = params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.did_change_watched_files.as_ref());
    let client_work_done_progress = params
        .capabilities
        .window
        .as_ref()
        .and_then(|window| window.work_done_progress)
        .unwrap_or(false);
    let completion_preferences = CompletionPreferences::from_client(&params.capabilities);
    if let Some(stage) = callbacks.stage {
        stage(lang.pick("Loading workspace configuration…", "正在加载工作区配置…"));
    }
    if let Some(log) = callbacks.log {
        log("Initialization phase: resolving editor configuration and source roots");
    }
    let roots_started = std::time::Instant::now();
    let mut resolved = resolve_source_roots(
        Some(client_root.as_path()),
        initialization_options,
        cancellation,
    )?;
    // Apply query/scan preferences to the candidate host before the first refresh. Keeping these
    // values on the engine host means every immutable snapshot and background clone observes the
    // same user configuration without leaking editor settings into analysis code.
    host.set_scan_limits(resolved.scan_limits);
    host.set_diagnostic_policy(
        resolved.diagnostics_off,
        resolved.diagnostic_exclusions.clone(),
    );
    host.set_preferred_localisation_languages(resolved.preferred_localisation_languages.clone());
    host.set_completion_source_layers(resolved.completion_source_layers.clone());
    if let Some(log) = callbacks.log {
        log(&format!(
            "Source roots resolved in {:.1} ms: workspace {}, {} live source root(s), {} dependency cache(s)",
            roots_started.elapsed().as_secs_f64() * 1000.0,
            resolved
                .workspace_root
                .as_deref()
                .map_or_else(|| "<none>".to_owned(), |path| path.display().to_string()),
            resolved.roots.len(),
            resolved.dependency_caches.len(),
        ));
        for root in &resolved.roots {
            log(&format!(
                "  live root: id={}, kind={:?}, order={}, path={}",
                root.id.get(),
                root.kind,
                root.order,
                root.path.display()
            ));
        }
        for cache in &resolved.dependency_caches {
            log(&format!(
                "  cached dependency: id={}, order={}, source={}, index={}",
                cache.root.id.get(),
                cache.root.order,
                cache.root.path.display(),
                cache.index_path.display()
            ));
        }
    }
    let mut warnings = Vec::new();
    if let Some(log) = callbacks.log {
        match resolved.index_cache.as_ref() {
            Some(path) => log(&format!(
                "Vanilla index candidate from editor configuration: {}",
                path.display()
            )),
            None => log("Vanilla index candidate: automatic discovery or user configuration"),
        }
    }
    // The installation selected in the editor also applies when rebuilding a
    // custom cache. A read-only session never needs a discovery fallback.
    let auto_vanilla_with_source = auto_vanilla
        .filter(|config| config.descriptor.game_id == game_id)
        .cloned()
        .map(|mut config| {
            if let Some(source) = resolved.game_directory.take() {
                config.source_override = Some(source);
            }
            config
        });
    if let Some(log) = callbacks.log {
        log("Initialization phase: applying user-level Vanilla configuration");
    }
    let user_vanilla_started = std::time::Instant::now();
    let auto_vanilla = if resolved.vanilla_mode == VanillaMode::Disabled {
        None
    } else {
        let discovery = apply_user_vanilla_configuration(
            lang,
            &mut resolved,
            auto_vanilla_with_source.as_ref(),
            &game_id,
            &mut warnings,
        );
        if resolved.vanilla_mode == VanillaMode::CacheOnly || !scan_workspace {
            None
        } else if resolved.index_cache.is_some() {
            auto_vanilla_with_source
        } else {
            discovery
        }
    };
    if let Some(log) = callbacks.log {
        let selection = match (resolved.index_cache.as_ref(), auto_vanilla.is_some()) {
            (Some(path), _) => format!("cache selected at {}", path.display()),
            (None, true) => "automatic discovery/build selected".to_owned(),
            (None, false) => "no Vanilla cache worker selected".to_owned(),
        };
        log(&format!(
            "User-level Vanilla configuration applied in {:.1} ms: {selection}",
            user_vanilla_started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    host.apply_change(WorkspaceChange::SetWorkspaceRoot(resolved.workspace_root));
    host.set_scan_filters(resolved.scan_filters.clone());
    host.apply_change(WorkspaceChange::SetSourceRoots(resolved.roots.clone()));
    host.set_mod_descriptors(resolved.descriptors.clone());
    // The workspace scan runs as a background worker after the initialize
    // response is sent. Scanning thousands of mod files synchronously held the
    // response for tens of seconds while saturating every core; the LSP
    // handshake only needs the configuration and capabilities resolved here.
    // `pdc/ready` is emitted once the scan and any cache installs finish.
    let scan_pending = scan_workspace && !resolved.roots.is_empty();
    if let Some(log) = callbacks.log {
        if scan_pending {
            log(&format!(
                "Initialization phase: scheduling background scan of {} live source root(s)",
                resolved.roots.len()
            ));
        } else {
            let reason = if !scan_workspace {
                "the active rules profile has no game-specific scan"
            } else {
                "no live source roots were configured"
            };
            log(&format!("Workspace scan skipped: {reason}"));
        }
    }
    let index_cache = match resolved.index_cache.take() {
        None => None,
        Some(path) if !scan_workspace => {
            warnings.push(text::localized!(
                lang,
                "Vanilla cache {} was not loaded because no validated rules artifact is active",
                "没有启用已验证的规则，未加载原版缓存 {}",
                path.display()
            ));
            None
        }
        // A missing file is handled by the background load worker, which falls back
        // to automatic discovery and rebuilds the cache in place.
        Some(path) => Some(path),
    };
    if cancellation.is_cancelled() {
        return Err(RpcError::new(REQUEST_CANCELLED, "request was cancelled"));
    }
    if let Some(stage) = callbacks.stage {
        stage(lang.pick(
            "Registering source-root file watchers…",
            "正在注册源目录文件监视器…",
        ));
    }
    let watcher_started = std::time::Instant::now();
    let mut descriptors = resolved
        .descriptors
        .values()
        .map(|path| path.as_path().to_owned())
        .collect::<Vec<_>>();
    if let Some(contract) = &host.snapshot().game_profile().mod_descriptor {
        descriptors.extend(
            resolved
                .dependency_caches
                .iter()
                .filter(|cache| !resolved.descriptors.contains_key(&cache.root.path))
                .map(|cache| cache.root.path.join(&contract.file)),
        );
    }
    let watcher_registration =
        watched_files_registration(&resolved.roots, &descriptors, watched_files_capability)?;
    if let Some(log) = callbacks.log {
        log(&format!(
            "Source-root watcher registration prepared in {:.1} ms: {}",
            watcher_started.elapsed().as_secs_f64() * 1000.0,
            if watcher_registration.is_some() {
                "client registration request will be sent"
            } else {
                "client capability not available or no live roots"
            }
        ));
        log(&format!(
            "Initialization finished in {:.1} ms (revision {}, {} source file(s) indexed)",
            started.elapsed().as_secs_f64() * 1000.0,
            host.snapshot().revision(),
            host.snapshot().source_files().len()
        ));
    }
    let mut result = serde_json::to_value(InitializeResult {
        capabilities: ServerCapabilities {
            text_document_sync: Some(TextDocumentSyncCapability::Options(
                TextDocumentSyncOptions {
                    open_close: Some(true),
                    change: Some(TextDocumentSyncKind::INCREMENTAL),
                    ..TextDocumentSyncOptions::default()
                },
            )),
            completion_provider: Some(CompletionOptions {
                trigger_characters: Some(["=", " ", ":", "[", ".", "$", "§", "@"].map(str::to_owned).to_vec()),
                resolve_provider: Some(true),
                ..CompletionOptions::default()
            }),
            execute_command_provider: Some(ExecuteCommandOptions {
                commands: vec![
                    "pdc/reindexWorkspace".to_owned(),
                    "pdc/rebuildIndexes".to_owned(),
                    "pdc/reloadLocalisation".to_owned(),
                    "pdc/validateWorkspace".to_owned(),
                    "validateWorkspace".to_owned(),
                    "pdc/formatWorkspace".to_owned(),
                ],
                ..ExecuteCommandOptions::default()
            }),
            hover_provider: Some(HoverProviderCapability::Simple(true)),
            definition_provider: Some(OneOf::Left(true)),
            references_provider: Some(OneOf::Left(true)),
            code_action_provider: Some(CodeActionProviderCapability::Options(lsp_types::CodeActionOptions{
                code_action_kinds:Some(vec![lsp_types::CodeActionKind::QUICKFIX, crate::requests::FIX_ALL]),
                ..Default::default()
            })),
            rename_provider: Some(OneOf::Right(RenameOptions {
                prepare_provider: Some(true),
                work_done_progress_options: WorkDoneProgressOptions::default(),
            })),
            document_symbol_provider: Some(OneOf::Left(true)),
            document_formatting_provider: Some(OneOf::Left(true)),
            workspace_symbol_provider: Some(OneOf::Left(true)),
            semantic_tokens_provider: Some(
                SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                    legend: SemanticTokensLegend {
                        token_types: SemanticTokenType::ALL
                            .iter()
                            .map(|token_type| LspSemanticTokenType::new(token_type.as_str()))
                            .collect(),
                        token_modifiers: vec![LspSemanticTokenModifier::DEFINITION],
                    },
                    range: Some(true),
                    full: Some(SemanticTokensFullOptions::Delta { delta: Some(true) }),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                }),
            ),
            experimental: Some(serde_json::json!({"pdcWorkspaceView":1,"pdcQueryPagination":true,"pdcHiddenEventOptions":true,"pdcScanDetails":true})),
            ..ServerCapabilities::default()
        },
        server_info: Some(ServerInfo {
            name: "pdc".to_owned(),
            version: Some(engine::LSP_VERSION.to_owned()),
        }),
    })
    .map_err(|error| RpcError {
        code: INTERNAL_ERROR,
        message: format!("failed to serialize initialize result: {error}"),
    })?;
    result["capabilities"]["experimental"]["pdcWholeFileTranscode"] = serde_json::Value::Bool(true);
    Ok(PreparedInitialize {
        live_settings: resolved.live,
        cache_policy: crate::server::CachePolicy {
            vanilla: index_cache.clone().or_else(|| {
                auto_vanilla
                    .as_ref()
                    .map(|config| config.user_paths.vanilla_cache(&game_id))
            }),
            read_only: resolved.vanilla_mode == VanillaMode::CacheOnly,
            dependencies: resolved.dependency_caches.clone(),
        },
        host,
        result,
        warnings,
        auto_vanilla,
        index_cache,
        dependency_caches: resolved.dependency_caches,
        scan_pending,
        watcher_registration,
        client_work_done_progress,
        completion_preferences,
        background_reindex_interval_minutes: resolved.background_reindex_interval_minutes,
        background_reindex_idle_seconds: resolved.background_reindex_idle_seconds,
        diagnostic_rules: resolved.diagnostic_rules,
        transparent_script_globs: resolved.transparent_script_globs,
        workspace_wide_diagnostics: resolved.workspace_wide_diagnostics,
    })
}
