use super::*;

#[test]
fn dispatch_fallbacks_distinguish_scope_and_control_keys_from_placeholders() {
    let ds = event(
        "country",
        "scope_field = { always = yes } has_changed_nation = yes
        queen_has_personality_ancestor = { }",
        "scope_field = { } set_primitive = yes remove_alliance = F00
         every_trade_node = { } use_monarch_as_leader = yes
         disables_hre_badboy_points = yes limit = { always = yes }",
    );
    for key in [
        "scope_field",
        "has_changed_nation",
        "queen_has_personality_ancestor",
        "set_primitive",
        "remove_alliance",
        "every_trade_node",
        "use_monarch_as_leader",
        "disables_hre_badboy_points",
        "limit",
    ] {
        assert!(
            ds.iter()
                .any(|d| d.code == DiagnosticCode::UnknownKey && d.message.contains(key)),
            "{key} {ds:?}"
        );
    }
    let ds = event(
        "country",
        "THIS = { prestige = 0 }",
        "every_owned_province = { limit = { always = yes } add_base_tax = 1 }
         if = { limit = { always = yes } add_prestige = 1 }
         spawn_rebels = { use_monarch_as_leader = yes size = 1 }",
    );
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 0, "{ds:?}");
}

#[test]
fn gui_distinguishes_prototypes_and_window_children() {
    let ds = check(
        "interface/probe.gui",
        r#"
        default_clicksound = test
        guiTypes = {
            windowType = {
                name = probe
                size = { x = max_resolution y = 300 }
                position = { x = -10 y = 20 }
                click_to_front = yes moveable = 1
                windowType = {
                    name = nested
                    checkboxType = { name = enabled position = { x = 0 y = 0 } }
                    iconType = { name = picture frame = 2 scale = 1.3 }
                }
            }
            eu3dialogtype = { name = dialog fullscreen = no }
            positionType = { name = top position = { x = 20 y = 20 } }
        }
    "#,
    );
    assert!(ds.is_empty(), "{ds:#?}");
    let ds = check(
        "interface/probe.gui",
        r#"
        guiTypes = {
            checkboxType = { name = wrong_level }
            windowType = {
                name = main
                position = { x = max_resolution y = 0 }
                fullscreen = 2
                guiButtonType = { name = broken scale = no }
            }
        }
    "#,
    );
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{ds:#?}");
    assert_eq!(
        count(&ds, DiagnosticCode::InvalidNumber) + count(&ds, DiagnosticCode::InvalidBoolean),
        3,
        "{ds:#?}"
    );
}

#[test]
fn gui_empty_strings_and_chart_sprites_follow_the_graphics_reader() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let art = DocumentId::new("file:///tmp/interface/parts.gfx");
    let text = concat!(
        "spriteTypes = { PieChartType = { name = GFX_chart size = 10 } }\n",
        "objectTypes = { LineChartType = { name = GFX_line size = { x = 100 y = 20 } } }\n",
        "spriteTypes = { tileSpriteType = { name = GFX_tile } }"
    );
    host.open_document(art.clone(), 1, text.into(), None)
        .unwrap();
    let gui = DocumentId::new("file:///tmp/interface/panel.gui");
    let text = r#"guiTypes = {
        windowType = {
            name = view background = "" horizontalBorder = "" verticalBorder = ""
            iconType = { name = one spriteType = GFX_chart tooltip = "" }
            iconType = { name = two spriteType = GFX_line }
            guiButtonType = { name = go quadTextureSprite = GFX_tile buttonText = "" }
        }
    }"#;
    host.open_document(gui.clone(), 1, text.into(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &gui);
    assert!(ds.is_empty(), "{ds:?}");
    for key in ["GFX_chart", "GFX_line", "GFX_tile"] {
        let targets = definition(&snap, &gui, text.find(key).unwrap() as u32 + 1);
        assert_eq!(targets.len(), 1, "{key}");
        assert_eq!(targets[0].document.as_ref(), Some(&art));
    }
}

#[test]
fn effect_readers_distinguish_tags_scope_registers_and_province_owners() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (dir, name) in [
        ("opinion_modifiers", "sample_opinion"),
        ("cb_types", "sample_cb"),
    ] {
        host.open_document(
            DocumentId::new(format!("file:///tmp/common/{dir}/test.txt")),
            1,
            format!("{name} = {{ }}"),
            None,
        )
        .unwrap();
    }
    let mut effects = |version, scope: &str, script: &str| {
        let id = DocumentId::new(format!("file:///tmp/events/targets{version}.txt"));
        host.open_document(id.clone(), version, format!(
            "{scope}_event = {{ id = {version} hidden = yes is_triggered_only = yes immediate = {{ {script} }} }}"), None).unwrap();
        diagnostics(&host.snapshot(), &id)
    };
    let ds = effects(
        1,
        "province",
        "
        infantry = THIS cawa_infantry = ROOT streltsy_infantry = ROOT
        add_core = THIS change_controller = ROOT
        owner = {
            add_prestige = PREV add_legitimacy = ROOT
            add_meritocracy = THIS set_meritocracy = emperor
            add_devotion = PREV add_horde_unity = ROOT
            change_government = ROOT change_graphical_culture = ROOT
            add_opinion = { who = capital_scope modifier = sample_opinion }
            add_casus_belli = { target = PREV type = sample_cb }
            vassalize = PREV
            adopt_reform_progress = ROOT release = ROOT
            set_capital = ROOT
            streltsy_infantry = ROOT banner_cavalry = CAPITAL
            cawa_infantry = capital_scope
            kill_consort = yes remove_hegemon = yes
        }
    ",
    );
    assert!(
        !ds.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_scope_error()),
        "{ds:?}"
    );

    let ds = effects(
        2,
        "country",
        "
        adopt_reform_progress = PREV_PREV
        add_prestige = FROMFROM
        add_legitimacy = capital_scope
        streltsy_infantry = THIS
        add_casus_belli = { target = CAPITAL type = sample_cb }
        capital_scope = { add_prestige = ROOT }
    ",
    );
    assert_eq!(
        count(&ds, DiagnosticCode::InvalidContext) + count(&ds, DiagnosticCode::InvalidOperand),
        6,
        "{ds:?}"
    );
}

