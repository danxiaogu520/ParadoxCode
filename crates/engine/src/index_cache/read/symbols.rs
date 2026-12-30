//! Restore definition attributes, dynamic definitions and localisation previews.

use super::template_batch::TemplateBatch;
use super::{IndexCacheError, blob_column, decode_file_id, decode_range, templates, text_column};
use crate::{SourceFileId, WorkspaceScanToken};
use hir::DefinitionAttributes;
use index::{
    DynamicDefinitionSummary, DynamicParameterSignature, FileIndexShard, LocalisationPreviewMap,
};
use rusqlite::{Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::sync::Arc;
use text::TextRange;
use vfs::LocalisationPreview;

// Most attribute names are JSON strings without escapes. Borrow them until
// the row has been validated; escaped spellings still use serde's full decoder.
#[derive(serde::Deserialize)]
struct AttributeName<'a>(#[serde(borrow)] std::borrow::Cow<'a, str>);

fn names<'a>(
    payload: &'a str,
    error: &'static str,
) -> Result<Vec<AttributeName<'a>>, IndexCacheError> {
    if payload == "[]" {
        return Ok(Vec::new());
    }
    serde_json::from_str(payload).map_err(|_| IndexCacheError::InvalidData(error.into()))
}

pub(super) fn load_definition_attributes(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
) -> Result<usize, IndexCacheError> {
    let mut rows_loaded = 0usize;
    let mut owners = crate::index_cache::summaries::SummaryOwners::default();
    // Adjacent definitions often have identical body keys. Reuse the
    // previous validated list only on an exact JSON match in the same
    // shard. Limit scratch space even for very large property lists.
    let mut previous_keys = String::new();
    // Old development caches have no handoff evidence. Leave these saves
    // untyped until the source is reindexed.
    let has_captures: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('definition_attributes') WHERE name = 'scope_capture')",
        [], |row| row.get(0))?;
    let captures = if has_captures {
        "scope_capture"
    } else {
        "NULL"
    };
    let mut statement = connection.prepare(&format!(
        "SELECT file_id, ordinal, kind, name, definition_range_start, definition_range_end, attribute_keys, subtypes, {captures}
         FROM definition_attributes ORDER BY file_id, ordinal"
    ))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let file_id = decode_file_id(blob_column(row, 0)?)?;
        let ordinal: i64 = row.get(1)?;
        let kind = text_column(row, 2)?;
        let name = text_column(row, 3)?;
        let start = row.get(4)?;
        let end = row.get(5)?;
        let keys_payload = text_column(row, 6)?;
        let subtypes_payload = text_column(row, 7)?;
        for text in [kind, name, keys_payload, subtypes_payload] {
            super::check_text_limit(text)?;
        }
        let capture = match row.get_ref(8)? {
            rusqlite::types::ValueRef::Null => None,
            _ => Some(text_column(row, 8)?),
        };
        let ordinal = usize::try_from(ordinal).map_err(|_| {
            IndexCacheError::InvalidData("negative attribute summary ordinal".to_owned())
        })?;
        let definition_range = decode_range(start, end)?;
        let shard = shards.get_mut(&file_id).map(Arc::make_mut).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "attribute summary references unknown file {}",
                file_id.get()
            ))
        })?;
        if ordinal != shard.definition_attributes.len() {
            return Err(IndexCacheError::InvalidData(
                "attribute summary ordinals are not contiguous".to_owned(),
            ));
        }
        if ordinal == 0 {
            owners.reset(&shard.definitions);
        }
        owners.validate(
            &shard.definitions,
            definition_range,
            kind,
            name,
            "attribute",
        )?;
        let attribute_keys = if !previous_keys.is_empty()
            && previous_keys == keys_payload
            && let Some(previous) = shard.definition_attributes.last()
        {
            previous.attribute_keys.clone()
        } else {
            let keys = names(keys_payload, "attribute keys are not decodable")?;
            if keys.iter().any(|key| key.0.is_empty()) {
                return Err(IndexCacheError::InvalidData(format!(
                    "attribute summary {kind} `{name}` retains an empty key"
                )));
            }
            previous_keys.clear();
            if keys_payload.len() <= 4096 {
                previous_keys.push_str(keys_payload);
            }
            keys.into_iter()
                .map(|key| vfs::intern_shard_string(&key.0))
                .collect()
        };
        let subtypes = names(subtypes_payload, "attribute subtypes are not decodable")?;
        if subtypes.iter().enumerate().any(|(index, subtype)| {
            subtype.0.is_empty()
                || subtypes[..index]
                    .iter()
                    .any(|candidate| candidate.0.eq_ignore_ascii_case(&subtype.0))
        }) {
            return Err(IndexCacheError::InvalidData(format!(
                "attribute summary {kind} `{name}` contains an empty or duplicate subtype"
            )));
        }
        let capture = capture
            .map(serde_json::from_str::<rules::ir::ScopeCapture>)
            .transpose()
            .map_err(|_| IndexCacheError::InvalidData("scope capture is not decodable".into()))?;
        if capture.as_ref().is_some_and(|site| {
            site.scope.is_empty()
                || site
                    .receiver
                    .as_ref()
                    .is_some_and(|(kind, id)| kind.is_empty() || id.is_empty())
        }) {
            return Err(IndexCacheError::InvalidData(
                "empty scope capture field".into(),
            ));
        }
        shard.definition_attributes.push(DefinitionAttributes {
            capture: capture.map(Arc::new),
            kind: vfs::intern_shard_string(kind),
            name: name.to_owned(),
            definition_range,
            attribute_keys,
            subtypes: subtypes
                .into_iter()
                .map(|subtype| vfs::intern_shard_string(&subtype.0))
                .collect(),
        });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

