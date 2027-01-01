use super::support::*;
use text::AbsPath;

#[test]
fn workspace_search_merges_types_and_overlays_before_stopping_or_filtering() {
    use std::ops::ControlFlow;

    let root = temp_root("ranked-workspace");
    for (path, data) in [
        (
            "events/a.txt",
            "country_event = { id = chime.1 }\ncountry_event = { id = echo.1 }",
        ),
        (
            "common/scripted_effects/a.txt",
            "CHESS = { }\ncatch_up = { }\ncash = { }",
        ),
    ] {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    host.open_document(
        DocumentId::new("file:///tmp/events/extra.txt"),
        1,
        "country_event = { id = chef.1 }\ncountry_event = { id = choir.1 }".to_owned(),
        None,
    )
    .unwrap();
    let snapshot = host.snapshot();
    let symbols = workspace_symbols(&snapshot, " CH ");
    assert_eq!(
        symbols
            .iter()
            .map(|symbol| symbol.name.as_str())
            .collect::<Vec<_>>(),
        [
            "chef.1", "CHESS", "chime.1", "choir.1", "catch_up", "echo.1", "cash"
        ]
    );
    let mut filtered = Vec::new();
    crate::visit_workspace_symbols_by_kind(
        &snapshot,
        "ch",
        &CancellationToken::new(),
        |kind| kind == symbols[0].kind,
        |symbol| {
            filtered.push(symbol.name);
            ControlFlow::Continue(())
        },
    )
    .unwrap();
    assert_eq!(filtered, ["chef.1", "chime.1", "choir.1", "echo.1"]);
    let all = workspace_symbols(&snapshot, "");
    assert_eq!(
        all.iter()
            .map(|symbol| symbol.name.as_str())
            .collect::<Vec<_>>(),
        [
            "cash", "catch_up", "chef.1", "CHESS", "chime.1", "choir.1", "echo.1"
        ]
    );
    let token = CancellationToken::new();
    let mut seen = 0;
    assert!(
        crate::visit_workspace_symbols(&snapshot, "", &token, |_| {
            token.cancel();
            seen += 1;
            ControlFlow::Continue(())
        })
        .is_err()
    );
    assert_eq!(seen, 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unresolved_symbol_is_diagnosed_without_a_definition() {
    let (host, id) =
        snapshot("country_event = { immediate = { country_event = { id = missing.1 } } }\n");
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .any(|item| item.code == DiagnosticCode::UnresolvedReference)
    );
    assert!(definition(&host.snapshot(), &id, 8).is_empty());
}

#[test]
fn navigation_and_rename_include_references_inside_quoted_script() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-quoted-nav-{nonce}"));
    let definitions = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions).expect("definition directory");
    std::fs::write(
        definitions.join("00_quoted_navigation.txt"),
        "for_variable_amount = { [[variable] $effect$ ] }\n",
    )
    .expect("workspace dynamic definition");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots()
        .expect("scan workspace definitions");
    let id = DocumentId::new("file:///tmp/events/quoted-navigation.txt");
    let text = concat!(
        "country_event = { id = quoted_target.1 }\n",
        "country_event = { id = quoted_caller.1 immediate = { ",
        "for_variable_amount = { variable = count effect = \"country_event = { id = quoted_target.1 }\" } } }\n",
    );
    // The legacy fixture uses its generic fallback reference. The production
    // IR fixture uses the game's event command and preserves all navigation assertions.
    let text = { text.to_owned() };
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open quoted navigation fixture");
    let reference_start =
        u32::try_from(text.rfind("quoted_target.1").expect("reference")).expect("reference offset");
    let definition_start = u32::try_from(text.find("quoted_target.1").expect("definition"))
        .expect("definition offset");
    let snapshot = host.snapshot();

    // The narrower list cache cannot stand in for navigation, which needs
    // the reference inside the template argument below.
    let outline = document_symbols(&snapshot, &id);
    assert!(
        outline
            .iter()
            .any(|symbol| symbol.name == "quoted_target.1")
    );
    assert_eq!(workspace_symbols(&snapshot, "quoted_target.1").len(), 1);
    let targets = definition(&snapshot, &id, reference_start + 1);
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(targets[0].range.start(), definition_start);

    let locations = references(&snapshot, &id, reference_start + 1, true);
    assert!(
        locations
            .iter()
            .any(|location| location.range.start() == definition_start),
        "missing declaration: {locations:?}"
    );
    assert!(
        locations
            .iter()
            .any(|location| location.range.start() == reference_start),
        "missing quoted reference: {locations:?}"
    );

    let prepared = prepare_rename(&snapshot, &id, reference_start + 1).expect("prepare rename");
    assert_eq!(prepared.range.start(), reference_start);
    let edit = rename(&snapshot, &id, reference_start + 1, "renamed_target.1")
        .expect("rename quoted reference");
    assert!(
        edit.edits
            .iter()
            .any(|item| item.location.range.start() == definition_start),
        "missing definition edit: {edit:?}"
    );
    assert!(
        edit.edits
            .iter()
            .any(|item| item.location.range.start() == reference_start),
        "missing quoted reference edit: {edit:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn references_find_quoted_script_symbols_in_unopened_workspace_files() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-quoted-disk-nav-{nonce}"));
    let events = root.join("events");
    let scripted_effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&events).expect("events directory");
    std::fs::create_dir_all(&scripted_effects).expect("scripted effects directory");
    std::fs::write(
        scripted_effects.join("00_quoted_navigation.txt"),
        "for_variable_amount = { [[variable] $effect$ ] }\n",
    )
    .expect("workspace dynamic definition");
    let definition_path = events.join("definition.txt");
    let reference_path = events.join("reference.txt");
    let definition_text = "country_event = { id = quoted_disk.1 }\n";
    let reference_text = concat!(
        "country_event = { id = quoted_disk_caller.1 immediate = { ",
        "for_variable_amount = { variable = count effect = \"country_event = { id = quoted_disk.1 }\" } } }\n",
    );
    let reference_text = { reference_text.to_owned() };
    std::fs::write(&definition_path, definition_text).expect("definition file");
    std::fs::write(&reference_path, reference_text).expect("reference file");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan workspace");
    let id = DocumentId::new("file:///tmp/events/quoted-disk-definition.txt");
    host.open_document(
        id.clone(),
        1,
        definition_text.to_owned(),
        Some(AbsPath::normalize(&definition_path)),
    )
    .expect("open definition");
    let position = u32::try_from(definition_text.find("quoted_disk.1").expect("definition") + 1)
        .expect("position");

    let locations = references(&host.snapshot(), &id, position, false);

    assert!(
        locations.iter().any(|location| {
            location.document.is_none()
                && location
                    .path
                    .as_ref()
                    .is_some_and(|path| path.as_str().eq_ignore_ascii_case("events/reference.txt"))
        }),
        "unopened quoted reference missing: {locations:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn workspace_symbol_visits_keep_rank_and_active_winners_after_an_edit() {
    use std::ops::ControlFlow;

    let (mut host, id) = snapshot(concat!(
        "country_event = { id = cheese.1 }\n",
        "country_event = { id = chess.1 }\n",
        "country_event = { id = cheese.1 }\n",
        "country_event = { id = chime.1 }\n",
        "country_event = { id = echo.1 }\n",
        "country_event = { id = catch.1 }\n",
        "country_event = { id = cash.1 }\n",
        "country_event = { id = cocoa.1 }\n",
    ));
    let before = host.snapshot();
    let symbols = workspace_symbols(&before, " CH ");
    assert_eq!(
        symbols.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
        [
            "cheese.1", "chess.1", "chime.1", "catch.1", "echo.1", "cash.1"
        ]
    );
    assert_eq!(symbols[0].range.start(), 0);
    let mut first = Vec::new();
    crate::visit_workspace_symbols(&before, "ch", &CancellationToken::new(), |symbol| {
        first.push(symbol);
        if first.len() == 2 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .unwrap();
    assert_eq!(first, symbols[..2]);
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            "country_event = { id = changed.2 }",
        )],
    )
    .unwrap();
    let now = workspace_symbols(&host.snapshot(), "ch");
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].name, "changed.2");
    assert_eq!(workspace_symbols(&before, "ch"), symbols);
}

