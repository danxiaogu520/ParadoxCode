//! Dispatch lowering of expanded Template frames. A render can reuse its
//! own exact frames. Other invocations in the same immutable view can also
//! use that view's memo. Only the shared memo spans facts environments.
use super::{DispatchFacts, RenderedTemplate, parse_limit};
use crate::{HirFile, ScopeState};
use rules::{
    ir::{RulesIr, SchemaId, SymbolFacts},
    template::TemplateMemo,
};
use std::{cell::OnceCell, collections::HashMap, sync::Arc};

#[derive(Clone, Eq, Hash, PartialEq)]
struct FrameKey {
    schema: SchemaId,
    state: ScopeState,
    holes: Vec<text::TextRange>,
    text: String,
    byte_limit: usize,
}

fn dispatch_memo(facts: &dyn SymbolFacts) -> Option<Arc<TemplateMemo>> {
    const KEY: &str = "template:dispatch-frames";
    const BYTES: usize = 32 * 1024 * 1024;
    let memo = facts.shared_template_memo()?;
    if let Some(cache) = memo.get::<TemplateMemo>(KEY) {
        return Some(cache);
    }
    let cache = Arc::new(TemplateMemo::with_max_bytes(BYTES));
    memo.insert(KEY.into(), cache.clone(), BYTES);
    Some(memo.get(KEY).unwrap_or(cache))
}

// Kept only in the same immutable fact view. A recording adapter owns
// a private memo, so the first miss already captured all of this frame's
// positive and negative lookups for that file.
struct ViewFrame {
    key: FrameKey,
    hir: Arc<HirFile>,
    bytes: usize,
}

struct SharedFrame {
    key: FrameKey,
    hir: Arc<HirFile>,
    reads: crate::memo::Receipts,
}
fn frame_memo_key(key: &FrameKey) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hash);
    format!("template:dispatch-frame:{:x}", hash.finish())
}
fn shared_frame<E>(
    memo: &TemplateMemo,
    key: &str,
    frame: &FrameKey,
    facts: &dyn SymbolFacts,
    checkpoint: &mut dyn FnMut() -> Result<(), E>,
) -> Result<Option<Arc<HirFile>>, E> {
    let Some(cached) = memo.get::<SharedFrame>(key) else {
        return Ok(None);
    };
    // Hashes select a bucket only; the full frame proves identity.
    if cached.key != *frame {
        return Ok(None);
    }
    if let Some(probe) = facts.untracked_view()
        && !cached
            .reads
            .validate_and_replay(&DispatchFacts(probe), checkpoint)?
    {
        return Ok(None);
    }
    if cached
        .reads
        .validate_and_replay(&DispatchFacts(facts), checkpoint)?
    {
        Ok(Some(cached.hir.clone()))
    } else {
        Ok(None)
    }
}

enum Memo {
    Shared(Arc<TemplateMemo>),
    View(Arc<TemplateMemo>),
}

pub(super) struct Frames<'a> {
    ir: &'a RulesIr,
    facts: &'a dyn SymbolFacts,
    byte_limit: usize,
    cache_bytes: usize,
    local: HashMap<FrameKey, Arc<HirFile>>,
    memo: OnceCell<Option<Memo>>,
}

impl<'a> Frames<'a> {
    pub(super) fn new(
        ir: &'a RulesIr,
        facts: &'a dyn SymbolFacts,
        byte_limit: usize,
        cache_bytes: usize,
    ) -> Self {
        Self {
            ir,
            facts,
            byte_limit,
            cache_bytes,
            local: HashMap::new(),
            memo: OnceCell::new(),
        }
    }

    // Dispatch and pre-projection renders draw on one budget.
    pub(super) fn reserve(&mut self, bytes: usize) -> bool {
        if bytes > self.cache_bytes {
            return false;
        }
        self.cache_bytes -= bytes;
        true
    }

