use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use text::AbsPath;
use vfs::{DiskFileChange, DiskFileChangeKind};

use engine::{AnalysisHost, DocumentId, SourceRoot, SourceRootId, SourceRootKind, WorkspaceChange};

const DEFAULT_FILE_COUNT: usize = 2_000;

struct SyntheticWorkspace {
    root: PathBuf,
}

impl SyntheticWorkspace {
    fn create(file_count: usize) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should follow the Unix epoch")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("engine-benchmark-{}-{nonce}", std::process::id()));
        let events = root.join("events");
        fs::create_dir_all(&events).expect("create synthetic event directory");
        for index in 0..file_count {
            fs::write(
                events.join(format!("event-{index:05}.txt")),
                format!(
                    "country_event = {{ id = synthetic.{index} immediate = {{ country_event = {{ id = synthetic.{} }} }} }}\n",
                    (index + 1) % file_count
                ),
            )
            .expect("write synthetic event");
        }
        Self { root }
    }

    fn event_path(&self, index: usize) -> PathBuf {
        self.root
            .join("events")
            .join(format!("event-{index:05}.txt"))
    }
}

impl Drop for SyntheticWorkspace {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.root) {
            eprintln!(
                "failed to clean benchmark fixture {}: {error}",
                self.root.display()
            );
        }
    }
}

fn measured<T>(operation: impl FnOnce() -> T) -> (Duration, T) {
    let started = Instant::now();
    let result = operation();
    (started.elapsed(), result)
}

fn file_count() -> usize {
    std::env::var("PDC_BENCH_FILES")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|count| *count > 0)
        .unwrap_or(DEFAULT_FILE_COUNT)
}

fn display_millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn document_id(path: &Path) -> DocumentId {
    DocumentId::new(format!("file://{}", path.display()))
}

