use super::*;

#[test]
fn ir_list_references_exclude_nested_field_values() {
    let mut host = host();
    let province = open(
        &mut host,
        "map/positions.txt",
        "144 = { position = { 0 0 } }",
    );
    let source = "audit_area = { color = { 144 0 32 } 144 9999 }";
    let id = open(&mut host, "map/area.txt", source);
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    let references = hir
        .references()
        .iter()
        .filter(|reference| reference.kind.as_ref() == "province_id")
        .collect::<Vec<_>>();
    assert_eq!(references.len(), 2, "{references:#?}");
    assert_eq!(references[0].name, "144");
    assert_eq!(references[1].name, "9999");
    assert!(definition(&snapshot, &id, source.find("144").unwrap() as u32 + 1).is_empty());
    let targets = definition(&snapshot, &id, source.rfind("144").unwrap() as u32 + 1);
    assert_eq!(targets.len(), 1, "{targets:#?}");
    assert_eq!(targets[0].document.as_ref(), Some(&province));
    let errors = diagnostics(&snapshot, &id)
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == crate::Severity::Error)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].message.contains("9999"), "{errors:#?}");

    host.close_document(&id).unwrap();
    let invalid = open(
        &mut host,
        "map/area.txt",
        "audit_area = { color = { wrong 0 32 } 144 }",
    );
    let errors = diagnostics(&host.snapshot(), &invalid);
    assert!(
        errors.iter().any(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidValue && diagnostic.message.contains("wrong")
        }),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("unknown province_id"))
    );
}

#[test]
fn ir_resolved_overlapping_reference_branches_retain_navigation() {
    let mut host = host();
    open(
        &mut host,
        "common/government_reforms/overlap.txt",
        "phase5_basic = { basic_reform = yes } constitutional_republic = { legacy_government = yes } phase5_new = { legacy_government = no }",
    );
    open(
        &mut host,
        "map/ambient_object.txt",
        "type = { type = eagle use_animation = yes object = { name = phase5_monument hidden_on_start = no position = { 1 2 3 } rotation = { 0 0 0 } } }",
    );
    let project_source = "phase5_monument = { type = monument on_built = { show_ambient_object = phase5_monument } on_destroyed = { hide_ambient_object = phase5_monument } }";
    let project = open(
        &mut host,
        "common/great_projects/overlap.txt",
        project_source,
    );
    let source = "country_event = { id = phase5.overlap trigger = { has_reform = phase5_basic has_reform = constitutional_republic has_reform = phase5_new } immediate = { add_government_reform = constitutional_republic } }";
    let event = open(&mut host, "events/reference-overlap.txt", source);
    let snapshot = host.snapshot();
    assert_eq!(
        definition(
            &snapshot,
            &event,
            source.find("phase5_basic").unwrap() as u32 + 1
        )
        .len(),
        1
    );
    for position in [
        source.find("constitutional_republic").unwrap(),
        source.rfind("constitutional_republic").unwrap(),
        source.find("phase5_new").unwrap(),
    ] {
        assert_eq!(definition(&snapshot, &event, position as u32 + 1).len(), 1);
    }
    assert!(
        !diagnostics(&snapshot, &event)
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue)
    );
    let refs = snapshot
        .document(&event)
        .unwrap()
        .hir()
        .unwrap()
        .references();
    assert_eq!(
        refs.iter()
            .filter(|r| r.kind.as_ref() == "government_reform" && r.name == "phase5_basic")
            .count(),
        1,
        "{refs:?}"
    );
    let refs = snapshot
        .document(&project)
        .unwrap()
        .hir()
        .unwrap()
        .references();
    for kind in ["ambient_object", "great_project"] {
        assert_eq!(
            refs.iter()
                .filter(|r| r.kind.as_ref() == kind && r.name == "phase5_monument")
                .count(),
            2,
            "{refs:?}"
        );
    }
    let position = project_source.rfind("phase5_monument").unwrap() as u32;
    // Navigation selects one namespace at a position; neither resolved branch
    // may disappear from the indexed reference set.
    assert_eq!(definition(&snapshot, &project, position + 1).len(), 1);
}

