//! Loss-aware Paradox text syntax boundary.
//!
//! The Phase 3 facade exposes grammar-shaped, loss-aware CST nodes and stable syntax errors for
//! reusable Paradox script and localisation frontends. A game profile classifies files and
//! selects the appropriate frontend.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use text::TextRange;

mod cst;
mod incremental;
pub use incremental::{
    QuotedScriptEdit, ScriptTokenEdit, parse_script_after_quoted_edit, prepare_script_quoted_edit,
    prepare_script_token_edit,
};
pub mod format;
mod localisation;
#[path = "localisation/text.rs"]
pub mod localisation_text;
pub mod lua;
mod quoted;
mod script;
pub use script::starts_script_comment;

pub(crate) use cst::SyntaxTreeBuilder;
pub use cst::{
    CstChildren, CstKind, CstNode, SyntaxError, SyntaxErrorKind, SyntaxToken, SyntaxTree, TokenKind,
};
pub use quoted::{
    QuotedScript, QuotedScriptSourceMap, decode_quoted_script, decode_quoted_script_text,
    encode_quoted_script_text, parse_quoted_script, parse_quoted_script_bounded,
};

/// One of the reusable Paradox text frontends.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum FileFormat {
    /// Paradox key/value script.
    Script,
    /// EU4 localisation YAML-like text.
    Localisation,
}

/// A source edit applied to a parsed syntax document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntaxEdit {
    /// UTF-8 byte range to replace. `None` means a full-document replacement.
    pub range: Option<TextRange>,
    /// Replacement text.
    pub replacement: String,
}

impl SyntaxEdit {
    /// Creates a full-document edit.
    #[must_use]
    pub fn full(replacement: impl Into<String>) -> Self {
        Self {
            range: None,
            replacement: replacement.into(),
        }
    }

    /// Creates a ranged edit.
    #[must_use]
    pub fn ranged(range: TextRange, replacement: impl Into<String>) -> Self {
        Self {
            range: Some(range),
            replacement: replacement.into(),
        }
    }
}

/// Failure to apply a syntax edit without guessing at offsets.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EditError {
    /// The requested range is outside the source or splits a UTF-8 code point.
    InvalidRange(TextRange),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRange(range) => {
                write!(
                    formatter,
                    "invalid syntax edit range {}..{}",
                    range.start(),
                    range.end()
                )
            }
        }
    }
}

impl std::error::Error for EditError {}

pub(crate) struct ParseParts {
    tree: SyntaxTree,
    tokens: Vec<SyntaxToken>,
    errors: Vec<SyntaxError>,
}

/// Source-independent syntax data suitable for a persistent parse cache.
///
/// The lossless source remains owned by the caller because formatter, diagnostics, and lowering
/// all need to read it. Keeping it out of this representation avoids writing the same file text
/// twice when a cache entry is materialized.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ParsedFileCache {
    /// Frontend used to construct the syntax tree.
    pub format: FileFormat,
    /// Flat CST arena with source-relative ranges.
    pub tree: SyntaxTree,
    /// Lexical tokens in source order.
    pub tokens: Vec<SyntaxToken>,
    /// Recoverable syntax diagnostics.
    pub errors: Vec<SyntaxError>,
    /// Monotonic parse revision retained for callers that use it as a cache-local marker.
    pub revision: u64,
}

/// A loss-aware parsed EU4 document.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ParsedFile {
    // Only a complete local parse can vouch for all token boundaries.
    // Cache contents and bounded prefixes need independent validation.
    #[serde(skip)]
    complete_parse: bool,
    format: FileFormat,
    source: Arc<str>,
    tree: SyntaxTree,
    tokens: Arc<Vec<SyntaxToken>>,
    errors: Vec<SyntaxError>,
    revision: u64,
}

impl PartialEq for ParsedFile {
    fn eq(&self, other: &Self) -> bool {
        self.format == other.format
            && self.source == other.source
            && self.tree == other.tree
            && self.tokens == other.tokens
            && self.errors == other.errors
            && self.revision == other.revision
    }
}

