use super::support::*;
use text::AbsPath;

#[test]
fn query_input_reuses_the_document_hir_handle() {
    let (host, id) = snapshot("country_event = { id = shared.1 }\n");
    let snapshot = host.snapshot();
    let document_hir = snapshot
        .document(&id)
        .expect("document")
        .hir_handle()
        .expect("HIR");
    let input = input_for_document(&snapshot, &id).expect("analysis input");
    let input_hir = input.hir.as_ref().expect("shared analysis HIR");

    assert!(std::sync::Arc::ptr_eq(&document_hir, input_hir));
}

#[test]
fn cached_disk_queries_refresh_symbol_facts_after_an_overlay_changes() {
    use std::{fs, sync::Arc};

    let root = temp_root("cached-disk-symbol-facts");
    fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    fs::create_dir_all(root.join("events")).unwrap();
    let definition_path = root.join("common/scripted_effects/defs.txt");
    let definition = "old_effect = { add_prestige = 1 }";
    fs::write(&definition_path, definition).unwrap();
    let caller_path = root.join("events/caller.txt");
    let caller_text = "country_event = { immediate = { old_effect = yes } }";
    fs::write(&caller_path, caller_text).unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let caller = DocumentId::new("file:///cached/events/caller.txt");
    host.open_document(
        caller.clone(),
        1,
        caller_text.to_owned(),
        Some(AbsPath::normalize(&caller_path)),
    )
    .unwrap();
    host.close_document(&caller).unwrap();
    let disk_hir = host
        .snapshot()
        .document(&caller)
        .unwrap()
        .hir_handle()
        .unwrap();
    assert!(disk_hir.depends_on_symbol_facts());
    assert!(
        disk_hir
            .references()
            .iter()
            .any(|reference| reference.name == "old_effect")
    );
    let owner = DocumentId::new("file:///cached/common/scripted_effects/defs.txt");
    host.open_document(
        owner.clone(),
        1,
        "new_effect = { add_prestige = 1 }".to_owned(),
        Some(AbsPath::normalize(&definition_path)),
    )
    .unwrap();
    let snapshot = host.snapshot();
    assert_eq!(
        snapshot.document(&caller).unwrap().source(),
        engine::DocumentSource::Disk
    );
    assert!(Arc::ptr_eq(
        &disk_hir,
        &snapshot.document(&caller).unwrap().hir_handle().unwrap()
    ));
    let input = input_for_document(&snapshot, &caller).unwrap();
    assert!(
        !input
            .hir
            .unwrap()
            .references()
            .iter()
            .any(|reference| reference.name == "old_effect")
    );
    assert!(diagnostics(&snapshot, &caller).iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`old_effect`")
    }));
    host.close_document(&owner).unwrap();
    assert!(!diagnostics(&host.snapshot(), &caller).iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`old_effect`")
    }));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn identity_only_host_does_not_guess_eu4_semantics_from_game_id() {
    let mut host = AnalysisHost::new(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/events/generic.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { id = generic.1 scope = country }\n".to_owned(),
        None,
    )
    .expect("open");

    let snapshot = host.snapshot();
    assert!(document_symbols(&snapshot, &id).is_empty());
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .all(|item| item.code != DiagnosticCode::InvalidValue)
    );
}

#[test]
fn logical_scope_wrappers_keep_the_trigger_context() {
    let (host, id) = semantic_snapshot("trigger = { OR = { foo = yes } NOT = { foo = no } }\n");
    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        !results
            .iter()
            .any(|item| item.code == DiagnosticCode::UnknownKey)
    );
}

