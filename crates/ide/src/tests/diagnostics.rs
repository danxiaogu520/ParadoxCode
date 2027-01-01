use super::support::*;
use crate::{
    Diagnostic, DiagnosticCertainty, DiagnosticProvenance, Severity, quick_fixes_with_cancellation,
    scripted_localisation_names,
};
use text::AbsPath;

#[test]
fn diagnostic_ids_are_namespaced_and_metadata_is_structured() {
    assert_eq!(DiagnosticCode::UnknownKey.as_str(), "schema.unknown-field");
    assert_eq!(
        DiagnosticCode::UnknownLocalisationKey.as_str(),
        "localisation.missing-key"
    );
    assert_eq!(
        DiagnosticCode::InvalidContext.as_str(),
        "scope.invalid-context"
    );
    let diagnostic = Diagnostic::new(
        DiagnosticCode::InvalidContext,
        Severity::Error,
        TextRange::new(2, 5).expect("range"),
        "target has the wrong scope".to_owned(),
    )
    .with_certainty(DiagnosticCertainty::Contextual)
    .with_provenance(DiagnosticProvenance {
        rule_id: Some("fixture:target".to_owned()),
        context: Some("effect".to_owned()),
        source_file: Some("fixture.json".to_owned()),
        source_line: Some(7),
        source_pointer: None,
    });
    assert_eq!(diagnostic.severity, Severity::Error);
    assert_eq!(diagnostic.certainty, DiagnosticCertainty::Contextual);
    assert_eq!(diagnostic.provenance.as_ref().unwrap().source_line, Some(7));
}

#[test]
fn closed_localisation_diagnostics_keep_indexed_symbols_and_observe_cancellation() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("pdc-localisation-diagnostics-{nonce}"));
    std::fs::create_dir_all(root.join("localisation")).unwrap();
    std::fs::write(
        root.join("localisation/quiet_l_english.yml"),
        "l_english:\n phase5_quiet:0 \"Quiet\"\n",
    )
    .unwrap();
    let ir = game::eu4::first_party_ir().unwrap();
    let mut host = AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir,
    );
    host.apply_change(engine::WorkspaceChange::SetSourceRoots(vec![
        engine::SourceRoot::new(
            engine::SourceRootId::new(1),
            engine::SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let _ = host.evict_source_frontends(&|_| false);
    let snapshot = host.snapshot();
    let file = *snapshot.source_files().keys().next().unwrap();
    assert!(
        crate::source_file_diagnostics_with_cancellation(
            &snapshot,
            file,
            &crate::CancellationToken::new()
        )
        .unwrap()
        .is_empty()
    );
    let analysis = crate::analyze_source_file(&snapshot, file).unwrap();
    assert!(
        analysis
            .symbols
            .iter()
            .any(|symbol| symbol.name == "phase5_quiet"),
        "{analysis:#?}"
    );
    assert!(analysis.diagnostics.is_empty());
    let cancelled = crate::CancellationToken::new();
    cancelled.cancel();
    assert!(crate::source_file_diagnostics_with_cancellation(&snapshot, file, &cancelled).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

/// Fixture root hosting scripted-effect definitions whose parameters render
/// into quoted script payloads at known sites.
fn quoted_payload_host(
    nonce: &str,
    definitions: &str,
) -> (engine::AnalysisHost, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("ide-quoted-payload-{nonce}"));
    let directory = root.join("common/scripted_effects");
    std::fs::create_dir_all(&directory).expect("definition directory");
    std::fs::write(directory.join("00_payloads.txt"), definitions).expect("dynamic definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    (host, root)
}

/// Host with scripted-effect definitions plus `common/rebel_types` members so
/// value-position affixed sites can match against real workspace types.
fn affixed_value_host(
    nonce: &str,
    definitions: &str,
) -> (engine::AnalysisHost, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("ide-affixed-value-{nonce}"));
    let definitions_dir = root.join("common/scripted_effects");
    std::fs::create_dir_all(&definitions_dir).expect("definition directory");
    std::fs::write(definitions_dir.join("00_affixed.txt"), definitions).expect("definitions");
    let rebel_types = root.join("common/rebel_types");
    std::fs::create_dir_all(&rebel_types).expect("rebel types directory");
    std::fs::write(
        rebel_types.join("00_test.txt"),
        concat!("catholic_rebels = { }\n", "sunni_rebels = { }\n",),
    )
    .expect("rebel types");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    (host, root)
}

#[test]
fn cancellable_queries_stop_at_internal_checkpoints() {
    let (host, id) = snapshot(
        "country_event = { id = cancel.1 immediate = { country_event = { id = cancel.1 } } }\n",
    );
    let snapshot = host.snapshot();

    let completion_cancellation = CancellationToken::cancel_after(1);
    assert_eq!(
        complete_with_cancellation(&snapshot, &id, 25, &completion_cancellation),
        Err(Cancelled)
    );
    assert!(completion_cancellation.is_cancelled());

    let diagnostics_cancellation = CancellationToken::cancel_after(3);
    assert_eq!(
        diagnostics_with_cancellation(&snapshot, &id, &diagnostics_cancellation),
        Err(Cancelled)
    );

    let workspace_cancellation = CancellationToken::new();
    workspace_cancellation.cancel();
    assert_eq!(
        workspace_symbols_with_cancellation(&snapshot, "cancel", &workspace_cancellation),
        Err(Cancelled)
    );
    assert_eq!(
        rename_with_cancellation(&snapshot, &id, 25, "renamed.1", &workspace_cancellation,),
        Err(RenameFailure::Cancelled)
    );
}

#[test]
fn uncovered_semantic_context_is_syntax_only() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/unsupported/test.txt");
    host.open_document(
        id.clone(),
        1,
        "uncovered_root = { perfectly_valid_key = yes }\n".to_owned(),
        None,
    )
    .unwrap();
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.iter().all(|item| !item.code.is_unknown_name()),
        "an uncovered semantic context must not fabricate unknown-key diagnostics"
    );
}

#[test]
fn semantic_matcher_enforces_min_cardinality() {
    let (host, id) = semantic_snapshot_with_constraints("trigger = { }\n", None, Some(1), Some(1));
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|item| item.code == DiagnosticCode::MissingRequiredField)
    );
}

