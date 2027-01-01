//! Editor-neutral quick-fix queries.
//!
//! Diagnostics remain the single source of semantic truth.  This query projects the
//! edits attached to those diagnostics into a bounded range-filtered result for protocol or CLI
//! adapters.

use engine::{AnalysisSnapshot, DocumentId};
use text::TextRange;

use crate::diagnostics::diagnostics_with_cancellation;
use crate::types::{CancellationToken, Cancelled, Diagnostic, QuickFix};

/// Maximum number of edits returned for one editor request.
pub const MAX_QUICK_FIXES: usize = 64;

/// One proposed edit paired with the diagnostic that motivated it, so protocol
/// adapters can associate code actions with their published diagnostics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodeFix {
    /// The edit to apply.
    pub fix: QuickFix,
    /// The diagnostic the edit resolves, in editor-neutral form.
    pub diagnostic: Diagnostic,
}

/// Returns proposed fixes for one open document, optionally restricted to an editor range.
pub fn quick_fixes_with_cancellation(
    snapshot: &AnalysisSnapshot,
    document: &DocumentId,
    range: Option<TextRange>,
    cancellation: &CancellationToken,
) -> Result<Vec<CodeFix>, Cancelled> {
    cancellation.checkpoint()?;
    let diagnostics = diagnostics_with_cancellation(snapshot, document, cancellation)?;
    quick_fixes_for_diagnostics(diagnostics, range, cancellation)
}

/// Projects individual actions after the client's severity policy has
/// removed hidden diagnostics. Hidden actions consume no result slots.
pub fn quick_fixes_for_diagnostics(
    diagnostics: Vec<Diagnostic>,
    range: Option<TextRange>,
    cancellation: &CancellationToken,
) -> Result<Vec<CodeFix>, Cancelled> {
    let mut fixes = Vec::new();
    for diagnostic in diagnostics {
        for fix in &diagnostic.fixes {
            cancellation.checkpoint()?;
            if range.is_none_or(|requested| {
                ranges_intersect(fix.range, requested)
                    || ranges_intersect(diagnostic.range, requested)
            }) {
                fixes.push(CodeFix {
                    fix: fix.clone(),
                    diagnostic: diagnostic.clone(),
                });
                if fixes.len() == MAX_QUICK_FIXES {
                    return Ok(fixes);
                }
            }
        }
    }
    Ok(fixes)
}

/// Select only unconditional, non-conflicting edits for the whole document.
/// Collapse identical edits and omit every member of an overlapping group.
/// Adjacent replacements are fine. Two inserts at one point are ambiguous.
#[must_use]
pub fn safe_fixes(diagnostics: &[Diagnostic]) -> Vec<&QuickFix> {
    let mut edits = diagnostics
        .iter()
        .flat_map(|d| &d.fixes)
        .filter(|fix| fix.applicability == crate::FixApplicability::Safe)
        .collect::<Vec<_>>();
    edits.sort_unstable_by_key(|fix| (fix.range.start(), fix.range.end(), &fix.new_text));
    edits.dedup_by(|a, b| a.range == b.range && a.new_text == b.new_text);
    let mut result = Vec::new();
    let mut remaining = edits.into_iter().peekable();
    while let Some(first) = remaining.next() {
        let mut end = first.range.end();
        let mut conflict = false;
        while let Some(next) = remaining
            .next_if(|next| next.range.start() < end || next.range.start() == first.range.start())
        {
            conflict = true;
            end = end.max(next.range.end());
        }
        if !conflict {
            result.push(first);
        }
    }
    result
}

fn ranges_intersect(left: TextRange, right: TextRange) -> bool {
    if left.is_empty() || right.is_empty() {
        let position = if left.is_empty() {
            left.start()
        } else {
            right.start()
        };
        return position >= left.start()
            && position <= left.end()
            && position >= right.start()
            && position <= right.end();
    }
    left.start() < right.end() && right.start() < left.end()
}

#[cfg(test)]
mod tests {
    use super::ranges_intersect;
    use text::TextRange;

    fn range(start: u32, end: u32) -> TextRange {
        TextRange::new(start, end).expect("valid range")
    }

    #[test]
    fn range_filter_handles_carets_and_half_open_ranges() {
        assert!(ranges_intersect(range(3, 7), range(5, 5)));
        assert!(ranges_intersect(range(3, 7), range(7, 7)));
        assert!(!ranges_intersect(range(3, 7), range(8, 8)));
        assert!(ranges_intersect(range(3, 7), range(6, 9)));
        assert!(!ranges_intersect(range(3, 7), range(7, 9)));
    }
}