#[test]
fn eu4_scripted_effect_params_are_owner_qualified() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let root = std::env::temp_dir().join(format!("ide-cwt-params-{}", std::process::id()));
    fs::create_dir_all(root.join("common/scripted_effects")).expect("scripted effect directory");
    let definition_path = root.join("common/scripted_effects/00_test.txt");
    fs::write(
        &definition_path,
        concat!(
            "apply = { add_prestige = $amount$ [[optional] add_stability = 1 ] }\n",
            "other_effect = { add_prestige = $other$ }\n",
        ),
    )
    .expect("scripted effect definition");
    let rules = game::eu4::runtime_rules().expect("load first-party rules");
    let mut host = eu4_host(rules);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot {
        id: SourceRootId::new(1),
        kind: SourceRootKind::Project,
        name: None,
        path: AbsPath::normalize(&root),
        order: 0,
        writable: true,
    }]));
    host.refresh_source_roots()
        .expect("scan scripted effect definition");
    let id = DocumentId::new("file:///tmp/events/params.txt");
    let invocation = "country_event = { immediate = { apply = { amount = 1 optional = yes } } }\n";
    host.open_document(id.clone(), 1, invocation.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    assert_eq!(
        snapshot
            .index()
            .definitions("scripted_effect", "apply")
            .len(),
        1
    );
    assert_eq!(
        crate::semantic::dynamic_definition_summary(&snapshot, "scripted_effect", "apply")
            .expect("resolved owner parameters")
            .parameters
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["amount", "optional"]
    );
    assert!(diagnostics(&snapshot, &id).iter().all(|item| !matches!(
        item.code,
        DiagnosticCode::InvalidValue | DiagnosticCode::UnknownKey
    )));
    let completion_position =
        u32::try_from(invocation.find("apply = { ").expect("invocation") + "apply = { ".len() - 1)
            .expect("position");
    let labels = complete(&snapshot, &id, completion_position)
        .items
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>();
    assert!(
        labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("amount")),
        "{labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("optional")),
        "{labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("other"))
    );

    let wrong_id = DocumentId::new("file:///tmp/events/wrong-params.txt");
    host.open_document(
        wrong_id.clone(),
        1,
        "country_event = { immediate = { apply = { other = 1 } } }\n".to_owned(),
        None,
    )
    .expect("open wrong invocation");
    assert!(diagnostics(&host.snapshot(), &wrong_id).iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`other`")
    }));

    let overlay_id = DocumentId::new("file:///tmp/common/scripted_effects/00_test.txt");
    host.open_document(
        overlay_id,
        1,
        "apply = { add_prestige = $overlay_only$ }\n".to_owned(),
        Some(AbsPath::normalize(&definition_path)),
    )
    .expect("open scripted effect overlay");
    let overlay_call = DocumentId::new("file:///tmp/events/overlay-params.txt");
    host.open_document(
        overlay_call.clone(),
        1,
        "country_event = { immediate = { apply = { overlay_only = 1 amount = 2 } } }\n".to_owned(),
        None,
    )
    .expect("open overlay invocation");
    let overlay_results = diagnostics(&host.snapshot(), &overlay_call);
    assert!(!overlay_results.iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`overlay_only`")
    }));
    assert!(overlay_results.iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`amount`")
    }));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn duplicate_scripted_effects_check_the_first_visible_signature() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-open-dynamic-params-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    fs::create_dir_all(&definitions).expect("scripted effect directory");
    fs::write(
        definitions.join("00_first.txt"),
        "ambiguous_effect = { add_adm_power = $first$ }\n",
    )
    .expect("first definition");
    fs::write(
        definitions.join("01_second.txt"),
        "ambiguous_effect = { add_prestige = $second$ }\n",
    )
    .expect("second definition");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots()
        .expect("scan ambiguous definitions");
    let id = DocumentId::new("file:///tmp/events/open-dynamic-params.txt");
    let invocation =
        "country_event = { immediate = { ambiguous_effect = { foreign_parameter = 1 } } }\n";
    host.open_document(id.clone(), 1, invocation.to_owned(), None)
        .expect("open invocation");
    let snapshot = host.snapshot();
    assert_eq!(
        crate::semantic::dynamic_definition_summary(
            &snapshot,
            "scripted_effect",
            "ambiguous_effect"
        )
        .unwrap()
        .parameters[0]
            .name,
        "first"
    );
    let results = diagnostics(&snapshot, &id);
    assert!(results.iter().any(|item| {
        item.code == DiagnosticCode::UnknownKey && item.message.contains("`foreign_parameter`")
    }));
    assert!(!results.iter().any(|item| {
        item.code == DiagnosticCode::Cardinality
            && item.message.contains("missing required parameter")
    }));

    let completion_position = u32::try_from(
        invocation
            .find("ambiguous_effect = { ")
            .expect("parameter block")
            + "ambiguous_effect = { ".len()
            - 1,
    )
    .expect("completion position");
    let labels = complete(&snapshot, &id, completion_position)
        .items
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>();
    assert!(
        labels.iter().any(|label| label == "first")
            && !labels
                .iter()
                .any(|label| label == "second" || label == "scaled_skill"),
        "only the first registration supplies parameters: {labels:?}"
    );

    let overlay = DocumentId::new("file:///tmp/common/scripted_effects/00_first.txt");
    host.open_document(
        overlay.clone(),
        1,
        String::new(),
        Some(AbsPath::normalize(&definitions.join("00_first.txt"))),
    )
    .unwrap();
    let active = |snapshot: &engine::AnalysisSnapshot| {
        crate::semantic::dynamic_definition_summary(snapshot, "scripted_effect", "ambiguous_effect")
            .unwrap()
            .parameters[0]
            .name
            .clone()
    };
    assert_eq!(active(&host.snapshot()), "second");
    assert_eq!(active(&snapshot), "first");
    host.close_document(&overlay).unwrap();
    assert_eq!(active(&host.snapshot()), "first");
    // The server stages a buffer before a worker supplies its HIR. The disk
    // entry must already be hidden, even if the new buffer will be empty.
    host.stage_open_document(
        overlay.clone(),
        2,
        "ambiguous_effect = { add_stability = $edited$ }".into(),
        Some(AbsPath::normalize(&definitions.join("00_first.txt"))),
    )
    .unwrap();
    assert_eq!(active(&host.snapshot()), "second");
    let prepared = host.snapshot().prepare_document(&overlay).unwrap();
    assert!(host.commit_prepared_document(prepared));
    assert_eq!(active(&host.snapshot()), "edited");
    host.stage_document_text(&overlay, 3, String::new())
        .unwrap();
    assert_eq!(active(&host.snapshot()), "second");
    let prepared = host.snapshot().prepare_document(&overlay).unwrap();
    assert!(host.commit_prepared_document(prepared));
    assert_eq!(active(&host.snapshot()), "second");
    host.close_document(&overlay).unwrap();
    assert_eq!(active(&host.snapshot()), "first");

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn releasing_worker_views_drops_the_previous_overlays() {
    let hir = {
        let mut host = eu4_host(game::eu4::runtime_rules().unwrap());
        let id = DocumentId::new("file:///common/scripted_effects/worker.txt");
        host.open_document(
            id.clone(),
            1,
            "my_worker_effect = { add_prestige = 1 }\n".to_owned(),
            None,
        )
        .unwrap();
        let snapshot = host.snapshot();
        let ty = snapshot.ir().type_by_name("scripted_effect").unwrap();
        let facts = crate::ir::queries::SnapshotSymbolFacts {
            snapshot: &snapshot,
        };
        assert!(facts.has_definition(ty, "my_worker_effect"));
        let hir = snapshot.document(&id).unwrap().hir_handle().unwrap();
        std::sync::Arc::downgrade(&hir)
    };
    assert!(
        hir.upgrade().is_some(),
        "thread-local view still owns the HIR"
    );
    crate::release_worker_views();
    assert!(hir.upgrade().is_none());
}

