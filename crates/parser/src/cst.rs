use std::{fmt, sync::Arc};

use serde::{Deserialize, Serialize};
use text::TextRange;

/// A loss-aware CST node kind shared by the EU4 syntax frontends.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum CstKind {
    /// Root node for a Script document.
    Document,
    /// A `key operator value` property.
    Property,
    /// Property key.
    Key,
    /// One of the eight supported Script operators.
    Operator,
    /// A value wrapper used by property nodes.
    Value,
    /// A mixed Script block.
    Block,
    /// An unquoted scalar.
    BareValue,
    /// A quoted scalar.
    QuotedString,
    /// A header followed by a block, such as `rgb { 1 2 3 }`.
    HeaderBlock,
    /// A conditional parameter block such as `[[!country] ... ]`.
    ParameterBlock,
    /// The condition inside a parameter block.
    ParameterCondition,
    /// A line comment.
    Comment,
    /// A UTF-8 BOM.
    Bom,
    /// Root node for a localisation document.
    LocalisationDocument,
    /// A localisation language header.
    LanguageHeader,
    /// A localisation entry.
    LocalisationEntry,
    /// A localisation key.
    LocalisationKey,
    /// A localisation entry version.
    Version,
    /// A quoted localisation value.
    LocalisationString,
    /// A recoverable unquoted localisation value.
    UnquotedValue,
    /// A parser recovery node.
    Error,
}

/// Flat arena holding one document's typed CST.
///
/// Node text is always read from the owning [`crate::ParsedFile`] source, so the arena stores
/// only kinds, ranges, and child links. Children of one node are contiguous in `edges`, which
/// keeps whole-tree memory proportional to node count (17 bytes per node plus 4 bytes per
/// child link) instead of one heap allocation per interior node.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct SyntaxTree {
    /// Node kind by node index.
    kinds: Arc<Vec<CstKind>>,
    /// Node range and child-link span by node index.
    cores: NodeTable,
    /// Child node indices; each node's children are one contiguous run.
    edges: Arc<Vec<u32>>,
    /// Index of the document root. Builders emit parents after children, so the root is the
    /// final pushed node.
    root: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct NodeCore {
    range: TextRange,
    first_edge: u32,
    edge_count: u32,
}

// A token never contains child nodes. In a complete script all endpoints
// at or after its old end move together. Keep one pending translation,
// folding typing in the same token and materializing on a different edit.
// The cache, equality and debug views always expose the logical ranges.
#[derive(Clone, Default, Deserialize)]
#[serde(transparent)]
struct NodeTable {
    rows: Arc<Vec<NodeCore>>,
    #[serde(skip)]
    edit: Option<(u32, u32)>,
}
impl NodeTable {
    #[inline]
    fn range(&self, i: usize) -> TextRange {
        let range = self.rows[i].range;
        let Some((before, after)) = self.edit else {
            return range;
        };
        let point = |offset| {
            if offset < before {
                offset
            } else {
                after + (offset - before)
            }
        };
        TextRange::new(point(range.start()), point(range.end()))
            .expect("complete token edit preserves nesting")
    }

    fn iter(&self) -> impl ExactSizeIterator<Item = NodeCore> {
        self.rows.iter().enumerate().map(|(i, &row)| NodeCore {
            range: self.range(i),
            ..row
        })
    }

    fn materialize(&mut self) {
        if self.edit.is_some() {
            let rows = self.iter().collect();
            self.rows = Arc::new(rows);
            self.edit = None;
        }
    }

    fn move_token_end(&mut self, old: u32, new: u32) {
        let start = match self.edit {
            None => old,
            Some((original, current)) if current == old => original,
            Some(_) => {
                self.materialize();
                old
            }
        };
        self.edit = (start != new).then_some((start, new));
    }
}