impl Eq for ParsedFile {}

impl ParsedFile {
    fn from_parts(
        format: FileFormat,
        source: Arc<str>,
        parts: ParseParts,
        revision: u64,
        complete_parse: bool,
    ) -> Self {
        Self {
            complete_parse,
            format,
            source,
            tree: parts.tree,
            tokens: Arc::new(parts.tokens),
            errors: parts.errors,
            revision,
        }
    }

    /// Returns the selected frontend kind.
    #[must_use]
    pub const fn format(&self) -> FileFormat {
        self.format
    }

    /// Returns the lossless source text retained by this parse handle.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Clones the shared source handle without copying the source text.
    #[must_use]
    pub fn source_handle(&self) -> Arc<str> {
        Arc::clone(&self.source)
    }

    /// Returns the flat CST arena retained by this parse.
    #[must_use]
    pub const fn tree(&self) -> &SyntaxTree {
        &self.tree
    }

    /// Returns the typed CST root as a borrowed handle.
    #[must_use]
    pub fn root(&self) -> CstNode<'_> {
        self.tree.root()
    }

    /// Returns lexical tokens in source order.
    #[must_use]
    pub fn tokens(&self) -> &[SyntaxToken] {
        &self.tokens
    }

    /// Returns the source text covered by a token or node range.
    #[must_use]
    pub fn text(&self, range: TextRange) -> Option<&str> {
        let start = usize::try_from(range.start()).ok()?;
        let end = usize::try_from(range.end()).ok()?;
        self.source.get(start..end)
    }

    /// Returns syntax errors, in source order.
    #[must_use]
    pub fn errors(&self) -> &[SyntaxError] {
        &self.errors
    }

    /// Returns the monotonically increasing parse revision.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Extracts the source-independent portion used by persistent parse caches.
    #[must_use]
    pub fn cache_data(&self) -> ParsedFileCache {
        ParsedFileCache {
            format: self.format,
            tree: self.tree.clone(),
            tokens: self.tokens.as_ref().clone(),
            errors: self.errors.clone(),
            revision: self.revision,
        }
    }

    /// Rehydrates a cached syntax tree with the source text it was validated against.
    #[must_use]
    pub fn from_cache_data(data: ParsedFileCache, source: &str) -> Self {
        Self::from_shared_cache_data(data, Arc::from(source))
    }

    /// Rehydrates a validated tree using the caller's immutable source allocation.
    #[must_use]
    pub fn from_shared_cache_data(data: ParsedFileCache, source: Arc<str>) -> Self {
        Self {
            complete_parse: false,
            format: data.format,
            source,
            tree: data.tree,
            tokens: Arc::new(data.tokens),
            errors: data.errors,
            revision: data.revision,
        }
    }

    /// Returns whether a deserialized parse can safely be reused for the supplied source.
    ///
    /// Persistent parse caches are untrusted input. Besides matching the source fingerprint,
    /// callers use this structural check to reject out-of-range or cross-parent CST ranges before
    /// the tree reaches lowering and editor queries.
    #[must_use]
    pub fn is_valid_for(&self, format: FileFormat, source: &str) -> bool {
        self.format == format
            && self.source.as_ref() == source
            && matches!(
                (format, self.root().kind()),
                (FileFormat::Script, CstKind::Document)
                    | (FileFormat::Localisation, CstKind::LocalisationDocument)
            )
            && valid_node(self.root(), None, source)
            && self
                .tokens
                .iter()
                .all(|token| valid_range(token.range(), source))
            && self
                .errors
                .iter()
                .all(|error| valid_range(error.range, source))
    }

    /// Applies one edit and reparses the affected frontend.
    ///
    /// The public operation is deliberately edit-shaped so the workspace can later replace the
    /// implementation can later add subtree reuse without changing callers.
    /// The Phase 3 correctness boundary is that its root, token sequence, and diagnostics are
    /// identical to a full parse of the resulting source.
    pub fn apply_edit(&self, edit: &SyntaxEdit) -> Result<Self, EditError> {
        let mut source = self.source.to_string();
        if let Some(range) = edit.range {
            let start = usize::try_from(range.start()).ok();
            let end = usize::try_from(range.end()).ok();
            let valid = start
                .zip(end)
                .is_some_and(|(start, end)| start <= end && source.get(start..end).is_some());
            if !valid {
                return Err(EditError::InvalidRange(range));
            }
            if let (Some(start), Some(end)) = (start, end) {
                source.replace_range(start..end, &edit.replacement);
            }
        } else {
            source = edit.replacement.clone();
        }
        Ok(parse_with_revision(
            self.format,
            Arc::from(source),
            self.revision.saturating_add(1),
        ))
    }
}

