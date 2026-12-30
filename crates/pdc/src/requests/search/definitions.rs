//! Counts cover the whole query. Only the visible page needs group IDs,
//! ordered versions and resolved source locations.

use super::{EditorNameQuery, EditorSearchParams, PAGE_SIZE, SearchStatus, definition_id};
use crate::INVALID_PARAMS;
use crate::protocol::RpcError;
use crate::requests::SnapshotRequestContext;
use ide::search::{EditorDefinitionGroups, EditorDefinitionVersion, EditorVersionIndex};
use std::sync::{Arc, Mutex, Weak};

#[derive(Default)]
pub(super) struct DefinitionPage<'a> {
    pub total_groups: usize,
    pub total_matches: usize,
    pub groups: Vec<(String, u8, Vec<&'a EditorDefinitionVersion>)>,
}

// Keep a single bounded list of group ordinals for paging. No source text,
// locations, JSON or additional catalogue ownership survives a request.
#[derive(Default)]
struct Matches {
    owner: Weak<EditorDefinitionGroups>,
    signature: String,
    scores: [Vec<usize>; 4],
    groups: usize,
    matches: usize,
}

type LastQuery = Mutex<Option<Arc<Matches>>>;

impl Matches {
    fn for_request(
        ctx: &SnapshotRequestContext,
        catalog: &Arc<EditorDefinitionGroups>,
        params: &EditorSearchParams,
        query: &str,
        signature: &str,
        accepts: impl Fn(&EditorVersionIndex) -> bool,
    ) -> Result<Arc<Self>, RpcError> {
        const KEY: &str = "editor:definition-page";
        const MAX_GROUPS: usize = 131_072;
        let revision = ctx.snapshot.revision();
        let cache = ctx.snapshot.query_cache();
        let memo = cache.get::<LastQuery>(revision, KEY).unwrap_or_else(|| {
            let value = Arc::new(LastQuery::default());
            cache.insert(
                revision,
                engine::CacheDomain::Documents,
                KEY.to_owned(),
                Arc::clone(&value),
            );
            cache.get(revision, KEY).unwrap_or(value)
        });
        let owner = Arc::downgrade(catalog);
        if let Some(hit) = memo.lock().expect("definition query lock").as_ref()
            && hit.owner.ptr_eq(&owner)
            && hit.signature == signature
        {
            return Ok(Arc::clone(hit));
        }
        let matcher = EditorNameQuery::new(query);
        let all = params.roots.is_none() && matches!(params.status, SearchStatus::All);
        let mut data = Matches {
            owner,
            ..Default::default()
        };
        let end = params.offset.saturating_add(PAGE_SIZE).max(MAX_GROUPS);
        for (i, group) in catalog.groups().enumerate() {
            ctx.ensure_active()?;
            if params
                .kind
                .as_ref()
                .is_some_and(|kind| group.kind() != kind)
            {
                continue;
            }
            let count = if all {
                group.versions.len()
            } else {
                group
                    .versions
                    .iter()
                    .filter(|version| accepts(version))
                    .count()
            };
            if count == 0 {
                continue;
            }
            let Some(score) = matcher.score(group.name) else {
                continue;
            };
            data.matches += count;
            data.groups += 1;
            // The catalogue is already ordered by folded name and kind.
            // No group beyond this prefix can be visible on the requested page.
            let bucket = &mut data.scores[usize::from(score)];
            if bucket.len() < end {
                bucket.push(i);
            }
        }
        ctx.ensure_active()?;
        if data.groups > MAX_GROUPS || signature.len() > 8192 {
            return Ok(Arc::new(data));
        }
        data.signature = signature.to_owned();
        let data = Arc::new(data);
        *memo.lock().expect("definition query lock") = Some(Arc::clone(&data));
        Ok(data)
    }
}

impl<'a> DefinitionPage<'a> {
    pub(super) fn for_request(
        ctx: &SnapshotRequestContext,
        catalog: &'a Arc<EditorDefinitionGroups>,
        params: &EditorSearchParams,
        query: &str,
        signature: &str,
    ) -> Result<Self, RpcError> {
        let accepts = |version: &EditorVersionIndex| {
            params.status.accepts(version.active)
                && params
                    .roots
                    .as_ref()
                    .is_none_or(|roots| roots.contains(&version.root.get()))
        };
        let data = Matches::for_request(ctx, catalog, params, query, signature, accepts)?;
        if params.offset > data.groups {
            return Err(RpcError::new(
                INVALID_PARAMS,
                "search offset exceeds the result count",
            ));
        }
        let mut page = Self {
            total_groups: data.groups,
            total_matches: data.matches,
            groups: Vec::new(),
        };
        let selected = data
            .scores
            .iter()
            .enumerate()
            .flat_map(|(score, bucket)| bucket.iter().map(move |&index| (score as u8, index)));
        for (score, i) in selected.skip(params.offset).take(PAGE_SIZE) {
            ctx.ensure_active()?;
            let group = catalog.group(i).expect("ordinal belongs to this catalogue");
            let mut entries = group
                .versions
                .iter()
                .zip(group.entries())
                .filter_map(|(version, entry)| accepts(version).then_some(entry))
                .collect::<Vec<_>>();
            entries.sort_by_cached_key(|entry| (!entry.active, entry.root, definition_id(entry)));
            let id = format!("{}\u{0}{}", group.kind(), group.name);
            page.groups.push((id, score, entries));
        }
        Ok(page)
    }
}
