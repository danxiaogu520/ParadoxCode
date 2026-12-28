use super::support::*;
use text::AbsPath;

#[test]
fn symbol_hover_does_not_materialize_the_full_workspace() {
    let text = "country_event = { id = hover.1 }\ncountry_event = { immediate = { country_event = { id = hover.1 } } }\n";
    let (host, id) = snapshot(text);
    let snapshot = host.snapshot();
    let position = u32::try_from(text.rfind("hover.1").unwrap() + 1).expect("reference offset");

    crate::ALL_SEMANTICS_CALLS.with(|calls| calls.set(0));
    let hover = hover(&snapshot, &id, position).expect("symbol hover");
    assert_eq!(hover.links.len(), 1);
    crate::ALL_SEMANTICS_CALLS.with(|calls| {
        assert_eq!(
            calls.get(),
            0,
            "symbol hover must query the current file and symbol bucket directly"
        );
    });
}

#[test]
fn semantic_hover_descends_into_quoted_script_with_mapped_range() {
    let text = "trigger = { embedded = { BODY = \"foo = yes\" } }\n";
    let (host, id) = quoted_script_snapshot(text);
    let start = u32::try_from(text.find("foo").expect("inner key")).expect("offset");
    let snapshot = host.snapshot();
    let hover = hover(&snapshot, &id, start + 1).expect("quoted semantic hover");

    assert!(hover.contents.contains("### Trigger `foo`"), "{hover:?}");
    assert_eq!(
        hover.range,
        Some(TextRange::new(start, start + 3).expect("range"))
    );
}

#[test]
fn symbol_hover_links_only_the_effective_definition_at_the_bottom() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-hover-sources-{nonce}"));
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    fs::create_dir_all(vanilla.join("events")).expect("Vanilla directory");
    fs::create_dir_all(current.join("events")).expect("current directory");
    for source_root in [&vanilla, &current] {
        fs::write(
            source_root.join("events/definitions.txt"),
            "country_event = { id = shared.1 }\n",
        )
        .expect("event definition");
    }

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot {
            id: SourceRootId::new(1),
            kind: SourceRootKind::Vanilla,
            name: None,
            path: AbsPath::normalize(&vanilla),
            order: 0,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(2),
            kind: SourceRootKind::Project,
            name: None,
            path: AbsPath::normalize(&current),
            order: 1,
            writable: true,
        },
    ]));
    host.refresh_source_roots().expect("scan source roots");
    let id = DocumentId::new("file:///tmp/events/reference.txt");
    let text =
        "country_event = { id = caller.1 immediate = { country_event = { id = shared.1 } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open reference");
    let position = u32::try_from(text.find("shared.1").expect("reference") + 1).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("source hover");
    assert!(
        hover
            .contents
            .lines()
            .last()
            .is_some_and(|line| line.starts_with("Defined in [events/definitions.txt]"))
    );
    assert!(!hover.contents.contains("Overrides"));
    assert!(!hover.contents.contains("Candidates"));
    assert_eq!(hover.links.len(), 1);
    let snapshot = host.snapshot();
    let file = hover.links[0].location.file.expect("definition file");
    assert_eq!(snapshot.source_files()[&file].root_id, SourceRootId::new(2));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn semantic_hover_explains_scope_transition() {
    let (host, id) = {
        let mut host = eu4_host(game::eu4::runtime_rules().expect("load first-party rules"));
        let id = DocumentId::new("file:///tmp/events/scope-hover.txt");
        host.open_document(
            id.clone(),
            1,
            "country_event = { immediate = { capital_scope = { } } }\n".to_owned(),
            None,
        )
        .expect("open scope fixture");
        (host, id)
    };
    let text = "country_event = { immediate = { capital_scope = { } } }\n";
    let position =
        u32::try_from(text.find("capital_scope").expect("scope link") + 1).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("scope hover");
    assert!(
        hover.contents.contains(concat!(
            "#### Scope inside this block\n\n",
            "| Register | Scope |\n",
            "| --- | --- |\n",
            "| `ROOT` | `country` |\n",
            "| `THIS` | `province` |\n",
            "| `PREV` | `country` |"
        )),
        "{hover:?}"
    );
    assert!(!hover.contents.contains("`FROM`"));
    assert!(!hover.contents.contains("`PREV_PREV`"));
}

#[test]
fn eu4_hover_shows_known_scope_registers_from_building_rules() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("load first-party rules"));
    let id = DocumentId::new("file:///tmp/common/buildings/hover.txt");
    let text = "fixture = { on_construction_started = { owner = { capital_scope = { add_base_tax = 1 } } } }";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .unwrap();
    let pos = u32::try_from(text.find("add_base_tax").unwrap()).unwrap();
    let hover = hover(&host.snapshot(), &id, pos).expect("building effect hover");
    assert!(
        hover.contents.contains(concat!(
            "#### Scope\n\n",
            "| Register | Scope |\n",
            "| --- | --- |\n",
            "| `ROOT` | `province` |\n",
            "| `FROM` | `country` |\n",
            "| `THIS` | `province` |\n",
            "| `PREV` | `country` |\n",
            "| `PREV_PREV` | `province` |"
        )),
        "{hover:?}"
    );
}

#[test]
fn decision_hover_skips_type_instance_wrapper() {
    use std::path::PathBuf;

    let text = concat!(
        "country_decisions = {\n",
        "  my_decision = {\n",
        "    potential = { }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/common/decisions/hover.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&PathBuf::from(
            "common/decisions/hover.txt",
        ))),
    )
    .expect("open decision document");
    let position =
        u32::try_from(text.find("potential").expect("potential key") + 1).expect("position");
    let result = hover(&host.snapshot(), &id, position).expect("decision semantic hover");
    assert!(
        result.contents.contains("### Decision `potential`")
            && result.contents.contains("| `THIS` | `country` |"),
        "{}",
        result.contents
    );
    assert!(
        !result.contents.contains("- at least 1"),
        "generator-default min_occurs = 1 must stay out of hovers: {result:?}"
    );
}

#[test]
fn hover_ignores_unknown_property_and_plain_text() {
    let (host, id) = semantic_snapshot("trigger = { unknown_property = yes }\n");
    let analysis_snapshot = host.snapshot();
    let property = u32::try_from("trigger = { ".len() + 2).expect("offset");
    assert!(hover(&analysis_snapshot, &id, property).is_none());

    let (host, id) = snapshot("# ordinary comment text\n");
    assert!(
        hover(
            &host.snapshot(),
            &id,
            u32::try_from("# ordinary ".len()).expect("offset")
        )
        .is_none()
    );
}

#[test]
fn semantic_hover_keeps_multiple_matching_rule_meanings() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"trigger": {"fields": {"choice": [{"value": "bool", "card": "0..1"}, {"value": "int[1..3]", "card": "0..1"}]}}}}),
    );
    let id = DocumentId::new("file:///tmp/choice.txt");
    let text = "trigger = { choice = yes }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open ambiguous rule fixture");
    let position = u32::try_from(text.find("choice").expect("choice") + 1).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("ambiguous rule hover");
    assert!(hover.contents.contains(concat!(
        "| Valid scopes | Allowed values |\n",
        "| --- | --- |\n",
        "| Any | `yes` or `no` · integer from 1 to 3 |"
    )));
    assert!(!hover.contents.contains("##### Candidate 1"));
}

