//! Static Lua table writes. This is a literal scanner, not a Lua interpreter.
//! Computed expressions, dynamic subscripts and aliased tables stay opaque.
use text::TextRange;

/// One static component of a Lua assignment path.
#[derive(Clone, Copy, Debug)]
pub struct Key<'a> {
    /// Name without quotes.
    pub name: &'a str,
    /// Source range including quotes for a string subscript.
    pub range: TextRange,
}

/// Known runtime shape of a literal right-hand side, if any.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    /// A number, with an optional unary minus.
    Number(f64),
    /// A string. Escapes are left to Lua and prevent inspecting the contents.
    String(Option<&'a str>),
    /// Boolean or nil.
    Other,
    /// A table constructor.
    Table,
    /// A computed value.
    Unknown,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    raw: &'a str,
    start: usize,
    string: Option<Option<&'a str>>,
}

impl<'a> Token<'a> {
    fn end(self) -> usize {
        self.start + self.raw.len()
    }
    fn range(self) -> TextRange {
        range(self.start, self.end())
    }
    fn key(self) -> Option<Key<'a>> {
        let name = match self.string {
            Some(s) => s?,
            None if self.raw.as_bytes()[0].is_ascii_alphabetic() || self.raw.starts_with('_') => {
                self.raw
            }
            None => return None,
        };
        Some(Key {
            name,
            range: self.range(),
        })
    }
}

fn range(start: usize, end: usize) -> TextRange {
    TextRange::new(start as u32, end as u32).expect("scanner advances in byte order")
}

#[derive(Clone, Copy)]
struct Lexer<'a> {
    source: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    // Lua long comments and strings allow matching runs of '=' inside the brackets.
    fn long_string(&mut self) -> Option<&'a str> {
        let bytes = self.source.as_bytes();
        let start = self.pos;
        if bytes.get(start) != Some(&b'[') {
            return None;
        }
        let mut i = start + 1;
        while bytes.get(i) == Some(&b'=') {
            i += 1;
        }
        if bytes.get(i) != Some(&b'[') {
            return None;
        }
        let count = i - start - 1;
        let body = i + 1;
        i = body;
        while let Some(ch) = bytes.get(i) {
            if *ch != b']' {
                i += 1;
                continue;
            }
            let end = i;
            i += 1;
            while bytes.get(i) == Some(&b'=') {
                i += 1;
            }
            if i - end - 1 == count && bytes.get(i) == Some(&b']') {
                self.pos = i + 1;
                return Some(
                    self.source[body..end]
                        .strip_prefix('\n')
                        .unwrap_or(&self.source[body..end]),
                );
            }
        }
        self.pos = bytes.len();
        Some(&self.source[body..])
    }

    fn next(&mut self) -> Option<Token<'a>> {
        let bytes = self.source.as_bytes();
        loop {
            while bytes.get(self.pos).is_some_and(u8::is_ascii_whitespace) {
                self.pos += 1;
            }
            if !bytes[self.pos..].starts_with(b"--") {
                break;
            }
            self.pos += 2;
            if self.long_string().is_none() {
                while bytes
                    .get(self.pos)
                    .is_some_and(|ch| !matches!(ch, b'\n' | b'\r'))
                {
                    self.pos += 1;
                }
            }
        }
        let start = self.pos;
        let ch = *bytes.get(start)?;
        let mut string = None;
        if let Some(body) = self.long_string() {
            string = Some(Some(body));
        } else if matches!(ch, b'\'' | b'"') {
            self.pos += 1;
            let mut escaped = false;
            while let Some(&c) = bytes.get(self.pos) {
                self.pos += 1;
                if c == ch {
                    string = Some((!escaped).then(|| &self.source[start + 1..self.pos - 1]));
                    break;
                }
                if c == b'\\' && self.pos < bytes.len() {
                    escaped = true;
                    self.pos += 1;
                }
            }
        } else if ch.is_ascii_alphabetic() || ch == b'_' {
            while bytes
                .get(self.pos)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                self.pos += 1;
            }
        } else if ch.is_ascii_digit()
            || ch == b'.' && bytes.get(start + 1).is_some_and(u8::is_ascii_digit)
        {
            self.pos += 1;
            while let Some(&c) = bytes.get(self.pos) {
                if c.is_ascii_alphanumeric()
                    || matches!(c, b'.' | b'_')
                    || matches!(c, b'+' | b'-') && matches!(bytes[self.pos - 1], b'e' | b'E')
                {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        } else {
            self.pos += self.source[start..].chars().next()?.len_utf8();
        }
        Some(Token {
            raw: &self.source[start..self.pos],
            start,
            string,
        })
    }

    fn subscript(&mut self) -> Option<Key<'a>> {
        let token = self.next()?;
        let name = token.string??;
        (self.next()?.raw == "]").then(|| Key {
            name,
            range: token.range(),
        })
    }

    fn assignment(
        &mut self,
        first: Token<'a>,
        keys: &mut Vec<Key<'a>>,
        nested: bool,
    ) -> Option<Token<'a>> {
        if first.raw == "[" && nested {
            keys.push(self.subscript()?);
        } else if first.string.is_none() {
            keys.push(first.key()?);
        } else {
            return None;
        }
        loop {
            match self.next()?.raw {
                "=" => {
                    let rhs = self.next()?;
                    return (rhs.raw != "=").then_some(rhs);
                }
                "." if !nested => keys.push(self.next()?.key()?),
                "[" if !nested => keys.push(self.subscript()?),
                _ => return None,
            }
            if keys.len() > 32 {
                return None;
            }
        }
    }

    fn literal(mut self, first: Token<'a>, nested: bool) -> (Value<'a>, TextRange) {
        let negative = first.raw == "-";
        let token = if negative {
            self.next().unwrap_or(first)
        } else {
            first
        };
        let value = if let Some(s) = token.string.filter(|_| !negative) {
            Value::String(s)
        } else if !negative && matches!(token.raw, "true" | "false" | "nil") {
            Value::Other
        } else {
            let number = if let Some(hex) = token
                .raw
                .strip_prefix("0x")
                .or_else(|| token.raw.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16).ok().map(|n| n as f64)
            } else if token.raw.as_bytes()[0].is_ascii_digit() || token.raw.starts_with('.') {
                token.raw.parse::<f64>().ok()
            } else {
                None
            };
            number.map_or(Value::Unknown, |n| {
                Value::Number(if negative { -n } else { n })
            })
        };
        // A newline does not terminate a Lua expression followed by an operator.
        let complete = self.next().is_none_or(|next| {
            matches!(next.raw, ";" | "}" | "end" | "else" | "elseif" | "until")
                || (nested && next.raw == ",")
                || (!nested
                    && next.key().is_some()
                    && next.string.is_none()
                    && !matches!(next.raw, "and" | "or"))
        });
        (
            if complete { value } else { Value::Unknown },
            range(first.start, token.end()),
        )
    }
}

