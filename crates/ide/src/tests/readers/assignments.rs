//! An assignment-only schema must not silently accept arbitrary list elements.
use super::*;
use crate::Severity;

#[test]
fn script_operators_are_dialect_specific_and_report_the_operator_itself() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "country_event = {
        id = 1 hidden = yes is_triggered_only = yes
        trigger = {
            prestige >= 5 stability <= 0 tag == ENG ai != yes always ?= yes
            prestige > 5 prestige < 5 prestige = 5
            always = yes; comment = unknown
            ! comment = no
            always = yes# comment = no
        }
        immediate = { set_country_flag = \"a;!b\" }
    }";
    let id = open(&mut host, "events/operators.txt", text);
    let ds = diagnostics(&host.snapshot(), &id);
    let operators = ds
        .iter()
        .map(|d| {
            assert_eq!(d.code, DiagnosticCode::InvalidOperator, "{d:?}");
            assert!(d.message.contains("unsupported script operator"), "{d:?}");
            &text[d.range.start() as usize..d.range.end() as usize]
        })
        .collect::<Vec<_>>();
    assert_eq!(operators, [">=", "<=", "==", "!=", "?="]);
}

#[test]
fn missing_equals_repairs_respect_nested_blocks_indentation_and_scalar_types() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let mut script = String::from(
        "country_event = {
        id = 2 hidden = yes
        trigger = { prestige 12 always = yes }
        mean_time_to_happen = { months\t12 }
        immediate = {
            add_prestige 20
            if
            { limit = { prestige = 10 } add_treasury = 2 }
            add_country_modifier{ name = local_bonus duration = 365 }
        }
    }",
    );
    open(
        &mut host,
        "common/event_modifiers/local.txt",
        "local_bonus = { global_tax_modifier = 0.1 }",
    );
    let id = open(&mut host, "events/assign.txt", &script);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 5, "{ds:?}");
    for d in ds.iter().rev() {
        assert_eq!(d.code, DiagnosticCode::MissingAssignment);
        assert!(d.message.contains("missing `=`"), "{d:?}");
        let [fix] = d.fixes.as_slice() else {
            panic!("{d:?}")
        };
        assert!(fix.preferred);
        script.replace_range(
            fix.range.start() as usize..fix.range.end() as usize,
            &fix.new_text,
        );
    }
    assert!(script.contains("if =\n            { limit ="));
    assert!(script.contains("add_country_modifier = { name"));
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(script)])
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn token_limits_measure_the_reader_payload_and_recheck_template_joins() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    open(
        &mut host,
        "common/scripted_effects/join.txt",
        &format!(
            "join_flag = {{ set_country_flag = {}$SUFFIX$ }}",
            "u".repeat(250)
        ),
    );
    let script = format!(
        r#"country_event = {{
            id = 9 hidden = yes is_triggered_only = yes
            immediate = {{
                set_country_flag = {}
                set_country_flag = {}
                log = "{}"
                log = "{}"
                log = "{}"
                log = "{}"
                log = "{}"
                join_flag = {{ SUFFIX = {} }}
                join_flag = {{ SUFFIX = {} }}
                ; {}
            }}
        }}"#,
        "a".repeat(511),
        "b".repeat(512),
        "q".repeat(510),
        "r".repeat(511),
        "\\\"".repeat(510),
        "\\\\".repeat(511),
        "é".repeat(510),
        "x".repeat(261),
        "y".repeat(262),
        "ignored".repeat(150),
    );
    let id = open(&mut host, "events/lengths.txt", &script);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 4, "{ds:?}");
    for (d, (line, severity, limit)) in ds.iter().zip([
        (5, Severity::Warning, "511 bytes"),
        (7, Severity::Error, "510 bytes"),
        (9, Severity::Error, "510 bytes"),
        (12, Severity::Warning, "511 bytes"),
    ]) {
        assert_eq!(d.code, DiagnosticCode::TokenLimit);
        assert_eq!(d.severity, severity, "{d:?}");
        assert_eq!(script[..d.range.start() as usize].lines().count(), line);
        assert!(d.message.contains(limit), "{d:?}");
    }
}

#[test]
fn quoted_token_limits_count_both_bytes_of_physical_crlf() {
    // EU4 counts line endings inside quoted script. A 510-byte value with
    // LF can become too long after a Windows checkout.
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let prefix = "x".repeat(508);
    let script = format!(
        "country_event = {{ id = 9 hidden = yes is_triggered_only = yes immediate = {{
            log = \"{prefix}\ny\"
            log = \"{prefix}\r\ny\"
        }} }}"
    );
    let id = open(&mut host, "events/line_endings.txt", &script);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(ds[0].code, DiagnosticCode::TokenLimit);
    let range = ds[0].range;
    assert_eq!(
        &script[range.start() as usize..range.end() as usize],
        format!("\"{prefix}\r\ny\"")
    );
}

