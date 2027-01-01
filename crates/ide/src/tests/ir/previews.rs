use super::*;

#[test]
fn ir_country_tag_hover_resolves_optional_name_and_adjective() {
    let mut host = host();
    open(
        &mut host,
        "localisation/tags_l_english.yml",
        "l_english:\n XQA:0 \"Test Republic\"\n XQA_ADJ:0 \"Republican\"\n",
    );
    let id = open(
        &mut host,
        "common/country_tags/test.txt",
        "XQA = \"countries/First.txt\"\nXQB = \"countries/Second.txt\"",
    );
    let snapshot = host.snapshot();
    let result = hover(&snapshot, &id, 1).expect("country tag hover");
    for (label, value) in [("name", "Test Republic"), ("adj", "Republican")] {
        let link = format!("| [{label}](pdc-hover:");
        assert!(
            result
                .contents
                .lines()
                .any(|row| { row.starts_with(&link) && row.ends_with(&format!("| {value} |")) }),
            "{}",
            result.contents
        );
    }
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .all(|item| item.code != DiagnosticCode::UnknownLocalisationKey)
    );
}

#[test]
fn ir_enum_sprite_fallbacks_keep_installed_symbol_navigation() {
    let mut host = host();
    open(
        &mut host,
        "interface/phase5.gfx",
        "spriteTypes = { spriteType = { name = FETISHIST_FIRE_eventPicture } }",
    );
    let source = "country_event = { id = phase5.sprite picture = FETISHIST_FIRE_eventPicture picture = { trigger = { always = yes } picture = FETISHIST_FIRE_eventPicture } option = { name = phase5.sprite } }";
    let id = open(&mut host, "events/enum-sprite-reference.txt", source);
    for position in [
        source.find("FETISHIST_FIRE_eventPicture").unwrap(),
        source.rfind("FETISHIST_FIRE_eventPicture").unwrap(),
    ] {
        assert_eq!(
            definition(&host.snapshot(), &id, position as u32 + 1).len(),
            1
        );
    }
}

