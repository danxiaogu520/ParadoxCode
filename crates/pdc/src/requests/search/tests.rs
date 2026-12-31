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
fn editor_rule_results_and_details_use_the_selected_language() {
    let mut host = first_party_host();
    let english = context(&host);
    host.set_ui_language(text::UiLanguage::Chinese);
    let chinese = context(&host);
    let search = |session: &SnapshotRequestContext, query: &str| {
        let page = session
            .editor_search(Some(
                &json!({"tab":"rules", "context":"effect", "query":query}),
            ))
            .unwrap();
        let rule = page["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|group| &group["versions"][0])
            .find(|item| item["name"] == "add_prestige")
            .unwrap();
        let detail = session
            .editor_search_detail(Some(&json!({
                "revision":page["revision"], "id":rule["id"]
            })))
            .unwrap();
        assert_eq!(detail["text"], rule["text"]);
        detail
    };
    let en = search(&english, "Adds prestige");
    let zh = search(&chinese, "增加当前作用域的威望");
    assert_eq!(en["id"], zh["id"]);
    assert!(en["text"].as_str().unwrap().starts_with("Adds prestige"));
    assert!(
        zh["text"]
            .as_str()
            .unwrap()
            .starts_with("增加当前作用域的威望")
    );
}

#[test]
fn definition_and_reference_pages_keep_global_counts_and_query_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("common/scripted_effects")).unwrap();
    std::fs::create_dir(root.join("events")).unwrap();
    let mut definitions = "paging_target = { add_prestige = 1 }\n".to_owned();
    for number in (0..60).rev() {
        definitions.push_str(&format!("paging_{number:02} = {{ add_prestige = 1 }}\n"));
    }
    std::fs::write(root.join("common/scripted_effects/paging.txt"), definitions).unwrap();
    for (file, count) in [("a", 112), ("b", 98), ("c", 5)] {
        let source = (0..count)
            .map(|n| {
                format!(
                    "country_event = {{ id = {file}.{n} immediate = {{ paging_target = yes }} }}\n"
                )
            })
            .collect::<String>();
        std::fs::write(root.join(format!("events/{file}.txt")), source).unwrap();
    }
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(root),
    )]));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let mut request = json!({"tab":"definitions","query":"PAGING_"});
    let first = adapter.editor_search(Some(&request)).unwrap();
    assert_eq!(first["totalGroups"], 61);
    assert_eq!(first["groups"][0]["versions"][0]["name"], "paging_00");
    assert_eq!(first["nextOffset"], 50);
    request["revision"] = first["revision"].clone();
    request["offset"] = first["nextOffset"].clone();
    request["snapshot"] = first["snapshot"].clone();
    let end = adapter.editor_search(Some(&request)).unwrap();
    assert!(end["nextOffset"].is_null());
    // Interleave a different query. A page can reuse only an exact filter
    // set, and eviction must not invalidate a still-current page token.
    let other = adapter
        .editor_search(Some(
            &json!({"tab":"definitions","query":"PAGING_","status":"overridden"}),
        ))
        .unwrap();
    assert_eq!(other["totalGroups"], 0);
    assert_eq!(adapter.editor_search(Some(&request)).unwrap(), end);
    let mut invalid = request.clone();
    invalid["offset"] = json!(usize::MAX);
    assert_eq!(
        adapter.editor_search(Some(&invalid)).unwrap_err().code,
        INVALID_PARAMS
    );
    let target = &end["groups"][10]["versions"][0];
    assert_eq!(target["name"], "paging_target");
    assert_eq!(target["location"]["expectedText"], "paging_target");
    request["query"] = json!("different");
    assert_eq!(
        adapter.editor_search(Some(&request)).unwrap_err().code,
        -32801
    );

    let mut request = json!({
        "revision":end["revision"], "id":target["id"], "name":target["name"], "kind":target["kind"]
    });
    let first = adapter.editor_search_references(Some(&request)).unwrap();
    assert_eq!(first["totalMatches"], 215);
    assert_eq!(first["totalGroups"], 3);
    assert_eq!(first["groups"][0]["matchCount"], 112);
    assert_eq!(
        first["groups"][0]["versions"].as_array().unwrap().len(),
        100
    );
    assert_eq!(first["nextOffset"], 2);
    request["offset"] = first["nextOffset"].clone();
    request["snapshot"] = first["snapshot"].clone();
    let end = adapter.editor_search_references(Some(&request)).unwrap();
    assert_eq!(end["groups"][0]["matchCount"], 5);
    assert_eq!(
        end["groups"][0]["versions"][0]["location"]["path"],
        "events/c.txt"
    );
    assert!(end["nextOffset"].is_null());
    request["corpusEpoch"] = json!(1);
    assert_eq!(
        adapter
            .editor_search_references(Some(&request))
            .unwrap_err()
            .code,
        -32801
    );
}

