//! Encode semantic tokens and compute deltas against previous results.

use super::SnapshotRequestContext;
use crate::INVALID_PARAMS;
use crate::protocol::{RpcError, cancelled_error, typed_params};
use crate::server::TokenBaseline;
use crate::text::lsp_range_to_text_range;
use engine::DocumentId;
use ide::{
    SemanticToken, SemanticTokenType, semantic_tokens_in_range_with_cancellation,
    semantic_tokens_with_cancellation,
};
use lsp_types::{
    SemanticToken as LspSemanticToken, SemanticTokens as LspSemanticTokens, SemanticTokensDelta,
    SemanticTokensDeltaParams, SemanticTokensEdit, SemanticTokensParams, SemanticTokensRangeParams,
    SemanticTokensRangeResult,
};
use serde_json::Value;
use std::sync::Arc;
use text::LineIndex;

/// The full variant shares its backing storage with the same-revision cache.
#[derive(serde::Serialize)]
#[serde(untagged)]
pub(super) enum DeltaResponse {
    Full(Arc<LspSemanticTokens>),
    Delta(SemanticTokensDelta),
}

impl SnapshotRequestContext {
    pub(super) fn semantic_tokens(
        &self,
        params: Option<&Value>,
    ) -> Result<Arc<LspSemanticTokens>, RpcError> {
        let params = typed_params::<SemanticTokensParams>(params, "semantic tokens")?;
        let uri = params.text_document.uri.as_str().to_owned();
        let id = DocumentId::new(uri.clone());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let revision = self.snapshot.revision();
        if let Some(entry) = self.semantic_tokens_cache.get(&uri, revision) {
            self.ensure_active()?;
            return Ok(entry);
        }
        let result = semantic_tokens_with_cancellation(&self.snapshot, &id, &self.cancellation)
            .map_err(cancelled_error)?;
        self.ensure_active()?;
        let line_index = document.line_index();
        let text = document.text();
        let data = encode_semantic_tokens(line_index, text, &result);
        let result_id = self.semantic_tokens_cache.next_result_id();
        let tokens = self
            .semantic_tokens_cache
            .insert(uri, revision, result_id, data);
        self.ensure_active()?;
        Ok(tokens)
    }

    pub(super) fn semantic_tokens_delta(
        &self,
        params: Option<&Value>,
    ) -> Result<DeltaResponse, RpcError> {
        let params = typed_params::<SemanticTokensDeltaParams>(params, "semantic tokens delta")?;
        let uri = params.text_document.uri.as_str().to_owned();
        let id = DocumentId::new(uri.clone());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let revision = self.snapshot.revision();
        self.ensure_active()?;

        let cache = &self.semantic_tokens_cache;
        let previous = match cache.baseline(&uri, revision, &params.previous_result_id) {
            TokenBaseline::Unchanged(result_id) => {
                return Ok(DeltaResponse::Delta(SemanticTokensDelta {
                    result_id: Some(result_id),
                    edits: Vec::new(),
                }));
            }
            TokenBaseline::Previous(tokens) => Some(tokens),
            TokenBaseline::Missing => {
                // An expired id cannot be patched. A full result for this
                // revision repairs the client's baseline without reclassifying.
                if let Some(tokens) = cache.get(&uri, revision) {
                    return Ok(DeltaResponse::Full(tokens));
                }
                None
            }
        };

        let result = semantic_tokens_with_cancellation(&self.snapshot, &id, &self.cancellation)
            .map_err(cancelled_error)?;
        self.ensure_active()?;
        let data = encode_semantic_tokens(document.line_index(), document.text(), &result);
        let result_id = cache.next_result_id();
        let tokens = cache.insert(uri, revision, result_id.clone(), data);
        self.ensure_active()?;
        if let Some(previous) = previous
            && let Some(edits) = semantic_tokens_delta_edits(&previous.data, &tokens.data)
        {
            return Ok(DeltaResponse::Delta(SemanticTokensDelta {
                result_id: Some(result_id),
                edits,
            }));
        }
        Ok(DeltaResponse::Full(tokens))
    }

    pub(super) fn semantic_tokens_range(
        &self,
        params: Option<&Value>,
    ) -> Result<SemanticTokensRangeResult, RpcError> {
        let params = typed_params::<SemanticTokensRangeParams>(params, "semantic tokens range")?;
        let id = DocumentId::new(params.text_document.uri.as_str());
        let document = self
            .snapshot
            .document(&id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "document is not open"))?;
        let range = lsp_range_to_text_range(&params.range, document.line_index(), document.text())?;
        let result = semantic_tokens_in_range_with_cancellation(
            &self.snapshot,
            &id,
            Some(range),
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        self.ensure_active()?;
        let data = encode_semantic_tokens(document.line_index(), document.text(), &result);
        Ok(SemanticTokensRangeResult::Tokens(LspSemanticTokens {
            result_id: None,
            data,
        }))
    }
}

