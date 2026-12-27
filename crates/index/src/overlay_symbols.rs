//! Immutable overlay namespaces shared by semantic lookups in one fact view.
use hir::HirFile;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

/// One validated namespace per analysis host. Overlay order matters because
/// registrations store positions in the caller's HIR slice.
pub struct OverlaySymbolMemo {
    ir: Arc<rules::ir::RulesIr>,
    last: std::sync::Mutex<Option<Namespace>>,
}

struct Namespace {
    inputs: Vec<Arc<HirFile>>,
    symbols: Arc<OverlaySymbols>,
}

impl OverlaySymbolMemo {
    pub fn new(ir: Arc<rules::ir::RulesIr>) -> Self {
        Self {
            ir,
            last: Default::default(),
        }
    }

    /// Release the last namespace when the editor drops an overlay, even
    /// if no later query needs to build a replacement.
    pub fn clear(&self) {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    pub fn symbols(&self, ir: &rules::ir::RulesIr, inputs: &[Arc<HirFile>]) -> Arc<OverlaySymbols> {
        if !std::ptr::eq(ir, self.ir.as_ref()) {
            return Arc::new(OverlaySymbols::new(ir, inputs));
        }
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(previous) = last.as_ref()
            && previous.inputs.len() == inputs.len()
            && previous.inputs.iter().zip(inputs).all(|(a, b)| {
                Arc::ptr_eq(a, b)
                    || (a.logical_path() == b.logical_path()
                        && crate::overlay_facts::same_facts(a, b))
            })
        {
            return previous.symbols.clone();
        }
        let symbols = Arc::new(OverlaySymbols::new(ir, inputs));
        *last = Some(Namespace {
            inputs: inputs.to_vec(),
            symbols: symbols.clone(),
        });
        symbols
    }
}

#[derive(Default)]
pub struct OverlaySymbols {
    exact: FxHashSet<String>,
    paths: FxHashSet<text::LogicalPath>,
    first: FxHashMap<(String, String), (usize, text::TextRange)>,
    members: FxHashMap<String, FxHashSet<String>>,
    subtypes: FxHashMap<(String, String), FxHashSet<String>>,
    templates: FxHashMap<(String, String), Arc<rules::template::Template>>,
    patterns: FxHashMap<String, crate::FlagWriteIndex>,
}

impl OverlaySymbols {
    fn name(&self, kind: &str, name: &str) -> String {
        if self.exact.contains(kind) {
            name.to_owned()
        } else {
            name.to_ascii_lowercase()
        }
    }

    pub fn new(ir: &rules::ir::RulesIr, overlays: &[Arc<HirFile>]) -> Self {
        let mut result = Self::default();
        result.exact.extend(
            ir.types
                .iter()
                .filter(|ty| ty.case_sensitive)
                .map(|ty| ir.strings().resolve(ty.name).to_owned()),
        );
        let mut counts = FxHashMap::<(String, String), usize>::default();
        let first_kinds = ir
            .types
            .iter()
            .filter(|ty| ty.resolution == rules::ir::TypeResolution::First)
            .map(|ty| ir.strings.resolve(ty.name))
            .collect::<FxHashSet<_>>();
        for (i, hir) in overlays.iter().enumerate() {
            if let Some(path) = hir.logical_path() {
                result.paths.insert(path.clone());
            }
            for definition in hir.definitions() {
                let kind = definition.kind.to_ascii_lowercase();
                let name = result.name(&kind, &definition.name);
                result
                    .members
                    .entry(kind.clone())
                    .or_default()
                    .insert(name.clone());
                if first_kinds.contains(kind.as_str()) {
                    let entry = result
                        .first
                        .entry((kind.clone(), name.clone()))
                        .or_insert((i, definition.range));
                    if (vfs::ListingPath::new(hir.logical_path()), definition.range)
                        < (
                            vfs::ListingPath::new(overlays[entry.0].logical_path()),
                            entry.1,
                        )
                    {
                        *entry = (i, definition.range);
                    }
                }
                *counts.entry((kind.clone(), name)).or_default() += 1;
                if definition.name.contains('$') {
                    result
                        .patterns
                        .entry(kind)
                        .or_default()
                        .record(&definition.name);
                }
            }
            for attributes in hir.definition_attributes() {
                result
                    .subtypes
                    .entry((
                        attributes.kind.to_ascii_lowercase(),
                        result.name(&attributes.kind, &attributes.name),
                    ))
                    .or_default()
                    .extend(
                        attributes
                            .subtypes
                            .iter()
                            .map(|name| name.to_ascii_lowercase()),
                    );
            }
        }
        for (i, hir) in overlays.iter().enumerate() {
            for definition in hir.definitions() {
                let key = (
                    definition.kind.to_ascii_lowercase(),
                    result.name(&definition.kind, &definition.name),
                );
                if (counts.get(&key) == Some(&1)
                    || result.first.get(&key) == Some(&(i, definition.range)))
                    && let Some(template) =
                        hir.dynamic_template(&definition.kind, &definition.name, definition.range)
                {
                    result.templates.insert(key, Arc::new(template.clone()));
                }
            }
        }
        result
    }

    pub(crate) fn supplies(&self, path: &text::LogicalPath) -> bool {
        self.paths.contains(path)
    }
    pub(crate) fn registration(&self, kind: &str, name: &str) -> Option<(usize, text::TextRange)> {
        self.first
            .get(&(kind.to_ascii_lowercase(), self.name(kind, name)))
            .copied()
    }

    pub fn member(&self, kind: &str, name: &str) -> bool {
        self.members
            .get(&kind.to_ascii_lowercase())
            .is_some_and(|names| names.contains(&self.name(kind, name)))
    }
    pub fn subtype(&self, kind: &str, name: &str, subtype: &str) -> bool {
        self.subtypes
            .get(&(kind.to_ascii_lowercase(), self.name(kind, name)))
            .is_some_and(|names| names.contains(&subtype.to_ascii_lowercase()))
    }
    /// Outer None permits an index lookup. Some(None) denotes an overriding
    /// unavailable or ambiguous overlay, which must suppress that fallback.
    pub fn template(
        &self,
        kind: &str,
        name: &str,
    ) -> Option<Option<Arc<rules::template::Template>>> {
        self.member(kind, name).then(|| {
            self.templates
                .get(&(kind.to_ascii_lowercase(), self.name(kind, name)))
                .cloned()
        })
    }
    pub fn pattern_member(&self, kind: &str, name: &str) -> bool {
        self.patterns
            .get(&kind.to_ascii_lowercase())
            .is_some_and(|patterns| {
                patterns.membership(name) != crate::FlagWriteMembership::Unknown
            })
    }
}
