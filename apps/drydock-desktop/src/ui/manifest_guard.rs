//! Local repairs run even when egui is asleep or a provider takes minutes to respond.
use super::*;
use drydock_core::app_payloads::guard::{Check, PublicBuild, Verify, missing_from_archive};
use std::collections::BTreeMap;
use std::thread;

mod watch;

const LOCAL: Duration = Duration::from_secs(5);
const FALLBACK: Duration = Duration::from_millis(500);
// Group a burst of deletes/renames without extending the deadline on each event.
// In particular, avoid recreating files halfway through a Steam directory removal.
const EVENT_BATCH: Duration = Duration::from_millis(8);
const VERIFY: Duration = Duration::from_secs(600);
const RECHECK: Duration = Duration::from_secs(6 * 3600);

fn provider_order(
    sources: &[drydock_core::sources::ProxySource],
    original: Option<DepotSource>,
) -> Vec<DepotSource> {
    let mut providers: Vec<_> = sources
        .iter()
        .filter(|s| {
            s.retry_after_seconds.unwrap_or_default() == 0 && (s.listed != Some(false) || s.catalog_stale)
        })
        .filter_map(|s| DepotSource::from_key(&s.name))
        .filter(|s| *s != DepotSource::Hubcap)
        .collect();
    providers.sort_by_key(|s| Some(*s) != original);
    providers
}

struct Work {
    root: PathBuf,
    store: AppPayloadStore,
    writes: Arc<UnlockWrites>,
    revision: u64,
    stopped: AtomicBool,
    owners: Mutex<HashMap<String, u32>>,
    messages: mpsc::Sender<(bool, String)>,
    ctx: egui::Context,
}

impl Work {
    fn active(&self) -> bool {
        !self.stopped.load(Ordering::Acquire) && self.writes.revision() == self.revision
    }

    fn note(&self, error: bool, text: String) {
        if self.active() && self.messages.send((error, text)).is_ok() {
            self.ctx.request_repaint();
        }
    }

    fn check(
        &self,
        id: u32,
        verify: Verify<'_>,
        public: Option<&PublicBuild>,
        incoming: Option<&BTreeMap<String, Vec<u8>>>,
    ) -> Result<Check, String> {
        let _lock = self.writes.guard_write(self.revision).ok_or("Library changed")?;
        if !self.active() {
            return Err("Guard stopped".into());
        }
        let report = self
            .store
            .check_manifests(&self.root, id, verify, public, incoming)
            .map_err(|e| e.to_string())?;
        drop(_lock);
        // A shared depot only needs a single writer in response to a cache event.
        // Each backup still gets its own audit and its own notifications.
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for name in &report.tracked {
            owners.entry(name.to_ascii_lowercase()).or_insert(id);
        }
        drop(owners);
        if report.restored > 0 || report.backed_up > 0 {
            self.note(
                false,
                format!(
                    "App {id}: restored {} Steam manifest(s), repaired {} backup(s).",
                    report.restored, report.backed_up
                ),
            );
        }
        Ok(report)
    }

