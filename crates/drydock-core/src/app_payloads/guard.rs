//! Inventory and reconciliation of the two independent manifest copies.
//! A directory listing alone cannot tell us which files have disappeared from *both*.
use super::{AppPayloadStore, hold, lock_app};
use crate::{depot::DepotManifest, safe_path, sources::DepotSource, steam_appinfo, steam_service};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::Path;

pub(super) const INDEX: &str = "manifest-index.json";
const MAX_FILE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Fingerprint {
    bytes: u64,
    sha256: String,
}

fn fingerprint(bytes: &[u8]) -> Fingerprint {
    Fingerprint {
        bytes: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(bytes)),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Inventory {
    app_id: u32,
    source: Option<String>,
    build: Option<u64>,
    // None means independently expected, but no verified bytes on disk yet.
    files: BTreeMap<String, Option<Fingerprint>>,
}

pub(super) fn write_inventory(
    dir: &Path,
    app_id: u32,
    files: &BTreeMap<String, Vec<u8>>,
    source: Option<DepotSource>,
    merge: Option<(&Path, &BTreeMap<String, Vec<u8>>)>,
) -> io::Result<()> {
    let mut index = Inventory {
        app_id,
        source: source.map(|s| s.key().to_owned()),
        build: None,
        files: BTreeMap::new(),
    };
    if let Some((previous, _)) = merge {
        index.files = Inventory::load(previous, app_id)?.files;
    }
    for (name, data) in files {
        if merge.is_none_or(|(_, added)| added.get(name) == Some(data)) {
            index.files.insert(name.clone(), Some(fingerprint(data)));
        } else {
            index.files.entry(name.clone()).or_default();
        }
    }
    fs::write(dir.join(INDEX), serde_json::to_vec(&index)?)
}

fn valid_name(name: &str) -> bool {
    super::is_safe_name(name) && name.to_ascii_lowercase().ends_with(".manifest")
}

fn matches_id(name: &str, data: &[u8]) -> bool {
    DepotManifest::parse(data).is_ok_and(|manifest| {
        manifest.depot_id != 0
            && manifest.manifest_gid != 0
            && name.eq_ignore_ascii_case(&format!(
                "{}_{}.manifest",
                manifest.depot_id, manifest.manifest_gid
            ))
    })
}

fn read_file(dir: &Path, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let path = dir.join(name);
    safe_path::ensure_no_links(dir, &path)?;
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    if !file.metadata()?.is_file() || file.take(limit + 1).read_to_end(&mut bytes)? as u64 > limit {
        return Err(io::Error::other("invalid manifest file or size"));
    }
    Ok(Some(bytes))
}

impl Inventory {
    fn load(dir: &Path, app_id: u32) -> io::Result<Self> {
        if let Some(bytes) = read_file(dir, INDEX, 8 * 1024 * 1024)? {
            let index: Self = serde_json::from_slice(&bytes)?;
            if index.app_id != app_id || index.files.keys().any(|name| !valid_name(name)) {
                return Err(io::Error::other("invalid manifest inventory"));
            }
            return Ok(index);
        }
        // A pre-inventory backup. Never bless a legacy file merely because it exists.
        let mut index = Self {
            app_id,
            ..Self::default()
        };
        if dir.try_exists()? {
            for entry in fs::read_dir(dir)? {
                let name = entry?.file_name().to_string_lossy().into_owned();
                if valid_name(&name) {
                    index.files.insert(name, None);
                }
            }
        }
        Ok(index)
    }

    fn persist(&self, dir: &Path) -> io::Result<()> {
        safe_path::write_atomic(&dir.join(INDEX), &serde_json::to_vec(self)?)
    }

    // Only supplement the same public build. Never silently update a pinned/older build.
    fn include(&mut self, public: &PublicBuild) -> bool {
        // A DLC can be added without changing a single existing depot. The actual
        // manifest IDs must still agree, even if the public build number advanced.
        if public.base.is_empty() {
            return false;
        }
        let mut aligned = self.files.is_empty();
        for name in self.files.keys() {
            let Some((depot, _)) = name.split_once('_') else {
                continue;
            };
            if let Some(current) = public.files.get(depot) {
                if current != name {
                    return false;
                }
                aligned |= public.base.contains(depot);
            }
        }
        if !aligned {
            return false;
        }
        self.build = Some(public.id);
        for name in public.files.values() {
            self.files.entry(name.clone()).or_default();
        }
        true
    }
}

#[derive(Debug)]
pub struct PublicBuild {
    id: u64,
    files: BTreeMap<String, String>,
    base: BTreeSet<String>,
}

fn number(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| *n > 0)
}

