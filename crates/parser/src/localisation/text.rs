//! Inline syntax inside a single localisation value. Keep ranges in source bytes, including
//! incomplete tokens while the user types. The enclosing CST owns quotes, comments and lines.

use crate::{CstKind, CstNode, ParsedFile, range};
use text::TextRange;

/// Inline delimiters with distinct name and boundary rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// A dotted scope chain followed by a text command.
    Dynamic,
    /// A substitution, optionally followed by a formatting suffix.
    Parameter,
    /// A section-sign colour code or reset.
    Colour,
    /// A three-character country flag.
    Flag,
}

/// One identifier or replacement slot, excluding delimiters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Part<'a> {
    /// Spelling in the original document.
    pub text: &'a str,
    /// Absolute UTF-8 range.
    pub range: TextRange,
}

/// A complete or partially typed inline expression.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fragment<'a> {
    /// Delimiter class.
    pub kind: Kind,
    /// Span including delimiters and any formatting suffix.
    pub range: TextRange,
    /// Contents without delimiters or formatting suffix.
    pub body: Part<'a>,
    /// Whether the closing delimiter or the full code is present.
    pub closed: bool,
}

impl<'a> Fragment<'a> {
    /// Each dotted segment, retaining empty slots for completion and error recovery.
    /// Dots in a substitution belong to the key.
    pub fn parts(self) -> impl Iterator<Item = Part<'a>> {
        let mut start = self.body.range.start() as usize;
        self.body
            .text
            .split(move |c| self.kind == Kind::Dynamic && c == '.')
            .map(move |text| {
                let span = range(start, start + text.len());
                start += text.len() + 1;
                Part { text, range: span }
            })
    }
}

/// Iterates inline expressions only within the entry's parsed value.
pub fn fragments<'a>(
    parsed: &'a ParsedFile,
    entry: CstNode<'_>,
) -> impl Iterator<Item = Fragment<'a>> {
    let value = entry.children().find(|child| {
        matches!(
            child.kind(),
            CstKind::LocalisationString | CstKind::UnquotedValue
        )
    });
    let (mut text, mut offset) = value
        .and_then(|v| {
            let raw = parsed.text(v.range())?;
            let start = v.range().start() as usize;
            Some(if let Some(quoted) = raw.strip_prefix('"') {
                (quoted.strip_suffix('"').unwrap_or(quoted), start + 1)
            } else {
                (raw, start)
            })
        })
        .unwrap_or_default();
    std::iter::from_fn(move || {
        while let Some(ch) = text.chars().next() {
            let start = offset;
            let tail = &text[ch.len_utf8()..];
            offset += ch.len_utf8();
            text = tail;
            let kind = match ch {
                '\\' | '[' if ch == '\\' || tail.starts_with('[') => {
                    if let Some(next) = tail.chars().next() {
                        text = &tail[next.len_utf8()..];
                        offset += next.len_utf8();
                    }
                    continue;
                }
                '[' => Kind::Dynamic,
                '$' => Kind::Parameter,
                '§' => Kind::Colour,
                '@' => Kind::Flag,
                _ => continue,
            };
            let (len, consumed, closed) = match kind {
                Kind::Colour => {
                    let len = usize::from(
                        tail.as_bytes()
                            .first()
                            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'!'),
                    );
                    (len, len, len > 0)
                }
                Kind::Flag => {
                    let before = parsed.source().get(..start).unwrap_or_default();
                    if before
                        .as_bytes()
                        .last()
                        .is_some_and(u8::is_ascii_alphanumeric)
                        && !before
                            .get(..before.len().saturating_sub(1))
                            .is_some_and(|s| s.ends_with('§'))
                    {
                        continue;
                    }
                    let len = tail
                        .bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count();
                    if len > 3
                        || !tail[..len]
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    {
                        continue;
                    }
                    (len, len, len == 3)
                }
                Kind::Dynamic | Kind::Parameter => {
                    let end = if kind == Kind::Dynamic { ']' } else { '$' };
                    let len = tail
                        .find(|c: char| {
                            !(c.is_alphanumeric()
                                || matches!(c, '_' | '.' | '-')
                                || (kind == Kind::Dynamic && matches!(c, '@' | ':')))
                        })
                        .unwrap_or(tail.len());
                    let mut stop = len;
                    if kind == Kind::Parameter && tail[len..].starts_with('|') {
                        stop += 1;
                        stop += tail[stop..]
                            .bytes()
                            .take_while(|b| {
                                b.is_ascii_alphanumeric()
                                    || matches!(b, b'+' | b'-' | b'%' | b'=' | b'.')
                            })
                            .count();
                    }
                    let closed = tail[stop..].starts_with(end);
                    (len, stop + usize::from(closed), closed)
                }
            };
            let body = Part {
                text: &tail[..len],
                range: range(offset, offset + len),
            };
            text = &tail[consumed..];
            offset += consumed;
            if kind == Kind::Parameter && len == 0 && closed {
                continue;
            }
            return Some(Fragment {
                kind,
                range: range(start, offset),
                body,
                closed,
            });
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inner_quotes_keep_fragments_but_quoted_editor_notes_do_not() {
        let source = concat!(
            "l_german:\r\n",
            " key:0 \"Hallo \"[Root.GetName]\" und \\\"Berlin\\\" [From.GetName]\" # \"[Root.Ignore]\"\r\n",
            " next:0 \"[Root.GetTag]\"\r\n",
            " unfinished:0 \"[Root.GetDate] \\\"\r\n",
        );
        let parsed = crate::parse(crate::FileFormat::Localisation, source);
        let fragments: Vec<_> = parsed
            .root()
            .children()
            .flat_map(|entry| fragments(&parsed, entry))
            .filter_map(|f| parsed.text(f.range))
            .collect();
        assert_eq!(
            fragments,
            [
                "[Root.GetName]",
                "[From.GetName]",
                "[Root.GetTag]",
                "[Root.GetDate]"
            ]
        );
        assert_eq!(parsed.errors().len(), 1);
        assert_eq!(
            parsed.errors()[0].kind,
            crate::SyntaxErrorKind::UnterminatedLocalisationString
        );
    }

    #[test]
    fn delimiters_stay_inside_values_and_preserve_utf8_ranges() {
        let source = "l_english:\r\n 1.key:0 \"😀§Y[Root.Monarch.GetName]§! $a.b|Y$ $$ @FRA \\[skip] [[literal] [From.]\" # [Ignored]\r\n next: [Root.Get";
        let parsed = crate::parse(crate::FileFormat::Localisation, source);
        let items: Vec<_> = parsed
            .root()
            .children()
            .flat_map(|entry| fragments(&parsed, entry))
            .collect();
        assert_eq!(
            items
                .iter()
                .filter_map(|f| parsed.text(f.range))
                .collect::<Vec<_>>(),
            [
                "§Y",
                "[Root.Monarch.GetName]",
                "§!",
                "$a.b|Y$",
                "@FRA",
                "[From.]",
                "[Root.Get"
            ]
        );
        assert_eq!(
            items[1]
                .parts()
                .filter_map(|p| parsed.text(p.range))
                .collect::<Vec<_>>(),
            ["Root", "Monarch", "GetName"]
        );
        assert_eq!(items[3].parts().count(), 1);
        assert_eq!(items[3].body.text, "a.b");
        assert_eq!(items[5].parts().last().unwrap().text, "");
        assert!(!items[6].closed);
    }
}
