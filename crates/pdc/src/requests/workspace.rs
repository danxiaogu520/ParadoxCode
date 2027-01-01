//! Serve workspace summaries, mission previews and path classification.

use super::{
    ClassifyPathsParams, MAX_CLASSIFIED_PATHS, MAX_TEXT_DIAGNOSTIC_BYTES, MAX_WORKSPACE_FILES,
    MissionPreviewParams, SnapshotRequestContext, glyph_name,
};
use crate::INVALID_PARAMS;
use crate::protocol::{RpcError, cancelled_error, disk_file_uri, typed_params, typed_value};
use engine::SourceRootKind;
use game::mission::geometry::{self};
use ide::Severity;
use ide::localisation_values_by_key;
use rules::ParserKind;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use text::{LineIndex, LogicalPath};

struct WorkspaceCounts {
    script_files: usize,
    localisation_files: usize,
    definitions: BTreeMap<String, usize>,
    references: BTreeMap<String, usize>,
}

impl SnapshotRequestContext {
    // These totals depend on the published index and rules, not the current
    // text overlays. Keep revision, roots and scan details live in the response.
    fn workspace_counts(&self) -> Result<Arc<WorkspaceCounts>, RpcError> {
        const KEY: &str = "workspace-summary:counts";
        let revision = self.snapshot.revision();
        let cache = self.snapshot.query_cache();
        if let Some(counts) = cache.get(revision, KEY) {
            return Ok(counts);
        }
        let mut script_files = 0_usize;
        let mut localisation_files = 0_usize;
        for file in self.snapshot.source_files().values() {
            self.ensure_active()?;
            let Some(category) = self.snapshot.rules().classify(&file.logical_path) else {
                continue;
            };
            match &category.parser {
                ParserKind::Script | ParserKind::LuaTable => script_files += 1,
                ParserKind::Localisation => localisation_files += 1,
                ParserKind::Asset | ParserKind::SyntaxOnly => {}
            }
        }
        let mut definitions = BTreeMap::new();
        for (kind, count) in self.snapshot.index().definition_counts() {
            self.ensure_active()?;
            definitions.insert(kind.to_owned(), count);
        }
        let mut references = BTreeMap::<&str, usize>::new();
        for (_, reference) in self.snapshot.index().references_iter() {
            self.ensure_active()?;
            *references.entry(&reference.kind).or_default() += 1;
        }
        let counts = Arc::new(WorkspaceCounts {
            script_files,
            localisation_files,
            definitions,
            references: references
                .into_iter()
                .map(|(k, n)| (k.to_owned(), n))
                .collect(),
        });
        self.ensure_active()?;
        cache.insert(
            revision,
            engine::CacheDomain::Index,
            KEY.to_owned(),
            counts.clone(),
        );
        Ok(counts)
    }