impl Serialize for NodeTable {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.edit.is_none() {
            self.rows.serialize(serializer)
        } else {
            serializer.collect_seq(self.iter())
        }
    }
}
impl fmt::Debug for NodeTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}
impl PartialEq for NodeTable {
    fn eq(&self, other: &Self) -> bool {
        if self.edit == other.edit {
            self.rows == other.rows
        } else {
            self.iter().eq(other.iter())
        }
    }
}
impl Eq for NodeTable {}

impl SyntaxTree {
    /// Returns the document root as a borrowed handle.
    #[must_use]
    pub fn root(&self) -> CstNode<'_> {
        CstNode {
            tree: self,
            index: self.root,
        }
    }

    /// Compare kinds and ordered child lists, ignoring all source positions.
    pub(crate) fn same_shape(&self, other: &Self) -> bool {
        // The parser normally emits the same post-order arena for a
        // whitespace-only rewrite. Compare the contiguous tables directly,
        // including each node's slice of the edge table.
        if self.root == other.root
            && self.node_count() == other.node_count()
            && self.kinds == other.kinds
            && self.edges == other.edges
            && self
                .cores
                .rows
                .iter()
                .zip(other.cores.rows.iter())
                .all(|(a, b)| a.first_edge == b.first_edge && a.edge_count == b.edge_count)
        {
            return true;
        }

        // Node indices and allocation order are not part of the syntax.
        fn equivalent(left: CstNode<'_>, right: CstNode<'_>) -> bool {
            left.kind() == right.kind()
                && left.child_count() == right.child_count()
                && left
                    .children()
                    .zip(right.children())
                    .all(|(a, b)| equivalent(a, b))
        }
        equivalent(self.root(), other.root())
    }

    pub(crate) fn with_token_end(&self, old: u32, new: u32) -> Self {
        let mut tree = self.clone();
        tree.cores.move_token_end(old, new);
        tree
    }

    pub(crate) fn try_map_ranges(
        &self,
        mut map: impl FnMut(TextRange) -> Option<TextRange>,
    ) -> Option<Self> {
        let mut tree = self.clone();
        tree.cores.materialize();
        for core in Arc::make_mut(&mut tree.cores.rows) {
            core.range = map(core.range)?;
        }
        Some(tree)
    }

    /// Returns the number of nodes in the tree, including the root.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.cores.rows.len()
    }
}

/// A borrowed handle to one node of a [`SyntaxTree`].
///
/// Handles are `Copy` and borrow only the immutable arena, so walking a document never
/// mutates or clones tree storage.
#[derive(Clone, Copy)]
pub struct CstNode<'tree> {
    tree: &'tree SyntaxTree,
    index: u32,
}

impl<'tree> CstNode<'tree> {
    pub(crate) fn new(tree: &'tree SyntaxTree, index: u32) -> Self {
        Self { tree, index }
    }

    /// Returns the node kind.
    #[must_use]
    pub fn kind(&self) -> CstKind {
        self.tree.kinds[self.index as usize]
    }

    /// Returns the half-open UTF-8 source range.
    #[must_use]
    pub fn range(&self) -> TextRange {
        self.tree.cores.range(self.index as usize)
    }

    /// Returns direct children in source order.
    #[must_use]
    pub fn children(&self) -> CstChildren<'tree> {
        let core = self.tree.cores.rows[self.index as usize];
        let first = core.first_edge as usize;
        let end = first + core.edge_count as usize;
        CstChildren {
            tree: self.tree,
            edges: self.tree.edges.get(first..end).unwrap_or_default().iter(),
        }
    }

    /// Direct children containing the entire range, in source order. Skip
    /// earlier siblings without walking a whole document for each token.
    pub fn children_covering(&self, range: TextRange) -> impl Iterator<Item = Self> {
        let children = self.children();
        let edges = children.edges.as_slice();
        let first = edges
            .partition_point(|&index| self.tree.cores.range(index as usize).end() < range.end());
        let tree = self.tree;
        edges[first..]
            .iter()
            .map(move |&index| Self::new(tree, index))
            .take_while(move |child| child.range().start() <= range.start())
            .filter(move |child| child.range().end() >= range.end())
    }

    /// Returns the number of direct children.
    #[must_use]
    pub fn child_count(&self) -> usize {
        self.tree.cores.rows[self.index as usize].edge_count as usize
    }

    /// Returns the child at one position, like indexing the children slice.
    #[must_use]
    pub fn child(&self, position: usize) -> Option<Self> {
        let core = self.tree.cores.rows[self.index as usize];
        if position >= core.edge_count as usize {
            return None;
        }
        self.tree
            .edges
            .get(core.first_edge as usize + position)
            .map(|index| Self {
                tree: self.tree,
                index: *index,
            })
    }

    /// Returns whether this node represents parser recovery.
    #[must_use]
    pub fn is_error(&self) -> bool {
        matches!(self.kind(), CstKind::Error)
    }
}

