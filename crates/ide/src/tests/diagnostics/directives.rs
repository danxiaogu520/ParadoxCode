use super::*;
use DiagnosticCode as Code;

fn check(source: &str) -> Vec<Diagnostic> {
    let (host, id) = semantic_snapshot_with_constraints(source, None, None, None);
    diagnostics(&host.snapshot(), &id)
}

#[test]
fn comments_match_whole_selectors_and_exact_physical_lines() {
    let source = concat!(
        "trigger = {\r\n",
        " foo = bad # pdc-ignore value.invalid-boolean # 理由 🌿\r\n",
        " foo = visible\r\n",
        " # pdc-ignore-next-line value.*\r\n",
        " foo = bad typo = yes\r\n",
        " foo = visible2 # cwtools-ignore value.invalid-boolean\r\n",
        " foo = \"# pdc-ignore value.*\"\r\n",
        "}\r\n",
    );
    let ds = check(source);
    assert_eq!(
        ds.iter()
            .map(|d| &source[d.range.start() as usize..d.range.end() as usize])
            .collect::<Vec<_>>(),
        ["visible", "typo", "visible2", "\"# pdc-ignore value.*\""],
        "{ds:?}"
    );
}

#[test]
fn nested_disables_do_not_change_the_next_sibling_or_another_document() {
    let source = concat!(
        "trigger = {\n",
        "# pdc-disable value.*\n",
        "foo = a\n",
        "# pdc-disable value.*\n",
        "foo = b\n",
        "# pdc-enable value.*\n",
        "foo = c\n",
        "# pdc-enable value.*\n",
        "foo = d\n",
        "# pdc-disable value.invalid-boolean\n",
        "foo = e\n",
        "}\n",
    );
    let ds = check(source);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(
        ds[0].range.start() as usize,
        source.find("= d").unwrap() + 2
    );
    assert_eq!(
        check("trigger = { foo = no_such_value }")[0].code,
        Code::InvalidBoolean
    );
}

#[test]
fn malformed_directives_report_at_the_comment_and_preserve_annotations() {
    let source = concat!(
        "# pdc-enable scope.*\n",
        "# pdc-ignore value.invalid*\n",
        "# pdc-ignore BadCode\n",
        "# pdc-typo value.*\n",
        "# pdc-ignore value.* extra\n",
        "# pdc-ignore-next-line value.*\n",
        "\n",
        "trigger = { foo = bad }\n",
        "# pdc-ignore value.* # keep this note\n",
    );
    let ds = check(source);
    assert_eq!(
        ds.iter()
            .filter(|d| d.code == Code::InvalidSuppression)
            .count(),
        5,
        "{ds:?}"
    );
    assert_eq!(
        ds.iter().filter(|d| d.code == Code::InvalidBoolean).count(),
        1
    );
    let unused = ds
        .iter()
        .filter(|d| d.code == Code::UnusedSuppression)
        .collect::<Vec<_>>();
    assert_eq!(unused.len(), 2);
    assert_eq!(unused[0].severity, Severity::Hint);
    assert_eq!(
        unused[0].fixes[0].applicability,
        crate::FixApplicability::Safe
    );
    assert!(unused[1].fixes.is_empty());
    assert_eq!(crate::safe_fixes(&ds).len(), 1);
}

#[test]
fn localisation_checks_read_real_comments_but_leave_quoted_markers_alone() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/localisation/check_l_english.yml");
    let source = "l_english:\r\n# pdc-ignore-next-line localisation.*\r\n a:0 \"[Root.Monarch.GetNmae]\"\r\n b:0 \"😀# pdc-ignore localisation.* [Root.Monarch.GetNmae]\"\r\n";
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(ds.len(), 1, "{ds:?}");
    assert_eq!(
        ds[0].range.start() as usize,
        source.rfind("GetNmae").unwrap()
    );
}
