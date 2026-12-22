//! Fetch + parse orchestration and the download/verify engine.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use thiserror::Error;
use zip::ZipArchive;

use super::cdn::{CdnClient, CdnError, ContentServer, ServerPool, process_chunk};
use super::crypto::{MAXIMUM_CHUNK_BYTES, read_bounded, steam_adler_hash};
use super::keys::DepotKeys;
use super::manifest::{DepotManifest, FileEntry, ManifestError};
use crate::proxy::{ProxyClient, ProxyError};

/// How many times a chunk may be fetched before the download gives up: a failed request moves on to
/// another server (and gets at least one try per server), and so does a response that does not
/// decode and check out.
const CHUNK_ATTEMPTS: usize = 4;
const MAXIMUM_MANIFEST_ENTRY_BYTES: usize = 64 * 1024 * 1024;
const MAXIMUM_KEY_ENTRY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum DepotDownloadError {
    #[error("no depot download data is available for App {0}")]
    Unavailable(u32),
    #[error(transparent)]
    Proxy(#[from] ProxyError),
    #[error("manifest archive was invalid: {0}")]
    Archive(String),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("no depot key was provided for depot {0}")]
    MissingKey(u32),
    /// Every manifest in the package belongs to a depot whose key does not decrypt it.
    #[error(
        "the source's depot key for depot {} does not fit its manifest, so it cannot be downloaded — another source may have the right one",
        depot_list(.0)
    )]
    WrongKey(Vec<u32>),
    #[error(transparent)]
    Cdn(#[from] CdnError),
    #[error("filesystem error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "not enough free space at {path}: the download needs about {} (including 256 MB headroom) but only {} is available",
        format_bytes_human(needed.saturating_add(SPACE_HEADROOM_BYTES)),
        format_bytes_human(*available)
    )]
    NotEnoughSpace {
        path: PathBuf,
        needed: u64,
        available: u64,
    },
    #[error("download was cancelled")]
    Cancelled,
    /// A source the user picked could not serve the package (Hubcap with their key, say).
    #[error("{0}")]
    Source(String),
}

/// The depot key(s) and parsed manifest(s) for one app, ready to download or verify.
#[derive(Clone, Debug, Default)]
pub struct DepotData {
    pub app_id: u32,
    pub keys: DepotKeys,
    pub manifests: Vec<DepotManifest>,
    /// The manifest blobs exactly as they arrived, keyed by the name Steam stores them under in
    /// `depotcache` (`<depot id>_<manifest gid>.manifest`).
    ///
    /// Kept verbatim rather than re-serialised from [`Self::manifests`]: Steam reads these files
    /// itself, and only the untouched bytes are guaranteed to be what it expects. Parsing decrypts
    /// file names in the parsed copy, which must never leak back into what is written to disk.
    pub raw_manifests: BTreeMap<String, Vec<u8>>,
    /// The unlock Lua the package ships, as `(file name, bytes)`, when it has one.
    ///
    /// Preferred over the separate Lua API: this copy is cut from the same package as the manifests
    /// beside it, so its `setManifestid` lines are active and pin exactly the manifest GIDs shipped
    /// here. The Lua API returns the same app's unlock built against the *current* build instead —
    /// with the pins commented out and, for at least one observed title, fewer DLC ownership lines.
    /// Installing that leaves Steam unpinned and the cached manifests unused.
    pub lua: Option<(String, Vec<u8>)>,
    /// Depots left out because the key the package has for them does not decrypt their manifest.
    ///
    /// Providers now and then ship a wrong key for one depot — often the line above's, copied down.
    /// Nothing of such a depot can be downloaded, verified or used by Steam, so it is set aside
    /// rather than failing the whole package, and the job says which depots it skipped.
    pub undecryptable: Vec<u32>,
}

/// `1, 2 and 3` for a list of depots.
#[must_use]
pub fn depot_list(depots: &[u32]) -> String {
    let names: Vec<String> = depots.iter().map(u32::to_string).collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// Decrypts the file names of each manifest with its depot's key, and sets aside the manifests
/// whose key does not decrypt them (see [`DepotData::undecryptable`]), with their raw blobs. A
/// manifest without any key keeps its encrypted names; the download reports that key as missing.
pub(crate) fn decrypt_manifests(
    manifests: Vec<DepotManifest>,
    keys: &DepotKeys,
    raw: &mut BTreeMap<String, Vec<u8>>,
) -> (Vec<DepotManifest>, Vec<u32>) {
    let mut readable = Vec::with_capacity(manifests.len());
    let mut undecryptable = Vec::new();
    for mut manifest in manifests {
        let fits = match keys.get(manifest.depot_id) {
            Some(key) => manifest.decrypt_filenames(key).is_ok(),
            None => true,
        };
        if fits {
            readable.push(manifest);
        } else {
            raw.remove(&format!(
                "{}_{}.manifest",
                manifest.depot_id, manifest.manifest_gid
            ));
            if !undecryptable.contains(&manifest.depot_id) {
                undecryptable.push(manifest.depot_id);
            }
        }
    }
    undecryptable.sort_unstable();
    (readable, undecryptable)
}

impl DepotData {
    /// Fetches the single depot **package** ZIP for an app via the proxy and parses it: every
    /// `.manifest` file becomes a [`DepotManifest`], and the depot keys are read from the bundled
    /// `.lua` (`addappid(<depot>, 1, "<hex>")`) and/or any `.key` file. Encrypted filenames are
    /// decrypted with the matching depot key.
    pub fn fetch(proxy: &ProxyClient, app_id: u32) -> Result<Self, DepotDownloadError> {
        Self::fetch_cancellable(proxy, app_id, &AtomicBool::new(false))
    }

    /// [`Self::fetch`] that can be stopped while the package is still being fetched. The upstream
    /// builds the package on demand, so this wait is measured in minutes for a big title — long
    /// enough that a user must be able to walk away from it.
    pub fn fetch_cancellable(
        proxy: &ProxyClient,
        app_id: u32,
        cancel: &AtomicBool,
    ) -> Result<Self, DepotDownloadError> {
        let package = proxy
            .depot_package_cancellable(app_id, cancel)
            .map_err(|error| match error {
                ProxyError::Cancelled => DepotDownloadError::Cancelled,
                other => DepotDownloadError::Proxy(other),
            })?;
        Self::parse_package(app_id, package)
    }

    /// The parsing half of [`Self::fetch`], split out so it can be exercised without a network.
    pub fn parse_package(app_id: u32, zip_bytes: Vec<u8>) -> Result<Self, DepotDownloadError> {
        let mut archive = ZipArchive::new(std::io::Cursor::new(zip_bytes))
            .map_err(|error| DepotDownloadError::Archive(error.to_string()))?;

        // First pass: collect keys (from `.lua`/`.key`) and the raw manifest blobs.
        let mut keys = DepotKeys::default();
        let mut raw_manifests: Vec<Vec<u8>> = Vec::new();
        let mut lua: Option<(String, Vec<u8>)> = None;
        for index in 0..archive.len() {
            let entry = archive
                .by_index(index)
                .map_err(|error| DepotDownloadError::Archive(error.to_string()))?;
            let name = entry.name().to_ascii_lowercase();
            let max_bytes = if name.ends_with(".manifest") {
                MAXIMUM_MANIFEST_ENTRY_BYTES
            } else if name.ends_with(".lua") || name.ends_with(".key") {
                MAXIMUM_KEY_ENTRY_BYTES
            } else {
                continue;
            };
            let hint = entry.size();
            if hint > max_bytes as u64 {
                return Err(DepotDownloadError::Archive(format!(
                    "archive entry '{name}' exceeds maximum size of {max_bytes} bytes"
                )));
            }
            let bytes = read_bounded(entry, max_bytes, hint).map_err(DepotDownloadError::Archive)?;
            if name.ends_with(".manifest") {
                raw_manifests.push(bytes);
            } else if name.ends_with(".lua") {
                keys.merge_from(DepotKeys::parse_lua(&String::from_utf8_lossy(&bytes)));
                // Keep the first one only: a package carries the app's unlock, and a second `.lua`
                // would be something else. The name is taken from the archive but never used as a
                // path — the caller writes it as `<app id>.lua`.
                if lua.is_none() {
                    lua = Some((format!("{app_id}.lua"), bytes));
                }
            } else if name.ends_with(".key") {
                keys.merge_from(DepotKeys::parse(&String::from_utf8_lossy(&bytes)));
            }
        }

        let mut parsed = Vec::new();
        let mut stored: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for bytes in &raw_manifests {
            let manifest = DepotManifest::parse(bytes)?;
            // Record the untouched blob under Steam depotcache naming before decrypting names.
            stored.insert(
                format!("{}_{}.manifest", manifest.depot_id, manifest.manifest_gid),
                bytes.clone(),
            );
            parsed.push(manifest);
        }
        let (manifests, undecryptable) = decrypt_manifests(parsed, &keys, &mut stored);
        if manifests.is_empty() {
            return Err(if undecryptable.is_empty() {
                DepotDownloadError::Unavailable(app_id)
            } else {
                DepotDownloadError::WrongKey(undecryptable)
            });
        }
        Ok(Self {
            app_id,
            keys,
            manifests,
            raw_manifests: stored,
            lua,
            undecryptable,
        })
    }

    /// True when the package's manifests are **all** shared-redistributable depots — i.e. no real
    /// game content was packaged. Some upstream builds ship only the Common Redistributables (Visual
    /// C++, DirectX, …) with keys for the game's content depots but no manifest for them, usually
    /// because the source is still building the package. Downloading that would leave the game
    /// unplayable, so callers should refuse to report a successful download in this case.
    ///
    /// Note: having depot **keys** without a matching manifest is normal even for complete games (the
    /// App ID itself and optional per-language/OS depots are keyed but not always packaged), so the
    /// signal here is specifically "there is not one content manifest", not "some key lacks a
    /// manifest".
    #[must_use]
    pub fn has_no_content(&self) -> bool {
        !self
            .manifests
            .iter()
            .any(|manifest| !is_shared_redistributable_depot(manifest.depot_id))
    }

    /// Drops the depots in `unwanted`, and reports how many went.
    ///
    /// A provider's package carries every depot an app has, including the macOS and Linux builds of
    /// the same game — each the game's full size. Downloading those on Windows wastes the space
    /// several times over and makes a verify report every foreign-OS file as missing.
    ///
    /// Nothing is dropped when that would leave no game content at all: the package is then laid
    /// out in a way the depot list does not describe, and downloading all of it beats nothing.
    pub fn drop_depots(&mut self, unwanted: &BTreeSet<u32>) -> usize {
        let keeps_content = self.manifests.iter().any(|manifest| {
            !unwanted.contains(&manifest.depot_id) && !is_shared_redistributable_depot(manifest.depot_id)
        });
        if !keeps_content {
            return 0;
        }
        let before = self.manifests.len();
        self.manifests
            .retain(|manifest| !unwanted.contains(&manifest.depot_id));
        self.undecryptable.retain(|depot| !unwanted.contains(depot));
        self.raw_manifests.retain(|name, _| {
            name.split('_')
                .next()
                .and_then(|depot| depot.parse::<u32>().ok())
                .is_none_or(|depot| !unwanted.contains(&depot))
        });
        before - self.manifests.len()
    }

    /// Depot IDs of the manifests actually in the package (for user-facing diagnostics).
    #[must_use]
    pub fn manifest_depots(&self) -> Vec<u32> {
        let mut depots: Vec<u32> = self.manifests.iter().map(|manifest| manifest.depot_id).collect();
        depots.sort_unstable();
        depots
    }

    /// Total on-disk size across all real files (sum of file sizes) — the download's denominator.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.manifests
            .iter()
            .flat_map(|manifest| &manifest.files)
            .filter(|file| !file.is_directory())
            .map(|file| file.size)
            .fold(0u64, u64::saturating_add)
    }
}

