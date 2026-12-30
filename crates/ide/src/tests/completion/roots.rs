use super::*;

#[test]
fn event_file_root_offers_all_entries_with_correct_shapes() {
    // An empty event file offers the four real entry keys: two repeatable event blocks,
    // the namespace header, and the normal-or-historical-nations switch.
    let (_host, id, snapshot) = first_party_document("events/root-entries.txt", "\n");
    let result = complete(&snapshot, &id, 0);
    let by_label = |label: &str| result.items.iter().find(|item| item.label == label);
    for label in [
        "country_event",
        "province_event",
        "namespace",
        "normal_or_historical_nations",
    ] {
        assert!(
            by_label(label).is_some(),
            "event entry `{label}` missing: {:?}",
            result.items
        );
    }
    assert_eq!(
        by_label("country_event")
            .expect("country_event")
            .insert_text,
        "country_event = {\n\t$0\n}",
        "block entries must insert a skeleton: {result:?}"
    );
    assert_eq!(
        crate::snippet_plain_text(&by_label("namespace").expect("namespace").insert_text),
        "namespace = ",
        "leaf entries must insert only the assignment: {result:?}"
    );
    assert_eq!(
        by_label("normal_or_historical_nations")
            .expect("normal_or_historical_nations")
            .insert_text,
        "normal_or_historical_nations = $0",
        "leaf entries must insert only the assignment: {result:?}"
    );
}

#[test]
fn event_file_root_leaf_entry_completes_its_value_domain() {
    // `normal_or_historical_nations = ` picks yes/no from the entry's value domain.
    let text = "normal_or_historical_nations = \n";
    let (_host, id, snapshot) = first_party_document("events/root-leaf-value.txt", text);
    let position = u32::try_from(text.find("= ").expect("assignment") + 2).expect("position");
    let result = complete(&snapshot, &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert_eq!(labels, vec!["no", "yes"], "{result:?}");

    // A namespace declaration has no value domain: its value is free text.
    let text2 = "namespace = \n";
    let (_host2, id2, snapshot2) = first_party_document("events/root-leaf-value-2.txt", text2);
    let position2 = u32::try_from(text2.find("= ").expect("assignment") + 2).expect("position");
    let result2 = complete(&snapshot2, &id2, position2);
    assert!(
        result2.items.is_empty(),
        "namespace has no static value domain: {result2:?}"
    );
}

#[test]
fn event_file_root_repeats_blocks_but_not_single_declarations() {
    // Vanilla declares multiple namespaces in the same event file. The IR preserves that
    // repeatable declaration; the retained legacy fixture still treats it as a singleton.
    let text = "namespace = ns\ncountry_event = { id = ns.1 }\n\n";
    let (_host, id, snapshot) = first_party_document("events/root-gap.txt", text);
    let position = u32::try_from(text.find("\n\n").expect("root gap") + 1).expect("position");
    let result = complete(&snapshot, &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"country_event") && labels.contains(&"province_event"),
        "event blocks must stay scaffoldable: {labels:?}"
    );
    assert_eq!(
        labels.contains(&"namespace"),
        !snapshot.ir().files.is_empty(),
        "namespace cardinality must follow the selected declaration: {labels:?}"
    );
    assert!(
        labels.contains(&"normal_or_historical_nations"),
        "the undeclared file switch must stay available: {labels:?}"
    );

    // The same rule family keeps decisions wrappers non-repeatable.
    let text2 = "country_decisions = {}\n";
    let (_host2, id2, snapshot2) = first_party_document("decisions/root-gap.txt", text2);
    let position2 = u32::try_from(text2.find("}\n").expect("tail") + 2).expect("position");
    let result2 = complete(&snapshot2, &id2, position2);
    assert!(
        result2
            .items
            .iter()
            .all(|item| item.label != "country_decisions"),
        "an already-declared wrapper must not be re-offered: {result2:?}"
    );
}

