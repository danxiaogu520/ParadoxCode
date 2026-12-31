//! Game installation discovery, user-local configuration, and EU4 game profile.
//!
//! This crate provides platform-agnostic installation search and the EU4 semantic profile
//! consumed by the language server. The installation discovery logic is game-agnostic; the
//! EU4 profile lives in the `eu4` module.

mod config;

pub use config::{
    DiscoveryOutcome, GameUserConfiguration, UserConfigError, UserConfiguration, UserPaths,
};

pub mod eu4;
/// Structured-view capability boundary.
pub mod mission;

/// The built-in package selected by the application composition root.
pub use eu4::{
    INSTALL_DESCRIPTOR, first_party_ir, profile, rule_context_heading, rule_documentation,
    runtime_rules,
};

/// Gets the compiled arena supplied by a registered game package.
///
/// # Errors
/// Returns an embedded-arena decoding error for the selected package.
pub fn compiled_ir(
    profile: &rules::GameProfile,
) -> Result<Option<std::sync::Arc<rules::ir::RulesIr>>, rules::RulesError> {
    if profile.game_id == eu4::GAME_ID {
        eu4::first_party_ir().map(Some)
    } else {
        Ok(None)
    }
}

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(target_os = "windows")]
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

const CONFIG_VERSION: u32 = 1;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Static, data-only facts needed to locate one supported game.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GameInstallDescriptor {
    /// Stable identity shared with the game's rules artifact and semantic profile.
    pub game_id: &'static str,
    /// Human-readable name used in CLI and editor messages.
    pub display_name: &'static str,
    /// Executable paths relative to the installation root, selected by target platform.
    pub executable_paths: PlatformExecutablePaths,
    /// Directories that must all exist below a valid installation root.
    pub validation_directories: &'static [&'static str],
    /// Directory names used by Steam and common-location discovery.
    pub installation_directory_names: &'static [&'static str],
    /// Steam application identity used to read per-library install manifests.
    pub steam_app_id: Option<u32>,
}

/// Platform-specific executable markers, using `/` separators below the installation root.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlatformExecutablePaths {
    /// Windows executable markers.
    pub windows: &'static [&'static str],
    /// Linux executable markers.
    pub linux: &'static [&'static str],
    /// macOS bundle or executable markers.
    pub macos: &'static [&'static str],
}

impl PlatformExecutablePaths {
    fn current(self) -> &'static [&'static str] {
        #[cfg(target_os = "windows")]
        {
            self.windows
        }
        #[cfg(target_os = "linux")]
        {
            self.linux
        }
        #[cfg(target_os = "macos")]
        {
            self.macos
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            &[]
        }
    }

    /// Every platform marker, used for explicit sources and cross-platform WSL mounts.
    fn any_platform(self) -> impl Iterator<Item = &'static &'static str> {
        self.windows.iter().chain(self.linux).chain(self.macos)
    }
}

impl GameInstallDescriptor {
    /// Whether a launcher-reported executable (a registry value or manifest entry) names
    /// one of this game's marker executables. Comparison uses only the file name; launcher
    /// metadata reports Windows-formatted paths, so both separators must split on every
    /// platform (`Path::file_name` rejects `\` outside Windows).
    #[cfg(any(target_os = "windows", target_os = "macos", test))]
    #[must_use]
    fn matches_executable_file(&self, reported: &str) -> bool {
        fn file_name(path: &str) -> &str {
            path.rsplit(['/', '\\']).next().unwrap_or_default()
        }
        let name = file_name(reported);
        if name.is_empty() {
            return false;
        }
        self.executable_paths
            .any_platform()
            .any(|marker| file_name(marker).eq_ignore_ascii_case(name))
    }
}

/// Inputs for one installation search.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveryOptions {
    /// Explicit roots or candidate directories supplied by the user.
    pub roots: Vec<PathBuf>,
    /// Whether launcher metadata and common platform locations should be included.
    pub include_platform_locations: bool,
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            include_platform_locations: true,
        }
    }
}

