//! Transaction-local fact discovery. Every round reads one immutable index;
//! only readers of changed positive or negative lookups enter the next round.
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rules::ir::{RulesIr, Symbol, SymbolFacts, TypeId};
use vfs::{SourceFile, SourceFileId, WorkspaceError};

use crate::{FileIndexShard, FileState, IndexSymbolFacts, SourceLoadContext, WorkspaceIndex};

mod changes;
mod readers;
mod replay;
use readers::FactReaders;
pub(crate) use replay::ReplayCache;

/// A call site can change its target's inferred scope without changing the
/// definition that ordinary references to that name resolve to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub enum SymbolFactSource {
    Definition,
    Dispatch,
}

/// A lookup read by a file, including absent and ambiguous members. A missing
/// name denotes a namespace-wide dependency (for generated name patterns).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct SymbolDependency {
    pub source: SymbolFactSource,
    pub kind: String,
    pub name: Option<String>,
}
impl SymbolDependency {
    pub(crate) fn namespace(&self) -> (SymbolFactSource, &str) {
        (self.source, self.kind.as_str())
    }

    fn provided(source: SymbolFactSource, kind: &str, name: &str) -> Self {
        Self {
            source,
            kind: kind.to_ascii_lowercase(),
            name: (!name.contains('$')).then(|| name.to_ascii_lowercase()),
        }
    }

    #[cfg(test)]
    fn named(ir: &RulesIr, ty: TypeId, name: &str) -> Self {
        Self {
            source: SymbolFactSource::Definition,
            kind: ir
                .strings
                .resolve(ir.type_info(ty).name)
                .to_ascii_lowercase(),
            name: Some(name.to_ascii_lowercase()),
        }
    }
}

type RecordedNames = rustc_hash::FxHashMap<String, Option<bool>>;
// Each worker creates its own recorder. Only the immutable underlying
// facts are shared between workers. Release borrows before nested lookups.
pub(crate) struct TrackingFacts<'a> {
    pub(crate) ir: &'a RulesIr,
    pub(crate) facts: &'a (dyn SymbolFacts + Sync),
    pub(crate) reads: RefCell<rustc_hash::FxHashMap<(TypeId, SymbolFactSource), RecordedNames>>,
}
impl TrackingFacts<'_> {
    fn read(&self, ty: TypeId, name: &str, source: SymbolFactSource) {
        let folded = self.ir.type_info(ty).name_key(name);
        let mut reads = self.reads.borrow_mut();
        let names = reads.entry((ty, source)).or_default();
        if !names.contains_key(folded.as_ref()) {
            names.insert(folded.into_owned(), None);
        }
    }

    pub(crate) fn into_reads(self) -> BTreeSet<SymbolDependency> {
        self.reads
            .into_inner()
            .into_iter()
            .flat_map(|((ty, source), names)| {
                let kind = self
                    .ir
                    .strings
                    .resolve(self.ir.type_info(ty).name)
                    .to_ascii_lowercase();
                // Invalidation buckets are folded, but answers for case-sensitive
                // names must stay distinct within a file's discovery round.
                names.into_keys().map(move |mut name| {
                    name.make_ascii_lowercase();
                    SymbolDependency {
                        source,
                        kind: kind.clone(),
                        name: Some(name),
                    }
                })
            })
            .collect()
    }
}
impl SymbolFacts for TrackingFacts<'_> {
    fn scope_dispatches(&self, ty: TypeId, name: &str) -> Option<Vec<rules::ir::ScopeDispatch>> {
        self.read(ty, name, SymbolFactSource::Dispatch);
        self.facts.scope_dispatches(ty, name)
    }
    fn scope_captures(&self, ty: TypeId, name: &str) -> Option<Vec<rules::ir::ScopeCapture>> {
        self.read(ty, name, SymbolFactSource::Definition);
        self.facts.scope_captures(ty, name)
    }
    fn shared_template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        self.facts.shared_template_memo()
    }
    fn untracked_view(&self) -> Option<&dyn SymbolFacts> {
        Some(self.facts)
    }
    fn template_accepts_no_arguments(
        &self,
        type_id: TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        // Do not forward the underlying cached answer: every nested Template
        // read must pass through this transaction's dependency recorder.
        crate::pipeline::template_accepts_no_arguments(self.ir, self, type_id, name, checkpoint)
    }

    fn facts_complete(&self) -> bool {
        self.facts.facts_complete()
    }
    // Reusing a memo without replaying its read set would lose dependencies.
    fn template(&self, ty: TypeId, name: &str) -> Option<Arc<rules::template::Template>> {
        self.read(ty, name, SymbolFactSource::Definition);
        self.facts.template(ty, name)
    }
    fn type_member(&self, ty: TypeId, name: &str) -> bool {
        let folded = self.ir.type_info(ty).name_key(name);
        {
            let reads = self.reads.borrow();
            if let Some(Some(answer)) = reads
                .get(&(ty, SymbolFactSource::Definition))
                .and_then(|names| names.get(folded.as_ref()))
            {
                return *answer;
            }
        }
        // This adapter belongs to one file and one immutable discovery round.
        // Retain negative answers too: a repeated miss still records a dependency,
        // but need not repeat the workspace's namespace/pattern search.
        let answer = self.facts.type_member(ty, name);
        self.reads
            .borrow_mut()
            .entry((ty, SymbolFactSource::Definition))
            .or_default()
            .insert(folded.into_owned(), Some(answer));
        answer
    }
    fn type_subtype_member(&self, ty: TypeId, subtype: Symbol, name: &str) -> bool {
        self.read(ty, name, SymbolFactSource::Definition);
        self.facts.type_subtype_member(ty, subtype, name)
    }
    fn asset_member(&self, category: &str, name: &str) -> Option<bool> {
        self.facts.asset_member(category, name)
    }
}

