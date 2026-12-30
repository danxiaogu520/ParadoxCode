//! Reuse independent top-level properties in an unchanged rules context.
//! Workspace replay covers every root that read a name. During an edit of a
//! no-workspace base, later roots may also retain their facts when the
//! changed property preserves the local names and subtype memberships.
use super::{IrFacts, LogicalPath, RootRule, RulesIr, SymbolFacts, TextRange, uses_ordinal_names};
use crate::incremental::Shift;
use crate::{HirFile, model::SemanticFacts};
use std::sync::Weak;

#[derive(Clone, Default)]
pub(super) struct BaseLookups {
    pub(super) receipts: crate::memo::Receipts,
    current: usize,
    first_dependency: Option<usize>,
    roots: Option<(usize, usize)>,
}

impl BaseLookups {
    pub(super) fn start_root(&mut self, index: usize, dependent: bool) {
        if dependent {
            self.first_dependency.get_or_insert(self.current);
        }
        self.current = index;
    }

    pub(super) fn record_root(&mut self) {
        let first = self.roots.map_or(self.current, |(first, _)| first);
        self.roots = Some((first, self.current));
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RootInputs {
    owner: Weak<RulesIr>,
    reads: Reads,
}

#[derive(Clone, Copy, Debug)]
enum Reads {
    Direct(Option<(usize, usize)>),
    // Earliest root after which a base requires full workspace replay.
    Dependent(usize),
}

impl IrFacts {
    // Capture before finish_base_reads folds the direct misses into the
    // dependency flag. All other reads require normal whole-file replay.
    pub(crate) fn root_inputs(&self, ir: &RulesIr, count: usize) -> Option<RootInputs> {
        if count < 128 || self.fork_generation != 0 || self.ordinal_index.is_some() {
            return None;
        }
        let base = self.base_misses.as_ref()?.borrow();
        let reads = if self.symbol_facts_dependency.get() {
            Reads::Dependent(base.first_dependency.unwrap_or(base.current))
        } else {
            Reads::Direct(base.roots)
        };
        Some(RootInputs {
            reads,
            owner: ir.prepared_owner()?,
        })
    }
}

pub(crate) struct Plan<'a> {
    facts: &'a SemanticFacts,
    first: usize,
    last: usize,
    region: TextRange,
    shift: Option<Shift>,
    dependent_prefix: Option<usize>,
}

impl<'a> Plan<'a> {
    pub(crate) fn workspace(
        base: &'a HirFile,
        ir: &RulesIr,
        path: &LogicalPath,
        facts: &dyn SymbolFacts,
    ) -> Option<Self> {
        let Reads::Direct(Some(span)) = base.root_inputs.as_ref()?.reads else {
            return None;
        };
        let plan = Self::for_span(base, ir, path, span)?;
        facts.facts_complete().then_some(plan)
    }

    pub(crate) fn edited(
        base: &'a HirFile,
        ir: &RulesIr,
        path: &LogicalPath,
        shift: Shift,
    ) -> Option<Self> {
        let reads = base.root_inputs.as_ref()?.reads;
        // Properties are in pre-order. The nearest preceding top-level key
        // must contain the whole changed token, not just start before it.
        let limit = base
            .properties
            .partition_point(|p| p.key_range.start() <= shift.token.start());
        let root = base.properties[..limit].iter().rposition(|p| p.top_level)?;
        if !crate::range_within(shift.token, base.properties[root].range) {
            return None;
        }
        let span = match reads {
            Reads::Direct(Some((a, b))) => (a.min(root), b.max(root)),
            Reads::Direct(None) => (root, root),
            // Only the unchanged prefix can certify that this edit cannot
            // remove the dependency or turn it into a short list of misses.
            Reads::Dependent(first) if first < root => (root, root),
            Reads::Dependent(_) => return None,
        };
        let mut plan = Self::for_span(base, ir, path, span)?;
        if shift.delta != 0 {
            plan.shift = Some(shift);
        }
        Some(plan)
    }

    fn for_span(
        base: &'a HirFile,
        ir: &RulesIr,
        path: &LogicalPath,
        (first, last): (usize, usize),
    ) -> Option<Self> {
        let inputs = base.root_inputs.as_ref()?;
        let prev = &base.facts;
        if !Weak::ptr_eq(&inputs.owner, &ir.prepared_owner()?)
            || base.logical_path() != Some(path)
            || base.has_workspace_reads()
            || base.syntax.format() != parser::FileFormat::Script
            || !base.syntax.errors().is_empty()
            || !base.unknown_constructs.is_empty()
            || !base.analysis_coverage().is_known()
            || !prev.overload_facts.is_empty()
            || !prev.dynamic_templates.is_empty()
            || !prev
                .runtime_parameter_guards
                .is_sorted_by_key(|g| g.0.start())
            || !prev.parameter_definitions.is_empty()
            || !prev.parameter_references.is_empty()
            || !base.parameter_conditionals.is_empty()
            || last - first > base.properties.len() / 2
        {
            return None;
        }
        let (_, file) = ir.file_rule(path)?;
        let RootRule::Schema(schema) = file.root else {
            return None;
        };
        let declaration = prev.schema_facts.first()?;
        if declaration.range != base.syntax.root().range()
            || declaration.schema != schema
            || ir.prepared_schema_queries(schema) != Some(false)
            || ir.schema(schema).items.is_some()
            || ir.schema(schema).reader.is_some()
            || uses_ordinal_names(ir, schema)
            || ir.fields(schema).iter().any(|id| {
                let f = ir.field(*id);
                f.repeat_as_reference || f.control.is_some()
            })
            || prev.definitions.iter().any(|d| {
                d.selection_range.is_empty() || !crate::range_within(d.selection_range, d.range)
            })
            || !prev
                .definition_attributes
                .is_sorted_by_key(|a| a.definition_range.start())
        {
            return None;
        }
        let a = base.properties.get(first)?;
        let b = base.properties.get(last)?;
        if !a.top_level || !b.top_level {
            return None;
        }
        Some(Self {
            facts: prev,
            shift: None,
            dependent_prefix: match inputs.reads {
                Reads::Dependent(first) => Some(first),
                Reads::Direct(_) => None,
            },
            first,
            last,
            region: TextRange::new(a.range.start(), b.range.end())?,
        })
    }