/// Cooperative cancellation for discovery scans.
#[derive(Clone, Debug, Default)]
pub struct DiscoveryToken(Arc<AtomicBool>);

impl DiscoveryToken {
    /// Creates a live token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Reports whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Provenance of one installation candidate, ordered by selection priority.
///
/// Launcher metadata is preferred over guessed common locations because it names the
/// exact directory the launcher installed to; caller-supplied roots express explicit
/// user intent and win over everything.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CandidateSource {
    /// A caller-supplied root (`--root`, `--source`, or an editor-guided directory).
    Explicit,
    /// A Steam library app manifest resolved the exact install directory.
    SteamManifest,
    /// An Epic Games launcher manifest resolved the install directory.
    Epic,
    /// A GOG registry entry resolved the install directory.
    Gog,
    /// A Steam library location came from launcher metadata; the directory was guessed.
    SteamLibrary,
    /// A common-location or mounted-volume guess.
    Guessed,
}

impl CandidateSource {
    /// Stable label persisted in the user configuration as `resolved_via`.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::SteamManifest => "steam-appmanifest",
            Self::Epic => "epic-manifest",
            Self::Gog => "gog-registry",
            Self::SteamLibrary => "steam-library",
            Self::Guessed => "common-location",
        }
    }
}

/// One validated installation with the provenance needed for deterministic selection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredInstallation {
    /// Canonical, validated installation root.
    pub path: PathBuf,
    /// How the candidate was located.
    pub source: CandidateSource,
    /// Launcher-reported build identifier (the Steam `buildid`), when available.
    pub game_build: Option<String>,
    /// Modification time of the newest present marker executable.
    pub marker_modified: Option<SystemTime>,
}

/// Deterministic outcome of [`select_installation`].
#[derive(Clone, Debug)]
pub struct InstallationSelection<'a> {
    /// The installation to configure.
    pub selected: &'a DiscoveredInstallation,
    /// Validated alternatives in report order.
    pub alternatives: Vec<&'a DiscoveredInstallation>,
}

/// Selects one installation deterministically when several validated candidates exist.
///
/// Caller-supplied roots win over launcher metadata, which wins over common-location
/// guesses. Within one source tier the most recently updated marker executable is
/// preferred, and paths break remaining ties. Any validated installation of the same
/// game version can serve as the Vanilla source, so resolution never blocks setup on
/// user interaction; alternatives are reported so the user can override with
/// `--source` or an editor setting.
#[must_use]
pub fn select_installation(
    installations: &[DiscoveredInstallation],
) -> Option<InstallationSelection<'_>> {
    let selected = installations.iter().min_by_key(|installation| {
        (
            installation.source,
            Reverse(
                installation
                    .marker_modified
                    .unwrap_or(SystemTime::UNIX_EPOCH),
            ),
            installation.path.clone(),
        )
    })?;
    Some(InstallationSelection {
        selected,
        alternatives: installations
            .iter()
            .filter(|candidate| !std::ptr::eq(*candidate, selected))
            .collect(),
    })
}

/// Result of scanning for one supported game.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiscoveryReport {
    /// Canonical, validated installations in deterministic order.
    pub installations: Vec<DiscoveredInstallation>,
    /// Whether the caller cancelled the scan.
    pub cancelled: bool,
}

/// One unvalidated candidate directory with its provenance.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Candidate {
    path: PathBuf,
    source: CandidateSource,
    /// Whether a foreign-platform executable marker may satisfy validation (WSL mounts).
    cross_platform: bool,
    game_build: Option<String>,
}

impl Candidate {
    fn new(path: PathBuf, source: CandidateSource) -> Self {
        Self {
            path,
            source,
            cross_platform: false,
            game_build: None,
        }
    }
}

