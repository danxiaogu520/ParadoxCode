//! Interpret directives on parser comment tokens. Source-level decisions
//! precede workspace overrides so that a disabled rule cannot make a useful
//! directive look redundant to another contributor.
use super::{Finding, Reason};
use crate::{CancellationToken, Cancelled, DiagnosticCode as Code, FixApplicability, QuickFix};
use parser::{ParsedFile, TokenKind};
use rustc_hash::FxHashMap;
use text::TextRange;

#[derive(Clone, Copy)]
struct Directive<'a> {
    range: TextRange,
    selector: &'a str,
    start: u32,
    end: u32,
    single: bool,
    has_note: bool,
}

pub(super) fn apply(
    parsed: &ParsedFile,
    values: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let issues = filter(parsed, values, |d| (d.code, d.range), cancel)?;
    if !issues.is_empty() {
        values.extend(issues);
        values.sort_by_key(|d| (d.range.start(), d.range.end(), d.code, d.severity));
    }
    Ok(())
}

/// Filter an ordered result set. The full document pass also publishes
/// invalid and unused directives. Subset views must ignore those hints.
pub(crate) fn filter<T>(
    parsed: &ParsedFile,
    values: &mut Vec<T>,
    location: impl Fn(&T) -> (Code, TextRange),
    cancel: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    let source = parsed.source();
    if !source.contains("pdc-") {
        return Ok(Vec::new());
    }
    let mut directives: Vec<Directive<'_>> = Vec::new();
    let mut pending = FxHashMap::<&str, Vec<usize>>::default();
    let mut issues = Vec::new();
    let line_starts = std::cell::LazyCell::new(|| {
        let mut starts = vec![0];
        for (index, byte) in source.bytes().enumerate() {
            if byte == b'\n' || (byte == b'\r' && source.as_bytes().get(index + 1) != Some(&b'\n'))
            {
                starts.push((index + 1) as u32);
            }
        }
        starts
    });
    for tokens in parsed.tokens().chunks(1024) {
        cancel.checkpoint()?;
        for token in tokens.iter().filter(|t| t.kind() == TokenKind::Comment) {
            let range = token.range();
            let Some(raw) = parsed.text(range).and_then(|text| text.strip_prefix('#')) else {
                continue;
            };
            let raw = raw.trim_start();
            if !raw.starts_with("pdc-") {
                continue;
            }
            let (body, note) = raw
                .split_once('#')
                .map_or((raw, false), |(body, _)| (body, true));
            let mut words = body.split_whitespace();
            let op = words.next().unwrap_or_default();
            let selector = words.next().unwrap_or_default();
            let invalid = || {
                Finding::at(
                    Code::InvalidSuppression,
                    range,
                    Reason::BadDirective {
                        directive: body.trim().chars().take(160).collect(),
                    },
                )
            };
            if !Code::valid_selector(selector) || words.next().is_some() {
                issues.push(invalid());
                continue;
            }
            let line = line_starts
                .partition_point(|&start| start <= range.start())
                .saturating_sub(1);
            let at = |index: usize| line_starts.get(index).copied().unwrap_or(u32::MAX);
            let (start, end) = match op {
                "pdc-ignore" => (at(line), at(line + 1)),
                "pdc-ignore-next-line" => (at(line + 1), at(line + 2)),
                "pdc-disable" => {
                    pending.entry(selector).or_default().push(directives.len());
                    (at(line + 1), u32::MAX)
                }
                "pdc-enable" => {
                    if let Some(i) = pending.get_mut(selector).and_then(Vec::pop) {
                        directives[i].end = at(line);
                    } else {
                        issues.push(invalid());
                    }
                    continue;
                }
                _ => {
                    issues.push(invalid());
                    continue;
                }
            };
            directives.push(Directive {
                range,
                selector,
                start,
                end,
                single: op != "pdc-disable",
                has_note: note,
            });
        }
    }
    // Ranges are in source order. Index each code once and track the
    // already-covered prefix to avoid quadratic work on nested disables.
    let mut by_code = FxHashMap::<Code, Vec<(u32, usize)>>::default();
    for (i, d) in values.iter().enumerate() {
        let (code, range) = location(d);
        by_code.entry(code).or_default().push((range.start(), i));
    }
    let mut hidden = vec![false; values.len()];
    let mut used = vec![false; directives.len()];
    for (code, positions) in by_code {
        let mut covered = 0;
        for (i, d) in directives.iter().enumerate() {
            if !code.matches(d.selector) {
                continue;
            }
            let lo = positions.partition_point(|p| p.0 < d.start);
            let hi = positions.partition_point(|p| p.0 < d.end);
            if hi > lo {
                used[i] = true;
                for &(_, slot) in &positions[lo.max(covered).min(hi)..hi] {
                    hidden[slot] = true;
                }
                covered = covered.max(hi);
            }
        }
    }
    let mut flags = hidden.into_iter();
    values.retain(|_| !flags.next().unwrap_or(false));
    for (d, used) in directives.into_iter().zip(used) {
        if used {
            continue;
        }
        let mut issue = Finding::at(
            Code::UnusedSuppression,
            d.range,
            Reason::UnusedDirective {
                selector: d.selector.to_owned(),
            },
        );
        // Preserve explanations and paired disable/enable blocks.
        if d.single && !d.has_note {
            issue.fixes.push(
                QuickFix::replace(Reason::RemoveDirective, d.range, String::new())
                    .with_applicability(FixApplicability::Safe),
            );
        }
        issues.push(issue);
    }
    Ok(issues)
}
