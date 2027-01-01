//! Bounded views over the indexed inventory. Paths select known logical entries;
//! no request can enumerate the filesystem or fetch source bytes.
use super::*;
use engine::{SourceFile, SourceFileId};

pub(crate) fn workspace_roots(snapshot: &AnalysisSnapshot) -> Vec<Value> {
    let masks = snapshot.index().directory_overrides();
    snapshot
        .source_roots()
        .iter()
        .map(|root| {
            let kind = match root.kind {
                SourceRootKind::Vanilla => "vanilla",
                SourceRootKind::Dependency => "dependency",
                SourceRootKind::Project => "project",
            };
            json!({
                "id": root.id.get(), "kind": kind, "name": root.name,
                "path": root.path, "order": root.order, "writable": root.writable,
                "source": if snapshot.is_cached_root(root.id) { "cache" } else { "live" },
                "replacePaths": masks.paths_for(root).collect::<Vec<_>>(),
            })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    view: View,
    root_id: Option<u32>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    filter: Filter,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    revision: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum View {
    Roots,
    Directory,
    Layers,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
enum Filter {
    #[default]
    All,
    Active,
    Overridden,
    ReadOnly,
}

struct Entry {
    id: SourceFileId,
    path: LogicalPath,
    active: bool,
    overlay: bool,
}

type Inventory = BTreeMap<u32, Vec<Entry>>;

impl SnapshotRequestContext {
    fn inventory(&self) -> Result<Arc<Inventory>, RpcError> {
        const KEY: &str = "workspace-files:directories";
        let revision = self.snapshot.revision();
        let cache = self.snapshot.query_cache();
        if let Some(data) = cache.get(revision, KEY) {
            return Ok(data);
        }
        // Opening a file replaces its disk candidate. In the tree the same physical
        // file still contributes through its active (possibly decoded) buffer.
        let overlays = self
            .snapshot
            .documents()
            .values()
            .filter(|doc| {
                doc.version().is_some() && self.snapshot.source_is_effective(Some(doc.id()), None)
            })
            .filter_map(|doc| self.snapshot.source_file_id_for_path(doc.path()?))
            .collect::<HashSet<_>>();
        let mut by_root = Inventory::new();
        for (file, active) in self.snapshot.source_files_with_activity() {
            self.ensure_active()?;
            let overlay = overlays.contains(&file.id);
            by_root.entry(file.root_id.get()).or_default().push(Entry {
                id: file.id,
                path: file.logical_path.clone(),
                active: active || overlay,
                overlay,
            });
        }
        for entries in by_root.values_mut() {
            self.ensure_active()?;
            entries.sort_unstable_by(|a, b| {
                a.path.as_str().cmp(b.path.as_str()).then(a.id.cmp(&b.id))
            });
        }
        let data = Arc::new(by_root);
        cache.insert(
            revision,
            engine::CacheDomain::Documents,
            KEY.into(),
            data.clone(),
        );
        Ok(data)
    }

    fn inventory_item(&self, entry: &Entry) -> Result<Value, RpcError> {
        let file: &SourceFile = &self.snapshot.source_files()[&entry.id];
        let roots = self.snapshot.source_roots();
        let masks = self.snapshot.index().directory_overrides();
        let masked_by = roots
            .iter()
            .find(|root| root.id == file.root_id)
            .and_then(|owner| masks.masking_directory(u64::from(owner.order), &entry.path))
            .and_then(|(order, prefix)| {
                roots
                    .iter()
                    .find(|root| u64::from(root.order) == order)
                    .map(|root| json!({"rootId": root.id.get(), "path": prefix}))
            });
        Ok(json!({
            "id": entry.id.get().to_string(), "rootId": file.root_id.get(),
            "logicalPath": entry.path.as_str(), "uri": disk_file_uri(&file.physical_path)?,
            "category": file.category_id, "active": entry.active, "overlay": entry.overlay,
            "maskedBy": masked_by,
        }))
    }

    pub(super) fn inventory_page(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let req: Request = typed_params(params, "workspace inventory")?;
        self.ensure_active()?;
        let revision = self.snapshot.revision();
        if req.offset > 0 && req.revision != Some(revision) {
            return Err(RpcError::new(-32801, "workspace changed during paging"));
        }
        let limit = req.limit.unwrap_or(200);
        if !(1..=500).contains(&limit)
            || req.query.len() > 1024
            || req.path.len() > 4096
            || (!req.path.is_empty()
                && !LogicalPath::parse(&req.path).is_ok_and(|p| p.as_str() == req.path))
        {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "invalid workspace file path, query or page size",
            ));
        }
        match req.view {
            View::Layers => self.file_layers(&req, limit),
            View::Directory => self.directory_page(&req, limit),
            View::Roots => {
                Ok(json!({"revision": revision, "roots": workspace_roots(&self.snapshot)}))
            }
        }
    }

    fn file_layers(&self, req: &Request, limit: usize) -> Result<Value, RpcError> {
        let revision = self.snapshot.revision();
        let mut roots = self.snapshot.source_roots().iter().collect::<Vec<_>>();
        roots.sort_by_key(|root| std::cmp::Reverse(root.order));
        if req.path.is_empty() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "a logical file path is required",
            ));
        }
        let data = self.inventory()?;
        let mut matches = Vec::new();
        for root in roots {
            self.ensure_active()?;
            if let Some(entries) = data.get(&root.id.get()) {
                let first = entries.partition_point(|e| e.path.as_str() < req.path.as_str());
                matches.extend(
                    entries[first..]
                        .iter()
                        .take_while(|e| e.path.as_str() == req.path),
                );
            }
        }
        let files = matches
            .iter()
            .skip(req.offset)
            .take(limit)
            .map(|entry| self.inventory_item(entry))
            .collect::<Result<Vec<_>, _>>()?;
        let end = req.offset.saturating_add(files.len());
        let scan = self.snapshot.scan_report();
        let rejected = self
            .snapshot
            .source_roots()
            .iter()
            .filter_map(|root| {
                let path = root.path.join(&req.path);
                let issue = scan
                    .issues
                    .iter()
                    .chain(&scan.excluded_entries)
                    .find(|issue| {
                        issue.kind != engine::WorkspaceScanIssueKind::EncodingRecovered
                            && path.starts_with(&issue.path)
                    })?;
                Some(json!({
                    "rootId": root.id.get(),
                    "reason": format!("{:?}", issue.kind),
                    "detail": issue.detail,
                }))
            })
            .collect::<Vec<_>>();
        let filters = self.snapshot.scan_filters();
        let excluded_by = if req
            .path
            .match_indices('/')
            .any(|(i, _)| filters.ignores_directory(&req.path[..i]))
        {
            Some("directory")
        } else if filters.ignores_file(&req.path) {
            Some("file")
        } else {
            None
        };
        Ok(json!({
            "revision": revision,
            "files": files,
            "rejected": rejected,
            "excludedBy": excluded_by,
            "allowed": self.snapshot.game_profile().allows_scan_file(&req.path),
            "total": matches.len(),
            "nextOffset": (end < matches.len()).then_some(end),
        }))
    }

    fn directory_page(&self, req: &Request, limit: usize) -> Result<Value, RpcError> {
        let revision = self.snapshot.revision();
        let root = self
            .snapshot
            .source_roots()
            .iter()
            .find(|root| Some(root.id.get()) == req.root_id)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "unknown source root"))?;
        let data = self.inventory()?;
        let entries = data.get(&root.id.get()).map_or(&[][..], Vec::as_slice);
        let prefix = if req.path.is_empty() {
            String::new()
        } else {
            format!("{}/", req.path)
        };
        let first = entries.partition_point(|e| e.path.as_str() < prefix.as_str());
        let query = req.query.trim().to_lowercase();
        let mut folders = BTreeMap::<&str, usize>::new();
        let mut files = Vec::new();
        for entry in &entries[first..] {
            self.ensure_active()?;
            let Some(relative) = entry.path.as_str().strip_prefix(&prefix) else {
                break;
            };
            let include = match req.filter {
                Filter::All => true,
                Filter::Active => entry.active,
                Filter::Overridden => !entry.active,
                Filter::ReadOnly => !root.writable,
            };
            if !include
                || (!query.is_empty() && !entry.path.as_str().to_lowercase().contains(&query))
            {
                continue;
            }
            if let Some((directory, _)) = relative.split_once('/') {
                *folders.entry(directory).or_default() += 1;
            } else {
                files.push(entry);
            }
        }
        let total = folders.len() + files.len();
        let file_offset = req.offset.saturating_sub(folders.len());
        let directories = folders
            .into_iter()
            .skip(req.offset)
            .take(limit)
            .map(|(name, count)| json!({"path":format!("{prefix}{name}"), "count":count}))
            .collect::<Vec<_>>();
        let files = files
            .into_iter()
            .skip(file_offset)
            .take(limit - directories.len())
            .map(|entry| self.inventory_item(entry))
            .collect::<Result<Vec<_>, _>>()?;
        let end = req.offset.saturating_add(directories.len() + files.len());
        Ok(json!({
            "revision": revision,
            "directories": directories,
            "files": files,
            "total": total,
            "nextOffset": (end < total).then_some(end),
        }))
    }
}
