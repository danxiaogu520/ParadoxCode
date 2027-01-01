//! Whole-file lowering with repeated local declarations and alternative rules.
use std::fmt::Write;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use hir::analysis::Validation;
use rules::ir::RulesIr;
use serde_json::json;

fn fixture() -> RulesIr {
    let source = serde_json::from_value(json!({
        "files":{"sample":{"path":"sample","root":"root"}},
        "types":{"entity":{"subtypes":{"special":{}}},"shared":{},"only_a":{},"only_b":{}},
        "schemas":{
            "root":{"fields":{
                "record":{"body":"record","card":"0..*","def":{"type":"entity.special","name":"field:id"}},
                "pick":[{"body":"variant_a","card":"0..*"},{"body":"variant_b","card":"0..*"}],
                "values":{"body":"values","card":"0..*"}
            }},
            "record":{"fields":{"id":{"value":"scalar","card":"1"}}},
            "variant_a":{"fields":{
                "a":{"value":"bool","card":"1"},
                "shared":{"value":"def<shared>","card":"0..*"},
                "exclusive":{"value":"def<only_a>","card":"0..*"}
            },"patterns":[{"key":"ref<entity.special>","value":"bool","card":"0..*"}]},
            "variant_b":{"fields":{
                "b":{"value":"bool","card":"1"},
                "shared":{"value":"def<shared>","card":"0..*"},
                "exclusive":{"value":"def<only_b>","card":"0..*"}
            },"patterns":[{"key":"ref<entity.special>","value":"bool","card":"0..*"}]},
            "values":{"items":"ref<entity>","fields":{"nested":{"body":"inner","card":"0..*"}}},
            "inner":{"items":"scalar"}
        }
    })).unwrap();
    rules::lower::lower(&[("sample.json".into(), source)], Default::default()).unwrap()
}

