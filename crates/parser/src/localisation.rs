use super::{
    CstKind, ParseParts, SyntaxError, SyntaxErrorKind, SyntaxToken, SyntaxTreeBuilder, TokenKind,
};
use crate::cst::SyntaxMessage;

pub(crate) fn parse(source: &str) -> ParseParts {
    let mut parser = Parser::new(source);
    let mark = parser.tree.child_mark();
    parser.parse_lines();
    let children = parser.tree.children_since(mark);
    parser.node(CstKind::LocalisationDocument, 0, source.len(), children);
    ParseParts {
        tree: parser.tree.finish(),
        tokens: parser.tokens,
        errors: parser.errors,
    }
}

struct Parser<'source> {
    source: &'source str,
    tokens: Vec<SyntaxToken>,
    errors: Vec<SyntaxError>,
    tree: SyntaxTreeBuilder,
}

impl<'source> Parser<'source> {
    fn new(source: &'source str) -> Self {
        Self {
            source,
            tokens: Vec::new(),
            errors: Vec::new(),
            tree: SyntaxTreeBuilder::default(),
        }
    }

    fn node(&mut self, kind: CstKind, start: usize, end: usize, child_count: usize) -> u32 {
        self.tree.node(kind, super::range(start, end), child_count)
    }

    fn push(&mut self, index: u32) {
        self.tree.push_child(index);
    }

    fn children_mark(&self) -> usize {
        self.tree.child_mark()
    }

    fn children_since(&self, mark: usize) -> usize {
        self.tree.children_since(mark)
    }

    fn parse_lines(&mut self) {
        let mut line_start = 0;
        let bytes = self.source.as_bytes();
        for line_end in memchr::memchr_iter(b'\n', bytes).chain([bytes.len()]) {
            let line = &self.source[line_start..line_end];
            let line = line.strip_suffix('\r').unwrap_or(line);
            let content_end = line_start + line.len();
            let content = if line_start == 0
                && let Some(after_bom) = line.strip_prefix('\u{feff}')
            {
                let end = '\u{feff}'.len_utf8();
                self.tokens
                    .push(SyntaxToken::new(TokenKind::Bom, super::range(0, end)));
                let bom = self.node(CstKind::Bom, 0, end, 0);
                self.push(bom);
                after_bom
            } else {
                line
            };
            let trimmed = content.trim_start_matches([' ', '\t']);
            let start = content_end - trimmed.len();
            if !trimmed.is_empty() {
                if trimmed.starts_with('#') {
                    self.tokens.push(SyntaxToken::new(
                        TokenKind::Comment,
                        super::range(start, content_end),
                    ));
                    let comment = self.node(CstKind::Comment, start, content_end, 0);
                    self.push(comment);
                } else if let Some(node) = self.parse_line(start, content_end, trimmed) {
                    self.push(node);
                }
            }
            line_start = line_end + 1;
        }
    }

    fn parse_line(&mut self, start: usize, line_end: usize, line: &str) -> Option<u32> {
        let mark = self.children_mark();
        let key_len = line
            .bytes()
            .take_while(|byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'$' | b'.' | b'-'))
            .count();
        if key_len == 0 {
            self.error(
                SyntaxErrorKind::InvalidLocalisationEntry,
                start,
                line_end,
                SyntaxMessage::LocalisationKey,
            );
            return Some(self.node(CstKind::Error, start, line_end, 0));
        }
        let key_end = start + key_len;
        self.tokens.push(SyntaxToken::new(
            TokenKind::Bare,
            super::range(start, key_end),
        ));
        let key = self.node(CstKind::LocalisationKey, start, key_end, 0);
        self.push(key);
        let mut position = key_len;
        while line
            .as_bytes()
            .get(position)
            .is_some_and(u8::is_ascii_whitespace)
        {
            position += 1;
        }
        if line.as_bytes().get(position) == Some(&b':') {
            let colon_start = start + position;
            position += 1;
            if line[..key_len].starts_with("l_")
                && line[position..].trim_matches([' ', '\t']).is_empty()
            {
                self.tokens.push(SyntaxToken::new(
                    TokenKind::Colon,
                    super::range(colon_start, colon_start + 1),
                ));
                return Some(self.node(
                    CstKind::LanguageHeader,
                    start,
                    line_end,
                    self.children_since(mark),
                ));
            }
            self.tokens.push(SyntaxToken::new(
                TokenKind::Colon,
                super::range(colon_start, colon_start + 1),
            ));
            while line
                .as_bytes()
                .get(position)
                .is_some_and(u8::is_ascii_whitespace)
            {
                position += 1;
            }
            // The version digits after the colon are optional: the game also accepts entries
            // written as `key: "value"` without a version number.
            if line
                .as_bytes()
                .get(position)
                .is_some_and(u8::is_ascii_digit)
            {
                let version_start = position;
                while line
                    .as_bytes()
                    .get(position)
                    .is_some_and(u8::is_ascii_digit)
                {
                    position += 1;
                }
                let version_end = start + position;
                self.tokens.push(SyntaxToken::new(
                    TokenKind::Bare,
                    super::range(start + version_start, version_end),
                ));
                let version = self.node(CstKind::Version, start + version_start, version_end, 0);
                self.push(version);
                while line
                    .as_bytes()
                    .get(position)
                    .is_some_and(u8::is_ascii_whitespace)
                {
                    position += 1;
                }
            }
        }
        if position >= line.len() || line.as_bytes().get(position) == Some(&b'#') {
            self.error(
                SyntaxErrorKind::InvalidLocalisationEntry,
                line_end,
                line_end,
                SyntaxMessage::LocalisationValue,
            );
            if line.as_bytes().get(position) == Some(&b'#') {
                let comment_start = start + position;
                self.tokens.push(SyntaxToken::new(
                    TokenKind::Comment,
                    super::range(comment_start, line_end),
                ));
                let comment = self.node(CstKind::Comment, comment_start, line_end, 0);
                self.push(comment);
            }
            let recovery = self.node(CstKind::Error, line_end, line_end, 0);
            self.push(recovery);
            return Some(self.node(
                CstKind::LocalisationEntry,
                start,
                line_end,
                self.children_since(mark),
            ));
        }

