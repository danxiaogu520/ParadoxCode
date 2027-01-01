mod localisation;
mod membership;

use localisation::LocalisationKeyIndex;

pub(crate) use membership::{
    completion_overlay_allowed, completion_source_file_allowed, release_local_membership,
    workspace_kind_has_members, workspace_member,
};

use rules::GameProfile;
use std::collections::HashSet;
use std::sync::Arc;

use engine::{
    AnalysisSnapshot, DocumentSource, DynamicDefinitionSummary, DynamicParameterSignature,
    SourceFileId, SourceRootKind,
};
use hir::HirFile;
use text::TextRange;

use crate::support::*;

thread_local! {
    /// Reusable key buffer for snapshot query-cache probes.
    ///
    /// Validation probes the rule-view, dynamic-resolution, and member-name caches per
    /// property and per rule; formatting a fresh owned key for every probe dominated
    /// steady-state allocator traffic. The buffer is borrowed only for the duration of
    /// the cache read, and miss paths run after the borrow ends.
    static QUERY_CACHE_PROBE_KEY: std::cell::RefCell<String> =
        const { std::cell::RefCell::new(String::new()) };
}

/// Probes the snapshot query cache with a key assembled from `parts` without allocating.
pub(crate) fn probe_query_cache<T: Send + Sync + 'static>(
    snapshot: &AnalysisSnapshot,
    revision: u64,
    parts: &[&str],
) -> Option<Arc<T>> {
    QUERY_CACHE_PROBE_KEY.with(|buffer| {
        let mut key = buffer.borrow_mut();
        key.clear();
        for part in parts {
            key.push_str(part);
        }
        snapshot.query_cache().get::<T>(revision, &key)
    })
}

pub(crate) fn dynamic_definition_summary(
    snapshot: &AnalysisSnapshot,
    owner_kind: &str,
    owner_name: &str,
) -> Option<DynamicDefinitionSummary> {
    resolve_dynamic_definition(snapshot, owner_kind, owner_name).map(|resolved| resolved.summary)
}

/// A name-based scope or recursion result describes only the active body.
/// The ignored definition has its own duplicate diagnostic.
pub(crate) fn owns_template_diagnostic(
    snapshot: &AnalysisSnapshot,
    input: &crate::support::ParsedInput,
    definition: &hir::HirDefinition,
) -> bool {
    let ir = snapshot.ir();
    let Some(ty) = ir.type_by_name(&definition.kind) else {
        return true;
    };
    if ir.type_info(ty).resolution != rules::ir::TypeResolution::First {
        return true;
    }
    let facts = crate::ir::queries::SnapshotSymbolFacts { snapshot };
    facts
        .first_definition(ty, &definition.name)
        .is_none_or(|winner| {
            winner.location.range == definition.range
                && match &winner.location.document {
                    Some(doc) => input.document.as_ref() == Some(doc),
                    None => winner.location.file == input.file,
                }
        })
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedDynamicDefinition {
    pub(crate) summary: DynamicDefinitionSummary,
    pub(crate) location: crate::Location,
}

pub(crate) fn resolve_dynamic_definition(
    snapshot: &AnalysisSnapshot,
    owner_kind: &str,
    owner_name: &str,
) -> Option<ResolvedDynamicDefinition> {
    // The resolution scans every open overlay document, and it is invoked once per
    // (property, rule) during diagnostics, completion, and hover. Memoize per
    // (revision, kind, name) so a revision pays for the scan only once.
    let revision = snapshot.revision();
    if let Some(cached) = probe_query_cache::<Option<ResolvedDynamicDefinition>>(
        snapshot,
        revision,
        &["dynamic-definition:", owner_kind, ":", owner_name],
    ) {
        return cached.as_ref().clone();
    }
    // An immutable older snapshot still has valid inputs. Cache publication
    // may be refused, but that must not turn a real definition into a miss.
    let resolved = resolve_dynamic_definition_uncached(snapshot, owner_kind, owner_name);
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Definitions,
        format!("dynamic-definition:{owner_kind}:{owner_name}"),
        Arc::new(resolved.clone()),
    );
    resolved
}