#[test]
fn membership_caches_do_not_leak_across_hosts_with_equal_revisions() {
    // 两个 host 各自的 revision 计数独立, 恰好在相同 revision 上查询时,
    // thread-local 快路径必须按 host 身份区分, 否则第二个 host 会读到
    // 第一个 host 的成员视图, 把自己的定义误报为不存在。
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let make_host = |suffix: &str, definitions: &str| {
        let root = std::env::temp_dir().join(format!("ide-host-leak-{suffix}-{nonce}"));
        let effects = root.join("common/scripted_effects");
        std::fs::create_dir_all(&effects).expect("definitions directory");
        std::fs::write(effects.join("00_definitions.txt"), definitions).expect("definitions");
        let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&root),
        )]));
        host.refresh_source_roots().expect("scan definitions");
        host
    };

    // Host A: 在某个 revision 上做一次完整诊断, 填满成员快路径。
    let mut host_a = make_host("a", "stable = { add_stability = $AMT$ }\n");
    let id_a = DocumentId::new("file:///tmp/events/host-leak-a.txt");
    host_a
        .open_document(
            id_a.clone(),
            1,
            "country_event = { id = fixture.1 immediate = { stable = { AMT = 1 } } }\n".to_owned(),
            None,
        )
        .expect("open call a");
    let diagnostics_a = diagnostics(&host_a.snapshot(), &id_a);
    assert!(
        diagnostics_a
            .iter()
            .all(|diagnostic| diagnostic.code != DiagnosticCode::UnknownKey),
        "host_a baseline must be clean: {diagnostics_a:?}"
    );

    // Host B: 新 host, 其调用恰好落在与 host_a 相同的 revision 上。
    let mut host_b = make_host(
        "b",
        "guarded = { add_stability = $AMT$ [[EXTRA] add_manpower = $EXTRA$ ] }\n",
    );
    let id_b = DocumentId::new("file:///tmp/events/host-leak-b.txt");
    host_b
        .open_document(
            id_b.clone(),
            1,
            "country_event = { id = fixture.1 immediate = { guarded = { AMT = 1 EXTRA = 2 } } }\n"
                .to_owned(),
            None,
        )
        .expect("open call b");
    let snapshot_b = host_b.snapshot();
    assert!(
        (snapshot_b.host_identity(), snapshot_b.revision())
            != (
                host_a.snapshot().host_identity(),
                host_a.snapshot().revision()
            )
            || snapshot_b.host_identity() != host_a.snapshot().host_identity(),
        "the fixture must keep the two hosts distinguishable"
    );
    let diagnostics_b = diagnostics(&snapshot_b, &id_b);
    let unknown = diagnostics_b
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::UnknownKey)
        .collect::<Vec<_>>();
    assert!(
        unknown.is_empty(),
        "host_b's own definitions must resolve even when another host \
         reached the same revision first: {unknown:?}"
    );
}

