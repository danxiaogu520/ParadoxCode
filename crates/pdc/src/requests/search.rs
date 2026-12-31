//! Protocol boundary for the editor search panel; external-client requests retain their contracts.

mod definitions;

use super::*;
use ide::search::{EditorDefinitionGroups, EditorNameQuery, editor_localisations_with_epoch};

const PAGE_SIZE: usize = 50;
const MAX_QUERY_CHARS: usize = 1024;
const MAX_SEARCH_BUFFERS: usize = 128;
const MAX_SEARCH_BUFFER_BYTES: usize = 2 * 1024 * 1024;
const MAX_SEARCH_BUFFERS_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum SearchTab {
    Rules,
    Definitions,
    Localisation,
    Text,
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EditorSearchParams {
    tab: SearchTab,
    query: String,
    roots: Option<Vec<u32>>,
    language: Option<String>,
    #[serde(default)]
    search_keys: bool,
    kind: Option<String>,
    context: Option<String>,
    scope: Option<String>,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    corpus_epoch: u64,
    #[serde(default)]
    buffers: Vec<EditorBufferParams>,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    status: SearchStatus,
    #[serde(default)]
    offset: usize,
    revision: Option<u64>,
    snapshot: Option<String>,
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EditorBufferParams {
    uri: String,
    version: i64,
    text: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum SearchStatus {
    #[default]
    All,
    Active,
    Overridden,
}

impl SearchStatus {
    fn accepts(self, active: bool) -> bool {
        match self {
            Self::All => true,
            Self::Active => active,
            Self::Overridden => !active,
        }
    }
}

impl SnapshotRequestContext {
    pub(super) fn editor_search_context(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        if params.is_some_and(|value| !value.is_null()) {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "search context does not accept parameters",
            ));
        }
        self.ensure_active()?;
        let roots = self.snapshot.source_roots().iter().map(|root| json!({
            "id":root.id.get(), "kind": match root.kind { SourceRootKind::Project => "project", SourceRootKind::Dependency => "dependency", SourceRootKind::Vanilla => "vanilla" },
            "path":root.path, "order":root.order, "writable":root.writable,
        })).collect::<Vec<_>>();
        let kinds = ide::search::editor_definition_kinds(&self.snapshot, &self.cancellation)
            .map_err(cancelled_error)?;
        let ir = self.snapshot.ir();
        let contexts = ir
            .schemas
            .iter()
            .map(|schema| ir.strings.resolve(schema.name))
            .collect::<std::collections::BTreeSet<_>>();
        let scopes = ir
            .fields
            .iter()
            .filter_map(|field| field.scope.as_ref())
            .flat_map(|scope| scope.scopes_in.iter())
            .map(|name| ir.strings.resolve(*name))
            .collect::<std::collections::BTreeSet<_>>();
        Ok(
            json!({ "revision":self.snapshot.revision(), "roots":roots, "languages":ide::search::editor_known_localisation_languages(&self.snapshot), "preferredLanguage":self.snapshot.localisation_preview_language(), "kinds":kinds, "contexts":contexts, "scopes":scopes, "ruleSet":self.snapshot.ir_fingerprint(), "gameId":self.snapshot.rules().game_id(), "ruleVersion":engine::LSP_VERSION }),
        )
    }

    pub(super) fn editor_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let lang = self.snapshot.ui_language();
        let params = typed_params::<EditorSearchParams>(params, "editor search")?;
        self.ensure_active()?;
        if params.query.chars().count() > MAX_QUERY_CHARS {
            return Err(RpcError::new(
                INVALID_PARAMS,
                lang.pick(
                    "search query exceeds 1024 characters",
                    "搜索内容超出 1024 个字符",
                ),
            ));
        }
        if params.offset > 0 && params.revision != Some(self.snapshot.revision()) {
            return Err(RpcError::new(
                -32801,
                lang.pick(
                    "workspace changed; restart the search",
                    "工作区已变化，请重新搜索",
                ),
            ));
        }
        validate_roots(&self.snapshot, params.roots.as_deref())?;
        engine::WorkspaceScanFilters::new(params.include.clone(), Vec::new())
            .map_err(|error| RpcError::new(INVALID_PARAMS, error.to_string()))?;
        engine::WorkspaceScanFilters::new(params.exclude.clone(), Vec::new())
            .map_err(|error| RpcError::new(INVALID_PARAMS, error.to_string()))?;
        if params.buffers.len() > MAX_SEARCH_BUFFERS
            || params.buffers.iter().any(|buffer| {
                buffer.text.len() > MAX_SEARCH_BUFFER_BYTES
                    || buffer.uri.len() > 8192
                    || buffer.version < 0
            })
            || params
                .buffers
                .iter()
                .map(|buffer| buffer.text.len())
                .sum::<usize>()
                > MAX_SEARCH_BUFFERS_BYTES
        {
            return Err(RpcError::new(
                INVALID_PARAMS,
                lang.pick(
                    "editor buffer payload exceeds the search budget",
                    "编辑器缓冲区内容超出搜索限制",
                ),
            ));
        }
        if params.tab != SearchTab::Text && !params.buffers.is_empty() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                lang.pick(
                    "inline buffers are only supported by full-text search",
                    "只有全文搜索支持内联缓冲区",
                ),
            ));
        }
        let query = params.query.trim();
        if query.is_empty() {
            return Ok(
                json!({"revision":self.snapshot.revision(),"groups":[],"loaded":0,"totalGroups":0,"totalMatches":0,"nextOffset":null,"limitations":[]}),
            );
        }
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut limitations = Vec::new();
        let languages = ide::search::editor_known_localisation_languages(&self.snapshot);
        match params.tab {
            SearchTab::Localisation => {
                return self.editor_localisation_page(&params, query);
            }
            SearchTab::Definitions => {
                return self.editor_definition_page(&params, query, languages);
            }
            SearchTab::Rules => {
                for rule in ide::search::editor_rule_search(
                    &self.snapshot,
                    query,
                    params.context.as_deref(),
                    params.scope.as_deref(),
                    &self.cancellation,
                )
                .map_err(cancelled_error)?
                {
                    groups.insert(rule.id.clone(), vec![json!({"id":rule.id,"name":rule.name,"kind":rule.context,"text":search_excerpt(&rule.documentation,query),"hasFullText":rule.documentation.chars().count()>1000,"allowedScopes":rule.allowed_scopes,"pushScope":rule.push_scope,"valueRequirement":rule.value_requirement,"cardinality":{"min":rule.minimum,"max":rule.maximum},"deprecated":rule.deprecated})]);
                }
            }
            SearchTab::Text => {
                let mut buffer_ids = HashSet::new();
                let buffers = params
                    .buffers
                    .iter()
                    .map(|buffer| {
                        if !buffer_ids.insert(buffer.uri.as_str()) {
                            return Err(RpcError::new(
                                INVALID_PARAMS,
                                lang.pick("duplicate text buffer URI", "文本缓冲区 URI 重复"),
                            ));
                        }
                        let id = DocumentId::new(&buffer.uri);
                        if let Some(document) = self.snapshot.document(&id)
                            && document.source() == engine::DocumentSource::Overlay
                        {
                            if document
                                .version()
                                .is_some_and(|version| version > buffer.version)
                            {
                                return Err(RpcError::new(
                                    -32801,
                                    lang.pick(
                                        "editor buffer changed; restart the search",
                                        "编辑器缓冲区已变化，请重新搜索",
                                    ),
                                ));
                            }
                            if document.version() == Some(buffer.version)
                                && document.text() != buffer.text
                            {
                                return Err(RpcError::new(
                                    INVALID_PARAMS,
                                    lang.pick(
                                        "text differs for the same document version",
                                        "同一文档版本的文本内容不一致",
                                    ),
                                ));
                            }
                        }
                        let scheme = buffer
                            .uri
                            .split_once(':')
                            .map(|(scheme, _)| scheme.to_ascii_lowercase());
                        if !matches!(scheme.as_deref(), Some("file" | "pdcloc")) {
                            return Err(RpcError::new(
                                INVALID_PARAMS,
                                lang.pick(
                                    "text buffers require a physical file URI",
                                    "文本缓冲区需要实际文件的 URI",
                                ),
                            ));
                        }
                        let path = text::AbsPath::normalize(&transcode_target_path(&buffer.uri)?);
                        Ok(ide::search::EditorTextBuffer {
                            document: DocumentId::new(&buffer.uri),
                            path,
                            version: Some(buffer.version),
                            text: Arc::from(buffer.text.as_str()),
                        })
                    })
                    .collect::<Result<Vec<_>, RpcError>>()?;
                let data = ide::search::editor_text_matches(
                    &self.snapshot,
                    &ide::search::EditorTextQuery {
                        query,
                        roots: params.roots.as_deref(),
                        case_sensitive: params.case_sensitive,
                        include: &params.include,
                        exclude: &params.exclude,
                        epoch: params.corpus_epoch,
                        buffers: &buffers,
                    },
                    &self.cancellation,
                )
                .map_err(cancelled_error)?;
                return self.editor_text_page(params, data, languages);
            }
        }
        let mut signature = params.clone();
        signature.offset = 0;
        signature.revision = None;
        signature.snapshot = None;
        let signature = serde_json::to_string(&signature)
            .map_err(|error| RpcError::new(crate::INTERNAL_ERROR, error.to_string()))?;
        let query_snapshot = search_snapshot(&groups, &self.snapshot, &signature);
        if params.offset > 0 && params.snapshot.as_deref() != Some(&query_snapshot) {
            return Err(RpcError::new(
                -32801,
                lang.pick(
                    "search snapshot changed; restart the search",
                    "搜索快照已变化，请重新搜索",
                ),
            ));
        }
        let total_matches: usize = groups.values().map(Vec::len).sum();
        // Rule IDs are unique, with one version per group.
        let mut groups = groups.into_iter().collect::<Vec<_>>();
        groups.sort_by_cached_key(|(id, versions)| {
            (
                versions[0]["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase(),
                id.clone(),
            )
        });
        let total_groups = groups.len();
        let page = search_page(lang, groups, params.offset, &mut limitations)?;
        let loaded = params.offset.saturating_add(page.len());
        self.ensure_active()?;
        cap_limitations(lang, &mut limitations);
        Ok(
            json!({"revision":self.snapshot.revision(),"snapshot":query_snapshot,"groups":page,"loaded":loaded,"totalGroups":total_groups,"totalMatches":total_matches,"languages":languages,"nextOffset":(loaded < total_groups).then_some(loaded),"limitations":limitations}),
        )
    }

    fn editor_definition_page(
        &self,
        params: &EditorSearchParams,
        query: &str,
        languages: Vec<String>,
    ) -> Result<Value, RpcError> {
        // Definition ownership and all source ranges are immutable for the
        // host revision. Validate the query before walking the definitions.
        let mut signature = params.clone();
        signature.offset = 0;
        signature.revision = None;
        signature.snapshot = None;
        let signature = serde_json::to_string(&signature)
            .map_err(|error| RpcError::new(crate::INTERNAL_ERROR, error.to_string()))?;
        let query_snapshot = search_snapshot(&BTreeMap::new(), &self.snapshot, &signature);
        if params.offset > 0 && params.snapshot.as_deref() != Some(&query_snapshot) {
            return Err(RpcError::new(
                -32801,
                self.snapshot.ui_language().pick(
                    "search snapshot changed; restart the search",
                    "搜索快照已变化，请重新搜索",
                ),
            ));
        }
        let mut limitations = Vec::new();
        if self.snapshot.scan_report().skipped_entries > 0
            || !self.snapshot.scan_report().issues.is_empty()
        {
            limitations.push(self.snapshot.ui_language().pick("Workspace discovery reported missing or recovered source data; semantic search coverage may be incomplete.", "扫描工作区时发现源数据缺失或经过恢复，语义搜索结果可能不完整。").to_owned());
        }
        let catalog = EditorDefinitionGroups::for_snapshot(&self.snapshot, &self.cancellation)
            .map_err(cancelled_error)?;
        let result =
            definitions::DefinitionPage::for_request(self, &catalog, params, query, &signature)?;
        let total_matches = result.total_matches;
        let total_groups = result.total_groups;
        let mut locations = LocationRenderer::new(&self.snapshot);
        let page = render_groups(
            self.snapshot.ui_language(),
            result.groups.into_iter().map(|(id, score, entries)| {
                (id, entries.into_iter().map(move |entry| (entry, score)))
            }),
            0,
            &mut limitations,
            |(version, score)| {
                self.ensure_active()?;
                let entry = version.materialize();
                let location = self.definition_search_location(&mut locations, &entry)?;
                let title = ide::search::editor_definition_title(
                    &self.snapshot,
                    &entry.kind,
                    &entry.name,
                    &self.cancellation,
                )
                .map_err(cancelled_error)?;
                Ok(json!({
                    "id":definition_id(version), "name":entry.name, "kind":entry.kind,
                    "rootId":entry.root.map(|root|root.get()), "active":entry.active,
                    "version":entry.version, "location":location, "score":score, "title":title,
                }))
            },
        )?;
        let loaded = params.offset + page.len();
        self.ensure_active()?;
        cap_limitations(self.snapshot.ui_language(), &mut limitations);
        let mut response = json!({
            "revision":self.snapshot.revision(), "snapshot":query_snapshot,
            "loaded":loaded, "totalGroups":total_groups, "totalMatches":total_matches,
            "languages":languages, "nextOffset":(loaded < total_groups).then_some(loaded),
            "limitations":limitations,
        });
        response["groups"] = Value::Array(page);
        Ok(response)
    }

    fn editor_text_page(
        &self,
        mut params: EditorSearchParams,
        data: ide::search::EditorTextMatches,
        languages: Vec<String>,
    ) -> Result<Value, RpcError> {
        // The corpus generation fixes the disk inputs. The host revision and
        // request (including inline buffers) fix the overlay inputs.
        let offset = std::mem::take(&mut params.offset);
        let previous = params.snapshot.take();
        params.revision = None;
        let signature = serde_json::to_string(&params)
            .map_err(|error| RpcError::new(crate::INTERNAL_ERROR, error.to_string()))?;
        let query_snapshot = search_snapshot(
            &BTreeMap::new(),
            &self.snapshot,
            &format!("{signature}:text:{}", data.generation),
        );
        if offset > 0 && previous.as_deref() != Some(&query_snapshot) {
            return Err(RpcError::new(
                -32801,
                self.snapshot.ui_language().pick(
                    "search snapshot changed; restart the search",
                    "搜索快照已变化，请重新搜索",
                ),
            ));
        }

        let mut limitations = data.limitations;
        let mut groups = Vec::new();
        // The IDE orders hits by root and logical path. Resolve the URI once
        // per source and defer UTF-16 conversion and JSON until after paging.
        for hits in data
            .hits
            .chunk_by(|a, b| std::ptr::eq(a.source(), b.source()))
        {
            self.ensure_active()?;
            let first = hits[0].source();
            let uri = first
                .document
                .as_ref()
                .map(|id| id.as_str().to_owned())
                .or_else(|| {
                    FileUri::from_path(&first.physical_path)
                        .ok()
                        .map(|uri| uri.as_str().to_owned())
                });
            if let Some(uri) = uri {
                let id = format!("{}:{}", first.root.get(), first.path.as_str());
                groups.push((first.path.as_str().to_ascii_lowercase(), id, uri, hits));
            }
        }
        groups.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        let total_groups = groups.len();
        let total_matches: usize = groups.iter().map(|group| group.3.len()).sum();
        if offset > total_groups {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "search offset exceeds the result count",
            ));
        }
        let mut page = Vec::new();
        let mut entries = 0;
        for (_, id, uri, hits) in groups.into_iter().skip(offset).take(PAGE_SIZE) {
            let match_count = hits.len();
            let Some(count) = page_entry_count(
                self.snapshot.ui_language(),
                match_count,
                entries,
                &mut limitations,
            ) else {
                break;
            };
            entries += count;
            let source = hits[0].source();
            let index = LineIndex::new(&source.text);
            let mut anchors = HashMap::new();
            let mut excerpts = HashMap::new();
            // Preserve the panel's lexicographic ID ordering, even when the
            // decimal offsets have different widths.
            let mut ordered = hits.iter().collect::<Vec<_>>();
            ordered.sort_by_cached_key(|hit| hit.range().start().to_string());
            let mut versions = Vec::with_capacity(count);
            for hit in ordered.into_iter().take(count) {
                self.ensure_active()?;
                let range = range_to_lsp(&index, &source.text, hit.range());
                let anchor = *anchors
                    .entry(range.start.line)
                    .or_insert_with(|| line_anchor(&source.text, &index, range.start.line));
                let (preview, context) = excerpts
                    .entry((range.start.line, range.end.line))
                    .or_insert_with(|| hit.excerpt());
                versions.push(json!({
                    "id": format!("text:{id}:{}", hit.range().start()),
                    "name": source.path.as_str(), "kind": "text", "text": preview,
                    "context": context, "rootId": source.root.get(), "version": source.version,
                    "location": {"uri": uri, "path": source.path.as_str(), "range": range,
                        "expectedText": source_fragment(&source.text, hit.range()),
                        "lineAnchor": anchor, "sourceLines": index.line_count()}
                }));
            }
            page.push(search_group(id, versions, match_count));
        }
        self.ensure_active()?;
        cap_limitations(self.snapshot.ui_language(), &mut limitations);
        let loaded = offset + page.len();
        let mut response = json!({
            "revision": self.snapshot.revision(), "snapshot": query_snapshot, "loaded": loaded,
            "totalGroups": total_groups, "totalMatches": total_matches, "languages": languages,
            "nextOffset": (loaded < total_groups).then_some(loaded), "limitations": limitations
        });
        response["groups"] = Value::Array(page);
        Ok(response)
    }

    /// Count and order immutable matches first; only the requested page needs positions and JSON.
    fn editor_localisation_page(
        &self,
        params: &EditorSearchParams,
        query: &str,
    ) -> Result<Value, RpcError> {
        let data = editor_localisations_with_epoch(
            &self.snapshot,
            params.corpus_epoch,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        let matcher = ide::search::LocalisationQuery::new(query);
        let ide::search::EditorLocalisationPage {
            total_groups,
            total_matches,
            groups,
        } = data
            .search_page(
                &matcher,
                params.search_keys,
                params.offset..params.offset.saturating_add(PAGE_SIZE),
                |entry| {
                    entry.root().is_some_and(|root| {
                        params
                            .roots
                            .as_ref()
                            .is_none_or(|roots| roots.contains(&root.get()))
                    }) && params.status.accepts(entry.active)
                        && params
                            .language
                            .as_ref()
                            .is_none_or(|language| language == entry.language())
                },
                &self.cancellation,
            )
            .map_err(cancelled_error)?;
        if params.offset > total_groups {
            return Err(RpcError::new(
                INVALID_PARAMS,
                self.snapshot
                    .ui_language()
                    .pick("invalid search offset", "搜索偏移量无效"),
            ));
        }
        let mut signature = params.clone();
        signature.offset = 0;
        signature.revision = None;
        signature.snapshot = None;
        let signature = serde_json::to_string(&signature)
            .map_err(|error| RpcError::new(crate::INTERNAL_ERROR, error.to_string()))?;
        // The corpus generation fixes every entry, source range and activity flag in this snapshot.
        let query_snapshot = search_snapshot(
            &BTreeMap::new(),
            &self.snapshot,
            &format!("{signature}:localisation:{}", data.generation),
        );
        if params.offset > 0 && params.snapshot.as_deref() != Some(&query_snapshot) {
            return Err(RpcError::new(
                -32801,
                self.snapshot.ui_language().pick(
                    "search snapshot changed; restart the search",
                    "搜索快照已变化，请重新搜索",
                ),
            ));
        }
        let mut limitations = data.limitations.clone();
        let mut line_indices = HashMap::new();
        let mut line_anchors = HashMap::new();
        let mut page = Vec::new();
        let mut rendered_count = 0;
        for ide::search::EditorLocalisationGroup {
            key,
            language,
            mut versions,
        } in groups
        {
            self.ensure_active()?;
            versions
                .sort_by_cached_key(|entry| (!entry.active, entry.root(), localisation_id(entry)));
            let match_count = versions.len();
            let Some(version_count) = page_entry_count(
                self.snapshot.ui_language(),
                match_count,
                rendered_count,
                &mut limitations,
            ) else {
                break;
            };
            rendered_count += version_count;
            let mut rendered = Vec::new();
            for entry in versions.into_iter().take(version_count) {
                self.ensure_active()?;
                let source_location = entry.location();
                let precise_location = if params.search_keys {
                    Some(source_location.clone())
                } else {
                    ide::search::editor_localisation_match_location(entry, query)
                };
                let chosen = precise_location.as_ref().unwrap_or(&source_location);
                let uri = crate::protocol::location_uri(&self.snapshot, chosen)
                    .ok_or_else(missing_search_location)?;
                let line_index = line_indices
                    .entry((entry.document().cloned(), entry.file()))
                    .or_insert_with(|| LineIndex::new(entry.source()));
                let range = range_to_lsp(line_index, entry.source(), chosen.range);
                let anchor = line_anchors
                    .entry((entry.document().cloned(), entry.file(), range.start.line))
                    .or_insert_with(|| line_anchor(entry.source(), line_index, range.start.line));
                let location = json!({
                    "uri":uri, "path":chosen.path.as_ref().map(LogicalPath::as_str), "range":range,
                    "lineAnchor":*anchor, "sourceLines":line_index.line_count(),
                    "expectedText":source_fragment(entry.source(), chosen.range),
                });
                rendered.push(json!({"id":localisation_id(entry),"name":entry.key(),"kind":"localisation","text":search_excerpt(entry.value(),query),
                    "hasFullText":entry.full_value_available() && entry.value().chars().count()>1000,"fullValueAvailable":entry.full_value_available(),
                    "corpusGeneration":data.generation,"language":entry.language(),"rootId":entry.root().map(|root|root.get()),"active":entry.active,
                    "version":entry.version(),"location":location,"precision":if precise_location.is_some() {"match"}else{"entry"}}));
            }
            page.push(search_group(
                format!("{key}\u{0}{language}"),
                rendered,
                match_count,
            ));
        }
        let loaded = params.offset.saturating_add(page.len());
        self.ensure_active()?;
        cap_limitations(self.snapshot.ui_language(), &mut limitations);
        Ok(
            json!({"revision":self.snapshot.revision(),"snapshot":query_snapshot,"groups":page,"loaded":loaded,
            "totalGroups":total_groups,"totalMatches":total_matches,"languages":ide::search::editor_localisation_languages(&data),
            "nextOffset":(loaded<total_groups).then_some(loaded),"limitations":limitations}),
        )
    }

    fn search_location(
        locations: &mut LocationRenderer<'_>,
        location: &ide::Location,
    ) -> Result<Value, RpcError> {
        let lsp = locations
            .render(location)
            .ok_or_else(missing_search_location)?;
        Ok(
            json!({"uri":lsp.uri,"range":lsp.range,"path":location.path.as_ref().map(LogicalPath::as_str)}),
        )
    }
}

