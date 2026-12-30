//! Canonical EU4 formatting, including validation and minimal edits.
//! Set PDC_BENCH_FORMAT_ENTRIES to change the size of each fixture.

use std::fmt::Write;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

use game::eu4;
use parser::FileFormat;
use text::LogicalPath;

fn measure(ir: &rules::ir::RulesIr, label: &str, path: &str, format: FileFormat, source: &str) {
    let path = LogicalPath::parse(path).unwrap();
    let parsed = parser::parse(format, source);
    assert!(parsed.errors().is_empty());
    let start = Instant::now();
    let result = eu4::format_document(&parsed, Some(&path), ir);
    let rewrite = start.elapsed();
    assert_eq!(result.skipped, None, "{label}");
    assert!(!result.edits.is_empty(), "{label}");

    // Apply ordered edits outside the timers. Include both boundaries
    // and replacements in the checksum for comparisons across builds.
    let mut output = String::with_capacity(source.len());
    let mut hash = DefaultHasher::new();
    let mut cursor = 0;
    for edit in &result.edits {
        let start = edit.range.start() as usize;
        let end = edit.range.end() as usize;
        edit.range.hash(&mut hash);
        edit.replacement.hash(&mut hash);
        assert!(cursor <= start && start <= end);
        output.push_str(&source[cursor..start]);
        output.push_str(&edit.replacement);
        cursor = end;
    }
    output.push_str(&source[cursor..]);
    let parsed = parser::parse(format, &output);
    let start = Instant::now();
    let canonical = eu4::format_document(&parsed, Some(&path), ir);
    let unchanged = start.elapsed();
    assert_eq!(canonical.skipped, None);
    assert!(canonical.edits.is_empty());
    println!(
        "{label} {} bytes {} edits {} checksum",
        source.len(),
        result.edits.len(),
        hash.finish()
    );
    println!("{label} rewrite: {:.4} ms", rewrite.as_secs_f64() * 1e3);
    println!("{label} unchanged: {:.4} ms", unchanged.as_secs_f64() * 1e3);
}

fn main() {
    let count = std::env::var("PDC_BENCH_FORMAT_ENTRIES")
        .map_or(2500, |n| n.parse::<usize>().expect("entry count"));
    assert!(count > 0);
    let ir = eu4::first_party_ir().unwrap();
    let mut events = String::new();
    let mut missions = String::from("series={\n");
    let mut quoted = String::new();
    let mut lines = String::from("\u{feff}l_english:\r\n");
    let mut map = String::from("sea_starts={\n");
    let mut nodes = String::from("node={ outgoing={ control={\n");
    for i in 0..count {
        writeln!(
            events,
            "country_event={{ id=bench.{i} hidden=yes immediate={{add_prestige=1}} }} # event\r"
        )
        .unwrap();
        writeln!(missions, "task_{i}={{required_missions={{a b c}}}}").unwrap();
        writeln!(quoted, "inject={{BODY=\"trigger={{a={i} b=yes}}\"}}").unwrap();
        writeln!(lines, " port_{i}:0  \"港口 {i} 😀\"  # note\r").unwrap();
        write!(map, "{}  ", i % 5000 + 1).unwrap();
        write!(nodes, "{i}.25 {i}.5  ").unwrap();
    }
    map.push_str("# offshore\n}\n");
    nodes.push_str("# coordinates\n} } }\n");
    missions.push_str("}\n");
    let nested =
        format!("{}a=1 b=2{}\n", "x={".repeat(36), "}".repeat(36)).repeat(count.div_ceil(24));
    for (label, path, source) in [
        ("events", "events/test.txt", &events),
        ("missions", "missions/test.txt", &missions),
        ("quoted", "events/test.txt", &quoted),
        ("nested", "events/test.txt", &nested),
        ("map", "map/default.map", &map),
        ("pairs", "common/tradenodes/test.txt", &nodes),
    ] {
        measure(&ir, label, path, FileFormat::Script, source);
    }
    measure(
        &ir,
        "localisation",
        "localisation/ports_l_english.yml",
        FileFormat::Localisation,
        &lines,
    );
}