#[test]
fn semantic_hover_groups_value_types_by_scope() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"trigger": {"fields": {"choice": [{"value": "bool", "card": "2..*", "scope": {"in": ["country"]}}, {"value": "'fallback'", "card": "0..1", "scope": {"in": ["province"]}}]}}}}),
    );
    let id = DocumentId::new("file:///tmp/choice.txt");
    let text = "trigger = { choice = yes }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open scope-split rule fixture");
    let position = u32::try_from(text.find("choice").expect("choice") + 1).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("scope-split rule hover");
    assert!(
        hover.contents.contains(concat!(
            "| Valid scopes | Allowed values |\n",
            "| --- | --- |\n",
            "| `country` | `yes` or `no` |\n",
            "| `province` | `fallback` |"
        )),
        "{}",
        hover.contents
    );
    assert!(!hover.contents.contains("Invalid scope"));
}

#[test]
fn semantic_hover_keeps_alias_names_alongside_direct_value_types() {
    let mut host = fixture_host(serde_json::json!({
        "aliases": {"word": "'first' | 'second'", "choice": "alias<word> | bool"},
        "schemas": {"trigger": {"fields": {
            "grouped": {"value": "alias<choice>", "card": "0..1"},
            "mixed": {"value": "float | alias<choice>", "card": "0..1"}
        }}}
    }));
    let id = DocumentId::new("file:///tmp/alias_hover.txt");
    let text = "trigger = { grouped = first mixed = invalid }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open alias fixture");
    let snapshot = host.snapshot();
    let grouped = hover(&snapshot, &id, (text.find("grouped").unwrap() + 1) as u32).unwrap();
    assert!(
        grouped.contents.contains("| Any | `choice` |"),
        "{}",
        grouped.contents
    );
    assert!(
        !grouped.contents.contains("`first`"),
        "{}",
        grouped.contents
    );

    let invalid = hover(&snapshot, &id, (text.find("invalid").unwrap() + 1) as u32).unwrap();
    assert!(
        invalid.contents.contains("| Any | `choice` · number |"),
        "{}",
        invalid.contents
    );
    assert!(
        invalid.contents.contains("**Invalid value.** `invalid`"),
        "{}",
        invalid.contents
    );
}

#[test]
fn semantic_hover_keeps_scope_specific_alternatives_on_the_key() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("load first-party rules"));
    let id = DocumentId::new("file:///tmp/events/add_claim_hover.txt");
    let text = "country_event = { immediate = { add_claim = 123 } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open add_claim fixture");
    let position =
        u32::try_from(text.find("add_claim").expect("add_claim key") + 1).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("add_claim semantic hover");

    assert!(
        hover.contents.contains(concat!(
            "| `country` | `effect_province` |\n",
            "| `province` | `effect_country` |"
        )),
        "{}",
        hover.contents
    );
    assert!(hover.contents.contains("| `THIS` | `country` |"));
}

#[test]
fn semantic_hover_combines_shared_scopes_and_alternative_shapes() {
    let text = concat!(
        "province_event = { immediate = {\n",
        "  change_religion = catholic\n",
        "  add_core_construction = yes\n",
        "} }\n"
    );
    let (host, id) = snapshot(text);
    let analysis = host.snapshot();
    let at_key = |key: &str| {
        let position = u32::try_from(text.find(key).expect("key") + 1).expect("position");
        hover(&analysis, &id, position).expect("key hover").contents
    };
    let religion = at_key("change_religion");
    assert!(
        religion
            .lines()
            .any(|row| row.starts_with("| `country`, `province` |")
                && row.contains("`religion`")
                && !row.contains("`country_tag`")),
        "{religion}"
    );
    assert!(
        religion.contains("| `province` | `country_tag` |"),
        "{religion}"
    );

    let construction = at_key("add_core_construction");
    assert!(
        construction.contains("| `province` | `yes` · script block |"),
        "{construction}"
    );
}

#[test]
fn semantic_value_hover_checks_only_alternatives_in_the_current_scope() {
    let mut host = fixture_host(serde_json::json!({"schemas": {"trigger": {"fields": {
        "choice": [
            {"value": "bool", "scope": {"in": ["country"]}},
            {"value": "int", "scope": {"in": ["province"]}}
        ],
        "restricted": {"value": "bool", "scope": {"in": ["province"]}}
    }}}}));
    let id = DocumentId::new("file:///tmp/choice.txt");
    let text = "country_event = { trigger = { choice = 2 restricted = no } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open scope-specific values");
    let analysis = host.snapshot();
    let choice = u32::try_from(text.find('2').expect("choice value")).expect("position");
    let value_hover = hover(&analysis, &id, choice)
        .expect("choice hover")
        .contents;
    assert!(
        value_hover.contains("**Invalid value.** `2` must be yes or no."),
        "{value_hover}"
    );
    assert!(value_hover.contains("| `country` | `yes` or `no` |"));
    assert!(!value_hover.contains("| `province` | integer |"));

    let restricted = u32::try_from(text.find("no").expect("restricted value")).expect("position");
    let value_hover = hover(&analysis, &id, restricted)
        .expect("restricted hover")
        .contents;
    assert!(
        value_hover.contains("**Invalid scope.** `restricted` requires `province`."),
        "{value_hover}"
    );
    assert!(value_hover.contains("| `province` | `yes` or `no` |"));
}

#[test]
fn semantic_hover_collapses_repeated_first_party_rule_rows() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("load first-party rules"));
    let id = DocumentId::new("file:///tmp/common/on_actions/hover.txt");
    let text = "on_startup = { events = { test_event.1 } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open on_action fixture");
    let position =
        u32::try_from(text.find("events").expect("events key") + 1).expect("hover position");
    let hover = hover(&host.snapshot(), &id, position).expect("repeated-rule hover");
    assert_eq!(hover.contents.matches("| Any | script block |").count(), 1);
}

#[test]
fn semantic_hover_shows_government_reform_references_without_an_enum() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("load first-party rules"));
    let id = DocumentId::new("file:///tmp/events/reform_hover.txt");
    let text = "country_event = {
        trigger = { has_reform = sample_reform }
        immediate = {
            add_government_reform = sample_reform
            remove_government_reform = sample_reform
        }
    }";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open government reform fixture");
    let snapshot = host.snapshot();
    for key in [
        "has_reform",
        "add_government_reform",
        "remove_government_reform",
    ] {
        let position = u32::try_from(text.find(key).expect("reform key") + 1).expect("position");
        let hover = hover(&snapshot, &id, position).expect("reform hover");
        assert!(
            hover
                .contents
                .contains("| `country` | `government_reform` |"),
            "{key}: {}",
            hover.contents
        );
    }
}