#[test]
fn duplicate_events_resolve_first_and_warn_at_the_later_definition() {
    let text = "country_event = { id = duplicate.1 }\ncountry_event = { id = duplicate.1 }\ncountry_event = { immediate = { country_event = { id = duplicate.1 } } }\n";
    let (host, id) = snapshot(text);
    let snapshot = host.snapshot();
    let second_name =
        u32::try_from("country_event = { id = duplicate.1 }\ncountry_event = { id = ".len())
            .expect("second name offset");
    let shadows: Vec<_> = diagnostics(&snapshot, &id)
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
    // Duplicate event registration leaves the first definition active.
    let reference = u32::try_from(text.rfind("duplicate.1").unwrap() + 1).unwrap();
    let locations = definition(&snapshot, &id, reference);
    assert_eq!(
        locations.len(),
        1,
        "expected a single registration: {locations:?}"
    );
    assert!(locations[0].range.start() < second_name);
    // Rename stays guarded: renaming one duplicate would strand the other.
    assert_eq!(
        prepare_rename(&snapshot, &id, reference).expect_err("ambiguous symbol"),
        RenameError::Ambiguous
    );
}

#[test]
fn navigation_and_hover_use_local_event_definition() {
    let text = "country_event = { id = test.1 }\ncountry_event = { immediate = { country_event = { id = test.1 } } }\n";
    let (host, id) = snapshot(text);
    let snapshot = host.snapshot();
    let symbols = document_symbols(&snapshot, &id);
    assert_eq!(symbols.len(), 1);
    let reference = u32::try_from(text.rfind("test.1").unwrap() + 1).unwrap();
    let definition_location = definition(&snapshot, &id, reference);
    assert_eq!(definition_location.len(), 1);
    let definition_name_start =
        u32::try_from(text.find("test.1").expect("definition name")).expect("offset");
    assert_eq!(
        definition_location[0].range,
        TextRange::new(definition_name_start, definition_name_start + 6)
            .expect("definition name range")
    );
    assert!(hover(&snapshot, &id, reference).is_some());
    let references = references(&snapshot, &id, reference, true);
    assert_eq!(references.len(), 2);
    assert!(references.iter().any(|location| {
        location.range
            == TextRange::new(definition_name_start, definition_name_start + 6)
                .expect("definition name range")
    }));
    assert!(!workspace_symbols(&snapshot, "test").is_empty());
    assert!(TextRange::new(0, 1).is_some());
}

