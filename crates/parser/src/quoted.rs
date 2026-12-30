//! Decoding and source mapping for Script embedded in a quoted scalar.

use std::sync::Arc;
use text::{TextRange, TextSize};

use crate::{FileFormat, ParsedFile, parse};

/// A decoded quoted Script payload together with its lossless parser result and source map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuotedScript {
    parsed: ParsedFile,
    source_map: QuotedScriptSourceMap,
    closed: bool,
}

impl QuotedScript {
    /// Returns the decoded Script parse. Parser errors are retained for editor recovery.
    #[must_use]
    pub const fn parsed(&self) -> &ParsedFile {
        &self.parsed
    }

    /// Returns the mapping between decoded payload offsets and offsets in the quoted token.
    #[must_use]
    pub const fn source_map(&self) -> &QuotedScriptSourceMap {
        &self.source_map
    }

    /// Returns whether the source token had a closing quote.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }
}

/// Monotonic UTF-8 byte-boundary mapping from decoded Script to the original quoted token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuotedScriptSourceMap {
    // Each collapsed escape adds one byte to the distance between source
    // and decoded offsets. All other bytes (including UTF-8) map directly.
    escapes: Option<Arc<EscapeMap>>,
    decoded_len: TextSize,
    source_len: TextSize,
}

#[derive(Debug, Eq, PartialEq)]
struct EscapeMap {
    source: EscapePositions,
    decoded: EscapePositions,
}

// Each collapsed escape contributes one skipped byte. A word records
// which of 32 positions start an escape and how many precede that word.
// Empty and trailing runs of ordinary text need no words.
#[derive(Debug, Default, Eq, PartialEq)]
struct EscapePositions {
    words: Vec<EscapeWord>,
    total: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EscapeWord {
    before: u32,
    bits: u32,
}

impl EscapePositions {
    fn push(&mut self, offset: u32) {
        let index = (offset / u32::BITS) as usize;
        if index >= self.words.len() {
            self.words.resize(
                index + 1,
                EscapeWord {
                    before: self.total,
                    bits: 0,
                },
            );
        }
        self.words[index].bits |= 1 << (offset % u32::BITS);
        self.total += 1;
    }

    #[inline]
    fn before(&self, offset: u32) -> u32 {
        let Some(word) = self.words.get((offset / u32::BITS) as usize) else {
            return self.total;
        };
        let mask = (1 << (offset % u32::BITS)) - 1;
        word.before + (word.bits & mask).count_ones()
    }
}

struct Escape {
    /// Opening backslash, relative to the quoted token.
    source: TextSize,
    /// Single decoded quote or backslash, relative to the payload.
    decoded: TextSize,
}

impl QuotedScriptSourceMap {
    /// Maps a decoded payload offset to an offset relative to the opening quote.
    #[must_use]
    #[inline]
    pub fn decoded_offset(&self, offset: TextSize) -> Option<TextSize> {
        if offset > self.decoded_len {
            return None;
        }
        let skipped = self
            .escapes
            .as_ref()
            .map_or(0, |escapes| escapes.decoded.before(offset));
        Some(1 + offset + skipped)
    }

    /// Maps a decoded payload range to a range relative to the opening quote.
    #[must_use]
    pub fn decoded_range(&self, range: TextRange) -> Option<TextRange> {
        TextRange::new(
            self.decoded_offset(range.start())?,
            self.decoded_offset(range.end())?,
        )
    }