#[test]
fn legacy_government_rules_distinguish_reform_flags_from_legacy_names() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("load first-party rules"));
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "common/governments/legacy.txt",
            "fixture_government = { legacy_government = { custom_legacy } }
             pre_dharma_mapping = { old_save_id = {
                 government = fixture_government
                 legacy_government = custom_legacy
             } }",
            &["pre_dharma_mapping", "legacy_government"],
        ),
        (
            "common/government_reforms/legacy.txt",
            "fixture_reform = {
                 legacy_government = custom_marker
                 legacy_equivalent = missing_reform
             }",
            &["legacy_government", "legacy_equivalent"],
        ),
        (
            "events/legacy.txt",
            "country_event = { immediate = { set_legacy_government = custom_legacy } }",
            &["set_legacy_government"],
        ),
        (
            "history/countries/F00 - Legacy.txt",
            "set_legacy_government = custom_legacy",
            &["set_legacy_government"],
        ),
    ];
    let ids: Vec<_> = cases
        .iter()
        .map(|(path, source, _)| {
            let id = DocumentId::new(format!("file:///tmp/{path}"));
            host.open_document(id.clone(), 1, (*source).to_owned(), None)
                .expect("open legacy government fixture");
            id
        })
        .collect();
    let snapshot = host.snapshot();
    for ((path, source, keys), id) in cases.iter().zip(&ids) {
        for key in *keys {
            let position = u32::try_from(source.find(key).expect("legacy key") + 1).unwrap();
            let result = hover(&snapshot, id, position).expect("legacy government hover");
            assert!(
                result.contents.contains("Deprecated"),
                "{}",
                result.contents
            );
        }
        let results = diagnostics(&snapshot, id);
        let invalid_values: Vec<_> = results
            .iter()
            .filter(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue)
            .collect();
        if source.contains("missing_reform") {
            assert_eq!(invalid_values.len(), 2, "{results:?}");
            assert!(invalid_values[0].message.contains("custom_marker"));
            assert!(invalid_values[1].message.contains("missing_reform"));
        } else {
            assert!(invalid_values.is_empty(), "{path}: {results:?}");
        }
    }
}

#[test]
fn semantic_hover_preserves_rule_detail_line_breaks() {
    let mut host = fixture_host(
        serde_json::json!({"schemas": {"trigger": {"fields": {"documented": {"value": "bool", "doc": "First line\nSecond line"}}}}}),
    );
    let id = DocumentId::new("file:///tmp/documented.txt");
    let text = "trigger = { documented = yes }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open documented fixture");
    let position = u32::try_from(text.find("documented").expect("documented key") + 2)
        .expect("hover position");
    let hover = hover(&host.snapshot(), &id, position).expect("documented hover");
    assert!(
        hover
            .contents
            .contains("#### Documentation\n\nFirst line  \nSecond line")
    );
    assert!(hover.contents.contains("First line  \nSecond line"));
}

#[test]
fn localisation_hover_shows_the_resolved_short_text() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/test.yml");
    let text = "l_english:\nfoo_name:0 \"Foo\"\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let position =
        u32::try_from(text.find("foo_name").expect("localisation key") + 2).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("localisation hover");
    assert!(
        hover
            .contents
            .contains("#### Localisation\n\n| Field | Text |")
    );
    assert_eq!(hover.links[0].label, "Localisation");
    assert!(hover.contents.contains("| Foo |"));
}

#[test]
fn hover_prefers_nonempty_localisation_preview_over_empty_sibling() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    let localisation = DocumentId::new("file:///tmp/localisation/test.yml");
    host.open_document(
        localisation.clone(),
        1,
        "l_english:\nmission_one_title:0 \"Mission One Title\"\nmission_one_desc:0 \"\"\nmission_reward_tip:0 \"Mission Reward Tooltip\"\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/test.yml",
        ))),
    )
    .expect("open localisation");
    let mission = DocumentId::new("file:///tmp/missions/test.txt");
    let source = "series = { mission_one = { trigger = { always = yes } effect = { custom_tooltip = mission_reward_tip } } }\n";
    host.open_document(
        mission.clone(),
        1,
        source.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/missions/test.txt",
        ))),
    )
    .expect("open mission");

    let position =
        u32::try_from(source.find("mission_one").expect("mission name") + 4).expect("position");
    let hover = hover(&host.snapshot(), &mission, position).expect("mission hover");
    assert!(
        hover.contents.contains("| Mission One Title |"),
        "hover should prefer the non-empty title preview: {}",
        hover.contents
    );
    assert!(!hover.contents.contains("mission_one_desc"));
    assert!(!hover.contents.contains("Mission Reward Tooltip"));
}

#[test]
fn localisation_values_by_key_resolve_english_preferred_titles() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/l_english/test_l_english.yml"),
        1,
        "l_english:\nmission_one_title:0 \"Mission One Title\"\nmission_two_title:0 \"\"\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/l_english/test_l_english.yml",
        ))),
    )
    .expect("open english localisation");
    host.open_document(
        DocumentId::new("file:///tmp/localisation/l_french/test_l_french.yml"),
        1,
        "l_french:\nmission_one_title:0 \"Titre Mission Un\"\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/l_french/test_l_french.yml",
        ))),
    )
    .expect("open french localisation");

    let snapshot = host.snapshot();
    let resolved = crate::localisation_values_by_key(
        &snapshot,
        &["mission_one_title", "mission_two_title", "missing_key"],
        &crate::CancellationToken::new(),
    )
    .expect("resolve titles");
    let (language, value) = resolved
        .get("mission_one_title")
        .expect("active title definition");
    assert_eq!(language.as_deref(), Some("l_english"));
    assert_eq!(value, "Mission One Title");
    // Empty values and unknown keys must not resolve.
    assert!(!resolved.contains_key("mission_two_title"));
    assert!(!resolved.contains_key("missing_key"));
}