#[test]
fn on_action_event_block_completion_excludes_namespace_headers() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-event-symbols-{nonce}"));
    fs::create_dir_all(root.join("events")).expect("event directory");
    fs::create_dir_all(root.join("common").join("on_actions")).expect("on_action directory");
    let event_text = concat!(
        "namespace = flavor_x\n",
        "country_event = {\n",
        "\tid = flavor_x.1\n",
        "\ttitle = t\n",
        "\tdesc = d\n",
        "\toption = { name = a }\n",
        "}\n",
    );
    fs::write(root.join("events/flavor_x.txt"), event_text).expect("write event document");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("index event document");
    let id = DocumentId::new("file:///tmp/common/on_actions/completion.txt");
    let text = "on_startup = {\n  events = {\n    \n  }\n}\n";
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "common/on_actions/completion.txt",
        ))),
    )
    .expect("open on_action document");
    let snapshot = host.snapshot();
    let position =
        u32::try_from(text.find("    \n").expect("blank events body") + 4).expect("position");
    let result = complete(&snapshot, &id, position);
    let labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    assert!(
        labels.contains(&"flavor_x.1"),
        "the indexed event id must complete: {labels:?}"
    );
    assert!(
        !labels.contains(&"namespace"),
        "the namespace header must not be indexed as an event: {labels:?}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn on_action_file_root_offers_declared_actions() {
    use std::path::PathBuf;

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/common/on_actions/root-entries.txt");
    host.open_document(
        id.clone(),
        1,
        "\n".to_owned(),
        Some(AbsPath::normalize(&PathBuf::from(
            "common/on_actions/root-entries.txt",
        ))),
    )
    .expect("open on_action document");
    let result = complete(&host.snapshot(), &id, 0);
    let by_label = |label: &str| result.items.iter().find(|item| item.label == label);
    let snapshot = host.snapshot();
    let expected_count: usize = {
        let ir = snapshot.ir();
        ir.enums
            .iter()
            .filter(|info| ir.strings().resolve(info.name).starts_with("on_actions_"))
            .map(|info| info.rows.len())
            .sum::<usize>()
            + ir.schema(ir.schema_by_name("on_actions_file").unwrap())
                .exact
                .len()
    };
    assert_eq!(
        result.items.len(),
        expected_count,
        "the root must expose exactly the declared on_action keys"
    );
    for label in ["on_startup", "on_religion_change", "on_battle_won_unit"] {
        assert!(
            by_label(label).is_some(),
            "on_action root `{label}` missing: {:?}",
            result.items
        );
    }
    assert!(
        by_label("add_stability").is_none(),
        "effect keys must not leak into the on_action file root: {:?}",
        result.items
    );
    let startup = by_label("on_startup").expect("on_startup");
    assert_eq!(
        startup.insert_text, "on_startup = {\n\t$0\n}",
        "on_action roots must insert a block skeleton"
    );
    assert_eq!(
        startup.documentation.as_deref(),
        Some(
            "ROOT is the country. Prefer a scripted effect for complex startup logic so the on_action remains easy to overview."
        )
    );
    assert_eq!(
        by_label("on_mercenary_recruited")
            .expect("on_mercenary_recruited")
            .documentation
            .as_deref(),
        Some(
            "ROOT is the mercenary company; THIS is the recruiting province; FROM is the recruiting country."
        )
    );

    let mut prefixed_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let prefixed_id = DocumentId::new("file:///tmp/common/on_actions/root-prefix.txt");
    let prefix = "on_rel";
    prefixed_host
        .open_document(
            prefixed_id.clone(),
            1,
            prefix.to_owned(),
            Some(AbsPath::normalize(&PathBuf::from(
                "common/on_actions/root-prefix.txt",
            ))),
        )
        .expect("open prefixed on_action document");
    let prefixed = complete(
        &prefixed_host.snapshot(),
        &prefixed_id,
        u32::try_from(prefix.len()).expect("prefix position"),
    );
    assert!(
        prefixed
            .items
            .iter()
            .any(|item| item.label == "on_religion_change"),
        "a partial root action must complete: {:?}",
        prefixed.items
    );

    let mut gap_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let gap_id = DocumentId::new("file:///tmp/common/on_actions/root-gap.txt");
    let gap_text = "on_startup = {}\n\n";
    gap_host
        .open_document(
            gap_id.clone(),
            1,
            gap_text.to_owned(),
            Some(AbsPath::normalize(&PathBuf::from(
                "common/on_actions/root-gap.txt",
            ))),
        )
        .expect("open on_action root gap");
    let gap = complete(
        &gap_host.snapshot(),
        &gap_id,
        u32::try_from(gap_text.len()).expect("root gap position"),
    );
    assert!(
        gap.items
            .iter()
            .filter(|item| item.label == "on_startup")
            .count()
            == 1
            && gap
                .items
                .iter()
                .any(|item| item.label == "on_religion_change"),
        "merged callback blocks stay available at the root gap: {:?}",
        gap.items
    );
}