#[test]
fn navigation_targets_the_name_in_an_indexed_definition() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-navigation-{nonce}"));
    let definitions = root.join("events");
    fs::create_dir_all(&definitions).expect("event directory");
    let definition_path = definitions.join("definitions.txt");
    let definition_text = "country_event = { id = indexed.1 }\n";
    fs::write(&definition_path, definition_text).expect("event definition");

    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan event definition");

    let id = DocumentId::new("file:///tmp/events/use.txt");
    let use_text = "country_event = { immediate = { country_event = { id = indexed.1 } } }\n";
    let position =
        u32::try_from(use_text.find("indexed.1").expect("event reference")).expect("offset");
    host.open_document(id.clone(), 1, use_text.to_owned(), None)
        .expect("open event reference");

    let location = definition(&host.snapshot(), &id, position)
        .into_iter()
        .next()
        .expect("indexed definition location");
    let name_start =
        u32::try_from(definition_text.find("indexed.1").expect("definition name")).expect("offset");
    assert_eq!(
        location.range,
        TextRange::new(name_start, name_start + 9).expect("definition name range")
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn gfx_sprite_families_and_mesh_font_kinds_are_symbolized() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-gfx-symbols-{nonce}"));
    let interface_dir = root.join("interface");
    fs::create_dir_all(&interface_dir).expect("interface directory");
    fs::write(
        interface_dir.join("golden.gfx"),
        concat!(
            "spriteTypes = {\n",
            "\tspriteType = { name = \"GFX_plain\" texturefile = \"gfx/a.dds\" }\n",
            "\ttextSpriteType = { name = \"GFX_text\" texturefile = \"gfx/a.dds\" }\n",
            "\tprogressbartype = { name = \"GFX_bar\" texturefile = \"gfx/a.dds\" }\n",
            "\tcorneredTileSpriteType = { name = \"GFX_tile\" texturefile = \"gfx/a.dds\" }\n",
            "\tmaskedShieldType = { name = \"GFX_shield\" texturefile = \"gfx/a.dds\" }\n",
            "\tframeAnimatedSpriteType = { name = \"GFX_flame\" texturefile = \"gfx/a.dds\" }\n",
            "}\n",
            "objectTypes = {\n",
            "\tpdxmesh = { name = \"golden_mesh\" file = \"gfx/m.mesh\" }\n",
            "}\n",
        ),
    )
    .expect("write golden gfx");
    // The vanilla chat fonts file numbers its root key `2-bitmapfonts`.
    fs::write(
        interface_dir.join("chatfonts.gfx"),
        "2-bitmapfonts = {\n\tbitmapfont = { name = \"chat_font\" path = \"gfx/fonts/standard\" }\n}\n",
    )
    .expect("write chat fonts");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan gfx roots");
    let golden_gfx = DocumentId::new("file:///interface/golden.gfx");
    host.open_document(
        golden_gfx.clone(),
        1,
        fs::read_to_string(interface_dir.join("golden.gfx")).expect("golden gfx text"),
        Some(AbsPath::normalize(&interface_dir.join("golden.gfx"))),
    )
    .expect("open golden gfx");
    let chatfonts = DocumentId::new("file:///interface/chatfonts.gfx");
    host.open_document(
        chatfonts.clone(),
        1,
        fs::read_to_string(interface_dir.join("chatfonts.gfx")).expect("chat fonts text"),
        Some(AbsPath::normalize(&interface_dir.join("chatfonts.gfx"))),
    )
    .expect("open chat fonts");
    let snapshot = host.snapshot();

    let mut kinds: Vec<(String, String)> = Vec::new();
    for document in [&golden_gfx, &chatfonts] {
        for symbol in document_symbols(&snapshot, document) {
            kinds.push((symbol.name.clone(), symbol.kind.clone()));
        }
    }
    let sprite_names = kinds
        .iter()
        .filter(|(_, kind)| kind == "sprite")
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        sprite_names,
        [
            "GFX_plain",
            "GFX_text",
            "GFX_bar",
            "GFX_tile",
            "GFX_shield",
            "GFX_flame"
        ],
        "all six GUI sprite kinds share the sprite symbol kind"
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|(_, kind)| kind == "object")
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["golden_mesh"]
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|(_, kind)| kind == "bitmap_font")
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["chat_font"],
        "the numbered `2-bitmapfonts` root key still symbolizes its fonts"
    );

    // The shared engine namespace means a mission icon resolves across kinds.
    let missions_dir = root.join("missions");
    fs::create_dir_all(&missions_dir).expect("missions directory");
    let mission_text = "golden_tree = {\n\tslot = 0\n\tgm_step = {\n\t\ticon = GFX_flame\n\t\tposition = 1\n\t}\n}\n";
    let mission_id = DocumentId::new("file:///missions/golden_mission.txt");
    host.open_document(
        mission_id.clone(),
        1,
        mission_text.to_owned(),
        Some(AbsPath::normalize(&missions_dir.join("golden_mission.txt"))),
    )
    .expect("open mission reference");
    let snapshot = host.snapshot();
    let position =
        u32::try_from(mission_text.find("GFX_flame").expect("icon reference")).expect("offset");
    let targets = definition(&snapshot, &mission_id, position);
    assert_eq!(targets.len(), 1, "mission icon resolves to the sprite");
    let references = references(&snapshot, &mission_id, position, true);
    assert_eq!(references.len(), 2, "definition plus mission use");

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn generated_symbol_from_two_bindings_refuses_partial_rename() {
    let (mut host, id) = snapshot(
        "country_event = { id = target.1 immediate = { use_target = { PREFIX = target NUMBER = 1 } } }\n",
    );
    let defs = DocumentId::new("file:///tmp/common/scripted_effects/affix_nav.txt");
    host.open_document(
        defs,
        1,
        "use_target = { country_event = { id = $PREFIX$.$NUMBER$ } }".to_owned(),
        None,
    )
    .unwrap();
    let text = "country_event = { id = target.1 immediate = { use_target = { PREFIX = target NUMBER = 1 } } }\n";
    assert_eq!(
        rename(
            &host.snapshot(),
            &id,
            text.find("target.1").unwrap() as u32,
            "new.1"
        )
        .unwrap_err(),
        RenameError::Incomplete
    );
}

