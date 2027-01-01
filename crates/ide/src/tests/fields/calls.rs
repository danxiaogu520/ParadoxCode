use super::*;

#[test]
fn field_queries_templates_bind_selector_and_keep_dynamic_members_live() {
    let mut host = query_host();
    let members = open(
        &mut host,
        "members",
        "cultures = { mod_culture = yes } powers = { mod_power = yes }",
    );
    open(
        &mut host,
        "templates",
        "templates = { choose = { switch = { on_trigger = $SELECTOR$ $CASE$ = { do_effect = yes } } } modifier_check = { check_modifier = $MODIFIER$ } }",
    );
    let source = "country_event = { immediate = { choose = { SELECTOR = always CASE =  } modifier_check = { MODIFIER =  } } }";
    let id = open(&mut host, "template-call", source);
    let candidates = labels(&host, &id, source, "CASE = ");
    assert!(candidates.contains(&"yes".to_owned()), "{candidates:?}");
    assert!(!candidates.contains(&"mod_culture".to_owned()));
    let candidates = labels(&host, &id, source, "MODIFIER = ");
    assert!(
        candidates.contains(&"monthly_mod_power".to_owned()),
        "{candidates:?}"
    );
    let items = complete(
        &host.snapshot(),
        &id,
        (source.find("CASE = ").unwrap() + "CASE = ".len()) as u32,
    )
    .items;
    let item = items.iter().find(|item| item.label == "yes").unwrap();
    assert_eq!(
        item.documentation.as_deref(),
        Some("Boolean trigger source.")
    );
    let items = complete(
        &host.snapshot(),
        &id,
        (source.find("MODIFIER = ").unwrap() + "MODIFIER = ".len()) as u32,
    )
    .items;
    let item = items
        .iter()
        .find(|item| item.label == "monthly_mod_power")
        .unwrap();
    assert_eq!(
        item.documentation.as_deref(),
        Some("Monthly mechanic power source.")
    );
    let valid = "country_event = { immediate = { choose = { SELECTOR = primary_culture CASE = mod_culture } modifier_check = { MODIFIER = monthly_mod_power } } }";
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(valid.to_owned())])
        .unwrap();
    assert!(
        semantic_errors(&host, &id).is_empty(),
        "{:?}",
        semantic_errors(&host, &id)
    );
    host.apply_document_changes(
        &members,
        2,
        &[engine::TextChange::full(
            "cultures = { different_culture = yes } powers = { changed_power = yes }",
        )],
    )
    .unwrap();
    assert!(
        !semantic_errors(&host, &id).is_empty(),
        "removed member must invalidate existing query use"
    );
    let completion = "country_event = { immediate = { modifier_check = { MODIFIER =  } } }";
    host.apply_document_changes(&id, 3, &[engine::TextChange::full(completion.to_owned())])
        .unwrap();
    let candidates = labels(&host, &id, completion, "MODIFIER = ");
    assert!(
        candidates.contains(&"monthly_changed_power".to_owned()),
        "{candidates:?}"
    );
    assert!(!candidates.contains(&"monthly_mod_power".to_owned()));
}

#[test]
fn field_queries_template_selector_edits_change_completion_and_diagnostics() {
    let mut host = query_host();
    open(
        &mut host,
        "edit-cultures",
        "cultures = { mod_culture = yes }",
    );
    let template = open(
        &mut host,
        "edit-template",
        "templates = { choose = { switch = { on_trigger = $SELECTOR$ $CASE$ = { } } } }",
    );
    assert!(
        semantic_errors(&host, &template).is_empty(),
        "unbound query must defer: {:?}",
        semantic_errors(&host, &template)
    );
    let source = "country_event = { immediate = { choose = { SELECTOR = always CASE = no } } }";
    let id = open(&mut host, "edit-call", source);
    assert!(semantic_errors(&host, &id).is_empty());
    let edited = source.replace("SELECTOR = always", "SELECTOR = primary_culture");
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(&edited)])
        .unwrap();
    assert!(!semantic_errors(&host, &id).is_empty());
    let incomplete = edited.replace("CASE = no", "CASE = ");
    host.apply_document_changes(&id, 3, &[engine::TextChange::full(&incomplete)])
        .unwrap();
    let candidates = labels(&host, &id, &incomplete, "CASE = ");
    assert!(
        candidates.contains(&"mod_culture".to_owned()),
        "{candidates:?}"
    );
    assert!(!candidates.contains(&"yes".to_owned()) && !candidates.contains(&"no".to_owned()));
}