fn main() {
    if std::env::var_os("PDC_BENCH_RULES").is_some() {
        return measure_embedded_rules();
    }
    if let Ok(count) = std::env::var("PDC_BENCH_LOCALISATION_KEYS") {
        return measure_localisation_keys(
            count
                .parse()
                .expect("PDC_BENCH_LOCALISATION_KEYS must be an integer"),
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_SUMMARIES") {
        return measure_summaries(
            count
                .parse()
                .expect("PDC_BENCH_SUMMARIES must be an integer"),
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_TECHNOLOGIES") {
        return measure_technologies(
            count
                .parse()
                .expect("PDC_BENCH_TECHNOLOGIES must be an integer"),
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_PREVIEWS") {
        return measure_localisation_previews(
            count
                .parse()
                .expect("PDC_BENCH_PREVIEWS must be an integer"),
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_OPEN_DOCS") {
        return measure_open_documents(
            count
                .parse()
                .expect("PDC_BENCH_OPEN_DOCS must be an integer"),
            std::env::var("PDC_BENCH_ENTRIES").map_or(100, |entries| {
                entries
                    .parse()
                    .expect("PDC_BENCH_ENTRIES must be an integer")
            }),
        );
    }
    if let Ok(count) = std::env::var("PDC_BENCH_CALLERS") {
        let count = count
            .parse::<usize>()
            .expect("PDC_BENCH_CALLERS must be an integer");
        assert!(count > 0);
        let source = (0..count).map(|i| format!(
            "country_event = {{ id = d.{i} is_triggered_only = yes immediate = {{ country_event = {{ id = d.{} days = 17 }} }} }}\r\n", (i+1)%count,
        )).collect::<String>();
        return measure_event_edits(&source, EventSample::Callers(count));
    }
    if let Ok(count) = std::env::var("PDC_BENCH_TARGETS") {
        let count = count
            .parse::<usize>()
            .expect("PDC_BENCH_TARGETS must be an integer");
        assert!(count > 0);
        let source=(0..count).map(|i|format!("country_event = {{ id = d.{i} immediate = {{ save_event_target_as = key{i} }} option = {{ name = d.{i}.a trigger = {{ has_saved_event_target = key{i} }} event_target:key{i} = {{ add_prestige = 1 }} }} }}\r\n")).collect::<String>();
        return measure_event_edits(&source, EventSample::Targets(count));
    }
    if let Some(file) = std::env::var_os("PDC_BENCH_EVENT_FILE") {
        return measure_event_file(Path::new(&file));
    }
    if let Ok(count) = std::env::var("PDC_BENCH_ENTRIES") {
        return measure_overlay_edits(count.parse().expect("PDC_BENCH_ENTRIES must be an integer"));
    }
    if let Ok(count) = std::env::var("PDC_BENCH_FLAGS") {
        return measure_flag_replay(count.parse().expect("PDC_BENCH_FLAGS must be an integer"));
    }
    if let Ok(length) = std::env::var("PDC_BENCH_CHAIN") {
        return measure_fact_readers(
            length.parse().expect("PDC_BENCH_CHAIN must be an integer"),
            false,
        );
    }
    if let Ok(width) = std::env::var("PDC_BENCH_FANOUT") {
        return measure_fact_readers(
            width.parse().expect("PDC_BENCH_FANOUT must be an integer"),
            true,
        );
    }
    let count = file_count();
    let fixture = SyntheticWorkspace::create(count);
    let rules = game::eu4::bootstrap_rules();
    let cache = std::env::var_os("PDC_BENCH_CACHE").map(|path| {
        engine::IndexCache::load_cancellable_for_install_with_progress(
            Path::new(&path),
            &engine::WorkspaceScanToken::new(),
            None,
            Some(&rules),
            &[],
        )
        .expect("read benchmark cache")
    });
    let mut host = AnalysisHost::with_ir(
        rules,
        game::eu4::profile(),
        game::eu4::first_party_ir().expect("first-party IR"),
    );
    let project_id = cache.as_ref().map_or(1, |cache| {
        cache
            .source_root()
            .id
            .get()
            .checked_add(1)
            .expect("available project root ID")
    });
    let mut project = SourceRoot::new(
        SourceRootId::new(project_id),
        SourceRootKind::Project,
        AbsPath::normalize(&fixture.root),
    );
    if let Some(cache) = cache.as_ref() {
        project.order = cache
            .source_root()
            .order
            .checked_add(1)
            .expect("project priority");
    }
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![project]));
    if let Some(cache) = cache {
        let cached = cache.source_files().len();
        host.install_index_cache(cache)
            .expect("install read-only benchmark cache");
        assert_eq!(host.snapshot().source_files().len(), cached);
        println!("cached layer: {cached} files");
    }

    let (initial_scan, report) = measured(|| host.refresh_source_roots().expect("initial scan"));
    assert_eq!(report.indexed_files, count);
    black_box(host.snapshot());

    let (unchanged_scan, report) =
        measured(|| host.refresh_source_roots().expect("unchanged scan"));
    assert_eq!(report.indexed_files, count);
    black_box(host.snapshot());

    fs::write(
        fixture.event_path(0),
        "country_event = { id = synthetic.changed immediate = { country_event = { id = synthetic.1 } } }\n",
    )
    .expect("change one synthetic event");
    let (single_disk_change, report) = measured(|| {
        host.refresh_source_roots()
            .expect("single-file disk refresh")
    });
    assert_eq!(report.indexed_files, count);
    black_box(host.snapshot());

    let path = fixture.event_path(0);
    let saved = host.snapshot();
    let id = saved.source_file_id_for_path(&path).expect("indexed event");
    let changed = |index| {
        DiskFileChange::new(
            AbsPath::normalize(&fixture.event_path(index)),
            DiskFileChangeKind::Changed,
        )
    };
    let duplicate = [changed(0)];
    const REPEATS: u32 = 20;
    let (unchanged_watch, ()) = measured(|| {
        for _ in 0..REPEATS {
            let report = host
                .apply_disk_file_changes(&duplicate)
                .expect("unchanged notification");
            assert_eq!(report.discovered_files, 1);
            assert_eq!(report.indexed_files, 0);
        }
    });
    assert_eq!(host.snapshot().revision(), saved.revision());
    let batch = (0..count.min(32)).map(changed).collect::<Vec<_>>();
    for (index, change) in batch.iter().enumerate() {
        fs::write(
            &change.path,
            format!("country_event = {{ id = updated.{index} }}\n"),
        )
        .unwrap();
    }
    let (watched_batch, report) =
        measured(|| host.apply_disk_file_changes(&batch).expect("watched edits"));
    assert_eq!(report.indexed_files, batch.len());
    let updated = host.snapshot();
    assert!(saved.source_text(id).unwrap().contains("synthetic.changed"));
    for (index, change) in batch.iter().enumerate() {
        let file = updated.source_file_id_for_path(&change.path).unwrap();
        assert_eq!(
            updated.source_text(file).unwrap(),
            format!("country_event = {{ id = updated.{index} }}\n")
        );
    }

    measure_cached_replacement(&mut host, &fixture);

    let id = document_id(&path);
    host.stage_open_document(
        id.clone(),
        1,
        "country_event = { id = synthetic.changed }\n".to_owned(),
        Some(AbsPath::normalize(&path)),
    )
    .expect("stage overlay");
    let initial_overlay = host
        .snapshot()
        .prepare_document(&id)
        .expect("prepare overlay");
    assert!(host.commit_prepared_document(initial_overlay));
    let (single_overlay_edit, committed) = measured(|| {
        host.stage_document_text(
            &id,
            2,
            "country_event = { id = synthetic.overlay_changed }\n".to_owned(),
        )
        .expect("stage overlay edit");
        let prepared = host
            .snapshot()
            .prepare_document(&id)
            .expect("prepare overlay edit");
        host.commit_prepared_document(prepared)
    });
    assert!(committed);
    black_box(host.snapshot());

    println!("synthetic workspace: {count} EU4 event files");
    println!(
        "initial scan/index:     {:>10.3} ms",
        display_millis(initial_scan)
    );
    println!(
        "unchanged full refresh: {:>10.3} ms",
        display_millis(unchanged_scan)
    );
    println!(
        "one disk-file refresh:  {:>10.3} ms",
        display_millis(single_disk_change)
    );
    println!(
        "one overlay edit:        {:>10.3} ms",
        display_millis(single_overlay_edit)
    );
    println!(
        "unchanged disk event: {:>12.4} ms",
        display_millis(unchanged_watch) / f64::from(REPEATS)
    );
    println!(
        "watched batch ({}): {:>14.3} ms",
        batch.len(),
        display_millis(watched_batch)
    );
}

/// Only the synthetic project is writable. Select a simple event basename
/// from the cached layer and restore the complete index after its removal.
fn measure_cached_replacement(host: &mut AnalysisHost, fixture: &SyntheticWorkspace) {
    let before = host.snapshot();
    let Some((lower, path)) = before
        .source_files()
        .values()
        .filter(|source| {
            before.file_state(source.id).is_none()
                && source.resolution == rules::FileResolutionPolicy::ReplaceByRelativePath
                && !before.index().directory_overrides().hides_file(source.id)
        })
        .filter_map(|source| {
            let name = source.logical_path.as_str().strip_prefix("events/")?;
            let stem = name.strip_suffix(".txt")?;
            if stem.is_empty()
                || !stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return None;
            }
            let path = fixture.root.join("events").join(name);
            (!path.exists()).then_some((source, path))
        })
        .min_by(|(left, _), (right, _)| left.logical_path.cmp(&right.logical_path))
    else {
        return;
    };
    let notify = |host: &mut AnalysisHost, kind| {
        let change = DiskFileChange::new(AbsPath::normalize(&path), kind);
        measured(|| {
            host.apply_disk_file_changes(&[change])
                .expect("watched replacement")
        })
        .0
    };
    fs::write(&path, "country_event = { id = synthetic.replacement }\n").unwrap();
    let replace = notify(host, DiskFileChangeKind::Created);
    let during = host.snapshot();
    assert!(during.index().directory_overrides().hides_file(lower.id));
    assert!(
        during
            .index()
            .active_definition("event", "synthetic.replacement")
            .is_some()
    );
    fs::remove_file(&path).unwrap();
    let restore = notify(host, DiskFileChangeKind::Deleted);
    let restored = host.snapshot();
    assert!(
        before.index() == restored.index(),
        "restoring a masked file changed the index"
    );
    println!("replaced path: {}", lower.logical_path.as_str());
    println!(
        "mask cached file:      {:>10.3} ms",
        display_millis(replace)
    );
    println!(
        "restore cached file:   {:>10.3} ms",
        display_millis(restore)
    );
}

// A chain exposes one declaration per round. A fan-out exposes every
// reader after the same seed becomes known. Both exercise positive and
// negative lookups and the removal of the only unconditional declaration.
fn measure_fact_readers(length: usize, fanout: bool) {
    assert!(length > 0);
    let fixture = SyntheticWorkspace::create(0);
    let seed = fixture.event_path(0);
    fs::write(&seed, "seed = chain_0").unwrap();
    for step in 1..=length {
        fs::write(
            fixture.event_path(step),
            format!(
                "chain_{} = {{ write = chain_{step} }}",
                if fanout { 0 } else { step - 1 }
            ),
        )
        .unwrap();
    }
    let file = serde_json::from_value(serde_json::json!({
        "types": {"node": {}},
        "files": {"chain": {"path": "events", "ext": "txt", "root": "root"}},
        "schemas": {
            "root": {"fields": {"seed": {"value": "def<node>", "card": "0..*"}}, "patterns": [{"key": "ref<node>", "body": "next", "card": "0..*"}]},
            "next": {"fields": {"write": {"value": "def<node>", "card": "1"}}}
        }
    })).unwrap();
    let mut profile = game::eu4::first_party_ir().unwrap().game.profile.clone();
    profile.game_id = "chain".to_owned();
    let ir = rules::lower::lower(
        &[("chain.json".to_owned(), file)],
        rules::ir::GameConfig { profile },
    )
    .unwrap();
    let mut host = AnalysisHost::with_ir(
        rules::RuleSet::from_ir_catalog(&ir),
        ir.game.profile.clone(),
        ir.into(),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&fixture.root),
    )]));
    let verify = |host: &AnalysisHost, expected| {
        let snapshot = host.snapshot();
        for step in 0..=length {
            assert_eq!(
                snapshot
                    .index()
                    .active_definition("node", &format!("chain_{step}"))
                    .is_some(),
                expected,
                "step {step}"
            );
        }
    };
    let (scan, _) = measured(|| host.refresh_source_roots().unwrap());
    verify(&host, true);
    let notify = |host: &mut AnalysisHost, kind| {
        measured(|| {
            host.apply_disk_file_changes(&[DiskFileChange::new(AbsPath::normalize(&seed), kind)])
                .unwrap()
        })
        .0
    };
    fs::remove_file(&seed).unwrap();
    let removal = notify(&mut host, DiskFileChangeKind::Deleted);
    verify(&host, false);
    fs::write(&seed, "seed = chain_0").unwrap();
    let restore = notify(&mut host, DiskFileChangeKind::Created);
    verify(&host, true);
    let layout = if fanout { "fan-out" } else { "chain" };
    println!("verified {length} dependent declarations and their seed ({layout})");
    println!("initial scan: {:.3} ms", display_millis(scan));
    println!("remove seed: {:.3} ms", display_millis(removal));
    println!("restore seed: {:.3} ms", display_millis(restore));
}

