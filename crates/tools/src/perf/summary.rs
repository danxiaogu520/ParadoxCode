//! Render the performance workflow's Markdown summary from its saved reports.
use crate::args::Args;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const HELP: &str = "tools perf summary [REPORT_DIRECTORY] [--root REPOSITORY]";

#[derive(Deserialize)]
struct Pair {
    status: String,
    #[serde(default)]
    same_binary: bool,
    before_sha256: Option<String>,
    after_sha256: Option<String>,
    #[serde(default)]
    critical: BTreeMap<String, Comparison>,
}

#[derive(Deserialize)]
struct Comparison {
    within_session_statistic: String,
    samples_per_session: usize,
    median_before_ms: f64,
    median_after_ms: f64,
    median_delta_ms: f64,
    pairs_exceeding_both_limits: usize,
    pairs: usize,
}

#[derive(Deserialize)]
struct Suite {
    status: String,
    #[serde(default)]
    sessions: Vec<Session>,
    #[serde(default)]
    summary: BTreeMap<String, Latency>,
}

#[derive(Deserialize)]
struct Latency {
    median_ms: f64,
    n: usize,
}

#[derive(Deserialize)]
struct Session {
    #[serde(default)]
    soak: Soak,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Soak {
    completed_cycles: usize,
    last_minus_initial_bytes: Option<f64>,
    last_minus_first_window_ms: Option<f64>,
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn commit(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|text| text.trim().to_owned())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn render(directory: &Path) -> Result<String, String> {
    let report: Pair = read(&directory.join("pair.json"))?;
    let base = directory.join("baseline-commit.txt");
    let head = directory.join("candidate-commit.txt");
    // Local `perf pair` reports have binary identities but no CI checkout metadata.
    let has_commits = base.exists() || head.exists();
    let (before, after) = if has_commits {
        (commit(&base)?, commit(&head)?)
    } else {
        (
            report
                .before_sha256
                .ok_or("missing baseline commit or binary hash")?,
            report
                .after_sha256
                .ok_or("missing candidate commit or binary hash")?,
        )
    };
    let kind = if has_commits { "" } else { "binary " };
    let mut lines = vec![format!(
        "**Performance {}** comparing {kind}`{before:.12}` with {kind}`{after:.12}`.",
        report.status
    )];
    if report.same_binary {
        lines.push("\nBoth executables have the same SHA-256 (A/A calibration).".into());
    } else if has_commits && before == after {
        lines.push(
            "\nBoth executables were built from the same commit (same-source calibration).".into(),
        );
    }
    if !report.critical.is_empty() {
        lines.push("\n| Operation | Statistic | Baseline | Candidate | Median paired change | Pairs over limits |".into());
        lines.push("|---|---|---:|---:|---:|---:|".into());
    }
    for (name, row) in report.critical {
        lines.push(format!(
            "| {name} | {} (n={}) | {:.2} ms | {:.2} ms | {:+.2} ms | {}/{} |",
            row.within_session_statistic,
            row.samples_per_session,
            row.median_before_ms,
            row.median_after_ms,
            row.median_delta_ms,
            row.pairs_exceeding_both_limits,
            row.pairs,
        ));
    }

    let soak = directory.join("soak.json");
    if soak.is_file() {
        let suite: Suite = read(&soak)?;
        lines.push(format!("\n**Long session {}**", suite.status));
        for Session { soak } in suite.sessions {
            lines.push(format!(
                "\n{} edit/close cycles completed.",
                soak.completed_cycles
            ));
            if let Some(bytes) = soak.last_minus_initial_bytes {
                lines.push(format!(
                    "Working set changed by {:+.1} MiB.",
                    bytes / 1_048_576.0
                ));
            }
            if let Some(ms) = soak.last_minus_first_window_ms {
                lines.push(format!(
                    "Last-edit median changed by {ms:+.2} ms from the first to the last window."
                ));
            }
        }
    }
    let large = directory.join("large-files.json");
    if large.is_file() {
        let suite: Suite = read(&large)?;
        lines.push(format!("\n**Large-file edits {}**", suite.status));
        for name in [
            "round/open-to-first-completion",
            "round/last-edit-to-completion",
        ] {
            if let Some(row) = suite.summary.get(name) {
                lines.push(format!(
                    "\n{name}: {:.2} ms median ({} trials).",
                    row.median_ms, row.n
                ));
            }
        }
    }
    Ok(lines.join("\n"))
}

pub(super) fn execute(arguments: &[String]) -> Result<String, String> {
    let args = Args::parse(arguments, &["--repo", "--root"], &[])?;
    if args.help() {
        return Ok(HELP.into());
    }
    let directory = match args.positional.as_slice() {
        [] => args.root()?.join("target/performance-results"),
        [directory] => PathBuf::from(directory),
        _ => return Err(HELP.into()),
    };
    if !args.forwarded.is_empty() {
        return Err(HELP.into());
    }
    render(&directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_ci_rows_and_optional_suites_even_when_a_run_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("baseline-commit.txt"), "0123456789abcdef\n").unwrap();
        fs::write(dir.join("candidate-commit.txt"), "0123456789abcdef\r\n").unwrap();
        crate::report::write(
            &dir.join("pair.json"),
            &json!({
                "status":"regression",
                "critical":{"startup/fresh-ready":{
                    "within_session_statistic":"median_ms","samples_per_session":2,
                    "median_before_ms":10,"median_after_ms":26.25,
                    "median_delta_ms":12.5,"pairs_exceeding_both_limits":3,"pairs":4
                }}
            }),
        )
        .unwrap();
        crate::report::write(&dir.join("soak.json"),&json!({"status":"failed","sessions":[
            {"soak":{"completed_cycles":90,"last_minus_initial_bytes":-1572864,"last_minus_first_window_ms":0.75}},
            {}
        ]})).unwrap();
        crate::report::write(
            &dir.join("large-files.json"),
            &json!({"status":"passed",
            "summary":{"round/last-edit-to-completion":{"median_ms":7.25,"n":6}}}),
        )
        .unwrap();
        let text = render(dir).unwrap();
        assert!(text.contains("same-source calibration"));
        assert!(text.contains(
            "| startup/fresh-ready | median_ms (n=2) | 10.00 ms | 26.25 ms | +12.50 ms | 3/4 |"
        ));
        assert!(text.contains("**Long session failed**\n\n90 edit/close cycles completed.\nWorking set changed by -1.5 MiB."));
        assert!(text.contains("changed by +0.75 ms"));
        assert!(text.contains("\n0 edit/close cycles completed."));
        assert!(text.ends_with("round/last-edit-to-completion: 7.25 ms median (6 trials)."));
    }

    #[test]
    fn local_pairs_use_hashes_and_report_invalid_input_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let args = [dir.display().to_string()];
        assert!(execute(&args).unwrap_err().contains("pair.json"));
        crate::report::write(
            &dir.join("pair.json"),
            &json!({
                "status":"passed","same_binary":true,
                "before_sha256":"0123456789abcdef","after_sha256":"0123456789abcdef"
            }),
        )
        .unwrap();
        let text = execute(&args).unwrap();
        assert!(text.contains("A/A calibration"));
        assert!(text.contains("0123456789ab"));
        assert!(!text.contains("cdef"));
        assert!(!text.contains("Long session"));
        fs::write(dir.join("soak.json"), "{").unwrap();
        assert!(execute(&args).unwrap_err().contains("soak.json"));
    }
}
