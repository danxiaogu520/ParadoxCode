use super::*;

#[test]
fn scripted_localisation_names_follow_indexed_and_overlay_sources() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-scripted-loc-{nonce}"));
    let definitions = root.join("common/scripted_localisation");
    let localisation = root.join("localisation");
    std::fs::create_dir_all(&definitions).expect("scripted localisation directory");
    std::fs::create_dir_all(&localisation).expect("localisation directory");
    std::fs::write(
        definitions.join("00_defs.txt"),
        "defined_text = { name = Scripted.One text = yes }\nother = { name = Scripted.Two }\n",
    )
    .expect("scripted localisation definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots()
        .expect("scan scripted localisation");
    let snapshot = host.snapshot();
    let names = scripted_localisation_names(&snapshot);
    assert_eq!(names, ["Scripted.One", "Scripted.Two"]);

    let definitions_path = definitions.join("00_defs.txt");
    let definitions_id = DocumentId::new("file:///tmp/scripted-localisation-definitions.txt");
    host.open_document(
        definitions_id.clone(),
        1,
        "defined_text = { name = Overlay.Only text = yes }\n".to_owned(),
        Some(AbsPath::normalize(&definitions_path)),
    )
    .expect("open scripted localisation overlay");
    assert_eq!(
        scripted_localisation_names(&host.snapshot()),
        ["Overlay.Only"],
        "an overlay must replace its backing scripted-localisation shard"
    );
    host.close_document(&definitions_id)
        .expect("close scripted localisation overlay");
    assert_eq!(
        scripted_localisation_names(&host.snapshot()),
        ["Scripted.One", "Scripted.Two"],
        "closing an overlay must invalidate its derived name cache"
    );

    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn disk_diagnostics_follow_texture_changes_without_document_edits() {
    let root = temp_root("disk-diagnostic-textures");
    let sprite = root.join("interface/test.gfx");
    let texture = root.join("gfx/interface/health.dds");
    std::fs::create_dir_all(sprite.parent().unwrap()).unwrap();
    std::fs::create_dir_all(texture.parent().unwrap()).unwrap();
    std::fs::write(&texture, b"").unwrap();
    std::fs::write(
        &sprite,
        "spriteTypes = { spriteType = { name = \"GFX_health\" texturefile = \"gfx/interface/health.dds\" } }\n",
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
    let file = before.source_file_id_for_path(&sprite).unwrap();
    let check = |snapshot: &AnalysisSnapshot| {
        crate::source_file_diagnostics_with_cancellation(snapshot, file, &CancellationToken::new())
            .unwrap()
    };
    assert!(check(&before).is_empty());
    std::fs::remove_file(&texture).unwrap();
    host.invalidate_texture_catalog();
    let after = host.snapshot();
    assert_eq!(before.revision(), after.revision());
    let missing = check(&after);
    assert!(
        missing
            .iter()
            .any(|d| d.code == DiagnosticCode::UnknownTexturePath),
        "{missing:?}"
    );
    assert!(check(&before).is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disk_diagnostics_follow_live_declarations_across_revisions() {
    let root = temp_root("disk-diagnostic-revisions");
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).unwrap();
    let definition = effects.join("definition.txt");
    std::fs::write(&definition, "available_effect = { add_prestige = 1 }\n").unwrap();
    std::fs::write(
        effects.join("caller.txt"),
        "caller = { available_effect = yes }\n",
    )
    .unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let original = host.snapshot();
    let file = original
        .source_file_id_for_path(&effects.join("caller.txt"))
        .unwrap();
    let check = |snapshot: &AnalysisSnapshot| {
        crate::source_file_diagnostics_with_cancellation(snapshot, file, &CancellationToken::new())
            .unwrap()
    };
    assert!(check(&original).is_empty());
    assert!(check(&original).is_empty());
    let id = DocumentId::new(format!("file://{}", definition.display()));
    host.open_document(
        id.clone(),
        1,
        String::new(),
        Some(AbsPath::normalize(&definition)),
    )
    .unwrap();
    let hidden = host.snapshot();
    let missing = check(&hidden);
    assert!(
        missing
            .iter()
            .any(|d| d.message.contains("available_effect")),
        "{missing:?}"
    );
    assert!(check(&original).is_empty());
    assert_eq!(check(&hidden), missing);
    host.close_document(&id).unwrap();
    assert!(check(&host.snapshot()).is_empty());
    assert_eq!(check(&hidden), missing);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn semantic_diagnostics_do_not_materialize_the_full_workspace() {
    let (host, id) = snapshot(
        "country_event = { id = direct.1 title = missing_title immediate = { always = yes } }\n",
    );
    let snapshot = host.snapshot();

    crate::ALL_SEMANTICS_CALLS.with(|calls| calls.set(0));
    let results = diagnostics(&snapshot, &id);

    assert!(
        results
            .iter()
            .any(|item| item.code == DiagnosticCode::UnknownLocalisationKey)
    );
    crate::ALL_SEMANTICS_CALLS.with(|calls| {
        assert_eq!(
            calls.get(),
            0,
            "document diagnostics must query symbol buckets instead of cloning the workspace"
        );
    });
}

#[test]
fn vanilla_cache_only_dynamic_row_records_unknown_body_statement() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-cached-dynamic-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_cached.txt"),
        "cached_dynamic = { definitely_unknown_key = yes }\n",
    )
    .expect("dynamic definition");
    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut vanilla_host = eu4_host(rules.clone());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    vanilla_host
        .refresh_source_roots()
        .expect("scan cache source");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build cache");
    std::fs::remove_dir_all(&root).expect("discard Vanilla source");

    let mut host = eu4_host(rules);
    host.install_index_cache(cache).expect("install cache");
    let id = DocumentId::new("file:///tmp/events/cached-dynamic.txt");
    host.open_document(
        id.clone(),
        1,
        "country_event = { immediate = { cached_dynamic = yes } }\n".to_owned(),
        None,
    )
    .expect("open call");

    // The persisted template is enough to derive the body finding without the
    // original source; publishing definition-site findings is P3.
    let snapshot = host.snapshot();
    let sites = crate::ir::template::definition_parameter_sites(
        &snapshot,
        "scripted_effect",
        "cached_dynamic",
        "unused",
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(sites.is_empty());
    let results = diagnostics(&snapshot, &id);
    assert!(
        !results
            .iter()
            .any(|diagnostic| diagnostic.message.contains("definitely_unknown_key")),
        "definition-site findings stay unpublished in the shadow phase: {results:?}"
    );
}

#[test]
fn template_modifier_families_resolve_workspace_estates_and_powers() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-template-modifiers-{nonce}"));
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

    let id = DocumentId::new("file:///tmp/common/church_aspects/guild.txt");
    let text = concat!(
        "guild_aspect = { cost = 1 modifier = {
",
        "  my_guild_loyalty_modifier = 0.1
",
        "  my_guild_privilege_slots = 1
",
        "  my_guild_faction_influence = 0.1
",
        "  monthly_guild_power = 1
",
        "  guild_power_gain_modifier = 0.1 } }
",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open guild aspect");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    for key in [
        "my_guild_loyalty_modifier",
        "my_guild_privilege_slots",
        "my_guild_faction_influence",
        "monthly_guild_power",
        "guild_power_gain_modifier",
    ] {
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| !diagnostic.message.contains(key)),
            "workspace-backed template modifier {key} must not be flagged: {diagnostics:?}"
        );
    }

    let bad = DocumentId::new("file:///tmp/common/church_aspects/equilibrium.txt");
    let text = "guild_aspect = { cost = 1 modifier = { my_guild_loyalty_equilibrium = 0.1 } }
";
    host.open_document(bad.clone(), 1, text.to_owned(), None)
        .expect("open loyalty equilibrium aspect");
    let diagnostics = crate::diagnostics(&host.snapshot(), &bad);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::UnknownKey
                && diagnostic.message.contains("my_guild_loyalty_equilibrium")),
        "per-estate loyalty equilibrium must be spelled <estate>_loyalty_modifier: {diagnostics:?}"
    );

    let bad = DocumentId::new("file:///tmp/common/church_aspects/stranger.txt");
    let text = "stranger_aspect = { cost = 1 modifier = { stranger_loyalty_modifier = 0.1 } }
