//! Stage, commit and close document overlays.

use super::AnalysisHost;
use index::{DocumentSnapshot, PreparedDocument, staged_overlay_document};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use text::AbsPath;
use vfs::scan::read_source_file;
use vfs::{
    DocumentError, DocumentId, DocumentSource, SourceFileId, TextChange, WorkspaceScanReport,
};

impl AnalysisHost {
    /// Opens a document overlay with a complete initial text.
    pub fn open_document(
        &mut self,
        id: DocumentId,
        version: i64,
        text: String,
        path: Option<AbsPath>,
    ) -> Result<(), DocumentError> {
        if self
            .documents
            .get(&id)
            .is_some_and(|document| document.source == DocumentSource::Overlay)
        {
            return Err(DocumentError::AlreadyOpen(id));
        }
        let prepared = self.prepare_overlay(id, version, text, path);
        let document = &prepared.document;
        let hides_templates = self.hides_templates(document);
        let affected = self.overlay_visibility_readers(document);
        let overlay_file = document
            .path
            .as_ref()
            .and_then(|path| self.source_file_paths.get(path).copied());
        let descriptor = self.is_descriptor(document.path());
        let declares_dynamic_definitions =
            self.install_overlay(prepared, affected) || hides_templates;
        // The overlay now owns this file's live text; scan-derived previews
        // must stop serving until the document closes.
        if let Some(file_id) = overlay_file {
            self.refresh_serving_previews_for_file(file_id);
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    // Synchronous requests prepare the same no-workspace base as workers,
    // without publishing an intermediate version or expiring caches twice.
    fn prepare_overlay(
        &self,
        id: DocumentId,
        version: i64,
        text: String,
        path: Option<AbsPath>,
    ) -> PreparedDocument {
        let document = staged_overlay_document(id, version, text, path);
        self.snapshot()
            .prepare_overlay_candidate(&document, || false)
            .expect("uncancelled overlay preparation")
    }

    fn install_overlay(
        &mut self,
        prepared: PreparedDocument,
        mut affected: BTreeSet<DocumentId>,
    ) -> bool {
        let id = prepared.document.id.clone();
        let declares = self.document_declares_dynamic_definitions(&prepared.document);
        affected.insert(id.clone());
        if prepared.has_base_hir(&self.ir, &self.rules, &self.profile, &self.roots) {
            Arc::make_mut(&mut self.prepared_bases).insert(id.clone(), prepared.clone());
        }
        Arc::make_mut(&mut self.documents).insert(id, prepared.document);
        if !self.ir.files.is_empty() {
            self.relower_affected_overlays(affected);
        }
        declares
    }

    /// Stages the latest overlay text without parsing it.
    ///
    /// A worker can call [`crate::AnalysisSnapshot::prepare_document`] on the resulting snapshot and
    /// return the candidate to [`Self::commit_prepared_document`].
    pub fn stage_open_document(
        &mut self,
        id: DocumentId,
        version: i64,
        text: String,
        path: Option<AbsPath>,
    ) -> Result<(), DocumentError> {
        if self
            .documents
            .get(&id)
            .is_some_and(|document| document.source == DocumentSource::Overlay)
        {
            return Err(DocumentError::AlreadyOpen(id));
        }
        let document = staged_overlay_document(id.clone(), version, text, path);
        let hides_templates = self.hides_templates(&document);
        let descriptor = self.is_descriptor(document.path());
        let affected = self.overlay_visibility_readers(&document);
        Arc::make_mut(&mut self.documents).insert(id, document);
        // The unparsed overlay already hides the disk file. Its own readers
        // join the replay when the prepared HIR commits.
        self.relower_affected_overlays(affected);
        // Staging swaps in an unparsed overlay snapshot: only document state
        // changes, so index-derived cache entries must survive. A full advance
        // here would wipe the index domain on every document open and starve
        // workspace-wide passes still reading the previous revision.
        self.advance_document_revision(descriptor);
        if hides_templates {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    /// Stages a complete newer overlay text without parsing it.
    pub fn stage_document_text(
        &mut self,
        id: &DocumentId,
        version: i64,
        text: String,
    ) -> Result<(), DocumentError> {
        let Some(current) = self.documents.get(id) else {
            return Err(DocumentError::NotOpen(id.clone()));
        };
        if current.source != DocumentSource::Overlay {
            return Err(DocumentError::NotOpen(id.clone()));
        }
        let current_version = current.version.unwrap_or(version);
        if version <= current_version {
            return Err(DocumentError::StaleVersion {
                document: id.clone(),
                current: current_version,
                received: version,
            });
        }
        // Staging removes the outgoing HIR while keeping its index file
        // hidden. Further edits to already-staged text change no facts until
        // a prepared HIR commits, so other overlays need no repeated replay.
        let declares_dynamic_definitions = self.document_declares_dynamic_definitions(current);
        let outgoing = current
            .hir_handle()
            .filter(|_| self.document_contributes_symbol_facts(current));
        let document = staged_overlay_document(id.clone(), version, text, current.path.clone());
        let descriptor = self.is_descriptor(document.path());
        Arc::make_mut(&mut self.documents).insert(id.clone(), document);
        if let Some(outgoing) = outgoing {
            // The staged document has no HIR to refresh. Its old definitions
            // still invalidate other readers, but its former queries cannot
            // make it a reader of its own removal.
            let affected = index::affected_overlay_fact_readers(&self.documents, &[&outgoing]);
            self.relower_affected_overlays(affected);
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    /// Commits a worker-prepared document only while its exact staged text/version is current.
    pub fn commit_prepared_document(&mut self, prepared: PreparedDocument) -> bool {
        let id = prepared.document.id.clone();
        let Some(current) = self.documents.get(&id) else {
            return false;
        };
        let matches_current = current.source == DocumentSource::Overlay
            && current.version == prepared.document.version
            && current.text == prepared.document.text
            && current.path == prepared.document.path;
        if !matches_current {
            return false;
        }
        // Definition-derived query results depend on the dynamic-definition set,
        // so a commit that declares one must invalidate them even though plain
        // document entries advance with the revision below.
        let affected = index::affected_overlay_fact_readers(
            &self.documents,
            &prepared.document.hir().into_iter().collect::<Vec<_>>(),
        );
        let declares_dynamic_definitions = self.install_overlay(prepared, affected);
        // Only the overlay document map changes here, so index-derived cache
        // entries stay valid; a full advance would wipe them on every
        // keystroke's parse commit and defeat the index cache domain.
        self.advance_document_revision(false);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        true
    }

    /// Applies all changes from one `didChange` notification atomically.
    pub fn apply_document_changes(
        &mut self,
        id: &DocumentId,
        version: i64,
        changes: &[TextChange],
    ) -> Result<(), DocumentError> {
        let Some(current) = self.documents.get(id) else {
            return Err(DocumentError::NotOpen(id.clone()));
        };
        if current.source != DocumentSource::Overlay {
            return Err(DocumentError::NotOpen(id.clone()));
        }
        let current_version = current.version.unwrap_or(version);
        if version <= current_version {
            return Err(DocumentError::StaleVersion {
                document: id.clone(),
                current: current_version,
                received: version,
            });
        }

        let mut text = current.text().to_owned();
        for change in changes {
            if let Some(range) = change.range {
                let start = usize::try_from(range.start()).ok();
                let end = usize::try_from(range.end()).ok();
                let valid = start
                    .zip(end)
                    .is_some_and(|(start, end)| start <= end && text.get(start..end).is_some());
                if !valid {
                    return Err(DocumentError::InvalidRange {
                        document: id.clone(),
                        range,
                    });
                }
                if let (Some(start), Some(end)) = (start, end) {
                    text.replace_range(start..end, &change.text);
                }
            } else {
                text = change.text.clone();
            }
        }

        let path = current.path.clone();
        let previous_declared = self.document_declares_dynamic_definitions(current);
        let prepared = self.prepare_overlay(id.clone(), version, text, path);
        // The outgoing definitions disappear in the same atomic change
        // that installs the incoming ones. Both can have transitive readers.
        let changed = current
            .hir()
            .into_iter()
            .chain(prepared.document.hir())
            .collect::<Vec<_>>();
        let affected = index::affected_overlay_fact_readers(&self.documents, &changed);
        let descriptor = self.is_descriptor(prepared.document.path());
        let declares_dynamic_definitions =
            self.install_overlay(prepared, affected) || previous_declared;
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(())
    }

    // Disk candidates can be reopened on demand. Bound their combined source
    // size as well as count, always keeping the document just requested.
    fn cache_disk_document(&mut self, document: DocumentSnapshot) {
        const MAX_DOCUMENTS: usize = 8;
        const MAX_BYTES: usize = 1024 * 1024;
        let mut remaining = MAX_DOCUMENTS - 1;
        let mut bytes = MAX_BYTES.saturating_sub(document.text.len());
        let documents = Arc::make_mut(&mut self.documents);
        documents.remove(&document.id);
        documents.retain(|_, doc| {
            if doc.source == DocumentSource::Overlay {
                return true;
            }
            if remaining == 0 || doc.text.len() > bytes {
                return false;
            }
            remaining -= 1;
            bytes -= doc.text.len();
            true
        });
        documents.insert(document.id.clone(), document);
    }

    /// A disk candidate may have been read before a watcher commit, or
    /// between two writes that left the indexed text unchanged. Only retain
    /// candidates that still agree with the refreshed source. Cache-only
    /// roots have no resident text and are not part of a project scan.
    pub(super) fn discard_stale_disk_documents(
        &mut self,
        previous_paths: &HashMap<AbsPath, SourceFileId>,
        refreshed: impl Fn(&AbsPath) -> bool,
    ) -> bool {
        let mut stale = Vec::new();
        for (id, document) in self.documents.iter() {
            if document.source != DocumentSource::Disk {
                continue;
            }
            let Some(path) = document.path.as_ref().filter(|path| refreshed(path)) else {
                continue;
            };
            let changed = match self.source_file_paths.get(path) {
                None => previous_paths.contains_key(path),
                Some(file) => self
                    .file_states
                    .get(file)
                    .is_some_and(|state| state.source() != document.text()),
            };
            if changed {
                stale.push(id.clone());
            }
        }
        if stale.is_empty() {
            return false;
        }
        let documents = Arc::make_mut(&mut self.documents);
        for id in stale {
            documents.remove(&id);
        }
        true
    }

    fn masked_fact_shards(
        &self,
        document: &DocumentSnapshot,
    ) -> impl Iterator<Item = &index::FileIndexShard> {
        super::masked_fact_files(document, &self.source_file_paths, &self.roots, &self.index)
            .filter_map(|file| self.index.shard(file))
    }
    fn overlay_visibility_readers(&self, document: &DocumentSnapshot) -> BTreeSet<DocumentId> {
        let shards = self.masked_fact_shards(document);
        index::affected_overlay_readers_with_shards(
            &self.documents,
            &document.hir().into_iter().collect::<Vec<_>>(),
            shards,
        )
    }

    /// Closes an overlay and restores its current disk candidate when available.
    pub fn close_document(&mut self, id: &DocumentId) -> Result<(), DocumentError> {
        self.close_overlay(id, false).map(|_| ())
    }

    /// Close an editor overlay and rely on the index until a request calls
    /// [`Self::open_disk_document`]. Returns the restored file ID if scanned.
    /// Unindexed files still need an eager candidate since they cannot be
    /// opened through the index later.
    pub fn close_document_with_lazy_restore(
        &mut self,
        id: &DocumentId,
    ) -> Result<Option<SourceFileId>, DocumentError> {
        self.close_overlay(id, true)
    }

    fn close_overlay(
        &mut self,
        id: &DocumentId,
        lazy_restore: bool,
    ) -> Result<Option<SourceFileId>, DocumentError> {
        Arc::make_mut(&mut self.prepared_bases).remove(id);
        let Some(current) = self.documents.get(id) else {
            return Err(DocumentError::NotOpen(id.clone()));
        };
        if current.source != DocumentSource::Overlay {
            return Err(DocumentError::NotOpen(id.clone()));
        }
        let descriptor = self.is_descriptor(current.path());
        let path = current.path.clone();
        // Closing a declaring overlay changes the dynamic-definition set just
        // like editing one; the restored index candidate counts too (an edit
        // that removed every definition must still invalidate).
        let mut declares_dynamic_definitions =
            self.document_declares_dynamic_definitions(current) || self.hides_templates(current);
        let affected = self.overlay_visibility_readers(current);
        let overlay_file = current
            .path
            .as_ref()
            .and_then(|path| self.source_file_paths.get(path).copied());
        Arc::make_mut(&mut self.documents).remove(id);
        self.snapshot().overlay_symbol_memo().clear();
        if let Some(path) = path
            && (!lazy_restore || overlay_file.is_none())
        {
            let mut report = WorkspaceScanReport::default();
            if let Some(text) = read_source_file(
                &path,
                self.scan_limits,
                &mut report,
                self.profile.source_encoding,
            ) {
                let document = self.disk_document_snapshot(id.clone(), text, path);
                declares_dynamic_definitions |=
                    self.document_declares_dynamic_definitions(&document);
                self.cache_disk_document(document);
            }
        }
        self.relower_affected_overlays(affected);
        // With the overlay gone the scan-derived previews for this file may
        // serve again (unless another overlay still owns the path).
        if let Some(file_id) = overlay_file {
            self.refresh_serving_previews_for_file(file_id);
        }
        self.advance_document_revision(descriptor);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        Ok(overlay_file)
    }

    /// Opens a disk-backed document on demand for a request that addresses a
    /// scanned file no editor ever opened (external clients passes bare paths,
    /// and the editor's decoded views open the `pdcloc://` twin instead of the
    /// `file://` URI). The entry mirrors what [`Self::close_document`] leaves
    /// behind, so a later `didOpen` of the same URI still succeeds. Returns
    /// `false` when the document is already open, the path was never scanned,
    /// or the file no longer reads.
    pub fn open_disk_document(&mut self, id: DocumentId, path: AbsPath) -> bool {
        if self.documents.contains_key(&id) || !self.source_file_paths.contains_key(&path) {
            return false;
        }
        let mut report = WorkspaceScanReport::default();
        let Some(text) = read_source_file(
            &path,
            self.scan_limits,
            &mut report,
            self.profile.source_encoding,
        ) else {
            return false;
        };
        let document = self.disk_document_snapshot(id.clone(), text, path);
        let declares_dynamic_definitions = self.document_declares_dynamic_definitions(&document);
        self.cache_disk_document(document);
        self.advance_document_revision(false);
        if declares_dynamic_definitions {
            self.query_cache.advance_definitions(self.revision);
        }
        true
    }

    /// Physical ownership and logical replacement both change before the
    /// overlay has an HIR. A new project file can already hide a dependency,
    /// even if it has no backing file and its own text is empty.
    fn hides_templates(&self, document: &DocumentSnapshot) -> bool {
        let Some(path) = document.path.as_ref() else {
            return false;
        };
        if self
            .masked_fact_shards(document)
            .any(|shard| self.shard_declares_templates(shard))
        {
            return true;
        }
        let logical = index::logical_path_for_document(
            &self.rules,
            &self.roots,
            document.id(),
            document.path(),
        );
        // Another editor URI may own the physical path, or a lower layer
        // may be supplied solely by a live buffer.
        self.documents.values().any(|other| {
            other.source == DocumentSource::Overlay
                && other.id() != document.id()
                && (other.path.as_ref() == Some(path)
                    || logical.as_ref().is_some_and(|name| {
                        other.hir().and_then(hir::HirFile::logical_path) == Some(name)
                    }))
                && self.document_declares_dynamic_definitions(other)
        })
    }

    /// True when the document's HIR declares a definition of a
    /// dynamic-definition kind (scripted triggers, effects, ...).
    ///
    /// Commits and closes of such documents move the definitions cache domain;
    /// documents that only call scripted definitions leave it untouched, so
    /// workspace-scale dynamic reports survive ordinary edits. An unparsed
    /// staged document reports false — the caller decides how to treat the
    /// document it is replacing.
    fn document_declares_dynamic_definitions(&self, document: &DocumentSnapshot) -> bool {
        document.hir().is_some_and(|hir| {
            // Consecutive declarations in one file typically have the
            // same kind. Its template traits are a property of the rules.
            hir.definitions()
                .chunk_by(|a, b| a.kind == b.kind)
                .any(|group| self.is_template_kind(&group[0].kind))
        })
    }

    /// Captures an immutable query view.
    #[must_use]
    /// Evicts the retained CST/HIR frontends of source files, keeping source
    /// text, index shards, and cached positions.
    ///
    /// `keep` guards files that must stay warm (for example files backing open
    /// editor overlays are fine to evict, so callers usually keep nothing).
    /// The workspace revision is unchanged: shards and index answers are
    /// identical, so snapshot query caches remain valid. Returns the number of
    /// files whose frontends were dropped.
    pub fn evict_source_frontends(&mut self, keep: &dyn Fn(SourceFileId) -> bool) -> usize {
        let mut evicted = Vec::new();
        for (id, state) in self.file_states.iter() {
            if keep(*id) {
                continue;
            }
            if let Some(evicted_state) = state.evict_frontend() {
                evicted.push((*id, Arc::new(evicted_state)));
            }
        }
        if evicted.is_empty() {
            return 0;
        }
        let evicted_count = evicted.len();
        let mut file_states = BTreeMap::clone(&self.file_states);
        for (id, state) in evicted {
            file_states.insert(id, state);
        }
        self.file_states = Arc::new(file_states);
        evicted_count
    }
}