/// Validates the agreed minimal installation shape without executing or hashing game files.
#[must_use]
pub fn validate_installation(root: &Path, descriptor: &GameInstallDescriptor) -> bool {
    validate_installation_with_executables(
        root,
        descriptor,
        descriptor.executable_paths.current().iter(),
    )
}

/// Validates an explicitly supplied source directory using any platform's executable marker.
///
/// Vanilla source data is platform-independent, and an explicit path may point to a mounted
/// installation from another platform (for example, a Windows Steam library mounted in WSL).
/// Automatic discovery intentionally continues to use [`validate_installation`] so it does not
/// select foreign-platform installations from generic search locations.
#[must_use]
pub fn validate_installation_for_source(root: &Path, descriptor: &GameInstallDescriptor) -> bool {
    let executables = descriptor
        .executable_paths
        .windows
        .iter()
        .chain(descriptor.executable_paths.linux)
        .chain(descriptor.executable_paths.macos);
    validate_installation_with_executables(root, descriptor, executables)
}

fn validate_installation_with_executables<'a>(
    root: &Path,
    descriptor: &GameInstallDescriptor,
    mut executables: impl Iterator<Item = &'a &'static str>,
) -> bool {
    root.is_dir()
        && executables.any(|relative| join_portable(root, relative).is_file())
        && descriptor
            .validation_directories
            .iter()
            .all(|relative| join_portable(root, relative).is_dir())
}

/// Finds validated installations using launcher metadata and common locations.
///
/// The scan never walks disks: every candidate comes from launcher metadata (Steam
/// libraries and app manifests, Epic manifests, GOG registry entries), fixed common
/// locations, or caller-supplied roots. Metadata is only a hint; every candidate must
/// still pass full installation validation before entering the report.
#[must_use]
pub fn discover_installations(
    descriptor: &GameInstallDescriptor,
    options: &DiscoveryOptions,
    cancellation: &DiscoveryToken,
) -> DiscoveryReport {
    let mut report = DiscoveryReport::default();
    // The same path can arrive from several sources; keep the strongest provenance so
    // deterministic selection prefers launcher metadata over guesses.
    let mut candidates: BTreeMap<PathBuf, Candidate> = BTreeMap::new();
    for root in &options.roots {
        merge_candidate(
            &mut candidates,
            Candidate::new(root.clone(), CandidateSource::Explicit),
        );
    }
    if options.include_platform_locations {
        for candidate in platform_candidates(descriptor) {
            merge_candidate(&mut candidates, candidate);
        }
    }
    for (_, candidate) in candidates {
        if cancellation.is_cancelled() {
            report.cancelled = true;
            break;
        }
        add_candidate(&candidate, descriptor, &mut report.installations);
    }
    report
        .installations
        .sort_by(|left, right| (&left.path, left.source).cmp(&(&right.path, right.source)));
    report
        .installations
        .dedup_by(|left, right| left.path == right.path);
    report
}

/// Inserts a candidate, replacing a weaker provenance for the same path.
fn merge_candidate(candidates: &mut BTreeMap<PathBuf, Candidate>, candidate: Candidate) {
    match candidates.entry(candidate.path.clone()) {
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            let existing = entry.get_mut();
            if candidate.source < existing.source {
                *existing = candidate;
            }
        }
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(candidate);
        }
    }
}

fn add_candidate(
    candidate: &Candidate,
    descriptor: &GameInstallDescriptor,
    installations: &mut Vec<DiscoveredInstallation>,
) {
    if let Some(installation) = validated_installation(&candidate.path, descriptor, candidate) {
        installations.push(installation);
        return;
    }
    for name in descriptor.installation_directory_names {
        let child = candidate.path.join(name);
        if let Some(installation) = validated_installation(&child, descriptor, candidate) {
            installations.push(installation);
        }
    }
}

