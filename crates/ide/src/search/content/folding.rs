//! Immutable disk text can be classified once. Keep only sparse Unicode
//! substitutions, never a second copy of the whole search corpus.

use engine::{AnalysisSnapshot, CacheDomain, SearchTexts};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(super) struct TextPlan {
    // For an encoded file, the flag records whether we can decode reliably.
    encoding: OnceLock<Option<bool>>,
    lowercase: OnceLock<Lowercase>,
}

pub(super) fn disk_plans(snapshot: &AnalysisSnapshot, corpus: &SearchTexts) -> Arc<Vec<TextPlan>> {
    let key = format!("editor-text-plan:{}", corpus.generation);
    if let Some(plans) = snapshot.query_cache().get(snapshot.revision(), &key) {
        return plans;
    }
    let plans = Arc::new(
        (0..corpus.files.len())
            .map(|_| TextPlan::default())
            .collect(),
    );
    snapshot.query_cache().insert(
        snapshot.revision(),
        CacheDomain::SearchTextPlan,
        key,
        Arc::clone(&plans),
    );
    plans
}

enum Lowercase {
    Ascii,
    // Each substitution is a single non-ASCII scalar with the same UTF-8 width.
    Sparse(Box<[(u32, char)]>),
    // Use the complete offset-preserving traversal for expansions and dense changes.
    Full,
}

impl Lowercase {
    fn classify(text: &str) -> Self {
        if text.is_ascii() {
            return Self::Ascii;
        }
        let mut changes = Vec::new();
        // Bound retained substitutions to 1/16 of the source size.
        let limit = text.len() / (16 * std::mem::size_of::<(u32, char)>());
        for (at, ch) in text.char_indices().filter(|(_, ch)| !ch.is_ascii()) {
            let mut lower = ch.to_lowercase();
            let first = lower.next().expect("lowercase is never empty");
            if lower.next().is_some() || first.len_utf8() != ch.len_utf8() {
                return Self::Full;
            }
            if first != ch {
                if changes.len() >= limit {
                    return Self::Full;
                }
                let Ok(at) = u32::try_from(at) else {
                    return Self::Full;
                };
                changes.push((at, first));
            }
        }
        Self::Sparse(changes.into_boxed_slice())
    }
}

impl TextPlan {
    pub(super) fn encoding(&self, text: &str) -> Option<bool> {
        *self.encoding.get_or_init(|| {
            text.bytes()
                .any(|byte| (0x10..=0x13).contains(&byte))
                .then(|| !text.contains('\u{fffd}'))
        })
    }

    /// Only valid for unencoded text. A single scratch buffer serves every
    /// source. Byte positions are identical to the original throughout.
    pub(super) fn lowercase<'a>(
        &self,
        text: &str,
        ascii_query: bool,
        scratch: &'a mut String,
    ) -> Option<&'a str> {
        let layout = self.lowercase.get_or_init(|| Lowercase::classify(text));
        let changes = match layout {
            Lowercase::Full => return None,
            Lowercase::Ascii if !ascii_query => return Some(""),
            Lowercase::Sparse(changes) if !ascii_query => changes.as_ref(),
            // A same-width substitution between non-ASCII scalars can never
            // create or destroy an ASCII substring.
            _ => &[],
        };
        scratch.clear();
        scratch.reserve(text.len());
        let mut start = 0;
        for &(at, ch) in changes {
            let at = at as usize;
            scratch.push_str(&text[start..at]);
            scratch.push(ch);
            start = at + ch.len_utf8();
        }
        scratch.push_str(&text[start..]);
        scratch.make_ascii_lowercase();
        Some(scratch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_case_changes_match_character_lowercasing_without_moving_offsets() {
        let text = format!("AÉaБЖ中文 🙂 ΕΣ {}ß", "X".repeat(1024));
        let expected = text
            .chars()
            .flat_map(char::to_lowercase)
            .collect::<String>();
        let plan = TextPlan::default();
        let mut scratch = String::new();
        assert_eq!(
            plan.lowercase(&text, false, &mut scratch),
            Some(expected.as_str())
        );
        let ascii = plan.lowercase(&text, true, &mut scratch).unwrap();
        assert_eq!(ascii.len(), expected.len());
        for query in ["a", "x", "xx", "b", "s", "x "] {
            assert!(
                ascii.match_indices(query).eq(expected.match_indices(query)),
                "{query}"
            );
        }
        for special in ["İ", "K", "П".repeat(200).as_str()] {
            let text = format!("{}{special}", "A".repeat(1024));
            assert_eq!(
                TextPlan::default().lowercase(&text, false, &mut scratch),
                None
            );
        }
    }
}
