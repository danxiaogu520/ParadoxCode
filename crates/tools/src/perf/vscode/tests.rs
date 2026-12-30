use super::execute;
use crate::report;
use serde_json::{Value, json};
use std::path::Path;

fn fixture(dir: &Path, label: &str) {
    // The aggregate p95 passes, but the one slower scenario must still fail its target.
    let mut samples: Vec<_> = (1..=20)
        .map(|n| {
            json!({
                "phase":format!("a:edit-to-provider:x:round-{n}"),"elapsedMs":n
            })
        })
        .collect();
    samples.push(json!({"phase":"b:edit-to-provider:y","elapsedMs":100}));
    let host = json!({
        "status":"completed","serverSha256":label,"readinessMeasurement":"indexed",
        "sourceSha256":{"event":"hash"},"workspaceSummary":{"fileCounts":{"total":2}},
        "samples":samples,"automaticTyping":{"event":{"responseObserved":true,"completionAfterMs":92.43040000000019}}
    });
    std::fs::write(
        dir.join(format!("host-{label}.json")),
        format!("\u{feff}{host}"),
    )
    .unwrap();
    report::write(&dir.join(format!("host-{label}.resources.json")),&json!({
        "summary":{"lastCpuSeconds":0.75,"peakWorkingSetBytes":2097152,"peakPrivateBytes":1048576}
    })).unwrap();
    report::write(&dir.join(format!("host-{label}.responses.json")),&json!({
        "raw":[{"phase":"automatic", "result":{"isIncomplete":false,"items":[1,2]}},{"result":null}],
        "provider":[{"phase":"complete","result":[{"label":"a"},{"label":"b"}]}]
    })).unwrap();
}

fn compare(root: &Path, dir: &Path) -> Result<String, String> {
    execute(&[
        "compare".into(),
        "--root".into(),
        root.display().to_string(),
        dir.display().to_string(),
        "--baseline".into(),
        "old".into(),
        "--candidate".into(),
        "new".into(),
    ])
}

#[test]
fn compare_checks_all_fields_and_counts_independently_of_latency() {
    let temp = tempfile::tempdir().unwrap();
    // Windows TEMP may use an 8.3 alias. Use the same spelling as Args::root.
    let root = temp.path().canonicalize().unwrap();
    let dir = dunce::simplified(&root).join("target/performance-results/test");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["old", "new"] {
        fixture(&dir, name);
    }
    let output = dir.join("vscode-comparison.json");
    let summary: Value = serde_json::from_str(&compare(&root, &dir).unwrap()).unwrap();
    assert!(summary.get("comparisons").is_none());
    let result = report::json(&output).unwrap();
    assert_eq!(result["equal"], true);
    assert_eq!(result["comparedItems"], 4);
    assert_eq!(result["matchedResponses"], 2);
    let candidate = &result["candidate"];
    assert_eq!(candidate["edited"]["p95Ms"], 20.0);
    assert_eq!(candidate["firstRoundEdited"]["n"], 2);
    assert_eq!(candidate["repeatedEdited"]["n"], 19);
    assert_eq!(
        candidate["automaticInputToLspResponse"]["medianMs"],
        92.43040000000019
    );
    assert_eq!(candidate["peakWorkingSetMiBMedian"], 2.0);
    assert_eq!(result["latencyTarget"]["editedP95UnderTarget"], true);
    assert_eq!(
        result["latencyTarget"]["everyEditedScenarioP95UnderTarget"],
        false
    );

    let file = dir.join("host-new.responses.json");
    let mut responses = report::json(&file).unwrap();
    let mut additional = responses["raw"][0].clone();
    additional["result"]["isIncomplete"] = json!(true);
    responses["raw"].as_array_mut().unwrap().push(additional);
    responses["provider"][0]["result"]
        .as_array_mut()
        .unwrap()
        .reverse();
    report::write(&file, &responses).unwrap();
    assert!(compare(&root, &dir).is_err());
    let result = report::json(&output).unwrap();
    assert_eq!(result["equal"], false);
    assert_eq!(result["extraResponseCounts"][0]["candidate"], 2);
    assert_eq!(result["failures"].as_array().unwrap().len(), 2);
}

#[test]
fn compare_rejects_unpaired_labels_and_out_of_tree_reports() {
    for args in [
        vec!["--baseline", "a", "--candidate", "b", "c"],
        vec!["--baseline", "a", "--baseline", "b"],
        vec!["--baseline", "a", "--candidate"],
    ] {
        assert!(super::labels(&args.into_iter().map(String::from).collect::<Vec<_>>()).is_err());
    }
    let temp = tempfile::tempdir().unwrap();
    assert!(
        compare(temp.path(), temp.path())
            .unwrap_err()
            .contains("generated output")
    );
    assert!(!temp.path().join("vscode-comparison.json").exists());
}

#[test]
fn help_lists_the_shipped_probes_without_launching_an_editor() {
    let help = crate::perf::execute(&["--help".into()]).unwrap();
    for action in ["run", "compare", "stdio", "transcode"] {
        assert!(help.contains(&format!("tools perf vscode {action}")));
        assert!(execute(&[action.into(), "--help".into()]).is_ok());
    }
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../editors/vscode/test/perf");
    for file in [
        "active.cjs",
        "probe.cjs",
        "run.cjs",
        "stdio.cjs",
        "transcode.cjs",
        "config.example.json",
    ] {
        assert!(folder.join(file).is_file(), "missing {file}");
    }
}