#[test]
fn ir_quoted_preview_payload_symbols_match_direct_preview_symbols() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/preview.txt",
        "preview = { tooltip = { $body$ } $body$ }",
    );
    let source = "country_event = { id = phase5.preview immediate = { tooltip = { set_country_flag = direct_preview } preview = { body = \"set_country_flag = quoted_preview clr_country_flag = quoted_preview\" } } option = { name = phase5.preview } }";
    let id = open(&mut host, "events/preview.txt", source);
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert_eq!(
        hir.definition_attributes()
            .iter()
            .filter(|attrs| attrs.kind.as_ref() == "country_flag" && attrs.name == "quoted_preview")
            .count(),
        1
    );
    for name in ["direct_preview", "quoted_preview"] {
        assert!(
            hir.definitions()
                .iter()
                .any(|d| d.kind.as_ref() == "country_flag" && d.name == name),
            "{:?}",
            hir.definitions()
        );
    }
    let position = source.rfind("quoted_preview").unwrap() as u32;
    let targets = definition(&snapshot, &id, position + 1);
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(
        targets[0].range.start(),
        source.find("quoted_preview").unwrap() as u32
    );
}

#[test]
fn ir_structural_flags_do_not_filter_symbol_references_or_completion() {
    let mut host = host();
    open(
        &mut host,
        "common/church_aspects/subtypes.txt",
        "ordinary = { } explicit = { is_blessing = no } blessed = { is_blessing = yes } malformed = { is_blessing = wrong }",
    );
    open(
        &mut host,
        "common/imperial_reforms/subtypes.txt",
        "hre_test = { empire = hre } china_test = { empire = celestial_empire }",
    );
    open(
        &mut host,
        "common/tradegoods/subtypes.txt",
        "coal_test = { is_latent = yes } grain_test = { }",
    );
    let valid = open(
        &mut host,
        "common/scripted_triggers/subtypes-valid.txt",
        "valid = { has_church_aspect = ordinary has_church_aspect = explicit hre_reform_passed = hre_test empire_of_china_reform_passed = china_test has_latent_trade_goods = coal_test }",
    );
    let valid_items = diagnostics(&host.snapshot(), &valid);
    assert!(
        !valid_items
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue),
        "{valid_items:#?}"
    );
    let religion = open(
        &mut host,
        "common/religions/subtypes.txt",
        "test_group = { test_religion = { aspects = { ordinary explicit } blessings = { blessed ordinary } } }",
    );
    let religion_items = diagnostics(&host.snapshot(), &religion);
    assert!(
        !religion_items
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue),
        "{religion_items:#?}"
    );
    let invalid = open(
        &mut host,
        "common/scripted_triggers/subtypes-invalid.txt",
        "invalid = { has_church_aspect = blessed has_church_aspect = malformed hre_reform_passed = china_test empire_of_china_reform_passed = hre_test has_latent_trade_goods = grain_test }",
    );
    let invalid_items = diagnostics(&host.snapshot(), &invalid);
    assert!(
        !invalid_items
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidValue),
        "{invalid_items:#?}"
    );
    let source = "suggestions = { has_church_aspect = }";
    let cursor = source.find("= }").unwrap() as u32 + 2;
    let id = open(
        &mut host,
        "common/scripted_triggers/all-aspects.txt",
        source,
    );
    let labels = complete(&host.snapshot(), &id, cursor)
        .items
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>();
    for name in ["ordinary", "explicit", "blessed", "malformed"] {
        assert!(
            labels.iter().any(|label| label == name),
            "{name}: {labels:?}"
        );
    }
}

