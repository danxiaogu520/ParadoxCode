//! Workspace facts for schema lowering, independent of completion preferences.
use crate::resolution::{
    ResolutionDefinition, SymbolMap, declaration_priority, first_registration, index_definition,
    winning_definition,
};
use engine::{AnalysisSnapshot, DocumentSource};
use rules::ir::{Symbol, SymbolFacts, TypeId};
use std::fmt::Write;
use std::sync::{Arc, Mutex};

const ENVIRONMENT_BYTES: usize = 8 * 1024 * 1024;
#[derive(Default)]
struct MemoEnvironments {
    entries: Mutex<Vec<(String, Arc<rules::template::TemplateMemo>)>>,
    fragments: Mutex<Vec<(std::sync::Weak<hir::HirFile>, Arc<str>)>>,
}
struct EnvironmentIdentity(String);
impl Write for EnvironmentIdentity {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.0.len().saturating_add(text.len()) > ENVIRONMENT_BYTES {
            return Err(std::fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}
fn environment_identity(snapshot: &AnalysisSnapshot, pool: &MemoEnvironments) -> Option<String> {
    // Formatting thousands of unchanged definitions dominates small edits.
    // Keep only the last view's bounded fragments, without pinning any HIR.
    let previous = pool.fragments.lock().ok()?.clone();
    let mut fragments = Vec::new();
    let mut identity = EnvironmentIdentity(String::new());
    write!(
        identity,
        "textures:{};",
        snapshot.texture_catalog_generation()
    )
    .ok()?;
    for doc in snapshot
        .documents()
        .values()
        .filter(|doc| doc.source() == DocumentSource::Overlay)
    {
        write!(
            identity,
            "overlay:{:?}:{:?}:{:?};",
            doc.id(),
            doc.path(),
            doc.fact_coverage
        )
        .ok()?;
        let hir = doc.hir_handle()?;
        let key = Arc::downgrade(&hir);
        let fragment = match previous.get(fragments.len()) {
            Some((old, text)) if old.ptr_eq(&key) => text.clone(),
            _ => environment_fragment(&hir)?,
        };
        identity.write_str(&fragment).ok()?;
        fragments.push((key, fragment));
    }
    *pool.fragments.lock().ok()? = fragments;
    Some(identity.0)
}

fn environment_fragment(hir: &hir::HirFile) -> Option<Arc<str>> {
    let mut identity = EnvironmentIdentity(String::new());
    for definition in hir.definitions() {
        // Membership reads have no dependence on caller source positions.
        write!(
            identity,
            "member:{:?}:{:?};",
            definition.kind, definition.name
        )
        .ok()?;
    }
    for attributes in hir.definition_attributes() {
        write!(
            identity,
            "attributes:{:?}:{:?}:{:?}:{:?}:{:?};",
            attributes.kind,
            attributes.name,
            attributes.attribute_keys,
            attributes.subtypes,
            attributes.capture
        )
        .ok()?;
    }
    for dispatch in hir.scope_dispatches() {
        write!(identity, "dispatch:{dispatch:?};").ok()?;
    }
    for template in hir.dynamic_templates() {
        // Source and ranges determine both program semantics and definition-side maps.
        write!(
            identity,
            "body:{:?}:{:?}:{:?}:{:?}:{:?};",
            template.kind,
            template.name,
            template.source,
            template.definition_range,
            template.body_range
        )
        .ok()?;
    }
    Some(identity.0.into())
}

#[derive(Clone, Copy)]
pub(crate) struct SnapshotSymbolFacts<'a> {
    pub(crate) snapshot: &'a AnalysisSnapshot,
}

struct OverlayView {
    hirs: Vec<Arc<hir::HirFile>>,
    registrations: SymbolMap<ResolutionDefinition>,
    symbols: Arc<engine::OverlaySymbols>,
    hidden: std::collections::BTreeSet<engine::SourceFileId>,
    patterns: std::collections::BTreeMap<String, engine::FlagWriteIndex>,
}
#[derive(Default)]
struct LocalFactsCache {
    identity: (u64, u64),
    overlays: Option<Arc<OverlayView>>,
    members: rustc_hash::FxHashMap<(TypeId, Option<Symbol>), rustc_hash::FxHashMap<String, bool>>,
    size: usize,
}
thread_local! {
    static LOCAL_FACTS: std::cell::RefCell<LocalFactsCache> = Default::default();
}

pub(crate) fn release_local_facts() {
    LOCAL_FACTS.take();
}

fn local_facts<T>(snapshot: &AnalysisSnapshot, read: impl FnOnce(&mut LocalFactsCache) -> T) -> T {
    LOCAL_FACTS.with_borrow_mut(|cache| {
        let identity = (snapshot.host_identity(), snapshot.revision());
        if cache.identity != identity {
            *cache = LocalFactsCache {
                identity,
                ..Default::default()
            };
        }
        read(cache)
    })
}

impl SnapshotSymbolFacts<'_> {
    fn overlays(&self) -> Arc<OverlayView> {
        const KEY: &str = "ir:overlay-symbols";
        let snapshot = self.snapshot;
        if let Some(view) = local_facts(snapshot, |cache| cache.overlays.clone()) {
            return view;
        }
        if let Some(view) = snapshot.query_cache().get(snapshot.revision(), KEY) {
            local_facts(snapshot, |cache| cache.overlays = Some(Arc::clone(&view)));
            return view;
        }
        let documents = snapshot
            .documents()
            .values()
            .filter(|doc| doc.source() == DocumentSource::Overlay)
            .collect::<Vec<_>>();
        let suppressed = snapshot.suppressed_overlay_documents();
        let mut hirs = Vec::new();
        let mut registrations = SymbolMap::<ResolutionDefinition>::default();
        // Inspect the stored declarations directly. Re-lowering an overlay here could
        // recursively ask for the same symbol facts while they are being built.
        for doc in &documents {
            if suppressed.contains(doc.id()) || !snapshot.source_is_effective(Some(doc.id()), None)
            {
                continue;
            }
            let Some(hir) = doc.hir_handle() else {
                continue;
            };
            let file = doc
                .path()
                .and_then(|path| snapshot.source_file_id_for_path(path));
            let path = doc
                .path()
                .and_then(|path| crate::support::logical_path(snapshot, path))
                .or_else(|| snapshot.rules().logical_path_for_uri(doc.id().as_str()));
            let priority = declaration_priority(snapshot, file, Some(doc.id()));
            for def in hir
                .definitions()
                .iter()
                .filter(|def| first_registration(snapshot, &def.kind))
            {
                let candidate = ResolutionDefinition {
                    location: crate::Location {
                        document: Some(doc.id().clone()),
                        file,
                        path: path.clone(),
                        range: def.range,
                    },
                    selection_range: def.selection_range,
                    priority,
                };
                // Only the winning overlay can beat an indexed declaration.
                // Keep the first on ties, just like winning_definition.
                registrations
                    .entry(snapshot, &def.kind, &def.name)
                    .and_modify(|winner| {
                        if def.kind.eq_ignore_ascii_case("localisation")
                            || candidate.order(true) < winner.order(true)
                        {
                            *winner = candidate.clone();
                        }
                    })
                    .or_insert(candidate);
            }
            hirs.push(hir);
        }
        let hidden = documents
            .iter()
            .filter_map(|doc| {
                doc.path()
                    .and_then(|path| snapshot.source_file_id_for_path(path))
            })
            .collect::<std::collections::BTreeSet<_>>();
        let mut patterns = std::collections::BTreeMap::<String, engine::FlagWriteIndex>::new();
        for (definition, active) in snapshot.index().pattern_definition_identities() {
            if active
                && !hidden.contains(&definition.file_id)
                && snapshot.source_is_effective(None, Some(definition.file_id))
            {
                patterns
                    .entry(definition.kind.to_ascii_lowercase())
                    .or_default()
                    .record(&definition.name);
            }
        }
        let view = Arc::new(OverlayView {
            registrations,
            symbols: snapshot.overlay_symbol_memo().symbols(snapshot.ir(), &hirs),
            hirs,
            hidden,
            patterns,
        });
        snapshot.query_cache().insert(
            snapshot.revision(),
            engine::CacheDomain::Documents,
            KEY.into(),
            view.clone(),
        );
        let view = snapshot
            .query_cache()
            .get(snapshot.revision(), KEY)
            .unwrap_or(view);
        local_facts(snapshot, |cache| cache.overlays = Some(view.clone()));
        view
    }

