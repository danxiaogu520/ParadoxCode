//! Interactive-query latency benchmark: hover, completion, and diagnostics against a
//! workspace with a Vanilla-sized file table and several open overlay documents.
//!
//! The fixture models the real EU4 workflow: tens of thousands of indexed files (Vanilla) plus
//! a handful of open mod files whose references must be resolved against both the index and
//! every open overlay. Reports the first (cold) call and the steady-state average separately,
//! because the snapshot query cache makes repeated interactions at one revision cheap.

use std::time::{Duration, Instant};
use text::AbsPath;

use engine::{AnalysisHost, DocumentId, SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};
use game::eu4;
use ide::{complete, diagnostics, hover};

const FILE_COUNT: usize = 4_000;
const OVERLAY_DOCS: usize = 4;
const REFERENCE_CALLS_PER_DOC: usize = 150;

fn measured(iterations: usize, mut query: impl FnMut()) -> Duration {
    let started = Instant::now();
    for _ in 0..iterations {
        query();
    }
    started.elapsed()
}

/// Exercise the same preparation and first keystroke as an initialized server.
/// The supplied cache remains read-only and the event exists only in memory.
fn measure_existing_cache(path: &std::path::Path) {
    let ir = eu4::first_party_ir().expect("first-party IR");
    let rules = rules::RuleSet::from_ir_catalog(&ir);
    let mut host = AnalysisHost::with_ir(rules.clone(), eu4::profile(), ir);
    let cache = engine::IndexCache::load_cancellable_for_install_with_progress(
        path,
        &engine::WorkspaceScanToken::new(),
        None,
        Some(&rules),
        &[],
    )
    .expect("read existing cache");
    host.install_index_cache(cache)
        .expect("install existing cache");
    let snapshot = host.snapshot();
    println!("existing cache: {} files", snapshot.source_files().len());
    if std::env::var_os("PDC_BENCH_NAMES").is_some() {
        measure_names(&snapshot);
        return;
    }
    if std::env::var_os("PDC_BENCH_SUGGESTIONS").is_some() {
        measure_suggestions(&mut host);
        return;
    }
    if std::env::var_os("PDC_BENCH_SEARCH").is_some() {
        measure_search(&snapshot);
        return;
    }
    let prepare = || ide::prewarm_completion_parallel(&snapshot, || Ok::<(), ()>(())).unwrap();
    let start = Instant::now();
    let definitions = prepare();
    let first = start.elapsed();
    let repeat = timed(|| assert_eq!(prepare(), definitions));
    println!("completion preparation: {definitions} definitions");
    let (entries, estimated, evictions) = snapshot.entry_scope_memo().statistics();
    println!(
        "entry-scope memo: {entries} entries, {estimated} estimated bytes, {evictions} evictions"
    );

    let doc = DocumentId::new("file:///bench/events/cache.txt");
    let prefix = "country_event = { id = bench.1 immediate = { ";
    host.open_document(doc.clone(), 1, format!("{prefix} }} }}"), None)
        .expect("open event");
    let snapshot = host.snapshot();
    let query = || complete(&snapshot, &doc, u32::try_from(prefix.len()).unwrap());
    let start = Instant::now();
    let result = query();
    let completion = start.elapsed();
    assert!(!result.items.is_empty(), "expected effect completions");
    println!("completion results: {} items", result.items.len());
    let repeated_completion = measured(3, || {
        assert_eq!(std::hint::black_box(query()), result);
    });
    for (name, elapsed) in [
        ("prepare first", first),
        ("prepare repeat", repeat),
        ("completion first", completion),
        ("completion repeat", repeated_completion / 3),
    ] {
        println!("{name}: {:.3} ms", elapsed.as_secs_f64() * 1000.0);
    }
}

