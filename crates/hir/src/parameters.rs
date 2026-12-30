//! Local parameter definitions and references.

use parser::{ParsedFile, TokenKind};
use rules::GameProfile;
use text::{LogicalPath, TextRange};

use super::{
    HirParameterConditional, HirParameterDefinition, HirParameterReference,
    HirParameterReferenceKind, HirProperty, range_within,
};

pub(super) fn lower_parameters(
    syntax: &ParsedFile,
    properties: &[HirProperty],
    conditionals: &[HirParameterConditional],
    logical_path: Option<&LogicalPath>,
    profile: Option<&GameProfile>,
    owners: &[&super::HirDefinition],
) -> (Vec<HirParameterDefinition>, Vec<HirParameterReference>) {
    let Some(logical_path) = logical_path else {
        return (Vec::new(), Vec::new());
    };
    if owners.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut delimiters = profile
        .into_iter()
        .flat_map(|profile| profile.token_definitions.iter())
        .filter(|rule| rule.path.matches(logical_path.as_str()))
        .map(|rule| rule.delimiter)
        .collect::<Vec<_>>();
    if delimiters.is_empty() {
        delimiters.push('$');
    }

    // Ordinary scripted definitions are disjoint. For nested or out-of-order
    // definitions keep the shortest enclosing declaration and its original tie break.
    let disjoint = owners
        .windows(2)
        .all(|pair| pair[0].range.end() <= pair[1].range.start());
    let owner_for = |occurrence: TextRange| {
        if disjoint {
            let index = owners.partition_point(|owner| owner.range.end() <= occurrence.start());
            owners
                .get(index)
                .filter(|owner| range_within(occurrence, owner.range))
                .map(|owner| owner.range)
        } else {
            owners
                .iter()
                .filter(|owner| range_within(occurrence, owner.range))
                .min_by_key(|owner| owner.range.len())
                .map(|owner| owner.range)
        }
    };
    let ordered_heads = conditionals
        .windows(2)
        .all(|pair| pair[0].condition_range.end() <= pair[1].condition_range.start());
    let overlaps_head = |range: TextRange| {
        if ordered_heads {
            let index = conditionals.partition_point(|c| c.condition_range.end() <= range.start());
            conditionals
                .get(index)
                .is_some_and(|c| ranges_overlap(range, c.condition_range))
        } else {
            conditionals
                .iter()
                .any(|c| ranges_overlap(range, c.condition_range))
        }
    };
    let mut definitions = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut references = Vec::new();
    for delimiter in delimiters.iter().copied() {
        for token in syntax
            .tokens()
            .iter()
            .filter(|token| matches!(token.kind(), TokenKind::Bare | TokenKind::Quoted))
        {
            let Some(raw) = syntax.text(token.range()) else {
                continue;
            };
            for (name, range, name_range) in delimited_parameters(raw, token.range(), delimiter) {
                // A substitution written inside a `[[condition] … ]` head is already represented
                // by that conditional's reference; keeping both would nest ranges, and the
                // non-overlapping source order is what `parameter_reference_at` binary-searches.
                if overlaps_head(range) {
                    continue;
                }
                let Some(owner_range) = owner_for(range) else {
                    continue;
                };
                references.push(HirParameterReference {
                    name: name.clone(),
                    range,
                    name_range,
                    owner_range,
                    kind: parameter_reference_kind(properties, range, token.kind()),
                });
                infer_parameter_definition(
                    &mut definitions,
                    &mut seen,
                    name,
                    range,
                    name_range,
                    owner_range,
                    delimiter,
                );
            }
        }
    }
    for conditional in conditionals {
        let Some(owner_range) = owner_for(conditional.range) else {
            continue;
        };
        references.push(HirParameterReference {
            name: conditional.name.clone(),
            range: conditional.condition_range,
            name_range: conditional.name_range,
            owner_range,
            kind: HirParameterReferenceKind::Conditional,
        });
        infer_parameter_definition(
            &mut definitions,
            &mut seen,
            conditional.name.clone(),
            conditional.condition_range,
            conditional.name_range,
            owner_range,
            delimiters.first().copied().unwrap_or('$'),
        );
    }
    definitions.sort_by_key(|definition| definition.range.start());
    references.sort_by_key(|reference| reference.range.start());
    (definitions, references)
}

fn ranges_overlap(left: TextRange, right: TextRange) -> bool {
    left.start() < right.end() && right.start() < left.end()
}

fn parameter_reference_kind(
    properties: &[HirProperty],
    occurrence: TextRange,
    token_kind: TokenKind,
) -> HirParameterReferenceKind {
    if token_kind == TokenKind::Quoted {
        return HirParameterReferenceKind::OpaqueTextSubstitution;
    }
    let index = properties.partition_point(|p| p.key_range.end() <= occurrence.start());
    if properties
        .get(index)
        .is_some_and(|p| range_within(occurrence, p.key_range))
    {
        HirParameterReferenceKind::KeySubstitution
    } else {
        HirParameterReferenceKind::Substitution
    }
}

fn infer_parameter_definition(
    definitions: &mut Vec<HirParameterDefinition>,
    seen: &mut std::collections::HashSet<(TextRange, char, String)>,
    name: String,
    range: TextRange,
    name_range: TextRange,
    owner_range: TextRange,
    delimiter: char,
) {
    if !seen.insert((owner_range, delimiter, name.clone())) {
        return;
    }
    definitions.push(HirParameterDefinition {
        name,
        range,
        name_range,
        owner_range,
        delimiter,
    });
}

pub(super) fn delimited_parameters(
    raw: &str,
    token_range: TextRange,
    delimiter: char,
) -> Vec<(String, TextRange, TextRange)> {
    let mut parameters = Vec::new();
    let mut opening: Option<usize> = None;
    for (offset, character) in raw.char_indices() {
        if character != delimiter {
            continue;
        }
        if let Some(start) = opening.take() {
            let delimiter_len = delimiter.len_utf8();
            if start + delimiter_len >= offset {
                continue;
            }
            let name_start = start.saturating_add(delimiter_len);
            let token_start = usize::try_from(token_range.start()).unwrap_or(0);
            let absolute = |relative: usize| {
                u32::try_from(token_start.saturating_add(relative)).unwrap_or(u32::MAX)
            };
            let range = TextRange::new(absolute(start), absolute(offset + delimiter_len))
                .unwrap_or(token_range);
            let name_range =
                TextRange::new(absolute(name_start), absolute(offset)).unwrap_or(token_range);
            parameters.push((raw[name_start..offset].to_owned(), range, name_range));
        } else {
            opening = Some(offset);
        }
    }
    parameters
}
