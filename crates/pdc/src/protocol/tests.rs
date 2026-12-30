use std::collections::{BTreeMap, HashSet};

use super::{
    LineIndex, completion_kind, diagnostic_values_for_text,
    diagnostic_values_for_text_with_ignored, diagnostic_values_for_text_with_ignored_and_overrides,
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
        DiagnosticCode::Cardinality,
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
        "https://github.com/danxiaogu520/ParadoxCode/blob/main/crates/ide/DIAGNOSTICS.md#cardinality"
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
        "https://github.com/danxiaogu520/ParadoxCode/blob/main/crates/ide/DIAGNOSTICS.md#unknownkey"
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
fn ignored_diagnostic_codes_are_filtered_before_publication_limits() {
    let ignored = HashSet::from(["UnknownKey".to_owned()]);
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
    let values =
        diagnostic_values_for_text_with_ignored(diagnostics, &LineIndex::new("x"), "x", &ignored);
    assert_eq!(values.len(), 1);
    assert_eq!(
        values[0].code,
        Some(NumberOrString::String("InvalidValue".to_owned()))
    );
}

#[test]
fn severity_overrides_remap_and_suppress_before_lsp_conversion() {
    let diagnostics = vec![
        Diagnostic::new(
            DiagnosticCode::WrongScope,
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
        ("WrongScope".to_owned(), Some(Severity::Warning)),
        ("UnknownKey".to_owned(), None),
    ]);
    let values = diagnostic_values_for_text_with_ignored_and_overrides(
        diagnostics,
        None,
        &LineIndex::new("xy"),
        "xy",
        &HashSet::new(),
        &overrides,
    );
    assert_eq!(values.len(), 1);
    assert_eq!(
        values[0].severity,
        Some(lsp_types::DiagnosticSeverity::WARNING)
    );
    assert_eq!(
        values[0].code,
        Some(NumberOrString::String("WrongScope".to_owned()))
    );
}

#[test]
fn inline_cwtools_ignore_covers_adjacent_lines_and_known_codes_only() {
    let text = "scope = nowhere\n😀 # cwtools-ignore WrongScope UnknownKey # note\nother = value\n";
    let directive =
        u32::try_from(text.find("# cwtools-ignore").expect("directive")).expect("directive offset");
    let below = u32::try_from(text.find("other").expect("below line")).expect("below offset");
    let diagnostics = vec![
        Diagnostic::new(
            DiagnosticCode::WrongScope,
            Severity::Error,
            TextRange::new(0, 5).expect("range"),
            "above".to_owned(),
        ),
        Diagnostic::new(
            DiagnosticCode::WrongScope,
            Severity::Error,
            TextRange::new(directive, directive + 1).expect("range"),
            "same".to_owned(),
        ),
        Diagnostic::new(
            DiagnosticCode::UnknownKey,
            Severity::Error,
            TextRange::new(below, below + 5).expect("range"),
            "below".to_owned(),
        ),
        Diagnostic::new(
            DiagnosticCode::InvalidValue,
            Severity::Error,
            TextRange::new(below, below + 5).expect("range"),
            "visible".to_owned(),
        ),
    ];
    let values = diagnostic_values_for_text_with_ignored(
        diagnostics,
        &LineIndex::new(text),
        text,
        &HashSet::new(),
    );
    assert_eq!(values.len(), 1);
    assert_eq!(
        values[0].code,
        Some(NumberOrString::String("InvalidValue".to_owned()))
    );
}

#[test]
fn inline_cwtools_ignore_does_not_match_partial_directive_words() {
    let text = "scope = nowhere # cwtools-ignore-typo WrongScope\n";
    let diagnostics = vec![Diagnostic::new(
        DiagnosticCode::WrongScope,
        Severity::Error,
        TextRange::new(0, 5).expect("range"),
        "visible".to_owned(),
    )];
    let values = diagnostic_values_for_text_with_ignored(
        diagnostics,
        &LineIndex::new(text),
        text,
        &HashSet::new(),
    );
    assert_eq!(values.len(), 1);
}
