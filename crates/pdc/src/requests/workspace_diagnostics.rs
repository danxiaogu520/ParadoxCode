//! Paginate project diagnostics in a stable file order shared across document edits.

mod rendered;

use super::SnapshotRequestContext;
use crate::protocol::{RpcError, cancelled_error, disk_file_uri, typed_params};
use crate::{INVALID_PARAMS, MAX_WORKSPACE_DIAGNOSTIC_FILES};
use engine::{CacheDomain, SourceFileId, SourceRootKind};
use rendered::RenderedDiagnostics;
use rules::ParserKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

const DEFAULT_WORKSPACE_DIAGNOSTIC_FILES: usize = 16;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct WorkspaceDiagnosticsParams {
    offset: usize,
    limit: Option<usize>,
    /// Restricts the response to these logical paths, applied before pagination so `total`
    /// reflects the filtered set.
    files: Option<Vec<String>>,
    /// Restricts the response to one parser zone. By default all supported parsers participate.
    parser: Option<WorkspaceDiagnosticsParser>,
}

/// Parser-zone filter for `pdc/workspaceDiagnostics`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum WorkspaceDiagnosticsParser {
    Script,
    LuaTable,
    Localisation,
}

/// Store only IDs, once in the global order and once in their parser zone.
/// File contents and diagnostic settings are read from the requesting snapshot.
#[derive(Default)]
struct FileOrder {
    all: Vec<SourceFileId>,
    scripts: Vec<SourceFileId>,
    lua: Vec<SourceFileId>,
    localisation: Vec<SourceFileId>,
}

impl FileOrder {
    fn select<'a>(
        &'a self,
        query: &SnapshotRequestContext,
        params: &WorkspaceDiagnosticsParams,
    ) -> Result<Cow<'a, [SourceFileId]>, RpcError> {
        let sorted = match params.parser {
            None => &self.all,
            Some(WorkspaceDiagnosticsParser::Script) => &self.scripts,
            Some(WorkspaceDiagnosticsParser::LuaTable) => &self.lua,
            Some(WorkspaceDiagnosticsParser::Localisation) => &self.localisation,
        };
        let Some(filter) = &params.files else {
            return Ok(Cow::Borrowed(sorted));
        };
        let paths = filter
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<BTreeSet<_>>();
        let sources = query.snapshot.source_files();
        let path = |id: &SourceFileId| sources[id].logical_path.as_str();
        let mut selected = Vec::new();
        if paths.len().saturating_mul(16) < sorted.len() {
            // Sparse lookups are common after edits. Keep *all* physical
            // files matching a logical path in the original tie-break order.
            for wanted in paths {
                query.ensure_active()?;
                let start = sorted.partition_point(|id| path(id) < wanted);
                selected.extend(
                    sorted[start..]
                        .iter()
                        .take_while(|id| path(id) == wanted)
                        .copied(),
                );
            }
        } else {
            for id in sorted {
                query.ensure_active()?;
                if paths.contains(path(id)) {
                    selected.push(*id);
                }
            }
        }
        Ok(Cow::Owned(selected))
    }
}

impl SnapshotRequestContext {
    fn diagnostic_file_order(&self) -> Result<Arc<FileOrder>, RpcError> {
        const KEY: &str = "workspace-diagnostics:order";
        let revision = self.snapshot.revision();
        let cache = self.snapshot.query_cache();
        if let Some(order) = cache.get(revision, KEY) {
            return Ok(order);
        }
        let roots = self
            .snapshot
            .source_roots()
            .iter()
            .filter(|root| root.kind == SourceRootKind::Project)
            .map(|root| root.id)
            .collect::<BTreeSet<_>>();
        let mut files = Vec::new();
        for file in self.snapshot.source_files().values() {
            self.ensure_active()?;
            if !roots.contains(&file.root_id)
                || self
                    .snapshot
                    .excludes_diagnostics(file.logical_path.as_str())
                || self.snapshot.file_state(file.id).is_none()
            {
                continue;
            }
            // Evicted frontends are still eligible. The rule category tells
            // us whether a transient parse supports file diagnostics.
            if let Some(category) = self.snapshot.rules().classify(&file.logical_path) {
                files.push((file, &category.parser));
            }
        }
        files.sort_by(|(left, _), (right, _)| {
            left.logical_path
                .as_str()
                .cmp(right.logical_path.as_str())
                .then_with(|| left.physical_path.cmp(&right.physical_path))
        });
        let mut order = FileOrder::default();
        for (file, parser) in files {
            match parser {
                ParserKind::Script => order.scripts.push(file.id),
                ParserKind::LuaTable => order.lua.push(file.id),
                ParserKind::Localisation => order.localisation.push(file.id),
                ParserKind::Asset | ParserKind::SyntaxOnly => continue,
            }
            order.all.push(file.id);
        }
        self.ensure_active()?;
        let order = Arc::new(order);
        cache.insert(
            revision,
            CacheDomain::Index,
            KEY.to_owned(),
            Arc::clone(&order),
        );
        Ok(order)
    }