impl fmt::Debug for CstNode<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CstNode")
            .field("kind", &self.kind())
            .field("range", &self.range())
            .field("child_count", &self.child_count())
            .finish()
    }
}

/// Structural equality across trees, comparing kind, range, and children recursively.
/// Array-level identity for trees built identically lives on [`SyntaxTree`] instead.
impl<'a, 'b> PartialEq<CstNode<'b>> for CstNode<'a> {
    fn eq(&self, other: &CstNode<'b>) -> bool {
        self.kind() == other.kind()
            && self.range() == other.range()
            && self.child_count() == other.child_count()
            && self
                .children()
                .zip(other.children())
                .all(|(left, right)| left == right)
    }
}

impl Eq for CstNode<'_> {}

/// Iterator over one node's direct children.
#[derive(Clone, Debug)]
pub struct CstChildren<'tree> {
    tree: &'tree SyntaxTree,
    edges: std::slice::Iter<'tree, u32>,
}

impl<'tree> Iterator for CstChildren<'tree> {
    type Item = CstNode<'tree>;

    fn next(&mut self) -> Option<Self::Item> {
        self.edges
            .next()
            .map(|index| CstNode::new(self.tree, *index))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.edges.size_hint()
    }
}

impl DoubleEndedIterator for CstChildren<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.edges
            .next_back()
            .map(|index| CstNode::new(self.tree, *index))
    }
}

impl ExactSizeIterator for CstChildren<'_> {}
impl std::iter::FusedIterator for CstChildren<'_> {}

/// Incremental arena builder used by the syntax frontends.
///
/// Parsers push child node indices onto a shared stack and then emit the parent with
/// `child_count`; the builder splices that stack segment into the flat edge array, so tree
/// construction performs no per-node allocations.
#[derive(Default)]
pub(crate) struct SyntaxTreeBuilder {
    kinds: Vec<CstKind>,
    cores: Vec<NodeCore>,
    edges: Vec<u32>,
    /// Pending child indices below the current construction mark.
    children: Vec<u32>,
    /// Set once the arena's u32 index space is exhausted; parsing then stops gracefully.
    saturated: bool,
}

impl SyntaxTreeBuilder {
    pub(crate) fn with_capacity(nodes: usize) -> Self {
        Self {
            kinds: Vec::with_capacity(nodes),
            cores: Vec::with_capacity(nodes),
            edges: Vec::with_capacity(nodes),
            ..Self::default()
        }
    }

    /// Emits a node whose children are the top `child_count` pending indices.
    pub(crate) fn node(&mut self, kind: CstKind, range: TextRange, child_count: usize) -> u32 {
        debug_assert!(self.children.len() >= child_count);
        let first_edge = self.edges.len();
        if child_count != 0 {
            let mark = self.children.len() - child_count;
            self.edges.extend_from_slice(&self.children[mark..]);
            self.children.truncate(mark);
        }
        self.record_node(kind, range, first_edge, child_count)
    }

    /// A fixed-arity parent already has its child indices. Append them
    /// directly, leaving the construction stack for lists and blocks.
    pub(crate) fn fixed_node(&mut self, kind: CstKind, range: TextRange, children: &[u32]) -> u32 {
        let first_edge = self.edges.len();
        self.edges.extend_from_slice(children);
        self.record_node(kind, range, first_edge, children.len())
    }