    pub(super) fn lower<E>(
        &mut self,
        rendered: &mut RenderedTemplate,
        schema: SchemaId,
        state: &ScopeState,
        callee: bool,
        checkpoint: &mut dyn FnMut() -> Result<(), E>,
    ) -> Result<Option<Arc<HirFile>>, E> {
        let frame = FrameKey {
            schema,
            state: state.clone(),
            holes: rendered.trial_holes.clone(),
            text: rendered.text.clone(),
            byte_limit: self.byte_limit,
        };
        if let Some(hir) = self.local.get(&frame) {
            return Ok(Some(hir.clone()));
        }
        // The caller-specific root remains transient. A hash only locates a
        // candidate. Both memo types compare the entire key before reuse.
        let memo = if callee && rendered.text.len() <= 64 * 1024 {
            self.memo
                .get_or_init(|| {
                    dispatch_memo(self.facts)
                        .map(Memo::Shared)
                        .or_else(|| self.facts.template_memo().map(Memo::View))
                })
                .as_ref()
        } else {
            None
        };
        let key = memo.map(|_| frame_memo_key(&frame));
        match (memo, key.as_deref()) {
            (Some(Memo::Shared(memo)), Some(key)) => {
                if let Some(hir) = shared_frame(memo, key, &frame, self.facts, checkpoint)? {
                    return Ok(Some(hir));
                }
            }
            (Some(Memo::View(memo)), Some(key)) => {
                if let Some(cached) = memo.get::<ViewFrame>(key)
                    && cached.key == frame
                {
                    if self.reserve(cached.bytes) {
                        self.local.insert(frame, cached.hir.clone());
                    }
                    return Ok(Some(cached.hir.clone()));
                }
            }
            _ => {}
        }
        let progress = parser::parse_script_prefix_bounded(
            &rendered.text,
            parser::ScriptParseBudget {
                bytes: self.byte_limit,
                ..Default::default()
            },
            checkpoint,
        )?;
        if let Some((limit, frontier)) = progress.frontier {
            rendered.coverage.limits.insert(parse_limit(limit));
            rendered.frontiers.push(frontier);
            if let Some(range) = text::TextRange::new(frontier, rendered.text.len() as u32) {
                rendered.trial_holes.push(range);
            }
        }
        let Some(parsed) = progress.parsed else {
            return Ok(None);
        };
        let dispatch = DispatchFacts(self.facts);
        let recording = matches!(memo, Some(Memo::Shared(_)))
            .then(|| crate::memo::RecordingFacts::new(&dispatch));
        let lower_facts: &dyn SymbolFacts = recording.as_ref().map_or(&dispatch, |facts| facts);
        let hir = Arc::new(crate::lower_ir_schema_with_holes(
            Arc::new(parsed),
            self.ir,
            schema,
            Default::default(),
            state.clone(),
            lower_facts,
            &rendered.trial_holes,
        ));
        // A partial parse contributes frontiers specific to this rendering.
        // Publishing it could lose those frontiers on a later hit.
        if progress.frontier.is_some() {
            return Ok(Some(hir));
        }
        let bytes = rendered
            .text
            .len()
            .saturating_mul(128)
            .saturating_add(1024)
            .saturating_add(
                (state.current.len() + state.from.len() + state.previous.len())
                    .saturating_mul(std::mem::size_of::<crate::ScopeValue>()),
            )
            .saturating_add(hir.properties().len().saturating_mul(2048));
        const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
        if bytes <= MAX_FRAME_BYTES {
            match (memo, key, recording) {
                (Some(Memo::Shared(memo)), Some(key), Some(recording))
                    if hir.analysis_coverage().is_complete() =>
                {
                    let reads = recording.finish();
                    let cost = bytes.saturating_add(reads.bytes());
                    if cost <= MAX_FRAME_BYTES {
                        memo.insert(
                            key,
                            Arc::new(SharedFrame {
                                key: frame.clone(),
                                hir: hir.clone(),
                                reads,
                            }),
                            cost,
                        );
                    }
                }
                // DispatchFacts deliberately withholds nested templates. The
                // explicit render stack handles them after field selection.
                // Keep that intermediate result inside this immutable view,
                // including its unavailable-template evidence.
                (Some(Memo::View(memo)), Some(key), _)
                    if hir.analysis_coverage().limits.iter().all(|limit| {
                        matches!(limit, crate::analysis::AnalysisLimit::UnavailableTemplate)
                    }) =>
                {
                    memo.insert(
                        key,
                        Arc::new(ViewFrame {
                            key: frame.clone(),
                            hir: hir.clone(),
                            bytes,
                        }),
                        bytes,
                    );
                }
                _ => {}
            }
        }
        if self.reserve(bytes) {
            self.local.insert(frame, hir.clone());
        }
        Ok(Some(hir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ScopeValue, memo::RecordingFacts};
    use text::TextRange;

    #[test]
    fn view_hits_require_the_same_recording_scope_text_and_parse_context() {
        struct Facts;
        impl SymbolFacts for Facts {}
        let ir = game::eu4::first_party_ir().unwrap();
        let ty = ir.type_by_name("scripted_effect").unwrap();
        let schema = crate::template::template_body(&ir, ty).unwrap();
        let view = RecordingFacts::for_file(&Facts);
        let other = RecordingFacts::for_file(&Facts);
        let state = ScopeState::initial(ScopeValue::Unknown);
        let source = RenderedTemplate {
            text: "add_prestige = 4".into(),
            ..Default::default()
        };
        let lower = |facts: &dyn SymbolFacts,
                     mut input: RenderedTemplate,
                     scope: &ScopeState,
                     budget,
                     nested| {
            // Each rendering starts without a local frame table, as it would
            // for a second invocation or a bounded repeated-body retry.
            Frames::new(&ir, facts, budget, 1024 * 1024)
                .lower(&mut input, schema, scope, nested, &mut || Ok::<(), ()>(()))
                .unwrap()
                .unwrap()
        };
        let first = lower(&view, source.clone(), &state, 4096, true);
        assert!(Arc::ptr_eq(
            &first,
            &lower(&view, source.clone(), &state, 4096, true)
        ));
        let mut hole = source.clone();
        hole.trial_holes.push(TextRange::new(15, 16).unwrap());
        let mut edit = source.clone();
        edit.text = "add_prestige = 5".into();
        let mut caller = state.clone();
        caller.from.push(ScopeValue::Unknown);
        for different in [
            lower(&view, source.clone(), &state, 4096, false),
            lower(&view, source.clone(), &state, 4095, true),
            lower(&view, source.clone(), &caller, 4096, true),
            lower(&view, hole, &state, 4096, true),
            lower(&view, edit, &state, 4096, true),
            lower(&other, source, &state, 4096, true),
        ] {
            assert!(!Arc::ptr_eq(&first, &different));
        }
    }
}