";
    host.open_document(bad.clone(), 1, text.to_owned(), None)
        .expect("open unknown-estate aspect");
    let diagnostics = crate::diagnostics(&host.snapshot(), &bad);
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::UnknownKey
                && diagnostic.message.contains("stranger_loyalty_modifier")),
        "an estate name outside the workspace domain must stay an unknown key: {diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn overlay_without_physical_path_routes_dynamic_definition_directories() {
    // 以 URI 打开、不带物理路径的 scripted_triggers 文档必须按目录路由:
    // 定义索引为 scripted_trigger、语句按 trigger 上下文校验, 而不是落到
    // 任意的 type_per_file 兜底上下文(曾误路由为 type:customideas)。
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-overlay-route-{nonce}"));
    let triggers = root.join("common/scripted_triggers");
    std::fs::create_dir_all(&triggers).expect("trigger directory");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan");

    let body = "is_rich = { treasury = { value > 100 } }\n";
    let definitions = DocumentId::new("file:///tmp/common/scripted_triggers/00_route.txt");
    host.open_document(definitions.clone(), 1, body.to_owned(), None)
        .expect("open overlay without physical path");
    let snapshot = host.snapshot();

    let definition_diagnostics = diagnostics(&snapshot, &definitions);
    assert!(
        definition_diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("customideas")),
        "the overlay must not fall back to an arbitrary type context: {definition_diagnostics:?}"
    );
    let hover = hover(&snapshot, &definitions, text::TextSize::from(0u32)).expect("hover");
    assert!(
        hover.contents.contains("scripted_trigger `is_rich`"),
        "definition must be indexed as scripted_trigger: {}",
        hover.contents
    );

    // 调用侧按 trigger 解析, 不误报未知键。
    let call = DocumentId::new("file:///tmp/events/overlay-route.txt");
    host.open_document(
        call.clone(),
        1,
        "country_event = { id = fixture.1 trigger = { is_rich = yes } option = { } }\n".to_owned(),
        None,
    )
    .expect("open call");
    let call_diagnostics = diagnostics(&host.snapshot(), &call);
    assert!(
        call_diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != DiagnosticCode::UnknownKey),
        "the overlay definition must resolve at call sites: {call_diagnostics:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// The extension's decoded view is a `pdcloc://` twin of the raw `file://`
