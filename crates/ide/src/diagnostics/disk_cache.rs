//! Closed-file diagnostics depend on both live declarations and external assets.
//! Keep the unfiltered results for one document revision and texture generation.
//! A single memo avoids evicting other document queries during large scans.

use super::{Finding, Reason};
use engine::{AnalysisSnapshot, CacheDomain, SourceFileId};
use rustc_hash::FxHashMap;
use std::mem::size_of_val;
use std::sync::{Arc, RwLock};

const MAX_FILES: usize = 32_768;
const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct DiskDiagnostics(RwLock<Results>);

#[derive(Default)]
struct Results {
    generation: u64,
    payload_bytes: usize,
    files: FxHashMap<SourceFileId, Arc<[Finding]>>,
}

impl DiskDiagnostics {
    pub(super) fn for_snapshot(snapshot: &AnalysisSnapshot) -> Arc<Self> {
        const KEY: &str = "disk-diagnostics";
        let cache = snapshot.query_cache();
        let revision = snapshot.revision();
        if let Some(results) = cache.get(revision, KEY) {
            return results;
        }
        let results = Arc::new(Self::default());
        cache.insert(
            revision,
            CacheDomain::Documents,
            KEY.to_owned(),
            Arc::clone(&results),
        );
        // Concurrent workers keep the first inserted memo. A reader of a
        // superseded revision cannot publish into a newer revision's memo.
        cache.get(revision, KEY).unwrap_or(results)
    }

    pub(super) fn get(&self, generation: u64, file: SourceFileId) -> Option<Arc<[Finding]>> {
        let results = self.0.read().expect("disk diagnostics lock");
        if results.generation != generation {
            return None;
        }
        results.files.get(&file).cloned()
    }

    pub(super) fn remember(&self, generation: u64, file: SourceFileId, values: &[Finding]) {
        if size_of_val(values) > MAX_PAYLOAD_BYTES {
            return;
        }
        let bytes = payload_bytes(values);
        let mut results = self.0.write().expect("disk diagnostics lock");
        if generation < results.generation {
            return;
        }
        if generation > results.generation {
            *results = Results {
                generation,
                ..Results::default()
            };
        }
        if results.files.len() >= MAX_FILES
            || bytes > MAX_PAYLOAD_BYTES - results.payload_bytes
            || results.files.contains_key(&file)
        {
            return;
        }
        results.files.insert(file, Arc::from(values));
        results.payload_bytes += bytes;
    }
}

// Account for the cloned slice and nested buffers. The separate file limit
// bounds map and Arc overhead even for workspaces with only clean files.
fn payload_bytes(values: &[Finding]) -> usize {
    let mut bytes = size_of_val(values);
    for diagnostic in values {
        bytes += diagnostic.message.payload_bytes()
            + diagnostic
                .expected
                .as_ref()
                .map_or(0, Reason::payload_bytes);
        bytes += size_of_val(diagnostic.notes.as_slice())
            + size_of_val(diagnostic.fixes.as_slice())
            + size_of_val(diagnostic.tags.as_slice())
            + size_of_val(diagnostic.related.as_slice());
        bytes += diagnostic
            .notes
            .iter()
            .map(Reason::payload_bytes)
            .sum::<usize>();
        if let Some(origin) = &diagnostic.provenance {
            bytes += [
                &origin.rule_id,
                &origin.context,
                &origin.source_file,
                &origin.source_pointer,
            ]
            .into_iter()
            .flatten()
            .map(String::len)
            .sum::<usize>();
        }
        for fix in &diagnostic.fixes {
            bytes += fix.title.payload_bytes() + fix.new_text.len();
            if let crate::FixApplicability::RequiresInput(crate::FixInput::Localisation {
                key,
                language,
            }) = &fix.applicability
            {
                bytes += key.len() + language.len();
            }
        }
        for related in &diagnostic.related {
            bytes += related.message.payload_bytes()
                + related
                    .location
                    .document
                    .as_ref()
                    .map_or(0, |id| id.as_str().len())
                + related
                    .location
                    .path
                    .as_ref()
                    .map_or(0, |path| path.as_str().len());
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiagnosticCode, Severity};
    use text::TextRange;

    #[test]
    fn cache_bounds_nested_payloads_and_rejects_late_asset_results() {
        let cache = DiskDiagnostics::default();
        let first = SourceFileId::new(1);
        let second = SourceFileId::new(2);
        let mut diagnostic = Finding::new(
            DiagnosticCode::UnknownKey,
            Severity::Warning,
            TextRange::new(0, 1).unwrap(),
            Reason::Encoding,
        );
        diagnostic.notes.push(Reason::Earlier {
            name: "x".repeat(MAX_PAYLOAD_BYTES / 2),
        });
        let values = [diagnostic];
        cache.remember(1, first, &values);
        cache.remember(1, second, &values);
        assert_eq!(&*cache.get(1, first).unwrap(), &values);
        assert!(cache.get(1, second).is_none());
        cache.remember(2, second, &[]);
        cache.remember(1, first, &values);
        assert!(cache.get(1, first).is_none());
        assert!(cache.get(2, second).unwrap().is_empty());
    }
}
