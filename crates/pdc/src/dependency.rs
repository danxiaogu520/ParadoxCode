//! Background load and rebuild of dependency index caches.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use engine::{AnalysisHost, IndexCache, WorkspaceChange, WorkspaceScanLimits, WorkspaceScanToken};
use rules::ir::RulesIr;
use rules::{GameProfile, RuleSet};

use crate::workspace::DependencyIndexCache;

const MAX_DEPENDENCY_WORKERS: usize = 4;

/// One dependency cache and the result of loading or rebuilding it.
pub(crate) type DependencySetupOutcome =
    (DependencyIndexCache, Result<(IndexCache, String), String>);

/// Loads dependency caches with bounded parallelism while preserving configuration order.
///
/// Loading and refreshing each dependency is independent. The event loop still installs the
/// returned caches in the original order, so source priority remains deterministic even when
/// disk work completes out of order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_dependency_cache_loads(
    lang: text::UiLanguage,
    configs: Vec<DependencyIndexCache>,
    rules: RuleSet,
    ir: Arc<RulesIr>,
    profile: GameProfile,
    scan_limits: WorkspaceScanLimits,
    preferred_localisation_languages: &[String],
    log: Option<&(dyn Fn(&str) + Sync)>,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    cancellation: &WorkspaceScanToken,
) -> Vec<DependencySetupOutcome> {
    if configs.is_empty() {
        return Vec::new();
    }

    let configs = Arc::new(configs);
    let next = Arc::new(AtomicUsize::new(0));
    let results = Arc::new(Mutex::new(
        (0..configs.len())
            .map(|_| None)
            .collect::<Vec<Option<DependencySetupOutcome>>>(),
    ));
    let worker_count = configs.len().min(MAX_DEPENDENCY_WORKERS);
    if let Some(log) = log {
        log(&format!(
            "Dependency index phase: loading {} cache(s) with {} worker(s)",
            configs.len(),
            worker_count
        ));
    }

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let configs = Arc::clone(&configs);
            let next = Arc::clone(&next);
            let results = Arc::clone(&results);
            let worker_rules = rules.clone();
            let worker_ir = Arc::clone(&ir);
            let worker_profile = profile.clone();
            let worker_scan_limits = scan_limits;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(config) = configs.get(index) else {
                        break;
                    };
                    let result = run_dependency_cache_load(
                        lang,
                        config,
                        worker_rules.clone(),
                        Arc::clone(&worker_ir),
                        worker_profile.clone(),
                        worker_scan_limits,
                        preferred_localisation_languages,
                        log,
                        progress,
                        cancellation,
                    );
                    results
                        .lock()
                        .unwrap_or_else(|_| panic!("dependency result mutex poisoned"))[index] =
                        Some((config.clone(), result));
                }
            });
        }
    });

    let results = Arc::try_unwrap(results)
        .unwrap_or_else(|_| panic!("dependency result workers still exist"))
        .into_inner()
        .unwrap_or_else(|_| panic!("dependency result mutex poisoned"));
    results
        .into_iter()
        .map(|result| result.expect("every dependency cache must produce a result"))
        .collect()
}

