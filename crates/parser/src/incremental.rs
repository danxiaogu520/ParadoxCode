//! Exact CST rebasing when a single bare or complete quoted token changes.
use super::*;

/// A parsed edit whose unchanged CST structure was proved against one tree.
/// The previous tree is borrowed so the proof cannot be applied to another
/// document or to a later revision with the same text.
pub struct ScriptTokenEdit<'a> {
    previous: &'a ParsedFile,
    original: Option<SyntaxToken>,
    parsed: Arc<ParsedFile>,
}
/// A token edit returned by [`prepare_script_quoted_edit`].
pub type QuotedScriptEdit<'a> = ScriptTokenEdit<'a>;

impl ScriptTokenEdit<'_> {
    /// The token before the edit, or None for identical sources.
    pub fn original_token(&self) -> Option<SyntaxToken> {
        self.original
    }

    /// Whether this proof was constructed from this exact immutable tree.
    pub fn is_from(&self, previous: &ParsedFile) -> bool {
        std::ptr::eq(self.previous, previous)
    }
    /// The full parsed document with updated source and ranges.
    pub fn parsed(&self) -> Arc<ParsedFile> {
        self.parsed.clone()
    }
}

/// Reuses a valid full Script tree when the changed bytes stay inside one
/// quoted token. A single token scan proves the new closing/escape boundary;
/// all arena, token and ancestor ranges are checked while rebasing. The result
/// is equivalent to `parse(Script, source)` with its fresh revision of zero.
/// Any recovery syntax or edit crossing token boundaries requests a full parse.
#[must_use]
pub fn parse_script_after_quoted_edit(
    previous: &ParsedFile,
    source: Arc<str>,
) -> Option<ParsedFile> {
    prepare_script_quoted_edit(previous, source).map(|edit| Arc::unwrap_or_clone(edit.parsed))
}

/// Constructs a reusable proof of unchanged Script structure for HIR rebasing.
#[must_use]
pub fn prepare_script_quoted_edit(
    previous: &ParsedFile,
    source: Arc<str>,
) -> Option<QuotedScriptEdit<'_>> {
    prepare_token_edit(previous, source, false)
}

/// Reuse a full script tree for a change confined to a single bare or
/// quoted token. A new token must have the same kind and consume the
/// entire replacement. Delimiters, comments and recovery use full parsing.
#[must_use]
pub fn prepare_script_token_edit(
    previous: &ParsedFile,
    source: Arc<str>,
) -> Option<ScriptTokenEdit<'_>> {
    prepare_token_edit(previous, source, true)
}

fn prepare_token_edit(
    previous: &ParsedFile,
    source: Arc<str>,
    bare: bool,
) -> Option<ScriptTokenEdit<'_>> {
    if previous.format != FileFormat::Script || !previous.errors.is_empty() {
        return None;
    }
    let old = previous.source.as_ref();
    let prefix = text::common_prefix_bytes(old, &source);
    if prefix == old.len() && prefix == source.len() {
        verify_token_gaps(previous)?;
        let mut parsed = previous.clone();
        parsed.source = source;
        parsed.revision = 0;
        return Some(ScriptTokenEdit {
            original: None,
            previous,
            parsed: Arc::new(parsed),
        });
    }
    // An insertion can touch two tokens. Search from the first ending
    // at the edit and keep the original left-to-right tie break.
    let first = previous
        .tokens
        .partition_point(|token| (token.range().end() as usize) < prefix);
    let token = previous.tokens[first..]
        .iter()
        .take_while(|token| token.range().start() as usize <= prefix)
        .find(|token| {
            (token.kind() == TokenKind::Quoted || (bare && token.kind() == TokenKind::Bare))
                && old
                    .as_bytes()
                    .get(token.range().end() as usize..)
                    .is_some_and(|tail| source.as_bytes()[prefix..].ends_with(tail))
        })?;
    let delta = source.len() as i64 - old.len() as i64;
    let point = |p: u32| {
        if p <= token.range().start() {
            Some(p)
        } else if p >= token.range().end() {
            u32::try_from(i64::from(p) + delta).ok()
        } else {
            None
        }
    };
    let range = |r: TextRange| TextRange::new(point(r.start())?, point(r.end())?);
    let edited = range(token.range())?;
    let text = source.get(edited.start() as usize..edited.end() as usize)?;
    if !script::is_single_token(text, token.kind()) {
        return None;
    }
    verify_token_gaps(previous)?;
    // Token spelling lives in the source. A same-width edit leaves
    // every byte boundary, token kind and child link unchanged.
    if delta == 0 {
        return Some(ScriptTokenEdit {
            previous,
            original: Some(*token),
            parsed: Arc::new(ParsedFile {
                source,
                revision: 0,
                ..previous.clone()
            }),
        });
    }
    let tree = if previous.complete_parse && u32::try_from(old.len().max(source.len())).is_ok() {
        previous
            .tree
            .with_token_end(token.range().end(), edited.end())
    } else {
        previous.tree.try_map_ranges(range)?
    };
    let mut tokens = previous.tokens.as_ref().clone();
    for token in &mut tokens[first..] {
        *token = SyntaxToken::new(token.kind(), range(token.range())?);
    }
    Some(ScriptTokenEdit {
        original: Some(*token),
        previous,
        parsed: Arc::new(ParsedFile {
            complete_parse: previous.complete_parse,
            format: FileFormat::Script,
            source,
            tree,
            tokens: Arc::new(tokens),
            errors: Vec::new(),
            revision: 0,
        }),
    })
}

