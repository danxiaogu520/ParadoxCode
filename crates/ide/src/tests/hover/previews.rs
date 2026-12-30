use super::*;

#[test]
fn definition_hover_previews_text_boxes_privilege_lists_and_ancestor_explanations() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/test.yml"),
        1,
        concat!(
            "l_english:\n",
            " demo_box:0 \"Text box body\"\n",
            " demo_hint:0 \"Text box tip\"\n",
            " demo_modifier:0 \"Privilege modifier\"\n",
            " demo_extra:0 \"Privilege detail\"\n",
            " demo_explanation:0 \"Ancestor explanation\"\n",
        )
        .to_owned(),
        None,
    )
    .expect("open localisation");

    for (path, source, marker, expected_labels, texts) in [
        (
            "custom_gui",
            "custom_text_box = { name = demo_box tooltip = demo_hint }",
            "demo_box",
            &["name", "tooltip"][..],
            &["Text box body", "Text box tip"][..],
        ),
        (
            "estate_privileges",
            "demo_privilege = { additional_description = { demo_modifier demo_extra no_matching_key } }",
            "demo_privilege",
            &["additional_description", "additional_description"],
            &["Privilege modifier", "Privilege detail"],
        ),
        (
            "ancestor_personalities",
            "ancestor_demo_personality = { custom_ai_explanation = demo_explanation }",
            "demo_personality",
            &["custom_ai_explanation"],
            &["Ancestor explanation"],
        ),
    ] {
        let document = DocumentId::new(format!("file:///tmp/common/{path}/test.txt"));
        host.open_document(document.clone(), 1, source.to_owned(), None)
            .expect("open definition");
        let position = u32::try_from(source.find(marker).expect("definition name") + 1).unwrap();
        let hover = hover(&host.snapshot(), &document, position).expect("definition hover");
        for (label, text) in expected_labels.iter().zip(texts) {
            assert!(
                hover.contents.lines().any(|line| {
                    line.starts_with(&format!("| [{label}](pdc-hover:"))
                        && line.ends_with(&format!("| {text} |"))
                }),
                "{hover:?}"
            );
        }
        assert!(!hover.contents.contains("no_matching_key"), "{hover:?}");
    }
}