    /// Consult the same effective declarations as navigation, without lowering
    /// an open document again while its template dependencies are being read.
    pub(crate) fn first_definition(
        &self,
        type_id: TypeId,
        name: &str,
    ) -> Option<ResolutionDefinition> {
        let snapshot = self.snapshot;
        let ir = snapshot.ir();
        let ty = ir.type_info(type_id);
        let kind = ir.strings.resolve(ty.name);
        let overlays = self.overlays();
        let candidates = overlays
            .registrations
            .get(kind, name)
            .into_iter()
            .cloned()
            .chain(
                snapshot
                    .index()
                    .definitions_with_state_iter(kind, name)
                    .filter(|(def, _)| {
                        ty.same_name(&def.name, name)
                            && !overlays.hidden.contains(&def.file_id)
                            && snapshot.source_is_effective(None, Some(def.file_id))
                    })
                    .map(|(def, _)| index_definition(snapshot, def)),
            );
        winning_definition(snapshot, kind, candidates)
    }

    fn cached_membership(&self, type_id: TypeId, subtype: Option<Symbol>, name: &str) -> bool {
        let key = (type_id, subtype);
        let folded = self.snapshot.ir().type_info(type_id).name_key(name);
        if let Some(answer) = local_facts(self.snapshot, |cache| {
            cache
                .members
                .get(&key)
                .and_then(|names| names.get(folded.as_ref()))
                .copied()
        }) {
            return answer;
        }
        let answer = match subtype {
            Some(subtype) => self.subtype_member_uncached(type_id, subtype, name),
            None => self.member_uncached(type_id, name),
        };
        local_facts(self.snapshot, |cache| {
            // A file can contain more names than the budget. Keep hits
            // across repeated passes instead of flushing the whole set on
            // each wrap. Revision changes retire all entries together.
            if cache.size >= 8192 {
                return;
            }
            cache
                .members
                .entry(key)
                .or_default()
                .insert(folded.into_owned(), answer);
            cache.size += 1;
        });
        answer
    }

