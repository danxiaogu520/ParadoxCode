//! Exact fact receipts for reuse across immutable workspace views.
use rules::ir::{Symbol, SymbolFacts, TypeId};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Read {
    Complete,
    Member(TypeId, String),
    Captures(TypeId, String),
    Dispatches(TypeId, String),
    Subtype(TypeId, Symbol, String),
    Template(TypeId, String),
    NoArguments(TypeId, String),
    Asset(String, String),
}
#[derive(Clone, Debug)]
enum Answer {
    Bool(bool),
    Optional(Option<bool>),
    Captures(Option<Vec<rules::ir::ScopeCapture>>),
    Dispatches(Option<Vec<rules::ir::ScopeDispatch>>),
    Template(Option<Arc<rules::template::Template>>),
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Receipts {
    base: bool,
    entries: BTreeMap<Read, Answer>,
    lookups: usize,
}

/// Exact symbol answers from a single file. Can outlive the disposable
/// frontend during discovery within the same source and rules transaction.
#[derive(Clone, Debug)]
pub struct SymbolReadSnapshot(Arc<Receipts>);

impl crate::HirFile {
    /// Revalidate a full base, including misses, against the current workspace.
    /// Call only in the original syntax, path, profile and rules context.
    pub fn base_symbol_facts_match(&self, facts: &dyn SymbolFacts) -> bool {
        self.symbol_reads.as_ref().is_some_and(|reads| reads.base) && self.symbol_facts_match(facts)
    }

    pub(crate) fn has_workspace_reads(&self) -> bool {
        self.symbol_reads.as_ref().is_some_and(|reads| !reads.base)
    }

    /// Returns only a proof that can preserve the existing lookup dependencies.
    /// For a callable check, the verdict alone cannot certify that its nested
    /// template reads stayed the same. Those files must collect fresh reads.
    pub fn symbol_read_snapshot(&self, min_lookups: usize) -> Option<SymbolReadSnapshot> {
        let reads = self.symbol_reads.as_ref()?;
        if reads.base
            || reads.lookups < min_lookups
            || reads
                .entries
                .keys()
                .any(|r| matches!(r, Read::NoArguments(..)))
        {
            return None;
        }
        Some(SymbolReadSnapshot(reads.clone()))
    }
}

impl SymbolReadSnapshot {
    /// Estimated storage including the bodies of referenced templates.
    pub fn retained_bytes(&self) -> usize {
        self.0.bytes()
    }

    /// Checks all recorded answers, including misses, against a new facts view.
    /// Only valid while the source, lowering context and rules are unchanged.
    pub fn matches<E>(
        &self,
        facts: &dyn SymbolFacts,
        checkpoint: &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        self.0.matches(facts, checkpoint)
    }
}

impl Receipts {
    // A long file can have thousands of unknown names. Limit temporary
    // recording as well as retained bytes, falling back to full lowering.
    pub(crate) fn record_miss(&mut self, ty: TypeId, subtype: Option<Symbol>, name: &str) -> bool {
        if self.lookups >= 64 || name.len() > 256 {
            return false;
        }
        let read = match subtype {
            Some(subtype) => Read::Subtype(ty, subtype, name.into()),
            None => Read::Member(ty, name.into()),
        };
        self.entries.insert(read, Answer::Bool(false));
        self.lookups += 1;
        true
    }

    pub(crate) fn finish_base(mut self) -> Option<Self> {
        if self.entries.is_empty() {
            return None;
        }
        // With no workspace, FactsRef also assumes complete discovery.
        self.entries.insert(Read::Complete, Answer::Bool(true));
        self.base = true;
        Some(self)
    }

