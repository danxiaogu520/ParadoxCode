//! Production Rules IR integration checks.
use crate::{DiagnosticCode, complete, definition, diagnostics, hover, semantic_tokens};
use engine::{AnalysisHost, DocumentId};
use std::sync::Arc;

fn host() -> AnalysisHost {
    let ir = game::eu4::first_party_ir().expect("embedded IR");
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    assert_eq!(catalog.rule_hash(), ir.rule_hash());
    assert_eq!(
        catalog.dynamic_definition_context("scripted_effect"),
        Some("effect")
    );
    AnalysisHost::with_ir(catalog, ir.game.profile.clone(), ir)
}

#[test]
fn ir_disk_diagnostics_release_temporary_frontends_and_reuse_interactive_ones() {
    use engine::{SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
    use text::{AbsPath, LogicalPath};
    let root = super::support::temp_root("ir-diagnostic-frontends");
    std::fs::create_dir_all(root.join("events")).unwrap();
    std::fs::write(
        root.join("events/frontends.txt"),
        "country_event = { id = cache.1 immediate = { add_prestige = 1 } }",
    )
    .unwrap();
    let mut host = host();
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    host.refresh_source_roots().unwrap();
    let snapshot = host.snapshot();
    let path = LogicalPath::parse("events/frontends.txt").unwrap();
    let file = snapshot
        .source_files()
        .values()
        .find(|file| file.logical_path == path)
        .unwrap()
        .id;
    let key = format!("ir-hir:file:{}", file.get());
    let input = crate::support::diagnostic_input_for_source_file(&snapshot, file).unwrap();
    let temporary = Arc::downgrade(input.hir.as_ref().unwrap());
    drop(input);
    assert!(
        temporary.upgrade().is_none(),
        "temporary HIR is released after its query"
    );
    let cancellation = crate::CancellationToken::new();
    let transient =
        crate::source_file_diagnostics_with_cancellation(&snapshot, file, &cancellation).unwrap();
    assert!(
        snapshot
            .query_cache()
            .get::<hir::HirFile>(snapshot.revision(), &key)
            .is_none()
    );

    let interactive = crate::support::input_for_source_file(&snapshot, file).unwrap();
    let retained = Arc::downgrade(interactive.hir.as_ref().unwrap());
    let reused = crate::support::diagnostic_input_for_source_file(&snapshot, file).unwrap();
    assert!(Arc::ptr_eq(
        interactive.hir.as_ref().unwrap(),
        reused.hir.as_ref().unwrap()
    ));
    drop(reused);
    drop(interactive);
    let cached =
        crate::source_file_diagnostics_with_cancellation(&snapshot, file, &cancellation).unwrap();
    assert_eq!(cached, transient);
    assert!(
        retained.upgrade().is_some(),
        "interactive frontend stays cached"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ir_empty_custom_tooltips_are_valid_separators_without_relaxing_other_loc_fields() {
    let mut host = host();
    open(
        &mut host,
        "localisation/tooltip-separator_l_english.yml",
        "l_english:\n phase5.first:0 \"First\"\n phase5.second:0 \"Second\"\n",
    );
    let id = open(
        &mut host,
        "events/tooltip-separator.txt",
        "country_event = { id = phase5.separator immediate = { \
         custom_tooltip = phase5.first custom_tooltip = \"\" custom_tooltip = \" \" custom_tooltip = phase5.second } \
         option = { name = phase5.first } }",
    );
    let items = diagnostics(&host.snapshot(), &id);
    assert!(items.is_empty(), "{items:#?}");
    assert!(
        host.snapshot()
            .document(&id)
            .unwrap()
            .hir()
            .unwrap()
            .references()
            .iter()
            .filter(|reference| reference.kind.as_ref() == "localisation")
            .all(|reference| !reference.name.trim().is_empty())
    );
    let invalid = open(
        &mut host,
        "events/tooltip-separator-invalid.txt",
        "country_event = { id = phase5.separator.invalid trigger = { \
         calc_true_if = { amount = 1 desc = \"\" always = yes } } \
         immediate = { custom_tooltip = { text = phase5.first } } \
         option = { name = phase5.first } }",
    );
    let items = diagnostics(&host.snapshot(), &invalid);
    assert!(
        items
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidValue && item.message.contains("desc")),
        "{items:#?}"
    );
    assert!(
        items
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidShape
                && item.message.contains("custom_tooltip")),
        "{items:#?}"
    );
}

#[test]
fn ir_forward_subject_declarations_and_repeated_history_effects_are_valid() {
    let mut host = host();
    let subject = open(
        &mut host,
        "common/subject_types/forward.txt",
        "phase5_subject = { } phase5_subject = { can_fight_independence_war = yes }",
    );
    let country = open(
        &mut host,
        "history/countries/F00 - Forward.txt",
        "if = { limit = { always = yes } set_country_flag = first } if = { limit = { always = yes } set_country_flag = second } set_country_flag = third set_country_flag = fourth",
    );
    let values = diagnostics(&host.snapshot(), &subject);
    assert!(
        !values.iter().any(|d| d.code.is_unknown_name()
            || matches!(
                d.code,
                DiagnosticCode::DuplicateField | DiagnosticCode::UnresolvedReference
            )),
        "{values:?}"
    );
    let values = diagnostics(&host.snapshot(), &country);
    assert!(
        !values.iter().any(|d| d.code.is_unknown_name()
            || matches!(
                d.code,
                DiagnosticCode::DuplicateField | DiagnosticCode::UnresolvedReference
            )),
        "{values:?}"
    );
    let invalid = open(
        &mut host,
        "history/countries/F01 - Invalid.txt",
        "primary_culture = first primary_culture = second",
    );
    assert!(
        diagnostics(&host.snapshot(), &invalid)
            .iter()
            .any(|d| d.code == DiagnosticCode::DuplicateField
                && d.message.contains("primary_culture"))
    );
}

#[test]
fn ir_age_technology_and_static_diplomacy_containers_validate_their_entries() {
    let mut host = host();
    open(
        &mut host,
        "interface/ages.gfx",
        "spriteTypes = { spriteType = { name = GFX_phase5_age } }",
    );
    open(
        &mut host,
        "localisation/containers_l_english.yml",
        "l_english:\n phase5_action:0 \"Action\"\n",
    );
    let age = open(
        &mut host,
        "common/ages/phase5.txt",
        "phase5_age = { start = 1400 can_start = { always = yes } objectives = { phase5_objective = { allow = { always = yes } total_development = 100 } } abilities = { phase5_ability = { ai_will_do = { factor = 1 } } } }",
    );
    let technology = open(
        &mut host,
        "common/technologies/phase5.txt",
        "monarch_power = ADM ahead_of_time = { production_efficiency = 0.2 monthly_russian_modernization = 0.05 ahead_of_time_benefit_adm = 1 } technology = { year = 1400 }",
    );
    let tables = open(
        &mut host,
        "common/technology.txt",
        "tables = { adm_tech = \"technologies/phase5.txt\" }",
    );
    let actions = open(
        &mut host,
        "common/new_diplomatic_actions/phase5.txt",
        "static_actions = { phase5_static = { alert_index = 1 alert_tooltip = phase5_action } }",
    );
    for id in [&age, &technology, &tables, &actions] {
        let values = diagnostics(&host.snapshot(), id);
        assert!(
            !values.iter().any(|d| d.code.is_value_issue()
                || d.code.is_unknown_name()
                || d.code.is_field_count_issue()
                || d.code.is_scope_error()),
            "{id:?}: {values:?}"
        );
    }
    let snapshot = host.snapshot();
    let definitions = snapshot
        .document(&actions)
        .unwrap()
        .hir()
        .unwrap()
        .definitions();
    assert!(
        definitions
            .iter()
            .any(|d| d.kind.as_ref() == "diplomatic_action" && d.name == "phase5_static")
    );
    assert!(!definitions.iter().any(|d| d.name == "static_actions"));
    let invalid = open(
        &mut host,
        "common/technologies/phase5-invalid.txt",
        "monarch_power = WRONG ahead_of_time = { production_efficiency = wrong unknown_modifier = 1 } technology = { year = wrong }",
    );
    let values = diagnostics(&host.snapshot(), &invalid);
    assert!(
        values
            .iter()
            .filter(|d| matches!(
                d.code,
                DiagnosticCode::InvalidNumber | DiagnosticCode::InvalidEnum
            ))
            .count()
            >= 3,
        "{values:?}"
    );
    assert!(values.iter().any(|d| d.code == DiagnosticCode::UnknownKey && d.message.contains("unknown_modifier")), "{values:?}");
    let invalid = open(
        &mut host,
        "common/ages/phase5-invalid.txt",
        "phase5_bad_age = { start = 1400 can_start = { always = yes } objectives = { invalid = { allow = { always = maybe } total_development = wrong } } abilities = { invalid = { ai_will_do = { factor = 1 } } } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &invalid)
            .iter()
            .filter(|d| matches!(
                d.code,
                DiagnosticCode::InvalidBoolean
                    | DiagnosticCode::InvalidNumber
                    | DiagnosticCode::InvalidValue
            ))
            .count()
            >= 2
    );
}

fn open(host: &mut AnalysisHost, path: &str, source: &str) -> DocumentId {
    let id = DocumentId::new(format!("file:///fixture/{path}"));
    host.open_document(id.clone(), 1, source.to_owned(), None)
        .expect("open");
    id
}

#[test]
fn ir_quoted_payload_must_be_valid_at_every_distinct_usage() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/multiple-payload-usages.txt",
        "phase5_hybrid = { if = { limit = { $body$ } $body$ } }",
    );
    for (name, payload) in [("effect", "add_prestige = 1"), ("trigger", "always = yes")] {
        let source = format!(
            "country_event = {{ id = phase5.hybrid immediate = {{ phase5_hybrid = {{ body = \"{payload}\" }} }} }}"
        );
        let id = open(&mut host, &format!("events/hybrid-{name}.txt"), &source);
        let values = diagnostics(&host.snapshot(), &id);
        assert!(
            values.iter().any(|d| d.code == DiagnosticCode::UnknownKey
                && d.range.start() >= source.find(payload).unwrap() as u32),
            "{values:?}"
        );
    }
}