#[test]
fn a_new_overlay_path_masks_cached_templates_from_a_lower_layer() {
    let root = temp_root("template-shadow");
    let project = root.join("project");
    let dependency = root.join("dependency");
    let relative = "common/scripted_effects/defs.txt";
    for dir in [&project, &dependency] {
        std::fs::create_dir_all(dir.join("common/scripted_effects")).unwrap();
    }
    std::fs::write(
        dependency.join(relative),
        "base_call = { add_prestige = $AMOUNT$ }",
    )
    .unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Dependency,
            AbsPath::normalize(&dependency),
        ),
        SourceRoot::new(
            SourceRootId::new(2),
            SourceRootKind::Project,
            AbsPath::normalize(&project),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let present = |snapshot: &AnalysisSnapshot| {
        crate::semantic::resolve_dynamic_definition(snapshot, "scripted_effect", "base_call")
            .is_some()
    };
    let previous = host.snapshot();
    assert!(present(&previous));
    let id = DocumentId::new("file:///project/common/scripted_effects/defs.txt");
    host.stage_open_document(
        id.clone(),
        1,
        String::new(),
        Some(AbsPath::normalize(&project.join(relative))),
    )
    .unwrap();
    let staged = host.snapshot();
    let fresh = staged.with_transient_document(staged.document(&id).unwrap().clone());
    assert!(!present(&fresh), "the empty overlay owns the logical path");
    assert_eq!(
        present(&staged),
        present(&fresh),
        "the old template cannot survive staging"
    );
    assert!(host.commit_prepared_document(staged.prepare_document(&id).unwrap()));
    assert!(!present(&host.snapshot()));
    host.close_document(&id).unwrap();
    assert!(present(&host.snapshot()));
    assert!(present(&previous));
    assert!(!present(&staged));
    let project_path = AbsPath::normalize(&project.join(relative));
    host.open_document(id.clone(), 2, String::new(), Some(project_path))
        .unwrap();
    assert!(!present(&host.snapshot()));
    host.close_document_with_lazy_restore(&id).unwrap();
    assert!(present(&host.snapshot()));

    let lower = DocumentId::new("file:///dependency/common/scripted_effects/unsaved.txt");
    let upper = DocumentId::new("file:///project/common/scripted_effects/unsaved.txt");
    let unsaved = "common/scripted_effects/unsaved.txt";
    host.open_document(
        lower,
        1,
        "live_only = { add_prestige = $AMOUNT$ }".to_owned(),
        Some(AbsPath::normalize(&dependency.join(unsaved))),
    )
    .unwrap();
    let live = |snapshot: &AnalysisSnapshot| {
        crate::semantic::resolve_dynamic_definition(snapshot, "scripted_effect", "live_only")
            .is_some()
    };
    assert!(live(&host.snapshot()));
    host.stage_open_document(
        upper.clone(),
        1,
        String::new(),
        Some(AbsPath::normalize(&project.join(unsaved))),
    )
    .unwrap();
    assert!(!live(&host.snapshot()));
    host.close_document(&upper).unwrap();
    assert!(live(&host.snapshot()));
    std::fs::remove_dir_all(root).unwrap();
}