#[test]
fn ir_indexed_symbol_patterns_are_hidden_by_overlays_and_restored_on_close() {
    let root = super::super::support::temp_root("ir-indexed-pattern");
    let path = root.join("common/scripted_effects/pattern.txt");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "pattern = { set_country_flag = PREFIX_$name$_END }").unwrap();
    let mut host = host();
    host.apply_change(engine::WorkspaceChange::SetSourceRoots(vec![
        engine::SourceRoot::new(
            engine::SourceRootId::new(1),
            engine::SourceRootKind::Project,
            text::AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let usage = open(
        &mut host,
        "events/indexed-pattern.txt",
        "country_event = { id = phase5.pattern trigger = { has_country_flag = PREFIX_one_END } }",
    );
    let invalid = |host: &AnalysisHost| {
        diagnostics(&host.snapshot(), &usage)
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidValue)
    };
    assert!(!invalid(&host)); // Populate the immutable index pattern cache.
    let declaration = DocumentId::new(format!("file://{}", path.display()));
    host.open_document(
        declaration.clone(),
        1,
        "pattern = { set_country_flag = OTHER_$name$_END }".into(),
        Some(text::AbsPath::normalize(&path)),
    )
    .unwrap();
    assert!(invalid(&host), "the overlay must hide the indexed pattern");
    host.close_document(&declaration).unwrap();
    assert!(
        !invalid(&host),
        "closing the overlay restores the indexed pattern"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ir_trade_node_entries_push_province_and_references_still_navigate() {
    let mut host = host();
    open(&mut host, "map/positions.txt", "1 = { position = { 0 0 } }");
    let node = open(
        &mut host,
        "common/tradenodes/scope-merge.txt",
        "phase5_node = { location = 1 members = { 1 } end = no inland = no ai_will_propagate_through_trade = no }",
    );
    let body = "add_base_tax = 1 owner = { add_prestige = 1 } every_trade_node_member_country = { limit = { always = yes } add_prestige = 1 }";
    let iterators = [
        "every_active_trade_node",
        "random_active_trade_node",
        "random_trade_node",
        "home_trade_node_effect_scope",
    ];
    let effects = iterators
        .map(|key| format!("{key} = {{ limit = {{ always = yes }} {body} }}"))
        .join(" ");
    // The direct home-node scope has no iterator guard.
    let effects = effects.replace(
        "home_trade_node_effect_scope = { limit = { always = yes }",
        "home_trade_node_effect_scope = {",
    );
    let source = format!(
        "country_event = {{ id = phase5.node_entries immediate = {{ {effects} }} option = {{ name = phase5.node_entries }} }}"
    );
    let id = open(&mut host, "events/node-entries.txt", &source);
    let snapshot = host.snapshot();
    let items = diagnostics(&snapshot, &id);
    assert!(
        items.iter().all(|d| !matches!(
            d.code,
            DiagnosticCode::WrongScope
                | DiagnosticCode::UnknownKey
                | DiagnosticCode::InvalidValue
                | DiagnosticCode::Cardinality
        )),
        "{items:#?}"
    );
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    for key in iterators {
        let start = source.find(&format!("{key} = {{")).unwrap() as u32;
        let fact = hir
            .scope_facts()
            .iter()
            .find(|fact| fact.range.start() == start)
            .expect("entry scope fact");
        assert_eq!(
            fact.transition.as_ref().unwrap().current[0],
            hir::ScopeValue::known_single("province"),
            "{key}: {fact:?}"
        );
    }
    let source = "phase5_source = { location = 2 members = { 2 } outgoing = { name = phase5_node control = { 0 0 } } }";
    let id = open(&mut host, "common/tradenodes/earlier.txt", source);
    let snapshot = host.snapshot();
    let targets = definition(
        &snapshot,
        &id,
        source.find("phase5_node").unwrap() as u32 + 1,
    );
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(targets[0].document.as_ref(), Some(&node));
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert!(hir.references().iter().any(
        |reference| reference.kind.as_ref() == "trade_node" && reference.name == "phase5_node"
    ));
    assert!(
        diagnostics(&snapshot, &node)
            .iter()
            .all(|d| d.code != DiagnosticCode::InvalidValue)
    );

    let source = "province_event = { id = phase5.node_values trigger = { trade_node = { same_trade_node_as = PREV } same_trade_node_as = ROOT } }";
    let id = open(&mut host, "events/node-province-values.txt", source);
    assert!(
        diagnostics(&host.snapshot(), &id).iter().all(|d| !matches!(
            d.code,
            DiagnosticCode::InvalidValue | DiagnosticCode::WrongScope
        )),
        "{:?}",
        diagnostics(&host.snapshot(), &id)
    );
}

#[test]
fn ir_definition_affixes_are_preserved_by_navigation_and_rename() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/ancestors.txt",
        "add_ruler_personality_ancestor = { add_ruler_personality = ancestor_$key$_personality }",
    );
    let source = "ancestor_sage_personality = {}";
    let declaration = open(
        &mut host,
        "common/ancestor_personalities/affixes.txt",
        source,
    );
    let call_source = "country_event = { id = phase5.affixes immediate = { add_ruler_personality_ancestor = { key = sage } } }";
    let call = open(&mut host, "events/affixes.txt", call_source);
    let snapshot = host.snapshot();
    let position = call_source.find("sage").unwrap() as u32;
    let targets = definition(&snapshot, &call, position + 1);
    assert_eq!(targets.len(), 1, "{targets:?}");
    let range = targets[0].range;
    assert_eq!(
        &source[range.start() as usize..range.end() as usize],
        "sage"
    );
    let edits = crate::rename(&snapshot, &call, position + 1, "wise").unwrap();
    let edit = edits
        .edits
        .iter()
        .find(|edit| edit.location.document.as_ref() == Some(&declaration))
        .unwrap();
    assert_eq!(
        &source[edit.location.range.start() as usize..edit.location.range.end() as usize],
        "sage"
    );
}

#[test]
fn ir_symbols_navigate_across_overlays() {
    let mut host = host();
    let target = open(
        &mut host,
        "events/target.txt",
        "country_event = { id = phase4.1 is_triggered_only = yes }",
    );
    let source =
        "country_event = { id = phase4.2 immediate = { country_event = { id = phase4.1 } } }";
    let caller = open(&mut host, "events/caller.txt", source);
    let locations = definition(
        &host.snapshot(),
        &caller,
        source.rfind("phase4.1").unwrap() as u32 + 2,
    );
    assert!(
        locations
            .iter()
            .any(|location| location.document.as_ref() == Some(&target)),
        "{locations:?}"
    );
}

#[test]
fn ir_event_subtypes_restrict_on_action_references() {
    let mut host = host();
    open(
        &mut host,
        "events/types.txt",
        "country_event = { id = phase4.country } province_event = { id = phase4.province }",
    );
    let id = open(
        &mut host,
        "common/on_actions/test.txt",
        "on_yearly_pulse = { events = { phase4.province } }",
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        values
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue),
        "{values:#?}"
    );
}

#[test]
fn ir_localisation_definitions_navigate_and_preview() {
    let mut host = host();
    let target = open(
        &mut host,
        "localisation/phase4_l_english.yml",
        "l_english:\n phase4.title:0 \"A title\"\n",
    );
    let source =
        "country_event = { id = phase4.1 title = phase4.title option = { name = phase4.title } }";
    let caller = open(&mut host, "events/localised.txt", source);
    let position = source.find("phase4.title").unwrap() as u32 + 2;
    let locations = definition(&host.snapshot(), &caller, position);
    assert!(
        locations
            .iter()
            .any(|location| location.document.as_ref() == Some(&target)),
        "{locations:?}"
    );
    let value = hover(&host.snapshot(), &caller, position).expect("localisation hover");
    assert!(value.contents.contains("A title"), "{}", value.contents);
}

#[test]
fn ir_nested_definitions_and_quoted_ranges_use_actual_source_shape() {
    let mut host = host();
    let source = "series = { slot = 1 potential = {} mission_one = { icon = GFX_unknown trigger = \"always = maybe\" effect = \"add_prestige = 1\" } }";
    let id = open(&mut host, "missions/phase4.txt", source);
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert!(
        hir.definitions()
            .iter()
            .any(|definition| definition.kind.as_ref() == "mission"
                && definition.name == "mission_one"),
        "{:?}",
        hir.definitions()
    );
    let values = diagnostics(&snapshot, &id);
    for name in ["trigger", "effect"] {
        assert!(
            values
                .iter()
                .any(|value| value.code == DiagnosticCode::InvalidValue
                    && value.message.contains(&format!("`{name}` expects a block"))),
            "{values:#?}"
        );
    }
    assert!(
        !hir.references()
            .iter()
            .any(|reference| reference.name == "add_prestige")
    );
}

#[test]
fn ir_file_roots_keep_country_tag_definitions_and_bare_graphical_culture_completion() {
    let mut host = host();
    let tags = open(
        &mut host,
        "common/country_tags/test.txt",
        "ABC = \"countries/Abc.txt\"\nF0",
    );
    let snapshot = host.snapshot();
    assert!(
        snapshot
            .document(&tags)
            .unwrap()
            .hir()
            .unwrap()
            .definitions()
            .iter()
            .any(|def| { def.kind.as_ref() == "country_tag" && def.name == "ABC" })
    );
    let items = complete(
        &snapshot,
        &tags,
        snapshot.document(&tags).unwrap().text().len() as u32,
    )
    .items;
    assert_eq!(
        items
            .iter()
            .find(|item| item.label == "F00")
            .expect("built-in tag")
            .insert_text,
        "F00 = \"$0\""
    );
    let cultures = open(&mut host, "common/graphicalculturetype.txt", "");
    let items = complete(&host.snapshot(), &cultures, 0).items;
    assert_eq!(items.len(), 12);
    assert_eq!(
        items
            .iter()
            .find(|item| item.label == "westerngfx")
            .unwrap()
            .insert_text,
        "westerngfx"
    );
}

#[test]
fn ir_country_tags_validate_against_definitions_and_runtime_seeds() {
    let mut host = host();
    open(
        &mut host,
        "common/country_tags/test.txt",
        "FRA = \"countries/France.txt\"",
    );
    let id = open(
        &mut host,
        "history/provinces/1 - Test.txt",
        "owner = FRA controller = F00 add_core = FRA",
    );
    assert!(
        !diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|value| { value.code == DiagnosticCode::InvalidValue })
    );
    let id = open(
        &mut host,
        "history/provinces/2 - Invalid.txt",
        "owner = name",
    );
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|value| { value.code == DiagnosticCode::InvalidValue }),
        "metadata keys must never become country tags"
    );
}

