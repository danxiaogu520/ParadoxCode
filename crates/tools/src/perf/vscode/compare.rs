//! Compare all captured responses first, then aggregate timings outside the editor.
use crate::{perf::median, report};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Host {
    server_sha256: String,
    source_sha256: Value,
    workspace_summary: Workspace,
    readiness_measurement: Option<String>,
    automatic_typing: Option<BTreeMap<String, Value>>,
    samples: Vec<Sample>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workspace {
    file_counts: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    phase: String,
    elapsed_ms: f64,
    at_ms: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resources {
    last_cpu_seconds: f64,
    peak_working_set_bytes: f64,
    peak_private_bytes: f64,
}

fn read(directory: &Path, label: &str, suffix: &str) -> Result<Value, String> {
    let file = directory.join(format!("host-{label}{suffix}.json"));
    let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .map_err(|e| format!("{}: {e}", file.display()))
}

fn stats(mut times: Vec<f64>) -> Value {
    if times.is_empty() {
        return Value::Null;
    }
    times.sort_by(f64::total_cmp);
    let n = times.len();
    let median = if n.is_multiple_of(2) {
        (times[n / 2 - 1] + times[n / 2]) / 2.0
    } else {
        times[n / 2]
    };
    json!({"n":n,"medianMs":median,"p95Ms":times[(95*n).div_ceil(100)-1],
        "maxMs":times[n-1],"under100ms":times.partition_point(|v| *v < 100.0)})
}

#[derive(Default)]
struct Runs {
    hashes: BTreeSet<String>,
    edited: Vec<f64>,
    first: Vec<f64>,
    repeated: Vec<f64>,
    stable: Vec<f64>,
    readiness: Vec<f64>,
    ready_at: Vec<f64>,
    first_provider: Vec<f64>,
    automatic: Vec<Option<BTreeMap<String, Value>>>,
    automatic_times: Vec<f64>,
    scenarios: BTreeMap<String, Vec<f64>>,
    cpu_seconds: Vec<f64>,
    working_mib: Vec<f64>,
    private_mib: Vec<f64>,
}

impl Runs {
    fn load(&mut self, directory: &Path, label: &str) -> Result<Host, String> {
        let report = read(directory, label, "")?;
        if report["status"] != "completed" {
            return Err(format!("{label} did not complete: {}", report["error"]));
        }
        let mut host: Host = serde_json::from_value(report).map_err(|e| format!("{label}: {e}"))?;
        let mut resources = read(directory, label, ".resources")?;
        let summary = resources
            .get_mut("summary")
            .ok_or_else(|| format!("missing resource summary for {label}"))?;
        let usage: Resources = serde_json::from_value(summary.take())
            .map_err(|e| format!("missing or invalid process samples for {label}: {e}"))?;
        self.cpu_seconds.push(usage.last_cpu_seconds);
        self.working_mib
            .push(usage.peak_working_set_bytes / 1_048_576.0);
        self.private_mib
            .push(usage.peak_private_bytes / 1_048_576.0);
        self.hashes.insert(host.server_sha256.clone());
        if let Some(typing) = &host.automatic_typing {
            for value in typing.values() {
                if value["responseObserved"] == true
                    && let Some(ms) = value["completionAfterMs"].as_f64()
                {
                    self.automatic_times.push(ms);
                }
            }
        }
        self.automatic.push(host.automatic_typing.take());
        for row in &host.samples {
            let (phase, ms) = (row.phase.as_str(), row.elapsed_ms);
            if phase == "workspace.ready-and-summary" {
                self.readiness.push(ms);
                self.ready_at.push(
                    row.at_ms
                        .ok_or_else(|| format!("{label}: missing readiness timestamp"))?,
                );
            } else if phase.ends_with(":provider-first") {
                self.first_provider.push(ms);
            } else if phase.contains(":edit-to-provider:") || phase.contains(":raw-after-edit:") {
                let round = phase
                    .rsplit_once(":round-")
                    .filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
                let (scenario, number) = round.unwrap_or((phase, "1"));
                if phase.contains(":edit-to-provider:") {
                    self.edited.push(ms);
                    if number == "1" {
                        self.first.push(ms);
                    } else {
                        self.repeated.push(ms);
                    }
                } else {
                    self.stable.push(ms);
                }
                self.scenarios.entry(scenario.into()).or_default().push(ms);
            }
        }
        Ok(host)
    }

    fn summary(self, labels: &[String]) -> Result<Value, String> {
        let scenarios = self
            .scenarios
            .into_iter()
            .map(|(k, v)| (k, stats(v)))
            .collect::<BTreeMap<_, _>>();
        Ok(json!({
            "labels":labels,"serverSha256":self.hashes,"edited":stats(self.edited),
            "firstRoundEdited":stats(self.first),"repeatedEdited":stats(self.repeated),
            "stable":stats(self.stable),"readiness":stats(self.readiness),
            "readyAt":stats(self.ready_at),"firstProvider":stats(self.first_provider),
            "automaticInputToLspResponse":stats(self.automatic_times),"scenarios":scenarios,
            "cpuSecondsMedian":median(&self.cpu_seconds)?,
            "peakWorkingSetMiBMedian":median(&self.working_mib)?,
            "peakPrivateMiBMedian":median(&self.private_mib)?,
            "automaticTyping":self.automatic,
        }))
    }
}

fn by_phase<'a>(
    responses: &'a Value,
    kind: &str,
) -> Result<BTreeMap<&'a str, Vec<&'a Value>>, String> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let rows = responses[kind]
        .as_array()
        .ok_or_else(|| format!("missing {kind} responses"))?;
    for row in rows {
        if let Some(phase) = row["phase"].as_str().filter(|p| !p.is_empty()) {
            groups.entry(phase).or_default().push(
                row.get("result")
                    .ok_or_else(|| format!("missing {kind} result for {phase}"))?,
            );
        }
    }
    Ok(groups)
}

