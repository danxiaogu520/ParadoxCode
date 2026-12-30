use lsp_types::{Range as LspRange, TextDocumentContentChangeEvent};
use std::borrow::Cow;
use text::{LineIndex, Position, TextRange};

use crate::protocol::RpcError;
use crate::{INVALID_PARAMS, MAX_DOCUMENT_BYTES};

pub(crate) fn lsp_range_to_text_range(
    range: &LspRange,
    index: &LineIndex,
    text: &str,
) -> Result<TextRange, RpcError> {
    let start = Position::new(range.start.line, range.start.character);
    let end = Position::new(range.end.line, range.end.character);
    let start = index.offset(text, start).ok_or_else(|| {
        RpcError::new(INVALID_PARAMS, "range start is not a valid UTF-16 position")
    })?;
    let end = index
        .offset(text, end)
        .ok_or_else(|| RpcError::new(INVALID_PARAMS, "range end is not a valid UTF-16 position"))?;
    TextRange::new(start, end)
        .ok_or_else(|| RpcError::new(INVALID_PARAMS, "range end precedes start"))
}

/// Each range is relative to the result of the preceding edit. Only maintain
/// intermediate line starts if the next edit actually needs to resolve one.
pub(crate) fn apply_document_changes(
    source: &str,
    index: &LineIndex,
    changes: Vec<TextDocumentContentChangeEvent>,
) -> Result<String, RpcError> {
    if changes.len() > 1
        && let Some(result) = apply_descending_edits(source, index, &changes)
    {
        return Ok(result);
    }
    let mut text = Cow::Borrowed(source);
    let mut lines = Cow::Borrowed(index);
    let mut changes = changes.into_iter().peekable();
    while let Some(change) = changes.next() {
        let needs_index = changes.peek().is_some_and(|next| next.range.is_some());
        let Some(range) = change.range else {
            changed_document_len(text.len(), None, change.text.len())?;
            if needs_index {
                lines = Cow::Owned(LineIndex::new(&change.text));
            }
            text = Cow::Owned(change.text);
            continue;
        };
        let range = lsp_range_to_text_range(&range, &lines, &text)?;
        changed_document_len(text.len(), Some(range), change.text.len())?;
        let start = usize::try_from(range.start())
            .map_err(|_| RpcError::new(INVALID_PARAMS, "range is too large"))?;
        let end = usize::try_from(range.end())
            .map_err(|_| RpcError::new(INVALID_PARAMS, "range is too large"))?;
        if text.get(start..end).is_none() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "range is outside the document",
            ));
        }
        text.to_mut().replace_range(start..end, &change.text);
        if needs_index {
            lines.to_mut().apply_edit(range, &text).ok_or_else(|| {
                RpcError::new(INVALID_PARAMS, "document change has an invalid size")
            })?;
        }
    }
    Ok(text.into_owned())
}

/// Edits from the end of the document towards the start leave the prefix
/// containing all later ranges unchanged. Resolve against the original index
/// and copy once. Fall back to sequential resolution for dependent ranges.
fn apply_descending_edits(
    source: &str,
    index: &LineIndex,
    changes: &[TextDocumentContentChangeEvent],
) -> Option<String> {
    if !changes.windows(2).all(
        |pair| matches!((pair[0].range, pair[1].range), (Some(a), Some(b)) if b.end <= a.start),
    ) {
        return None;
    }
    let mut len = source.len();
    let mut ranges = Vec::with_capacity(changes.len());
    for change in changes {
        let range = lsp_range_to_text_range(&change.range?, index, source).ok()?;
        // Check intermediate lengths in the original order, including when
        // the final text would fit after a later deletion.
        len = changed_document_len(len, Some(range), change.text.len()).ok()?;
        ranges.push(range);
    }
    let mut result = String::with_capacity(len);
    let mut start = 0;
    for (range, change) in ranges.into_iter().zip(changes).rev() {
        result.push_str(source.get(start..range.start() as usize)?);
        result.push_str(&change.text);
        start = range.end() as usize;
    }
    result.push_str(source.get(start..)?);
    Some(result)
}

