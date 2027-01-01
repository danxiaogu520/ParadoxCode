use super::*;
use rules::ir::{SymbolFacts, TypeId};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

struct Facts {
    templates: BTreeMap<String, Arc<Template>>,
    reads: RefCell<BTreeSet<(TypeId, String)>>,
    members: Cell<usize>,
    shared: Option<Arc<rules::template::TemplateMemo>>,
}
impl SymbolFacts for Facts {
    fn shared_template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        self.shared.clone()
    }
    fn type_member(&self, ty: TypeId, name: &str) -> bool {
        self.members.set(self.members.get() + 1);
        self.reads
            .borrow_mut()
            .insert((ty, name.to_ascii_lowercase()));
        self.templates.contains_key(name) || name == "AAA"
    }
    fn template(&self, ty: TypeId, name: &str) -> Option<Arc<Template>> {
        self.reads
            .borrow_mut()
            .insert((ty, name.to_ascii_lowercase()));
        self.templates.get(name).cloned()
    }
}

fn fixture() -> (rules::ir::RulesIr, Facts) {
    fixture_source(
        "leaf = { hit = $P$ hit = absent } outer = { leaf = { P = AAA } leaf = { P = AAA } leaf = { P = BBB } leaf = { } leaf = { } }",
    )
}

fn fixture_source(source: &str) -> (rules::ir::RulesIr, Facts) {
    let ir = rules::lower::lower(&[("frames.json".into(), serde_json::from_value(serde_json::json!({
            "files":{"test":{"path":"test","root":"definitions"}},
            "traits":{"Template":{}},
            "types":{"helper":{"impl":{"Template":{"body":"body"}}},"country":{}},
            "schemas":{
                "definitions":{"patterns":[{"key":"def<helper>","body":"body","card":"0..*"}]},
                "body":{"fields":{"hit":{"value":"ref<country>","card":"0..*"},"nested":{"body":"body","card":"0..*"}},
                    "patterns":[{"key":"ref<helper>","body":"body","card":"0..*"}]}
            }
        })).unwrap())], Default::default()).unwrap();
    let hir = crate::lower_shared_with_ir(
        Arc::new(parser::parse(parser::FileFormat::Script, source)),
        &text::LogicalPath::parse("test/frames.txt").unwrap(),
        &rules::RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let templates = hir
        .dynamic_templates()
        .iter()
        .map(|t| (t.name.clone(), Arc::new(t.clone())))
        .collect();
    (
        ir,
        Facts {
            templates,
            reads: Default::default(),
            members: Default::default(),
            shared: None,
        },
    )
}

fn expand(ir: &rules::ir::RulesIr, facts: &Facts, bytes: usize, memo: usize) -> RenderedTemplate {
    render_expanded_impl::<std::convert::Infallible>(
        ir,
        facts,
        facts.templates["outer"].clone(),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        ir.schema_by_name("body").unwrap(),
        crate::ScopeState::initial(crate::ScopeValue::Unknown),
        bytes,
        memo,
        false,
        &mut || Ok(()),
    )
    .unwrap()
}

#[test]
fn only_complete_unconditional_literals_can_share_a_body() {
    let pad = "x".repeat(180);
    let (ir, facts) = fixture_source(&format!(
        "leaf = {{
                nested = {{ hit = absent #{pad}\n }}
                nested = {{ hit = $P$ #{pad}\n }}
                nested = {{ [[FLAG] hit = AAA ] #{pad}\n }}
             }}
             outer = {{ leaf = {{ P = AAA FLAG = yes }} leaf = {{ P = BBB }} }}"
    ));
    let full = expand(&ir, &facts, 4096, 0);
    let compact = render_expanded_impl::<std::convert::Infallible>(
        &ir,
        &facts,
        facts.templates["outer"].clone(),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        ir.schema_by_name("body").unwrap(),
        crate::ScopeState::initial(crate::ScopeValue::Unknown),
        4096,
        0,
        true,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(compact.shared_bodies.len(), 1, "{:?}", compact.text);
    let (range, original) = compact.shared_bodies.first_key_value().unwrap();
    let mut restored = compact.text.clone();
    let body = &compact.text[original.start() as usize..original.end() as usize];
    assert!(body.contains("absent"), "{body}");
    restored.replace_range(range.start() as usize..range.end() as usize, body);
    assert_eq!(restored, full.text);
    assert_eq!(compact.text.matches("hit = AAA").count(), 2);
    assert_eq!(compact.text.matches("hit = BBB").count(), 1);
    assert_eq!(full.coverage, compact.coverage);
    let mut hir = crate::lower_ir_schema_with_holes(
        Arc::new(parser::parse(parser::FileFormat::Script, &compact.text)),
        &ir,
        ir.schema_by_name("body").unwrap(),
        Default::default(),
        crate::ScopeState::initial(crate::ScopeValue::Unknown),
        &facts,
        &[],
    );
    let matches = |hir: &crate::HirFile| {
        crate::checking::shared_bodies_match(&ir, hir, &compact.shared_bodies, &mut || {
            Ok::<(), ()>(())
        })
        .unwrap()
    };
    assert!(matches(&hir));
    assert!(
        crate::checking::shared_bodies_match(&ir, &hir, &compact.shared_bodies, &mut || Err(()),)
            .is_err()
    );
    // Final lowering can select a different scope from frame dispatch.
    let context = std::sync::Arc::make_mut(&mut hir.facts)
        .schema_facts
        .iter_mut()
        .find(|c| c.range == *range)
        .unwrap();
    context.state.current = vec![crate::ScopeValue::known_single("province")];
    assert!(!matches(&hir));
}

#[test]
fn oversized_dynamic_blocks_keep_the_prefix_diagnostic_and_frontier() {
    let (ir, facts) = fixture_source(&format!(
        "leaf = {{ nested = {{ hit = $P$ #{}\n }} }}
             outer = {{ hit = absent {} }}",
        "x".repeat(18_000),
        "leaf = { P = AAA } ".repeat(60),
    ));
    let instance = crate::template_instance::instantiate::<std::convert::Infallible>(
        &ir,
        &facts,
        facts.templates["outer"].clone(),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        ir.schema_by_name("body").unwrap(),
        crate::ScopeState::initial(crate::ScopeValue::Unknown),
        &[],
        crate::template_instance::InstanceGoal::Validation,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(instance.rendered.shared_bodies.is_empty());
    assert!(instance.coverage.limits.contains(&AnalysisLimit::TextBytes));
    assert!(!instance.rendered.frontiers.is_empty());
    assert!(
        instance
            .evidence
            .iter()
            .any(|e| matches!(&e.explanation,crate::checking::Explanation::Value {value:Some(value),..} if value=="absent")),
        "{:?}",
        instance.evidence
    );
}

#[test]
fn shared_dispatch_frames_revalidate_negative_members_and_replay_all_reads() {
    let (ir, mut facts) = fixture();
    let cold = expand(&ir, &facts, 4096, 0);
    let reads = facts.reads.take();
    facts.shared = Some(Arc::new(rules::template::TemplateMemo::with_max_bytes(
        64 * 1024 * 1024,
    )));
    for _ in 0..2 {
        let actual = expand(&ir, &facts, 4096, 0);
        assert_eq!(format!("{cold:?}"), format!("{actual:?}"));
        assert_eq!(reads, facts.reads.take());
    }
    let absent = facts.templates["leaf"].clone();
    facts.templates.insert("absent".into(), absent);
    let shared = expand(&ir, &facts, 4096, 0);
    let shared_reads = facts.reads.take();
    facts.shared = None;
    let fresh = expand(&ir, &facts, 4096, 0);
    assert_eq!(format!("{fresh:?}"), format!("{shared:?}"));
    assert_eq!(shared_reads, facts.reads.take());
}

#[test]
fn reuse_preserves_bindings_holes_source_maps_and_positive_and_negative_reads() {
    let (ir, facts) = fixture();
    let plain = expand(&ir, &facts, 4096, 0);
    let plain_reads = facts.reads.take();
    let plain_members = facts.members.replace(0);
    let reused = expand(&ir, &facts, 4096, 16 * 1024 * 1024);
    assert_eq!(format!("{plain:?}"), format!("{reused:?}"));
    assert_eq!(plain_reads, facts.reads.take());
    assert!(
        facts.members.get() < plain_members,
        "fixture must exercise reuse"
    );
    assert!(reused.text.contains("hit = AAA"));
    assert!(reused.text.contains("hit = BBB"));
    assert!(!reused.text.contains("__pdc_hole_"));
    assert!(reused.text.contains("hit =  hit = absent"));
    let country = ir.type_by_name("country").unwrap();
    assert!(plain_reads.contains(&(country, "aaa".into())));
    assert!(plain_reads.contains(&(country, "absent".into())));
}

#[test]
fn reuse_preserves_resource_frontiers_and_cancellation() {
    let (ir, facts) = fixture();
    let plain = expand(&ir, &facts, 96, 0);
    let reused = expand(&ir, &facts, 96, 16 * 1024 * 1024);
    assert_eq!(format!("{plain:?}"), format!("{reused:?}"));
    assert!(!reused.coverage.limits.is_empty());
    assert!(!reused.frontiers.is_empty());
    for memo in [0, 16 * 1024 * 1024] {
        let mut remaining = 6;
        let result = render_expanded_impl(
            &ir,
            &facts,
            facts.templates["outer"].clone(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            ir.schema_by_name("body").unwrap(),
            crate::ScopeState::initial(crate::ScopeValue::Unknown),
            4096,
            memo,
            false,
            &mut || {
                remaining -= 1;
                if remaining == 0 {
                    Err("cancelled")
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result.unwrap_err(), "cancelled");
    }
}

#[test]
fn reused_rendering_still_reapplies_partial_parse_frontiers() {
    let source = format!(
        "leaf = {{ {} hit = AAA {} }} outer = {{ leaf = {{ }} leaf = {{ }} }}",
        "nested = { ".repeat(140),
        "} ".repeat(140),
    );
    let (ir, facts) = fixture_source(&source);
    let plain = expand(&ir, &facts, 4096, 0);
    let reused = expand(&ir, &facts, 4096, 16 * 1024 * 1024);
    assert_eq!(format!("{plain:?}"), format!("{reused:?}"));
    assert!(
        reused
            .coverage
            .limits
            .contains(&parse_limit(parser::ScriptParseLimit::Depth))
    );
    assert!(!reused.frontiers.is_empty());
}