fn measure_open_documents(count: usize, entries: usize) {
    assert!(count > 0 && entries > 0);
    // Vary line-index size independently of the number of event definitions.
    let extra_lines = std::env::var("PDC_BENCH_TAB_LINES").map_or(0, |n| {
        n.parse::<usize>()
            .expect("PDC_BENCH_TAB_LINES must be an integer")
    });
    let padding = "\r\n".repeat(extra_lines);
    let fixture = SyntheticWorkspace::create(0);
    let ir = game::eu4::first_party_ir().expect("first-party IR");
    let documents: Vec<_> = (0..count).map(|index| {
        let path = fixture.event_path(index);
        let mut source: String = (0..entries).map(|entry| {
            format!("country_event = {{ id = tab{index}.{entry} immediate = {{ add_prestige = 1 }} }}\r\n")
        }).collect();
        source.push_str(&padding);
        (document_id(&path), AbsPath::normalize(&path), source)
    }).collect();
    println!("open documents {count} with {entries} events and {extra_lines} extra lines");
    for staged in [true, false] {
        let mut host = AnalysisHost::with_ir(
            game::eu4::bootstrap_rules(),
            game::eu4::profile(),
            ir.clone(),
        );
        host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
            SourceRootId::new(1),
            SourceRootKind::Project,
            AbsPath::normalize(&fixture.root),
        )]));
        let mut times = [Duration::ZERO; 3];
        for (id, path, text) in &documents {
            let source = text.clone();
            let (open, ()) = measured(|| {
                if staged {
                    host.stage_open_document(id.clone(), 1, source, Some(path.clone()))
                        .unwrap();
                } else {
                    host.open_document(id.clone(), 1, source, Some(path.clone()))
                        .unwrap();
                }
            });
            times[0] += open;
            if staged {
                let (prepare, doc) = measured(|| host.snapshot().prepare_document(id).unwrap());
                let (commit, ok) = measured(|| host.commit_prepared_document(doc));
                assert!(ok);
                times[1] += prepare;
                times[2] += commit;
            }
        }
        for (id, _, _) in &documents {
            let snapshot = host.snapshot();
            let doc = snapshot.document(id).unwrap();
            assert_eq!(doc.version(), Some(1));
            assert_eq!(doc.hir().unwrap().definitions().len(), entries);
            assert_eq!(doc.line_index().line_count(), entries + extra_lines + 1);
        }
        let (close, ()) = measured(|| {
            for (id, _, _) in documents.iter().rev() {
                host.close_document(id).unwrap();
            }
        });
        let snapshot = host.snapshot();
        assert!(
            documents
                .iter()
                .all(|(id, _, _)| snapshot.document(id).is_none())
        );
        let mode = if staged { "staged" } else { "eager" };
        println!("{mode} open: {:.3} ms", display_millis(times[0]));
        if staged {
            println!("prepare: {:.3} ms", display_millis(times[1]));
            println!("commit: {:.3} ms", display_millis(times[2]));
        }
        println!("{mode} close: {:.3} ms", display_millis(close));
    }
}

