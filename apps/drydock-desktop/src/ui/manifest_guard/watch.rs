//! The OS callback only records changes. The worker owns all filesystem writes.
use super::*;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};
use std::sync::Weak;

pub(super) type Wake = Arc<mpsc::SyncSender<()>>;

#[derive(Default)]
pub(super) struct Changes {
    pub cache: HashSet<String>,
    pub backups: HashSet<u32>,
    pub rearm: bool,
    pub rescan: bool,
}

impl Changes {
    fn record(&mut self, event: notify::Result<Event>, cache: &Path, backups: &Path) -> bool {
        let Ok(event) = event else {
            self.rearm = true;
            return true;
        };
        if event.need_rescan() {
            self.rearm = true;
            self.rescan = true;
            return true;
        }
        if event.kind.is_access() {
            return false;
        }
        let structural = matches!(
            event.kind,
            EventKind::Create(_)
                | EventKind::Remove(_)
                | EventKind::Modify(ModifyKind::Name(_))
                | EventKind::Any
        );
        for path in event.paths {
            if path == cache || path == backups {
                self.rearm |= structural;
                continue;
            }
            let manifest = path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("manifest"));
            if path.parent() == Some(cache) && manifest {
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    self.cache.insert(name.to_ascii_lowercase());
                }
            } else if let Ok(relative) = path.strip_prefix(backups)
                && (manifest || (structural && path.parent() == Some(backups)))
                && let Some(id) = relative.iter().next().and_then(|s| s.to_str())
                && let Ok(id) = id.trim_end_matches(".bak").parse()
            {
                self.backups.insert(id);
            }
            // Bound memory even if a large folder is moved into the cache in one operation.
            if self.cache.len() + self.backups.len() >= 4096 {
                self.rescan = true;
                break;
            }
        }
        self.rearm || self.rescan || !self.cache.is_empty() || !self.backups.is_empty()
    }
}

pub(super) struct Inbox {
    pub rx: Receiver<()>,
    wake: Weak<mpsc::SyncSender<()>>,
    pending: Arc<Mutex<Changes>>,
}

pub(super) fn channel() -> (Wake, Inbox) {
    let (tx, rx) = mpsc::sync_channel(1);
    let tx = Arc::new(tx);
    let inbox = Inbox {
        rx,
        wake: Arc::downgrade(&tx),
        pending: Arc::default(),
    };
    (tx, inbox)
}

impl Inbox {
    pub fn take(&self) -> Changes {
        std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub fn listen(&self, work: &Work) -> notify::Result<RecommendedWatcher> {
        let cache = work.root.join("depotcache");
        let backups = work.store.apps_directory();
        let paths = (cache.clone(), backups.to_owned());
        let wake = self.wake.clone();
        let pending = self.pending.clone();
        let mut watcher = RecommendedWatcher::new(
            move |event| {
                let mut changes = pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !changes.rescan
                    && changes.record(event, &paths.0, &paths.1)
                    && let Some(tx) = wake.upgrade()
                {
                    let _ = tx.try_send(());
                }
            },
            Config::default().with_follow_symlinks(false),
        )?;
        // Watch the parent first so replacing the entire cache cannot orphan its watch.
        watcher.watch(&work.root, RecursiveMode::NonRecursive)?;
        if let Some(parent) = backups.parent()
            && parent != work.root
            && parent.is_dir()
        {
            watcher.watch(parent, RecursiveMode::NonRecursive)?;
        }
        if cache.is_dir() {
            watcher.watch(&cache, RecursiveMode::NonRecursive)?;
        }
        if backups.is_dir() {
            watcher.watch(backups, RecursiveMode::Recursive)?;
        }
        Ok(watcher)
    }
}
