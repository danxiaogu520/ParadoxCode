//! Evidence available at the use site in addition to static register writes.
use super::*;
use rules::ir::{CallerRoot, DefSpec, FieldValue, PatternPart, ScopeDispatch, ScopeRef, Symbol};
use rules::source::{
    CAPTURE_DISPATCH, CAPTURE_GUARD, CAPTURE_PRELUDE, CAPTURE_RECEIVER, CAPTURE_TEST,
};

pub(super) fn has_capability(ir: &RulesIr, id: FieldId, name: &str) -> bool {
    ir.strings()
        .lookup_folded(name)
        .is_some_and(|symbol| ir.field(id).capabilities.contains(&symbol))
}

pub(super) fn dispatch(
    ir: &RulesIr,
    ty: TypeId,
    name: &str,
    subtype: Option<Symbol>,
) -> Option<Box<ScopeDispatch>> {
    let ty = ir.type_info(ty);
    (ty.track_callers && !name.is_empty() && !name.contains('$')).then(|| {
        Box::new(ScopeDispatch {
            target: (
                ir.strings().resolve(ty.name).to_owned(),
                ty.name_key(name).into_owned(),
            ),
            subtype: subtype.map(|s| ir.strings().resolve(s).to_owned()),
            root: CallerRoot::Unknown,
        })
    })
}

pub(super) fn caller(out: &IrFacts, state: &ScopeState, range: TextRange) -> CallerRoot {
    if let ScopeValue::Known(names) = &state.root
        && let [root] = names.as_ref()
        && !root.eq_ignore_ascii_case("any")
    {
        return CallerRoot::Known(root.to_string());
    }
    if out.has_templates()
        && let Some(owner) = out.definitions.iter().rev().find(|d| {
            d.range.start() <= range.start()
                && range.end() <= d.range.end()
                && out.template_kinds.contains(&d.kind.to_ascii_lowercase())
        })
    {
        return CallerRoot::Template(owner.kind.to_string(), owner.name.clone());
    }
    CallerRoot::Unknown
}

pub(super) fn record_caller(out: &mut IrFacts, start: usize, state: &ScopeState, range: TextRange) {
    let root = caller(out, state, range);
    for reference in &mut out.references[start..] {
        if let Some(dispatch) = &mut reference.dispatch {
            dispatch.root = root.clone();
        }
    }
}

/// A triggered-only event gets its FROM from the sender's ROOT, even if
/// a scope switch selected a different recipient. Follow scripted wrappers
/// only when all their visible callers agree. A list, unknown root, missing
/// edge or incompatible dispatch leaves the register open.
#[allow(clippy::too_many_arguments)]
pub(super) fn caller_scope(
    ir: &RulesIr,
    def: &DefSpec,
    schema: SchemaId,
    props: &[HirProperty],
    children: &[usize],
    range: TextRange,
    out: &IrFacts,
    facts: Option<&dyn SymbolFacts>,
) -> Option<ScopeValue> {
    let DefName::Field(key) = def.name else {
        return None;
    };
    let mut enabled = false;
    let mut ids = 0;
    for &child in children {
        let p = &props[child];
        if p.key.eq_ignore_ascii_case(ir.strings().resolve(key)) {
            ids += 1;
        }
        if let Some(field) = exact(ir, schema, p)
            && has_capability(ir, field, rules::source::FROM_CALLER)
        {
            if enabled || !p.scalar.as_ref()?.value.eq_ignore_ascii_case("yes") {
                return None;
            }
            enabled = true;
        }
    }
    if !enabled || ids != 1 {
        return None;
    }
    let kind = ir.strings().resolve(ir.type_info(def.type_id).name);
    let event = out
        .definitions
        .iter()
        .rev()
        .find(|d| d.range == range && d.kind.as_ref() == kind)?;
    out.symbol_facts_dependency.set(true);
    let facts = facts.filter(|f| f.facts_complete())?;
    let mut work = vec![(def.type_id, event.name.clone(), def.subtype)];
    let mut visited = std::collections::BTreeSet::new();
    let mut root = None;
    while let Some((ty, name, subtype)) = work.pop() {
        if !visited.insert((ty, name.clone())) {
            continue;
        }
        let calls = facts.scope_dispatches(ty, &name)?;
        if calls.is_empty() {
            return None;
        }
        for call in calls {
            if call.subtype.as_deref() != subtype.map(|s| ir.strings().resolve(s)) {
                return None;
            }
            match call.root {
                CallerRoot::Unknown => return None,
                CallerRoot::Template(kind, id) => work.push((ir.type_by_name(&kind)?, id, None)),
                CallerRoot::Known(scope) => {
                    if !ir
                        .scopes
                        .types
                        .contains(&ir.strings().lookup_folded(&scope)?)
                        || root.as_ref().is_some_and(|r| r != &scope)
                    {
                        return None;
                    }
                    root = Some(scope);
                }
            }
        }
    }
    root.as_deref().map(ScopeValue::known_single)
}