#[test]
fn text_pages_preserve_hit_order_counts_and_utf16_locations() {
    let (root, _) = temp_workspace_dir();
    let notes = root.join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    for name in ["a", "B", "c"] {
        std::fs::write(notes.join(format!("{name}.txt")), "🙂 needle\n".repeat(105)).unwrap();
    }
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let mut request = json!({"tab":"text", "query":"needle"});
    let first = adapter.editor_search(Some(&request)).unwrap();
    assert_eq!(first["totalGroups"], 3);
    assert_eq!(first["totalMatches"], 315);
    assert_eq!(first["nextOffset"], 2);
    for (index, name) in ["a", "B"].iter().enumerate() {
        let group = &first["groups"][index];
        assert_eq!(group["id"], format!("1:notes/{name}.txt"));
        assert_eq!(group["matchCount"], 105);
        let versions = group["versions"].as_array().unwrap();
        assert_eq!(versions.len(), 100);
        assert!(
            versions
                .windows(2)
                .all(|pair| pair[0]["id"].as_str() < pair[1]["id"].as_str())
        );
        for hit in versions {
            assert_eq!(hit["location"]["range"]["start"]["character"], 3);
            assert_eq!(hit["location"]["expectedText"], "needle");
        }
    }
    request["offset"] = first["nextOffset"].clone();
    request["revision"] = first["revision"].clone();
    request["snapshot"] = first["snapshot"].clone();
    let next = adapter.editor_search(Some(&request)).unwrap();
    assert_eq!(next["groups"][0]["id"], "1:notes/c.txt");
    assert!(next["nextOffset"].is_null());
    request["corpusEpoch"] = json!(1);
    assert_eq!(
        adapter.editor_search(Some(&request)).unwrap_err().code,
        -32801
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn editor_search_pages_keep_snapshot_and_source_filter_does_not_promote_old_versions() {
    let (root, _) = temp_workspace_dir();
    let mut roots = Vec::new();
    for (id, name, kind) in [
        (1, "dependency", SourceRootKind::Dependency),
        (2, "mod", SourceRootKind::Project),
    ] {
        let path = root.join(name);
        // A different ordinary file with a higher root order alone does
        // not guarantee the shared key wins the native value sort.
        let loc = path.join(if kind == SourceRootKind::Project {
            "localisation/replace"
        } else {
            "localisation"
        });
        std::fs::create_dir_all(&loc).unwrap();
        let mut source = format!("l_english:\nshared:0 \"{name} needle\"\n");
        for index in 0..63 {
            source.push_str(&format!("key_{index:03}:0 \"needle\"\n"));
        }
        std::fs::write(loc.join(format!("{name}_l_english.yml")), source).unwrap();
        roots.push(SourceRoot::new(
            SourceRootId::new(id),
            kind,
            AbsPath::normalize(&path),
        ));
    }
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let first = adapter
        .editor_search(Some(&json!({"tab":"localisation","query":"needle"})))
        .unwrap();
    let next=adapter.editor_search(Some(&json!({"tab":"localisation","query":"needle","offset":first["nextOffset"],"revision":first["revision"],"snapshot":first["snapshot"]}))).unwrap();
    assert_eq!(next["loaded"], 64);
    assert!(next["nextOffset"].is_null());
    let first_ids = first["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["id"].as_str().unwrap())
        .collect::<HashSet<_>>();
    assert!(
        next["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|group| !first_ids.contains(group["id"].as_str().unwrap()))
    );
    let old = adapter
        .editor_search(Some(
            &json!({"tab":"localisation","query":"dependency","roots":[1]}),
        ))
        .unwrap();
    assert_eq!(old["totalMatches"], 1);
    assert_eq!(old["groups"][0]["versions"][0]["active"], false);
    let active = adapter
        .editor_search(Some(
            &json!({"tab":"localisation","query":"needle","roots":[1],"status":"active"}),
        ))
        .unwrap();
    assert_eq!(
        active["totalMatches"], 0,
        "hiding the Mod cannot promote dependency translations"
    );
    let overridden = adapter
        .editor_search(Some(
            &json!({"tab":"localisation","query":"needle","roots":[1],"status":"overridden"}),
        ))
        .unwrap();
    assert_eq!(overridden["totalMatches"], 64);
    let absent_language = adapter
        .editor_search(Some(
            &json!({"tab":"localisation","query":"needle","language":"french"}),
        ))
        .unwrap();
    assert_eq!(
        absent_language["totalMatches"], 0,
        "a missing selected language cannot match English fallback text"
    );
    let wrong=adapter.editor_search(Some(&json!({"tab":"localisation","query":"needle","offset":50,"revision":first["revision"],"snapshot":"unrelated query"})));
    assert!(wrong.is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn editor_search_reference_view_does_not_attribute_active_uses_to_old_definition() {
    let (root, _) = temp_workspace_dir();
    let mut roots = Vec::new();
    for (id, name, kind) in [
        (1, "dependency", SourceRootKind::Dependency),
        (2, "mod", SourceRootKind::Project),
    ] {
        let path = root.join(name);
        std::fs::create_dir_all(path.join("common/scripted_effects")).unwrap();
        std::fs::write(
            path.join(format!("common/scripted_effects/{name}.txt")),
            "search_effect = { add_prestige = 1 }\n",
        )
        .unwrap();
        roots.push(SourceRoot::new(
            SourceRootId::new(id),
            kind,
            AbsPath::normalize(&path),
        ));
    }
    std::fs::create_dir_all(root.join("mod/events")).unwrap();
    std::fs::write(
        root.join("mod/events/uses.txt"),
        "country_event = { id = search.1 immediate = { search_effect = yes } }\n# search_effect\n",
    )
    .unwrap();
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let result = adapter
        .editor_search(Some(&json!({"tab":"definitions","query":"search_effect"})))
        .unwrap();
    let versions = result["groups"][0]["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2);
    for entry in versions {
        let status = if entry["active"] == true {
            "active"
        } else {
            "overridden"
        };
        let filter = json!({"tab":"definitions", "query":"search_EFFECT", "roots":[entry["rootId"]], "kind":entry["kind"], "status":status});
        for _ in 0..2 {
            let current = adapter.editor_search(Some(&filter)).unwrap();
            assert_eq!(current["totalGroups"], 1);
            assert_eq!(current["totalMatches"], 1);
            assert_eq!(&current["groups"][0]["versions"][0], entry);
        }
        let wrong_kind =
            json!({"tab":"definitions", "query":"search_effect", "kind":"unknown_kind"});
        assert_eq!(
            adapter.editor_search(Some(&wrong_kind)).unwrap()["totalGroups"],
            0
        );
        let references=adapter.editor_search_references(Some(&json!({"id":entry["id"],"name":entry["name"],"kind":entry["kind"],"revision":result["revision"]}))).unwrap();
        assert_eq!(
            references["totalMatches"],
            if entry["active"] == true { 1 } else { 0 }
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn editor_search_cache_values_keep_exact_ranges_and_offline_coverage_is_explicit() {
    let (root, _) = temp_workspace_dir();
    let source = root.join("game");
    std::fs::create_dir_all(source.join("localisation")).unwrap();
    let path = source.join("localisation/cached_l_english.yml");
    std::fs::write(
        &path,
        format!("l_english:\nkey:0 \"{} needle\"\n", "a".repeat(1500)),
    )
    .unwrap();
    let mut builder = first_party_host();
    builder.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&source),
    )]));
    builder.refresh_source_roots().unwrap();
    let cache_path = root.join("cache.pdcindex");
    engine::IndexCache::from_snapshot(&builder.snapshot())
        .unwrap()
        .save(&cache_path)
        .unwrap();
    let mut host = first_party_host();
    host.install_index_cache(engine::IndexCache::load(&cache_path).unwrap())
        .unwrap();
    assert!(
        host.snapshot()
            .source_files()
            .keys()
            .all(|id| host.snapshot().source_text(*id).is_none())
    );
    let result = context(&host)
        .editor_search(Some(&json!({"tab":"localisation","query":"needle"})))
        .unwrap();
    let entry = &result["groups"][0]["versions"][0];
    assert_eq!(entry["location"]["range"]["start"]["line"], 1);
    assert!(
        entry["location"]["range"]["start"]["character"]
            .as_u64()
            .unwrap()
            > 1500
    );
    assert_eq!(entry["location"]["expectedText"], "needle");
    let revision = host.snapshot().revision();
    std::fs::write(&path, "l_english:\nkey:0 \"updated needle\"\n").unwrap();
    let changed = context(&host)
        .editor_search(Some(
            &json!({"tab":"localisation","query":"updated","corpusEpoch":1}),
        ))
        .unwrap();
    assert_eq!(changed["totalMatches"], 1);
    assert_eq!(host.snapshot().revision(), revision);
    std::fs::remove_dir_all(&source).unwrap();
    let mut offline = first_party_host();
    offline
        .install_index_cache(engine::IndexCache::load(&cache_path).unwrap())
        .unwrap();
    let result = context(&offline)
        .editor_search(Some(&json!({"tab":"localisation","query":"needle"})))
        .unwrap();
    assert_eq!(result["totalMatches"], 0);
    assert!(!result["limitations"].as_array().unwrap().is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn editor_search_output_budgets_keep_confirmed_counts_and_reject_invalid_offsets() {
    let groups = vec![(
        "large-file".to_owned(),
        (0..350).map(|id| json!({"id":id})).collect(),
    )];
    let mut limitations = Vec::new();
    let page = search_page(text::UiLanguage::Chinese, groups, 0, &mut limitations).unwrap();
    assert_eq!(page[0]["matchCount"], 350);
    assert_eq!(page[0]["versions"].as_array().unwrap().len(), 100);
    assert!(limitations[0].contains("350 个确认匹配项"));
    assert!(
        search_page(
            text::UiLanguage::English,
            Vec::new(),
            usize::MAX,
            &mut Vec::new()
        )
        .is_err()
    );
}

#[test]
fn localisation_pages_preserve_the_total_entry_budget_with_many_versions() {
    let (root, _) = temp_workspace_dir();
    std::fs::create_dir_all(root.join("localisation")).unwrap();
    let mut source = String::from("l_english:\n");
    for group in 0..9 {
        for version in 0..30 {
            source.push_str(&format!("key_{group}:0 \"needle {version}\"\n"));
        }
    }
    std::fs::write(root.join("localisation/owned.yml"), source).unwrap();
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let first = adapter
        .editor_search(Some(&json!({"tab":"localisation","query":"needle"})))
        .unwrap();
    assert_eq!(first["totalGroups"], 9);
    assert_eq!(first["totalMatches"], 270);
    assert_eq!(first["groups"].as_array().unwrap().len(), 6);
    assert_eq!(first["nextOffset"], 6);
    let second = adapter
        .editor_search(Some(&json!({"tab":"localisation","query":"needle",
            "offset":6,"revision":first["revision"],"snapshot":first["snapshot"]})))
        .unwrap();
    assert_eq!(second["loaded"], 9);
    assert!(second["nextOffset"].is_null());
    assert_eq!(second["groups"].as_array().unwrap().len(), 3);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn editor_search_inline_buffer_transport_preserves_snapshot_and_document_identity() {
    let (root, _) = temp_workspace_dir();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    let path = root.join("notes/readme.md");
    std::fs::write(&path, "disk text").unwrap();
    let uri = crate::tests::file_uri_string(&path);
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let query = json!({"tab":"text","query":"needle","buffers":[{"uri":uri,"version":4,"text":"unsaved needle"}]});
    let result = adapter.editor_search(Some(&query)).unwrap();
    assert_eq!(result["totalMatches"], 1);
    assert_eq!(result["groups"][0]["versions"][0]["version"], 4);
    assert_eq!(result["groups"][0]["versions"][0]["location"]["uri"], uri);
    let mut wrong = query.clone();
    wrong["offset"] = json!(1);
    wrong["revision"] = result["revision"].clone();
    wrong["snapshot"] = result["snapshot"].clone();
    wrong["corpusEpoch"] = json!(1);
    assert!(adapter.editor_search(Some(&wrong)).is_err());
    let mut invalid = query.clone();
    invalid["buffers"][0]["uri"] = json!("https://example.invalid/buffer");
    assert!(adapter.editor_search(Some(&invalid)).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "disk text");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn localisation_addresses_match_display_order_and_reject_altered_ids() {
    let temporary = tempfile::tempdir().unwrap();
    let mut roots = Vec::new();
    for id in [0, 23] {
        let root = temporary.path().join(id.to_string());
        std::fs::create_dir_all(root.join("localisation")).unwrap();
        let path = root.join("localisation/common_l_english.yml");
        std::fs::write(
            &path,
            format!(
                "l_english:\n Aa:0 \"{id} 中\"\n aa:0 \"{id} lower\"\n Aa:0 \"{id} duplicate\"\n\
             l_french:\n Aa:0 \"{id} français\"\n ZZ:0 \"end\"\n",
            ),
        )
        .unwrap();
        roots.push(SourceRoot::new(
            SourceRootId::new(id),
            if id == 0 {
                SourceRootKind::Vanilla
            } else {
                SourceRootKind::Project
            },
            AbsPath::normalize(&root),
        ));
    }
    let mut host = first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(roots));
    host.refresh_source_roots().unwrap();
    let adapter = context(&host);
    let token = CancellationToken::new();
    let data = editor_localisations_with_epoch(&adapter.snapshot, 0, &token).unwrap();
    assert_eq!(data.entries.len(), 10);
    for entry in &data.entries {
        let id = localisation_id(entry);
        let found = localisation_for_id(&data, &id, Some(entry.key()), &token)
            .unwrap()
            .unwrap();
        assert!(std::ptr::eq(found, entry));
        assert!(
            localisation_for_id(&data, &id, Some("wrong"), &token)
                .unwrap()
                .is_none()
        );
        let mut params = json!({"id":id, "revision":adapter.snapshot.revision(),"corpusGeneration":data.generation});
        assert_eq!(
            adapter.editor_search_detail(Some(&params)).unwrap()["text"],
            entry.value()
        );
        params["corpusGeneration"] = json!(data.generation + 1);
        assert_eq!(
            adapter
                .editor_search_detail(Some(&params))
                .unwrap_err()
                .code,
            -32801
        );
        for invalid in [
            id.replacen("loc:", "loc:0", 1),
            format!("{id}:"),
            id.replace("common_l_", "other_l_"),
            "loc:0:bad".to_owned(),
        ] {
            assert!(
                localisation_for_id(&data, &invalid, None, &token)
                    .unwrap()
                    .is_none(),
                "{invalid}"
            );
        }
    }
    let id = localisation_id(&data.entries[0]);
    token.cancel();
    assert!(localisation_for_id(&data, &id, None, &token).is_err());
}