#[test]
fn localisation_values_by_key_uses_index_priority_and_english_preference() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-localisation-values-{nonce}"));
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("localisation")).expect("Vanilla directory");
    std::fs::create_dir_all(current.join("localisation")).expect("current directory");
    std::fs::write(
        vanilla.join("localisation/l_english.yml"),
        "l_english:\nshared_title:0 \"English Vanilla\"\nmasked_title:0 \"Hidden by path\"\n",
    )
    .expect("Vanilla file shadowed by project");
    std::fs::write(
        vanilla.join("localisation/remaining_l_english.yml"),
        "l_english:\nvanilla_only_title:0 \"Vanilla Only Title\"\nlang_title:0 \"English Vanilla\"\n",
    )
    .expect("Vanilla English localisation");
    std::fs::write(
        vanilla.join("localisation/l_french.yml"),
        "l_french:\nlang_title:0 \"French Vanilla\"\n",
    )
    .expect("Vanilla French localisation");
    std::fs::write(
        current.join("localisation/l_english.yml"),
        "l_english:\nshared_title:0 \"English Mod\"\ncurrent_only_title:0 \"Current Only Title\"\n",
    )
    .expect("Project localisation");

    // Vanilla runs through the same cache-installed path the LSP uses, which is
    // what retains its localisation previews for the derived text lookup.
    let mut vanilla_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&vanilla),
    )]));
    vanilla_host.refresh_source_roots().expect("scan Vanilla");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build Vanilla cache");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    host.install_index_cache(cache)
        .expect("install Vanilla cache");
    host.refresh_source_roots().expect("scan Project");

    let snapshot = host.snapshot();
    crate::ALL_SEMANTICS_CALLS.with(|calls| calls.set(0));
    let resolved = crate::localisation_values_by_key(
        &snapshot,
        &[
            "shared_title",
            "vanilla_only_title",
            "masked_title",
            "current_only_title",
            "lang_title",
            "missing_title",
        ],
        &crate::CancellationToken::new(),
    )
    .expect("resolve title keys");
    crate::ALL_SEMANTICS_CALLS.with(|calls| {
        assert_eq!(
            calls.get(),
            0,
            "title resolution must not rebuild the full workspace semantics"
        );
    });

    // A Project override beats the installed Vanilla definition at higher priority.
    let (_, value) = resolved.get("shared_title").expect("mod override");
    assert_eq!(value, "English Mod");
    assert!(!resolved.contains_key("masked_title"));
    // Keys defined only in one root still resolve from the index.
    let (_, value) = resolved
        .get("vanilla_only_title")
        .expect("vanilla-only title");
    assert_eq!(value, "Vanilla Only Title");
    let (_, value) = resolved
        .get("current_only_title")
        .expect("current-only title");
    assert_eq!(value, "Current Only Title");
    // With per-language candidates, the English variant wins.
    let (language, value) = resolved.get("lang_title").expect("language preference");
    assert_eq!(value, "English Vanilla");
    assert_eq!(language.as_deref(), Some("l_english"));
    // Preview retention is decided when a cache is installed, from the host's preference
    // order at that moment — mirroring the LSP, which fixes preferences at initialize
    // before the Vanilla cache install. The French pass therefore installs a second cache
    // into a host that already prefers French.
    let mut french_host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    french_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    french_host.set_preferred_localisation_languages(vec!["french".to_owned()]);
    french_host
        .install_index_cache(
            IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("rebuild Vanilla cache"),
        )
        .expect("install Vanilla cache with French preference");
    french_host.refresh_source_roots().expect("scan Project");
    let preferred = crate::localisation_values_by_key(
        &french_host.snapshot(),
        &["lang_title"],
        &crate::CancellationToken::new(),
    )
    .expect("configured language preference");
    let (language, value) = preferred.get("lang_title").expect("French title");
    assert_eq!(value, "French Vanilla");
    assert_eq!(language.as_deref(), Some("l_french"));
    // Unknown keys remain absent.
    assert!(!resolved.contains_key("missing_title"));
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// The ordinary collection sorts repeated keys by value. A separate replace
/// pass updates the winner, even if another path sorts after the replace file.
#[test]
fn localisation_values_by_key_apply_the_replace_pass_after_ordinary_entries() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-localisation-order-{nonce}"));
    let vanilla = root.join("vanilla");
    let dependency = root.join("dependency");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("localisation/l_english")).expect("vanilla dir");
    std::fs::create_dir_all(dependency.join("localisation")).expect("dependency dir");
    std::fs::create_dir_all(current.join("localisation/l_english")).expect("current english dir");
    std::fs::create_dir_all(current.join("localisation/replace")).expect("current replace dir");
    std::fs::create_dir_all(current.join("localisation/l_french")).expect("current french dir");
    std::fs::write(
        vanilla.join("localisation/l_english/vanilla_l_english.yml"),
        "l_english:\nlayered_title:0 \"Vanilla Layer\"\n",
    )
    .expect("vanilla english");
    // The dependency path sorts after every project path; a naive
    // path-only ordering would let it win. Layer order must dominate.
    std::fs::write(
        dependency.join("localisation/zzz_dep_l_english.yml"),
        "l_english:\nlayered_title:0 \"Dependency Layer\"\n",
    )
    .expect("dependency english");
    std::fs::write(
        current.join("localisation/l_english/aaa_cur_l_english.yml"),
        "l_english:\nlayered_title:0 \"Current Layer\"\nwithin_title:0 \"Current First\"\n",
    )
    .expect("current first-read english");
    std::fs::write(
        current.join("localisation/zzzz_l_english.yml"),
        "l_english:\nwithin_title:0 \"A Later Path\"\nlayered_title:0 \"ZZZZ\"\nWithin_title:0 \"Exact case\"\n",
    )
    .expect("ordinary localisation sorting after replace");
    std::fs::write(
        current.join("localisation/replace/zzz_cur_l_english.yml"),
        "l_english:\nwithin_title:0 \"Current Replace Override\"\n",
    )
    .expect("current replace english");
    std::fs::write(
        current.join("localisation/l_french/aaa_f_l_french.yml"),
        "l_french:\nfrench_only_title:0 \"Premier Seul\"\n",
    )
    .expect("current first-read french");
    std::fs::write(
        current.join("localisation/l_french/zzz_f_l_french.yml"),
        "l_french:\nfrench_only_title:0 \"Dernier Seul\"\n",
    )
    .expect("current last-read french");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![
        SourceRoot {
            id: SourceRootId::new(1),
            kind: SourceRootKind::Vanilla,
            name: None,
            path: AbsPath::normalize(&vanilla),
            order: 0,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(2),
            kind: SourceRootKind::Dependency,
            name: None,
            path: AbsPath::normalize(&dependency),
            order: 1,
            writable: false,
        },
        SourceRoot {
            id: SourceRootId::new(3),
            kind: SourceRootKind::Project,
            name: None,
            path: AbsPath::normalize(&current),
            order: 2,
            writable: true,
        },
    ]));
    host.refresh_source_roots().expect("scan roots");

    let snapshot = host.snapshot();
    let resolved = crate::localisation_values_by_key(
        &snapshot,
        &[
            "layered_title",
            "within_title",
            "Within_title",
            "WITHIN_TITLE",
            "french_only_title",
        ],
        &crate::CancellationToken::new(),
    )
    .expect("resolve total-order keys");

    // The first value in lexical order is returned for ordinary duplicate keys.
    let (language, value) = resolved.get("layered_title").expect("layered title");
    assert_eq!(value, "Current Layer");
    assert_eq!(language.as_deref(), Some("l_english"));
    assert_eq!(resolved["Within_title"].1, "Exact case");
    assert!(!resolved.contains_key("WITHIN_TITLE"));
    let (language, value) = resolved.get("within_title").expect("within-layer title");
    assert_eq!(value, "Current Replace Override");
    assert_eq!(language.as_deref(), Some("l_english"));
    // A key defined only outside the target language carries no value:
    // strict target filtering drops it instead of showing another language.
    assert!(
        !resolved.contains_key("french_only_title"),
        "french-only keys resolve to no value under the english target"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn typed_symbol_hover_shows_definition_localisation_preview() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    let localisation = DocumentId::new("file:///tmp/localisation/test.yml");
    host.open_document(
        localisation,
        1,
        concat!(
            "l_english:\n",
            " event_title:0 \"Event Title\"\n",
            " event_desc:0 \"Conditional Description\"\n",
            " option_label:0 \"Option Label\"\n",
            " option_tip:0 \"Option Effect Tooltip\"\n",
            " condition_tip:0 \"Condition Tooltip\"\n",
            " modifier_desc:0 \"Modifier Effect Description\"\n",
        )
        .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/test.yml",
        ))),
    )
    .expect("open localisation");
    let event = DocumentId::new("file:///tmp/events/test.txt");
    let text = concat!(
        "country_event = {\n",
        " id = test.1\n",
        " title = \"event_title\"\n",
        " desc = { desc = event_desc trigger = { custom_trigger_tooltip = { tooltip = condition_tip always = yes } } }\n",
        " immediate = { add_country_modifier = { name = demo_modifier duration = 365 desc = modifier_desc } }\n",
        " option = { name = option_label custom_tooltip = option_tip }\n",
        "}\n",
    );
    host.open_document(
        event.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/test.txt",
        ))),
    )
    .expect("open event");
    let use_id = DocumentId::new("file:///tmp/events/use.txt");
    let use_text =
        "country_event = { id = caller.1 immediate = { country_event = { id = test.1 } } }\n";
    host.open_document(
        use_id.clone(),
        1,
        use_text.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/use.txt",
        ))),
    )
    .expect("open event use");
    let position =
        u32::try_from(use_text.find("test.1").expect("event reference") + 1).expect("position");
    let snapshot = host.snapshot();
    for (document, position) in [
        (&use_id, position),
        (
            &event,
            u32::try_from(text.find("test.1").expect("event ID")).expect("position"),
        ),
    ] {
        let result = hover(&snapshot, document, position).expect("event hover");
        for display in ["Event Title", "Conditional Description", "Option Label"] {
            assert!(result.contents.contains(display), "{display}: {result:?}");
        }
        for script_text in [
            "Option Effect Tooltip",
            "Condition Tooltip",
            "Modifier Effect Description",
        ] {
            assert!(!result.contents.contains(script_text), "{result:?}");
        }
    }
    let tooltip = u32::try_from(text.find("option_tip").expect("tooltip key")).expect("position");
    let result = hover(&snapshot, &event, tooltip).expect("tooltip key hover");
    assert!(result.contents.contains("Option Effect Tooltip"));
}

