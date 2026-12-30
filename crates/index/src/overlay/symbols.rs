//! Immutable overlay namespaces shared by semantic lookups in one fact view.
use crate::WorkspaceIndex;
use hir::HirFile;
use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::collections::hash_map::Entry;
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
                        && crate::overlay::facts::same_declarations(a, b))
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
    kinds: FxHashMap<Arc<str>, KindSymbols>,
}

#[derive(Default)]
struct KindSymbols {
    // Only first-registration and template kinds need a decision per
    // name. Large plain namespaces (notably localisation) use a set.
    names: FxHashSet<Box<str>>,
    members: FxHashMap<Box<str>, Member>,
    subtypes: FxHashMap<Box<str>, FxHashSet<Arc<str>>>,
    patterns: crate::FlagWriteIndex,
}

struct Member {
    selection: Selection,
    template: Option<Arc<rules::template::Template>>,
}

enum Selection {
    First(usize, text::TextRange),
    Unique,
    Ambiguous,
}

fn folded(kind: &Arc<str>) -> Arc<str> {
    match WorkspaceIndex::lookup_name(kind) {
        Cow::Borrowed(_) => Arc::clone(kind),
        Cow::Owned(folded) => folded.into(),
    }
}

impl OverlaySymbols {
    fn name<'a>(&self, kind: &str, name: &'a str) -> Cow<'a, str> {
        if self.exact.contains(kind) {
            Cow::Borrowed(name)
        } else {
            WorkspaceIndex::lookup_name(name)
        }
    }

    pub fn new(ir: &rules::ir::RulesIr, overlays: &[Arc<HirFile>]) -> Self {
        let mut result = Self::default();
        if overlays.is_empty() {
            return result;
        }
        let templates = overlays
            .iter()
            .flat_map(|hir| hir.dynamic_templates())
            .map(|t| WorkspaceIndex::lookup_name(&t.kind))
            .collect::<FxHashSet<_>>();
        let mut first_kinds = FxHashSet::default();
        for ty in &ir.types {
            let kind = ir.strings.resolve(ty.name);
            if ty.case_sensitive {
                result.exact.insert(kind.to_owned());
            }
            if ty.resolution == rules::ir::TypeResolution::First {
                first_kinds.insert(kind);
            }
        }
        // One entry represents both membership and the choice of body.
        // Even declarations without bodies participate in that choice.
        for (i, hir) in overlays.iter().enumerate() {
            if let Some(path) = hir.logical_path() {
                result.paths.insert(path.clone());
            }
            for definition in hir.definitions() {
                let kind = folded(&definition.kind);
                let name = result
                    .name(&kind, &definition.name)
                    .into_owned()
                    .into_boxed_str();
                let first = first_kinds.contains(kind.as_ref());
                let plain = !first && !templates.contains(kind.as_ref());
                let group = result.kinds.entry(kind).or_default();
                if definition.name.contains('$') {
                    group.patterns.record(&definition.name);
                }
                if plain {
                    group.names.insert(name);
                    continue;
                }
                let range = definition.range;
                match group.members.entry(name) {
                    Entry::Vacant(slot) => {
                        slot.insert(Member {
                            selection: if first {
                                Selection::First(i, range)
                            } else {
                                Selection::Unique
                            },
                            template: None,
                        });
                    }
                    Entry::Occupied(mut slot) => {
                        let selection = &mut slot.get_mut().selection;
                        if let Selection::First(file, previous) = selection {
                            if (vfs::ListingPath::new(hir.logical_path()), range)
                                < (
                                    vfs::ListingPath::new(overlays[*file].logical_path()),
                                    *previous,
                                )
                            {
                                *selection = Selection::First(i, range);
                            }
                        } else {
                            *selection = Selection::Ambiguous;
                        }
                    }
                }
            }
            for attrs in hir.definition_attributes() {
                if attrs.subtypes.is_empty() {
                    continue;
                }
                let name = result.name(&attrs.kind, &attrs.name);
                result
                    .kinds
                    .entry(folded(&attrs.kind))
                    .or_default()
                    .subtypes
                    .entry(name.into_owned().into_boxed_str())
                    .or_default()
                    .extend(attrs.subtypes.iter().map(folded));
            }
        }
        // Resolve only winning bodies, after every overlay has contributed.
        for (i, hir) in overlays.iter().enumerate() {
            if hir.dynamic_templates().is_empty() {
                continue;
            }
            for definition in hir.definitions() {
                let kind = WorkspaceIndex::lookup_name(&definition.kind);
                let name = result.name(&definition.kind, &definition.name);
                let Some(member) = result
                    .kinds
                    .get_mut(kind.as_ref())
                    .and_then(|group| group.members.get_mut(name.as_ref()))
                else {
                    continue;
                };
                let selected = match member.selection {
                    Selection::First(file, range) => (file, range) == (i, definition.range),
                    Selection::Unique => true,
                    Selection::Ambiguous => false,
                };
                if selected
                    && let Some(template) =
                        hir.dynamic_template(&definition.kind, &definition.name, definition.range)
                {
                    member.template = Some(Arc::new(template.clone()));
                }
            }
        }
        result
    }

    fn group(&self, kind: &str) -> Option<&KindSymbols> {
        self.kinds.get(WorkspaceIndex::lookup_name(kind).as_ref())
    }

    fn entry(&self, kind: &str, name: &str) -> Option<&Member> {
        let group = self.group(kind)?;
        let key = self.name(kind, name);
        if group.names.is_empty() {
            group.members.get(key.as_ref())
        } else {
            static PLAIN: Member = Member {
                selection: Selection::Unique,
                template: None,
            };
            group.names.contains(key.as_ref()).then_some(&PLAIN)
        }
    }

    pub(crate) fn supplies(&self, path: &text::LogicalPath) -> bool {
        self.paths.contains(path)
    }
    pub(crate) fn registration(&self, kind: &str, name: &str) -> Option<(usize, text::TextRange)> {
        match self.entry(kind, name)?.selection {
            Selection::First(file, range) => Some((file, range)),
            Selection::Unique | Selection::Ambiguous => None,
        }
    }

    pub fn member(&self, kind: &str, name: &str) -> bool {
        self.entry(kind, name).is_some()
    }
    pub fn subtype(&self, kind: &str, name: &str, subtype: &str) -> bool {
        self.group(kind)
            .and_then(|group| group.subtypes.get(self.name(kind, name).as_ref()))
            .is_some_and(|names| names.contains(WorkspaceIndex::lookup_name(subtype).as_ref()))
    }
    /// Outer None permits an index lookup. Some(None) denotes an overriding
    /// unavailable or ambiguous overlay, which must suppress that fallback.
    pub fn template(
        &self,
        kind: &str,
        name: &str,
    ) -> Option<Option<Arc<rules::template::Template>>> {
        self.entry(kind, name).map(|member| member.template.clone())
    }
    pub fn pattern_member(&self, kind: &str, name: &str) -> bool {
        self.group(kind).is_some_and(|group| {
            group.patterns.membership(name) != crate::FlagWriteMembership::Unknown
        })
    }
}
