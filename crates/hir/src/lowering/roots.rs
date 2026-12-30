//! Reuses closed top-level bodies after validating caller context and all reads.
//! Source-relative deltas never carry the containing document's root range.
use super::*;
use crate::checking::ContainerRanges;
use std::{collections::BTreeSet, sync::Arc};

pub(super) struct RootMemo {
    memo: rules::template::TemplateMemo,
    #[cfg(test)]
    hits: std::sync::atomic::AtomicUsize,
}
pub(super) fn for_facts(facts: &dyn SymbolFacts) -> Option<Arc<RootMemo>> {
    const KEY: &str = "hir:root-bodies";
    const BYTES: usize = 64 * 1024 * 1024;
    let shared = facts.shared_template_memo()?;
    if let Some(memo) = shared.get(KEY) {
        return Some(memo);
    }
    let memo = Arc::new(RootMemo {
        memo: rules::template::TemplateMemo::with_max_bytes(BYTES),
        #[cfg(test)]
        hits: Default::default(),
    });
    shared.insert(KEY.into(), memo.clone(), BYTES);
    Some(shared.get(KEY).unwrap_or(memo))
}
#[derive(Clone)]
pub(super) struct Session {
    pub(super) shared: Arc<RootMemo>,
    errors: ContainerRanges,
    local_reads: std::cell::RefCell<Option<LocalCapture>>,
}

pub(super) enum Probe {
    Reuse(Replay),
    Record(Box<Capture>),
}

fn closed_root(source: &ParsedFile, p: &HirProperty, errors: &ContainerRanges) -> bool {
    p.operator.is_some()
        && p.value_range.is_some()
        && !errors.touches(p.range)
        && (p.scalar.is_some()
            || p.value_range
                .and_then(|r| source.text(r))
                .is_some_and(|text| {
                    let text = text.trim();
                    text.starts_with('{') && text.ends_with('}')
                }))
}
fn bucket(path: &LogicalPath, schema: SchemaId, text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    path.as_str().hash(&mut hash);
    schema.hash(&mut hash);
    text.hash(&mut hash);
    format!("{:x}", hash.finish())
}
struct Key {
    path: LogicalPath,
    text: Arc<str>,
    range: TextRange,
    schema: SchemaId,
    subtypes: SubtypeSet,
    state: ScopeState,
    local_reads: Vec<LocalRead>,
    coverage: crate::analysis::AnalysisCoverage,
    flags: (bool, bool, bool),
    retain: bool,
    depth: usize,
}
fn flags(out: &IrFacts) -> (bool, bool, bool) {
    (
        out.pattern_ambiguous.get(),
        out.pattern_search_incomplete.get(),
        out.symbol_facts_dependency.get(),
    )
}
fn inside(outer: TextRange, inner: TextRange) -> bool {
    outer.start() <= inner.start() && inner.end() <= outer.end()
}
struct Starts {
    fields: usize,
    scopes: usize,
    schemas: usize,
    definitions: usize,
    attributes: usize,
    references: usize,
    bindings: usize,
    overloads: usize,
    guards: usize,
}
pub(super) struct Capture {
    key: Key,
    bucket: String,
    starts: Starts,
    forks: usize,
}
struct Entry {
    key: Key,
    delta: Delta,
    reads: crate::memo::Receipts,
    bytes: usize,
}
struct Entries(Vec<Arc<Entry>>);
pub(super) struct Replay {
    entry: Arc<Entry>,
    start: u32,
}
struct Delta {
    fields: Vec<FieldFact>,
    scopes: Vec<ScopeFact>,
    schemas: Vec<SchemaFact>,
    definitions: Vec<HirDefinition>,
    attributes: Vec<crate::DefinitionAttributes>,
    references: Vec<HirReference>,
    bindings: Vec<HirReference>,
    overloads: Vec<crate::block_checking::OverloadFact>,
    guards: Vec<(TextRange, Option<TextRange>)>,
    metadata: Metadata,
    seen: Vec<(u32, u32)>,
}
// These are append-only summaries, never semantic dispatch inputs. Analyze
// each root with a fresh summary and merge its prefix back after caching. An
// earlier incomplete root must neither poison nor be erased by a later hit.
pub(super) struct Metadata {
    coverage: crate::analysis::AnalysisCoverage,
    flags: (bool, bool, bool),
}
impl Metadata {
    pub(super) fn take(out: &mut IrFacts) -> Self {
        Self {
            coverage: std::mem::take(&mut out.analysis_coverage),
            flags: (
                out.pattern_ambiguous.replace(false),
                out.pattern_search_incomplete.replace(false),
                out.symbol_facts_dependency.replace(false),
            ),
        }
    }
    pub(super) fn restore(&self, out: &mut IrFacts) {
        out.analysis_coverage.merge(&self.coverage);
        out.pattern_ambiguous
            .set(out.pattern_ambiguous.get() || self.flags.0);
        out.pattern_search_incomplete
            .set(out.pattern_search_incomplete.get() || self.flags.1);
        out.symbol_facts_dependency
            .set(out.symbol_facts_dependency.get() || self.flags.2);
    }
}
// Store only the local membership answers that the root inspected. Absence
// differs from a local definition with the wrong subtype: only absence
// falls through to the workspace. A name defined inside the body can
// conservatively miss validation against the pre-body table.
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct LocalRead {
    ty: TypeId,
    subtype: Option<rules::ir::Symbol>,
    name: Box<str>,
    answer: Option<bool>,
}