#[test]
fn nested_definition_localisation_belongs_to_the_nested_symbol() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/religion_hover.yml"),
        1,
        concat!(
            "l_english:\n",
            " group_crusade:0 \"Crusade Name\"\n",
            " religion_reform:0 \"Religion Reform\"\n",
        )
        .to_owned(),
        None,
    )
    .expect("open localisation");
    let id = DocumentId::new("file:///tmp/common/religions/hover.txt");
    let source = "demo_group = { crusade_name = group_crusade demo_religion = { reform_tooltip = religion_reform } }";
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open religion definitions");
    let snapshot = host.snapshot();

    let group = hover(&snapshot, &id, 1).expect("group hover");
    assert!(group.contents.contains("Crusade Name"), "{group:?}");
    assert!(!group.contents.contains("Religion Reform"), "{group:?}");
    let position =
        u32::try_from(source.find("demo_religion").expect("religion") + 1).expect("position");
    let religion = hover(&snapshot, &id, position).expect("religion hover");
    assert!(
        religion.contents.contains("Religion Reform"),
        "{religion:?}"
    );
}

#[test]
fn bound_kind_hover_shows_every_template_preview() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/test.yml"),
        1,
        "l_english:\nregion_two:0 \"Region Two\"\nshort_region_two:0 \"Region 2\"\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/test.yml",
        ))),
    )
    .expect("open localisation");
    let definition = DocumentId::new("file:///tmp/common/colonial_regions/test.txt");
    let source = "region_two = { tax_income = 1 }\n";
    host.open_document(
        definition.clone(),
        1,
        source.to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/common/colonial_regions/test.txt",
        ))),
    )
    .expect("open colonial region");
    let position =
        u32::try_from(source.find("region_two").expect("region name") + 1).expect("position");
    let result = hover(&host.snapshot(), &definition, position).expect("region hover");
    assert!(
        result.contents.contains("| [name](pdc-hover:")
            && result.contents.contains("| Region Two |")
            && result.contents.contains("| [short](pdc-hover:")
            && result.contents.contains("| Region 2 |"),
        "every resolvable binding template should contribute a labelled preview row: {}",
        result.contents
    );
}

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
fn generated_description_hover_prefers_primary_text_then_uses_fallback() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.open_document(
        DocumentId::new("file:///tmp/localisation/test.yml"),
        1,
        concat!(
            "l_english:\n",
            " canonical_policy:0 \"Canonical policy\"\n",
            " desc_canonical_policy:0 \"Primary description\"\n",
            " canonical_policy_desc:0 \"Unused alternative description\"\n",
            " alternate_policy:0 \"Alternate policy\"\n",
            " desc_alternate_policy:0 \"\"\n",
            " alternate_policy_desc:0 \"Fallback description\"\n",
            " missing_policy:0 \"Missing policy\"\n",
        )
        .to_owned(),
        None,
    )
    .expect("open localisation");
    let document = DocumentId::new("file:///tmp/common/policies/test.txt");
    let source = "canonical_policy = {} alternate_policy = {} missing_policy = {}";
    host.open_document(document.clone(), 1, source.to_owned(), None)
        .expect("open policies");
    let snapshot = host.snapshot();

    for (name, description) in [
        ("canonical_policy", "Primary description"),
        ("alternate_policy", "Fallback description"),
        ("missing_policy", "Missing localisation"),
    ] {
        let position = u32::try_from(source.find(name).expect("policy name") + 1).unwrap();
        let hover = hover(&snapshot, &document, position).expect("policy hover");
        let desc = hover
            .contents
            .lines()
            .filter(|line| line.starts_with("| [desc](") || line.starts_with("| desc |"))
            .collect::<Vec<_>>();
        assert_eq!(desc.len(), 1, "{hover:?}");
        assert!(
            desc[0].ends_with(&format!("| {description} |")),
            "{hover:?}"
        );
        assert!(!hover.contents.contains("Unused alternative"), "{hover:?}");
    }
}