impl PublicBuild {
    pub fn fetch(app_id: u32) -> Result<Self, String> {
        let doc = steam_appinfo::fetch_app_info(app_id).map_err(|e| e.to_string())?;
        Self::from_info(&doc, app_id).ok_or_else(|| "Steam returned no public Windows build".into())
    }

    /// Require each public Windows base depot, without treating optional DLC as a prerequisite.
    pub fn validate_base(&self, files: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
        let missing = self
            .base
            .iter()
            .filter(|id| {
                let name = &self.files[*id];
                files.get(name).is_none_or(Vec::is_empty)
            })
            .count();
        if missing > 0 {
            return Err(format!(
                "Incomplete package for Windows build {}. {missing} of {} base game manifests missing or out of date.",
                self.id,
                self.base.len()
            ));
        }
        Ok(())
    }

    pub(crate) fn missing_count(&self, files: &BTreeMap<String, Vec<u8>>) -> usize {
        self.files
            .values()
            .filter(|name| files.get(*name).is_none_or(Vec::is_empty))
            .count()
    }

    pub(crate) fn from_info(doc: &serde_json::Value, app_id: u32) -> Option<Self> {
        let depots = &doc["data"][app_id.to_string()]["depots"];
        let id = number(&depots["branches"]["public"]["buildid"])?;
        let mut files = BTreeMap::new();
        let mut base = BTreeSet::new();
        let other_os = steam_appinfo::non_windows_depots(doc, app_id);
        for (key, entry) in depots.as_object()? {
            let Ok(depot) = key.parse::<u32>() else { continue };
            let Some(gid) = number(&entry["manifests"]["public"]["gid"]) else {
                continue;
            };
            if depot == 0 || other_os.contains(&depot) || number(&entry["depotfromapp"]).is_some() {
                continue;
            }
            // A language pack or region-specific depot is not required on every machine.
            if ["language", "lowviolence", "region"]
                .iter()
                .any(|field| entry["config"][field].as_str().is_some_and(|v| !v.is_empty()))
            {
                continue;
            }
            if number(&entry["dlcappid"]).is_none() {
                base.insert(key.clone());
            }
            files.insert(key.clone(), format!("{depot}_{gid}.manifest"));
        }
        (!base.is_empty()).then_some(Self { id, files, base })
    }
}

#[derive(Default, Debug)]
pub struct Check {
    /// Includes missing entries so a filesystem notification can wake exactly their owners.
    pub tracked: Vec<String>,
    pub restored: usize,
    pub backed_up: usize,
    pub missing: BTreeSet<String>,
    pub errors: Vec<String>,
    pub source: Option<DepotSource>,
    pub outdated: bool,
    pub empty: bool,
}

/// Missing or wrong-sized copies are always inspected. For a cache notification,
/// hash only the affected files, so unrelated large depots do not delay repairs.
#[derive(Clone, Copy)]
pub enum Verify<'a> {
    Sizes,
    Changed(&'a std::collections::HashSet<String>),
    All,
}

