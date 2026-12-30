use super::ListLayout;
use super::common::{contains_line_break, fits_line, fitting_column};
use super::paths::{is_asset_path_spelling, normalize_asset_path_separators};
use crate::{
    CstChildren, CstKind, CstNode, ParsedFile, decode_quoted_script_text, encode_quoted_script_text,
};
use std::borrow::Cow;
use std::collections::BTreeMap;
use text::TextRange;
const MAX_QUOTED_SCRIPT_DEPTH: usize = 64;
pub(super) fn format_script(
    file: &ParsedFile,
    layouts: &BTreeMap<TextRange, ListLayout>,
) -> String {
    PdcFormatter::new(file, 0, Some(layouts)).document()
}

enum ValueLayout<'tree> {
    Inline {
        text: Cow<'tree, str>,
        width_sensitive: bool,
    },
    Expanded {
        opener: String,
        body: ExpandedBody<'tree>,
        closer: char,
    },
}

// Probing a single-property block for inline layout can discover that an
// inner block must expand. Rendering its children during the probe would
// format the same subtree again at every enclosing level.
enum ExpandedBody<'tree> {
    Children {
        nodes: CstChildren<'tree>,
        pack: Option<usize>,
    },
    Quoted(Lines),
}

impl<'tree> ValueLayout<'tree> {
    fn inline(text: impl Into<Cow<'tree, str>>) -> Self {
        Self::Inline {
            text: text.into(),
            width_sensitive: false,
        }
    }

    fn width_sensitive(text: impl Into<Cow<'tree, str>>) -> Self {
        Self::Inline {
            text: text.into(),
            width_sensitive: true,
        }
    }
}

// Keep one output buffer. Only breaks inserted by the formatter separate
// logical lines: an opaque quoted token may contain its own CR/LF bytes.
struct Lines {
    text: String,
    starts: Vec<usize>,
}

impl Lines {
    fn start(&mut self, depth: usize) -> usize {
        if self.starts.is_empty() {
            self.starts.push(0); // include a leading BOM in the first line
        } else {
            self.text.push('\n');
            self.starts.push(self.text.len());
        }
        let start = self.text.len();
        self.text.extend(std::iter::repeat_n('\t', depth));
        start
    }

    fn push(&mut self, depth: usize, text: &str) {
        self.start(depth);
        self.text.push_str(text);
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        self.starts.iter().enumerate().map(|(i, &start)| {
            let end = self
                .starts
                .get(i + 1)
                .map_or(self.text.len(), |next| next - 1);
            &self.text[start..end]
        })
    }
}

struct PdcFormatter<'file> {
    file: &'file ParsedFile,
    quoted_script_depth: usize,
    list_layouts: Option<&'file BTreeMap<TextRange, ListLayout>>,
    pending: Vec<(TextRange, ValueLayout<'file>)>,
}

impl<'file> PdcFormatter<'file> {
    fn new(
        file: &'file ParsedFile,
        quoted_script_depth: usize,
        list_layouts: Option<&'file BTreeMap<TextRange, ListLayout>>,
    ) -> Self {
        Self {
            file,
            quoted_script_depth,
            list_layouts,
            pending: Vec::new(),
        }
    }

    fn document(&mut self) -> String {
        let mut lines = self.document_lines();
        if !lines.starts.is_empty() {
            lines.text.push('\n');
        }
        lines.text
    }

    fn document_lines(&mut self) -> Lines {
        let children = self.file.root().children();
        let mut lines = Lines {
            text: String::with_capacity(self.file.source().len()),
            starts: Vec::with_capacity(children.len()),
        };
        let bom = children
            .clone()
            .next()
            .is_some_and(|node| node.kind() == CstKind::Bom);
        if bom {
            lines.text.push('\u{feff}');
        }
        self.sequence(children, 0, None, &mut lines);
        if bom && lines.starts.is_empty() {
            lines.starts.push(0);
        }
        lines
    }

    fn sequence(
        &mut self,
        children: CstChildren<'file>,
        depth: usize,
        pack: Option<usize>,
        lines: &mut Lines,
    ) {
        let mut children = children.peekable();
        while let Some(node) = children.next() {
            if node.kind() == CstKind::Bom {
                continue;
            }
            if node.kind() == CstKind::Comment {
                lines.push(depth, self.text(node));
                continue;
            }
            let start = lines.starts.len();
            let last = pack
                .and_then(|stride| self.pack_scalars(node, &mut children, depth, stride, lines))
                .unwrap_or_else(|| {
                    self.item(node, depth, lines);
                    node
                });
            if let Some(comment) = children.next_if(|comment| {
                comment.kind() == CstKind::Comment && self.same_source_line(last, *comment)
            }) && lines.starts.len() > start
            {
                lines.text.push(' ');
                lines.text.push_str(self.text(comment));
            }
        }
    }

