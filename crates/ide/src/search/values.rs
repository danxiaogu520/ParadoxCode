//! Match readable values in file order. A compact permutation maps hits
//! back to the panel's key/language order without retaining folded values.

use super::{EditorLocalisationEntry, EditorLocalisations, LOCALISATION_BYTES, LocalisationQuery};
use crate::{CancellationToken, Cancelled};
use rustc_hash::FxHashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub(super) enum ValueCase {
    Ascii,
    AsciiChangesOnly,
    Unicode,
}

impl ValueCase {
    pub(super) fn classify(value: &str) -> Self {
        if value.is_ascii() {
            Self::Ascii
        } else if value
            .chars()
            .any(|ch| !ch.is_ascii() && !ch.to_lowercase().eq(std::iter::once(ch)))
        {
            Self::Unicode
        } else {
            Self::AsciiChangesOnly
        }
    }
}

impl EditorLocalisations {
    pub(super) fn value_order_bytes(&self) -> usize {
        self.entries.len() * std::mem::size_of::<u32>()
    }

    /// One slot per file-local entry, holding its position in the sorted
    /// entry table. Never publish a partially built permutation on cancellation.
    fn value_order(&self, cancellation: &CancellationToken) -> Result<&[u32], Cancelled> {
        if let Some(order) = self.value_order.get() {
            return Ok(order);
        }
        let mut starts = FxHashMap::default();
        let mut base = 0;
        for file in self.files.values() {
            starts.insert(Arc::as_ptr(file), base);
            base += file.values.len();
        }
        debug_assert_eq!(base, self.entries.len());
        let mut order = vec![0; self.entries.len()];
        for (row, entry) in self.entries.iter().enumerate() {
            cancellation.checkpoint()?;
            let slot = starts[&Arc::as_ptr(&entry.data)] + entry.index as usize;
            order[slot] = u32::try_from(row).expect("bounded localisation corpus");
        }
        Ok(self.value_order.get_or_init(|| order.into_boxed_slice()))
    }

    pub(super) fn match_values(
        &self,
        query: &LocalisationQuery,
        accept: impl Fn(&EditorLocalisationEntry) -> bool,
        cancellation: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, Cancelled> {
        if self.value_order_bytes() > LOCALISATION_BYTES.saturating_sub(self.retained_bytes) {
            return Ok(None);
        }
        let mut hits = vec![0; self.entries.len()];
        let Some(anchor) = query.words().iter().max_by_key(|word| word.needle().len()) else {
            return Ok(Some(hits));
        };
        // Status, roots and language can rule out most versions. Check
        // them in presentation order before touching potentially large values.
        let mut selected = 0;
        for (entry, flag) in self.entries.iter().zip(&mut hits) {
            cancellation.checkpoint()?;
            if accept(entry) {
                *flag = 1;
                selected += 1;
            }
        }
        if selected <= self.entries.len() / 32 {
            if selected > 0 {
                for (entry, flag) in self.entries.iter().zip(&mut hits) {
                    cancellation.checkpoint()?;
                    if *flag != 0 && !query.matches(entry.value()) {
                        *flag = 0;
                    }
                }
            }
            return Ok(Some(hits));
        }
        let ascii = query.words().iter().all(|word| word.needle().is_ascii());
        let mut order = self.value_order(cancellation)?.iter();
        let mut batch = ValueBatch::default();
        for file in self.files.values() {
            for record in &file.values {
                cancellation.checkpoint()?;
                let row = *order.next().expect("one slot per localisation") as usize;
                if std::mem::take(&mut hits[row]) == 0 {
                    continue;
                }
                if !ascii && matches!(record.case, ValueCase::Ascii) {
                    continue;
                }
                let value = record
                    .readable
                    .as_deref()
                    .unwrap_or_else(|| file.slice(record.readable_range));
                // Length changes and contextual Greek sigma are handled by
                // the same full-string conversion used for individual queries.
                if matches!(record.case, ValueCase::Unicode) {
                    hits[row] = u8::from(query.matches_folded(&value.to_lowercase()));
                    continue;
                }
                if value.len() < anchor.needle().len() {
                    continue;
                }
                batch.text.push_str(value);
                batch.ends.push((batch.text.len(), row));
                batch.text.push('\0');
                if batch.text.len() >= 128 * 1024 || batch.ends.len() >= 2048 {
                    batch.flush(query, anchor, &mut hits);
                }
            }
        }
        batch.flush(query, anchor, &mut hits);
        Ok(Some(hits))
    }
}

#[derive(Default)]
struct ValueBatch {
    text: String,
    ends: Vec<(usize, usize)>,
}

impl ValueBatch {
    fn flush(
        &mut self,
        query: &LocalisationQuery,
        anchor: &memchr::memmem::Finder<'_>,
        hits: &mut [u8],
    ) {
        self.text.make_ascii_lowercase();
        let mut start = 0;
        // A long word cannot cross our separator. Locate it in the entire
        // batch, then check the remaining words within that entry alone.
        if anchor.needle().len() >= 3 && !anchor.needle().contains(&0) {
            while let Some(relative) = anchor.find(&self.text.as_bytes()[start..]) {
                let at = start + relative;
                let index = self.ends.partition_point(|&(end, _)| end <= at);
                let (end, row) = self.ends[index];
                let begin = if index == 0 {
                    0
                } else {
                    self.ends[index - 1].0 + 1
                };
                hits[row] = u8::from(
                    query.words().len() == 1 || query.matches_folded(&self.text[begin..end]),
                );
                start = end + 1;
            }
        } else {
            for &(end, row) in &self.ends {
                hits[row] = u8::from(query.matches_folded(&self.text[start..end]));
                start = end + 1;
            }
        }
        self.text.clear();
        self.ends.clear();
    }
}