    fn subtype_member_uncached(&self, type_id: TypeId, subtype: Symbol, name: &str) -> bool {
        let snapshot = self.snapshot;
        let ir = snapshot.ir();
        let kind = ir.strings.resolve(ir.type_info(type_id).name);
        let subtype = ir.strings.resolve(subtype);
        if first_registration(snapshot, kind) {
            let Some(winner) = self.first_definition(type_id, name) else {
                return false;
            };
            let matches = |a: &hir::DefinitionAttributes| {
                a.kind.eq_ignore_ascii_case(kind)
                    && ir.type_info(type_id).same_name(&a.name, name)
                    && a.subtypes
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(subtype))
            };
            let location = winner.location;
            return if let Some(id) = location.document {
                snapshot
                    .document(&id)
                    .and_then(|doc| doc.hir())
                    .is_some_and(|hir| hir.definition_attributes_at(location.range).any(matches))
            } else {
                location.file.is_some_and(|file| {
                    snapshot
                        .index()
                        .definition_attributes_at(file, location.range)
                        .any(matches)
                })
            };
        }
        let overlays = self.overlays();
        overlays.symbols.subtype(kind, name, subtype)
            || snapshot
                .index()
                .definitions_with_state_iter(kind, name)
                .filter(|(definition, active)| {
                    *active
                        && !overlays.hidden.contains(&definition.file_id)
                        && snapshot.source_is_effective(None, Some(definition.file_id))
                })
                .any(|(definition, _)| {
                    snapshot
                        .index()
                        .definition_attributes_at(definition.file_id, definition.range)
                        .any(|attributes| {
                            attributes.kind.eq_ignore_ascii_case(kind)
                                && attributes.name.eq_ignore_ascii_case(name)
                                && attributes
                                    .subtypes
                                    .iter()
                                    .any(|known| known.eq_ignore_ascii_case(subtype))
                        })
                })
    }

    fn member_uncached(&self, type_id: TypeId, name: &str) -> bool {
        let snapshot = self.snapshot;
        let ir = snapshot.ir();
        let info = ir.type_info(type_id);
        if info.open || ir.is_builtin_member(type_id, name) {
            return true;
        }
        self.has_definition(type_id, name)
    }

    /// Open types accept caller-provided members. Navigation needs evidence of an
    /// actual definition even when any spelling is syntactically valid.
    pub(crate) fn has_definition(&self, type_id: TypeId, name: &str) -> bool {
        let snapshot = self.snapshot;
        let ir = snapshot.ir();
        let info = ir.type_info(type_id);
        let kind = ir.strings.resolve(info.name);
        let overlays = self.overlays();
        overlays.symbols.member(kind, name)
            || snapshot
                .index()
                .definitions_with_state_iter(kind, name)
                .any(|(definition, active)| {
                    (if info.case_sensitive {
                        definition.name.as_ref() == name
                    } else {
                        active
                    }) && !overlays.hidden.contains(&definition.file_id)
                        && snapshot.source_is_effective(None, Some(definition.file_id))
                })
            || template_member(kind, name, &overlays)
    }
}
impl SymbolFacts for SnapshotSymbolFacts<'_> {
    fn scope_dispatches(&self, ty: TypeId, name: &str) -> Option<Vec<rules::ir::ScopeDispatch>> {
        let overlays = self.overlays();
        self.snapshot.index().scope_dispatches(
            self.snapshot.ir(),
            ty,
            name,
            &overlays.hirs,
            |file| {
                !overlays.hidden.contains(&file)
                    && self.snapshot.source_is_effective(None, Some(file))
            },
        )
    }
    fn scope_captures(&self, ty: TypeId, name: &str) -> Option<Vec<rules::ir::ScopeCapture>> {
        let overlays = self.overlays();
        self.snapshot
            .index()
            .scope_captures(self.snapshot.ir(), ty, name, &overlays.hirs, |file| {
                !overlays.hidden.contains(&file)
                    && self.snapshot.source_is_effective(None, Some(file))
            })
    }
    fn shared_template_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        Some(self.snapshot.shared_template_memo())
    }
    fn entry_scope_memo(&self) -> Option<Arc<rules::template::TemplateMemo>> {
        Some(self.snapshot.entry_scope_memo())
    }
    fn facts_complete(&self) -> bool {
        self.snapshot
            .documents()
            .values()
            .all(|doc| doc.fact_coverage.is_known())
    }
    fn asset_member(&self, category: &str, name: &str) -> Option<bool> {
        let profile = self.snapshot.game_profile();
        profile.is_asset_category(category).then(|| {
            self.snapshot
                .resolve_texture_path(&profile.asset_path(category, name))
                .is_some()
        })
    }
    fn template_memo(&self) -> Option<std::sync::Arc<rules::template::TemplateMemo>> {
        const KEY: &str = "template:semantic-memo";
        let cache = self.snapshot.query_cache();
        let revision = self.snapshot.revision();
        if let Some(value) = cache.get::<rules::template::TemplateMemo>(revision, KEY) {
            return Some(value);
        }
        const POOL: &str = "template:environment-memos";
        let pool = cache
            .get::<MemoEnvironments>(revision, POOL)
            .unwrap_or_else(|| {
                let pool = Arc::new(MemoEnvironments::default());
                cache.insert(
                    revision,
                    engine::CacheDomain::Index,
                    POOL.to_owned(),
                    pool.clone(),
                );
                // Concurrent misses use the one published pool; old snapshots can use a private one.
                cache.get(revision, POOL).unwrap_or(pool)
            });
        let value = if let Some(identity) = environment_identity(self.snapshot, &pool) {
            let mut entries = pool.entries.lock().ok()?;
            if let Some((_, memo)) = entries.iter().find(|(key, _)| key == &identity) {
                memo.clone()
            } else {
                let bytes = entries.iter().map(|(key, _)| key.len()).sum::<usize>();
                if entries.len() >= 4 || bytes.saturating_add(identity.len()) > ENVIRONMENT_BYTES {
                    entries.clear();
                }
                let memo = Arc::new(rules::template::TemplateMemo::default());
                entries.push((identity, memo.clone()));
                memo
            }
        } else {
            Arc::new(rules::template::TemplateMemo::default())
        };
        cache.insert(
            revision,
            engine::CacheDomain::Documents,
            KEY.to_owned(),
            value.clone(),
        );
        Some(value)
    }

    fn template(
        &self,
        type_id: TypeId,
        name: &str,
    ) -> Option<std::sync::Arc<rules::template::Template>> {
        let kind = self
            .snapshot
            .ir()
            .strings
            .resolve(self.snapshot.ir().type_info(type_id).name);
        crate::semantic::resolve_dynamic_definition(self.snapshot, kind, name)?
            .summary
            .template
    }

    fn template_accepts_no_arguments(
        &self,
        type_id: TypeId,
        name: &str,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        if !self.facts_complete() || checkpoint() {
            return None;
        }
        let ir = self.snapshot.ir();
        let kind = ir.strings().resolve(ir.type_info(type_id).name);
        // Empty-call eligibility can also depend on non-template facts.
        // Recheck the recorded reads after edits before caching a new answer.
        let key = format!(
            "template:no-arguments:{kind}:{}",
            ir.type_info(type_id).name_key(name)
        );
        let revision = self.snapshot.revision();
        if let Some(eligible) = self.snapshot.query_cache().get::<bool>(revision, &key) {
            return Some(*eligible);
        }
        let required = hir::template::required_parameters_with_inputs(
            ir,
            self,
            kind,
            name,
            &hir::template::BindingInputs::default(),
            hir::ScopeState::initial(hir::ScopeValue::Unknown),
            &mut || if checkpoint() { Err(()) } else { Ok(()) },
        )
        .ok()?;
        let eligible = if required.has_binding_error() {
            false
        } else if required.coverage.is_known() {
            true
        } else {
            return None;
        };
        self.snapshot.query_cache().insert(
            revision,
            engine::CacheDomain::Documents,
            key,
            Arc::new(eligible),
        );
        Some(eligible)
    }

    fn type_member(&self, type_id: TypeId, name: &str) -> bool {
        self.cached_membership(type_id, None, name)
    }

    fn type_subtype_member(&self, type_id: TypeId, subtype: Symbol, name: &str) -> bool {
        self.cached_membership(type_id, Some(subtype), name)
    }
}