#[test]
fn government_name_hover_qualifies_each_title_and_keeps_all_field_groups() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let document = DocumentId::new("file:///tmp/common/government_names/test.txt");
    let mut source = String::from("demo_government = {");
    let mut localisation = String::from("l_english:\n");
    let fields = [
        "rank",
        "ruler_male",
        "ruler_female",
        "consort_male",
        "consort_female",
        "heir_male",
        "heir_female",
    ];
    use std::fmt::Write as _;
    for field in fields {
        write!(source, " {field} = {{").unwrap();
        for rank in 1..=3 {
            write!(source, " {rank} = demo_{field}_{rank}").unwrap();
            writeln!(localisation, " demo_{field}_{rank}:0 \"{field} {rank}\"").unwrap();
        }
        source.push_str(" }");
    }
    source.push_str(" }");
    host.open_document(
        DocumentId::new("file:///tmp/localisation/test.yml"),
        1,
        localisation,
        None,
    )
    .expect("open localisation");
    host.open_document(document.clone(), 1, source, None)
        .expect("open government names");
    let hover = hover(&host.snapshot(), &document, 1).expect("government name hover");
    for field in fields {
        for rank in 1..=3 {
            assert!(
                hover.contents.lines().any(|line| {
                    line.starts_with(&format!("| [{field}.{rank}](pdc-hover:"))
                        && line.ends_with(&format!("| {field} {rank} |"))
                }),
                "{hover:?}"
            );
        }
    }
    assert!(!hover.contents.contains("more fields"), "{hover:?}");
}

#[test]
fn definition_without_a_localisation_binding_previews_an_existing_same_name_key() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let localisation = DocumentId::new("file:///tmp/localisation/unbound.yml");
    host.open_document(
        localisation.clone(),
        1,
        concat!(
            "l_english:\n",
            " grant_test_prestige:0 \"Grant Prestige\"\n",
            " unrelated_tooltip:0 \"Only inside the effect\"\n",
        )
        .to_owned(),
        None,
    )
    .expect("open localisation");
    let effect = DocumentId::new("file:///tmp/common/scripted_effects/unbound.txt");
    host.open_document(
        effect.clone(),
        1,
        "grant_test_prestige = { add_prestige = 10 custom_tooltip = unrelated_tooltip }".to_owned(),
        None,
    )
    .expect("open scripted effect");

    let result = hover(&host.snapshot(), &effect, 1).expect("scripted effect hover");
    assert!(
        result
            .contents
            .contains("### scripted_effect `grant_test_prestige`")
    );
    assert!(result.contents.contains("| Grant Prestige |"));
    assert!(!result.contents.contains("Only inside the effect"));
    assert_eq!(
        result.links[0].location.document.as_ref(),
        Some(&localisation)
    );
    assert_eq!(
        result.links.last().unwrap().location.document.as_ref(),
        Some(&effect)
    );
}

