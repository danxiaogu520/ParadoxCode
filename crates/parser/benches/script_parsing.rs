//! Measure the ordinary and bounded parsers on the same complete documents.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use parser::{FileFormat, ScriptParseBudget, parse_script_bounded, parse_shared};

fn run(label: &str, record: &str, count: usize) {
    let source: Arc<str> = record.repeat(count).into();
    let start = Instant::now();
    let file = black_box(parse_shared(FileFormat::Script, Arc::clone(&source)));
    println!(
        "{label} parse: {:.3} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    let budget = ScriptParseBudget {
        bytes: source.len(),
        nodes: usize::MAX,
        depth: 128,
    };
    let mut checks = 0usize;
    let start = Instant::now();
    let bounded = black_box(
        parse_script_bounded(&source, budget, &mut || {
            checks += 1;
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap()
        .unwrap(),
    );
    println!(
        "{label} bounded: {:.3} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    assert!(file == bounded, "{label}: mismatched parses");
    assert!(file.errors().is_empty());
    assert!(file.is_valid_for(FileFormat::Script, &source));
    println!(
        "{label} {} bytes {} tokens {checks} checks",
        source.len(),
        file.tokens().len()
    );
}

fn measure_edits(entries: usize) {
    let half =
        "country_event = { id = test.1 immediate = { add_prestige = 1 } }\r\n".repeat(entries / 2);
    let source = format!("{half}item = {{ key = \"old\" other = yes }}\r\n{half}");
    let initial = parse_shared(FileFormat::Script, Arc::from(source.as_str()));
    assert!(initial.errors().is_empty());
    for (label, new, reuse) in [
        ("identifier", source.replace("other", "other_key"), true),
        (
            "bare value",
            source.replace("other = yes", "other = hello"),
            true,
        ),
        ("whitespace", source.replace(" other", "  other"), false),
        ("quoted", source.replace("old", "新值🚀\\\""), true),
        ("equal", source.replace("old", "now"), true),
        ("unchanged", source.clone(), true),
    ] {
        let new: Arc<str> = new.into();
        let candidate = parser::prepare_script_token_edit(&initial, Arc::clone(&new));
        assert_eq!(candidate.is_some(), reuse);
        if let Some(edit) = candidate {
            let full = parse_shared(FileFormat::Script, Arc::clone(&new));
            assert!(*edit.parsed() == full, "{label} differs from a fresh parse");
        }
        let start = Instant::now();
        for _ in 0..16 {
            let result = parser::prepare_script_token_edit(black_box(&initial), Arc::clone(&new));
            assert_eq!(black_box(result).is_some(), reuse);
        }
        println!("{label}: {:.3} ms", start.elapsed().as_secs_f64() * 1e3);
        println!("{label} {} bytes reuse {reuse}", new.len());
    }
}

fn main() {
    let count = std::env::var("PDC_BENCH_SCRIPT_ENTRIES")
        .map_or(if cfg!(debug_assertions) { 300 } else { 10000 }, |s| {
            s.parse::<usize>().expect("script entry count")
        });
    assert!(count > 0);
    if std::env::var_os("PDC_BENCH_SCRIPT_EDITS").is_some() {
        return measure_edits(count);
    }
    run(
        "events",
        "country_event = { id = test.1 trigger = { has_country_flag = test_flag } immediate = { add_prestige = 1 } }\r\n",
        count,
    );
    run("properties", "key = yes\nid = 10\nflag = no\n", count);
    run(
        "names",
        &format!("set_country_flag = {}\n", "regional_flag_".repeat(20)),
        count,
    );
    run(
        "quotes",
        &format!(
            "title = \"{}\"\n",
            "A \\\"quoted\\\" string with spaces and 中文 ".repeat(7)
        ),
        count,
    );
    run(
        "comments",
        &format!(
            "# {}\n",
            "A long comment with a quoted title and 中文. ".repeat(7)
        ),
        count,
    );
}