fn measure(ir: &RulesIr, label: &str, text: &str, count: usize) {
    let syntax = Arc::new(parser::parse(parser::FileFormat::Script, text));
    assert!(syntax.errors().is_empty());
    let rules = rules::RuleSet::from_ir_catalog(ir);
    let path = text::LogicalPath::parse("sample/test.txt").unwrap();
    let start = Instant::now();
    let file = hir::lower_shared_with_ir(black_box(syntax), &path, &rules, &ir.game.profile, ir);
    let elapsed = start.elapsed();
    let definitions = file.definitions();
    let references = file.references();
    let overloads = file.overload_facts();
    if label == "mixed" {
        assert!(definitions.is_empty());
        assert!(overloads.is_empty());
        assert_eq!(references.len(), count);
        for (i, r) in references.iter().enumerate() {
            assert_eq!(r.name, format!("e{i}"));
        }
    } else {
        assert_eq!(overloads.len(), count);
        for overload in overloads {
            assert_eq!(
                overload.validation,
                if label == "resolved" {
                    Validation::Valid
                } else {
                    Validation::Invalid
                }
            );
        }
        for (i, d) in definitions
            .iter()
            .filter(|d| d.kind.as_ref() == "shared")
            .enumerate()
        {
            assert_eq!(d.name, format!("s{i}"));
        }
        assert_eq!(
            definitions
                .iter()
                .filter(|d| d.kind.as_ref() == "shared")
                .count(),
            count
        );
        assert_eq!(
            definitions
                .iter()
                .filter(|d| d.kind.as_ref() == "entity")
                .count(),
            count
        );
        assert_eq!(
            definitions.len(),
            if label == "resolved" {
                3 * count
            } else {
                2 * count
            }
        );
        if label == "ambiguous" {
            assert_eq!(references.len(), count);
            for (i, r) in references.iter().enumerate() {
                assert_eq!(r.name, format!("e{i}"));
            }
        }
    }
    println!("{label}: {:.4} ms", elapsed.as_secs_f64() * 1000.0);
    println!(
        "{label} {} definitions {} references {} overloads",
        definitions.len(),
        references.len(),
        overloads.len()
    );
    if std::env::var_os("PDC_BENCH_CHECK_FRAGMENT").is_some() {
        struct Symbols;
        impl rules::ir::SymbolFacts for Symbols {
            fn type_member(&self, _: rules::ir::TypeId, _: &str) -> bool {
                true
            }
        }
        let pieces = if std::env::var_os("PDC_BENCH_FRAGMENT_PIECES").is_some() {
            let mut start = 0;
            text.split_inclusive('\n')
                .map(|line| {
                    let end = start + u32::try_from(line.len()).unwrap();
                    let range = text::TextRange::new(start, end).unwrap();
                    start = end;
                    hir::template_text::SourcePiece {
                        origin: ("test".into(), "sample".into()),
                        range,
                        definition_range: range,
                        script: true,
                        parameters: Default::default(),
                        binding_name: None,
                        binding_source: None,
                        from_literal_call: false,
                        hole: false,
                        uncertain_text: false,
                        structural_hole: false,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let rendered = hir::template_text::RenderedTemplate {
            pieces,
            text: text.to_owned(),
            ..Default::default()
        };
        let repeats =
            std::env::var("PDC_BENCH_FRAGMENT_REPEATS").map_or(1, |s| s.parse::<usize>().unwrap());
        assert!(repeats > 0);
        let mut checkpoints = 0usize;
        let mut check = || {
            hir::checking::check_fragment(ir, &file, &Symbols, &rendered, &mut || {
                checkpoints += 1;
                Ok::<_, std::convert::Infallible>(())
            })
            .unwrap()
        };
        let start = Instant::now();
        let checked = check();
        for _ in 1..repeats {
            black_box(check());
        }
        let elapsed = start.elapsed();
        println!("{label} check: {:.4} ms", elapsed.as_secs_f64() * 1000.0);
        println!(
            "{label} {} issues {checkpoints} checkpoints",
            checked.value.len()
        );
        assert!(checkpoints >= count * repeats);
        if label == "ambiguous" {
            assert_eq!(
                checked
                    .value
                    .iter()
                    .filter(|issue| matches!(
                        issue.explanation,
                        hir::checking::Explanation::NoOverload
                    ))
                    .count(),
                count
            );
        } else {
            assert!(
                checked.value.is_empty(),
                "{label}: {:?}",
                checked.value.first()
            );
        }
    }
}

/// Time only control-flow checks. Repeated paths can occur in different
/// physical containers, and a nested else may be owned by the enclosing if.
fn measure_branches(count: usize) {
    use hir::checking::{IssueKind, control_lints};
    let ir = game::eu4::first_party_ir().unwrap();
    let rules = rules::RuleSet::from_ir_catalog(&ir);
    let path = text::LogicalPath::parse("common/scripted_effects/control.txt").unwrap();
    let chain = format!(
        "if = {{ limit = {{ tag = FRA }} add_prestige = 1 }}\n{}else = {{ add_prestige = 3 }}",
        "else_if = { limit = { tag = ENG } add_prestige = 2 }\n".repeat(count)
    );
    for (label, body) in [
        ("chain", chain.as_str()),
        (
            "paired",
            "if = { limit = { tag = FRA } add_prestige = 1 } else_if = { limit = { tag = ENG } add_prestige = 2 } else = { add_prestige = 3 }",
        ),
        (
            "nested",
            "if = { limit = { tag = FRA } add_prestige = 1 else = { add_prestige = 2 } }",
        ),
        ("orphan", "add_prestige = 1 else = { add_prestige = 2 }"),
        (
            "switch",
            "trigger_switch = { on_trigger = always yes = { add_prestige = $ARG$ } no = { add_prestige = 1 } }",
        ),
    ] {
        let repeats = if label == "chain" { 1 } else { count };
        let source = format!("sample = {{\n{}\n}}", format!("{body}\n").repeat(repeats));
        let syntax = Arc::new(parser::parse(parser::FileFormat::Script, &source));
        assert!(syntax.errors().is_empty());
        let hir = hir::lower_shared_with_ir(syntax, &path, &rules, &ir.game.profile, &ir);
        let mut checkpoints = 0;
        let start = Instant::now();
        let issues = control_lints(&ir, &hir, &rules::ir::NoSymbolFacts, None, &mut || {
            checkpoints += 1;
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
        let elapsed = start.elapsed();
        let orphans = issues
            .iter()
            .filter(|issue| issue.kind == IssueKind::OrphanElse)
            .count();
        println!("{label}: {:.4} ms", elapsed.as_secs_f64() * 1000.0);
        println!(
            "{label} {} issues {orphans} orphans {checkpoints} checkpoints",
            issues.len()
        );
        assert_eq!(orphans, if label == "orphan" { count } else { 0 });
        assert_eq!(checkpoints, hir.properties().len());
        if label == "switch" {
            assert_eq!(hir.parameter_references().len(), count);
        }
    }
}

/// Compare retained editor analyses with the lighter index-only path.
/// Read a deterministic sample of existing scripts. Keep syntax construction,
/// input/output and result verification out of the measured lowering time.
fn measure_corpus(root: &std::path::Path, per_directory: usize) {
    let ir = game::eu4::first_party_ir().unwrap();
    let catalog = game::eu4::runtime_rules().unwrap();
    let mut inputs = Vec::new();
    for dir in [
        "events",
        "missions",
        "decisions",
        "common/scripted_effects",
        "common/scripted_triggers",
        "common/on_actions",
        "common/government_reforms",
        "common/ideas",
        "common/policies",
        "common/religions",
        "common/estates",
        "common/estate_privileges",
        "common/technologies",
        "common/buildings",
        "history/countries",
        "history/provinces",
    ] {
        let Ok(files) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        let mut paths = files
            .map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|ext| ext == "txt") && file.is_file())
            .collect::<Vec<_>>();
        paths.sort();
        for file in paths.into_iter().take(per_directory) {
            let name = file.strip_prefix(root).unwrap().to_str().unwrap();
            let path = text::LogicalPath::parse(name).unwrap();
            let bytes = std::fs::read(&file).unwrap();
            let (source, _) =
                vfs::DiskSourceEncoding::decode(&bytes, ir.game.profile.source_encoding)
                    .unwrap_or_else(|| panic!("cannot decode {}", file.display()));
            inputs.push((
                path,
                Arc::new(parser::parse(parser::FileFormat::Script, &source)),
            ));
        }
    }
    assert!(!inputs.is_empty(), "expected a game or mod script root");
    let bytes = inputs
        .iter()
        .map(|(_, syntax)| syntax.source().len())
        .sum::<usize>();
    println!("sample {} scripts {bytes} bytes", inputs.len());
    for index_only in [false, true] {
        let label = if index_only { "index" } else { "editor" };
        let start = Instant::now();
        let results = inputs
            .iter()
            .map(|(path, syntax)| {
                if index_only {
                    hir::lower_shared_for_index_with_ir(
                        syntax.clone(),
                        path,
                        &catalog,
                        &ir.game.profile,
                        &ir,
                        None,
                    )
                } else {
                    hir::lower_shared_with_ir(syntax.clone(), path, &catalog, &ir.game.profile, &ir)
                }
            })
            .collect::<Vec<_>>();
        let elapsed = start.elapsed();
        let mut properties = 0;
        let mut definitions = 0;
        let mut references = 0;
        let mut scopes = 0;
        for result in &results {
            properties += result.properties().len();
            definitions += result.definitions().len();
            references += result.references().len();
            scopes += result.scope_facts().len();
        }
        println!(
            "{label} {properties} properties {definitions} definitions {references} references {scopes} scopes"
        );
        println!("{label}: {:.4} ms", elapsed.as_secs_f64() * 1000.0);
        let start = Instant::now();
        drop(results);
        println!(
            "release {label}: {:.4} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
}

fn main() {
    if let Some(root) = std::env::var_os("PDC_BENCH_SCRIPT_ROOT") {
        let count = std::env::var("PDC_BENCH_SAMPLE").map_or(24, |s| s.parse().unwrap());
        return measure_corpus(std::path::Path::new(&root), count);
    }
    let count = std::env::var("PDC_BENCH_LOWERING")
        .map_or(if cfg!(debug_assertions) { 50 } else { 1000 }, |s| {
            s.parse::<usize>().expect("positive number of records")
        });
    assert!(count > 0);
    if std::env::var_os("PDC_BENCH_BRANCHES").is_some() {
        return measure_branches(count);
    }
    let ir = fixture();
    let mut resolved = String::new();
    let mut ambiguous = String::new();
    let mut mixed = String::from("values = {\n");
    for i in 0..count {
        writeln!(
            resolved,
            "record = {{ id = e{i} }} pick = {{ a = yes shared = s{i} exclusive = x{i} }}"
        )
        .unwrap();
        writeln!(
            ambiguous,
            "record = {{ id = e{i} }} pick = {{ e{i} = yes shared = s{i} exclusive = x{i} }}"
        )
        .unwrap();
        writeln!(mixed, "e{i} nested = {{ ignore{i} }}").unwrap();
    }
    mixed.push('}');
    measure(&ir, "resolved", &resolved, count);
    measure(&ir, "ambiguous", &ambiguous, count);
    measure(&ir, "mixed", &mixed, count);
}