fn missing_search_location() -> RpcError {
    RpcError::new(
        crate::INTERNAL_ERROR,
        "search result has no opening location",
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EditorReferencesParams {
    id: String,
    name: String,
    kind: String,
    revision: u64,
    #[serde(default)]
    corpus_epoch: u64,
    snapshot: Option<String>,
    roots: Option<Vec<u32>>,
    #[serde(default)]
    offset: usize,
}

impl SnapshotRequestContext {
    pub(super) fn editor_search_references(
        &self,
        params: Option<&Value>,
    ) -> Result<Value, RpcError> {
        let lang = self.snapshot.ui_language();
        let params = typed_params::<EditorReferencesParams>(params, "editor references")?;
        self.ensure_active()?;
        if params.revision != self.snapshot.revision() {
            return Err(RpcError::new(
                -32801,
                lang.pick(
                    "workspace changed; restart the search",
                    "工作区已变化，请重新搜索",
                ),
            ));
        }
        validate_roots(&self.snapshot, params.roots.as_deref())?;
        let active = if params.kind == "localisation" {
            let data = editor_localisations_with_epoch(
                &self.snapshot,
                params.corpus_epoch,
                &self.cancellation,
            )
            .map_err(cancelled_error)?;
            localisation_for_id(&data, &params.id, Some(&params.name), &self.cancellation)?
                .map(|entry| entry.active)
        } else {
            let catalog = EditorDefinitionGroups::for_snapshot(&self.snapshot, &self.cancellation)
                .map_err(cancelled_error)?;
            let matches = |entry: &&ide::search::EditorDefinitionVersion| {
                entry.name.as_ref() == params.name
                    && entry.kind.as_ref() == params.kind
                    && definition_id(entry) == params.id
            };
            // Unrooted buffers share the legacy zero-root spelling and are
            // absent from browser pages. Preserve their registration order.
            if params.id.starts_with("def:0:") {
                catalog.versions().iter().find(matches)
            } else {
                catalog
                    .named_group(&params.kind, &params.name)
                    .and_then(|group| group.entries().find(matches))
            }
            .map(|entry| entry.active)
        }
        .ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                lang.pick(
                    "reference target is not a search definition",
                    "引用目标不是搜索结果中的定义",
                ),
            )
        })?;
        let cache_issues = self.snapshot.reference_source_issues();
        let invalid_cache_roots = cache_issues
            .iter()
            .map(|(root, _)| *root)
            .collect::<HashSet<_>>();
        let mut limitations = Vec::new();
        limitations.extend(cache_issues.into_iter().map(|(_, issue)| issue));
        let mut files = BTreeMap::new();
        if !active && params.kind != "localisation" {
            limitations.push(lang.pick("This definition version is overridden. References resolving to the active version are not attributed to it; use full-text search for name occurrences.", "此定义已被覆盖，指向生效版本的引用不会计入。要查找该名称出现的所有位置，请使用全文搜索。").to_owned());
        } else if let Some((_, references)) = symbol_references_with_cancellation(
            &self.snapshot,
            &params.kind,
            &params.name,
            false,
            &self.cancellation,
        )
        .map_err(cancelled_error)?
        {
            for location in references {
                self.ensure_active()?;
                let root = location
                    .file
                    .and_then(|id| self.snapshot.source_files().get(&id))
                    .map(|file| file.root_id)
                    .or_else(|| {
                        location
                            .document
                            .as_ref()
                            .and_then(|id| self.snapshot.document(id))
                            .and_then(|document| document.path())
                            .and_then(|path| {
                                self.snapshot
                                    .source_roots()
                                    .iter()
                                    .filter(|root| path.starts_with(&root.path))
                                    .max_by_key(|root| root.path.as_os_str().len())
                                    .map(|root| root.id)
                            })
                    });
                if root.is_some_and(|root| invalid_cache_roots.contains(&root)) {
                    continue;
                }
                if params
                    .roots
                    .as_ref()
                    .is_some_and(|roots| root.is_none_or(|root| !roots.contains(&root.get())))
                {
                    continue;
                }
                let group = format!(
                    "{}:{}",
                    root.map_or(0, |root| root.get()),
                    location.path.as_ref().map_or("", LogicalPath::as_str)
                );
                files
                    .entry(group)
                    .or_insert_with(Vec::new)
                    .push((root, location));
            }
        } else {
            limitations.push(lang.pick("The semantic target cannot currently be resolved; no text occurrences have been counted as confirmed references.", "当前无法解析语义目标，文本匹配项未计入已确认的引用。").to_owned());
        }
        let notes = vec![
            lang.pick("Only references known to the analyser are counted. Runtime-computed names may require full-text search.", "仅统计分析器能确认的引用。要查找运行时计算的名称，可能需要全文搜索。"),
        ];
        // Lazy reference sources can become unavailable at the same revision.
        // Fingerprint the ordered locations, including any coverage changes,
        // without materializing or serializing the entire result as JSON.
        use std::hash::{Hash, Hasher};
        let mut digest = std::collections::hash_map::DefaultHasher::new();
        files.hash(&mut digest);
        let query_snapshot = search_snapshot(
            &BTreeMap::new(),
            &self.snapshot,
            &format!(
                "{:?}:{:?}:{:?}:{:?}:{}:{:016x}",
                params.id,
                params.kind,
                params.name,
                params.roots,
                params.corpus_epoch,
                digest.finish()
            ),
        );
        if params.offset > 0 && params.snapshot.as_deref() != Some(&query_snapshot) {
            return Err(RpcError::new(
                -32801,
                lang.pick(
                    "reference snapshot changed; restart the search",
                    "引用快照已变化，请重新搜索",
                ),
            ));
        }
        let total_groups = files.len();
        let total_matches: usize = files.values().map(Vec::len).sum();
        let mut locations = LocationRenderer::new(&self.snapshot);
        let page = render_groups(
            lang,
            files
                .into_iter()
                .map(|(id, entries)| (id, entries.into_iter())),
            params.offset,
            &mut limitations,
            |(root, location)| {
                self.ensure_active()?;
                let lsp = Self::search_location(&mut locations, &location)?;
                let id = format!(
                    "ref:{}:{}:{}",
                    root.map_or(0, |root| root.get()),
                    location.path.as_ref().map_or("", LogicalPath::as_str),
                    location.range.start()
                );
                let version = location
                    .document
                    .as_ref()
                    .and_then(|id| self.snapshot.document(id))
                    .and_then(|document| document.version());
                Ok(json!({
                    "id": id, "name": params.name, "kind": params.kind,
                    "rootId": root.map(|root| root.get()), "version": version,
                    "location": lsp,
                }))
            },
        )?;
        cap_limitations(lang, &mut limitations);
        let loaded = params.offset + page.len();
        let mut response = json!({
            "revision": self.snapshot.revision(), "snapshot": query_snapshot,
            "loaded": loaded, "totalGroups": total_groups, "totalMatches": total_matches,
            "languages": ide::search::editor_known_localisation_languages(&self.snapshot),
            "nextOffset": (loaded < total_groups).then_some(loaded),
            "limitations": limitations, "notes": notes,
        });
        response["groups"] = Value::Array(page);
        Ok(response)
    }
}

