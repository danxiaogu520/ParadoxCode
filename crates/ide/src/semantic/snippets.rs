use super::*;
#[test]
fn plans_keep_case_and_survive_unrelated_edits_but_revalidate_definition_changes() {
    let mut host = engine::AnalysisHost::with_ir(
        game::eu4::runtime_rules().unwrap(),
        game::eu4::profile(),
        game::eu4::first_party_ir().unwrap(),
    );
    assert!(definition_snippet_if_present(&host.snapshot(), "scripted_effect", "Sample").is_none());
    let id = engine::DocumentId::new("file:///snippet-cache/common/scripted_effects/sample.txt");
    host.open_document(
        id.clone(),
        1,
        "Sample={ add_stability=$VALUE$ [[FLAG] add_prestige=$EXTRA$ ] }".into(),
        None,
    )
    .unwrap();
    let old = host.snapshot();
    prewarm_definition_snippet(&old, "scripted_effect", "Sample");
    assert!(definition_snippet_if_present(&old, "scripted_effect", "SaMpLe").is_none());
    assert_eq!(
        definition_snippet_if_present(&old, "scripted_effect", "Sample").unwrap(),
        "Sample = {\n\tVALUE = $0\n}"
    );
    let plan = definition_snippet_plan(&old, "scripted_effect", "Sample");
    let event = engine::DocumentId::new("file:///snippet-cache/events/other.txt");
    host.open_document(
        event.clone(),
        1,
        "country_event={id=other.1 immediate={add_stability=1}}".into(),
        None,
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        &plan,
        &definition_snippet_plan(&host.snapshot(), "scripted_effect", "Sample")
    ));
    host.apply_document_changes(
        &event,
        2,
        &[engine::TextChange {
            range: None,
            text: "country_event={id=other.1 immediate={add_stability=2}}".into(),
        }],
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        &plan,
        &definition_snippet_plan(&host.snapshot(), "scripted_effect", "Sample")
    ));
    host.apply_document_changes(
        &id,
        2,
        &[engine::TextChange {
            range: None,
            text: "Sample={ [[VALUE] add_stability=$VALUE$ ] }".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        definition_snippet_if_present(&host.snapshot(), "scripted_effect", "Sample").unwrap(),
        "Sample = {\n\t$0\n}"
    );
    assert_eq!(
        definition_snippet_if_present(&old, "scripted_effect", "Sample").unwrap(),
        "Sample = {\n\tVALUE = $0\n}"
    );
    host.close_document(&id).unwrap();
    assert!(definition_snippet_if_present(&host.snapshot(), "scripted_effect", "Sample").is_none());
}
