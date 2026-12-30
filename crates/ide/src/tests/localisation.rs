use super::support::*;
use text::AbsPath;

fn multi_language_root(tag: &str) -> std::path::PathBuf {
    let root = temp_root(tag);
    let current = root.join("current");
    std::fs::create_dir_all(current.join("localisation/l_english")).expect("english dir");
    std::fs::create_dir_all(current.join("localisation/l_french")).expect("french dir");
    std::fs::write(
        current.join("localisation/l_english/a_l_english.yml"),
        "l_english:\nsearch_key:0 \"English text\"\n",
    )
    .expect("english localisation");
    std::fs::write(
        current.join("localisation/l_french/a_l_french.yml"),
        "l_french:\nsearch_key:0 \"Texte francais\"\nfrench_only:0 \"Seul\"\n",
    )
    .expect("french localisation");
    root
}

fn scan(root: &std::path::Path, preferred: &[String]) -> AnalysisHost {
    let mut host = eu4_host(game::eu4::bootstrap_rules());
    // Preferences are fixed before scanning, mirroring the LSP's
    // initialize-time configuration.
    host.set_preferred_localisation_languages(preferred.to_vec());
    host.apply_change(WorkspaceChange::SetSourceRoots(vec![SourceRoot::new(
        SourceRootId::new(1),
        SourceRootKind::Project,
        AbsPath::normalize(&root.join("current")),
    )]));
    host.refresh_source_roots().expect("scan roots");
    host
}

fn search(
    host: &AnalysisHost,
    key: Option<&str>,
    value: Option<&str>,
) -> crate::LocalisationSearchResult {
    crate::localisation_search_with_cancellation(
        &host.snapshot(),
        key,
        value,
        crate::LocalisationKeyMatch::Substring,
        10,
        &CancellationToken::new(),
    )
    .expect("localisation search")
}

/// One hit per key, sited at the target language's effective definition;
/// keys defined only in other languages stay listed without a value.
#[test]
fn localisation_search_sites_hits_at_the_target_language() {
    let root = multi_language_root("loc-search");
    let host = scan(&root, &[]);

    let result = search(&host, Some("search_key"), None);
    assert_eq!(result.hits.len(), 1, "one hit per key: {:?}", result.hits);
    assert_eq!(result.hits[0].value.as_deref(), Some("English text"));
    assert_eq!(result.hits[0].language.as_deref(), Some("l_english"));

    let result = search(&host, Some("french_only"), None);
    assert_eq!(result.hits.len(), 1, "the key itself stays findable");
    assert_eq!(
        result.hits[0].value, None,
        "keys defined only outside the target language carry no value"
    );
    assert_eq!(result.hits[0].language.as_deref(), Some("l_french"));

    let result = search(&host, None, Some("texte"));
    assert!(
        result.hits.is_empty(),
        "value search only ever sees the target language"
    );

    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_search_preview_filter_rechecks_replacements_and_stops_on_cancel() {
    let root = multi_language_root("loc-search-preview");
    let replace = root.join("current/localisation/replace");
    std::fs::create_dir_all(&replace).expect("replacement directory");
    std::fs::write(
        replace.join("updated_l_english.yml"),
        "l_english:\nsearch_key:0 \"Hidden replacement 文本\"\n",
    )
    .expect("write replacement");
    let host = scan(&root, &[]);
    let all = search(&host, None, None);
    assert!(
        all.hits
            .iter()
            .any(|hit| hit.value.as_deref() == Some("Hidden replacement 文本"))
    );
    for query in ["english text", "REPLACEMENT", "文本", "No such preview", ""] {
        let expected = all
            .hits
            .iter()
            .filter(|hit| {
                hit.value.as_ref().is_some_and(|value| {
                    value
                        .to_ascii_lowercase()
                        .contains(&query.to_ascii_lowercase())
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(search(&host, None, Some(query)).hits, expected, "{query}");
    }
    assert!(
        crate::localisation_search_with_cancellation(
            &host.snapshot(),
            None,
            Some("missing"),
            crate::LocalisationKeyMatch::Exact,
            1,
            &CancellationToken::cancel_after(1),
        )
        .is_err()
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn localisation_search_keeps_case_variants_and_pages_in_index_order() {
    use crate::LocalisationKeyMatch::{Exact, Prefix, Substring};

    let root = multi_language_root("loc-search-bounds");
    std::fs::write(
        root.join("current/localisation/l_english/b_l_english.yml"),
        "l_english:\nFam.b:0 \"Second\"\nFam.a:0 \"First\"\nFAM.A:0 \"Uppercase\"\nxFam.a:0 \"Other\"\nFam.a1:0 \"Suffix\"\n",
    ).expect("write family");
    let host = scan(&root, &[]);
    let snapshot = host.snapshot();
    let page = |key, mode, offset, count| {
        crate::localisation_search_page_with_cancellation(
            &snapshot,
            key,
            None,
            mode,
            offset,
            count,
            &CancellationToken::new(),
        )
        .expect("page")
    };

    let all = page(None, Exact, 0, 20);
    assert_eq!(all, page(Some(""), Prefix, 0, 20));
    let matches = page(Some("FaM.a"), Exact, 0, 10);
    assert_eq!(matches.hits.len(), 2);
    assert_ne!(matches.hits[0].key, matches.hits[1].key);
    assert!(!matches.truncated);
    let family = page(Some("FAM."), Prefix, 0, 10);
    assert_eq!(family.hits.len(), 4);
    assert_eq!(&family.hits[..2], &matches.hits);
    let middle = page(Some("fam."), Prefix, 1, 2);
    assert_eq!(middle.hits, family.hits[1..3]);
    assert!(middle.truncated);
    assert!(!page(Some("fam."), Prefix, 3, 1).truncated);
    assert_eq!(page(Some("faM."), Substring, 0, 10).hits.len(), 5);
    assert!(page(Some("fam."), Exact, 0, 10).hits.is_empty());
    assert!(
        crate::localisation_search_with_cancellation(
            &snapshot,
            Some("absent"),
            None,
            Substring,
            10,
            &CancellationToken::cancel_after(2),
        )
        .is_err()
    );
    std::fs::remove_dir_all(root).expect("cleanup");
}

/// The first configured preference is the search's target language.
#[test]
fn localisation_search_follows_the_configured_target_language() {
    let root = multi_language_root("loc-search-fr");
    let host = scan(&root, &["french".to_owned()]);

    let result = search(&host, Some("search_key"), None);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].value.as_deref(), Some("Texte francais"));
    assert_eq!(result.hits[0].language.as_deref(), Some("l_french"));

    let result = search(&host, Some("french_only"), None);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].value.as_deref(), Some("Seul"));

    let result = search(&host, None, Some("english text"));
    assert!(
        result.hits.is_empty(),
        "value search only ever sees the target language"
    );

    std::fs::remove_dir_all(root).expect("cleanup");
}
