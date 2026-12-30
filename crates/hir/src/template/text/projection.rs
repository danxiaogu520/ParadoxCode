//! Byte boundaries shared by nested template bindings.

use super::BindingSource;
use std::sync::Arc;

fn offset_window(offsets: &Arc<[u32]>, first: usize, last: usize) -> Option<Arc<[u32]>> {
    if first == 0 && offsets.len() == last + 1 {
        Some(Arc::clone(offsets))
    } else {
        Some(Arc::from(offsets.get(first..=last)?))
    }
}

/// An unchanged substitution already has its exact root-relative map.
/// For a quoted carrier, compose the two maps in one pass.
pub(super) fn insertion(
    binding: &BindingSource,
    value: &str,
    raw: Option<&str>,
    generated: &str,
    script: bool,
) -> Option<BindingSource> {
    let borrowed_carrier = raw == Some(generated);
    let offsets = if generated == value {
        offset_window(&binding.offsets, 0, generated.len())?
    } else {
        let raw = raw?;
        let skip = if borrowed_carrier {
            0
        } else if raw.strip_prefix('"')?.strip_suffix('"')? == generated {
            1
        } else {
            return None;
        };
        let (_, map) = parser::decode_quoted_script(raw)?;
        let mut offsets = Vec::with_capacity(generated.len() + 1);
        for i in 0..=generated.len() as u32 {
            let decoded = map.source_offset(i + skip)?;
            offsets.push(*binding.offsets.get(decoded as usize)?);
        }
        offsets.into()
    };
    Some(BindingSource {
        parameter: binding.parameter.clone(),
        quote_layers: binding.quote_layers,
        borrowed_carrier,
        script: binding.script || script,
        offsets,
    })
}

