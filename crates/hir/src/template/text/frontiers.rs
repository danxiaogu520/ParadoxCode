use super::*;
#[test]
fn omitted_text_and_explicit_presence_are_distinct_from_an_editing_hole() {
    let ir = game::eu4::first_party_ir().unwrap();
    let source =
        "guarded = { log = \"a[[X]$VALUE$][[!X]none]z\" set_country_flag = pre_$SUFFIX$_post }";
    let hir = crate::lower_shared_with_ir(
        std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
        &text::LogicalPath::parse("common/scripted_effects/test.txt").unwrap(),
        &rules::RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let template = &hir.dynamic_templates()[0];
    let bindings = BTreeMap::from([
        ("X".to_owned(), "no".to_owned()),
        ("VALUE".to_owned(), "ok".to_owned()),
    ]);
    let present = bindings.keys().cloned().collect();
    let result = render(template, &bindings, &present, 4096);
    assert_eq!(
        result.text.trim(),
        "log = \"aokz\" set_country_flag = pre__post"
    );
    let result = render(template, &Default::default(), &Default::default(), 4096);
    assert_eq!(
        result.text.trim(),
        "log = \"anonez\" set_country_flag = pre__post"
    );
    assert!(result.pieces.iter().all(|piece| !piece.hole));
    let incomplete = render(template, &Default::default(), &present, 4096);
    assert!(incomplete.pieces.iter().any(|piece| piece.hole));
}

#[test]
fn substituted_names_are_rescanned_after_guard_selection_and_keep_definition_offsets() {
    let ir = game::eu4::first_party_ir().unwrap();
    let source = r#"guarded = { log = "界_$PRE[[FLAG]A]$_$PRE$_$PREA$" }"#;
    let hir = crate::lower_shared_with_ir(
        std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source)),
        &text::LogicalPath::parse("common/scripted_effects/select.txt").unwrap(),
        &rules::RuleSet::from_ir_catalog(&ir),
        &ir.game.profile,
        &ir,
    );
    let template = &hir.dynamic_templates()[0];
    for (flag, name, expected) in [(false, "PRE", "short"), (true, "PREA", "long")] {
        let mut args = BTreeMap::from([
            ("PRE".to_owned(), "short".to_owned()),
            ("PREA".to_owned(), "long".to_owned()),
        ]);
        if flag {
            args.insert("FLAG".into(), "no".into());
        }
        let result = render(template, &args, &args.keys().cloned().collect(), 4096);
        assert_eq!(
            result.text.trim(),
            format!("log = \"界_{expected}_short_long\"")
        );
        let piece = result
            .pieces
            .iter()
            .find(|p| p.binding_name.is_some())
            .unwrap();
        assert_eq!(piece.binding_name.as_deref(), Some(name));
        assert!(piece.parameters.contains("FLAG"));
        let r = piece.definition_range;
        assert_eq!(
            &source[r.start() as usize..r.end() as usize],
            "$PRE[[FLAG]A]$"
        );
    }
}