#[test]
fn ir_spliced_payloads_do_not_repeat_the_enclosing_guard_requirement() {
    let mut host = host();
    open(
        &mut host,
        "common/scripted_effects/splice.txt",
        "splice = { if = { limit = { always = yes } $payload$ } }",
    );
    let valid = open(
        &mut host,
        "events/splice-valid.txt",
        "country_event = { id = phase5.splice immediate = { splice = { payload = \"add_prestige = 1\" } } option = { name = phase5.splice } }",
    );
    let items = diagnostics(&host.snapshot(), &valid);
    assert!(
        !items.iter().any(|d| d.code.is_value_issue()
            || d.code.is_unknown_name()
            || d.code.is_field_count_issue()),
        "the outer limit is already provided by the template: {items:#?}"
    );
    let invalid = open(
        &mut host,
        "events/splice-invalid.txt",
        "country_event = { id = phase5.splice_bad immediate = { splice = { payload = \"if = { add_prestige = 1 }\" } } option = { name = phase5.splice_bad } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &invalid)
            .iter()
            .any(
                |d| d.code == DiagnosticCode::MissingRequiredField && d.message.contains("`limit`")
            ),
        "a nested complete block in the payload still needs its own guard"
    );
}

#[test]
fn ir_absolute_overlay_paths_are_classified_without_source_roots() {
    let mut host = host();
    let id = DocumentId::new("file:///tmp/phase5/interface/overlay.gfx");
    host.open_document(
        id.clone(),
        1,
        "spriteTypes = { spriteType = { name = GFX_phase5_overlay } }".into(),
        Some(text::AbsPath::normalize(std::path::Path::new(
            "/tmp/phase5/interface/overlay.gfx",
        ))),
    )
    .unwrap();
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert!(hir.uses_ir());
    assert!(hir.definitions().iter().any(|definition| {
        definition.kind.as_ref() == "sprite" && definition.name == "GFX_phase5_overlay"
    }));
    let event = open(
        &mut host,
        "events/overlay.txt",
        "country_event = { id = phase5.overlay picture = GFX_phase5_overlay }",
    );
    assert!(diagnostics(&host.snapshot(), &event).iter().all(|item| {
        !item.code.is_value_issue() || !item.message.contains("GFX_phase5_overlay")
    }));
}

