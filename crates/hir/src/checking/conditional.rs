//! Track the two possible outcomes of an adjacent save, filtered overwrite
//! and read. The successful path is legal, so this evidence must never narrow
//! the script's entry contract or reject a completion.
use super::*;
use crate::{HirFile, HirProperty};
use rules::ir::{FieldId, TypeId};

fn field(hir: &HirFile, p: &HirProperty) -> Option<FieldId> {
    let [id] = hir.field_fact_at(p.key_range)?.fields.as_slice() else {
        return None;
    };
    (p.operator.as_deref() == Some("=") && p.value_range.is_some()).then_some(*id)
}

fn children<'a>(hir: &'a HirFile, p: &'a HirProperty) -> impl Iterator<Item = &'a HirProperty> {
    hir.properties_in_range(p.range)
        .filter(|c| c.path.len() == p.path.len() + 1)
}

fn saved<'a>(
    ir: &RulesIr,
    hir: &'a HirFile,
    p: &HirProperty,
    ty: TypeId,
    name: &str,
) -> Option<&'a ScopeState> {
    let FieldValue::Scalar(m) = ir.field(field(hir, p)?).value else {
        return None;
    };
    if !matches!(ir.matcher(m), Matcher::Def { type_id, .. } if *type_id == ty)
        || !ir.type_info(ty).same_name(&p.scalar.as_ref()?.value, name)
    {
        return None;
    }
    Some(&hir.scope_fact_at(p.key_range)?.state)
}

pub(super) fn check(
    lang: text::UiLanguage,
    ir: &RulesIr,
    hir: &HirFile,
    position: usize,
    source: Option<&crate::template_text::RenderedTemplate>,
) -> Option<ConstraintEvidence> {
    use crate::analysis::Validation;
    let read = &hir.properties()[position];
    let (ty, name) = crate::lowering::capture_reference(ir, &read.key)?;
    field(hir, read)?;
    let depth = read.path.len();
    let mut before = hir.properties()[..position]
        .iter()
        .rev()
        .take_while(|p| p.path.len() >= depth)
        .filter(|p| p.path.len() == depth);
    let selector = before.next()?;
    let initial = before.next()?;
    let selection = ir.field(field(hir, selector)?);
    selection.scope.as_ref()?.push?;
    let mut body = children(hir, selector);
    let limit = body.next()?;
    let update = body.next()?;
    if body.next().is_some()
        || ir.field(field(hir, limit)?).control.as_ref()?.kind != ControlKind::Guard
        || children(hir, limit).next().is_none()
        || constant_control_value(ir, hir, limit) == Some(true)
    {
        return None;
    }
    let replacement = saved(ir, hir, update, ty, name)?;
    // The initial assignment must be direct or the only statement in a
    // literal scope. Another condition or iterator cannot prove a fallback.
    let first = if initial.scalar.is_some() {
        initial
    } else {
        let f = ir.field(field(hir, initial)?);
        if !matches!(ir.matcher(f.key), Matcher::Ref(_)) || f.scope.as_ref()?.push.is_none() {
            return None;
        }
        let mut writes = children(hir, initial);
        let first = writes.next()?;
        if writes.next().is_some() {
            return None;
        }
        first
    };
    let fallback = saved(ir, hir, first, ty, name)?;
    let ScopeValue::Known(scopes) = fallback.current.first()? else {
        return None;
    };
    let [scope] = scopes.as_ref() else {
        return None;
    };
    if source.is_some_and(|s| {
        s.has_hole(initial.range)
            || s.has_hole(selector.range)
            || s.has_unresolved_structure(read.range)
    }) {
        return None;
    }
    if inactive_branch(ir, hir, read.key_range) {
        return None;
    }
    let command = children(hir, read).find(|p| {
        field(hir, p).is_some_and(|id| {
            field_scope_validation(ir, id, fallback) == Validation::Invalid
                && field_scope_validation(ir, id, replacement) == Validation::Valid
        })
    })?;
    Some(ConstraintEvidence::new(
        IssueKind::ConditionalScope,
        IssueKind::ConditionalScope.severity(),
        command.key_range,
        text::localized!(
            lang,
            "If `{}` finds no match, `{}` keeps its initial `{}` scope, which cannot run `{}`",
            "若 `{}` 找不到匹配项，`{}` 会保留初始作用域 `{}`，无法执行 `{}`",
            selector.key,
            read.key,
            scope,
            command.key
        ),
    ))
}
