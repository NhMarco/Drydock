use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::brand::PRODUCT;

/// Per-user data locations. Persistent data (settings, activation device key) lives directly in
/// the data root; regenerable caches live in a `cache` subdirectory that can be wiped safely.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PortablePaths {
    root: PathBuf,
}

impl PortablePaths {
    /// Resolves the per-user data directory — `%LOCALAPPDATA%\<Product>` on Windows,
    /// `$XDG_DATA_HOME/<Product>` (or `~/.local/share/<Product>`) elsewhere, named after the product
    /// this build is (`Drydock`, or a white-label product's own name — see [`crate::brand`]) so each
    /// product keeps its own settings, library and cache — and migrates a legacy portable `settings` folder next to the
    /// executable on first run. Falls back to a folder beside the executable when the platform data
    /// directory cannot be determined.
    pub fn discover() -> io::Result<Self> {
        let root = platform_data_root()
            .or_else(legacy_executable_dir)
            .ok_or_else(|| io::Error::other("could not determine a data directory"))?;
        let paths = Self { root };
        paths.migrate_legacy_data();
        Ok(paths)
    }

    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory holding persistent user data (settings and the activation device key).
    #[must_use]
    pub fn settings_dir(&self) -> PathBuf {
        self.root.clone()
    }

    #[must_use]
    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// Directory holding regenerable caches (game list, Denuvo list, store artwork and details).
    #[must_use]
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// Deletes the entire cache directory, returning the number of bytes freed. Persistent data
    /// (settings, activation) is left untouched.
    pub fn clear_cache(&self) -> io::Result<u64> {
        let cache = self.cache_dir();
        let freed = directory_size(&cache);
        if cache.exists() {
            fs::remove_dir_all(&cache)?;
        }
        Ok(freed)
    }

    /// Copies a legacy portable `settings` folder (next to the executable) into the data root the
    /// first time the app runs against the new location, so existing users keep their settings
    /// and activation. Best-effort: failures leave the app to start fresh.
    fn migrate_legacy_data(&self) {
        if self.settings_file().exists() {
            return;
        }
        let Some(legacy) = legacy_executable_dir() else {
            return;
        };
        if legacy == self.root || !legacy.join("settings.json").is_file() {
            return;
        }
        let _ = copy_dir_recursive(&legacy, &self.root, true);
    }
}

#[cfg(windows)]
fn platform_data_root() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(|base| PathBuf::from(base).join(PRODUCT.name))
}

#[cfg(not(windows))]
fn platform_data_root() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
        .map(|base| base.join(PRODUCT.name))
}

/// The legacy portable location: a `settings` folder beside the executable.
fn legacy_executable_dir() -> Option<PathBuf> {
    env::current_exe().ok()?.parent().map(|dir| dir.join("settings"))
}

fn directory_size(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn copy_dir_recursive(from: &Path, to: &Path, is_root: bool) -> io::Result<()> {
    fs::create_dir_all(to)?;
    let mut deferred_settings: Option<(PathBuf, PathBuf)> = None;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let source = entry.path();
        let destination = to.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&source, &destination, false)?;
        } else if file_type.is_file() {
            if is_root && entry.file_name() == "settings.json" {
                deferred_settings = Some((source, destination));
            } else {
                fs::copy(&source, &destination)?;
            }
        }
    }
    if let Some((source, destination)) = deferred_settings {
        crate::safe_path::write_atomic(&destination, &fs::read(&source)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_is_separate_from_settings_and_clearable() {
        let temp = tempfile::tempdir().expect("tempdir");
        let paths = PortablePaths::at(temp.path());

        // Persistent data lives in the root; caches live under `cache`.
        assert_eq!(paths.settings_file(), temp.path().join("settings.json"));
        assert_eq!(paths.cache_dir(), temp.path().join("cache"));

        fs::create_dir_all(paths.cache_dir()).expect("cache dir");
        fs::write(paths.settings_file(), b"{}").expect("settings");
        fs::write(paths.cache_dir().join("games.json"), b"0123456789").expect("cache file");

        let freed = paths.clear_cache().expect("clear");
        assert_eq!(freed, 10);
        assert!(!paths.cache_dir().exists());
        // Settings survive the cache clear.
        assert!(paths.settings_file().is_file());
        // Clearing again is a no-op that frees nothing.
        assert_eq!(paths.clear_cache().expect("clear again"), 0);
    }

    #[test]
    fn each_product_keeps_its_data_under_its_own_name() {
        // Drydock in `%LOCALAPPDATA%\Drydock`, a white-label product under its own name: separate
        // settings, library and cache, so neither product ever reads or clears the other's.
        if let Some(root) = platform_data_root() {
            assert_eq!(
                root.file_name().and_then(|name| name.to_str()),
                Some(PRODUCT.name)
            );
        }
    }

    #[test]
    fn copy_dir_skips_links_and_defers_settings() {
        let temp = tempfile::tempdir().expect("tempdir");
        let legacy = temp.path().join("legacy");
        let target = temp.path().join("target");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"outside").unwrap();
        fs::write(legacy.join("settings.json"), b"{\"theme\":\"dark\"}").unwrap();
        fs::write(legacy.join("other.dat"), b"data").unwrap();
        crate::safe_path::link_folder(&outside, &legacy.join("linked"));

        copy_dir_recursive(&legacy, &target, true).unwrap();

        assert_eq!(
            fs::read(target.join("settings.json")).unwrap(),
            b"{\"theme\":\"dark\"}"
        );
        assert_eq!(fs::read(target.join("other.dat")).unwrap(), b"data");
        assert!(
            !target.join("linked").exists(),
            "links must not be copied recursively"
        );
    }
}
