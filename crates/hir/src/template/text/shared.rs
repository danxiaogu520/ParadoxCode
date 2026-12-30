//! Share the interiors of repeated, closed literal blocks in a large expansion.
//! The enclosing assignment stays at every call site, so its cardinality,
//! sibling order and scope are still checked in the original container.
use super::{RenderTask, RenderedTemplate};
use crate::{FieldFact, HirFile, HirProperty, ScopeState};
use rules::ir::{FieldId, FieldValue, Matcher, RulesIr, SchemaId};
use std::collections::HashMap;
use text::TextRange;

#[derive(Eq, Hash, PartialEq)]
pub(super) struct Key {
    owner: (String, String),
    authored: TextRange,
    schema: SchemaId,
    field: FieldId,
    state: ScopeState,
    literal_call: bool,
}

pub(super) enum Boundary {
    Open,
    Close(Box<Key>),
    Reuse(TextRange),
}

#[derive(Default)]
pub(super) struct LiteralBlocks {
    opened: Vec<u32>,
    completed: HashMap<Key, TextRange>,
}

impl LiteralBlocks {
    /// The source interval identifies an immutable literal in this facts view.
    /// Never merge parameter insertions, conditional selections, overloads,
    /// definition sites or control statements that inspect their children.
    pub(super) fn plan(
        &self,
        ir: &RulesIr,
        hir: &HirFile,
        rendered: &RenderedTemplate,
        property: &HirProperty,
        field: &FieldFact,
        tasks: &mut Vec<(TextRange, RenderTask)>,
    ) -> bool {
        let (Some(range), [id]) = (property.value_range, field.fields.as_slice()) else {
            return false;
        };
        let rule = ir.field(*id);
        if range.len() < 128
            || property.scalar.is_some()
            || property.operator.as_deref() != Some("=")
            || !matches!(ir.matcher(rule.key), Matcher::Literal(_))
            || !matches!(rule.value, FieldValue::Block(_) | FieldValue::SelfBlock)
            || rule.def.is_some()
            || rule
                .control
                .as_ref()
                .is_some_and(|c| c.kind != rules::source::ControlKind::Transparent)
            || !field.subtypes.is_empty()
            || !rendered.is_literal(property.range)
            || !hir.syntax().errors().is_empty()
            || !ir
                .lookup_exact(field.schema, &property.key, rules::ir::Shape::Block)
                .eq([*id])
        {
            return false;
        }
        let Some(child) = hir.schema_at(range.start()).filter(|s| s.range == range) else {
            return false;
        };
        let Some(text) = hir.syntax().text(range) else {
            return false;
        };
        if !text.starts_with('{') || !text.ends_with('}') {
            return false;
        }
        let p = rendered
            .pieces
            .partition_point(|p| p.range.end() <= property.range.start());
        let piece = &rendered.pieces[p];
        let start = piece.definition_range.start() + (range.start() - piece.range.start());
        let key = Key {
            owner: piece.origin.clone(),
            authored: TextRange::new(start, start + range.len()).expect("literal cst span"),
            schema: field.schema,
            field: *id,
            state: child.state.clone(),
            literal_call: piece.from_literal_call,
        };
        let open = range.start() + 1;
        let close = range.end() - 1;
        if let Some(earlier) = self.completed.get(&key) {
            tasks.push((
                TextRange::new(open, close).expect("nonempty literal body"),
                RenderTask::Block(Boundary::Reuse(*earlier)),
            ));
            return true;
        }
        if self.completed.len() < 4096 {
            tasks.push((TextRange::empty(open), RenderTask::Block(Boundary::Open)));
            tasks.push((
                TextRange::empty(close),
                RenderTask::Block(Boundary::Close(Box::new(key))),
            ));
        }
        false
    }

    pub(super) fn emit(&mut self, boundary: Boundary, output: &mut RenderedTemplate) {
        let offset = output.text.len() as u32;
        match boundary {
            Boundary::Open => self.opened.push(offset - 1),
            Boundary::Close(key) => {
                let start = self.opened.pop().expect("nested block boundaries");
                let range = TextRange::new(start, offset + 1).expect("ordered body");
                if self.completed.len() < 4096 {
                    self.completed.entry(*key).or_insert(range);
                }
            }
            Boundary::Reuse(earlier) => {
                let range = TextRange::new(offset - 1, offset + 1).expect("block delimiters");
                output.shared_bodies.insert(range, earlier);
            }
        }
    }
}