    #[inline]
    fn record_node(
        &mut self,
        kind: CstKind,
        range: TextRange,
        first_edge: usize,
        child_count: usize,
    ) -> u32 {
        let index = self.cores.len() as u32;
        self.kinds.push(kind);
        self.cores.push(NodeCore {
            range,
            first_edge: first_edge as u32,
            edge_count: child_count as u32,
        });
        // The arena is index-addressed by u32. Reaching this bound needs a source on the
        // order of gigabytes; saturating stops the parse instead of corrupting the tree.
        self.saturated = self.cores.len() >= u32::MAX as usize;
        index
    }

    /// Queues one emitted node as a child of the parent under construction.
    pub(crate) fn push_child(&mut self, index: u32) {
        self.children.push(index);
    }

    /// Returns the current pending-child mark for span computations.
    pub(crate) fn child_mark(&self) -> usize {
        self.children.len()
    }

    /// Returns how many pending children were queued since a mark.
    pub(crate) fn children_since(&self, mark: usize) -> usize {
        self.children.len() - mark
    }

    /// Returns whether the arena index space is exhausted.
    pub(crate) fn is_saturated(&self) -> bool {
        self.saturated
    }

    /// Returns the emitted range of one node.
    pub(crate) fn node_range(&self, index: u32) -> TextRange {
        self.cores[index as usize].range
    }

    /// Finishes the tree, marking the last emitted node as the root.
    pub(crate) fn finish(self) -> SyntaxTree {
        SyntaxTree {
            root: (self.cores.len() as u32).wrapping_sub(1),
            kinds: Arc::new(self.kinds),
            cores: NodeTable {
                rows: Arc::new(self.cores),
                edit: None,
            },
            edges: Arc::new(self.edges),
        }
    }
}

/// A lexical token retained by a parsed file for token-preservation checks.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum TokenKind {
    /// An unquoted scalar.
    Bare,
    /// A quoted scalar, including its quotes.
    Quoted,
    /// An operator.
    Operator,
    /// An opening delimiter.
    OpenDelimiter,
    /// A closing delimiter.
    CloseDelimiter,
    /// A colon in a localisation header or entry.
    Colon,
    /// A line comment.
    Comment,
    /// A UTF-8 BOM.
    Bom,
}

impl TokenKind {
    /// Returns whether this token is trivia for token-preservation comparisons.
    #[must_use]
    pub const fn is_trivia(self) -> bool {
        matches!(self, Self::Comment | Self::Bom)
    }
}

/// A token range in a parsed source.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SyntaxToken {
    kind: TokenKind,
    range: TextRange,
}

impl SyntaxToken {
    pub(crate) const fn new(kind: TokenKind, range: TextRange) -> Self {
        Self { kind, range }
    }

    /// Returns the token kind.
    #[must_use]
    pub const fn kind(self) -> TokenKind {
        self.kind
    }

    /// Returns the token range.
    #[must_use]
    pub const fn range(self) -> TextRange {
        self.range
    }
}

/// Stable categories of syntax errors.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum SyntaxErrorKind {
    /// A token cannot be interpreted at the current grammar position.
    UnexpectedToken,
    /// A property has an operator but no value.
    MissingValue,
    /// A quoted string has no closing quote.
    UnterminatedString,
    /// A `{` block has no closing `}`.
    UnterminatedBlock,
    /// A `[[... ] ... ]` block has no closing delimiter.
    UnterminatedParameterBlock,
    /// A localisation entry is missing a key, value, or version digits.
    InvalidLocalisationEntry,
    /// A localisation string has no closing quote.
    UnterminatedLocalisationString,
}