    fn pack_scalars(
        &mut self,
        first: CstNode<'file>,
        children: &mut std::iter::Peekable<CstChildren<'file>>,
        depth: usize,
        stride: usize,
        lines: &mut Lines,
    ) -> Option<CstNode<'file>> {
        let first_item = self.inline_scalar(first)?;
        let mut last = first;
        let rest = std::iter::from_fn(|| {
            let child = *children.peek()?;
            if !is_scalar_node(child) || !self.same_source_line(last, child) {
                return None;
            }
            let item = self.inline_scalar(child)?;
            children.next();
            last = child;
            Some(item)
        });
        let mut items = std::iter::once(first_item).chain(rest).fuse();
        let mut column = None;
        while let Some(item) = items.next() {
            let partner = if stride == 2 { items.next() } else { None };
            let end_at = |start| {
                let end = fitting_column(start, &item)?;
                match &partner {
                    Some(text) => fitting_column(end + 1, text),
                    None => Some(end),
                }
            };
            if let Some(end) = column.and_then(|previous| end_at(previous + 1)) {
                lines.text.push(' ');
                column = Some(end);
            } else {
                // The first item (or coordinate pair) on a row stays
                // together even if it is wider than the whole line.
                let start = lines.start(depth);
                column = fitting_column(0, &lines.text[start..]).and_then(end_at);
            }
            lines.text.push_str(&item);
            if let Some(text) = partner {
                lines.text.push(' ');
                lines.text.push_str(&text);
            }
        }
        Some(last)
    }

    fn item(&mut self, node: CstNode<'file>, depth: usize, lines: &mut Lines) {
        match node.kind() {
            CstKind::Property | CstKind::HeaderBlock => {
                let parts = if node.kind() == CstKind::Property {
                    property_parts(node).map(|(key, op, value)| (key, Some(op), value))
                } else {
                    header_parts(node).map(|(key, block)| (key, None, block))
                };
                let Some((key, operator, value)) = parts else {
                    lines.push(depth, self.text(node).trim());
                    return;
                };
                let key = canonical_keyword(self.text(key));
                let mut layout = self.property_layout(node, value);
                let start = lines.start(depth);
                let prefix = &mut lines.text;
                prefix.push_str(key);
                prefix.push(' ');
                if let Some(op) = operator {
                    prefix.push_str(self.text(op).trim());
                    prefix.push(' ');
                }
                if let ValueLayout::Inline {
                    text,
                    width_sensitive: true,
                } = &layout
                {
                    let prefix_len = prefix.len();
                    prefix.push_str(text);
                    if fits_line(&prefix[start..]) {
                        return;
                    }
                    prefix.truncate(prefix_len);
                    layout = self.value(value, false, true);
                }
                self.compose(layout, depth, lines);
            }
            CstKind::ParameterBlock | CstKind::BareValue | CstKind::QuotedString => {
                let layout = self.value(node, false, false);
                lines.start(depth);
                self.compose(layout, depth, lines);
            }
            CstKind::Comment => lines.push(depth, self.text(node)),
            CstKind::Value => {
                if let Some(child) = node.child(0) {
                    self.item(child, depth, lines);
                }
            }
            _ => lines.push(depth, self.text(node).trim()),
        }
    }

    fn compose(&mut self, layout: ValueLayout<'file>, depth: usize, lines: &mut Lines) {
        match layout {
            ValueLayout::Inline { text, .. } => lines.text.push_str(&text),
            ValueLayout::Expanded {
                opener,
                body,
                closer,
            } => {
                lines.text.push_str(&opener);
                match body {
                    ExpandedBody::Children { nodes, pack } => {
                        self.sequence(nodes, depth.saturating_add(1), pack, lines);
                    }
                    ExpandedBody::Quoted(body) => {
                        for line in body.iter() {
                            lines.push(depth.saturating_add(1), &encode_quoted_script_text(line));
                        }
                    }
                }
                lines.start(depth);
                lines.text.push(closer);
            }
        }
    }

    fn value(
        &mut self,
        node: CstNode<'file>,
        compact: bool,
        force_expand: bool,
    ) -> ValueLayout<'file> {
        let node = if node.kind() == CstKind::Value {
            node.children().next().unwrap_or(node)
        } else {
            node
        };
        match node.kind() {
            CstKind::BareValue => ValueLayout::inline(canonical_scalar(self.text(node))),
            CstKind::QuotedString => self.quoted(node, compact, force_expand),
            CstKind::Block => self.block(node, compact, force_expand),
            CstKind::HeaderBlock => self.header_value(node, compact, force_expand),
            CstKind::ParameterBlock => self.parameter(node, compact),
            _ => ValueLayout::inline(canonical_keyword(self.text(node).trim())),
        }
    }

    fn header_value(
        &mut self,
        node: CstNode<'file>,
        compact: bool,
        force_expand: bool,
    ) -> ValueLayout<'file> {
        let Some((header, block)) = header_parts(node) else {
            return ValueLayout::inline(self.text(node).trim());
        };
        let header = canonical_keyword(self.text(header));
        match self.block(block, compact, force_expand) {
            ValueLayout::Inline {
                text,
                width_sensitive,
            } => ValueLayout::Inline {
                text: Cow::Owned(format!("{header} {text}")),
                width_sensitive,
            },
            ValueLayout::Expanded {
                opener,
                body,
                closer,
            } => ValueLayout::Expanded {
                opener: format!("{header} {opener}"),
                body,
                closer,
            },
        }
    }

    fn block(
        &mut self,
        node: CstNode<'file>,
        compact: bool,
        mut force_expand: bool,
    ) -> ValueLayout<'file> {
        let mut children = node.children();
        let list_layout = self
            .list_layouts
            .and_then(|layouts| layouts.get(&node.range()).copied())
            .unwrap_or_default();
        let has_scalar_items = children.clone().any(is_scalar_node);
        let multiline_list = has_scalar_items
            && match list_layout {
                ListLayout::Inline => false,
                ListLayout::OnePerLine => children
                    .clone()
                    .filter(|child| is_scalar_node(*child))
                    .nth(1)
                    .is_some(),
                _ => contains_line_break(self.text(node)),
            };
        if compact && !multiline_list {
            let items = children
                .clone()
                .filter(|child| child.kind() != CstKind::Bom)
                .map(|child| self.compact_item(child))
                .collect::<Option<Vec<_>>>();
            if let Some(items) = items {
                if items.is_empty() {
                    return ValueLayout::inline("{ }");
                }
                let text = format!("{{ {} }}", items.join(" "));
                if !has_scalar_items || list_layout == ListLayout::Inline || fits_line(&text) {
                    return ValueLayout::inline(text);
                }
                force_expand = true;
            }
        }

        let has_comment = children
            .clone()
            .any(|child| child.kind() == CstKind::Comment);
        if !force_expand && !has_comment {
            if children.len() == 0 {
                return ValueLayout::inline("{ }");
            }
            if !multiline_list
                && children.clone().all(is_scalar_node)
                && let Some(items) = children
                    .clone()
                    .map(|child| self.inline_scalar(child))
                    .collect::<Option<Vec<_>>>()
            {
                let text = format!("{{ {} }}", items.join(" "));
                return if list_layout == ListLayout::Inline {
                    ValueLayout::inline(text)
                } else {
                    ValueLayout::width_sensitive(text)
                };
            }
            if children.len() == 1
                && let Some(only) = children.clone().next()
                && only.kind() == CstKind::Property
                && let Some(property) = self.inline_property(only)
            {
                return ValueLayout::width_sensitive(format!("{{ {property} }}"));
            }
        }

        let pack = match list_layout {
            ListLayout::Wrap => Some(1),
            ListLayout::WrapPairs => Some(2),
            _ => None,
        };
        let header_comment = children.clone().next().filter(|comment| {
            comment.kind() == CstKind::Comment
                && ((!has_scalar_items && list_layout == ListLayout::Auto)
                    || self
                        .file
                        .source()
                        .get(node.range().start() as usize..comment.range().start() as usize)
                        .is_some_and(|prefix| !contains_line_break(prefix)))
        });
        if header_comment.is_some() {
            children.next();
        }
        let opener = header_comment.map_or_else(
            || "{".to_owned(),
            |comment| format!("{{ {}", self.text(comment)),
        );
        ValueLayout::Expanded {
            opener,
            body: ExpandedBody::Children {
                nodes: children,
                pack,
            },
            closer: '}',
        }
    }

    fn inline_scalar(&mut self, node: CstNode<'file>) -> Option<Cow<'file, str>> {
        match node.kind() {
            CstKind::BareValue => Some(canonical_scalar(self.text(node))),
            CstKind::QuotedString => match self.quoted(node, false, false) {
                ValueLayout::Inline { text, .. } if !contains_line_break(&text) => Some(text),
                _ => None,
            },
            _ => None,
        }
    }

    // Failed probes unwind from the innermost property outwards. Rendering
    // visits those properties in reverse order. Defer indentation until
    // then so the same layout works at the actual nesting depth.
    fn property_layout(
        &mut self,
        node: CstNode<'file>,
        value: CstNode<'file>,
    ) -> ValueLayout<'file> {
        if self.pending.is_empty() {
            return self.value(value, false, false);
        }
        let range = node.range();
        while self
            .pending
            .last()
            .is_some_and(|(key, _)| key.start() < range.start())
        {
            self.pending.pop();
        }
        if let Some((_, layout)) = self.pending.pop_if(|(key, _)| *key == range) {
            return layout;
        }
        self.value(value, false, false)
    }

    fn inline_property(&mut self, node: CstNode<'file>) -> Option<String> {
        let (key, operator, value) = property_parts(node)?;
        let layout = self.property_layout(node, value);
        if let ValueLayout::Inline { text, .. } = &layout
            && !contains_line_break(text)
        {
            let property = format!(
                "{} {} {text}",
                canonical_keyword(self.text(key)),
                self.text(operator).trim()
            );
            if fits_line(&property) {
                return Some(property);
            }
        }
        self.pending.push((node.range(), layout));
        None
    }

    fn compact_item(&mut self, node: CstNode<'file>) -> Option<Cow<'file, str>> {
        match node.kind() {
            CstKind::Property => {
                let (key, operator, value) = property_parts(node)?;
                let ValueLayout::Inline { text, .. } = self.value(value, true, false) else {
                    return None;
                };
                Some(Cow::Owned(format!(
                    "{} {} {text}",
                    canonical_keyword(self.text(key)),
                    self.text(operator).trim()
                )))
            }
            CstKind::HeaderBlock if header_parts(node).is_none() => None,
            CstKind::BareValue
            | CstKind::QuotedString
            | CstKind::HeaderBlock
            | CstKind::Block
            | CstKind::ParameterBlock => match self.value(node, true, false) {
                ValueLayout::Inline { text, .. } => Some(text),
                _ => None,
            },
            _ => None,
        }
    }

    fn parameter(&mut self, node: CstNode<'file>, compact: bool) -> ValueLayout<'file> {
        let mut children = node.children();
        let Some(condition) = children
            .next()
            .filter(|node| node.kind() == CstKind::ParameterCondition)
        else {
            return ValueLayout::inline(self.text(node).trim());
        };
        let condition = self.text(condition);
        let has_comment = node_has_comment(node);
        if (compact || !has_comment)
            && let Some(items) = children
                .clone()
                .map(|child| self.compact_item(child))
                .collect::<Option<Vec<_>>>()
        {
            return ValueLayout::inline(format!("[[{condition}]{}]", items.join(" ")));
        }
        ValueLayout::Expanded {
            opener: format!("[[{condition}]"),
            body: ExpandedBody::Children {
                nodes: children,
                pack: None,
            },
            closer: ']',
        }
    }

    fn quoted(
        &mut self,
        node: CstNode<'file>,
        compact: bool,
        force_expand: bool,
    ) -> ValueLayout<'file> {
        let source = self.text(node);
        let Some(script) = quoted_script(source, self.quoted_script_depth) else {
            if is_asset_path_spelling(source) {
                return ValueLayout::inline(normalize_asset_path_separators(source));
            }
            return ValueLayout::inline(source);
        };
        let mut inner = PdcFormatter::new(&script, self.quoted_script_depth + 1, None);
        let lines = inner.document_lines();
        if lines.starts.is_empty() {
            return ValueLayout::inline(source);
        }
        if lines.starts.len() == 1
            && (compact || (!force_expand && !contains_line_break(&lines.text)))
        {
            return ValueLayout::width_sensitive(format!(
                "\"{}\"",
                encode_quoted_script_text(&lines.text)
            ));
        }
        if compact {
            return ValueLayout::inline(source);
        }
        ValueLayout::Expanded {
            opener: "\"".to_owned(),
            body: ExpandedBody::Quoted(lines),
            closer: '"',
        }
    }

    fn text(&self, node: CstNode<'file>) -> &'file str {
        self.file.text(node.range()).unwrap_or("")
    }

    fn same_source_line(&self, left: CstNode<'file>, right: CstNode<'file>) -> bool {
        let Some(gap) = self.file.text(
            TextRange::new(left.range().end(), right.range().start())
                .unwrap_or_else(|| TextRange::empty(left.range().end())),
        ) else {
            return false;
        };
        !contains_line_break(gap)
    }
}

/// Canonical spelling of a bare scalar: the fixed keyword capitals, then
/// asset-path separator normalization for path-shaped values.
fn canonical_scalar(text: &str) -> Cow<'_, str> {
    let keyword = canonical_keyword(text);
    if is_asset_path_spelling(keyword) {
        normalize_asset_path_separators(keyword)
    } else {
        Cow::Borrowed(keyword)
    }
}

