use std::collections::BTreeMap;

use super::{
    LineIndex, completion_kind, diagnostic_values_for_text, diagnostic_values_for_text_with_rules,
    is_snapshot_request,
};
use engine::DocumentId;
use ide::{
    CompletionKind, Diagnostic, DiagnosticCode, DiagnosticProvenance, DiagnosticTag, Location,
    QuickFix, RelatedLocation, Severity,
};
use lsp_types::request::Request;
use lsp_types::request::{
    CodeActionRequest, Completion, DocumentSymbolRequest, Formatting, GotoDefinition, HoverRequest,
    PrepareRenameRequest, References, Rename, ResolveCompletionItem,
    SemanticTokensFullDeltaRequest, SemanticTokensFullRequest, SemanticTokensRangeRequest,
    WorkspaceSymbolRequest,
};
use lsp_types::{CompletionItemKind, NumberOrString};
use text::TextRange;

use super::diagnostics_notification;

#[test]
fn batch_locations_keep_disk_and_document_positions_separate() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use text::AbsPath;
    let temp = tempfile::tempdir().unwrap();
    let events = temp.path().join("events");
    std::fs::create_dir(&events).unwrap();
    let first = events.join("a.txt");
    let second = events.join("b.txt");
    std::fs::write(
        &first,
        "#\u{1f600} sample\r\ncountry_event = { id = sample.1 }",
    )
    .unwrap();
    std::fs::write(&second, "# abc\nsecond\n").unwrap();
    let mut host = crate::tests::first_party_host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(temp.path()),
    )]));
    host.refresh_source_roots().unwrap();
    let doc = DocumentId::new("file:///live.txt");
    host.open_document(
        doc.clone(),
        1,
        "# live\r\noverlay\n".to_owned(),
        Some(AbsPath::normalize(&first)),
    )
    .unwrap();
    let snapshot = host.snapshot();
    let a = snapshot
        .source_file_id_for_path(&AbsPath::normalize(&first))
        .unwrap();
    let b = snapshot
        .source_file_id_for_path(&AbsPath::normalize(&second))
        .unwrap();
    let mut locations = super::LocationRenderer::new(&snapshot);
    for (file, document, start, line, column) in [
        (a, None, 6, 0, 4),
        (a, None, 14, 1, 0),
        (a, Some(doc), 8, 1, 0),
        (b, None, 6, 1, 0),
        (a, None, 6, 0, 4),
    ] {
        let location = Location {
            document,
            file: Some(file),
            path: None,
            range: TextRange::new(start, start + 1).unwrap(),
        };
        let rendered = locations.render(&location).unwrap();
        assert_eq!(
            rendered,
            super::location_to_lsp(&snapshot, &location).unwrap()
        );
        assert_eq!(rendered.range.start, lsp_types::Position::new(line, column));
    }
}

/// The snapshot-request routing table must agree with the wire method names the
/// real protocol library uses. Hardcoding a wrong spelling here silently breaks
/// real clients (`textDocument/semanticTokens` vs the real
/// `textDocument/semanticTokens/full`), so pin the routing strings to the
/// protocol constants instead of trusting hand-written copies.
#[test]
fn snapshot_routing_matches_protocol_method_names() {
    for method in [
        Completion::METHOD,
        ResolveCompletionItem::METHOD,
        SemanticTokensFullRequest::METHOD,
        SemanticTokensFullDeltaRequest::METHOD,
        SemanticTokensRangeRequest::METHOD,
        HoverRequest::METHOD,
        GotoDefinition::METHOD,
        References::METHOD,
        PrepareRenameRequest::METHOD,
        Rename::METHOD,
        CodeActionRequest::METHOD,
        DocumentSymbolRequest::METHOD,
        Formatting::METHOD,
        WorkspaceSymbolRequest::METHOD,
    ] {
        assert!(
            is_snapshot_request(method),
            "snapshot route missing {method}"
        );
    }
    // The bare, non-spec request name must not be mistaken for the full-token request.
    assert!(!is_snapshot_request("textDocument/semanticTokens"));
    assert!(!is_snapshot_request("textDocument/inlayHint"));
}