impl SyntaxErrorKind {
    /// Returns a stable diagnostic code suitable for later LSP mapping.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::UnexpectedToken => "pdc-parser-unexpected-token",
            Self::MissingValue => "pdc-parser-missing-value",
            Self::UnterminatedString => "pdc-parser-unterminated-string",
            Self::UnterminatedBlock => "pdc-parser-unterminated-block",
            Self::UnterminatedParameterBlock => "pdc-parser-unterminated-parameter-block",
            Self::InvalidLocalisationEntry => "pdc-localisation-invalid-entry",
            Self::UnterminatedLocalisationString => "pdc-localisation-unterminated-string",
        }
    }
}

/// Message identity and source snippets are cached independently of UI language.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub(crate) enum SyntaxMessage {
    ClosingDelimiter(char),
    TopLevelValue,
    Character(String),
    MissingValue(String),
    ExpectedValue(String),
    Block,
    ParameterCondition,
    ConditionEnd,
    ParameterEnd,
    StringEnd,
    Operator,
    LocalisationKey,
    LocalisationValue,
    LocalisationEnd,
}

/// A stable, source-ranged syntax diagnostic candidate.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct SyntaxError {
    /// Stable error category.
    pub kind: SyntaxErrorKind,
    /// Source range associated with the error.
    pub range: TextRange,
    message: SyntaxMessage,
}

impl SyntaxError {
    /// Size of owned snippets when cloning a diagnostic into a bounded cache.
    #[must_use]
    pub fn payload_bytes(&self) -> usize {
        match &self.message {
            SyntaxMessage::Character(s)
            | SyntaxMessage::MissingValue(s)
            | SyntaxMessage::ExpectedValue(s) => s.len(),
            _ => 0,
        }
    }

    /// Render the original token in the display language of the requesting session.
    #[must_use]
    pub fn localized_message(&self, lang: text::UiLanguage) -> String {
        use SyntaxMessage as Message;
        match &self.message {
            Message::ClosingDelimiter(value) => {
                text::localized!(lang, "unexpected `{value}`", "多余的结束符 `{value}`")
            }
            Message::TopLevelValue => lang
                .pick(
                    "a top-level script value must be assigned to a key",
                    "顶层脚本值必须赋给一个键",
                )
                .to_owned(),
            Message::Character(value) => text::localized!(
                lang,
                "unexpected character `{value}`",
                "意外的字符 `{value}`"
            ),
            Message::MissingValue(value) => {
                text::localized!(lang, "`{value}` is missing a value", "`{value}` 缺少值")
            }
            Message::ExpectedValue(value) => text::localized!(
                lang,
                "expected a value, found `{value}`",
                "此处应填写值，实际为 `{value}`"
            ),
            Message::Block => lang
                .pick("script block is missing `}`", "脚本块缺少 `}`")
                .to_owned(),
            Message::ParameterCondition => lang
                .pick("parameter block is missing a condition", "参数块缺少条件")
                .to_owned(),
            Message::ConditionEnd => lang
                .pick("parameter condition is missing `]`", "参数条件缺少 `]`")
                .to_owned(),
            Message::ParameterEnd => lang
                .pick("parameter block is missing `]`", "参数块缺少 `]`")
                .to_owned(),
            Message::StringEnd => lang
                .pick("quoted string is missing `\"`", "字符串缺少结束引号 `\"`")
                .to_owned(),
            Message::Operator => lang
                .pick("invalid operator `?`", "无效的运算符 `?`")
                .to_owned(),
            Message::LocalisationKey => lang
                .pick("localisation line is missing a key", "本地化行缺少键")
                .to_owned(),
            Message::LocalisationValue => lang
                .pick("localisation entry is missing a value", "本地化条目缺少值")
                .to_owned(),
            Message::LocalisationEnd => lang
                .pick(
                    "localisation string is missing `\"`",
                    "本地化字符串缺少结束引号 `\"`",
                )
                .to_owned(),
        }
    }

    pub(crate) fn new(kind: SyntaxErrorKind, range: TextRange, message: SyntaxMessage) -> Self {
        Self {
            kind,
            range,
            message,
        }
    }

    /// Returns the stable diagnostic code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}: {}",
            self.code(),
            self.localized_message(text::UiLanguage::English)
        )
    }
}

impl std::error::Error for SyntaxError {}

