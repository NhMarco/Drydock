//! Steam Service install/update/repair and per-app unlock installation.
//!
//! Rust port of the C# `SteamServiceManager`. The Steam Service payload files are
//! written directly beside `steam.exe` (into the Steam root directory), while the
//! per-app Lua unlock files are written into `<steam>/config/stplug-in`. Every write goes through
//! [`install_files_transactionally`], which stages content to a temporary directory,
//! verifies each staged and copied file by SHA-256, backs up any file it replaces, and
//! rolls the whole batch back if any step fails. Nothing is left half-installed.
//!
//! Networking lives in [`crate::proxy`]; this module operates on data that the caller has
//! already downloaded and verified, which keeps the transactional logic fully testable.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::mfb::{
    OBSOLETE_STEAM_SERVICE_FILE_NAMES, RepositoryFile, SteamServiceManifest, SteamServicePackage,
    matches_git_blob_sha,
};
use crate::steam::is_valid_steam_directory;

mod configuration;
use configuration::{is_config, is_ost};

// A cloud sign-in can finish while the service is being installed on another thread.
static SERVICE_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Check that a local configuration can be safely merged before shutting down Steam.
pub fn validate_service_config(root: &Path) -> Result<(), ServiceError> {
    configuration::merged(root).map(|_| ())
}

/// Migrate only a service previously installed by Drydock, even when the proxy is offline.
pub fn sync_service_config(root: &Path) -> Result<bool, ServiceError> {
    let _guard = SERVICE_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !read_installed_file_names(root).iter().any(|name| is_ost(name)) {
        return Ok(false);
    }
    ensure_steam_directory(root)?;
    let Some(bytes) = configuration::merged(root)? else {
        return Ok(false);
    };
    let files = BTreeMap::from([(configuration::NAME.to_owned(), bytes)]);
    install_files_transactionally(root, &files, &[], None::<fn() -> Result<(), ServiceError>>)?;
    Ok(true)
}

const MARKER_NAME: &str = ".drydock-service.json";
const LEGACY_MARKER_NAME: &str = ".closedsteamloader-service.json";
const PLUGIN_SUBDIR: [&str; 2] = ["config", "stplug-in"];
/// Where Steam keeps the depot manifests it has already fetched, beside `steam.exe`.
const DEPOTCACHE_SUBDIR: &str = "depotcache";

/// Whether the Steam Service can work on this platform at all.
///
/// The service is OpenSteamTool: Windows DLLs that `steam.exe` loads in place of `dwmapi.dll` and
/// `xinput1_4.dll`. The Linux client is a native `steamclient.so` that never loads them, and
/// BetterSteamTools publishes no Linux build. Without the service nothing reads an unlock Lua, so
/// installing it and adding games to Steam are offered on Windows only; downloading a game into the
/// app works everywhere.
pub const STEAM_SERVICE_SUPPORTED: bool = cfg!(windows);

/// The install state of the Steam Service, mirrored from the C# enum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SteamServiceState {
    NotInstalled,
    Current,
    UpdateAvailable,
    Error,
}

/// A user-facing status with the label of the primary action button.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SteamServiceStatus {
    pub state: SteamServiceState,
    pub message: String,
}

