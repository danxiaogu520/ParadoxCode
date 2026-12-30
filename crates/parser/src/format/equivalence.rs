use super::common::TextEdit;
use super::script::{parse_quoted_payload, quoted_script};
use crate::{ParsedFile, TokenKind};
use text::TextRange;

/// Validate structure and token changes while optionally emitting edits.
/// A nested quoted script must pass the same checks but its edits belong
/// to the enclosing token. A failed check discards every pending edit.
pub(super) fn validate(
    original: &ParsedFile,
    formatted: &ParsedFile,
    depth: usize,
    mut edits: Option<&mut Vec<TextEdit>>,
) -> Option<()> {
    if original.format() != formatted.format()
        || !formatted.errors().is_empty()
        || original.tokens().len() != formatted.tokens().len()
        || !original.tree().same_shape(formatted.tree())
    {
        return None;
    }
    let mut before_end = 0;
    let mut after_end = 0;
    for (before, after) in original.tokens().iter().zip(formatted.tokens()) {
        if before.kind() != after.kind() {
            return None;
        }
        let before_start = before.range().start() as usize;
        let after_start = after.range().start() as usize;
        if before_start < before_end || after_start < after_end {
            return None;
        }
        if let Some(edits) = &mut edits {
            push_changed_range(
                edits,
                original.source(),
                before_end,
                before_start,
                formatted.source().get(after_end..after_start)?,
            )?;
        }
        before_end = before.range().end() as usize;
        after_end = after.range().end() as usize;
        let before_text = original.text(before.range())?;
        let after_text = formatted.text(after.range())?;
        if before_text == after_text {
            continue;
        }
        if before.kind() == TokenKind::Quoted
            && let Some(before_script) = quoted_script(before_text, depth)
        {
            let after_script = parse_quoted_payload(after_text)?;
            validate(&before_script, &after_script, depth.saturating_add(1), None)?;
        } else if super::script::canonical_keyword(before_text) != after_text
            && !super::paths::is_asset_path_normalization(before_text, after_text)
        {
            return None;
        }
        if let Some(edits) = &mut edits {
            push_minimal_token_edit(edits, before_text, after_text, before_start)?;
        }
    }
    if let Some(edits) = edits {
        push_changed_range(
            edits,
            original.source(),
            before_end,
            original.source().len(),
            formatted.source().get(after_end..)?,
        )?;
    }
    Some(())
}

fn push_changed_range(
    edits: &mut Vec<TextEdit>,
    source: &str,
    start: usize,
    end: usize,
    replacement: &str,
) -> Option<()> {
    if source.get(start..end)? == replacement {
        return Some(());
    }
    edits.push(TextEdit {
        range: text_range(start, end)?,
        replacement: replacement.to_owned(),
    });
    Some(())
}

fn push_minimal_token_edit(
    edits: &mut Vec<TextEdit>,
    before: &str,
    after: &str,
    absolute_start: usize,
) -> Option<()> {
    let mut prefix = text::common_prefix_bytes(before, after);
    while prefix > 0 && (!before.is_char_boundary(prefix) || !after.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let max_suffix = before.len().min(after.len()).saturating_sub(prefix);
    let mut suffix = before
        .bytes()
        .rev()
        .zip(after.bytes().rev())
        .take(max_suffix)
        .take_while(|(left, right)| left == right)
        .count();
    while suffix > 0
        && (!before.is_char_boundary(before.len() - suffix)
            || !after.is_char_boundary(after.len() - suffix))
    {
        suffix -= 1;
    }

    let start = absolute_start.checked_add(prefix)?;
    let end = absolute_start.checked_add(before.len().saturating_sub(suffix))?;
    let replacement_end = after.len().saturating_sub(suffix);
    edits.push(TextEdit {
        range: text_range(start, end)?,
        replacement: after.get(prefix..replacement_end)?.to_owned(),
    });
    Some(())
}

fn text_range(start: usize, end: usize) -> Option<TextRange> {
    TextRange::new(u32::try_from(start).ok()?, u32::try_from(end).ok()?)
}