fn exact(ir: &RulesIr, schema: SchemaId, p: &HirProperty) -> Option<FieldId> {
    if p.operator.as_deref() != Some("=") || p.value_range.is_none() || p.key.contains('$') {
        return None;
    }
    let shape = if p.scalar.is_some() {
        Shape::Scalar
    } else {
        Shape::Block
    };
    let mut ids = ir.lookup_exact(schema, &p.key, shape);
    let id = ids.next()?;
    ids.next().is_none().then_some(id)
}

/// Only mandatory direct predicates constrain the entry. In particular a
/// condition inside OR, NOT or another scope, and the effect being checked,
/// cannot select one of the permitted callers. Keep the declared alternatives
/// when the requirements disagree.
pub(super) fn guarded_entry(
    ir: &RulesIr,
    schema: SchemaId,
    declared: &[Symbol],
    props: &[HirProperty],
    children: &[Vec<usize>],
    index: usize,
) -> Option<ScopeValue> {
    let mut possible = declared.to_vec();
    for &child in &children[index] {
        let Some(guard) = exact(ir, schema, &props[child]) else {
            continue;
        };
        if !has_capability(ir, guard, rules::source::ENTRY_GUARD) {
            continue;
        }
        let body = ir.child(guard, schema)?;
        for &test in &children[child] {
            let Some(id) = exact(ir, body, &props[test]) else {
                continue;
            };
            let field = ir.field(id);
            if field.control.is_none()
                && let Some(scope) = &field.scope
                && !scope.scopes_in.is_empty()
            {
                possible.retain(|actual| {
                    scope
                        .scopes_in
                        .iter()
                        .any(|expected| ir.scopes_compatible(*actual, *expected))
                });
            }
        }
    }
    (!possible.is_empty() && possible.len() < declared.len())
        .then(|| ScopeValue::known(possible.iter().map(|s| ir.strings().resolve(*s).to_owned())))
}

/// Only the direct body of a designated choice inherits a handoff. Descending
/// into another field does not expose its siblings or neighbouring choices.
#[derive(Clone, Copy)]
pub(super) struct Receiver {
    schema: SchemaId,
    index: usize,
}

impl Receiver {
    pub(super) fn for_field(
        ir: &RulesIr,
        id: FieldId,
        schema: SchemaId,
        index: usize,
    ) -> Option<Self> {
        (!ir.field(id).capabilities.is_empty() && has_capability(ir, id, CAPTURE_RECEIVER))
            .then_some(Self { schema, index })
    }
}

fn typed_reference(ir: &RulesIr, id: FieldId, capability: &str) -> Option<TypeId> {
    if has_capability(ir, id, capability)
        && let FieldValue::Scalar(matcher) = ir.field(id).value
        && let Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(matcher)
    {
        Some(*type_id)
    } else {
        None
    }
}