#[test]
fn localisation_symbols_prefer_the_english_definition_across_languages() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    host.open_document(
        DocumentId::new("file:///tmp/localisation/l_english/test_l_english.yml"),
        1,
        "l_english:\n shared_key: \"English\"\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/l_english/test_l_english.yml",
        ))),
    )
    .expect("open english localisation");
    host.open_document(
        DocumentId::new("file:///tmp/localisation/l_french/test_l_french.yml"),
        1,
        "l_french:\n shared_key: \"Français\"\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/localisation/l_french/test_l_french.yml",
        ))),
    )
    .expect("open french localisation");
    let script = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(
        script.clone(),
        1,
        "country_event = { id = a.1 option = { name = option_a custom_tooltip = shared_key } }\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/test.txt",
        ))),
    )
    .expect("open script");

    let results = diagnostics(&host.snapshot(), &script);
    assert!(
        !results.iter().any(|item| {
            item.code == DiagnosticCode::UnknownLocalisationKey
                && item.message.contains("shared_key")
        }),
        "the key exists in the workspace and must resolve: {results:?}"
    );
}

#[test]
fn duplicate_localisation_keys_do_not_produce_ambiguous_diagnostics() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    for (name, text) in [
        ("base_l_english.yml", "l_english:\n shared_key: \"Base\"\n"),
        (
            "replace_l_english.yml",
            "l_english:\n shared_key: \"Replacement\"\n",
        ),
    ] {
        host.open_document(
            DocumentId::new(format!("file:///tmp/localisation/{name}")),
            1,
            text.to_owned(),
            Some(AbsPath::normalize(&std::path::PathBuf::from(format!(
                "/tmp/localisation/{name}"
            )))),
        )
        .expect("open localisation");
    }
    let script = DocumentId::new("file:///tmp/events/test.txt");
    host.open_document(
        script.clone(),
        1,
        "country_event = { id = a.1 option = { name = shared_key } }\n".to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(
            "/tmp/events/test.txt",
        ))),
    )
    .expect("open script");

    let results = diagnostics(&host.snapshot(), &script);
    assert!(
        !results.iter().any(|item| {
            item.code == DiagnosticCode::UnknownLocalisationKey
                && item.message.contains("shared_key")
        }),
        "localisation overrides must resolve to a definition: {results:?}"
    );
}