    fn matches<E>(
        &self,
        facts: &dyn SymbolFacts,
        checkpoint: &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        for (read, answer) in &self.entries {
            checkpoint()?;
            let equal = match (read, answer) {
                (Read::Complete, Answer::Bool(expected)) => facts.facts_complete() == *expected,
                (Read::Member(ty, name), Answer::Bool(expected)) => {
                    facts.type_member(*ty, name) == *expected
                }
                (Read::Captures(ty, name), Answer::Captures(expected)) => {
                    facts.scope_captures(*ty, name) == *expected
                }
                (Read::Dispatches(ty, name), Answer::Dispatches(expected)) => {
                    facts.scope_dispatches(*ty, name) == *expected
                }
                (Read::Subtype(ty, subtype, name), Answer::Bool(expected)) => {
                    facts.type_subtype_member(*ty, *subtype, name) == *expected
                }
                (Read::Template(ty, name), Answer::Template(expected)) => {
                    facts.template(*ty, name) == *expected
                }
                (Read::Asset(category, name), Answer::Optional(expected)) => {
                    facts.asset_member(category, name) == *expected
                }
                (Read::NoArguments(ty, name), Answer::Optional(expected)) => {
                    let mut interrupted = None;
                    let actual =
                        facts.template_accepts_no_arguments(
                            *ty,
                            name,
                            &mut || match checkpoint() {
                                Ok(()) => false,
                                Err(error) => {
                                    interrupted = Some(error);
                                    true
                                }
                            },
                        );
                    if let Some(error) = interrupted {
                        return Err(error);
                    }
                    actual == *expected
                }
                _ => unreachable!("receipt kinds agree with their answers"),
            };
            if !equal {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn validate_and_replay<E>(
        &self,
        facts: &dyn SymbolFacts,
        checkpoint: &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        if let Some(probe) = facts.untracked_view()
            && !self.matches(probe, checkpoint)?
        {
            return Ok(false);
        }
        self.matches(facts, checkpoint)
    }

    pub(crate) fn bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|(read, answer)| {
                let names = match read {
                    Read::Complete => 0,
                    Read::Member(_, name)
                    | Read::Captures(_, name)
                    | Read::Dispatches(_, name)
                    | Read::Subtype(_, _, name)
                    | Read::Template(_, name)
                    | Read::NoArguments(_, name) => name.len(),
                    Read::Asset(category, name) => category.len() + name.len(),
                };
                let retained = match answer {
                    Answer::Dispatches(Some(sites)) => sites
                        .iter()
                        .map(rules::ir::ScopeDispatch::retained_bytes)
                        .sum(),
                    Answer::Captures(Some(sites)) => sites
                        .iter()
                        .map(|site| {
                            std::mem::size_of_val(site)
                                + site.scope.len()
                                + site
                                    .receiver
                                    .as_ref()
                                    .map_or(0, |(kind, id)| kind.len() + id.len())
                        })
                        .sum(),
                    Answer::Template(Some(template)) => {
                        template.source.len().saturating_mul(8).saturating_add(
                            template
                                .program
                                .blocks
                                .iter()
                                .map(|b| b.len())
                                .sum::<usize>()
                                .saturating_mul(512),
                        )
                    }
                    _ => 0,
                };
                192usize.saturating_add(names).saturating_add(retained)
            })
            .sum()
    }
}

pub(crate) struct RecordingFacts<'a> {
    facts: &'a dyn SymbolFacts,
    reads: RefCell<Receipts>,
    local_memo: Arc<rules::template::TemplateMemo>,
}
impl<'a> RecordingFacts<'a> {
    pub(crate) fn new(facts: &'a dyn SymbolFacts) -> Self {
        Self {
            facts,
            reads: RefCell::new(Receipts::default()),
            local_memo: Arc::new(Default::default()),
        }
    }
    // A file can contain hundreds of calls to the same small set of callees.
    // The memo is allocated on demand and dropped before returning the HIR.
    pub(crate) fn for_file(facts: &'a dyn SymbolFacts) -> Self {
        if facts.shared_template_memo().is_some() {
            return Self::new(facts);
        }
        Self {
            facts,
            reads: RefCell::new(Receipts::default()),
            local_memo: Arc::new(rules::template::TemplateMemo::with_max_bytes(
                64 * 1024 * 1024,
            )),
        }
    }

