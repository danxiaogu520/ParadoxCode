use super::*;
use crate::model::WorkspaceScanFilterError;
use rules::GameProfile;

fn test_directory(label: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let directory = std::env::temp_dir().join(format!("vfs-scan-{label}-{nonce}"));
    fs::create_dir_all(&directory).expect("test directory");
    directory
}

fn profile_with_roots(scan_roots: &[&str], extensions: &[&str]) -> GameProfile {
    let mut profile = GameProfile::empty("scan-test");
    profile.scan_roots = scan_roots.iter().map(|root| (*root).to_owned()).collect();
    profile.scan_extensions = extensions
        .iter()
        .map(|extension| (*extension).to_owned())
        .collect();
    profile
}

fn scan_root_directory(
    root: &std::path::Path,
    profile: &GameProfile,
    filters: &WorkspaceScanFilters,
) -> Vec<String> {
    let mut output = Vec::new();
    let mut report = WorkspaceScanReport::default();
    collect_whitelisted_files(
        root,
        profile,
        filters,
        WorkspaceScanLimits::default(),
        &mut report,
        &mut output,
        &WorkspaceScanToken::new(),
    )
    .expect("scan fixture root");
    output
        .into_iter()
        .map(|(logical, _)| logical.as_str().to_owned())
        .collect()
}

#[test]
fn scan_filter_validation_reports_each_rejection_with_its_limit() {
    let too_many = (0..=WorkspaceScanFilters::MAX_PATTERNS)
        .map(|index| format!("generated-{index}"))
        .collect::<Vec<_>>();
    for (kind, patterns) in [("file", too_many.clone()), ("directory", too_many)] {
        let error = WorkspaceScanFilters::new(
            if kind == "file" {
                patterns.clone()
            } else {
                Vec::new()
            },
            if kind == "file" {
                Vec::new()
            } else {
                patterns.clone()
            },
        )
        .expect_err("pattern count above the bound must fail");
        assert_eq!(
            error,
            WorkspaceScanFilterError::TooMany {
                kind,
                limit: WorkspaceScanFilters::MAX_PATTERNS,
            }
        );
        assert_eq!(
            error.to_string(),
            format!(
                "too many {kind} patterns (maximum {})",
                WorkspaceScanFilters::MAX_PATTERNS
            )
        );
    }

    let too_long = vec!["x".repeat(WorkspaceScanFilters::MAX_PATTERN_LENGTH + 1)];
    let error = WorkspaceScanFilters::new(too_long, Vec::new())
        .expect_err("pattern length above the bound must fail");
    assert_eq!(
        error,
        WorkspaceScanFilterError::TooLong {
            kind: "file",
            limit: WorkspaceScanFilters::MAX_PATTERN_LENGTH,
        }
    );

    let error = WorkspaceScanFilters::new(Vec::new(), vec!["bad\0pattern".to_owned()])
        .expect_err("NUL inside a pattern must fail");
    assert_eq!(error, WorkspaceScanFilterError::Nul { kind: "directory" });

    // The exact bounds stay accepted.
    WorkspaceScanFilters::new(
        vec!["x".repeat(WorkspaceScanFilters::MAX_PATTERN_LENGTH)],
        Vec::new(),
    )
    .expect("pattern at the bounds is accepted");
}

#[test]
fn scan_filter_patterns_are_normalized_and_deduplicated() {
    let filters = WorkspaceScanFilters::new(
        vec![
            "./events\\legacy.txt".to_owned(),
            "/events/legacy.txt".to_owned(),
            "events/legacy.txt".to_owned(),
            String::new(),
            "/".to_owned(),
        ],
        vec!["events\\generated\\".to_owned()],
    )
    .expect("valid patterns");
    assert_eq!(
        filters.ignore_file_patterns(),
        ["events/legacy.txt".to_owned()]
    );
    assert_eq!(
        filters.ignore_directory_patterns(),
        ["events/generated/".to_owned()]
    );
}

