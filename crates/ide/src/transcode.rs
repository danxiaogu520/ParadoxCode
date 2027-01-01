//! Report unsupported script encoding without inferring the state of the file on disk.

use crate::diagnostics::{Finding, Reason};
use crate::support::ParsedInput;
use crate::types::{CancellationToken, Cancelled, DiagnosticCode};
use parser::FileFormat;
use text::TextRange;

pub(crate) fn transcode_diagnostics(
    input: &ParsedInput,
    cancellation: &CancellationToken,
) -> Result<Vec<Finding>, Cancelled> {
    cancellation.checkpoint()?;
    if input.format != FileFormat::Script {
        return Ok(Vec::new());
    }
    let Some(offset) = transcode::broken_script_escape(&input.source) else {
        return Ok(Vec::new());
    };
    // All four markers are single-byte controls.
    let Some(range) = u32::try_from(offset)
        .ok()
        .and_then(|start| TextRange::new(start, start.checked_add(1)?))
    else {
        return Ok(Vec::new());
    };
    Ok(vec![Finding::at(
        DiagnosticCode::UnsupportedScriptEncoding,
        range,
        Reason::Encoding,
    )])
}