// Run in a fresh process to include decoding and lookup construction.
fn measure_embedded_rules() {
    let (decode, ir) = measured(|| game::eu4::first_party_ir().expect("embedded rules"));
    let (catalog, rules) = measured(|| game::eu4::runtime_rules().expect("runtime catalog"));
    assert_eq!(rules.rule_hash(), rules::ir::RulesIr::shared_rule_hash(&ir));
    println!(
        "verified {} fields, {} schemas, {} symbols, hash {}",
        ir.fields.len(),
        ir.schemas.len(),
        ir.strings().len(),
        rules.rule_hash().to_hex()
    );
    println!("decode: {:.4} ms", display_millis(decode));
    println!("catalog: {:.4} ms", display_millis(catalog));
    println!("ready: {:.4} ms", display_millis(decode + catalog));
}

fn measure_technologies(entries: usize) {
    assert!(entries > 0);
    let mut host = AnalysisHost::with_ir(
        game::eu4::bootstrap_rules(),
        game::eu4::profile(),
        game::eu4::first_party_ir().expect("first-party IR"),
    );
    let id = DocumentId::new("file:///bench/common/technologies/levels.txt");
    for (version, power, suffix) in [(1, "ADM", false), (2, "DIP", true)] {
        let category = format!("monarch_power = {power}\r\n");
        let levels = "technology = { year = 1500 }\r\n".repeat(entries);
        let source = if suffix {
            levels + &category
        } else {
            category + &levels
        };
        if version == 1 {
            host.stage_open_document(id.clone(), version, source, None)
                .unwrap();
        } else {
            host.stage_document_text(&id, version, source).unwrap();
        }
        let snapshot = host.snapshot();
        let (elapsed, prepared) = measured(|| snapshot.prepare_document(&id).unwrap());
        assert!(host.commit_prepared_document(prepared));
        let snapshot = host.snapshot();
        let current = snapshot.document(&id).unwrap();
        let definitions = current.hir().unwrap().definitions();
        assert_eq!(definitions.len(), entries);
        let prefix = power.to_ascii_lowercase();
        for (ordinal, def) in definitions.iter().enumerate() {
            assert_eq!(def.kind.as_ref(), "technology");
            assert_eq!(def.name, format!("{prefix}_tech_cs_{ordinal}"));
            assert_eq!(
                current.hir().unwrap().syntax().text(def.selection_range),
                Some("technology")
            );
        }
        println!(
            "{}: {:.4} ms",
            if suffix { "last" } else { "first" },
            display_millis(elapsed)
        );
    }
    println!("verified {entries} technologies");
}