#[test]
fn ir_logic_constant_lints_require_a_declared_constant_predicate() {
    let mut host = host();
    let source = "province_event = { id = phase5.constant trigger = { \
        OR = { is_capital = yes } OR = { always = yes } NOT = { always = no } } }";
    let id = open(&mut host, "events/constants.txt", source);
    let items = diagnostics(&host.snapshot(), &id);
    let constants = items
        .iter()
        .filter(|item| item.code == DiagnosticCode::ConstantCondition)
        .collect::<Vec<_>>();
    assert_eq!(constants.len(), 2, "{items:#?}");
    assert!(
        constants
            .iter()
            .all(|item| item.range.start() > source.find("is_capital").unwrap() as u32),
        "{items:#?}"
    );
}

#[test]
fn ir_inherited_logic_bodies_do_not_retain_wrapper_requirements() {
    let mut host = host();
    let source = "country_event = { id = phase5.logic \
        trigger = { if = { limit = { NOT = { always = no } } OR = { always = yes } } \
        custom_trigger_tooltip = { tooltip = phase5.tip NOT = { always = no } } } \
        mean_time_to_happen = { months = 12 modifier = { factor = 2 NOT = { always = no } } } \
        immediate = { if = { limit = { always = yes } hidden_effect = { add_prestige = 1 } } } \
        option = { name = phase5.tip } }";
    let id = open(&mut host, "events/logic.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|item| item.code.is_unknown_name() || item.code.is_field_count_issue()),
        "{values:#?}"
    );

    let invalid = open(
        &mut host,
        "events/missing-wrapper-fields.txt",
        "country_event = { id = phase5.invalid trigger = { custom_trigger_tooltip = { always = yes } } \
         mean_time_to_happen = { months = 12 modifier = { always = yes } } }",
    );
    let diagnostics = diagnostics(&host.snapshot(), &invalid);
    for field in ["tooltip", "factor"] {
        assert!(
            diagnostics.iter().any(|item| {
                item.code == DiagnosticCode::MissingRequiredField && item.message.contains(field)
            }),
            "the wrapper still requires {field}: {diagnostics:#?}"
        );
    }
}