#[test]
fn field_queries_template_pattern_holes_preserve_bound_sibling_context() {
    let mut host = query_host();
    open(
        &mut host,
        "pattern-template-members",
        "cultures = { mod_culture = yes }",
    );
    open(
        &mut host,
        "pattern-template",
        "templates = { patterned = { switch = { on_trigger = $SELECTOR$ decorated = $TEXT$ } } }",
    );
    let source = "country_event = { immediate = { patterned = { SELECTOR = always TEXT =  } } }";
    let id = open(&mut host, "pattern-template-call", source);
    let items = complete(
        &host.snapshot(),
        &id,
        (source.find("TEXT = ").unwrap() + "TEXT = ".len()) as u32,
    )
    .items;
    for value in ["pre_yes_post", "pre_no_post"] {
        let item = items
            .iter()
            .find(|item| item.label == value)
            .unwrap_or_else(|| panic!("{items:?}"));
        assert_eq!(
            item.documentation.as_deref(),
            Some("Boolean trigger source.")
        );
    }
    let valid = source.replace("TEXT = ", "TEXT = pre_yes_post");
    host.apply_document_changes(&id, 2, &[engine::TextChange::full(&valid)])
        .unwrap();
    assert!(
        semantic_errors(&host, &id).is_empty(),
        "{:?}",
        semantic_errors(&host, &id)
    );
    let invalid = valid.replace("SELECTOR = always", "SELECTOR = primary_culture");
    host.apply_document_changes(&id, 3, &[engine::TextChange::full(&invalid)])
        .unwrap();
    assert!(!semantic_errors(&host, &id).is_empty());
    let incomplete = invalid.replace("TEXT = pre_yes_post", "TEXT = ");
    host.apply_document_changes(&id, 4, &[engine::TextChange::full(&incomplete)])
        .unwrap();
    let candidates = labels(&host, &id, &incomplete, "TEXT = ");
    assert!(
        candidates.contains(&"pre_mod_culture_post".to_owned()),
        "{candidates:?}"
    );
    assert!(!candidates.contains(&"pre_yes_post".to_owned()));
}

