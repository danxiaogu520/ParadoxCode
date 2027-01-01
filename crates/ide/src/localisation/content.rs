//! Position and symbol queries shared by inline localisation features.
mod commands;

use crate::types::{CancellationToken, Cancelled};
pub(crate) use commands::{Commands, advice_reason};
use engine::AnalysisSnapshot;
use parser::localisation_text::{Fragment, Part, fragments};
use parser::{CstNode, ParsedFile};
use rules::ir::SymbolFacts;
use std::sync::Arc;
use text::TextSize;

use crate::ir::queries::SnapshotSymbolFacts;
use crate::support::{ParsedContent, ParsedInput};

/// Localisation nodes are non-overlapping lines. A cursor or viewport near the end of a
/// generated translation file must not require walking every preceding entry.
pub(crate) fn entries_from(
    parsed: &ParsedFile,
    start: TextSize,
) -> impl Iterator<Item = CstNode<'_>> {
    let root = parsed.root();
    let mut lo = 0;
    let mut hi = root.child_count();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if root.child(mid).is_some_and(|n| n.range().end() < start) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo..root.child_count()).filter_map(move |index| root.child(index))
}

pub(crate) struct Cursor<'a> {
    pub fragment: Fragment<'a>,
    pub part: Part<'a>,
    pub previous: Option<&'a str>,
    pub next: Option<&'a str>,
}

pub(crate) fn cursor(input: &ParsedInput, position: TextSize) -> Option<Cursor<'_>> {
    let ParsedContent::Text(parsed) = &input.parsed;
    let entry = entries_from(parsed, position).next()?;
    if position < entry.range().start() || !input.source.is_char_boundary(position as usize) {
        return None;
    }
    let fragment = fragments(parsed, entry)
        .find(|f| f.range.start() <= position && position <= f.body.range.end())?;
    let mut parts = fragment.parts().peekable();
    let mut previous = None;
    while let Some(part) = parts.next() {
        if position <= part.range.end() {
            return Some(Cursor {
                fragment,
                part,
                previous,
                next: parts.peek().map(|p| p.text),
            });
        }
        previous = Some(part.text);
    }
    None
}

pub(crate) fn member(snapshot: &AnalysisSnapshot, kind: &str, name: &str) -> bool {
    snapshot.ir().type_by_name(kind).is_some_and(|ty| {
        let facts = SnapshotSymbolFacts { snapshot };
        if snapshot.ir().type_info(ty).open {
            facts.has_definition(ty, name)
        } else {
            facts.type_member(ty, name)
        }
    })
}

/// A saved target uses the same syntax for local and global bindings. Resolve this
/// in the current snapshot so a newly opened script can change the winner.
pub(crate) fn binding_kind<'a>(snapshot: &AnalysisSnapshot, kind: &'a str, name: &str) -> &'a str {
    if kind == "event_target"
        && !member(snapshot, kind, name)
        && member(snapshot, "global_event_target", name)
    {
        "global_event_target"
    } else {
        kind
    }
}

pub(crate) fn colours(snapshot: &AnalysisSnapshot) -> impl Iterator<Item = &str> {
    let ir = snapshot.ir();
    ir.enum_by_name("localisation_colours")
        .into_iter()
        .flat_map(|id| ir.enum_info(id).rows.iter())
        .map(|row| ir.strings().resolve(row.spelling))
}

pub(crate) fn colour_doc<'a>(snapshot: &'a AnalysisSnapshot, name: &str) -> Option<&'a str> {
    let ir = snapshot.ir();
    ir.enum_doc(ir.enum_by_name("localisation_colours")?, name)
}

/// A small, revision-local vocabulary derived from the active translation of a typed
/// symbol. For instance estate_nobles = Adel supplies GetAdelName in German.
pub(crate) struct NameCommand {
    pub name: String,
    pub key: String,
    pub family: String,
    pub location: Option<crate::types::Location>,
    language: Option<String>,
}

impl NameCommand {
    pub fn applies(&self, language: &str) -> bool {
        vfs::preview_language_is_target(self.language.as_deref(), language)
    }
}

pub(crate) fn document_language(
    snapshot: &AnalysisSnapshot,
    input: &ParsedInput,
    position: TextSize,
) -> String {
    let header =
        crate::localisation::header_at(snapshot, input.document.as_ref(), input.file, position);
    header
        .map(|s| s.strip_prefix("l_").unwrap_or(&s).to_owned())
        .or_else(|| crate::resolution::localisation_language(input.path.as_ref()))
        .unwrap_or_else(|| snapshot.localisation_preview_language().to_owned())
}

pub(crate) fn name_commands(
    snapshot: &AnalysisSnapshot,
    cancellation: &CancellationToken,
) -> Result<Arc<Vec<NameCommand>>, Cancelled> {
    const KEY: &str = "localisation-name-commands";
    let revision = snapshot.revision();
    if let Some(cached) = snapshot.query_cache().get(revision, KEY) {
        return Ok(cached);
    }
    let mut commands = Vec::new();
    let words = hir::localisation::Vocabulary::new(snapshot.ir());
    for family in words.name_commands.entries() {
        let mut keys = std::collections::BTreeSet::new();
        for (def, active) in snapshot
            .index()
            .definitions_for_kind_with_state(family.name)
        {
            cancellation.checkpoint()?;
            if active && snapshot.source_is_effective(None, Some(def.file_id)) {
                keys.insert(def.name.as_ref());
            }
        }
        for doc in snapshot.documents().values() {
            cancellation.checkpoint()?;
            if let Some(hir) = doc.hir()
                && snapshot.source_is_effective(Some(doc.id()), None)
            {
                for def in hir
                    .definitions()
                    .iter()
                    .filter(|d| d.kind.as_ref() == family.name)
                {
                    keys.insert(def.name.as_str());
                }
            }
        }
        // Seed English completion for a standalone document without game data.
        // A loaded translation (even one which cannot form an identifier) wins.
        let mut defaults = words
            .english_names(family.name)
            .entries()
            .filter(|row| keys.is_empty() || keys.contains(row.name))
            .filter_map(|row| Some((row.name, row.literals().next()?)))
            .collect::<std::collections::BTreeMap<_, _>>();
        for key in keys {
            let mut candidates = crate::resolution::sorted_symbol_candidates(
                snapshot,
                "localisation",
                key,
                cancellation,
            )?;
            crate::resolution::order_localisation(snapshot, &mut candidates);
            let mut seen = std::collections::HashSet::new();
            for definition in candidates.iter().rev() {
                cancellation.checkpoint()?;
                let Some((language, value)) =
                    crate::localisation::localisation_preview(snapshot, definition)
                else {
                    continue;
                };
                if vfs::preview_language_is_target(language.as_deref(), "english") {
                    defaults.remove(key);
                }
                if !seen.insert(language.clone())
                    || value.is_empty()
                    || !value
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
                {
                    continue;
                }
                commands.push(NameCommand {
                    name: format!("Get{value}Name"),
                    key: key.to_owned(),
                    family: family.name.to_owned(),
                    language,
                    location: Some(crate::resolution::definition_selection_location(definition)),
                });
            }
        }
        for (key, value) in defaults {
            commands.push(NameCommand {
                name: format!("Get{value}Name"),
                key: key.to_owned(),
                family: family.name.to_owned(),
                language: Some("english".to_owned()),
                location: None,
            });
        }
    }
    let commands = Arc::new(commands);
    snapshot.query_cache().insert(
        revision,
        engine::CacheDomain::Documents,
        KEY.to_owned(),
        Arc::clone(&commands),
    );
    Ok(commands)
}