/// Creates a typed parse handle for one EU4 text frontend.
#[must_use]
pub fn parse(format: FileFormat, source: &str) -> ParsedFile {
    parse_shared(format, Arc::from(source))
}

/// Parses a shared document or disk revision without copying its source text.
#[must_use]
pub fn parse_shared(format: FileFormat, source: Arc<str>) -> ParsedFile {
    parse_with_revision(format, source, 0)
}

/// Resource frontier reached by a secondary script parse. No partial CST or
/// synthetic syntax error is returned as a successfully parsed document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptParseLimit {
    Bytes,
    Nodes,
    Depth,
}

/// Limits checked before source allocation and during token/container scanning.
#[derive(Clone, Copy, Debug)]
pub struct ScriptParseBudget {
    pub bytes: usize,
    pub nodes: usize,
    pub depth: usize,
}
impl Default for ScriptParseBudget {
    fn default() -> Self {
        Self {
            bytes: 1024 * 1024,
            nodes: 50_000,
            depth: 128,
        }
    }
}

/// Parses a secondary script with checkpoints during long tokens, comments,
/// whitespace and node creation. Cancelled/limited candidates are discarded.
pub fn parse_script_bounded<E>(
    source: &str,
    budget: ScriptParseBudget,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Result<ParsedFile, ScriptParseLimit>, E> {
    checkpoint()?;
    if source.len() > budget.bytes {
        return Ok(Err(ScriptParseLimit::Bytes));
    }
    let mut cancellation = None;
    let mut limit = None;
    let parts = script::parse_guarded(source, &mut |_, nodes, depth| {
        if let Err(error) = checkpoint() {
            cancellation = Some(error);
            return false;
        }
        limit = if depth > budget.depth {
            Some(ScriptParseLimit::Depth)
        } else if nodes >= budget.nodes {
            Some(ScriptParseLimit::Nodes)
        } else {
            None
        };
        limit.is_none()
    });
    if let Some(error) = cancellation {
        return Err(error);
    }
    let Some(parts) = parts else {
        return Ok(Err(limit.unwrap_or(ScriptParseLimit::Nodes)));
    };
    checkpoint()?;
    Ok(Ok(ParsedFile::from_parts(
        FileFormat::Script,
        Arc::from(source),
        parts,
        0,
        true,
    )))
}

/// A bounded prefix plus the first unparsed byte. Ancestor completion has at most
/// a constant number of nodes per active nesting level; it introduces no new scan.
pub struct ScriptParseProgress {
    pub parsed: Option<ParsedFile>,
    pub frontier: Option<(ScriptParseLimit, u32)>,
}

pub fn parse_script_prefix_bounded<E>(
    source: &str,
    budget: ScriptParseBudget,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<ScriptParseProgress, E> {
    checkpoint()?;
    if source.len() > budget.bytes {
        return Ok(ScriptParseProgress {
            parsed: None,
            frontier: Some((ScriptParseLimit::Bytes, 0)),
        });
    }
    let mut cancellation = None;
    let mut frontier = None;
    let (parts, stopped) = script::parse_guarded_prefix(source, &mut |offset, nodes, depth| {
        if let Err(error) = checkpoint() {
            cancellation = Some(error);
            return false;
        }
        let limit = if depth > budget.depth {
            Some(ScriptParseLimit::Depth)
        } else if nodes >= budget.nodes {
            Some(ScriptParseLimit::Nodes)
        } else {
            None
        };
        if let Some(limit) = limit {
            frontier = Some((limit, offset as u32));
            return false;
        }
        true
    });
    if let Some(error) = cancellation {
        return Err(error);
    }
    checkpoint()?;
    debug_assert!(!stopped || frontier.is_some());
    Ok(ScriptParseProgress {
        parsed: Some(ParsedFile::from_parts(
            FileFormat::Script,
            Arc::from(source),
            parts,
            0,
            !stopped,
        )),
        frontier,
    })
}

fn parse_with_revision(format: FileFormat, source: Arc<str>, revision: u64) -> ParsedFile {
    let parts = match format {
        FileFormat::Script => script::parse(source.as_ref()),
        FileFormat::Localisation => localisation::parse(source.as_ref()),
    };
    ParsedFile::from_parts(format, source, parts, revision, true)
}

fn valid_node(node: CstNode<'_>, parent: Option<TextRange>, source: &str) -> bool {
    valid_range(node.range(), source)
        && parent.is_none_or(|parent| {
            parent.start() <= node.range().start() && node.range().end() <= parent.end()
        })
        && node
            .children()
            .all(|child| valid_node(child, Some(node.range()), source))
}

fn valid_range(range: TextRange, source: &str) -> bool {
    let Some(start) = usize::try_from(range.start()).ok() else {
        return false;
    };
    let Some(end) = usize::try_from(range.end()).ok() else {
        return false;
    };
    start <= end && end <= source.len() && source.get(start..end).is_some()
}

pub(crate) fn range(start: usize, end: usize) -> TextRange {
    let start = u32::try_from(start).unwrap_or(u32::MAX);
    let end = u32::try_from(end).unwrap_or(u32::MAX).max(start);
    TextRange::new(start, end).unwrap_or_else(|| TextRange::empty(start))
}

#[cfg(test)]
mod tests {
    use text::TextRange;

    use super::{CstKind, EditError, FileFormat, SyntaxEdit, SyntaxErrorKind, parse};

    #[test]
    fn covering_children_match_linear_lookup_including_recovery_and_empty_ranges() {
        fn check(node: super::CstNode<'_>) {
            for child in node.children() {
                let span = child.range();
                for range in [
                    span,
                    TextRange::empty(span.start()),
                    TextRange::empty(span.end()),
                ] {
                    let expected = node.children().filter(|other| {
                        other.range().start() <= range.start() && range.end() <= other.range().end()
                    });
                    assert!(
                        node.children_covering(range).eq(expected),
                        "{node:?} {range:?}"
                    );
                }
                check(child);
            }
        }
        for source in [
            "a = { [[P] key = $P$ ] } b = rgb { 1 2 3 } # comment\nc = yes",
            "a = } b = { [[!P] broken = ] c = \"unterminated",
            "a = { x = y z = { k = } } a =",
        ] {
            for end in 0..=source.len() {
                check(parse(FileFormat::Script, &source[..end]).root());
            }
        }
        check(parse(FileFormat::Localisation, "l_english:\n bad\n k:0 \"🙂\"\n").root());
    }

    #[test]
    fn phase0_parse_preserves_source() {
        let parsed = parse(FileFormat::Script, "# comment\nkey = value");
        assert_eq!(parsed.source(), "# comment\nkey = value");
        assert!(parsed.errors().is_empty());
        assert_eq!(parsed.root().kind(), CstKind::Document);
    }

    #[test]
    fn script_comments_stop_before_the_next_line_and_respect_token_context() {
        let source = "a = one; a = two\r\n! ignore }\nb = \"a;!#b\" ! tail\n[[!P] c != yes ]";
        let parsed = parse(FileFormat::Script, source);
        assert!(parsed.errors().is_empty(), "{:?}", parsed.errors());
        let children = parsed
            .root()
            .children()
            .map(|child| (child.kind(), parsed.text(child.range()).unwrap().trim_end()))
            .collect::<Vec<_>>();
        assert_eq!(
            children,
            [
                (CstKind::Property, "a = one"),
                (CstKind::Comment, "; a = two"),
                (CstKind::Comment, "! ignore }"),
                (CstKind::Property, "b = \"a;!#b\""),
                (CstKind::Comment, "! tail"),
                (CstKind::ParameterBlock, "[[!P] c != yes ]"),
            ]
        );
        for comment in [";", "!", "#"] {
            let parsed = parse(
                FileFormat::Script,
                &format!("a = {comment} b = 3\nvalid = yes"),
            );
            assert_eq!(parsed.errors().len(), 1);
            assert_eq!(parsed.errors()[0].kind, SyntaxErrorKind::MissingValue);
        }
    }

    #[test]
    fn script_cst_preserves_duplicate_properties_comments_and_headers() {
        let parsed = parse(
            FileFormat::Script,
            "# note\nname = one\nname = two\nrgb { 1 2 3 }\n[[!country] value = yes]",
        );
        assert!(parsed.errors().is_empty(), "errors: {:?}", parsed.errors());
        assert_eq!(parsed.root().child_count(), 5);
        assert_eq!(
            parsed.root().child(1).expect("child").kind(),
            CstKind::Property
        );
        assert_eq!(
            parsed.root().child(3).expect("child").kind(),
            CstKind::HeaderBlock
        );
        assert_eq!(
            parsed.root().child(4).expect("child").kind(),
            CstKind::ParameterBlock
        );
        assert_eq!(
            parsed.text(parsed.root().child(0).expect("child").range()),
            Some("# note")
        );
    }

    #[test]
    fn script_accepts_quoted_property_keys() {
        let parsed = parse(
            FileFormat::Script,
            "monarch_names = { \"Friedrich #0\" = 100 }\n",
        );
        assert!(parsed.errors().is_empty(), "errors: {:?}", parsed.errors());
        let monarch_names = parsed.root().child(0).expect("child");
        let block = monarch_names
            .children()
            .find(|child| child.kind() == CstKind::Value)
            .and_then(|value| {
                value
                    .children()
                    .find(|child| child.kind() == CstKind::Block)
            })
            .expect("monarch names block");
        assert_eq!(block.child_count(), 1);
        assert_eq!(block.child(0).expect("child").kind(), CstKind::Property);
        let key = block
            .child(0)
            .expect("child")
            .children()
            .find(|child| child.kind() == CstKind::Key)
            .expect("quoted key");
        assert_eq!(parsed.text(key.range()), Some("\"Friedrich #0\""));
    }

    #[test]
    fn script_accepts_anonymous_nested_vector_blocks() {
        let parsed = parse(
            FileFormat::Script,
            "position = { { 0.0 -5.0 0.0 } { 0.0 -6.5 0.0 } }\n",
        );
        assert!(parsed.errors().is_empty(), "errors: {:?}", parsed.errors());
        let value = parsed
            .root()
            .child(0)
            .expect("child")
            .children()
            .find(|child| child.kind() == CstKind::Value)
            .expect("position value");
        let outer = value
            .children()
            .find(|child| child.kind() == CstKind::Block)
            .expect("outer block");
        assert_eq!(
            outer
                .children()
                .filter(|child| child.kind() == CstKind::Block)
                .count(),
            2
        );
    }

    #[test]
    fn syntax_errors_have_stable_codes_and_safe_ranges() {
        let parsed = parse(FileFormat::Script, "key = { value = \"unfinished");
        assert!(parsed.errors().iter().any(|error| {
            error.kind == SyntaxErrorKind::UnterminatedString
                && error.code() == "pdc-parser-unterminated-string"
        }));
        assert!(parsed.errors().iter().all(|error| {
            parsed.text(error.range).is_some()
                && usize::try_from(error.range.end()).unwrap_or(usize::MAX) <= parsed.source().len()
        }));
    }

    #[test]
    fn rust_parser_recovery_nodes_map_to_stable_errors() {
        let parsed = parse(FileFormat::Script, "\"top_level_string\"");
        assert!(parsed.errors().iter().any(|error| {
            error.kind == SyntaxErrorKind::UnexpectedToken
                && error.code() == "pdc-parser-unexpected-token"
        }));
    }

    #[test]
    fn localisation_has_typed_facade() {
        let localisation = parse(
            FileFormat::Localisation,
            "l_english:\nhello:0 \"Hello $NAME$\"\nother:0 text # note\n",
        );
        assert!(
            localisation.errors().is_empty(),
            "errors: {:?}",
            localisation.errors()
        );
        assert_eq!(localisation.root().child_count(), 3);
        assert_eq!(
            localisation.root().child(1).expect("child").kind(),
            CstKind::LocalisationEntry
        );
    }

    #[test]
    fn localisation_entries_allow_missing_version_digits() {
        let localisation = parse(
            FileFormat::Localisation,
            "l_english:\nhello: \"text\"\nother:0 \"text\"\nlast: text\n",
        );
        assert!(
            localisation.errors().is_empty(),
            "errors: {:?}",
            localisation.errors()
        );
        let entries = localisation
            .root()
            .children()
            .filter(|child| child.kind() == CstKind::LocalisationEntry)
            .count();
        assert_eq!(entries, 3);
    }

    #[test]
    fn incremental_edits_match_full_reparse() {
        let mut current = parse(FileFormat::Script, "name = one\nvalue = yes\n");
        let edits = [
            SyntaxEdit::ranged(TextRange::new(8, 11).expect("range"), "two"),
            SyntaxEdit::ranged(TextRange::new(0, 4).expect("range"), "title"),
            SyntaxEdit::full("title = final\n"),
        ];
        for edit in edits {
            let next = current.apply_edit(&edit).expect("edit should apply");
            let expected = parse(FileFormat::Script, next.source());
            assert_eq!(next.root(), expected.root());
            assert_eq!(next.tokens(), expected.tokens());
            assert_eq!(next.errors(), expected.errors());
            current = next;
        }
        assert_eq!(current.revision(), 3);
    }

    #[test]
    fn edit_rejects_out_of_bounds_and_code_point_splitting_ranges() {
        // The three-byte key makes mid-code-point boundaries representable in plain u32s.
        let parsed = parse(FileFormat::Script, "名 = one");
        for (start, end) in [(0, 2), (1, 4), (7, 99), (10, 10)] {
            let range = TextRange::new(start, end).expect("constructible range");
            let error = parsed
                .apply_edit(&SyntaxEdit::ranged(range, "x"))
                .expect_err("edit outside the source or inside a code point must fail");
            assert_eq!(error, EditError::InvalidRange(range));
            assert_eq!(
                error.to_string(),
                format!("invalid syntax edit range {start}..{end}")
            );
        }
        // The boundaries around the rejections stay editable.
        let edited = parsed
            .apply_edit(&SyntaxEdit::ranged(
                TextRange::new(6, 9).expect("range"),
                "two",
            ))
            .expect("edit on code point boundaries applies");
        assert_eq!(edited.source(), "名 = two");
        assert_eq!(edited.revision(), 1);
    }

    #[test]
    fn script_syntax_errors_report_missing_values_and_unterminated_delimiters() {
        for (source, expected) in [
            ("key =", SyntaxErrorKind::MissingValue),
            ("block {\n", SyntaxErrorKind::UnterminatedBlock),
            (
                "[[!country] value = yes",
                SyntaxErrorKind::UnterminatedParameterBlock,
            ),
        ] {
            let parsed = parse(FileFormat::Script, source);
            assert!(
                parsed
                    .errors()
                    .iter()
                    .any(|error| error.kind == expected && error.code() == expected.code()),
                "`{source}` must report {} ({expected:?}): {:?}",
                expected.code(),
                parsed.errors()
            );
            assert!(
                parsed
                    .errors()
                    .iter()
                    .all(|error| parsed.text(error.range).is_some())
            );
        }
    }

    #[test]
    fn localisation_syntax_errors_report_invalid_entries_and_unterminated_strings() {
        for (source, expected) in [
            (
                "l_english:\n: orphan\n",
                SyntaxErrorKind::InvalidLocalisationEntry,
            ),
            (
                "l_english:\nkey:0\n",
                SyntaxErrorKind::InvalidLocalisationEntry,
            ),
            (
                "l_english:\nkey:0 \"unfinished\n",
                SyntaxErrorKind::UnterminatedLocalisationString,
            ),
        ] {
            let parsed = parse(FileFormat::Localisation, source);
            assert!(
                parsed
                    .errors()
                    .iter()
                    .any(|error| error.kind == expected && error.code() == expected.code()),
                "`{source}` must report {} ({expected:?}): {:?}",
                expected.code(),
                parsed.errors()
            );
            assert!(
                parsed
                    .errors()
                    .iter()
                    .all(|error| parsed.text(error.range).is_some())
            );
        }
    }

    #[test]
    fn empty_and_truncated_inputs_keep_a_typed_root_and_safe_error_ranges() {
        for (format, kind) in [
            (FileFormat::Script, CstKind::Document),
            (FileFormat::Localisation, CstKind::LocalisationDocument),
        ] {
            let parsed = parse(format, "");
            assert_eq!(parsed.root().kind(), kind);
            assert!(parsed.errors().is_empty(), "errors: {:?}", parsed.errors());
        }

        // Truncated tails of otherwise valid documents recover with in-range errors.
        for (format, source) in [
            (FileFormat::Script, "key = \"value"),
            (FileFormat::Script, "block {"),
            (FileFormat::Localisation, "l_english:\nkey:0 \"val"),
        ] {
            let parsed = parse(format, source);
            assert!(
                !parsed.errors().is_empty(),
                "`{source}` must report recovery errors"
            );
            assert!(parsed.errors().iter().all(|error| {
                parsed.text(error.range).is_some()
                    && usize::try_from(error.range.end()).unwrap_or(usize::MAX) <= source.len()
            }));
        }
    }
}

#[cfg(test)]
mod bounded_tests {
    use super::*;
    #[test]
    fn limited_parse_never_publishes_budget_damage_as_syntax_errors() {
        let budget = ScriptParseBudget {
            bytes: 1024 * 1024,
            nodes: 40,
            depth: 8,
        };
        let parse = |source: &str| {
            parse_script_bounded::<std::convert::Infallible>(source, budget, &mut || Ok(()))
                .unwrap()
        };
        assert_eq!(
            parse(&"{".repeat(10_000)).unwrap_err(),
            ScriptParseLimit::Depth
        );
        assert_eq!(
            parse(&"a = 1 ".repeat(10_000)).unwrap_err(),
            ScriptParseLimit::Nodes
        );
        assert_eq!(
            parse(&"a".repeat(1024 * 1024 + 1)).unwrap_err(),
            ScriptParseLimit::Bytes
        );
        assert!(parse("a = { b = 1 }").unwrap().errors().is_empty());
    }
    #[test]
    fn cancellation_interrupts_giant_tokens_comments_whitespace_and_recovery() {
        for source in [
            "a".repeat(900_000),
            format!("#{}", "a".repeat(900_000)),
            " ".repeat(900_000),
            "!".repeat(900_000),
            format!("\"{}\"", "a".repeat(900_000)),
        ] {
            let mut checkpoints = 0;
            let result = parse_script_bounded(&source, Default::default(), &mut || {
                checkpoints += 1;
                if checkpoints >= 5 {
                    Err("cancelled")
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.unwrap_err(), "cancelled");
            assert_eq!(checkpoints, 5);
        }
    }
    #[test]
    fn scans_check_before_consuming_the_last_unit_of_each_chunk() {
        // Bare values and comments count bytes. In strings a Unicode
        // scalar or one escaped scalar consumes a single unit.
        for (source, expected) in [
            ("x".repeat(700), [0, 253, 509]),
            (format!("#{}\r\n", "字".repeat(250)), [0, 253, 509]),
            (format!("\"{}\"", "字".repeat(700)), [0, 757, 1525]),
            (format!("\"{}\"", "\\🚀".repeat(700)), [0, 1261, 2541]),
        ] {
            let mut positions = Vec::new();
            let (_, stopped) = script::parse_guarded_prefix(&source, &mut |offset, _, _| {
                positions.push(offset);
                positions.len() < expected.len()
            });
            assert!(stopped);
            assert_eq!(positions, expected);
        }
    }

    #[test]
    fn long_guarded_tokens_match_complete_trees_and_error_recovery() {
        let block = format!(
            "\"key\" = {{ name ?= {} flag != x ; {}\r\n value = \"{}\" }}\n",
            "abc汉".repeat(130),
            "长注释".repeat(100),
            "quoted\\\"🚀".repeat(120),
        );
        for source in [
            block.clone(),
            format!("[[!FLAG] {block} ]\r\n! tail\rkey ? missing"),
            format!("rgb {{ {block} unfinished = \"{}\\", "abc🚀".repeat(100)),
        ] {
            let bounded = parse_script_bounded::<std::convert::Infallible>(
                &source,
                Default::default(),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
            assert_eq!(bounded, parse(FileFormat::Script, &source));
        }
    }

    #[test]
    fn bounded_success_matches_ordinary_lossless_parse() {
        for source in [
            "a = 1 # comment\nb = { c = \"x\\\"y\" }",
            "[[P] a = $P$ ]",
            "a = { missing = ",
            "rgb { 1 2 3 }",
        ] {
            let result = parse_script_bounded::<std::convert::Infallible>(
                source,
                Default::default(),
                &mut || Ok(()),
            )
            .unwrap()
            .unwrap();
            assert_eq!(result, parse(FileFormat::Script, source));
        }
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::*;
    #[test]
    fn partial_cst_preserves_prefix_and_bounds_ancestor_completion() {
        let budget = ScriptParseBudget {
            nodes: 40,
            depth: 8,
            bytes: 1024 * 1024,
        };
        let source = "early = value outer = { ".to_owned() + &"tail = 1 ".repeat(10_000) + "}";
        let result = parse_script_prefix_bounded::<std::convert::Infallible>(
            &source,
            budget,
            &mut || Ok(()),
        )
        .unwrap();
        let (limit, frontier) = result.frontier.unwrap();
        assert_eq!(limit, ScriptParseLimit::Nodes);
        assert!(frontier > "early = value".len() as u32 && frontier < source.len() as u32);
        let parsed = result.parsed.unwrap();
        assert!(parsed.tree().node_count() <= budget.nodes + 8 * budget.depth + 8);
        assert_eq!(parsed.source(), source);
        assert!(
            parsed
                .tokens()
                .iter()
                .any(|token| parsed.text(token.range()) == Some("early"))
        );
    }
    #[test]
    fn a_cancelled_prefix_is_never_published() {
        let mut checks = 0;
        let result = parse_script_prefix_bounded(
            &"tail = 1 ".repeat(10_000),
            Default::default(),
            &mut || {
                checks += 1;
                if checks > 10 {
                    Err("cancelled")
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(result, Err("cancelled")));
    }
}