/// document over one backing path, and a tab takeover transiently opens both
/// (a window reload can restore both persistently). Both twins staying open
/// must not make the file's definitions shadow themselves.
#[test]
fn decoded_view_twin_overlays_do_not_shadow_their_own_definitions() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-twin-shadow-{nonce}"));
    let events = root.join("events");
    std::fs::create_dir_all(&events).expect("events directory");
    let text = "country_event = { id = twin.1 }\n";
    std::fs::write(events.join("one.txt"), text).expect("event file");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan workspace");

    let path = AbsPath::normalize(&events.join("one.txt"));
    let raw_id = DocumentId::new(format!("file://{}", path.display()));
    host.open_document(raw_id.clone(), 1, text.to_owned(), Some(path.clone()))
        .expect("open raw overlay");
    let decoded_id = DocumentId::new(format!("pdcloc://{}", path.display()));
    host.open_document(decoded_id.clone(), 1, text.to_owned(), Some(path))
        .expect("open decoded overlay");

    for id in [&raw_id, &decoded_id] {
        let snapshot = host.snapshot();
        let shadows: Vec<_> = diagnostics(&snapshot, id)
            .into_iter()
            .filter(|item| item.code == DiagnosticCode::AmbiguousDefinition)
            .collect();
        assert!(
            shadows.is_empty(),
            "twin overlays over one path must not self-shadow: {shadows:?}"
        );
    }
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// Path-level twin deduplication must not swallow genuine in-file shadowing:
/// a real duplicate pair still warns exactly once, at the later definition.
#[test]
fn genuine_in_file_duplicates_still_warn_with_twin_overlays_open() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-twin-genuine-{nonce}"));
    let events = root.join("events");
    std::fs::create_dir_all(&events).expect("events directory");
    let text = concat!(
        "country_event = { id = genuine.1 }\n",
        "country_event = { id = genuine.1 }\n",
        "event = genuine.1\n",
    );
    std::fs::write(events.join("one.txt"), text).expect("event file");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan workspace");

    let path = AbsPath::normalize(&events.join("one.txt"));
    let raw_id = DocumentId::new(format!("file://{}", path.display()));
    host.open_document(raw_id, 1, text.to_owned(), Some(path.clone()))
        .expect("open raw overlay");
    let decoded_id = DocumentId::new(format!("pdcloc://{}", path.display()));
    host.open_document(decoded_id.clone(), 1, text.to_owned(), Some(path))
        .expect("open decoded overlay");

    let second_name =
        u32::try_from("country_event = { id = genuine.1 }\ncountry_event = { id = ".len())
            .expect("second name offset");
    let snapshot = host.snapshot();
    let shadows: Vec<_> = diagnostics(&snapshot, &decoded_id)
        .into_iter()
        .filter(|item| item.code == DiagnosticCode::AmbiguousDefinition)
        .collect();
    assert_eq!(shadows.len(), 1, "only the later definition warns");
    assert_eq!(shadows[0].range.start(), second_name);
    assert!(
        shadows[0]
            .message
            .contains("first definition remains active")
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn disk_diagnostics_survive_competing_rescan_and_overlay_revisions() {
    let root = temp_root("disk-diagnostic-branches");
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).unwrap();
    let definition = effects.join("definition.txt");
    let caller = effects.join("caller.txt");
    std::fs::write(&definition, "visible_effect = { add_prestige = 1 }\n").unwrap();
    std::fs::write(&caller, "caller = { visible_effect = yes }\n").unwrap();
    let mut live = eu4_host(game::eu4::bootstrap_rules());
    live.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    live.refresh_source_roots().unwrap();
    let file = live.snapshot().source_file_id_for_path(&caller).unwrap();
    let check = |snapshot: &AnalysisSnapshot| {
        crate::source_file_diagnostics_with_cancellation(snapshot, file, &CancellationToken::new())
            .unwrap()
    };
    let mut worker = live.clone();
    worker.refresh_source_roots().unwrap();
    let scanned = worker.snapshot();
    assert!(check(&scanned).is_empty());
    // The editor changed the declaration before this scan could be committed.
    live.open_document(
        DocumentId::new(format!("file://{}", definition.display())),
        1,
        String::new(),
        Some(AbsPath::normalize(&definition)),
    )
    .unwrap();
    let edited = live.snapshot();
    assert_eq!(scanned.revision(), edited.revision());
    let missing = check(&edited);
    let still_visible = check(&scanned);
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        missing.iter().any(|d| d.message.contains("visible_effect")),
        "{missing:?}"
    );
    assert!(still_visible.is_empty(), "{still_visible:?}");
}