#[derive(Clone)]
struct LocalCapture {
    definitions: usize,
    reads: Vec<LocalRead>,
}

// Tiny roots are cheaper to revisit than to retain in a long file.
const MAX_LOCAL_INPUTS: usize = 128;
// Bound temporary capture separately from the byte limits of a stored
// body. Repeated pattern checks often ask the same set of questions.
const MAX_LOCAL_READS: usize = 2048;

fn cacheable(out: &IrFacts, seen: &BTreeSet<(u32, u32)>, range: TextRange) -> bool {
    (range.len() >= 128
        || out.local_definitions.sites.len() + out.local_definitions.subtypes.len()
            <= MAX_LOCAL_INPUTS)
        && seen
            .range((range.start(), 0)..(range.end(), 0))
            .next()
            .is_none()
}

impl Session {
    pub(super) fn new(shared: Arc<RootMemo>, source: &ParsedFile) -> Self {
        Self {
            shared,
            local_reads: Default::default(),
            errors: ContainerRanges::new(source.errors().iter().map(|error| error.range).collect()),
        }
    }

    pub(super) fn record_local(
        &self,
        ir: &RulesIr,
        out: &IrFacts,
        ty: TypeId,
        subtype: Option<rules::ir::Symbol>,
        name: &str,
        answer: Option<bool>,
    ) {
        let mut capture = self.local_reads.borrow_mut();
        let Some(record) = capture.as_mut() else {
            return;
        };
        // A positive answer supplied by the already-visited part of this
        // root is independent of the incoming table. Limit the search so
        // repeated lookups in a large body cannot cause quadratic work.
        if answer == Some(true)
            && subtype.is_none()
            && out
                .definitions
                .get(record.definitions..)
                .is_some_and(|defs| {
                    defs.iter().rev().take(16).any(|d| {
                        d.name.eq_ignore_ascii_case(name)
                            && d.kind
                                .eq_ignore_ascii_case(ir.strings().resolve(ir.type_info(ty).name))
                    })
                })
        {
            return;
        }
        if record.reads.last().is_some_and(|r| {
            r.ty == ty && r.subtype == subtype && r.answer == answer && r.name.as_ref() == name
        }) {
            return;
        }
        if record.reads.len() >= MAX_LOCAL_READS || name.len() > 256 {
            *capture = None;
        } else {
            record.reads.push(LocalRead {
                ty,
                subtype,
                name: name.into(),
                answer,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn probe(
        &self,
        ir: &RulesIr,
        path: &LogicalPath,
        source: &ParsedFile,
        p: &HirProperty,
        schema: SchemaId,
        subtypes: &SubtypeSet,
        state: &ScopeState,
        out: &IrFacts,
        seen: &BTreeSet<(u32, u32)>,
        facts: &dyn SymbolFacts,
    ) -> Option<Probe> {
        if !cacheable(out, seen, p.range) || !closed_root(source, p, &self.errors) {
            return None;
        }
        let text = source.text(p.range)?;
        if text.len() > 128 * 1024 {
            return None;
        }
        let bucket = bucket(path, schema, text);
        let entries = self.shared.memo.get::<Entries>(&bucket);
        for entry in entries.iter().flat_map(|entries| &entries.0) {
            let key = &entry.key;
            if key.path != *path
                || key.text.as_ref() != text
                || key.schema != schema
                || key.subtypes != *subtypes
                || key.state != *state
                || key
                    .local_reads
                    .iter()
                    .any(|r| out.local_member(ir, r.ty, r.subtype, &r.name) != r.answer)
                || key.coverage != out.analysis_coverage
                || key.flags != flags(out)
                || key.retain != out.retain_validation_facts
                || key.depth != out.query_depth
            {
                continue;
            }
            if !entry
                .reads
                .validate_and_replay(facts, &mut || Ok::<(), std::convert::Infallible>(()))
                .expect("infallible checkpoint")
            {
                continue;
            }
            debug_assert_eq!(key.range.len(), p.range.len());
            #[cfg(test)]
            self.shared
                .hits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Some(Probe::Reuse(Replay {
                entry: Arc::clone(entry),
                start: p.range.start(),
            }));
        }
        self.local_reads.replace(Some(LocalCapture {
            definitions: out.definitions.len(),
            reads: Vec::new(),
        }));
        Some(Probe::Record(Box::new(Capture {
            bucket,
            key: Key {
                path: path.clone(),
                text: Arc::from(text),
                range: p.range,
                schema,
                subtypes: subtypes.clone(),
                state: state.clone(),
                local_reads: Vec::new(),
                coverage: out.analysis_coverage.clone(),
                flags: flags(out),
                retain: out.retain_validation_facts,
                depth: out.query_depth,
            },
            starts: Starts {
                fields: out.field_facts.len(),
                scopes: out.scope_facts.len(),
                schemas: out.schema_facts.len(),
                definitions: out.definitions.len(),
                attributes: out.definition_attributes.len(),
                references: out.references.len(),
                bindings: out.binding_references.len(),
                overloads: out.overload_facts.len(),
                guards: out.runtime_parameter_guards.len(),
            },
            forks: out.fork_generation,
        })))
    }

    pub(super) fn remember(
        &self,
        mut capture: Box<Capture>,
        out: &IrFacts,
        seen: &BTreeSet<(u32, u32)>,
        reads: crate::memo::Receipts,
    ) {
        let Some(local_reads) = self.local_reads.take() else {
            return;
        };

        // Forks sort cumulative schema tables. Cache only append-only bodies.
        if capture.forks != out.fork_generation
            || capture.key.depth != out.query_depth
            || !out.analysis_coverage.is_complete()
        {
            return;
        }
        let mut local = local_reads.reads;
        if local.len() > 8 {
            local.sort_unstable();
            local.dedup();
            local.shrink_to_fit();
        }
        capture.key.local_reads = local;
        let st = capture.starts;
        let delta = Delta {
            fields: out.field_facts[st.fields..].to_vec(),
            scopes: out.scope_facts[st.scopes..].to_vec(),
            schemas: out.schema_facts[st.schemas..].to_vec(),
            definitions: out.definitions[st.definitions..].to_vec(),
            attributes: out.definition_attributes[st.attributes..].to_vec(),
            references: out.references[st.references..].to_vec(),
            bindings: out.binding_references[st.bindings..].to_vec(),
            overloads: out.overload_facts[st.overloads..].to_vec(),
            guards: out.runtime_parameter_guards[st.guards..].to_vec(),
            metadata: Metadata {
                coverage: out.analysis_coverage.clone(),
                flags: flags(out),
            },
            seen: seen
                .range((capture.key.range.start(), 0)..(capture.key.range.end(), 0))
                .copied()
                .collect(),
        };
        if !delta.within(capture.key.range) {
            return;
        }
        let inputs = capture
            .key
            .local_reads
            .iter()
            .map(|r| r.name.len() + 96)
            .sum::<usize>();
        let count = delta.fields.len()
            + delta.scopes.len()
            + delta.schemas.len()
            + delta.definitions.len()
            + delta.attributes.len()
            + delta.references.len()
            + delta.bindings.len()
            + delta.overloads.len()
            + delta.guards.len()
            + delta.seen.len();
        let bytes = capture
            .key
            .text
            .len()
            .saturating_mul(8)
            .saturating_add(inputs)
            .saturating_add(count.saturating_mul(2048))
            .saturating_add(reads.bytes());
        if bytes > 16 * 1024 * 1024 {
            return;
        }
        let mut entries = self
            .shared
            .memo
            .get::<Entries>(&capture.bucket)
            .map_or_else(Vec::new, |entries| entries.0.clone());
        if entries.len() >= 2 {
            entries.remove(0);
        }
        entries.push(Arc::new(Entry {
            key: capture.key,
            delta,
            reads,
            bytes,
        }));
        let bytes = entries
            .iter()
            .fold(0usize, |sum, entry| sum.saturating_add(entry.bytes));
        self.shared
            .memo
            .replace(capture.bucket, Arc::new(Entries(entries)), bytes);
    }
}
impl Delta {
    fn within(&self, range: TextRange) -> bool {
        self.fields.iter().all(|f| inside(range, f.range))
            && self.scopes.iter().all(|f| inside(range, f.range))
            && self.schemas.iter().all(|f| inside(range, f.range))
            && self
                .definitions
                .iter()
                .all(|d| inside(range, d.range) && inside(range, d.selection_range))
            && self
                .attributes
                .iter()
                .all(|a| inside(range, a.definition_range))
            && self
                .references
                .iter()
                .chain(&self.bindings)
                .all(|r| inside(range, r.range))
            && self
                .overloads
                .iter()
                .all(|f| inside(range, f.range) && inside(range, f.container))
            && self
                .guards
                .iter()
                .all(|(r, g)| inside(range, *r) && g.is_none_or(|g| inside(range, g)))
    }
}

// Clone directly into the result. The cache entry stays immutable even
// when the same body is reused at several offsets in one document.
fn append<'a, T: Clone>(output: &'a mut Vec<T>, facts: &[T]) -> &'a mut [T] {
    let start = output.len();
    output.extend_from_slice(facts);
    &mut output[start..]
}

impl Replay {
    pub(super) fn apply(self, out: &mut IrFacts, seen: &mut BTreeSet<(u32, u32)>) {
        let delta = &self.entry.delta;
        let fields = append(&mut out.field_facts, &delta.fields);
        let scopes = append(&mut out.scope_facts, &delta.scopes);
        let schemas = append(&mut out.schema_facts, &delta.schemas);
        let definitions = append(&mut out.definitions, &delta.definitions);
        let attributes = append(&mut out.definition_attributes, &delta.attributes);
        let references = append(&mut out.references, &delta.references);
        let bindings = append(&mut out.binding_references, &delta.bindings);
        let overloads = append(&mut out.overload_facts, &delta.overloads);
        let guards = append(&mut out.runtime_parameter_guards, &delta.guards);
        let old = self.entry.key.range.start();
        if old == self.start {
            seen.extend(delta.seen.iter().copied());
        } else {
            // Delta::within and the range selection for seen bound all
            // offsets to the old body. The matched text has identical length.
            let point = |p: u32| (p - old) + self.start;
            let range = |r: TextRange| {
                TextRange::new(point(r.start()), point(r.end()))
                    .expect("ordered range within matched body")
            };
            for f in fields {
                f.range = range(f.range);
            }
            for f in scopes {
                f.range = range(f.range);
            }
            for f in schemas {
                f.range = range(f.range);
            }
            for f in &mut *definitions {
                f.range = range(f.range);
                f.selection_range = range(f.selection_range);
            }
            for f in &mut *attributes {
                f.definition_range = range(f.definition_range);
            }
            for f in references.iter_mut().chain(bindings) {
                f.range = range(f.range);
            }
            for f in overloads {
                f.range = range(f.range);
                f.container = range(f.container);
            }
            for (r, g) in guards {
                *r = range(*r);
                *g = g.map(range);
            }
            seen.extend(
                delta
                    .seen
                    .iter()
                    .map(|&(position, kind)| (point(position), kind)),
            );
        }
        for d in definitions {
            out.local_definitions.insert(d);
        }
        for a in attributes {
            out.local_definitions.insert_attributes(a);
        }
        delta.metadata.restore(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    struct Facts {
        shared: bool,
        member: Cell<bool>,
        template: Option<(TypeId, Arc<crate::Template>)>,
        memo: Arc<rules::template::TemplateMemo>,
    }
    impl SymbolFacts for Facts {
        fn shared_template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
            self.shared.then(|| self.memo.clone())
        }
        fn type_member(&self, kind: TypeId, name: &str) -> bool {
            if name.eq_ignore_ascii_case("cycle") {
                return self.template.as_ref().is_some_and(|(ty, _)| *ty == kind);
            }
            self.member.get()
        }
        fn template(&self, kind: TypeId, name: &str) -> Option<Arc<crate::Template>> {
            self.template
                .as_ref()
                .filter(|(ty, _)| *ty == kind && name.eq_ignore_ascii_case("cycle"))
                .map(|(_, template)| template.clone())
        }
    }
    #[test]
    fn changed_local_answers_reject_a_cached_body_but_unrelated_names_do_not() {
        let raw = serde_json::json!({
            "files":{"samples":{"path":"sample","root":"root"}},
            "types":{"entity":{"subtypes":{"special":{}}}},
            "schemas":{
                "root":{"fields":{
                    "special":{"body":"record","card":"0..*","def":{"type":"entity.special","name":"field:id"}},
                    "normal":{"body":"record","card":"0..*","def":{"type":"entity","name":"field:id"}},
                    "use":{"body":"query","card":"0..*"}
                }},
                "record":{"fields":{"id":{"value":"scalar","card":"1"}}},
                "query":{"patterns":[{"key":"ref<entity.special>","value":"bool","card":"0..*"}]}
            }
        });
        let ir = rules::lower::lower(
            &[("sample.json".into(), serde_json::from_value(raw).unwrap())],
            Default::default(),
        )
        .unwrap();
        let rules = rules::RuleSet::from_ir_catalog(&ir);
        let path = LogicalPath::parse("sample/check.txt").unwrap();
        let mut facts = Facts {
            shared: true,
            member: Cell::new(false),
            template: None,
            memo: Arc::new(rules::template::TemplateMemo::with_max_bytes(
                128 * 1024 * 1024,
            )),
        };
        let memo = for_facts(&facts).unwrap();
        let run = |facts: &Facts, prefix: &str| {
            let source = format!("{prefix} use = {{ signal = yes }}");
            crate::lower_shared_with_ir_and_facts(
                Arc::new(parser::parse(parser::FileFormat::Script, &source)),
                &path,
                &rules,
                &ir.game.profile,
                &ir,
                facts,
            )
        };
        for (prefix, hit) in [
            ("normal = { id = unrelated }", false),
            ("normal = { id = different }", true),
            ("normal = { id = SIGNAL }", false),
            ("special = { id = Signal }", false),
            ("special = { id = signal } normal = { id = z }", true),
            ("special = { id = x }", false),
        ] {
            let before = memo.hits.load(std::sync::atomic::Ordering::Relaxed);
            let reused = run(&facts, prefix);
            assert_eq!(
                memo.hits.load(std::sync::atomic::Ordering::Relaxed) > before,
                hit,
                "{prefix}"
            );
            facts.shared = false;
            assert_eq!(reused, run(&facts, prefix), "{prefix}");
            facts.shared = true;
        }
    }

    #[test]
    fn unchanged_roots_rebase_exactly_and_revalidate_local_and_workspace_inputs() {
        let ir = game::eu4::first_party_ir().unwrap();
        let rules = game::eu4::runtime_rules().unwrap();
        let profile = game::eu4::profile();
        let path = LogicalPath::parse("events/roots.txt").unwrap();
        let mut facts = Facts {
            shared: true,
            member: Cell::new(false),
            template: None,
            memo: Arc::new(rules::template::TemplateMemo::with_max_bytes(
                128 * 1024 * 1024,
            )),
        };
        let source = "country_event = { id = first immediate = { add_stability = VALUE } } country_event = { id = second trigger = { religion = faith } immediate = { add_prestige = 1 } }";
        let run = |facts: &Facts, source: &str| {
            crate::lower_shared_with_ir_and_facts(
                Arc::new(parser::parse(parser::FileFormat::Script, source)),
                &path,
                &rules,
                &profile,
                &ir,
                facts,
            )
        };
        run(&facts, &source.replace("VALUE", "1"));
        let memo = for_facts(&facts).unwrap();
        for value in ["1000", "-2", "3"] {
            let source = source.replace("VALUE", value);
            let reused = run(&facts, &source);
            facts.shared = false;
            let fresh = run(&facts, &source);
            assert_eq!(reused, fresh, "{value}");
            facts.shared = true;
        }
        assert!(
            memo.hits.load(std::sync::atomic::Ordering::Relaxed) >= 3,
            "unchanged second roots must use the cache"
        );
        // Replay one entry before and after its recorded offset. The next
        // hit at its original offset must still have unmodified locations.
        let body = "country_event = { id = repeated immediate = { country_event = { id = first days = 2 } } }";
        let padded = format!("# offset\r\n{body}");
        run(&facts, &padded);
        let before = memo.hits.load(std::sync::atomic::Ordering::Relaxed);
        for text in [format!("{body}\r\n{body}"), padded] {
            let reused = run(&facts, &text);
            facts.shared = false;
            assert_eq!(reused, run(&facts, &text));
            facts.shared = true;
        }
        assert!(memo.hits.load(std::sync::atomic::Ordering::Relaxed) >= before + 3);
        facts.member.set(true);
        let definition = crate::lower_shared_with_ir(
            Arc::new(parser::parse(
                parser::FileFormat::Script,
                "cycle={cycle={ARG=$ARG$}}",
            )),
            &LogicalPath::parse("common/scripted_effects/cycle.txt").unwrap(),
            &rules,
            &profile,
            &ir,
        );
        facts.template = Some((
            ir.type_by_name("scripted_effect").unwrap(),
            Arc::new(definition.dynamic_templates()[0].clone()),
        ));
        let incomplete = source.replace("add_stability = VALUE", "cycle = { ARG=one }");
        let original = run(&facts, &incomplete);
        assert!(!original.analysis_coverage().is_complete());
        let hits = memo.hits.load(std::sync::atomic::Ordering::Relaxed);
        for replacement in ["cycle = { ARG=two }", "cycle = { ARG=three }"] {
            let changed = incomplete.replace("cycle = { ARG=one }", replacement);
            let reused = run(&facts, &changed);
            facts.shared = false;
            let fresh = run(&facts, &changed);
            assert_eq!(reused, fresh, "earlier incomplete root: {replacement}");
            facts.shared = true;
        }
        assert!(memo.hits.load(std::sync::atomic::Ordering::Relaxed) >= hits + 2);
        let large = (0..MAX_LOCAL_INPUTS + 12)
            .map(|i| {
                format!("country_event = {{ id = large.{i} immediate = {{ add_prestige = 1 }} }}\n")
            })
            .collect::<String>();
        run(&facts, &large);
        let hits = memo.hits.load(std::sync::atomic::Ordering::Relaxed);
        let edited = large + "country_event = { id = tail }";
        let reused = run(&facts, &edited);
        let reused_count = memo.hits.load(std::sync::atomic::Ordering::Relaxed) - hits;
        assert!((1..=MAX_LOCAL_INPUTS + 1).contains(&reused_count));
        facts.shared = false;
        assert_eq!(reused, run(&facts, &edited));
        facts.shared = true;
        for (member, value) in [
            (true, "1000"),
            (false, "set_country_flag = local"),
            (true, "300"),
        ] {
            facts.member.set(member);
            let source = if value.contains('=') {
                source.replace("add_stability = VALUE", value)
            } else {
                source.replace("VALUE", value)
            };
            let reused = run(&facts, &source);
            facts.shared = false;
            let fresh = run(&facts, &source);
            assert_eq!(reused, fresh, "workspace/local membership changed: {value}");
            facts.shared = true;
        }
    }
}