#[test]
fn ir_diagnostics_golden() {
    let mut host = host();
    let source = "country_event = {\n id = phase4.1\n is_triggered_only = maybe\n mystery = yes\n immediate = { if = { add_prestige = 1 } }\n}\n";
    let id = open(&mut host, "events/golden.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::InvalidBoolean)
    );
    assert!(
        values
            .iter()
            .any(|value| value.code == DiagnosticCode::UnknownKey)
    );
    let actual = values
        .iter()
        .map(|value| {
            format!(
                "{} {:?} {}..{} {}{}\n",
                value.code.as_str(),
                value.severity,
                value.range.start(),
                value.range.end(),
                value.message,
                value
                    .expected
                    .as_ref()
                    .map_or(String::new(), |expected| format!(
                        "\n  expected: {expected}"
                    ))
            )
        })
        .collect::<String>();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/tests/golden/ir_schema_diagnostics.txt");
    if std::env::var_os("PDC_UPDATE_GOLDEN").is_some() {
        std::fs::write(path, actual).unwrap();
    } else {
        assert_eq!(
            std::fs::read_to_string(path).expect("IR golden fixture"),
            actual
        );
    }
}

#[test]
fn changing_ir_rebuilds_existing_overlay_facts() {
    let mut host = host();
    let source = "country_event = { id = phase4.1 immediate = { add_prestige = 1 } }";
    let id = open(&mut host, "events/reload.txt", source);
    let previous = host.snapshot();
    assert!(previous.document(&id).unwrap().hir().unwrap().uses_ir());
    host.set_ir(Arc::new(rules::ir::RulesIr::empty()));
    let current = host.snapshot();
    assert!(!current.document(&id).unwrap().hir().unwrap().uses_ir());
    assert_ne!(previous.ir_fingerprint(), current.ir_fingerprint());
    assert!(previous.document(&id).unwrap().hir().unwrap().uses_ir());
}