/// Validates one directory, recording provenance and marker mtime on success.
fn validated_installation(
    root: &Path,
    descriptor: &GameInstallDescriptor,
    candidate: &Candidate,
) -> Option<DiscoveredInstallation> {
    let executables: Vec<&'static &'static str> = if candidate.cross_platform {
        descriptor.executable_paths.any_platform().collect()
    } else {
        descriptor.executable_paths.current().iter().collect()
    };
    if !validate_installation_with_executables(root, descriptor, executables.iter().copied()) {
        return None;
    }
    Some(DiscoveredInstallation {
        path: canonicalize_clean(root)?,
        source: candidate.source,
        game_build: candidate.game_build.clone(),
        marker_modified: marker_modified(root, &executables),
    })
}

/// Modification time of the newest present marker executable.
fn marker_modified(root: &Path, executables: &[&'static &'static str]) -> Option<SystemTime> {
    executables
        .iter()
        .filter(|relative| join_portable(root, relative).is_file())
        .filter_map(|relative| fs::metadata(join_portable(root, relative)).ok())
        .filter_map(|metadata| metadata.modified().ok())
        .max()
}

/// Collects launcher-metadata and common-location candidates for one game.
fn platform_candidates(descriptor: &GameInstallDescriptor) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for root in steam_roots() {
        candidates.extend(steam_library_candidates(&root, descriptor));
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    candidates.extend(epic_candidates(descriptor));
    #[cfg(target_os = "windows")]
    candidates.extend(gog_candidates(descriptor));
    for path in guessed_locations() {
        candidates.push(Candidate::new(path, CandidateSource::Guessed));
    }
    #[cfg(target_os = "linux")]
    candidates.extend(wsl_candidates(descriptor));
    candidates
}

fn steam_roots() -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::new();
    #[cfg(target_os = "windows")]
    {
        // Steam installs to arbitrary drives; the registry is the authoritative location.
        if let Some(path) = registry_string_value(r"HKCU\Software\Valve\Steam", "SteamPath")
            .or_else(|| {
                registry_string_value(r"HKLM\SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath")
            })
            .map(PathBuf::from)
            .filter(|path| path.is_dir())
        {
            roots.insert(path);
        }
        for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(root) = std::env::var_os(variable) {
                roots.insert(PathBuf::from(root).join("Steam"));
            }
        }
        for drive in probed_drive_roots() {
            roots.insert(drive.join("SteamLibrary"));
            roots.insert(drive.join("Steam"));
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(home) = home_directory() {
        roots.insert(home.join(".steam/steam"));
        roots.insert(home.join(".local/share/Steam"));
        roots.insert(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = home_directory() {
        roots.insert(home.join("Library/Application Support/Steam"));
    }
    roots
}

/// Enumerates present drive letters by direct probing, without spawning a process.
#[cfg(target_os = "windows")]
fn probed_drive_roots() -> Vec<PathBuf> {
    (b'C'..=b'Z')
        .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
        .filter(|root| root.is_dir())
        .collect()
}

/// Common fixed locations and per-drive well-known folder names.
fn guessed_locations() -> BTreeSet<PathBuf> {
    let mut locations = BTreeSet::new();
    #[cfg(target_os = "windows")]
    {
        for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(variable) {
                let root = PathBuf::from(root);
                locations.insert(root.clone());
                locations.insert(root.join("GOG Galaxy/Games"));
                locations.insert(root.join("Epic Games"));
            }
        }
        locations.insert(PathBuf::from(r"C:\GOG Games"));
        for drive in probed_drive_roots() {
            for name in ["GOG Games", "Games", "Epic Games"] {
                locations.insert(drive.join(name));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = home_directory() {
            locations.insert(home.join("GOG Games"));
            locations.insert(home.join("Games"));
        }
        for mount in media_roots() {
            locations.insert(mount);
        }
    }
    #[cfg(target_os = "macos")]
    {
        locations.insert(PathBuf::from("/Applications"));
        if let Some(home) = home_directory() {
            locations.insert(home.join("Applications"));
            locations.insert(home.join("Games"));
        }
        for volume in volume_roots() {
            locations.insert(volume);
        }
    }
    locations
}

/// Mounted volumes under `/Volumes`, excluding the live system volume.
#[cfg(target_os = "macos")]
fn volume_roots() -> Vec<PathBuf> {
    fs::read_dir("/Volumes")
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .filter(|path| path.file_name().and_then(OsStr::to_str) != Some("Macintosh HD"))
                .collect()
        })
        .unwrap_or_default()
}

/// Removable-media mount points: `/media/<user>/<volume>` and `/run/media/<user>/<volume>`.
#[cfg(target_os = "linux")]
fn media_roots() -> Vec<PathBuf> {
    fn children(root: &str) -> Vec<PathBuf> {
        fs::read_dir(root)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|entry| entry.path())
                    .collect()
            })
            .unwrap_or_default()
    }
    fn nested(roots: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut volumes = Vec::new();
        for user in roots {
            let mut added = false;
            for volume in fs::read_dir(&user)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                        .map(|entry| entry.path())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
            {
                volumes.push(volume);
                added = true;
            }
            if !added {
                volumes.push(user);
            }
        }
        volumes
    }
    let mut roots = nested(children("/media"));
    roots.extend(children("/run/media").into_iter().flat_map(|user| {
        fs::read_dir(&user)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|entry| entry.path())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }));
    roots
}