/// Project an argument's decoded byte boundaries through the caller's
/// substitution. Include both neighbors of a boundary, in rendering order.
pub(super) fn argument(
    rendered: &super::RenderedTemplate,
    value: &crate::HirScalar,
    logical_len: usize,
    decoded: Option<&parser::QuotedScriptSourceMap>,
) -> Option<BindingSource> {
    let borrowed = rendered
        .touching(value.range)
        .find(|piece| {
            piece.range.start() <= value.range.start() && value.range.end() <= piece.range.end()
        })
        .and_then(|piece| piece.binding_source.as_ref())
        .is_some_and(|source| source.borrowed_carrier);
    let layer = usize::from(value.quoted && !borrowed);
    let absolute =
        |i| value.range.start() + decoded.and_then(|map| map.decoded_offset(i)).unwrap_or(i);
    let start = absolute(0);
    let end = absolute(logical_len as u32);

    // The first mapped piece at the opening boundary wins all subsequent
    // lookups while it covers the argument. A quoted payload may omit its
    // carrier quotes or collapse escapes within that piece.
    let (piece, binding) = rendered
        .touching(text::TextRange::empty(start))
        .find_map(|piece| Some((piece, piece.binding_source.as_ref()?)))?;
    if end <= piece.range.end() && binding.offsets.len() > (end - piece.range.start()) as usize {
        let offsets = if (end - start) as usize == logical_len {
            offset_window(
                &binding.offsets,
                (start - piece.range.start()) as usize,
                (end - piece.range.start()) as usize,
            )?
        } else {
            let mut offsets = Vec::with_capacity(logical_len + 1);
            for i in 0..=logical_len as u32 {
                offsets.push(
                    *binding
                        .offsets
                        .get((absolute(i) - piece.range.start()) as usize)?,
                );
            }
            offsets.into()
        };
        return Some(BindingSource {
            parameter: binding.parameter.clone(),
            quote_layers: binding.quote_layers + layer,
            borrowed_carrier: false,
            script: binding.script || piece.script,
            offsets,
        });
    }

    // Multiple pieces can still refer to a single root argument. Reject
    // gaps and mixed origins rather than constructing a partial edit.
    let mut offsets = Vec::new();
    let mut root: Option<&str> = None;
    let mut quote_layers = 0;
    let mut script = false;
    for i in 0..=logical_len as u32 {
        let at = absolute(i);
        let (parameter, offset) =
            rendered
                .touching(text::TextRange::empty(at))
                .find_map(|piece| {
                    let map = piece.binding_source.as_ref()?;
                    quote_layers = map.quote_layers;
                    script |= map.script || piece.script;
                    Some((
                        map.parameter.as_str(),
                        *map.offsets.get((at - piece.range.start()) as usize)?,
                    ))
                })?;
        if root.is_some_and(|known| known != parameter) {
            return None;
        }
        root = Some(parameter);
        offsets.push(offset);
    }
    Some(BindingSource {
        parameter: root?.to_owned(),
        quote_layers: quote_layers + layer,
        borrowed_carrier: false,
        script,
        offsets: offsets.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template_text::{RenderedTemplate, SourcePiece};
    use text::TextRange;

    fn binding(parameter: &str, offsets: &[u32]) -> BindingSource {
        BindingSource {
            parameter: parameter.to_owned(),
            offsets: Arc::from(offsets),
            quote_layers: 1,
            borrowed_carrier: false,
            script: false,
        }
    }
    fn piece(start: u32, map: BindingSource) -> SourcePiece {
        let range = TextRange::new(start, start + map.offsets.len() as u32 - 1).unwrap();
        SourcePiece {
            origin: Default::default(),
            range,
            definition_range: range,
            script: false,
            parameters: Default::default(),
            binding_name: None,
            binding_source: Some(map),
            from_literal_call: false,
            hole: false,
            structural_hole: false,
            uncertain_text: false,
        }
    }

    #[test]
    fn adjacent_sources_keep_first_boundary_and_reject_mixed_roots() {
        let left = binding("ARG", &[0, 1, 2]);
        let right = binding("ARG", &[40, 41, 42]);
        let mut rendered = RenderedTemplate {
            text: "abcd".into(),
            pieces: vec![piece(0, left), piece(2, right.clone())],
            ..Default::default()
        };
        rendered.pieces[0].script = true;
        let scalar = crate::HirScalar {
            range: TextRange::new(2, 4).unwrap(),
            value: "cd".into(),
            quoted: false,
        };
        let project = |rendered: &RenderedTemplate| argument(rendered, &scalar, 2, None);
        let projected = project(&rendered).unwrap();
        assert_eq!(&*projected.offsets, &[2, 41, 42]);
        assert!(projected.script);
        rendered.pieces[0]
            .binding_source
            .as_mut()
            .unwrap()
            .parameter = "OTHER".into();
        assert!(project(&rendered).is_none());
        rendered.pieces[0].binding_source = None;
        let projected = project(&rendered).unwrap();
        assert!(Arc::ptr_eq(&projected.offsets, &right.offsets));
        assert!(!projected.script);
    }

    #[test]
    fn forwarded_escaped_arguments_preserve_root_boundaries_and_quote_layers() {
        let raw = "\"a\\\"🚀\\字\\\\\"";
        let (text, map) = parser::decode_quoted_script(raw).unwrap();
        let root = binding("ARG", &(10..=10 + text.len() as u32).collect::<Vec<_>>());
        let scalar = crate::HirScalar {
            value: Arc::from(text.as_str()),
            range: TextRange::new(0, raw.len() as u32).unwrap(),
            quoted: true,
        };
        for (start, generated, layer) in [(0, raw, 1), (1, &raw[1..raw.len() - 1], 2)] {
            let inserted = insertion(&root, &text, Some(raw), generated, true).unwrap();
            let rendered = RenderedTemplate {
                text: raw.to_owned(),
                pieces: vec![piece(start, inserted)],
                ..Default::default()
            };
            let projected = argument(&rendered, &scalar, text.len(), Some(&map)).unwrap();
            assert_eq!(projected.offsets, root.offsets);
            assert_eq!(projected.quote_layers, layer);
            assert_eq!(projected.parameter, "ARG");
            assert!(projected.script);
        }
    }
}
