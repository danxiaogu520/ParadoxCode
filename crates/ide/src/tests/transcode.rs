//! Server-side transcode diagnostics (EU4dll escape-triple ecosystem).

use super::support::*;
use crate::DiagnosticCode;
use text::AbsPath;

#[test]
fn legacy_escape_variants_do_not_offer_conversion_or_normalization() {
    let script_chars = |escape_set| -> String {
        let bytes = transcode::encode_file(
            "\u{5C3A}\u{5C3A}\u{5C3A}",
            transcode::Profile::Script,
            escape_set,
        )
        .expect("encode");
        bytes
            .iter()
            .map(|byte| {
                let code_point = transcode::CP1252_MAP
                    .iter()
                    .find(|(mapped, _)| mapped == byte)
                    .map_or(u32::from(*byte), |(_, code_point)| *code_point);
                char::from_u32(code_point).expect("scalar")
            })
            .collect()
    };
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));

    let canonical = format!(
        "name = \"{}\"\n",
        script_chars(transcode::EscapeSet::Paratranz)
    );
    let canonical_id = DocumentId::new("file:///tmp/transcode/canonical.txt");
    host.open_document(
        canonical_id.clone(),
        1,
        canonical,
        Some(AbsPath::normalize(
            &std::env::temp_dir().join("transcode/history/countries/AAA.txt"),
        )),
    )
    .expect("open canonical script");
    let diagnostics = crate::diagnostics(&host.snapshot(), &canonical_id);
    assert!(
        !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::ScriptLegacyEscapeVariant),
        "a canonical file must not be flagged"
    );

    let legacy = format!(
        "name = \"{}\"\n",
        script_chars(transcode::EscapeSet::DllFull)
    );
    let legacy_id = DocumentId::new("file:///tmp/transcode/legacy.txt");
    host.open_document(
        legacy_id.clone(),
        1,
        legacy,
        Some(AbsPath::normalize(
            &std::env::temp_dir().join("transcode/history/countries/BBB.txt"),
        )),
    )
    .expect("open legacy script");
    let codes = transcode_codes(&host, &legacy_id);
    assert!(!codes.contains(&DiagnosticCode::ScriptLegacyEscapeVariant));
    assert!(!codes.contains(&DiagnosticCode::UnsupportedScriptEncoding));
}

fn transcode_codes(host: &AnalysisHost, id: &DocumentId) -> Vec<DiagnosticCode> {
    diagnostics(&host.snapshot(), id)
        .into_iter()
        .map(|diagnostic| diagnostic.code)
        .collect()
}

fn open_script(host: &mut AnalysisHost, name: &str, text: String) -> DocumentId {
    let id = DocumentId::new(format!("file:///tmp/transcode/{name}"));
    host.open_document(
        id.clone(),
        1,
        text,
        Some(AbsPath::normalize(
            &std::env::temp_dir().join("transcode/history/countries/TST.txt"),
        )),
    )
    .expect("open script");
    id
}

#[test]
fn mixed_whole_file_text_is_not_an_encoding_error() {
    // A mixed file's char layer: one escaped string, one readable string, a
    // readable comment. Escape markers sit only inside the quoted span, so no
    // mixed-encoding error, no orphan warnings, nothing to fix.
    let escaped = transcode::encode_text(
        "\u{5927}\u{660E}\u{738B}\u{671D}",
        transcode::EscapeSet::Paratranz,
    )
    .expect("encode");
    let text =
        format!("# \u{6CE8}\u{91CA}\r\nname = \"{escaped}\"\r\ntitle = \"\u{5E1D}\u{56FD}\"\r\n");
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = open_script(&mut host, "mixed.txt", text);
    let codes = transcode_codes(&host, &id);
    assert!(
        !codes.contains(&DiagnosticCode::LocalisationMixedEncoding)
            && !codes.contains(&DiagnosticCode::UnsupportedScriptEncoding)
            && !codes.contains(&DiagnosticCode::LocalisationUnencodableCodePoint),
        "mixed whole-file text must stay diagnosis-free, got {codes:?}"
    );
}

#[test]
fn valid_escape_triples_outside_strings_are_supported() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let encoded = transcode::encode_text("中文", transcode::EscapeSet::Paratranz).expect("encode");
    let id = open_script(
        &mut host,
        "mixed.txt",
        format!("# {encoded}\nname = 中文\n"),
    );
    let codes = transcode_codes(&host, &id);
    assert!(!codes.contains(&DiagnosticCode::LocalisationMixedEncoding));
    assert!(!codes.contains(&DiagnosticCode::UnsupportedScriptEncoding));
}

#[test]
fn unsupported_script_encoding_has_a_neutral_warning() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = open_script(&mut host, "damaged.txt", "# note \u{0010}\n".to_owned());
    let diagnostics = diagnostics(&host.snapshot(), &id);
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == DiagnosticCode::UnsupportedScriptEncoding)
        .expect("unsupported encoding must be reported");
    assert_eq!(diagnostic.range.start(), 7);
    assert_eq!(
        diagnostic.message,
        "ParadoxCode does not support this encoding."
    );
    assert_eq!(
        DiagnosticCode::parse_name("LocalisationBrokenEscapeSequence"),
        Some(DiagnosticCode::UnsupportedScriptEncoding)
    );
}

#[test]
fn orphan_markers_inside_strings_report_unsupported_encoding() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = open_script(
        &mut host,
        "orphan.txt",
        "name = \"\u{0010}\"\r\n".to_owned(),
    );
    let codes = transcode_codes(&host, &id);
    assert!(
        !codes.contains(&DiagnosticCode::LocalisationMixedEncoding),
        "an in-span orphan is not mixed encoding"
    );
    assert!(codes.contains(&DiagnosticCode::UnsupportedScriptEncoding));
}

#[test]
fn ordinary_unicode_in_scripts_does_not_trigger_transcoder_advice() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = open_script(
        &mut host,
        "comment-emoji.txt",
        "# note \u{1F600}\r\nname = \"Š Ж 中文 \u{1F600}\"\r\n".to_owned(),
    );
    let codes = transcode_codes(&host, &id);
    assert!(!codes.contains(&DiagnosticCode::LocalisationUnencodableCodePoint));
    assert!(!codes.contains(&DiagnosticCode::UnsupportedScriptEncoding));
}

#[test]
fn a_two_byte_utf8_payload_is_one_displayed_character_not_a_truncated_escape() {
    let mut host = eu4_host(game::eu4::runtime_rules().expect("first-party rules"));
    let id = open_script(&mut host, "valid.txt", "name = \"\u{10}©\"\n".to_owned());
    let codes = transcode_codes(&host, &id);
    assert!(!codes.contains(&DiagnosticCode::UnsupportedScriptEncoding));
}
