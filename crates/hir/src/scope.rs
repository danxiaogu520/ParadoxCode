//! Structural child indexes shared by IR lowering.
use super::{HirProperty, range_within};

/// The syntax traversal records each property once, before its descendants.
/// Keep the nearest enclosing property only when it is a direct parent.
pub(crate) fn property_parents(properties: &[HirProperty]) -> impl Iterator<Item = Option<usize>> {
    let mut ancestors = Vec::<usize>::new();
    properties.iter().enumerate().map(move |(index, property)| {
        while ancestors.last().is_some_and(|ancestor_index| {
            let ancestor = &properties[*ancestor_index];
            property.path.len() <= ancestor.path.len()
                || !property.path.starts_with(&ancestor.path)
                || !range_within(property.range, ancestor.range)
        }) {
            ancestors.pop();
        }
        let parent = ancestors
            .last()
            .copied()
            .filter(|&i| property.path.len() == properties[i].path.len().saturating_add(1));
        ancestors.push(index);
        parent
    })
}

pub(crate) fn property_children(properties: &[HirProperty]) -> Vec<Vec<usize>> {
    let mut children = vec![Vec::new(); properties.len()];
    for (index, parent) in property_parents(properties).enumerate() {
        if let Some(parent) = parent {
            children[parent].push(index);
        }
    }
    children
}
