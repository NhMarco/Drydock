//! Depot worker protocol and orchestration, independent of egui rendering.
use drydock_core::{CdnClient, DownloadProgress, ProxyClient, depot, fetch_install_dir};

/// How hard a depot job may push the network and the disk, from Settings.
#[derive(Clone, Copy, Debug)]
pub(crate) struct JobLimits {
    /// Parallel CDN connections for a download.
    pub(crate) connections: usize,
    /// Aggregate download cap in bytes per second.
    pub(crate) max_bps: Option<u64>,
    /// The verify thread setting; `0` lets the engine choose for the drive.
    pub(crate) verify_threads: u32,
}
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver},
    },
    time::Instant,
};

/// A download/verify and an uninstall may run together, but never in overlapping folders.
/// A new download only learns its final folder on the worker thread.
#[derive(Clone, Default)]
pub(crate) struct InstallFolders(Arc<Mutex<Vec<PathBuf>>>);

pub(crate) struct FolderUse {
    folders: InstallFolders,
    root: PathBuf,
}

// A new install may not exist yet. Resolve its nearest existing parent so it compares
// consistently with existing folders (including Windows verbatim paths and junctions).
fn resolved_root(path: &Path) -> PathBuf {
    for parent in path.ancestors() {
        if let Ok(root) = std::fs::canonicalize(parent) {
            return root.join(path.strip_prefix(parent).unwrap());
        }
    }
    path.to_owned()
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl FolderUse {
    pub(crate) fn overlaps(&self, path: &Path) -> bool {
        overlap(&self.root, &resolved_root(path))
    }
}

impl InstallFolders {
    pub(crate) fn reserve(&self, path: &Path) -> Option<FolderUse> {
        let root = resolved_root(path);
        let mut active = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.iter().any(|p| overlap(p, &root)) {
            return None;
        }
        active.push(root.clone());
        Some(FolderUse {
            folders: self.clone(),
            root,
        })
    }
}

impl Drop for FolderUse {
    fn drop(&mut self) {
        self.folders
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|path| path != &self.root);
    }
}

/// Where a game is installed: the folder registered in the app, unless that folder is gone while
/// Steam has the game somewhere else.
pub(crate) fn installed_directory(
    settings: &drydock_core::Settings,
    manifests: &[drydock_core::SteamManifest],
    app_id: u32,
) -> Option<PathBuf> {
    let registered = settings
        .installed_games
        .get(&app_id)
        .map(|game| PathBuf::from(&game.install_dir));
    let steam = manifests
        .iter()
        .find(|manifest| manifest.app_id == app_id)
        .map(drydock_core::SteamManifest::install_dir);
    match (registered, steam) {
        (Some(registered), Some(steam)) if !registered.is_dir() && steam.is_dir() => Some(steam),
        (registered, steam) => registered.or(steam),
    }
}
/// A running (or just-finished) depot download or verify, driven by a background thread.
pub(crate) struct DownloadJob {
    pub(crate) install_root: Option<PathBuf>,
    /// For a verify: whether every file and chunk checked out, once the job has said so.
    pub(crate) verified: Option<bool>,
    pub(crate) app_id: u32,
    pub(crate) name: String,
    pub(crate) kind: DownloadKind,
    /// The build the game's fix is made for, rather than the latest.
    pub(crate) cracked: bool,
    /// The provider the user picked, `None` for the proxy's choice.
    pub(crate) source: Option<drydock_core::DepotSource>,
    pub(crate) cancel: Arc<AtomicBool>,
    /// `JOB_PREPARING` / `JOB_RUNNING` / `JOB_ABANDONED` — see those constants.
    pub(crate) state: Arc<AtomicU8>,
    pub(crate) receiver: Receiver<DownloadUpdate>,
    pub(crate) progress: Option<DownloadProgress>,
    /// What the job last said it was waiting for, and when it was spawned — the banner shows both
    /// while it is preparing, so a slow depot package looks like work rather than a hang.
    pub(crate) preparing: Option<&'static str>,
    pub(crate) started: Instant,
    /// Smoothed rates in bytes/sec with their running peaks: `speed`/`peak` are what came off the
    /// wire, `disk` is what the job moved on disk (written while downloading, read while verifying).
    /// `sample` is the last (time, network bytes, disk bytes) the estimates were taken from.
    pub(crate) speed_bps: f64,
    pub(crate) peak_bps: f64,
    pub(crate) disk_bps: f64,
    pub(crate) peak_disk_bps: f64,
    pub(crate) sample: Option<(Instant, u64, u64)>,
    pub(crate) completion_rate: CompletionRate,
    /// `Some` once the job ended: `Ok(summary)` or `Err(message)`.
    pub(crate) finished: Option<Result<String, String>>,
}