/// What the engine is doing, for the UI's Downloads bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadStage {
    /// Directories are being created and every file sized before a byte is fetched. On a big game
    /// that is tens of thousands of files and can run for minutes, so it is a stage of its own
    /// instead of silence.
    Allocating,
    Downloading,
    Verifying,
}

/// A progress tick emitted through the caller's callback.
#[derive(Clone, Debug)]
pub struct DownloadProgress {
    pub app_id: u32,
    pub stage: DownloadStage,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Bytes that actually came off the wire, compressed, as the CDN sent them. A chunk already
    /// valid on disk costs nothing here — which is the difference between a download speed and the
    /// rate at which the engine works through a game it mostly has already.
    pub network_bytes: u64,
    /// Bytes this job moved on disk: written for a download, read for a verify.
    pub disk_bytes: u64,
    pub current_file: String,
}

/// Result of a completed download.
#[derive(Clone, Debug)]
pub struct DownloadOutcome {
    pub app_id: u32,
    pub install_root: PathBuf,
    pub files_written: u64,
    pub bytes_written: u64,
}

/// Downloads `data` into `install_root` (usually `steamapps/common/<installdir>`). Existing, already
/// valid chunks (matching Adler-32 on disk) are skipped, so this both **resumes** and repairs. The
/// callback receives progress ticks; set `cancel` to abort between chunks.
pub fn download(
    data: &DepotData,
    install_root: &Path,
    cdn: &CdnClient,
    cancel: &AtomicBool,
    connections: usize,
    max_bps: Option<u64>,
    progress: impl FnMut(DownloadProgress),
) -> Result<DownloadOutcome, DepotDownloadError> {
    let servers = cdn.content_servers(0, data.app_id)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(DepotDownloadError::Cancelled);
    }
    download_from(
        data,
        install_root,
        cdn,
        servers,
        cancel,
        connections,
        max_bps,
        progress,
    )
}