#[test]
fn ir_value_definitions_record_one_payload_symbol_per_write() {
    let mut host = host();
    let source =
        "test = { set_ruler_flag = first set_ruler_flag = first set_country_flag = second }";
    let id = open(
        &mut host,
        "common/scripted_effects/value-definitions.txt",
        source,
    );
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    for (kind, name, count) in [("ruler_flag", "first", 2), ("country_flag", "second", 1)] {
        let definitions = hir
            .definitions()
            .iter()
            .filter(|def| def.kind.as_ref() == kind)
            .collect::<Vec<_>>();
        assert_eq!(definitions.len(), count, "{definitions:#?}");
        assert!(definitions.iter().all(|def| def.name == name
            && &source[usize::try_from(def.selection_range.start()).unwrap()
                ..usize::try_from(def.selection_range.end()).unwrap()]
                == name));
    }
    assert!(
        !hir.definitions()
            .iter()
            .any(|def| def.name.starts_with("set_"))
    );
}

#[test]
fn ir_enum_literals_are_validated_without_workspace_reference_errors() {
    let mut host = host();
    for (path, source) in [
        (
            "events/months.txt",
            "country_event = { id = enum.1 mean_time_to_happen = { months = 3 } option = { name = enum.option } }",
        ),
        ("common/alerts.txt", "sound = { HIGH = new_alert }"),
    ] {
        let id = open(&mut host, path, source);
        assert!(
            !diagnostics(&host.snapshot(), &id)
                .iter()
                .any(|value| { value.code == DiagnosticCode::InvalidValue }),
            "{}: {:?}",
            path,
            diagnostics(&host.snapshot(), &id)
        );
    }
    let mut invalid_host = self::host();
    let id = open(
        &mut invalid_host,
        "common/alerts.txt",
        "sound = { INVALID_LEVEL = new_alert }",
    );
    assert!(
        diagnostics(&invalid_host.snapshot(), &id)
            .iter()
            .any(|value| {
                value.code == DiagnosticCode::UnknownKey
                    || value.code == DiagnosticCode::InvalidValue
            }),
        "undeclared enum rows remain rejected"
    );
}