        let value_start = start + position;
        let (value, comment) = if line.as_bytes()[position] == b'"' {
            self.parse_quoted(value_start, line_end)
        } else {
            self.parse_unquoted(value_start, line_end)
        };
        self.push(value);
        if let Some(comment) = comment {
            self.push(comment);
        }
        Some(self.node(
            CstKind::LocalisationEntry,
            start,
            line_end,
            self.children_since(mark),
        ))
    }

    fn parse_quoted(&mut self, start: usize, line_end: usize) -> (u32, Option<u32>) {
        // The game searches backwards for the closing quote. Translations
        // often include unescaped quotes around a title in the middle of a
        // sentence. Keep the last quote, stopping at an explicit trailing
        // comment so quotes within editor notes never become executable text.
        let bytes = self.source.as_bytes();
        let mut position = start + 1;
        let mut closing = None;
        while position < line_end {
            let Some(relative) = memchr::memchr2(b'\\', b'"', &bytes[position..line_end]) else {
                break;
            };
            position += relative;
            if bytes[position] == b'\\' {
                position += 2;
                continue;
            }
            position += 1;
            closing = Some(position);
            if self.source[position..line_end]
                .trim_start_matches([' ', '\t'])
                .starts_with('#')
            {
                break;
            }
        }
        let end = closing.unwrap_or(line_end);
        self.tokens.push(SyntaxToken::new(
            TokenKind::Quoted,
            super::range(start, end),
        ));
        if closing.is_none() {
            self.error(
                SyntaxErrorKind::UnterminatedLocalisationString,
                start,
                line_end,
                SyntaxMessage::LocalisationEnd,
            );
        }
        let comment = closing.and_then(|end| self.inline_comment(end, line_end));
        (
            self.node(CstKind::LocalisationString, start, end, 0),
            comment,
        )
    }

    fn parse_unquoted(&mut self, start: usize, line_end: usize) -> (u32, Option<u32>) {
        let mut end = line_end;
        let mut comment_node = None;
        if let Some(comment) = self.source[start..line_end].find('#') {
            end = start + comment;
            while end > start && self.source.as_bytes()[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            let comment_start = start + comment;
            self.tokens.push(SyntaxToken::new(
                TokenKind::Comment,
                super::range(comment_start, line_end),
            ));
            comment_node = Some(self.node(CstKind::Comment, comment_start, line_end, 0));
        }
        while end > start && self.source.as_bytes()[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        self.tokens
            .push(SyntaxToken::new(TokenKind::Bare, super::range(start, end)));
        (
            self.node(CstKind::UnquotedValue, start, end, 0),
            comment_node,
        )
    }

    fn inline_comment(&mut self, start: usize, line_end: usize) -> Option<u32> {
        let relative = self.source[start..line_end].find('#')?;
        let comment_start = start + relative;
        self.tokens.push(SyntaxToken::new(
            TokenKind::Comment,
            super::range(comment_start, line_end),
        ));
        Some(self.node(CstKind::Comment, comment_start, line_end, 0))
    }

    fn error(&mut self, kind: SyntaxErrorKind, start: usize, end: usize, message: SyntaxMessage) {
        self.errors
            .push(SyntaxError::new(kind, super::range(start, end), message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_and_comment_offsets_match_a_character_walk() {
        let mut input = String::from("\u{feff}l_english:\r\n\n # header\n");
        let mut expected = Vec::new();
        let mut missing = Vec::new();
        let parts = ["文", "😀", "\\", "\\\\", "\"", "\t#", " ", "# note \"end\""];
        for n in 0..parts.len().pow(4) {
            input.push_str("\tkey:0 \"");
            let start = input.len() - 1;
            let mut value = "a".repeat(n % 73);
            for shift in [0, 3, 6, 9] {
                value.push_str(parts[(n >> shift) & 7]);
            }

            // Skip a complete escaped scalar and remember the last
            // unescaped quote before a trailing comment.
            let mut chars = value.char_indices();
            let mut closing = None;
            while let Some((i, c)) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else if c == '"' {
                    closing = Some(i + 1);
                    if value[i + 1..]
                        .trim_start_matches([' ', '\t'])
                        .starts_with('#')
                    {
                        break;
                    }
                }
            }
            input.push_str(&value);
            let end = closing.map_or(input.len(), |n| start + 1 + n);
            let span = crate::range(start, end);
            expected.push((TokenKind::Quoted, span));
            if closing.is_none() {
                missing.push(span);
            } else if let Some(comment) = input[end..].find('#') {
                expected.push((TokenKind::Comment, crate::range(end + comment, input.len())));
            }
            input.push_str(if n % 2 == 0 { "\n" } else { "\r\n" });
        }
        let parts = parse(&input);
        let actual = parts
            .tokens
            .iter()
            .filter(|t| matches!(t.kind(), TokenKind::Quoted | TokenKind::Comment))
            .skip(1)
            .map(|t| (t.kind(), t.range()))
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        assert_eq!(
            parts.errors.iter().map(|e| e.range).collect::<Vec<_>>(),
            missing
        );
    }
}
