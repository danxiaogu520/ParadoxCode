//! Structural previews use the editor buffer, including unsaved changes.
use super::*;
use parser::{CstKind, CstNode, ParsedFile};

mod gui;

fn properties<'a>(
    file: &'a ParsedFile,
    node: CstNode<'a>,
) -> impl Iterator<Item = (String, CstNode<'a>, TextRange)> {
    node.children()
        .filter(|n| n.kind() == CstKind::Property)
        .filter_map(move |p| {
            let key = p.children().find(|n| n.kind() == CstKind::Key)?;
            let value = p.children().find(|n| n.kind() == CstKind::Value)?;
            Some((scalar(file, key).to_ascii_lowercase(), value, p.range()))
        })
}

fn scalar<'a>(file: &'a ParsedFile, node: CstNode<'_>) -> &'a str {
    file.text(node.range())
        .unwrap_or_default()
        .trim()
        .trim_matches('"')
}

fn block(value: CstNode<'_>) -> Option<CstNode<'_>> {
    value.children().find(|n| n.kind() == CstKind::Block)
}

#[derive(Clone, Copy)]
pub(super) enum PreviewKind {
    Gui,
    Events,
}

struct Outline<'a> {
    file: &'a ParsedFile,
    text: &'a str,
    index: LineIndex,
    objects: Vec<Value>,
}

impl Outline<'_> {
    // Only top-level declarations are previewable. A nested country_event
    // inside an option is a call to another event.
    fn events(&mut self) {
        for (kind, value, span) in properties(self.file, self.file.root()) {
            if matches!(kind.as_str(), "country_event" | "province_event")
                && let Some(body) = block(value)
                && let Some((_, id, _)) =
                    properties(self.file, body).find(|(key, _, _)| key == "id")
                && block(id).is_none()
            {
                let name = scalar(self.file, id);
                if !name.is_empty() {
                    self.objects.push(json!({
                        "id": name,
                        "range": range_to_lsp(&self.index, self.text, span),
                    }));
                }
            }
        }
    }

    // Preorder lets the renderer resolve coordinates in a single pass. The
    // response stays flat even when a mod nests many windows.
    fn controls(&mut self, root: CstNode<'_>, parent: Option<usize>) {
        for (kind, value, span) in properties(self.file, root) {
            let Some(body) = block(value) else { continue };
            if kind == "guitypes" {
                self.controls(body, parent);
                continue;
            }
            if !kind.ends_with("type") && !matches!(kind.as_str(), "background" | "layout") {
                continue;
            }
            let mut item = json!({
                "kind": kind,
                "parent": parent,
                "range": range_to_lsp(&self.index, self.text, span),
            });
            gui::widget_properties(self.file, body, &mut item);
            let index = self.objects.len();
            self.objects.push(item);
            self.controls(body, Some(index));
        }
    }
}

fn outline(text: &str, kind: PreviewKind) -> Vec<Value> {
    let file = parser::parse(parser::FileFormat::Script, text);
    let mut result = Outline {
        file: &file,
        text,
        index: LineIndex::new(text),
        objects: Vec::new(),
    };
    match kind {
        PreviewKind::Gui => result.controls(file.root(), None),
        PreviewKind::Events => result.events(),
    }
    result.objects
}

impl SnapshotRequestContext {
    pub(super) fn preview_objects(
        &self,
        params: Option<&Value>,
        kind: PreviewKind,
    ) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        struct Params {
            text: String,
            #[serde(default)]
            catalog: bool,
            #[serde(default)]
            uri: String,
        }
        let params = typed_params::<Params>(params, "preview objects")?;
        if params.text.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    self.snapshot.ui_language(),
                    "preview is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes",
                    "预览最多支持 {MAX_TEXT_DIAGNOSTIC_BYTES} 字节"
                ),
            ));
        }
        self.ensure_active()?;
        let mut objects = outline(&params.text, kind);
        self.ensure_active()?;
        if matches!(kind, PreviewKind::Gui) {
            if params.catalog {
                return gui::preview(self, &params.uri, objects);
            }
            gui::localise(self, &mut objects)?;
        }
        Ok(Value::Array(objects))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gui_layout_keeps_nested_widgets_and_utf16_ranges() {
        let source = r#"guiTypes = { windowType = { name = "😀" size = { x=100 y=60 } iconType = { spriteType = "GFX_a" position={ x=-2 y=4 } } } }"#;
        let nodes = outline(source, PreviewKind::Gui);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["size"]["x"], "100");
        assert_eq!(nodes[1]["position"]["x"], "-2");
        assert_eq!(nodes[1]["parent"], 0);
        assert_eq!(nodes[1]["sprite"], "GFX_a");
        let (prefix, _) = source.split_once("iconType").unwrap();
        assert_eq!(
            nodes[1]["range"]["start"]["character"],
            prefix.encode_utf16().count()
        );
    }

    #[test]
    fn gui_layout_tolerates_an_unfinished_edit() {
        let nodes = outline(
            r#"guiTypes = {
            windowType = { name = first }
            WINDOWTYPE = {
                name = second
                guiButtonType = { buttonText = "button" quadTextureSprite = GFX_ok frame = 2 }
                instantTextBoxType = { maxWidth = 400 text = label_key }
        "#,
            PreviewKind::Gui,
        );
        assert_eq!(nodes.len(), 4);
        assert!(nodes[1]["parent"].is_null());
        assert_eq!(nodes[2]["text"], "button");
        assert_eq!(nodes[2]["sprite"], "GFX_ok");
        assert_eq!(nodes[2]["frame"], "2");
        assert_eq!(nodes[3]["parent"], 1);
        assert_eq!(nodes[3]["maxwidth"], "400");
    }

    #[test]
    fn event_targets_skip_comments_calls_and_missing_ids() {
        let events = outline(
            "namespace=a\n# country_event={id=a.0}\ncountry_event={ option={ country_event={id=a.2} } id=a.1 }\nprovince_event={id=a.3}\ncountry_event={ title=a.4 }",
            PreviewKind::Events,
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["id"], "a.1");
        assert_eq!(events[1]["range"]["start"]["line"], 3);
    }
}
