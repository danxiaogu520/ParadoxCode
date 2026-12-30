//! VS Code performance probes run against an explicitly selected editor and server.
//! Report comparison stays available without Node or an installed editor.
mod compare;
#[cfg(test)]
mod tests;

use crate::{args::Args, process, report};
use std::path::Path;

pub(super) const HELP: &str = "tools perf vscode run CONFIG [VARIANT [LABEL [OUTPUT_DIRECTORY]]]
tools perf vscode compare DIRECTORY --baseline LABEL... --candidate LABEL...
tools perf vscode stdio SOURCE.yml BEFORE AFTER [OTHER...]
tools perf vscode transcode SOURCE.yml [COPIES...]";

fn labels(args: &[String]) -> Result<(&[String], &[String]), String> {
    let Some((first, rest)) = args.split_first() else {
        return Err(HELP.into());
    };
    let i = rest
        .iter()
        .position(|arg| arg.starts_with('-'))
        .ok_or(HELP)?;
    let (a, remaining) = rest.split_at(i);
    let (second, b) = remaining.split_first().ok_or(HELP)?;
    if a.is_empty() || a.len() != b.len() || b.iter().any(|arg| arg.starts_with('-')) {
        return Err("supply matching --baseline and --candidate labels".into());
    }
    match (first.as_str(), second.as_str()) {
        ("--baseline", "--candidate") => Ok((a, b)),
        ("--candidate", "--baseline") => Ok((b, a)),
        _ => Err(HELP.into()),
    }
}

pub(super) fn execute(arguments: &[String]) -> Result<String, String> {
    let Some((command, args)) = arguments.split_first() else {
        return Ok(HELP.into());
    };
    if arguments
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
        || command == "help"
    {
        return Ok(HELP.into());
    }
    let split = args
        .iter()
        .position(|s| matches!(s.as_str(), "--candidate" | "--baseline"))
        .unwrap_or(args.len());
    let (options, groups) = args.split_at(split);
    let args = Args::parse(options, &["--root", "--repo"], &[])?;
    if !args.forwarded.is_empty() || (command != "compare" && !groups.is_empty()) {
        return Err(HELP.into());
    }
    let root = args.root()?;
    let root = dunce::simplified(&root);
    let mut params = args.positional;
    let script = match (command.as_str(), params.as_slice()) {
        ("compare", [directory]) => {
            let (baseline, candidate) = labels(groups)?;
            return compare::run(root, Path::new(directory), baseline, candidate);
        }
        ("run", [_config, ..]) if params.len() <= 4 => {
            if let Some(directory) = params.get_mut(3) {
                let path = report::output(root, Path::new(directory), "performance-results")?;
                *directory = dunce::simplified(&path).display().to_string();
            }
            "run.cjs"
        }
        ("stdio", [_, _, _, ..]) => "stdio.cjs",
        ("transcode", [_, ..]) => "transcode.cjs",
        _ => return Err(HELP.into()),
    };
    process::run(
        process::command("node")
            .arg(root.join("editors/vscode/test/perf").join(script))
            .args(params),
    )?;
    Ok(String::new())
}