#[test]
fn scan_filters_match_basenames_wildcards_and_ignored_parents() {
    let filters = WorkspaceScanFilters::new(
        vec!["generated.txt".to_owned(), "skip_?.tmp".to_owned()],
        vec!["vendor".to_owned()],
    )
    .expect("valid patterns");
    for (path, ignored) in [
        ("generated.txt", true),
        ("deep/nested/generated.txt", true),
        ("deep/nested/keep.txt", false),
        ("skip_a.tmp", true),
        ("deep/skip_1.tmp", true),
        ("skip_ab.tmp", false),
        ("vendor/anything.txt", true),
        ("deep/vendor/anything.txt", true),
    ] {
        assert_eq!(filters.ignores_file(path), ignored, "file path `{path}`");
    }
    // A separator-free directory pattern matches the directory's own basename;
    // deeper segments are only reachable through the parent walk in
    // `ignores_file`, which is how `deep/vendor/anything.txt` above is ignored.
    assert!(filters.ignores_directory("app/vendor"));
    assert!(!filters.ignores_directory("app/vendorkeep"));
    assert!(!filters.ignores_directory("app/vendor/cache"));
}

#[test]
fn collect_whitelisted_files_selects_profile_roots_and_reports_depth_issues() {
    let root = test_directory("whitelist");
    fs::create_dir_all(root.join("events/deep/deeper")).expect("events tree");
    fs::create_dir_all(root.join("common/nested")).expect("common tree");
    fs::create_dir_all(root.join("outside")).expect("unlisted tree");
    fs::write(root.join("events/alpha.txt"), "key = 1\n").expect("alpha");
    fs::write(root.join("events/beta.md"), "# not indexed").expect("beta");
    fs::write(root.join("events/deep/deeper/delta.txt"), "key = 4\n").expect("delta");
    fs::write(root.join("common/nested/gamma.txt"), "key = 3\n").expect("gamma");
    fs::write(root.join("outside/omega.txt"), "key = 5\n").expect("omega");

    let mut profile = profile_with_roots(&["events", "common"], &["txt"]);
    profile.scan_root_max_depths.insert("common".to_owned(), 0);

    let mut output = Vec::new();
    let mut report = WorkspaceScanReport::default();
    let limits = WorkspaceScanLimits {
        max_depth: 2,
        ..Default::default()
    };
    collect_whitelisted_files(
        &root,
        &profile,
        &WorkspaceScanFilters::default(),
        limits,
        &mut report,
        &mut output,
        &WorkspaceScanToken::new(),
    )
    .expect("scan fixture root");

    let collected = output
        .into_iter()
        .map(|(logical, _)| logical.as_str().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(collected, ["events/alpha.txt".to_owned()]);
    // The outside root is never walked and beta.md fails the extension
    // whitelist; a subtree nested past the global depth limit is reported,
    // and a scan root with an explicit depth of zero prunes silently.
    assert_eq!(report.discovered_files, 2);
    assert_eq!(report.skipped_entries, 1);
    assert_eq!(
        report
            .issues
            .iter()
            .map(|issue| (
                issue.kind,
                issue.path.file_name().and_then(|name| name.to_str())
            ))
            .collect::<Vec<_>>(),
        [(WorkspaceScanIssueKind::DepthLimitExceeded, Some("deeper"))]
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn collect_whitelisted_files_prunes_ignored_names_and_respects_the_file_budget() {
    let root = test_directory("prune");
    fs::create_dir_all(root.join(".git")).expect("git directory");
    fs::create_dir_all(root.join("vendor/pkg")).expect("vendor tree");
    fs::create_dir_all(root.join("events")).expect("events directory");
    fs::write(root.join(".git/tracked.txt"), "key = 1\n").expect("git file");
    fs::write(root.join("vendor/pkg/lib.txt"), "key = 2\n").expect("vendor file");
    fs::write(root.join("generated.txt"), "key = 3\n").expect("generated file");
    fs::write(root.join("events/alpha.txt"), "key = 4\n").expect("alpha");
    fs::write(root.join("events/beta.txt"), "key = 5\n").expect("beta");

    let profile = profile_with_roots(&[""], &["txt"]);
    let filters =
        WorkspaceScanFilters::new(vec!["generated.txt".to_owned()], vec!["vendor".to_owned()])
            .expect("valid patterns");

    let mut output = Vec::new();
    let mut report = WorkspaceScanReport::default();
    let limits = WorkspaceScanLimits {
        max_files: 1,
        ..Default::default()
    };
    let error = collect_whitelisted_files(
        &root,
        &profile,
        &filters,
        limits,
        &mut report,
        &mut output,
        &WorkspaceScanToken::new(),
    )
    .expect_err("second discovered file must exceed the budget");
    assert!(matches!(
        error,
        WorkspaceError::FileLimitExceeded { limit: 1 }
    ));
    assert_eq!(report.discovered_files, 1);

    // Without the artificial budget the same tree collects only the event
    // files: `.git`, the ignored directory, and the ignored file are pruned.
    let collected = scan_root_directory(&root, &profile, &filters);
    assert_eq!(
        collected,
        ["events/alpha.txt".to_owned(), "events/beta.txt".to_owned()]
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(unix)]
#[test]
fn collect_whitelisted_files_skips_symbolic_links_with_an_issue() {
    let root = test_directory("symlink");
    fs::create_dir_all(root.join("events")).expect("events directory");
    let outside = root.join("outside.txt");
    fs::write(&outside, "key = 1\n").expect("outside target");
    fs::write(root.join("events/alpha.txt"), "key = 2\n").expect("alpha");
    std::os::unix::fs::symlink(&outside, root.join("events/link.txt")).expect("symlink");

    let profile = profile_with_roots(&["events"], &["txt"]);
    let mut output = Vec::new();
    let mut report = WorkspaceScanReport::default();
    collect_whitelisted_files(
        &root,
        &profile,
        &WorkspaceScanFilters::default(),
        WorkspaceScanLimits::default(),
        &mut report,
        &mut output,
        &WorkspaceScanToken::new(),
    )
    .expect("scan fixture root");

    let collected = output
        .into_iter()
        .map(|(logical, _)| logical.as_str().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(collected, ["events/alpha.txt".to_owned()]);
    assert!(report.issues.iter().any(|issue| {
        issue.kind == WorkspaceScanIssueKind::SymlinkSkipped
            && issue.path.file_name().and_then(|name| name.to_str()) == Some("link.txt")
    }));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn collect_whitelisted_files_rejects_missing_roots_and_cancellation() {
    let root = test_directory("rejections");
    fs::write(root.join("file.txt"), "key = 1\n").expect("regular file");
    let profile = profile_with_roots(&["events"], &["txt"]);

    let error = collect_whitelisted_files(
        &root.join("file.txt"),
        &profile,
        &WorkspaceScanFilters::default(),
        WorkspaceScanLimits::default(),
        &mut WorkspaceScanReport::default(),
        &mut Vec::new(),
        &WorkspaceScanToken::new(),
    )
    .expect_err("a regular file is not a source root");
    assert!(
        matches!(error, WorkspaceError::Io(error) if error.kind() == std::io::ErrorKind::NotADirectory)
    );

    let cancelled = WorkspaceScanToken::new();
    cancelled.cancel();
    let error = collect_whitelisted_files(
        &root,
        &profile,
        &WorkspaceScanFilters::default(),
        WorkspaceScanLimits::default(),
        &mut WorkspaceScanReport::default(),
        &mut Vec::new(),
        &cancelled,
    )
    .expect_err("a cancelled token stops the scan");
    assert_eq!(error.to_string(), "workspace scan was cancelled");
    fs::remove_dir_all(root).expect("cleanup");
}

fn profile_with_archives(
    scan_roots: &[&str],
    archive_roots: &[&str],
    extensions: &[&str],
) -> GameProfile {
    let mut profile = profile_with_roots(scan_roots, &["gfx"]);
    profile.scan_archive_roots = archive_roots
        .iter()
        .map(|root| (*root).to_owned())
        .collect();
    profile.scan_archive_extensions = extensions.iter().map(|e| (*e).to_owned()).collect();
    profile
}

fn write_zip(path: &std::path::Path, entries: &[(&str, &str)]) {
    let file = fs::File::create(path).expect("create zip");
    let mut zip = zip::ZipWriter::new(file);
    for (name, contents) in entries {
        zip.start_file::<_, ()>(*name, zip::write::SimpleFileOptions::default())
            .expect("start entry");
        std::io::Write::write_all(&mut zip, contents.as_bytes()).expect("write entry");
    }
    zip.finish().expect("finish zip");
}

#[test]
fn exclamation_marks_in_mod_paths_are_not_archive_separators() {
    let root = test_directory("order!mod");
    fs::create_dir_all(root.join("events")).unwrap();
    let mut report = WorkspaceScanReport::default();
    for name in ["!first.txt", "early!event.txt", "normal.txt"] {
        let path = root.join("events").join(name);
        fs::write(&path, "country_event = { id = fixture.1 }").unwrap();
        assert!(split_archive_path(&path).is_none());
        assert_eq!(
            read_source_file(
                &path,
                WorkspaceScanLimits::default(),
                &mut report,
                SourceEncoding::Utf8
            )
            .as_deref(),
            Some("country_event = { id = fixture.1 }")
        );
    }
    let folder = root.join("folder.zip");
    assert!(split_archive_path(&folder.join("!first.txt")).is_none());
    let archive = root.join("!pack.ZIP");
    let member = "events/!first.txt";
    write_zip(&archive, &[(member, "packed")]);
    let path = PathBuf::from(format!("{}!{member}", archive.display()));
    assert_eq!(
        split_archive_path(&path),
        Some((archive, member.to_owned()))
    );
    assert_eq!(
        read_source_file(
            &path,
            WorkspaceScanLimits::default(),
            &mut report,
            SourceEncoding::Utf8
        )
        .as_deref(),
        Some("packed")
    );
    assert!(report.issues.is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_reads_return_opened_file_and_archive_container_metadata() {
    let root = test_directory("source-read-metadata");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("owned.txt");
    fs::write(&path, "\u{feff}owned UTF-8 text\n").unwrap();
    let mut report = WorkspaceScanReport::default();
    let (text, metadata) = read_source_file_with_metadata(
        &path,
        WorkspaceScanLimits::default(),
        &mut report,
        SourceEncoding::Utf8,
    )
    .unwrap();
    assert_eq!(text, "\u{feff}owned UTF-8 text\n");
    assert_eq!(metadata.unwrap().len(), fs::metadata(&path).unwrap().len());
    let archive = root.join("owned.zip");
    write_zip(
        &archive,
        &[("localisation/owned.yml", "l_english:\nkey:0 \"owned\"\n")],
    );
    let (text, metadata) = read_source_file_with_metadata(
        &PathBuf::from(format!("{}!localisation/owned.yml", archive.display())),
        WorkspaceScanLimits::default(),
        &mut report,
        SourceEncoding::Utf8,
    )
    .unwrap();
    assert!(text.contains("key:0"));
    assert_eq!(
        metadata.unwrap().len(),
        fs::metadata(&archive).unwrap().len()
    );
    fs::remove_dir_all(root).unwrap();
}

fn scan_paths(root: &std::path::Path, profile: &GameProfile) -> Vec<(String, String)> {
    let mut output = Vec::new();
    let mut report = WorkspaceScanReport::default();
    collect_whitelisted_files(
        root,
        profile,
        &WorkspaceScanFilters::default(),
        WorkspaceScanLimits::default(),
        &mut report,
        &mut output,
        &WorkspaceScanToken::new(),
    )
    .expect("scan fixture root");
    output
        .into_iter()
        .map(|(logical, physical)| (logical.as_str().to_owned(), physical.display().to_string()))
        .collect()
}

#[test]
fn archive_reads_preserve_unicode_names_and_enforce_decompressed_bounds() {
    let root = test_directory("archive-read-compatibility");
    let profile = profile_with_archives(&[], &["dlc"], &["gfx"]);
    let name = "interface/écran.gfx";
    let contents = "spriteTypes = { }\n";
    let limit = contents.len() as u64;
    for (label, method) in [
        ("stored", zip::CompressionMethod::Stored),
        ("deflated", zip::CompressionMethod::Deflated),
    ] {
        let case_root = root.join(label);
        fs::create_dir_all(case_root.join("dlc")).expect("archive directory");
        let path = case_root.join("dlc/fixture.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&path).expect("create zip"));
        writer
            .start_file(
                name,
                zip::write::SimpleFileOptions::default().compression_method(method),
            )
            .expect("start unicode entry");
        std::io::Write::write_all(&mut writer, contents.as_bytes()).expect("write entry");
        writer.finish().expect("finish zip");

        let paths = scan_paths(&case_root, &profile);
        assert_eq!(paths.len(), 1, "{label}");
        assert_eq!(paths[0].0, name, "{label}");
        assert_eq!(
            read_archive_entry_bytes(&path, name, limit).as_deref(),
            Some(contents.as_bytes()),
            "{label}"
        );
        assert!(read_archive_entry_bytes(&path, name, limit - 1).is_none());
        assert!(read_archive_entry_bytes(&path, "interface/missing.gfx", limit).is_none());

        let mut report = WorkspaceScanReport::default();
        assert_eq!(
            read_source_file(
                std::path::Path::new(&paths[0].1),
                WorkspaceScanLimits::default(),
                &mut report,
                SourceEncoding::Utf8,
            )
            .as_deref(),
            Some(contents),
            "{label}"
        );
        assert!(report.issues.is_empty(), "{label}: {:?}", report.issues);
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn archive_tiers_surface_zip_entries_and_extracted_files() {
    let root = test_directory("archives");
    fs::create_dir_all(root.join("interface")).expect("interface directory");
    fs::write(root.join("interface/base.gfx"), "spriteTypes = { }").expect("base sprite file");
    fs::create_dir_all(root.join("builtin_dlc/dlc100/interface")).expect("builtin pack");
    fs::write(
        root.join("builtin_dlc/dlc100/interface/extracted.gfx"),
        "spriteTypes = { }",
    )
    .expect("extracted sprite file");
    fs::create_dir_all(root.join("dlc/dlc200")).expect("dlc directory");
    write_zip(
        &root.join("dlc/dlc200/dlc200.zip"),
        &[
            ("interface/from_zip.gfx", "spriteTypes = { }"),
            ("events/hidden.txt", "country_event = { }"),
        ],
    );

    let profile = profile_with_archives(&["interface"], &["builtin_dlc", "dlc"], &["gfx"]);
    let paths = scan_paths(&root, &profile);
    let logicals = paths
        .iter()
        .map(|(logical, _)| logical.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        logicals,
        vec![
            "interface/base.gfx",
            "interface/extracted.gfx",
            "interface/from_zip.gfx"
        ],
        "archive tiers add their gfx payloads under the game-data layout"
    );
    let zip_entry = &paths[2].1;
    assert!(
        zip_entry.ends_with("interface/from_zip.gfx") && zip_entry.contains('!'),
        "zip entries are addressed through the virtual separator path: {zip_entry}"
    );

    let mut report = WorkspaceScanReport::default();
    let text = read_source_file(
        std::path::Path::new(zip_entry),
        WorkspaceScanLimits::default(),
        &mut report,
        SourceEncoding::Utf8,
    )
    .expect("read zip entry");
    assert_eq!(text, "spriteTypes = { }");
    assert!(
        report.issues.is_empty(),
        "reading a valid zip entry reports no issues: {:?}",
        report.issues
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn archive_tiers_defer_to_discovered_disk_files_and_extension_filters() {
    let root = test_directory("archive-dedup");
    fs::create_dir_all(root.join("interface")).expect("interface directory");
    fs::write(root.join("interface/shared.gfx"), "spriteTypes = { }").expect("disk sprite file");
    fs::create_dir_all(root.join("dlc/pack")).expect("dlc directory");
    write_zip(
        &root.join("dlc/pack/pack.zip"),
        &[
            ("interface/shared.gfx", "spriteTypes = { overridden }"),
            ("interface/extra.gfx", "spriteTypes = { }"),
            ("localisation/hidden.yml", "l_english:"),
        ],
    );

    let profile = profile_with_archives(&["interface"], &["dlc"], &["gfx"]);
    let paths = scan_paths(&root, &profile);
    let shared = paths
        .iter()
        .find(|(logical, _)| logical.as_str() == "interface/shared.gfx")
        .expect("shared entry");
    assert!(
        !shared.1.contains('!'),
        "the discovered disk file keeps precedence over the zip duplicate: {}",
        shared.1
    );
    assert_eq!(
        paths
            .iter()
            .filter(|(logical, _)| logical.as_str() == "interface/extra.gfx")
            .count(),
        1,
        "names the disk data lacks still surface from the archive"
    );
    assert!(
        !paths
            .iter()
            .any(|(logical, _)| logical.as_str().ends_with(".yml")),
        "extensions outside the archive whitelist never surface"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn archive_tiers_stay_off_without_profile_declaration() {
    let root = test_directory("archive-off");
    fs::create_dir_all(root.join("dlc/pack")).expect("dlc directory");
    write_zip(
        &root.join("dlc/pack/pack.zip"),
        &[("interface/from_zip.gfx", "spriteTypes = { }")],
    );
    let profile = profile_with_roots(&["interface"], &["gfx"]);
    let paths = scan_paths(&root, &profile);
    assert!(
        paths.is_empty(),
        "no archive tier is walked unless the profile declares one: {paths:?}"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn recovery_keeps_valid_triples_and_detects_truncated_payloads() {
    let input = "script = \"中\u{10}\u{fffd}\u{11}字\" \r\n# §";
    assert_eq!(
        sanitize_recovered_text(input.to_owned()),
        (input.to_owned(), false)
    );
    assert_eq!(damaged_scalars("é\u{10}\u{13}").collect::<Vec<_>>(), [1, 2]);
    assert_eq!(
        damaged_scalars("中\u{12}a\u{80}🙂\u{13}").collect::<Vec<_>>(),
        [5]
    );
    for scalar in (0u8..=159).map(char::from) {
        let expected = scalar.is_control() && !matches!(scalar, '\t' | '\r' | '\n');
        assert_eq!(
            damaged_scalars(&scalar.to_string()).next().is_some(),
            expected,
            "{scalar:?}"
        );
    }
}

#[test]
fn recovery_masks_multiple_bad_spans_without_exposing_comments_or_moving_lines() {
    let source = concat!(
        "a=\"A\u{fffd}B\" b=\"\u{7f}\" c=x\u{fffd}y #}\0{\r\n",
        "keep={d=bad\u{1} e=ok} # fine\n",
        "f=\"two\n\u{81}#x\" g=\u{fffd}\n",
    );
    let expected = concat!(
        "a=\"   \" b=\" \" c=        \r\n",
        "keep={d=     e=ok} # fine\n",
        "f=\"   \n   \" g= \n",
    );
    assert_eq!(
        sanitize_recovered_text(source.to_owned()),
        (expected.to_owned(), true)
    );
}

#[test]
fn recovery_distinguishes_quoted_hashes_from_damaged_comments() {
    let input = concat!(
        "\"Name #1\" = 10 # bad\u{9d}\r\n",
        "\"A\\\" #2\" = 5 # \u{fffd}\"{\n",
        "name = \"#3\" key = b\u{7f}d # keep\n",
        "\"#4\" = 2 #\u{1} }",
    );
    let expected = concat!(
        "\"Name #1\" = 10       \r\n",
        "\"A\\\" #2\" = 5      \n",
        "name = \"#3\" key =     # keep\n",
        "\"#4\" = 2     ",
    );
    assert_eq!(
        sanitize_recovered_text(input.to_owned()),
        (expected.to_owned(), true)
    );
}
