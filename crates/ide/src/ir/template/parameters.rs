//! Project parameter sites and check candidate values against related arguments.

use super::{
    Domain, affixes, candidate_matches, field_allowed, render_candidate, rendered_value_matches,
};
use crate::ir::semantic::{self as ir_semantic, WorkspaceFacts};
use crate::types::{CancellationToken, Cancelled};
use engine::AnalysisSnapshot;
use hir::analysis::Analysis;
use hir::{ScopeState, TemplateFragment, TemplateToken};
use rules::ir::FieldId;
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub(crate) struct ParameterSite {
    pub(crate) origin: (String, String),
    pub(crate) via: Vec<hir::template::ForwardingSite>,
    pub(crate) scalar_field: Option<FieldId>,
    pub(crate) severity: rules::source::Severity,
    pub(crate) domain: Domain,
    pub(crate) token: TemplateToken,
    pub(crate) state: ScopeState,
    pub(crate) query_context: hir::query::OwnedQueryContext,
}

impl ParameterSite {
    pub(crate) fn rendered_value(&self, parameter: &str, value: &str) -> Option<String> {
        render_candidate(&self.token, parameter, value)
    }
    pub(crate) fn accepts_candidate(
        &self,
        snapshot: &AnalysisSnapshot,
        parameter: &str,
        value: &str,
    ) -> bool {
        if !self.accepts(snapshot, parameter, value) {
            return false;
        }
        let Some(rendered) = render_candidate(&self.token, parameter, value) else {
            return true;
        };
        let Domain::Value(matchers) = &self.domain else {
            return true;
        };
        matchers.iter().any(|matcher| {
            candidate_matches(
                snapshot,
                *matcher,
                &rendered,
                &self.state,
                &self.query_context,
            )
        })
    }
    pub(crate) fn accepts(
        &self,
        snapshot: &AnalysisSnapshot,
        parameter: &str,
        value: &str,
    ) -> bool {
        if value.contains('$') {
            return true;
        }
        let Some(rendered) = render_candidate(&self.token, parameter, value) else {
            return true;
        };
        let ir = snapshot.ir();
        match &self.domain {
            Domain::Value(matchers) => matchers.iter().any(|matcher| {
                rendered_value_matches(
                    snapshot,
                    *matcher,
                    &rendered,
                    &self.state,
                    &self.query_context,
                    affixes(&self.token, parameter)
                        .is_some_and(|(head, tail)| !head.is_empty() || !tail.is_empty()),
                )
            }),
            Domain::Key { schema, shape } => ir.lookup(*schema, &rendered, *shape).any(|id| {
                field_allowed(snapshot, id, &self.state)
                    && ir_semantic::matcher_matches_with_context(
                        ir,
                        ir.field(id).key,
                        &rendered,
                        &WorkspaceFacts { snapshot },
                        &self.state,
                        &self.query_context,
                    )
            }),
            Domain::Template { .. } | Domain::Unresolved => true,
        }
    }

    fn candidate_values(
        &self,
        snapshot: &AnalysisSnapshot,
        parameter: &str,
        prefix: &str,
    ) -> Vec<String> {
        let ir = snapshot.ir();
        let rendered_prefix = self
            .token
            .fragments
            .first()
            .and_then(|part| match part {
                TemplateFragment::Literal(text) => Some(format!("{text}{prefix}")),
                _ => None,
            })
            .unwrap_or_default();
        let rendered_prefix = if affixes(&self.token, parameter).is_some() {
            rendered_prefix.as_str()
        } else {
            ""
        };
        match &self.domain {
            Domain::Value(matchers) => matchers
                .iter()
                .flat_map(|matcher| {
                    ir_semantic::spellings_with_context(
                        ir,
                        *matcher,
                        snapshot,
                        rendered_prefix,
                        Some(&self.state),
                        &self.query_context,
                    )
                })
                .collect(),
            Domain::Key { schema, shape } => ir
                .fields(*schema)
                .into_iter()
                .filter(|id| {
                    ir.shape(*id) == Some(*shape) && field_allowed(snapshot, *id, &self.state)
                })
                .flat_map(|id| {
                    ir_semantic::spellings_with_context(
                        ir,
                        ir.field(id).key,
                        snapshot,
                        rendered_prefix,
                        Some(&self.state),
                        &self.query_context,
                    )
                })
                .collect(),
            Domain::Template { schema, .. } => {
                ir.schema(*schema).items.map_or_else(Vec::new, |matcher| {
                    ir_semantic::spellings_with_context(
                        ir,
                        matcher,
                        snapshot,
                        rendered_prefix,
                        Some(&self.state),
                        &self.query_context,
                    )
                })
            }
            Domain::Unresolved => Vec::new(),
        }
    }
}