/// Loads (or rebuilds) the persistent index cache for one configured dependency.
///
/// A usable cache is loaded for installation and refreshed against the dependency directory so
/// symbol changes are picked up without a full reindex. A missing, corrupt, or
/// schema-incompatible cache is rebuilt from the configured dependency directory in place. A
/// LSP version mismatch triggers regeneration. A failed rebuild rejects stale semantic shards.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_dependency_cache_load(
    lang: text::UiLanguage,
    config: &DependencyIndexCache,
    rules: RuleSet,
    ir: Arc<RulesIr>,
    profile: GameProfile,
    scan_limits: WorkspaceScanLimits,
    preferred_localisation_languages: &[String],
    log: Option<&(dyn Fn(&str) + Sync)>,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    cancellation: &WorkspaceScanToken,
) -> Result<(IndexCache, String), String> {
    let started = std::time::Instant::now();
    let result = (|| {
        let load_started = std::time::Instant::now();
        if let Some(log) = log {
            let size = fs::metadata(&config.index_path)
                .ok()
                .filter(|metadata| metadata.is_file())
                .map_or_else(
                    || "size unknown".to_owned(),
                    |metadata| format!("{} bytes", metadata.len()),
                );
            log(&format!(
                "Dependency cache phase: opening {} ({size}) for source {}",
                config.index_path.display(),
                config.root.path.display()
            ));
        }
        // A successful dependency refresh has always installed all references.
        // Validate and retain them here too, so a verified cache can be installed
        // directly without losing non-dynamic references or translation rows.
        let mut loaded = match IndexCache::load_cancellable_for_install_with_progress(
            &config.index_path,
            cancellation,
            progress,
            None,
            preferred_localisation_languages,
        ) {
            Ok(mut loaded) => {
                loaded
                    .configure_dependency(&config.root)
                    .map_err(|err| err.to_string())?;
                loaded
            }
            Err(engine::IndexCacheError::Cancelled) => {
                return Err(lang
                    .pick(
                        "dependency cache loading was cancelled",
                        "已取消加载依赖缓存",
                    )
                    .to_owned());
            }
            Err(error) => {
                if let Some(log) = log {
                    log(&format!(
                        "Dependency cache phase: {} could not be loaded ({error}); rebuilding",
                        config.index_path.display()
                    ));
                }
                if matches!(
                    error,
                    engine::IndexCacheError::LspVersionMismatch { .. }
                        | engine::IndexCacheError::InvalidMetadata("lsp_version")
                ) {
                    return build_dependency_cache(lang,
                        config, &rules, &ir, &profile, scan_limits, log, progress,
                        cancellation, lang.pick("Dependency index regeneration", "重新生成依赖索引"),
                    ).map(|cache| (cache, text::localized!(lang, "Dependency {} index was regenerated for LSP version {} and loaded from {}", "已为语言服务器版本 {1} 重新生成依赖模组 {0} 的索引，并从 {2} 加载",
                        config.root.path.display(), engine::LSP_VERSION, config.index_path.display()
                    ))).map_err(|rebuild_error| text::localized!(lang, "{rebuild_error}; refusing to install the dependency cache: {error}", "{rebuild_error}，无法安装依赖缓存：{error}"
                    ));
                }
                // The old file is unusable (missing, corrupt, or from an older schema); remove it so
                // the rebuild can write a fresh cache in its place.
                match fs::remove_file(&config.index_path) {
                    Ok(()) => {}
                    Err(remove_error) if remove_error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(remove_error) => {
                        return Err(text::localized!(
                            lang,
                            "dependency cache for {} could not be replaced at {}: {remove_error}",
                            "无法替换 {} 在 {} 的依赖缓存：{remove_error}",
                            config.root.path.display(),
                            config.index_path.display()
                        ));
                    }
                }
                return build_dependency_cache(
                    lang,
                    config,
                    &rules,
                    &ir,
                    &profile,
                    scan_limits,
                    log,
                    progress,
                    cancellation,
                    lang.pick("Dependency index build", "构建依赖索引"),
                )
                .map(|cache| {
                    (
                        cache,
                        text::localized!(
                            lang,
                            "Dependency {} index was built and loaded from {}",
                            "已构建依赖模组 {} 的索引，并从 {} 加载",
                            config.root.path.display(),
                            config.index_path.display()
                        ),
                    )
                });
            }
        };
        if let Some(log) = log {
            log(&format!(
                "Dependency cache decode: {:.1} ms for {} ({} file(s), {} position(s) loaded)",
                load_started.elapsed().as_secs_f64() * 1000.0,
                config.root.path.display(),
                loaded.source_files().len(),
                loaded.index().position_ranges().len(),
            ));
        }
        if let Some(log) = log {
            log(&format!(
                "Dependency cache phase: LSP version matches for {}; refreshing fingerprints",
                config.root.path.display()
            ));
        }
        // The LSP version still matches, so only the source files may have moved on: refresh the cache
        // against the dependency directory (a fingerprint diff, not a reparse). A failed
        // refresh — moved or unavailable source, cancellation — degrades to the cached
        // symbols, and a save failure keeps the refreshed cache in memory with a warning.
        let refresh_started = std::time::Instant::now();
        if let Some(log) = log {
            log(&format!(
                "Dependency refresh phase: checking source files under {}",
                config.root.path.display()
            ));
        }
        match loaded.refresh_if_changed_with_ir(&rules, &profile, &ir, cancellation, progress) {
            Ok(false) => {
                if let Some(log) = log {
                    log(&format!(
                        "Dependency refresh: {:.1} ms against {} (unchanged)",
                        refresh_started.elapsed().as_secs_f64() * 1000.0,
                        config.root.path.display()
                    ));
                }
                Ok((
                    loaded,
                    text::localized!(
                        lang,
                        "Dependency {} symbols verified and loaded from {}",
                        "已验证依赖模组 {} 的符号，并从 {} 加载",
                        config.root.path.display(),
                        config.index_path.display()
                    ),
                ))
            }
            Ok(true) => {
                if let Some(log) = log {
                    log(&format!(
                        "Dependency refresh: {:.1} ms against {}",
                        refresh_started.elapsed().as_secs_f64() * 1000.0,
                        config.root.path.display()
                    ));
                }
                let save = loaded.save_with_progress(&config.index_path, progress);
                let suffix = match save {
                    Ok(()) => String::new(),
                    Err(error) => text::localized!(
                        lang,
                        "; refreshed content could not be saved to {}: {error}",
                        "，无法将刷新后的内容保存到 {}：{error}",
                        config.index_path.display()
                    ),
                };
                Ok((
                    loaded,
                    text::localized!(
                        lang,
                        "Dependency {} symbols refreshed against {} and loaded from {}{suffix}",
                        "已根据 {1} 刷新依赖模组 {0} 的符号，并从 {2} 加载{suffix}",
                        config.root.path.display(),
                        config.root.path.display(),
                        config.index_path.display()
                    ),
                ))
            }
            Err(error) => Ok((
                loaded,
                text::localized!(
                    lang,
                    "Dependency {} symbols loaded from {}; refresh skipped: {error}",
                    "已从 {1} 加载依赖模组 {0} 的符号，已跳过刷新：{error}",
                    config.root.path.display(),
                    config.index_path.display()
                ),
            )),
        }
    })();
    if let Some(log) = log {
        log(&format!(
            "Dependency cache worker total: {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    result
}

/// Scans one dependency directory and writes its cache file atomically.
#[allow(clippy::too_many_arguments)]
fn build_dependency_cache(
    lang: text::UiLanguage,
    config: &DependencyIndexCache,
    rules: &RuleSet,
    ir: &Arc<RulesIr>,
    profile: &GameProfile,
    scan_limits: WorkspaceScanLimits,
    log: Option<&(dyn Fn(&str) + Sync)>,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
    cancellation: &WorkspaceScanToken,
    activity: &str,
) -> Result<IndexCache, String> {
    if cancellation.is_cancelled() {
        return Err(lang
            .pick("dependency index build was cancelled", "已取消构建依赖索引")
            .to_owned());
    }
    if let Some(log) = log {
        log(&format!(
            "{activity} phase: scanning and parsing whitelisted files under {}",
            config.root.path.display()
        ));
    }
    let mut host = AnalysisHost::with_ir(rules.clone(), profile.clone(), Arc::clone(ir));
    host.set_scan_limits(scan_limits);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![config.root.clone()]));
    let scan_started = std::time::Instant::now();
    let scan_report = host
        .refresh_source_roots_cancellable_with_progress(cancellation, progress)
        .map_err(|error| {
            text::localized!(
                lang,
                "{activity} failed while indexing {}: {error}",
                "{activity}时无法为 {} 建立索引：{error}",
                config.root.path.display()
            )
        })?;
    if let Some(log) = log {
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
    if let Some(log) = log {
        log(&format!(
            "{activity} phase: materializing the persistent index representation"
        ));
    }
    let cache = IndexCache::from_snapshot(&host.snapshot()).map_err(|error| {
        text::localized!(
            lang,
            "{activity} failed: {error}",
            "{activity}失败：{error}"
        )
    })?;
    if let Some(log) = log {
        log(&format!(
            "{activity}: cache built in {:.1} ms",
            build_started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    let save_started = std::time::Instant::now();
    if let Some(log) = log {
        log(&format!(
            "{activity} phase: writing cache file {}",
            config.index_path.display()
        ));
    }
    cache
        .save_with_progress(&config.index_path, progress)
        .map_err(|error| {
            text::localized!(
                lang,
                "{activity} could not be saved to {}: {error}",
                "{activity}时无法保存到 {}：{error}",
                config.index_path.display()
            )
        })?;
    if let Some(log) = log {
        log(&format!(
            "{activity}: saved to {} in {:.1} ms",
            config.index_path.display(),
            save_started.elapsed().as_secs_f64() * 1000.0
        ));
    }
    Ok(cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::{SourceRoot, SourceRootId, SourceRootKind};
    use game::eu4::{profile, runtime_rules};
    use tempfile::tempdir;
    use text::AbsPath;

    #[test]
    fn parallel_loader_preserves_configuration_order() {
        let container = tempdir().expect("temporary dependency container");
        let mut configs = Vec::new();
        for (index, name) in [(1_u32, "first"), (2, "second")] {
            let root = container.path().join(name);
            fs::create_dir_all(root.join("events")).expect("dependency directory");
            fs::write(
                root.join("events/events.txt"),
                format!("country_event = {{ id = {name}.1 }}\n"),
            )
            .expect("dependency source");
            configs.push(DependencyIndexCache {
                root: SourceRoot::new(
                    SourceRootId::new(index),
                    SourceRootKind::Dependency,
                    AbsPath::normalize(&fs::canonicalize(root).expect("canonical dependency root")),
                ),
                index_path: container.path().join(format!("{name}.pdcindex")),
            });
        }

        let rules = runtime_rules().expect("embedded rules");
        let results = run_dependency_cache_loads(
            text::UiLanguage::English,
            configs,
            rules.clone(),
            Arc::new(RulesIr::empty()),
            profile(),
            engine::WorkspaceScanLimits::default(),
            &[],
            None,
            None,
            &WorkspaceScanToken::new(),
        );

        assert_eq!(results.len(), 2);
        assert_eq!(
            results
                .iter()
                .map(|(config, _)| config.root.id)
                .collect::<Vec<_>>(),
            vec![SourceRootId::new(1), SourceRootId::new(2)]
        );
        for (config, result) in results {
            assert!(
                result.is_ok(),
                "dependency {} failed: {result:?}",
                config.root.path.display()
            );
            assert!(
                config.index_path.is_file(),
                "cache was saved for {}",
                config.root.path.display()
            );
        }
    }

    #[test]
    fn verified_dependency_preserves_references_and_does_not_rewrite_the_database() {
        let container = tempdir().unwrap();
        let source = container.path().join("dependency");
        fs::create_dir_all(source.join("events")).unwrap();
        fs::create_dir_all(source.join("localisation")).unwrap();
        let event = source.join("events/example.txt");
        fs::write(&event, "country_event = { id = old.1 title = dep_title }").unwrap();
        fs::write(
            source.join("localisation/dep_l_english.yml"),
            "l_english:\ndep_title:0 \"Hello\"\n",
        )
        .unwrap();
        fs::write(
            source.join("localisation/dep_l_french.yml"),
            "l_french:\ndep_title:0 \"Bonjour\"\n",
        )
        .unwrap();
        let config = DependencyIndexCache {
            root: SourceRoot::new(
                SourceRootId::new(8),
                SourceRootKind::Dependency,
                AbsPath::normalize(&fs::canonicalize(&source).unwrap()),
            ),
            index_path: container.path().join("dependency.pdcindex"),
        };
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = rules::RuleSet::from_ir_catalog(&ir);
        let load = |cancel: &WorkspaceScanToken| {
            run_dependency_cache_load(
                text::UiLanguage::English,
                &config,
                rules.clone(),
                ir.clone(),
                ir.game.profile.clone(),
                WorkspaceScanLimits::default(),
                &[],
                None,
                None,
                cancel,
            )
        };
        let (initial, _) = load(&WorkspaceScanToken::new()).unwrap();
        let db = rusqlite::Connection::open(&config.index_path).unwrap();
        let version = || {
            db.pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))
                .unwrap()
        };
        let before = version();
        let (warm, message) = load(&WorkspaceScanToken::new()).unwrap();
        assert!(message.contains("verified"), "{message}");
        assert_eq!(version(), before);
        assert_eq!(
            warm.localisation_previews(),
            initial.localisation_previews()
        );
        assert_eq!(warm.localisation_previews().len(), 2);
        assert!(
            warm.index()
                .references_iter()
                .any(|(_, r)| r.name.as_ref() == "dep_title")
        );
        assert_eq!(
            warm.index().position_ranges(),
            initial.index().position_ranges()
        );
        let cancel = WorkspaceScanToken::new();
        cancel.cancel();
        assert!(load(&cancel).is_err());
        assert_eq!(version(), before);
        assert!(config.index_path.is_file());
        let modified = fs::metadata(&event).unwrap().modified().unwrap();
        fs::write(&event, "country_event = { id = new.2 title = dep_title }").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&event)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let (changed, _) = load(&WorkspaceScanToken::new()).unwrap();
        assert_ne!(version(), before);
        assert_ne!(
            changed.metadata().source_fingerprint,
            initial.metadata().source_fingerprint
        );
        let saved = IndexCache::load(&config.index_path).unwrap();
        assert!(saved.index().active_definition("event", "old.1").is_none());
        assert!(saved.index().active_definition("event", "new.2").is_some());
    }

    #[test]
    fn changed_lsp_version_rebuilds_dependency_cache_from_source() {
        let container = tempdir().unwrap();
        let source = container.path().join("dependency");
        fs::create_dir_all(source.join("events")).unwrap();
        let event = source.join("events/example.txt");
        fs::write(&event, "country_event = { id = old.1 }").unwrap();
        let root = SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Dependency,
            AbsPath::normalize(&source),
        );
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = rules::RuleSet::from_ir_catalog(&ir);
        let profile = ir.game.profile.clone();
        let mut host = AnalysisHost::with_ir(rules.clone(), profile.clone(), ir.clone());
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![root.clone()]));
        host.refresh_source_roots().unwrap();
        let cache = IndexCache::from_snapshot(&host.snapshot()).unwrap();
        let path = container.path().join("dependency.pdcindex");
        cache.save(&path).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE metadata SET value = ?1 WHERE key = 'lsp_version'",
                [b"0.0.0-old".as_slice()],
            )
            .unwrap();
        fs::write(&event, "country_event = { id = new.2 }").unwrap();
        let (rebuilt, message) = run_dependency_cache_load(
            text::UiLanguage::English,
            &DependencyIndexCache {
                root,
                index_path: path.clone(),
            },
            rules,
            ir,
            profile,
            WorkspaceScanLimits::default(),
            &[],
            None,
            None,
            &WorkspaceScanToken::new(),
        )
        .unwrap();
        assert!(message.contains("regenerated"));
        assert_eq!(rebuilt.metadata().lsp_version, engine::LSP_VERSION);
        assert_ne!(
            rebuilt.metadata().source_fingerprint,
            cache.metadata().source_fingerprint
        );
        assert!(
            rebuilt
                .index()
                .definitions_iter()
                .any(|definition| definition.name.as_ref() == "new.2")
        );
        assert!(
            !rebuilt
                .index()
                .definitions_iter()
                .any(|definition| definition.name.as_ref() == "old.1")
        );
        assert_eq!(
            IndexCache::load(&path).unwrap().metadata(),
            rebuilt.metadata()
        );
    }

    #[test]
    fn changed_lsp_version_rejects_stale_dependency_cache_when_rebuild_fails() {
        let container = tempdir().expect("temporary dependency container");
        let source = container.path().join("dependency");
        fs::create_dir_all(source.join("events")).expect("dependency directory");
        fs::write(
            source.join("events/events.txt"),
            "country_event = { id = stale.1 }\n",
        )
        .expect("dependency source");
        let source = dunce::canonicalize(source).expect("canonical dependency root");
        let root = SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Dependency,
            AbsPath::normalize(&source),
        );
        let index_path = container.path().join("dependency.pdcindex");
        let rules = runtime_rules().expect("embedded rules");
        let profile = profile();
        let empty_ir = Arc::new(RulesIr::empty());
        let mut stale_host = AnalysisHost::with_ir(rules.clone(), profile.clone(), empty_ir);
        stale_host.apply_change(WorkspaceChange::SetSourceRoots(vec![root.clone()]));
        stale_host
            .refresh_source_roots()
            .expect("scan stale dependency");
        IndexCache::from_snapshot(&stale_host.snapshot())
            .expect("build stale cache")
            .save(&index_path)
            .expect("save stale cache");
        rusqlite::Connection::open(&index_path)
            .unwrap()
            .execute(
                "UPDATE metadata SET value = ?1 WHERE key = 'lsp_version'",
                [b"0.0.0-old".as_slice()],
            )
            .unwrap();
        drop(stale_host);
        let previous_bytes = fs::read(&index_path).unwrap();
        let persisted_path = index_path.clone();
        fs::remove_dir_all(&source).expect("remove dependency so rebuild fails");

        let ir = game::eu4::first_party_ir().expect("embedded rules-v2 IR");
        let result = run_dependency_cache_load(
            text::UiLanguage::English,
            &DependencyIndexCache { root, index_path },
            rules.clone(),
            Arc::clone(&ir),
            profile,
            WorkspaceScanLimits::default(),
            &[],
            None,
            None,
            &WorkspaceScanToken::new(),
        );
        let error = result.expect_err("a cache from another LSP version must not be returned");
        assert!(
            error.contains("refusing to install the dependency cache"),
            "LSP version mismatch is explicit: {error}"
        );
        assert_eq!(
            fs::read(persisted_path).unwrap(),
            previous_bytes,
            "a failed rebuild must leave the prior file intact"
        );
    }
}