#[test]
fn ir_queries_respect_cancellation() {
    let mut host = host();
    let id = open(
        &mut host,
        "events/cancel.txt",
        "country_event = { id = phase4.1 }",
    );
    let token = crate::CancellationToken::new();
    token.cancel();
    assert!(crate::diagnostics_with_cancellation(&host.snapshot(), &id, &token).is_err());
    assert!(crate::complete_with_cancellation(&host.snapshot(), &id, 0, &token).is_err());
}

#[test]
fn ir_known_keys_report_value_shape_and_rule_source() {
    let mut host = host();
    let source = "country_event = { id = phase4.1 is_triggered_only = { } option = { name = phase4.title } }";
    let id = open(&mut host, "events/shape.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    let diagnostic = values
        .iter()
        .find(|diagnostic| {
            diagnostic.code == DiagnosticCode::InvalidShape
                && diagnostic.message.contains("scalar value")
        })
        .expect("known field has the wrong shape");
    let source = diagnostic
        .provenance
        .as_ref()
        .expect("IR diagnostic source");
    assert_eq!(source.source_file.as_deref(), Some("events.json"));
    assert!(
        source
            .source_pointer
            .as_ref()
            .is_some_and(|pointer| pointer.contains("is_triggered_only"))
    );
    assert!(
        !values
            .iter()
            .any(|diagnostic| diagnostic.code.is_unknown_name())
    );
}

#[test]
fn ir_pattern_cardinality_counts_each_instance_key() {
    let mut ir = (*game::eu4::first_party_ir().unwrap()).clone();
    let schema = ir.schema_by_name("mission_series_body").unwrap();
    let field = ir
        .lookup(schema, "one", rules::ir::Shape::Block)
        .find(|id| {
            matches!(
                ir.matcher(ir.field(*id).key),
                rules::ir::Matcher::Def { .. }
            )
        })
        .unwrap();
    ir.fields[field.index()].card.max = Some(1);
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(catalog, ir.game.profile.clone(), Arc::new(ir));
    let id = open(
        &mut host,
        "missions/unique.txt",
        "series = { one = { } two = { } }",
    );
    assert!(
        !diagnostics(&host.snapshot(), &id)
            .iter()
            .any(
                |diagnostic| diagnostic.code == DiagnosticCode::DuplicateField
                    && diagnostic.message.contains("may occur")
            )
    );
    let id = open(
        &mut host,
        "missions/duplicate.txt",
        "series = { one = { } one = { } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(
                |diagnostic| diagnostic.code == DiagnosticCode::DuplicateField
                    && diagnostic.message.contains("`one` may occur")
            )
    );
}

#[test]
fn ir_control_chains_and_value_branches_follow_field_declarations() {
    let mut host = host();
    let source = "country_event = { id = phase4.1 option = { name = phase4.title } immediate = { if = { limit = { always = yes } add_prestige = 1 } else_if = { limit = { always = no } add_prestige = 2 } else = { add_prestige = 3 } trigger_switch = { on_trigger = always yes = { add_prestige = 1 } no = { add_prestige = 2 } } random_list = { 10 = { add_prestige = 1 } 20 = { add_prestige = 2 } } } }";
    let id = open(&mut host, "events/control.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        !values
            .iter()
            .any(|diagnostic| diagnostic.code.is_value_issue()
                || diagnostic.code.is_unknown_name()
                || matches!(
                    diagnostic.code,
                    DiagnosticCode::OrphanElse | DiagnosticCode::InvalidCombination
                )),
        "{values:#?}"
    );
    let source = "country_event = { id = phase4.2 immediate = { trigger_switch = { on_trigger = always maybe = { add_prestige = 1 } no = { add_prestige = 2 } } } }";
    let id = open(&mut host, "events/invalid-switch.txt", source);
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::InvalidValue
                && diagnostic.range.start() == source.find("maybe").unwrap() as u32)
    );
}