    fn online_check(&self, id: u32) -> Result<(), String> {
        let public = PublicBuild::fetch(id);
        if !self.active() {
            return Ok(());
        }
        let mut report = self.check(id, Verify::Sizes, public.as_ref().ok(), None)?;
        if let Some(error) = report.errors.first() {
            return Err(error.clone());
        }
        if report.outdated {
            self.note(
                true,
                format!(
                    "App {id} uses a different Steam build. Kept its existing manifests. Check for an update."
                ),
            );
            return Ok(());
        }
        if report.missing.is_empty() {
            return public.map(|_| ());
        }
        // Do not spend a user's personal Hubcap quota without an explicit request.
        if report.source == Some(DepotSource::Hubcap) {
            self.note(
                true,
                format!(
                    "App {id}: {} missing manifest(s). Refresh Hubcap manually to use your quota.",
                    report.missing.len()
                ),
            );
            return Ok(());
        }
        let proxy = ProxyClient::new().map_err(|e| e.to_string())?;
        let sources = proxy.sources(id).map_err(|e| e.to_string())?;
        for source in provider_order(&sources, report.source) {
            if !self.active() {
                return Ok(());
            }
            let Ok(bytes) = proxy.depot_package_from(id, Some(source.key()), &self.stopped) else {
                continue;
            };
            let Ok(files) = missing_from_archive(bytes, &report.missing) else {
                continue;
            };
            if files.is_empty() {
                continue;
            }
            // Never install a package wholesale: only exact IDs still missing after reacquiring the lock.
            report = self.check(id, Verify::Sizes, None, Some(&files))?;
            if let Some(error) = report.errors.first() {
                return Err(error.clone());
            }
            if report.missing.is_empty() {
                return public.map(|_| ());
            }
        }
        Err(format!(
            "{} manifest(s) still unavailable for this build",
            report.missing.len()
        ))
    }
}

struct Retry {
    due: Instant,
    failures: u32,
}

impl Retry {
    fn after(&mut self, failed: bool) -> Duration {
        let wait = if failed {
            let delay = Duration::from_secs((60_u64 << self.failures.min(6)).min(3600));
            self.failures = self.failures.saturating_add(1);
            delay
        } else {
            self.failures = 0;
            RECHECK
        };
        self.due = Instant::now() + wait;
        wait
    }
}

