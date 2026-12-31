//! Search workspace text and map decoded hits back to document locations.

mod folding;

use super::recover_unreliable_text;
use crate::{CancellationToken, Cancelled};
use engine::{AnalysisSnapshot, DocumentSource, SourceRootId};
use folding::TextPlan;
use memchr::memmem::Finder;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A full-text hit carries text from the fixed corpus for UTF-16 conversion at the boundary.
#[derive(Clone, Debug)]
pub struct EditorTextHit {
    pub root: SourceRootId,
    pub path: text::LogicalPath,
    pub physical_path: text::AbsPath,
    pub document: Option<engine::DocumentId>,
    pub version: Option<i64>,
    pub text: Arc<str>,
    pub range: text::TextRange,
    pub preview: String,
    pub context: String,
}

#[derive(Clone, Debug, Default)]
pub struct EditorTextResults {
    pub generation: u64,
    pub hits: Vec<EditorTextHit>,
    pub limitations: Vec<String>,
}

/// Literal text search across readable source-root files, including comments and unclassified
/// text. Glob filters use the VFS configuration matcher with exclude taking precedence.
pub fn editor_text_search(
    snapshot: &AnalysisSnapshot,
    query: &str,
    roots: Option<&[u32]>,
    case_sensitive: bool,
    include: &[String],
    exclude: &[String],
    cancellation: &CancellationToken,
) -> Result<EditorTextResults, Cancelled> {
    editor_text_search_query(
        snapshot,
        &EditorTextQuery {
            query,
            roots,
            case_sensitive,
            include,
            exclude,
            epoch: 0,
            buffers: &[],
        },
        cancellation,
    )
}

#[derive(Clone, Debug)]
pub struct EditorTextBuffer {
    pub document: engine::DocumentId,
    pub path: text::AbsPath,
    pub version: Option<i64>,
    pub text: Arc<str>,
}

pub struct EditorTextQuery<'a> {
    pub query: &'a str,
    pub roots: Option<&'a [u32]>,
    pub case_sensitive: bool,
    pub include: &'a [String],
    pub exclude: &'a [String],
    pub epoch: u64,
    pub buffers: &'a [EditorTextBuffer],
}

pub fn editor_text_search_query(
    snapshot: &AnalysisSnapshot,
    options: &EditorTextQuery<'_>,
    cancellation: &CancellationToken,
) -> Result<EditorTextResults, Cancelled> {
    let data = editor_text_matches(snapshot, options, cancellation)?;
    let mut hits: Vec<EditorTextHit> = Vec::with_capacity(data.hits.len());
    let mut previous_line = None;
    for hit in data.hits {
        cancellation.checkpoint()?;
        let source = &hit.source;
        if let Some((previous, end)) = &previous_line
            && Arc::ptr_eq(previous, source)
            && hit.range.end() as usize <= *end
            && let Some(last) = hits.last()
        {
            hits.push(EditorTextHit {
                range: hit.range,
                ..last.clone()
            });
            continue;
        }
        let (preview, context, line_end) = hit.excerpt_with_end();
        previous_line = Some((Arc::clone(source), line_end));
        hits.push(EditorTextHit {
            root: source.root,
            path: source.path.clone(),
            physical_path: source.physical_path.clone(),
            document: source.document.clone(),
            version: source.version,
            text: Arc::clone(&source.text),
            range: hit.range,
            preview,
            context,
        });
    }
    Ok(EditorTextResults {
        generation: data.generation,
        hits,
        limitations: data.limitations,
    })
}