#[test]
fn ir_switch_selectors_follow_schema_ids_after_schema_renaming() {
    let mut ir = (*game::eu4::first_party_ir().unwrap()).clone();
    let selector = ir.schema_by_name("trigger").unwrap();
    ir.schemas[selector.index()].name = ir.strings.intern_folded("predicate_vocabulary");
    let ir = rules::ir::RulesIr::from_baked(&serde_json::to_vec(&ir).unwrap()).unwrap();
    assert!(ir.schema_by_name("trigger").is_none());
    assert_eq!(ir.schema_by_name("predicate_vocabulary"), Some(selector));
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(catalog, ir.game.profile.clone(), Arc::new(ir));
    let source = "country_event = { id = phase5.selector immediate = { trigger_switch = { on_trigger = always yes = { add_prestige = 1 } maybe = { add_prestige = 2 } } } }";
    let id = open(&mut host, "events/selector.txt", source);
    let values = diagnostics(&host.snapshot(), &id);
    let invalid = values
        .iter()
        .filter(|d| d.code == DiagnosticCode::InvalidValue)
        .collect::<Vec<_>>();
    assert_eq!(invalid.len(), 1, "{values:#?}");
    assert_eq!(
        invalid[0].range.start(),
        source.find("maybe").unwrap() as u32
    );
}

#[test]
fn ir_block_forms_preserve_estate_loyalty_alternatives() {
    let mut host = host();
    for (index, source) in [
        "loyalty = 30",
        "higher_than_influence = yes",
        "higher_than_influence = no",
        "loyalty = 30 higher_than_influence = NO less_than = yes",
        "higher_than_influence = no loyalty = 30",
    ]
    .into_iter()
    .enumerate()
    {
        let id = open(
            &mut host,
            &format!("common/scripted_triggers/estate-valid-{index}.txt"),
            &format!("test = {{ estate_loyalty = {{ estate = all {source} }} }}"),
        );
        assert!(
            !diagnostics(&host.snapshot(), &id)
                .iter()
                .any(|diagnostic| diagnostic.code.is_unknown_name()
                    || diagnostic.code.is_field_count_issue()
                    || diagnostic.code == DiagnosticCode::InvalidBoolean),
            "valid form rejected: {source}"
        );
    }
    for (index, selector) in [
        "maybe",
        "$MODE$",
        "yes higher_than_influence = no",
        "yes higher_than_influence = maybe",
        "yes higher_than_influence = $MODE$",
    ]
    .into_iter()
    .enumerate()
    {
        let id = open(
            &mut host,
            &format!("common/scripted_triggers/estate-unknown-{index}.txt"),
            &format!(
                "test = {{ estate_loyalty = {{ estate = all loyalty = 30 higher_than_influence = {selector} }} }}"
            ),
        );
        let issues = diagnostics(&host.snapshot(), &id);
        assert!(
            !issues.iter().any(|d| d.message.contains("forms")),
            "{selector}: {issues:#?}"
        );
        if index == 0 {
            assert!(
                issues
                    .iter()
                    .any(|d| d.code == DiagnosticCode::InvalidBoolean),
                "{issues:#?}"
            );
        }
        if index >= 2 {
            assert!(
                issues
                    .iter()
                    .any(|d| d.code == DiagnosticCode::DuplicateField
                        && d.message.contains("at most")),
                "{issues:#?}"
            );
        }
    }
    for (index, source) in [
        "",
        "loyalty = 30 higher_than_influence = yes",
        "higher_than_influence = yes loyalty = 30",
        "higher_than_influence = no loyalty = 30 higher_than_influence = yes",
    ]
    .into_iter()
    .enumerate()
    {
        let id = open(
            &mut host,
            &format!("common/scripted_triggers/estate-invalid-{index}.txt"),
            &format!("test = {{ estate_loyalty = {{ estate = all {source} }} }}"),
        );
        assert!(
            diagnostics(&host.snapshot(), &id)
                .iter()
                .any(
                    |diagnostic| diagnostic.code == DiagnosticCode::InvalidCombination
                        && diagnostic.message.contains("forms")
                ),
            "invalid form accepted: {source}"
        );
    }
    let id = open(
        &mut host,
        "common/scripted_triggers/estate.txt",
        "test = { estate_loyalty = { loyalty = 30 } }",
    );
    assert!(
        diagnostics(&host.snapshot(), &id)
            .iter()
            .any(
                |diagnostic| diagnostic.code == DiagnosticCode::MissingRequiredField
                    && diagnostic.message.contains("`estate`")
            ),
        "unconditional required field was weakened"
    );
}