/// [`download`] from the given content servers.
///
/// `connections` threads fetch chunks while a second set of threads, one per CPU core, decrypts,
/// decompresses and writes them. Decoding is the slow part — most chunks are LZMA, which manages
/// only a few dozen MB per second per core — so doing it on the fetching threads would leave
/// connections idle while their chunk is being unpacked.
#[allow(clippy::too_many_arguments)]
fn download_from(
    data: &DepotData,
    install_root: &Path,
    cdn: &CdnClient,
    servers: Vec<ContentServer>,
    cancel: &AtomicBool,
    connections: usize,
    max_bps: Option<u64>,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<DownloadOutcome, DepotDownloadError> {
    for manifest in &data.manifests {
        if data.keys.get(manifest.depot_id).is_none() {
            return Err(DepotDownloadError::MissingKey(manifest.depot_id));
        }
    }
    let resolved = resolved_files(data, install_root);
    let total = resolved
        .iter()
        .map(|(_, file, _)| file.size)
        .fold(0u64, u64::saturating_add);
    let app_id = data.app_id;
    let pool = ServerPool::new(servers)?;

    // What is left before the first chunk — the free-space check and indexing the manifests — still
    // takes a moment on a game of this size, so it says what it is doing and gives up when the user
    // stops the download. The files themselves are made as their chunks arrive (see
    // [`Engine::prepare_file`]), not here.
    let total_files = resolved.len();
    let mut indexed = 0usize;
    let mut ticked = Instant::now();
    let mut tick = |progress: &mut dyn FnMut(DownloadProgress), done: usize, force: bool| {
        if !force && ticked.elapsed() < Duration::from_millis(200) {
            return;
        }
        ticked = Instant::now();
        progress(DownloadProgress {
            app_id,
            stage: DownloadStage::Allocating,
            done_bytes: 0,
            total_bytes: total,
            // Nothing is on the wire yet, and nothing of ours is on the disk.
            network_bytes: 0,
            disk_bytes: 0,
            current_file: format!("Checking the file list: {done} of {total_files}"),
        });
    };
    tick(&mut progress, 0, true);

    // Refuse before writing anything if the volume plainly cannot hold the download. Sizing every
    // file up front means a full disk would otherwise fail somewhere in the middle, leaving a
    // half-written install behind and an I/O error the user has to interpret.
    let additional = additional_space(data, install_root);
    check_free_space(install_root, additional)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(DepotDownloadError::Cancelled);
    }
    let scope =
        crate::safe_path::WriteRoot::new(install_root).map_err(|error| io_err(install_root, error))?;

    // List every distinct chunk once, with each place it belongs. Folders named by the manifest are
    // created here — there are few of them, and an empty one would otherwise never be made at all.
    let mut files: Vec<FileSlot> = Vec::with_capacity(resolved.len());
    let mut chunks: Vec<ChunkTask> = Vec::new();
    let mut by_content: HashMap<(u32, [u8; 20], u32, u32), usize> = HashMap::new();
    let mut created: HashSet<PathBuf> = HashSet::new();
    for manifest in &data.manifests {
        for file in &manifest.files {
            if file.is_directory() {
                let target = joined(install_root, &file.path);
                if created.insert(target.clone()) {
                    scope
                        .create_dir_all(&target)
                        .map_err(|error| io_err(&target, error))?;
                }
            }
        }
    }
    for (depot_id, file, target) in resolved {
        indexed += 1;
        if cancel.load(Ordering::Relaxed) {
            return Err(DepotDownloadError::Cancelled);
        }
        tick(&mut progress, indexed, false);
        // An empty file has no chunks, so no fetcher will ever reach it: it is made here or not
        // at all. There are few of them, unlike the rest.
        let prepared = if file.chunks.is_empty() {
            if let Some(parent) = target.parent()
                && created.insert(parent.to_owned())
            {
                scope
                    .create_dir_all(parent)
                    .map_err(|error| io_err(parent, error))?;
            }
            let handle = open_sized(&scope, &target, file.size)?;
            Some(handle.metadata().map_or(0, |data| data.len()))
        } else {
            None
        };
        let index = files.len();
        files.push(FileSlot {
            path: target,
            relative: file.path.clone(),
            size: file.size,
            prepared: Mutex::new(prepared),
        });
        for chunk in &file.chunks {
            // Games often repeat content. Like Steam, fetch each distinct chunk once and write it
            // everywhere it belongs.
            let identity = (depot_id, chunk.sha, chunk.crc, chunk.uncompressed_len);
            match by_content.entry(identity) {
                Entry::Occupied(entry) => chunks[*entry.get()].copies.push((index, chunk.offset)),
                Entry::Vacant(entry) => {
                    entry.insert(chunks.len());
                    chunks.push(ChunkTask {
                        depot_id,
                        chunk,
                        copies: vec![(index, chunk.offset)],
                    });
                }
            }
        }
    }
    drop(by_content);
    let files_written = files.len() as u64;

    // One core is left to the rest of the app, so the window stays responsive on a small CPU.
    let decoders = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .saturating_sub(1)
        .clamp(1, MAXIMUM_DECODERS);
    let engine = Engine {
        data,
        cdn,
        pool,
        scope,
        files,
        chunks,
        cancel,
        limiter: max_bps.filter(|bps| *bps > 0).map(RateLimiter::new),
        next: AtomicUsize::new(0),
        created: Mutex::new(created),
        dirs: Mutex::new(DirCache::default()),
        retries: Mutex::new(Vec::new()),
        completed: AtomicUsize::new(0),
        done: AtomicU64::new(0),
        bytes_written: AtomicU64::new(0),
        bytes_fetched: AtomicU64::new(0),
        bytes_disk: AtomicU64::new(0),
        current_file: Mutex::new(String::new()),
        failure: Mutex::new(None),
    };

    // A bounded hand-over: when decoding falls behind, the fetchers wait instead of piling up
    // megabytes of undecoded chunks.
    let (sender, receiver) = mpsc::sync_channel::<Fetched>(decoders);
    let receiver = Mutex::new(receiver);
    std::thread::scope(|threads| {
        for _ in 0..connections.clamp(1, 64) {
            let sender = sender.clone();
            threads.spawn(|| engine.fetch_chunks(sender));
        }
        // The decoders stop once every fetcher has dropped its sender.
        drop(sender);
        for _ in 0..decoders {
            threads.spawn(|| engine.store_chunks(&receiver));
        }

        // Report aggregate progress ~5×/s until every chunk is accounted for (or cancel/error).
        loop {
            let name = lock(&engine.current_file).clone();
            progress(DownloadProgress {
                app_id,
                stage: DownloadStage::Downloading,
                done_bytes: engine.done.load(Ordering::Relaxed).min(total),
                total_bytes: total,
                network_bytes: engine.bytes_fetched.load(Ordering::Relaxed),
                disk_bytes: engine.bytes_disk.load(Ordering::Relaxed),
                current_file: name,
            });
            if engine.finished() || engine.stopped() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    let bytes_written = engine.bytes_written.load(Ordering::Relaxed);
    if let Some(error) = engine
        .failure
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
    {
        return Err(error);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DepotDownloadError::Cancelled);
    }
    progress(DownloadProgress {
        app_id,
        stage: DownloadStage::Downloading,
        done_bytes: total,
        total_bytes: total,
        network_bytes: engine.bytes_fetched.load(Ordering::Relaxed),
        disk_bytes: engine.bytes_disk.load(Ordering::Relaxed),
        current_file: String::new(),
    });
    Ok(DownloadOutcome {
        app_id,
        install_root: install_root.to_owned(),
        files_written,
        bytes_written,
    })
}

/// How many threads decode chunks at most, however many cores there are.
const MAXIMUM_DECODERS: usize = 16;
/// How long a fetcher with nothing to do waits before looking for a chunk sent back for another try.
const IDLE_WAIT: Duration = Duration::from_millis(20);

/// One target file in the download.
struct FileSlot {
    path: PathBuf,
    /// Manifest-relative path, shown as the "current file" in progress ticks.
    relative: String,
    size: u64,
    /// `None` until this file has been created and sized; then how many bytes it held *before* this
    /// download — the only part of it that can contain anything worth keeping. Zero means the file
    /// is new here, so none of it is worth checksumming.
    ///
    /// Creating and sizing happens the first time a chunk of the file is dealt with, not up front:
    /// a big game is over a hundred thousand files, and making every one of them before the first
    /// byte is fetched is minutes of watching nothing happen.
    prepared: Mutex<Option<u64>>,
}

/// One distinct chunk and every place in the install that holds a copy of it.
struct ChunkTask<'a> {
    depot_id: u32,
    chunk: &'a super::manifest::ChunkEntry,
    /// `(index into the file list, byte offset)` of each copy.
    copies: Vec<(usize, u64)>,
}

/// A fetched chunk on its way to a decoder.
struct Fetched {
    task: usize,
    /// How many earlier fetches of this chunk arrived unusable.
    attempt: usize,
    /// The server it came from, blamed if it does not check out.
    server: usize,
    /// The copies still to write; ones already intact on disk are left out.
    copies: Vec<(usize, u64)>,
    body: Vec<u8>,
}

/// A chunk to fetch again because what arrived did not check out.
struct Retry {
    task: usize,
    attempt: usize,
    copies: Vec<(usize, u64)>,
}

/// Everything the fetching and decoding threads of one download share.
struct Engine<'a> {
    data: &'a DepotData,
    cdn: &'a CdnClient,
    pool: ServerPool,
    scope: crate::safe_path::WriteRoot,
    files: Vec<FileSlot>,
    chunks: Vec<ChunkTask<'a>>,
    cancel: &'a AtomicBool,
    limiter: Option<RateLimiter>,
    /// The next chunk no fetcher has taken yet.
    next: AtomicUsize,
    /// Folders made so far. Thousands of files share a handful of folders, and creating one also
    /// checks the path for links, so it is done once per folder rather than once per file.
    created: Mutex<HashSet<PathBuf>>,
    /// Open handles to those folders, shared by every thread — see [`DirCache`].
    dirs: Mutex<DirCache>,
    retries: Mutex<Vec<Retry>>,
    /// Chunks fully written (or found intact).
    completed: AtomicUsize,
    done: AtomicU64,
    bytes_written: AtomicU64,
    /// Compressed bytes taken off the wire, including a body that turned out garbled and had to be
    /// fetched again — the line carried it either way.
    bytes_fetched: AtomicU64,
    /// Bytes moved on disk: written chunks plus the ones read back to check whether they are
    /// already in place. On a resume that check is the only thing happening for minutes, so leaving
    /// it out of the reading is what makes a working download look idle.
    bytes_disk: AtomicU64,
    current_file: Mutex<String>,
    /// The first error; it stops every thread.
    failure: Mutex<Option<DepotDownloadError>>,
}