#[test]
fn closed_flag_kinds_require_a_reachable_write_or_engine_seed() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new("file:///tmp/events/closed-flags.txt");
    // The rules list `la_pleiade` and `akkodha` as built-ins. The country
    // flag `never_set_anywhere` has no write site, overlay write or built-in.
    let text = concat!(
        "country_event = { id = closed.1 ",
        "trigger = { has_global_flag = la_pleiade ",
        "had_consort_flag = { flag = akkodha days = 100 } ",
        "has_country_flag = never_set_anywhere ",
        "has_country_flag = fresh_local_flag ",
        "any_owned_province = { has_province_flag = built_dev_barracks } } ",
        "immediate = { set_country_flag = fresh_local_flag ",
        "random_owned_province = { set_province_flag = built_dev_barracks } } }\n",
    );
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    let unknown = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::UnresolvedReference)
        .collect::<Vec<_>>();
    assert!(
        unknown.len() == 1,
        "exactly the unseeded country flag read must be rejected: {diagnostics:?}"
    );
    // The generic value-mismatch message names the key, not the value, so the
    // rejected range itself must cover `never_set_anywhere`.
    assert!(
        unknown[0].message.contains("has_country_flag"),
        "the rejected read names its key: {diagnostics:?}"
    );
    assert_eq!(
        unknown[0]
            .range
            .end()
            .saturating_sub(unknown[0].range.start()),
        u32::try_from("never_set_anywhere".len()).expect("flag name length"),
        "the rejected range covers the unknown flag value: {diagnostics:?}"
    );
    // The overlay document's own writes and the engine seeds stay legal.
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("la_pleiade")
                && !diagnostic.message.contains("akkodha")
                && !diagnostic.message.contains("fresh_local_flag")
                && !diagnostic.message.contains("built_dev_barracks")),
        "seeded, written, and pattern-reachable flags must validate: {diagnostics:?}"
    );
}

#[test]
fn dispatch_keys_inside_limits_validate_in_the_trigger_context() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-limit-dispatch-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    // `adm` names a ruler-skill trigger inside the limit gate while
    // `change_adm` and `add_adm_power` name effects; vanilla's
    // change_ruler_stat helper relies on exactly this split.
    std::fs::write(
        effects.join("00_stats.txt"),
        concat!(
            "gain_ruler_stat = { if = { limit = { NOT = { $type$ = 6 } } ",
            "change_$type$ = 1 } else = { add_$type$_power = 100 } }\n",
        ),
    )
    .expect("definition file");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/limit-dispatch.txt");
    let text =
        "country_event = { id = stats.1 immediate = { gain_ruler_stat = { type = adm } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let adm_diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        adm_diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("does not name a known")),
        "limit-gate dispatch keys must be checked against triggers, not effects: {adm_diagnostics:?}"
    );

    let bad = DocumentId::new("file:///tmp/events/limit-dispatch-typo.txt");
    let typo =
        "country_event = { id = stats.2 immediate = { gain_ruler_stat = { type = banana } } }\n";
    host.open_document(bad.clone(), 1, typo.to_owned(), None)
        .expect("open typo event");
    let typo_diagnostics = diagnostics(&host.snapshot(), &bad);
    assert!(
        typo_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("banana")),
        "a bogus dispatch fragment must still be rejected: {typo_diagnostics:?}"
    );
}

#[test]
fn tooltip_blocks_do_not_dispatch_validate() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-tooltip-dispatch-{nonce}"));
    let effects = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects).expect("scripted effects directory");
    // `tooltip` contents render for display only; a rendered key that names
    // nothing is cosmetic, not an executable error.
    std::fs::write(
        effects.join("00_display.txt"),
        "render_display = { tooltip = { change_$flavor$ = 1 } }\n",
    )
    .expect("definition file");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");
    let id = DocumentId::new("file:///tmp/events/tooltip-dispatch.txt");
    let text =
        "country_event = { id = display.1 immediate = { render_display = { flavor = banana } } }\n";
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open event");

    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("banana")),
        "display-only tooltip blocks must not validate rendered keys: {diagnostics:?}"
    );
}