    /// Maps an offset in the quoted token to the closest decoded boundary at or before it.
    #[must_use]
    #[inline]
    pub fn source_offset(&self, offset: TextSize) -> Option<TextSize> {
        if offset > self.source_len {
            return None;
        }
        let skipped = self
            .escapes
            .as_ref()
            .map_or(0, |escapes| escapes.source.before(offset));
        Some((offset.saturating_sub(1) - skipped).min(self.decoded_len))
    }
}

/// Decodes and parses a quoted scalar as Script while retaining parser recovery and source maps.
///
/// The source must start with `"`. An unterminated outer quote is accepted so completion can work
/// while the user is editing; in that case the remainder of `source` is treated as the payload.
#[must_use]
pub fn parse_quoted_script(source: &str) -> Option<QuotedScript> {
    let (decoded, source_map) = decode_quoted_script(source)?;
    let closed = source.ends_with('"') && !closing_quote_is_escaped(source);
    Some(QuotedScript {
        parsed: parse(FileFormat::Script, &decoded),
        source_map,
        closed,
    })
}

/// Decodes one quoted carrier and its byte map without allocating a secondary CST.
#[must_use]
pub fn decode_quoted_script(source: &str) -> Option<(String, QuotedScriptSourceMap)> {
    decode_payload(quoted_payload(source)?, source.len(), None)
}

fn quoted_payload(source: &str) -> Option<&str> {
    let payload = source.strip_prefix('"')?;
    if source.ends_with('"') && !closing_quote_is_escaped(source) {
        payload.strip_suffix('"')
    } else {
        Some(payload)
    }
}

/// Decodes a quoted scalar for consumers that do not need source offsets.
/// Only escaped quotes and backslashes collapse. Unknown escapes remain literal.
#[must_use]
pub fn decode_quoted_script_text(source: &str) -> Option<String> {
    let payload = quoted_payload(source)?;
    u32::try_from(source.len()).ok()?;
    decode_text(payload, None, |_| {})
}

/// Encodes text for insertion into an existing quoted Script payload.
#[must_use]
pub fn encode_quoted_script_text(text: &str) -> String {
    let Some(first) = memchr::memchr2(b'"', b'\\', text.as_bytes()) else {
        return text.to_owned();
    };
    // Quote and backslash are single-byte characters. Copy all intervening
    // UTF-8 text in one go, processing adjacent escapes directly.
    let mut encoded = String::with_capacity(text.len() * 2);
    encoded.push_str(&text[..first]);
    let mut rest = &text[first..];
    while let Some(&byte) = rest.as_bytes().first() {
        match byte {
            b'"' => encoded.push_str("\\\""),
            b'\\' => encoded.push_str("\\\\"),
            _ => {
                let end = memchr::memchr2(b'"', b'\\', rest.as_bytes()).unwrap_or(rest.len());
                encoded.push_str(&rest[..end]);
                rest = &rest[end..];
                continue;
            }
        }
        rest = &rest[1..];
    }
    encoded
}

fn closing_quote_is_escaped(source: &str) -> bool {
    let slash_count = source[..source.len().saturating_sub(1)]
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'\\')
        .count();
    slash_count % 2 == 1
}