/// Match locations share immutable source metadata. Paged clients only need
/// to decode excerpts for the locations they will display.
#[derive(Clone, Debug)]
pub struct EditorTextSource {
    pub root: SourceRootId,
    pub path: text::LogicalPath,
    pub physical_path: text::AbsPath,
    pub document: Option<engine::DocumentId>,
    pub version: Option<i64>,
    pub text: Arc<str>,
    unreliable: bool,
    preview_query: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct EditorTextMatch {
    source: Arc<EditorTextSource>,
    range: text::TextRange,
}

#[derive(Clone, Debug)]
pub struct EditorTextMatches {
    pub generation: u64,
    pub hits: Vec<EditorTextMatch>,
    pub limitations: Vec<String>,
    truncated: bool,
}

/// Finds and orders locations without preparing any presentation strings.
pub fn editor_text_matches(
    snapshot: &AnalysisSnapshot,
    options: &EditorTextQuery<'_>,
    cancellation: &CancellationToken,
) -> Result<EditorTextMatches, Cancelled> {
    let EditorTextQuery {
        query,
        roots,
        case_sensitive,
        include,
        exclude,
        epoch,
        buffers,
    } = *options;
    cancellation.checkpoint()?;
    let include = vfs::WorkspaceScanFilters::new(include.to_vec(), Vec::new());
    let exclude = vfs::WorkspaceScanFilters::new(exclude.to_vec(), Vec::new());
    let (Ok(include), Ok(exclude)) = (include, exclude) else {
        return Ok(EditorTextMatches {
            generation: 0,
            hits: Vec::new(),
            limitations: vec![
                snapshot
                    .ui_language()
                    .pick("invalid path filter", "无效的路径筛选条件")
                    .to_owned(),
            ],
            truncated: false,
        });
    };
    let corpus = snapshot
        .search_texts(roots, epoch, &include, &exclude, &|| {
            cancellation.is_cancelled()
        })
        .map_err(|_| Cancelled)?;
    let mut result = EditorTextMatches {
        generation: corpus.generation,
        hits: Vec::new(),
        limitations: corpus.limitations.clone(),
        truncated: false,
    };
    let preview_query: Arc<str> = query.to_lowercase().into();
    let query = if case_sensitive {
        query
    } else {
        &preview_query
    };
    let mut matcher = TextMatcher {
        lang: snapshot.ui_language(),
        finder: Finder::new(query),
        ascii_query: query.is_ascii(),
        preview_query: Arc::clone(&preview_query),
        case_sensitive,
        scratch: String::new(),
    };
    let plans = folding::disk_plans(snapshot, &corpus);
    let selected = |root: SourceRootId, path: &text::LogicalPath| {
        roots.is_none_or(|roots| roots.contains(&root.get()))
            && (include.ignore_file_patterns().is_empty() || include.ignores_file(path.as_str()))
            && !exclude.ignores_file(path.as_str())
            && snapshot.text_search_path_allowed(path)
    };
    let mut overlays: BTreeMap<text::AbsPath, EditorTextBuffer> = BTreeMap::new();
    for document in snapshot
        .documents()
        .values()
        .filter(|document| document.source() == DocumentSource::Overlay)
    {
        cancellation.checkpoint()?;
        let Some(path) = document.path() else {
            continue;
        };
        let buffer = EditorTextBuffer {
            document: document.id().clone(),
            path: text::AbsPath::normalize(path),
            version: document.version(),
            text: document.text_handle(),
        };
        insert_text_buffer(&mut overlays, buffer);
    }
    for buffer in buffers {
        cancellation.checkpoint()?;
        insert_text_buffer(&mut overlays, buffer.clone());
    }
    for (file, plan) in corpus.files.iter().zip(plans.iter()) {
        cancellation.checkpoint()?;
        if !selected(file.root, &file.path) || overlays.contains_key(&file.physical_path) {
            continue;
        }
        text_hits(
            &mut result,
            file.root,
            &file.path,
            &file.physical_path,
            None,
            None,
            Arc::clone(&file.text),
            &mut matcher,
            plan,
            cancellation,
        )?;
    }
    for (path, buffer) in overlays {
        cancellation.checkpoint()?;
        let Some(root) = snapshot
            .source_roots()
            .iter()
            .filter(|root| path.starts_with(&root.path))
            .max_by_key(|root| root.path.as_os_str().len())
        else {
            continue;
        };
        let Some(logical) = path
            .strip_prefix(&root.path)
            .ok()
            .and_then(|relative| text::LogicalPath::parse(&relative.to_string_lossy()).ok())
        else {
            continue;
        };
        if !selected(root.id, &logical) {
            continue;
        }
        text_hits(
            &mut result,
            root.id,
            &logical,
            &path,
            Some(buffer.document),
            buffer.version,
            buffer.text,
            &mut matcher,
            &TextPlan::default(),
            cancellation,
        )?;
    }
    result.hits.sort_by(|left, right| {
        (left.source.root, &left.source.path, left.range.start()).cmp(&(
            right.source.root,
            &right.source.path,
            right.range.start(),
        ))
    });
    Ok(result)
}

fn insert_text_buffer(
    overlays: &mut BTreeMap<text::AbsPath, EditorTextBuffer>,
    buffer: EditorTextBuffer,
) {
    if overlays.get(&buffer.path).is_none_or(|current| {
        current.document == buffer.document
            || engine::prefer_overlay_document(&current.document, &buffer.document)
    }) {
        overlays.insert(buffer.path.clone(), buffer);
    }
}

// Only replacements that change byte offsets or combine multiple characters
// need mapping. A match inside an expansion selects the whole source unit.
struct Replacement {
    folded: std::ops::Range<usize>,
    source: std::ops::Range<usize>,
}

fn source_offset(replacements: &[Replacement], byte: usize, last: bool) -> usize {
    let count = replacements.partition_point(|run| run.folded.start <= byte);
    let Some(run) = replacements[..count].last() else {
        return byte + usize::from(last);
    };
    if byte < run.folded.end {
        if last {
            run.source.end
        } else {
            run.source.start
        }
    } else {
        run.source.end + (byte - run.folded.end) + usize::from(last)
    }
}

struct TextMatcher<'a> {
    lang: text::UiLanguage,
    finder: Finder<'a>,
    preview_query: Arc<str>,
    ascii_query: bool,
    case_sensitive: bool,
    scratch: String,
}