#[test]
fn dlc_archive_sprites_resolve_event_pictures() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-zip-sprites-{nonce}"));
    std::fs::create_dir_all(root.join("dlc/pack")).expect("dlc directory");
    std::fs::create_dir_all(root.join("events")).expect("events directory");
    let zip_path = root.join("dlc/pack/pack.zip");
    {
        let file = std::fs::File::create(&zip_path).expect("create zip");
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file::<_, ()>(
            "interface/eventpictures_zip.gfx",
            zip::write::SimpleFileOptions::default(),
        )
        .expect("start gfx entry");
        // Vanilla `.gfx` puts every assignment on its own line; the hover-card
        // texture scan relies on that shape. Event-picture sprites are named
        // without the `GFX_` prefix, matching the shipped eventpictures.gfx.
        std::io::Write::write_all(
            &mut zip,
            b"spriteTypes = {
	spriteType = {
		name = \"FROM_zip_eventPicture\"
		texturefile = \"t.dds\"
	}
	spriteType = {
		name = \"GFX_zip_alert_banner\"
		texturefile = \"t.dds\"
	}
}",
        )
        .expect("write gfx entry");
        zip.start_file::<_, ()>("t.dds", zip::write::SimpleFileOptions::default())
            .expect("start texture entry");
        zip.finish().expect("finish zip");
    }
    std::fs::write(
        root.join("events/from_zip.txt"),
        "country_event = { id = zip.1 title = t desc = d picture = FROM_zip_eventPicture }\n",
    )
    .expect("write event");

    let rules = game::eu4::runtime_rules().expect("first-party rules");
    let mut host = eu4_host(rules);
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Vanilla,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan archive root");

    // The event hover card resolves the picture asset out of the DLC zip: the
    // sprite definition and its texture both live only inside the archive.
    let id = DocumentId::new("file:///tmp/events/from_zip.txt");
    host.open_document(
        id.clone(),
        1,
        std::fs::read_to_string(root.join("events/from_zip.txt")).expect("event text"),
        Some(AbsPath::normalize(&root.join("events/from_zip.txt"))),
    )
    .expect("open event");
    let picture_offset = "count".len() as u32;
    let card = crate::hover::card::hover_card_with_cancellation(
        &host.snapshot(),
        &id,
        picture_offset,
        &crate::types::CancellationToken::new(),
    )
    .expect("hover card")
    .expect("a zip-only event picture renders a hover card");
    assert!(
        card.event
            .as_ref()
            .is_some_and(|event| event.picture.as_deref() == Some("FROM_zip_eventPicture")),
        "the event card carries the authored picture: {card:?}"
    );
    assert!(
        card.asset.as_ref().is_some_and(|asset| {
            asset.sprite.as_deref() == Some("FROM_zip_eventPicture")
                && asset.archive_member.as_deref() == Some("t.dds")
        }),
        "the picture asset resolves to the zip-defined sprite: {card:?}"
    );

    // With the picture field validating against the sprite universe, the
    // zip-indexed definition keeps the authored reference clean…
    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        !results
            .iter()
            .any(|diagnostic| diagnostic.message.contains("FROM_zip_eventPicture")),
        "an event picture defined only inside a DLC zip must validate: {results:?}"
    );
    // …while a name absent from every tier is reported at the value.
    let invalid_id = DocumentId::new("file:///tmp/events/from_zip2.txt");
    host.open_document(
        invalid_id.clone(),
        1,
        "country_event = { id = zip.2 title = t desc = d picture = missing_from_zip }\n".to_owned(),
        Some(AbsPath::normalize(&root.join("events/from_zip2.txt"))),
    )
    .expect("open invalid event");
    let results = diagnostics(&host.snapshot(), &invalid_id);
    assert!(
        results
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.message.contains("missing_from_zip")),
        "event pictures absent from every tier are reported: {results:?}"
    );

    // Sprite membership diagnostics see the same archive index on exact-match
    // surfaces too: a `GFX_`-prefixed zip-only alert banner resolves while a
    // name absent from every tier is reported.
    let alerts_id = DocumentId::new("file:///tmp/common/alerts.txt");
    host.open_document(
        alerts_id.clone(),
        1,
        "icon = {\n\tHIGH = \"GFX_zip_alert_banner\"\n\tLOW = \"GFX_really_missing\"\n}\n"
            .to_owned(),
        Some(AbsPath::normalize(&root.join("common/alerts.txt"))),
    )
    .expect("open alerts");
    let results = diagnostics(&host.snapshot(), &alerts_id);
    assert!(
        !results
            .iter()
            .any(|diagnostic| diagnostic.message.contains("GFX_zip_alert_banner")),
        "a sprite defined only inside a DLC zip must resolve: {results:?}"
    );
    assert!(
        results.iter().any(
            |diagnostic| diagnostic.code == DiagnosticCode::UnresolvedReference
                && diagnostic.message.contains("GFX_really_missing")
        ),
        "sprites absent from every tier are still reported: {results:?}"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn type_per_file_rules_validate_the_document_root_once() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&std::path::PathBuf::from("/tmp")),
    )]));
    let id = DocumentId::new("file:///tmp/common/countries/Test.txt");
    host.open_document(
        id.clone(),
        1,
        "graphical_culture = westerngfx\ncolor = { 20 50 210 }\nleader_names = { Blittersdorf \"von Gelnhausen\" }\n"
            .to_owned(),
        Some(AbsPath::normalize(&std::path::PathBuf::from("/tmp/common/countries/Test.txt"))),
    )
    .expect("open country file");

    let results = diagnostics(&host.snapshot(), &id);
    assert!(
        results.iter().all(|item| {
            !item.code.is_value_issue()
                || !["`20`", "`50`", "`210`"]
                    .iter()
                    .any(|value| item.message.contains(value))
        }),
        "country color values must be validated inside the document root: {results:?}"
    );
    assert!(
        results.iter().all(|item| {
            !item.code.is_value_issue()
                || (!item.message.contains("graphical_culture")
                    && !item.message.contains("Blittersdorf")
                    && !item.message.contains("von Gelnhausen"))
        }),
        "first-party graphical cultures and literal leader names must be accepted: {results:?}"
    );
    let missing_color = results
        .iter()
        .filter(|item| {
            item.code == DiagnosticCode::MissingRequiredField && item.message.contains("`color`")
        })
        .count();
    assert_eq!(
        missing_color, 0,
        "the present file-level color field must satisfy cardinality: {results:?}"
    );
    let missing_monarch_names = results
        .iter()
        .filter(|item| {
            item.code == DiagnosticCode::MissingRequiredField
                && item.message.contains("`monarch_names`")
        })
        .count();
    assert_eq!(
        missing_monarch_names, 1,
        "missing file-level fields must be reported once: {results:?}"
    );
}