fn collect_dependencies(shard: &FileIndexShard, changed: &mut BTreeSet<SymbolDependency>) {
    visit_dependencies(shard, |source, kind, name| {
        changed.insert(SymbolDependency::provided(source, kind, name));
    });
}

pub(crate) fn visit_dependencies(
    shard: &FileIndexShard,
    mut add: impl FnMut(SymbolFactSource, &str, &str),
) {
    for def in &shard.definitions {
        add(SymbolFactSource::Definition, &def.kind, &def.name);
    }
    for def in &shard.dynamic_definitions {
        add(SymbolFactSource::Definition, &def.kind, &def.name);
    }
    for attrs in &shard.definition_attributes {
        add(SymbolFactSource::Definition, &attrs.kind, &attrs.name);
    }
    for site in shard.scope_dispatches.iter().flatten() {
        add(SymbolFactSource::Dispatch, &site.target.0, &site.target.1);
    }
    for write in &shard.flag_writes {
        add(SymbolFactSource::Definition, &write.kind, &write.name);
    }
}

/// Conservative transitive reader component of a disk edit. Include outgoing
/// generated facts before rebuilding, so cycles cannot keep a deleted seed alive.
pub fn affected_fact_readers(
    states: &BTreeMap<SourceFileId, Arc<FileState>>,
    before: &WorkspaceIndex,
    after: &WorkspaceIndex,
    edited: &BTreeSet<SourceFileId>,
) -> BTreeSet<SourceFileId> {
    let mut affected = edited.clone();
    let mut pending = edited.clone();
    let mut readers = FactReaders::default();
    // Reader dependencies are immutable during this walk. Each newly
    // reached file only needs to expose its old and new declarations once.
    while !pending.is_empty() {
        let mut changed = BTreeSet::new();
        for id in pending {
            let old = before.shards.get(&id);
            if let Some(old) = old {
                collect_dependencies(old, &mut changed);
            }
            if let Some(new) = after.shards.get(&id)
                && old.is_none_or(|old| !Arc::ptr_eq(old, new))
            {
                collect_dependencies(new, &mut changed);
            }
        }
        pending = readers.lookup(states, &changed);
        pending.retain(|id| affected.insert(*id));
    }
    affected
}

type ReplacedFacts = Vec<(SourceFileId, Option<Arc<FileIndexShard>>)>;

/// Replay only replaces shards. Keep their previous versions instead of
/// cloning every unchanged file in the workspace for each discovery round.
#[derive(Default)]
struct FactHistory {
    rounds: Vec<ReplacedFacts>,
    touched: BTreeSet<SourceFileId>,
    bytes: usize,
}

