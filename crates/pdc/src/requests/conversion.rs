//! Decode and encode editor buffers using the selected file profile.

use super::{
    MAX_TEXT_DIAGNOSTIC_BYTES, SnapshotRequestContext, TranscodeDecodeParams, TranscodeEncodeParams,
};
use crate::INVALID_PARAMS;
use crate::protocol::{RpcError, typed_params};
use crate::uri::FileUri;
use serde_json::{Value, json};
use transcode::Profile;

impl SnapshotRequestContext {
    /// Decodes escape triples throughout one file, including comments and bare
    /// text. Refusals contain no transformed output; damaged views retain original
    /// bytes for repair. Supplied buffer bytes take precedence over disk contents.
    pub(super) fn transcode_decode(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let lang = self.snapshot.ui_language();
        let params = typed_params::<TranscodeDecodeParams>(params, "transcode decode")?;
        self.ensure_active()?;
        let path = transcode_target_path(&params.path)?;
        let Some(profile) = self.transcode_profile_for(&path) else {
            return Ok(json!({ "eligible": false }));
        };
        let bytes = match params.bytes.as_deref() {
            Some(hex) => decode_hex(hex).ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    lang.pick(
                        "bytes must be an even-length hex string",
                        "字节必须是长度为偶数的十六进制字符串",
                    ),
                )
            })?,
            None => std::fs::read(&path).map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    text::localized!(
                        lang,
                        "cannot read {}: {error}",
                        "无法读取 {}：{error}",
                        params.path
                    ),
                )
            })?,
        };
        if bytes.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "transcode is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes per file",
                    "每个文件最多可转码 {MAX_TEXT_DIAGNOSTIC_BYTES} 字节"
                ),
            ));
        }
        let profile_name = transcode_profile_name(profile);
        let has_markers = bytes.iter().any(|byte| (0x10..=0x13).contains(byte));
        let form = if !has_markers {
            "plain"
        } else if transcode::classify_file(&bytes, profile) == transcode::Classification::Escaped {
            "whole"
        } else {
            "mixed"
        };
        match transcode::decode_buffer(&bytes, profile) {
            Ok(decoded) => {
                let needs_encoding = !has_markers
                    && transcode::encode_buffer(&bytes, profile, transcode::EscapeSet::Paratranz)
                        .map_or(true, |encoded| encoded != bytes);
                Ok(json!({
                    "eligible": true, "profile": profile_name, "form": form,
                    "bytes": encode_hex(&decoded), "broken": 0,
                    "needsEncoding": needs_encoding,
                }))
            }
            Err(transcode::FileConversionError::InvalidUtf8) => Ok(json!({
                "eligible": true, "profile": profile_name, "form": "damaged",
                "error": "invalid-utf8", "refused": "invalidUtf8",
            })),
            Err(transcode::FileConversionError::BrokenEscape { byte_index }) => Ok(json!({
                "eligible": true, "profile": profile_name, "form": "damaged",
                "bytes": encode_hex(&bytes), "broken": 1, "damagedAt": byte_index,
                "needsEncoding": false, "refused": "brokenEscape", "offsets": [byte_index],
            })),
            Err(error) => Ok(file_conversion_result(Err(error))),
        }
    }

    /// Encodes readable content throughout the file, preserving valid existing
    /// triples. Invalid localisation UTF-8, damaged triples or unencodable text
    /// refuse the entire operation; nothing is written by the server.
    pub(super) fn transcode_encode(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let lang = self.snapshot.ui_language();
        let params = typed_params::<TranscodeEncodeParams>(params, "transcode encode")?;
        self.ensure_active()?;
        let path = transcode_target_path(&params.path)?;
        let bytes = decode_hex(&params.bytes).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                lang.pick(
                    "bytes must be an even-length hex string",
                    "字节必须是长度为偶数的十六进制字符串",
                ),
            )
        })?;
        if bytes.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "transcode is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes per file",
                    "每个文件最多可转码 {MAX_TEXT_DIAGNOSTIC_BYTES} 字节"
                ),
            ));
        }
        let Some(profile) = self.transcode_profile_for(&path) else {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "path is not eligible for transcoding: {}",
                    "此路径不支持转码：{}",
                    params.path
                ),
            ));
        };
        Ok(file_conversion_result(transcode::encode_buffer(
            &bytes,
            profile,
            transcode::EscapeSet::Paratranz,
        )))
    }

    /// Transparent-localisation eligibility of an absolute path: localisation yml under a
    /// `localisation/` directory always qualifies; other files qualify when their
    /// workspace-relative path matches the configured script globs. `None` means the file
    /// is not offered the transparent view at all.
    fn transcode_profile_for(&self, path: &std::path::Path) -> Option<Profile> {
        let normalized_lower = path.to_string_lossy().replace('\\', "/").to_lowercase();
        if normalized_lower.contains("/localisation/") && normalized_lower.ends_with(".yml") {
            return Some(Profile::Localisation);
        }
        let root = self.snapshot.workspace_root()?.as_path();
        let relative = path.strip_prefix(root).ok()?;
        let relative = relative.to_string_lossy().replace('\\', "/");
        self.transparent_script_globs
            .matches(&relative)
            .then_some(Profile::Script)
    }
}

// ---------------------------------------------------------------------------
// Transparent localisation
// ---------------------------------------------------------------------------

/// Resolves a transcode request path: an absolute path, or a `file:`/`pdcloc:` URI sharing
/// `file:` path semantics (the extension addresses the decoded view by its real twin).
pub(super) fn transcode_target_path(raw: &str) -> Result<std::path::PathBuf, RpcError> {
    let path = if raw.starts_with("file:") || raw.starts_with("pdcloc:") {
        FileUri::parse(raw)
            .and_then(|uri| uri.to_path())
            .map_err(|error| {
                RpcError::new(
                    INVALID_PARAMS,
                    format!("cannot parse transcode path URI {raw}: {error}"),
                )
            })?
    } else {
        std::path::PathBuf::from(raw)
    };
    if !path.is_absolute() {
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("transcode path must be absolute: {raw}"),
        ));
    }
    Ok(path)
}

fn transcode_profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Localisation => "localisation",
        Profile::Script => "script",
    }
}

/// Manual conversion is all-or-nothing; refusal metadata never carries output bytes.
fn file_conversion_result(result: Result<Vec<u8>, transcode::FileConversionError>) -> Value {
    match result {
        Ok(bytes) => json!({ "bytes": encode_hex(&bytes) }),
        Err(transcode::FileConversionError::InvalidUtf8) => {
            json!({ "refused": "invalidUtf8" })
        }
        Err(transcode::FileConversionError::BrokenEscape { byte_index }) => {
            json!({ "refused": "brokenEscape", "offsets": [byte_index] })
        }
        Err(transcode::FileConversionError::Unencodable { error }) => json!({
            "refused": "unencodable",
            "points": error.unencodable.iter().map(|point| json!({
                "codePoint": point.code_point,
                "byteIndex": point.byte_index,
            })).collect::<Vec<_>>(),
        }),
    }
}

/// Lowercases hex, matching the differential-vector wire convention used across the
/// transcode tooling.
fn encode_hex(bytes: &[u8]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        output.push(HEX_DIGITS[usize::from(byte & 0x0F)] as char);
    }
    output
}

/// Strict even-length lowercase-or-uppercase hex decoder.
fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(pairs.len());
    for &[high, low] in pairs {
        let high = (high as char).to_digit(16)?;
        let low = (low as char).to_digit(16)?;
        output.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(output)
}
