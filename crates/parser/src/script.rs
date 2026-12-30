use text::TextRange;

use super::{
    CstKind, ParseParts, SyntaxError, SyntaxErrorKind, SyntaxToken, SyntaxTreeBuilder, TokenKind,
};

/// Tests an unquoted script token boundary, outside parameter conditions.
/// Keep `!=` as one operator in the shared CST so a dialect can diagnose it.
#[must_use]
pub fn starts_script_comment(rest: &[u8]) -> bool {
    match rest {
        [b'!', b'=', ..] => false,
        [b'#' | b';' | b'!', ..] => true,
        _ => false,
    }
}

// Probe exactly one token. A paste covering several statements must not
// send the rest of the replacement through a second recursive parse.
pub(super) fn is_single_token(text: &str, kind: TokenKind) -> bool {
    let mut parser = Parser::<false>::new(text, None);
    match kind {
        TokenKind::Bare => parser.parse_bare().is_some() && parser.position == text.len(),
        TokenKind::Quoted if text.starts_with('"') => {
            parser.parse_quoted(CstKind::QuotedString);
            parser.errors.is_empty() && parser.position == text.len()
        }
        _ => false,
    }
}

pub(crate) fn parse(source: &str) -> ParseParts {
    Parser::<false>::new(source, None).finish().0
}

pub(crate) fn parse_guarded(
    source: &str,
    guard: &mut dyn FnMut(usize, usize, usize) -> bool,
) -> Option<ParseParts> {
    let (parts, stopped) = parse_guarded_prefix(source, guard);
    (!stopped).then_some(parts)
}

/// Finishes only the bounded active ancestor stack after a frontier. The caller
/// must retain that frontier; recovery nodes do not prove anything beyond it.
pub(crate) fn parse_guarded_prefix(
    source: &str,
    guard: &mut dyn FnMut(usize, usize, usize) -> bool,
) -> (ParseParts, bool) {
    Parser::<true>::new(source, Some(guard)).finish()
}

const CHECK_INTERVAL: usize = 256;

// Ordinary parsing has no checkpoint observer. Specialize the same
// grammar for both modes so its token loops can omit work accounting.
struct Parser<'source, 'guard, const BOUNDED: bool> {
    guard: Option<&'guard mut dyn FnMut(usize, usize, usize) -> bool>,
    work: usize,
    nodes: usize,
    depth: usize,
    stopped: bool,
    source: &'source str,
    position: usize,
    tokens: Vec<SyntaxToken>,
    errors: Vec<SyntaxError>,
    tree: SyntaxTreeBuilder,
}

impl<'source, 'guard, const BOUNDED: bool> Parser<'source, 'guard, BOUNDED> {
    fn new(
        source: &'source str,
        guard: Option<&'guard mut dyn FnMut(usize, usize, usize) -> bool>,
    ) -> Self {
        debug_assert_eq!(guard.is_some(), BOUNDED);
        // Avoid repeated arena growth for small files. Leave tiny inputs
        // and potentially large, sparsely tokenized documents demand-driven.
        let capacity = if (64..=4096).contains(&source.len()) {
            (source.len() / 8).next_power_of_two()
        } else {
            0
        };
        Self {
            guard,
            work: 0,
            nodes: 0,
            depth: 0,
            stopped: false,
            source,
            position: 0,
            tokens: Vec::with_capacity(capacity),
            errors: Vec::new(),
            tree: SyntaxTreeBuilder::with_capacity(capacity),
        }
    }

    fn finish(mut self) -> (ParseParts, bool) {
        let mark = self.tree.child_mark();
        self.parse_container(None);
        let children = self.tree.children_since(mark);
        self.node(CstKind::Document, 0, self.source.len(), children);
        (
            ParseParts {
                tree: self.tree.finish(),
                tokens: self.tokens,
                errors: self.errors,
            },
            self.stopped,
        )
    }

    /// Emits one node whose children are the most recently pushed `child_count` indices.
    fn node(&mut self, kind: CstKind, start: usize, end: usize, child_count: usize) -> u32 {
        self.count_node();
        self.tree.node(kind, super::range(start, end), child_count)
    }