impl FactHistory {
    /// Returns true if this round revisits an earlier set of symbol facts.
    fn repeated(&mut self, replaced: ReplacedFacts, current: &WorkspaceIndex) -> bool {
        let mut first_change = false;
        for (id, previous) in &replaced {
            first_change |= self.touched.insert(*id);
            self.bytes = self
                .bytes
                .saturating_add(64)
                .saturating_add(previous.as_deref().map_or(0, retained_bytes));
        }
        // A file changing for the first time distinguishes this state from
        // every earlier one. Otherwise walk backwards, tracking exactly the
        // files that differ between the current state and each prior state.
        if !first_change {
            let mut different = replaced.iter().map(|(id, _)| *id).collect::<BTreeSet<_>>();
            for round in self.rounds.iter().rev() {
                for (id, previous) in round {
                    if previous.as_ref().is_some_and(|shard| {
                        current.shards.get(id).is_some_and(|now| {
                            Arc::ptr_eq(shard, now) || shard.same_symbol_facts(now)
                        })
                    }) {
                        different.remove(id);
                    } else {
                        different.insert(*id);
                    }
                }
                if different.is_empty() {
                    return true;
                }
            }
        }
        self.rounds.push(replaced);
        false
    }
}

fn retained_bytes(shard: &FileIndexShard) -> usize {
    // Includes references because histories hold shared shards, even though
    // references do not participate in convergence.
    shard
        .definitions
        .len()
        .saturating_mul(std::mem::size_of::<crate::Definition>())
        .saturating_add(
            shard
                .references
                .len()
                .saturating_mul(std::mem::size_of::<crate::Reference>()),
        )
        .saturating_add(
            shard
                .definitions
                .iter()
                .map(|d| d.name.len() + d.kind.len())
                .sum::<usize>(),
        )
        .saturating_add(
            shard
                .references
                .iter()
                .map(|r| r.name.len() + r.kind.len())
                .sum::<usize>(),
        )
        .saturating_add(
            shard
                .dynamic_definitions
                .iter()
                .map(|d| {
                    d.template
                        .as_ref()
                        .map_or(0, |t| t.source.len().saturating_mul(16))
                })
                .sum::<usize>(),
        )
        .saturating_add(shard.definition_attributes.len().saturating_mul(256))
        .saturating_add(
            shard
                .scope_dispatches
                .iter()
                .flatten()
                .map(rules::ir::ScopeDispatch::retained_bytes)
                .sum::<usize>(),
        )
        .saturating_add(
            shard
                .flag_writes
                .iter()
                .map(|w| w.name.len() + w.kind.len() + std::mem::size_of::<crate::FlagWrite>())
                .sum::<usize>(),
        )
}

/// Measured discovery work; a successful return certifies stability. Callers
/// publish the candidate states/index together, never a partially solved round.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FactStabilizationReport {
    pub rounds: usize,
    pub lowered_files: usize,
}