/// Candidate assignments share one witness across every finite usage relation.
pub(crate) fn relational_candidates(
    snapshot: &AnalysisSnapshot,
    sites: &[ParameterSite],
    parameter: &str,
    prefix: &str,
    cancellation: &CancellationToken,
) -> Result<Analysis<Vec<hir::template_relations::Witness>>, Cancelled> {
    use hir::template_relations::{SearchBudget, Witness, inverse, join};
    let mut budget = SearchBudget::new(100_000);
    let mut rows = vec![Witness::new()];
    let mut constrained = false;
    for site in sites {
        cancellation.checkpoint()?;
        let values = site.candidate_values(snapshot, parameter, prefix);
        if values.is_empty() {
            continue;
        }
        let mut relation = BTreeSet::new();
        for value in values {
            for row in inverse(&site.token.fragments, &value, &mut budget, &mut || {
                cancellation.checkpoint()
            })? {
                if row.get(parameter).is_none_or(|value| {
                    value
                        .to_ascii_lowercase()
                        .contains(&prefix.to_ascii_lowercase())
                }) {
                    relation.insert(row);
                }
            }
        }
        rows = join(
            &rows,
            &relation.into_iter().collect::<Vec<_>>(),
            &mut budget,
            &mut || cancellation.checkpoint(),
        )?;
        constrained = true;
        if rows.is_empty() || !budget.coverage.is_complete() {
            break;
        }
    }
    if !constrained {
        rows.clear();
    }
    rows.retain(|row| {
        sites
            .iter()
            .all(|site| site.accepts_witness(snapshot, parameter, row))
    });
    Ok(hir::template_relations::result(rows, budget))
}

impl ParameterSite {
    pub(crate) fn witness_validation(
        &self,
        snapshot: &AnalysisSnapshot,
        witness: &hir::template_relations::Witness,
    ) -> hir::analysis::Validation {
        use hir::analysis::Validation;
        let rendered = self
            .token
            .fragments
            .iter()
            .map(|part| match part {
                TemplateFragment::Literal(value) => Some(value.as_str()),
                TemplateFragment::Parameter { name, .. } => {
                    witness.get(name.as_ref()).map(String::as_str)
                }
            })
            .collect::<Option<String>>();
        let Some(rendered) = rendered else {
            return Validation::Unknown;
        };
        match &self.domain {
            Domain::Value(matchers) => {
                let mut unknown = false;
                for matcher in matchers {
                    match hir::checking::scalar_validation_with_context(
                        snapshot.ir(),
                        *matcher,
                        &rendered,
                        &self.state,
                        &WorkspaceFacts { snapshot },
                        &self.query_context,
                    ) {
                        Validation::Valid => return Validation::Valid,
                        Validation::Unknown => unknown = true,
                        Validation::Invalid => {}
                    }
                }
                if unknown {
                    Validation::Unknown
                } else {
                    Validation::Invalid
                }
            }
            Domain::Key { schema, shape } => {
                let mut unknown = false;
                for id in snapshot
                    .ir()
                    .lookup(*schema, &rendered, *shape)
                    .filter(|id| field_allowed(snapshot, *id, &self.state))
                {
                    match hir::checking::scalar_outcome_with_context(
                        snapshot.ir(),
                        snapshot.ir().field(id).key,
                        &rendered,
                        &WorkspaceFacts { snapshot },
                        &self.query_context,
                    )
                    .0
                    {
                        Some(true) => {}
                        None => {
                            unknown = true;
                            continue;
                        }
                        Some(false) => continue,
                    }
                    let field = snapshot.ir().field(id);
                    if field
                        .scope
                        .as_ref()
                        .is_some_and(|scope| !scope.scopes_in.is_empty())
                        && self
                            .state
                            .current
                            .first()
                            .is_none_or(|scope| matches!(scope, hir::ScopeValue::Unknown))
                    {
                        unknown = true;
                    } else {
                        return Validation::Valid;
                    }
                }
                if unknown {
                    Validation::Unknown
                } else {
                    Validation::Invalid
                }
            }
            Domain::Template { .. } | Domain::Unresolved => Validation::Unknown,
        }
    }

    fn accepts_witness(
        &self,
        snapshot: &AnalysisSnapshot,
        parameter: &str,
        witness: &hir::template_relations::Witness,
    ) -> bool {
        let Some(value) = witness.get(parameter) else {
            return false;
        };
        let mut site = self.clone();
        for part in &mut site.token.fragments {
            if let TemplateFragment::Parameter { name, .. } = part
                && name.as_ref() != parameter
                && let Some(value) = witness.get(name.as_ref())
            {
                *part = TemplateFragment::Literal(value.clone());
            }
        }
        site.accepts_candidate(snapshot, parameter, value)
    }
}