fn resolve_dynamic_definition_uncached(
    snapshot: &AnalysisSnapshot,
    owner_kind: &str,
    owner_name: &str,
) -> Option<ResolvedDynamicDefinition> {
    let ir = snapshot.ir();
    let type_id = ir.type_by_name(owner_kind)?;
    hir::template::template_body(ir, type_id)?;
    let ty = ir.type_info(type_id);
    if ty.resolution == rules::ir::TypeResolution::First {
        let facts = crate::ir::queries::SnapshotSymbolFacts { snapshot };
        let winner = facts.first_definition(type_id, owner_name)?;
        let mut owner = winner.location;
        let summary = if let Some(document) = &owner.document {
            let hir = snapshot.document(document)?.hir()?;
            dynamic_summary_in_hir(hir, owner_kind, owner_name, owner.range)
        } else {
            snapshot
                .index()
                .dynamic_definitions_at(owner.file?, owner.range)
                .find(|summary| {
                    summary.kind.eq_ignore_ascii_case(owner_kind)
                        && ty.same_name(&summary.name, owner_name)
                })?
                .clone()
        };
        owner.range = winner.selection_range;
        return Some(ResolvedDynamicDefinition {
            summary,
            location: owner,
        });
    }
    let mut candidates = snapshot
        .documents()
        .values()
        .filter(|doc| doc.source() == DocumentSource::Overlay)
        .filter_map(|doc| doc.hir().map(|hir| (doc, hir)))
        .flat_map(|(doc, hir)| {
            hir.definitions_named_ignore_ascii_case(owner_name)
                .map(move |definition| (doc, hir, definition))
        })
        .filter(|(_, _, definition)| {
            definition.kind.eq_ignore_ascii_case(owner_kind)
                && ty.same_name(&definition.name, owner_name)
        });
    if let Some((doc, hir, definition)) = candidates.next() {
        if candidates.next().is_some() {
            return None;
        }
        return Some(ResolvedDynamicDefinition {
            location: crate::Location {
                document: Some(doc.id().clone()),
                file: doc.path().and_then(|p| snapshot.source_file_id_for_path(p)),
                path: doc
                    .path()
                    .and_then(|p| logical_path(snapshot, p))
                    .or_else(|| snapshot.rules().logical_path_for_uri(doc.id().as_str())),
                range: definition.selection_range,
            },
            summary: dynamic_summary_in_hir(
                hir,
                &definition.kind,
                &definition.name,
                definition.range,
            ),
        });
    }

    let definition = snapshot.index().active_definition(owner_kind, owner_name)?;
    let source_file = snapshot.source_files().get(&definition.file_id)?;
    let hidden_by_overlay = snapshot.documents().values().any(|document| {
        document.source() == DocumentSource::Overlay
            && document
                .path()
                .is_some_and(|path| path == source_file.physical_path.as_path())
    });
    if hidden_by_overlay {
        return None;
    }
    let summary = snapshot
        .index()
        .active_dynamic_definition(owner_kind, owner_name)
        .cloned()?;
    Some(ResolvedDynamicDefinition {
        summary,
        location: crate::Location {
            document: None,
            file: Some(definition.file_id),
            path: Some(source_file.logical_path.clone()),
            range: definition.selection_range,
        },
    })
}

fn dynamic_summary_in_hir(
    hir: &HirFile,
    kind: &str,
    name: &str,
    owner_range: TextRange,
) -> DynamicDefinitionSummary {
    let parameters = hir
        .parameter_definitions_for_owner(owner_range)
        .map(|definition| DynamicParameterSignature {
            name: definition.name.clone(),
            required: hir.parameter_is_required(owner_range, &definition.name),
        })
        .collect();
    DynamicDefinitionSummary {
        kind: Arc::from(kind),
        name: name.to_owned(),
        definition_range: owner_range,
        parameters,
        template: hir
            .dynamic_template(kind, name, owner_range)
            .cloned()
            .map(Arc::new),
    }
}