/// Encodes editor-neutral semantic tokens as LSP relative-encoding rows
/// (delta line, delta character, length, token type index, modifier bitmask).
/// Tokens are guaranteed single-line; any defensive multi-line token is skipped.
pub(crate) fn encode_semantic_tokens(
    line_index: &LineIndex,
    text: &str,
    tokens: &[SemanticToken],
) -> Vec<lsp_types::SemanticToken> {
    let mut data = Vec::with_capacity(tokens.len());
    let mut previous_line = 0u32;
    let mut previous_start = 0u32;
    for token in tokens {
        let (Some(start), Some(end)) = (
            line_index.position(text, token.range.start()),
            line_index.position(text, token.range.end()),
        ) else {
            continue;
        };
        if start.line != end.line {
            continue;
        }
        let delta_line = start.line.saturating_sub(previous_line);
        let delta_start = if start.line == previous_line {
            start.character.saturating_sub(previous_start)
        } else {
            start.character
        };
        let length = end.character.saturating_sub(start.character);
        data.push(lsp_types::SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type: semantic_token_type_index(token.token_type),
            token_modifiers_bitset: u32::from(token.definition),
        });
        previous_line = start.line;
        previous_start = start.character;
    }
    data
}

/// Computes one flat LSP semantic-token edit from the common token prefix/suffix. The wire format
/// stores five integers per token, so token-level comparison avoids decoding or copying the
/// unchanged portions while the offsets still use the protocol's flat integer units.
pub(super) fn semantic_tokens_delta_edits(
    previous: &[LspSemanticToken],
    next: &[LspSemanticToken],
) -> Option<Vec<SemanticTokensEdit>> {
    let mut prefix = 0usize;
    while prefix < previous.len() && prefix < next.len() && previous[prefix] == next[prefix] {
        prefix += 1;
    }
    if prefix == previous.len() && prefix == next.len() {
        return Some(Vec::new());
    }
    let mut suffix = 0usize;
    while suffix < previous.len().saturating_sub(prefix)
        && suffix < next.len().saturating_sub(prefix)
        && previous[previous.len() - 1 - suffix] == next[next.len() - 1 - suffix]
    {
        suffix += 1;
    }
    // Replacing the entire stream is cheaper as the existing full response.
    // Never emit a saturated offset if the flat index is not representable.
    if prefix == 0 && suffix == 0 {
        return None;
    }
    let start = u32::try_from(prefix.checked_mul(5)?).ok()?;
    let delete_count = u32::try_from((previous.len() - prefix - suffix).checked_mul(5)?).ok()?;
    let data = next[prefix..next.len() - suffix].to_vec();
    Some(vec![SemanticTokensEdit {
        start,
        delete_count,
        data: (!data.is_empty()).then_some(data),
    }])
}

fn semantic_token_type_index(token_type: SemanticTokenType) -> u32 {
    SemanticTokenType::ALL
        .iter()
        .position(|candidate| *candidate == token_type)
        .map_or(0, |index| u32::try_from(index).expect("legend fits u32"))
}

#[cfg(test)]
mod semantic_tokens_request_tests {
    use super::*;
    use crate::server::SemanticTokensCache;
    use serde_json::json;

    #[test]
    fn a_delta_across_revisions_reconstructs_the_complete_stream() {
        let cache = Arc::new(SemanticTokensCache::new());
        let mut host = crate::tests::first_party_host();
        let uri = "file:///tmp/events/token-delta.txt";
        let id = DocumentId::new(uri);
        host.open_document(
            id.clone(),
            1,
            "@name = 1\ncountry_event = { id = demo.1 }\n".into(),
            None,
        )
        .unwrap();
        let query = |host: &engine::AnalysisHost| {
            SnapshotRequestContext::new(
                host.snapshot(),
                ide::CancellationToken::new(),
                Default::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                cache.clone(),
            )
        };
        let params = json!({"textDocument":{"uri":uri}});
        let full = "textDocument/semanticTokens/full";
        let delta = "textDocument/semanticTokens/full/delta";
        let before = query(&host).dispatch(full, Some(&params)).unwrap();
        let previous = json!({"textDocument":{"uri":uri},"previousResultId":before["resultId"]});
        host.apply_document_changes(
            &id,
            2,
            &[engine::TextChange::full(
                "@name = 12345\ncountry_event = { id = demo.1 }\n",
            )],
        )
        .unwrap();
        let current = query(&host);
        let response = current.dispatch(delta, Some(&previous)).unwrap();
        let edits = response["edits"].as_array().unwrap();
        assert_eq!(edits.len(), 1);
        let mut reconstructed = before["data"].as_array().unwrap().clone();
        for edit in edits.iter().rev() {
            let start = usize::try_from(edit["start"].as_u64().unwrap()).unwrap();
            let count = usize::try_from(edit["deleteCount"].as_u64().unwrap()).unwrap();
            reconstructed.splice(
                start..start + count,
                edit["data"].as_array().into_iter().flatten().cloned(),
            );
        }
        let after = current.dispatch(full, Some(&params)).unwrap();
        assert_ne!(before["data"], after["data"]);
        assert_eq!(after["data"], Value::Array(reconstructed));
        assert_eq!(after["resultId"], response["resultId"]);
        assert_eq!(current.dispatch(delta, Some(&previous)).unwrap(), after);
    }
}