/// Starts from base-lowered states, so obsolete generated facts cannot support
/// each other after removal of their original source. All writes are local to
/// the caller's transaction. Cancellation, oscillation and budgets return errors.
#[allow(clippy::too_many_arguments)]
pub fn stabilize_symbol_dependent_files(
    files: &BTreeMap<SourceFileId, SourceFile>,
    states: &mut BTreeMap<SourceFileId, Arc<FileState>>,
    index: &mut WorkspaceIndex,
    ir: &RulesIr,
    overlays: &[Arc<hir::HirFile>],
    excluded: &BTreeSet<SourceFileId>,
    priorities: &BTreeMap<SourceFileId, u64>,
    context: &SourceLoadContext<'_>,
    initial: Option<&BTreeSet<SourceFileId>>,
) -> Result<FactStabilizationReport, WorkspaceError> {
    let mut pending: BTreeSet<_> = match initial {
        Some(ids) => ids
            .iter()
            .copied()
            .filter(|id| {
                states
                    .get(id)
                    .is_some_and(|state| state.symbol_facts_dependency)
            })
            .collect(),
        None => states
            .iter()
            .filter_map(|(id, state)| state.symbol_facts_dependency.then_some(*id))
            .collect(),
    };
    let mut history = FactHistory::default();
    let mut readers = FactReaders::default();
    let cache = ReplayCache::default();
    let mut report = FactStabilizationReport::default();
    while !pending.is_empty() {
        context.cancellation.checkpoint()?;
        if report.rounds >= 4096
            || report.lowered_files.saturating_add(pending.len()) > 1_000_000
            || history.bytes > 256 * 1024 * 1024
        {
            return Err(unfinished(
                "generated fact discovery exhausted its work or history budget",
            ));
        }
        let facts = IndexSymbolFacts::with_overlay_files(ir, index, overlays, excluded);
        let rebuilt = crate::pipeline::relower_fact_readers(
            files, states, ir, &facts, &pending, &cache, context,
        )?;
        drop(facts);
        report.rounds += 1;
        report.lowered_files += rebuilt.len();
        let mut changed = BTreeSet::new();
        let mut replaced = Vec::new();
        let mut shards = Vec::with_capacity(rebuilt.len());
        for (id, state) in rebuilt {
            context.cancellation.checkpoint()?;
            let previous = index.shards.get(&id);
            if previous.is_none_or(|old| !state.shard().same_symbol_facts(old)) {
                if let Some(old) = previous {
                    changes::collect(old, state.shard(), ir, &mut changed);
                } else {
                    collect_dependencies(state.shard(), &mut changed);
                }
                replaced.push((id, previous.cloned()));
            }
            shards.push(state.shard_handle());
            let previous = states
                .get_mut(&id)
                .expect("replay only lowers existing states");
            readers.replace(id, &previous.fact_dependencies, &state.fact_dependencies);
            *previous = state;
        }
        index.replace_replayed_shards_cancellable(shards, priorities, context.cancellation)?;
        if changed.is_empty() {
            break;
        }
        if history.repeated(replaced, index) {
            return Err(unfinished(
                "generated fact discovery oscillated between previously observed states",
            ));
        }
        pending = readers.lookup(states, &changed);
    }
    Ok(report)
}
fn unfinished(message: &str) -> WorkspaceError {
    WorkspaceError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message,
    ))
}

#[cfg(test)]
mod callable_dependency_tests {
    use super::*;
    use rules::template::{
        Template, TemplateFragment, TemplateItem, TemplateProgram, TemplateProperty, TemplateToken,
        TemplateValue,
    };
    use text::TextRange;

    #[test]
    fn replay_history_recognizes_each_prior_combination_despite_reference_changes() {
        // Visit all eight combinations of facts across three files. Some
        // transitions change multiple files, others only undo one change.
        let states = [0_u8, 1, 3, 6, 4, 5, 7, 2];
        for repeat in &states[..7] {
            let mut index = WorkspaceIndex::default();
            let mut history = FactHistory::default();
            for (step, bits) in states.iter().chain([repeat]).copied().enumerate() {
                let mut replaced = Vec::new();
                for bit in 0..3 {
                    let id = SourceFileId::new(bit);
                    let shard = Arc::new(FileIndexShard {
                        file_id: id,
                        definitions: Vec::new(),
                        references: vec![crate::Reference {
                            kind: "ref".into(),
                            name: step.to_string().into(),
                            range: TextRange::empty(0),
                        }],
                        dynamic_definitions: Vec::new(),
                        definition_attributes: Vec::new(),
                        scope_dispatches: Some(Box::default()),
                        flag_writes: vec![crate::FlagWrite {
                            kind: "flag".into(),
                            name: if bits & (1 << bit) == 0 { "a" } else { "b" }.into(),
                            range: TextRange::empty(0),
                        }],
                        reference_coverage_known: true,
                        syntax_error_count: 0,
                    });
                    if let Some(old) = index.shards.insert(id, Arc::clone(&shard))
                        && !shard.same_symbol_facts(&old)
                    {
                        replaced.push((id, Some(old)));
                    }
                }
                if step > 0 {
                    assert_eq!(history.repeated(replaced, &index), step == states.len());
                }
            }
        }
    }