/// Visit named assignments in source order without executing any code.
/// Constructed tables carry their qualified prefix to their named entries.
/// Unrecognised constructors are skipped, including their children. The
/// visitor can abort analysis at any assignment.
pub fn visit_assignments<'a, E>(
    source: &'a str,
    mut visit: impl FnMut(&[Key<'a>], Value<'a>, TextRange) -> Result<(), E>,
) -> Result<(), E> {
    if source.len() > u32::MAX as usize {
        return Ok(());
    }
    let mut lexer = Lexer {
        source,
        pos: if source.starts_with('\u{feff}') { 3 } else { 0 },
    };
    let mut keys = Vec::new();
    let mut frames = Vec::<usize>::new();
    let mut skipped = 0usize;
    let mut previous = "";
    while let Some(first) = lexer.next() {
        let depth = frames.last().copied().unwrap_or(0);
        let nested = depth != 0;
        let candidate = if nested {
            matches!(previous, "{" | "," | ";")
        } else {
            !matches!(previous, "." | ":" | "local" | "," | "[" | "function")
        };
        if skipped == 0 && candidate && depth < 32 && (first.key().is_some() || first.raw == "[") {
            keys.truncate(depth);
            let mut after = lexer;
            if let Some(rhs) = after.assignment(first, &mut keys, nested) {
                let (value, range) = if rhs.raw == "{" {
                    (Value::Table, rhs.range())
                } else {
                    after.literal(rhs, nested)
                };
                visit(&keys, value, range)?;
                if rhs.raw == "{" {
                    frames.push(keys.len());
                    lexer = after;
                    previous = "{";
                } else {
                    // Leave the RHS in the stream to balance nested constructors.
                    lexer.pos = rhs.start;
                    previous = "=";
                }
                continue;
            }
        }
        match first.raw {
            "{" => skipped += 1,
            "}" if skipped > 0 => skipped -= 1,
            "}" => {
                frames.pop();
            }
            _ => {}
        }
        previous = first.raw;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_tables_literals_comments_and_computed_operands() {
        let source = r#"--[[ X.t.k = false ]]
            --[==[ X.t.k = false ]==]
            local example = 'X.t.k = "foo"'
            local more = [=[X.t.k = 11]=]
            X = {t={k=-1.2e-3, ["key"]=0x2; s=[=[中文]=]}, b = true}
            X['t'].k = 1
                + 3
            X.t.k = ".5" .. example
            X.t.k = foo()
            X.t[k] = "dynamic"
            X.t.k = .125 -- done
            if X.t.k == 4 then X.t.z = 'a\'b' end
        "#;
        let mut got = Vec::new();
        visit_assignments(source, |path, value, range| {
            let key = path.iter().map(|k| k.name).collect::<Vec<_>>().join(".");
            got.push((
                key,
                value,
                &source[range.start() as usize..range.end() as usize],
            ));
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(
            got.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
            [
                "X", "X.t", "X.t.k", "X.t.key", "X.t.s", "X.b", "X.t.k", "X.t.k", "X.t.k", "X.t.k",
                "X.t.z"
            ]
        );
        assert_eq!(
            got[2],
            ("X.t.k".to_owned(), Value::Number(-0.0012), "-1.2e-3")
        );
        assert_eq!(got[3].1, Value::Number(2.));
        assert_eq!(got[4].1, Value::String(Some("中文")));
        assert_eq!(got[5].1, Value::Other);
        for entry in &got[6..9] {
            assert_eq!(entry.1, Value::Unknown);
        }
        assert_eq!(got[9].1, Value::Number(0.125));
        assert_eq!(got[10].1, Value::String(None));
    }

    #[test]
    fn deep_and_incomplete_input_is_bounded() {
        let source = format!(
            "{}a=1{} x.y = 2 --[=[ignored",
            "X={".repeat(10000),
            "}".repeat(10000)
        );
        let mut count = 0;
        visit_assignments(&source, |_, _, _| {
            count += 1;
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(count, 33);
    }
}
