use super::*;

#[test]
fn workspace_member_index_tracks_overlay_open_and_close() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-member-overlay-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("scripted effects directory");
    let source = definitions.join("effects.txt");
    std::fs::write(&source, "disk_effect = { }\n").expect("disk definition");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan scripted effects");
    assert_eq!(
        crate::semantic::effective_workspace_member_names(&host.snapshot(), "scripted_effect"),
        ["disk_effect"]
    );

    let id = DocumentId::new("file:///tmp/scripted-effects-overlay.txt");
    host.open_document(
        id.clone(),
        1,
        "overlay_effect = { }\n".to_owned(),
        Some(AbsPath::normalize(&source)),
    )
    .expect("open scripted-effect overlay");
    assert_eq!(
        crate::semantic::effective_workspace_member_names(&host.snapshot(), "scripted_effect"),
        ["overlay_effect"]
    );

    let names = crate::semantic::workspace_member_names_cached(&host.snapshot(), "scripted_effect");
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            "overlay_effect = { add_prestige = 2 }\n",
        )],
    )
    .expect("edit body");
    assert!(
        std::sync::Arc::ptr_eq(
            &names,
            &crate::semantic::workspace_member_names_cached(&host.snapshot(), "scripted_effect")
        ),
        "a body edit preserves namespace membership"
    );
    let old = host.snapshot();
    host.apply_document_changes(
        &id,
        3,
        &[engine::TextChange::full("renamed_effect = { }\n")],
    )
    .expect("rename definition");
    assert_eq!(
        &*crate::semantic::workspace_member_names_cached(&host.snapshot(), "scripted_effect"),
        &["renamed_effect"]
    );
    assert_eq!(
        &*crate::semantic::workspace_member_names_cached(&old, "scripted_effect"),
        &["overlay_effect"],
        "an older worker retains its own namespace inputs"
    );

    host.close_document(&id)
        .expect("close scripted-effect overlay");
    assert_eq!(
        crate::semantic::effective_workspace_member_names(&host.snapshot(), "scripted_effect"),
        ["disk_effect"],
        "closing the overlay must restore the disk-derived member index"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn leaf_value_container_completion_offers_typed_workspace_members() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-mission-complete-{nonce}"));
    fs::create_dir_all(root.join("missions")).expect("mission directory");
    let path = root.join("missions/test.txt");
    let text = concat!(
        "test_series = { slot = 1 generic = no ai = yes has_country_shield = no\n",
        "  mission_a = { icon = mission_unknown position = 1 }\n",
        "  mission_b = { icon = mission_unknown position = 2 required_missions = { } }\n",
        "}\n",
    );
    fs::write(&path, text).expect("write mission document");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("index mission document");
    let id = DocumentId::new("file:///tmp/missions/test.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path.clone())),
    )
    .expect("open");
    let snapshot = host.snapshot();
    let position = u32::try_from(
        text.find("required_missions = { }")
            .expect("required_missions block")
            + "required_missions = {".len()
            + 1,
    )
    .expect("position");
    let result = complete(&snapshot, &id, position);
    assert!(
        result.items.iter().any(|item| item.label == "mission_a"),
        "a leaf-value container must complete workspace members: {:?}",
        result
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
    assert!(result.items.iter().any(|item| item.label == "mission_b"));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn leaf_value_clause_bare_value_completion_offers_typed_workspace_members() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-mission-bare-{nonce}"));
    fs::create_dir_all(root.join("missions")).expect("mission directory");
    let path = root.join("missions/test.txt");
    let text = concat!(
        "test_series = { slot = 1 generic = no ai = yes has_country_shield = no\n",
        "  mission_a = { icon = mission_unknown position = 1 }\n",
        "  mission_b = { icon = mission_unknown position = 2 required_missions = \n",
        "  }\n",
        "}\n",
    );
    fs::write(&path, text).expect("write mission document");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("index mission document");
    let id = DocumentId::new("file:///tmp/missions/test.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&path.clone())),
    )
    .expect("open");
    let snapshot = host.snapshot();
    let position = u32::try_from(
        text.find("required_missions = ")
            .expect("required_missions value")
            + "required_missions = ".len(),
    )
    .expect("position");
    let result = complete(&snapshot, &id, position);
    assert!(
        result.items.iter().any(|item| item.label == "mission_a"),
        "a value_clause bare value must complete workspace members: {:?}",
        result.items
    );
    assert!(result.items.iter().any(|item| item.label == "mission_b"));
    {
        assert!(
            result
                .items
                .iter()
                .any(|item| item.label == "mission_a" && item.insert_text == "{ mission_a }")
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn template_modifier_rules_complete_workspace_member_spellings() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-template-completion-{nonce}"));
    let estates = root.join("common/estates");
    let mechanics = root.join("common/government_mechanics");
    let factions = root.join("common/factions");
    std::fs::create_dir_all(&estates).expect("estates directory");
    std::fs::create_dir_all(&mechanics).expect("mechanics directory");
    std::fs::create_dir_all(&factions).expect("factions directory");
    std::fs::write(
        estates.join("00_test.txt"),
        "estate_my_guild = { icon = 1 }
",
    )
    .expect("estate source");
    std::fs::write(
        mechanics.join("00_test.txt"),
        "guild_mechanic = { powers = { guild_power = { max = 100 } } }
",
    )
    .expect("mechanic source");
    std::fs::write(
        factions.join("00_test.txt"),
        "my_guild_faction = { icon = 1 }
",
    )
    .expect("faction source");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots()
        .expect("scan estates and mechanic powers");

    let probe = DocumentId::new("file:///tmp/common/church_aspects/probe-completion.txt");
    let probe_text = "guild_aspect = { cost = 1 modifier = { globa";
    host.open_document(probe.clone(), 1, probe_text.to_owned(), None)
        .expect("open probe site");
    let probe_result = complete(
        &host.snapshot(),
        &probe,
        u32::try_from(probe_text.find("globa").expect("probe key") + 1).expect("position"),
    );
    let probe_offered: Vec<&str> = probe_result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert!(
        !probe_offered.is_empty(),
        "exact-key modifier completion must work here; offered: {probe_offered:?}"
    );

    let id = DocumentId::new("file:///tmp/common/church_aspects/guild-completion.txt");
    let text = "guild_aspect = { cost = 1 modifier = { my_guild_";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open aspect completion site");
    let snapshot = host.snapshot();
    let result = complete(
        &snapshot,
        &id,
        u32::try_from(text.find("my_guild_").expect("guild key") + 1).expect("position"),
    );
    let offered: Vec<&str> = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    for expected in [
        "my_guild_loyalty_modifier",
        "my_guild_influence_modifier",
        "my_guild_privilege_slots",
    ] {
        assert!(
            offered.contains(&expected),
            "expected template spelling {expected}; offered: {offered:?}"
        );
    }
    assert!(
        !offered.contains(&"my_guild_loyalty_equilibrium"),
        "per-estate loyalty equilibrium is spelled <estate>_loyalty_modifier; \
         offered: {offered:?}"
    );
    assert!(
        result
            .items
            .iter()
            .all(|item| { !item.label.contains('<') && !item.label.contains('>') }),
        "placeholder literals must never be offered: {offered:?}"
    );

    let power_id = DocumentId::new("file:///tmp/common/church_aspects/power-completion.txt");
    let text = "guild_aspect = { cost = 1 modifier = { monthly_";
    host.open_document(power_id.clone(), 1, text.to_owned(), None)
        .expect("open power completion site");
    let snapshot = host.snapshot();
    let result = complete(
        &snapshot,
        &power_id,
        u32::try_from(text.find("monthly_").expect("power key") + 1).expect("position"),
    );
    let offered: Vec<&str> = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert!(
        offered.contains(&"monthly_guild_power"),
        "expected workspace power spelling; offered: {offered:?}"
    );

    let faction_id = DocumentId::new("file:///tmp/common/church_aspects/faction-completion.txt");
    let text = "guild_aspect = { cost = 1 modifier = { my_guild_faction_";
    host.open_document(faction_id.clone(), 1, text.to_owned(), None)
        .expect("open faction completion site");
    let snapshot = host.snapshot();
    let result = complete(
        &snapshot,
        &faction_id,
        u32::try_from(text.find("my_guild_faction_").expect("faction key") + 1).expect("position"),
    );
    let offered: Vec<&str> = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert!(
        offered.contains(&"my_guild_faction_influence"),
        "expected workspace faction spelling; offered: {offered:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn semantic_completion_does_not_materialize_the_full_workspace() {
    let text = concat!(
        "country_event = { mean_time_to_happen = { ",
        "modifier = { factor = 0.5 always = maybe }",
        " } }\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/completion-fast-path.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    let snapshot = host.snapshot();
    let position = u32::try_from(text.find("always").expect("completion key")).expect("position");

    crate::ALL_SEMANTICS_CALLS.with(|calls| calls.set(0));
    let completion = complete(&snapshot, &id, position);

    assert!(completion.items.iter().any(|item| item.label == "always"));
    crate::ALL_SEMANTICS_CALLS.with(|calls| {
        assert_eq!(
            calls.get(),
            0,
            "contextual completion must not clone all workspace definitions and references"
        );
    });
}

#[test]
fn vanilla_cache_only_dynamic_value_completion_uses_persisted_body_constraints() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-cached-completion-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_cached.txt"),
        "cached_bool = { elector = $VALUE$ }\n",
    )
    .expect("dynamic definition");
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut vanilla_host = eu4_host(rules.clone());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    std::fs::remove_dir_all(&root).expect("discard Vanilla source");

    let mut host = eu4_host(rules);
    host.install_index_cache(cache).expect("install cache");
    let id = DocumentId::new("file:///tmp/events/cached-completion.txt");
    let text = "country_event = { immediate = { cached_bool = { VALUE =  } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let position = u32::try_from(text.find("=  }").expect("empty value") + 2).expect("position");
    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "yes") && items.iter().any(|item| item.label == "no"),
        "cache-only definition body constraints were not restored: {items:?}"
    );
}