    fn fixed_node(&mut self, kind: CstKind, range: TextRange, children: &[u32]) -> u32 {
        self.count_node();
        self.tree.fixed_node(kind, range, children)
    }

    fn count_node(&mut self) {
        if BOUNDED {
            self.check_work(true);
            self.nodes += 1;
        }
    }

    /// Queues one emitted node as a child of the parent under construction.
    fn push(&mut self, index: u32) {
        self.tree.push_child(index);
    }

    fn children_mark(&self) -> usize {
        self.tree.child_mark()
    }

    fn children_since(&self, mark: usize) -> usize {
        self.tree.children_since(mark)
    }

    fn node_range(&self, index: u32) -> TextRange {
        self.tree.node_range(index)
    }

    /// Returns the source text of a byte range, for quoting the offending
    /// token in a diagnostic message.
    fn slice(&self, start: usize, end: usize) -> &str {
        let end = end.min(self.source.len());
        let start = start.min(end);
        self.source
            .get(start..end)
            .filter(|text| !text.is_empty())
            .unwrap_or("")
    }

    /// Truncates a quoted token so pathological input cannot flood the message.
    fn snippet(&self, start: usize, end: usize) -> String {
        let text = self.slice(start, end);
        if text.chars().nth(24).is_some() {
            let prefix: String = text.chars().take(24).collect();
            format!("{prefix}...")
        } else {
            text.to_owned()
        }
    }

    fn parse_container(&mut self, terminator: Option<u8>) {
        if BOUNDED {
            self.depth += 1;
        }
        self.check_work(true);
        loop {
            if !self.check_work(false) {
                break;
            }
            self.skip_whitespace();
            if self.position >= self.source.len() || self.tree.is_saturated() {
                break;
            }
            if terminator.is_some_and(|value| self.peek() == Some(value)) {
                break;
            }
            if starts_script_comment(&self.source.as_bytes()[self.position..]) {
                let comment = self.parse_comment();
                self.push(comment);
                continue;
            }
            if matches!(self.peek(), Some(b'}' | b']')) {
                let start = self.position;
                let delimiter = self.peek().unwrap_or(b'}') as char;
                self.position += 1;
                self.error(
                    SyntaxErrorKind::UnexpectedToken,
                    start,
                    self.position,
                    format!("unexpected `{delimiter}`"),
                );
                let recovery = self.node(CstKind::Error, start, self.position, 0);
                self.push(recovery);
                continue;
            }

            let start = self.position;
            let Some(first) = self.parse_bare() else {
                if self.peek() == Some(b'{') {
                    // Clausewitz data occasionally uses anonymous nested vectors, for example
                    // `position = { { 0 0 0 } { 1 1 1 } }` in GFX configuration.
                    let block = self.parse_block();
                    self.push(block);
                } else if self.peek() == Some(b'"') {
                    let quoted = self.parse_quoted(CstKind::QuotedString);
                    self.skip_whitespace();
                    if let Some(operator) = self.parse_operator() {
                        let property = self.parse_property(start, quoted, operator);
                        self.push(property);
                    } else if self.peek() == Some(b'{') {
                        let header = self.parse_header_block(start, quoted);
                        self.push(header);
                    } else {
                        if terminator.is_none() {
                            self.error(
                                SyntaxErrorKind::UnexpectedToken,
                                start,
                                self.node_range(quoted).end() as usize,
                                "a top-level script value must be assigned to a key",
                            );
                        }
                        self.push(quoted);
                    }
                } else if self.starts_parameter_block() {
                    let parameter = self.parse_parameter_block();
                    self.push(parameter);
                } else {
                    let end = self.position.saturating_add(1).min(self.source.len());
                    self.position = end;
                    self.error(
                        SyntaxErrorKind::UnexpectedToken,
                        start,
                        end,
                        format!("unexpected character `{}`", self.snippet(start, end)),
                    );
                    let recovery = self.node(CstKind::Error, start, end, 0);
                    self.push(recovery);
                }
                continue;
            };

            self.skip_whitespace();
            if let Some(operator) = self.parse_operator() {
                let property = self.parse_property(start, first, operator);
                self.push(property);
            } else if self.peek() == Some(b'{') {
                let header = self.parse_header_block(start, first);
                self.push(header);
            } else {
                // Whitespace after a scalar belongs to the container, not to the scalar node.
                // Keeping the cursor after it is what lets a mixed block continue parsing.
                self.push(first);
            }
        }
        if BOUNDED {
            self.depth -= 1;
        }
    }

