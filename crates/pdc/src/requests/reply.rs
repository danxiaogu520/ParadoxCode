//! In-process clients consume a JSON value. Stdio workers can serialize a typed
//! result directly into its final envelope before returning it to the event loop.

use crate::protocol::{RpcError, typed_value};
use crate::{INTERNAL_ERROR, JSON_RPC_VERSION};
use serde::Serialize;
use serde_json::Value;

pub(super) trait Reply: Sized {
    type Output;

    fn typed(self, result: impl Serialize, context: &'static str)
    -> Result<Self::Output, RpcError>;

    fn json(self, result: Value) -> Result<Self::Output, RpcError> {
        self.typed(result, "request response")
    }
}

pub(super) struct Inline;

impl Reply for Inline {
    type Output = Value;

    fn typed(self, result: impl Serialize, context: &'static str) -> Result<Value, RpcError> {
        typed_value(result, context)
    }

    fn json(self, result: Value) -> Result<Value, RpcError> {
        Ok(result)
    }
}

pub(super) struct Stdio<'a>(pub(super) &'a Value);

impl Reply for Stdio<'_> {
    type Output = Vec<u8>;

    fn typed(self, result: impl Serialize, context: &'static str) -> Result<Vec<u8>, RpcError> {
        #[derive(Serialize)]
        struct Success<'a, T> {
            id: &'a Value,
            jsonrpc: &'static str,
            result: T,
        }

        serde_json::to_vec(&Success {
            id: self.0,
            jsonrpc: JSON_RPC_VERSION,
            result,
        })
        .map_err(|error| RpcError {
            code: INTERNAL_ERROR,
            message: format!("failed to serialize {context}: {error}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::success_response;
    use serde_json::json;

    #[test]
    fn typed_and_json_results_preserve_the_inline_envelope() {
        for id in [json!(123), json!("读档🌐\\\"\n")] {
            let result = vec![lsp_types::TextEdit {
                range: lsp_types::Range::default(),
                new_text: "文本\n\t🌐".to_owned(),
            }];
            let value = Inline.typed(&result, "edits").unwrap();
            let expected = success_response(id.clone(), value.clone());
            for body in [
                Stdio(&id).typed(result, "edits").unwrap(),
                Stdio(&id).json(value).unwrap(),
            ] {
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            }
        }
    }
}