fn localisation_for_id<'a>(
    data: &'a ide::search::EditorLocalisations,
    id: &str,
    name: Option<&str>,
    cancellation: &CancellationToken,
) -> Result<Option<&'a ide::search::EditorLocalisationEntry>, RpcError> {
    // Header names cannot contain a colon. Split from the right so a
    // document path may contain colons without changing the wire format.
    let Some((root, path, start, language)) = id.strip_prefix("loc:").and_then(|tail| {
        let (root, tail) = tail.split_once(':')?;
        let (tail, language) = tail.rsplit_once(':')?;
        let (path, start) = tail.rsplit_once(':')?;
        Some((root.parse().ok()?, path, start.parse().ok()?, language))
    }) else {
        return Ok(None);
    };
    let entry = data
        .entry_at(root, path, start, language, name, cancellation)
        .map_err(cancelled_error)?;
    // Reject non-canonical numbers just as an exact string match would.
    Ok(entry.filter(|entry| localisation_id(entry) == id))
}

fn localisation_id(entry: &ide::search::EditorLocalisationEntry) -> String {
    format!(
        "loc:{}:{}:{}:{}",
        entry.root().map_or(0, |root| root.get()),
        entry.path().map_or("", LogicalPath::as_str),
        entry.key_range().start(),
        entry.language()
    )
}