#[test]
fn vanilla_cache_localisation_hover_shows_derived_text_without_source_state() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-vanilla-hover-{nonce}"));
    let vanilla = root.join("vanilla");
    let current = root.join("current");
    std::fs::create_dir_all(vanilla.join("localisation/nested")).expect("Vanilla directory");
    std::fs::create_dir_all(current.join("events")).expect("current directory");
    std::fs::write(
        vanilla.join("localisation/nested/test_l_english.yml"),
        "l_english:\ncached_name:0 \"Cached Vanilla text\"\n",
    )
    .expect("Vanilla localisation");

    let mut vanilla_host = eu4_host(game::eu4::bootstrap_rules());
    vanilla_host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&vanilla),
    )]));
    vanilla_host
        .refresh_source_roots()
        .expect("scan Vanilla for cache");
    let cache = IndexCache::from_snapshot(&vanilla_host.snapshot()).expect("build Vanilla cache");
    let localisation_file = cache
        .index()
        .active_definition("localisation", "cached_name")
        .expect("cached localisation definition")
        .file_id;

    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&current),
    )]));
    host.install_index_cache(cache)
        .expect("install Vanilla cache");
    let document = DocumentId::new("file:///current/events/hover.txt");
    let text = "country_event = { title = cached_name }\n";
    host.open_document(
        document.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&current.join("events/hover.txt"))),
    )
    .expect("open current script");
    let position =
        u32::try_from(text.find("cached_name").expect("localisation reference")).expect("position");
    let hover = hover(&host.snapshot(), &document, position).expect("cached localisation hover");
    assert!(hover.contents.contains("| Cached Vanilla text |"));
    assert!(host.snapshot().file_state(localisation_file).is_none());
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_parameter_hovers_and_payload_arguments_are_diagnosable() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-dynamic-hover-{nonce}"));
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&effects).expect("scripted effects directory");
    let definitions_body = concat!(
        "stable = { add_stability = $AMT$ }\n",
        "inject = { $BODY$ }\n",
    );
    fs::write(effects.join("00_hover.txt"), definitions_body).expect("definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    // Definition-site parameter hover carries the inferred constraints.
    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/00_hover.txt");
    host.open_document(
        definitions.clone(),
        1,
        definitions_body.to_owned(),
        Some(AbsPath::normalize(&effects.join("00_hover.txt"))),
    )
    .expect("open definitions");
    let definition_hover_position =
        u32::try_from(definitions_body.find("$AMT$").expect("parameter reference") + 1)
            .expect("position");
    let definition_hover = hover(&host.snapshot(), &definitions, definition_hover_position)
        .expect("definition-site parameter hover");
    assert!(
        definition_hover.contents.contains("### parameter `AMT`")
            && definition_hover
                .contents
                .contains("Local to scripted definition")
            && definition_hover
                .contents
                .contains("Inferred value constraints")
            && definition_hover.contents.contains("integer"),
        "definition-site hover must include inferred constraints: {}",
        definition_hover.contents
    );

    let id = DocumentId::new("file:///tmp/events/dynamic-hover.txt");
    let text = concat!(
        "country_event = { id = batch.1 immediate = { ",
        "stable = { AMT = 1 } ",
        "inject = { BODY = add_prestige } ",
        "inject = { BODY = \"add_prestige = 5\" } ",
        "} }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call sites");

    // Call-site argument keys resolve to the definition parameter.
    let call_hover_position =
        u32::try_from(text.find("AMT = 1").expect("argument key") + 1).expect("position");
    let call_hover =
        hover(&host.snapshot(), &id, call_hover_position).expect("call-site parameter hover");
    assert!(
        call_hover
            .contents
            .contains("parameter `AMT` of scripted `stable`")
            && call_hover.contents.contains("Presence: `required`")
            && call_hover.contents.contains("Inferred value constraints")
            && call_hover.contents.contains("integer")
            && !call_hover.contents.contains("PDX property"),
        "call-site argument keys hover as parameters: {}",
        call_hover.contents
    );

    // Only the unquoted payload argument warns; the quoted one stays clean.
    let results = diagnostics(&host.snapshot(), &id);
    let payload_warnings: Vec<&crate::Diagnostic> = results
        .iter()
        .filter(|item| {
            item.message
                .contains("spliced into a quoted script payload")
        })
        .collect();
    assert_eq!(
        payload_warnings.len(),
        1,
        "exactly the unquoted payload argument warns: {results:?}"
    );
    assert!(payload_warnings[0].message.contains("`BODY`"));

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn signature_hover_groups_parameters_by_activation_scoping() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-signature-hover-{nonce}"));
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&effects).expect("scripted effects directory");
    let definitions_body = concat!(
        // `type` is runtime-branch-local only, yet effectively required.
        "# The selected tier controls the development gain.\n",
        "tiered = { ",
        "if = { limit = { always = yes } add_base_tax = $type$ } ",
        "else = { add_base_production = $type$ } }\n",
        // Every parameter sits inside an activation chunk.
        "chunked = { [[value] add_prestige = $value$ ] }\n",
        // `type = $type$` relays into a builtin effect, not a dynamic callee.
        "grand = { hire_advisor = { type = $type$ } [[skill] skill = $skill$ ] }\n",
    );
    fs::write(effects.join("00_signature.txt"), definitions_body).expect("definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let id = DocumentId::new("file:///tmp/events/signature-hover.txt");
    let text = concat!(
        "country_event = { id = batch.1 immediate = { ",
        "tiered = { type = base_tax } ",
        "chunked = { } ",
        "grand = { type = statesman } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open call sites");
    let snapshot = host.snapshot();

    for (name, expected) in [
        ("tiered", "- Required parameters: `type`"),
        ("chunked", "- Optional parameters: `value`"),
        (
            "grand",
            "- Required parameters: `type`\n- Optional parameters: `skill`",
        ),
    ] {
        let position = u32::try_from(text.find(name).expect("call site") + 1).expect("position");
        let hover = hover(&snapshot, &id, position).expect("signature hover");
        assert_eq!(
            hover
                .contents
                .contains("The selected tier controls the development gain."),
            name == "tiered",
            "{}",
            hover.contents
        );
        assert!(
            hover.contents.contains("#### Template signature")
                && hover.contents.contains("named parameter block")
                && hover.contents.contains(expected),
            "{name} signature must group by activation scoping: {}",
            hover.contents
        );
    }

    // The definition-site parameter hover agrees with the signature.
    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/00_signature.txt");
    host.open_document(
        definitions.clone(),
        1,
        definitions_body.to_owned(),
        Some(AbsPath::normalize(&effects.join("00_signature.txt"))),
    )
    .expect("open definitions");
    let definition_position = u32::try_from(
        definitions_body
            .find("$type$")
            .expect("first type reference")
            + 1,
    )
    .expect("position");
    let parameter_hover = hover(&host.snapshot(), &definitions, definition_position)
        .expect("definition-site parameter hover");
    assert!(
        parameter_hover
            .contents
            .contains("Presence: `required/inferred`"),
        "runtime-branch-local parameters hover as required at the definition site: {}",
        parameter_hover.contents
    );

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn affixed_value_parameter_hover_names_the_render_and_expected_domain() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-affixed-hover-{nonce}"));
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&effects).expect("scripted effects directory");
    let definitions_body = "spawn_reb_host = { spawn_rebels = { type = $RT$_rebels } }\n";
    fs::write(effects.join("00_affixed.txt"), definitions_body).expect("definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/00_affixed.txt");
    host.open_document(
        definitions.clone(),
        1,
        definitions_body.to_owned(),
        Some(AbsPath::normalize(&effects.join("00_affixed.txt"))),
    )
    .expect("open definitions");
    let position = u32::try_from(definitions_body.find("$RT$").expect("parameter reference") + 1)
        .expect("position");
    let contents = hover(&host.snapshot(), &definitions, position)
        .expect("affixed parameter hover")
        .contents;
    assert!(
        contents.contains("Renders as `…_rebels`")
            && contents.contains("symbol type `rebel_type`")
            && contents.contains("`religious_rebels`"),
        "affixed hover must name the render form and expected domain: {contents}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dynamic_parameter_hover_replays_bindings_aware_sites() {
    use std::fs;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-hover-replay-{nonce}"));
    let effects = root.join("common/scripted_effects");
    fs::create_dir_all(&effects).expect("scripted effects directory");
    let definitions_body = concat!(
        "pick = {\n",
        "    [[MODE] add_stability = $AMT$ ]\n",
        "    [[!MODE] add_prestige = $AMT$ ]\n",
        "}\n",
    );
    fs::write(effects.join("00_replay.txt"), definitions_body).expect("definitions");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    let definitions = DocumentId::new("file:///tmp/common/scripted_effects/00_replay.txt");
    host.open_document(
        definitions.clone(),
        1,
        definitions_body.to_owned(),
        Some(AbsPath::normalize(&effects.join("00_replay.txt"))),
    )
    .expect("open definitions");

    // Definition-side hover has no invocation: both conditional branches stay.
    let definition_position =
        u32::try_from(definitions_body.find("$AMT$").expect("parameter reference") + 1)
            .expect("position");
    let definition_hover = hover(&host.snapshot(), &definitions, definition_position)
        .expect("definition-site parameter hover");
    let constraints = definition_hover
        .contents
        .split("Inferred value constraints (per usage site): ")
        .nth(1)
        .expect("constraints line");
    assert!(
        constraints.contains("; "),
        "definition-site hover shows every branch: {}",
        definition_hover.contents
    );

    // A call site without MODE activates only the negated branch.
    let id = DocumentId::new("file:///tmp/events/hover-replay.txt");
    let unbound = "country_event = { id = replay.1 immediate = { pick = { AMT = 1 } } }\n";
    host.open_document(id.clone(), 1, unbound.to_owned(), None)
        .expect("open call site");
    let unbound_hover = hover(
        &host.snapshot(),
        &id,
        u32::try_from(unbound.find("AMT").expect("argument key") + 1).expect("position"),
    )
    .expect("call-site hover");
    let unbound_constraints = unbound_hover
        .contents
        .split("Inferred value constraints (per usage site): ")
        .nth(1)
        .expect("constraints line");
    assert!(
        !unbound_constraints.contains("; "),
        "unbound call-site hover prunes the inactive branch: {}",
        unbound_hover.contents
    );
    assert_ne!(
        constraints, unbound_constraints,
        "definition-side union and pruned call-site views differ"
    );

    // Binding MODE activates the other branch.
    let bound = "country_event = { id = replay.2 immediate = { pick = { MODE = yes AMT = 2 } } }\n";
    let bound_id = DocumentId::new("file:///tmp/events/hover-replay-2.txt");
    host.open_document(bound_id.clone(), 1, bound.to_owned(), None)
        .expect("open bound call site");
    let bound_hover = hover(
        &host.snapshot(),
        &bound_id,
        u32::try_from(bound.find("AMT").expect("argument key") + 1).expect("position"),
    )
    .expect("bound call-site hover");
    assert_ne!(
        unbound_hover.contents, bound_hover.contents,
        "binding the guard parameter changes the replayed branch: {}",
        bound_hover.contents
    );

    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_hover_shows_only_the_target_language() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/parallel.yml");
    let text = concat!(
        "l_english:\n",
        "shared_name:0 \"Earlier text\"\n",
        "shared_name:0 \"English text\"\n",
        "l_french:\n",
        "shared_name:0 \"Texte français\"\n",
        "l_german:\n",
        "shared_name:0 \"Deutscher Text\"\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let position =
        u32::try_from(text.find("shared_name").expect("localisation key") + 2).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("localisation hover");
    assert!(
        hover.contents.contains("| Earlier text |")
            && !hover.contents.contains("English text")
            && !hover.contents.contains("Texte français")
            && !hover.contents.contains("Deutscher Text")
            && !hover.contents.contains("Language")
            && !hover.contents.contains("Candidates")
            && !hover.contents.contains("ambiguous"),
        "only the target language (english by default) renders: {}",
        hover.contents
    );
    let effective = u32::try_from(text.find("shared_name").unwrap())
        .expect("effective localisation key offset");
    assert_eq!(hover.links.len(), 2);
    assert!(
        hover
            .links
            .iter()
            .all(|link| link.location.range.start() == effective)
    );
    assert!(
        hover
            .contents
            .lines()
            .last()
            .unwrap()
            .starts_with("Defined in ")
    );
}

#[test]
fn localisation_hover_prefers_the_configured_language() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.set_preferred_localisation_languages(vec!["french".to_owned()]);
    let id = DocumentId::new("file:///tmp/localisation/preferred.yml");
    let text = concat!(
        "l_english:\n",
        "shared_name:0 \"English text\"\n",
        "l_french:\n",
        "shared_name:0 \"Texte français\"\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let position =
        u32::try_from(text.find("shared_name").expect("localisation key") + 2).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("localisation hover");
    assert!(
        hover.contents.contains("| Texte français |") && !hover.contents.contains("English text"),
        "the first configured preference is the preview language: {}",
        hover.contents
    );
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
fn localisation_variable_fragment_hover_resolves_keys_and_names_placeholders() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/fragments.yml");
    let text = concat!(
        "l_english:\n",
        " my_key:0 \"Resolve $nested_key$ here\"\n",
        " nested_key:0 \"Nested text\"\n",
        " other:0 \"$WHO$ will decide\"\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open localisation");
    let snapshot = host.snapshot();

    let nested = u32::try_from(text.find("$nested_key$").expect("fragment") + 2).expect("position");
    let nested_hover = hover(&snapshot, &id, nested).expect("nested key hover");
    assert!(
        nested_hover
            .contents
            .contains("### localisation `nested_key`")
            && nested_hover.contents.contains("| Nested text |"),
        "resolvable fragment hovers as its key: {}",
        nested_hover.contents
    );

    let placeholder = u32::try_from(text.find("$WHO$").expect("fragment") + 2).expect("position");
    let placeholder_hover = hover(&snapshot, &id, placeholder).expect("placeholder hover");
    assert!(
        placeholder_hover.contents.contains("### `WHO`")
            && placeholder_hover
                .contents
                .contains("Localisation variable placeholder"),
        "unresolvable fragment names itself a placeholder: {}",
        placeholder_hover.contents
    );
}

#[test]
fn dynamic_set_hover_links_the_declaration_under_the_cursor() {
    let (host, id) = snapshot(concat!(
        "country_event = { id = p.1 immediate = { ",
        "set_variable = { which = my_stab_var value = 1 } ",
        "change_variable = { which = my_stab_var value = 2 } ",
        "} }\n",
    ));
    let text = "country_event = { id = p.1 immediate = { set_variable = { which = my_stab_var value = 1 } change_variable = { which = my_stab_var value = 2 } } }\n";
    let position =
        u32::try_from(text.find("my_stab_var").expect("variable") + 1).expect("position");
    let hover = hover(&host.snapshot(), &id, position).expect("variable hover");
    assert!(
        hover.contents.contains("### variable `my_stab_var`"),
        "variable values hover through the dynamic set: {}",
        hover.contents
    );
    assert_eq!(hover.links.len(), 1);
    assert_eq!(hover.links[0].location.range.start(), position - 1);
    assert!(!hover.contents.contains("Candidates"));
}

#[test]
fn semantic_hover_infers_modifier_kind_from_workspace_membership() {
    use std::path::PathBuf;

    let root = std::env::temp_dir().join(format!("pdc-infer-modifier-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("common/event_modifiers")).expect("modifier directory");
    std::fs::create_dir_all(root.join("common/static_modifiers")).expect("static directory");
    std::fs::create_dir_all(root.join("events")).expect("events directory");
    std::fs::create_dir_all(root.join("localisation/english")).expect("localisation directory");
    std::fs::write(
        root.join("common/event_modifiers/00_demo.txt"),
        "demo_test_modifier = { awareness = 1 }\n",
    )
    .expect("write event modifier");
    std::fs::write(
        root.join("common/static_modifiers/00_demo.txt"),
        "demo_static_mod = { discipline = 0.05 }\n",
    )
    .expect("write static modifier");
    std::fs::write(
        root.join("localisation/english/demo_l_english.yml"),
        "l_english:\n demo_test_modifier:0 \"Tear of Iset\"\n demo_static_mod:0 \"Static Tear\"\n",
    )
    .expect("write localisation");
    let text = concat!(
        "country_event = {\n",
        "  id = demo.1\n",
        "  immediate = {\n",
        "    add_country_modifier = { name = demo_test_modifier duration = 365 }\n",
        "    remove_country_modifier = demo_static_mod\n",
        "    add_country_modifier = { name = demo_unknown_modifier duration = 1 }\n",
        "  }\n",
        "}\n",
    );
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan modifier root");
    let id = DocumentId::new("file:///tmp/events/demo_events.txt");
    host.open_document(
        id.clone(),
        1,
        text.to_owned(),
        Some(AbsPath::normalize(&PathBuf::from("events/demo_events.txt"))),
    )
    .expect("open event document");
    let snapshot = host.snapshot();

    let position = u32::try_from(
        text.find("demo_test_modifier")
            .expect("event modifier value")
            + 3,
    )
    .expect("position");
    let result = hover(&snapshot, &id, position).expect("event modifier hover");
    assert!(
        result
            .contents
            .contains("### event_modifier `demo_test_modifier`"),
        "{}",
        result.contents
    );
    assert!(
        result.contents.contains("Tear of Iset"),
        "{}",
        result.contents
    );

    let position = u32::try_from(text.find("demo_static_mod").expect("static modifier value") + 3)
        .expect("position");
    let result = hover(&snapshot, &id, position).expect("static modifier hover");
    assert!(
        result
            .contents
            .contains("### static_modifier `demo_static_mod`"),
        "{}",
        result.contents
    );
    assert!(
        result.contents.contains("Static Tear"),
        "{}",
        result.contents
    );

    // Membership cannot resolve an unknown modifier, so the value keeps the
    // multi-alternative rule hover and the mismatch validation instead of a
    // guessed symbol interpretation.
    let position = u32::try_from(text.find("demo_unknown_modifier").expect("unknown value") + 3)
        .expect("position");
    let result = hover(&snapshot, &id, position).expect("unknown modifier hover");
    assert!(
        !result.contents.contains("### event_modifier")
            && !result.contents.contains("### static_modifier"),
        "{}",
        result.contents
    );
    assert!(
        result
            .contents
            .contains("| Valid scopes | Allowed values |")
            && result.contents.contains("Invalid value"),
        "{}",
        result.contents
    );
    std::fs::remove_dir_all(root).expect("cleanup");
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
    let card = crate::hover_card::hover_card_with_cancellation(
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