    pub(crate) fn finish(self) -> Receipts {
        self.reads.into_inner()
    }
    // One recorder observes one immutable view. Repeated boolean requests
    // count towards the replay threshold, but the first lookup already
    // registered this exact dependency (including a negative answer).
    fn boolean(&self, key: Read, query: impl FnOnce() -> bool) -> bool {
        let mut reads = self.reads.borrow_mut();
        reads.lookups = reads.lookups.saturating_add(1);
        let value = reads
            .entries
            .entry(key)
            .or_insert_with(|| Answer::Bool(query()));
        let Answer::Bool(value) = value else {
            unreachable!("boolean receipt")
        };
        *value
    }

    fn record(&self, read: Read, answer: Answer) {
        let mut reads = self.reads.borrow_mut();
        reads.lookups = reads.lookups.saturating_add(1);
        reads.entries.insert(read, answer);
    }
}
impl SymbolFacts for RecordingFacts<'_> {
    fn scope_dispatches(&self, ty: TypeId, name: &str) -> Option<Vec<rules::ir::ScopeDispatch>> {
        let sites = self.facts.scope_dispatches(ty, name);
        self.record(
            Read::Dispatches(ty, name.into()),
            Answer::Dispatches(sites.clone()),
        );
        sites
    }
    fn scope_captures(&self, ty: TypeId, name: &str) -> Option<Vec<rules::ir::ScopeCapture>> {
        let sites = self.facts.scope_captures(ty, name);
        self.record(
            Read::Captures(ty, name.into()),
            Answer::Captures(sites.clone()),
        );
        sites
    }
    fn untracked_view(&self) -> Option<&dyn SymbolFacts> {
        Some(self.facts.untracked_view().unwrap_or(self.facts))
    }
    fn shared_template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        self.facts.shared_template_memo()
    }
    fn entry_scope_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        self.facts.entry_scope_memo()
    }
    fn template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        // This private memo starts empty and never leaves the recording view.
        // Every hit therefore has its cold reads in this recorder's receipt.
        Some(self.local_memo.clone())
    }
    // Validated shared hits replay their receipts through this recorder.
    // These methods record
    // every observable answer, including negative lookups and absent templates.
    fn facts_complete(&self) -> bool {
        self.boolean(Read::Complete, || self.facts.facts_complete())
    }
    fn type_member(&self, ty: TypeId, name: &str) -> bool {
        self.boolean(Read::Member(ty, name.into()), || {
            self.facts.type_member(ty, name)
        })
    }
    fn type_subtype_member(&self, ty: TypeId, subtype: Symbol, name: &str) -> bool {
        self.boolean(Read::Subtype(ty, subtype, name.into()), || {
            self.facts.type_subtype_member(ty, subtype, name)
        })
    }
    fn template(&self, ty: TypeId, name: &str) -> Option<Arc<rules::template::Template>> {
        let value = self.facts.template(ty, name);
        self.record(
            Read::Template(ty, name.into()),
            Answer::Template(value.clone()),
        );
        value
    }
    fn asset_member(&self, category: &str, name: &str) -> Option<bool> {
        let value = self.facts.asset_member(category, name);
        self.record(
            Read::Asset(category.into(), name.into()),
            Answer::Optional(value),
        );
        value
    }
    fn template_accepts_no_arguments(
        &self,
        ty: TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        let value = self
            .facts
            .template_accepts_no_arguments(ty, name, checkpoint);
        self.record(Read::NoArguments(ty, name.into()), Answer::Optional(value));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Facts {
        member: Cell<bool>,
        complete: Cell<bool>,
    }
    impl SymbolFacts for Facts {
        fn facts_complete(&self) -> bool {
            self.complete.get()
        }
        fn type_member(&self, _: TypeId, _: &str) -> bool {
            self.member.get()
        }
    }
    struct Tracked<'a> {
        facts: &'a Facts,
        reads: RefCell<Vec<String>>,
    }
    impl SymbolFacts for Tracked<'_> {
        fn untracked_view(&self) -> Option<&dyn SymbolFacts> {
            Some(self.facts)
        }
        fn facts_complete(&self) -> bool {
            self.facts.facts_complete()
        }
        fn type_member(&self, ty: TypeId, name: &str) -> bool {
            self.reads.borrow_mut().push(name.into());
            self.facts.type_member(ty, name)
        }
    }

    #[test]
    fn file_snapshots_check_misses_cancellation_and_indirect_reads() {
        let ir = game::eu4::first_party_ir().unwrap();
        let ty = ir.type_by_name("country_tag").unwrap();
        let facts = Facts {
            member: Cell::new(false),
            complete: Cell::new(true),
        };
        let mut file = crate::lower(
            parser::parse(parser::FileFormat::Script, ""),
            &rules::RuleSet::from_ir_catalog(&ir),
        );
        assert!(file.symbol_read_snapshot(0).is_none());
        let recording = RecordingFacts::for_file(&facts);
        for _ in 0..4 {
            assert!(!recording.type_member(ty, "XXX"));
        }
        file.symbol_reads = Some(Arc::new(recording.finish()));
        assert!(file.symbol_read_snapshot(5).is_none());
        let snapshot = file.symbol_read_snapshot(4).unwrap();
        assert!(snapshot.retained_bytes() > 0);
        assert!(snapshot.matches(&facts, &mut || Ok::<(), ()>(())).unwrap());
        assert_eq!(
            snapshot.matches(&facts, &mut || Err("cancelled")),
            Err("cancelled")
        );
        facts.member.set(true);
        assert!(!snapshot.matches(&facts, &mut || Ok::<(), ()>(())).unwrap());

        // A wrapper can switch to a different nested definition without
        // changing its verdict. The dependency set must still be rebuilt.
        let recording = RecordingFacts::for_file(&facts);
        recording.template_accepts_no_arguments(ty, "wrapper", &mut || false);
        file.symbol_reads = Some(Arc::new(recording.finish()));
        assert!(file.symbol_read_snapshot(0).is_none());
    }

    #[test]
    fn receipts_replay_negative_reads_and_do_not_publish_failed_probes() {
        let ir = game::eu4::first_party_ir().unwrap();
        let ty = ir.type_by_name("country_tag").unwrap();
        let facts = Facts {
            member: Cell::new(false),
            complete: Cell::new(true),
        };
        let tracked = Tracked {
            facts: &facts,
            reads: Default::default(),
        };
        let recording = RecordingFacts::new(&tracked);
        assert!(!recording.type_member(ty, "missing"));
        assert!(!recording.type_member(ty, "missing"));
        assert!(recording.facts_complete());
        let private = recording.template_memo().unwrap();
        private.insert("private".into(), Arc::new(true), 1);
        assert!(
            recording
                .template_memo()
                .unwrap()
                .get::<bool>("private")
                .is_some()
        );
        assert!(
            RecordingFacts::new(&tracked)
                .template_memo()
                .unwrap()
                .get::<bool>("private")
                .is_none()
        );
        assert!(recording.shared_template_memo().is_none());
        let receipts = recording.finish();
        assert_eq!(receipts.lookups, 3);
        assert_eq!(&*tracked.reads.borrow(), &["missing"]);
        tracked.reads.borrow_mut().clear();
        assert!(
            receipts
                .validate_and_replay::<()>(&tracked, &mut || Ok(()))
                .unwrap()
        );
        assert_eq!(&*tracked.reads.borrow(), &["missing"]);
        facts.member.set(true);
        tracked.reads.borrow_mut().clear();
        assert!(
            !receipts
                .validate_and_replay::<()>(&tracked, &mut || Ok(()))
                .unwrap()
        );
        assert!(tracked.reads.borrow().is_empty());
        let speculative = RecordingFacts::new(&tracked);
        assert!(
            !receipts
                .validate_and_replay(&speculative, &mut || Ok::<(), ()>(()))
                .unwrap()
        );
        assert!(speculative.finish().entries.is_empty());
        assert!(tracked.reads.borrow().is_empty());
        facts.member.set(false);
        facts.complete.set(false);
        assert!(
            !receipts
                .validate_and_replay::<()>(&tracked, &mut || Ok(()))
                .unwrap()
        );
        facts.complete.set(true);
        assert!(
            receipts
                .validate_and_replay(&tracked, &mut || Err(()))
                .is_err()
        );
        assert!(tracked.reads.borrow().is_empty());
    }
}