/// ETA follows completed uncompressed bytes, including already-valid chunks, independently of
/// compressed network traffic. A stage/total change starts a fresh measurement.
#[derive(Default)]
pub(crate) struct CompletionRate {
    sample: Option<(Instant, drydock_core::DownloadStage, u64, u64)>,
    pub(crate) bps: f64,
}

impl CompletionRate {
    pub(crate) fn observe(&mut self, now: Instant, progress: &DownloadProgress) {
        if let Some((then, stage, done, total)) = self.sample
            && stage == progress.stage
            && total == progress.total_bytes
            && progress.done_bytes >= done
        {
            let elapsed = now.duration_since(then).as_secs_f64();
            if elapsed < 0.5 {
                return;
            }
            let rate = progress.done_bytes.saturating_sub(done) as f64 / elapsed;
            self.bps = if self.bps == 0.0 {
                rate
            } else {
                self.bps * 0.6 + rate * 0.4
            };
        } else {
            self.bps = 0.0;
        }
        self.sample = Some((now, progress.stage, progress.done_bytes, progress.total_bytes));
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum DownloadKind {
    Download,
    Verify,
}

pub(crate) enum DownloadUpdate {
    Installed(PathBuf),
    /// A verify finished; `true` when nothing needs repair.
    Verified(bool),
    /// What the job is waiting for before the first progress tick — the "Preparing…" phase.
    Preparing(&'static str),
    Progress(DownloadProgress),
    Finished(Result<String, String>),
}

/// What a job reports when it was stopped before the engine started. A deliberate pause keeps it
/// out of the banner (see `poll_download`), so it only ever shows up after an unexpected stop.
pub(crate) const STOPPED_WHILE_PREPARING: &str = "Stopped before the download started.";

/// How far a job has got, shared between its thread and the UI.
///
/// The UI is allowed to let go of a job that is still preparing — a depot package the source builds
/// on demand can take minutes, and nobody may be locked into waiting for it. It must never let go of
/// one that is already writing files, or a resume would put a second engine on the same files. The
/// thread claims [`JOB_RUNNING`] before it touches anything and the UI claims [`JOB_ABANDONED`]
/// before it drops the job; the swap has exactly one winner, so the two can never both proceed.
pub(crate) const JOB_PREPARING: u8 = 0;
pub(crate) const JOB_RUNNING: u8 = 1;
pub(crate) const JOB_ABANDONED: u8 = 2;

/// The thread's half of the hand-off: take the job before writing anything. `false` means the UI
/// has let go of it, so this thread must stop without touching the install folder.
pub(crate) fn claim_running(state: &AtomicU8) -> bool {
    claim(state, JOB_RUNNING)
}

/// The UI's half: take the job away from its thread while it is still preparing. `false` means the
/// thread is already writing, so it has to be stopped the ordinary way (it ends between chunks).
pub(crate) fn claim_abandoned(state: &AtomicU8) -> bool {
    claim(state, JOB_ABANDONED)
}

fn claim(state: &AtomicU8, to: u8) -> bool {
    state
        .compare_exchange(JOB_PREPARING, to, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Where a depot download for `app_id` writes.
///
/// A known install always wins — the folder registered in Drydock's library, else Steam's
/// library (see [`installed_directory`]) — so an update or repair lands on the existing files rather
/// than starting a second copy elsewhere. Only a fresh install is free to choose, and then Drydock's
/// configured games folder takes precedence over Steam's `steamapps\common`. The worker reports the
/// folder it used back to the UI, which registers exactly that one.
pub(crate) fn depot_install_root(
    app_id: u32,
    installed_dir: Option<PathBuf>,
    games_directory: Option<PathBuf>,
    steam_root: Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(dir) = installed_dir {
        return Ok(dir);
    }
    let installdir = fetch_install_dir(app_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Steam did not report an install folder for this game.".to_owned())?;
    match games_directory {
        Some(games) => Ok(games.join(installdir)),
        None => {
            let root = steam_root.ok_or_else(|| {
                "No games folder is set and Steam was not found. Set either one in Settings.".to_owned()
            })?;
            Ok(root.join("steamapps").join("common").join(installdir))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_depot_job(
    app_id: u32,
    name: &str,
    kind: DownloadKind,
    cracked: bool,
    source: Option<drydock_core::DepotSource>,
    hubcap_key: Option<String>,
    steam_root: Option<PathBuf>,
    installed_dir: Option<PathBuf>,
    games_directory: Option<PathBuf>,
    limits: JobLimits,
    folders: &InstallFolders,
    cancel: &AtomicBool,
    state: &AtomicU8,
    sender: &mpsc::Sender<DownloadUpdate>,
) -> Result<String, String> {
    // Everything before the engine starts is a network request, and the depot package is built on
    // demand upstream — minutes for a big title. So each step says what it is waiting for, is
    // stoppable in itself, and the cancel flag is checked again in between: Pause/Cancel ends the
    // job right here instead of only once chunks are moving.
    let step = |what: &'static str| {
        let _ = sender.send(DownloadUpdate::Preparing(what));
    };
    let stopped = || {
        if cancel.load(Ordering::Relaxed) {
            Err(STOPPED_WHILE_PREPARING.to_owned())
        } else {
            Ok(())
        }
    };

    let proxy = ProxyClient::new().map_err(|error| error.to_string())?;
    // A package carries every depot the app has — the Windows, macOS and Linux builds of the same
    // game, each its full size. Only what Windows installs is downloaded (and verified): the rest
    // would take several times the disk space and make a verify report every file of it as missing.
    let mut foreign = if cracked {
        step("Checking which depots Windows installs…");
        drydock_core::fetch_non_windows_depots(app_id).ok()
    } else {
        None
    };
    let mut origin = source;
    let mut data = if cracked {
        // The build the fix is made for: pinned by its Lua, the manifests from the fix folder or —
        // while the game is still on that build — today's package.
        step("Fetching the fix and the cracked version's manifests…");
        let list = proxy.denuvo_fixes().map_err(|error| error.to_string())?;
        let fix = list
            .fixes
            .into_iter()
            .find_map(|(id, fix)| (id == app_id).then_some(fix))
            .ok_or_else(|| {
                "No fix is offered for this game any more, so its cracked version can't be downloaded."
                    .to_owned()
            })?;
        drydock_core::cracked_depot_data(
            &proxy,
            app_id,
            &fix,
            &list.manifests,
            &foreign.clone().unwrap_or_default(),
            cancel,
        )
        .map_err(|error| match error {
            drydock_core::CrackedBuildError::Cancelled => STOPPED_WHILE_PREPARING.to_owned(),
            other => other.to_string(),
        })?
    } else {
        step(match source {
            None => "Fetching the depot package…",
            Some(drydock_core::DepotSource::DepotBox) => "Fetching the depot package from DepotBox…",
            Some(drydock_core::DepotSource::SteamTools) => "Fetching the depot package from SteamTools…",
            Some(drydock_core::DepotSource::Ryu) => "Fetching the depot package from Ryu…",
            Some(drydock_core::DepotSource::Hubcap) => "Fetching the depot package from Hubcap Manifest…",
        });
        let hubcap = hubcap_key
            .as_deref()
            .map(drydock_core::HubcapClient::new)
            .transpose()
            .map_err(|error| error.to_string())?;
        if matches!(kind, DownloadKind::Download) {
            let selected = drydock_core::sources::install_package(
                &proxy,
                hubcap.as_ref(),
                app_id,
                source,
                drydock_core::sources::InstallTarget::Download,
                cancel,
            );
            stopped()?;
            let selected = selected?;
            origin = selected.origin;
            foreign = Some(selected.foreign);
            selected.data
        } else {
            let (package, served) = drydock_core::sources::depot_data_with_origin(
                &proxy,
                hubcap.as_ref(),
                app_id,
                source,
                cancel,
            )
            .map_err(|error| match error {
                drydock_core::DepotDownloadError::Cancelled => STOPPED_WHILE_PREPARING.to_owned(),
                other => other.to_string(),
            })?;
            origin = served;
            package
        }
    };
    stopped()?;

    let foreign = match foreign {
        Some(foreign) => Some(foreign),
        None => {
            step("Checking which depots Windows installs…");
            drydock_core::fetch_non_windows_depots(app_id).ok()
        }
    };
    if let Some(foreign) = foreign {
        data.drop_depots(&foreign);
    }
    stopped()?;

    // A depot whose key does not decrypt its manifest was set aside when the package was read. When
    // that was the game itself, there is nothing left worth downloading or verifying.
    let skipped = if data.undecryptable.is_empty() {
        String::new()
    } else {
        let depots = drydock_core::depot_list(&data.undecryptable);
        if data.has_no_content() {
            return Err(drydock_core::DepotDownloadError::WrongKey(data.undecryptable.clone()).to_string());
        }
        let plural = if data.undecryptable.len() == 1 { "" } else { "s" };
        format!(" · Skipped depot{plural} {depots}: the source's key does not fit")
    };

    // Refuse to "succeed" on a package that has no game content. Some upstream builds ship only the
    // shared redistributables (Visual C++, DirectX, …) with keys for the real content depots but no
    // manifest for them — downloading that would leave the game unplayable while claiming it
    // finished. Tell the user to retry once the source has packaged the content.
    if matches!(kind, DownloadKind::Download) && data.has_no_content() {
        return Err(format!(
            "{name} isn't fully available from the source yet: only the shared redistributables were \
             packaged (no game content depots). The upstream is likely still building the package — \
             try Download again in a few minutes."
        ));
    }

    step("Choosing the install folder…");
    let install_root = depot_install_root(app_id, installed_dir, games_directory, steam_root)?;
    stopped()?;

    // Claim the job before a single file is touched. The UI may have let go of it while it was
    // preparing — then the job is no longer this thread's and it must not write anything, because
    // the user can already have started the same download again.
    if !claim_running(state) {
        return Err(STOPPED_WHILE_PREPARING.to_owned());
    }
    let _folder = folders
        .reserve(&install_root)
        .ok_or("The game folder is being uninstalled. Wait for the uninstall to finish.")?;

    let forward = |progress: DownloadProgress| {
        let _ = sender.send(DownloadUpdate::Progress(progress));
    };
    match kind {
        DownloadKind::Download => {
            let cdn = CdnClient::new().map_err(|error| error.to_string())?;
            let outcome = depot::download::download(
                &data,
                &install_root,
                &cdn,
                cancel,
                limits.connections,
                limits.max_bps,
                forward,
            )
            .map_err(|error| error.to_string())?;
            let _ = sender.send(DownloadUpdate::Installed(outcome.install_root));
            let what = if cracked {
                format!("the cracked version of {name}")
            } else {
                format!(
                    "{name} ({})",
                    origin.map_or("Automatic, provider unknown", drydock_core::DepotSource::label)
                )
            };
            Ok(format!(
                "Downloaded {what} — {} files, {}{skipped}",
                outcome.files_written,
                human_bytes(outcome.bytes_written)
            ))
        }
        DownloadKind::Verify => {
            let threads = depot::verify_threads(limits.verify_threads, &install_root);
            let outcome = depot::verify(&data, &install_root, cancel, threads, forward)
                .map_err(|error| error.to_string())?;
            let _ = sender.send(DownloadUpdate::Verified(outcome.is_complete()));
            if outcome.is_complete() {
                Ok(format!(
                    "{name} verified — all {} chunks OK{skipped}",
                    outcome.total_chunks
                ))
            } else {
                // A fix replaces some of the cracked build's files, so those always show up here.
                let repair = if cracked {
                    "files the fix replaced count too; Repair cracked version restores the rest and re-applies the fix"
                } else {
                    "press Download to fix"
                };
                Ok(format!(
                    "{name}: {} of {} chunks and {} files need repair — {repair}{skipped}",
                    outcome.bad_chunks, outcome.total_chunks, outcome.bad_files
                ))
            }
        }
    }
}

pub(crate) fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstall_and_depot_workers_exclude_overlapping_folders_only() {
        let temp = tempfile::tempdir().unwrap();
        let game = temp.path().join("Game");
        std::fs::create_dir(&game).unwrap();
        let folders = InstallFolders::default();
        let worker = folders.clone();
        let active = worker.reserve(&game).unwrap();
        assert!(folders.reserve(&game).is_none());
        assert!(folders.reserve(temp.path()).is_none());
        assert!(folders.reserve(&game.join("new")).is_none());
        assert!(folders.reserve(&temp.path().join("Game 2")).is_some());
        drop(active);
        assert!(folders.reserve(&game).is_some());
    }

    #[test]
    fn completion_rate_counts_uncompressed_and_cached_bytes_and_resets_on_stage_change() {
        let now = Instant::now();
        let mut rate = CompletionRate::default();
        let mut tick = DownloadProgress {
            app_id: 42,
            stage: drydock_core::DownloadStage::Downloading,
            done_bytes: 0,
            total_bytes: 100_000_000,
            network_bytes: 0,
            disk_bytes: 0,
            current_file: String::new(),
        };
        rate.observe(now, &tick);
        tick.done_bytes = 10_000_000;
        tick.network_bytes = 1_000_000;
        rate.observe(now + std::time::Duration::from_secs(1), &tick);
        assert_eq!(rate.bps, 10_000_000.0);
        // The next chunk was already present: progress advances without any network bytes.
        tick.done_bytes = 20_000_000;
        rate.observe(now + std::time::Duration::from_secs(2), &tick);
        assert_eq!(rate.bps, 10_000_000.0);
        tick.stage = drydock_core::DownloadStage::Verifying;
        tick.done_bytes = 0;
        rate.observe(now + std::time::Duration::from_secs(3), &tick);
        assert_eq!(rate.bps, 0.0);
    }

    #[test]
    fn manually_registered_directory_survives_standard_folder_change() {
        let mut settings = drydock_core::Settings::default();
        settings.installed_games.insert(
            1,
            drydock_core::InstalledGame {
                name: "Game".into(),
                install_dir: "custom/game".into(),
                cracked: false,
                source: String::new(),
            },
        );
        settings.games_directory = "new/default".into();
        assert_eq!(
            installed_directory(&settings, &[], 1),
            Some(PathBuf::from("custom/game"))
        );
    }
    #[test]
    fn registered_install_wins_over_a_second_steam_copy() {
        let mut settings = drydock_core::Settings::default();
        let manifest = drydock_core::SteamManifest {
            app_id: 1,
            name: "Game".into(),
            install_dir_name: "Game".into(),
            library_path: "steam-library".into(),
            manifest_path: "appmanifest_1.acf".into(),
            state_flags: 4,
            bytes_to_download: 0,
            bytes_downloaded: 0,
            bytes_to_stage: 0,
            bytes_staged: 0,
            size_on_disk: None,
        };
        let steam_dir = manifest.install_dir();
        settings.installed_games.insert(
            1,
            drydock_core::InstalledGame {
                name: "Game".into(),
                install_dir: "custom/game".into(),
                cracked: false,
                source: String::new(),
            },
        );
        assert_eq!(
            installed_directory(&settings, std::slice::from_ref(&manifest), 1),
            Some(PathBuf::from("custom/game"))
        );
        settings.installed_games.clear();
        assert_eq!(installed_directory(&settings, &[manifest], 1), Some(steam_dir));
    }

    #[test]
    fn a_job_is_either_let_go_of_or_running_but_never_both() {
        // The UI got there first: the thread must not start writing into a folder the user may
        // already be downloading into again.
        let state = AtomicU8::new(JOB_PREPARING);
        assert!(claim_abandoned(&state));
        assert!(!claim_running(&state));
        // The thread got there first: the UI has to stop it the ordinary way instead of dropping a
        // job that owns the files.
        let state = AtomicU8::new(JOB_PREPARING);
        assert!(claim_running(&state));
        assert!(!claim_abandoned(&state));
        // And neither claim can be repeated.
        assert!(!claim_running(&state));
    }

    #[test]
    fn registered_target_needs_no_remote_resolution() {
        let target = PathBuf::from("custom/game");
        assert_eq!(
            depot_install_root(1, Some(target.clone()), None, None).unwrap(),
            target
        );
    }
}
