//! Explicit maintenance runs on the serialized, cancellable workspace worker.
use super::*;
use engine::{SourceRoot, WorkspaceChange};

fn failure(error: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Io(io::Error::other(error.to_string()))
}

pub(super) fn refresh(
    host: &mut AnalysisHost,
    policy: &CachePolicy,
    command: WorkspaceCommand,
    cancellation: &WorkspaceScanToken,
) -> Result<(), WorkspaceError> {
    let snapshot = host.snapshot();
    let rebuild = match command {
        WorkspaceCommand::Rebuild(Some(kind)) => vec![kind],
        WorkspaceCommand::Rebuild(None) => vec![
            SourceRootKind::Project,
            SourceRootKind::Dependency,
            SourceRootKind::Vanilla,
        ],
        _ => Vec::new(),
    };
    let reload = command == WorkspaceCommand::ReloadLocalisation;
    let selected = |kind| reload || command == WorkspaceCommand::Reindex || rebuild.contains(&kind);
    let mut sources = Vec::new();
    if selected(SourceRootKind::Dependency) {
        for dependency in &policy.dependencies {
            // A dependency renamed by the user may have a different persistent ID.
            let root = snapshot
                .source_roots()
                .iter()
                .find(|root| {
                    root.kind == SourceRootKind::Dependency && root.path == dependency.root.path
                })
                .unwrap_or(&dependency.root);
            sources.push((root, &dependency.index_path));
        }
    }
    if selected(SourceRootKind::Vanilla) {
        if policy.read_only && command == WorkspaceCommand::Rebuild(Some(SourceRootKind::Vanilla)) {
            return Err(failure("vanilla.mode=cacheOnly"));
        }
        if (!policy.read_only || reload)
            && let Some(path) = &policy.vanilla
            && let Some(root) = snapshot
                .source_roots()
                .iter()
                .find(|r| r.kind == SourceRootKind::Vanilla)
        {
            sources.push((root, path));
        }
    }
    if let WorkspaceCommand::Rebuild(Some(kind)) = command
        && sources.is_empty()
        && !snapshot.source_roots().iter().any(|root| root.kind == kind)
    {
        return Err(failure(format!("No configured source for {kind:?}")));
    }
    let mut caches = Vec::new();
    for (root, path) in sources {
        cancellation.checkpoint()?;
        if reload {
            let mut cache = IndexCache::load_cancellable_for_install_with_progress(
                path,
                cancellation,
                None,
                Some(snapshot.rules()),
                snapshot.preferred_localisation_languages(),
            )
            .map_err(failure)?;
            if root.kind == SourceRootKind::Dependency {
                cache.configure_dependency(root).map_err(failure)?;
            }
            if cache.source_root().id != root.id || cache.source_root().path != root.path {
                return Err(failure(format!("Cache source changed: {}", path.display())));
            }
            caches.push(cache);
            continue;
        }
        if !root.path.is_dir() {
            // A cached dependency may deliberately be offline. Keep its current symbols
            // during refresh, but do not report a successful forced rebuild.
            if command == WorkspaceCommand::Reindex {
                continue;
            }
            return Err(failure(format!("Missing source {}", root.path.display())));
        }
        let (mut cache, changed) = if rebuild.contains(&root.kind) {
            (build(&snapshot, root, cancellation)?, true)
        } else {
            // Keep all languages and references for saving. Installation builds lookup maps.
            let mut cache =
                IndexCache::load_cancellable_for_install(path, cancellation).map_err(failure)?;
            if cache.source_root().id != root.id
                || cache.source_root().kind != root.kind
                || cache.source_root().path != root.path
            {
                return Err(failure(format!("Cache source changed: {}", path.display())));
            }
            let changed = cache
                .refresh_if_changed_with_ir(
                    snapshot.rules(),
                    snapshot.game_profile(),
                    &snapshot.ir_handle(),
                    cancellation,
                    None,
                )
                .map_err(failure)?;
            (cache, changed)
        };
        cancellation.checkpoint()?;
        // An unchanged file on disk can still be newer than this window's snapshot,
        // e.g. after another window's rebuild or a cancelled installation.
        if changed {
            cache.save(path).map_err(failure)?;
        }
        if root.kind == SourceRootKind::Dependency {
            cache.configure_dependency(root).map_err(failure)?;
        }
        caches.push(cache);
    }
    cancellation.checkpoint()?;
    host.install_index_caches(caches).map_err(failure)?;
    if !reload {
        host.refresh_selected_roots(snapshot.scan_limits(), cancellation, None, &rebuild)?;
    }
    Ok(())
}

fn build(
    snapshot: &AnalysisSnapshot,
    root: &SourceRoot,
    cancellation: &WorkspaceScanToken,
) -> Result<IndexCache, WorkspaceError> {
    let mut fresh = AnalysisHost::with_ir(
        snapshot.rules().clone(),
        snapshot.game_profile().clone(),
        snapshot.ir_handle(),
    );
    fresh.set_scan_limits(snapshot.scan_limits());
    fresh.apply_change(WorkspaceChange::SetSourceRoots(vec![root.clone()]));
    fresh.refresh_source_roots_cancellable(cancellation)?;
    IndexCache::from_snapshot(&fresh.snapshot()).map_err(failure)
}