#[test]
fn ir_gfx_chart_and_global_textcolor_wrappers_keep_structural_validation() {
    let mut host = host();
    let id = open(
        &mut host,
        "interface/charts.gfx",
        "spriteTypes = { PieChartType = { name = GFX_phase5_pie size = 17 } } spriteTypes = { LineChartType = { name = GFX_phase5_line size = { x = 100 y = 40 } linewidth = 2 } } bitmapfonts = { textcolors = { W = { 255 255 255 } B = { 0 0 255 } b = { 0 0 0 } G = { 0 255 0 } g = { 100 100 100 } } } bitmapfonts = { }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(values.is_empty(), "{values:?}");
    let invalid = open(
        &mut host,
        "interface/charts-invalid.gfx",
        "spriteTypes = { PieChartType = { name = GFX_bad size = wrong } } bitmapfonts = { textcolors = { W = { 300 255 255 } } }",
    );
    let values = diagnostics(&host.snapshot(), &invalid);
    assert_eq!(
        values
            .iter()
            .filter(|d| matches!(
                d.code,
                DiagnosticCode::InvalidNumber | DiagnosticCode::OutOfRange
            ))
            .count(),
        2,
        "{values:?}"
    );
}

#[test]
fn ir_empty_blocks_offer_schema_fields_and_hover() {
    let mut host = host();
    let source = "country_event = { id = phase4.1 immediate = {  } }";
    let id = open(&mut host, "events/completion.txt", source);
    let position = source.find("  }").unwrap() as u32 + 1;
    let items = complete(&host.snapshot(), &id, position).items;
    assert!(
        items.iter().any(|item| item.label == "add_prestige"),
        "{} items",
        items.len()
    );
    let key_pos = source.find("immediate").unwrap() as u32 + 2;
    let value = hover(&host.snapshot(), &id, key_pos).expect("schema hover");
    assert!(value.contents.contains("block"), "{}", value.contents);
    assert!(
        value.contents.contains("| `ROOT` | `country` |"),
        "{}",
        value.contents
    );
    assert!(!value.contents.contains("Source:"), "{}", value.contents);
    assert!(!semantic_tokens(&host.snapshot(), &id).is_empty());
}

#[test]
fn ir_event_hover_cards_use_definition_and_field_facts() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use text::AbsPath;
    let root = super::super::support::temp_root("ir-event-card");
    std::fs::create_dir_all(root.join("interface")).unwrap();
    std::fs::create_dir_all(root.join("gfx")).unwrap();
    std::fs::create_dir_all(root.join("localisation")).unwrap();
    std::fs::write(root.join("gfx/card.dds"), b"").unwrap();
    std::fs::write(
        root.join("interface/card.gfx"),
        "spriteTypes = {
 spriteType = {
 name = GFX_event_bg_top
 texturefile = \"gfx/card.dds\"
 }
 }",
    )
    .unwrap();
    std::fs::write(
        root.join("localisation/card_l_english.yml"),
        "l_english:\n phase4.title:0 \"Card title\"\n",
    )
    .unwrap();
    let mut host = host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let id = open(
        &mut host,
        "events/card.txt",
        "country_event = { id = phase4.1 title = phase4.title option = { name = phase4.title } }",
    );
    let snapshot = host.snapshot();
    assert!(
        !snapshot
            .index()
            .definitions("sprite", "GFX_event_bg_top")
            .is_empty(),
        "sprite definition missing"
    );
    assert!(
        snapshot.resolve_texture_path("gfx/card.dds").is_some(),
        "texture missing"
    );
    let card = crate::hover_card_with_cancellation(
        &host.snapshot(),
        &id,
        3,
        &crate::CancellationToken::new(),
    )
    .unwrap()
    .expect("event card");
    let event = card.event.unwrap();
    assert_eq!(event.id, "phase4.1");
    assert_eq!(event.title_key.as_deref(), Some("phase4.title"));
    assert_eq!(
        event.title.map(|(_, value)| value).as_deref(),
        Some("Card title")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn omitted_defaults_in_hover_do_not_satisfy_forms_or_define_symbols() {
    let mut host = host();
    let source = "test = { estate_loyalty = { estate = all } }";
    let id = open(&mut host, "common/scripted_triggers/implicit.txt", source);
    let snapshot = host.snapshot();
    let position = source.find("estate_loyalty").unwrap() as u32 + 1;
    let contents = hover(&snapshot, &id, position).unwrap().contents;
    assert!(
        contents.contains("loyalty = 0") && contents.contains("less_than = no"),
        "{contents}"
    );
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .any(|d| d.message.contains("forms"))
    );
    let source = "test = { set_variable = { which = counter } }";
    let id = open(&mut host, "common/scripted_effects/implicit.txt", source);
    let snapshot = host.snapshot();
    let contents = hover(
        &snapshot,
        &id,
        source.find("set_variable").unwrap() as u32 + 1,
    )
    .unwrap()
    .contents;
    assert!(contents.contains("value = 0"), "{contents}");
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert_eq!(
        hir.definitions()
            .iter()
            .filter(|d| d.kind.as_ref() == "variable")
            .count(),
        1
    );
    assert!(
        !hir.references()
            .iter()
            .any(|r| r.kind.as_ref() == "variable")
    );
}

#[test]
fn complete_operand_and_parent_siblings_share_completion_and_hover_context() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/operand.txt",
        "operand = { if = $BLOCK$ } partial = { if = { limit = { always = yes } $BODY$ } }",
    );
    let source = r#"country_event = { id = operand.1 immediate = { operand = { BLOCK = "{ limit = { always = yes } add_pr }" } } option = { name = operand.1 } }"#;
    let id = open(&mut host, "events/operand.txt", source);
    let items = complete(
        &host.snapshot(),
        &id,
        (source.find("add_pr").unwrap() + 6) as u32,
    );
    assert!(
        items.items.iter().any(|item| item.label == "add_prestige"),
        "{items:?}"
    );
    let source = r#"country_event = { id = partial.1 immediate = { partial = { BODY = "l" } } option = { name = partial.1 } }"#;
    let id = open(&mut host, "events/partial.txt", source);
    let items = complete(
        &host.snapshot(),
        &id,
        (source.find("BODY =").unwrap() + 9) as u32,
    );
    assert!(
        !items.items.iter().any(|item| item.label == "limit"),
        "the fixed sibling already consumes its quota: {items:?}"
    );
    assert!(
        items.items.iter().any(|item| item.label == "log"),
        "{items:?}"
    );
}