/// Bounded quoted consumption with cooperative carrier decoding and parsing.
pub fn parse_quoted_script_bounded<E>(
    source: &str,
    budget: crate::ScriptParseBudget,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Result<Option<QuotedScript>, crate::ScriptParseLimit>, E> {
    checkpoint()?;
    if source.len() > budget.bytes {
        return Ok(Err(crate::ScriptParseLimit::Bytes));
    }
    let Some(payload) = source.strip_prefix('"') else {
        return Ok(Ok(None));
    };
    let closed = source.ends_with('"') && !closing_quote_is_escaped(source);
    let payload = if closed {
        payload.strip_suffix('"').unwrap_or(payload)
    } else {
        payload
    };
    let mut cancelled = None;
    let decoded = decode_payload(
        payload,
        source.len(),
        Some(&mut || match checkpoint() {
            Ok(()) => true,
            Err(error) => {
                cancelled = Some(error);
                false
            }
        }),
    );
    if let Some(error) = cancelled {
        return Err(error);
    }
    let Some((decoded, source_map)) = decoded else {
        return Ok(Ok(None));
    };
    match crate::parse_script_bounded(&decoded, budget, checkpoint)? {
        Ok(parsed) => Ok(Ok(Some(QuotedScript {
            parsed,
            source_map,
            closed,
        }))),
        Err(limit) => Ok(Err(limit)),
    }
}

fn decode_payload(
    payload: &str,
    source_len: usize,
    checkpoint: Option<&mut dyn FnMut() -> bool>,
) -> Option<(String, QuotedScriptSourceMap)> {
    let source_len = u32::try_from(source_len).ok()?;
    let mut source_escapes = EscapePositions::default();
    let mut decoded_escapes = EscapePositions::default();
    let decoded = decode_text(payload, checkpoint, |escape| {
        source_escapes.push(escape.source);
        decoded_escapes.push(escape.decoded);
    })?;
    let decoded_len = decoded.len() as u32;
    // The common unescaped case needs no allocation for source offsets.
    // Template projections can share both indexes when they retain the map.
    let escapes = (source_escapes.total != 0).then(|| {
        Arc::new(EscapeMap {
            source: source_escapes,
            decoded: decoded_escapes,
        })
    });
    Some((
        decoded,
        QuotedScriptSourceMap {
            escapes,
            decoded_len,
            source_len,
        },
    ))
}

fn decode_text(
    payload: &str,
    mut checkpoint: Option<&mut dyn FnMut() -> bool>,
    mut record: impl FnMut(Escape),
) -> Option<String> {
    let mut text = String::with_capacity(payload.len());
    let bytes = payload.as_bytes();
    let mut cursor = 0;
    let mut start = 0;
    let mut work = 0usize;
    while cursor < bytes.len() {
        if let Some(check) = &mut checkpoint {
            // One scalar or one escaped pair per unit of guarded work.
            work += 1;
            if work.is_multiple_of(256) && !check() {
                return None;
            }
            if bytes[cursor] != b'\\' {
                cursor += payload[cursor..].chars().next()?.len_utf8();
                continue;
            }
        } else if bytes[cursor] != b'\\' {
            let Some(next) = memchr::memchr(b'\\', &bytes[cursor..]) else {
                break;
            };
            cursor += next;
        }
        let escaped = *bytes.get(cursor + 1)?;
        if matches!(escaped, b'"' | b'\\') {
            text.push_str(&payload[start..cursor]);
            record(Escape {
                source: cursor as u32 + 1,
                decoded: text.len() as u32,
            });
            text.push(escaped as char);
            cursor += 2;
            start = cursor;
        } else {
            // Unknown escapes belong to the next verbatim run.
            cursor += 1 + payload[cursor + 1..].chars().next()?.len_utf8();
        }
    }
    text.push_str(&payload[start..]);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_offsets_match_each_byte_across_escape_word_boundaries() {
        for padding in [0, 1, 29, 30, 31, 32, 62, 63, 64, 129] {
            let mut source = format!("\"{}", "a".repeat(padding));
            let mut expected = "a".repeat(padding);
            let mut boundaries: Vec<u32> = (1..=1 + padding as u32).collect();
            for (raw, plain) in [
                ("\\\"", "\""),
                ("\\\\", "\\"),
                ("\\n", "\\n"),
                ("中🚀", "中🚀"),
                ("\\字", "\\字"),
                ("\\\"", "\""),
            ]
            .into_iter()
            .cycle()
            .take(72)
            {
                source.push_str(raw);
                expected.push_str(plain);
                let end = source.len() as u32;
                boundaries.extend(end + 1 - plain.len() as u32..=end);
            }
            source.push('"');
            let (text, map) = decode_quoted_script(&source).unwrap();
            assert_eq!(text, expected);
            assert_eq!(decode_quoted_script_text(&source), Some(text));
            for (decoded, &offset) in boundaries.iter().enumerate() {
                assert_eq!(map.decoded_offset(decoded as u32), Some(offset));
            }
            for offset in 0..=source.len() as u32 {
                let closest = boundaries
                    .partition_point(|&b| b <= offset)
                    .saturating_sub(1);
                assert_eq!(map.source_offset(offset), Some(closest as u32));
            }
            assert_eq!(map.decoded_offset(boundaries.len() as u32), None);
            assert_eq!(map.source_offset(source.len() as u32 + 1), None);
        }
    }

    #[test]
    fn text_only_decoding_preserves_recovery_and_missing_escapes() {
        for source in [
            "",
            "bare",
            "\"",
            "\"\"",
            "\"tail\\",
            "\"a\\\"",
            "\"open 🚀",
            "\"x\\q\\界\"",
            "\"\\\\\\\"\"",
        ] {
            assert_eq!(
                decode_quoted_script_text(source),
                decode_quoted_script(source).map(|(s, _)| s)
            );
        }
    }

    #[test]
    fn guarded_decoding_keeps_offsets_and_checks_inside_long_quotes() {
        let source = format!("\"{}\"", " name = \\\"a🚀\\\" # test \\\\ \n".repeat(200));
        let budget = crate::ScriptParseBudget::default();
        let bounded = parse_quoted_script_bounded::<std::convert::Infallible>(
            &source,
            budget,
            &mut || Ok(()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(bounded, parse_quoted_script(&source));
        let mut calls = 0;
        let result = parse_quoted_script_bounded(&source, budget, &mut || {
            calls += 1;
            if calls == 3 { Err("stop") } else { Ok(()) }
        });
        assert_eq!(result, Err("stop"));
        assert_eq!(calls, 3);
    }

    #[test]
    fn quoted_script_maps_escaped_quotes_and_utf8_back_to_source() {
        let source = "\"name = \\\"界\\\"\nvalue = yes\"";
        let script = parse_quoted_script(source).expect("quoted script");
        assert_eq!(script.parsed().source(), "name = \"界\"\nvalue = yes");
        let quoted = script
            .parsed()
            .tokens()
            .iter()
            .find(|token| token.kind() == crate::TokenKind::Quoted)
            .expect("inner quote");
        let mapped = script
            .source_map()
            .decoded_range(quoted.range())
            .expect("mapped quote");
        assert_eq!(
            &source
                [usize::try_from(mapped.start()).unwrap()..usize::try_from(mapped.end()).unwrap()],
            "\\\"界\\\""
        );
    }

    #[test]
    fn quoted_script_keeps_recovery_for_incomplete_payload_and_outer_quote() {
        let script = parse_quoted_script("\"if = { value = yes").expect("quoted script");
        assert!(!script.is_closed());
        assert!(!script.parsed().errors().is_empty());
        assert_eq!(
            script.source_map().source_offset(5),
            Some(4),
            "source offsets include the opening quote"
        );
    }

    #[test]
    fn quoted_script_insertions_escape_only_quote_payload_syntax() {
        assert_eq!(
            encode_quoted_script_text("name = \"x\"\\path\nnext = yes"),
            "name = \\\"x\\\"\\\\path\nnext = yes"
        );
    }

    #[test]
    fn nested_quoted_script_tokens_decode_exactly_one_layer_at_a_time() {
        let inner_payload = r#"value = "slash\\\"quote"
next = yes"#;
        let inner_token = format!("\"{}\"", encode_quoted_script_text(inner_payload));
        let outer_payload = format!("nested = {inner_token}");
        let outer_token = format!("\"{}\"", encode_quoted_script_text(&outer_payload));

        let outer = parse_quoted_script(&outer_token).expect("outer quoted Script");
        assert_eq!(outer.parsed().source(), outer_payload);
        let nested_source = outer
            .parsed()
            .tokens()
            .iter()
            .find(|token| token.kind() == crate::TokenKind::Quoted)
            .and_then(|token| outer.parsed().text(token.range()))
            .expect("nested quoted token");
        assert_eq!(nested_source, inner_token);

        let inner = parse_quoted_script(nested_source).expect("inner quoted Script");
        assert_eq!(inner.parsed().source(), inner_payload);
    }

    #[test]
    fn quoted_script_source_map_is_monotonic_and_round_trips_boundaries() {
        for payload in [
            "first = yes\r\nsecond = no",
            "emoji = 😀\nname = \"界\"",
            "unknown = \\q\nslashes = \\\\",
            "nested = \\\"value = \\\\\\\"x\\\\\\\"\\\"",
        ] {
            let source = format!("\"{}\"", encode_quoted_script_text(payload));
            let script = parse_quoted_script(&source).expect("quoted script");
            assert_eq!(script.parsed().source(), payload);
            let mut previous = 0;
            for decoded in 0..=payload.len() {
                let decoded = u32::try_from(decoded).expect("bounded fixture");
                let source_offset = script
                    .source_map()
                    .decoded_offset(decoded)
                    .expect("decoded boundary");
                assert!(source_offset >= previous, "source map must be monotonic");
                assert_eq!(
                    script.source_map().source_offset(source_offset),
                    Some(decoded),
                    "mapped decoded boundaries must invert exactly"
                );
                previous = source_offset;
            }
        }
    }
}