#[test]
fn whole_operand_script_references_use_full_parent_and_exact_source_map() {
    let text = "country_event = { id = whole.1 immediate = { use_block = { BODY = \"{ country_event = { id = whole.1 } }\" } } }\n";
    let (mut host, id) = snapshot(text);
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/whole_operand_nav.txt"),
        1,
        "use_block = { hidden_effect = $BODY$ }".to_owned(),
        None,
    )
    .unwrap();
    let reference = text.rfind("whole.1").unwrap() as u32;
    let targets = definition(&host.snapshot(), &id, reference);
    assert_eq!(targets.len(), 1, "{targets:?}");
    let edits = rename(&host.snapshot(), &id, reference, "changed.1").unwrap();
    assert_eq!(edits.edits.len(), 2, "{edits:?}");
    for edit in edits.edits {
        assert_eq!(
            &text[edit.location.range.start() as usize..edit.location.range.end() as usize],
            "whole.1"
        );
    }
}

#[test]
fn symbolic_forwarding_keeps_independent_concrete_reference_arguments() {
    let text = "outer = { inner = { EVENT = fixed.1 DAYS = $DAYS$ } } inner = { country_event = { id = $EVENT$ days = $DAYS$ } }";
    let (mut host, _) = snapshot("country_event = { id = fixed.1 }");
    let id = DocumentId::new("file:///tmp/common/scripted_effects/partial_forward.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    let cursor = text.find("fixed.1").unwrap() as u32;
    let locations = definition(&host.snapshot(), &id, cursor);
    assert_eq!(
        locations.len(),
        1,
        "a symbolic DAY must not erase the independent EVENT reference: {locations:?}"
    );
}

#[test]
fn parse_frontier_retains_proved_prefix_navigation_and_rejection() {
    let (mut host, _) = snapshot("country_event = { id = prefix.1 }");
    let definition_source =
        "prefix_owned = { country_event = { id = $EVENT$ days = 1 } add_prestige = wrong\n"
            .to_owned()
            + &"add_prestige = 1\n".repeat(10_000)
            + "}";
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/prefix_owned.txt"),
        1,
        definition_source,
        None,
    )
    .unwrap();
    let text =
        "country_event = { id = prefix.2 immediate = { prefix_owned = { EVENT = prefix.1 } } }";
    let id = DocumentId::new("file:///tmp/events/prefix_owned.txt");
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    let view = host.snapshot();
    let values = diagnostics(&view, &id);
    assert!(
        values
            .iter()
            .any(|item| item.code == DiagnosticCode::AnalysisIncomplete),
        "{values:?}"
    );
    assert!(
        values
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidValue),
        "an earlier rejection remains a proof: {values:?}"
    );
    assert_eq!(
        definition(&view, &id, text.rfind("prefix.1").unwrap() as u32).len(),
        1,
        "a tail parse limit cannot erase a proved reference before the frontier"
    );
}

