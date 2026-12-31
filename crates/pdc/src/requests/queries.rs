//! Serve paginated rule, localisation and symbol queries.

use super::{
    LocalisationSearchParams, MAX_RULE_DOCUMENTATION_CHARS, RuleSearchParams,
    SnapshotRequestContext, SymbolReferencesParams, SymbolSearchParams, query_search_limit,
    symbol_search_limit, trimmed_search_filter, validate_query_page,
};
use crate::INVALID_PARAMS;
use crate::protocol::{LocationRenderer, RpcError, cancelled_error, typed_params};
use ide::{
    Cancelled, LocalisationKeyMatch, localisation_search_page_with_cancellation,
    symbol_kinds_for_name, symbol_references_with_cancellation, visit_workspace_symbols_by_kind,
};
use serde_json::Value;

impl SnapshotRequestContext {
    /// Bounded search over the embedded first-party semantic-rule database. Filters are
    /// case-insensitive: `context` matches exactly or by prefix, `key` matches the key
    /// matcher's display form by substring, and `scope` matches a listed allowed scope or the
    /// unrestricted declaration. Read-only with respect to workspace state: only the active
    /// rule set is consulted.
    pub(super) fn rule_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<RuleSearchParams>(params, "rule search")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let context = trimmed_search_filter(params.context.as_deref());
        let key = trimmed_search_filter(params.key.as_deref());
        let scope = trimmed_search_filter(params.scope.as_deref());
        if context.is_none() && key.is_none() && scope.is_none() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "rule search requires at least one of context, key, or scope",
            ));
        }
        let limit = query_search_limit(params.limit)?;
        self.ensure_active()?;

        let context_query = context.map(str::to_ascii_lowercase);
        let key_query = key.map(str::to_ascii_lowercase);
        let scope_query = scope.map(str::to_ascii_lowercase);
        let mut entries = Vec::new();
        let mut truncated = false;
        let mut matched = 0usize;
        let ir = self.snapshot.ir();

        for schema in &ir.schemas {
            let context = ir.strings.resolve(schema.name);
            if context_query
                .as_deref()
                .is_some_and(|query| !context.starts_with(query))
            {
                continue;
            }
            let Some(schema_id) = ir
                .schema_instances(context)
                .find(|id| std::ptr::eq(ir.schema(*id), schema))
            else {
                continue;
            };
            let mut fields = schema
                .exact
                .values()
                .flatten()
                .copied()
                .chain(schema.patterns.iter().copied())
                .collect::<Vec<_>>();
            fields.sort_by_key(|field| field.index());
            fields.dedup();
            for field_id in fields {
                let field = ir.field(field_id);
                let label = match ir.matcher(field.key) {
                    rules::ir::Matcher::Literal(value) => ir.strings().resolve(*value).to_owned(),
                    _ => ide::ir_matcher_description(ir, field.key),
                };
                if key_query
                    .as_deref()
                    .is_some_and(|query| !label.to_ascii_lowercase().contains(query))
                {
                    continue;
                }
                let allowed = field
                    .scope
                    .as_ref()
                    .map(|scope| {
                        scope
                            .scopes_in
                            .iter()
                            .map(|name| ir.strings.resolve(*name))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if scope_query.as_deref().is_some_and(|query| {
                    !allowed.is_empty() && !allowed.iter().any(|allowed| allowed.contains(query))
                }) {
                    continue;
                }
                matched += 1;
                if matched <= params.offset {
                    continue;
                }
                if entries.len() == limit {
                    truncated = true;
                    break;
                }
                let source = ir.provenance_of(field_id).map(|source| serde_json::json!({"file":ir.strings.resolve(source.file),"pointer":ir.strings.resolve(source.pointer)}));
                let documentation = field.doc.map(|doc| {
                    game::rule_documentation(self.snapshot.ui_language(), ir.strings.resolve(doc))
                        .chars()
                        .take(MAX_RULE_DOCUMENTATION_CHARS)
                        .collect::<String>()
                });
                entries.push(serde_json::json!({
                        "id": format!("ir:{}:{}", schema_id.index(), field_id.index()),
                        "context": context, "schema": schema_id.index(), "field":field_id.index(),
                        "key":label, "shape": ir.shape(field_id).map(|shape| format!("{shape:?}").to_ascii_lowercase()),
                        "allowedScopes":allowed, "pushScope": field.scope.as_ref().and_then(|scope| scope.push).map(|name| ir.strings.resolve(name)),
                        "deprecated":field.deprecated, "card":{"min":field.card.min,"max":field.card.max},
                        "documentation":documentation,"source":source
                    }));
            }
            if truncated {
                break;
            }
        }
        Ok(
            serde_json::json!({"revision":self.snapshot.revision(),"nextOffset":truncated.then_some(params.offset + entries.len()),"rules":entries,"truncated":truncated}),
        )
    }

    /// Bounded search over indexed localisation definitions by key and/or value substring.
    /// Hits carry the winning definition site of each key together with its bounded decoded
    /// preview and logical file path.
    pub(super) fn localisation_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<LocalisationSearchParams>(params, "localisation search")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let key = trimmed_search_filter(params.key.as_deref());
        let text = trimmed_search_filter(params.text.as_deref());
        if key.is_none() && text.is_none() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "localisation search requires at least one of key or text",
            ));
        }
        let key_match = params
            .key_match
            .map_or(LocalisationKeyMatch::Substring, LocalisationKeyMatch::from);
        let limit = query_search_limit(params.limit)?;
        self.ensure_active()?;

        let result = localisation_search_page_with_cancellation(
            &self.snapshot,
            key,
            text,
            key_match,
            params.offset,
            limit,
            &self.cancellation,
        )
        .map_err(cancelled_error)?;
        let hits = result
            .hits
            .iter()
            .map(|hit| {
                let file = self
                    .snapshot
                    .source_files()
                    .get(&hit.file_id)
                    .map(|file| file.logical_path.as_str());
                serde_json::json!({
                    "key": hit.key,
                    "language": hit.language,
                    "value": hit.value,
                    "file": file,
                })
            })
            .collect::<Vec<_>>();
        Ok(
            serde_json::json!({ "revision":self.snapshot.revision(), "nextOffset":result.truncated.then_some(params.offset + hits.len()), "hits": hits, "truncated": result.truncated }),
        )
    }

    /// One client-facing location: the file URI, a 1-based line, and the logical path when the
    /// location sits in an indexed disk file.
    fn location_value(
        locations: &mut LocationRenderer<'_>,
        location: &ide::Location,
    ) -> Result<Value, RpcError> {
        let lsp = locations.render(location).ok_or_else(|| {
            RpcError::new(
                INVALID_PARAMS,
                "location does not resolve to a workspace file",
            )
        })?;
        Ok(serde_json::json!({
            "uri": lsp.uri.as_str(),
            "line": lsp.range.start.line + 1,
            "range": lsp.range,
            "path": location.path.as_ref().map(|path| path.as_str()),
        }))
    }

    /// Bounded script-zone symbol discovery. Reuses the `workspace/symbol` scoring (prefix,
    /// substring, then fuzzy) while excluding localisation-file definitions, keeping client
    /// search in the script zone; scripted localisation (`defined_text`) stays searchable.
    pub(super) fn symbol_search(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SymbolSearchParams>(params, "symbol search")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let query = trimmed_search_filter(Some(params.query.as_str()))
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "symbol search requires a query"))?;
        let limit = symbol_search_limit(params.limit)?;
        self.ensure_active()?;
        use std::ops::ControlFlow;
        let mut hits = Vec::new();
        let mut truncated = false;
        let mut matched = 0usize;
        let mut locations = LocationRenderer::new(&self.snapshot);
        visit_workspace_symbols_by_kind(
            &self.snapshot,
            query,
            &self.cancellation,
            |kind| !kind.eq_ignore_ascii_case("localisation"),
            |symbol| {
                let Some(lsp) = locations.render(&symbol.location) else {
                    return ControlFlow::Continue(());
                };
                matched += 1;
                if matched <= params.offset {
                    return ControlFlow::Continue(());
                }
                if hits.len() == limit {
                    truncated = true;
                    return ControlFlow::Break(());
                }
                hits.push(serde_json::json!({
                    "name": symbol.name,
                    "kind": symbol.kind,
                    "uri": lsp.uri.as_str(),
                    "line": lsp.range.start.line + 1,
                    "path": symbol.location.path.as_ref().map(|path| path.as_str()),
                }));
                ControlFlow::Continue(())
            },
        )
        .map_err(cancelled_error)?;
        Ok(
            serde_json::json!({ "revision":self.snapshot.revision(), "nextOffset":truncated.then_some(params.offset + hits.len()), "symbols": hits, "truncated": truncated }),
        )
    }

    /// Name-addressed find-references for script-zone symbols: resolves the active winner for
    /// the given name (optionally disambiguated by kind), then returns its definition and
    /// reference locations without needing an open document or a cursor position.
    pub(super) fn symbol_references(&self, params: Option<&Value>) -> Result<Value, RpcError> {
        let params = typed_params::<SymbolReferencesParams>(params, "symbol references")?;
        validate_query_page(&self.snapshot, params.offset, params.revision)?;
        let name = trimmed_search_filter(Some(params.name.as_str()))
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "symbol references requires a name"))?;
        let kind = trimmed_search_filter(params.kind.as_deref());
        let limit = symbol_search_limit(params.limit)?;
        self.ensure_active()?;
        let kinds = kind.map_or_else(
            || symbol_kinds_for_name(&self.snapshot, name),
            |kind| vec![kind.to_owned()],
        );
        let mut matches = Vec::new();
        for kind in &kinds {
            match symbol_references_with_cancellation(
                &self.snapshot,
                kind,
                name,
                true,
                &self.cancellation,
            ) {
                Ok(Some((definition, references))) => {
                    matches.push((kind.clone(), definition, references));
                }
                Ok(None) => {}
                Err(Cancelled) => return Err(cancelled_error(Cancelled)),
            }
        }
        if matches.is_empty() {
            return Ok(serde_json::json!({
                "matched": false,
                "reason": if kinds.is_empty() {
                    "no active script-zone definition defines that name"
                } else {
                    "the kind and name do not resolve to a unique active definition"
                },
                "candidates": Vec::<Value>::new(),
            }));
        }
        let mut locations = LocationRenderer::new(&self.snapshot);
        if matches.len() > 1 {
            let candidates = matches
                .iter()
                .map(|(kind, definition, _)| {
                    Ok(serde_json::json!({
                        "kind": kind,
                        "name": name,
                        "definition": Self::location_value(&mut locations, definition)?,
                    }))
                })
                .collect::<Result<Vec<_>, RpcError>>()?;
            return Ok(serde_json::json!({
                "matched": false,
                "reason": "several kinds define that name; retry with the kind parameter",
                "candidates": candidates,
            }));
        }
        let Some((kind, definition, references)) = matches.into_iter().next() else {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "symbol references matched nothing",
            ));
        };
        let total = references.len();
        let mut items = Vec::new();
        let mut truncated = false;
        for reference in references.iter().skip(params.offset) {
            if items.len() == limit {
                truncated = true;
                break;
            }
            items.push(Self::location_value(&mut locations, reference)?);
        }
        Ok(serde_json::json!({
            "revision": self.snapshot.revision(),
            "nextOffset": truncated.then_some(params.offset + items.len()),
            "matched": true,
            "symbol": {
                "name": name,
                "kind": kind,
                "definition": Self::location_value(&mut locations, &definition)?,
            },
            "references": items,
            "truncated": truncated,
            "total": total,
        }))
    }
}