    #[test]
    fn member_reuse_keeps_negative_reads_and_expires_with_the_fact_round() {
        struct Members {
            present: TypeId,
            calls: std::sync::atomic::AtomicUsize,
            visible: bool,
        }
        impl SymbolFacts for Members {
            fn type_member(&self, ty: TypeId, name: &str) -> bool {
                self.calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.visible && ty == self.present && name.eq_ignore_ascii_case("known")
            }
        }
        let ir = rules::lower::lower(
            &[(
                "members.json".to_owned(),
                serde_json::from_value(serde_json::json!({"types":{"one":{},"two":{}}})).unwrap(),
            )],
            Default::default(),
        )
        .unwrap();
        let one = ir.type_by_name("one").unwrap();
        let two = ir.type_by_name("two").unwrap();
        let members = Members {
            present: one,
            calls: Default::default(),
            visible: true,
        };
        let tracked = TrackingFacts {
            ir: &ir,
            facts: &members,
            reads: Default::default(),
        };
        for _ in 0..4 {
            assert!(tracked.type_member(one, "KNOWN"));
            assert!(tracked.type_member(one, "known"));
            assert!(!tracked.type_member(one, "missing"));
            assert!(!tracked.type_member(two, "known"));
            // A different fact capability must retain, rather than erase, the
            // cached member answer and its dependency.
            tracked.template(one, "known");
        }
        assert_eq!(members.calls.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert_eq!(
            tracked.into_reads(),
            BTreeSet::from([
                SymbolDependency::named(&ir, one, "known"),
                SymbolDependency::named(&ir, one, "missing"),
                SymbolDependency::named(&ir, two, "known"),
            ])
        );
        let next = Members {
            visible: false,
            ..members
        };
        let tracked = TrackingFacts {
            ir: &ir,
            facts: &next,
            reads: Default::default(),
        };
        assert!(!tracked.type_member(one, "known"));
        assert_eq!(next.calls.load(std::sync::atomic::Ordering::Relaxed), 4);
        assert!(
            tracked
                .into_reads()
                .contains(&SymbolDependency::named(&ir, one, "known"))
        );
    }

    struct Definitions(BTreeMap<String, Arc<Template>>);
    impl SymbolFacts for Definitions {
        fn type_member(&self, _: TypeId, name: &str) -> bool {
            self.0.contains_key(name)
        }
        fn template(&self, _: TypeId, name: &str) -> Option<Arc<Template>> {
            self.0.get(name).cloned()
        }
        fn template_accepts_no_arguments(
            &self,
            _: TypeId,
            _: &str,
            _: &mut dyn FnMut() -> bool,
        ) -> Option<bool> {
            panic!("tracking must analyze with its own read recorder, not forward a cached answer")
        }
    }

    fn definition(name: &str, key: &str) -> Arc<Template> {
        let token = |text: &str| TemplateToken {
            range: TextRange::empty(0),
            quoted: false,
            fragments: vec![TemplateFragment::Literal(text.to_owned())],
        };
        let items = vec![TemplateItem::Property(TemplateProperty {
            range: TextRange::empty(0),
            key: token(key),
            operator: Some(Arc::from("=")),
            value: TemplateValue::Scalar(token("yes")),
        })];
        Arc::new(Template {
            source: Arc::from(""),
            kind: Arc::from("helper"),
            name: name.to_owned(),
            definition_range: TextRange::empty(0),
            body_range: TextRange::empty(0),
            program: Arc::new(TemplateProgram::compile(&items)),
            items: Arc::from(items),
        })
    }

    #[test]
    fn callable_eligibility_records_transitive_template_dependencies() {
        let source = serde_json::from_str(
            r#"{
          "files":{"test":{"path":"test","root":"body"}},
          "traits":{"Template":{}},
          "types":{"helper":{"impl":{"Template":{"body":"body"}}}},
          "schemas":{"body":{
            "fields":{"always":{"value":"bool","card":"0..*"}},
            "patterns":[{"key":"ref<helper>","value":"bool","card":"0..*"}]
          }}
        }"#,
        )
        .unwrap();
        let ir =
            rules::lower::lower(&[("query.json".to_owned(), source)], Default::default()).unwrap();
        let definitions = Definitions(BTreeMap::from([
            ("outer".to_owned(), definition("outer", "inner")),
            ("inner".to_owned(), definition("inner", "always")),
        ]));
        let facts = TrackingFacts {
            ir: &ir,
            facts: &definitions,
            reads: Default::default(),
        };
        let kind = ir.type_by_name("helper").unwrap();
        assert_eq!(
            facts.template_accepts_no_arguments(kind, "outer", &mut || false),
            Some(true)
        );
        let reads = facts.into_reads();
        assert!(reads.contains(&SymbolDependency::named(&ir, kind, "outer")));
        assert!(reads.contains(&SymbolDependency::named(&ir, kind, "inner")));
    }
}
