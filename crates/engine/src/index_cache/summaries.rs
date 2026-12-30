//! File-local ownership checks for stored summaries. Keep the original
//! definition order and avoid copying names into a second symbol table.
use index::Definition;
use text::TextRange;

use super::IndexCacheError;

#[derive(Default)]
pub(super) struct SummaryOwners {
    order: Vec<usize>,
    seen: Vec<bool>,
}

impl SummaryOwners {
    pub(super) fn reset(&mut self, definitions: &[Definition]) {
        self.order.clear();
        self.order.extend(0..definitions.len());
        self.order
            .sort_unstable_by_key(|&index| definitions[index].range);
        self.seen.clear();
        self.seen.resize(definitions.len(), false);
    }

    pub(super) fn owner(
        &self,
        definitions: &[Definition],
        range: TextRange,
        kind: &str,
        name: &str,
    ) -> Option<usize> {
        let first = self
            .order
            .partition_point(|&index| definitions[index].range < range);
        self.order[first..]
            .iter()
            .copied()
            .take_while(|&index| definitions[index].range == range)
            .find(|&index| {
                let definition = &definitions[index];
                definition.kind.eq_ignore_ascii_case(kind)
                    && definition.name.eq_ignore_ascii_case(name)
            })
    }

    pub(super) fn validate(
        &mut self,
        definitions: &[Definition],
        range: TextRange,
        kind: &str,
        name: &str,
        label: &str,
    ) -> Result<(), IndexCacheError> {
        let Some(index) = self.owner(definitions, range, kind, name) else {
            return Err(IndexCacheError::InvalidData(format!(
                "{label} summary {kind} `{name}` has no matching definition"
            )));
        };
        // Always select the same first matching slot, even if the shard
        // itself has duplicate declarations at this exact range.
        if std::mem::replace(&mut self.seen[index], true) {
            return Err(IndexCacheError::InvalidData(format!(
                "duplicate {label} summary {kind} `{name}`"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_identity_includes_range_kind_and_ascii_folded_name() {
        let make = |start, kind: &str, name: &str| Definition {
            kind: kind.into(),
            name: name.into(),
            file_id: crate::SourceFileId::new(1),
            range: TextRange::new(start, start + 5).unwrap(),
            selection_range: TextRange::empty(start),
            active: true,
        };
        let defs = [
            make(15, "effect", "A"),
            make(1, "effect", "a"),
            make(1, "effect", "B"),
            make(1, "trigger", "A"),
            make(1, "effect", "A"),
        ];
        let mut owners = SummaryOwners::default();
        owners.reset(&defs);
        for def in &defs[..4] {
            owners
                .validate(&defs, def.range, &def.kind, &def.name, "attribute")
                .unwrap();
        }
        assert!(matches!(
            owners.validate(&defs, defs[1].range, "EFFECT", "A", "attribute"),
            Err(IndexCacheError::InvalidData(message)) if message.contains("duplicate")
        ));
        assert!(matches!(
            owners.validate(&defs, defs[0].range, "effect", "B", "attribute"),
            Err(IndexCacheError::InvalidData(message)) if message.contains("no matching definition")
        ));
        owners.reset(&defs);
        owners
            .validate(&defs, defs[1].range, "EFFECT", "A", "dynamic definition")
            .unwrap();
    }
}