    /// Client-facing workspace orientation: game identity, embedded rule hash, source roots,
    /// file counts by parser zone, and the last scan's counters. Intentionally parameterless
    /// like `pdc/workspaceFiles`.
    pub(super) fn workspace_summary(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        if params.is_some() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "workspace summary does not accept parameters",
            ));
        }
        self.ensure_active()?;
        let roots = self
            .snapshot
            .source_roots()
            .iter()
            .map(|root| {
                let kind = match root.kind {
                    SourceRootKind::Vanilla => "vanilla",
                    SourceRootKind::Dependency => "dependency",
                    SourceRootKind::Project => "project",
                };
                serde_json::json!({
                    "id": root.id.get(),
                    "kind": kind,
                    "path": root.path,
                    "order": root.order,
                    "writable": root.writable,
                })
            })
            .collect::<Vec<_>>();
        let counts = self.workspace_counts()?;
        let scan = self.snapshot.scan_report();
        Ok(serde_json::json!({
            "gameId": self.snapshot.game_profile().game_id,
            "ruleHash": self.snapshot.rules().rule_hash().to_hex(),
            "irHash": self.snapshot.ir_fingerprint(),
            "revision": self.snapshot.revision(),
            "roots": roots,
            "fileCountsScope": "all indexed roots",
            "fileCounts": {
                "script": counts.script_files,
                "localisation": counts.localisation_files,
                "total": self.snapshot.source_files().len(),
            },
            "scan": {
                "scope": "live roots; installed caches excluded",
                "rootIds": scan.scanned_roots.iter().map(|root|root.get()).collect::<Vec<_>>(),
                "excludedFiles": scan.excluded_files,
                "omittedExclusions": scan.omitted_exclusions,
                "excludedEntries": scan.excluded_entries.iter().map(|issue| json!({"path":issue.path,"reason":format!("{:?}",issue.kind),"detail":issue.detail})).collect::<Vec<_>>(),
                "discoveredFiles": scan.discovered_files,
                "indexedFiles": scan.indexed_files,
                "legacyEncodedFiles": scan.legacy_encoded_files,
                "skippedEntries": scan.skipped_entries,
                "issues": scan.issues.len(),
                "omittedIssues": scan.omitted_issues,
                "details": scan.issues.iter().map(|issue| json!({"path":issue.path,"reason":format!("{:?}",issue.kind),"detail":issue.detail})).collect::<Vec<_>>(),
            },
            "symbols": {
                "definitions": counts.definitions,
                "references": counts.references,
            },
        }))
    }

    /// Mission-tree preview for caller-supplied document text: the same
    /// literal grid layout and EMT arrow geometry the game uses, returned as
    /// renderer-ready world coordinates and UTF-16 source ranges. This is the data
    /// behind the VSCode mission-tree webview; renderers never recompute
    /// layout semantics.
    pub(super) fn mission_preview(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let lang = self.snapshot.ui_language();
        let params = typed_params::<MissionPreviewParams>(params, "mission preview")?;
        if params.text.is_empty() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                lang.pick(
                    "mission preview requires document text",
                    "任务预览需要文档文本",
                ),
            ));
        }
        if params.text.len() > MAX_TEXT_DIAGNOSTIC_BYTES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "mission preview is limited to {MAX_TEXT_DIAGNOSTIC_BYTES} bytes",
                    "任务预览最多支持 {MAX_TEXT_DIAGNOSTIC_BYTES} 字节"
                ),
            ));
        }
        self.ensure_active()?;
        if !self.snapshot.game_profile().allows_scan_file(&params.path) {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    lang,
                    "path is outside the active game profile: {}",
                    "路径不在当前游戏配置范围内：{}",
                    params.path
                ),
            ));
        }
        let view = game::mission::view(self.snapshot.game_profile())
            .filter(|view| view.matches(&params.path))
            .ok_or_else(|| {
                RpcError::new(
                    INVALID_PARAMS,
                    lang.pick(
                        "the active package does not expose a mission view at this path",
                        "当前规则包不支持在此路径预览任务",
                    ),
                )
            })?;
        let parsed = parser::parse(parser::FileFormat::Script, &params.text);
        let loaded = view.extract(&parsed);
        let file = &loaded.file;
        let layout = geometry::layout_file(file);
        let diagnostics = ide::mission_preview_diagnostics(
            &self.snapshot,
            view,
            file,
            &parsed,
            &self.cancellation,
        )
        .map_err(cancelled_error)?
        .into_iter()
        .filter_map(|(code, d)| {
            let severity =
                crate::protocol::effective_severity(code, code.severity(), &self.diagnostic_rules)?;
            Some((code, severity, d))
        })
        .collect::<Vec<_>>();
        let line_index = LineIndex::new(&params.text);

        // Resolve every mission title key in one workspace pass with the same
        // configured language preference as hover; the keys come from the
        // mission `$_title` binding (the bindings JSON is the single source)
        // and missing keys simply fall back to the raw id in the renderer.
        // Different nodes can produce the same localisation key (and malformed
        // files may repeat ids). Deduplicating here avoids resolving the same
        // definition repeatedly while preserving the response for every node.
        let mut title_keys = Vec::with_capacity(layout.len());
        let mut seen_title_keys = HashSet::with_capacity(layout.len());
        for pos in &layout {
            let Some(key) = self.snapshot.localisation_template_key(
                "mission",
                "name",
                &file.trees[pos.tree_index].missions[pos.mission_index].id,
            ) else {
                continue;
            };
            if seen_title_keys.insert(key.clone()) {
                title_keys.push(key);
            }
        }
        let title_refs = title_keys.iter().map(String::as_str).collect::<Vec<_>>();
        let titles = localisation_values_by_key(&self.snapshot, &title_refs, &self.cancellation)
            .map_err(cancelled_error)?;

        // Build the mission-id and diagnostic lookup sets once. The previous
        // per-node closures scanned every tree and every diagnostic, which made
        // preview latency grow quadratically on large mission files.
        let in_file: HashSet<&str> = file
            .trees
            .iter()
            .flat_map(|tree| tree.missions.iter().map(|mission| mission.id.as_str()))
            .collect();
        let mut error_missions = HashSet::new();
        let mut warning_missions = HashSet::new();
        for (_, severity, diagnostic) in &diagnostics {
            let Some(mission) = diagnostic.mission.as_deref() else {
                continue;
            };
            match severity {
                Severity::Error => {
                    error_missions.insert(mission);
                }
                Severity::Warning => {
                    warning_missions.insert(mission);
                }
                Severity::Information | Severity::Hint => {}
            }
        }

        let nodes = layout
            .iter()
            .map(|pos| {
                let tree = &file.trees[pos.tree_index];
                let mission = &tree.missions[pos.mission_index];
                let (x, y) = geometry::world_position(pos);
                // The game renders the mission's bound title key; resolve it
                // through the active workspace localisation definition so mod
                // overrides and Vanilla keys both work. The raw id remains as
                // the fallback.
                let title_key = self
                    .snapshot
                    .localisation_template_key(&view.spec.symbol_kind, "name", &mission.id)
                    .unwrap_or_default();
                let title = titles.get(&title_key).map(
                    |(language, value)| serde_json::json!({ "language": language, "value": value }),
                );
                let source_range =
                    line_index
                        .position_range(&params.text, mission.span)
                        .map(|range| {
                            serde_json::json!({
                                "start": {
                                    "line": range.start.line,
                                    "character": range.start.character,
                                },
                                "end": {
                                    "line": range.end.line,
                                    "character": range.end.character,
                                },
                            })
                        });
                serde_json::json!({
                    "tree": pos.tree_index,
                    "mission": pos.mission_index,
                    "id": mission.id,
                    "icon": mission.icon,
                    "titleKey": title_key,
                    "title": title,
                    "required": mission.required,
                    "x": x,
                    "y": y,
                    "sourceRange": source_range,
                    "hasError": error_missions.contains(mission.id.as_str()),
                    "hasWarning": warning_missions.contains(mission.id.as_str()),
                })
            })
            .collect::<Vec<_>>();

        let segments = geometry::arrow_geometry(file, &layout);
        let arrows = segments
            .iter()
            .map(|segment| {
                serde_json::json!({
                    "glyph": glyph_name(segment.glyph),
                    "texture": geometry::arrow_sprite_name(glyph_name(segment.glyph)),
                    "tree": segment.tree,
                    "from": segment.from,
                    "x": segment.x,
                    "y": segment.y,
                })
            })
            .collect::<Vec<_>>();

        // Group labels above each column, stacked for same-column groups —
        // identical placement to the editor canvas.
        let mut per_column: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, tree) in file.trees.iter().enumerate() {
            per_column.entry(tree.slot).or_default().push(i);
        }
        let mut columns: Vec<(u32, Vec<usize>)> = per_column.into_iter().collect();
        columns.sort_by_key(|(slot, _)| *slot);
        let mut groups = Vec::new();
        for (slot, trees) in columns {
            for (i, tree_index) in trees.iter().enumerate() {
                let tree = &file.trees[*tree_index];
                let source_range =
                    line_index
                        .position_range(&params.text, tree.span)
                        .map(|range| {
                            serde_json::json!({
                                "start": {
                                    "line": range.start.line,
                                    "character": range.start.character,
                                },
                                "end": {
                                    "line": range.end.line,
                                    "character": range.end.character,
                                },
                            })
                        });
                groups.push(serde_json::json!({
                    "tree": *tree_index,
                    "label": tree.id,
                    "x": geometry::ORIGIN.0
                        + (slot - 1) as f32 * (geometry::NODE_WIDTH + geometry::GAP_X),
                    "y": geometry::ORIGIN.1 - 30.0 - i as f32 * 18.0,
                    "sourceRange": source_range,
                }));
            }
        }

        // Cross-file prerequisite stubs ("↥ id" above the dependent node).
        let mut external = Vec::new();
        for (tree_index, tree) in file.trees.iter().enumerate() {
            for (mission_index, mission) in tree.missions.iter().enumerate() {
                for required in &mission.required {
                    if !in_file.contains(required.as_str()) {
                        external.push(serde_json::json!({
                            "tree": tree_index,
                            "mission": mission_index,
                            "label": required,
                        }));
                    }
                }
            }
        }

        let diagnostics = diagnostics
            .iter()
            .map(|(code, severity, d)| {
                serde_json::json!({
                    "severity": severity.lsp_number(),
                    "code": code.as_str(),
                    "message": d.issue.render(lang),
                    "tree": d.tree,
                    "mission": d.mission,
                })
            })
            .collect::<Vec<_>>();

        Ok(serde_json::json!({
            "documentUri": params.uri,
            "documentVersion": params.version,
            "nodes": nodes,
            "arrows": arrows,
            "groups": groups,
            "external": external,
            "diagnostics": diagnostics,
        }))
    }

    pub(super) fn classify_paths(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<ClassifyPathsParams>(params, "path classification")?;
        if params.paths.len() > MAX_CLASSIFIED_PATHS {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    self.snapshot.ui_language(),
                    "path classification is limited to {MAX_CLASSIFIED_PATHS} paths",
                    "路径分类最多支持 {MAX_CLASSIFIED_PATHS} 条路径"
                ),
            ));
        }
        let mut accepted = Vec::new();
        for path in params.paths {
            self.ensure_active()?;
            if !self.snapshot.game_profile().allows_scan_file(&path) {
                continue;
            }
            let Ok(logical) = LogicalPath::parse(&path) else {
                continue;
            };
            let Some(category) = self.snapshot.rules().classify(&logical) else {
                continue;
            };
            if matches!(
                category.parser,
                ParserKind::Script | ParserKind::LuaTable | ParserKind::Localisation
            ) {
                accepted.push(path);
            }
        }
        typed_value(accepted, "path classification response")
    }

    /// Returns the immutable source-root/file view used by the VS Code Explorer contribution.
    /// The response contains no file contents: it is only a stable, read-only navigation model
    /// for project, dependency, and Vanilla roots.
    pub(super) fn workspace_files(
        &self,
        params: Option<&Value>,
    ) -> Result<impl Serialize + '_, RpcError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct File<'a> {
            id: u64,
            root_id: u32,
            logical_path: &'a str,
            uri: String,
            category: Option<&'a str>,
            active: bool,
        }

        #[derive(Serialize)]
        struct Inventory<'a> {
            revision: u64,
            roots: Vec<Value>,
            files: Vec<File<'a>>,
        }

        if params.is_some() {
            // Keep this request intentionally parameterless so clients cannot turn it into an
            // unbounded file enumeration protocol.
            return Err(RpcError::new(
                INVALID_PARAMS,
                "workspace files does not accept parameters",
            ));
        }
        self.ensure_active()?;
        let roots = self
            .snapshot
            .source_roots()
            .iter()
            .map(|root| {
                let kind = match root.kind {
                    SourceRootKind::Vanilla => "vanilla",
                    SourceRootKind::Dependency => "dependency",
                    SourceRootKind::Project => "project",
                };
                serde_json::json!({
                    "id": root.id.get(),
                    "kind": kind,
                    "path": root.path,
                    "order": root.order,
                    "writable": root.writable,
                })
            })
            .collect::<Vec<_>>();
        if self.snapshot.source_files().len() > MAX_WORKSPACE_FILES {
            return Err(RpcError::new(
                INVALID_PARAMS,
                text::localized!(
                    self.snapshot.ui_language(),
                    "workspace files are limited to {MAX_WORKSPACE_FILES} entries",
                    "工作区文件数量上限为 {MAX_WORKSPACE_FILES}"
                ),
            ));
        }
        let mut files = self
            .snapshot
            .source_files_with_activity()
            .collect::<Vec<_>>();
        files.sort_by(|(left, _), (right, _)| {
            left.root_id
                .cmp(&right.root_id)
                .then_with(|| left.logical_path.as_str().cmp(right.logical_path.as_str()))
                .then_with(|| left.physical_path.cmp(&right.physical_path))
        });
        let mut items = Vec::with_capacity(files.len());
        for (file, active) in files {
            self.ensure_active()?;
            items.push(File {
                id: file.id.get(),
                root_id: file.root_id.get(),
                logical_path: file.logical_path.as_str(),
                uri: disk_file_uri(&file.physical_path)?,
                category: file.category_id.as_deref(),
                active,
            });
        }
        Ok(Inventory {
            revision: self.snapshot.revision(),
            roots,
            files: items,
        })
    }
}
