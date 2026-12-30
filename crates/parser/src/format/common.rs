use text::TextRange;
use unicode_width::UnicodeWidthChar;

const LINE_WIDTH: usize = 120;
const TAB_WIDTH: usize = 4;

/// Why formatting did not produce edits.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FormatSkipReason {
    /// The parser reported an error, so a rewrite cannot be proven safe.
    UnsafeSyntax,
    /// The canonical output failed structural, token, or idempotence validation.
    SafetyValidationFailed,
}

/// A single source edit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEdit {
    /// Source range to replace.
    pub range: TextRange,
    /// Replacement text.
    pub replacement: String,
}

/// Formatter result that can safely contain no edits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatResult {
    /// Safe, non-overlapping edits in source order.
    pub edits: Vec<TextEdit>,
    /// Explicit reason when formatting was skipped.
    pub skipped: Option<FormatSkipReason>,
}

pub(super) fn skipped(reason: FormatSkipReason) -> FormatResult {
    FormatResult {
        edits: Vec::new(),
        skipped: Some(reason),
    }
}

pub(super) fn fits_line(line: &str) -> bool {
    fitting_column(0, line).is_some()
}

/// Continue measuring the row from a previously measured column. A tab
/// moves to the next stop, so widths cannot simply be added.
pub(super) fn fitting_column(mut column: usize, line: &str) -> Option<usize> {
    if column > LINE_WIDTH {
        return None;
    }
    for c in line.chars() {
        column += match c {
            '\r' | '\n' => return None,
            '\t' => TAB_WIDTH - column % TAB_WIDTH,
            ' '..='~' => 1,
            _ => UnicodeWidthChar::width(c).unwrap_or(0),
        };
        if column > LINE_WIDTH {
            return None;
        }
    }
    Some(column)
}

pub(super) fn contains_line_break(text: &str) -> bool {
    memchr::memchr2(b'\r', b'\n', text.as_bytes()).is_some()
}