mod dynamic;

#[test]
fn probing_symbol_kinds_matches_retained_definition_order_and_ascii_folding() {
    let root = temp_root("symbol-kind-buckets");
    for (path, text) in [
        ("common/scripted_effects/a.txt", "MiXeD = { }\nmixed = { }"),
        ("common/scripted_triggers/a.txt", "MIXED = { always = yes }"),
        ("events/a.txt", "country_event = { id = mixed.1 }"),
        (
            "localisation/a_l_english.yml",
            "l_english:\n mixed:0 \"text\"\n only_key:0 \"text\"\n",
        ),
    ] {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let snapshot = host.snapshot();
    for name in [
        "mixed",
        "MIXED",
        "MiXeD",
        "MIXED.1",
        "only_key",
        "",
        "no-such-name",
    ] {
        let mut expected = Vec::<String>::new();
        for definition in snapshot.index().definitions_iter() {
            if definition.active
                && definition.name.eq_ignore_ascii_case(name)
                && !definition.kind.eq_ignore_ascii_case("localisation")
                && !expected
                    .iter()
                    .any(|kind| kind.eq_ignore_ascii_case(&definition.kind))
            {
                expected.push(definition.kind.to_string());
            }
        }
        expected.sort();
        assert_eq!(
            crate::symbol_kinds_for_name(&snapshot, name),
            expected,
            "{name}"
        );
    }
    assert_eq!(crate::symbol_kinds_for_name(&snapshot, "mixed").len(), 2);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn workspace_search_reuses_only_unchanged_index_names() {
    use crate::name_search::SearchNames;
    use std::sync::Arc;

    let root = temp_root("name-search-revisions");
    let file = root.join("common/scripted_effects/effects.txt");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "disk_chime = { }\nother_cheese = { }").unwrap();
    std::fs::create_dir_all(root.join("localisation")).unwrap();
    std::fs::write(
        root.join("localisation/names_l_english.yml"),
        "l_english:\n stable_title:0 \"Title\"\n",
    )
    .unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let before = host.snapshot();
    let search = SearchNames::for_snapshot(&before);
    let find = |snapshot| {
        workspace_symbols(snapshot, "chi")
            .into_iter()
            .map(|s| s.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(find(&before), ["disk_chime"]);
    host.open_document(
        DocumentId::new("file:///tmp/common/scripted_effects/temp.txt"),
        1,
        "other_chirp = { }".to_owned(),
        None,
    )
    .unwrap();
    let open = host.snapshot();
    assert!(Arc::ptr_eq(&search, &SearchNames::for_snapshot(&open)));
    assert_eq!(find(&open), ["disk_chime", "other_chirp"]);
    std::fs::write(&file, "disk_chief = { }\nother_cheese = { }\n").unwrap();
    host.apply_disk_file_changes(&[engine::DiskFileChange::new(
        AbsPath::normalize(&file),
        engine::DiskFileChangeKind::Changed,
    )])
    .unwrap();
    let after = host.snapshot();
    let changed = SearchNames::for_snapshot(&after);
    assert!(!Arc::ptr_eq(&search, &changed));
    assert_eq!(find(&after), ["disk_chief", "other_chirp"]);
    assert!(search.shares_kind(&changed, "localisation"));
    assert!(!search.shares_kind(&changed, "scripted_effect"));
    assert_eq!(find(&before), ["disk_chime"]);
    assert_eq!(find(&open), ["disk_chime", "other_chirp"]);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disk_template_search_matches_full_projection_with_evicted_syntax_and_new_owners() {
    use crate::resolution::{all_semantics, disk_template_definitions};
    use crate::support::overlay_file_ids;

    let root = temp_root("disk-template-search");
    let caller = root.join("events/use.txt");
    let owners = root.join("common/scripted_effects/owners.txt");
    std::fs::create_dir_all(caller.parent().unwrap()).unwrap();
    std::fs::create_dir_all(owners.parent().unwrap()).unwrap();
    let text = r#"country_event = { id = calls.1 immediate = {
        disk_inject = { BODY = "set_country_flag = injected_disk_name" }
        static_effect = yes
    } }"#;
    std::fs::write(&caller, text).unwrap();
    std::fs::write(
        root.join("events/use_live.txt"),
        r#"country_event = { id = calls.2 immediate = {
        live_inject = { BODY = "save_event_target_as = injected_overlay_name" }
    } }"#,
    )
    .unwrap();
    std::fs::write(
        &owners,
        "disk_inject = { $BODY$ }\nstatic_effect = { add_prestige = 1 }",
    )
    .unwrap();
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let _ = host.evict_source_frontends(&|_| false);
    assert!(
        host.snapshot()
            .resident_file_states()
            .all(|(_, state)| state.parsed().is_none() && state.hir().is_none())
    );
    let check = |snapshot: &AnalysisSnapshot, expected: &[&str]| {
        let token = CancellationToken::new();
        let overlays = overlay_file_ids(snapshot);
        let result = disk_template_definitions(snapshot, &overlays, &token).unwrap();
        let full = all_semantics(snapshot, &token).unwrap();
        let projected = full
            .definitions()
            .filter(|item| item.location.document.is_none())
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(*result, projected);
        let mut names = result
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(names, expected);
        for symbol in projected {
            let text = snapshot.source_text(symbol.location.file.unwrap()).unwrap();
            assert_eq!(
                &text[symbol.selection_range.start() as usize
                    ..symbol.selection_range.end() as usize],
                symbol.name
            );
        }
        result
    };
    let first = host.snapshot();
    let original = check(&first, &["injected_disk_name"]);
    let id = DocumentId::new("file:///tmp/common/scripted_effects/live_inject.txt");
    host.open_document(id.clone(), 1, "live_inject = { $BODY$ }".to_owned(), None)
        .unwrap();
    check(
        &host.snapshot(),
        &["injected_disk_name", "injected_overlay_name"],
    );
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange::full(
            "live_inject = { add_prestige = 1 }",
        )],
    )
    .unwrap();
    check(&host.snapshot(), &["injected_disk_name"]);
    host.apply_document_changes(
        &id,
        3,
        &[engine::TextChange::full("live_inject = { $BODY$ }")],
    )
    .unwrap();
    check(
        &host.snapshot(),
        &["injected_disk_name", "injected_overlay_name"],
    );
    host.close_document(&id).unwrap();
    let restored = check(&host.snapshot(), &["injected_disk_name"]);
    assert!(std::sync::Arc::ptr_eq(&restored, &original));
    std::fs::write(
        &caller,
        text.replace("injected_disk_name", "injected_disk_next"),
    )
    .unwrap();
    host.apply_disk_file_changes(&[engine::DiskFileChange::new(
        AbsPath::normalize(&caller),
        engine::DiskFileChangeKind::Changed,
    )])
    .unwrap();
    let refreshed = check(&host.snapshot(), &["injected_disk_next"]);
    assert!(!std::sync::Arc::ptr_eq(&refreshed, &original));
    check(&first, &["injected_disk_name"]);
    std::fs::remove_dir_all(root).unwrap();
}