impl Engine<'_> {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || lock(&self.failure).is_some()
    }

    fn finished(&self) -> bool {
        self.completed.load(Ordering::Relaxed) >= self.chunks.len()
    }

    fn fail(&self, error: DepotDownloadError) {
        lock(&self.failure).get_or_insert(error);
    }

    /// A fetching thread: takes chunks, fetches them and hands them to the decoders, until every
    /// chunk is written or the download stops. It keeps waiting once all chunks are handed out,
    /// because a decoder may still send one back for another try.
    fn fetch_chunks(&self, sender: mpsc::SyncSender<Fetched>) {
        let mut handles = FileHandles::default();
        let mut scratch = Vec::new();
        while !self.stopped() && !self.finished() {
            let retry = lock(&self.retries).pop();
            let (index, attempt, copies) = match retry {
                Some(retry) => (retry.task, retry.attempt, retry.copies),
                None => {
                    let index = if self.next.load(Ordering::Relaxed) < self.chunks.len() {
                        self.next.fetch_add(1, Ordering::Relaxed)
                    } else {
                        usize::MAX
                    };
                    if index >= self.chunks.len() {
                        std::thread::sleep(IDLE_WAIT);
                        continue;
                    }
                    match self.copies_to_write(index, &mut handles, &mut scratch) {
                        Ok(copies) => (index, 0, copies),
                        Err(error) => {
                            self.fail(error);
                            break;
                        }
                    }
                }
            };
            if copies.is_empty() {
                self.completed.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let task = &self.chunks[index];
            *lock(&self.current_file) = self.files[copies[0].0].relative.clone();
            if let Some(limiter) = &self.limiter
                && !limiter.take(u64::from(task.chunk.compressed_len.max(1)), || self.stopped())
            {
                break;
            }
            let (server, body) = match self.fetch(task) {
                Ok(fetched) => fetched,
                // A pause is not a failure: it needs no error recorded, the download simply ends.
                Err(DepotDownloadError::Cancelled) => break,
                Err(error) => {
                    self.fail(error);
                    break;
                }
            };
            let fetched = Fetched {
                task: index,
                attempt,
                server,
                copies,
                body,
            };
            if sender.send(fetched).is_err() {
                break;
            }
        }
    }

    /// Makes one file real: its folder is created, the file itself is created and sized, and
    /// whether it already existed is remembered. Runs once per file, the first time a chunk of it is
    /// dealt with — doing this for every file of a game up front is minutes in which the download
    /// looks like it never starts.
    fn prepare_file(&self, index: usize) -> Result<u64, DepotDownloadError> {
        let slot = &self.files[index];
        let mut prepared = lock(&slot.prepared);
        if let Some(had_bytes) = *prepared {
            return Ok(had_bytes);
        }
        // How much the file held before this download decides how much of it is worth checking:
        // what a download just created holds nothing but zeroes, so checksumming it before fetching
        // would read the whole install back for nothing. The length comes from the handle that is
        // opened here anyway, so no extra call is made for it, now or per chunk later.
        let file = self.open_file(index, true)?;
        let had_bytes = file
            .metadata()
            .map_err(|source| io_err(&slot.path, source))?
            .len();
        file.set_len(slot.size)
            .map_err(|source| io_err(&slot.path, source))?;
        *prepared = Some(had_bytes);
        Ok(had_bytes)
    }

    /// Opens one of the download's files through its folder's handle, creating the folder (once) and
    /// the file itself when asked.
    fn open_file(&self, index: usize, create: bool) -> Result<File, DepotDownloadError> {
        let slot = &self.files[index];
        let parent = slot.path.parent().unwrap_or(&slot.path);
        let name = slot
            .path
            .file_name()
            .map(Path::new)
            .ok_or_else(|| io_err(&slot.path, std::io::ErrorKind::InvalidInput.into()))?;
        self.dir(parent)?
            .open(name, create)
            .map_err(|source| io_err(&slot.path, source))
    }

    /// The open handle for a folder, opening (and creating) it the first time it is asked for.
    fn dir(&self, parent: &Path) -> Result<Arc<crate::safe_path::WriteDir>, DepotDownloadError> {
        {
            let mut cache = lock(&self.dirs);
            cache.used += 1;
            let used = cache.used;
            if let Some(entry) = cache.open.get_mut(parent) {
                entry.0 = used;
                return Ok(Arc::clone(&entry.1));
            }
        }
        if lock(&self.created).insert(parent.to_owned()) {
            self.scope
                .create_dir_all(parent)
                .map_err(|error| io_err(parent, error))?;
        }
        // Opened outside the lock: two threads reaching a new folder together simply open it twice
        // and one handle is dropped, which is cheaper than making every other thread wait.
        let handle = Arc::new(
            self.scope
                .open_dir(parent)
                .map_err(|error| io_err(parent, error))?,
        );
        let mut cache = lock(&self.dirs);
        cache.used += 1;
        let used = cache.used;
        if cache.open.len() >= DirCache::LIMIT
            && let Some(coldest) = cache
                .open
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(path, _)| path.clone())
        {
            cache.open.remove(&coldest);
        }
        cache.open.insert(parent.to_owned(), (used, Arc::clone(&handle)));
        Ok(handle)
    }

    /// The copies of chunk `index` that still need writing. In a file that existed before this
    /// download, a copy whose bytes already check out is skipped (resume and repair) and counts as
    /// done right away.
    fn copies_to_write(
        &self,
        index: usize,
        handles: &mut FileHandles,
        scratch: &mut Vec<u8>,
    ) -> Result<Vec<(usize, u64)>, DepotDownloadError> {
        let task = &self.chunks[index];
        let chunk = task.chunk;
        let mut needed = Vec::with_capacity(task.copies.len());
        for &(file, offset) in &task.copies {
            let had_bytes = self.prepare_file(file)?;
            let slot = &self.files[file];
            // Only a copy that was fully inside the old file can hold anything worth keeping.
            if let Some(end) = offset.checked_add(u64::from(chunk.uncompressed_len))
                && had_bytes >= end
            {
                let handle = handles.get(self, file)?;
                let intact = chunk_on_disk_ok(
                    handle,
                    had_bytes,
                    offset,
                    chunk.uncompressed_len,
                    chunk.crc,
                    &slot.path,
                    scratch,
                )
                .unwrap_or(false);
                // The check reads the copy off the disk whether or not it turns out to be good.
                self.bytes_disk
                    .fetch_add(u64::from(chunk.uncompressed_len), Ordering::Relaxed);
                if intact {
                    self.done
                        .fetch_add(u64::from(chunk.uncompressed_len), Ordering::Relaxed);
                    continue;
                }
            }
            needed.push((file, offset));
        }
        Ok(needed)
    }

    /// Fetches a chunk's encrypted bytes, moving on to another server whenever one fails.
    fn fetch(&self, task: &ChunkTask) -> Result<(usize, Vec<u8>), DepotDownloadError> {
        // Servers that failed this chunk, passed over until every other one had its turn, and those
        // that do not have it at all, never asked again.
        let mut avoid: Vec<usize> = Vec::new();
        let mut missing: Vec<usize> = Vec::new();
        let mut last = None;
        for _ in 0..CHUNK_ATTEMPTS.max(self.pool.len()) {
            // Between attempts as well: a chunk no server wants to serve must not keep a pause
            // waiting for every server in the pool to time out in turn.
            if self.stopped() {
                return Err(DepotDownloadError::Cancelled);
            }
            let server = self.pool.pick(&avoid);
            let started = Instant::now();
            match self
                .cdn
                .fetch_chunk_until(self.pool.server(server), task.depot_id, task.chunk, || {
                    self.stopped()
                }) {
                Ok(body) => {
                    self.pool.record(server, body.len(), started.elapsed());
                    self.bytes_fetched.fetch_add(body.len() as u64, Ordering::Relaxed);
                    return Ok((server, body));
                }
                // A stopped transfer says nothing about the server, so it keeps its score.
                Err(CdnError::Cancelled) => return Err(DepotDownloadError::Cancelled),
                Err(error) => {
                    self.pool.record_failure(server);
                    avoid.push(server);
                    if matches!(error, CdnError::Status(404)) {
                        missing.push(server);
                    }
                    last = Some(error);
                    if missing.len() >= self.pool.len() {
                        break;
                    }
                    if avoid.len() >= self.pool.len() {
                        avoid.clone_from(&missing);
                    }
                }
            }
        }
        Err(DepotDownloadError::Cdn(last.unwrap_or(CdnError::NoServers)))
    }

    /// A decoding thread: decrypts, decompresses and checks fetched chunks and writes every copy,
    /// until the fetchers are gone. After a failure or cancel it only empties the queue, so no
    /// fetcher is left waiting on a full one.
    fn store_chunks(&self, receiver: &Mutex<mpsc::Receiver<Fetched>>) {
        let mut handles = FileHandles::default();
        loop {
            let fetched = lock(receiver).recv();
            let Ok(fetched) = fetched else {
                break;
            };
            if self.stopped() {
                continue;
            }
            let task = &self.chunks[fetched.task];
            let Some(key) = self.data.keys.get(task.depot_id) else {
                // Unreachable given the up-front key check, but a silent skip would leave the
                // download short of finishing with nothing to show for it.
                self.fail(DepotDownloadError::MissingKey(task.depot_id));
                continue;
            };
            match process_chunk(&fetched.body, task.chunk, key) {
                Ok(raw) => {
                    for &(file, offset) in &fetched.copies {
                        let slot = &self.files[file];
                        let written = handles
                            .get(self, file)
                            .and_then(|handle| write_at(handle, offset, &raw, &slot.path));
                        if let Err(error) = written {
                            self.fail(error);
                            break;
                        }
                        self.done.fetch_add(raw.len() as u64, Ordering::Relaxed);
                        self.bytes_written.fetch_add(raw.len() as u64, Ordering::Relaxed);
                        self.bytes_disk.fetch_add(raw.len() as u64, Ordering::Relaxed);
                    }
                    self.completed.fetch_add(1, Ordering::Relaxed);
                }
                Err(error) => {
                    // A cut-off or corrupted response: another server gets to try.
                    self.pool.record_failure(fetched.server);
                    if fetched.attempt + 1 >= CHUNK_ATTEMPTS {
                        self.fail(error.into());
                    } else {
                        lock(&self.retries).push(Retry {
                            task: fetched.task,
                            attempt: fetched.attempt + 1,
                            copies: fetched.copies,
                        });
                    }
                }
            }
        }
    }
}

/// Open folder handles shared by every thread of one download.
///
/// Opening a file through the write sandbox resolves — and link-checks — every component of its
/// path. Measured on a game whose files sit eight folders deep, that is 731 µs per open against
/// 74 µs when the folder is already open, and a download of a hundred thousand small files does
/// nothing else. So each folder is opened once and its handle is kept.
#[derive(Default)]
struct DirCache {
    open: HashMap<PathBuf, (u64, Arc<crate::safe_path::WriteDir>)>,
    used: u64,
}

impl DirCache {
    /// Folders kept open at once. A game has far fewer folders than files, and a handle costs
    /// little, but an install with tens of thousands of them should not hold them all.
    const LIMIT: usize = 1024;
}

/// A thread's open handles to the files it touches, reused across its chunks. Each is kept with the
/// tick it was last used at, so the cache can drop only its coldest entry.
#[derive(Default)]
struct FileHandles(HashMap<usize, (u64, File)>, u64);