/// Builds the canonical invocation snippet for a resolved dynamic definition signature. Snippet bodies
/// use relative indentation only; the client re-indents multi-line snippets to the insertion line.
///
/// A definition is scalar (`= yes` for effects, a boolean for triggers) if and
/// only if its body declares no `$PARAM$` at all; every parameterized
/// definition completes as a parameter block with one tabstop per
/// effectively-required parameter, the last of which doubles as the final
/// cursor position. An invocation block only accepts parameter assignments,
/// so the skeleton carries no trailing placeholder line.
#[cfg(test)]
pub(crate) fn scripted_definition_snippet(
    snapshot: &AnalysisSnapshot,
    kind_name: &str,
    definition_name: &str,
) -> String {
    definition_snippet_if_present(snapshot, kind_name, definition_name).unwrap_or_else(|| {
        format!(
            "{} = {{\n\t$0\n}}",
            crate::insertion::snippet_literal(definition_name)
        )
    })
}

enum DefinitionSnippet {
    Scalar,
    Block(String),
}

fn definition_snippet_plan(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
) -> Arc<Option<DefinitionSnippet>> {
    let (kind, name) = crate::resolution::symbol_key(snapshot, kind, name);
    let revision = snapshot.revision();
    if let Some(plan) = probe_query_cache(
        snapshot,
        revision,
        &["definition-snippet:", &kind, ":", &name],
    ) {
        return plan;
    }
    let plan = dynamic_definition_summary(snapshot, &kind, &name).map(|summary| {
        if summary.parameters.is_empty() {
            return DefinitionSnippet::Scalar;
        }
        // This set depends only on the immutable definition. Walk its program
        // once rather than once per parameter and once per field overload.
        let unconditional = summary
            .template
            .as_ref()
            .map(|template| template.program.unconditional_reads());
        let tabstops = summary
            .parameters
            .iter()
            .filter(|parameter| {
                unconditional
                    .as_ref()
                    .map_or(parameter.required, |reads| reads.contains(&parameter.name))
            })
            .map(|parameter| parameter.name.as_str())
            .collect::<Vec<_>>();
        if tabstops.is_empty() {
            return DefinitionSnippet::Block("\t$0\n".into());
        }
        let last = tabstops.len() - 1;
        let mut body = String::new();
        for (index, name) in tabstops.iter().enumerate() {
            let stop = if index == last {
                "$0".to_owned()
            } else {
                format!("${}", index + 1)
            };
            body.push_str(&format!(
                "\t{} = {stop}\n",
                crate::insertion::snippet_literal(name)
            ));
        }
        DefinitionSnippet::Block(body)
    });
    let plan = Arc::new(plan);
    // Parameter names, guards, source and missing definitions all advance this
    // domain. Ordinary edits keep the exact signature plan and caller spelling.
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Definitions,
        format!("definition-snippet:{kind}:{name}"),
        plan.clone(),
    );
    plan
}

pub(crate) fn prewarm_definition_snippet(snapshot: &AnalysisSnapshot, kind: &str, name: &str) {
    definition_snippet_plan(snapshot, kind, name);
}

pub(crate) fn definition_snippet_if_present(
    snapshot: &AnalysisSnapshot,
    kind: &str,
    name: &str,
) -> Option<String> {
    definition_snippet_plan(snapshot, kind, name)
        .as_ref()
        .as_ref()
        .map(|plan| match plan {
            DefinitionSnippet::Scalar => format!("{name} = yes"),
            DefinitionSnippet::Block(body) => {
                format!("{} = {{\n{body}}}", crate::insertion::snippet_literal(name))
            }
        })
}

/// Field-level value semantics of one construct context, as declared by the
/// semantic rules: which exact-named leaf fields hold localisation keys and
/// which hold sprite names.
///
/// This is the query hover cards consume instead of hardcoding field names, so
/// presentation and validation can never drift apart: a field resolves in a
/// card exactly when the rule set types it there.
pub(crate) struct ConstructFieldSemantics {
    /// Exact-named leaf fields whose values are localisation keys.
    pub localisation_fields: Vec<String>,
    /// Exact-named leaf fields whose values are sprite names.
    pub sprite_fields: Vec<String>,
}

fn workspace_member_kinds(snapshot: &AnalysisSnapshot, type_name: &str) -> Vec<String> {
    let base = type_name
        .split_once('.')
        .map_or(type_name, |(kind, _)| kind);
    let mut kinds = vec![type_name.to_owned(), base.to_owned()];
    if let Some(alias) = snapshot.game_profile().member_kind_alias(base) {
        kinds.push(alias.to_owned());
    }
    kinds.sort_by_key(|kind| kind.to_ascii_lowercase());
    kinds.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    kinds
}