#[derive(Default)]
struct Comparison {
    failures: Vec<Value>,
    extra: Vec<Value>,
    comparisons: Vec<Value>,
    responses: usize,
    items: usize,
}

impl Comparison {
    fn check(
        &mut self,
        directory: &Path,
        pair: [&str; 2],
        before: Host,
        after: Host,
    ) -> Result<(), String> {
        for (field, equal) in [
            (
                "readiness measurement protocol",
                before.readiness_measurement == after.readiness_measurement,
            ),
            ("sourceSha256", before.source_sha256 == after.source_sha256),
            (
                "indexed file counts",
                before.workspace_summary.file_counts == after.workspace_summary.file_counts,
            ),
        ] {
            if !equal {
                self.failures.push(json!({"pair":pair,"field":field}));
            }
        }
        let a = read(directory, pair[0], ".responses")?;
        let b = read(directory, pair[1], ".responses")?;
        for kind in ["raw", "provider"] {
            let left = by_phase(&a, kind)?;
            let right = by_phase(&b, kind)?;
            let phases = left
                .keys()
                .chain(right.keys())
                .copied()
                .collect::<BTreeSet<_>>();
            let missing: Vec<_> = phases
                .iter()
                .filter(|p| !left.contains_key(**p) || !right.contains_key(**p))
                .collect();
            if !missing.is_empty() {
                self.failures
                    .push(json!({"pair":pair,"kind":kind,"missing":missing}));
            }
            for (phase, original) in &left {
                let Some(candidate) = right.get(phase) else {
                    continue;
                };
                // The probe already removed template revisions. Keep every other
                // field and compare all repeated automatic requests in the phase.
                let expected = original[0];
                let equal = original.iter().chain(candidate).all(|r| *r == expected);
                let row = json!({"pair":pair,"kind":kind,"phase":phase});
                if !equal {
                    self.failures.push(row.clone());
                }
                let count = original.len().min(candidate.len());
                self.responses += count;
                self.items += count
                    * expected
                        .as_array()
                        .or_else(|| expected["items"].as_array())
                        .map_or(0, Vec::len);
                let mut observation = row.clone();
                observation["equal"] = json!(equal);
                self.comparisons.push(observation);
                if original.len() != candidate.len() {
                    let mut extra = row;
                    extra["baseline"] = json!(original.len());
                    extra["candidate"] = json!(candidate.len());
                    self.extra.push(extra);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn run(
    root: &Path,
    directory: &Path,
    baseline: &[String],
    candidate: &[String],
) -> Result<String, String> {
    let output = report::output(
        root,
        &directory.join("vscode-comparison.json"),
        "performance-results",
    )?;
    let mut old = Runs::default();
    let mut new = Runs::default();
    let mut comparison = Comparison::default();
    for (a, b) in baseline.iter().zip(candidate) {
        if [a, b].iter().any(|label| {
            label.is_empty()
                || !label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }) {
            return Err("use plain report labels".into());
        }
        comparison.check(
            directory,
            [a, b],
            old.load(directory, a)?,
            new.load(directory, b)?,
        )?;
    }
    if new.edited.is_empty() {
        return Err("no candidate edit-to-provider samples".into());
    }
    let after = new.summary(candidate)?;
    let under = |v: &Value| v.as_f64().is_some_and(|ms| ms < 100.0);
    let per_scenario = after["scenarios"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(phase, _)| phase.contains(":edit-to-provider:"))
        .all(|(_, row)| under(&row["p95Ms"]));
    let equal = comparison.failures.is_empty() && comparison.extra.is_empty();
    let mut result = json!({
        "baseline":old.summary(baseline)?,"candidate":after,
        "matchedResponses":comparison.responses,"comparedItems":comparison.items,"equal":equal,
        "failures":comparison.failures,"extraResponseCounts":comparison.extra,
        "comparisons":comparison.comparisons,
        "latencyTarget":{"targetMs":100,"allEditedUnderTarget":under(&after["edited"]["maxMs"]),
            "editedP95UnderTarget":under(&after["edited"]["p95Ms"]),
            "everyEditedScenarioP95UnderTarget":per_scenario}
    });
    report::write(&output, &result)?;
    result.as_object_mut().unwrap().remove("comparisons");
    let summary = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    if !equal {
        println!("{summary}");
        return Err(format!("editor responses differ; {}", output.display()));
    }
    Ok(summary)
}