// One network request chain at a time. Never hold the write lock across HTTP.
fn network(work: Arc<Work>, requests: Receiver<u32>) {
    let mut jobs = BTreeMap::<u32, Retry>::new();
    let mut next = Instant::now();
    while work.active() {
        let job = jobs
            .iter()
            .min_by_key(|(_, state)| state.due)
            .map(|(&id, state)| (id, state.due.max(next)));
        let wait = job.map_or(RECHECK, |(_, due)| due.saturating_duration_since(Instant::now()));
        match requests.recv_timeout(wait) {
            Ok(id) => {
                let state = jobs.entry(id).or_insert(Retry {
                    due: Instant::now(),
                    failures: 0,
                });
                if state.failures == 0 {
                    state.due = Instant::now();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some((id, _)) = job {
                    let result = work.online_check(id);
                    let wait = jobs.get_mut(&id).unwrap().after(result.is_err());
                    if let Err(e) = result {
                        work.note(
                            true,
                            format!("App {id}: {e}. Retrying in {} min.", wait.as_secs() / 60),
                        );
                    }
                    next = Instant::now() + Duration::from_secs(2);
                }
            }
        }
    }
}

fn local(work: Arc<Work>, apps: Vec<(u32, bool)>, inbox: watch::Inbox, online: bool, interval: Duration) {
    let (tx, rx) = mpsc::channel();
    if online && apps.iter().any(|(_, eligible)| *eligible) {
        let net = work.clone();
        thread::spawn(move || network(net, rx));
    }
    let mut last_deep = None::<Instant>;
    let mut previous = HashMap::new();
    let mut watcher = inbox.listen(&work).ok();
    let mut sweep = Instant::now();
    let mut retries = HashSet::new();
    let mut changes = watch::Changes::default();
    while work.active() {
        if changes.rearm || changes.rescan {
            // Release any stale handles before repairing a removed directory on Windows.
            drop(watcher.take());
            watcher = inbox.listen(&work).ok();
        }
        let deep = changes.rescan || changes.rearm || last_deep.is_none_or(|t| t.elapsed() >= VERIFY);
        let mut affected = changes.backups.clone();
        {
            let owners = work
                .owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            affected.extend(changes.cache.iter().filter_map(|name| owners.get(name).copied()));
        }
        let all = deep || (affected.is_empty() && changes.cache.is_empty()) || Instant::now() >= sweep;
        if all {
            sweep = Instant::now() + interval;
        }
        for &(id, eligible) in &apps {
            let changed_file = affected.contains(&id);
            if !all && !changed_file {
                continue;
            }
            if !work.active() {
                return;
            }
            let verify = if deep || changes.backups.contains(&id) || retries.contains(&id) {
                Verify::All
            } else if changed_file {
                Verify::Changed(&changes.cache)
            } else {
                Verify::Sizes
            };
            let mut result = work.check(id, verify, None, None);
            // Windows can signal a deletion before the final handle is closed.
            // Retry once before reporting a failure or scheduling network access.
            if !result.as_ref().is_ok_and(|report| report.errors.is_empty()) && work.active() {
                thread::sleep(Duration::from_millis(25));
                result = work.check(id, verify, None, None);
            }
            if !result.as_ref().is_ok_and(|report| report.errors.is_empty()) {
                retries.insert(id);
            } else {
                retries.remove(&id);
            }
            let error = match &result {
                Ok(report) => report.errors.first().cloned().or_else(|| {
                    if !report.missing.is_empty() {
                        Some(format!("{} manifest(s) missing or damaged", report.missing.len()))
                    } else if report.empty && eligible {
                        Some("no manifest backup yet".into())
                    } else {
                        None
                    }
                }),
                Err(error) => Some(error.clone()),
            };
            let changed = previous.get(&id) != Some(&error);
            let can_fetch = eligible && online;
            if can_fetch && (last_deep.is_none() || (changed && error.is_some())) {
                let _ = tx.send(id);
            }
            if changed && let Some(message) = &error {
                let action = if can_fetch {
                    "Checking online."
                } else if eligible {
                    "Reconnect to check online."
                } else {
                    "Check your original files."
                };
                work.note(true, format!("App {id}: {message}. {action}"));
            }
            previous.insert(id, error);
        }
        if deep {
            last_deep = Some(Instant::now());
        }
        if !retries.is_empty() {
            sweep = sweep.min(Instant::now() + FALLBACK);
        }
        if watcher.is_none() {
            watcher = inbox.listen(&work).ok();
            sweep = sweep.min(Instant::now() + FALLBACK);
        }
        let remaining = sweep.saturating_duration_since(Instant::now());
        match inbox.rx.recv_timeout(remaining) {
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(()) => {
                thread::sleep(EVENT_BATCH);
                let _ = inbox.rx.try_recv();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        changes = inbox.take();
    }
}

pub(super) struct Guard {
    work: Arc<Work>,
    online: bool,
    wake: watch::Wake,
    messages: Receiver<(bool, String)>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.work.stopped.store(true, Ordering::Release);
    }
}

impl Guard {
    pub(super) fn wake(&self) {
        let _ = self.wake.try_send(());
    }
}

impl DrydockApp {
    pub(super) fn poll_manifest_guard(&mut self) {
        if !self.guard_enabled || self.steam.root.is_none() || self.settings.added_apps.is_empty() {
            self.manifest_guard = None;
            return;
        }
        let online = !self.offline_mode && self.login_gate == LoginGate::Open;
        let root = self.steam.root.as_ref().unwrap();
        if self
            .manifest_guard
            .as_ref()
            .is_some_and(|guard| !guard.work.active() || guard.work.root != *root || guard.online != online)
        {
            self.manifest_guard = None;
        }
        if self.manifest_guard.is_none() {
            let (sender, messages) = mpsc::channel();
            let (wake, rx) = watch::channel();
            let work = Arc::new(Work {
                root: root.clone(),
                store: self.payload_store.clone(),
                writes: self.unlock_writes.clone(),
                revision: self.unlock_writes.revision(),
                stopped: AtomicBool::new(false),
                owners: Mutex::default(),
                messages: sender,
                ctx: self.ctx.clone(),
            });
            let apps = self
                .settings
                .added_apps
                .iter()
                .map(|(&id, state)| (id, matches!(state.source, None | Some(UnlockSource::Latest))))
                .collect();
            let worker = work.clone();
            thread::spawn(move || local(worker, apps, rx, online, LOCAL));
            self.manifest_guard = Some(Guard {
                work,
                online,
                wake,
                messages,
            });
        }
        if let Some(guard) = &self.manifest_guard {
            for (error, message) in guard.messages.try_iter() {
                self.status_error = error;
                self.status = message;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Optional integration harness. Supply the original package's manifest files in
    /// <DRYDOCK_GUARD_FIXTURES>/<app id>/ and an isolated loopback provider endpoint.
    /// The worker must discover the gap itself. Do not pre-populate its inventory.
    #[test]
    #[ignore = "requires real manifest fixtures, a local test proxy and public Steam metadata"]
    fn guard_real_package_recovery() {
        use sha2::{Digest, Sha256};

        let fixtures = PathBuf::from(std::env::var_os("DRYDOCK_GUARD_FIXTURES").unwrap());
        let server = std::env::var("DRYDOCK_PROXY_BASE_URL").unwrap();
        assert!(
            server
                .strip_prefix("http://127.0.0.1:")
                .and_then(|port| port.parse::<u16>().ok())
                .is_some()
        );
        for (id, originals, expected_additions) in [(3357650, 6, 1usize), (3768760, 2, 0)] {
            let (_dir, work, notes) = work();
            let mut initial = BTreeMap::new();
            for entry in fs::read_dir(fixtures.join(id.to_string())).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                if name.ends_with(".manifest") {
                    initial.insert(name, fs::read(entry.path()).unwrap());
                }
            }
            assert_eq!(initial.len(), originals, "unexpected starting package for {id}");
            assert!(!initial.keys().any(|name| name.starts_with("5547230_")));
            work.store.save(id, None, &initial).unwrap();
            install_depot_manifests(&work.root, &initial).unwrap();
            let (wake, rx) = watch::channel();
            let background = work.clone();
            let worker = thread::spawn(move || local(background, vec![(id, true)], rx, true, LOCAL));
            let deadline = Instant::now() + Duration::from_secs(180);
            let index_path = work.store.app_directory(id).join("manifest-index.json");
            loop {
                while let Ok((error, note)) = notes.try_recv() {
                    println!("{note}");
                    assert!(!error || note.contains("Checking online."), "{note}");
                }
                let index = fs::read_to_string(&index_path).unwrap();
                if !index.contains("\"build\":null")
                    && work.store.manifest_index(id).len() >= initial.len() + expected_additions
                {
                    break;
                }
                assert!(Instant::now() < deadline, "no automatic recovery for {id}");
                thread::sleep(Duration::from_millis(100));
            }
            // Remove an actual game manifest while the monitor is live, not a shared depot.
            let prefix = if id == 3357650 { "5547230_" } else { "3768761_" };
            let (name, original) = work
                .store
                .load(id)
                .manifests
                .into_iter()
                .find(|(name, _)| name.starts_with(prefix))
                .unwrap();
            let target = work.root.join("depotcache").join(&name);
            let mut timings = Vec::new();
            for _ in 0..20 {
                // Let the previous write notifications settle. Only delete the isolated test copy.
                thread::sleep(Duration::from_millis(100));
                let start = Instant::now();
                fs::remove_file(&target).unwrap();
                loop {
                    if let Ok(bytes) = fs::read(&target) {
                        assert!(bytes == original, "incomplete live repair for {id}");
                        timings.push(start.elapsed());
                        break;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(5),
                        "missed live deletion for {id}"
                    );
                    thread::sleep(Duration::from_millis(1));
                }
            }
            timings.sort();
            println!(
                "App {id}: {name}, {} bytes, 20 repairs incl. readback: median {:?}, p95 {:?}, max {:?}",
                original.len(),
                (timings[9] + timings[10]) / 2,
                timings[18],
                timings[19]
            );
            drop(wake);
            worker.join().unwrap();
            let _lock = work.writes.guard_write(work.revision).unwrap();
            let saved = work.store.load(id).manifests;
            assert_eq!(saved.len(), initial.len() + expected_additions);
            for (name, data) in &initial {
                assert!(saved.get(name) == Some(data), "existing file changed: {name}");
            }
            let cache = work.root.join("depotcache");
            for (name, data) in &saved {
                assert!(
                    fs::read(cache.join(name)).unwrap() == *data,
                    "cache mismatch: {name}"
                );
                if !initial.contains_key(name) {
                    assert!(name.starts_with("5547230_"));
                    println!(
                        "App {id}: automatic addition {name}, {} bytes, SHA256 {:x}",
                        data.len(),
                        Sha256::digest(data)
                    );
                }
            }
            let audit = work
                .store
                .check_manifests(&work.root, id, Verify::All, None, None)
                .unwrap();
            assert!(
                audit.missing.is_empty()
                    && audit.errors.is_empty()
                    && audit.restored == 0
                    && audit.backed_up == 0
            );
            fs::remove_dir_all(&cache).unwrap();
            let offline = work
                .store
                .check_manifests(&work.root, id, Verify::All, None, None)
                .unwrap();
            assert_eq!(offline.restored, saved.len());
            assert!(offline.missing.is_empty() && offline.errors.is_empty());
            for (name, data) in &saved {
                assert!(fs::read(cache.join(name)).unwrap() == *data);
            }
            println!(
                "App {id}: {} original, {} complete, {} restored offline",
                initial.len(),
                saved.len(),
                offline.restored
            );
        }
    }

    #[test]
    fn guard_favours_original_source_and_skips_rate_limits_and_metered_keys() {
        let sources = DepotSource::ALL.map(|s| drydock_core::sources::ProxySource {
            name: s.key().into(),
            listed: None,
            updated: None,
            catalog_stale: false,
            retry_after_seconds: (s == DepotSource::SteamTools).then_some(45),
        });
        assert_eq!(
            provider_order(&sources, Some(DepotSource::Ryu)),
            [DepotSource::Ryu, DepotSource::DepotBox]
        );
        assert_eq!(
            provider_order(&sources, None),
            [DepotSource::DepotBox, DepotSource::Ryu]
        );
    }
    fn work() -> (tempfile::TempDir, Arc<Work>, Receiver<(bool, String)>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::write(root.join("steam.exe"), b"MZfake").unwrap();
        fs::create_dir(root.join("steamapps")).unwrap();
        let (messages, notes) = mpsc::channel();
        let store = AppPayloadStore::new(&root);
        store
            .save(
                42,
                None,
                &BTreeMap::from([("17_23.manifest".into(), b"copy".to_vec())]),
            )
            .unwrap();
        (
            dir,
            Arc::new(Work {
                root,
                store,
                writes: Arc::default(),
                revision: 0,
                stopped: AtomicBool::new(false),
                owners: Mutex::default(),
                messages,
                ctx: egui::Context::default(),
            }),
            notes,
        )
    }

    #[test]
    fn guard_reacts_to_file_events_without_waiting_for_a_sweep() {
        let (_dir, work, notes) = work();
        let cache = work.root.join("depotcache");
        let file = cache.join("17_23.manifest");
        let backup = work.store.app_directory(42).join("17_23.manifest");
        fs::create_dir(&cache).unwrap();
        let (wake, rx) = watch::channel();
        let worker =
            thread::spawn(move || local(work, vec![(42, false)], rx, false, Duration::from_secs(120)));
        let restored = || {
            let (error, note) = notes
                .recv_timeout(Duration::from_secs(3))
                .expect("missed filesystem event");
            assert!(!error, "{note}");
            assert_eq!(fs::read(&file).unwrap(), b"copy");
            assert_eq!(fs::read(&backup).unwrap(), b"copy");
        };
        restored();
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            fs::remove_file(&file).unwrap();
            restored();
            times.push(start.elapsed());
        }
        times.sort();
        println!("20 cache deletions, median {:?}, max {:?}", times[10], times[19]);
        fs::rename(&file, cache.join("moved")).unwrap();
        restored();
        fs::write(&file, b"FAIL").unwrap();
        restored();
        fs::write(&backup, b"FAIL").unwrap();
        restored();
        fs::remove_file(&backup).unwrap();
        restored();
        fs::remove_dir_all(&cache).unwrap();
        restored();
        fs::remove_file(&file).unwrap();
        restored();
        assert!(notes.recv_timeout(Duration::from_millis(200)).is_err());
        drop(wake);
        worker.join().unwrap();
    }

    #[test]
    fn guard_timer_restores_while_idle_without_a_ui_frame_or_network() {
        let (_dir, work, notes) = work();
        let path = work.root.join("depotcache/17_23.manifest");
        let (wake, rx) = watch::channel();
        let worker =
            thread::spawn(move || local(work, vec![(42, false)], rx, false, Duration::from_millis(40)));
        for _ in 0..3 {
            let (error, note) = notes.recv_timeout(Duration::from_secs(8)).unwrap();
            assert!(!error, "{note}");
            assert_eq!(fs::read(&path).unwrap(), b"copy");
            fs::remove_file(&path).unwrap();
        }
        drop(wake);
        worker.join().unwrap();
    }

    #[test]
    fn guard_notices_deleted_cache_before_the_periodic_sweep() {
        let (_dir, work, notes) = work();
        let cache = work.root.join("depotcache");
        fs::create_dir(&cache).unwrap();
        let (wake, rx) = watch::channel();
        let worker = thread::spawn(move || local(work, vec![(42, false)], rx, false, LOCAL));
        // Wait for the initial sweep so a successful startup repair cannot mask a broken timer.
        assert!(!notes.recv_timeout(Duration::from_secs(8)).unwrap().0);
        fs::remove_dir_all(&cache).unwrap();
        assert!(!notes.recv_timeout(Duration::from_secs(10)).unwrap().0);
        assert_eq!(fs::read(cache.join("17_23.manifest")).unwrap(), b"copy");
        drop(wake);
        worker.join().unwrap();
    }

    #[test]
    fn guard_late_fetch_cannot_restore_an_app_after_removal() {
        let (_dir, work, _notes) = work();
        let lock = work.writes.write();
        work.store.remove(42).unwrap();
        drop(lock);
        assert!(work.check(42, Verify::All, None, Some(&BTreeMap::new())).is_err());
        assert!(!work.store.app_directory(42).exists());
        assert!(!work.root.join("depotcache").exists());
    }

    #[test]
    fn guard_retry_is_bounded_and_success_resets_the_delay() {
        let mut job = Retry {
            due: Instant::now(),
            failures: 0,
        };
        for secs in [60, 120, 240, 480, 960, 1920, 3600, 3600] {
            assert_eq!(job.after(true), Duration::from_secs(secs));
        }
        assert_eq!(job.after(false), RECHECK);
        assert_eq!(job.after(true), Duration::from_secs(60));
    }

    #[test]
    fn guard_surfaces_write_failure_and_recovers_without_restart() {
        let (_dir, work, notes) = work();
        let cache = work.root.join("depotcache");
        fs::write(&cache, b"blocked").unwrap();
        let (wake, rx) = watch::channel();
        let worker = thread::spawn(move || local(work, vec![(42, false)], rx, false, LOCAL));
        assert!(notes.recv_timeout(Duration::from_secs(8)).unwrap().0);
        fs::remove_file(&cache).unwrap();
        let _ = wake.try_send(());
        assert!(!notes.recv_timeout(Duration::from_secs(8)).unwrap().0);
        assert_eq!(fs::read(cache.join("17_23.manifest")).unwrap(), b"copy");
        drop(wake);
        worker.join().unwrap();
    }
}
