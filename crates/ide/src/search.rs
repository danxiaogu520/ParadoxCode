//! Snapshot-bound editor search. External-client query contracts remain separate.

mod catalog;
mod content;
mod definitions;
mod matching;
mod order;
mod page;
mod values;

use order::{localisation_group_order, sort_entries};
pub use page::{EditorLocalisationGroup, EditorLocalisationPage};

pub use matching::{
    LocalisationQuery, editor_known_localisation_languages, editor_localisation_languages,
    editor_localisation_match_location, localisation_matches,
};

pub use catalog::{EditorRule, editor_rule_search};
pub use content::{
    EditorTextBuffer, EditorTextHit, EditorTextMatch, EditorTextMatches, EditorTextQuery,
    EditorTextResults, EditorTextSource, editor_text_matches, editor_text_search,
    editor_text_search_query,
};
pub use definitions::{
    EditorDefinition, EditorDefinitionGroup, EditorDefinitionGroups, EditorDefinitionVersion,
    EditorNameQuery, EditorVersionIndex, editor_definition_kinds, editor_definitions,
    editor_name_score,
};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use engine::{AnalysisSnapshot, DocumentSource, SourceRootId};
use parser::{CstKind, FileFormat};

use crate::resolution::twin_suppressed_overlays;
use crate::support::{
    ParsedContent, ParsedInput, input_for_document, syntax_input_for_source_file,
};
use crate::{CancellationToken, Cancelled, Location};

