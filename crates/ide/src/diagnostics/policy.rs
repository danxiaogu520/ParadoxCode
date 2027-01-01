//! Document-local conflict resolution. A display range alone is never a
//! diagnostic identity: several template instructions can land on one token.
use super::{Finding, Reason};
use crate::{DiagnosticCertainty as Certainty, DiagnosticCode as Code, Severity};
use hir::{
    HirFile,
    checking::{ContainerRanges, Explanation},
};
use rules::ir::{Matcher, RulesIr};
use rustc_hash::{FxHashMap, FxHashSet};
use text::TextRange;

pub(crate) fn decide(
    ir: &RulesIr,
    hir: Option<&HirFile>,
    mut findings: Vec<Finding>,
) -> Vec<Finding> {
    if findings.is_empty() {
        return findings;
    }
    if let Some(hir) = hir
        && findings.iter().any(|d| d.code.depends_on_scope())
    {
        suppress_dependent_scopes(ir, hir, &mut findings);
    }
    findings.retain_mut(|d| {
        // User settings apply only after a fact has enough evidence for publication.
        match d.certainty {
            Certainty::Unresolved => {
                return matches!(
                    d.code,
                    Code::AnalysisIncomplete | Code::DynamicDefinitionCycle
                );
            }
            Certainty::Contextual | Certainty::Inferred => {
                d.severity = d.severity.max(Severity::Warning)
            }
            Certainty::Certain => {}
        }
        true
    });
    findings.sort_by_key(|d| (d.range.start(), d.range.end(), d.code, d.severity));
    let mut result: Vec<Finding> = Vec::with_capacity(findings.len());
    // Use a map only at ambiguous ranges. Preserve first occurrence order
    // within each code, even for projections in A, B, A order.
    let mut positions = FxHashMap::default();
    let mut iter = findings.into_iter().peekable();
    let mut group = Vec::new();
    while let Some(d) = iter.next() {
        let range = d.range;
        if iter.peek().is_none_or(|next| next.range != range) {
            result.push(d);
            continue;
        }
        group.push(d);
        while let Some(next) = iter.next_if(|next| next.range == range) {
            group.push(next);
        }
        resolve_conflicts(ir, &mut group);
        positions.clear();
        for d in group.drain(..) {
            let key = (d.code, d.message.clone());
            if let Some(&i) = positions.get(&key) {
                merge(&mut result[i], d);
            } else {
                positions.insert(key, result.len());
                result.push(d);
            }
        }
    }
    result
}

fn merge(kept: &mut Finding, other: Finding) {
    fn union<T: PartialEq>(into: &mut Vec<T>, items: Vec<T>) {
        for item in items {
            if !into.contains(&item) {
                into.push(item);
            }
        }
    }
    kept.certainty = kept.certainty.min(other.certainty);
    kept.expected = kept.expected.take().or(other.expected);
    kept.provenance = kept.provenance.take().or(other.provenance);
    union(&mut kept.fixes, other.fixes);
    union(&mut kept.notes, other.notes);
    union(&mut kept.tags, other.tags);
    union(&mut kept.related, other.related);
}

fn resolve_conflicts(ir: &RulesIr, group: &mut Vec<Finding>) {
    let prerequisites = group
        .iter()
        .filter_map(|d| match &d.message {
            Reason::Mission {
                issue: game::mission::Issue::Missing { required, .. },
            } => Some(required.clone()),
            _ => None,
        })
        .collect::<FxHashSet<_>>();
    // Preserve a schema's required-field severity when it corroborates a
    // control warning. An optional guard on its own remains a warning.
    let mut guards = FxHashMap::default();
    for (index, finding) in group.iter().enumerate() {
        if let Reason::Constraint {
            template,
            explanation: Explanation::MissingGuard { guard, .. },
        } = &finding.message
        {
            guards.insert((template.clone(), guard.clone()), index);
        }
    }
    if prerequisites.is_empty() && guards.is_empty() {
        return;
    }
    let mut remove = Vec::new();
    for i in 0..group.len() {
        let key = match &group[i].message {
            Reason::Required { matcher, .. } => {
                if let Matcher::Literal(name) = ir.matcher(*matcher) {
                    (None, ir.strings().resolve(*name).to_owned())
                } else {
                    continue;
                }
            }
            Reason::Constraint {
                template,
                explanation:
                    Explanation::Count {
                        label, count: 0, ..
                    },
            } => (template.clone(), label.clone()),
            Reason::Item { value: name, .. } | Reason::Reference { name, .. }
                if matches!(
                    group[i].code,
                    Code::UnresolvedReference | Code::InvalidValue
                ) && prerequisites.contains(name) =>
            {
                remove.push(i);
                continue;
            }
            _ => continue,
        };
        if let Some(&guard) = guards.get(&key) {
            group[guard].severity = group[guard].severity.min(group[i].severity);
            if group[guard].provenance.is_none() {
                group[guard].provenance = group[i].provenance.take();
            }
            remove.push(i);
        }
    }
    for index in remove.into_iter().rev() {
        group.remove(index);
    }
}

fn suppress_dependent_scopes(ir: &RulesIr, hir: &HirFile, findings: &mut Vec<Finding>) {
    // Only a failed container blocks a nested scope proof. In particular an
    // invalid scalar doesn't hide an unrelated error on a sibling.
    let blocked = ContainerRanges::new(
        findings
            .iter()
            .filter_map(|d| {
                if !matches!(
                    d.code,
                    Code::UnknownKey | Code::InvalidContext | Code::UnknownTarget
                ) {
                    return None;
                }
                let owner = hir.property_at_key_range(d.range)?;
                (owner.scalar.is_none() && owner.value_range.is_some()).then_some(owner.range)
            })
            .collect(),
    );
    let display = hir::checking::display_ranges(ir, hir);
    findings.retain(|d| {
        if !d.code.depends_on_scope() {
            return true;
        }
        if display.contains_descendant(d.range) || blocked.contains_descendant(d.range) {
            return false;
        }
        d.code != Code::ConditionalScope
            || (!hir::checking::inactive_branch(ir, hir, d.range)
                && !hir.dynamic_templates().iter().any(|t| {
                    t.body_range.start() <= d.range.start() && d.range.end() <= t.body_range.end()
                }))
    });
}

/// Skip the expensive workspace spelling search for already explained
/// occurrences, before collecting generic unresolved references.
pub(super) fn explained_references(findings: &[Finding]) -> FxHashSet<(TextRange, String)> {
    findings
        .iter()
        .filter_map(|d| {
            let name = match &d.message {
                Reason::Scalar { value, .. }
                | Reason::Item { value, .. }
                | Reason::Operand { value, .. }
                | Reason::Argument { value, .. }
                | Reason::Asset { path: value, .. }
                | Reason::Reference { name: value, .. }
                | Reason::NumericId { name: value, .. }
                | Reason::Mission {
                    issue:
                        game::mission::Issue::Missing {
                            required: value, ..
                        },
                }
                | Reason::Constraint {
                    explanation:
                        Explanation::InvalidContext { key: value, .. }
                        | Explanation::Operand { value, .. }
                        | Explanation::Value {
                            value: Some(value), ..
                        },
                    ..
                } => value,
                _ => return None,
            };
            Some((d.range, name.clone()))
        })
        .collect()
}