#[test]
fn callable_queries_share_direct_missing_argument_inference_without_restricting_references() {
    let mut host = query_host();
    let declarations = open(&mut host, "callable-definitions", CALLABLE_DEFINITIONS);
    for (name, eligible) in [
        ("zero_parameters", true),
        ("optional_argument", true),
        ("defaulted_argument", true),
        ("requires_argument", false),
        ("active_required_argument", false),
        ("forwarded_required_argument", false),
        ("bound_argument", true),
        ("forwarded_argument", false),
        ("optional_forwarded_argument", true),
    ] {
        let source = format!(
            "country_event = {{ trigger = {{ {name} = yes }} immediate = {{ export_data = trigger_value:{name} switch = {{ on_trigger = {name} yes = {{ }}  }} ordinary_reference = {name} numeric_selector = {name} }} }}"
        );
        let id = open(&mut host, name, &source);
        let issues = diagnostics(&host.snapshot(), &id);
        assert_eq!(
            issues
                .iter()
                .any(|issue| issue.code == DiagnosticCode::MissingArgument
                    && issue.message.contains("parameter")),
            !eligible,
            "direct invocation {name}: {issues:?}"
        );
        let errors = semantic_errors(&host, &id);
        assert_eq!(errors.is_empty(), eligible, "query use {name}: {errors:?}");
        let export_start = source.find("trigger_value:").unwrap() as u32;
        let selector_start = (source.find("on_trigger = ").unwrap() + "on_trigger = ".len()) as u32;
        if !eligible {
            assert!(
                errors
                    .iter()
                    .any(|issue| issue.range.start() <= export_start
                        && export_start < issue.range.end()),
                "{name}: {errors:?}"
            );
            assert!(
                errors
                    .iter()
                    .any(|issue| issue.range.start() <= selector_start
                        && selector_start < issue.range.end()),
                "{name}: {errors:?}"
            );
        }
        for marker in ["ordinary_reference = ", "numeric_selector = "] {
            let position = (source.find(marker).unwrap() + marker.len()) as u32;
            assert!(
                !errors
                    .iter()
                    .any(|issue| issue.range.start() <= position && position < issue.range.end()),
                "ordinary domain {name}: {errors:?}"
            );
            assert!(labels(&host, &id, &source, marker).contains(&name.to_owned()));
        }
        let exports = labels(&host, &id, &source, "export_data = ");
        assert_eq!(
            exports.contains(&format!("trigger_value:{name}")),
            eligible,
            "{name}: {exports:?}"
        );
        let selectors = labels(&host, &id, &source, "on_trigger = ");
        assert_eq!(
            selectors.contains(&name.to_owned()),
            eligible,
            "{name}: {selectors:?}"
        );
        let marker = format!("on_trigger = {name} yes = {{ }} ");
        let cases = labels(&host, &id, &source, &marker);
        assert_eq!(
            cases.contains(&"no".to_owned()),
            eligible,
            "{name}: {cases:?}"
        );
        for position in [export_start + "trigger_value:".len() as u32, selector_start] {
            assert!(
                definition(&host.snapshot(), &id, position)
                    .iter()
                    .any(|target| target.document.as_ref() == Some(&declarations)),
                "{name} must remain navigable at {position}"
            );
            let description = hover(&host.snapshot(), &id, position).unwrap();
            assert!(
                description.contents.contains("Scripted boolean trigger."),
                "{}",
                description.contents
            );
        }
        if eligible {
            let items = complete(&host.snapshot(), &id, export_start).items;
            let item = items
                .iter()
                .find(|item| item.label == format!("trigger_value:{name}"))
                .unwrap();
            assert_eq!(
                completion_resolve(&host.snapshot(), item)
                    .documentation
                    .as_deref(),
                Some("Scripted boolean trigger.")
            );
        }
    }
}

#[test]
fn callable_queries_keep_template_export_and_switch_eligibility_in_sync() {
    let mut host = query_host();
    open(
        &mut host,
        "template-callable-definitions",
        CALLABLE_DEFINITIONS,
    );
    let templates = open(
        &mut host,
        "callable-wrappers",
        "templates = {
        select_helper = { switch = { on_trigger = $SELECTOR$ $CASE$ = { } } }
        export_helper = { export_data = trigger_value:$NAME$ }
    }",
    );
    assert!(
        semantic_errors(&host, &templates).is_empty(),
        "unbound selectors must defer"
    );
    for (name, eligible) in [
        ("zero_parameters", true),
        ("optional_argument", true),
        ("defaulted_argument", true),
        ("requires_argument", false),
        ("active_required_argument", false),
        ("forwarded_required_argument", false),
        ("bound_argument", true),
        ("forwarded_argument", false),
        ("optional_forwarded_argument", true),
    ] {
        let source = format!(
            "country_event = {{ immediate = {{ select_helper = {{ SELECTOR = {name} CASE = yes }} export_helper = {{ NAME = {name} }} }} }}"
        );
        let id = open(&mut host, &format!("wrapped-{name}"), &source);
        let errors = semantic_errors(&host, &id);
        assert_eq!(errors.is_empty(), eligible, "{name}: {errors:?}");
        let completion = source.replace("CASE = yes", "CASE = ");
        host.apply_document_changes(&id, 2, &[engine::TextChange::full(&completion)])
            .unwrap();
        for marker in ["SELECTOR = ", "NAME = "] {
            let candidates = labels(&host, &id, &completion, marker);
            assert_eq!(
                candidates.contains(&name.to_owned()),
                eligible,
                "{name}, {marker}: {candidates:?}"
            );
        }
        let candidates = labels(&host, &id, &completion, "CASE = ");
        assert_eq!(
            candidates.contains(&"no".to_owned()),
            eligible,
            "{name}: {candidates:?}"
        );
    }
}