#[test]
fn completion_kinds_preserve_semantic_icon_categories() {
    assert_eq!(
        completion_kind(CompletionKind::Key),
        CompletionItemKind::PROPERTY
    );
    assert_eq!(
        completion_kind(CompletionKind::Command),
        CompletionItemKind::METHOD
    );
    assert_eq!(
        completion_kind(CompletionKind::DynamicDefinition),
        CompletionItemKind::FUNCTION
    );
    assert_eq!(
        completion_kind(CompletionKind::Value),
        CompletionItemKind::VALUE
    );
    assert_eq!(
        completion_kind(CompletionKind::EnumMember),
        CompletionItemKind::ENUM_MEMBER
    );
    assert_eq!(
        completion_kind(CompletionKind::Scope),
        CompletionItemKind::VARIABLE
    );
    assert_eq!(
        completion_kind(CompletionKind::Symbol),
        CompletionItemKind::FUNCTION
    );
    assert_eq!(
        completion_kind(CompletionKind::Localisation),
        CompletionItemKind::REFERENCE
    );
    assert_eq!(
        completion_kind(CompletionKind::DynamicParameter),
        CompletionItemKind::VARIABLE
    );
}

#[test]
fn lsp_diagnostics_render_notes_expected_and_related_information() {
    let diagnostic = Diagnostic::new(
        DiagnosticCode::InvalidValue,
        Severity::Error,
        TextRange::new(0, 1).expect("range"),
        "value is off".to_owned(),
    )
    .with_expected("a number between 1 and 5".to_owned())
    .with_note("the game clamps this to the nearest column".to_owned())
    .with_related(RelatedLocation {
        location: Location {
            document: Some(DocumentId::new("file:///tmp/missions/a.txt")),
            file: None,
            path: None,
            range: TextRange::new(2, 6).expect("related range"),
        },
        message: "earlier definition".to_owned(),
    });
    let values = diagnostic_values_for_text(vec![diagnostic], &LineIndex::new("x"), "x");
    let value = serde_json::to_value(&values[0]).expect("diagnostic JSON");

    assert_eq!(
        value["message"],
        "value is off
expected a number between 1 and 5
the game clamps this to the nearest column"
    );
    // Without a snapshot the related location cannot resolve to a URI and
    // is dropped instead of breaking publication.
    assert!(value.get("relatedInformation").is_none());
}

#[test]
fn lsp_diagnostics_carry_tags_and_code_description() {
    let diagnostic = Diagnostic::new(
        DiagnosticCode::MissingRequiredField,
        Severity::Warning,
        TextRange::new(0, 1).expect("range"),
        "over quota".to_owned(),
    )
    .with_tag(DiagnosticTag::Unnecessary);
    let values = diagnostic_values_for_text(vec![diagnostic], &LineIndex::new("x"), "x");
    let value = serde_json::to_value(&values[0]).expect("diagnostic JSON");

    assert_eq!(value["tags"], serde_json::json!([1]));
    assert_eq!(
        value["codeDescription"]["href"],
        "https://github.com/danxiaogu520/ParadoxCode/blob/main/crates/ide/DIAGNOSTICS.md#schemamissing-required-field"
    );

    // Untagged diagnostics omit the field entirely.
    let plain = Diagnostic::new(
        DiagnosticCode::UnknownKey,
        Severity::Error,
        TextRange::new(0, 1).expect("range"),
        "unknown key".to_owned(),
    );
    let values = diagnostic_values_for_text(vec![plain], &LineIndex::new("x"), "x");
    let value = serde_json::to_value(&values[0]).expect("diagnostic JSON");
    assert!(value.get("tags").is_none());
    assert_eq!(
        value["codeDescription"]["href"],
        "https://github.com/danxiaogu520/ParadoxCode/blob/main/crates/ide/DIAGNOSTICS.md#schemaunknown-field"
    );
}

#[test]
fn publish_diagnostics_notification_carries_document_version() {
    let notification =
        diagnostics_notification("file:///tmp/a.txt", serde_json::json!([]), Some(7));
    assert_eq!(notification["params"]["version"], serde_json::json!(7));
    let versionless = diagnostics_notification("file:///tmp/a.txt", serde_json::json!([]), None);
    assert!(versionless["params"].get("version").is_none());
}

#[test]
fn lsp_diagnostics_do_not_expose_internal_rule_provenance() {
    let diagnostic = Diagnostic::new(
        DiagnosticCode::UnknownKey,
        Severity::Error,
        TextRange::new(0, 1).expect("range"),
        "unknown key".to_owned(),
    )
    .with_fix(QuickFix::replace(
        "Rename key".to_owned(),
        TextRange::new(0, 1).expect("fix range"),
        "known_key".to_owned(),
    ))
    .with_provenance(DiagnosticProvenance {
        rule_id: Some("internal:rule".to_owned()),
        context: Some("internal-context".to_owned()),
        source_file: Some("internal.json".to_owned()),
        source_line: Some(7),
        source_pointer: None,
    });
    let values = diagnostic_values_for_text(vec![diagnostic], &LineIndex::new("x"), "x");
    let value = serde_json::to_value(&values[0]).expect("diagnostic JSON");

    assert_eq!(value["data"]["certainty"], "certain");
    assert_eq!(value["data"]["fixes"][0]["title"], "Rename key");
    assert_eq!(value["data"]["fixes"][0]["newText"], "known_key");
    assert!(value["data"].get("legacyCode").is_none());
    assert!(value["data"].get("provenance").is_none());
    let serialized = value.to_string();
    assert!(!serialized.contains("ruleId"));
    assert!(!serialized.contains("internal.json"));
}