    pub(super) fn active<'i>(&self, indices: &'i [usize]) -> &'i [usize] {
        &indices[indices.partition_point(|i| *i < self.first)
            ..indices.partition_point(|i| *i <= self.last)]
    }

    pub(super) fn restore_prefix(&self, out: &mut IrFacts) {
        self.copy_side(out, self.region.start(), true);
        if let Some(first) = self.dependent_prefix
            && let Some(base) = &mut out.base_misses
        {
            out.symbol_facts_dependency.set(true);
            base.get_mut().first_dependency = Some(first);
        }
        for d in &out.definitions {
            out.local_definitions.insert(d);
        }
        for a in &out.definition_attributes {
            out.local_definitions.insert_attributes(a);
        }
    }

    pub(super) fn restore_suffix(&self, out: &mut IrFacts) -> Option<()> {
        if self.dependent_prefix.is_some() {
            // Later properties can inspect LocalDefinitions. The prefix was
            // copied verbatim, so compare exactly the names and subtype
            // inputs before appending anything that might depend on them.
            let old = self.facts;
            let defs = side(&old.definitions, self.region.end(), true, |d| {
                d.selection_range
            });
            let attrs = side(&old.definition_attributes, self.region.end(), true, |a| {
                a.definition_range
            });
            if defs.len() != out.definitions.len()
                || attrs.len() != out.definition_attributes.len()
                || defs
                    .iter()
                    .zip(&out.definitions)
                    .any(|(a, b)| a.kind != b.kind || a.name != b.name)
                || attrs
                    .iter()
                    .zip(&out.definition_attributes)
                    .any(|(a, b)| a.name != b.name || a.subtypes != b.subtypes)
            {
                return None;
            }
        }
        let guards = out.runtime_parameter_guards.len();
        let schema = out.schema_facts.len();
        let fields = out.field_facts.len();
        let scopes = out.scope_facts.len();
        let defs = out.definitions.len();
        let refs = out.references.len();
        let bindings = out.binding_references.len();
        let attrs = out.definition_attributes.len();
        self.copy_side(out, self.region.end(), false);
        // Active roots already have new positions. Only the copied suffix
        // still uses byte offsets from the previous revision.
        if let Some(shift) = &self.shift {
            for (r, guard) in &mut out.runtime_parameter_guards[guards..] {
                *r = shift.range(*r)?;
                if let Some(g) = guard {
                    *g = shift.range(*g)?;
                }
            }
            for f in &mut out.schema_facts[schema..] {
                f.range = shift.range(f.range)?;
            }
            for f in &mut out.field_facts[fields..] {
                f.range = shift.range(f.range)?;
            }
            for f in &mut out.scope_facts[scopes..] {
                f.range = shift.range(f.range)?;
            }
            for d in &mut out.definitions[defs..] {
                d.range = shift.range(d.range)?;
                d.selection_range = shift.range(d.selection_range)?;
            }
            for r in out.references[refs..]
                .iter_mut()
                .chain(&mut out.binding_references[bindings..])
            {
                r.range = shift.range(r.range)?;
            }
            for a in &mut out.definition_attributes[attrs..] {
                a.definition_range = shift.range(a.definition_range)?;
            }
        }
        Some(())
    }

    fn copy_side(&self, out: &mut IrFacts, at: u32, before: bool) {
        // The document-wide schema is emitted by lower(). All remaining
        // ordered rows belong to disjoint top-level property ranges.
        let old = self.facts;
        out.runtime_parameter_guards.extend_from_slice(side(
            &old.runtime_parameter_guards,
            at,
            before,
            |g| g.0,
        ));
        out.schema_facts
            .extend_from_slice(side(&old.schema_facts[1..], at, before, |f| f.range));
        out.field_facts
            .extend_from_slice(side(&old.field_facts, at, before, |f| f.range));
        out.scope_facts
            .extend_from_slice(side(&old.scope_facts, at, before, |f| f.range));
        out.definitions
            .extend_from_slice(side(&old.definitions, at, before, |d| d.selection_range));
        out.references
            .extend_from_slice(side(&old.references, at, before, |r| r.range));
        out.binding_references
            .extend_from_slice(side(&old.binding_references, at, before, |r| r.range));
        out.definition_attributes.extend_from_slice(side(
            &old.definition_attributes,
            at,
            before,
            |a| a.definition_range,
        ));
    }
}

fn side<T>(values: &[T], at: u32, before: bool, range: fn(&T) -> TextRange) -> &[T] {
    let cut = values.partition_point(|v| range(v).start() < at);
    if before {
        &values[..cut]
    } else {
        &values[cut..]
    }
}