impl FileHandles {
    /// At most this many stay open per thread.
    const LIMIT: usize = 64;

    fn get(&mut self, engine: &Engine, index: usize) -> Result<&mut File, DepotDownloadError> {
        // Over the limit, drop the handle that has gone unused the longest — throwing all of them
        // away instead meant reopening every file again right after, which on a game of many small
        // files is an open (and an antivirus scan) for practically every chunk.
        if self.0.len() >= Self::LIMIT
            && !self.0.contains_key(&index)
            && let Some(&oldest) = self
                .0
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(key, _)| key)
        {
            self.0.remove(&oldest);
        }
        self.1 += 1;
        let used = self.1;
        match self.0.entry(index) {
            Entry::Occupied(entry) => {
                let slot = entry.into_mut();
                slot.0 = used;
                Ok(&mut slot.1)
            }
            Entry::Vacant(entry) => Ok(&mut entry.insert((used, engine.open_file(index, false)?)).1),
        }
    }
}

/// Resolves non-directory files across `data.manifests`, deduplicating overlapping target paths
/// with last-depot-wins semantics (matching Steam's overlay order) so two manifests never write or
/// verify the same path concurrently.
pub(crate) fn resolved_files<'a>(
    data: &'a DepotData,
    install_root: &Path,
) -> Vec<(u32, &'a FileEntry, PathBuf)> {
    let mut entries: Vec<(u32, &'a FileEntry, PathBuf)> = Vec::new();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    for manifest in &data.manifests {
        for file in &manifest.files {
            if file.is_directory() {
                continue;
            }
            let target = joined(install_root, &file.path);
            #[cfg(windows)]
            let key = PathBuf::from(target.to_string_lossy().to_lowercase());
            #[cfg(not(windows))]
            let key = target.clone();
            match by_path.entry(key) {
                Entry::Occupied(existing) => {
                    entries[*existing.get()] = (manifest.depot_id, file, target);
                }
                Entry::Vacant(slot) => {
                    slot.insert(entries.len());
                    entries.push((manifest.depot_id, file, target));
                }
            }
        }
    }
    entries
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many more bytes the download needs on disk: each file's size beyond what is already there, so
/// resuming or repairing an install does not ask for room for the whole game again.
///
/// A path two depots both carry takes the room of the larger one, not of both: they write the same
/// file, one after the other.
pub(crate) fn additional_space(data: &DepotData, install_root: &Path) -> u64 {
    let mut wanted: HashMap<PathBuf, u64> = HashMap::new();
    for file in data
        .manifests
        .iter()
        .flat_map(|manifest| &manifest.files)
        .filter(|file| !file.is_directory())
    {
        let target = joined(install_root, &file.path);
        let size = wanted.entry(target).or_default();
        *size = (*size).max(file.size);
    }
    wanted
        .into_iter()
        .map(|(target, size)| size.saturating_sub(std::fs::metadata(target).map_or(0, |meta| meta.len())))
        .fold(0_u64, u64::saturating_add)
}

/// Leave a little headroom so the volume is not driven to exactly zero.
const SPACE_HEADROOM_BYTES: u64 = 256 * 1024 * 1024;

fn format_bytes_human(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes >= 1_000_000 {
        format!("{:.0} MB", bytes as f64 / 1_000_000.0)
    } else {
        format!("{:.0} KB", (bytes as f64 / 1_000.0).max(1.0))
    }
}

/// Fails early when the target volume clearly cannot hold `needed` bytes.
///
/// Best-effort: if free space cannot be determined (an unusual filesystem, a platform without the
/// syscall) the download proceeds as before rather than blocking on a number we do not have.
fn check_free_space(install_root: &Path, needed: u64) -> Result<(), DepotDownloadError> {
    let Some(available) = available_space(install_root) else {
        return Ok(());
    };
    if available < needed.saturating_add(SPACE_HEADROOM_BYTES) {
        return Err(DepotDownloadError::NotEnoughSpace {
            path: install_root.to_path_buf(),
            needed,
            available,
        });
    }
    Ok(())
}

#[cfg(windows)]
fn available_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    // `GetDiskFreeSpaceExW` wants a directory that exists; walk up until we find one, since the
    // install root itself may not have been created yet.
    let absolute = std::path::absolute(path).ok()?;
    let existing = absolute.ancestors().find(|candidate| candidate.is_dir())?;
    let mut wide: Vec<u16> = existing.as_os_str().encode_wide().collect();
    wide.push(0);

    let mut available: u64 = 0;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call, and `available` is a
    // valid aligned output pointer.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

#[cfg(not(windows))]
fn available_space(_path: &Path) -> Option<u64> {
    // No portable std API for this; the Windows build is the one that ships to users.
    None
}

/// A shared token-bucket that caps the *aggregate* download rate across all workers at `max_bps`
/// bytes/second (a ~1-second burst allowance). Each worker calls [`RateLimiter::take`] for the bytes
/// it is about to fetch, which blocks until that much budget is available.
struct RateLimiter {
    max_bps: f64,
    /// `(last refill instant, available budget in bytes)`.
    state: Mutex<(Instant, f64)>,
}

impl RateLimiter {
    fn new(max_bps: u64) -> Self {
        Self {
            max_bps: max_bps.max(1) as f64,
            state: Mutex::new((Instant::now(), 0.0)),
        }
    }

    fn take(&self, bytes: u64, should_stop: impl Fn() -> bool) -> bool {
        let mut remaining = bytes as f64;
        while remaining > 0.0 {
            if should_stop() {
                return false;
            }
            let wait = {
                let mut state = lock(&self.state);
                let now = Instant::now();
                let elapsed = now.duration_since(state.0).as_secs_f64();
                let tokens = (state.1 + elapsed * self.max_bps).min(self.max_bps);
                state.0 = now;
                let consumed = tokens.min(remaining);
                remaining -= consumed;
                state.1 = tokens - consumed;
                remaining / self.max_bps
            };
            std::thread::sleep(Duration::from_secs_f64(wait.min(0.5)));
        }
        true
    }
}

/// Reads `len` bytes at `offset` and returns whether their Adler-32 matches `expected_crc`.
/// Whether the bytes already at `offset` are the chunk the manifest expects.
///
/// `had_bytes` is the file's length *before* this download touched it, taken once when the file was
/// prepared: asking the filesystem again for every chunk is a system call per chunk, and on a game
/// made of a hundred thousand small files that is most of the work.
fn chunk_on_disk_ok(
    file: &mut std::fs::File,
    had_bytes: u64,
    offset: u64,
    len: u32,
    expected_crc: u32,
    path: &Path,
    buffer: &mut Vec<u8>,
) -> Result<bool, DepotDownloadError> {
    if len > MAXIMUM_CHUNK_BYTES {
        return Ok(false);
    }
    let Some(end) = offset.checked_add(u64::from(len)) else {
        return Ok(false);
    };
    if had_bytes < end {
        return Ok(false);
    }
    buffer.resize(len as usize, 0);
    if read_at(file, offset, buffer, path).is_err() {
        return Ok(false);
    }
    Ok(steam_adler_hash(buffer) == expected_crc)
}

/// Reads at an absolute offset without moving the file cursor first — one system call instead of a
/// seek and a read, and safe to use on a handle several threads share.
fn read_at(
    file: &mut std::fs::File,
    offset: u64,
    buffer: &mut [u8],
    path: &Path,
) -> Result<(), DepotDownloadError> {
    let mut done = 0;
    while done < buffer.len() {
        let read_offset = offset.checked_add(done as u64).ok_or_else(|| {
            io_err(
                path,
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "read offset overflow"),
            )
        })?;
        let read =
            positioned_read(file, read_offset, &mut buffer[done..]).map_err(|source| io_err(path, source))?;
        if read == 0 {
            return Err(io_err(
                path,
                std::io::Error::from(std::io::ErrorKind::UnexpectedEof),
            ));
        }
        done += read;
    }
    Ok(())
}

#[cfg(windows)]
fn positioned_read(file: &std::fs::File, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
}

#[cfg(not(windows))]
fn positioned_read(file: &std::fs::File, offset: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, offset)
}

fn write_at(
    file: &mut std::fs::File,
    offset: u64,
    bytes: &[u8],
    path: &Path,
) -> Result<(), DepotDownloadError> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|source| io_err(path, source))?;
    file.write_all(bytes).map_err(|source| io_err(path, source))
}

/// Opens (creating if needed) `path`, whose folder must exist, and ensures it is exactly `size` bytes
/// long.
fn open_sized(
    scope: &crate::safe_path::WriteRoot,
    path: &Path,
    size: u64,
) -> Result<std::fs::File, DepotDownloadError> {
    let file = scope.open(path, true).map_err(|source| io_err(path, source))?;
    file.set_len(size).map_err(|source| io_err(path, source))?;
    Ok(file)
}