fn verify_token_gaps(previous: &ParsedFile) -> Option<()> {
    if previous.complete_parse {
        return Some(());
    }
    // Reject partial trees conservatively. An unaccounted byte could be
    // unparsed source or a condition's untokenized negation marker.
    let mut end = 0;
    for token in previous.tokens() {
        if token.range().start() > token.range().end()
            || !previous
                .source
                .get(end as usize..token.range().start() as usize)?
                .bytes()
                .all(|b| b.is_ascii_whitespace())
        {
            return None;
        }
        end = token.range().end();
    }
    if !previous
        .source
        .get(end as usize..)?
        .bytes()
        .all(|b| b.is_ascii_whitespace())
    {
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_rebasing_matches_fresh_trees_tokens_and_ancestors() {
        let fixtures = [
            "\u{feff}# 中文😀\r\nroot={value=\"PAYLOAD\" next={a=1}} tail=yes",
            "root={\"PAYLOAD\"=yes} tail={x=2}",
            "[[ARG] root={value=\"PAYLOAD\"}]",
            "root=\"PAYLOAD\" { nested=yes }",
        ];
        let alphabet = [
            'x', '"', '\\', '\n', '中', '😀', '$', '{', '}', ']', '=', '#',
        ];
        let mut seed = 991u64;
        for fixture in fixtures {
            let original = fixture.replace("PAYLOAD", "original");
            let previous = parse(FileFormat::Script, &original);
            assert!(previous.errors().is_empty(), "{fixture}");
            for n in 0..256 {
                let mut payload = String::new();
                for _ in 0..n % 32 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    payload.push(alphabet[(seed >> 32) as usize % alphabet.len()]);
                }
                let source = fixture.replace("PAYLOAD", &encode_quoted_script_text(&payload));
                let incremental =
                    parse_script_after_quoted_edit(&previous, Arc::from(source.as_str()))
                        .unwrap_or_else(|| panic!("single quoted token: {source:?}"));
                assert_eq!(incremental, parse(FileFormat::Script, &source), "{source}");
                assert!(incremental.is_valid_for(FileFormat::Script, &source));
            }
            assert_eq!(previous, parse(FileFormat::Script, &original));
        }
        let large =
            "before=1 ".repeat(5000) + "value=\"payload\" " + &"after={x=yes} ".repeat(5000);
        let previous = parse(FileFormat::Script, &large);
        let source = large.replace("payload", "new 中😀");
        assert_eq!(
            parse_script_after_quoted_edit(&previous, Arc::from(source.as_str())).unwrap(),
            parse(FileFormat::Script, &source)
        );
    }
    #[test]
    fn bare_edits_keep_the_exact_token_kind_and_grammar() {
        for pattern in [
            "root={ OLD = yes }",
            "root={name=OLD}",
            "root={ OLD other }",
            "root={[[!OLD]yes=1]}",
            "color=OLD { 1 2 3 }",
            "root={OLD\"quoted\"}",
        ] {
            let previous = parse(FileFormat::Script, pattern);
            assert!(previous.errors().is_empty(), "{pattern}");
            for value in [
                "N",
                "OLD.2",
                "A:B",
                "$KEY$",
                "Α中😀",
                "😀",
                "9",
                "longer_name",
            ] {
                let new = pattern.replace("OLD", value);
                let edit = prepare_script_token_edit(&previous, Arc::from(new.as_str()))
                    .unwrap_or_else(|| panic!("{new}"));
                assert!(edit.is_from(&previous));
                assert_eq!(edit.original_token().unwrap().kind(), TokenKind::Bare);
                assert_eq!(*edit.parsed(), parse(FileFormat::Script, &new), "{new}");
                assert!(prepare_script_quoted_edit(&previous, Arc::from(new.as_str())).is_none());
            }
            for value in [
                "",
                "#comment",
                "a = 1",
                "new\n",
                "a;b",
                "a]",
                "\"quoted\"",
                "x?=1",
                "{item}",
                "a b",
                "!text",
            ] {
                let new = pattern.replace("OLD", value);
                assert!(
                    prepare_script_token_edit(&previous, Arc::from(new.as_str())).is_none(),
                    "{new}"
                );
            }
        }
    }

    #[test]
    fn consecutive_edits_preserve_ancestors_across_prefixes_and_caches() {
        let original = "one={a=old} two={b=\"next\"} tail=yes";
        let initial = Arc::new(parse(FileFormat::Script, original));
        let mut parsed = initial.clone();
        for (before, after) in [
            ("old", "oldvalue"),
            ("oldvalue", "x"),
            ("x}", "old}"),
            ("next", "中文😀"),
            ("one", "longer"),
            ("yes", "ok"),
            ("中文😀", "abc"),
            ("abc", "c"),
            ("old", "final"),
        ] {
            let source = parsed.source().replacen(before, after, 1);
            let next = prepare_script_token_edit(&parsed, Arc::from(source.as_str()))
                .unwrap()
                .parsed();
            let cached = ParsedFile::from_cache_data(parsed.cache_data(), parsed.source());
            let restored = prepare_script_token_edit(&cached, Arc::from(source.as_str()))
                .unwrap()
                .parsed();
            let fresh = parse(FileFormat::Script, &source);
            assert_eq!(*next, fresh, "{source}");
            assert_eq!(*restored, fresh, "cached {source}");
            assert!(next.is_valid_for(FileFormat::Script, &source));
            assert_eq!(next.root(), fresh.root());
            parsed = next;
        }
        assert_eq!(*initial, parse(FileFormat::Script, original));
    }

    #[test]
    fn recovery_cross_token_and_early_quote_edits_fall_back() {
        let source = "a=\"one\" b=\"two\" # comment";
        let previous = parse(FileFormat::Script, source);
        for source in [
            "a=\"changed\" b=\"also_changed\" # comment",
            "a=\"one\" b=\"two\" # edit",
            "a=\"one\" b=\"too\"early\" # comment",
            "a=\"one\" b=\"unterminated # comment",
        ] {
            assert!(
                parse_script_after_quoted_edit(&previous, Arc::from(source)).is_none(),
                "{source}"
            );
        }
        let bad = parse(FileFormat::Script, "root={value=\"old\"");
        assert!(parse_script_after_quoted_edit(&bad, Arc::from("root={value=\"new\"")).is_none());
        let source = "value=\"old\" second=yes third={x=1}";
        let prefix = parse_script_prefix_bounded::<std::convert::Infallible>(
            source,
            ScriptParseBudget {
                nodes: 10,
                ..Default::default()
            },
            &mut || Ok(()),
        )
        .unwrap();
        assert!(prefix.frontier.is_some());
        assert!(
            parse_script_after_quoted_edit(
                &prefix.parsed.unwrap(),
                Arc::from(source.replace("old", "new"))
            )
            .is_none()
        );
    }
}