fn event_edit_host(fixture: &SyntheticWorkspace) -> AnalysisHost {
    let mut host = AnalysisHost::with_ir(
        game::eu4::bootstrap_rules(),
        game::eu4::profile(),
        game::eu4::first_party_ir().expect("first-party IR"),
    );
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&fixture.root),
    )]));
    host
}

// Probe every name in the same large shard. Compare disk lookups with
// the corresponding open documents, including the wrong event type.
fn measure_summaries(count: usize) {
    use rules::ir::SymbolFacts;

    assert!(count > 0);
    let fixture = SyntheticWorkspace::create(0);
    let events = fixture.event_path(0);
    let effects = fixture.root.join("common/scripted_effects/definitions.txt");
    fs::create_dir_all(effects.parent().unwrap()).unwrap();
    let names: Vec<_> = (0..count).map(|i| format!("pdc.{i}")).collect();
    let event_text: String = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let kind = if i % 2 == 0 { "country" } else { "province" };
            format!("{kind}_event = {{ id = {name} }}\n")
        })
        .collect();
    let effect_text: String = names
        .iter()
        .map(|name| format!("{name} = {{ add_prestige = $AMOUNT$ }}\n"))
        .collect();
    fs::write(&events, &event_text).unwrap();
    fs::write(&effects, &effect_text).unwrap();

    let mut disk = event_edit_host(&fixture);
    let (scan, report) = measured(|| disk.refresh_source_roots().unwrap());
    assert_eq!(report.indexed_files, 2);
    let snapshot = disk.snapshot();
    let ir = snapshot.ir();
    let event = ir.type_by_name("event").unwrap();
    let effect = ir.type_by_name("scripted_effect").unwrap();
    let kinds = ["country", "province"].map(|s| ir.strings.lookup_folded(s).unwrap());
    println!("scan: {:.4} ms", display_millis(scan));
    let mut open = event_edit_host(&fixture);
    let overlays = [(&events, event_text), (&effects, effect_text)].map(|(path, text)| {
        let id = document_id(path);
        open.open_document(id.clone(), 1, text, Some(AbsPath::normalize(path)))
            .unwrap();
        open.snapshot().document(&id).unwrap().hir_handle().unwrap()
    });
    let empty = index::WorkspaceIndex::empty();
    for (label, index, hir) in [
        ("disk", snapshot.index(), &[][..]),
        ("overlay", &empty, &overlays[..]),
    ] {
        let facts = index::IndexSymbolFacts::new(ir, index, hir);
        let (prepare, has) = measured(|| facts.type_member(event, &names[0]));
        assert!(has);
        let (subtypes, ()) = measured(|| {
            for (i, name) in names.iter().enumerate() {
                assert!(facts.type_subtype_member(event, kinds[i % 2], name));
                assert!(!facts.type_subtype_member(event, kinds[1 - i % 2], name));
            }
        });
        let (templates, ()) = measured(|| {
            for name in &names {
                assert_eq!(facts.template(effect, name).unwrap().name, *name);
            }
        });
        assert!(!facts.type_subtype_member(event, kinds[0], "PDC.0"));
        assert!(facts.template(effect, "PDC.0").is_none());
        for (metric, duration) in [
            ("prepare", prepare),
            ("subtypes", subtypes),
            ("templates", templates),
        ] {
            println!("{label} {metric}: {:.4} ms", display_millis(duration));
        }
    }
    println!("verified {count} event subtypes and templates");
}