#[test]
fn repeated_variable_names_restart_per_block_and_keep_excess_references() {
    let mut host = host();
    let source = "test = {
        set_variable = { which = origin value = 2 }
        set_variable = { which = target WHICH = origin which = extra }
        change_variable = { which = second which = origin }
        random_variable = { which = third which = origin }
        hidden_effect = { set_variable = { which = nested which = origin } }
    }";
    let id = open(&mut host, "common/scripted_effects/ordinal.txt", source);
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    let defs = hir
        .definitions()
        .iter()
        .filter(|d| d.kind.as_ref() == "variable")
        .map(|d| d.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(defs, ["origin", "target", "second", "third", "nested"]);
    let mut refs = hir
        .references()
        .iter()
        .filter(|r| r.kind.as_ref() == "variable")
        .collect::<Vec<_>>();
    refs.sort_by_key(|r| r.range.start());
    let names = refs
        .iter()
        .map(|r| {
            assert_eq!(
                &source[r.range.start() as usize..r.range.end() as usize],
                r.name
            );
            r.name.as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(names, ["origin", "extra", "origin", "origin", "origin"]);
    let first = source.find("origin").unwrap() as u32;
    let last = source.rfind("origin").unwrap() as u32;
    let targets = definition(&snapshot, &id, last + 1);
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(targets[0].range.start(), first);
    let uses = crate::references(&snapshot, &id, first + 1, false);
    assert_eq!(uses.len(), 4, "{uses:?}");
    assert!(
        diagnostics(&snapshot, &id)
            .iter()
            .any(|d| d.code == DiagnosticCode::Cardinality && d.message.contains("at most 2"))
    );
}

#[test]
fn ir_block_forms_preserve_alternative_variable_operands() {
    let mut host = host();
    for (name, source) in [
        (
            "named",
            "set_variable = { which = lhs value = 1 } change_variable = { which = lhs value = 2 }",
        ),
        (
            "two-vars",
            "set_variable = { which = lhs value = 1 } set_variable = { which = rhs value = 2 } change_variable = { which = lhs which = rhs }",
        ),
        (
            "shorthand",
            "set_variable = { lhs = 1 } change_variable = { lhs = 2 }",
        ),
    ] {
        let id = open(
            &mut host,
            &format!("common/scripted_effects/{name}.txt"),
            &format!("test = {{ {source} }}"),
        );
        let values = diagnostics(&host.snapshot(), &id);
        assert!(
            !values.iter().any(|diagnostic| matches!(
                diagnostic.code,
                DiagnosticCode::Cardinality
                    | DiagnosticCode::UnknownKey
                    | DiagnosticCode::InvalidValue
            )),
            "{name}: {values:#?}"
        );
    }
    for (index, source) in [
        "",
        "which = lhs",
        "which = lhs which = rhs value = 1",
        "which = lhs value = 1 other = 2",
        "one = 1 two = 2 three = 3",
    ]
    .into_iter()
    .enumerate()
    {
        let id = open(
            &mut host,
            &format!("common/scripted_effects/invalid-{index}.txt"),
            &format!("test = {{ change_variable = {{ {source} }} }}"),
        );
        assert!(
            diagnostics(&host.snapshot(), &id)
                .iter()
                .any(|diagnostic| diagnostic.code == DiagnosticCode::Cardinality
                    && diagnostic.message.contains("forms")),
            "invalid form accepted: {source}"
        );
    }
}
