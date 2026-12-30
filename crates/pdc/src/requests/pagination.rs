use super::*;
use crate::tests::{first_party_host, temp_workspace_dir};
use engine::{SourceRoot, SourceRootId, WorkspaceChange};
use text::AbsPath;

fn context(host: &engine::AnalysisHost) -> SnapshotRequestContext {
    SnapshotRequestContext::new(
        host.snapshot(),
        CancellationToken::new(),
        Default::default(),
        Arc::new(HashSet::new()),
        Arc::new(BTreeMap::new()),
        Arc::new(GlobIncludePatterns::default()),
        Arc::new(SemanticTokensCache::default()),
    )
}

#[test]
fn named_queries_page_without_repeating_winners_and_reject_stale_revisions() {
    let (root, _) = temp_workspace_dir();
    for directory in [
        "common/scripted_effects",
        "events",
        "localisation",
        "common/custom_gui",
    ] {
        std::fs::create_dir_all(root.join(directory)).unwrap();
    }
    let definitions = (0..55)
        .map(|n| format!("query_page_effect_{n} = {{ add_prestige = 1 }}\n"))
        .collect::<String>();
    std::fs::write(root.join("common/scripted_effects/pages.txt"), definitions).unwrap();
    let localisation = format!(
        "\u{feff}l_english:\n{}",
        (0..55)
            .map(|n| format!(" query_page_{n}:0 \"Page {n}\"\n"))
            .collect::<String>()
    );
    std::fs::write(root.join("localisation/pages_l_english.yml"), localisation).unwrap();
    std::fs::write(root.join("common/custom_gui/empty.txt"), "").unwrap();
    std::fs::write(root.join("events/outside_profile.md"), "Notes").unwrap();
    std::fs::write(
        root.join("events/caller.txt"),
        format!(
            "country_event = {{ id = query_page.1 hidden = yes immediate = {{ {} }} }}",
            "query_page_effect_0 = yes ".repeat(60)
        ),
    )
    .unwrap();
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let query = context(&host);
    let revision = query.snapshot.revision();
    for (method, base, array, expected) in [
        (
            "pdc/symbolSearch",
            json!({"query":"query_page_effect","limit":17}),
            "symbols",
            55,
        ),
        (
            "pdc/localisationSearch",
            json!({"key":"query_page_","keyMatch":"prefix","limit":17}),
            "hits",
            55,
        ),
        (
            "pdc/symbolReferences",
            json!({"name":"query_page_effect_0","kind":"scripted_effect","limit":17}),
            "references",
            61,
        ),
    ] {
        let mut params = base;
        let mut found = Vec::new();
        loop {
            let page = query.dispatch(method, Some(&params)).unwrap();
            found.extend(page[array].as_array().unwrap().iter().cloned());
            let Some(next) = page["nextOffset"].as_u64() else {
                break;
            };
            params["offset"] = json!(next);
            params["revision"] = json!(revision);
        }
        assert_eq!(found.len(), expected, "{method}");
        let unique = found
            .iter()
            .map(Value::to_string)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), expected, "{method}");
        params["offset"] = json!(1);
        params["revision"] = json!(revision + 1);
        assert_eq!(
            query.dispatch(method, Some(&params)).unwrap_err().code,
            -32801
        );
    }
    let first = query
        .dispatch(
            "pdc/ruleSearch",
            Some(&json!({"context":"effect","key":"add_prestige","limit":1})),
        )
        .unwrap();
    let next = first["nextOffset"]
        .as_u64()
        .expect("multiple applicable rules");
    let second = query.dispatch("pdc/ruleSearch", Some(&json!({"context":"effect","key":"add_prestige","limit":1,"offset":next,"revision":revision}))).unwrap();
    assert_ne!(first["rules"][0]["id"], second["rules"][0]["id"]);
    let summary = query.dispatch("pdc/workspaceSummary", None).unwrap();
    assert_eq!(summary["roots"][0]["id"], 1);
    assert_eq!(summary["scan"]["rootIds"], json!([1]));
    assert!(
        summary["scan"]["excludedEntries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| std::path::Path::new(item["path"].as_str().unwrap())
                .ends_with(std::path::Path::new("events").join("outside_profile.md")))
    );
    let files = query.dispatch("pdc/workspaceFiles", None).unwrap();
    assert!(
        files["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["logicalPath"] == "common/custom_gui/empty.txt")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn workspace_file_inventory_preserves_layer_order_and_overlay_ownership() {
    let (root, _) = temp_workspace_dir();
    let mut host = first_party_host();
    let mut roots = Vec::new();
    for (id, kind) in [
        (2, SourceRootKind::Project),
        (1, SourceRootKind::Dependency),
    ] {
        let path = root.join(id.to_string());
        std::fs::create_dir_all(path.join("events")).unwrap();
        std::fs::write(
            path.join("events/overlap #中.txt"),
            format!("country_event = {{ id = variant.{id} }}"),
        )
        .unwrap();
        roots.push(SourceRoot::new(
            SourceRootId::new(id),
            kind,
            AbsPath::normalize(&path),
        ));
    }
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.refresh_source_roots().unwrap();
    let assert_inventory = |query: &SnapshotRequestContext, effective: bool| {
        let method = "pdc/workspaceFiles";
        let result = query.dispatch(method, None).unwrap();
        let bytes = query.dispatch_encoded(method, None, &json!(123)).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["result"],
            result
        );
        let files = result["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        for (index, row) in files.iter().enumerate() {
            assert_eq!(row["rootId"], index + 1);
            assert_eq!(row["active"], effective && index == 1);
            assert_eq!(row["logicalPath"], "events/overlap #中.txt");
            assert!(row["uri"].as_str().unwrap().contains("%20%23%E4%B8%AD"));
            assert!(row.get("text").is_none());
        }
    };
    let before = context(&host);
    assert_inventory(&before, true);
    let path = AbsPath::normalize(&root.join("2/events/overlap #中.txt"));
    let id = DocumentId::new(FileUri::from_path(&path).unwrap().into_string());
    host.open_document(
        id.clone(),
        1,
        "country_event = { id = overlay.1 }".into(),
        Some(path),
    )
    .unwrap();
    let overlay = context(&host);
    assert_inventory(&overlay, false);
    assert_inventory(&before, true);
    host.close_document(&id).unwrap();
    assert_inventory(&context(&host), true);
    assert_inventory(&overlay, false);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn typed_diagnostic_pages_keep_suppression_ranges_and_truncation() {
    let (root, _) = temp_workspace_dir();
    let mut host = first_party_host();
    std::fs::create_dir(root.join("events")).unwrap();
    let path = "events/overflow.txt";
    let body = (0..1008)
        .map(|n| {
            let comment = if n == 0 {
                " # CwTools-Ignore invalidvalue"
            } else {
                ""
            };
            format!(
                "country_event = {{ id = problem.{n} trigger = {{ always = maybe }} }}{comment}\r\n"
            )
        })
        .collect::<String>();
    std::fs::write(root.join(path), &body).unwrap();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let mut query = context(&host);
    // Keep the missing event fields out of the cap so we can check that
    // inline suppression happens before the remaining values are truncated.
    query.ignored_diagnostic_codes = Arc::new(HashSet::from(["Cardinality".to_owned()]));
    for (method, params, pointer) in [
        (
            "pdc/workspaceDiagnostics",
            json!({"limit":1}),
            "/items/0/diagnostics",
        ),
        (
            "pdc/textDiagnostics",
            json!({"files":[{"path":path,"text":body}]}),
            "/0/diagnostics",
        ),
    ] {
        let result = query.dispatch(method, Some(&params)).unwrap();
        let encoded = query
            .dispatch_encoded(method, Some(&params), &json!("诊断"))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&encoded).unwrap()["result"],
            result
        );
        let diagnostics = result.pointer(pointer).unwrap().as_array().unwrap();
        assert_eq!(diagnostics.len(), crate::MAX_PUBLISHED_DIAGNOSTICS);
        assert_eq!(diagnostics[0]["code"], "InvalidValue");
        assert_eq!(diagnostics[0]["range"]["start"]["line"], 2);
        assert_eq!(diagnostics.last().unwrap()["code"], "DiagnosticsTruncated");
        assert_eq!(
            diagnostics.last().unwrap()["range"],
            diagnostics[diagnostics.len() - 2]["range"]
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn workspace_diagnostic_pages_reuse_order_and_keep_duplicate_paths() {
    let (root, _) = temp_workspace_dir();
    let mut host = first_party_host();
    let mut roots = Vec::new();
    for (id, kind) in [
        (3, SourceRootKind::Project),
        (2, SourceRootKind::Dependency),
        (1, SourceRootKind::Project),
    ] {
        let path = root.join(id.to_string());
        std::fs::create_dir_all(path.join("events")).unwrap();
        for n in 0..24 {
            std::fs::write(path.join(format!("events/path_{n:02}.txt")), "# empty\n").unwrap();
        }
        roots.push(SourceRoot::new(
            SourceRootId::new(id),
            kind,
            AbsPath::normalize(&path),
        ));
    }
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.refresh_source_roots().unwrap();
    let method = "pdc/workspaceDiagnostics";
    let old = context(&host);
    let sparse = json!({"parser":"script","files":[" events/path_18.txt ", "events/path_01.txt","events/path_18.txt",""], "limit":2,"offset":1});
    let page = old.dispatch(method, Some(&sparse)).unwrap();
    assert_eq!(page["total"], 4);
    assert_eq!(page["nextOffset"], 3);
    for (index, suffix) in ["3/events/path_01.txt", "1/events/path_18.txt"]
        .into_iter()
        .enumerate()
    {
        assert!(
            page["items"][index]["uri"]
                .as_str()
                .unwrap()
                .ends_with(suffix),
            "{page:?}"
        );
    }
    let mut dense = sparse.clone();
    dense["files"]
        .as_array_mut()
        .unwrap()
        .extend((0..6).map(|i| json!(format!("absent_{i}"))));
    assert_eq!(old.dispatch(method, Some(&dense)).unwrap(), page);
    let beyond = json!({"offset":usize::MAX, "limit":4});
    let last = old.dispatch(method, Some(&beyond)).unwrap();
    assert_eq!(last["total"], 48);
    assert!(last["nextOffset"].is_null());
    assert_eq!(last["items"], json!([]));
    std::fs::remove_file(root.join("1/events/path_18.txt")).unwrap();
    host.refresh_source_roots().unwrap();
    let fresh = context(&host).dispatch(method, Some(&sparse)).unwrap();
    assert_eq!(fresh["total"], 3);
    assert!(fresh["nextOffset"].is_null());
    assert_eq!(old.dispatch(method, Some(&sparse)).unwrap(), page);
    old.cancellation.cancel();
    assert!(old.dispatch(method, Some(&sparse)).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn rendered_workspace_diagnostics_follow_filters_textures_and_revisions() {
    let (root, _) = temp_workspace_dir();
    let sprite = root.join("interface/test.gfx");
    let texture = root.join("gfx/interface/health.dds");
    std::fs::create_dir_all(sprite.parent().unwrap()).unwrap();
    std::fs::create_dir_all(texture.parent().unwrap()).unwrap();
    std::fs::write(&texture, b"").unwrap();
    std::fs::write(&sprite,
        r#"spriteTypes = { spriteType = { name = "GFX_health" texturefile = "gfx/interface/health.dds" } }"#,
    ).unwrap();
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let read = |query: &SnapshotRequestContext| {
        let method = "pdc/workspaceDiagnostics";
        let params = json!({"files":["interface/test.gfx"]});
        let inline = query.dispatch(method, Some(&params)).unwrap();
        let bytes = query
            .dispatch_encoded(method, Some(&params), &json!(71))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["result"],
            inline
        );
        inline["items"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .clone()
    };
    let original = context(&host);
    assert!(read(&original).is_empty());
    std::fs::remove_file(&texture).unwrap();
    host.invalidate_texture_catalog();
    let mut latest = context(&host);
    assert_eq!(original.snapshot.revision(), latest.snapshot.revision());
    let missing = read(&latest);
    let code = "UnknownTexturePath";
    assert!(missing.iter().any(|d| d["code"] == code), "{missing:?}");
    assert!(read(&original).is_empty());
    assert_eq!(read(&latest), missing);
    latest.diagnostic_severity_overrides = Arc::new(BTreeMap::from([(
        code.to_owned(),
        Some(ide::Severity::Hint),
    )]));
    assert!(
        read(&latest)
            .iter()
            .any(|d| d["code"] == code && d["severity"] == 4)
    );
    latest.ignored_diagnostic_codes = Arc::new(HashSet::from([code.to_owned()]));
    assert!(read(&latest).is_empty());
    assert_eq!(read(&context(&host)), missing);
    std::fs::write(&sprite, "# no texture declarations").unwrap();
    host.refresh_source_roots().unwrap();
    assert!(read(&context(&host)).is_empty());
    latest.ignored_diagnostic_codes = Arc::default();
    assert!(read(&latest).iter().any(|d| d["code"] == code));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parallel_diagnostic_pages_keep_partial_hits_and_file_order() {
    let (root, _) = temp_workspace_dir();
    let events = root.join("events");
    std::fs::create_dir_all(&events).unwrap();
    for i in 0..6 {
        let mut body =
            format!("country_event = {{ id = test.{i} trigger = {{ always = invalid_{i} }} }}\n");
        body.push_str(&"# comment\n".repeat(1400 + i * 500));
        std::fs::write(events.join(format!("file_{i}.txt")), body).unwrap();
    }
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let query = context(&host);
    let read = |params| {
        query
            .dispatch("pdc/workspaceDiagnostics", Some(&params))
            .unwrap()
    };
    let before = read(json!({"files":["events/file_1.txt","events/file_4.txt"]}));
    let page = read(json!({"limit":6}));
    assert_eq!(page["total"], 6);
    assert_eq!(before["items"][0], page["items"][1]);
    assert_eq!(before["items"][1], page["items"][4]);
    for i in 0..6 {
        let item = &page["items"][i];
        assert_eq!(item["logicalPath"], format!("events/file_{i}.txt"));
        assert!(!item["diagnostics"].as_array().unwrap().is_empty());
        assert_eq!(read(json!({"offset":i, "limit":1}))["items"][0], *item);
    }
    assert_eq!(read(json!({"limit":6})), page);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn text_diagnostic_batches_only_reuse_identical_active_disk_text() {
    let (root, _) = temp_workspace_dir();
    let mut host = first_party_host();
    let script = "events/input.txt";
    let loc = "localisation/input_l_english.yml";
    let body = "country_event = { id = e.1 trigger = { always = maybe } }\n";
    let changed = body.replace("maybe", "yes  ");
    let localisation = "l_english:\n key:0 \"[Root.GetMissingName]\"\n";
    assert_eq!(body.len(), changed.len());
    for (path, source) in [(script, body), (loc, localisation)] {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), source).unwrap();
    }
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let inputs = [
        (script, body),
        (script, &changed),
        ("events/unindexed.txt", &changed),
        (loc, localisation),
        (script, body),
    ];
    let run = |query: &SnapshotRequestContext| {
        let files = inputs
            .iter()
            .map(|(path, text)| json!({"path":path,"text":text}))
            .collect::<Vec<_>>();
        let params = json!({"files":files});
        let expected = inputs
            .iter()
            .map(|(path, text)| {
                let values = ide::text_diagnostics_with_cancellation(
                    &query.snapshot,
                    &LogicalPath::parse(path).unwrap(),
                    text,
                    &query.cancellation,
                )
                .unwrap();
                json!({"path":path,"diagnostics":query.diagnostics_for_text(values,text)})
            })
            .collect::<Vec<_>>();
        let inline = query
            .dispatch("pdc/textDiagnostics", Some(&params))
            .unwrap();
        assert_eq!(inline, Value::Array(expected));
        assert_ne!(inline[0]["diagnostics"], inline[1]["diagnostics"]);
        let encoded = query
            .dispatch_encoded("pdc/textDiagnostics", Some(&params), &json!(91))
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&encoded).unwrap()["result"],
            inline
        );
    };
    let disk = context(&host);
    let path = LogicalPath::parse(script).unwrap();
    assert!(disk.matching_diagnostic_source(&path, body).is_some());
    assert!(disk.matching_diagnostic_source(&path, &changed).is_none());
    assert!(
        disk.matching_diagnostic_source(&LogicalPath::parse(loc).unwrap(), localisation)
            .is_some()
    );
    run(&disk);
    host.open_document(
        DocumentId::new("file:///overlay/input.txt"),
        1,
        changed.clone(),
        Some(AbsPath::normalize(&root.join(script))),
    )
    .unwrap();
    let edited = context(&host);
    assert!(edited.matching_diagnostic_source(&path, body).is_none());
    assert!(edited.matching_diagnostic_source(&path, &changed).is_none());
    run(&edited);
    run(&disk);
    std::fs::remove_dir_all(root).unwrap();
}
