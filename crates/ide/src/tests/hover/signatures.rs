use super::*;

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