    fn parse_header_block(&mut self, start: usize, header: u32) -> u32 {
        let block = self.parse_block();
        let end = self.node_range(block).end() as usize;
        self.fixed_node(
            CstKind::HeaderBlock,
            super::range(start, end),
            &[header, block],
        )
    }

    fn parse_property(&mut self, start: usize, key: u32, operator: u32) -> u32 {
        self.skip_whitespace();
        let value = if self.position >= self.source.len()
            || matches!(self.peek(), Some(b'}' | b']'))
            || starts_script_comment(&self.source.as_bytes()[self.position..])
        {
            let at = self.position;
            // Underline the key and operator that never received a value;
            // a zero-width caret at the gap hides what is incomplete.
            let key_range = self.node_range(key);
            self.error(
                SyntaxErrorKind::MissingValue,
                key_range.start() as usize,
                at,
                format!(
                    "`{}` is missing a value",
                    self.snippet(key_range.start() as usize, key_range.end() as usize)
                ),
            );
            self.node(CstKind::Error, at, at, 0)
        } else {
            self.parse_value()
        };
        let key_node = self.fixed_node(CstKind::Key, self.node_range(key), &[key]);
        let value_range = self.node_range(value);
        let value_node = self.fixed_node(CstKind::Value, value_range, &[value]);
        self.fixed_node(
            CstKind::Property,
            super::range(start, value_range.end() as usize),
            &[key_node, operator, value_node],
        )
    }

    fn parse_value(&mut self) -> u32 {
        let start = self.position;
        if self.peek() == Some(b'"') {
            return self.parse_quoted(CstKind::QuotedString);
        }
        if self.peek() == Some(b'{') {
            return self.parse_block();
        }
        if self.starts_parameter_block() {
            return self.parse_parameter_block();
        }
        let Some(value) = self.parse_bare() else {
            let end = self.position.saturating_add(1).min(self.source.len());
            self.position = end;
            self.error(
                SyntaxErrorKind::UnexpectedToken,
                start,
                end,
                format!("expected a value, found `{}`", self.snippet(start, end)),
            );
            return self.node(CstKind::Error, start, end, 0);
        };
        self.skip_whitespace();
        if self.peek() == Some(b'{') {
            self.parse_header_block(start, value)
        } else {
            value
        }
    }

    fn parse_block(&mut self) -> u32 {
        let start = self.position;
        self.consume_expected(b'{');
        let mark = self.children_mark();
        self.parse_container(Some(b'}'));
        let children = self.children_since(mark);
        if self.peek() == Some(b'}') {
            self.consume_delimiter(TokenKind::CloseDelimiter);
        } else {
            self.error(
                SyntaxErrorKind::UnterminatedBlock,
                start,
                self.source.len(),
                "script block is missing `}`",
            );
        }
        self.node(CstKind::Block, start, self.position.max(start), children)
    }