#[test]
fn callable_queries_recompute_after_requiredness_edits_and_keep_old_snapshots() {
    let mut host = query_host();
    let declarations = open(
        &mut host,
        "editable-callable",
        "scripted_triggers = { changing_helper = { integer_test = $N$ } }",
    );
    open(
        &mut host,
        "editable-callable-wrapper",
        "templates = { select_helper = { switch = { on_trigger = $SELECTOR$ $CASE$ = { } } } }",
    );
    let source = "country_event = { immediate = { export_data = trigger_value:changing_helper switch = { on_trigger = changing_helper yes = { }  } select_helper = { SELECTOR = changing_helper CASE = yes } } }";
    let id = open(&mut host, "editable-callable-use", source);
    let completion = source.replace("CASE = yes", "CASE = ");
    let completion_id = open(&mut host, "editable-callable-completion", &completion);
    let before = host.snapshot();
    for (version, body, eligible) in [
        (
            2,
            "[[N] integer_test = $N$ ] [[!N] integer_test = 0 ]",
            true,
        ),
        (3, "integer_test = $N$", false),
    ] {
        assert_eq!(semantic_errors(&host, &id).is_empty(), !eligible);
        host.apply_document_changes(
            &declarations,
            version,
            &[engine::TextChange::full(format!(
                "scripted_triggers = {{ changing_helper = {{ {body} }} }}"
            ))],
        )
        .unwrap();
        assert_eq!(
            semantic_errors(&host, &id).is_empty(),
            eligible,
            "{:?}",
            semantic_errors(&host, &id)
        );
        let exports = labels(&host, &id, source, "export_data = ");
        assert_eq!(
            exports.contains(&"trigger_value:changing_helper".to_owned()),
            eligible,
            "{exports:?}"
        );
        for marker in ["on_trigger = changing_helper yes = { } ", "CASE = "] {
            let candidates = labels(&host, &completion_id, &completion, marker);
            assert_eq!(
                candidates.contains(&"no".to_owned()),
                eligible,
                "{marker}: {candidates:?}"
            );
        }
        assert!(
            diagnostics(&before, &id)
                .iter()
                .any(|issue| issue.code == DiagnosticCode::InvalidValue)
        );
    }
}

