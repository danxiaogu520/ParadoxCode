use super::*;
use crate::diagnostics::{Finding, Reason, policy};
use crate::{DiagnosticTag, Location, RelatedLocation};
use DiagnosticCode as Code;

#[test]
fn same_range_distinct_operands_survive_and_repeated_proofs_merge_in_any_language() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let span = TextRange::new(4, 8).unwrap();
    let make = |name: &str, pos| {
        Finding::new(
            Code::UnresolvedReference,
            Severity::Error,
            span,
            Reason::Reference {
                kind: "mission".into(),
                name: name.into(),
                suggestion: None,
            },
        )
        .with_related(RelatedLocation {
            location: Location {
                file: None,
                path: None,
                document: None,
                range: TextRange::empty(pos),
            },
            message: Reason::Earlier { name: name.into() },
        })
    };
    let values = vec![
        make("one", 0),
        make("two", 1),
        make("one", 2).with_tag(DiagnosticTag::Unnecessary),
        make("one", 0),
    ];
    for lang in [text::UiLanguage::English, text::UiLanguage::Chinese] {
        host.set_ui_language(lang);
        let snapshot = host.snapshot();
        let result = policy::decide(snapshot.ir(), None, values.clone());
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].related.len(), 2);
        assert_eq!(result[0].tags, [DiagnosticTag::Unnecessary]);
        assert_eq!(result[1].related.len(), 1);
        assert!(
            result[0]
                .clone()
                .render(snapshot.ir(), lang)
                .message
                .contains("one")
        );
        assert!(
            result[1]
                .clone()
                .render(snapshot.ir(), lang)
                .message
                .contains("two")
        );
    }
}

#[test]
fn an_invalid_link_only_blocks_dependent_scope_proofs() {
    let source = "province_event = { id = x.1 hidden = yes immediate = { overlord = { add_prestige = 1 add_adm_power = 1.5 } add_prestige = 2 } }";
    let (host, id) = snapshot(source);
    let ds = diagnostics(&host.snapshot(), &id);
    let link = ds.iter().find(|d| d.code == Code::InvalidContext).unwrap();
    assert!(link.message.contains("`province`"), "{link:?}");
    assert_eq!(link.expected.as_deref(), Some("`country`"));
    assert!(link.related.iter().any(|r| r.location.range.start() == 0));
    let scope = ds
        .iter()
        .filter(|d| d.code == Code::InvalidContext)
        .map(|d| d.range.start() as usize)
        .collect::<Vec<_>>();
    assert_eq!(
        scope,
        [
            source.find("overlord").unwrap(),
            source.rfind("add_prestige").unwrap()
        ],
        "{ds:?}"
    );
    assert!(
        ds.iter()
            .any(|d| d.range.start() as usize == source.find("1.5").unwrap()
                && d.code.matches("value.*")),
        "{ds:?}"
    );
}

#[test]
fn forwarding_paths_are_bound_to_the_actual_caller_and_source_token() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let mut open = |path: &str, source: &str| {
        let id = DocumentId::new(format!("file:///tmp/{path}"));
        host.open_document(id.clone(), 1, source.into(), None)
            .unwrap();
        id
    };
    let award = "award = { add_adm_power = $N$ }";
    let target = open("common/scripted_effects/award.txt", award);
    let relay = "relay = { award = { N = $Q$ } }";
    let middle = open("common/scripted_effects/relay.txt", relay);
    let first = open(
        "common/scripted_effects/first.txt",
        "first_call = { relay = { Q = $P$ } }",
    );
    let second = open(
        "common/scripted_effects/second.txt",
        "second_call = { relay = { Q = $P$ } }",
    );
    let source = "country_event = { id = 1 hidden = yes immediate = { first_call = { P = 2.5 } second_call = { P = 2.5 } } }";
    let id = open("events/chain.txt", source);
    let snapshot = host.snapshot();
    for _ in 0..2 {
        let ds = diagnostics(&snapshot, &id);
        assert_eq!(ds.len(), 2, "{ds:?}");
        for (d, root) in ds.iter().zip([&first, &second]) {
            assert_eq!(d.code, Code::InvalidArgument, "{ds:?}");
            assert_eq!(d.related.len(), 3, "{ds:?}");
            assert_eq!(
                &source[d.range.start() as usize..d.range.end() as usize],
                "2.5"
            );
            for (site, (doc, token)) in
                d.related
                    .iter()
                    .zip([(root, "relay"), (&middle, "award"), (&target, "$N$")])
            {
                let loc = &site.location;
                assert_eq!(loc.document.as_ref(), Some(doc), "{d:?}");
                let text = snapshot.document(doc).unwrap().text();
                assert_eq!(
                    &text[loc.range.start() as usize..loc.range.end() as usize],
                    token
                );
            }
        }
    }
}

#[test]
fn an_incomplete_predicate_cannot_prove_emptiness_or_a_constant_guard() {
    let source = concat!(
        "province_event = { id = x.2 hidden = yes ",
        "trigger = { NOT = { is_core ROOT } OR = { is_core ROOT always = yes } } ",
        "immediate = { if = { limit = { NOT = { is_core ROOT } } add_base_tax = 2 } } }"
    );
    let (host, id) = snapshot(source);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(
        ds.iter()
            .filter(|d| d.code == Code::MissingAssignment)
            .count(),
        3,
        "{ds:?}"
    );
    assert!(!ds.iter().any(|d| d.code.matches("flow.*")), "{ds:?}");

    let source = "province_event = { id = x.3 hidden = yes trigger = { NOT = { # comment\n } OR = { is_core = ROOT } } }";
    let (host, id) = snapshot(source);
    let ds = diagnostics(&host.snapshot(), &id);
    assert_eq!(
        ds.iter()
            .filter(|d| d.code == Code::LogicalContainer)
            .count(),
        2,
        "{ds:?}"
    );
}

#[test]
fn unexpanded_template_inputs_are_not_empty_or_always_true() {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    let id = DocumentId::new("file:///tmp/common/scripted_effects/guards.txt");
    let source = concat!(
        "bonuses = { ",
        "if = { limit = { $first_limit$ $second_limit$ } add_prestige = 1 } ",
        "if = { limit = { [[optional] $optional$ ] } add_prestige = 2 } ",
        "tooltip = { $effect$ } } ",
        "actually_empty = { if = { limit = { } add_prestige = 1 } }",
    );
    host.open_document(id.clone(), 1, source.into(), None)
        .unwrap();
    let ds = diagnostics(&host.snapshot(), &id);
    let control = ds
        .iter()
        .filter(|d| d.code.matches("flow.*"))
        .collect::<Vec<_>>();
    assert_eq!(control.len(), 2, "{ds:?}");
    assert!(
        control
            .iter()
            .all(|d| d.range.start() as usize > source.find("actually_empty").unwrap()),
        "{ds:?}"
    );
    assert!(control.iter().any(|d| d.code == Code::EmptyBlock));
    assert!(control.iter().any(|d| d.code == Code::ConstantCondition));
}
