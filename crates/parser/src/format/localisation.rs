use crate::{CstKind, CstNode, ParsedFile};
use text::TextRange;

pub(super) fn format_localisation(file: &ParsedFile) -> String {
    let mut output = String::with_capacity(file.source().len());
    let mut bom = false;
    for node in file.root().children() {
        match node.kind() {
            CstKind::Bom => {
                if !bom {
                    output.insert(0, '\u{feff}');
                    bom = true;
                }
                continue;
            }
            CstKind::Comment => output.push_str(file.text(node.range()).unwrap_or("")),
            CstKind::LanguageHeader => {
                let Some(key) = node.child(0).and_then(|child| file.text(child.range())) else {
                    continue;
                };
                output.push_str(key);
                output.push(':');
            }
            CstKind::LocalisationEntry => append_entry(file, node, &mut output),
            _ => continue,
        }
        output.push('\n');
    }
    if output == "\u{feff}" {
        output.push('\n');
    }
    output
}

fn append_entry(file: &ParsedFile, node: CstNode<'_>, output: &mut String) {
    let (mut key, mut version, mut value, mut comment) = (None, None, None, None);
    for child in node.children() {
        let field = match child.kind() {
            CstKind::LocalisationKey => &mut key,
            CstKind::Version => &mut version,
            CstKind::LocalisationString | CstKind::UnquotedValue => &mut value,
            CstKind::Comment => &mut comment,
            _ => continue,
        };
        field.get_or_insert_with(|| child.range());
    }

    let text = |range: Option<TextRange>| range.and_then(|r| file.text(r)).unwrap_or("");
    output.push_str(text(key));
    // Versions are optional and legacy entries can omit the colon. Inspect
    // only the gap so punctuation in the translation remains opaque.
    let gap = value.and_then(|v| {
        TextRange::new(
            key.map_or_else(|| node.range().start(), |k| k.end()),
            v.start(),
        )
    });
    if text(gap).contains(':') {
        output.push(':');
        output.push_str(text(version));
    }
    output.push(' ');
    output.push_str(text(value));
    if comment.is_some() {
        output.push(' ');
        output.push_str(text(comment));
    }
}