/// Whether a depot is one of Steam's shared "Common Redistributables" (app 228980: Visual C++,
/// DirectX, .NET, PhysX, …). These are bundled with many games but carry no actual game content, so
/// a package made up solely of them is not a usable download.
pub(crate) fn is_shared_redistributable_depot(depot_id: u32) -> bool {
    (228_980..=229_100).contains(&depot_id)
}

/// Joins a manifest-relative (forward-slash) path onto the install root, dropping every segment
/// that could escape it. See [`crate::is_safe_path_segment`] for why a bare `C:` matters as much as
/// `..` on Windows.
pub(super) fn joined(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for segment in relative.split(['/', '\\']) {
        if !crate::is_safe_path_segment(segment) {
            continue;
        }
        path.push(segment);
    }
    path
}

fn io_err(path: &Path, source: std::io::Error) -> DepotDownloadError {
    DepotDownloadError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depot::manifest::{ChunkEntry, DepotManifest, FileEntry};

    /// Runs `take` on its own thread. Tests wait for the result with a deadline, so a limiter that
    /// blocks forever fails the test instead of hanging the whole run.
    fn spawn_take(
        max_bps: u64,
        bytes: u64,
        cancel: &std::sync::Arc<AtomicBool>,
    ) -> std::sync::mpsc::Receiver<bool> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::clone(cancel);
        std::thread::spawn(move || {
            let _ = sender.send(RateLimiter::new(max_bps).take(bytes, || cancel.load(Ordering::Relaxed)));
        });
        receiver
    }

    const LIMITER_DEADLINE: Duration = Duration::from_secs(10);

    #[test]
    fn a_request_larger_than_the_limiter_capacity_completes() {
        let taken = spawn_take(1000, 1001, &std::sync::Arc::default());
        assert_eq!(taken.recv_timeout(LIMITER_DEADLINE).ok(), Some(true));
    }

    #[test]
    fn cancelling_interrupts_a_long_limiter_wait() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let taken = spawn_take(1, 1_000_000, &cancel);
        std::thread::sleep(Duration::from_millis(20));
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(taken.recv_timeout(LIMITER_DEADLINE).ok(), Some(false));
    }

    fn manifest_with(files: Vec<FileEntry>) -> DepotManifest {
        DepotManifest {
            depot_id: 1,
            manifest_gid: 1,
            filenames_encrypted: false,
            files,
        }
    }

    #[test]
    fn the_work_before_the_first_chunk_is_reported_and_can_be_stopped() {
        // Whatever still happens before the first chunk has to say what it is doing and stop when
        // the user does — silence here is what made a download look frozen with a Pause button that
        // did nothing.
        let mut keys = DepotKeys::default();
        keys.0.insert(1, [7u8; 32]);
        let data = DepotData {
            app_id: 1,
            keys,
            manifests: vec![manifest_with(vec![FileEntry {
                path: "game/data.bin".into(),
                size: 64,
                flags: 0,
                chunks: Vec::new(),
            }])],
            ..DepotData::default()
        };
        let root = tempfile::tempdir().expect("temp dir");
        let cancel = AtomicBool::new(false);
        let mut ticks = Vec::new();
        let result = download_from(
            &data,
            root.path(),
            &CdnClient::new().expect("client"),
            vec![ContentServer {
                // Never contacted: the download is stopped before a single chunk is fetched.
                host: "127.0.0.1:1".into(),
                https: false,
            }],
            &cancel,
            4,
            None,
            |tick| {
                cancel.store(true, Ordering::Relaxed);
                ticks.push(tick);
            },
        );

        assert!(matches!(result, Err(DepotDownloadError::Cancelled)));
        let first = ticks.first().expect("a tick before any file work");
        assert_eq!(first.stage, DownloadStage::Allocating);
        assert_eq!(first.total_bytes, 64, "the full size is known up front");
        assert!(
            first.current_file.contains("Checking the file list"),
            "the user is told what the wait is: {}",
            first.current_file
        );
        assert!(
            !root.path().join("game/data.bin").exists(),
            "a stopped download leaves nothing behind"
        );
    }

    /// Packs `(name, bytes)` into a ZIP shaped like an upstream depot package.
    fn package_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        use std::io::Write;
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options: zip::write::FileOptions<()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in entries {
            writer.start_file(*name, options).expect("entry");
            writer.write_all(bytes).expect("write");
        }
        writer.finish().expect("finish");
        buffer.into_inner()
    }

    fn one_manifest(depot_id: u32, gid: u64) -> Vec<u8> {
        crate::depot::manifest::tests::build_manifest(
            depot_id,
            gid,
            false,
            &[FileEntry {
                path: "game.exe".into(),
                size: 10,
                flags: 0,
                chunks: vec![],
            }],
        )
    }

    #[test]
    fn the_packages_own_lua_is_taken_and_named_after_the_app() {
        // The point of preferring it: this copy pins the very manifest shipped beside it, whereas
        // the separate Lua API answers for the current build with its `setManifestid` commented out.
        let lua = b"addappid(5)\nsetManifestid(9,\"123\")\n".to_vec();
        let zip = package_zip(&[
            ("9_123.manifest", one_manifest(9, 123)),
            ("whatever-they-called-it.lua", lua.clone()),
        ]);

        let data = DepotData::parse_package(4242, zip).expect("package parses");
        let (name, bytes) = data.lua.expect("the package's Lua is picked up");
        assert_eq!(name, "4242.lua", "it is installed under the app's own name");
        assert_eq!(bytes, lua, "and byte-for-byte as shipped");
        assert!(data.raw_manifests.contains_key("9_123.manifest"));
    }

    /// A manifest for `depot_id` whose one file name is encrypted with `key`.
    fn encrypted_manifest(depot_id: u32, key: &[u8; 32]) -> Vec<u8> {
        use base64::Engine as _;
        let name = crate::depot::crypto::symmetric_encrypt(b"game.exe", key, &[5; 16]);
        crate::depot::manifest::tests::build_manifest(
            depot_id,
            1,
            true,
            &[FileEntry {
                path: base64::engine::general_purpose::STANDARD.encode(name),
                size: 10,
                flags: 0,
                chunks: vec![],
            }],
        )
    }

    fn key_line(depot_id: u32, key: &[u8; 32]) -> String {
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        format!(
            "addappid({depot_id}, 1, \"{hex}\")
"
        )
    }

    #[test]
    fn a_depot_whose_key_does_not_fit_is_set_aside_not_the_package() {
        // As observed: the provider copied depot 11's key onto depot 12.
        let lua = key_line(11, &[1; 32]) + &key_line(12, &[1; 32]);
        let zip = package_zip(&[
            ("10.lua", lua.into_bytes()),
            ("11_1.manifest", encrypted_manifest(11, &[1; 32])),
            ("12_1.manifest", encrypted_manifest(12, &[2; 32])),
        ]);
        let data = DepotData::parse_package(10, zip).expect("the rest of the package still parses");
        assert_eq!(data.manifest_depots(), vec![11]);
        assert_eq!(data.manifests[0].files[0].path, "game.exe");
        assert_eq!(data.undecryptable, vec![12]);
        assert!(data.raw_manifests.contains_key("11_1.manifest"));
        assert!(
            !data.raw_manifests.contains_key("12_1.manifest"),
            "Steam can't use it either"
        );
    }

    #[test]
    fn a_package_no_key_fits_says_so() {
        let zip = package_zip(&[
            ("10.lua", key_line(12, &[1; 32]).into_bytes()),
            ("12_1.manifest", encrypted_manifest(12, &[2; 32])),
        ]);
        let error = DepotData::parse_package(10, zip).expect_err("nothing is left");
        assert!(matches!(&error, DepotDownloadError::WrongKey(depots) if depots == &[12]));
        assert!(error.to_string().contains("depot 12 does not fit"), "{error}");
    }

    #[test]
    fn depots_are_listed_in_words() {
        assert_eq!(depot_list(&[]), "");
        assert_eq!(depot_list(&[7]), "7");
        assert_eq!(depot_list(&[7, 8]), "7 and 8");
        assert_eq!(depot_list(&[7, 8, 9]), "7, 8 and 9");
    }

    #[test]
    fn a_package_without_a_lua_reports_none() {
        // The caller then falls back to the Lua API rather than leaving the app unlocked.
        let zip = package_zip(&[("9_123.manifest", one_manifest(9, 123))]);
        assert!(DepotData::parse_package(1, zip).expect("parses").lua.is_none());
    }

    #[test]
    fn total_bytes_sums_real_files_only() {
        let data = DepotData {
            app_id: 730,
            keys: DepotKeys::default(),
            manifests: vec![manifest_with(vec![
                FileEntry {
                    path: "a".into(),
                    size: 100,
                    flags: 0,
                    chunks: vec![],
                },
                FileEntry {
                    path: "dir".into(),
                    size: 0,
                    flags: super::super::manifest::FLAG_DIRECTORY,
                    chunks: vec![],
                },
                FileEntry {
                    path: "b".into(),
                    size: 50,
                    flags: 0,
                    chunks: vec![],
                },
            ])],
            ..DepotData::default()
        };
        assert_eq!(data.total_bytes(), 150);
    }

    fn manifest_for(depot_id: u32) -> DepotManifest {
        let mut manifest = manifest_with(vec![]);
        manifest.depot_id = depot_id;
        manifest
    }

    #[test]
    fn foreign_os_depots_are_dropped_but_never_the_last_of_the_content() {
        let file = |path: &str, size: u64| FileEntry {
            path: path.into(),
            size,
            flags: 0,
            chunks: Vec::new(),
        };
        let depot = |depot_id: u32, files: Vec<FileEntry>| {
            let mut manifest = manifest_with(files);
            manifest.depot_id = depot_id;
            manifest
        };
        // Windows, macOS and Linux builds of one game, plus a shared redistributable.
        let mut data = DepotData {
            app_id: 1_086_940,
            manifests: vec![
                depot(1_086_941, vec![file("data/game.pak", 150)]),
                depot(1_419_660, vec![file("data/game.pak", 150)]),
                depot(2_378_501, vec![file("data/game.pak", 150)]),
                depot(228_990, vec![file("redist/vcredist.exe", 5)]),
            ],
            raw_manifests: [
                ("1086941_1.manifest".to_owned(), vec![1]),
                ("1419660_2.manifest".to_owned(), vec![2]),
                ("2378501_3.manifest".to_owned(), vec![3]),
                ("228990_4.manifest".to_owned(), vec![4]),
            ]
            .into(),
            ..DepotData::default()
        };
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            additional_space(&data, dir.path()),
            155,
            "the three OS builds write one file, so it is counted once"
        );

        assert_eq!(data.drop_depots(&BTreeSet::from([1_419_660, 2_378_501])), 2);
        assert_eq!(data.manifest_depots(), vec![228_990, 1_086_941]);
        assert_eq!(
            data.raw_manifests.keys().collect::<Vec<_>>(),
            ["1086941_1.manifest", "228990_4.manifest"]
        );

        // Dropping everything with game content in it is ignored rather than obeyed.
        assert_eq!(data.drop_depots(&BTreeSet::from([1_086_941])), 0);
        assert_eq!(data.manifest_depots(), vec![228_990, 1_086_941]);
    }

    #[test]
    fn has_no_content_when_only_redistributable_depots_are_packaged() {
        // Only depot 228989 (a shared Common Redistributable) was packaged — no game content. Keys
        // for the real content depots are present but useless without their manifests.
        let mut keys = DepotKeys::default();
        keys.0.insert(228989, [0u8; 32]);
        keys.0.insert(3751260, [1u8; 32]);
        keys.0.insert(3751261, [2u8; 32]);
        let data = DepotData {
            app_id: 3751260,
            keys,
            manifests: vec![manifest_for(228989)],
            ..DepotData::default()
        };
        assert!(data.has_no_content());
        assert_eq!(data.manifest_depots(), vec![228989]);
    }

    #[test]
    fn has_content_when_a_real_depot_is_present_alongside_redists() {
        // A complete game: redist depots plus a real content depot — even though the App ID and some
        // optional depots are keyed without a manifest, this must NOT be flagged as empty.
        let mut keys = DepotKeys::default();
        keys.0.insert(228989, [0u8; 32]);
        keys.0.insert(2358720, [1u8; 32]); // App ID keyed, no manifest — normal.
        keys.0.insert(2358721, [2u8; 32]);
        let data = DepotData {
            app_id: 2358720,
            keys,
            manifests: vec![manifest_for(228989), manifest_for(2358721)],
            ..DepotData::default()
        };
        assert!(!data.has_no_content());
    }

    #[test]
    fn concurrent_positioned_writes_dont_corrupt() {
        // The parallel engine gives each worker its own handle to a shared file and writes at the
        // chunk's byte offset. Verify that concurrent, non-overlapping positioned writes via separate
        // handles produce exactly the expected bytes.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        drop(
            open_sized(
                &crate::safe_path::WriteRoot::new(path.parent().unwrap()).unwrap(),
                &path,
                4096,
            )
            .unwrap(),
        );
        std::thread::scope(|scope| {
            for region in 0..4u64 {
                let path = &path;
                scope.spawn(move || {
                    let mut file = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(path)
                        .unwrap();
                    let bytes = vec![b'A' + region as u8; 1024];
                    write_at(&mut file, region * 1024, &bytes, path).unwrap();
                });
            }
        });
        let data = std::fs::read(&path).unwrap();
        assert_eq!(data.len(), 4096);
        for region in 0..4usize {
            let slice = &data[region * 1024..(region + 1) * 1024];
            assert!(slice.iter().all(|&byte| byte == b'A' + region as u8));
        }
    }

    /// A stand-in content server: answers `GET …/chunk/<id>` over plain HTTP with keep-alive and
    /// counts the requests per chunk. The first request for `garbled` gets bytes that do not decode.
    struct ChunkServer {
        host: String,
        requests: std::sync::Arc<Mutex<HashMap<String, usize>>>,
    }

    impl ChunkServer {
        fn start(bodies: HashMap<String, Vec<u8>>, garbled: Option<String>) -> Self {
            use std::io::{BufRead, BufReader};
            use std::sync::Arc;

            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let host = listener.local_addr().unwrap().to_string();
            let requests: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
            let bodies = Arc::new(bodies);
            let counts = Arc::clone(&requests);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (bodies, counts, garbled) =
                        (Arc::clone(&bodies), Arc::clone(&counts), garbled.clone());
                    std::thread::spawn(move || {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut writer = stream;
                        loop {
                            let mut request = String::new();
                            if reader.read_line(&mut request).unwrap_or(0) == 0 {
                                return;
                            }
                            loop {
                                let mut header = String::new();
                                if reader.read_line(&mut header).unwrap_or(0) == 0 {
                                    return;
                                }
                                if header == "\r\n" {
                                    break;
                                }
                            }
                            let id = request
                                .split_whitespace()
                                .nth(1)
                                .and_then(|path| path.rsplit('/').next())
                                .unwrap_or_default()
                                .to_owned();
                            let seen = {
                                let mut counts = counts.lock().unwrap();
                                let count = counts.entry(id.clone()).or_insert(0);
                                *count += 1;
                                *count
                            };
                            let (status, body) = match bodies.get(&id) {
                                Some(_) if garbled.as_deref() == Some(id.as_str()) && seen == 1 => {
                                    ("200 OK", vec![0x5A; 64])
                                }
                                Some(body) => ("200 OK", body.clone()),
                                None => ("404 Not Found", Vec::new()),
                            };
                            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", body.len());
                            if writer.write_all(head.as_bytes()).is_err() || writer.write_all(&body).is_err()
                            {
                                return;
                            }
                        }
                    });
                }
            });
            Self { host, requests }
        }

        fn requests_for(&self, id: &str) -> usize {
            self.requests.lock().unwrap().get(id).copied().unwrap_or(0)
        }

        fn total_requests(&self) -> usize {
            self.requests.lock().unwrap().values().sum()
        }
    }

    /// Encrypts `raw` into a zstd (VSZ) chunk the way the CDN stores it, and describes it.
    fn cdn_chunk(id: u8, raw: &[u8], offset: u64, key: &[u8; 32]) -> (ChunkEntry, Vec<u8>) {
        let frame = zstd::stream::encode_all(raw, 3).unwrap();
        let mut container = b"VSZa".to_vec();
        container.extend_from_slice(&0u32.to_le_bytes());
        container.extend_from_slice(&frame);
        container.extend_from_slice(&0u32.to_le_bytes());
        container.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        container.extend_from_slice(b"zsv");
        let body = crate::depot::crypto::symmetric_encrypt(&container, key, &[id; 16]);
        let entry = ChunkEntry {
            sha: [id; 20],
            crc: steam_adler_hash(raw),
            offset,
            uncompressed_len: raw.len() as u32,
            compressed_len: body.len() as u32,
        };
        (entry, body)
    }

    #[test]
    fn each_distinct_chunk_is_fetched_once_and_a_garbled_one_again() {
        let key = [9u8; 32];
        let first = vec![1u8; 3000];
        let second: Vec<u8> = (0..2000u32).map(|value| (value % 251) as u8).collect();
        let third = b"a chunk the server garbles once".repeat(20);
        let (a, a_body) = cdn_chunk(1, &first, 0, &key);
        let (b, b_body) = cdn_chunk(2, &second, first.len() as u64, &key);
        let (c, c_body) = cdn_chunk(3, &third, 0, &key);
        let server = ChunkServer::start(
            HashMap::from([(a.id_hex(), a_body), (b.id_hex(), b_body), (c.id_hex(), c_body)]),
            Some(c.id_hex()),
        );

        let mut keys = DepotKeys::default();
        keys.0.insert(1, key);
        let file = |path: &str, size: usize, chunks: Vec<ChunkEntry>| FileEntry {
            path: path.into(),
            size: size as u64,
            flags: 0,
            chunks,
        };
        let data = DepotData {
            app_id: 1,
            keys,
            manifests: vec![manifest_with(vec![
                file(
                    "game/data.bin",
                    first.len() + second.len(),
                    vec![a.clone(), b.clone()],
                ),
                // The same content again, in another file.
                file("game/copy.bin", first.len(), vec![a.clone()]),
                file("game/sub/other.bin", third.len(), vec![c.clone()]),
                // No chunks: nothing fetches it, so it is only there if the engine makes it itself.
                file("game/empty.marker", 0, Vec::new()),
                // Straight in the install root, like a game's executable — no folder to open first.
                file("top.bin", first.len(), vec![a.clone()]),
            ])],
            ..DepotData::default()
        };

        let root = tempfile::tempdir().unwrap();
        let servers = vec![ContentServer {
            host: server.host.clone(),
            https: false,
        }];
        let cdn = CdnClient::new().unwrap();
        let outcome = download_from(
            &data,
            root.path(),
            &cdn,
            servers.clone(),
            &AtomicBool::new(false),
            4,
            None,
            |_| {},
        )
        .unwrap();

        assert_eq!(
            std::fs::read(root.path().join("game/data.bin")).unwrap(),
            [first.as_slice(), second.as_slice()].concat()
        );
        assert_eq!(std::fs::read(root.path().join("game/copy.bin")).unwrap(), first);
        assert_eq!(
            std::fs::read(root.path().join("game/sub/other.bin")).unwrap(),
            third
        );
        assert_eq!(std::fs::read(root.path().join("top.bin")).unwrap(), first);
        assert!(
            root.path().join("game/empty.marker").is_file(),
            "a file without chunks is still part of the install"
        );
        assert_eq!(
            server.requests_for(&a.id_hex()),
            1,
            "shared content is fetched once"
        );
        assert_eq!(server.requests_for(&b.id_hex()), 1);
        assert_eq!(
            server.requests_for(&c.id_hex()),
            2,
            "a garbled chunk is fetched again"
        );
        assert_eq!(outcome.files_written, 5);
        assert_eq!(outcome.bytes_written, data.total_bytes());

        // Everything is in place now, so running again fetches nothing and writes nothing.
        let before = server.total_requests();
        let mut ticks = Vec::new();
        let again = download_from(
            &data,
            root.path(),
            &cdn,
            servers,
            &AtomicBool::new(false),
            4,
            None,
            |tick| ticks.push(tick),
        )
        .unwrap();
        assert_eq!(server.total_requests(), before);
        assert_eq!(again.bytes_written, 0);

        // Working through chunks that are already on disk is disk work, not network: reporting it
        // as network is what made the speed read hundreds of MB/s on a line doing a fraction of it.
        let last = ticks.last().expect("a final progress tick");
        assert_eq!(last.done_bytes, data.total_bytes(), "the run still completes");
        assert_eq!(last.network_bytes, 0, "nothing came off the wire");
        assert!(
            last.disk_bytes >= data.total_bytes(),
            "every checked chunk was read from disk: {} of {}",
            last.disk_bytes,
            data.total_bytes()
        );
    }

    #[test]
    fn a_chunk_no_server_has_fails_the_download_instead_of_hanging() {
        let key = [4u8; 32];
        let (missing, _) = cdn_chunk(7, b"nobody serves this", 0, &key);
        let server = ChunkServer::start(HashMap::new(), None);
        let mut keys = DepotKeys::default();
        keys.0.insert(1, key);
        let data = DepotData {
            app_id: 1,
            keys,
            manifests: vec![manifest_with(vec![FileEntry {
                path: "lost.bin".into(),
                size: 18,
                flags: 0,
                chunks: vec![missing],
            }])],
            ..DepotData::default()
        };
        let root = tempfile::tempdir().unwrap();
        let result = download_from(
            &data,
            root.path(),
            &CdnClient::new().unwrap(),
            vec![ContentServer {
                host: server.host.clone(),
                https: false,
            }],
            &AtomicBool::new(false),
            2,
            None,
            |_| {},
        );
        assert!(matches!(
            result,
            Err(DepotDownloadError::Cdn(CdnError::Status(404)))
        ));
    }

    #[test]
    fn a_chunk_only_one_server_has_is_still_found() {
        let key = [5u8; 32];
        let raw = b"an old build's chunk".to_vec();
        let (chunk, body) = cdn_chunk(8, &raw, 0, &key);
        let mut stocked = vec![HashMap::new(); 9];
        stocked.push(HashMap::from([(chunk.id_hex(), body)]));
        let servers: Vec<_> = stocked
            .into_iter()
            .map(|bodies| ContentServer {
                host: ChunkServer::start(bodies, None).host,
                https: false,
            })
            .collect();
        let mut keys = DepotKeys::default();
        keys.0.insert(1, key);
        let data = DepotData {
            app_id: 1,
            keys,
            manifests: vec![manifest_with(vec![FileEntry {
                path: "old.bin".into(),
                size: raw.len() as u64,
                flags: 0,
                chunks: vec![chunk],
            }])],
            ..DepotData::default()
        };
        let root = tempfile::tempdir().unwrap();
        download_from(
            &data,
            root.path(),
            &CdnClient::new().unwrap(),
            servers,
            &AtomicBool::new(false),
            1,
            None,
            |_| {},
        )
        .unwrap();
        assert_eq!(std::fs::read(root.path().join("old.bin")).unwrap(), raw);
    }

    #[test]
    fn joined_rejects_traversal() {
        let root = Path::new("/games/app");
        assert_eq!(
            joined(root, "sub/../../etc/passwd"),
            Path::new("/games/app/sub/etc/passwd")
        );
        assert_eq!(
            joined(root, "bin\\game.exe"),
            Path::new("/games/app/bin/game.exe")
        );
    }

    #[test]
    fn overlapping_manifests_deduplicate_to_last_depot_without_corruption() {
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        let old_bytes = b"old-content-version-1-longer";
        let new_bytes = b"new-v2";
        let (c1, b1) = cdn_chunk(1, old_bytes, 0, &k1);
        let (c2, b2) = cdn_chunk(2, new_bytes, 0, &k2);
        let server = ChunkServer::start(HashMap::from([(c1.id_hex(), b1), (c2.id_hex(), b2)]), None);

        let mut keys = DepotKeys::default();
        keys.0.insert(1, k1);
        keys.0.insert(2, k2);
        let m1 = DepotManifest {
            depot_id: 1,
            manifest_gid: 1,
            filenames_encrypted: false,
            files: vec![FileEntry {
                path: "shared.txt".into(),
                size: old_bytes.len() as u64,
                flags: 0,
                chunks: vec![c1],
            }],
        };
        let m2 = DepotManifest {
            depot_id: 2,
            manifest_gid: 2,
            filenames_encrypted: false,
            files: vec![FileEntry {
                path: "shared.txt".into(),
                size: new_bytes.len() as u64,
                flags: 0,
                chunks: vec![c2],
            }],
        };
        let data = DepotData {
            app_id: 1,
            keys,
            manifests: vec![m1, m2],
            ..DepotData::default()
        };
        let root = tempfile::tempdir().unwrap();
        let outcome = download_from(
            &data,
            root.path(),
            &CdnClient::new().unwrap(),
            vec![ContentServer {
                host: server.host.clone(),
                https: false,
            }],
            &AtomicBool::new(false),
            4,
            None,
            |_| {},
        )
        .unwrap();
        assert_eq!(outcome.files_written, 1);
        assert_eq!(std::fs::read(root.path().join("shared.txt")).unwrap(), new_bytes);

        let verified =
            super::super::verify::verify(&data, root.path(), &AtomicBool::new(false), 2, |_| {}).unwrap();
        assert!(verified.is_complete());
    }

    #[test]
    fn chunk_on_disk_ok_handles_offset_overflow_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"abc").unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let mut scratch = Vec::new();
        assert!(!chunk_on_disk_ok(&mut file, 3, u64::MAX, 16, 0, &path, &mut scratch).unwrap());
    }

    #[test]
    fn not_enough_space_formats_mb_and_gb_clearly_and_wrong_key_has_single_spacing() {
        let small = DepotDownloadError::NotEnoughSpace {
            path: PathBuf::from("D:/Games"),
            needed: 500_000_000,
            available: 300_000_000,
        }
        .to_string();
        assert!(!small.contains("0 GB"), "unexpected 0 GB in: {small}");
        assert!(small.contains("MB"), "expected MB in: {small}");
        assert!(
            small.contains("256 MB headroom"),
            "missing headroom hint: {small}"
        );

        let large = DepotDownloadError::NotEnoughSpace {
            path: PathBuf::from("D:/Games"),
            needed: 2_500_000_000,
            available: 1_500_000_000,
        }
        .to_string();
        assert!(
            large.contains("2.8 GB") && large.contains("1.5 GB"),
            "got: {large}"
        );

        let wrong_key = DepotDownloadError::WrongKey(vec![42]).to_string();
        assert!(!wrong_key.contains("  "), "extra spaces in: {wrong_key}");
    }
}