#[test]
fn byte_cutoff_is_not_a_user_syntax_error_and_keeps_a_known_rejection() {
    let ir = game::eu4::first_party_ir().unwrap();
    let catalog = rules::RuleSet::from_ir_catalog(&ir);
    let source = "bounded = { always = wrong AND = { always = yes } }";
    let parsed = std::sync::Arc::new(parser::parse(parser::FileFormat::Script, source));
    let definition = crate::lower_shared_with_ir(
        parsed,
        &text::LogicalPath::parse("common/scripted_triggers/frontier.txt").unwrap(),
        &catalog,
        &ir.game.profile,
        &ir,
    );
    let template = &definition.dynamic_templates()[0];
    let limit = " always = wrong AND = { ".len();
    let rendered = render(template, &Default::default(), &Default::default(), limit);
    assert!(rendered.coverage.limits.contains(&AnalysisLimit::TextBytes));
    let hir = crate::lower_ir_schema(
        std::sync::Arc::new(parser::parse(parser::FileFormat::Script, &rendered.text)),
        &ir,
        crate::template::template_body(&ir, ir.type_by_name("scripted_trigger").unwrap()).unwrap(),
        Default::default(),
        crate::ScopeState::initial(crate::ScopeValue::known_single("country")),
        &rules::ir::NoSymbolFacts,
    );
    assert!(
        !hir.syntax().errors().is_empty(),
        "fixture must leave an unterminated block"
    );
    let checked = crate::checking::check_fragment::<std::convert::Infallible>(
        &ir,
        &hir,
        &rules::ir::NoSymbolFacts,
        &rendered,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(
        checked
            .iter()
            .any(|item| item.kind == crate::checking::IssueKind::Value),
        "{:#?}",
        checked.value
    );
    assert!(
        !checked
            .iter()
            .any(|item| item.kind == crate::checking::IssueKind::Syntax),
        "{:#?}",
        checked.value
    );
    let full = render(template, &Default::default(), &Default::default(), 1024);
    assert!(full.frontiers.is_empty());
}

#[test]
fn source_map_queries_match_a_full_scan_including_adjacent_empty_pieces() {
    use text::TextRange;
    let mut rendered = RenderedTemplate::default();
    let mut start = 0;
    for (i, len) in [0, 2, 0, 0, 1, 3, 0, 1, 1, 0, 1, 4, 0]
        .into_iter()
        .enumerate()
    {
        let end = start + len;
        let range = TextRange::new(start, end).unwrap();
        rendered.pieces.push(SourcePiece {
            origin: Default::default(),
            range,
            definition_range: range,
            script: i % 3 == 0,
            parameters: if i % 4 == 1 {
                BTreeSet::new()
            } else {
                BTreeSet::from([format!("p{i}")])
            },
            binding_name: None,
            binding_source: None,
            from_literal_call: false,
            hole: i % 5 == 2,
            structural_hole: i == 9,
            uncertain_text: i % 4 == 3,
        });
        start = end;
    }
    rendered.text = "x".repeat(start as usize);
    for a in 0..=start {
        for b in a..=start {
            let query = TextRange::new(a, b).unwrap();
            let overlaps = |p: &SourcePiece| {
                (p.range.start() < b && a < p.range.end())
                    || a == b && p.range.start() <= a && a <= p.range.end()
            };
            let expected: BTreeSet<_> = rendered
                .pieces
                .iter()
                .filter(|p| overlaps(p))
                .flat_map(|p| p.parameters.iter().cloned())
                .collect();
            assert_eq!(rendered.dependencies(query), expected);
            assert_eq!(rendered.has_dependencies(query), !expected.is_empty());
            assert_eq!(
                rendered.has_hole(query),
                rendered.pieces.iter().any(|p| p.hole && overlaps(p))
            );
            assert_eq!(
                rendered.has_uncertain_text(query),
                rendered
                    .pieces
                    .iter()
                    .any(|p| p.uncertain_text && p.range.start() < b && a < p.range.end())
            );
            assert_eq!(
                rendered.has_unresolved_structure(query),
                rendered
                    .pieces
                    .iter()
                    .any(|p| p.range.start() <= b
                        && (p.structural_hole || p.uncertain_text && p.script))
            );
            let mut slice = RenderedTemplate::default();
            assert!(append_slice(&mut slice, &rendered, query, usize::MAX));
            let expected = rendered
                .pieces
                .iter()
                .filter(|p| {
                    p.range.start() < b && a < p.range.end()
                        || p.range.is_empty() && a <= p.range.start() && p.range.end() <= b
                })
                .map(|p| p.parameters.clone())
                .collect::<Vec<_>>();
            assert_eq!(
                slice
                    .pieces
                    .into_iter()
                    .map(|p| p.parameters)
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    // A complete validation pass computes this boundary once. Compare it to
    // the public per-span result, including a frontier at the query end.
    for (structural, uncertain_script) in [(true, true), (true, false), (false, false)] {
        rendered.pieces[9].structural_hole = structural;
        for piece in &mut rendered.pieces {
            if piece.uncertain_text {
                piece.script = uncertain_script;
            }
        }
        for frontiers in [vec![], vec![start, 4, 7], vec![0]] {
            rendered.frontiers = frontiers;
            let frontier = rendered.structural_frontier();
            for end in 0..=start {
                assert_eq!(
                    frontier.is_some_and(|offset| offset <= end),
                    rendered.has_unresolved_structure(TextRange::empty(end))
                );
            }
        }
    }
}