fn overload_host() -> AnalysisHost {
    super::support::fixture_host(serde_json::json!({
        "traits":{"Template":{}},"types":{"fixture_template":{"impl":{"Template":{"body":"effect"}},"resolution":"replace"},"flag_a":{},"flag_b":{}},
        "schemas":{
            "fixture_root":{"fields":{"__templates":{"body":"definitions","card":"0..*"}}},
            "definitions":{"patterns":[{"key":"def<fixture_template>","body":"effect","card":"0..*"}]},
            "arguments":{"patterns":[{"key":"scalar","value":"scalar","card":"0..*"}]},
            "effect":{"fields":{"pick":[
                {"body":"country_variant","card":"0..*","scope":{"in":["country"],"push":"country"}},
                {"body":"province_variant","card":"0..*","scope":{"in":["country"],"push":"province"}}
            ]},"patterns":[{"key":"ref<fixture_template>","body":"arguments","card":"0..*"}]},
            "country_variant":{"fields":{"a":{"value":"bool","card":"1","scope":{"in":["country"]}},"flag":{"value":"def<flag_a>","card":"0..1"}}},
            "province_variant":{"fields":{"b":{"value":"bool","card":"1","scope":{"in":["province"]}},"flag":{"value":"def<flag_b>","card":"0..1"}}}
        }
    }))
}

fn script_items_host() -> AnalysisHost {
    super::support::fixture_host(serde_json::json!({
        "traits":{"Template":{}},"types":{"fixture_template":{"impl":{"Template":{"body":"effect"}},"resolution":"replace"}},
        "schemas":{"fixture_root":{"fields":{"__templates":{"body":"definitions","card":"0..*"},"__calls":{"body":"effect","card":"0..*"}}},
            "definitions":{"patterns":[{"key":"def<fixture_template>","body":"effect","card":"0..*"}]},"arguments":{"patterns":[{"key":"scalar","value":"scalar","card":"0..*"}]},
            "effect":{"fields":{"numbers":{"list":"float","card":"0..*"}},"patterns":[{"key":"ref<fixture_template>","body":"arguments","card":"0..*"}]}}
    }))
}

#[test]
fn unfinished_fact_discovery_does_not_turn_a_negative_key_lookup_into_an_error() {
    let mut host = super::support::fixture_host(serde_json::json!({
        "types":{"node":{}},
        "schemas":{
            "fixture_root":{"fields":{"seed":{"value":"def<node>","card":"0..*"},"strict":{"body":"strict","card":"0..*"},"independent":{"value":"bool","card":"0..*"}},
                "patterns":[{"key":"ref<node>","body":"known","card":"0..*"},{"key":"scalar","body":"missing","card":"0..*"}]},
            "known":{"fields":{"write":{"value":"scalar","card":"1"}}},
            "missing":{"fields":{"write":{"value":"def<node>","card":"1"}}},
            "strict":{"patterns":[{"key":"ref<node>","body":"known","card":"0..*"}]}
        }
    }));
    let text = "seed = stable toggle = { write = toggle } strict = { pending_key = { write = valid } } independent = wrong";
    let id = open(&mut host, "events/pending-facts.txt", text);
    assert!(
        !host
            .snapshot()
            .document(&id)
            .unwrap()
            .fact_coverage
            .is_known()
    );
    let values = diagnostics(&host.snapshot(), &id);
    assert!(
        values
            .iter()
            .any(|item| item.code == DiagnosticCode::AnalysisIncomplete),
        "{values:?}"
    );
    assert!(
        !values
            .iter()
            .any(|item| item.code.is_unknown_name() && item.message.contains("pending_key")),
        "a miss in unfinished facts is unknown: {values:?}"
    );
    assert!(
        values
            .iter()
            .any(|item| item.code == DiagnosticCode::InvalidBoolean
                && item.message.contains("independent")),
        "independent rejection must survive: {values:?}"
    );
}

mod templates;

mod arguments;

mod scopes;

mod localisation;

mod previews;