#[test]
fn disabled_rules_are_filtered_before_publication_limits() {
    let ignored = BTreeMap::from([("schema.unknown-field".to_owned(), None)]);
    let diagnostics = vec![
        Diagnostic::new(
            DiagnosticCode::UnknownKey,
            Severity::Error,
            TextRange::new(0, 1).expect("range"),
            "hidden".to_owned(),
        ),
        Diagnostic::new(
            DiagnosticCode::InvalidValue,
            Severity::Error,
            TextRange::new(0, 1).expect("range"),
            "visible".to_owned(),
        ),
    ];
    let values = diagnostic_values_for_text_with_rules(
        diagnostics,
        None,
        &LineIndex::new("x"),
        "x",
        &ignored,
    );
    assert_eq!(values.len(), 1);
    assert_eq!(
        values[0].code,
        Some(NumberOrString::String("value.invalid".to_owned()))
    );
}

#[test]
fn severity_overrides_remap_and_suppress_before_lsp_conversion() {
    let diagnostics = vec![
        Diagnostic::new(
            DiagnosticCode::InvalidContext,
            Severity::Error,
            TextRange::new(0, 1).expect("range"),
            "downgraded".to_owned(),
        ),
        Diagnostic::new(
            DiagnosticCode::UnknownKey,
            Severity::Error,
            TextRange::new(1, 2).expect("range"),
            "hidden".to_owned(),
        ),
    ];
    let overrides = BTreeMap::from([
        ("scope.invalid-context".to_owned(), Some(Severity::Warning)),
        ("schema.unknown-field".to_owned(), None),
    ]);
    let values = diagnostic_values_for_text_with_rules(
        diagnostics,
        None,
        &LineIndex::new("xy"),
        "xy",
        &overrides,
    );
    assert_eq!(values.len(), 1);
    assert_eq!(
        values[0].severity,
        Some(lsp_types::DiagnosticSeverity::WARNING)
    );
    assert_eq!(
        values[0].code,
        Some(NumberOrString::String("scope.invalid-context".to_owned()))
    );
}

#[test]
fn exact_rules_beat_the_most_specific_domain_regardless_of_order() {
    let rules = crate::workspace::normalize_diagnostic_rules(BTreeMap::from([
        ("eu4.*".into(), "off".into()),
        ("eu4.mission.*".into(), "info".into()),
        ("eu4.mission.dependency-cycle".into(), "error".into()),
    ]))
    .unwrap();
    assert_eq!(rules["eu4.mission.dependency-cycle"], Some(Severity::Error));
    assert_eq!(
        rules["eu4.mission.illegal-placement"],
        Some(Severity::Information)
    );
    for bad in ["WrongScope", "scope.invalid*", "scope.*.foo", "typo.*"] {
        assert!(
            crate::workspace::normalize_diagnostic_rules(BTreeMap::from([(
                bad.into(),
                "error".into()
            )]))
            .is_err()
        );
    }
}

#[test]
fn publication_cap_applies_the_marker_rule_without_sacrificing_a_hidden_slot() {
    let cap = crate::MAX_PUBLISHED_DIAGNOSTICS;
    let problem = Diagnostic::new(
        DiagnosticCode::UnknownKey,
        Severity::Error,
        TextRange::empty(0),
        "bad".to_owned(),
    );
    let publish = |count, level| {
        diagnostic_values_for_text_with_rules(
            vec![problem.clone(); count],
            None,
            &LineIndex::new(""),
            "",
            &BTreeMap::from([("analysis.truncated".to_owned(), level)]),
        )
    };
    let warnings = publish(cap + 1, Some(Severity::Warning));
    assert_eq!(warnings.len(), cap);
    let marker = warnings.last().unwrap();
    assert_eq!(
        marker.severity,
        Some(lsp_types::DiagnosticSeverity::WARNING)
    );
    assert!(marker.message.starts_with("2 more"));
    assert!(marker.code_description.is_some());
    for values in [
        publish(cap, Some(Severity::Warning)),
        publish(cap + 1, None),
    ] {
        assert_eq!(values.len(), cap);
        assert!(values.iter().all(|d| d.message == "bad"));
    }
}