#[test]
fn event_modifier_completion_inherits_generic_modifier_keys() {
    let text = "my_modifier = {\n  dis\n}\n";
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/common/event_modifiers/test.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "common/event_modifiers/test.txt",
        ))),
    )
    .expect("open event modifier");
    let position = u32::try_from(text.find("dis").expect("completion prefix") + 3)
        .expect("completion position");
    let completion = complete(&host.snapshot(), &id, position);
    assert!(
        completion
            .items
            .iter()
            .any(|item| item.label == "discipline"),
        "event modifiers must complete generic modifier keys: {:?}",
        completion
            .items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn event_option_members_rank_before_effect_commands() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/event-option-order.txt");

    let partial = "country_event = { option = { a } }\n";
    host.open_document(id.clone(), 1, partial.to_owned(), None)
        .expect("open partial option");
    let partial_position =
        u32::try_from(partial.find("a }").expect("partial prefix") + 1).expect("position");
    let partial_items = complete(&host.snapshot(), &id, partial_position).items;
    let option_member = partial_items
        .iter()
        .position(|item| item.label == "ai_chance")
        .expect("event.option member");
    let effect_command = partial_items
        .iter()
        .position(|item| item.label == "add_prestige")
        .expect("effect command");
    assert!(
        option_member < effect_command,
        "explicit event.option members must precede effect commands for a shared prefix: {:?}",
        partial_items
            .iter()
            .take(effect_command.saturating_add(1))
            .map(|item| (&item.label, &item.detail))
            .collect::<Vec<_>>()
    );

    let empty = "country_event = { option = {  } }\n";
    let empty_id = DocumentId::new("file:///tmp/events/event-option-empty.txt");
    host.open_document(empty_id.clone(), 1, empty.to_owned(), None)
        .expect("open empty option");
    let empty_position =
        u32::try_from(empty.find("  }").expect("empty option") + 1).expect("position");
    let empty_items = complete(&host.snapshot(), &empty_id, empty_position).items;
    let first_effect = empty_items
        .iter()
        .position(|item| item.detail == "effect")
        .expect("effect candidates");
    for label in ["ai_chance", "name", "required_personality"] {
        let position = empty_items
            .iter()
            .position(|item| item.label == label && item.detail == "event")
            .unwrap_or_else(|| panic!("missing explicit event.option member `{label}`"));
        assert!(
            position < first_effect,
            "explicit event.option member `{label}` must precede effect candidates: {empty_items:?}"
        );
    }
    assert!(
        empty_items[..first_effect]
            .iter()
            .any(|item| item.label == "ai_chance" && item.detail == "event"),
        "the explicit option member tier must be materialized before effect candidates: {:?}",
        empty_items
            .iter()
            .take(first_effect.saturating_add(1))
            .map(|item| (&item.label, &item.detail))
            .collect::<Vec<_>>()
    );
}

#[test]
fn file_root_scaffolds_use_rule_backed_entry_containers() {
    use std::path::PathBuf;

    // An empty decisions file resolves to the rule-backed `root:decision_entries` container
    // rather than a profile side table.
    let mut decision_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let decision_id = DocumentId::new("file:///tmp/decisions/entry-context.txt");
    decision_host
        .open_document(
            decision_id.clone(),
            1,
            "\n".to_owned(),
            Some(AbsPath::normalize(&PathBuf::from(
                "decisions/entry-context.txt",
            ))),
        )
        .expect("open decision document");
    let snapshot = decision_host.snapshot();
    let input = input_for_document(&snapshot, &decision_id).expect("decision input");
    {
        assert_ir_context_keys(&snapshot, &input, 0, &["country_decisions"]);
    }

    // An empty events file resolves to `root:event_entries` with all four entries scaffolded
    // by ordinary semantic rules (blocks get skeletons, leaves the bare assignment).
    let mut event_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let event_id = DocumentId::new("file:///tmp/events/entry-context.txt");
    event_host
        .open_document(
            event_id.clone(),
            1,
            "\n".to_owned(),
            Some(AbsPath::normalize(&PathBuf::from(
                "events/entry-context.txt",
            ))),
        )
        .expect("open event document");
    let snapshot = event_host.snapshot();
    let input = input_for_document(&snapshot, &event_id).expect("event input");
    {
        assert_ir_context_keys(
            &snapshot,
            &input,
            0,
            &["country_event", "province_event", "namespace"],
        );
    }
    let result = complete(&snapshot, &event_id, 0);
    let by_label = |label: &str| result.items.iter().find(|item| item.label == label);
    assert_eq!(
        by_label("country_event")
            .expect("country_event")
            .insert_text,
        "country_event = {\n\t$0\n}",
        "block entries must keep the rule-backed skeleton"
    );
    assert_eq!(
        by_label("normal_or_historical_nations")
            .expect("normal_or_historical_nations")
            .insert_text,
        "normal_or_historical_nations = $0"
    );
}