#[cfg(test)]
mod tests {
    use super::{CstKind, SyntaxTreeBuilder};
    #[test]
    fn equal_byte_lengths_share_the_arena_and_tokens_across_different_text() {
        use crate::{FileFormat, parse, prepare_script_token_edit};
        use std::sync::Arc;
        let before = parse(FileFormat::Script, "x = { name = abc }");
        let source = "x = { name = 中 }";
        let after = prepare_script_token_edit(&before, Arc::from(source))
            .unwrap()
            .parsed();
        assert!(Arc::ptr_eq(
            &before.tree().cores.rows,
            &after.tree().cores.rows
        ));
        assert!(std::ptr::eq(before.tokens(), after.tokens()));
        assert_eq!(before.source(), "x = { name = abc }");
        assert_eq!(*after, parse(FileFormat::Script, source));
        let longer = prepare_script_token_edit(&before, Arc::from("x = { name = longer }"))
            .unwrap()
            .parsed();
        assert!(Arc::ptr_eq(&before.tree().kinds, &longer.tree().kinds));
        assert!(Arc::ptr_eq(&before.tree().edges, &longer.tree().edges));
        assert!(Arc::ptr_eq(
            &before.tree().cores.rows,
            &longer.tree().cores.rows
        ));
    }
    use crate::range;

    #[test]
    fn shape_checks_child_links_but_ignores_node_indices_and_positions() {
        let mut builder = SyntaxTreeBuilder::default();
        let a = builder.node(CstKind::BareValue, range(0, 1), 0);
        let b = builder.node(CstKind::QuotedString, range(2, 5), 0);
        builder.fixed_node(CstKind::Document, range(0, 5), &[a, b]);
        let tree = builder.finish();
        let mut other = tree.clone();
        std::sync::Arc::make_mut(&mut other.edges).swap(0, 1);
        assert!(!tree.same_shape(&other));
        std::sync::Arc::make_mut(&mut other.kinds).swap(0, 1);
        assert!(tree.same_shape(&other));
        let mut shorter = tree.clone();
        std::sync::Arc::make_mut(&mut shorter.cores.rows)[2].edge_count = 1;
        assert!(!tree.same_shape(&shorter));
        assert!(tree.same_shape(&tree.with_token_end(1, 4)));
    }

    #[test]
    fn builder_emits_post_order_tree_with_contiguous_children() {
        let mut builder = SyntaxTreeBuilder::default();
        // key leaf, operator leaf, value leaf
        let key = builder.node(CstKind::BareValue, range(0, 3), 0);
        let operator = builder.node(CstKind::Operator, range(4, 5), 0);
        let value = builder.node(CstKind::BareValue, range(6, 11), 0);
        builder.push_child(key);
        let key_node = builder.node(CstKind::Key, range(0, 3), 1);
        builder.push_child(value);
        let value_node = builder.node(CstKind::Value, range(6, 11), 1);
        builder.push_child(key_node);
        builder.push_child(operator);
        builder.push_child(value_node);
        let property = builder.node(CstKind::Property, range(0, 11), 3);
        builder.push_child(property);
        let root = builder.node(CstKind::Document, range(0, 11), 1);
        let tree = builder.finish();
        assert_eq!(tree.root(), tree.root());
        assert_eq!(root, tree.node_count() as u32 - 1);
        let document = tree.root();
        assert_eq!(document.kind(), CstKind::Document);
        assert_eq!(document.child_count(), 1);
        let parsed_property = document.child(0).expect("property child");
        assert_eq!(parsed_property.kind(), CstKind::Property);
        let kinds: Vec<_> = parsed_property
            .children()
            .map(|child| child.kind())
            .collect();
        assert_eq!(kinds, [CstKind::Key, CstKind::Operator, CstKind::Value]);
        assert_eq!(parsed_property.child(3), None);
        let last = parsed_property.children().next_back().expect("value");
        assert_eq!(last.kind(), CstKind::Value);
        assert_eq!(last.range().start(), 6);
    }
}
