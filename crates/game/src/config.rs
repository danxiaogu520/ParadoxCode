//! Persist game choices and resolve platform-specific configuration paths.

use super::{CONFIG_VERSION, MAX_CONFIG_BYTES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::{fmt, fs};

/// Outcome retained to ensure an automatic discovery attempt never repeats on every startup.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryOutcome {
    /// Exactly one installation was configured and indexed.
    Configured,
    /// No valid installation was found.
    NotFound,
    /// More than one valid installation was found.
    ///
    /// Discovery now resolves multiple candidates deterministically (see
    /// [`crate::select_installation`]); this value remains readable so configurations recorded
    /// by older versions keep loading.
    MultipleCandidates,
    /// Discovery found a source but indexing or persistence failed.
    Failed,
}

/// Per-game machine-local state.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GameUserConfiguration {
    /// Whether automatic quick discovery has already run.
    pub auto_discovery_attempted: bool,
    /// Last automatic or manual outcome.
    pub discovery_outcome: Option<DiscoveryOutcome>,
    /// Validated source directory retained for explicit refresh.
    pub vanilla_source: Option<PathBuf>,
    /// Persistent cache consumed by language servers.
    pub vanilla_cache: Option<PathBuf>,
    /// Provenance of the configured installation; one of the `CandidateSource` labels.
    pub resolved_via: Option<String>,
    /// Launcher-reported build identifier of the configured installation.
    pub game_build: Option<String>,
}

/// Versioned user-level configuration for local discovery and cache state.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserConfiguration {
    /// On-disk schema version.
    pub version: u32,
    /// Per-game state keyed by stable game ID.
    pub games: BTreeMap<String, GameUserConfiguration>,
}

impl Default for UserConfiguration {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            games: BTreeMap::new(),
        }
    }
}

impl UserConfiguration {
    /// Loads a configuration, returning defaults when the file does not exist.
    pub fn load(path: &Path) -> Result<Self, UserConfigError> {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(UserConfigError::Io(error)),
        };
        let mut text = String::new();
        file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(UserConfigError::TooLarge);
        }
        let config = toml::from_str::<Self>(&text)?;
        if config.version != CONFIG_VERSION {
            return Err(UserConfigError::UnsupportedVersion(config.version));
        }
        Ok(config)
    }

    /// Atomically writes the complete configuration in a deterministic representation.
    pub fn save(&self, path: &Path) -> Result<(), UserConfigError> {
        if self.version != CONFIG_VERSION {
            return Err(UserConfigError::UnsupportedVersion(self.version));
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or_else(|| {
                UserConfigError::InvalidPath("configuration path has no parent".to_owned())
            })?;
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(path)
            .map_err(|error| UserConfigError::Io(error.error))?;
        Ok(())
    }
}

/// Platform-appropriate user-level configuration and cache locations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserPaths {
    /// User configuration file.
    pub config_file: PathBuf,
    /// Root under which per-game cache files are stored.
    pub cache_root: PathBuf,
}

impl UserPaths {
    /// Resolves standard platform locations without creating them.
    pub fn platform() -> Result<Self, UserConfigError> {
        #[cfg(target_os = "windows")]
        {
            let config = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .ok_or(UserConfigError::MissingEnvironment("APPDATA"))?;
            let cache = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .ok_or(UserConfigError::MissingEnvironment("LOCALAPPDATA"))?;
            Ok(Self {
                config_file: config.join("ParadoxCode/config.toml"),
                cache_root: cache.join("ParadoxCode/cache"),
            })
        }
        #[cfg(target_os = "macos")]
        {
            let home =
                super::home_directory().ok_or(UserConfigError::MissingEnvironment("HOME"))?;
            Ok(Self {
                config_file: home.join("Library/Application Support/ParadoxCode/config.toml"),
                cache_root: home.join("Library/Caches/ParadoxCode"),
            })
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let home =
                super::home_directory().ok_or(UserConfigError::MissingEnvironment("HOME"))?;
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            let cache = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cache"));
            Ok(Self {
                config_file: config.join("paradoxcode/config.toml"),
                cache_root: cache.join("paradoxcode"),
            })
        }
    }

    /// Returns the stable Vanilla index cache location for one game.
    #[must_use]
    pub fn vanilla_cache(&self, game_id: &str) -> PathBuf {
        self.cache_root.join(game_id).join("vanilla.pdcindex")
    }

    /// Removes rule artifacts left by releases that persisted a compiled rules cache.
    ///
    /// Rules are compiled from the embedded source at startup; the best-effort cleanup keeps
    /// upgrades from orphaning multi-megabyte files under the cache root.
    pub fn remove_legacy_rule_caches(&self, game_id: &str) {
        for name in ["rules.pdcrules", "rules.pdxrules"] {
            let _ = fs::remove_file(self.cache_root.join(game_id).join(name));
        }
    }
}

/// User-configuration I/O and validation failures.
#[derive(Debug)]
pub enum UserConfigError {
    /// A required platform environment variable was absent.
    MissingEnvironment(&'static str),
    /// The requested path cannot be represented safely.
    InvalidPath(String),
    /// Configuration exceeds the fixed read limit.
    TooLarge,
    /// Configuration schema is newer or otherwise unsupported.
    UnsupportedVersion(u32),
    /// Filesystem access failed.
    Io(std::io::Error),
    /// TOML decoding failed.
    Decode(toml::de::Error),
    /// TOML encoding failed.
    Encode(toml::ser::Error),
}

impl fmt::Display for UserConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingEnvironment(name) => {
                write!(formatter, "required environment variable {name} is not set")
            }
            Self::InvalidPath(message) => formatter.write_str(message),
            Self::TooLarge => formatter.write_str("user configuration exceeds 1 MiB"),
            Self::UnsupportedVersion(version) => {
                write!(
                    formatter,
                    "unsupported user configuration version: {version}"
                )
            }
            Self::Io(error) => write!(formatter, "user configuration I/O error: {error}"),
            Self::Decode(error) => write!(formatter, "invalid user configuration TOML: {error}"),
            Self::Encode(error) => write!(formatter, "cannot encode user configuration: {error}"),
        }
    }
}

impl std::error::Error for UserConfigError {}

impl From<std::io::Error> for UserConfigError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<toml::de::Error> for UserConfigError {
    fn from(error: toml::de::Error) -> Self {
        Self::Decode(error)
    }
}

impl From<toml::ser::Error> for UserConfigError {
    fn from(error: toml::ser::Error) -> Self {
        Self::Encode(error)
    }
}