/// Windows drive mounts (`/mnt/<letter>`) visible from WSL.
#[cfg(target_os = "linux")]
fn wsl_drive_mounts() -> Vec<PathBuf> {
    fs::read_dir("/mnt")
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry.file_name().to_string_lossy().len() == 1
                        && entry.file_type().is_ok_and(|kind| kind.is_dir())
                })
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether this Linux environment is the Windows Subsystem for Linux.
#[cfg(target_os = "linux")]
fn is_wsl() -> bool {
    fs::read_to_string("/proc/version")
        .map(|version| version.to_ascii_lowercase().contains("microsoft"))
        .unwrap_or(false)
}

/// Cross-platform candidates from Windows Steam libraries mounted under WSL.
///
/// The mounted installations carry a Windows executable marker, so validation accepts
/// any platform's marker for these candidates only; ordinary locations stay on the
/// current-platform contract.
#[cfg(target_os = "linux")]
fn wsl_candidates(descriptor: &GameInstallDescriptor) -> Vec<Candidate> {
    if !is_wsl() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for mount in wsl_drive_mounts() {
        for relative in ["Program Files (x86)/Steam", "Program Files/Steam", "Steam"] {
            let root = mount.join(relative);
            if root.is_dir() {
                candidates.extend(steam_library_candidates(&root, descriptor).into_iter().map(
                    |mut candidate| {
                        candidate.cross_platform = true;
                        candidate
                    },
                ));
            }
        }
    }
    candidates
}

/// Builds candidates for one Steam root, preferring app manifests over name guesses.
fn steam_library_candidates(
    steam_root: &Path,
    descriptor: &GameInstallDescriptor,
) -> Vec<Candidate> {
    let mut libraries = vec![steam_root.to_owned()];
    if let Ok(text) = fs::read_to_string(steam_root.join("steamapps/libraryfolders.vdf")) {
        libraries.extend(parse_steam_libraries(&text));
    }
    let mut candidates = Vec::new();
    for library in libraries {
        let common = library.join("steamapps/common");
        match steam_app_manifest(&library, descriptor) {
            // The manifest is authoritative: it reports whether the library actually
            // holds a complete installation and which directory it lives in.
            Some(SteamAppManifestState::Installed {
                installdir,
                buildid,
            }) => {
                candidates.push(Candidate {
                    path: common.join(installdir),
                    source: CandidateSource::SteamManifest,
                    cross_platform: false,
                    game_build: buildid,
                });
            }
            // Recorded but not fully installed; this library is skipped entirely.
            Some(SteamAppManifestState::NotInstalled) => {}
            // No manifest knowledge for this library; fall back to directory names.
            None => {
                candidates.push(Candidate::new(
                    common.clone(),
                    CandidateSource::SteamLibrary,
                ));
                for name in descriptor.installation_directory_names {
                    candidates.push(Candidate::new(
                        common.join(name),
                        CandidateSource::SteamLibrary,
                    ));
                }
            }
        }
    }
    candidates
}

