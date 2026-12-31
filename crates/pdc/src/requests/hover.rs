//! Build hover responses, rendered cards and event preview data.

use super::SnapshotRequestContext;
use crate::INVALID_PARAMS;
use crate::protocol::{
    RpcError, cancelled_error, location_to_lsp, range_to_lsp, typed_params, typed_value,
};
use engine::DocumentId;
use ide::hover_with_cancellation;
use lsp_types::{Hover as LspHover, HoverContents, MarkupContent, MarkupKind};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

impl SnapshotRequestContext {
    pub(super) fn hover(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        let Some(value) =
            hover_with_cancellation(&self.snapshot, &id, position, &self.cancellation)
                .map_err(cancelled_error)?
        else {
            return Ok(Value::Null);
        };
        let document = self.snapshot.document(&id).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("document is not open", "文档尚未打开"),
            )
        })?;
        self.ensure_active()?;
        let mut contents = value.contents;
        for link in value.links {
            let placeholder = format!("[{}]({})", link.label, link.destination);
            let rendered = location_to_lsp(&self.snapshot, &link.location)
                .filter(|location| {
                    let uri = location.uri.as_str();
                    uri.starts_with("file:") || uri.starts_with("pdcloc:")
                })
                .map_or_else(
                    || link.label.clone(),
                    |location| {
                        let uri = location
                            .uri
                            .as_str()
                            .replace('(', "%28")
                            .replace(')', "%29");
                        let start = location.range.start;
                        format!(
                            "[{}]({uri}#L{},{})",
                            link.label,
                            start.line + 1,
                            start.character + 1
                        )
                    },
                );
            contents = contents.replace(&placeholder, &rendered);
        }
        let mut response = typed_value(
            LspHover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: contents,
                }),
                range: value
                    .range
                    .map(|range| range_to_lsp(document.line_index(), document.text(), range)),
            },
            "hover response",
        )?;
        if let Some(target) = value.preview
            && let Some(location) = location_to_lsp(&self.snapshot, &target.location)
        {
            let title_source = target.title_source.as_ref().and_then(|(key, location)| {
                Some(json!({"key": key, "location": location_to_lsp(&self.snapshot, location)?}))
            });
            response["pdcPreview"] = json!({
                "kind": target.kind, "id": target.id, "title": target.title, "location": location,
                "path": target.location.path.as_ref().map(|p| p.as_str()),
                "titleSource": title_source,
                "missingLocalisation": target.missing_localisation,
                "language": self.snapshot.localisation_preview_language(),
                "eventType": target.event_type,
                "sourceName": target.source_name,
                "prerequisiteIssues": target.prerequisite_issues,
            });
        }
        Ok(response)
    }

    /// Structured hover-card payload for the extension's rendered previews:
    /// the client's hover middleware asks which asset a position references
    /// and composites the pixels itself, so the response carries paths and
    /// provenance only (the same "server sends names, client owns pixels"
    /// split as `pdc/missionPreview`).
    /// Wire shape of one resolved localisation value.
    fn loc_pair(pair: &(Option<String>, String)) -> Value {
        json!({"language": pair.0, "value": pair.1})
    }

    pub(super) fn hover_card(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let (id, position) = self.document_position(params)?;
        self.ensure_active()?;
        let resolve = if params
            .and_then(|p| p.get("textureOnly"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            ide::texture_preview_with_cancellation
        } else {
            ide::hover_card_with_cancellation
        };
        let card =
            resolve(&self.snapshot, &id, position, &self.cancellation).map_err(cancelled_error)?;
        self.card_response(card)
    }

    pub(super) fn event_preview(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct EventPreviewParams {
            text_document: lsp_types::TextDocumentIdentifier,
            id: String,
        }
        let params = typed_params::<EventPreviewParams>(params, "event preview")?;
        let document = DocumentId::new(params.text_document.uri.as_str());
        let card = ide::event_preview_with_cancellation(
            &self.snapshot,
            &document,
            &params.id,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        self.card_response(card)
    }

    fn card_response(&self, card: Option<ide::HoverCard>) -> Result<Value, RpcError> {
        let Some(card) = card else {
            return Ok(Value::Null);
        };
        let asset_json = |asset: &ide::HoverCardAsset| {
            json!({
                "sprite": asset.sprite,
                "path": asset.path,
                "logicalPath": asset.logical_path,
                "rootKind": asset.root_kind,
                "sourceName": asset.source_name,
                "extensionFallback": asset.extension_fallback,
                "archiveMember": asset.archive_member,
                "frames": asset.frames,
            })
        };
        let mut card_json = json!({
            "kind": card.kind,
            "asset": card.asset.as_ref().map(asset_json),
        });
        if let Some(mission) = card.mission.as_ref() {
            card_json["mission"] = json!({
                "id": mission.id,
                "icon": mission.icon,
                "titleKey": mission.title_key,
                "title": mission.title.as_ref().map(Self::loc_pair),
                "required": mission.required,
            });
        }
        if let Some(assets) = card.card_assets.as_ref() {
            card_json["cardAssets"] = json!({
                "frame": assets.frame.as_ref().map(asset_json),
            });
        }
        if let Some(event) = card.event.as_ref() {
            card_json["event"] = json!({
                "sources": event.sources.iter().filter_map(|(k,l)| Some((k, location_to_lsp(&self.snapshot,l)?))).collect::<BTreeMap<_,_>>(),
                "conditionalDesc": event.conditional_desc.as_ref().and_then(|l| location_to_lsp(&self.snapshot,l)),
                "id": event.id,
                "picture": event.picture,
                "titleKey": event.title_key,
                "title": event.title.as_ref().map(Self::loc_pair),
                "descKey": event.desc_key,
                "desc": event.desc.as_ref().map(Self::loc_pair),
                "options": event.options.iter().map(|option| {
                    json!({
                        "nameKey": option.name_key,
                        "name": option.name.as_ref().map(Self::loc_pair),
                    })
                }).collect::<Vec<_>>(),
            });
        }
        if let Some(assets) = card.event_assets.as_ref() {
            card_json["cardAssets"] = json!({
                "backgroundTop": assets.background_top.as_ref().map(asset_json),
                "backgroundMiddle": assets.background_middle.as_ref().map(asset_json),
                "backgroundBottomS": assets.background_bottom_s.as_ref().map(asset_json),
                "backgroundBottomM": assets.background_bottom_m.as_ref().map(asset_json),
                "backgroundBottomL": assets.background_bottom_l.as_ref().map(asset_json),
                "optionButton": assets.option_button.as_ref().map(asset_json),
            });
        }
        typed_value(
            json!({"version": 1, "card": card_json}),
            "hover card response",
        )
    }
}