/// Canonical spelling of the fixed script keywords Paradox convention writes in capitals.
/// Any other token is returned unchanged; matching is case-insensitive so mixed spellings
/// normalize to the canonical form. A leading byte order mark (the lexer attaches it to the
/// first key token of a BOM-prefixed file) is preserved and skipped for matching.
pub fn canonical_keyword(text: &str) -> &str {
    match text {
        _ if text.eq_ignore_ascii_case("and") => "AND",
        _ if text.eq_ignore_ascii_case("or") => "OR",
        _ if text.eq_ignore_ascii_case("not") => "NOT",
        _ if text.eq_ignore_ascii_case("root") => "ROOT",
        _ if text.eq_ignore_ascii_case("from") => "FROM",
        _ if text.eq_ignore_ascii_case("prev") => "PREV",
        _ if text.eq_ignore_ascii_case("this") => "THIS",
        _ if text.eq_ignore_ascii_case("\u{feff}and") => "\u{feff}AND",
        _ if text.eq_ignore_ascii_case("\u{feff}or") => "\u{feff}OR",
        _ if text.eq_ignore_ascii_case("\u{feff}not") => "\u{feff}NOT",
        _ if text.eq_ignore_ascii_case("\u{feff}root") => "\u{feff}ROOT",
        _ if text.eq_ignore_ascii_case("\u{feff}from") => "\u{feff}FROM",
        _ if text.eq_ignore_ascii_case("\u{feff}prev") => "\u{feff}PREV",
        _ if text.eq_ignore_ascii_case("\u{feff}this") => "\u{feff}THIS",
        _ => text,
    }
}

