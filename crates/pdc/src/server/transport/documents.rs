//! Commit document results only for the corresponding version.

use super::*;

impl LspServer {
    pub(super) fn finish_parse(
        &mut self,
        result: ParseResult,
        in_flight_parses: &mut BTreeMap<DocumentId, InFlightParse>,
    ) {
        if in_flight_parses
            .get(&result.id)
            .is_some_and(|task| task.version == result.version)
        {
            in_flight_parses.remove(&result.id);
        }
        if let Some(prepared) = result.prepared
            && self.host.commit_prepared_document(prepared)
        {
            self.refresh_localisation_dependents(&result.id, None);
            self.schedule_diagnostics_for_document(result.id, result.version, DIAGNOSTIC_DEBOUNCE);
        }
    }

    pub(super) fn finish_diagnostics(
        &mut self,
        result: DiagnosticsResult,
        in_flight: &mut BTreeMap<DocumentId, InFlightDiagnostics>,
        output: &mut impl Write,
    ) -> Result<(), LspError> {
        if in_flight
            .get(&result.id)
            .is_some_and(|task| task.version == result.version)
        {
            in_flight.remove(&result.id);
        }
        let tail = uri_tail(&result.uri);
        let (decision, publish) = match result.values {
            Some(values) => {
                let findings = values.as_array().map_or(0, Vec::len);
                match self.commit_diagnostics(&result.uri, result.version, values.clone()) {
                    DiagnosticsCommit::Published => (
                        format!(
                            "published {tail} v{} ({findings} diagnostic(s))",
                            result.version
                        ),
                        Some(values),
                    ),
                    DiagnosticsCommit::SuppressedIdentical => (
                        format!(
                            "suppressed {tail} v{} (batch identical to last publish)",
                            result.version
                        ),
                        None,
                    ),
                    DiagnosticsCommit::StaleVersion => (
                        format!("discarded {tail} v{} (stale version)", result.version),
                        None,
                    ),
                }
            }
            None => (
                format!("aborted {tail} v{} (cancelled or panicked)", result.version),
                None,
            ),
        };
        self.trace_decision(output, format!("document diagnostics {decision}"))?;
        if let Some(values) = publish {
            write_message(
                output,
                &diagnostics_notification(&result.uri, values, Some(result.version)),
            )?;
        }
        Ok(())
    }
}
