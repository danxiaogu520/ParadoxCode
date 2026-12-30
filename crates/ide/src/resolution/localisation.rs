//! Select localisation declarations by language, layer and replacement policy.

use super::*;

/// Extracts the localisation language from a file's logical path. Both `localisation/l_english/...`
/// and `localisation/domination_l_english.yml` yield `english`; non-localisation files yield `None`.
pub(crate) fn localisation_language(path: Option<&LogicalPath>) -> Option<String> {
    let path = path?.as_str();
    for segment in path.split('/') {
        if let Some(language) = segment
            .strip_prefix("l_")
            .filter(|language| !language.is_empty())
        {
            let language = language
                .strip_suffix(".yml")
                .or_else(|| language.strip_suffix(".yaml"))
                .unwrap_or(language);
            return Some(language.to_owned());
        }
    }
    let file = path.rsplit('/').next()?;
    let after = file
        .rfind("_l_")
        .map(|index| &file[index + 3..])
        .unwrap_or_default();
    let language = after
        .strip_suffix(".yml")
        .or_else(|| after.strip_suffix(".yaml"))
        .unwrap_or(after);
    (!language.is_empty()).then(|| language.to_owned())
}

/// Prefer the configured language, then English for navigation. Use the
/// filename only when a header is unavailable, such as an offline cache
/// filtered to a different language. A sole declaration remains navigable.
pub(crate) fn prefer_localisation_language_for_snapshot(
    snapshot: &AnalysisSnapshot,
    mut candidates: Vec<ResolutionDefinition>,
) -> Vec<ResolutionDefinition> {
    if candidates.len() < 2 {
        return candidates;
    }
    let target = snapshot.localisation_preview_language();
    let ranks = candidates
        .iter()
        .map(|candidate| {
            let header = crate::localisation::localisation_header(snapshot, candidate);
            let language = header
                .clone()
                .or_else(|| localisation_language(candidate.location.path.as_ref()));
            match language.as_deref() {
                Some(lang) if vfs::preview_language_is_target(Some(lang), target) => {
                    u8::from(header.is_none())
                }
                Some(lang) if vfs::preview_language_is_target(Some(lang), "english") => {
                    2 + u8::from(header.is_none())
                }
                _ => 4,
            }
        })
        .collect::<Vec<_>>();
    let best = ranks.iter().min().copied();
    let mut ranks = ranks.into_iter();
    candidates.retain(|_| ranks.next() == best);
    order_localisation(snapshot, &mut candidates);
    candidates
}

/// Replacement files are a separate pass after the ordinary collection is built.
pub(crate) fn is_localisation_replace(path: Option<&LogicalPath>) -> bool {
    const PREFIX: &str = "localisation/replace/";
    path.and_then(|path| path.as_str().get(..PREFIX.len()))
        .is_some_and(|part| part.eq_ignore_ascii_case(PREFIX))
}

/// The ordinary lookup index sorts equal keys by value and lower_bound reads
/// the first. Replacement entries then update the value in load order. Put
/// the effective candidate last for navigation, search and previews alike.
pub(crate) fn order_localisation(
    snapshot: &AnalysisSnapshot,
    candidates: &mut [ResolutionDefinition],
) {
    if candidates.len() < 2 {
        return;
    }
    candidates.sort_by_key(|candidate| (candidate.priority, candidate.location.range));
    candidates.sort_by(|left, right| {
        vfs::ListingPath::new(left.location.path.as_ref())
            .cmp(&vfs::ListingPath::new(right.location.path.as_ref()))
    });
    // Stable sort retains the VFS listing order for replacement entries.
    candidates.sort_by_cached_key(|candidate| {
        let replace = is_localisation_replace(candidate.location.path.as_ref());
        let value = if replace {
            None
        } else {
            crate::localisation::localisation_order_value(snapshot, candidate)
                .map(std::cmp::Reverse)
        };
        (replace, value)
    });
}

pub(crate) fn effective_localisation_candidate(
    candidates: &[ResolutionDefinition],
) -> Option<&ResolutionDefinition> {
    candidates.last()
}

/// Resolves localisation keys to their effective displayed value — exactly one
/// value per key, in the workspace target language. The entry's language
/// header determines eligibility. Apply the same two loading passes as hover.
///
/// Used by the LSP mission preview to resolve mission titles (`{id}_title`).
/// The query probes active overlays and the exact index bucket for each key.
pub fn localisation_values_by_key<'a>(
    snapshot: &AnalysisSnapshot,
    keys: &'a [&'a str],
    cancellation: &CancellationToken,
) -> Result<HashMap<String, (Option<String>, String)>, Cancelled> {
    cancellation.checkpoint()?;
    let target = snapshot.localisation_preview_language();
    let mut resolved = HashMap::new();
    for &key in keys {
        cancellation.checkpoint()?;
        let mut candidates = sorted_symbol_candidates(snapshot, "localisation", key, cancellation)?;
        order_localisation(snapshot, &mut candidates);
        for definition in candidates.iter().rev() {
            cancellation.checkpoint()?;
            let Some((language, value)) =
                crate::localisation::localisation_preview(snapshot, definition)
            else {
                continue;
            };
            if !vfs::preview_language_is_target(language.as_deref(), target) {
                continue;
            }
            if !value.is_empty() {
                resolved.insert(key.to_owned(), (language, value));
            }
            break;
        }
    }
    Ok(resolved)
}