#[test]
fn event_hover_previews_only_explicit_title_keys() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-event-title-{nonce}"));
    let events = root.join("events");
    let localisation = root.join("localisation");
    fs::create_dir_all(&events).expect("events directory");
    fs::create_dir_all(localisation.join("l_english")).expect("localisation directory");
    let event_text = concat!(
        "country_event = { id = plain.1 immediate = { } }\n",
        "country_event = { id = plain.2 title = plain.2.t }\n",
    );
    fs::write(events.join("hover_events.txt"), event_text).expect("events");
    // `plain.1.t` follows the widespread <id>.t naming convention, but the
    // convention is not an engine rule: nothing binds that key to a
    // title-less event, while `plain.2`'s explicit field binds its key.
    fs::write(
        localisation.join("l_english/plain_l_english.yml"),
        "l_english:\n plain.1.t:0 \"Convention Title\"\n plain.2.t:0 \"Explicit Title\"\n",
    )
    .expect("localisation keys");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let id = DocumentId::new("file:///tmp/events/hover_events.txt");
    host.open_document(
        id.clone(),
        1,
        event_text.to_owned(),
        Some(AbsPath::normalize(&events.join("hover_events.txt"))),
    )
    .expect("open event");
    let snapshot = host.snapshot();
    let plain_contents = hover(
        &snapshot,
        &id,
        u32::try_from(event_text.find("plain.1").expect("first event id") + 2).expect("position"),
    )
    .map(|hover| hover.contents)
    .unwrap_or_default();
    assert!(
        !plain_contents.contains("Convention Title"),
        "a key merely matching the <id>.t convention is not bound to a title-less event: {plain_contents}",
    );
    let titled_hover = hover(
        &snapshot,
        &id,
        u32::try_from(event_text.find("plain.2").expect("second event id") + 2).expect("position"),
    )
    .expect("titled event hover");
    assert!(
        titled_hover.contents.contains("Explicit Title"),
        "the explicit title field previews its key: {}",
        titled_hover.contents
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn texturefile_value_hover_reports_resolution() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-texture-hover-{nonce}"));
    std::fs::create_dir_all(root.join("interface")).expect("interface directory");
    std::fs::create_dir_all(root.join("gfx/interface")).expect("gfx directory");
    std::fs::write(root.join("gfx/interface/health.dds"), b"").expect("texture");
    let text = "spriteTypes = {\n\tspriteType = {\n\t\tname = \"GFX_test\"\n\t\ttexturefile = \"gfx/interface/health.tga\"\n\t}\n\tspriteType = {\n\t\tname = \"GFX_gone\"\n\t\ttexturefile = \"gfx/interface/gone.dds\"\n\t}\n}\n";
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan texture root");
    let id = DocumentId::new("file:///interface/test.gfx");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&root.join("interface/test.gfx"))),
    )
    .expect("open gfx document");
    let snapshot = host.snapshot();

    let drift = u32::try_from(text.find("health.tga").expect("drift value")).expect("offset");
    let drift_hover = hover(&snapshot, &id, drift).expect("texture hover");
    assert!(
        drift_hover.contents.contains("- resolved: "),
        "{drift_hover:?}"
    );
    assert!(
        drift_hover.contents.contains("extension fallback"),
        "drift resolution notes the engine fallback: {drift_hover:?}"
    );
    assert!(
        drift_hover.contents.contains("gfx/interface/health.dds"),
        "resolution names the effective path: {drift_hover:?}"
    );

    let missing = u32::try_from(text.find("gone.dds").expect("missing value")).expect("offset");
    let missing_hover = hover(&snapshot, &id, missing).expect("texture hover");
    assert!(
        missing_hover
            .contents
            .contains("not found in any mod, game, or DLC pack root"),
        "{missing_hover:?}"
    );

    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn event_card_reads_fields_probe_and_chrome_from_declarations() {
    let root = temp_root("hover-card-declarations");
    std::fs::create_dir_all(root.join("interface")).expect("interface dir");
    std::fs::create_dir_all(root.join("events")).expect("events dir");
    std::fs::create_dir_all(root.join("gfx")).expect("gfx dir");
    std::fs::write(
        root.join("interface/test.gfx"),
        "spriteTypes = {\n\
         \tspriteType = {\n\
         \t\tname = \"GFX_custom_bg\"\n\
         \t\ttexturefile = \"gfx/t.dds\"\n\
         \t}\n\
         \tspriteType = {\n\
         \t\tname = \"MOD_custom_banner\"\n\
         \t\ttexturefile = \"gfx/t.dds\"\n\
         \t}\n\
         }",
    )
    .expect("write sprites");
    std::fs::write(root.join("gfx/t.dds"), b"").expect("write texture");
    let event_text = "country_event = { id = card.1 label = card_label banner = custom_banner }\n";
    std::fs::write(root.join("events/custom.txt"), event_text).expect("write event");

    // A rule set whose `root:custom_ctx` types `banner` as a sprite and
    // `label` as a localisation key, plus a card declaration whose context,
    // probe prefix, and chrome sprite are all invented for this test: nothing
    // about the card may come from the renderer's knowledge of vanilla events.
    let mut profile = game::eu4::profile();
    profile.hover_cards.insert(
        "event".to_owned(),
        rules::ProfileHoverCardSpec {
            context: Some("root:custom_ctx".to_owned()),
            chrome: std::iter::once(("background_top".to_owned(), "GFX_custom_bg".to_owned()))
                .collect(),
            sprite_probes: std::iter::once(("banner".to_owned(), "MOD_".to_owned())).collect(),
        },
    );
    let mut host = eu4_fixture_host(
        "event_body",
        serde_json::json!({"banner":{"value":"ref<sprite>"},"label":{"value":"loc"}}),
        profile,
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan fixture");

    let id = DocumentId::new("file:///tmp/events/custom.txt");
    host.open_document(
        id.clone(),
        1,
        event_text.to_owned(),
        Some(AbsPath::normalize(&root.join("events/custom.txt"))),
    )
    .expect("open event");
    let card = crate::hover::card::hover_card_with_cancellation(
        &host.snapshot(),
        &id,
        u32::try_from("count".len()).expect("offset"),
        &CancellationToken::new(),
    )
    .expect("hover card")
    .expect("the declared card renders");
    let event = card.event.as_ref().expect("event payload");
    // The sprite slot follows the rule-typed field (`banner`), resolved
    // through the declared probe prefix; `title`/`desc` carry nothing because
    // the custom context does not type them.
    assert_eq!(event.picture.as_deref(), Some("custom_banner"));
    assert_eq!(event.title_key, None);
    assert_eq!(event.desc_key, None);
    assert!(
        card.asset
            .as_ref()
            .is_some_and(|asset| asset.sprite.as_deref() == Some("MOD_custom_banner")),
        "the picture asset resolves through the declared probe: {card:?}"
    );
    assert!(
        card.event_assets
            .as_ref()
            .and_then(|assets| assets.background_top.as_ref())
            .is_some_and(|asset| asset.sprite.as_deref() == Some("GFX_custom_bg")),
        "chrome follows the declared sprite: {card:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}