impl SteamServiceStatus {
    #[must_use]
    pub fn action_text(&self) -> &'static str {
        match self.state {
            SteamServiceState::NotInstalled => "Install",
            SteamServiceState::UpdateAvailable => "Update",
            SteamServiceState::Error => "Repair",
            SteamServiceState::Current => "Reinstall",
        }
    }

    fn new(state: SteamServiceState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: message.into(),
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Marker {
    #[serde(default)]
    version: String,
    #[serde(default)]
    installed_utc: String,
    #[serde(default)]
    files: Vec<String>,
}

fn plugin_directory(steam_directory: &Path) -> PathBuf {
    let mut path = steam_directory.to_path_buf();
    for part in PLUGIN_SUBDIR {
        path.push(part);
    }
    path
}

/// Directory the Steam Service payload (`steamclient.dll`, `hid.dll`, `version.json`, …)
/// is installed into: directly beside `steam.exe`, i.e. the Steam root directory itself.
fn service_directory(steam_directory: &Path) -> PathBuf {
    steam_directory.to_path_buf()
}

/// Removes a Steam Service payload that an older release installed into the legacy
/// `config/stplug-in` folder, now that the payload lives beside `steam.exe`.
///
/// Only files recorded in a legacy service marker, the file names this package still ships,
/// and the known obsolete names are deleted — plus the markers themselves. Per-app Lua unlock
/// files legitimately live in `config/stplug-in` and are never touched (belt-and-suspenders:
/// `.lua` names are skipped outright). Entirely best-effort; failures are ignored because the
/// new install beside `steam.exe` has already succeeded by the time this runs.
fn remove_legacy_service_install(steam_directory: &Path, current_files: &BTreeMap<String, Vec<u8>>) {
    let legacy = plugin_directory(steam_directory);
    if !legacy.is_dir() {
        return;
    }
    let mut names: Vec<String> = current_files.keys().cloned().collect();
    for marker_name in [MARKER_NAME, LEGACY_MARKER_NAME] {
        if let Ok(text) = fs::read_to_string(legacy.join(marker_name))
            && let Ok(marker) = serde_json::from_str::<Marker>(&text)
        {
            names.extend(marker.files);
        }
    }
    names.extend(
        OBSOLETE_STEAM_SERVICE_FILE_NAMES
            .iter()
            .map(|name| (*name).to_owned()),
    );
    for name in dedup_ignore_case(&names) {
        let safe = file_name_of(&name);
        // Never delete per-app Lua unlocks — those belong in this folder.
        if safe.is_empty() || is_config(safe) || safe.to_ascii_lowercase().ends_with(".lua") {
            continue;
        }
        let _ = fs::remove_file(legacy.join(safe));
    }
    let _ = fs::remove_file(legacy.join(MARKER_NAME));
    let _ = fs::remove_file(legacy.join(LEGACY_MARKER_NAME));
}

/// Determines whether the installed service is missing, outdated, current, or broken.
///
/// The `manifest` is the remote description (version and per-file blob SHAs) that the
/// caller fetched through [`crate::proxy::ProxyClient::steam_service_manifest`].
#[must_use]
pub fn service_status(steam_directory: &Path, manifest: &SteamServiceManifest) -> SteamServiceStatus {
    if !is_valid_steam_directory(Some(steam_directory)) {
        return SteamServiceStatus::new(SteamServiceState::Error, "Select a valid Steam folder first.");
    }

    let files_current = manifest.files.iter().all(|file| {
        if is_config(file.file_name()) {
            return true;
        }
        let path = service_directory(steam_directory).join(file.file_name());
        fs::read(&path)
            .map(|content| matches_git_blob_sha(&content, &file.sha))
            .unwrap_or(false)
    });

    let installed = read_installed_version(steam_directory);
    if installed.trim().is_empty() {
        return SteamServiceStatus::new(
            SteamServiceState::NotInstalled,
            "Steam Service is ready to install.",
        );
    }
    if !installed.eq_ignore_ascii_case(&manifest.version) {
        return SteamServiceStatus::new(
            SteamServiceState::UpdateAvailable,
            format!("Update {installed} → {} available.", manifest.version),
        );
    }
    if !files_current {
        return SteamServiceStatus::new(
            SteamServiceState::Error,
            "Steam Service files are missing, changed, or incomplete.",
        );
    }
    if manifest.files.iter().any(|file| is_ost(file.file_name())) {
        match configuration::merged(steam_directory) {
            Ok(None) => {}
            Ok(Some(_)) => {
                return SteamServiceStatus::new(
                    SteamServiceState::Error,
                    "Steam Service settings need repair. Other configuration will be preserved.",
                );
            }
            Err(error) => return SteamServiceStatus::new(SteamServiceState::Error, error.to_string()),
        }
    }
    SteamServiceStatus::new(SteamServiceState::Current, "Steam Service is current.")
}

/// Installs or updates the Steam Service from a downloaded, verified package.
pub fn install_service(
    steam_directory: &Path,
    package: &SteamServicePackage,
) -> Result<SteamServiceStatus, ServiceError> {
    let _guard = SERVICE_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_steam_directory(steam_directory)?;
    for (name, content) in &package.files {
        if content.is_empty() {
            return Err(ServiceError::EmptyFile(name.clone()));
        }
        if name.to_ascii_lowercase().ends_with(".dll")
            && (content.len() < 2 || content[0] != b'M' || content[1] != b'Z')
        {
            return Err(ServiceError::InvalidDll(name.clone()));
        }
    }

    let target_directory = service_directory(steam_directory);
    fs::create_dir_all(&target_directory)?;
    let marker_path = target_directory.join(MARKER_NAME);

    // Files that a previous install or an older release left behind and that this
    // package no longer ships must be removed as part of the same transaction.
    let mut obsolete: Vec<String> = read_installed_file_names(steam_directory);
    obsolete.extend(
        OBSOLETE_STEAM_SERVICE_FILE_NAMES
            .iter()
            .map(|name| (*name).to_owned()),
    );
    obsolete.retain(|name| !is_config(name) && !package.files.contains_key(name));

    let previous_marker = fs::read(&marker_path).ok();

    let mut ordered_names: Vec<String> = package.files.keys().cloned().collect();
    ordered_names.retain(|name| !is_config(name));
    ordered_names.sort_by_key(|name| name.to_ascii_lowercase());
    let marker = Marker {
        version: package.version.clone(),
        installed_utc: jiff::Timestamp::now().to_string(),
        files: ordered_names,
    };
    let marker_json = serde_json::to_vec_pretty(&marker)?;

    let commit = {
        let marker_path = marker_path.clone();
        move || -> Result<(), ServiceError> {
            let temporary = marker_path.with_extension("json.new");
            write_atomically(&temporary, &marker_path, &marker_json)?;
            Ok(())
        }
    };

    // Keep configuration out of the binary manifest, but commit it in the same rollback scope.
    let mut files = package.files.clone();
    files.retain(|name, _| !is_config(name));
    if package.files.keys().any(|name| is_ost(name))
        && let Some(bytes) = configuration::merged(steam_directory)?
    {
        files.insert(configuration::NAME.to_owned(), bytes);
    }
    let result = install_files_transactionally(&target_directory, &files, &obsolete, Some(commit));
    if result.is_err() {
        // Restore the marker to its previous content so status reporting stays truthful.
        match &previous_marker {
            Some(bytes) => {
                let _ = fs::write(&marker_path, bytes);
            }
            None => {
                let _ = fs::remove_file(&marker_path);
            }
        }
        result?;
    }

    let _ = fs::remove_file(target_directory.join(LEGACY_MARKER_NAME));
    // Clean up an earlier install that put the payload into `config/stplug-in`.
    remove_legacy_service_install(steam_directory, &package.files);
    Ok(SteamServiceStatus::new(
        SteamServiceState::Current,
        "Steam Service installed successfully.",
    ))
}

/// Removes the installed Steam Service files and marker, with backup and rollback.
///
/// Uses the recorded marker to know which files to delete and also clears the known
/// obsolete file names. Returns a `NotInstalled` status on success.
pub fn uninstall_service(steam_directory: &Path) -> Result<SteamServiceStatus, ServiceError> {
    let _guard = SERVICE_WRITE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_steam_directory(steam_directory)?;
    let plugin = service_directory(steam_directory);
    if !plugin.is_dir() {
        return Ok(SteamServiceStatus::new(
            SteamServiceState::NotInstalled,
            "Steam Service is not installed.",
        ));
    }

    let mut names: Vec<String> = read_installed_file_names(steam_directory);
    // Older markers listed user configuration as a removable package file.
    names.retain(|name| !is_config(name));
    names.extend(
        OBSOLETE_STEAM_SERVICE_FILE_NAMES
            .iter()
            .map(|name| (*name).to_owned()),
    );
    let names = dedup_ignore_case(&names);

    let mut changes = crate::file_transaction::FileTransaction::new(&plugin)?;
    let outcome = (|| -> Result<(), ServiceError> {
        for name in &names {
            let safe = file_name_of(name);
            if safe.is_empty() || safe != name {
                return Err(ServiceError::InvalidObsoleteName);
            }
            let destination = plugin.join(safe);
            if !destination.is_file() {
                continue;
            }
            changes.remove(&destination)?;
            if destination.exists() {
                return Err(ServiceError::PostDeleteVerification(safe.to_owned()));
            }
        }
        Ok(())
    })();

    if outcome.is_err() {
        changes.rollback()?;
        outcome?;
    }
    changes.commit();

    // The markers are best-effort: their absence already means "not installed".
    let _ = fs::remove_file(plugin.join(MARKER_NAME));
    let _ = fs::remove_file(plugin.join(LEGACY_MARKER_NAME));
    // Also clear any leftovers from an old `config/stplug-in` install.
    remove_legacy_service_install(steam_directory, &BTreeMap::new());
    Ok(SteamServiceStatus::new(
        SteamServiceState::NotInstalled,
        "Steam Service removed.",
    ))
}

/// Installs the Lua unlock files for one app, transactionally.
///
/// `payload` maps each Lua file name to its downloaded, blob-SHA-verified content.
/// Returns the number of files written.
pub fn add_app_files(
    steam_directory: &Path,
    payload: &BTreeMap<String, Vec<u8>>,
) -> Result<usize, ServiceError> {
    ensure_steam_directory(steam_directory)?;
    if payload.is_empty() {
        return Err(ServiceError::NoLuaFiles);
    }
    for name in payload.keys() {
        let safe = file_name_of(name);
        if safe.is_empty() || safe != name {
            return Err(ServiceError::InvalidLuaName);
        }
    }
    let target = create_plugin_directory(steam_directory)?;
    install_files_transactionally(&target, payload, &[], None::<fn() -> Result<(), ServiceError>>)?;
    Ok(payload.len())
}

/// Copies depot manifests into `<steam>/depotcache` so Steam finds them already there.
///
/// Steam looks up `<depot id>_<manifest gid>.manifest` in that folder before asking its content
/// servers for it. Placing the manifests that came with an unlock next to the Lua lets the game be
/// installed from the exact build the unlock pins, instead of whatever Steam would resolve on its
/// own.
///
/// Goes through the same transactional installer as everything else: staged, checksummed, existing
/// files backed up, and rolled back as a batch on any failure. Returns how many files were written.
/// An empty map is not an error — plenty of apps ship no packaged manifests.
pub fn install_depot_manifests(
    steam_directory: &Path,
    manifests: &BTreeMap<String, Vec<u8>>,
) -> Result<usize, ServiceError> {
    ensure_steam_directory(steam_directory)?;
    if manifests.is_empty() {
        return Ok(0);
    }
    for (name, content) in manifests {
        let safe = file_name_of(name);
        if safe.is_empty() || safe != name || !safe.to_ascii_lowercase().ends_with(".manifest") {
            return Err(ServiceError::InvalidManifestName(name.clone()));
        }
        if content.is_empty() {
            return Err(ServiceError::EmptyFile(name.clone()));
        }
    }
    let target = steam_directory.join(DEPOTCACHE_SUBDIR);
    fs::create_dir_all(&target)?;
    install_files_transactionally(&target, manifests, &[], None::<fn() -> Result<(), ServiceError>>)?;
    Ok(manifests.len())
}

/// The `expected` manifests that are not sitting correctly in Steam's `depotcache`.
///
/// Steam drops an app's manifests on an account switch, a `depotcache` clear or an uninstall, and
/// puts nothing back — so they have to be watched. Only names and byte sizes are compared, one
/// `metadata` call per manifest and no file contents, which keeps this cheap enough to run on a
/// timer. A size mismatch counts as missing too, so a half-written file is replaced rather than
/// trusted.
#[must_use]
pub fn missing_depot_manifests(steam_directory: &Path, expected: &BTreeMap<String, u64>) -> Vec<String> {
    let target = steam_directory.join(DEPOTCACHE_SUBDIR);
    expected
        .iter()
        .filter(|(name, size)| {
            let safe = file_name_of(name);
            if safe.is_empty() || safe != **name {
                return false; // never chase a name we would refuse to write anyway
            }
            !fs::metadata(target.join(name)).is_ok_and(|found| found.is_file() && found.len() == **size)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// Removes the given Lua unlock file names for an app, with backup and rollback.
///
/// Returns the number of files actually removed.
pub fn remove_app_files(steam_directory: &Path, lua_names: &[String]) -> Result<usize, ServiceError> {
    ensure_steam_directory(steam_directory)?;
    let mut names: Vec<String> = Vec::new();
    for name in lua_names {
        let safe = file_name_of(name);
        if !safe.is_empty()
            && safe.to_ascii_lowercase().ends_with(".lua")
            && !names.iter().any(|existing| existing.eq_ignore_ascii_case(safe))
        {
            names.push(safe.to_owned());
        }
    }
    if names.is_empty() {
        return Err(ServiceError::NoLuaFiles);
    }

    let target = plugin_directory(steam_directory);
    if !target.is_dir() {
        return Ok(0);
    }

    let mut changes = crate::file_transaction::FileTransaction::new(&target)?;
    let outcome = (|| -> Result<usize, ServiceError> {
        let mut removed = 0;
        for name in &names {
            let destination = target.join(name);
            if !destination.is_file() {
                continue;
            }
            changes.remove(&destination)?;
            removed += 1;
            if destination.exists() {
                return Err(ServiceError::PostDeleteVerification(name.clone()));
            }
        }
        Ok(removed)
    })();

    // Restores anything already removed before a failure, and reports a restore that fails.
    if outcome.is_err() {
        changes.rollback()?;
    } else {
        changes.commit();
    }
    outcome
}

/// Whether a Lua file with the given name is present in the plug-in folder, regardless of its
/// content. Used to tell "a (possibly wrong) Lua is installed" apart from "nothing installed".
#[must_use]
pub fn app_lua_present(steam_directory: &Path, lua_file_name: &str) -> bool {
    let safe = file_name_of(lua_file_name);
    !safe.is_empty() && plugin_directory(steam_directory).join(safe).is_file()
}

/// Every App ID that currently has an unlock Lua sitting in `config/stplug-in`.
///
/// The plug-in folder is the **ground truth** for which apps are unlocked — it is what Steam itself
/// reads. Callers should prefer this over any side record of "apps I added", because such a record
/// drifts: it is lost when the settings file is reset or the data directory moves, it misses a Lua
/// the user dropped in by hand or brought over from another machine, and it keeps claiming an app is
/// added after the file was deleted outside the app.
///
/// Files are named `<appid>.lua` (see `add_app_to_steam`), so anything that does not parse as a
/// decimal App ID is ignored — the Steam Service payload lives beside `steam.exe`, not here, and any
/// unrelated file a user parked in the folder is skipped rather than guessed at.
#[must_use]
pub fn installed_app_luas(steam_directory: &Path) -> BTreeSet<u32> {
    let mut found = BTreeSet::new();
    let Ok(entries) = fs::read_dir(plugin_directory(steam_directory)) else {
        return found; // no plug-in folder yet — nothing is added
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // Case-insensitive `.lua`, then the stem must be exactly a decimal App ID.
        let Some(stem) = name
            .len()
            .checked_sub(4)
            .filter(|&cut| {
                name.get(cut..)
                    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".lua"))
            })
            .and_then(|cut| name.get(..cut))
        else {
            continue;
        };
        if let Ok(app_id) = stem.parse::<u32>()
            && app_id != 0
        {
            found.insert(app_id);
        }
    }
    found
}

/// Returns true when every Lua unlock file for `files` is present and matches its blob SHA.
#[must_use]
pub fn has_app_lua_files(steam_directory: &Path, files: &[RepositoryFile]) -> bool {
    if !is_valid_steam_directory(Some(steam_directory)) {
        return false;
    }
    let target = plugin_directory(steam_directory);
    let lua: Vec<&RepositoryFile> = files
        .iter()
        .filter(|file| file.relative_path.to_ascii_lowercase().ends_with(".lua"))
        .collect();
    if lua.is_empty() {
        return false;
    }
    // De-duplicate by file name, keeping the first expected SHA.
    let mut expected: Vec<(String, String)> = Vec::new();
    for file in lua {
        let name = file.file_name().to_owned();
        if !expected
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(&name))
        {
            expected.push((name, file.sha.clone()));
        }
    }
    expected.iter().all(|(name, sha)| {
        let path = target.join(name);
        fs::read(&path)
            .map(|content| matches_git_blob_sha(&content, sha))
            .unwrap_or(false)
    })
}

/// Downloads-then-installs helper: turns a per-app file list into a name→bytes payload.
///
/// `fetch` is normally [`crate::proxy::ProxyClient::fetch_file`]. The caller keeps
/// control of networking; this only enforces safe, unique file names before download.
pub fn build_app_payload<F, E>(
    files: &[RepositoryFile],
    mut fetch: F,
) -> Result<BTreeMap<String, Vec<u8>>, ServiceError>
where
    F: FnMut(&RepositoryFile) -> Result<Vec<u8>, E>,
    E: std::fmt::Display,
{
    let lua: Vec<&RepositoryFile> = files
        .iter()
        .filter(|file| file.relative_path.to_ascii_lowercase().ends_with(".lua"))
        .collect();
    if lua.is_empty() {
        return Err(ServiceError::NoLuaFiles);
    }
    let mut payload = BTreeMap::new();
    for file in lua {
        let name = file_name_of(&file.relative_path).to_owned();
        if name.is_empty() {
            return Err(ServiceError::InvalidLuaName);
        }
        if payload.contains_key(&name) {
            return Err(ServiceError::DuplicateLuaName(name));
        }
        let bytes = fetch(file).map_err(|error| ServiceError::Download(error.to_string()))?;
        payload.insert(name, bytes);
    }
    Ok(payload)
}

/// Stages, verifies, backs up, copies, and (optionally) commits a batch of files atomically.
fn install_files_transactionally<C>(
    target_directory: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    files_to_remove: &[String],
    commit: Option<C>,
) -> Result<(), ServiceError>
where
    C: FnOnce() -> Result<(), ServiceError>,
{
    let transaction = TempTransaction::new()?;
    let staged = transaction.subdir("staged")?;
    let mut changes = crate::file_transaction::FileTransaction::new(target_directory)?;

    let outcome = (|| -> Result<(), ServiceError> {
        for (name, content) in files {
            let staged_path = staged.join(name);
            fs::write(&staged_path, content)?;
            if sha256(&fs::read(&staged_path)?) != sha256(content) {
                return Err(ServiceError::StagingVerification(name.clone()));
            }
        }

        for (name, content) in files {
            let destination = target_directory.join(name);
            changes.replace(&staged.join(name), &destination)?;
            if !destination.is_file() || sha256(&fs::read(&destination)?) != sha256(content) {
                return Err(ServiceError::PostCopyVerification(name.clone()));
            }
        }

        for name in dedup_ignore_case(files_to_remove) {
            if files.contains_key(&name) {
                continue;
            }
            let safe = file_name_of(&name);
            if safe != name || safe.is_empty() {
                return Err(ServiceError::InvalidObsoleteName);
            }
            let destination = target_directory.join(safe);
            if !destination.is_file() {
                continue;
            }
            changes.remove(&destination)?;
        }

        if let Some(commit) = commit {
            commit()?;
        }
        Ok(())
    })();

    if outcome.is_err() {
        changes.rollback()?;
    } else {
        changes.commit();
    }
    outcome
}

fn read_installed_version(steam_directory: &Path) -> String {
    read_installed_marker(steam_directory)
        .map(|marker| marker.version)
        .unwrap_or_default()
}

fn read_installed_file_names(steam_directory: &Path) -> Vec<String> {
    read_installed_marker(steam_directory)
        .map(|marker| marker.files)
        .unwrap_or_default()
}

fn read_installed_marker(steam_directory: &Path) -> Option<Marker> {
    let directory = service_directory(steam_directory);
    for name in [MARKER_NAME, LEGACY_MARKER_NAME] {
        let path = directory.join(name);
        if let Ok(text) = fs::read_to_string(&path)
            && let Ok(marker) = serde_json::from_str::<Marker>(&text)
            && !marker.version.trim().is_empty()
        {
            return Some(marker);
        }
    }
    None
}

fn ensure_steam_directory(steam_directory: &Path) -> Result<(), ServiceError> {
    if is_valid_steam_directory(Some(steam_directory)) {
        Ok(())
    } else {
        Err(ServiceError::NotSteamDirectory)
    }
}

fn create_plugin_directory(steam_directory: &Path) -> Result<PathBuf, ServiceError> {
    let directory = plugin_directory(steam_directory);
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

fn write_atomically(temporary: &Path, destination: &Path, bytes: &[u8]) -> Result<(), ServiceError> {
    let result = (|| {
        fs::write(temporary, bytes)?;
        fs::rename(temporary, destination)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn file_name_of(value: &str) -> &str {
    value.rsplit(['/', '\\']).next().unwrap_or(value)
}

fn dedup_ignore_case(values: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for value in values {
        if !result.iter().any(|existing| existing.eq_ignore_ascii_case(value)) {
            result.push(value.clone());
        }
    }
    result
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// A self-cleaning temporary transaction directory under the system temp folder.
struct TempTransaction {
    root: PathBuf,
}

impl TempTransaction {
    fn new() -> Result<Self, ServiceError> {
        let mut bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut bytes);
        let unique: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let root = std::env::temp_dir().join(crate::brand::PRODUCT.name).join(unique);
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn subdir(&self, name: &str) -> Result<PathBuf, ServiceError> {
        let path = self.root.join(name);
        fs::create_dir_all(&path)?;
        Ok(path)
    }
}

impl Drop for TempTransaction {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error(
        "Cannot safely update opensteamtool.toml ({0}). Check the file and retry. The original was kept."
    )]
    InvalidConfiguration(String),
    #[error("The selected folder is not a Steam folder because steam.exe is missing.")]
    NotSteamDirectory,
    #[error("{0} is empty. Installation was cancelled.")]
    EmptyFile(String),
    #[error("{0} is not a valid Windows DLL. Installation was cancelled.")]
    InvalidDll(String),
    #[error("No Lua file is available for this app.")]
    NoLuaFiles,
    #[error("The depot data contains an invalid manifest filename: {0}")]
    InvalidManifestName(String),
    #[error("The app data contains an invalid Lua filename.")]
    InvalidLuaName,
    #[error("The app data contains the duplicate Lua filename {0}.")]
    DuplicateLuaName(String),
    #[error("The obsolete service file list contains an invalid filename.")]
    InvalidObsoleteName,
    #[error("Staging verification failed for {0}.")]
    StagingVerification(String),
    #[error("Post-copy verification failed for {0}.")]
    PostCopyVerification(String),
    #[error("Post-delete verification failed for {0}.")]
    PostDeleteVerification(String),
    #[error("A payload file could not be downloaded: {0}")]
    Download(String),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mfb::compute_git_blob_sha;

    fn fake_steam_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("steam.exe"), b"MZfake").expect("steam.exe");
        fs::create_dir_all(dir.path().join("steamapps")).expect("steamapps");
        dir
    }

    #[test]
    fn missing_manifests_are_found_by_absence_and_by_wrong_size() {
        let steam = fake_steam_dir();
        let cache = steam.path().join(DEPOTCACHE_SUBDIR);
        fs::create_dir_all(&cache).expect("depotcache");
        fs::write(cache.join("1_ok.manifest"), b"abcde").expect("write");
        fs::write(cache.join("1_short.manifest"), b"ab").expect("write");

        let expected: BTreeMap<String, u64> = [
            ("1_ok.manifest".to_owned(), 5),
            ("1_short.manifest".to_owned(), 5),
            ("1_gone.manifest".to_owned(), 5),
        ]
        .into_iter()
        .collect();

        let missing = missing_depot_manifests(steam.path(), &expected);
        assert_eq!(missing, ["1_gone.manifest", "1_short.manifest"]);
    }

    #[test]
    fn nothing_is_missing_when_the_depotcache_matches() {
        let steam = fake_steam_dir();
        let cache = steam.path().join(DEPOTCACHE_SUBDIR);
        fs::create_dir_all(&cache).expect("depotcache");
        fs::write(cache.join("1_ok.manifest"), b"abcde").expect("write");
        let expected: BTreeMap<String, u64> = [("1_ok.manifest".to_owned(), 5)].into_iter().collect();
        assert!(missing_depot_manifests(steam.path(), &expected).is_empty());
    }

    #[test]
    fn a_traversing_manifest_name_is_never_chased() {
        // These would be rejected on write, so reporting them missing would mean retrying forever.
        let steam = fake_steam_dir();
        let expected: BTreeMap<String, u64> = [("../evil.manifest".to_owned(), 5)].into_iter().collect();
        assert!(missing_depot_manifests(steam.path(), &expected).is_empty());
    }

    fn make_package(version: &str, files: &[(&str, &[u8])]) -> SteamServicePackage {
        SteamServicePackage {
            version: version.to_owned(),
            files: files
                .iter()
                .map(|(name, content)| ((*name).to_owned(), content.to_vec()))
                .collect(),
        }
    }

    fn manifest_for(version: &str, package: &SteamServicePackage) -> SteamServiceManifest {
        SteamServiceManifest {
            version: version.to_owned(),
            files: package
                .files
                .iter()
                .map(|(name, content)| RepositoryFile {
                    relative_path: format!("Files/OST/{name}"),
                    source_url: format!("https://example/{name}"),
                    sha: compute_git_blob_sha(content),
                })
                .collect(),
        }
    }

    #[test]
    fn service_migrates_old_settings_and_preserves_them_on_update_and_repair() {
        let steam = fake_steam_dir();
        let root = steam.path();
        let config = root.join(configuration::NAME);
        let old = "[lua]\npaths = ['custom']\n# user preference\n[log]\nlevel = 'warn'\n";
        fs::write(&config, old).unwrap();
        assert!(!sync_service_config(root).unwrap());
        assert_eq!(fs::read_to_string(&config).unwrap(), old);

        let package = make_package(
            "1",
            &[
                ("OpenSteamTool.dll", b"MZold"),
                ("opensteamtool.toml", b"[lua]\npaths=[]"),
            ],
        );
        let manifest = manifest_for("1", &package);
        install_service(root, &package).unwrap();
        let first = fs::read_to_string(&config).unwrap();
        assert!(first.contains("paths = ['custom']") && first.contains("# user preference"));
        let parsed = first.parse::<toml_edit::DocumentMut>().unwrap();
        for section in ["donate", "update", "cloud"] {
            assert_eq!(parsed[section]["enabled"].as_bool(), Some(false));
        }
        let customized = first.replace("'warn'", "'error'");
        fs::write(&config, &customized).unwrap();
        assert_eq!(service_status(root, &manifest).state, SteamServiceState::Current);
        let newer = make_package("2", &[("OpenSteamTool.dll", b"MZnew")]);
        install_service(root, &newer).unwrap();
        install_service(root, &newer).unwrap();
        assert_eq!(fs::read_to_string(&config).unwrap(), customized);
        fs::write(root.join("OpenSteamTool.dll"), b"MZbroken").unwrap();
        assert_eq!(
            service_status(root, &manifest_for("2", &newer)).state,
            SteamServiceState::Error
        );
        install_service(root, &newer).unwrap();
        fs::write(&config, old).unwrap();
        assert!(sync_service_config(root).unwrap());
        assert!(!sync_service_config(root).unwrap());
        assert_eq!(fs::read_to_string(&config).unwrap(), first);
        // A pre-upgrade marker can still list the TOML as managed.
        fs::write(
            root.join(MARKER_NAME),
            r#"{"Version":"2","Files":["OpenSteamTool.dll","opensteamtool.toml"]}"#,
        )
        .unwrap();
        uninstall_service(root).unwrap();
        assert_eq!(fs::read_to_string(config).unwrap(), first);
        assert!(!root.join("OpenSteamTool.dll").exists());
    }

    // v1.0.1 tracked the TOML as a release file and only configured the Lua path.
    fn legacy_service_installation() -> tempfile::TempDir {
        let steam = fake_steam_dir();
        let root = steam.path();
        fs::write(
            root.join(MARKER_NAME),
            br#"{"Version":"v1.0.1","Files":["dwmapi.dll","OpenSteamTool.dll","opensteamtool.toml","xinput1_4.dll"]}"#,
        )
        .unwrap();
        for dll in ["dwmapi.dll", "OpenSteamTool.dll", "xinput1_4.dll"] {
            fs::write(root.join(dll), b"MZprevious").unwrap();
        }
        fs::write(
            root.join(configuration::NAME),
            "[lua]\npaths = [\"config/stplug-in\"]\n",
        )
        .unwrap();
        steam
    }

    fn assert_migrated_settings(root: &Path) {
        let text = fs::read_to_string(root.join(configuration::NAME)).unwrap();
        assert!(text.starts_with("[lua]\npaths = [\"config/stplug-in\"]\n"));
        let doc = text.parse::<toml_edit::DocumentMut>().unwrap();
        for section in ["update", "donate", "cloud"] {
            assert_eq!(doc[section]["enabled"].as_bool(), Some(false));
        }
        assert!(!sync_service_config(root).unwrap());
    }

    #[test]
    fn service_migrates_v101_at_startup_without_downloading_an_update() {
        let steam = legacy_service_installation();
        let root = steam.path();
        assert!(sync_service_config(root).unwrap());
        assert_migrated_settings(root);
        assert_eq!(read_installed_version(root), "v1.0.1");
    }

    #[test]
    #[ignore = "downloads the current BetterSteamTools release into a temporary test installation"]
    fn live_service_update_reconciles_existing_configuration() {
        let steam = legacy_service_installation();
        let root = steam.path();
        let config = root.join(configuration::NAME);
        let custom =
            "# keep these preferences\n[lua]\npaths = ['custom-path']\n[remote]\nurl_template='custom'\n";
        let unmanaged =
            format!("{custom}[donate]\nenabled=true\n[update]\nenabled=true\n[cloud]\nenabled=true\n");
        let package = crate::OpenSteamTool::new().unwrap().download_package().unwrap();
        let manifest = manifest_for(&package.version, &package);
        println!(
            "{}: {:?}",
            package.version,
            package.files.keys().collect::<Vec<_>>()
        );
        assert!(
            package
                .files
                .keys()
                .any(|name| name.eq_ignore_ascii_case("OpenSteamTool.dll"))
        );
        assert!(package.files.keys().all(|name| !is_config(name)));
        validate_service_config(root).unwrap();
        install_service(root, &package).unwrap();
        assert_migrated_settings(root);
        assert!(!read_installed_file_names(root).iter().any(|name| is_config(name)));
        assert_eq!(service_status(root, &manifest).state, SteamServiceState::Current);

        fs::write(&config, &unmanaged).unwrap();
        install_service(root, &package).unwrap();
        let expected = unmanaged.replace("enabled=true", "enabled=false");
        assert_eq!(fs::read_to_string(&config).unwrap(), expected);
        assert_eq!(service_status(root, &manifest).state, SteamServiceState::Current);
        assert!(!sync_service_config(root).unwrap());
        // A subsequent change outside Drydock must be reconciled at the next startup.
        fs::write(&config, &unmanaged).unwrap();
        assert!(sync_service_config(root).unwrap());
        assert_eq!(fs::read_to_string(&config).unwrap(), expected);
        fs::remove_file(&config).unwrap();
        install_service(root, &package).unwrap();
        let doc = fs::read_to_string(&config)
            .unwrap()
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        for section in ["update", "donate", "cloud"] {
            assert_eq!(doc[section]["enabled"].as_bool(), Some(false));
        }
        assert_eq!(service_status(root, &manifest).state, SteamServiceState::Current);
    }

    #[test]
    fn failed_marker_commit_rolls_back_configuration_and_binaries_together() {
        let steam = fake_steam_dir();
        let root = steam.path();
        install_service(root, &make_package("1", &[("OpenSteamTool.dll", b"MZold")])).unwrap();
        let config = root.join(configuration::NAME);
        let original = "[update]\nenabled=true\n# user notes\n";
        fs::write(&config, original).unwrap();
        fs::create_dir(root.join(MARKER_NAME).with_extension("json.new")).unwrap();
        assert!(install_service(root, &make_package("2", &[("OpenSteamTool.dll", b"MZnew")])).is_err());
        assert_eq!(fs::read_to_string(config).unwrap(), original);
        assert_eq!(fs::read(root.join("OpenSteamTool.dll")).unwrap(), b"MZold");
        assert_eq!(read_installed_version(root), "1");
    }

    #[test]
    fn invalid_config_stops_the_update_without_changing_files_or_version() {
        let steam = fake_steam_dir();
        let root = steam.path();
        install_service(root, &make_package("1", &[("OpenSteamTool.dll", b"MZold")])).unwrap();
        let config = root.join(configuration::NAME);
        fs::write(&config, "[broken").unwrap();
        let package = make_package("2", &[("OpenSteamTool.dll", b"MZnew")]);
        assert!(install_service(root, &package).is_err());
        assert!(sync_service_config(root).is_err());
        assert_eq!(fs::read_to_string(config).unwrap(), "[broken");
        assert_eq!(fs::read(root.join("OpenSteamTool.dll")).unwrap(), b"MZold");
        assert_eq!(read_installed_version(root), "1");
    }

    #[test]
    fn install_then_status_reports_current() {
        let steam = fake_steam_dir();
        let package = make_package(
            "1.0.0",
            &[("steamclient.dll", b"MZ\x00service"), ("cfg.txt", b"data")],
        );
        let manifest = manifest_for("1.0.0", &package);

        assert_eq!(
            service_status(steam.path(), &manifest).state,
            SteamServiceState::NotInstalled
        );

        install_service(steam.path(), &package).expect("install");
        // Service payload must land directly beside steam.exe, not in config/stplug-in.
        let root = steam.path();
        assert!(root.join("steamclient.dll").is_file());
        assert!(root.join(MARKER_NAME).is_file());
        assert!(
            !root
                .join("config")
                .join("stplug-in")
                .join("steamclient.dll")
                .exists()
        );
        assert_eq!(
            service_status(steam.path(), &manifest).state,
            SteamServiceState::Current
        );
    }

    #[test]
    fn status_detects_update_and_tampering() {
        let steam = fake_steam_dir();
        let package = make_package("1.0.0", &[("steamclient.dll", b"MZ\x00v1")]);
        install_service(steam.path(), &package).expect("install");

        let newer = manifest_for(
            "2.0.0",
            &make_package("2.0.0", &[("steamclient.dll", b"MZ\x00v2")]),
        );
        assert_eq!(
            service_status(steam.path(), &newer).state,
            SteamServiceState::UpdateAvailable
        );

        // Same version, but the on-disk file no longer matches the advertised SHA.
        let tampered = manifest_for(
            "1.0.0",
            &make_package("1.0.0", &[("steamclient.dll", b"MZ\x00different")]),
        );
        assert_eq!(
            service_status(steam.path(), &tampered).state,
            SteamServiceState::Error
        );
    }

    #[test]
    fn uninstall_removes_service_files_and_marker() {
        let steam = fake_steam_dir();
        let package = make_package("1.0.0", &[("steamclient.dll", b"MZ\x00v1"), ("cfg.txt", b"data")]);
        install_service(steam.path(), &package).expect("install");
        let plugin = steam.path().to_path_buf();
        assert!(plugin.join("steamclient.dll").is_file());

        let status = uninstall_service(steam.path()).expect("uninstall");
        assert_eq!(status.state, SteamServiceState::NotInstalled);
        assert!(!plugin.join("steamclient.dll").exists());
        assert!(!plugin.join("cfg.txt").exists());
        assert!(!plugin.join(MARKER_NAME).exists());

        // Uninstalling again is a harmless no-op.
        assert_eq!(
            uninstall_service(steam.path()).expect("uninstall again").state,
            SteamServiceState::NotInstalled
        );
    }

    #[test]
    fn install_rejects_invalid_dll_and_leaves_no_trace() {
        let steam = fake_steam_dir();
        let bad = make_package("1.0.0", &[("evil.dll", b"not-mz")]);
        assert!(matches!(
            install_service(steam.path(), &bad),
            Err(ServiceError::InvalidDll(_))
        ));
        assert!(!steam.path().join("evil.dll").exists());
    }

    #[test]
    fn install_removes_obsolete_service_files() {
        let steam = fake_steam_dir();
        let plugin = steam.path().to_path_buf();
        fs::write(plugin.join("OnlineFix.dll"), b"MZold").expect("obsolete");

        install_service(
            steam.path(),
            &make_package("1.0.0", &[("steamclient.dll", b"MZ\x00new")]),
        )
        .expect("install");
        assert!(!plugin.join("OnlineFix.dll").exists());
        assert!(plugin.join("steamclient.dll").is_file());
    }

    #[test]
    fn install_migrates_legacy_plugin_location() {
        let steam = fake_steam_dir();
        // An old install wrote the service into config/stplug-in, next to a per-app Lua
        // unlock that must survive the migration to the Steam root.
        let legacy = steam.path().join("config").join("stplug-in");
        fs::create_dir_all(&legacy).expect("legacy dir");
        fs::write(legacy.join("steamclient.dll"), b"MZold").expect("old dll");
        fs::write(legacy.join("version.json"), b"{}").expect("old version");
        fs::write(legacy.join("1234.lua"), b"addappid(1234)").expect("lua");
        let old_marker = Marker {
            version: "0.9.0".to_owned(),
            installed_utc: String::new(),
            files: vec!["steamclient.dll".to_owned(), "version.json".to_owned()],
        };
        fs::write(
            legacy.join(MARKER_NAME),
            serde_json::to_vec_pretty(&old_marker).expect("marker json"),
        )
        .expect("old marker");

        install_service(
            steam.path(),
            &make_package(
                "1.0.0",
                &[("steamclient.dll", b"MZ\x00new"), ("version.json", b"{}")],
            ),
        )
        .expect("install");

        // New payload lands beside steam.exe.
        assert!(steam.path().join("steamclient.dll").is_file());
        // Legacy service files and marker are cleaned up …
        assert!(!legacy.join("steamclient.dll").exists());
        assert!(!legacy.join("version.json").exists());
        assert!(!legacy.join(MARKER_NAME).exists());
        // … but the per-app Lua unlock stays put.
        assert!(legacy.join("1234.lua").is_file());
    }

    /// Steam reads `<depot id>_<manifest gid>.manifest` straight out of this folder, so the bytes
    /// must land verbatim under exactly that name.
    #[test]
    fn installs_depot_manifests_into_depotcache() {
        let steam = fake_steam_dir();
        let mut manifests = BTreeMap::new();
        manifests.insert(
            "228990_1829726630299308803.manifest".to_owned(),
            b"raw-a".to_vec(),
        );
        manifests.insert(
            "3751261_6667172545766883229.manifest".to_owned(),
            b"raw-b".to_vec(),
        );

        assert_eq!(
            install_depot_manifests(steam.path(), &manifests).expect("install"),
            2
        );
        let cache = steam.path().join("depotcache");
        assert_eq!(
            fs::read(cache.join("228990_1829726630299308803.manifest")).expect("a"),
            b"raw-a"
        );
        assert_eq!(
            fs::read(cache.join("3751261_6667172545766883229.manifest")).expect("b"),
            b"raw-b"
        );
    }

    #[test]
    fn installing_depot_manifests_replaces_an_existing_file() {
        let steam = fake_steam_dir();
        let cache = steam.path().join("depotcache");
        fs::create_dir_all(&cache).expect("cache dir");
        fs::write(cache.join("700_1.manifest"), b"stale").expect("seed");

        let mut manifests = BTreeMap::new();
        manifests.insert("700_1.manifest".to_owned(), b"fresh".to_vec());
        assert_eq!(
            install_depot_manifests(steam.path(), &manifests).expect("install"),
            1
        );
        assert_eq!(fs::read(cache.join("700_1.manifest")).expect("read"), b"fresh");
    }

    #[test]
    fn no_manifests_is_not_an_error() {
        let steam = fake_steam_dir();
        assert_eq!(
            install_depot_manifests(steam.path(), &BTreeMap::new()).expect("install"),
            0
        );
    }

    /// The names come from remote data, so a path in one must never reach the filesystem.
    #[test]
    fn rejects_manifest_names_that_are_not_plain_file_names() {
        let steam = fake_steam_dir();
        for bad in ["../evil.manifest", "sub/700_1.manifest", "700_1.txt", ""] {
            let mut manifests = BTreeMap::new();
            manifests.insert(bad.to_owned(), b"x".to_vec());
            assert!(
                install_depot_manifests(steam.path(), &manifests).is_err(),
                "{bad} must be rejected"
            );
        }
    }

    /// The plug-in folder is the ground truth for which apps are unlocked. The library used to read
    /// this from a record in `settings.json` alone, so games whose Lua was sitting right there went
    /// missing whenever that record was lost — a settings reset, a moved data directory, or a Lua
    /// the user dropped in by hand.
    #[test]
    fn installed_app_luas_reads_the_plugin_folder() {
        let steam = fake_steam_dir();
        let plugin = steam.path().join("config").join("stplug-in");
        fs::create_dir_all(&plugin).expect("plugin dir");
        fs::write(plugin.join("2638890.lua"), b"addappid(2638890)").expect("lua a");
        fs::write(plugin.join("3751260.lua"), b"addappid(3751260)").expect("lua b");
        fs::write(plugin.join("730.LUA"), b"addappid(730)").expect("uppercase lua");

        let found = installed_app_luas(steam.path());
        assert_eq!(
            found.iter().copied().collect::<Vec<_>>(),
            vec![730, 2_638_890, 3_751_260]
        );
    }

    #[test]
    fn installed_app_luas_ignores_anything_that_is_not_an_app_id() {
        let steam = fake_steam_dir();
        let plugin = steam.path().join("config").join("stplug-in");
        fs::create_dir_all(&plugin).expect("plugin dir");
        for name in [
            "notes.txt",          // not a Lua at all
            "steamclient.lua",    // Lua, but not an App ID
            "1234_extra.lua",     // a companion file, not the app's own unlock
            "0.lua",              // App ID zero is never real
            "99999999999999.lua", // does not fit in a u32
            ".lua",               // empty stem
        ] {
            fs::write(plugin.join(name), b"x").expect("write");
        }
        fs::create_dir_all(plugin.join("4242.lua")).expect("a directory, not a file");

        assert!(installed_app_luas(steam.path()).is_empty());
    }

    #[test]
    fn installed_app_luas_is_empty_without_a_plugin_folder() {
        let steam = fake_steam_dir();
        assert!(installed_app_luas(steam.path()).is_empty());
    }

    #[test]
    fn add_and_remove_app_files_round_trip() {
        let steam = fake_steam_dir();
        let mut payload = BTreeMap::new();
        payload.insert("1234.lua".to_owned(), b"addappid(1234)".to_vec());
        payload.insert("1234_extra.lua".to_owned(), b"setManifestid".to_vec());

        assert_eq!(add_app_files(steam.path(), &payload).expect("add"), 2);
        let plugin = steam.path().join("config").join("stplug-in");
        assert!(plugin.join("1234.lua").is_file());

        let files: Vec<RepositoryFile> = payload
            .iter()
            .map(|(name, content)| RepositoryFile {
                relative_path: format!("Files/APPS/1234/{name}"),
                source_url: format!("https://example/{name}"),
                sha: compute_git_blob_sha(content),
            })
            .collect();
        assert!(has_app_lua_files(steam.path(), &files));

        let names: Vec<String> = payload.keys().cloned().collect();
        assert_eq!(remove_app_files(steam.path(), &names).expect("remove"), 2);
        assert!(!plugin.join("1234.lua").exists());
        assert!(!has_app_lua_files(steam.path(), &files));
    }

    #[test]
    fn add_app_rejects_path_traversal_names() {
        let steam = fake_steam_dir();
        let mut payload = BTreeMap::new();
        payload.insert("../escape.lua".to_owned(), b"x".to_vec());
        assert!(matches!(
            add_app_files(steam.path(), &payload),
            Err(ServiceError::InvalidLuaName)
        ));
    }

    #[test]
    fn build_app_payload_downloads_lua_only_and_rejects_duplicates() {
        let files = vec![
            RepositoryFile {
                relative_path: "Files/APPS/1/a.lua".into(),
                source_url: "u".into(),
                sha: "s".into(),
            },
            RepositoryFile {
                relative_path: "Files/APPS/1/readme.txt".into(),
                source_url: "u".into(),
                sha: "s".into(),
            },
        ];
        let payload = build_app_payload::<_, String>(&files, |file| Ok(file.file_name().as_bytes().to_vec()))
            .expect("payload");
        assert_eq!(payload.len(), 1);
        assert!(payload.contains_key("a.lua"));

        let dupes = vec![
            RepositoryFile {
                relative_path: "Files/APPS/1/x.lua".into(),
                source_url: "u".into(),
                sha: "s".into(),
            },
            RepositoryFile {
                relative_path: "Files/APPS/1/sub/x.lua".into(),
                source_url: "u".into(),
                sha: "s".into(),
            },
        ];
        assert!(matches!(
            build_app_payload::<_, String>(&dupes, |_| Ok(vec![1])),
            Err(ServiceError::DuplicateLuaName(_))
        ));
    }

    #[test]
    fn operations_require_a_valid_steam_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            install_service(dir.path(), &make_package("1.0.0", &[("a.dll", b"MZx")])),
            Err(ServiceError::NotSteamDirectory)
        ));
    }
}