fn property_parts(node: CstNode<'_>) -> Option<(CstNode<'_>, CstNode<'_>, CstNode<'_>)> {
    let key = node.children().find(|child| child.kind() == CstKind::Key)?;
    let operator = node
        .children()
        .find(|child| child.kind() == CstKind::Operator)?;
    let value = node
        .children()
        .find(|child| child.kind() == CstKind::Value)?;
    Some((key, operator, value))
}

fn header_parts(node: CstNode<'_>) -> Option<(CstNode<'_>, CstNode<'_>)> {
    let header = node.children().next()?;
    let block = node
        .children()
        .find(|child| child.kind() == CstKind::Block)?;
    Some((header, block))
}

fn is_scalar_node(node: CstNode<'_>) -> bool {
    matches!(node.kind(), CstKind::BareValue | CstKind::QuotedString)
}

fn node_has_comment(node: CstNode<'_>) -> bool {
    node.kind() == CstKind::Comment || node.children().any(node_has_comment)
}

// Formatting needs the decoded script, but never maps an inner edit to
// source offsets: a rewritten quoted token gets one outer edit.
pub(super) fn parse_quoted_payload(source: &str) -> Option<ParsedFile> {
    let text = decode_quoted_script_text(source)?;
    Some(crate::parse(crate::FileFormat::Script, &text))
}

