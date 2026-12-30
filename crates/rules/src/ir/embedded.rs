//! Build-private layout for the bundled arena. External rule files keep
//! the complete, independently decodable JSON from `bake::compile`.
use super::{Interner, RulesIr};
use serde::Deserialize;
use std::{borrow::Cow, sync::Arc, thread};

/// Independent JSON sections of one immutable build. The compiler writes
/// owned buffers and the bundled game supplies static slices at startup.
pub struct EmbeddedParts<T> {
    pub fields: T,
    pub schemas: T,
    pub strings: T,
    pub catalog: T,
}

impl RulesIr {
    /// Separates the large, independently decodable tables for embedding.
    ///
    /// # Errors
    /// Returns an error if a table cannot be serialized.
    pub fn into_embedded_parts(mut self) -> Result<EmbeddedParts<Vec<u8>>, serde_json::Error> {
        let fields = serde_json::to_vec(&crate::bake::Rows(&std::mem::take(&mut self.fields)))?;
        let schemas = serde_json::to_vec(&crate::bake::Rows(&std::mem::take(&mut self.schemas)))?;
        let strings = serde_json::to_vec(&std::mem::take(&mut self.strings).strings)?;
        let catalog = crate::bake::sorted_json(&self)?;
        Ok(EmbeddedParts {
            fields,
            schemas,
            strings,
            catalog,
        })
    }

    /// Loads sections and their canonical identity from the same trusted build.
    /// Use [`Self::from_baked`] for external input.
    ///
    /// # Errors
    /// Returns a decoding error if a section is malformed.
    pub fn from_embedded_parts(
        parts: EmbeddedParts<&'static [u8]>,
        identity: crate::RuleHash,
    ) -> Result<Arc<Self>, serde_json::Error> {
        let workers = thread::available_parallelism().map_or(1, usize::from);
        let ir = Arc::new(parts.decode(workers)?);
        Self::prepare_shared(&ir, Some(identity));
        Ok(ir)
    }
}

impl EmbeddedParts<&'static [u8]> {
    fn decode(self, workers: usize) -> Result<RulesIr, serde_json::Error> {
        thread::scope(|scope| {
            let fields = task(scope, workers >= 2, move || {
                serde_json::from_slice(self.fields)
            });
            let schemas = task(scope, workers >= 3, move || {
                serde_json::from_slice(self.schemas)
            });
            let strings = task(scope, workers >= 4, move || decode_strings(self.strings));
            let mut ir: RulesIr = serde_json::from_slice(self.catalog)?;
            ir.strings = strings()?;
            ir.schemas = schemas()?;
            ir.fields = fields()?;
            Ok(ir.restore_lookups())
        })
    }
}

// If the system cannot start another worker, run that part on the caller.
fn task<'s, T: Send + 's>(
    scope: &'s thread::Scope<'s, '_>,
    parallel: bool,
    decode: impl FnOnce() -> T + Copy + Send + 's,
) -> impl FnOnce() -> T {
    let handle = if parallel {
        thread::Builder::new().spawn_scoped(scope, decode).ok()
    } else {
        None
    };
    move || match handle {
        Some(handle) => handle.join().expect("embedded rule worker"),
        None => decode(),
    }
}

fn decode_strings(bytes: &'static [u8]) -> Result<Interner, serde_json::Error> {
    // Serde borrows unescaped strings and owns only the strings it unescapes.
    #[derive(Deserialize)]
    struct Spelling<'a>(#[serde(borrow)] Cow<'a, str>);
    let entries: Vec<Spelling<'static>> = serde_json::from_slice(bytes)?;
    let mut strings = Interner {
        strings: entries.into_iter().map(|word| word.0).collect(),
        index: Default::default(),
    };
    strings.restore_index();
    Ok(strings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tables_decode_with_any_worker_budget() {
        static DATA: std::sync::OnceLock<EmbeddedParts<Vec<u8>>> = std::sync::OnceLock::new();
        let parts = DATA.get_or_init(|| {
            let mut ir = RulesIr::empty();
            ir.strings.intern_verbatim("MixedCase");
            ir.into_embedded_parts().unwrap()
        });
        let decode = |workers| {
            EmbeddedParts {
                fields: parts.fields.as_slice(),
                schemas: parts.schemas.as_slice(),
                strings: parts.strings.as_slice(),
                catalog: parts.catalog.as_slice(),
            }
            .decode(workers)
            .unwrap()
        };
        let sequential = decode(1);
        let name = sequential.strings.lookup_verbatim("MixedCase").unwrap();
        for workers in 2..=4 {
            let ir = decode(workers);
            assert_eq!(ir.strings.resolve(name), "MixedCase");
            assert_eq!(ir.fingerprint(), sequential.fingerprint());
        }
    }

    #[test]
    fn static_and_escaped_spellings_use_the_same_lookup_rules() {
        let strings =
            decode_strings(br#"["plain","quote\"","lower","C:\\demo","\u4e2d"]"#).unwrap();
        assert!(matches!(strings.strings[0], Cow::Borrowed(_)));
        assert!(matches!(strings.strings[1], Cow::Owned(_)));
        for (i, text) in ["plain", "quote\"", "lower", "C:\\demo", "中"]
            .into_iter()
            .enumerate()
        {
            let symbol = strings.lookup_verbatim(text).unwrap();
            assert_eq!(symbol.index(), i);
            assert_eq!(strings.resolve(symbol), text);
        }
        assert_eq!(
            strings.lookup_folded("LoWeR"),
            strings.lookup_verbatim("lower")
        );
    }
}