#[allow(clippy::too_many_arguments)]
fn text_hits(
    result: &mut EditorTextMatches,
    root: SourceRootId,
    path: &text::LogicalPath,
    physical_path: &text::AbsPath,
    document: Option<engine::DocumentId>,
    version: Option<i64>,
    source: Arc<str>,
    matcher: &mut TextMatcher<'_>,
    plan: &TextPlan,
    cancellation: &CancellationToken,
) -> Result<(), Cancelled> {
    let encoding = plan.encoding(&source);
    let unreliable = encoding == Some(false);
    let query = matcher.finder.needle();
    let case_sensitive = matcher.case_sensitive;
    if unreliable {
        result.limitations.push(text::localized!(
            matcher.lang,
            "{}: replacement characters alongside encoded text prevent reliable decoded matching",
            "{}：替换字符与已编码文本并存，无法可靠地匹配解码后的文本",
            path.as_str()
        ));
    }
    // Still report unreliable sources after truncation, but no additional
    // matches can be retained once an excess match has been observed.
    if query.is_empty() || result.truncated {
        return Ok(());
    }
    let mut mapping = Vec::new();
    let folded = if encoding.is_none() && case_sensitive {
        std::borrow::Cow::Borrowed(source.as_ref())
    } else if encoding.is_none()
        && let Some(text) = plan.lowercase(&source, matcher.ascii_query, &mut matcher.scratch)
    {
        std::borrow::Cow::Borrowed(text)
    } else {
        let mut folded = String::with_capacity(source.len());
        let mut characters = source.char_indices();
        let mut quoted = false;
        let mut comment = false;
        let mut escaped = false;
        while let Some((offset, character)) = characters.next() {
            if offset & 1023 == 0 {
                cancellation.checkpoint()?;
            }
            let mut source_end = offset + character.len_utf8();
            if character == '\n' {
                comment = false;
            }
            if !quoted && character == '#' {
                comment = true;
            }
            if !comment && character == '"' && !escaped {
                quoted = !quoted;
            }
            let start = folded.len();
            let triple = quoted && (0x10..=0x13).contains(&u32::from(character));
            if triple {
                for _ in 0..2 {
                    if let Some((next, character)) = characters.next() {
                        source_end = next + character.len_utf8();
                    }
                }
                let readable = if unreliable {
                    "\u{fffc}".to_owned()
                } else {
                    transcode::decode_value(source.get(offset..source_end).unwrap_or(""))
                };
                let run = if case_sensitive {
                    readable
                } else {
                    readable.to_lowercase()
                };
                folded.push_str(&run);
            } else if case_sensitive {
                folded.push(character);
            } else if character.is_ascii() {
                folded.push(character.to_ascii_lowercase());
            } else {
                folded.extend(character.to_lowercase());
            }
            if triple || folded.len() - start != source_end - offset {
                mapping.push(Replacement {
                    folded: start..folded.len(),
                    source: offset..source_end,
                });
            }
            escaped = character == '\\' && !escaped;
        }
        std::borrow::Cow::Owned(folded)
    };
    let mut shared = None;
    for start in matcher.finder.find_iter(folded.as_bytes()) {
        cancellation.checkpoint()?;
        if result.hits.len() >= 10_000 {
            result.truncated = true;
            result.limitations.push(
                matcher
                    .lang
                    .pick(
                        "Text result budget reached (10000 locations); narrow the query",
                        "已达到文本搜索结果上限（10000 处），请缩小查询范围",
                    )
                    .to_owned(),
            );
            break;
        }
        let end = start + query.len();
        let source_start = source_offset(&mapping, start, false);
        let source_end = source_offset(&mapping, end - 1, true);
        let (Ok(start), Ok(end)) = (u32::try_from(source_start), u32::try_from(source_end)) else {
            continue;
        };
        let range =
            text::TextRange::new(start, end).unwrap_or_else(|| text::TextRange::empty(start));
        let shared = shared.get_or_insert_with(|| {
            Arc::new(EditorTextSource {
                root,
                path: path.clone(),
                physical_path: physical_path.clone(),
                document: document.clone(),
                version,
                text: Arc::clone(&source),
                unreliable,
                preview_query: Arc::clone(&matcher.preview_query),
            })
        });
        result.hits.push(EditorTextMatch {
            source: Arc::clone(shared),
            range,
        });
    }
    Ok(())
}