#[test]
fn mission_instance_body_offers_exactly_the_instance_keys() {
    let text = concat!(
        "test_series = {\n",
        "  slot = 1\n",
        "  mission_a = {\n",
        "    icon = mission_unknown position = 1\n",
        "    \n",
        "  }\n",
        "}\n",
    );
    let (labels, ctx) = mission_probe(text, "    \n", "missions/instance-body.txt");
    assert_mission_context(&ctx, "mission_series_body__mission");
    assert_sorted_labels_eq(
        &labels,
        {
            // icon and position are single declarations and already present.
            &[
                "ai",
                "ai_weight",
                "completed_by",
                "effect",
                "has_country_shield",
                "provinces_to_highlight",
                "required_missions",
                "trigger",
            ]
        },
        "instance body",
    );
}

#[test]
fn gfx_file_root_offers_the_wrapper_entries() {
    use std::path::PathBuf;

    // An empty .gfx file offers its three wrapper blocks, mirroring the decisions
    // file-root scaffold; no instance body keys may leak to the file root.
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/interface/root-entry.gfx");
    host.open_document(
        id.clone(),
        1,
        "\n".to_owned(),
        Some(AbsPath::normalize(&PathBuf::from(
            "interface/root-entry.gfx",
        ))),
    )
    .expect("open gfx document");
    let snapshot = host.snapshot();
    let result = complete(&snapshot, &id, 0);
    let mut labels = result
        .items
        .iter()
        .map(|item| item.label.as_str())
        .collect::<Vec<_>>();
    labels.sort_unstable();
    assert_eq!(
        labels,
        if snapshot.ir().schemas.is_empty() {
            vec!["bitmapfonts", "objectTypes", "spriteTypes"]
        } else {
            vec!["2-bitmapfonts", "bitmapfonts", "objectTypes", "spriteTypes"]
        },
        "{result:?}"
    );
    let entry = result
        .items
        .iter()
        .find(|item| item.label == "spriteTypes")
        .expect("spriteTypes entry");
    assert_eq!(
        entry.insert_text, "spriteTypes = {\n\t$0\n}",
        "the wrapper entry must insert an empty block skeleton: {result:?}"
    );
    assert_eq!(entry.kind, CompletionKind::Key);

    // The legacy fixture caps each wrapper at one. IR follows Vanilla's repeated
    // spriteTypes and bitmapfonts blocks, and keeps those entries available.
    let text = "spriteTypes = {}\n";
    let mut host2 = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id2 = DocumentId::new("file:///tmp/interface/root-entry-2.gfx");
    host2
        .open_document(
            id2.clone(),
            1,
            text.to_owned(),
            Some(AbsPath::normalize(&PathBuf::from(
                "interface/root-entry-2.gfx",
            ))),
        )
        .expect("open populated document");
    let snapshot2 = host2.snapshot();
    let populated = complete(
        &snapshot2,
        &id2,
        u32::try_from(text.len()).expect("tail position"),
    );
    {
        assert!(
            populated
                .items
                .iter()
                .any(|item| item.label == "spriteTypes"),
            "a repeatable wrapper remains available: {populated:?}"
        );
    }
    for label in ["bitmapfonts", "objectTypes"] {
        assert!(
            populated.items.iter().any(|item| item.label == label),
            "undeclared wrapper `{label}` stays offered: {populated:?}"
        );
    }

    // The scaffold is path- and extension-scoped: decisions files and .gui files
    // must not offer the gfx wrappers.
    for (path, uri) in [
        (
            "decisions/root-entry.txt",
            "file:///tmp/decisions/root-entry.txt",
        ),
        ("interface/empty.gui", "file:///tmp/interface/empty.gui"),
    ] {
        let mut other = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
        let other_id = DocumentId::new(uri);
        other
            .open_document(
                other_id.clone(),
                1,
                "\n".to_owned(),
                Some(AbsPath::normalize(&PathBuf::from(path))),
            )
            .expect("open document");
        let result = complete(&other.snapshot(), &other_id, 0);
        assert!(
            result.items.iter().all(|item| item.label != "spriteTypes"),
            "the gfx wrapper must not leak into {path}: {result:?}"
        );
    }
}
