//! Read independent disk files concurrently but publish them in discovery
//! order. A small fixed window bounds pending decoded text and cancellation
//! work even when one path is slow or the corpus fills up.

use super::{SEARCH_TEXT_BYTES, SearchTextFile, SearchTexts};
use crate::AnalysisSnapshot;
use std::sync::{Arc, mpsc};
use std::thread;
use text::{AbsPath, LogicalPath};
use vfs::{SourceRootId, WorkspaceScanLimits, WorkspaceScanReport};

struct Path {
    root: SourceRootId,
    logical: LogicalPath,
    physical: AbsPath,
}

impl Path {
    fn with_text(self, text: Arc<str>) -> SearchTextFile {
        SearchTextFile {
            root: self.root,
            path: self.logical,
            physical_path: self.physical,
            text,
        }
    }

    fn read(self, snapshot: &AnalysisSnapshot, limits: WorkspaceScanLimits) -> Read {
        let mut report = WorkspaceScanReport::default();
        let file = vfs::scan::read_source_file(
            &self.physical,
            limits,
            &mut report,
            snapshot.game_profile().source_encoding,
        )
        .map(|text| self.with_text(Arc::from(text)));
        Read { file, report }
    }
}

struct Read {
    file: Option<SearchTextFile>,
    report: WorkspaceScanReport,
}

struct Worker {
    paths: mpsc::Sender<Path>,
    reads: mpsc::Receiver<Read>,
}

pub(super) struct Reader<'scope, 'env> {
    scope: &'scope thread::Scope<'scope, 'env>,
    snapshot: &'env AnalysisSnapshot,
    limits: WorkspaceScanLimits,
    workers: Vec<Worker>,
    disk_files: usize,
    first: usize,
    pending: usize,
    bytes: usize,
    corpus: SearchTexts,
    report: WorkspaceScanReport,
}

impl<'scope, 'env> Reader<'scope, 'env> {
    pub(super) fn new(
        scope: &'scope thread::Scope<'scope, 'env>,
        snapshot: &'env AnalysisSnapshot,
        limits: WorkspaceScanLimits,
    ) -> Self {
        Self {
            scope,
            snapshot,
            limits,
            workers: Vec::new(),
            disk_files: 0,
            first: 0,
            pending: 0,
            bytes: 0,
            corpus: SearchTexts::default(),
            report: WorkspaceScanReport::default(),
        }
    }

    fn start_workers(&mut self) {
        let count = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(self.limits.max_workers.clamp(1, 4));
        if count < 2 {
            return;
        }
        let snapshot = self.snapshot;
        let limits = self.limits;
        for _ in 0..count {
            let (paths, jobs) = mpsc::channel::<Path>();
            let (results, reads) = mpsc::channel();
            let spawn = thread::Builder::new()
                .name("pdc-search-reader".into())
                .spawn_scoped(self.scope, move || {
                    for path in jobs {
                        if results.send(path.read(snapshot, limits)).is_err() {
                            break;
                        }
                    }
                });
            if spawn.is_err() {
                break;
            }
            self.workers.push(Worker { paths, reads });
        }
    }

    pub(super) fn full(&self) -> bool {
        self.bytes > SEARCH_TEXT_BYTES
    }

    pub(super) fn note(&mut self, note: String) {
        // Direct discovery notices must remain ordered with file-level errors.
        self.flush();
        if !self.full() {
            self.corpus.note(note);
        }
    }

    pub(super) fn push(&mut self, root: SourceRootId, logical: LogicalPath, physical: AbsPath) {
        let path = Path {
            root,
            logical,
            physical,
        };
        if let Some(state) = self
            .snapshot
            .source_file_paths
            .get(&path.physical)
            .and_then(|id| self.snapshot.file_state(*id))
        {
            self.flush();
            if self.full() {
                return;
            }
            if state.source().len() as u64 > self.limits.max_file_size {
                self.corpus.note(format!(
                    "{}: exceeds {} byte text-file budget",
                    path.physical.display(),
                    self.limits.max_file_size
                ));
            } else {
                self.retain(path.with_text(state.source_handle()));
            }
            return;
        }
        self.disk_files += 1;
        // Small projects and already indexed sources need no background workers.
        if self.disk_files == 32 {
            self.start_workers();
        }
        let count = self.workers.len();
        if count == 0 {
            let read = path.read(self.snapshot, self.limits);
            self.accept(read);
            return;
        }
        // At most two outstanding reads per worker, including its active job.
        if self.pending == 2 * count {
            self.receive();
            if self.full() {
                return;
            }
        }
        let next = (self.first + self.pending) % count;
        self.workers[next]
            .paths
            .send(path)
            .expect("search reader stopped");
        self.pending += 1;
    }

    fn receive(&mut self) {
        let read = self.workers[self.first]
            .reads
            .recv()
            .expect("search reader stopped");
        self.first = (self.first + 1) % self.workers.len();
        self.pending -= 1;
        self.accept(read);
    }

    fn flush(&mut self) {
        while self.pending > 0 && !self.full() {
            self.receive();
        }
    }

    fn accept(&mut self, read: Read) {
        let room = self
            .limits
            .max_reported_issues
            .saturating_sub(self.report.issues.len());
        self.report.omitted_issues +=
            read.report.omitted_issues + read.report.issues.len().saturating_sub(room);
        self.report
            .issues
            .extend(read.report.issues.into_iter().take(room));
        if let Some(file) = read.file {
            self.retain(file);
        }
    }

    fn retain(&mut self, file: SearchTextFile) {
        if file.text.contains('\0') {
            self.corpus.note(format!(
                "{}: binary or unsupported text encoding",
                file.physical_path.display()
            ));
            return;
        }
        self.bytes = self.bytes.saturating_add(file.text.len());
        if self.full() {
            self.corpus.note(format!("text corpus exceeds {SEARCH_TEXT_BYTES} byte memory budget; narrow the configured roots"));
            return;
        }
        self.corpus.files.push(file);
    }

    pub(super) fn finish(mut self) -> SearchTexts {
        self.flush();
        for issue in &self.report.issues {
            self.corpus
                .note(format!("{}: {}", issue.path.display(), issue.detail));
        }
        if self.report.omitted_issues > 0 {
            self.corpus.note(format!(
                "{} additional read issues omitted",
                self.report.omitted_issues
            ));
        }
        self.corpus
    }
}