impl AppPayloadStore {
    /// Audit one app. The caller serialises changes to the Steam folder. No network I/O here.
    pub fn check_manifests(
        &self,
        root: &Path,
        id: u32,
        verify: Verify<'_>,
        public: Option<&PublicBuild>,
        incoming: Option<&BTreeMap<String, Vec<u8>>>,
    ) -> io::Result<Check> {
        if !crate::is_valid_steam_directory(Some(root)) {
            return Err(io::Error::other("invalid Steam directory"));
        }
        let lock = lock_app(&self.app_directory(id));
        let _hold = hold(&lock);
        let mut dir = self.readable_directory(id);
        if !dir.try_exists()? {
            dir = self.app_directory(id);
        }
        safe_path::ensure_no_links(&self.root, &dir)?;
        let cache = root.join("depotcache");
        safe_path::ensure_no_links(root, &cache)?;
        let mut index = Inventory::load(&dir, id)?;
        let before = index.clone();
        let mut result = Check {
            source: index.source.as_deref().and_then(DepotSource::from_key),
            outdated: public.is_some_and(|build| !index.include(build)),
            tracked: index.files.keys().cloned().collect(),
            empty: index.files.is_empty(),
            ..Check::default()
        };
        let mut restore = BTreeMap::new();
        for (name, expected) in &mut index.files {
            let candidate = incoming.and_then(|m| m.get(name));
            let deep = match verify {
                Verify::Sizes => false,
                Verify::Changed(names) => names.contains(&name.to_ascii_lowercase()),
                Verify::All => true,
            };
            let fast = !deep
                && candidate.is_none()
                && expected.as_ref().is_some_and(|hash| {
                    hash.bytes > 0
                        && [&dir, &cache].iter().all(|d| {
                            fs::symlink_metadata(d.join(name))
                                .is_ok_and(|m| m.is_file() && m.len() == hash.bytes)
                        })
                });
            if fast {
                continue;
            }
            let mut inspect = || -> io::Result<_> {
                let saved = read_file(&dir, name, MAX_FILE)?;
                let installed = read_file(&cache, name, MAX_FILE)?;
                let valid = |data: &[u8]| {
                    !data.is_empty()
                        && match expected.as_ref() {
                            Some(hash) => fingerprint(data) == *hash,
                            None => matches_id(name, data),
                        }
                };
                let backup = saved.as_deref().filter(|b| valid(b));
                let steam = installed.as_deref().filter(|b| valid(b));
                if expected.is_none() && backup.is_some() && steam.is_some() && backup != steam {
                    return Err(io::Error::other("legacy copies disagree, both kept"));
                }
                let replacement = candidate
                    .filter(|b| valid(b) && matches_id(name, b))
                    .map(Vec::as_slice);
                let Some(good) = steam.or(backup).or(replacement) else {
                    return Ok(None);
                };
                let hash = expected.clone().unwrap_or_else(|| fingerprint(good));
                if backup.is_none() {
                    safe_path::write_atomic(&dir.join(name), good)?;
                    result.backed_up += 1;
                }
                if steam.is_none() {
                    restore.insert(name.clone(), good.to_vec());
                }
                Ok(Some(hash))
            };
            match inspect() {
                Ok(Some(hash)) => *expected = Some(hash),
                Ok(None) => {
                    result.missing.insert(name.clone());
                }
                Err(error) => result.errors.push(format!("{name}: {error}")),
            }
        }
        if index != before || (!index.files.is_empty() && !dir.join(INDEX).try_exists()?) {
            index.persist(&dir)?;
        }
        if !restore.is_empty() {
            result.restored =
                steam_service::install_depot_manifests(root, &restore).map_err(io::Error::other)?;
        }
        Ok(result)
    }
}