/// Returns members visible at this snapshot, with open overlays replacing their backing files.
/// Dynamic definition names intentionally come from definitions, not from a static Vanilla name list.
pub(crate) fn effective_workspace_member_names(
    snapshot: &AnalysisSnapshot,
    type_name: &str,
) -> Vec<String> {
    workspace_member_names_cached(snapshot, type_name)
        .as_ref()
        .clone()
}

/// Keep derived suggestions alongside the exact member list they describe.
/// Unrelated edits can retain both through the index-domain memo.
struct MemberNames {
    labels: Arc<Vec<String>>,
    suggestions: std::sync::OnceLock<Arc<LocalisationKeyIndex>>,
}

#[derive(Default)]
struct MemberNamesMemo(std::sync::Mutex<Option<(MemberNamesInputs, Arc<MemberNames>)>>);

struct MemberNamesInputs {
    hidden: std::collections::BTreeSet<SourceFileId>,
    overlays: Vec<String>,
}

impl MemberNamesInputs {
    fn equivalent(
        &self,
        next: &Self,
        snapshot: &AnalysisSnapshot,
        kinds: &[String],
        case_sensitive: bool,
    ) -> bool {
        if self.overlays == next.overlays
            && self.hidden.symmetric_difference(&next.hidden).all(|id| {
                // Opening a script should not evict the localisation name
                // list unless that script contributed a declaration to it.
                snapshot.index().shard(*id).is_none_or(|shard| {
                    !shard.definitions.iter().any(|definition| {
                        kinds
                            .iter()
                            .any(|kind| definition.kind.eq_ignore_ascii_case(kind))
                    })
                })
            })
        {
            return true;
        }
        // For case-sensitive kinds only the exact set matters. Exclude
        // unchanged disk files from both sides and compare the names supplied
        // by overlays and by the files they replace. Case-insensitive kinds
        // also depend on which spelling appeared first, so keep the strict
        // check above for them.
        case_sensitive
            && self.changed_sources(next, snapshot, kinds)
                == next.changed_sources(self, snapshot, kinds)
    }

    fn changed_sources<'a>(
        &'a self,
        other: &Self,
        snapshot: &'a AnalysisSnapshot,
        kinds: &[String],
    ) -> rustc_hash::FxHashSet<&'a str> {
        let mut names = self
            .overlays
            .iter()
            .map(String::as_str)
            .collect::<rustc_hash::FxHashSet<_>>();
        for id in other.hidden.difference(&self.hidden) {
            if !completion_source_file_allowed(snapshot, *id) {
                continue;
            }
            for (definition, active) in snapshot.index().definitions_for_file_with_state(*id) {
                if active && kinds.iter().any(|kind| kind == definition.kind.as_ref()) {
                    names.insert(definition.name.as_ref());
                }
            }
        }
        names
    }
}

pub(crate) fn workspace_member_names_cached(
    snapshot: &AnalysisSnapshot,
    type_name: &str,
) -> Arc<Vec<String>> {
    Arc::clone(&workspace_members(snapshot, type_name).labels)
}

