use super::projection::{
    projected_consumption_completion_goal, projected_consumption_completion_with_workers,
};
use super::*;
use engine::DocumentId;

#[test]
fn parallel_consumption_completion_preserves_order_proofs_and_coverage() {
    let mut host = engine::AnalysisHost::with_ir(
        game::eu4::runtime_rules().unwrap(),
        game::eu4::profile(),
        game::eu4::first_party_ir().unwrap(),
    );
    host.open_document(
            DocumentId::new("file:///parallel/common/scripted_effects/definitions.txt"),
            1,
            "cycle = { cycle = yes } embedded = { $BODY$ } both_scopes = { $BODY$ capital_scope = { $BODY$ } } prefix_shared = { set_variable = { which = counter value = 1 } while = { limit = { check_variable = { which = counter value = 1 } } $BODY$ subtract_variable = { which = counter value = 1 } } }".to_owned(),
            None,
        )
        .unwrap();
    for (index, call) in [
            "embedded = { BODY = \"@ \" }",
            "embedded = { BODY = \"add_@\" BODY = \"add_stability = 1\" }",
            "embedded = { BODY = \"add_stability = 1\" BODY = \"add_@\" }",
            "both_scopes = { BODY = \"add_@\" }",
            "prefix_shared = { BODY = \"random_owned_province = { limit = { religion = shiite } @ }\" }",
            "prefix_shared = { BODY = \"random_owned_province = { limit = { religion = shiite } @ = { type = religious_rebels size = 1 } }\" }",
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!("# 中文😀\r\ncountry_event = {{ immediate = {{ {call} }} }}");
            let position = source.find('@').unwrap() as u32;
            let id = DocumentId::new(format!("file:///parallel/events/{index}.txt"));
            host.open_document(id.clone(), 1, source.replace('@', ""), None)
                .unwrap();
            let snapshot = host.snapshot();
            let input = crate::support::input_for_document(&snapshot, &id).unwrap();
            let sequential = projected_consumption_completion_with_workers(
                &snapshot,
                &input,
                position,
                &CancellationToken::new(),
                1,
            )
            .unwrap();
            let parallel = projected_consumption_completion_with_workers(
                &snapshot,
                &input,
                position,
                &CancellationToken::new(),
                4,
            )
            .unwrap();
            if index == 2 {
                // The second binding is never projected into the definition.
                assert!(sequential.is_none() && parallel.is_none());
                continue;
            }
            let sequential = sequential.unwrap();
            let parallel = parallel.unwrap();
            if index == 0 {
                assert!(sequential.value.len() > 512);
                let projection = crate::ir::template::consumption_at(&snapshot, &input, position, &CancellationToken::new()).unwrap().unwrap();
                assert!(crate::ir::template::ConsumptionEditValidator::new(&snapshot, &input, &projection).has_render_plan());
            }
            let reference = crate::ir::template::with_full_template_rendering(|| {
                projected_consumption_completion_with_workers(&snapshot, &input, position, &CancellationToken::new(), 1)
            }).unwrap().unwrap();
            assert_eq!(sequential.value, reference.value, "full render candidate proofs: case {index}");
            assert_eq!(sequential.coverage, reference.coverage, "full render coverage: case {index}");
            let protocol=projected_consumption_completion_goal(&snapshot,&input,position,&CancellationToken::new(),4,true).unwrap().unwrap();
            assert_eq!(protocol.value,reference.value,"protocol item proofs: case {index}");
            assert_eq!(protocol.coverage.is_complete(),reference.coverage.is_complete(),"protocol incomplete flag: case {index}");
            assert_eq!(
                parallel.value, sequential.value,
                "candidate order and proofs: case {index}"
            );
            assert_eq!(
                parallel.coverage, sequential.coverage,
                "coverage: case {index}"
            );
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            assert!(
                projected_consumption_completion_with_workers(
                    &snapshot, &input, position, &cancelled, 4,
                )
                .is_err()
            );
        }
}

#[test]
fn matcher_kind_covers_ir_value_families() {
    assert_eq!(matcher_kind(&Matcher::Bool), CompletionKind::Value);
    assert_eq!(matcher_kind(&Matcher::Scope(None)), CompletionKind::Scope);
}
