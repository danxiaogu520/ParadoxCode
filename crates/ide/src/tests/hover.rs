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
            .filter(|diagnostic| {
                matches!(
                    diagnostic.code,
                    DiagnosticCode::InvalidBoolean | DiagnosticCode::UnresolvedReference
                )
            })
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

mod localised;

mod signatures;

mod previews;