enum SteamAppManifestState {
    Installed {
        installdir: String,
        buildid: Option<String>,
    },
    NotInstalled,
}

/// Reads the game's `appmanifest_<id>.acf` in one library, when present.
fn steam_app_manifest(
    library: &Path,
    descriptor: &GameInstallDescriptor,
) -> Option<SteamAppManifestState> {
    let app_id = descriptor.steam_app_id?;
    let text =
        fs::read_to_string(library.join(format!("steamapps/appmanifest_{app_id}.acf"))).ok()?;
    let manifest = parse_steam_app_manifest(&text)?;
    if manifest.state_flags & 4 == 0 {
        return Some(SteamAppManifestState::NotInstalled);
    }
    Some(SteamAppManifestState::Installed {
        installdir: manifest.installdir,
        buildid: manifest.buildid,
    })
}

struct SteamAppManifest {
    installdir: String,
    state_flags: u32,
    buildid: Option<String>,
}

/// Minimal `appmanifest_<id>.acf` reader covering quoted key/value lines only.
fn parse_steam_app_manifest(text: &str) -> Option<SteamAppManifest> {
    let mut installdir = None;
    let mut state_flags = None;
    let mut buildid = None;
    for line in text.lines() {
        let fields = quoted_fields(line);
        if fields.len() == 2 {
            match fields[0] {
                "installdir" => installdir = Some(fields[1].replace(r"\\", r"\")),
                "StateFlags" => state_flags = fields[1].parse().ok(),
                "buildid" => buildid = Some(fields[1].to_owned()),
                _ => {}
            }
        }
    }
    Some(SteamAppManifest {
        installdir: installdir?,
        state_flags: state_flags?,
        buildid,
    })
}

/// Extracts additional library paths from `libraryfolders.vdf` text, accepting both the
/// current `path` fields and legacy numeric entries.
fn parse_steam_libraries(text: &str) -> Vec<PathBuf> {
    let mut libraries = Vec::new();
    for line in text.lines() {
        let fields = quoted_fields(line);
        if fields.len() >= 2
            && (fields[0].eq_ignore_ascii_case("path")
                || (fields[0].bytes().all(|byte| byte.is_ascii_digit())
                    && looks_like_filesystem_path(fields[1])))
        {
            libraries.push(PathBuf::from(fields[1].replace(r"\\", r"\")));
        }
    }
    libraries
}

/// Splits one line into its double-quoted fields.
fn quoted_fields(line: &str) -> Vec<&str> {
    line.split('"')
        .enumerate()
        .filter_map(|(index, field)| (index % 2 == 1).then_some(field))
        .collect()
}

/// Resolves installations from Epic Games launcher manifests.
#[cfg(any(target_os = "windows", target_os = "macos"))]
fn epic_candidates(descriptor: &GameInstallDescriptor) -> Vec<Candidate> {
    #[cfg(target_os = "windows")]
    let Some(base) = std::env::var_os("ProgramData").map(PathBuf::from) else {
        return Vec::new();
    };
    #[cfg(target_os = "macos")]
    let Some(base) = home_directory().map(|home| home.join("Library/Application Support/Epic"))
    else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(base.join("EpicGamesLauncher/Data/Manifests")) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let is_manifest = entry
            .path()
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("item"));
        if !is_manifest {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if let Some(location) = epic_install_location(&text, descriptor) {
            candidates.push(Candidate::new(location, CandidateSource::Epic));
        }
    }
    candidates
}

/// Extracts the install location from one Epic `.item` manifest when it matches the game.
#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn epic_install_location(manifest: &str, descriptor: &GameInstallDescriptor) -> Option<PathBuf> {
    let value: serde_json::Value = serde_json::from_str(manifest).ok()?;
    let matches_game = value
        .get("LaunchExecutable")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|executable| descriptor.matches_executable_file(executable))
        || value
            .get("DisplayName")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| name.eq_ignore_ascii_case(descriptor.display_name));
    if !matches_game {
        return None;
    }
    value
        .get("InstallLocation")
        .and_then(serde_json::Value::as_str)
        .filter(|location| !location.is_empty())
        .map(PathBuf::from)
}

/// Queries GOG's per-game registry tree for this game's install directory.
#[cfg(target_os = "windows")]
fn gog_candidates(descriptor: &GameInstallDescriptor) -> Vec<Candidate> {
    let Some(output) = Command::new("reg.exe")
        .args(["query", r"HKLM\SOFTWARE\WOW6432Node\GOG.com\Games", "/s"])
        .output()
        .ok()
        .filter(|output| output.status.success())
    else {
        return Vec::new();
    };
    gog_installs_from_registry(&String::from_utf8_lossy(&output.stdout), descriptor)
}

/// Extracts this game's install roots from GOG `reg query ... /s` output.
#[cfg(any(target_os = "windows", test))]
fn gog_installs_from_registry(text: &str, descriptor: &GameInstallDescriptor) -> Vec<Candidate> {
    parse_registry_tree(text)
        .into_iter()
        .filter_map(|(_subkey, values)| {
            let value = |name: &str| {
                values
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str())
            };
            let exe = value("exe")?;
            if !descriptor.matches_executable_file(exe) {
                return None;
            }
            let root = value("path")
                .map(PathBuf::from)
                .or_else(|| Path::new(exe).parent().map(Path::to_path_buf))?;
            Some(Candidate::new(root, CandidateSource::Gog))
        })
        .collect()
}

