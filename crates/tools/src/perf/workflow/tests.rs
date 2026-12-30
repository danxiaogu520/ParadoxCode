use super::bench_metrics;

#[test]
fn status_loads_a_machine_local_toml_document() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("target/perf");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.local.toml");
    std::fs::write(
        &path,
        "# Local control\ncontrol_repo = '/mnt/c/repo path'\ncontrol_rules = '/mnt/c/rules'\n",
    )
    .unwrap();
    let args = ["--root".into(), temp.path().display().to_string()];
    let status = super::execute("status", &args).unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["configuration"]["control_repo"], "/mnt/c/repo path");
    assert_eq!(status["configuration"]["control_rules"], "/mnt/c/rules");
    let permanent = temp.path().join("crates/tools");
    std::fs::create_dir_all(&permanent).unwrap();
    let settings = permanent.join("config.local.toml");
    std::fs::write(&settings, "control_repo = '/local/preferred'\n").unwrap();
    let status = super::execute("status", &args).unwrap();
    assert!(status.contains("/local/preferred"));
    let mut explicit = args.to_vec();
    explicit.extend(["--config".into(), path.display().to_string()]);
    assert!(
        super::execute("status", &explicit)
            .unwrap()
            .contains("/mnt/c/repo path")
    );
    std::fs::write(settings, "control_repo = ").unwrap();
    assert!(
        super::execute("status", &args)
            .unwrap_err()
            .contains("config.local.toml")
    );
}

#[test]
fn partial_owned_inventory_fails_even_if_all_repetitions_are_identical() {
    let metrics = bench_metrics(
        "Running benches/interactive.rs (target/release/deps/interactive_queries-bac1)\nhover first: 1 ms\n",
    )
    .unwrap();
    assert!(super::validate_bench_inventory(&metrics, &[]).is_err());
    assert!(
        super::validate_bench_inventory(
            &Default::default(),
            &["--bench".into(), "quoted_queries".into()]
        )
        .is_err()
    );
}

#[test]
fn benchmark_metrics_accept_plain_and_colored_cargo_output() {
    let plain = "     Running benches/cache.rs (target/release/deps/index_cache-123)\nload: 1.25 ms\n     Running benches/workspace.rs (target/release/deps/synthetic_workspace-456)\nload: 2 ms\n";
    // Cargo colors `Running` separately, placing a reset before ` benches/`.
    let colored = plain
        .replace("Running", "\x1b[1m\x1b[92mRunning\x1b[0m")
        .replace("load:", "\x1b[32mload:\x1b[0m")
        .replace('\n', "\r\n");
    let expected = std::collections::BTreeMap::from([
        ("index_cache/load".to_owned(), 1.25),
        ("synthetic_workspace/load".to_owned(), 2.0),
    ]);
    assert_eq!(bench_metrics(plain).unwrap(), expected);
    assert_eq!(bench_metrics(&colored).unwrap(), expected);
}

#[test]
fn benchmark_metrics_keep_target_names_across_source_renames() {
    let windows = "Running benches\\quoted.rs (C:\\repo with spaces\\target\\release\\deps\\quoted_queries-0ac3bdef.exe)\nload: 2 ms\n";
    let unix = "Running benches/quoted.rs (target/release/deps/quoted_queries-1234)\nload: 2 ms\n";
    for log in [windows, unix] {
        assert_eq!(bench_metrics(log).unwrap()["quoted_queries/load"], 2.0);
    }
}

#[test]
fn benchmark_metrics_fall_back_to_source_paths_for_legacy_logs() {
    for path in [
        "benches/fixture.rs",
        "benches\\fixture.rs",
        "crates/engine/benches/fixture.rs",
        "C:\\repo with spaces\\benches\\fixture.rs",
    ] {
        let log = format!("  Running\t{path} (target/bench)\n load: 3.5 ms\n");
        assert_eq!(bench_metrics(&log).unwrap()["fixture/load"], 3.5);
    }
}

#[test]
fn benchmark_metrics_reject_missing_or_stale_target_identity() {
    for log in [
        "load: 1 ms\n",
        "Running benches/fixture.rs (target/release/deps/fixture-123)\nload: 1 ms\nRunning unittests src/lib.rs (target/release/deps/lib-456)\nother: 2 ms\n",
    ] {
        assert_eq!(
            bench_metrics(log).unwrap_err(),
            "benchmark metric has no target identity"
        );
    }
}

#[test]
fn benchmark_metrics_reject_duplicate_metrics() {
    let log =
        "Running benches/fixture.rs (target/release/deps/fixture-123)\nload: 1 ms\nload: 2 ms\n";
    assert_eq!(
        bench_metrics(log).unwrap_err(),
        "duplicate benchmark metric fixture/load"
    );
}

#[test]
fn benchmark_metrics_do_not_invent_measurements() {
    assert!(bench_metrics("Finished `bench` profile\nRunning benches/fixture.rs (target/release/deps/fixture-123)\n").is_err());
    assert!(bench_metrics("Running benches/fixture.rs (target/fixture)\nok: 1 ms\nhover: cold 3 ms, warm 0.3 ms/query\n").is_err());
}