pub(super) fn load_dynamic_definitions(
    connection: &Connection,
    shards: &mut BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    cancellation: &WorkspaceScanToken,
) -> Result<usize, IndexCacheError> {
    let mut rows_loaded = 0usize;
    let mut owners = crate::index_cache::summaries::SummaryOwners::default();
    let mut batch = TemplateBatch::default();
    let mut statement = connection.prepare(
        "SELECT file_id, ordinal, kind, name, definition_range_start, definition_range_end, template_payload
         FROM dynamic_definitions ORDER BY file_id, ordinal",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let file_id = decode_file_id(blob_column(row, 0)?)?;
        let ordinal: i64 = row.get(1)?;
        let kind = text_column(row, 2)?;
        let name = text_column(row, 3)?;
        let start = row.get(4)?;
        let end = row.get(5)?;
        super::check_text_limit(kind)?;
        super::check_text_limit(name)?;
        let template_payload = match row.get_ref(6)? {
            rusqlite::types::ValueRef::Null => None,
            _ => Some(blob_column(row, 6)?),
        };
        if let Some(payload) = template_payload
            && batch.would_overflow(payload)
        {
            batch.flush(shards, cancellation)?;
        }
        let ordinal = usize::try_from(ordinal)
            .map_err(|_| IndexCacheError::InvalidData("negative dynamic ordinal".to_owned()))?;
        let definition_range = decode_range(start, end)?;
        let shard = shards.get_mut(&file_id).map(Arc::make_mut).ok_or_else(|| {
            IndexCacheError::InvalidData(format!(
                "dynamic definition references unknown file {}",
                file_id.get()
            ))
        })?;
        if ordinal != shard.dynamic_definitions.len() {
            return Err(IndexCacheError::InvalidData(
                "dynamic definition ordinals are not contiguous".to_owned(),
            ));
        }
        if ordinal == 0 {
            owners.reset(&shard.definitions);
        }
        owners.validate(
            &shard.definitions,
            definition_range,
            kind,
            name,
            "dynamic definition",
        )?;
        let template = if let Some(payload) = template_payload
            && !batch.queue(file_id, ordinal, payload)
        {
            Some(templates::decode(payload, kind, name, definition_range)?)
        } else {
            None
        };
        shard.dynamic_definitions.push(DynamicDefinitionSummary {
            kind: vfs::intern_shard_string(kind),
            name: name.to_owned(),
            definition_range,
            parameters: Vec::new(),
            template: template.map(Arc::new),
        });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    drop(rows);
    drop(statement);
    batch.flush(shards, cancellation)?;

    let mut statement = connection.prepare(
        "SELECT file_id, dynamic_ordinal, ordinal, name, required
         FROM dynamic_parameters ORDER BY file_id, dynamic_ordinal, ordinal",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let file_id = decode_file_id(blob_column(row, 0)?)?;
        let dynamic_ordinal: i64 = row.get(1)?;
        let ordinal: i64 = row.get(2)?;
        let name = text_column(row, 3)?;
        super::check_text_limit(name)?;
        let required: i64 = row.get(4)?;
        let dynamic_ordinal = usize::try_from(dynamic_ordinal)
            .map_err(|_| IndexCacheError::InvalidData("negative dynamic ordinal".to_owned()))?;
        let ordinal = usize::try_from(ordinal).map_err(|_| {
            IndexCacheError::InvalidData("negative dynamic parameter ordinal".to_owned())
        })?;
        let required = match required {
            0 => false,
            1 => true,
            _ => {
                return Err(IndexCacheError::InvalidData(
                    "dynamic parameter required flag is not boolean".to_owned(),
                ));
            }
        };
        let summary = shards
            .get_mut(&file_id)
            .and_then(|shard| {
                Arc::make_mut(shard)
                    .dynamic_definitions
                    .get_mut(dynamic_ordinal)
            })
            .ok_or_else(|| {
                IndexCacheError::InvalidData("dynamic parameter has no owner".to_owned())
            })?;
        if ordinal != summary.parameters.len() {
            return Err(IndexCacheError::InvalidData(
                "dynamic parameter ordinals are not contiguous".to_owned(),
            ));
        }
        if name.is_empty()
            || summary
                .parameters
                .iter()
                .any(|parameter| parameter.name.eq_ignore_ascii_case(name))
        {
            return Err(IndexCacheError::InvalidData(
                "dynamic parameter name is empty or duplicated".to_owned(),
            ));
        }
        summary.parameters.push(DynamicParameterSignature {
            name: name.to_owned(),
            required,
        });
        rows_loaded = rows_loaded.saturating_add(1);
    }
    Ok(rows_loaded)
}

pub(super) fn load_localisation_previews(
    connection: &Connection,
    shards: &BTreeMap<SourceFileId, Arc<FileIndexShard>>,
    rules: Option<&rules::RuleSet>,
    preferred_localisation_languages: &[String],
) -> Result<LocalisationPreviewMap, IndexCacheError> {
    // SQLite NOCASE folds the same ASCII letters as lower(), without
    // constructing a lowercase copy for every translation. Older untagged
    // rows and nonstandard headers retain the existing fallback behaviour.
    let target = rules.map(|_| {
        crate::snapshot::localisation_preview_target_language(preferred_localisation_languages)
    });
    let sql = if target.is_some() {
        "SELECT file_id, range_start, range_end, language, value
         FROM localisation_previews
         WHERE language IS NULL OR substr(language, 1, 2) <> 'l_'
            OR substr(language, 3) = ?1 COLLATE NOCASE
         ORDER BY file_id, range_start, range_end"
    } else {
        "SELECT file_id, range_start, range_end, language, value
         FROM localisation_previews ORDER BY file_id, range_start, range_end"
    };
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(target))?;
    let mut previews = LocalisationPreviewMap::new();
    let mut entries = Vec::<(TextRange, LocalisationPreview)>::new();
    let mut rows_loaded = 0usize;
    let mut current_file = None;
    let mut declarations = super::super::ranges::RangeCursor::default();
    while let Some(row) = rows.next()? {
        let file_id = decode_file_id(super::blob_column(row, 0)?)?;
        let range = decode_range(row.get(1)?, row.get(2)?)?;
        let language = match row.get_ref(3)? {
            rusqlite::types::ValueRef::Null => None,
            _ => Some(text_column(row, 3)?),
        };
        let value = text_column(row, 4)?;
        if rules.is_none() {
            // Both range columns have already been decoded as integers.
            if let Some(language) = language {
                super::check_text_limit(language)?;
            }
            super::check_text_limit(value)?;
        }
        if current_file != Some(file_id) {
            let shard = shards.get(&file_id).ok_or_else(|| {
                IndexCacheError::InvalidData(format!(
                    "localisation preview references unknown file {}",
                    file_id.get()
                ))
            })?;
            declarations.localisation(shard);
            if let Some(previous) = current_file.replace(file_id) {
                previews.replace_file(previous, std::mem::take(&mut entries));
            }
        }
        if !declarations.contains_sorted(range) {
            return Err(IndexCacheError::InvalidData(format!(
                "localisation preview range {}..{} is not a localisation definition",
                range.start(),
                range.end()
            )));
        }
        if value.is_empty() {
            return Err(IndexCacheError::InvalidData(
                "localisation preview value is empty".to_owned(),
            ));
        }
        // A language header usually covers a whole file. Share consecutive
        // equal spellings, keeping mixed-language files and exact case intact.
        let language = language.map(|header| match entries.last() {
            Some((
                _,
                LocalisationPreview {
                    language: Some(previous),
                    ..
                },
            )) if previous.as_ref() == header => Arc::clone(previous),
            _ => Arc::from(header),
        });
        entries.push((
            range,
            LocalisationPreview {
                language,
                value: value.to_owned(),
            },
        ));
        rows_loaded = rows_loaded.saturating_add(1);
    }
    if let Some(file_id) = current_file {
        previews.replace_file(file_id, entries);
    }
    if previews.len() != rows_loaded {
        return Err(IndexCacheError::InvalidData(
            "duplicate localisation preview".to_owned(),
        ));
    }
    // The primary key allows a few exact lookups for translated commands without
    // loading all the other languages into a single-language preview cache.
    if let Some(rules) = rules {
        let mut lookup = connection.prepare(
            "SELECT language, value FROM localisation_previews
             WHERE file_id = ?1 AND range_start = ?2 AND range_end = ?3",
        )?;
        let mut extra = Vec::new();
        for (file, range) in super::super::command_name_ranges(shards, rules) {
            let key = (file, range);
            if previews.get(key).is_some() {
                continue;
            }
            let params = rusqlite::params![
                super::super::codec::encode_file_id(file),
                range.start(),
                range.end()
            ];
            if let Some(preview) = lookup
                .query_row(params, |row| {
                    Ok(LocalisationPreview {
                        language: row.get(0)?,
                        value: row.get(1)?,
                    })
                })
                .optional()?
            {
                if preview.value.is_empty() {
                    return Err(IndexCacheError::InvalidData(
                        "localisation preview value is empty".to_owned(),
                    ));
                }
                extra.push((key, preview));
            }
        }
        previews.extend(extra);
    }
    Ok(previews)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn attribute_strings_borrow_plain_text_and_decode_escapes() {
        let keys = names(
            r#"["alpha", "文字", "a\"b", "\u4e2d", "\ud83d\ude00"]"#,
            "attribute keys",
        )
        .unwrap();
        assert!(matches!(keys[0].0, Cow::Borrowed(_)));
        assert_eq!(
            keys.iter().map(|key| key.0.as_ref()).collect::<Vec<_>>(),
            ["alpha", "文字", "a\"b", "中", "😀"]
        );
        for broken in [
            "null",
            "[1]",
            r#"["bad\q"]"#,
            "[null]",
            "[{}]",
            "[[]]",
            "[] trailing",
        ] {
            assert!(matches!(names(broken, "invalid keys"),
                Err(IndexCacheError::InvalidData(message)) if message == "invalid keys"));
        }
    }
}