/// Reads one `REG_SZ` value through `reg.exe`. Only used during one-time discovery.
#[cfg(target_os = "windows")]
fn registry_string_value(key: &str, value: &str) -> Option<String> {
    let output = Command::new("reg.exe")
        .args(["query", key, "/v", value])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_registry_value(&String::from_utf8_lossy(&output.stdout), value)
}

/// Extracts one `name    REG_SZ    value` entry from `reg.exe query` output.
#[cfg(any(target_os = "windows", test))]
fn parse_registry_value(text: &str, value: &str) -> Option<String> {
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 3
            && fields[0].eq_ignore_ascii_case(value)
            && fields[1].eq_ignore_ascii_case("REG_SZ")
        {
            let start = line.find(fields[1]).map_or(0, |at| at + fields[1].len());
            return Some(line[start..].trim().to_owned());
        }
    }
    None
}

/// Extracts per-subkey value maps from `reg.exe query ... /s` output.
#[cfg(any(target_os = "windows", test))]
fn parse_registry_tree(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut entries: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for line in text.lines() {
        if line.starts_with("HKEY_") {
            entries.push((line.trim().to_owned(), Vec::new()));
            continue;
        }
        let Some((_subkey, values)) = entries.last_mut() else {
            continue;
        };
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 3 && fields[1].eq_ignore_ascii_case("REG_SZ") {
            let start = line.find(fields[1]).map_or(0, |at| at + fields[1].len());
            values.push((fields[0].to_owned(), line[start..].trim().to_owned()));
        }
    }
    entries
}

fn looks_like_filesystem_path(value: &str) -> bool {
    value.starts_with('/') || value.starts_with(r"\\") || value.as_bytes().get(1) == Some(&b':')
}

fn join_portable(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_owned(), |path, part| path.join(part))
}

/// Canonicalizes a path without the Windows verbatim (`\\?\`) prefix, so persisted and
/// displayed paths stay portable.
fn canonicalize_clean(path: &Path) -> Option<PathBuf> {
    dunce::canonicalize(path).ok()
}

#[cfg(not(target_os = "windows"))]
fn home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
mod tests;