/// Exercise name ranking without filesystem reads or rendering LSP locations.
fn measure_names(snapshot: &engine::AnalysisSnapshot) {
    use std::ops::ControlFlow;
    let token = ide::CancellationToken::new();
    for query in [
        "perf_effect",
        "zzzzzz_performance_missing_zzz",
        "pflct",
        "_fra.",
        "aé",
        "ct",
        "a",
    ] {
        let run = || {
            let mut symbols = Vec::new();
            ide::visit_workspace_symbols(snapshot, query, &token, |symbol| {
                symbols.push(symbol);
                if symbols.len() == 256 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .expect("workspace symbols");
            symbols
        };
        let start = Instant::now();
        let first = run();
        let cold = start.elapsed();
        let warm = measured(5, || assert_eq!(run(), first)) / 5;
        println!(
            "symbol {query}: {} hits, first {:.3} ms, repeat {:.3} ms",
            first.len(),
            cold.as_secs_f64() * 1000.0,
            warm.as_secs_f64() * 1000.0
        );
    }
    for (key, value) in [
        (Some("perf_title"), None),
        (Some("FRA"), Some("France")),
        (Some("abc中"), None),
        (None, Some("France")),
    ] {
        let run = || {
            ide::localisation_search_with_cancellation(
                snapshot,
                key,
                value,
                ide::LocalisationKeyMatch::Substring,
                37,
                &token,
            )
            .expect("localisation keys")
        };
        let result = run();
        let warm = measured(5, || assert_eq!(run(), result)) / 5;
        println!(
            "localisation key {key:?} text {value:?}: {} hits, repeat {:.3} ms",
            result.hits.len(),
            warm.as_secs_f64() * 1000.0
        );
    }
}

/// Time localisation advice without moving files in the installed game.
fn measure_suggestions(host: &mut AnalysisHost) {
    use ide::DiagnosticCode::UnknownLocalisationKey;
    use std::fmt::Write as _;

    let terrain = DocumentId::new("file:///bench/map/terrain.txt");
    let query = |host: &AnalysisHost, expected| {
        let snapshot = host.snapshot();
        let start = Instant::now();
        let values = diagnostics(&snapshot, &terrain);
        let elapsed = start.elapsed();
        assert_eq!(
            values
                .iter()
                .filter(|d| d.code == UnknownLocalisationKey)
                .count(),
            expected,
            "unexpected number of missing localisation keys"
        );
        (values, elapsed)
    };
    host.open_document(
        terrain.clone(),
        1,
        "categories = { pdc_bench_unknown = { type = forest } }\n".to_owned(),
        None,
    )
    .unwrap();
    let (before, cold) = query(host, 1);
    host.open_document(
        DocumentId::new("file:///bench/events/event.txt"),
        1,
        "country_event = { id = bench.17 }\n".to_owned(),
        None,
    )
    .unwrap();
    let (after, unrelated) = query(host, 1);
    assert_eq!(before, after);

    let mut body = "categories = {\n".to_owned();
    for i in 0..64 {
        writeln!(body, " pdc_bench_missing_{i:04}_name = {{ type = forest }}").unwrap();
    }
    body.push_str("}\n");
    host.apply_document_changes(&terrain, 2, &[engine::TextChange::full(body)])
        .unwrap();
    let (first, missing) = query(host, 64);
    let (again, repeat) = query(host, 64);
    assert_eq!(first, again);
    println!("validated 64 missing localisation keys");
    for (operation, duration) in [
        ("first missing key", cold),
        ("after unrelated edit", unrelated),
        ("64 new keys", missing),
        ("64 repeated keys", repeat),
    ] {
        println!("{operation}: {:.3} ms", duration.as_secs_f64() * 1000.0);
    }
}

/// Separate filesystem and parsing costs from successive distinct queries.
/// The cache's source roots must be available on the benchmarking machine.
fn measure_search(snapshot: &engine::AnalysisSnapshot) {
    use ide::search::{EditorTextQuery, editor_localisations, editor_text_matches};
    let cancellation = ide::CancellationToken::new();
    let filters = engine::WorkspaceScanFilters::default();
    let start = Instant::now();
    let corpus = snapshot
        .search_texts(None, 0, &filters, &filters, &|| false)
        .expect("text corpus");
    let load = start.elapsed();
    let mut bytes = [0usize; 3];
    for source in &corpus.files {
        let kind = if source
            .text
            .bytes()
            .any(|byte| (0x10..=0x13).contains(&byte))
        {
            2
        } else {
            usize::from(!source.text.is_ascii())
        };
        bytes[kind] += source.text.len();
    }
    println!(
        "search corpus: {} files, {} limitations, {} ASCII, {} Unicode, {} escape-containing bytes",
        corpus.files.len(),
        corpus.limitations.len(),
        bytes[0],
        bytes[1],
        bytes[2]
    );
    println!("text load: {:.3} ms", load.as_secs_f64() * 1000.0);
    for (name, query, sensitive) in [
        ("missing", "no_such_text_13298576", false),
        ("literal", "country_event", true),
        ("mixed", "Country_Event", false),
        ("non-ASCII", "中文", false),
        ("common", "the", false),
    ] {
        let options = EditorTextQuery {
            query,
            case_sensitive: sensitive,
            roots: None,
            include: &[],
            exclude: &[],
            epoch: 0,
            buffers: &[],
        };
        let run = || editor_text_matches(snapshot, &options, &cancellation).expect("matches");
        let start = Instant::now();
        let data = run();
        let first = start.elapsed();
        let repeated = measured(3, || {
            let current = run();
            assert_eq!(data.generation, current.generation);
            assert_eq!(data.hits.len(), current.hits.len());
            assert_eq!(data.limitations, current.limitations);
        }) / 3;
        println!(
            "text {name}: {} matches, first {:.3} ms, repeat {:.3} ms",
            data.hits.len(),
            first.as_secs_f64() * 1000.0,
            repeated.as_secs_f64() * 1000.0
        );
    }
    let start = Instant::now();
    let localisations = editor_localisations(snapshot, &cancellation).expect("localisation corpus");
    let elapsed = start.elapsed();
    println!(
        "localisation load: {} entries, {} limitations, {:.3} ms",
        localisations.entries.len(),
        localisations.limitations.len(),
        elapsed.as_secs_f64() * 1000.0
    );
    for (label, keys, query) in [
        ("key", true, "FRA"),
        ("value", false, "France"),
        ("Unicode", false, "中文"),
    ] {
        let matcher = ide::search::LocalisationQuery::new(query);
        let run = || {
            localisations
                .search_page(&matcher, keys, 0..50, |_| true, &cancellation)
                .expect("localisation page")
                .total_matches
        };
        let count = run();
        let repeat = measured(3, || assert_eq!(run(), count)) / 3;
        println!(
            "localisation {label}: {count} matches, {:.3} ms",
            repeat.as_secs_f64() * 1000.0
        );
    }
}

fn diagnostics_host() -> AnalysisHost {
    AnalysisHost::with_ir(
        eu4::runtime_rules().expect("first-party rules"),
        eu4::profile(),
        eu4::first_party_ir().expect("first-party IR"),
    )
}

fn measure_script_diagnostics(count: usize) {
    assert!(count > 0);
    for (label, effect) in [
        ("events", "add_prestige = 1"),
        ("unknown", "missing_bench_field = yes"),
        ("shape", "add_prestige = { }"),
    ] {
        let host = diagnostics_host();
        let source = (0..count)
            .map(|i| {
                format!(
                    "country_event = {{ id = bench.{i} hidden = yes immediate = {{ {effect} }} }}\n"
                )
            })
            .collect::<String>();
        let issues = if label == "events" { 0 } else { count };
        measure_diagnostics_case(host, label, source, count, 0, issues);
    }
}

fn measure_reference_diagnostics(count: usize, declared: bool) {
    assert!(count > 0);
    let cases = if declared {
        [
            (
                "shared",
                "immediate = { country_event = { id = bench.0 } }",
                0,
            ),
            (
                "distinct",
                "immediate = { country_event = { id = bench.N } }",
                0,
            ),
            (
                "subtype",
                "immediate = { capital_scope = { province_event = { id = bench.N } } }",
                count,
            ),
        ]
    } else {
        [
            (
                "localisation",
                "title = missing.N desc = absent.N",
                count * 2,
            ),
            (
                "calls",
                "immediate = { country_event = { id = missing.N } }",
                count,
            ),
            (
                "misplaced",
                "immediate = { has_country_flag = marker }",
                count,
            ),
        ]
    };
    for (label, content, issues) in cases {
        let script = (0..count)
            .map(|i| {
                let content = content.replace(".N", &format!(".{i}"));
                format!("country_event = {{ id = bench.{i} hidden = yes {content} }}\n")
            })
            .collect::<String>();
        measure_diagnostics_case(diagnostics_host(), label, script, count, 0, issues);
    }
}

fn measure_duplicate_diagnostics(count: usize) {
    assert!(count > 0);
    for (label, content) in [
        ("duplicate", ""),
        (
            "repeated",
            "immediate = { country_event = { id = bench.0 } }",
        ),
    ] {
        let script =
            format!("country_event = {{ id = bench.0 hidden = yes {content} }}\n").repeat(count);
        measure_diagnostics_case(diagnostics_host(), label, script, count, 0, count - 1);
    }
}

fn measure_overload_diagnostics(count: usize) {
    let source = serde_json::from_value(serde_json::json!({
        "files":{"example":{"path":"events","root":"root"}},
        "schemas":{
            "root":{"fields":{"pick":[{"body":"a","card":"0..*"},{"body":"b","card":"0..*"}]}},
            "a":{"fields":{"enabled":{"value":"bool","card":"1"},"name":{"value":"scalar","card":"0..*"}}},
            "b":{"fields":{"disabled":{"value":"bool","card":"1"},"name":{"value":"scalar","card":"0..*"}}}
        }
    })).unwrap();
    let ir = std::sync::Arc::new(
        rules::lower::lower(&[("example.json".into(), source)], Default::default()).unwrap(),
    );
    for (label, field, issues) in [("resolved", "enabled = yes", 0), ("ambiguous", "", count)] {
        let host = AnalysisHost::with_ir(
            rules::RuleSet::from_ir_catalog(&ir),
            ir.game.profile.clone(),
            ir.clone(),
        );
        let script = (0..count)
            .map(|i| format!("pick = {{ name = n{i} {field} }}\n"))
            .collect::<String>();
        measure_diagnostics_case(host, label, script, 0, count, issues);
    }
}

/// Keep parsing and overlay stabilization outside the diagnostic timers.
/// Each case gets a fresh snapshot. Compare every repeated result in full.
fn measure_diagnostics_case(
    mut host: AnalysisHost,
    label: &str,
    source: String,
    definitions: usize,
    overloads: usize,
    issues: usize,
) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let root = std::env::temp_dir().join(format!("pdc-diagnostics-{}", std::process::id()));
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let id = DocumentId::new("file:///bench/events/diagnostics.txt");
    host.open_document(
        id.clone(),
        1,
        source,
        Some(AbsPath::normalize(&root.join("events/diagnostics.txt"))),
    )
    .expect("open diagnostic fixture");
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir().unwrap();
    assert_eq!(hir.definitions().len(), definitions);
    assert_eq!(hir.overload_facts().len(), overloads);
    let start = Instant::now();
    let expected = diagnostics(&snapshot, &id);
    println!(
        "{label} first: {:.4} ms",
        start.elapsed().as_secs_f64() * 1e3
    );
    assert_eq!(expected.len(), issues);
    let mut elapsed = Duration::ZERO;
    const REPEATS: u32 = 3;
    for _ in 0..REPEATS {
        let start = Instant::now();
        let current = diagnostics(&snapshot, &id);
        elapsed += start.elapsed();
        assert!(current == expected, "inconsistent {label} diagnostics");
    }
    println!(
        "{label} repeat: {:.4} ms",
        (elapsed / REPEATS).as_secs_f64() * 1e3
    );
    let mut hash = DefaultHasher::new();
    format!("{expected:?}").hash(&mut hash);
    println!(
        "{label} {} properties {} diagnostics {} checksum",
        hir.properties().len(),
        expected.len(),
        hash.finish()
    );
}

fn main() {
    if let Ok(count) = std::env::var("PDC_BENCH_DIAGNOSTIC_DUPLICATES") {
        return measure_duplicate_diagnostics(count.parse().expect("number of duplicate events"));
    }
    if let Ok(count) = std::env::var("PDC_BENCH_DIAGNOSTIC_REFERENCES") {
        return measure_reference_diagnostics(
            count.parse().expect("number of referencing events"),
            false,
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_DIAGNOSTIC_TARGETS") {
        return measure_reference_diagnostics(
            count.parse().expect("number of event targets"),
            true,
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_DIAGNOSTIC_OVERLOADS") {
        return measure_overload_diagnostics(count.parse().expect("number of overloaded blocks"));
    }
    if let Ok(count) = std::env::var("PDC_BENCH_DIAGNOSTIC_ENTRIES") {
        return measure_script_diagnostics(count.parse().expect("number of diagnostic entries"));
    }
    if let Some(path) = std::env::var_os("PDC_BENCH_CACHE") {
        measure_existing_cache(std::path::Path::new(&path));
        return;
    }
    let root = std::env::temp_dir().join(format!("pdc-bench-interactive-{}", std::process::id()));
    let effects_dir = root.join("common/scripted_effects");
    std::fs::create_dir_all(&effects_dir).expect("create fixture directory");
    for index in 0..FILE_COUNT {
        let content = format!(
            "bench_effect_{index} = {{\n  add_prestige = {}\n  add_treasury = {}\n}}\n",
            index % 7,
            index % 11
        );
        std::fs::write(effects_dir.join(format!("bench_{index:05}.txt")), content)
            .expect("write fixture file");
    }
    let overlay_text = format!(
        "apply_effect = {{ add_prestige = 1 }}\n{}\n",
        (0..REFERENCE_CALLS_PER_DOC)
            .map(|index| format!(
                "wrapper_{index} = {{ apply_effect = yes add_prestige = {index} }}"
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
    for index in 0..OVERLAY_DOCS {
        std::fs::write(
            effects_dir.join(format!("overlay_{index}.txt")),
            &overlay_text,
        )
        .expect("write overlay fixture file");
    }

    let mut host = AnalysisHost::with_ir(
        eu4::runtime_rules().expect("first-party rules"),
        eu4::profile(),
        eu4::first_party_ir().expect("first-party IR"),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(0),
        SourceRootKind::Project,
        AbsPath::normalize(&root),
    )]));
    let scan = host.refresh_source_roots().expect("scan fixture");
    println!("indexed {} files in the fixture", scan.indexed_files);

    let documents = (0..OVERLAY_DOCS)
        .map(|index| {
            let path = effects_dir.join(format!("overlay_{index}.txt"));
            let document = DocumentId::new(format!(
                "file:///bench/common/scripted_effects/overlay_{index}.txt"
            ));
            host.open_document(
                document.clone(),
                1,
                overlay_text.clone(),
                Some(AbsPath::normalize(&path)),
            )
            .expect("open overlay document");
            document
        })
        .collect::<Vec<_>>();
    let snapshot = host.snapshot();
    let current = &documents[0];

    let hover_position = u32::try_from(
        overlay_text
            .find("apply_effect = yes")
            .expect("hover target")
            + "apply_eff".len(),
    )
    .expect("bounded position");
    let completion_position = u32::try_from(
        overlay_text.find("wrapper_0").expect("completion target") + "wrapper_0 = { ".len(),
    )
    .expect("bounded position");

    let diagnostics_cold = timed(|| {
        std::hint::black_box(diagnostics(&snapshot, current));
    });
    let diagnostics_warm = measured(10, || {
        std::hint::black_box(diagnostics(&snapshot, current));
    });
    let hover_cold = timed(|| {
        assert!(hover(&snapshot, current, hover_position).is_some());
    });
    let hover_warm = measured(30, || {
        std::hint::black_box(hover(&snapshot, current, hover_position));
    });
    let completion_cold = timed(|| {
        let result = complete(&snapshot, current, completion_position);
        assert!(
            !result.items.is_empty(),
            "the fixture must exercise semantic completion"
        );
        std::hint::black_box(result);
    });
    let completion_warm = measured(30, || {
        std::hint::black_box(complete(&snapshot, current, completion_position));
    });

    for (name, elapsed, queries) in [
        ("diagnostics first", diagnostics_cold, 1),
        ("diagnostics repeat", diagnostics_warm, 10),
        ("hover first", hover_cold, 1),
        ("hover repeat", hover_warm, 30),
        ("completion first", completion_cold, 1),
        ("completion repeat", completion_warm, 30),
    ] {
        println!(
            "{name}: {:.6} ms",
            elapsed.as_secs_f64() * 1000.0 / f64::from(queries)
        );
    }

    std::fs::remove_dir_all(&root).expect("cleanup fixture");
}

fn timed(mut query: impl FnMut()) -> Duration {
    let started = Instant::now();
    query();
    started.elapsed()
}