// Use an event file supplied by the caller as read-only input. Edits are
// overlays in a disposable workspace with the same rules as the synthetic run.
fn measure_event_file(file: &Path) {
    let bytes = fs::read(file).expect("read event file");
    let (text, _) = vfs::DiskSourceEncoding::decode(&bytes, rules::SourceEncoding::Windows1252)
        .expect("decode event text");
    measure_event_edits(&text, EventSample::File);
}

enum EventSample {
    File,
    Callers(usize),
    Targets(usize),
}

fn measure_event_edits(text: &str, sample: EventSample) {
    let fixture = SyntheticWorkspace::create(1);
    let path = fixture.event_path(0);
    let id = document_id(&path);
    let open = |version, source| {
        let mut host = event_edit_host(&fixture);
        host.open_document(id.clone(), version, source, Some(AbsPath::normalize(&path)))
            .unwrap();
        host
    };
    let (initial, mut host) = measured(|| open(1, text.to_string()));
    let target = {
        let snapshot = host.snapshot();
        let hir = snapshot.document(&id).unwrap().hir().unwrap();
        match sample {
            EventSample::File => {}
            EventSample::Callers(count) => assert_eq!(hir.scope_dispatches().count(), count),
            EventSample::Targets(count) => assert_eq!(
                hir.definition_attributes()
                    .iter()
                    .filter(|a| a.capture.is_some())
                    .count(),
                count
            ),
        }
        hir.bare_values()
            .iter()
            .filter(|v| !v.quoted && v.value.parse::<i32>().is_ok())
            .min_by_key(|v| (v.range.start() as usize).abs_diff(text.len() / 2))
            .expect("event file must contain an integer value")
            .range
    };
    let range = target.start() as usize..target.end() as usize;
    let longer = if &text[range.clone()] == "11" {
        "12"
    } else {
        "11"
    };
    let mut times = [Duration::ZERO; 3];
    const EDITS: i64 = 10;
    for version in 2..=EDITS + 1 {
        let mut source = text.to_string();
        let replacement = if version % 2 == 0 { longer } else { "2" };
        source.replace_range(range.clone(), replacement);
        let (stage, ()) = measured(|| host.stage_document_text(&id, version, source).unwrap());
        let (prepare, prepared) = measured(|| host.snapshot().prepare_document(&id).unwrap());
        let (commit, ok) = measured(|| host.commit_prepared_document(prepared));
        assert!(ok);
        let snapshot = host.snapshot();
        let current = snapshot.document(&id).unwrap();
        assert_eq!(current.version(), Some(version));
        assert!(current.text()[range.start..].starts_with(replacement));
        if version >= EDITS {
            let cold = open(version, current.text().to_owned());
            assert!(current.hir() == cold.snapshot().document(&id).unwrap().hir());
        }
        for (time, elapsed) in times.iter_mut().zip([stage, prepare, commit]) {
            *time += elapsed;
        }
    }
    println!("open: {:.4} ms", display_millis(initial));
    println!(
        "verified {EDITS} edits at {} in {} bytes",
        range.start,
        text.len()
    );
    for (label, time) in ["stage", "prepare", "commit"].into_iter().zip(times) {
        println!("{label}: {:.4} ms", display_millis(time) / EDITS as f64);
    }
}