#[test]
fn evicted_frontend_diagnostics_match_retained() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("pdc-evict-debug-{nonce}"));
    std::fs::create_dir_all(root.join("events")).unwrap();
    std::fs::write(root.join("events/invalid.txt"), "scope = nowhere\n").unwrap();
    let root = root.canonicalize().unwrap();
    let cleanup = root.clone();
    let mut host = crate::tests::support::eu4_host(game::eu4::runtime_rules().unwrap());
    host.apply_change(engine::WorkspaceChange::SetSourceRoots(vec![
        engine::SourceRoot::new(
            engine::SourceRootId::new(0),
            engine::SourceRootKind::Project,
            AbsPath::normalize(&root),
        ),
    ]));
    host.refresh_source_roots().unwrap();
    let snapshot = host.snapshot();
    let file_id = *snapshot.source_files().keys().next().unwrap();
    let retained = crate::source_file_diagnostics_with_cancellation(
        &snapshot,
        file_id,
        &crate::CancellationToken::new(),
    )
    .unwrap();
    eprintln!("retained diagnostics: {retained:?}");
    drop(snapshot);
    let evicted = host.evict_source_frontends(&|_| false);
    eprintln!("evicted: {evicted}");
    let snapshot2 = host.snapshot();
    let state = snapshot2.file_state(file_id).unwrap();
    eprintln!(
        "post-evict parsed: {}, source len: {}",
        state.parsed().is_some(),
        state.source().len()
    );
    let after = crate::source_file_diagnostics_with_cancellation(
        &snapshot2,
        file_id,
        &crate::CancellationToken::new(),
    )
    .unwrap();
    eprintln!("evicted diagnostics: {after:?}");
    assert_eq!(
        retained.len(),
        after.len(),
        "evicted diagnostics must match"
    );
    std::fs::remove_dir_all(cleanup).unwrap();
}

