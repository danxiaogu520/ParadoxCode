//! Parsed, lowered, and indexed per-document analysis state.

use std::sync::Arc;

use hir::HirFile;
use parser::{FileFormat, ParsedFile};
use text::{AbsPath, LineIndex, TextRange};

use vfs::{DocumentId, DocumentSource, LocalisationPreview, localisation_previews_from_parsed};

use crate::index::FileIndexShard;

/// Parsed frontend retained by one immutable file state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedSource {
    /// Paradox script or localisation CST.
    Text(Arc<ParsedFile>),
}

impl ParsedSource {
    /// Returns the common frontend format.
    #[must_use]
    pub fn format(&self) -> FileFormat {
        match self {
            Self::Text(parsed) => parsed.format(),
        }
    }
}

/// Immutable parse/lower/index result for one disk file revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileState {
    pub revision: u64,
    pub source: Arc<str>,
    pub parsed: Option<ParsedSource>,
    pub hir: Option<Arc<HirFile>>,
    /// Retained after frontend eviction so pure local lowering can skip replay.
    pub symbol_facts_dependency: bool,
    /// Folded parent names of scalar arguments, retained across frontend
    /// eviction. Missing or oversized summaries require full inspection.
    pub template_argument_owners: Option<Arc<[u64]>>,
    /// Positive and negative lookup provenance from the last discovery query.
    pub fact_dependencies: std::collections::BTreeSet<crate::SymbolDependency>,
    pub shard: Arc<FileIndexShard>,
    pub cached_localisation_previews: Option<Arc<Vec<(TextRange, LocalisationPreview)>>>,
}

impl FileState {
    /// A rejection filter only. Hash collisions or case-sensitive spellings
    /// merely admit more files for the ordinary template resolver.
    #[must_use]
    pub fn argument_owner_key(name: &str) -> u64 {
        use std::hash::Hasher;
        let mut key = rustc_hash::FxHasher::default();
        for byte in name.bytes() {
            key.write_u8(byte.to_ascii_lowercase());
        }
        key.finish()
    }

    pub(crate) fn collect_argument_owners(hir: &HirFile) -> Option<Arc<[u64]>> {
        // call_arguments requires the owner's path to be the argument's
        // immediate prefix. Paths come from syntax alone, so a later change
        // in the active template set cannot invalidate this summary.
        let mut keys = rustc_hash::FxHashSet::default();
        let mut previous = None;
        for property in hir.properties() {
            if property.scalar.is_none() || property.path.len() < 2 {
                continue;
            }
            let name = &property.path[property.path.len() - 2];
            if previous.replace(name) != Some(name) {
                keys.insert(Self::argument_owner_key(name));
                if keys.len() > 4096 {
                    return None;
                }
            }
        }
        let mut keys = Vec::from_iter(keys);
        keys.sort_unstable();
        Some(keys.into())
    }

    /// Returns the per-file revision. It changes only when this file state is rebuilt.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the source text retained by this state.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Clones the shared source handle without copying its text.
    #[must_use]
    pub fn source_handle(&self) -> Arc<str> {
        Arc::clone(&self.source)
    }

    /// Returns the cached parsed frontend, when this category has one.
    #[must_use]
    pub fn parsed(&self) -> Option<&ParsedSource> {
        self.parsed.as_ref()
    }

    /// Returns the cached HIR, when this frontend supports lowering.
    #[must_use]
    pub fn hir(&self) -> Option<&HirFile> {
        self.hir.as_deref()
    }

    /// Clones the shared HIR handle without rebuilding or copying it.
    #[must_use]
    pub fn hir_handle(&self) -> Option<Arc<HirFile>> {
        self.hir.as_ref().map(Arc::clone)
    }

    /// Returns the index shard shared with the workspace index.
    ///
    /// The shard lives behind an `Arc` that the workspace index shares, so
    /// installing or merging indexes never deep-copies every definition and
    /// reference string in the workspace.
    #[must_use]
    pub fn shard_handle(&self) -> Arc<FileIndexShard> {
        Arc::clone(&self.shard)
    }

    pub fn shard(&self) -> &FileIndexShard {
        &self.shard
    }

    pub fn cache_only(mut self) -> Self {
        let cached_localisation_previews =
            self.cached_localisation_previews
                .take()
                .or_else(|| match self.parsed.as_ref() {
                    Some(ParsedSource::Text(parsed)) => {
                        let previews = localisation_previews_from_parsed(parsed);
                        (!previews.is_empty()).then(|| Arc::new(previews))
                    }
                    None => None,
                });
        Self {
            revision: self.revision,
            source: self.source,
            parsed: None,
            hir: None,
            fact_dependencies: self.fact_dependencies,
            symbol_facts_dependency: self.symbol_facts_dependency,
            template_argument_owners: self.template_argument_owners.clone(),
            shard: self.shard,
            cached_localisation_previews,
        }
    }

    pub fn cache_only_from_existing(&self) -> Self {
        let cached_localisation_previews = self
            .cached_localisation_previews
            .as_ref()
            .map(Arc::clone)
            .or_else(|| match self.parsed.as_ref() {
                Some(ParsedSource::Text(parsed)) => {
                    let previews = localisation_previews_from_parsed(parsed);
                    (!previews.is_empty()).then(|| Arc::new(previews))
                }
                None => None,
            });
        Self {
            revision: self.revision,
            source: Arc::clone(&self.source),
            parsed: None,
            hir: None,
            fact_dependencies: self.fact_dependencies.clone(),
            symbol_facts_dependency: self.symbol_facts_dependency,
            template_argument_owners: self.template_argument_owners.clone(),
            shard: Arc::clone(&self.shard),
            cached_localisation_previews,
        }
    }