fn measure_overlay_edits(entries: usize) {
    assert!(entries > 0);
    let fixture = SyntheticWorkspace::create(1);
    let mut host = event_edit_host(&fixture);
    let path = fixture.event_path(0);
    let id = document_id(&path);
    let repeated = std::env::var_os("PDC_BENCH_REPEAT_TEXT").is_some();
    let mode = std::env::var("PDC_BENCH_EDIT_KIND").unwrap_or_else(|_| "missing".into());
    let effect = match mode.as_str() {
        "missing" | "template" => "perf_round = { P }",
        "argument" => "perf_round = { PERF_LIVE = 1 }",
        "scalar" => "add_prestige = 10",
        "rename" => "add_prestige = 1",
        _ => panic!("PDC_BENCH_EDIT_KIND must be missing, template, argument, scalar or rename"),
    };
    let live = matches!(mode.as_str(), "template" | "argument");
    if live {
        assert!(!repeated, "use PDC_BENCH_REPEAT_TEXT with the default mode");
        let path = fixture.root.join("common/scripted_effects/provider.txt");
        host.open_document(
            document_id(&path),
            1,
            "perf_round = { add_stability = $PERF_LIVE$ }".to_owned(),
            Some(AbsPath::normalize(&path)),
        )
        .unwrap();
    }
    let extra = std::env::var("PDC_BENCH_BROKEN_ROOTS").map_or(0, |n| {
        n.parse::<usize>()
            .expect("PDC_BENCH_BROKEN_ROOTS must be an integer")
    });
    let mut source: String = (0..entries)
        .map(|event| {
            let effect = if !repeated && event == entries / 2 {
                effect
            } else {
                "add_prestige = 1"
            };
            format!("country_event = {{ id = caller.{event} immediate = {{ {effect} }} }}\r\n")
        })
        .collect();
    // Recovery outside a closed event should not change its declarations.
    for i in 0..extra {
        source.push_str(&format!("extra_{i} = yes }}\r\n"));
    }
    host.stage_open_document(
        id.clone(),
        1,
        source.clone(),
        Some(AbsPath::normalize(&path)),
    )
    .unwrap();
    let prepared = host.snapshot().prepare_document(&id).unwrap();
    assert!(host.commit_prepared_document(prepared));
    let mut times = [Duration::ZERO; 3];
    const EDITS: i64 = 10;
    for version in 2..=EDITS + 1 {
        let (target, replacement) = match mode.as_str() {
            "argument" => ("PERF_LIVE = 1".to_owned(), format!("PERF_LIVE = {version}")),
            "scalar" => (
                effect.to_owned(),
                format!("add_prestige = {}", 10 + version),
            ),
            "rename" => (
                format!("id = caller.{} ", entries / 2),
                format!("id = changed.{version} "),
            ),
            _ => ("{ P }".to_owned(), format!("{{ P{version} }}")),
        };
        let updated = if repeated {
            source.clone()
        } else {
            source.replacen(&target, &replacement, 1)
        };
        let (stage, ()) = measured(|| host.stage_document_text(&id, version, updated).unwrap());
        let (prepare, prepared) = measured(|| host.snapshot().prepare_document(&id).unwrap());
        let (commit, ok) = measured(|| host.commit_prepared_document(prepared));
        assert!(ok);
        let snapshot = host.snapshot();
        let current = snapshot.document(&id).unwrap();
        assert_eq!(current.version(), Some(version));
        if repeated {
            assert_eq!(current.text(), source);
        } else {
            assert!(current.text().contains(&replacement));
        }
        let hir = current.hir().unwrap();
        assert_eq!(hir.definitions().len(), entries);
        assert_eq!(
            hir.references()
                .iter()
                .any(|r| r.kind.as_ref() == "scripted_effect" && r.name == "perf_round"),
            live
        );
        if mode == "rename" && !repeated {
            let name = format!("changed.{version}");
            assert!(
                hir.definitions().iter().any(|d| d.name == name
                    && hir.syntax().text(d.selection_range) == Some(name.as_str()))
            );
        }
        if extra > 0 {
            assert_eq!(hir.syntax().errors().len(), extra);
            assert_eq!(
                hir.properties().iter().filter(|p| p.top_level).count(),
                entries + extra
            );
        }
        for (time, elapsed) in times.iter_mut().zip([stage, prepare, commit]) {
            *time += elapsed;
        }
    }
    println!("edit kind {mode}");
    println!("verified {EDITS} edits among {entries} events, repeated text {repeated}");
    for (label, time) in ["stage", "prepare", "commit"].into_iter().zip(times) {
        println!("{label}: {:.4} ms", display_millis(time) / EDITS as f64);
    }
}

fn measure_flag_replay(count: usize) {
    use engine::{
        FileIndexShard, FlagWrite, FlagWriteMembership, SourceFileId, WorkspaceIndex,
        WorkspaceScanToken,
    };
    use std::sync::Arc;
    assert!(count > 0);
    let shard = |id: usize, name: String| {
        Arc::new(FileIndexShard {
            file_id: SourceFileId::new(id as u64),
            definitions: Vec::new(),
            references: Vec::new(),
            dynamic_definitions: Vec::new(),
            definition_attributes: Vec::new(),
            scope_dispatches: Some(Box::default()),
            flag_writes: vec![FlagWrite {
                kind: "country_flag".into(),
                name: name.into(),
                range: text::TextRange::empty(0),
            }],
            syntax_error_count: 0,
            reference_coverage_known: true,
        })
    };
    let shards = (0..count)
        .map(|id| shard(id, format!("flag_{id}")))
        .collect::<Vec<_>>();
    let (build, mut index) = measured(|| WorkspaceIndex::from_shards(shards.iter().cloned()));
    let updates = [shard(0, "replacement".to_owned()), Arc::clone(&shards[0])];
    let cancellation = WorkspaceScanToken::new();
    let priorities = Default::default();
    let (replay, ()) = measured(|| {
        for step in 0..64 {
            index
                .replace_replayed_shards_cancellable(
                    [Arc::clone(&updates[step % 2])],
                    &priorities,
                    &cancellation,
                )
                .unwrap();
            assert_eq!(
                index.flag_write_membership("country_flag", "replacement"),
                if step % 2 == 0 {
                    FlagWriteMembership::Literal
                } else {
                    FlagWriteMembership::Unknown
                }
            );
        }
    });
    assert_eq!(index, WorkspaceIndex::from_shards(shards));
    println!("verified 64 single-file updates among {count} flag writers");
    println!("initial build: {:.4} ms", display_millis(build));
    println!("flag replay: {:.4} ms", display_millis(replay));
}