#[test]
fn callable_queries_defer_unavailable_or_recursive_definitions_without_claiming_eligibility() {
    let mut host = query_host();
    open(
        &mut host,
        "ambiguous-callable-one",
        "scripted_triggers = { ambiguous_helper = { always = yes } recursive_helper = { recursive_helper = yes } }",
    );
    open(
        &mut host,
        "ambiguous-callable-two",
        "scripted_triggers = { ambiguous_helper = { integer_test = $N$ } }",
    );
    for name in ["ambiguous_helper", "recursive_helper"] {
        let source = format!(
            "country_event = {{ immediate = {{ export_data = trigger_value:{name} switch = {{ on_trigger = {name} yes = {{ }}  }} ordinary_reference = {name} }} }}"
        );
        let id = open(&mut host, &format!("unknown-{name}"), &source);
        assert!(
            semantic_errors(&host, &id).is_empty(),
            "unknown requiredness must defer: {:?}",
            semantic_errors(&host, &id)
        );
        assert!(
            !labels(&host, &id, &source, "export_data = ")
                .contains(&format!("trigger_value:{name}"))
        );
        assert!(!labels(&host, &id, &source, "on_trigger = ").contains(&name.to_owned()));
        assert!(
            !labels(
                &host,
                &id,
                &source,
                &format!("on_trigger = {name} yes = {{ }} ")
            )
            .contains(&"no".to_owned())
        );
        assert!(labels(&host, &id, &source, "ordinary_reference = ").contains(&name.to_owned()));
    }
    let snapshot = host.snapshot();
    let facts = crate::ir::queries::SnapshotSymbolFacts {
        snapshot: &snapshot,
    };
    let type_id = snapshot.ir().type_by_name("scripted_trigger").unwrap();
    assert_eq!(
        rules::ir::SymbolFacts::template_accepts_no_arguments(
            &facts,
            type_id,
            "recursive_helper",
            &mut || true
        ),
        None
    );
}

#[test]
fn callable_queries_legacy_template_switch_keeps_unknown_selectors_deferred() {
    let mut host = super::super::support::fixture_host(json!({
        "traits":{"Template":{}},
        "types":{
            "condition":{"impl":{"Template":{"body":"trigger"}}},
            "wrapper":{"impl":{"Template":{"body":"effect"}}}
        },
        "schemas":{
            "fixture_root":{"fields":{"helpers":{"body":"helpers"},"wrappers":{"body":"wrappers"}}},
            "helpers":{"patterns":[{"key":"def<condition>","body":"trigger","card":"0..*"}]},
            "wrappers":{"patterns":[{"key":"def<wrapper>","body":"effect","card":"0..*"}]},
            "arguments":{"patterns":[{"key":"scalar","value":"scalar","card":"0..*"}]},
            "trigger":{"fields":{"always":{"value":"bool"}},"patterns":[{"key":"ref<condition>","value":"bool"}]},
            "effect":{"fields":{"choose":{"body":"legacy_switch","control":{"kind":"switch","on":"selector","selector_schema":"trigger"}}},"patterns":[{"key":"ref<wrapper>","body":"arguments"}]},
            "legacy_switch":{"fields":{"selector":{"value":"scalar"}},"patterns":[{"key":"scalar","body":"effect"}]}
        }
    }));
    open(
        &mut host,
        "legacy-helper-one",
        "helpers = { ambiguous_helper = { always = yes } recursive_helper = { recursive_helper = yes } }",
    );
    open(
        &mut host,
        "legacy-helper-two",
        "helpers = { ambiguous_helper = { always = no } }",
    );
    open(
        &mut host,
        "legacy-wrapper",
        "wrappers = { select_helper = { choose = { selector = $SELECTOR$ $CASE$ = { } } } }",
    );
    for name in ["ambiguous_helper", "recursive_helper"] {
        let source = format!(
            "country_event = {{ immediate = {{ choose = {{ selector = {name} yes = {{ }}  }} select_helper = {{ SELECTOR = {name} CASE = yes }} }} }}"
        );
        let id = open(&mut host, &format!("legacy-unknown-{name}"), &source);
        let errors = semantic_errors(&host, &id);
        assert!(
            errors.is_empty(),
            "legacy unknown selector must defer: {errors:?}"
        );
        let completion = source.replace("CASE = yes", "CASE = ");
        host.apply_document_changes(&id, 2, &[engine::TextChange::full(&completion)])
            .unwrap();
        for marker in [
            format!("selector = {name} yes = {{ }} "),
            "CASE = ".to_owned(),
        ] {
            let candidates = labels(&host, &id, &completion, &marker);
            assert!(
                !candidates
                    .iter()
                    .any(|candidate| matches!(candidate.as_str(), "yes" | "no")),
                "{name}, {marker}: {candidates:?}"
            );
        }
    }
}