#[test]
fn province_modifiers_contribute_to_their_owner_without_reverse_propagation() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ide-modifier-scope-{nonce}"));
    let modifiers_dir = root.join("common/event_modifiers");
    let events_dir = root.join("events");
    std::fs::create_dir_all(&modifiers_dir).expect("modifier directory");
    std::fs::create_dir_all(&events_dir).expect("events directory");
    let modifiers = concat!(
        "country_mod = { global_tax_modifier = 0.1 discipline = 0.05 }\n",
        "province_mod = { local_unrest = -1 local_defensiveness = 0.2 }\n",
        "mixed_mod = { global_tax_modifier = 0.1 local_unrest = -1 }\n",
        "unscoped_mod = { monthly_militarized_society = 0.1 }\n",
        "unit_mod = { land_morale_constant = 0.5 }\n",
    );
    std::fs::write(modifiers_dir.join("00_mods.txt"), modifiers).expect("modifier definitions");
    let events = concat!(
        "country_event = {\n",
        "    id = test_event.1\n",
        "    title = test_event.1.t\n",
        "    option = { name = opt_bad_country\n",
        "        capital_scope = { add_province_modifier = { name = country_mod duration = 100 } }\n",
        "    }\n",
        "    option = { name = opt_bad_province\n",
        "        add_country_modifier = { name = province_mod duration = 100 }\n",
        "    }\n",
        "    option = { name = opt_ok\n",
        "        add_country_modifier = { name = country_mod duration = 100 }\n",
        "    }\n",
        "    option = { name = opt_mixed\n",
        "        capital_scope = { add_permanent_province_modifier = { name = mixed_mod duration = -1 } }\n",
        "    }\n",
        "    option = { name = opt_unknown\n",
        "        add_country_modifier = { name = no_such_modifier duration = 100 }\n",
        "    }\n",
        "    option = { name = opt_unscoped\n",
        "        add_country_modifier = { name = unscoped_mod duration = 100 }\n",
        "    }\n",
        "    option = { name = opt_unit_country\n",
        "        add_country_modifier = { name = unit_mod duration = 100 }\n",
        "    }\n",
        "    option = { name = opt_unit_province\n",
        "        capital_scope = { add_province_modifier = { name = unit_mod duration = 100 } }\n",
        "    }\n",
        "}\n",
    );
    std::fs::write(events_dir.join("test_events.txt"), events).expect("event document");

    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan definitions");

    // The call-site document is open as an overlay; the modifier definitions
    // resolve through the scanned index.
    let document = DocumentId::new("file:///tmp/events/test_events.txt");
    host.open_document(
        document.clone(),
        1,
        events.to_owned(),
        Some(AbsPath::normalize(&events_dir.join("test_events.txt"))),
    )
    .expect("open events");
    let snapshot = host.snapshot();
    let all = diagnostics(&snapshot, &document);
    let mismatches: Vec<&Diagnostic> = all
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::ModifierScopeMismatch)
        .collect();
    assert_eq!(
        mismatches.len(),
        1,
        "province attributes on a country deserve a note, country attributes on its provinces propagate: {all:?}"
    );

    // Locate the `name` value range; searching for the bare name would first
    // hit the `province_mod` prefix inside `add_province_modifier`.
    let offset = |name: &str| -> TextRange {
        let needle = format!("= {name} ");
        let position = events.find(&needle).unwrap_or_else(|| panic!("{name}"));
        let start = u32::try_from(position + 2).expect("u32");
        TextRange::new(start, start + u32::try_from(name.len()).expect("u32")).expect("range")
    };
    // Country-scoped effect applying province-class attributes: information.
    let province_range = offset("province_mod");
    let province_case = mismatches
        .iter()
        .find(|diagnostic| diagnostic.range == province_range)
        .expect("info on the province_mod application");
    assert_eq!(province_case.severity, Severity::Information);
    assert_eq!(
        province_case.message,
        "modifier `province_mod` applies province-class attributes (local_unrest, \
         local_defensiveness) in country scope"
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// A single-document snapshot backed by the full first-party rule source, for tests that
/// exercise shipped rule rows rather than fixtures.
fn first_party_snapshot(text: &str) -> (AnalysisHost, DocumentId) {
    first_party_snapshot_at("events/test.txt", text)
}

fn first_party_snapshot_at(path: &str, text: &str) -> (AnalysisHost, DocumentId) {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = DocumentId::new(format!("file:///tmp/{path}"));
    host.open_document(id.clone(), 1, text.to_owned(), None)
        .expect("open");
    (host, id)
}

/// Trigger-container fixtures use a real event root and its required option.
fn first_party_trigger_snapshot(trigger: &str) -> (AnalysisHost, DocumentId) {
    first_party_snapshot(&format!(
        "country_event = {{ id = regression.1 {trigger} option = {{ name = regression.title }} }}"
    ))
}

#[test]
fn wiki_variable_arithmetic_effects_validate_in_documented_shapes() {
    // round/sqrt/random/modulo_variable were absent from the imported rule data even
    // though the wiki documents them (round_variable since 1.37). These rows mirror the
    // wiki shapes, including the second `which = <var>` that may replace `value`.
    let (host, id) = first_party_snapshot(
        "country_event = {
	id = wiki_vars.1
	immediate = {
		set_variable = { which = wv_round value = 7 }
		round_variable = { which = wv_round value = 0 }
		sqrt_variable = { which = wv_round }
		random_variable = { which = wv_rand value = 10 }
		random_variable = { which = wv_rand which = wv_round }
		modulo_variable = { which = wv_round value = 3 }
		modulo_variable = { which = wv_round which = wv_rand }
	}
	option = { trigger = { always = yes } }
}
",
    );
    let diagnostics = diagnostics(&host.snapshot(), &id);
    assert!(
        diagnostics.is_empty(),
        "wiki-documented variable arithmetic effects must validate: {diagnostics:?}"
    );
}