/// Read only requested manifest entries. A supplemental package cannot replace any other file.
pub fn missing_from_archive(
    package: Vec<u8>,
    wanted: &BTreeSet<String>,
) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let mut zip = zip::ZipArchive::new(io::Cursor::new(package))?;
    let mut files = BTreeMap::new();
    let mut available = MAX_FILE;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let name = entry
            .name()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned();
        if !wanted.contains(&name) || !valid_name(&name) || files.contains_key(&name) {
            continue;
        }
        if entry.size() > available {
            return Err(io::Error::other("manifest package exceeds size limit"));
        }
        let mut bytes = Vec::new();
        entry.take(available + 1).read_to_end(&mut bytes)?;
        available = available
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("manifest package exceeds size limit"))?;
        if matches_id(&name, &bytes) {
            files.insert(name, bytes);
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depot::manifest::tests::build_manifest;
    use serde_json::json;
    use std::io::Write;

    const APP: u32 = 3357650;
    const BASE: &str = "3357651_12.manifest";
    const DLC: &str = "5547230_34.manifest";

    fn setup() -> (tempfile::TempDir, AppPayloadStore) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("steam.exe"), b"MZfake").unwrap();
        fs::create_dir(dir.path().join("steamapps")).unwrap();
        let store = AppPayloadStore::new(dir.path());
        (dir, store)
    }

    fn public() -> PublicBuild {
        PublicBuild::from_info(
            &json!({"data":{"3357650":{"depots":{
                "branches":{"public":{"buildid":"26641706"}},
                "3357651":{"manifests":{"public":{"gid":"12"}}},
                "5547230":{"dlcappid":"5547230","manifests":{"public":{"gid":34}}},
                "228989":{"depotfromapp":"228980","manifests":{"public":{"gid":"99"}}},
                "123":{"config":{"oslist":"linux"},"manifests":{"public":{"gid":"11"}}},
                "456":{"config":{"language":"french"},"manifests":{"public":{"gid":"11"}}}
            }}}}),
            APP,
        )
        .unwrap()
    }

    #[test]
    fn package_validation_requires_current_base_but_not_optional_content() {
        let mut build = public();
        let mut files = BTreeMap::from([
            ("228989_1.manifest".to_owned(), vec![1]),
            (DLC.to_owned(), vec![2]),
        ]);
        assert!(build.validate_base(&files).is_err());
        files.insert("3357651_11.manifest".into(), vec![3]);
        assert!(build.validate_base(&files).is_err());
        files.clear();
        files.insert(BASE.into(), vec![4]);
        build.validate_base(&files).unwrap();
        build.base.insert("99".into());
        build.files.insert("99".into(), "99_10.manifest".into());
        assert!(build.validate_base(&files).is_err());
        files.insert("99_10.manifest".into(), vec![]);
        assert!(build.validate_base(&files).is_err());
        files.insert("99_10.manifest".into(), vec![5]);
        build.validate_base(&files).unwrap();
    }

    #[test]
    #[ignore = "queries public SteamCMD.net metadata"]
    fn guard_live_windows_depot_inventory() {
        for app_id in [3357650, 3768760] {
            let build = PublicBuild::fetch(app_id).unwrap();
            assert!(!build.base.is_empty());
            assert!(!build.files.contains_key("228989"));
            println!(
                "App {app_id} build {}: {} base depots, {} additional depots",
                build.id,
                build.base.len(),
                build.files.len() - build.base.len()
            );
        }
    }

    #[test]
    fn guard_pragmata_detects_missing_dlc_even_after_restart_and_only_accepts_exact_ids() {
        let (dir, store) = setup();
        let root = dir.path();
        let base = build_manifest(3357651, 12, false, &[]);
        let dlc = build_manifest(5547230, 34, false, &[]);
        store
            .save_from(
                APP,
                Some(("3357650.lua", b"keep")),
                &BTreeMap::from([(BASE.into(), base.clone())]),
                Some(DepotSource::DepotBox),
            )
            .unwrap();
        let report = store
            .check_manifests(root, APP, Verify::All, Some(&public()), None)
            .unwrap();
        assert_eq!(report.restored, 1);
        assert_eq!(report.source, Some(DepotSource::DepotBox));
        assert_eq!(report.missing, BTreeSet::from([DLC.to_owned()]));
        let store = AppPayloadStore::new(root);
        let index = Inventory::load(&store.app_directory(APP), APP).unwrap();
        assert_eq!(index.build, Some(26641706));
        let bad = BTreeMap::from([(DLC.to_owned(), base.clone())]);
        assert_eq!(
            store
                .check_manifests(root, APP, Verify::Sizes, None, Some(&bad))
                .unwrap()
                .missing,
            report.missing
        );
        let mut archive = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, data) in [(DLC, dlc.as_slice()), (BASE, b"bad"), ("other.lua", b"no")] {
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data).unwrap();
        }
        let missing = missing_from_archive(archive.finish().unwrap().into_inner(), &report.missing).unwrap();
        assert_eq!(missing.len(), 1);
        let repaired = store
            .check_manifests(root, APP, Verify::Sizes, None, Some(&missing))
            .unwrap();
        assert_eq!((repaired.restored, repaired.backed_up), (1, 1));
        assert!(repaired.missing.is_empty());
        assert_eq!(fs::read(root.join("depotcache").join(DLC)).unwrap(), dlc);
        assert_eq!(store.stored_lua(APP).unwrap().1, b"keep");
        assert_eq!(store.load(APP).manifests[BASE], base);
        fs::remove_dir_all(root.join("depotcache")).unwrap();
        assert_eq!(
            store
                .check_manifests(root, APP, Verify::Sizes, None, None)
                .unwrap()
                .restored,
            2
        );
    }

    #[test]
    fn guard_keeps_a_known_fingerprint_when_the_same_id_has_two_encodings() {
        let (dir, store) = setup();
        let root = dir.path();
        let original = build_manifest(3357651, 12, true, &[]);
        let alternate = build_manifest(3357651, 12, false, &[]);
        assert!(matches_id(BASE, &original) && matches_id(BASE, &alternate));
        let files = BTreeMap::from([(BASE.into(), original)]);
        store.save(APP, None, &files).unwrap();
        fs::remove_file(store.app_directory(APP).join(BASE)).unwrap();
        let other = BTreeMap::from([(BASE.into(), alternate)]);
        let report = store
            .check_manifests(root, APP, Verify::All, None, Some(&other))
            .unwrap();
        assert!(report.missing.contains(BASE));
        assert!(!root.join("depotcache").join(BASE).exists());
        let report = store
            .check_manifests(root, APP, Verify::All, None, Some(&files))
            .unwrap();
        assert_eq!((report.restored, report.backed_up), (1, 1));
    }

    #[test]
    fn guard_partial_import_preserves_missing_files_and_previous_checksums() {
        let (dir, store) = setup();
        let first = BTreeMap::from([(BASE.into(), b"valid".to_vec()), (DLC.into(), b"addon".to_vec())]);
        store.save(APP, None, &first).unwrap();
        let extra = BTreeMap::from([("99_100.manifest".to_owned(), b"new".to_vec())]);
        let mut merged = extra.clone();
        merged.insert(BASE.into(), b"wrong".to_vec());
        store.save_merged(APP, None, &merged, &extra).unwrap();
        let result = store
            .check_manifests(dir.path(), APP, Verify::All, None, None)
            .unwrap();
        assert_eq!(result.missing, BTreeSet::from([BASE.into(), DLC.into()]));
        assert_eq!(result.restored, 1);
        assert!(!dir.path().join("depotcache").join(BASE).exists());
    }

    #[test]
    fn guard_protects_good_copy_in_either_direction_and_reports_double_loss() {
        let (dir, store) = setup();
        let root = dir.path();
        let saved = store.app_directory(APP).join(BASE);
        let steam = root.join("depotcache").join(BASE);
        let check = || store.check_manifests(root, APP, Verify::All, None, None).unwrap();
        store
            .save(APP, None, &BTreeMap::from([(BASE.into(), b"valid".to_vec())]))
            .unwrap();
        assert_eq!(check().restored, 1);
        fs::write(&saved, b"WRONG").unwrap();
        assert_eq!(check().backed_up, 1);
        assert_eq!(fs::read(&saved).unwrap(), b"valid");
        assert_eq!(fs::read(&steam).unwrap(), b"valid");
        fs::write(&steam, b"other").unwrap();
        assert_eq!(check().restored, 1);
        assert_eq!(fs::read(&steam).unwrap(), b"valid");
        fs::remove_file(&saved).unwrap();
        assert_eq!(check().backed_up, 1);
        fs::write(&saved, b"broken").unwrap();
        fs::remove_file(&steam).unwrap();
        assert!(check().missing.contains(BASE));
        assert!(!steam.exists());
        fs::remove_file(&saved).unwrap();
        assert!(check().missing.contains(BASE));
    }

    #[test]
    fn guard_migrates_legacy_and_interrupted_backups_without_network() {
        let (dir, store) = setup();
        let backup = store.backup_directory(APP);
        fs::create_dir_all(&backup).unwrap();
        let bytes = build_manifest(3357651, 12, false, &[]);
        fs::write(backup.join(BASE), &bytes).unwrap();
        fs::write(backup.join("3357650.lua"), b"legacy").unwrap();
        let result = store
            .check_manifests(dir.path(), APP, Verify::Sizes, None, None)
            .unwrap();
        assert_eq!(result.restored, 1);
        assert_eq!(fs::read(dir.path().join("depotcache").join(BASE)).unwrap(), bytes);
        assert_eq!(store.stored_lua(APP).unwrap().1, b"legacy");
        assert!(backup.join(INDEX).is_file());
    }

    #[test]
    fn guard_does_not_replace_a_different_build_or_trust_invalid_inventory() {
        let (dir, store) = setup();
        store
            .save(
                APP,
                None,
                &BTreeMap::from([("3357651_98.manifest".into(), b"old".to_vec())]),
            )
            .unwrap();
        let report = store
            .check_manifests(dir.path(), APP, Verify::All, Some(&public()), None)
            .unwrap();
        assert!(report.outdated && report.missing.is_empty());
        assert!(!dir.path().join("depotcache").join(BASE).exists());
        fs::write(store.app_directory(APP).join(INDEX), b"broken").unwrap();
        assert!(
            store
                .check_manifests(dir.path(), APP, Verify::All, None, None)
                .is_err()
        );
    }

    #[test]
    fn guard_rejects_bad_legacy_backup_and_keeps_steam() {
        let (dir, store) = setup();
        let backup = store.app_directory(APP);
        let steam = dir.path().join("depotcache");
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(&steam).unwrap();
        let good = build_manifest(3357651, 12, false, &[]);
        fs::write(backup.join(BASE), b"truncated").unwrap();
        fs::write(steam.join(BASE), &good).unwrap();
        let report = store
            .check_manifests(dir.path(), APP, Verify::All, None, None)
            .unwrap();
        assert_eq!(report.backed_up, 1);
        assert_eq!(fs::read(backup.join(BASE)).unwrap(), good);
        assert_eq!(fs::read(steam.join(BASE)).unwrap(), good);
    }
}