pub(crate) fn changed_document_len(
    current_len: usize,
    range: Option<TextRange>,
    replacement_len: usize,
) -> Result<usize, RpcError> {
    let removed = range.map_or(current_len, |range| {
        usize::try_from(range.len()).unwrap_or(usize::MAX)
    });
    let next = current_len
        .checked_sub(removed)
        .and_then(|length| length.checked_add(replacement_len))
        .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document change has an invalid size"))?;
    if next > MAX_DOCUMENT_BYTES {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("document exceeds the {MAX_DOCUMENT_BYTES}-byte safety limit"),
        ));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::Position as LspPosition;

    fn change(range: Option<(u32, u32, u32, u32)>, text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: range
                .map(|(a, b, c, d)| LspRange::new(LspPosition::new(a, b), LspPosition::new(c, d))),
            range_length: None,
            text: text.to_owned(),
        }
    }

    #[test]
    fn changes_follow_the_new_utf16_positions_after_each_replacement() {
        let old = "before\n";
        let lines = LineIndex::new(old);
        let edits = vec![
            change(Some((0, 3, 0, 6)), "ore\nignored"),
            change(None, "first\r\n😀x\nlast"),
            change(Some((1, 2, 1, 3)), "中文\nnext"),
            change(Some((2, 1, 3, 2)), "ew "),
            change(Some((1, 2, 1, 4)), "ok"),
            change(Some((2, 4, 2, 6)), "text"),
        ];
        assert_eq!(
            apply_document_changes(old, &lines, edits).unwrap(),
            "first\r\n😀ok\nnew text"
        );
        assert_eq!(lines, LineIndex::new(old));
    }

    #[test]
    fn descending_edits_match_sequential_changes_at_shared_boundaries() {
        let source = "a😀b\r\n中文\nend";
        let lines = LineIndex::new(source);
        let edits = vec![
            change(Some((2, 3, 2, 3)), "!"),
            change(Some((2, 3, 2, 3)), "?"),
            change(Some((1, 1, 2, 3)), "x\ny"),
            change(Some((0, 3, 1, 1)), "🦀"),
            change(Some((0, 1, 0, 3)), "z"),
        ];
        let mut sequential = source.to_owned();
        for edit in &edits {
            sequential = apply_document_changes(
                &sequential,
                &LineIndex::new(&sequential),
                vec![edit.clone()],
            )
            .unwrap();
        }
        assert_eq!(sequential, "az🦀x\ny?!");
        assert_eq!(
            apply_descending_edits(source, &lines, &edits),
            Some(sequential)
        );
    }

    #[test]
    fn overlapping_edits_must_resolve_against_the_updated_text() {
        let source = "ab";
        let lines = LineIndex::new(source);
        let edits = vec![
            change(Some((0, 1, 0, 2)), "😀abc"),
            change(Some((0, 0, 0, 3)), "x"),
        ];
        assert_eq!(apply_descending_edits(source, &lines, &edits), None);
        assert_eq!(
            apply_document_changes(source, &lines, edits).unwrap(),
            "xabc"
        );
    }

    #[test]
    fn invalid_later_edit_does_not_publish_earlier_edits() {
        let old = "abc";
        let lines = LineIndex::new(old);
        let changes = vec![
            change(Some((0, 0, 0, 1)), "x\n😀"),
            change(Some((1, 1, 1, 2)), "invalid"),
        ];
        assert_eq!(
            apply_document_changes(old, &lines, changes)
                .unwrap_err()
                .code,
            INVALID_PARAMS
        );
        assert_eq!(lines, LineIndex::new(old));
        assert_eq!(
            apply_document_changes(old, &lines, Vec::new()).unwrap(),
            old
        );
    }
}