const LOCALISATION_BYTES: usize = 256 * 1024 * 1024;
const LOCALISATION_REUSE_KEY: &str = "editor-localisation-file-reuse";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum LocalisationInput {
    Disk(vfs::SourceFileId),
    Overlay(vfs::DocumentId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LocalisationDiskStamp {
    bytes: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
impl LocalisationDiskStamp {
    fn read(path: &std::path::Path) -> Option<Self> {
        let archive = vfs::scan::split_archive_path(path);
        let path = archive.as_ref().map_or(path, |(path, _)| path.as_path());
        std::fs::metadata(path)
            .ok()
            .map(|metadata| Self::from_metadata(&metadata))
    }
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            bytes: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        }
    }
}

#[derive(Debug)]
struct LocalisationValue {
    key_range: text::TextRange,
    value_range: text::TextRange,
    readable_range: text::TextRange,
    folded_key: Option<Box<str>>,
    readable: Option<Box<str>>,
    case: values::ValueCase,
    language: Arc<str>,
    full_value_available: bool,
}
#[derive(Debug)]
struct LocalisationFile {
    source: Arc<str>,
    descriptor: Option<vfs::SourceFile>,
    disk_backed: bool,
    disk_stamp: Option<LocalisationDiskStamp>,
    document: Option<vfs::DocumentId>,
    physical: Option<text::AbsPath>,
    file: Option<vfs::SourceFileId>,
    path: Option<text::LogicalPath>,
    root: Option<SourceRootId>,
    version: Option<i64>,
    values: Vec<LocalisationValue>,
    limitations: Vec<String>,
    retained_bytes: usize,
    budget_reached: bool,
}

/// One version shares its file's source and parsed values, without copying plain strings.
#[derive(Clone, Debug)]
pub struct EditorLocalisationEntry {
    data: Arc<LocalisationFile>,
    // A generation is bounded to 256 MiB of records and text. A u32 slot
    // leaves room for the prefix without making each entry larger on 64-bit.
    index: u32,
    prefix: u64,
    pub active: bool,
}
impl EditorLocalisationEntry {
    fn record(&self) -> &LocalisationValue {
        &self.data.values[self.index as usize]
    }
    pub fn key(&self) -> &str {
        self.data.slice(self.record().key_range)
    }
    pub fn normalised_key(&self) -> &str {
        self.record()
            .folded_key
            .as_deref()
            .unwrap_or_else(|| self.key())
    }
    pub fn language(&self) -> &str {
        &self.record().language
    }
    pub fn value(&self) -> &str {
        self.record()
            .readable
            .as_deref()
            .unwrap_or_else(|| self.data.slice(self.record().readable_range))
    }
    pub fn full_value_available(&self) -> bool {
        self.record().full_value_available
    }
    pub fn source(&self) -> &Arc<str> {
        &self.data.source
    }
    pub fn root(&self) -> Option<SourceRootId> {
        self.data.root
    }
    pub fn version(&self) -> Option<i64> {
        self.data.version
    }
    pub fn document(&self) -> Option<&vfs::DocumentId> {
        self.data.document.as_ref()
    }
    pub fn file(&self) -> Option<vfs::SourceFileId> {
        self.data.file
    }
    pub fn path(&self) -> Option<&text::LogicalPath> {
        self.data.path.as_ref()
    }
    pub fn key_range(&self) -> text::TextRange {
        self.record().key_range
    }
    pub fn value_range(&self) -> text::TextRange {
        self.record().value_range
    }
    pub fn location(&self) -> Location {
        Location {
            document: self.data.document.clone(),
            file: self.data.file,
            path: self.data.path.clone(),
            range: self.key_range(),
        }
    }
}
impl LocalisationFile {
    fn slice(&self, range: text::TextRange) -> &str {
        self.source
            .get(range.start() as usize..range.end() as usize)
            .unwrap_or("")
    }
}

#[derive(Debug)]
struct LocalisationMemo {
    corpus: Arc<EditorLocalisations>,
    catalog: Arc<BTreeMap<vfs::SourceFileId, vfs::SourceFile>>,
    epoch: u64,
}

/// Complete values retain transformed text only; plain keys and values borrow their file source.
#[derive(Debug, Default)]
pub struct EditorLocalisations {
    pub entries: Vec<EditorLocalisationEntry>,
    key_search: std::sync::OnceLock<Option<page::KeySearch>>,
    value_order: std::sync::OnceLock<Box<[u32]>>,
    pub generation: u64,
    pub limitations: Vec<String>,
    files: BTreeMap<LocalisationInput, Arc<LocalisationFile>>,
    roots: Vec<engine::SourceRoot>,
    policy: String,
    scan_notes: Vec<String>,
    effective: Vec<bool>,
    languages: Vec<String>,
    retained_bytes: usize,
    budget_reached: bool,
}

impl EditorLocalisations {
    /// Locate a version without building a parallel index. Values within a
    /// file are in source order, while the result list groups key spellings.
    pub fn entry_at(
        &self,
        root: u32,
        path: &str,
        start: u32,
        language: &str,
        name: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<Option<&EditorLocalisationEntry>, Cancelled> {
        let mut first = self.entries.len();
        for file in self.files.values() {
            cancellation.checkpoint()?;
            if file.root.map_or(0, |id| id.get()) != root
                || file.path.as_ref().map_or("", text::LogicalPath::as_str) != path
            {
                continue;
            }
            let Ok(slot) = file
                .values
                .binary_search_by_key(&start, |v| v.key_range.start())
            else {
                continue;
            };
            let value = &file.values[slot];
            let key = file.slice(value.key_range);
            if value.language.as_ref() != language || name.is_some_and(|name| name != key) {
                continue;
            }
            // Pathless overlays may share an address. Preserve the first
            // match in display order, including overridden versions.
            let folded = value.folded_key.as_deref().unwrap_or(key);
            let group = (folded, language, key);
            let index = self.entries[..first].partition_point(|entry| {
                (entry.normalised_key(), entry.language(), entry.key()) < group
            });
            for (offset, entry) in self.entries[index..first].iter().enumerate() {
                cancellation.checkpoint()?;
                if (entry.normalised_key(), entry.language(), entry.key()) != group {
                    break;
                }
                if std::ptr::eq(entry.record(), value) {
                    first = index + offset;
                    break;
                }
            }
        }
        Ok(self.entries.get(first))
    }
}

pub fn editor_localisations(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<Arc<EditorLocalisations>, Cancelled> {
    editor_localisations_with_epoch(snapshot, 0, cancellation)
}

/// Validates file inputs before sharing unchanged data across document revisions and watch epochs.
pub fn editor_localisations_with_epoch(
    snapshot: &AnalysisSnapshot,
    epoch: u64,
    cancellation: &CancellationToken,
) -> Result<Arc<EditorLocalisations>, Cancelled> {
    cancellation.checkpoint()?;
    let cache_key = format!("editor-localisations:{}:{epoch}", snapshot.revision());
    if let Some(data) = snapshot.query_cache().get(snapshot.revision(), &cache_key) {
        return Ok(data);
    }
    let policy = format!(
        "{}:{:?}:{:?}",
        snapshot.ir_fingerprint(),
        snapshot.scan_limits(),
        snapshot.game_profile().source_encoding
    );
    let previous = snapshot
        .query_cache()
        .get::<LocalisationMemo>(snapshot.revision(), LOCALISATION_REUSE_KEY)
        .filter(|memo| memo.corpus.policy == policy);
    let catalog = snapshot.source_files_handle();
    let same_catalog = previous
        .as_ref()
        .is_some_and(|old| Arc::ptr_eq(&old.catalog, &catalog));
    let same_epoch = previous.as_ref().is_some_and(|old| old.epoch == epoch);
    let same_roots = previous
        .as_ref()
        .is_some_and(|old| old.corpus.roots == snapshot.source_roots());
    let mut data = EditorLocalisations {
        policy,
        roots: snapshot.source_roots().to_vec(),
        ..Default::default()
    };
    let hidden = crate::support::overlay_file_ids(snapshot);
    let candidates = snapshot
        .source_files()
        .values()
        .filter(|file| {
            !hidden.contains(&file.id)
                && snapshot
                    .rules()
                    .classify(&file.logical_path)
                    .is_some_and(|category| category.parser == rules::ParserKind::Localisation)
        })
        .collect::<Vec<_>>();
    let workers = if previous.is_none() {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(snapshot.scan_limits().max_workers.clamp(1, 4))
    } else {
        1
    };
    // Amortise thread creation over a handful of files. Read contiguous
    // chunks so joining in worker order preserves the exact discovery order.
    for batch in candidates.chunks(workers * 8) {
        cancellation.checkpoint()?;
        if data.budget_reached {
            break;
        }
        let remaining = LOCALISATION_BYTES.saturating_sub(data.retained_bytes);
        if workers > 1 && batch.len() > 1 && remaining >= 1024 * 1024 {
            let width = batch.len().div_ceil(workers);
            let allowance = remaining / batch.len().div_ceil(width);
            let parts = std::thread::scope(|scope| {
                let jobs = batch
                    .chunks(width)
                    .map(|chunk| {
                        scope.spawn(move || {
                            let mut parts = Vec::with_capacity(chunk.len());
                            let mut left = allowance;
                            for file in chunk {
                                cancellation.checkpoint()?;
                                let part =
                                    load_localisation_file(snapshot, file, left, cancellation)?;
                                if part.budget_reached || part.retained_bytes > left {
                                    return Ok(None);
                                }
                                left -= part.retained_bytes;
                                parts.push(part);
                            }
                            Ok(Some(parts))
                        })
                    })
                    .collect::<Vec<_>>();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    })
                    .collect::<Result<Option<Vec<_>>, Cancelled>>()
            })?;
            // Retry the whole batch serially if any chunk needs more than
            // its share. Only the corpus limit can truncate a source file.
            if let Some(parts) = parts {
                for (file, part) in batch.iter().zip(parts.into_iter().flatten()) {
                    cancellation.checkpoint()?;
                    retain_localisation_file(
                        snapshot.ui_language(),
                        &mut data,
                        LocalisationInput::Disk(file.id),
                        part,
                    );
                }
                continue;
            }
        }
        for file in batch {
            cancellation.checkpoint()?;
            if data.budget_reached {
                break;
            }
            let key = LocalisationInput::Disk(file.id);
            let old = previous.as_ref().and_then(|old| old.corpus.files.get(&key));
            let reusable = old.filter(|old| {
                if old.budget_reached || old.descriptor.as_ref() != Some(file) {
                    return false;
                }
                if let Some(state) = snapshot.file_state(file.id) {
                    return !old.disk_backed && Arc::ptr_eq(&state.source_handle(), &old.source);
                }
                if !old.disk_backed {
                    return false;
                }
                if same_catalog && same_epoch {
                    return true;
                }
                let stamp = LocalisationDiskStamp::read(&file.physical_path);
                if stamp != old.disk_stamp || (stamp.is_none() && !old.source.is_empty()) {
                    return false;
                }
                // Unix change time/inode detect writes or replacement even if mtime is restored.
                #[cfg(unix)]
                {
                    true
                }
                #[cfg(not(unix))]
                {
                    if same_epoch {
                        return true;
                    }
                    let mut report = vfs::WorkspaceScanReport::default();
                    vfs::scan::read_source_file(
                        &file.physical_path,
                        snapshot.scan_limits(),
                        &mut report,
                        snapshot.game_profile().source_encoding,
                    )
                    .is_some_and(|source| source == old.source.as_ref())
                }
            });
            let part = if let Some(old) = reusable {
                Arc::clone(old)
            } else {
                load_localisation_file(
                    snapshot,
                    file,
                    LOCALISATION_BYTES.saturating_sub(data.retained_bytes),
                    cancellation,
                )?
            };
            retain_localisation_file(snapshot.ui_language(), &mut data, key, part);
        }
    }
    let suppressed = twin_suppressed_overlays(snapshot);
    for document in snapshot.documents().values() {
        cancellation.checkpoint()?;
        if data.budget_reached {
            break;
        }
        if document.source() != DocumentSource::Overlay
            || suppressed.contains(document.id())
            || document
                .parsed()
                .is_none_or(|parsed| parsed.format() != FileFormat::Localisation)
        {
            continue;
        }
        let key = LocalisationInput::Overlay(document.id().clone());
        let old = previous
            .as_ref()
            .and_then(|old| old.corpus.files.get(&key))
            .filter(|old| {
                same_roots
                    && !old.budget_reached
                    && old.version == document.version()
                    && old.physical.as_deref() == document.path()
                    && Arc::ptr_eq(&old.source, &document.text_handle())
            });
        let part = if let Some(old) = old {
            Arc::clone(old)
        } else {
            let Some(input) = input_for_document(snapshot, document.id()) else {
                continue;
            };
            Arc::new(collect_localisations(
                snapshot,
                &input,
                LOCALISATION_BYTES.saturating_sub(data.retained_bytes),
                cancellation,
            )?)
        };
        retain_localisation_file(snapshot.ui_language(), &mut data, key, part);
    }
    data.scan_notes = snapshot
        .scan_report()
        .issues
        .iter()
        .filter(|issue| issue.kind == vfs::WorkspaceScanIssueKind::EncodingRecovered)
        .map(|issue| format!("{}: {}", issue.path.display(), issue.detail))
        .collect();
    if snapshot.scan_report().skipped_entries > 0 {
        data.scan_notes.push(text::localized!(
            snapshot.ui_language(),
            "workspace scan skipped {} entries; some sources may be missing",
            "工作区扫描跳过了 {} 个条目，可能缺少部分来源",
            snapshot.scan_report().skipped_entries
        ));
    }
    data.limitations.extend(data.scan_notes.iter().cloned());
    data.effective = data
        .files
        .values()
        .map(|part| snapshot.source_is_effective(part.document.as_ref(), part.file))
        .collect();
    if let Some(previous) = previous.as_ref().filter(|old| {
        same_roots
            && old.corpus.scan_notes == data.scan_notes
            && old.corpus.effective == data.effective
            && old.corpus.files.len() == data.files.len()
            && old.corpus.files.iter().all(|(key, file)| {
                data.files
                    .get(key)
                    .is_some_and(|current| Arc::ptr_eq(file, current))
            })
            && old.corpus.limitations == data.limitations
    }) {
        cancellation.checkpoint()?;
        let result = Arc::clone(&previous.corpus);
        snapshot.query_cache().insert(
            snapshot.revision(),
            engine::CacheDomain::SearchLocalisations,
            cache_key,
            Arc::clone(&result),
        );
        snapshot.query_cache().insert(
            snapshot.revision(),
            engine::CacheDomain::SearchLocalisationReuse,
            LOCALISATION_REUSE_KEY.into(),
            Arc::new(LocalisationMemo {
                corpus: Arc::clone(&result),
                catalog,
                epoch,
            }),
        );
        return Ok(result);
    }
    let membership = data
        .files
        .values()
        .enumerate()
        .map(|(index, part)| {
            (
                Arc::as_ptr(part) as usize,
                (data.effective[index], localisation_priority(snapshot, part)),
            )
        })
        .collect::<rustc_hash::FxHashMap<_, _>>();
    let retained = previous
        .as_ref()
        .map(|memo| {
            memo.corpus
                .entries
                .iter()
                .filter(|entry| membership.contains_key(&(Arc::as_ptr(&entry.data) as usize)))
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let old_files = previous
        .as_ref()
        .map(|memo| {
            memo.corpus
                .files
                .values()
                .map(|part| Arc::as_ptr(part) as usize)
                .collect::<rustc_hash::FxHashSet<_>>()
        })
        .unwrap_or_default();
    let mut changed = Vec::with_capacity(if previous.is_none() {
        data.files.values().map(|part| part.values.len()).sum()
    } else {
        0
    });
    let mut languages = BTreeSet::new();
    for part in data.files.values() {
        cancellation.checkpoint()?;
        let existing = old_files.contains(&(Arc::as_ptr(part) as usize));
        let mut last_language = None;
        for (index, value) in part.values.iter().enumerate() {
            if last_language.is_none_or(|old| !Arc::ptr_eq(old, &value.language)) {
                last_language = Some(&value.language);
                if !value.language.is_empty() {
                    languages.insert(value.language.as_ref());
                }
            }
            if !existing {
                let key = value
                    .folded_key
                    .as_deref()
                    .unwrap_or_else(|| part.slice(value.key_range));
                let mut prefix = [0; 8];
                let count = prefix.len().min(key.len());
                prefix[..count].copy_from_slice(&key.as_bytes()[..count]);
                changed.push(EditorLocalisationEntry {
                    data: Arc::clone(part),
                    index: u32::try_from(index).expect("bounded localisation file"),
                    prefix: u64::from_be_bytes(prefix),
                    active: false,
                });
            }
        }
    }
    sort_entries(&mut changed, workers, cancellation)?;
    if retained.is_empty() {
        data.entries = changed;
    } else if changed.is_empty() {
        data.entries = retained;
    } else {
        let mut retained = retained.into_iter().peekable();
        let mut changed = changed.into_iter().peekable();
        data.entries.reserve(retained.len() + changed.len());
        while let (Some(old), Some(new)) = (retained.peek(), changed.peek()) {
            let take_old = localisation_group_order(old, new).is_le();
            let next = if take_old {
                retained.next()
            } else {
                changed.next()
            };
            if let Some(next) = next {
                data.entries.push(next);
            }
        }
        data.entries.extend(retained);
        data.entries.extend(changed);
    }
    data.languages = languages.into_iter().map(str::to_owned).collect();
    let mut start = 0;
    while start < data.entries.len() {
        cancellation.checkpoint()?;
        let mut end = start + 1;
        while end < data.entries.len()
            && data.entries[start].prefix == data.entries[end].prefix
            && data.entries[start].language() == data.entries[end].language()
            && data.entries[start].key() == data.entries[end].key()
        {
            end += 1;
        }
        let group = &mut data.entries[start..end];
        if let [entry] = group {
            entry.active = membership[&(Arc::as_ptr(&entry.data) as usize)].0;
            start = end;
            continue;
        }
        let winner = (0..group.len())
            .filter(|index| membership[&(Arc::as_ptr(&group[*index].data) as usize)].0)
            .max_by(|left, right| {
                localisation_entry_rank(
                    &group[*left],
                    membership[&(Arc::as_ptr(&group[*left].data) as usize)].1,
                )
                .cmp(&localisation_entry_rank(
                    &group[*right],
                    membership[&(Arc::as_ptr(&group[*right].data) as usize)].1,
                ))
            });
        for index in 0..group.len() {
            let active = membership[&(Arc::as_ptr(&group[index].data) as usize)].0
                && winner.is_some_and(|winner| {
                    localisation_entry_rank(
                        &group[index],
                        membership[&(Arc::as_ptr(&group[index].data) as usize)].1,
                    ) == localisation_entry_rank(
                        &group[winner],
                        membership[&(Arc::as_ptr(&group[winner].data) as usize)].1,
                    )
                });
            group[index].active = active;
        }
        group.sort_by(|left, right| {
            (
                !left.active,
                left.root(),
                left.path(),
                left.key_range().start(),
            )
                .cmp(&(
                    !right.active,
                    right.root(),
                    right.path(),
                    right.key_range().start(),
                ))
        });
        start = end;
    }
    cancellation.checkpoint()?;
    static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    data.generation = NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let data = Arc::new(data);
    snapshot.query_cache().insert(
        snapshot.revision(),
        engine::CacheDomain::SearchLocalisations,
        cache_key,
        Arc::clone(&data),
    );
    snapshot.query_cache().insert(
        snapshot.revision(),
        engine::CacheDomain::SearchLocalisationReuse,
        LOCALISATION_REUSE_KEY.into(),
        Arc::new(LocalisationMemo {
            corpus: Arc::clone(&data),
            catalog,
            epoch,
        }),
    );
    Ok(data)
}

fn localisation_entry_rank(
    entry: &EditorLocalisationEntry,
    priority: u64,
) -> (
    bool,
    std::cmp::Reverse<&str>,
    vfs::ListingPath<'_>,
    u64,
    u32,
) {
    let replace = crate::resolution::is_localisation_replace(entry.path());
    (
        replace,
        std::cmp::Reverse(if replace {
            ""
        } else {
            entry.data.slice(entry.record().readable_range)
        }),
        vfs::ListingPath::new(entry.path()),
        priority,
        entry.key_range().start(),
    )
}

fn load_localisation_file(
    snapshot: &AnalysisSnapshot,
    file: &vfs::SourceFile,
    budget: usize,
    cancellation: &CancellationToken,
) -> Result<Arc<LocalisationFile>, Cancelled> {
    let disk_backed = snapshot.file_state(file.id).is_none();
    let mut stamp = None;
    let mut notes = Vec::new();
    let input = syntax_input_for_source_file(snapshot, file.id).or_else(|| {
        let mut report = vfs::WorkspaceScanReport::default();
        let source = vfs::scan::read_source_file_with_metadata(
            &file.physical_path,
            snapshot.scan_limits(),
            &mut report,
            snapshot.game_profile().source_encoding,
        )
        .map(|(source, metadata)| {
            stamp = metadata.as_ref().map(LocalisationDiskStamp::from_metadata);
            source
        });
        notes.extend(
            report
                .issues
                .iter()
                .map(|issue| format!("{}: {}", issue.path.display(), issue.detail)),
        );
        source.map(|source| {
            let source: Arc<str> = Arc::from(source);
            ParsedInput {
                document: None,
                file: Some(file.id),
                path: Some(file.logical_path.clone()),
                format: FileFormat::Localisation,
                parsed: ParsedContent::Text(Arc::new(parser::parse_shared(
                    FileFormat::Localisation,
                    Arc::clone(&source),
                ))),
                source,
                hir: None,
                profile: snapshot.game_profile_handle(),
            }
        })
    });
    let mut part = match input {
        Some(input) => collect_localisations(snapshot, &input, budget, cancellation)?,
        None => {
            notes.push(text::localized!(snapshot.ui_language(), "{}: full localisation values unavailable; restore source files or refresh the index", "{}：无法获取完整译文，请恢复源文件或刷新索引", file.logical_path.as_str()));
            LocalisationFile {
                source: Arc::from(""),
                descriptor: None,
                disk_backed,
                disk_stamp: None,
                document: None,
                physical: Some(file.physical_path.clone()),
                file: Some(file.id),
                path: Some(file.logical_path.clone()),
                root: Some(file.root_id),
                version: None,
                values: Vec::new(),
                limitations: Vec::new(),
                retained_bytes: 0,
                budget_reached: false,
            }
        }
    };
    part.descriptor = Some(file.clone());
    part.disk_backed = disk_backed;
    part.disk_stamp = stamp;
    part.limitations.extend(notes);
    Ok(Arc::new(part))
}

fn retain_localisation_file(
    lang: text::UiLanguage,
    data: &mut EditorLocalisations,
    key: LocalisationInput,
    part: Arc<LocalisationFile>,
) {
    if data.retained_bytes.saturating_add(part.retained_bytes) > LOCALISATION_BYTES {
        data.budget_reached = true;
        data.limitations.push(lang.pick("Full localisation corpus exceeded the 256 MiB search budget; results are partial. Reduce the configured roots or languages in the source data.", "完整译文超出 256 MiB 搜索限制，仅显示部分结果。请减少配置的源目录或源数据中的语言。").to_owned());
        return;
    }
    data.retained_bytes += part.retained_bytes;
    data.budget_reached |= part.budget_reached;
    data.limitations.extend(part.limitations.iter().cloned());
    data.files.insert(key, part);
}
fn localisation_priority(snapshot: &AnalysisSnapshot, file: &LocalisationFile) -> u64 {
    file.root
        .and_then(|id| snapshot.source_roots().iter().find(|root| root.id == id))
        .map_or(0, vfs::root_priority)
}
fn collect_localisations(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    budget: usize,
    cancellation: &CancellationToken,
) -> Result<LocalisationFile, Cancelled> {
    let lang = snapshot.ui_language();
    let root = input
        .file
        .and_then(|id| snapshot.source_files().get(&id).map(|file| file.root_id))
        .or_else(|| {
            input
                .document
                .as_ref()
                .and_then(|id| snapshot.document(id))
                .and_then(|document| document.path())
                .and_then(|path| {
                    snapshot
                        .source_roots()
                        .iter()
                        .filter(|root| path.starts_with(&root.path))
                        .max_by_key(|root| root.path.as_os_str().len())
                        .map(|root| root.id)
                })
        });
    let document = input.document.as_ref().and_then(|id| snapshot.document(id));
    let mut data = LocalisationFile {
        source: Arc::clone(&input.source),
        descriptor: None,
        disk_backed: false,
        disk_stamp: None,
        physical: document
            .and_then(|document| document.path())
            .map(text::AbsPath::normalize),
        document: input.document.clone(),
        file: input.file,
        path: input.path.clone(),
        root,
        version: document.and_then(|document| document.version()),
        values: Vec::new(),
        limitations: Vec::new(),
        retained_bytes: input.source.len()
            + std::mem::size_of::<LocalisationFile>()
            + input.path.as_ref().map_or(0, |path| path.as_str().len()),
        budget_reached: false,
    };
    if unreliable_encoded_text(&input.source) {
        data.limitations.push(snapshot.ui_language().pick("An editor buffer contains replacement characters alongside encoded text; decoded matching is limited. Open a reliable decoded view before searching that content.", "编辑器缓冲区同时包含替换字符和已编码文本，解码匹配受限。请在正确解码的视图中搜索。").to_owned());
    }
    let ParsedContent::Text(parsed) = &input.parsed;
    let mut language: Arc<str> = Arc::from("");
    let mut missing_value = false;
    let mut missing_language = false;
    for node in parsed.root().children() {
        cancellation.checkpoint()?;
        if node.kind() == CstKind::LanguageHeader {
            let header = input
                .source_text(node.range())
                .unwrap_or("")
                .trim()
                .trim_end_matches(':');
            language = Arc::from(
                header
                    .strip_prefix("l_")
                    .unwrap_or(header)
                    .to_ascii_lowercase(),
            );
            data.retained_bytes += language.len();
            continue;
        }
        if node.kind() != CstKind::LocalisationEntry {
            continue;
        }
        let key = node
            .children()
            .find(|child| child.kind() == CstKind::LocalisationKey);
        let value = node.children().find(|child| {
            matches!(
                child.kind(),
                CstKind::LocalisationString | CstKind::UnquotedValue
            )
        });
        let (Some(key), Some(value)) = (key, value) else {
            missing_value = true;
            continue;
        };
        if language.is_empty() {
            missing_language = true;
        }
        let raw = input.source_text(value.range()).unwrap_or("");
        let unquoted = raw.strip_prefix('"').unwrap_or(raw);
        let unquoted = unquoted.strip_suffix('"').unwrap_or(unquoted);
        let start = value.range().start() + u32::from(raw.starts_with('"'));
        let readable_range =
            text::TextRange::new(start, start + unquoted.len() as u32).unwrap_or(value.range());
        let value_unreliable = unreliable_encoded_text(unquoted);
        let transformed = value_unreliable
            || unquoted.contains('§')
            || unquoted.contains("\\n")
            || unquoted.bytes().any(|byte| (0x10..=0x13).contains(&byte));
        let readable = transformed
            .then(|| {
                readable_localisation(&if value_unreliable {
                    recover_unreliable_text(unquoted)
                } else {
                    transcode::decode_value(unquoted)
                })
            })
            .filter(|readable| readable != unquoted)
            .map(String::into_boxed_str);
        let case = values::ValueCase::classify(readable.as_deref().unwrap_or(unquoted));
        let spelling = input.source_text(key.range()).unwrap_or("");
        let folded_key = spelling
            .bytes()
            .any(|byte| byte.is_ascii_uppercase())
            .then(|| spelling.to_ascii_lowercase().into_boxed_str());
        let added = std::mem::size_of::<LocalisationValue>()
            + std::mem::size_of::<EditorLocalisationEntry>()
            + readable.as_deref().map_or(0, str::len)
            + folded_key.as_ref().map_or(0, |key| key.len());
        if data.retained_bytes.saturating_add(added) > budget {
            data.budget_reached = true;
            data.limitations.push(lang.pick("Full localisation corpus exceeded the 256 MiB search budget; results are partial. Reduce the configured roots or languages in the source data.", "完整译文超出 256 MiB 搜索限制，仅显示部分结果。请减少配置的源目录或源数据中的语言。").to_owned());
            break;
        }
        data.retained_bytes += added;
        data.values.push(LocalisationValue {
            key_range: key.range(),
            value_range: value.range(),
            readable_range,
            folded_key,
            readable,
            case,
            language: Arc::clone(&language),
            full_value_available: !value_unreliable,
        });
    }
    if missing_value {
        data.limitations.push(text::localized!(
            snapshot.ui_language(),
            "{}: some localisation entries have no complete parsed value",
            "{}：部分本地化条目的值未能完整解析",
            input.path.as_ref().map_or("document", |path| path.as_str())
        ));
    }
    if missing_language {
        data.limitations.push(snapshot.ui_language().pick("Some localisation entries have no parsed language header; language coverage is incomplete.", "部分本地化条目缺少可解析的语言标头，语言覆盖不完整。").to_owned());
    }
    Ok(data)
}
/// Remove known display controls while preserving runtime placeholders verbatim.
#[must_use]
pub fn readable_localisation(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '§'
            && chars
                .peek()
                .is_some_and(|next| next.is_ascii_alphanumeric() || *next == '!')
        {
            chars.next();
        } else if character == '\\' && chars.peek() == Some(&'n') {
            chars.next();
            result.push('\n');
        } else {
            result.push(character);
        }
    }
    result
}

/// Resolve a declared localisation binding for a result title without changing name matching.
pub fn editor_definition_title(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
    cancellation: &CancellationToken,
) -> Result<Option<String>, Cancelled> {
    let Some(key) = snapshot.localisation_template_key(kind, "name", name) else {
        return Ok(None);
    };
    let values = crate::localisation_values_by_key(snapshot, &[key.as_str()], cancellation)?;
    Ok(values.get(&key).map(|(_, value)| value.clone()))
}

fn unreliable_encoded_text(source: &str) -> bool {
    source.contains('\u{fffd}')
        && source
            .chars()
            .any(|character| (0x10..=0x13).contains(&u32::from(character)))
}

fn recover_unreliable_text(source: &str) -> String {
    let mut result = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(character) = chars.next() {
        if (0x10..=0x13).contains(&u32::from(character)) {
            chars.next();
            chars.next();
            result.push('\u{fffc}');
        } else {
            result.push(character);
        }
    }
    result
}
