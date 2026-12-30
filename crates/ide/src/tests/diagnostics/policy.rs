use super::*;

#[test]
fn semantic_rule_severity_reaches_editor_diagnostic() {
    let (host, id) = semantic_snapshot_with_severity("trigger = { foo = maybe }\n", Some(2));
    let diagnostics = diagnostics(&host.snapshot(), &id);
    let invalid_value = diagnostics
        .iter()
        .find(|item| item.code == DiagnosticCode::InvalidValue)
        .expect("invalid semantic rules value diagnostic");
    assert_eq!(invalid_value.severity, 2);
    // Rule provenance stays on the structured field; the message itself must
    // never name the rules source.
    assert!(
        invalid_value
            .provenance
            .as_ref()
            .and_then(|provenance| provenance.source_file.as_deref())
            .is_some_and(|file| file.contains("fixture.json")),
        "{invalid_value:?}"
    );
}

#[test]
fn typed_name_fields_do_not_inherit_the_localisation_fallback() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/typed-name.txt");
    let text = "country_event = { id = names.1 option = { name = missing_option_loc } immediate = { add_country_modifier = { name = runtime_modifier duration = 1 } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == DiagnosticCode::UnknownLocalisationKey
            && diagnostic.message.contains("missing_option_loc")
    }));
    assert!(
        diagnostics.iter().all(|diagnostic| {
            diagnostic.code != DiagnosticCode::UnknownLocalisationKey
                || !diagnostic.message.contains("runtime_modifier")
        }),
        "modifier identifiers must not be treated as localisation: {diagnostics:?}"
    );
}

#[test]
fn severity_review_unknown_keys_are_errors_and_known_keys_are_accepted() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/map/terrain.txt");
    host.open_document(
        id.clone(),
        1,
        "categories = { grasslands = { type = grasslands color = { 0 1 2 } } }\ncompletely_wrong_key = { type = grasslands }\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from("/tmp/map/terrain.txt"))),
    )
    .expect("open terrain");
    let terrain_results = diagnostics(&host.snapshot(), &id);
    assert!(
        terrain_results.iter().all(|diagnostic| {
            diagnostic.code != DiagnosticCode::UnknownKey
                || !diagnostic.message.contains("grasslands")
        }),
        "terrain names must be accepted: {terrain_results:?}"
    );

    let technology = DocumentId::new("file:///tmp/common/technology.txt");
    host.open_document(
        technology.clone(),
        1,
        "groups = { adm = { adm_tech = \"technologies/adm.txt\" totally_wrong = 1 } }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/common/technology.txt",
        ))),
    )
    .expect("open technology");
    let technology_results = diagnostics(&host.snapshot(), &technology);
    assert!(
        technology_results.iter().all(|diagnostic| {
            diagnostic.code != DiagnosticCode::UnknownKey
                || !diagnostic.message.contains("adm_tech")
        }),
        "technology table keys must be accepted: {technology_results:?}"
    );
    let unknown = technology_results
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::UnknownKey
                && diagnostic.message.contains("totally_wrong")
        })
        .unwrap_or_else(|| panic!("unknown key must be reported: {technology_results:?}"));
    assert_eq!(
        unknown.severity, 1,
        "unknown keys are errors: {technology_results:?}"
    );
}

#[test]
fn severity_review_color_overflow_is_a_warning_and_missing_ruler_an_error() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let natives = DocumentId::new("file:///tmp/common/natives/00_test.txt");
    host.open_document(
        natives.clone(),
        1,
        "natives_test = { graphical_culture = inuitgfx color = { 0 255 400 } }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/common/natives/00_test.txt",
        ))),
    )
    .expect("open natives");
    let natives_results = diagnostics(&host.snapshot(), &natives);
    let overflow = natives_results
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidValue && diagnostic.message.contains("400")
        })
        .unwrap_or_else(|| panic!("color overflow must be reported: {natives_results:?}"));
    assert_eq!(overflow.severity, 2, "clamped color values are warnings");

    let event = DocumentId::new("file:///tmp/events/ruler-missing.txt");
    host.open_document(
        event.clone(),
        1,
        "country_event = { immediate = { set_ruler = bloody_mary } }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/ruler-missing.txt",
        ))),
    )
    .expect("open event");
    let event_results = diagnostics(&host.snapshot(), &event);
    let missing_ruler = event_results
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.message.contains("set_ruler")
        })
        .unwrap_or_else(|| panic!("missing exiled ruler must be reported: {event_results:?}"));
    assert_eq!(missing_ruler.severity, 1, "missing ruler is an error");
}