/// Record only adjacent literal dispatches. A nested save must be the sole
/// instruction in a scope switch. A conditional, an intervening command or a
/// computed recipient cannot establish an edge.
pub(super) fn record_handoffs(
    ir: &RulesIr,
    schema: SchemaId,
    props: &[HirProperty],
    children: &[Vec<usize>],
    indices: &[usize],
    attrs: &mut [crate::DefinitionAttributes],
) {
    for pair in indices.windows(2) {
        let (before, call) = (pair[0], pair[1]);
        let p = &props[call];
        if p.top_level || p.scalar.is_some() || children[call].len() != 1 {
            continue;
        }
        let Some(id) = exact(ir, schema, p) else {
            continue;
        };
        let Some(body) = ir.child(id, schema) else {
            continue;
        };
        let recipient = &props[children[call][0]];
        let Some(ty) = exact(ir, body, recipient)
            .and_then(|field| typed_reference(ir, field, CAPTURE_DISPATCH))
        else {
            continue;
        };
        let Some(scalar) = &recipient.scalar else {
            continue;
        };
        if scalar.value.is_empty() || scalar.value.contains('$') {
            continue;
        }
        let save = &props[before];
        if save.key.contains('$') || save.operator.as_deref() != Some("=") {
            continue;
        }
        let site = match children[before].as_slice() {
            [] if save.scalar.is_some() => save,
            [child]
                if ir
                    .lookup_exact(schema, &save.key, Shape::Block)
                    .next()
                    .is_none()
                    || exact(ir, schema, save).is_some_and(|field| {
                        ir.field(field).control.is_none()
                            && ir
                                .field(field)
                                .scope
                                .as_ref()
                                .is_some_and(|s| s.push.is_some())
                    }) =>
            {
                &props[*child]
            }
            _ => continue,
        };
        if let Some(capture) = attrs
            .iter_mut()
            .find(|a| a.definition_range == site.range)
            .and_then(|a| a.capture.as_mut())
        {
            let ty = ir.type_info(ty);
            std::sync::Arc::make_mut(capture).receiver = Some((
                ir.strings().resolve(ty.name).to_owned(),
                ty.identifier(&scalar.value).into_owned(),
            ));
        }
    }
}

// An uninterrupted sequence of exact scalar commands proves a local save.
// A branch or scripted call could have saved a different object.
fn straight_line(
    ir: &RulesIr,
    schema: SchemaId,
    props: &[HirProperty],
    preceding: &[usize],
    type_id: TypeId,
    name: &str,
    state: &ScopeState,
) -> Option<ScopeValue> {
    for &index in preceding.iter().rev() {
        let sibling = &props[index];
        let scalar = sibling.scalar.as_ref()?;
        let field = ir.field(exact(ir, schema, sibling)?);
        if let FieldValue::Scalar(matcher) = field.value
            && let Matcher::Def { type_id: saved, .. } = ir.matcher(matcher)
            && *saved == type_id
        {
            if scalar.value.contains('$') {
                return None;
            }
            if scalar.value == name {
                return state.current.first().cloned();
            }
        }
    }
    None
}

struct CaptureLink<'a> {
    prefix: &'a str,
    ty: TypeId,
    alternatives: &'a [MatcherId],
}

fn capture_links(ir: &RulesIr) -> impl Iterator<Item = CaptureLink<'_>> {
    ir.scopes.links.iter().filter_map(|link| {
        let [PatternPart::Text(prefix), PatternPart::Hole(hole)] = &link.pattern[..] else {
            return None;
        };
        let prefix = ir.strings().resolve(*prefix);
        if link.to != ScopeRef::Any {
            return None;
        }
        let alternatives = match ir.matcher(*hole) {
            Matcher::Union(ids) => ids.as_ref(),
            _ => std::slice::from_ref(hole),
        };
        let ty = alternatives.iter().find_map(|id| match ir.matcher(*id) {
            Matcher::Ref(RefTarget::Type { type_id, .. })
                if ir.type_info(*type_id).capture_scope =>
            {
                Some(*type_id)
            }
            _ => None,
        })?;
        Some(CaptureLink {
            prefix,
            ty,
            alternatives,
        })
    })
}

fn capture_link<'ir, 'key>(
    ir: &'ir RulesIr,
    key: &'key str,
) -> Option<(CaptureLink<'ir>, &'key str)> {
    if key.contains(['.', '$']) {
        return None;
    }
    let link = capture_links(ir).find(|link| {
        key.len() > link.prefix.len()
            && key
                .get(..link.prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(link.prefix))
    })?;
    let name = &key[link.prefix.len()..];
    Some((link, name))
}

pub(crate) fn capture_reference<'a>(ir: &RulesIr, key: &'a str) -> Option<(TypeId, &'a str)> {
    let (link, name) = capture_link(ir, key)?;
    Some((link.ty, name))
}