    pub fn cached_localisation_previews(&self) -> Option<&[(TextRange, LocalisationPreview)]> {
        self.cached_localisation_previews
            .as_deref()
            .map(Vec::as_slice)
    }

    /// Drops the retained CST/HIR frontends while keeping the source text,
    /// index shard, and any cached localisation previews.
    ///
    /// Used after background validation to bound resident memory: closed files
    /// rarely need their trees again, and pipeline callers can
    /// reparse the retained source on demand. Returns `None` when no frontend
    /// is retained. The revision is unchanged — eviction does not alter any
    /// answer, so snapshot query caches stay valid.
    pub fn evict_frontend(&self) -> Option<Self> {
        if self.parsed.is_none() && self.hir.is_none() {
            return None;
        }
        Some(Self {
            revision: self.revision,
            source: Arc::clone(&self.source),
            parsed: None,
            hir: None,
            fact_dependencies: self.fact_dependencies.clone(),
            symbol_facts_dependency: self.symbol_facts_dependency,
            template_argument_owners: self.template_argument_owners.clone(),
            shard: Arc::clone(&self.shard),
            cached_localisation_previews: self.cached_localisation_previews.clone(),
        })
    }
}

/// A document candidate exposed by an immutable workspace snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocumentSnapshot {
    /// An empty read set is conclusive only after tracked lowering.
    pub facts_tracked: bool,
    /// Lookup provenance from the last overlay discovery transaction.
    pub fact_dependencies: std::collections::BTreeSet<crate::SymbolDependency>,
    /// A failed discovery is distinct from the syntax/semantic query coverage.
    pub fact_coverage: hir::analysis::AnalysisCoverage,
    pub id: DocumentId,
    pub version: Option<i64>,
    pub text: Arc<str>,
    pub line_index: LineIndex,
    pub source: DocumentSource,
    pub path: Option<AbsPath>,
    pub parsed: Option<ParsedSource>,
    pub hir: Option<Arc<HirFile>>,
}

/// A fully parsed overlay candidate prepared outside the mutable host.
#[derive(Clone, Debug)]
pub struct PreparedDocument {
    pub document: DocumentSnapshot,
    base_hir: Option<Arc<HirFile>>,
    base_context: (
        Arc<rules::ir::RulesIr>,
        Arc<rules::RuleSet>,
        Arc<rules::GameProfile>,
        Arc<[vfs::SourceRoot]>,
    ),
}

impl PreparedDocument {
    /// Records a frontend prepared without workspace facts. If a caller later
    /// changes its HIR, the base proof no longer applies.
    pub fn from_base(
        document: DocumentSnapshot,
        ir: Arc<rules::ir::RulesIr>,
        rules: Arc<rules::RuleSet>,
        profile: Arc<rules::GameProfile>,
        roots: Arc<[vfs::SourceRoot]>,
    ) -> Self {
        Self {
            base_hir: document.hir.clone(),
            document,
            base_context: (ir, rules, profile, roots),
        }
    }

    pub fn has_base_hir(
        &self,
        ir: &Arc<rules::ir::RulesIr>,
        rules: &Arc<rules::RuleSet>,
        profile: &Arc<rules::GameProfile>,
        roots: &Arc<[vfs::SourceRoot]>,
    ) -> bool {
        Arc::ptr_eq(&self.base_context.0, ir)
            && Arc::ptr_eq(&self.base_context.1, rules)
            && Arc::ptr_eq(&self.base_context.2, profile)
            && Arc::ptr_eq(&self.base_context.3, roots)
            && self
                .base_hir
                .as_ref()
                .zip(self.document.hir.as_ref())
                .is_some_and(|(base, current)| {
                    Arc::ptr_eq(base, current)
                        && current.syntax().source() == self.document.text.as_ref()
                })
    }

    /// Returns the document identity carried by this candidate.
    #[must_use]
    pub const fn id(&self) -> &DocumentId {
        &self.document.id
    }

    /// Returns the overlay version carried by this candidate.
    #[must_use]
    pub const fn version(&self) -> Option<i64> {
        self.document.version
    }
}

impl DocumentSnapshot {
    /// Returns the document identity.
    #[must_use]
    pub fn id(&self) -> &DocumentId {
        &self.id
    }

    /// Returns the editor version, or `None` for a disk candidate.
    #[must_use]
    pub const fn version(&self) -> Option<i64> {
        self.version
    }

    /// Returns the lossless document text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Clones the shared text handle without copying its contents.
    #[must_use]
    pub fn text_handle(&self) -> Arc<str> {
        Arc::clone(&self.text)
    }

    /// Returns the UTF-8/UTF-16 line index for this text.
    #[must_use]
    pub const fn line_index(&self) -> &LineIndex {
        &self.line_index
    }

    /// Returns whether this candidate is an overlay or disk text.
    #[must_use]
    pub const fn source(&self) -> DocumentSource {
        self.source
    }

    /// Returns the backing filesystem path, when this URI is a file URI.
    #[must_use]
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    /// Returns the parsed frontend built for this exact document version.
    #[must_use]
    pub fn parsed(&self) -> Option<&ParsedSource> {
        self.parsed.as_ref()
    }

    /// Returns the HIR built for this exact document version. Disk candidates
    /// retain a frontend across overlay changes; symbol-dependent queries
    /// must lower it against their current workspace facts.
    #[must_use]
    pub fn hir(&self) -> Option<&HirFile> {
        self.hir.as_deref()
    }

    /// Clones the HIR handle for this exact document version.
    #[must_use]
    pub fn hir_handle(&self) -> Option<Arc<HirFile>> {
        self.hir.as_ref().map(Arc::clone)
    }
}
