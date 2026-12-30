use super::*;
use crate::ir::template::with_full_template_rendering;
use std::sync::Arc;
#[test]
fn encoded_preflight_matches_full_proofs_and_keeps_range_marker_and_budget_guards() {
    let mut host = engine::AnalysisHost::with_ir(
        game::eu4::runtime_rules().unwrap(),
        game::eu4::profile(),
        game::eu4::first_party_ir().unwrap(),
    );
    host.open_document(engine::DocumentId::new("file:///encoded/common/scripted_effects/wrappers.txt"), 1,
            "prefix_shared={set_variable={which=counter value=1} while={limit={check_variable={which=counter value=1}} $BODY$ subtract_variable={which=counter value=1}}}".into(), None).unwrap();
    let source = "# 中文😀\r\ncountry_event={immediate={prefix_shared={BODY=\"random_owned_province={limit={religion=shiite} @={type=religious_rebels size=1}}\"}}}";
    let position = source.find('@').unwrap() as u32;
    let id = engine::DocumentId::new("file:///encoded/events/sample.txt");
    host.open_document(id.clone(), 1, source.replace('@', ""), None)
        .unwrap();
    let snapshot = host.snapshot();
    let input = crate::support::input_for_document(&snapshot, &id).unwrap();
    let projection = consumption_at(&snapshot, &input, position, &CancellationToken::new())
        .unwrap()
        .unwrap();
    let point = &projection.positions[0];
    let item = |label: &str, snippet: &str| {
        let generated_range =
            crate::support::word_range(&projection.body.rendered.text, point.generated);
        let (range, text) = projection
            .edit(point, generated_range, snippet, true)
            .unwrap();
        crate::CompletionItem {
            label: label.into(),
            insert_text: text,
            replacement_range: range,
            is_snippet: true,
            kind: crate::CompletionKind::Key,
            detail: String::new(),
            documentation: None,
            sort_score: 0,
            deprecated: false,
            resolve_data: None,
            template_evidence: None,
        }
    };
    let mut validator = ConsumptionEditValidator::new(&snapshot, &input, &projection);
    assert!(validator.render_plan.is_some());
    let reference = |candidate: &crate::CompletionItem| {
        with_full_template_rendering(|| {
            ConsumptionEditValidator::new(&snapshot, &input, &projection)
                .validate(candidate, &mut Vec::new(), &CancellationToken::new())
                .unwrap()
        })
    };
    for label in ["add_base_tax", "add_base_manpower", "add_base_production"] {
        let candidate = item(label, &format!("{label} = {{\n\t$0\n}}"));
        let result = validator
            .validate_with_known_frontier(&candidate, &mut Vec::new(), &CancellationToken::new())
            .unwrap();
        assert_eq!(result.value, reference(&candidate).value, "{label}");
        assert_eq!(result.value, hir::analysis::Validation::Invalid);
    }
    let hits = validator.render_plan.as_ref().unwrap().encoded_hits();
    assert!(
        hits > 0,
        "the third identical carrier shape must skip decoding"
    );
    let mut changed = item("add_base_tax", "add_base_tax = $0");
    let result = validator
        .validate_with_known_frontier(&changed, &mut Vec::new(), &CancellationToken::new())
        .unwrap();
    assert_eq!(result.value, reference(&changed).value);
    assert_eq!(validator.render_plan.as_ref().unwrap().encoded_hits(), hits);
    changed = item("add_base_tax", "add_base_tax = {\n\t$0\n}");
    changed.replacement_range = text::TextRange::new(
        changed.replacement_range.start(),
        changed.replacement_range.end() + 1,
    )
    .unwrap();
    let result = validator
        .validate_with_known_frontier(&changed, &mut Vec::new(), &CancellationToken::new())
        .unwrap();
    assert_eq!(result.value, reference(&changed).value);
    assert_eq!(validator.render_plan.as_ref().unwrap().encoded_hits(), hits);
    let candidate = item("add_base_tax", "add_base_tax = {\n\t$0\n}");
    let prefix = validator
        .trial_prefixes
        .get(&candidate.replacement_range.start())
        .unwrap()
        .clone();
    let plan = validator.render_plan.as_mut().unwrap();
    let mut near_budget = input.clone();
    near_budget.source = Arc::from("x".repeat(parser::ScriptParseBudget::default().bytes));
    assert!(!plan.reject_encoded(
        &snapshot,
        &near_budget,
        &projection,
        &candidate,
        Some(&prefix)
    ));
    let label = format!("{prefix}_0");
    let collision = item(&label, &format!("{label} = {{\n\t$0\n}}"));
    assert!(!plan.reject_encoded(&snapshot, &input, &projection, &collision, Some(&prefix)));
}