impl EditorTextMatch {
    pub fn source(&self) -> &EditorTextSource {
        &self.source
    }

    pub fn range(&self) -> text::TextRange {
        self.range
    }

    /// The matching line and surrounding context, decoded for display.
    pub fn excerpt(&self) -> (String, String) {
        let (preview, context, _) = self.excerpt_with_end();
        (preview, context)
    }

    fn excerpt_with_end(&self) -> (String, String, usize) {
        let source = &self.source.text;
        let unreliable = self.source.unreliable;
        let preview_query = self.source.preview_query.as_ref();
        let source_start = self.range.start() as usize;
        let source_end = self.range.end() as usize;
        let line_start = source[..source_start]
            .rfind('\n')
            .map_or(0, |offset| offset + 1);
        let line_end = source[source_end..]
            .find('\n')
            .map_or(source.len(), |offset| source_end + offset);
        let readable = if unreliable {
            recover_unreliable_text(&source[line_start..line_end])
        } else {
            transcode::decode_value(&source[line_start..line_end])
        };
        let folded_preview = readable.to_lowercase();
        let mut boundary = folded_preview
            .find(preview_query)
            .unwrap_or(0)
            .min(readable.len());
        while !readable.is_char_boundary(boundary) {
            boundary -= 1;
        }
        let match_offset = readable[..boundary].chars().count();
        let preview = readable
            .chars()
            .skip(match_offset.saturating_sub(120))
            .take(1000)
            .collect::<String>();
        let mut context_start = line_start;
        let mut context_end = line_end;
        for _ in 0..2 {
            context_start = source[..context_start.saturating_sub(1)]
                .rfind('\n')
                .map_or(0, |offset| offset + 1);
            context_end = if context_end >= source.len() {
                source.len()
            } else {
                source[context_end + 1..]
                    .find('\n')
                    .map_or(source.len(), |offset| context_end + 1 + offset)
            };
        }
        let context = if unreliable {
            recover_unreliable_text(&source[context_start..context_end])
        } else {
            transcode::decode_value(&source[context_start..context_end])
        }
        .chars()
        .take(2000)
        .collect::<String>();
        (preview, context, line_end)
    }
}