    /// The text endpoint uses the first active candidate for a path. An
    /// overlay, a shadowed variant, or even a one-byte change must still
    /// use the caller's own text. Restrict reuse to the IR frontends that
    /// share their parser and lowering rules with disk diagnostics.
    pub(super) fn matching_diagnostic_source(
        &self,
        path: &text::LogicalPath,
        text: &str,
    ) -> Option<SourceFileId> {
        use rules::ir::DocumentParser;
        let ir = self.snapshot.ir();
        if ir.schemas.is_empty()
            || !matches!(
                ir.file_rule(path)?.1.parser,
                DocumentParser::Script | DocumentParser::Localisation
            )
        {
            return None;
        }
        let file = self
            .snapshot
            .resolve(path)
            .into_iter()
            .find(|source| source.active)?
            .file_id?;
        (self.snapshot.source_text(file)? == text).then_some(file)
    }

    pub(super) fn rendered_disk_diagnostics(
        &self,
        files: &[SourceFileId],
    ) -> Result<Vec<Arc<serde_json::value::RawValue>>, RpcError> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        RenderedDiagnostics::for_query(self).page(self, files)
    }

    pub(super) fn workspace_diagnostics(
        &self,
        params: Option<&Value>,
    ) -> Result<impl Serialize + '_, RpcError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct FileDiagnostics<'a> {
            uri: String,
            logical_path: &'a str,
            diagnostics: Arc<serde_json::value::RawValue>,
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Page<'a> {
            revision: u64,
            offset: usize,
            next_offset: Option<usize>,
            total: usize,
            items: Vec<FileDiagnostics<'a>>,
        }

        let params = params.map_or_else(
            || Ok(WorkspaceDiagnosticsParams::default()),
            |value| {
                typed_params::<WorkspaceDiagnosticsParams>(Some(value), "workspace diagnostics")
            },
        )?;
        let limit = params.limit.unwrap_or(DEFAULT_WORKSPACE_DIAGNOSTIC_FILES);
        if limit == 0 || limit > MAX_WORKSPACE_DIAGNOSTIC_FILES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!(
                    "workspace diagnostics limit must be between 1 and {MAX_WORKSPACE_DIAGNOSTIC_FILES}"
                ),
            ));
        }

        self.ensure_active()?;
        let order = self.diagnostic_file_order()?;
        let files = order.select(self, &params)?;
        let total = files.len();
        let end = params.offset.saturating_add(limit).min(total);
        let mut items = Vec::with_capacity(end.saturating_sub(params.offset));
        if params.offset < total {
            let page = &files[params.offset..end];
            let diagnostics = self.rendered_disk_diagnostics(page)?;
            for (id, diagnostics) in page.iter().zip(diagnostics) {
                self.ensure_active()?;
                let file = &self.snapshot.source_files()[id];
                items.push(FileDiagnostics {
                    uri: disk_file_uri(&file.physical_path)?,
                    logical_path: file.logical_path.as_str(),
                    diagnostics,
                });
            }
        }
        self.ensure_active()?;
        Ok(Page {
            revision: self.snapshot.revision(),
            offset: params.offset,
            next_offset: (end < total).then_some(end),
            total,
            items,
        })
    }
}