#[test]
fn unkeyed_values_require_a_closed_schema_and_a_direct_owner() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let text = "country_event = {
        id = 3 hidden = yes is_triggered_only = yes
        trigger = { stray always = yes }
        immediate = {
            unexpected_block = { not_a_sibling }
            add_treasury = 5
            \"stray quoted value\"
        }
    }";
    let id = open(&mut host, "events/loose.txt", text);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 3, "{ds:?}");
    let bare = ds
        .iter()
        .filter(|d| d.message.contains("unexpected unkeyed value"))
        .map(|d| {
            assert_eq!(d.severity, Severity::Error);
            assert!(d.fixes.is_empty());
            &text[d.range.start() as usize..d.range.end() as usize]
        })
        .collect::<Vec<_>>();
    assert_eq!(bare, ["stray", "\"stray quoted value\""]);
    assert!(ds.iter().any(|d| d.code == DiagnosticCode::UnknownKey && d.message.contains("unexpected_block")));
}

#[test]
fn an_open_gui_container_preserves_headers_and_checks_their_children() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let source = r#"guiTypes = {
        windowType = {
            name = "demo"
            instantTextBoxType { name = "header_label" }
            position { x = invalid y = 0 }
        }
    }"#;
    let id = open(&mut host, "interface/headers.gui", source);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert!(ds[0].message.contains("invalid value `invalid`"), "{ds:?}");
}

#[test]
fn literal_assignment_mistakes_do_not_hide_conditional_ones() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let definition = open(
        &mut host,
        "common/scripted_triggers/assignments.txt",
        "broken = { stray }
         compare = { prestige >= 0 }
         conditional = { [[CHECK] stray ] }",
    );
    let script = "country_event = {
        id = 4 hidden = yes is_triggered_only = yes
        trigger = { broken = yes compare = yes conditional = { CHECK = yes } }
    }";
    let call = open(&mut host, "events/conditional.txt", script);
    let ds = diagnostics(&host.snapshot(), &definition);
    assert_eq!(ds.len(), 2, "{ds:?}");
    let ds = diagnostics(&host.snapshot(), &call);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert!(
        ds[0].message.contains("conditional") && ds[0].message.contains("stray"),
        "{ds:?}"
    );
}

#[test]
fn list_readers_validate_the_values_and_resolve_the_expected_event_subtype() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let events = "namespace = list_test
        country_event = { id = list_test.1 hidden = yes }
        province_event = { id = list_test.2 hidden = yes }";
    let event_id = open(&mut host, "events/lists.txt", events);
    for (path, source, rejected) in [
        (
            "common/disasters/lists.txt",
            "test_disaster = { on_monthly = { events = { list_test.1 list_test.2 list_test.3 } } }",
            vec!["list_test.2", "list_test.3"],
        ),
        (
            "common/estate_privileges/lists.txt",
            "test_privilege = { mechanics = { exempt_from_seize_land can_veto_heirs fake_mechanic } }",
            vec!["fake_mechanic"],
        ),
        (
            "interface/lists.gfx",
            "bitmapfonts = { bitmapfont = { name = \"test\"
            textcolors = { G = { 44 171 50 } B = { 0 256 0 } }
          } }
          spriteTypes = { progressbartype = {
            name = \"GFX_list_test\" color = { 0.4 0.5 0.7 } colortwo = { 0.1 bogus 0 }
          } }",
            vec!["256", "bogus"],
        ),
    ] {
        let id = open(&mut host, path, source);
        if let Some(usage) = source.find("list_test.1") {
            let snap = host.snapshot();
            let targets = definition(&snap, &id, usage as u32 + 1);
            assert_eq!(targets.len(), 1, "{targets:?}");
            assert_eq!(targets[0].document.as_ref(), Some(&event_id));
            let start = events.find("list_test.1").unwrap() as u32;
            assert_eq!(targets[0].range.start(), start);
            assert!(
                references(&snap, &event_id, start + 1, false)
                    .iter()
                    .any(|r| {
                        r.document.as_ref() == Some(&id) && r.range.start() == usage as u32
                    })
            );
        }
        let ds = diagnostics(&host.snapshot(), &id);
        let values = ds
            .iter()
            .filter(|d| {
                matches!(
                    d.code,
                    DiagnosticCode::UnresolvedReference
                        | DiagnosticCode::InvalidEnum
                        | DiagnosticCode::InvalidNumber
                        | DiagnosticCode::OutOfRange
                )
            })
            .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>();
        assert_eq!(values, rejected, "{path} {ds:?}");
    }
}