#[test]
fn shader_rewrite_precedes_file_lookup_and_does_not_change_texture_paths() {
    let root = temp_root("eu4-shader");
    std::fs::create_dir_all(root.join("gfx/fx")).unwrap();
    std::fs::write(root.join("gfx/fx/arrow.shader"), b"").unwrap();
    std::fs::write(root.join("gfx/fx/wrong.lua"), b"").unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        text::AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let id = DocumentId::new("file:///tmp/interface/shader.gfx");
    let script = r#"objectTypes = {
        arrowType = { name = "a" effect = "gfx/fx/arrow.lua" texture = "gfx/fx/arrow.lua" }
        arrowType = { name = "b" effect = "gfx/fx/wrong.lua" }
        arrowType = { name = "c" effect = "gfx/fx/arrow.shader" }
    }"#;
    host.open_document(id.clone(), 1, script.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &id);
    assert_eq!(count(&ds, DiagnosticCode::UnknownTexturePath), 2, "{ds:?}");
    assert!(
        ds.iter().any(|d| d.message.contains("gfx/fx/wrong.shader")),
        "{ds:?}"
    );
    let cursor = script.find("arrow.lua").unwrap() as u32;
    let card = crate::hover_card_with_cancellation(&snap, &id, cursor, &CancellationToken::new())
        .unwrap()
        .unwrap();
    assert_eq!(card.asset.unwrap().logical_path, "gfx/fx/arrow.shader");
    assert_eq!(
        snap.game_profile().asset_path("shader", "a.lua.b.lua"),
        "a.shader.b.lua"
    );
    assert_eq!(snap.game_profile().asset_path("shader", "a.LUA"), "a.LUA");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn asset_readers_resolve_nested_entities_and_sound_definitions_by_domain() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let sound = DocumentId::new("file:///tmp/sound/units/common.asset");
    let audio = "sound = { name = drum file = drum.wav volume = 0.2 always_load = no }
        falloff = { name = near type = logarithmic max_distance = 12 }
        soundeffect = { name = hit falloff = near max_audible_behaviour = silent
            sounds = { sound = drum weighted_sound = { sound = drum weight = 2 } } }";
    host.open_document(sound.clone(), 1, audio.to_owned(), None)
        .unwrap();
    let gfx = DocumentId::new("file:///tmp/gfx/entities/units/common.asset");
    let script = "animation = { name = walk file = walk.anim }
        entity = { name = base pdxmesh = helmet }
        entity = { name = soldier clone = base scale = 0.75
          attach = { name = helmet hand_node = hand }
          state = { name = walk animation = walk time_offset = { 0 1 }
            event = { time = 0.5 sound = { soundeffect = hit stop_on_state_change = yes } } }
        }";
    host.open_document(gfx.clone(), 1, script.to_owned(), None)
        .unwrap();
    let snap = host.snapshot();
    for id in [&sound, &gfx] {
        let ds = diagnostics(&snap, id);
        assert!(
            ds.iter().all(|d| !(d.code.is_unknown_name()
                || d.code.is_field_count_issue()
                || d.code == DiagnosticCode::InvalidBoolean)),
            "{ds:?}"
        );
    }
    for (id, src, key, target) in [
        (&sound, audio, "drum", &sound),
        (&gfx, script, "base", &gfx),
        (&gfx, script, "hit", &sound),
    ] {
        let locations = definition(&snap, id, src.rfind(key).unwrap() as u32 + 1);
        assert_eq!(locations.len(), 1, "{key} {locations:?}");
        assert_eq!(locations[0].document.as_ref(), Some(target));
    }
    for (path, script, code) in [
        (
            "music/sub/audio.asset",
            "sound = { name = test always_load = 3 }",
            DiagnosticCode::InvalidBoolean,
        ),
        (
            "sound/sub/effect.asset",
            "soundeffect = { name = test max_audible_behaviour = wrong }",
            DiagnosticCode::InvalidEnum,
        ),
        (
            "gfx/entities/extra.asset",
            "entity = { name = test state = { event = { time = nope } } }",
            DiagnosticCode::InvalidNumber,
        ),
    ] {
        let ds = check(path, script);
        assert_eq!(count(&ds, code), 1, "{path} {ds:?}");
    }
    for (path, script) in [
        ("gfx/extra.asset", "sound = { name = test }"),
        ("sound/extra.asset", "entity = { name = test }"),
    ] {
        let ds = check(path, script);
        assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{path} {ds:?}");
    }
}