mod events;

mod symbols;

#[test]
fn ir_localisation_value_completion_reads_overlay_keys() {
    let mut host = host();
    open(
        &mut host,
        "localisation/options_l_english.yml",
        "l_english:\n phase5_option:0 \"Option\"\n phase5_other:0 \"Other\"\n",
    );
    let source = "country_event = { id = phase5.loc option = { name = phase5_op } }";
    let id = open(&mut host, "events/localisation-completion.txt", source);
    let position = source.find("phase5_op").unwrap() as u32 + "phase5_op".len() as u32;
    let result = complete(&host.snapshot(), &id, position);
    assert!(
        result
            .items
            .iter()
            .any(|item| item.label == "phase5_option"),
        "{:?}",
        result.items
    );
    assert!(!result.items.iter().any(|item| item.label == "phase5_other"));
}

#[test]
fn ir_completion_keeps_case_collisions_with_different_value_shapes() {
    let mut host = host();
    open(
        &mut host,
        "common/country_tags/collision.txt",
        "TEA = \"countries/Tea.txt\"",
    );
    open(&mut host, "common/tradegoods/collision.txt", "tea = { }");
    let source = "country_event = { id = phase5.collision trigger = { } }";
    let id = open(&mut host, "events/collision.txt", source);
    let items = complete(
        &host.snapshot(),
        &id,
        source.find("trigger = {").unwrap() as u32 + "trigger = { ".len() as u32,
    )
    .items;
    let country = items
        .iter()
        .find(|item| item.label == "TEA")
        .expect("country scope");
    let good = items
        .iter()
        .find(|item| item.label == "tea")
        .expect("trade good trigger");
    assert!(country.insert_text.contains('{'), "{country:?}");
    assert!(!good.insert_text.contains('{'), "{good:?}");
}

#[test]
fn completion_edit_round_trips_nested_carriers_and_literal_quote_values() {
    let mut host = super::support::fixture_host(serde_json::json!({
        "traits":{"Template":{}},"types":{"fixture_template":{"impl":{"Template":{"body":"trigger"}},"resolution":"replace"}},
        "schemas":{"fixture_root":{"fields":{"__templates":{"body":"definitions","card":"0..*"}}},"definitions":{"patterns":[{"key":"def<fixture_template>","body":"trigger","card":"0..*"}]},
            "arguments":{"patterns":[{"key":"scalar","value":"scalar","card":"0..*"}]},"trigger":{"fields":{"message":{"value":"'a\"b'","card":"0..*"}},"patterns":[{"key":"ref<fixture_template>","body":"arguments","card":"0..*"}]}}
    }));
    open(
        &mut host,
        "definitions.txt",
        "__templates = { outer = { $BODY$ } inner = { $TEXT$ } }",
    );
    let payload = "message = ";
    let middle = format!(
        "inner = {{ TEXT = \"{}\" }}",
        parser::encode_quoted_script_text(payload)
    );
    let source = format!(
        "trigger = {{ outer = {{ BODY = \"{}\" }} }}",
        parser::encode_quoted_script_text(&middle)
    );
    let id = open(&mut host, "events/nested-carrier.txt", &source);
    let position = (source.find("message = ").unwrap() + "message = ".len()) as u32;
    let result = complete(&host.snapshot(), &id, position);
    let item = result
        .items
        .iter()
        .find(|item| item.label == "a\"b")
        .expect("literal quote candidate");
    let text = if item.is_snippet {
        crate::snippet_plain_text(&item.insert_text)
    } else {
        item.insert_text.clone()
    };
    let mut applied = source.clone();
    applied.replace_range(
        item.replacement_range.start() as usize..item.replacement_range.end() as usize,
        &text,
    );
    let patched = open(&mut host, "events/nested-carrier-applied.txt", &applied);
    let values = diagnostics(&host.snapshot(), &patched);
    assert!(
        !values.iter().any(|value| value.code.is_value_issue()
            || value.code.is_unknown_name()
            || value.code.matches("syntax.*")),
        "{applied}\n{values:?}"
    );
    assert_eq!(
        item.template_evidence.as_ref().unwrap().validation,
        hir::analysis::Validation::Valid
    );
}