    fn parse_parameter_block(&mut self) -> u32 {
        let start = self.position;
        self.consume_delimiter(TokenKind::OpenDelimiter);
        self.consume_delimiter(TokenKind::OpenDelimiter);
        let condition_start = self.position;
        if self.peek() == Some(b'!') {
            self.position += 1;
        }
        let condition = self.parse_bare();
        let condition_end = self.position;
        let condition = condition.unwrap_or_else(|| {
            self.error(
                SyntaxErrorKind::UnexpectedToken,
                condition_start,
                condition_end,
                "parameter block is missing a condition",
            );
            self.node(CstKind::Error, condition_start, condition_end, 0)
        });
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.consume_delimiter(TokenKind::CloseDelimiter);
        } else {
            let at = self.position;
            self.error(
                SyntaxErrorKind::UnexpectedToken,
                at,
                at,
                "parameter condition is missing `]`",
            );
        }
        let condition_node = self.fixed_node(
            CstKind::ParameterCondition,
            super::range(condition_start, condition_end),
            &[condition],
        );
        self.push(condition_node);
        let mark = self.children_mark();
        self.parse_container(Some(b']'));
        let children = self.children_since(mark) + 1;
        if self.peek() == Some(b']') {
            self.consume_delimiter(TokenKind::CloseDelimiter);
        } else {
            self.error(
                SyntaxErrorKind::UnterminatedParameterBlock,
                start,
                self.source.len(),
                "parameter block is missing `]`",
            );
        }
        self.node(
            CstKind::ParameterBlock,
            start,
            self.position.max(start),
            children,
        )
    }

    /// Scan no farther than the next checkpoint. It observes the position
    /// of the last byte of each chunk *before* that byte is consumed.
    fn skip_bytes(&mut self, prefix: impl Fn(&[u8]) -> usize) {
        let bytes = self.source.as_bytes();
        if !BOUNDED {
            self.position += prefix(&bytes[self.position..]);
            return;
        }
        while self.position < bytes.len() {
            let until_check = CHECK_INTERVAL - self.work % CHECK_INTERVAL;
            let rest = &bytes[self.position..];
            let count = prefix(&rest[..rest.len().min(until_check)]);
            if count < until_check {
                self.position += count;
                self.work += count;
                break;
            }
            self.position += count - 1;
            self.work += count - 1;
            if !self.check_work(false) {
                break;
            }
            self.position += 1;
        }
    }

    fn parse_comment(&mut self) -> u32 {
        let start = self.position;
        self.skip_bytes(|bytes| memchr::memchr2(b'\r', b'\n', bytes).unwrap_or(bytes.len()));
        let range = super::range(start, self.position);
        self.tokens
            .push(SyntaxToken::new(TokenKind::Comment, range));
        self.node(CstKind::Comment, start, self.position, 0)
    }

    fn skip_quoted_text(&mut self) {
        let rest = &self.source.as_bytes()[self.position..];
        // A quoted run counts Unicode scalars, an escape pair counts
        // once. Limit the byte probe so the next check stays scalar.
        let len = if BOUNDED {
            rest.len()
                .min(CHECK_INTERVAL - 1 - self.work % CHECK_INTERVAL)
        } else {
            rest.len()
        };
        if BOUNDED {
            // Short ASCII literals need neither a full search nor a
            // second pass to count Unicode scalars.
            for (index, &byte) in rest[..len.min(8)].iter().enumerate() {
                if matches!(byte, b'"' | b'\\') {
                    self.position += index;
                    self.work += index;
                    return;
                }
                if !byte.is_ascii() {
                    break;
                }
            }
        }
        let mut count = memchr::memchr2(b'"', b'\\', &rest[..len]).unwrap_or(len);
        if BOUNDED {
            // An ASCII match is a boundary. A capped probe may stop in
            // the middle of a scalar, so leave that scalar for below.
            while !self.source.is_char_boundary(self.position + count) {
                count -= 1;
            }
            self.work += self.source[self.position..self.position + count]
                .chars()
                .count();
        }
        self.position += count;
    }

    fn parse_quoted(&mut self, kind: CstKind) -> u32 {
        let start = self.position;
        self.position += 1;
        let mut closed = false;
        while self.position < self.source.len() {
            if !matches!(self.source.as_bytes()[self.position], b'"' | b'\\') {
                self.skip_quoted_text();
            }
            if self.position == self.source.len() {
                break;
            }
            if !self.check_work(false) {
                break;
            }
            let byte = self.source.as_bytes()[self.position];
            if byte == b'"' {
                self.position += 1;
                closed = true;
                break;
            }
            if byte == b'\\' {
                self.position += 1;
            }
            if let Some(character) = self.source[self.position..].chars().next() {
                self.position += character.len_utf8();
            } else {
                break;
            }
        }
        let end = self.position;
        self.tokens.push(SyntaxToken::new(
            TokenKind::Quoted,
            super::range(start, end),
        ));
        if !closed {
            self.error(
                SyntaxErrorKind::UnterminatedString,
                start,
                end,
                "quoted string is missing `\"`",
            );
        }
        self.node(kind, start, end, 0)
    }

    fn parse_bare(&mut self) -> Option<u32> {
        const END: [bool; 256] = {
            let mut table = [false; 256];
            let mut i = 0;
            while i < table.len() {
                let byte = i as u8;
                table[i] = byte.is_ascii_whitespace()
                    || matches!(
                        byte,
                        b'{' | b'}'
                            | b'['
                            | b']'
                            | b'#'
                            | b';'
                            | b'='
                            | b'<'
                            | b'>'
                            | b'!'
                            | b'?'
                            | b'"'
                    );
                i += 1;
            }
            table
        };
        let start = self.position;
        if self.position < self.source.len()
            && !END[usize::from(self.source.as_bytes()[self.position])]
        {
            self.skip_bytes(|bytes| {
                bytes
                    .iter()
                    .position(|&b| END[usize::from(b)])
                    .unwrap_or(bytes.len())
            });
        }
        // Bare scanning also examines the delimiter, leaving it unconsumed.
        if BOUNDED && self.position < self.source.len() {
            self.check_work(false);
        }
        if self.position == start {
            return None;
        }
        let range = super::range(start, self.position);
        self.tokens.push(SyntaxToken::new(TokenKind::Bare, range));
        Some(self.node(CstKind::BareValue, start, self.position, 0))
    }

    fn parse_operator(&mut self) -> Option<u32> {
        let start = self.position;
        let length = match &self.source.as_bytes()[start..] {
            [b'=' | b'<' | b'>' | b'!' | b'?', b'=', ..] => 2,
            [b'=' | b'<' | b'>', ..] => 1,
            [b'?', ..] => {
                self.position += 1;
                self.error(
                    SyntaxErrorKind::UnexpectedToken,
                    start,
                    self.position,
                    "invalid operator `?`",
                );
                return Some(self.node(CstKind::Error, start, self.position, 0));
            }
            _ => return None,
        };
        self.position += length;
        let range = super::range(start, self.position);
        self.tokens
            .push(SyntaxToken::new(TokenKind::Operator, range));
        Some(self.node(CstKind::Operator, start, self.position, 0))
    }

    fn starts_parameter_block(&self) -> bool {
        self.source
            .as_bytes()
            .get(self.position..self.position.saturating_add(2))
            == Some(b"[[")
    }

    fn skip_whitespace(&mut self) {
        while self.position < self.source.len()
            && self.source.as_bytes()[self.position].is_ascii_whitespace()
        {
            if !self.check_work(false) {
                break;
            }
            self.position += 1;
        }
    }

    fn consume_expected(&mut self, expected: u8) {
        if self.peek() == Some(expected) {
            let kind = if expected == b'{' {
                TokenKind::OpenDelimiter
            } else {
                TokenKind::CloseDelimiter
            };
            self.consume_delimiter(kind);
        }
    }

    fn consume_delimiter(&mut self, kind: TokenKind) {
        let start = self.position;
        self.position = self.position.saturating_add(1).min(self.source.len());
        self.tokens
            .push(SyntaxToken::new(kind, super::range(start, self.position)));
    }

    fn check_work(&mut self, force: bool) -> bool {
        if !BOUNDED {
            return true;
        }
        if self.stopped {
            return false;
        }
        self.work += 1;
        if (force || self.work.is_multiple_of(CHECK_INTERVAL))
            && self
                .guard
                .as_mut()
                .is_some_and(|guard| !guard(self.position, self.nodes, self.depth))
        {
            self.stopped = true;
            self.position = self.source.len();
        }
        !self.stopped
    }

    fn peek(&self) -> Option<u8> {
        self.source.as_bytes().get(self.position).copied()
    }

    fn error(
        &mut self,
        kind: SyntaxErrorKind,
        start: usize,
        end: usize,
        message: impl Into<String>,
    ) {
        self.errors
            .push(SyntaxError::new(kind, super::range(start, end), message));
    }
}
