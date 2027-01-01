use super::*;

#[test]
fn mission_preview_returns_renderer_ready_tree_data() {
    let (root, root_uri) = temp_workspace_dir();
    let output = SharedOutput::new();
    let reloaded = output.clone();
    let after_reload: ReadAction = Some(Box::new(move || {
        reloaded.wait_for(|message| message["id"] == 101)
    }));
    let input = ScriptedReader::new([
        (
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{},"initializationOptions":{"localisationLanguage":"english"}}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":format!("{root_uri}/localisation/titles_l_english.yml"),"languageId":"Localisation","version":1,"text":"l_english:\n a1_title:0 \"Alpha One\"\n a2_title:0 \"Alpha Two\"\n"}}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":format!("{root_uri}/localisation/titles.yml"),"languageId":"Localisation","version":1,"text":"l_french:\n a1_title:0 \"Titre un\"\n a2_title:0 \"Titre deux\"\nl_english:\n a2_title:0 \"Another English title\"\n"}}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","id":101,"method":"workspace/executeCommand","params":{"command":"pdc/reloadLocalisation","arguments":["French"]}}),
            None,
        ),
        (
            json!({"jsonrpc":"2.0","id":2,"method":"pdc/missionPreview","params":{"path":"missions/test.txt","uri":format!("{root_uri}/missions/test.txt"),"version":7,"text":"main_tree = {\n\tslot = 1\n\ta1 = { position = 1 icon = mission_alpha }\n\ta2 = { position = 2 required_missions = { a1 } }\n}\n\nbranch_tree = {\n\tslot = 2\n\tb1 = { position = 1 required_missions = { external_id } }\n}\n"}}),
            after_reload,
        ),
        (
            json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":{}}),
            None,
        ),
        (json!({"jsonrpc":"2.0","method":"exit"}), None),
    ]);
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(input, output.clone())
        .expect("transport");
    let responses = decode_frames(&output.bytes());
    let response = responses
        .iter()
        .find(|value| value["id"] == 2)
        .expect("mission preview response");
    let nodes = response["result"]["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 3);
    assert_eq!(
        response["result"]["documentUri"],
        format!("{root_uri}/missions/test.txt")
    );
    assert_eq!(response["result"]["documentVersion"], 7);
    // Pixel payloads are owned by the editor now: the preview response must
    // stay text-only while every node/arrow still carries its sprite identity
    // for the client-side textured run.
    assert!(
        response["result"].get("textures").is_none(),
        "the preview payload must not carry pixel data"
    );
    let arrows = response["result"]["arrows"].as_array().expect("arrows");
    assert!(
        arrows.iter().all(|arrow| arrow["texture"].is_string()),
        "every arrow must expose its sprite name"
    );
    assert!(
        arrows
            .iter()
            .all(|arrow| arrow["tree"] == 0 && arrow["from"] == 0),
        "the a1 -> a2 run must name both endpoint trees"
    );
    let a1 = nodes
        .iter()
        .find(|node| node["id"] == "a1")
        .expect("a1 node");
    assert!(a1["hasError"] == false);
    assert_eq!(a1["icon"], "mission_alpha");
    assert_eq!(a1["x"], 16.0);
    assert_eq!(a1["y"], 56.0);
    let a2 = nodes
        .iter()
        .find(|node| node["id"] == "a2")
        .expect("a2 node");
    assert!(a2["sourceRange"]["start"]["line"].is_u64());
    assert!(a2["sourceRange"]["start"]["character"].is_u64());
    assert!(a2["sourceRange"]["end"]["line"].is_u64());
    assert!(a2["sourceRange"]["end"]["character"].is_u64());
    assert_eq!(a2["required"], json!(["a1"]), "edges reachable from ids");
    // The entry's language header identifies both French titles in the open overlay.
    assert_eq!(a1["titleKey"], "a1_title");
    assert_eq!(a1["title"]["value"], "Titre un");
    assert_eq!(a1["title"]["language"], "l_french");
    let a2_title = nodes
        .iter()
        .find(|node| node["id"] == "a2")
        .expect("a2 node");
    assert_eq!(a2_title["title"]["value"], "Titre deux");
    let b1 = nodes
        .iter()
        .find(|node| node["id"] == "b1")
        .expect("b1 node");
    assert_eq!(b1["titleKey"], "b1_title");
    assert!(b1["title"].is_null(), "missing localisation key stays null");
    let arrows = response["result"]["arrows"].as_array().expect("arrows");
    assert_eq!(arrows.len(), 2, "a1->a2 vertical tiles plus end");
    assert!(arrows.iter().any(|a| a["glyph"] == "end"));
    let groups = response["result"]["groups"].as_array().expect("groups");
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().all(|group| {
        group["sourceRange"]["start"]["line"].is_u64()
            && group["sourceRange"]["end"]["character"].is_u64()
    }));
    // Cross-file prerequisite surfaces as an external stub, not a node.
    let external = response["result"]["external"].as_array().expect("external");
    assert_eq!(external.len(), 1);
    assert_eq!(external[0]["label"], "external_id");
    // The dangling cross-file reference is also reported as a diagnostic.
    let diagnostics = response["result"]["diagnostics"]
        .as_array()
        .expect("diagnostics");
    assert!(
        diagnostics
            .iter()
            .any(|d| d["mission"] == "b1" && d["severity"] == 1)
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn hover_card_serves_mission_sprite_and_texture_payloads() {
    let (root, root_uri) = temp_workspace_dir();
    // The texture catalog resolves against on-disk files: ship the four
    // textures the fixture sprites reference as minimal placeholder files
    // (the catalog indexes by name and extension; pixels stay client-side).
    let textures = root.join("gfx").join("interface").join("missions");
    fs::create_dir_all(&textures).expect("create texture directory");
    for name in [
        "mission_alpha",
        "mission_icons_frame",
        "mission_trigger",
        "mission_effect",
    ] {
        fs::write(textures.join(format!("{name}.dds")), b"placeholder").expect("texture file");
    }
    let gfx_text = "spriteTypes = {\n\
\t\tspriteType = {\n\
\t\t\tname = \"mission_alpha\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_alpha.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_mission_icons_frame\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_icons_frame.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"gfx_mission_trigger\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_trigger.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"gfx_mission_effect\"\n\
\t\t\ttexturefile = \"gfx/interface/missions/mission_effect.dds\"\n\
\t\t\tnoOfFrames = 3\n\
\t\t}\n\
}\n";
    let gfx_uri = format!("{root_uri}/interface/test_sprites.gfx");
    let mission_text = "main_tree = {\n\tslot = 1\n\tprobe = {\n\t\tposition = 1\n\t\ticon = mission_alpha\n\t\trequired_missions = { probe_upstream probe_missing }\n\t\ttrigger = { always = yes }\n\t\teffect = { add_stability = 1 }\n\t}\n}\n";
    let mission_uri = format!("{root_uri}/missions/test.txt");
    // The `probe_upstream` prerequisite lives in a second missions file: the
    // call-site card resolves through the symbol layer, not the hovered file.
    let upstream_text =
        "other_tree = {\n\tslot = 2\n\tprobe_upstream = {\n\t\tposition = 1\n\t}\n}\n";
    let upstream_uri = format!("{root_uri}/missions/other.txt");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":gfx_uri,"languageId":"eu4","version":1,"text":gfx_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":mission_uri,"languageId":"eu4","version":1,"text":mission_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":upstream_uri,"languageId":"eu4","version":1,"text":upstream_text}}}),
        // On the `probe` block-name token: the mission card.
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":2,"character":4}}}),
        // On the `mission_alpha` sprite definition name in the open .gfx.
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/hoverCard","params":{"textDocument":{"uri":gfx_uri},"position":{"line":2,"character":12}}}),
        // Inside a texturefile value in the open .gfx.
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/hoverCard","params":{"textDocument":{"uri":gfx_uri},"position":{"line":3,"character":25}}}),
        // On the root key: nothing cardable.
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/hoverCard","params":{"textDocument":{"uri":gfx_uri},"position":{"line":0,"character":5}}}),
        // On the `probe_upstream` reference in `required_missions`: the
        // referenced mission's card, resolved across files.
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":5,"character":26}}}),
        // Inside the trigger body: nothing cardable.
        json!({"jsonrpc":"2.0","id":7,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":6,"character":16}}}),
        // On the `icon` value: the sprite card, not the mission card.
        json!({"jsonrpc":"2.0","id":8,"method":"pdc/hoverCard","params":{"textDocument":{"uri":mission_uri},"position":{"line":4,"character":10}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/hover","params":{"textDocument":{"uri":mission_uri},"position":{"line":5,"character":26}}}),
        json!({"jsonrpc":"2.0","id":11,"method":"pdc/hoverCard","params":{"textureOnly":true,"textDocument":{"uri":mission_uri},"position":{"line":4,"character":10}}}),
        json!({"jsonrpc":"2.0","id":12,"method":"textDocument/hover","params":{"textDocument":{"uri":mission_uri},"position":{"line":2,"character":4}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let card = |id: i64| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap_or_else(|| panic!("hover card response {id}"))["result"]
            .clone()
    };

    assert_eq!(card(10)["pdcPreview"]["kind"], "mission");
    assert_eq!(card(10)["pdcPreview"]["location"]["uri"], upstream_uri);
    assert_eq!(card(10)["pdcPreview"]["id"], "probe_upstream");
    assert_eq!(
        card(12)["pdcPreview"]["prerequisiteIssues"],
        json!([["probe_missing", false]])
    );
    assert_eq!(card(11)["card"]["kind"], "sprite");

    // Mission card: the icon asset plus the fixed node chrome, all resolved
    // through the workspace catalog with project provenance.
    let mission = card(2);
    assert_eq!(mission["version"], 1);
    assert_eq!(mission["card"]["kind"], "mission");
    assert_eq!(mission["card"]["mission"]["id"], "probe");
    assert_eq!(mission["card"]["mission"]["icon"], "mission_alpha");
    assert_eq!(mission["card"]["mission"]["titleKey"], "probe_title");
    assert!(mission["card"]["mission"]["title"].is_null());
    assert_eq!(mission["card"]["asset"]["sprite"], "mission_alpha");
    assert!(
        mission["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path
                .replace('\\', "/")
                .ends_with("gfx/interface/missions/mission_alpha.dds"))
    );
    assert_eq!(mission["card"]["asset"]["rootKind"], "project");
    assert_eq!(mission["card"]["asset"]["extensionFallback"], false);
    assert!(
        mission["card"]["cardAssets"]["frame"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_icons_frame.dds"))
    );

    // Sprite card from the definition name.
    let sprite = card(3);
    assert_eq!(sprite["card"]["kind"], "sprite");
    assert_eq!(sprite["card"]["asset"]["sprite"], "mission_alpha");
    assert!(sprite["card"]["mission"].is_null());
    assert!(
        sprite["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_alpha.dds"))
    );

    // Texture card from a texturefile value.
    let texture = card(4);
    assert_eq!(texture["card"]["kind"], "texture");
    assert!(texture["card"]["asset"]["sprite"].is_null());
    assert!(
        texture["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_alpha.dds"))
    );
    assert_eq!(texture["card"]["asset"]["rootKind"], "project");

    // A non-asset position yields null, not an error.
    assert_eq!(card(5), serde_json::Value::Null);

    // The `probe_upstream` reference serves the referenced mission's card,
    // with the target's own icon facts from the other file.
    let upstream = card(6);
    assert_eq!(upstream["card"]["kind"], "mission");
    assert_eq!(upstream["card"]["mission"]["id"], "probe_upstream");
    assert!(upstream["card"]["mission"]["icon"].is_null());
    assert!(
        upstream["card"]["cardAssets"]["frame"]["path"]
            .as_str()
            .is_some_and(|path| path.contains("mission_icons_frame.dds"))
    );

    // A position inside the trigger body never cards.
    assert_eq!(card(7), serde_json::Value::Null);

    // The `icon` value falls through to the sprite card.
    let icon_sprite = card(8);
    assert_eq!(icon_sprite["card"]["kind"], "sprite");
    assert_eq!(icon_sprite["card"]["asset"]["sprite"], "mission_alpha");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn hover_card_serves_event_window_payload() {
    let (root, root_uri) = temp_workspace_dir();
    // Event-window chrome plus one event picture as placeholder files; the
    // second event's picture only exists under a GFX_-prefixed sprite name,
    // exercising the fallback probe.
    let interface = root.join("gfx").join("interface");
    let pictures = root.join("gfx").join("event_pictures");
    fs::create_dir_all(&interface).expect("create interface textures");
    fs::create_dir_all(&pictures).expect("create picture textures");
    for name in [
        "events_BG_top",
        "events_BG_middle",
        "events_BG_bottom_S",
        "events_BG_bottom_M",
        "events_BG_bottom_L",
        "event_button_547",
    ] {
        fs::write(interface.join(format!("{name}.dds")), b"placeholder").expect("texture file");
    }
    fs::write(pictures.join("demo_picture.dds"), b"placeholder").expect("texture file");
    let gfx_text = "spriteTypes = {\n\
\t\tspriteType = {\n\
\t\t\tname = \"demo_picture\"\n\
\t\t\ttexturefile = \"gfx/event_pictures/demo_picture.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_prefixed_picture\"\n\
\t\t\ttexturefile = \"gfx/event_pictures/demo_picture.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_top\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_top.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_middle\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_middle.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_bottom_S\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_bottom_S.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_bottom_M\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_bottom_M.dds\"\n\
\t\t}\n\
\t\tspriteType = {\n\
\t\t\tname = \"GFX_event_bg_bottom_L\"\n\
\t\t\ttexturefile = \"gfx/interface/events_BG_bottom_L.dds\"\n\
\t\t}\n\
\t\ttextSpriteType = {\n\
\t\t\tname = \"GFX_event_button_547\"\n\
\t\t\ttexturefile = \"gfx/interface/event_button_547.dds\"\n\
\t\t}\n\
}\n";
    let event_text = "normal_or_historical_nations = yes\n\
country_event = {\n\
\tid = demo_event.1\n\
\ttitle = \"demo_event.1.t\"\n\
\tdesc = \"demo_event.1.d\"\n\
\tpicture = demo_picture\n\
\tis_triggered_only = yes\n\
\toption = {\n\
\t\tname = \"demo_event.1.a\"\n\
\t\tcountry_event = { id = demo_event.2 }\n\
\t}\n\
\toption = {\n\
\t\tname = \"demo_event.1.b\"\n\
\t}\n\
}\n\
country_event = {\n\
\tid = demo_event.2\n\
\tpicture = prefixed_picture\n\
\toption = {\n\
\t\tname = \"demo_event.2.a\"\n\
\t}\n\
}\n";
    let gfx_uri = format!("{root_uri}/interface/test_event_sprites.gfx");
    let event_uri = format!("{root_uri}/events/test_events.txt");
    let loc_uri = format!("{root_uri}/localisation/test_l_english.yml");
    let long_desc = "Long event text ".repeat(64);
    let loc_text =
        format!("l_english:\n demo_event.1.d:0 \"{long_desc}\"\n demo_event.1.t:0 \"A title\"\n");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":gfx_uri,"languageId":"eu4","version":1,"text":gfx_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":event_uri,"languageId":"eu4","version":1,"text":event_text}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":loc_uri,"languageId":"localisation","version":1,"text":loc_text}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/hover","params":{"textDocument":{"uri":event_uri},"position":{"line":2,"character":9}}}),
        json!({"jsonrpc":"2.0","id":11,"method":"pdc/eventPreview","params":{"textDocument":{"uri":event_uri},"id":"demo_event.1"}}),
        json!({"jsonrpc":"2.0","id":12,"method":"textDocument/hover","params":{"textDocument":{"uri":event_uri},"position":{"line":9,"character":event_text.lines().nth(9).unwrap().find("demo_event.2").unwrap()+1}}}),
        // On the first block's `country_event` token: its event card.
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":1,"character":5}}}),
        // On the second block's `country_event` token: picture resolves only
        // via GFX_ prefix.
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":15,"character":5}}}),
        // On the `demo_event.2` reference inside the option effect: the
        // referenced event's card.
        json!({"jsonrpc":"2.0","id":4,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":9,"character":event_text.lines().nth(9).unwrap().find("demo_event.2").unwrap() + 1}}}),
        // On the `id` value inside the first block: nothing cardable.
        json!({"jsonrpc":"2.0","id":5,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":2,"character":6}}}),
        // On the root scalar: nothing cardable.
        json!({"jsonrpc":"2.0","id":6,"method":"pdc/hoverCard","params":{"textDocument":{"uri":event_uri},"position":{"line":0,"character":10}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let card = |id: i64| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap_or_else(|| panic!("hover card response {id}"))["result"]
            .clone()
    };

    assert_eq!(card(10)["pdcPreview"]["id"], "demo_event.1");
    assert_eq!(card(10)["pdcPreview"]["eventType"], "country_event");
    assert_eq!(card(10)["pdcPreview"]["title"], "A title");
    assert_eq!(
        card(10)["pdcPreview"]["titleSource"]["key"],
        "demo_event.1.t"
    );
    assert_eq!(
        card(10)["pdcPreview"]["missingLocalisation"],
        json!(["demo_event.1.a", "demo_event.1.b"])
    );
    let hover = card(10);
    let markdown = hover["contents"]["value"].as_str().unwrap();
    assert!(markdown.contains("| Field | Text |"), "{markdown}");
    assert!(
        markdown.contains(&format!("| [title]({loc_uri}#L3,2) | A title |")),
        "{markdown}"
    );
    assert!(
        markdown.ends_with(&format!(
            "Defined in [events/test_events.txt]({event_uri}#L3,7)"
        )),
        "{markdown}"
    );
    assert!(!markdown.contains("pdc-hover:"), "{markdown}");
    assert_eq!(card(12)["pdcPreview"]["id"], "demo_event.2");
    assert_eq!(card(11)["card"]["event"]["desc"]["value"], long_desc);
    assert_eq!(
        card(11)["card"]["event"]["sources"]["demo_event.1.d"]["uri"],
        loc_uri
    );

    // Event card: fields in source order, the picture asset, and the fixed
    // window chrome, all resolved through the workspace catalog.
    let event = card(2);
    assert_eq!(event["version"], 1);
    assert_eq!(event["card"]["kind"], "event");
    assert!(event["card"]["mission"].is_null());
    assert_eq!(event["card"]["event"]["id"], "demo_event.1");
    assert_eq!(event["card"]["event"]["picture"], "demo_picture");
    assert_eq!(event["card"]["event"]["titleKey"], "demo_event.1.t");
    assert_eq!(event["card"]["event"]["descKey"], "demo_event.1.d");
    let options = event["card"]["event"]["options"].as_array().unwrap();
    assert_eq!(options.len(), 2);
    assert_eq!(options[0]["nameKey"], "demo_event.1.a");
    assert_eq!(options[1]["nameKey"], "demo_event.1.b");
    assert_eq!(event["card"]["asset"]["sprite"], "demo_picture");
    assert!(event["card"]["asset"]["path"].as_str().is_some_and(|path| {
        path.replace('\\', "/")
            .ends_with("gfx/event_pictures/demo_picture.dds")
    }));
    assert_eq!(event["card"]["asset"]["rootKind"], "project");
    for (field, file) in [
        ("backgroundTop", "events_BG_top.dds"),
        ("backgroundMiddle", "events_BG_middle.dds"),
        ("backgroundBottomS", "events_BG_bottom_S.dds"),
        ("backgroundBottomM", "events_BG_bottom_M.dds"),
        ("backgroundBottomL", "events_BG_bottom_L.dds"),
        ("optionButton", "event_button_547.dds"),
    ] {
        assert!(
            event["card"]["cardAssets"][field]["path"]
                .as_str()
                .is_some_and(|path| path.contains(file)),
            "{field} must resolve to {file}"
        );
    }

    // The prefixed-picture fallback resolves through GFX_<name>.
    let fallback = card(3);
    assert_eq!(fallback["card"]["kind"], "event");
    assert_eq!(fallback["card"]["asset"]["sprite"], "GFX_prefixed_picture");
    // The event declares neither `title` nor `desc`: no keys are fabricated
    // for it — the <id>.t/<id>.d spellings are modder convention, not
    // engine defaults.
    assert!(fallback["card"]["event"]["titleKey"].is_null());
    assert!(fallback["card"]["event"]["descKey"].is_null());
    assert_eq!(
        fallback["card"]["event"]["options"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // The `demo_event.2` reference inside the option effect serves the
    // referenced event's card — the same payload as hovering its own block.
    let referenced = card(4);
    assert_eq!(referenced["card"]["kind"], "event");
    assert_eq!(referenced["card"]["event"]["id"], "demo_event.2");
    assert_eq!(
        referenced["card"]["asset"]["sprite"],
        "GFX_prefixed_picture"
    );

    // A position on the `id` value is the event definition's name token:
    // the generic icon card serves the bound picture texture there.
    let id_icon = card(5);
    assert_eq!(id_icon["card"]["kind"], "sprite");
    assert_eq!(id_icon["card"]["asset"]["sprite"], "demo_picture");
    // A non-event position yields null, not an error.
    assert_eq!(card(6), serde_json::Value::Null);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn hover_card_serves_icon_bound_definition_from_utf16_disk_source() {
    let (root, root_uri) = temp_workspace_dir();
    // One holy-order sprite with its texture on disk; the holy order
    // definition binds it through the icon binding family.
    let textures = root.join("gfx").join("interface").join("holy_orders");
    fs::create_dir_all(&textures).expect("create texture directory");
    fs::write(textures.join("golden_order_icon.dds"), b"placeholder").expect("texture file");
    let gfx_text = "# Éléments 🌍\nspriteTypes = {\n\
\t\tspriteType = {\n\
\t\t\tname = \"golden_order_icon\"\n\
\t\t\ttexturefile = \"gfx/interface/holy_orders/golden_order_icon.dds\"\n\
\t\t}\n\
}\n";
    fs::create_dir_all(root.join("interface")).expect("create interface directory");
    let gfx_bytes: Vec<_> = std::iter::once(0xfeff)
        .chain(gfx_text.encode_utf16())
        .flat_map(u16::to_be_bytes)
        .collect();
    fs::write(root.join("interface/test_icons.gfx"), gfx_bytes).expect("UTF-16BE sprites");
    let holy_text = "golden_order = {\n\ticon = golden_order_icon\n}\n";
    let holy_uri = format!("{root_uri}/common/holy_orders/holy.txt");
    let input = frames([
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"workspaceFolders":[{"uri":root_uri,"name":"test"}],"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":holy_uri,"languageId":"eu4","version":1,"text":holy_text}}}),
        // On the `golden_order` definition token: the generic icon card.
        json!({"jsonrpc":"2.0","id":2,"method":"pdc/hoverCard","params":{"textDocument":{"uri":holy_uri},"position":{"line":0,"character":3}}}),
        // On the `icon` value: the ordinary sprite card.
        json!({"jsonrpc":"2.0","id":3,"method":"pdc/hoverCard","params":{"textDocument":{"uri":holy_uri},"position":{"line":1,"character":10}}}),
        json!({"jsonrpc":"2.0","id":9,"method":"shutdown","params":{}}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let mut output = Vec::new();
    let mut server = eu4_server(InitializeOptions).expect("embedded rules");
    server
        .run_transport(Cursor::new(input), &mut output)
        .expect("transport");
    let responses = decode_frames(&output);
    let card = |id: i64| {
        responses
            .iter()
            .find(|value| value["id"] == id)
            .unwrap_or_else(|| panic!("hover card response {id}"))["result"]
            .clone()
    };

    let definition = card(2);
    assert_eq!(definition["version"], 1);
    assert_eq!(definition["card"]["kind"], "sprite");
    assert_eq!(definition["card"]["asset"]["sprite"], "golden_order_icon");
    assert!(
        definition["card"]["asset"]["path"]
            .as_str()
            .is_some_and(|path| path
                .replace('\\', "/")
                .ends_with("gfx/interface/holy_orders/golden_order_icon.dds"))
    );
    assert_eq!(definition["card"]["asset"]["rootKind"], "project");

    let value = card(3);
    assert_eq!(value["card"]["kind"], "sprite");
    assert_eq!(value["card"]["asset"]["sprite"], "golden_order_icon");
    fs::remove_dir_all(root).expect("cleanup");
}