/// Scalar `def<T>` sites inside parameterised scripts can name runtime
/// expansions. Retain their reachable name patterns without inventing literal
/// definitions or falling back to a game-specific write-command table.
fn template_member(kind: &str, name: &str, overlays: &OverlayView) -> bool {
    overlays
        .patterns
        .get(&kind.to_ascii_lowercase())
        .is_some_and(|patterns| patterns.membership(name) != engine::FlagWriteMembership::Unknown)
        || overlays.symbols.pattern_member(kind, name)
}

/// Modifier applications use the referenced type's schema and retained attributes.
pub(crate) fn modifier_scope_diagnostics(
    snapshot: &AnalysisSnapshot,
    input: &crate::support::ParsedInput,
    cancellation: &crate::CancellationToken,
) -> Result<Vec<crate::diagnostics::Finding>, crate::Cancelled> {
    use hir::ScopeValue;
    use rules::ir::{FieldValue, Matcher, MatcherId, RefTarget, Shape, TypeId};
    fn targets(ir: &rules::ir::RulesIr, matcher: MatcherId, out: &mut Vec<TypeId>) {
        match ir.matcher(matcher) {
            Matcher::Ref(RefTarget::Type { type_id, .. }) => out.push(*type_id),
            Matcher::Union(items) => {
                for item in items {
                    targets(ir, *item, out);
                }
            }
            _ => {}
        }
    }
    let Some(hir) = input.hir.as_deref() else {
        return Ok(Vec::new());
    };
    let ir = snapshot.ir();
    // Only an application can introduce incompatible attributes. A name
    // can also be read for a presence check, removal or display.
    let Some(application_tag) = ir.strings().lookup_folded("applies_modifier") else {
        return Ok(Vec::new());
    };
    let suppressed = snapshot.suppressed_overlay_documents();
    let Some(modifier_trait) = ir.trait_by_name("ModifierSource") else {
        return Ok(Vec::new());
    };
    let mut diagnostics = Vec::new();
    for (property, field) in hir.properties_with_fields() {
        cancellation.checkpoint()?;
        let (Some(scalar), Some(field_fact)) = (&property.scalar, field) else {
            continue;
        };
        if scalar.value.contains('$') {
            continue;
        }
        for field in &field_fact.fields {
            if !ir.field(*field).capabilities.contains(&application_tag) {
                continue;
            }
            let Some(ScopeValue::Known(current)) = hir
                .scope_fact_at(property.key_range)
                .and_then(|fact| fact.state.current.first())
            else {
                break;
            };
            if current.len() != 1 {
                break;
            }
            let application = current[0].as_ref();
            let FieldValue::Scalar(matcher) = ir.field(*field).value else {
                continue;
            };
            let mut types = Vec::new();
            targets(ir, matcher, &mut types);
            for type_id in types {
                let info = ir.type_info(type_id);
                if !info
                    .trait_impls
                    .iter()
                    .any(|implementation| implementation.trait_id == modifier_trait)
                {
                    continue;
                }
                let kind = ir.strings.resolve(info.name);
                let attributes = snapshot
                    .documents()
                    .values()
                    .filter(|document| {
                        document.source() == DocumentSource::Overlay
                            && !suppressed.contains(document.id())
                            && snapshot.source_is_effective(Some(document.id()), None)
                    })
                    .filter_map(|document| document.hir())
                    .find_map(|hir| {
                        hir.definition_attributes().iter().find(|attributes| {
                            attributes.kind.eq_ignore_ascii_case(kind)
                                && attributes.name.eq_ignore_ascii_case(&scalar.value)
                        })
                    })
                    .or_else(|| {
                        let index = snapshot.index();
                        let def = index.active_definition(kind, &scalar.value)?;
                        if !snapshot.source_is_effective(None, Some(def.file_id))
                            || snapshot.documents().values().any(|doc| {
                                doc.source() == DocumentSource::Overlay
                                    && doc.path().and_then(|p| snapshot.source_file_id_for_path(p))
                                        == Some(def.file_id)
                            })
                        {
                            return None;
                        }
                        index.active_definition_attributes(kind, &scalar.value)
                    });
                let Some(attributes) = attributes else {
                    continue;
                };
                let mut incompatible = std::collections::BTreeMap::<String, Vec<String>>::new();
                for key in &attributes.attribute_keys {
                    let mut allowed = Vec::new();
                    for schema in ir
                        .fields
                        .iter()
                        .filter(|field| {
                            field.def.as_ref().is_some_and(|def| def.type_id == type_id)
                        })
                        .filter_map(|field| match field.value {
                            FieldValue::Block(id) => Some(ir.schema(id)),
                            _ => None,
                        })
                    {
                        if let Some(fields) = ir
                            .strings
                            .lookup_folded(key)
                            .and_then(|symbol| schema.exact.get(&symbol))
                        {
                            for field_id in fields
                                .iter()
                                .filter(|id| ir.shape(**id) == Some(Shape::Scalar))
                            {
                                if let Some(scope) = &ir.field(*field_id).scope {
                                    allowed.extend(
                                        scope
                                            .scopes_in
                                            .iter()
                                            .map(|scope| ir.strings.resolve(*scope).to_owned()),
                                    );
                                }
                            }
                        }
                    }
                    allowed.sort();
                    allowed.dedup();
                    if !allowed.is_empty()
                        && !allowed.iter().any(|scope| {
                            scope == "any"
                                || scope.eq_ignore_ascii_case(application)
                                || ir
                                    .strings
                                    .lookup_folded(application)
                                    .zip(ir.strings.lookup_folded(scope))
                                    .is_some_and(|(actual, expected)| {
                                        ir.scopes_compatible(actual, expected)
                                    })
                        })
                    {
                        incompatible
                            .entry(allowed.join("/"))
                            .or_default()
                            .push(key.to_string());
                    }
                }
                for (class, keys) in incompatible {
                    diagnostics.push(crate::diagnostics::Finding::new(
                        crate::DiagnosticCode::ModifierScopeMismatch,
                        crate::Severity::Information,
                        scalar.range,
                        crate::diagnostics::Reason::Modifier {
                            name: scalar.value.to_string(),
                            class,
                            keys,
                            application: application.to_string(),
                        },
                    ));
                }
            }
        }
    }
    Ok(diagnostics)
}