fn workspace_members(snapshot: &AnalysisSnapshot, type_name: &str) -> Arc<MemberNames> {
    let revision = snapshot.revision();
    let lowered = lowered_type_name(type_name);
    if let Some(cached) = probe_query_cache::<MemberNames>(
        snapshot,
        revision,
        &["workspace-member-names:", lowered.as_ref()],
    ) {
        return cached;
    }
    let memo_key = format!("workspace-member-inputs:{lowered}");
    let cache = snapshot.query_cache();
    let memo = cache
        .get::<MemberNamesMemo>(revision, &memo_key)
        .unwrap_or_else(|| {
            let memo = Arc::new(MemberNamesMemo::default());
            cache.insert(
                revision,
                engine::CacheDomain::Index,
                memo_key.clone(),
                memo.clone(),
            );
            cache.get(revision, &memo_key).unwrap_or(memo)
        });
    let kinds = workspace_member_kinds(snapshot, type_name);
    let inputs = MemberNamesInputs {
        hidden: overlay_file_ids(snapshot),
        overlays: if completion_overlay_allowed(snapshot) {
            snapshot
                .documents()
                .values()
                .filter(|document| {
                    document.source() == DocumentSource::Overlay
                        && snapshot.source_is_effective(Some(document.id()), None)
                })
                .filter_map(|document| document.hir())
                .flat_map(|hir| hir.definitions())
                .filter(|definition| {
                    kinds
                        .iter()
                        .any(|kind| definition.kind.eq_ignore_ascii_case(kind))
                })
                .map(|definition| definition.name.to_string())
                .collect()
        } else {
            Vec::new()
        },
    };
    // The index-owned memo survives edits, but is reusable only after checking
    // every overlay input that influences this namespace. This also covers
    // ordinary definitions (flags, localisation), not just Template owners.
    let case_sensitive = snapshot
        .ir()
        .type_by_name(type_name)
        .is_some_and(|ty| snapshot.ir().type_info(ty).case_sensitive);
    let names = {
        let mut previous = memo.0.lock().expect("member names memo lock poisoned");
        if let Some((old, names)) = previous.as_mut()
            && old.equivalent(&inputs, snapshot, &kinds, case_sensitive)
        {
            *old = inputs;
            Arc::clone(names)
        } else {
            let names = Arc::new(MemberNames {
                labels: Arc::new(effective_workspace_member_names_uncached(
                    snapshot,
                    case_sensitive,
                    &kinds,
                    &inputs,
                )),
                suggestions: std::sync::OnceLock::new(),
            });
            *previous = Some((inputs, names.clone()));
            names
        }
    };
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Documents,
        format!("workspace-member-names:{}", lowered.as_ref()),
        Arc::clone(&names),
    );
    names
}

/// Lowercased spelling of a type name, borrowing when it is already lowercase.
fn lowered_type_name(type_name: &str) -> std::borrow::Cow<'_, str> {
    if type_name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(type_name.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(type_name)
    }
}

fn effective_workspace_member_names_uncached(
    snapshot: &AnalysisSnapshot,
    case_sensitive: bool,
    kinds: &[String],
    inputs: &MemberNamesInputs,
) -> Vec<String> {
    let mut names = Vec::new();
    let mut groups = 0;
    for kind in kinds {
        let sorted = snapshot
            .index()
            .active_definition_names(kind, case_sensitive, |id| {
                !inputs.hidden.contains(&id) && completion_source_file_allowed(snapshot, id)
            });
        if !sorted.is_empty() {
            groups += 1;
            if names.is_empty() {
                names = sorted;
            } else {
                names.extend(sorted);
            }
        }
    }
    // The common single-kind disk list is already ordered and unique.
    // Only aliases and overlay input can introduce additional spellings.
    if groups > 1 || !inputs.overlays.is_empty() {
        names.extend(inputs.overlays.iter().map(String::as_str));
        if case_sensitive {
            names.sort_unstable_by(|left, right| {
                ascii_case_cmp(left, right).then_with(|| left.cmp(right))
            });
            names.dedup();
        } else {
            names.sort_by(|left, right| ascii_case_cmp(left, right));
            names.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        }
    }
    names.into_iter().map(str::to_owned).collect()
}

/// Returns the compact localisation-key index for this immutable snapshot revision.
pub(crate) fn localisation_key_index(snapshot: &AnalysisSnapshot) -> Arc<LocalisationKeyIndex> {
    let members = workspace_members(snapshot, "localisation");
    Arc::clone(members.suggestions.get_or_init(|| {
        Arc::new(LocalisationKeyIndex::from_sorted(Arc::clone(
            &members.labels,
        )))
    }))
}

pub(crate) fn dynamic_definition_type(snapshot: &AnalysisSnapshot, type_name: &str) -> bool {
    let ir = snapshot.ir();
    ir.type_by_name(type_name).is_some_and(|id| {
        ir.type_info(id)
            .trait_impls
            .iter()
            .any(|implementation| Some(implementation.trait_id) == ir.trait_by_name("Template"))
    })
}

#[cfg(test)]
mod snippets;