#[test]
fn project_dynamic_template_overrides_cached_vanilla_template() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-priority-{nonce}"));
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("common/scripted_effects")).expect("Vanilla directory");
    std::fs::create_dir_all(current.join("common/scripted_effects")).expect("current directory");
    std::fs::create_dir_all(current.join("localisation")).expect("localisation directory");
    std::fs::write(
        vanilla.join("common/scripted_effects/00_priority.txt"),
        "priority_dynamic = { elector = $VALUE$ }\n",
    )
    .expect("Vanilla definition");
    std::fs::write(
        current.join("common/scripted_effects/00_priority.txt"),
        "priority_dynamic = { custom_tooltip = $VALUE$ }\n",
    )
    .expect("current definition");
    std::fs::write(
        current.join("localisation/priority_l_english.yml"),
        "l_english:\n current_dynamic_tip:0 \"Current dynamic tip\"\n",
    )
    .expect("current localisation");
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut vanilla_host = eu4_host(rules.clone());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&vanilla),
    )]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    std::fs::remove_dir_all(&vanilla).expect("discard Vanilla source");

    let mut host = eu4_host(rules);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    host.refresh_source_roots().expect("scan project");
    host.install_index_cache(cache).expect("install cache");
    let id = DocumentId::new("file:///tmp/events/priority-dynamic.txt");
    let text = "country_event = { immediate = { priority_dynamic = { VALUE =  } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call");
    let position = u32::try_from(text.find("=  }").expect("empty value") + 2).expect("position");
    let items = complete(&host.snapshot(), &id, position).items;

    assert!(
        items.iter().any(|item| item.label == "current_dynamic_tip"),
        "project dynamic template did not win: {items:?}"
    );
    assert!(
        items
            .iter()
            .all(|item| item.label != "yes" && item.label != "no"),
        "cached Vanilla dynamic template leaked through an active override: {items:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn closed_flag_kinds_complete_indexed_overlay_and_engine_seeded_names() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-flag-completion-{nonce}"));
    let events = root.join("events");
    std::fs::create_dir_all(&events).expect("events directory");
    std::fs::write(
        events.join("00_disk.txt"),
        "country_event = { id = disk.1 immediate = { set_global_flag = disk_written_flag } }\n",
    )
    .expect("disk event");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let id = DocumentId::new("file:///tmp/events/flag-completion.txt");
    let text = concat!(
        "country_event = { id = complete.1 ",
        "trigger = { has_global_flag = \n } ",
        "immediate = { set_global_flag = overlay_written_flag } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");
    let position = u32::try_from(
        text.find("has_global_flag = ")
            .expect("has_global_flag value")
            + "has_global_flag = ".len(),
    )
    .expect("position");
    let result = complete(&host.snapshot(), &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"disk_written_flag"),
        "an indexed disk write must complete: {labels:?}"
    );
    assert!(
        labels.contains(&"overlay_written_flag"),
        "an open-overlay write must complete without an index flush: {labels:?}"
    );
    assert!(
        labels.contains(&"la_pleiade"),
        "a built-in global flag must complete: {labels:?}"
    );
    let engine_seeded = result
        .items
        .iter()
        .find(|item| item.label == "la_pleiade")
        .expect("engine seed item");
    assert_eq!(
        engine_seeded.detail, "built-in global_flag",
        "built-in names carry their provenance"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_suggestions_share_only_identical_names_across_edits() {
    use crate::semantic::{localisation_key_index, workspace_member_names_cached};
    use std::sync::Arc;
    let root = temp_root("member-suggestions");
    let script = root.join("events/example.txt");
    let keys = root.join("localisation/example_l_english.yml");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::create_dir_all(keys.parent().unwrap()).unwrap();
    let body = "country_event = { id = example.1 }\n";
    std::fs::write(&script, body).unwrap();
    std::fs::write(
        &keys,
        "l_english:\n Given:0 \"first\"\n given:0 \"second\"\n",
    )
    .unwrap();
    let mut host = eu4_host(game::eu4::runtime_rules().unwrap());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let before = host.snapshot();
    let labels = workspace_member_names_cached(&before, "localisation");
    assert_eq!(&*labels, &["Given", "given"]);
    let suggestions = localisation_key_index(&before);
    let event_id = DocumentId::new("file:///example/events/example.txt");
    host.open_document(
        event_id.clone(),
        1,
        body.to_owned(),
        Some(AbsPath::normalize(&script)),
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        &suggestions,
        &localisation_key_index(&host.snapshot())
    ));
    host.close_document(&event_id).unwrap();
    assert!(Arc::ptr_eq(
        &labels,
        &workspace_member_names_cached(&host.snapshot(), "localisation")
    ));
    let loc_id = DocumentId::new("file:///example/localisation/example_l_english.yml");
    host.open_document(
        loc_id.clone(),
        1,
        "l_english:\n given:0 \"different\"\n Given:0 \"translation\"\n".to_owned(),
        Some(AbsPath::normalize(&keys)),
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        &suggestions,
        &localisation_key_index(&host.snapshot())
    ));
    host.close_document(&loc_id).unwrap();
    assert!(Arc::ptr_eq(
        &suggestions,
        &localisation_key_index(&host.snapshot())
    ));
    host.open_document(
        loc_id.clone(),
        1,
        "l_english:\n given:0 \"lowercase only\"\n".to_owned(),
        Some(AbsPath::normalize(&keys)),
    )
    .unwrap();
    assert_eq!(
        &*workspace_member_names_cached(&host.snapshot(), "localisation"),
        &["given"]
    );
    host.close_document(&loc_id).unwrap();
    assert_eq!(
        &*workspace_member_names_cached(&host.snapshot(), "localisation"),
        &["Given", "given"]
    );
    host.open_document(
        loc_id.clone(),
        1,
        "l_english:\n Edited:0 \"third\"\n".to_owned(),
        Some(AbsPath::normalize(&keys)),
    )
    .unwrap();
    let live = localisation_key_index(&host.snapshot());
    assert!(!Arc::ptr_eq(&suggestions, &live));
    assert_eq!(live.candidates("Edit", 2).collect::<Vec<_>>(), ["Edited"]);
    host.apply_document_changes(
        &loc_id,
        2,
        &[engine::TextChange::full("l_english:\n Edited:0 \"last\"\n")],
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        &live,
        &localisation_key_index(&host.snapshot())
    ));
    host.apply_document_changes(&loc_id, 3, &[engine::TextChange::full("l_english:\n")])
        .unwrap();
    assert!(
        localisation_key_index(&host.snapshot())
            .candidates("Given", 2)
            .next()
            .is_none()
    );
    host.close_document(&loc_id).unwrap();
    assert_eq!(
        localisation_key_index(&host.snapshot())
            .candidates("Given", 2)
            .collect::<Vec<_>>(),
        ["Given"]
    );
    assert_eq!(
        localisation_key_index(&before)
            .candidates("Given", 2)
            .collect::<Vec<_>>(),
        ["Given"]
    );
    std::fs::remove_dir_all(root).unwrap();
}