pub(super) fn quoted_script(source: &str, depth: usize) -> Option<ParsedFile> {
    let multiline = contains_line_break(source);
    if depth >= MAX_QUOTED_SCRIPT_DEPTH || (!multiline && !source.contains('{')) {
        return None;
    }
    let parsed = parse_quoted_payload(source)?;
    if !parsed.errors().is_empty() {
        return None;
    }
    let is_script = if multiline {
        has_semantic_item(parsed.root())
    } else {
        has_inline_script_block(parsed.root())
    };
    is_script.then_some(parsed)
}

fn has_inline_script_block(root: CstNode<'_>) -> bool {
    // A block assignment signals Script even on one line. Loose scalars can be prose.
    let mut has_block = false;
    for node in root.children() {
        match node.kind() {
            CstKind::Property => {
                has_block |= property_parts(node)
                    .and_then(|(_, _, value)| value.child(0))
                    .is_some_and(|value| {
                        matches!(value.kind(), CstKind::Block | CstKind::HeaderBlock)
                    });
            }
            CstKind::HeaderBlock | CstKind::ParameterBlock | CstKind::Comment | CstKind::Bom => {}
            _ => return false,
        }
    }
    has_block
}

fn has_semantic_item(root: CstNode<'_>) -> bool {
    root.children().any(|node| {
        matches!(
            node.kind(),
            CstKind::Property | CstKind::HeaderBlock | CstKind::ParameterBlock
        )
    })
}
