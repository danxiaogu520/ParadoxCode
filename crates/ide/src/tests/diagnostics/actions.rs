use super::*;
use crate::{FixApplicability as Safety, FixInput, QuickFix, safe_fixes};
use DiagnosticCode as Code;

fn apply(source: &str, fix: &QuickFix) -> String {
    let mut text = source.to_owned();
    text.replace_range(
        fix.range.start() as usize..fix.range.end() as usize,
        &fix.new_text,
    );
    text
}

#[test]
fn batch_selection_removes_ambiguity_without_losing_adjacent_edits() {
    let make = |a, b, v: &str| {
        let span = TextRange::new(a, b).unwrap();
        Diagnostic::new(
            Code::MissingAssignment,
            Severity::Warning,
            span,
            String::new(),
        )
        .with_fix(
            QuickFix::replace(String::new(), span, v.to_string()).with_applicability(Safety::Safe),
        )
    };
    let ds = vec![
        make(9, 10, "b"),
        make(1, 4, "1"),
        make(3, 6, "2"),
        make(5, 7, "3"),
        make(8, 9, "a"),
        make(8, 9, "a"),
        make(11, 11, "x"),
        make(11, 11, "y"),
    ];
    assert_eq!(
        safe_fixes(&ds)
            .iter()
            .map(|f| f.new_text.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
}

#[test]
fn safe_edits_reanalyse_cleanly_without_choosing_a_boolean_or_condition() {
    let source = "country_event = { id = 1 hidden = yes trigger = { prestige 12 always = maybe } immediate = { if = { add_prestige 20 } } }\r\n# pdc-ignore-next-line value.*\r\n";
    let (mut host, id) = snapshot(source);
    let ds = diagnostics(&host.snapshot(), &id);
    let fixes = safe_fixes(&ds);
    assert_eq!(fixes.len(), 3, "{ds:?}");
    let mut text = source.to_string();
    for edit in fixes.into_iter().rev() {
        text = apply(&text, edit);
    }
    assert!(text.contains("prestige = 12 always = maybe"));
    assert!(text.contains("if = { add_prestige = 20 }"));
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(text)])
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 2, "{ds:?}");
    let boolean = &ds[0];
    assert_eq!(boolean.code, Code::InvalidBoolean);
    assert_eq!(
        boolean
            .fixes
            .iter()
            .map(|fix| fix.new_text.as_str())
            .collect::<Vec<_>>(),
        ["yes", "no"]
    );
    assert!(
        boolean
            .fixes
            .iter()
            .all(|fix| fix.applicability == Safety::RequiresReview && !fix.preferred)
    );
    assert_eq!(ds[1].code, Code::MissingLimit);
    assert_eq!(ds[1].severity, Severity::Error);
    assert!(
        ds[1]
            .fixes
            .iter()
            .any(|fix| fix.applicability == Safety::RequiresInput(FixInput::Condition))
    );
    assert!(
        ds[1]
            .fixes
            .iter()
            .any(|fix| fix.new_text == "add_prestige = 20")
    );
    assert!(safe_fixes(&ds).is_empty());
}

#[test]
fn an_else_chain_and_comments_prevent_unwrapping() {
    for body in [
        "if = { add_prestige = 1 } else = { add_prestige = 2 }",
        "if = { # keep this\nadd_prestige = 1 }",
    ] {
        let source = format!("country_event = {{ id = 1 hidden = yes immediate = {{ {body} }} }}");
        let (host, id) = snapshot(&source);
        let ds = diagnostics(&host.snapshot(), &id);
        let issue = ds.iter().find(|d| d.code == Code::MissingLimit).unwrap();
        assert_eq!(issue.fixes.len(), 1, "{ds:?}");
        assert_eq!(
            issue.fixes[0].applicability,
            Safety::RequiresInput(FixInput::Condition)
        );
    }
}

#[test]
fn duplicate_edit_keeps_the_first_identical_assignment_and_its_siblings() {
    let source = "trigger = { foo = yes foo = yes } trigger = { foo = no }";
    let (mut host, id) = semantic_snapshot(source);
    let ds = diagnostics(&host.snapshot(), &id);
    let d = ds.iter().find(|d| d.code == Code::DuplicateField).unwrap();
    let fix = &d.fixes[0];
    assert_eq!(fix.applicability, Safety::RequiresReview);
    let result = apply(source, fix);
    assert_eq!(result, "trigger = { foo = yes  } trigger = { foo = no }");
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(result)])
        .unwrap();
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .all(|d| d.code != Code::DuplicateField)
    );
}

#[test]
fn proposed_typo_scope_and_delimiter_edits_clear_their_diagnostic() {
    for (source, code, expected) in [
        (
            "country_event = { id = 1 hidden = yes is_trigered_only = yes }",
            Code::UnknownKey,
            "is_triggered_only",
        ),
        (
            "province_event = { id = 1 hidden = yes immediate = { add_prestige = 1 } }",
            Code::InvalidContext,
            "owner = { add_prestige = 1 }",
        ),
        (
            "country_event = { id = 1 hidden = yes\r\n",
            Code::UnclosedBlock,
            "}\r\n",
        ),
    ] {
        let (mut host, id) = snapshot(source);
        let ds = diagnostics(&host.snapshot(), &id);
        let d = ds
            .iter()
            .find(|d| d.code == code)
            .unwrap_or_else(|| panic!("{ds:?}"));
        let edit = d
            .fixes
            .iter()
            .find(|f| f.new_text == expected)
            .unwrap_or_else(|| panic!("{ds:?}"));
        assert_eq!(edit.applicability, Safety::RequiresReview);
        host.apply_document_changes(&id, 2, &[engine::TextChange::full(apply(source, edit))])
            .unwrap();
        let after = diagnostics(&host.snapshot(), &id);
        assert!(after.is_empty(), "{after:?}");
    }
}