fn definition_id(entry: &ide::search::EditorDefinitionVersion) -> String {
    format!(
        "def:{}:{}:{}:{}",
        entry.root.map_or(0, |root| root.get()),
        entry.path().map_or("", LogicalPath::as_str),
        entry.selection().start(),
        entry.kind
    )
}

fn search_excerpt(value: &str, query: &str) -> String {
    if value.chars().count() <= 1000 {
        return value.to_owned();
    }
    let needle = query.split_whitespace().next().unwrap_or("").to_lowercase();
    let folded = value.to_lowercase();
    let offset = folded.find(&needle).unwrap_or(0).min(value.len());
    let mut boundary = offset;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    let start = value[..boundary].chars().count().saturating_sub(120);
    let excerpt = value.chars().skip(start).take(1000).collect::<String>();
    format!("{}{}…", if start > 0 { "…" } else { "" }, excerpt)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EditorDetailParams {
    id: String,
    revision: u64,
    #[serde(default)]
    corpus_epoch: u64,
    corpus_generation: Option<u64>,
}

impl SnapshotRequestContext {
    pub(super) fn editor_search_detail(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let lang = self.snapshot.ui_language();
        let params = typed_params::<EditorDetailParams>(params, "editor search detail")?;
        self.ensure_active()?;
        if params.revision != self.snapshot.revision() {
            return Err(RpcError::new(
                -32801,
                lang.pick(
                    "workspace changed; restart the search",
                    "工作区已变化，请重新搜索",
                ),
            ));
        }
        if params.id.starts_with("ir:") {
            if let Some(rule) =
                ide::search::editor_rule_search(&self.snapshot, "", None, None, &self.cancellation)
                    .map_err(cancelled_error)?
                    .into_iter()
                    .find(|rule| rule.id == params.id)
            {
                return Ok(json!({"id":params.id,"text":rule.documentation,"truncated":false}));
            }
            return Err(RpcError::new(
                INVALID_PARAMS,
                lang.pick("rule detail is unavailable", "无法获取规则详情"),
            ));
        }
        let data = editor_localisations_with_epoch(
            &self.snapshot,
            params.corpus_epoch,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        if params
            .corpus_generation
            .is_some_and(|generation| generation != data.generation)
        {
            return Err(RpcError::new(
                -32801,
                lang.pick(
                    "value snapshot changed; restart the search",
                    "值快照已变化，请重新搜索",
                ),
            ));
        }
        if let Some(entry) = localisation_for_id(&data, &params.id, None, &self.cancellation)? {
            if !entry.full_value_available() {
                return Err(RpcError::new(
                    -32803,
                    lang.pick(
                        "the complete readable value is unavailable in this source view",
                        "此来源视图无法提供完整的可读值",
                    ),
                ));
            }
            let truncated = entry.value().chars().count() > 128_000;
            return Ok(
                json!({"id":params.id,"text":entry.value().chars().take(128_000).collect::<String>(),"truncated":truncated}),
            );
        }
        Err(RpcError::new(
            INVALID_PARAMS,
            lang.pick("detail target is unavailable", "无法获取目标详情"),
        ))
    }
}

fn search_snapshot(
    groups: &BTreeMap<String, Vec<Value>>,
    snapshot: &AnalysisSnapshot,
    signature: &str,
) -> String {
    use std::hash::{Hash, Hasher};
    let mut digest = std::collections::hash_map::DefaultHasher::new();
    static SESSION: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    SESSION
        .get_or_init(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        })
        .hash(&mut digest);
    let revision = snapshot.revision();
    revision.hash(&mut digest);
    snapshot.host_identity().hash(&mut digest);
    signature.hash(&mut digest);
    for (id, versions) in groups {
        id.hash(&mut digest);
        for version in versions {
            version.to_string().hash(&mut digest);
        }
    }
    format!("{revision}:{:016x}", digest.finish())
}

fn cap_limitations(lang: text::UiLanguage, limitations: &mut Vec<String>) {
    if limitations.len() > 100 {
        let omitted = limitations.len() - 100;
        limitations.truncate(100);
        limitations.push(text::localized!(
            lang,
            "{omitted} additional coverage limitations omitted",
            "另有 {omitted} 条覆盖范围说明未显示"
        ));
    }
}

fn validate_roots(snapshot: &AnalysisSnapshot, roots: Option<&[u32]>) -> Result<(), RpcError> {
    if let Some(roots) = roots
        && (roots.len() > snapshot.source_roots().len()
            || roots.iter().any(|id| {
                !snapshot
                    .source_roots()
                    .iter()
                    .any(|root| root.id.get() == *id)
            }))
    {
        return Err(RpcError::new(
            INVALID_PARAMS,
            snapshot.ui_language().pick(
                "selected sources are no longer available; refresh the source selection",
                "所选来源已不可用，请刷新来源列表",
            ),
        ));
    }
    Ok(())
}

fn source_fragment(source: &str, range: TextRange) -> Option<&str> {
    source
        .get(range.start() as usize..range.end() as usize)
        .filter(|text| text.len() <= 8192)
}

fn page_entry_count(
    lang: text::UiLanguage,
    matches: usize,
    rendered: usize,
    limitations: &mut Vec<String>,
) -> Option<usize> {
    if matches > 100 {
        limitations.push(text::localized!(lang, "A result group has {matches} confirmed matches; showing 100. Narrow the query or source selection to inspect the remaining matches.", "一组结果有 {matches} 个确认匹配项，仅显示前 100 个。请缩小查询或来源范围以查看其余结果。"));
    }
    let count = matches.min(100);
    (rendered + count <= 200).then_some(count)
}

fn search_group(id: String, versions: Vec<Value>, match_count: usize) -> Value {
    let mut group = json!({"id":id,"matchCount":match_count});
    group["versions"] = Value::Array(versions);
    group
}

fn search_page(
    lang: text::UiLanguage,
    groups: Vec<(String, Vec<Value>)>,
    offset: usize,
    limitations: &mut Vec<String>,
) -> Result<Vec<Value>, RpcError> {
    render_groups(
        lang,
        groups
            .into_iter()
            .map(|(id, items)| (id, items.into_iter())),
        offset,
        limitations,
        Ok,
    )
}

/// Preserve the confirmed totals and per-page limits before resolving any
/// disk positions, titles or other data needed only for visible entries.
fn render_groups<T, I: ExactSizeIterator<Item = T>>(
    lang: text::UiLanguage,
    groups: impl ExactSizeIterator<Item = (String, I)>,
    offset: usize,
    limitations: &mut Vec<String>,
    mut render: impl FnMut(T) -> Result<Value, RpcError>,
) -> Result<Vec<Value>, RpcError> {
    if offset > groups.len() {
        return Err(RpcError::new(
            INVALID_PARAMS,
            "search offset exceeds the result count",
        ));
    }
    let mut page = Vec::new();
    let mut entries = 0;
    for (id, versions) in groups.skip(offset).take(PAGE_SIZE) {
        let match_count = versions.len();
        let Some(count) = page_entry_count(lang, match_count, entries, limitations) else {
            break;
        };
        let versions = versions
            .take(count)
            .map(&mut render)
            .collect::<Result<Vec<_>, _>>()?;
        entries += count;
        page.push(search_group(id, versions, match_count));
    }
    Ok(page)
}

impl SnapshotRequestContext {
    fn definition_search_location(
        &self,
        locations: &mut LocationRenderer<'_>,
        entry: &ide::search::EditorDefinition,
    ) -> Result<Value, RpcError> {
        let mut location = Self::search_location(locations, &entry.location)?;
        let source = entry
            .location
            .document
            .as_ref()
            .and_then(|id| self.snapshot.document(id))
            .map(|document| document.text())
            .or_else(|| {
                entry
                    .location
                    .file
                    .and_then(|id| self.snapshot.source_text(id))
            });
        if let Some(fragment) =
            source.and_then(|source| source_fragment(source, entry.location.range))
        {
            location["expectedText"] = json!(fragment);
        } else {
            location["expectedName"] = json!(entry.name);
        }
        Ok(location)
    }
}

fn line_anchor(source: &str, index: &LineIndex, line: u32) -> u32 {
    let start = index.offset(source, Position::new(line, 0)).unwrap_or(0) as usize;
    let end = index
        .offset(source, Position::new(line.saturating_add(1), 0))
        .map_or(source.len(), |offset| offset as usize);
    source
        .get(start..end)
        .unwrap_or("")
        .bytes()
        .filter(|byte| matches!(byte, 0x20..=0x7e))
        .fold(0x811c9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(16777619)
        })
}

#[cfg(test)]
mod tests;
