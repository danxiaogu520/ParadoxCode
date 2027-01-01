use super::*;

#[test]
fn default_map_is_reachable_and_numeric_fields_use_the_loader_types() {
    let ds = check(
        "map/default.map",
        r#"
        width = wrong height = 256 max_provinces = 2048
        canal_definition = { name = custom x = 1 y = bad }
        not_a_map_field = 1
    "#,
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidNumber), 2, "{ds:#?}");
    assert_eq!(count(&ds, DiagnosticCode::UnknownKey), 1, "{ds:#?}");
}

#[test]
fn only_removing_province_modifiers_falls_back_to_all_owned_provinces() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (dir, source) in [
        (
            "common/event_modifiers",
            "bonus_mod = { local_tax_modifier = 0.1 }",
        ),
        (
            "common/scripted_effects",
            "remove_bonus = { remove_province_modifier = $which$_mod }",
        ),
    ] {
        host.open_document(
            DocumentId::new(format!("file:///tmp/{dir}/test.txt")),
            1,
            source.into(),
            None,
        )
        .unwrap();
    }
    let id = DocumentId::new("file:///tmp/events/bonus.txt");
    let source = "country_event = { id = 10 is_triggered_only = yes hidden = yes immediate = {
        remove_bonus = { which = bonus }
        remove_province_modifier = bonus_mod
        remove_country_modifier = bonus_mod
        if = { limit = { has_country_modifier = bonus_mod } add_prestige = 1 }
        add_province_modifier = { name = bonus_mod duration = 1 }
        capital_scope = { remove_bonus = { which = bonus }
            add_province_modifier = { name = bonus_mod duration = 1 }
        }
    } }";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code, DiagnosticCode::InvalidContext);
    assert_eq!(
        ds[0].range.start(),
        source.find("add_province_modifier").unwrap() as u32
    );
}

#[test]
fn map_setup_uses_full_setting_names() {
    for key in ["normal", "historical", "random", "custom"] {
        let ds = event("country", &format!("map_setup = map_setup_{key}"), "");
        assert_eq!(count(&ds, DiagnosticCode::InvalidEnum), 0, "{ds:?}");
    }
    let ds = event("country", "map_setup = normal", "");
    assert_eq!(count(&ds, DiagnosticCode::InvalidEnum), 1, "{ds:?}");
}

#[test]
fn investment_allow_checks_the_province_in_this_and_the_investor_in_root() {
    let ds = check(
        "common/tradecompany_investments/example.txt",
        "example = { allow = { is_city = yes ROOT = { is_at_war = yes is_city = yes } } }",
    );
    assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 1, "{ds:?}");
    assert!(
        ds.iter()
            .any(|d| d.code == DiagnosticCode::InvalidContext && d.message.contains("is_city")),
        "{ds:?}"
    );
}

#[test]
fn outgoing_references_use_the_exact_node_name_and_database_order() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let add = |host: &mut engine::AnalysisHost, file: &str, text: &str| {
        let id = DocumentId::new(format!("file:///tmp/common/tradenodes/{file}.txt"));
        host.open_document(id.clone(), 1, text.to_owned(), None)
            .unwrap();
        id
    };
    // Open in reverse order to exercise the reader's directory order.
    let last = add(
        &mut host,
        "z",
        "terminal = { location = 12 members = { 12 } }",
    );
    let source = "Middle = { location = 11 members = { 11 } \
        outgoing = { name = terminal control = { 0 0 } } \
        outgoing = { name = first control = { 0 0 } } } \
        late = { location = 14 members = { 14 } \
        outgoing = { name = Middle control = { 0 0 } } \
        outgoing = { name = middle control = { 0 0 } } }";
    let mid = add(&mut host, "m", source);
    let first = add(
        &mut host,
        "a",
        "first = { location = 10 members = { 10 } outgoing = { name = Middle control = { 0 0 } } }",
    );
    let snap = host.snapshot();
    let ds = diagnostics(&snap, &mid);
    let warnings = ds
        .iter()
        .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
        .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
        .collect::<Vec<_>>();
    assert_eq!(warnings, ["first", "Middle"], "{ds:?}");
    assert_eq!(
        count(
            &diagnostics(&snap, &first),
            DiagnosticCode::LoadTimeReference
        ),
        0
    );
    assert!(definition(&snap, &mid, source.find("middle").unwrap() as u32).is_empty());
    assert_eq!(
        definition(&snap, &mid, source.find("terminal").unwrap() as u32)[0]
            .document
            .as_ref(),
        Some(&last)
    );
    let ds = check(
        "common/tradenodes/local.txt",
        "up = { location = 1 members = { 1 } outgoing = { name = down control = { 1 2 } } } down = { location = 2 members = { 2 } }",
    );
    assert_eq!(count(&ds, DiagnosticCode::LoadTimeReference), 0);
}

#[test]
fn duplicate_node_members_ignore_locations_and_routes_but_track_earlier_files() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let earlier = DocumentId::new("file:///tmp/common/tradenodes/a.txt");
    let later = DocumentId::new("file:///tmp/common/tradenodes/b.txt");
    let source = "B = { location = 2 members = { 2 3 3 1 } color = { 0.8 0.1 1.0 } } C = { location = 4 members = { 4 2 } }";
    host.open_document(later.clone(), 1, source.to_owned(), None)
        .unwrap();
    host.open_document(earlier.clone(),1,
        "A = { location = 1 members = { 1 } outgoing = { name = B path = { 1 2 3 4 } control = { 5 6 } } }".to_owned(),None).unwrap();
    let check_members = |snapshot: &engine::AnalysisSnapshot, expected: &[&str]| {
        let ds = diagnostics(snapshot, &later);
        let hits = ds
            .iter()
            .filter(|d| d.code == DiagnosticCode::LoadTimeReference)
            .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(hits, expected, "{ds:?}");
        assert!(
            ds.iter().all(
                |d| d.code != DiagnosticCode::UnresolvedReference || !d.message.contains("0.8")
            ),
            "{ds:?}"
        );
    };
    check_members(&host.snapshot(), &["3", "1", "2"]);
    host.apply_document_changes(
        &earlier,
        2,
        &[engine::TextChange::full(
            "A = { location = 9 members = { 9 } }",
        )],
    )
    .unwrap();
    check_members(&host.snapshot(), &["3", "2"]);
}

#[test]
fn saved_names_can_use_the_current_province() {
    for scope in ["province", "country"] {
        for kind in ["advisor", "leader", "simple", "unit"] {
            let ds = event(
                scope,
                "",
                &format!(
                    "hidden_effect = {{ set_saved_name = {{ key = my_name type = {kind} }} }}"
                ),
            );
            assert_eq!(count(&ds, DiagnosticCode::InvalidContext), 0, "{ds:?}");
            assert_eq!(
                count(&ds, DiagnosticCode::InvalidEnum),
                usize::from(kind == "unit"),
                "{ds:?}"
            );
        }
    }
}