fn measure_localisation_previews(count: usize) {
    use parser::{FileFormat, parse_shared};
    use std::fmt::Write;
    use transcode::{EscapeSet, encode_text};
    assert!(count > 0);
    let plain = "Build a new port and trade with nearby cities. $TRADE$";
    let readable = "与邻国贸易，修建新的港口。$TRADE$";
    let escaped = encode_text(readable, EscapeSet::Paratranz).unwrap();
    let long = "贸运".repeat(12_000);
    let encoded_long = encode_text(&long, EscapeSet::Paratranz).unwrap();
    let bounded = format!("{}…", "贸运".repeat(500));
    println!("preview count {count}");
    for (label, rows, raw, expected) in [
        ("plain", count, plain, plain),
        ("readable", count, readable, readable),
        ("escaped", count, &escaped, readable),
        ("long", count.min(128), &encoded_long, &bounded),
    ] {
        let mut text = String::from("l_english:\n");
        for i in 0..rows {
            writeln!(text, " port_{i}:0 \"{raw}\"").unwrap();
        }
        let text = std::sync::Arc::from(text);
        let (parse, parsed) = measured(|| parse_shared(FileFormat::Localisation, text));
        let (extract, previews) = measured(|| vfs::localisation_previews_from_parsed(&parsed));
        assert_eq!(previews.len(), rows);
        assert!(
            previews.iter().all(
                |(_, preview)| preview.language.as_deref() == Some("l_english")
                    && preview.value == expected
            )
        );
        println!("{label} parse: {:.3} ms", display_millis(parse));
        println!("{label} extract: {:.3} ms", display_millis(extract));
    }
}

// Keep a resident disk document and an identical overlay. Include a
// reference per row so release and cache costs reflect both sides.
fn measure_localisation_keys(count: usize) {
    use std::fmt::Write;
    assert!(count > 0);
    let fixture = SyntheticWorkspace::create(0);
    let directory = fixture.root.join("localisation");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("ports_l_english.yml");
    let mut text = String::from("\u{feff}l_english:\n");
    for i in 0..count {
        writeln!(text, " port_{i}:0 \"港口 $port_{}$\"", (i + 1) % count).unwrap();
    }
    fs::write(&path, &text).unwrap();
    let mut host = event_edit_host(&fixture);
    let (scan, report) = measured(|| host.refresh_source_roots().unwrap());
    assert_eq!(report.indexed_files, 1);
    let snapshot = host.snapshot();
    let (disk, original) = measured(|| engine::workspace_context_fingerprint(&snapshot));
    let id = document_id(&path);
    let (open, ()) = measured(|| {
        host.open_document(id.clone(), 1, text, Some(AbsPath::normalize(&path)))
            .unwrap()
    });
    let snapshot = host.snapshot();
    let hir = snapshot.document(&id).unwrap().hir_handle().unwrap();
    assert_eq!(hir.definitions().len(), count);
    assert_eq!(hir.references().len(), count);
    let (overlay, opened) = measured(|| engine::workspace_context_fingerprint(&snapshot));
    assert_eq!(original, opened);
    let (prepare, symbols) =
        measured(|| index::OverlaySymbols::new(snapshot.ir(), std::slice::from_ref(&hir)));
    let (lookup, ()) = measured(|| {
        for def in hir.definitions() {
            assert!(symbols.member("localisation", &def.name));
            assert!(matches!(
                symbols.template("localisation", &def.name),
                Some(None)
            ));
        }
        assert!(!symbols.member("localisation", "missing"));
    });
    println!("verified {count} localisation keys and references");
    for (label, time) in [
        ("scan", scan),
        ("disk context", disk),
        ("open", open),
        ("overlay context", overlay),
        ("prepare", prepare),
        ("lookup", lookup),
    ] {
        println!("{label}: {:.4} ms", display_millis(time));
    }
}