fn consistent_sites(
    ir: &RulesIr,
    link: &CaptureLink<'_>,
    name: &str,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> Option<Vec<rules::ir::ScopeCapture>> {
    out.symbol_facts_dependency.set(true);
    let facts = facts.filter(|f| f.facts_complete())?;
    // Membership alone cannot establish order. First veto collisions, unknown
    // saves and alternate namespaces, then require a local guard or a handoff
    // specifically to this definition.
    let sites = facts.scope_captures(link.ty, name)?;
    let scope = &sites.first()?.scope;
    if !ir
        .scopes
        .types
        .contains(&ir.strings().lookup_folded(scope)?)
        || sites.iter().any(|site| site.scope != *scope)
    {
        return None;
    }
    for &id in link.alternatives {
        let Matcher::Ref(RefTarget::Type { type_id, .. }) = ir.matcher(id) else {
            return None;
        };
        if *type_id != link.ty && !facts.scope_captures(*type_id, name)?.is_empty() {
            return None;
        }
    }
    Some(sites)
}

/// Restrict the type *if* a link is taken. A direct positive target test, or
/// the same guarded sequence that saved it earlier in this block, connects
/// the two sites. Effects between them may change the truth of the guard.
/// Consequently this never proves existence and still requires every visible
/// write to agree. A persistent flag by itself is not a saved object.
#[allow(clippy::too_many_arguments)]
pub(super) fn guarded_links(
    ir: &RulesIr,
    schema: SchemaId,
    props: &[HirProperty],
    children: &[Vec<usize>],
    preceding: &[usize],
    index: usize,
    field: FieldId,
    source: &ParsedFile,
    attrs: &[crate::DefinitionAttributes],
    state: &ScopeState,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> Option<ScopeState> {
    use rules::source::ControlKind;
    let rule = ir.field(field).control.as_ref()?;
    if rule.kind != ControlKind::Branch || attrs.is_empty() {
        return None;
    }
    let guard_key = ir.strings().resolve(rule.guard?);
    let body = ir.child(field, schema)?;
    let guard = |i: usize| {
        let mut matches = children[i]
            .iter()
            .copied()
            .filter(|&j| props[j].key.eq_ignore_ascii_case(guard_key));
        let j = matches.next()?;
        (matches.next().is_none() && !children[j].is_empty()).then_some(j)
    };
    let test = guard(index)?;
    let predicates = ir.child(exact(ir, body, &props[test])?, body)?;
    // Compare complete predicates, preserving quoted text. Repeating a
    // negative existence test cannot supply the object it excludes.
    let condition = source.text(props[test].range)?;
    let repeatable = || {
        props[test + 1..]
            .iter()
            .take_while(|p| p.range.end() <= props[test].range.end())
            .all(|p| {
                exact(ir, predicates, p).is_some_and(|id| {
                    !has_capability(ir, id, CAPTURE_TEST)
                        && ir
                            .field(id)
                            .control
                            .as_ref()
                            .is_none_or(|c| c.kind != ControlKind::Constant)
                })
            })
    };
    let mut result = None;
    for attr in attrs.iter().filter(|a| a.capture.is_some()) {
        let Some(link) = capture_links(ir)
            .find(|l| ir.strings().resolve(ir.type_info(l.ty).name) == attr.kind.as_ref())
        else {
            continue;
        };
        let name = &attr.name;
        let explicit = children[test].iter().any(|&i| {
            props[i].scalar.as_ref().is_some_and(|v| v.value == *name)
                && exact(ir, predicates, &props[i])
                    .and_then(|id| typed_reference(ir, id, CAPTURE_TEST))
                    == Some(link.ty)
        });
        let repeated = || -> Option<bool> {
            if !repeatable() {
                return None;
            }
            let mut prior =
                *preceding
                    .get(preceding.partition_point(|&i| {
                        props[i].range.end() < attr.definition_range.end()
                    }))?;
            let mut id = exact(ir, schema, &props[prior])?;
            if ir.field(id).control.as_ref()?.kind == ControlKind::Transparent {
                let [child] = children[prior].as_slice() else {
                    return None;
                };
                prior = *child;
                id = exact(ir, ir.child(id, schema)?, &props[prior])?;
            }
            if id != field
                || props[prior].range.start() > attr.definition_range.start()
                || !children[prior].iter().any(|&i| {
                    let p = &props[i];
                    p.range == attr.definition_range
                        || (children[i].len() == 1
                            && props[children[i][0]].range == attr.definition_range
                            && ir.scopes.register(ir.strings(), &p.key).is_some())
                })
            {
                return None;
            }
            let earlier = source.text(props[guard(prior)?].range)?;
            Some(
                earlier
                    .lines()
                    .map(str::trim)
                    .eq(condition.lines().map(str::trim)),
            )
        };
        if !explicit && repeated() != Some(true) {
            continue;
        }
        let Some(sites) = consistent_sites(ir, &link, name, facts, out) else {
            continue;
        };
        let scope = &sites[0].scope;
        if attrs
            .iter()
            .filter(|a| a.kind == attr.kind && a.name == *name)
            .any(|a| a.capture.as_ref().is_none_or(|c| c.scope != *scope))
        {
            continue;
        }
        let refined = result.get_or_insert_with(|| state.clone());
        let bindings = refined.guarded_links.get_or_insert_with(Default::default);
        std::sync::Arc::make_mut(bindings).insert(
            format!("{}{name}", link.prefix),
            ScopeValue::known_single(scope),
        );
    }
    result
}

#[allow(clippy::too_many_arguments)]
pub(super) fn captured_link(
    ir: &RulesIr,
    schema: SchemaId,
    props: &[HirProperty],
    children: &[Vec<usize>],
    preceding: &[usize],
    key: &str,
    state: &ScopeState,
    receiver: Option<Receiver>,
    facts: Option<&dyn SymbolFacts>,
    out: &IrFacts,
) -> Option<ScopeValue> {
    if preceding.is_empty() && receiver.is_none() {
        return None;
    }
    let (link, name) = capture_link(ir, key)?;
    let ty = link.ty;
    if let Some(value) = straight_line(ir, schema, props, preceding, ty, name, state) {
        return Some(value);
    }
    let receiver = receiver?;
    let sites = consistent_sites(ir, &link, name, facts, out)?;
    let scope = &sites.first()?.scope;
    let root = props[..receiver.index].iter().rposition(|p| p.top_level)?;
    if !children[root].contains(&receiver.index) {
        return None;
    }
    let guarded = preceding.iter().any(|&index| {
        let Some(guard) = exact(ir, schema, &props[index]) else {
            return false;
        };
        if !has_capability(ir, guard, CAPTURE_GUARD) {
            return false;
        }
        let Some(body) = ir.child(guard, schema) else {
            return false;
        };
        children[index].iter().any(|&i| {
            let test = &props[i];
            test.scalar.as_ref().is_some_and(|s| s.value == name)
                && exact(ir, body, test).and_then(|field| typed_reference(ir, field, CAPTURE_TEST))
                    == Some(ty)
        })
    });
    let local = guarded
        && children[root]
            .iter()
            .take_while(|&&i| i != receiver.index)
            .any(|&i| {
                let prelude = &props[i];
                exact(ir, receiver.schema, prelude)
                    .is_some_and(|id| has_capability(ir, id, CAPTURE_PRELUDE))
                    && out
                        .definition_attributes
                        .iter()
                        .rev()
                        .take_while(|a| a.definition_range.start() >= prelude.range.start())
                        .any(|a| {
                            a.definition_range.end() <= prelude.range.end()
                                && a.kind.as_ref() == ir.strings().resolve(ir.type_info(ty).name)
                                && a.name == name
                                && a.capture.as_ref().is_some_and(|site| site.scope == *scope)
                        })
            });
    let forwarded = sites
        .iter()
        .filter_map(|site| site.receiver.as_ref())
        .any(|(kind, id)| {
            out.definitions.iter().rev().any(|d| {
                d.range == props[root].range
                    && d.kind.as_ref() == kind
                    && ir
                        .type_by_name(kind)
                        .is_some_and(|ty| ir.type_info(ty).same_name(&d.name, id))
            })
        });
    (local || forwarded).then(|| ScopeValue::known_single(scope))
}