fn luck_test_host(nonce: u128) -> AnalysisHost {
    let root = std::env::temp_dir().join(format!("ide-luck-{nonce}"));
    let tags = root.join("common/country_tags");
    std::fs::create_dir_all(&tags).expect("country tags directory");
    std::fs::write(
        tags.join("00_tags.txt"),
        "CAS = \"countries/Castile.txt\"\nBUR = \"countries/Burgundy.txt\"\n",
    )
    .expect("country tag definitions");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().expect("scan country tags");
    host
}

#[test]
fn luck_entries_validate_their_country_tag_keys() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let mut host = luck_test_host(nonce);
    let path = "/tmp/common/historial_lucky.txt";
    let text = "CAS = {\n\talways = yes\n}\nXXZ = {\n\talways = yes\n}\n".to_owned();
    let id = DocumentId::new(format!("file://{path}"));
    host.open_document(
        id.clone(),
        1,
        text.clone(),
        Some(AbsPath::normalize(&std::path::PathBuf::from(path))),
    )
    .expect("open luck");
    let diags = diagnostics(&host.snapshot(), &id);
    let xxz = diags
        .iter()
        .find(|diagnostic| {
            diagnostic.range.start()
                == u32::try_from(text.find("XXZ").expect("xxz offset")).expect("offset")
        })
        .expect("unknown tag entry must be reported");
    assert_eq!(xxz.code, DiagnosticCode::UnknownKey);
    assert!(
        xxz.message.contains("country_tag"),
        "message should name the expected entry kind: {}",
        xxz.message
    );
    let cas = text.find("CAS").expect("cas offset");
    assert!(
        !diags.iter().any(|diagnostic| {
            diagnostic.range.start() >= u32::try_from(cas).expect("offset")
                && diagnostic.range.end()
                    <= u32::try_from(text.find("XXZ").expect("xxz")).expect("offset")
        }),
        "a defined tag entry with a valid trigger body must stay clean: {diags:?}"
    );
}

mod actions;
mod cache;
mod directives;
mod findings;

mod values;

mod quoted;

mod parameters;

mod dynamic;

mod scopes;

mod policy;
