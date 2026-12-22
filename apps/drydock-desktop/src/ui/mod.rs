pub(in crate::ui) use crate::artwork;
pub(in crate::ui) use crate::brand::{self, BRAND, Navigation};
pub(in crate::ui) use crate::downloads::{
    DownloadJob, DownloadKind, DownloadUpdate, JOB_PREPARING, JobLimits, claim_abandoned, human_bytes,
    run_depot_job,
};
pub(in crate::ui) use crate::unlocks::UnlockWrites;
pub(in crate::ui) use std::collections::{HashMap, HashSet};
pub(in crate::ui) use std::fs;
pub(in crate::ui) use std::path::{Path, PathBuf};
pub(in crate::ui) use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
pub(in crate::ui) use std::sync::mpsc::{self, Receiver, TryRecvError};
pub(in crate::ui) use std::sync::{Arc, Mutex};
pub(in crate::ui) use std::time::{Duration, Instant, SystemTime};

pub(in crate::ui) use drydock_core::depot::MAXIMUM_VERIFY_THREADS;
pub(in crate::ui) use drydock_core::sources::{DepotSource, day_label};
pub(in crate::ui) use drydock_core::{
    APP_VERSION, ActivationRequestService, AddedAppState, AppCatalog, AppPayloadStore, AppUpdater,
    CRACK_ARTIFACT_NAMES, CatalogApp, CloudProvider, CloudRedirect, CloudSettings, ConflictingSoftwareStatus,
    DenuvoWatchClient, DepotData, DownloadProgress, DownloadedDll, EmuTemplateInput, FixEntry, FixStatus,
    GameLanguageOptions, LoadOutcome, LoginStatus, OpenSteamTool, PeArch, PortablePaths, PreparedUpdate,
    ProxyClient, ProxyError, QueueEffect, QueuedDownload, RepackApp, S3Credentials, SearchIndex, SearchQuery,
    Settings, SteamDiscovery, SteamManifest, SteamServiceState, SteamServiceStatus, SteamStoreClient,
    SteamStoreDetails, SteamUriAction, StoreCapsule, StoreFeatured, UnlockSource, VerifiedEntitlement,
    achievement_image_urls, add_app_files, apply_denuvo_fix, apply_language, back_up_before_overwrite,
    clear_previous_token_files, cloud, detect_conflicting_software, detect_pe_arch, discover_steam,
    download_queue, ensure_toolchain, executable_relative_to, fetch_achievement_images,
    fetch_reframework_dll, fetch_windows_arch, fetch_windows_executables, fix_status,
    install_depot_manifests, install_magicfiles, install_service, installed_app_luas, is_steam_running,
    is_valid_steam_directory, launch_executables, load_cached_denuvo_appids, load_catalog_apps,
    load_dll_files, load_manifests, missing_depot_manifests, open_directory, open_link, open_steam_uri,
    overlay_sound_bytes, read_denuvo_appids, read_language_options, read_own_unlock, release_update_blocks,
    remove_app_files, remove_paths, resolve_game_root, restart_steam, save_catalog_apps, save_denuvo_appids,
    scan_crack_files, service_status, start_steam, stop_steam, toolchain_dlls, uninstall_service,
};
pub(in crate::ui) use drydock_core::{
    ExeReason, GameExe, HubcapClient, HubcapUsage, STEAM_SERVICE_SUPPORTED, exes_under, find_game_exe,
};
pub(in crate::ui) use eframe::egui::{self, Align, Color32, FontId, Layout, RichText, Sense, Stroke, Vec2};

/// A text shown to people that names the product: `branded!("Installed in {product}")`.
///
/// Built once per call site and kept, so it can go anywhere a `&'static str` goes — tuples of
/// labels, hover texts, `.into()` for a status line — without a `format!` on every frame. Texts
/// with other runtime values use `format!(…, product = BRAND.name)` instead.
macro_rules! branded {
    ($template:literal) => {{
        static TEXT: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| format!($template, product = crate::brand::BRAND.name));
        TEXT.as_str()
    }};
    // For the all-caps labels (buttons, eyebrows): `branded!(upper "ADD GAME TO {product}")`.
    (upper $template:literal) => {{
        static TEXT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            format!($template, product = crate::brand::BRAND.name.to_uppercase())
        });
        TEXT.as_str()
    }};
}

mod details_views;
mod helpers;
mod library_views;
mod media;
mod modals;
mod nav;
mod pages;
#[cfg(feature = "screenshot")]
mod screenshot_hooks;
mod store_views;
#[cfg(test)]
mod tests;
mod theme;
mod widgets;

use self::details_views::*;
use self::helpers::*;
use self::library_views::*;
use self::media::*;
use self::store_views::*;
use self::theme::*;
use self::widgets::*;

/// How long a fetched catalog is kept before the next start-up asks again. The proxy rebuilds its
/// gamelist hourly, so anything longer means new games sit in the store for a day before anyone
/// sees them. Asking costs almost nothing: the request carries the last `ETag`, and an unchanged
/// list answers `304` without a body.
pub(in crate::ui) const CATALOG_REFRESH_COOLDOWN: Duration = Duration::from_secs(60 * 60);
/// Steam header art is 460×215 — this ratio is used for card cover heights and detail artwork.
pub(in crate::ui) const STEAM_HEADER_ASPECT: f32 = 0.467;
/// Height of the top navigation bar and the bottom status strip that frame the storefront.
pub(in crate::ui) const TOP_NAV_HEIGHT: f32 = 64.0;
/// Width of the side navigation column (products with `Navigation::Side`).
pub(in crate::ui) const SIDE_NAV_WIDTH: f32 = 228.0;
/// The logo's diameter at the head of the side navigation.
pub(in crate::ui) const SIDE_NAV_LOGO: f32 = 132.0;

/// The main destinations, in the order both navigation layouts show them.
pub(in crate::ui) const PRIMARY_DESTINATIONS: [(Page, &str); 5] = [
    (Page::Home, "STORE"),
    (Page::Library, "LIBRARY"),
    (Page::Activation, "ACTIVATION"),
    (Page::Tools, "TOOLS"),
    (Page::Cloud, "CLOUD"),
];

/// The secondary pages, kept apart from the main ones (right of the search in the top bar, at the
/// foot of the side column), in reading order.
pub(in crate::ui) const SECONDARY_DESTINATIONS: [(Page, &str); 2] =
    [(Page::Guide, "HELP"), (Page::Settings, "SETTINGS")];
pub(in crate::ui) const STATUS_BAR_HEIGHT: f32 = 36.0;
pub(in crate::ui) const MIN_CONTENT_GUTTER: f32 = 24.0;
/// Wide Store, Library and Details content, retaining side gutters on narrower windows.
pub(in crate::ui) const CONTENT_WIDTH: f32 = 1600.0;
/// Form pages keep inputs and instructions within a comfortable reading width.
pub(in crate::ui) const FORM_CONTENT_WIDTH: f32 = 1040.0;
/// Steam's `library_hero.jpg` ratio (1920×620).
pub(in crate::ui) const STORE_HERO_ASPECT: f32 = 3.1;

/// Cached result of validating the Steam directory draft text field.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) enum SteamDirValidation {
    /// The field is empty — no indicator shown.
    Empty,
    /// The path does not exist on disk.
    NotFound,
    /// The path exists but is missing the platform Steam launcher.
    MissingExecutable,
    /// The path has a launcher but is missing the `steamapps` folder.
    MissingSteamapps,
    /// The path looks like a valid Steam root.
    Valid,
}

/// Simple rolling-window rate limiter that keeps a single user from spamming the API.
pub(in crate::ui) struct RateLimiter {
    pub(in crate::ui) window: Duration,
    pub(in crate::ui) max: usize,
    pub(in crate::ui) hits: Vec<Instant>,
}

impl RateLimiter {
    fn new(max: usize, window: Duration) -> Self {
        Self {
            window,
            max,
            hits: Vec::new(),
        }
    }

    /// Records a request. Returns `Ok` if within the limit, or `Err(retry_after)` if not.
    fn check(&mut self) -> Result<(), Duration> {
        let now = Instant::now();
        self.hits.retain(|hit| now.duration_since(*hit) < self.window);
        if self.hits.len() >= self.max {
            let oldest = self.hits.first().copied().unwrap_or(now);
            return Err(self.window.saturating_sub(now.duration_since(oldest)));
        }
        self.hits.push(now);
        Ok(())
    }
}

/// Shortest gap between network-backed Steam Service status checks triggered by page
/// switches, so rapidly flipping tabs does not hammer the payload repository.
pub(in crate::ui) const SERVICE_RECHECK_COOLDOWN: Duration = Duration::from_secs(30);

/// How long the depot-manifest guard waits between routine sweeps. Long on purpose: manifests only
/// vanish through a deliberate act (an account switch, a cleared cache, an uninstall), and Steam
/// starting or stopping re-checks immediately anyway, so the timer is just the backstop.
pub(in crate::ui) const MANIFEST_RECHECK_COOLDOWN: Duration = Duration::from_secs(600);

/// What one depot-manifest guard sweep did: manifests restored, the apps repaired, and the app it
/// spent its single depot fetch on (so the session does not retry that one again).
pub(in crate::ui) type ManifestGuardSweep = (usize, Vec<u32>, Option<u32>);

/// Hover text of the library button that adds the user's own unlock files.
pub(in crate::ui) const OWN_UNLOCK_HOVER: &str = "Pick a Lua and/or depot manifests from your disk and add them to Steam. The game is \
                                taken from the Lua (its file name or first addappid line).";

pub(in crate::ui) const VERIFY_THREADS_HOVER: &str = "How many files a verify reads at once. Auto uses one on a hard disk, where parallel \
                                    reads only slow it down, and several on an SSD.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum Page {
    Home,
    Library,
    Details,
    Activation,
    Tools,
    Cloud,
    Settings,
    Guide,
    Downloads,
}

impl Page {
    fn content_width(self) -> f32 {
        match self {
            Self::Activation | Self::Tools | Self::Cloud | Self::Settings => FORM_CONTENT_WIDTH,
            _ => CONTENT_WIDTH,
        }
    }

    /// Whether this product has the page at all (see `brand.rs`). The navigation leaves out what it
    /// does not offer, and the page switch falls back to the Store should one be reached anyway.
    fn offered(self) -> bool {
        match self {
            Self::Tools => BRAND.features.tools,
            Self::Cloud => BRAND.features.cloud,
            _ => true,
        }
    }
}

/// What stands before the app at start-up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum LoginGate {
    /// Asking the proxy whether it wants a sign-in.
    Checking,
    /// The Discord sign-in screen.
    SignIn,
    /// The proxy could not be asked; the user can try again or go on offline.
    Offline(String),
    /// In: the app itself.
    Open,
}

/// What the source picker was opened for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum SourceAction {
    AddToSteam,
    Download,
}

/// One provider in the source picker, with what it says about the game.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) struct SourceRow {
    pub(in crate::ui) source: DepotSource,
    /// Whether it has the game; `None` when it cannot say (SteamTools lists every Steam app).
    pub(in crate::ui) listed: Option<bool>,
    /// When it last updated the game's unlock, in Unix seconds, where it says so.
    pub(in crate::ui) updated: Option<u64>,
    /// The provider's own verdict that its copy is older than the game's current build (Hubcap).
    pub(in crate::ui) needs_update: bool,
}

/// What the picker's lookup found: the proxy's providers in the order it tries them, Hubcap when a
/// key is saved, and when Steam's current build went live.
pub(in crate::ui) struct SourceReport {
    pub(in crate::ui) rows: Vec<SourceRow>,
    pub(in crate::ui) steam_build: Option<u64>,
    /// What could not be asked, said under the choices.
    pub(in crate::ui) problems: Vec<String>,
}

/// The open source picker: an add or a download waiting for the user to pick where it comes from.
pub(in crate::ui) struct SourcePicker {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) name: String,
    pub(in crate::ui) action: SourceAction,
    /// `None` is "Automatic": the server's order.
    pub(in crate::ui) choice: Option<DepotSource>,
    pub(in crate::ui) report: Option<SourceReport>,
    pub(in crate::ui) receiver: Option<Receiver<SourceReport>>,
}

/// How a source's line in the picker reads: current, behind, or just a fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum NoteTone {
    Current,
    Outdated,
    Neutral,
}

/// The link of a running Discord sign-in, shown while it waits so it can go into any browser: the
/// one a browser picker would choose, or the one the user is signed in to Discord with.
#[derive(Clone, Debug, Default)]
pub(in crate::ui) struct LoginLink {
    pub(in crate::ui) url: String,
    /// Why no browser came up by itself, if none did.
    pub(in crate::ui) browser_error: Option<String>,
    pub(in crate::ui) copied: bool,
}

/// The Store's sub-tabs, mirroring Steam's own storefront navigation. `DenuvoWatch` is the set of
/// games that actually need activation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) enum StoreTab {
    #[default]
    Featured,
    NewReleases,
    Repacks,
    DenuvoWatch,
}

impl StoreTab {
    /// Whether this product shows the tab at all (see `brand.rs`).
    fn offered(self) -> bool {
        match self {
            Self::Repacks => BRAND.features.repacks,
            Self::DenuvoWatch => BRAND.features.denuvo_tab,
            Self::Featured | Self::NewReleases => true,
        }
    }

    const ALL: [(Self, &'static str); 4] = [
        (Self::Featured, "FEATURED"),
        (Self::NewReleases, "NEW RELEASES"),
        (Self::Repacks, "REPACKS"),
        (Self::DenuvoWatch, "DENUVO"),
    ];
}

/// The layout shared by the Store's game catalogues, remembered in the settings
/// (`Settings::store_list_view`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) enum StoreView {
    #[default]
    Grid,
    List,
}

impl StoreView {
    fn from_settings(list: bool) -> Self {
        if list { Self::List } else { Self::Grid }
    }

    fn is_list(self) -> bool {
        self == Self::List
    }
}

/// Which walkthrough the How It Works page is showing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum GuideFlow {
    Activation,
    Fixes,
}

/// Which store's activation the Activation page is currently showing (switched in-place, not a
/// separate page). Steam is the full flow; Ubisoft is the magicfiles/token.ini flow; EA is planned.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) enum ActivationProvider {
    #[default]
    Steam,
    Ubisoft,
    Ea,
}

/// Home-search filter that restricts results to apps with a repack, optionally from one repacker.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) enum RepackFilter {
    #[default]
    Any,
    /// Any app that has at least one repack source.
    AnyRepack,
    /// Only apps with a repack from this exact repacker (e.g. "DODI", "FitGirl").
    Repacker(String),
}

impl RepackFilter {
    /// Short label for the filter dropdown's button.
    fn label(&self) -> String {
        match self {
            Self::Any => "Any".to_owned(),
            Self::AnyRepack => "All repacks".to_owned(),
            Self::Repacker(name) => name.clone(),
        }
    }
}

/// Home-search filter that restricts results to apps with a fix available.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) enum FixFilter {
    #[default]
    Any,
    Available,
}

impl FixFilter {
    fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Available => "Available",
        }
    }
}

pub struct DrydockApp {
    pub(in crate::ui) ctx: egui::Context,
    pub(in crate::ui) image_textures: Arc<crate::image_cache::VisibleTextureLoader>,
    pub(in crate::ui) page: Page,
    /// The page shown on the previous frame, used to run a state refresh on every page switch.
    pub(in crate::ui) last_page: Page,
    /// When the Steam Service status was last re-checked from a page switch (throttled).
    pub(in crate::ui) last_service_check: Option<Instant>,
    pub(in crate::ui) guide_flow: GuideFlow,
    pub(in crate::ui) paths: PortablePaths,
    pub(in crate::ui) settings: Settings,
    /// Set when the settings file on disk could not be parsed or read at startup. `settings` then
    /// holds defaults, so every save is blocked until the user explicitly discards the broken file —
    /// otherwise the first write would replace their real library with an empty one.
    pub(in crate::ui) settings_read_only: bool,
    pub(in crate::ui) steam: SteamDiscovery,
    pub(in crate::ui) conflicts: ConflictingSoftwareStatus,
    pub(in crate::ui) manifests: Vec<SteamManifest>,
    /// Replaced whole, never changed in place — so a search index (built on another thread) can
    /// hold the very list it indexes and tell when it no longer is the current one.
    pub(in crate::ui) catalog: Arc<Vec<CatalogApp>>,
    /// The search index of `catalog` once built (see `rebuild_search_index`), with the list it
    /// indexes; an index of an older list is not used.
    pub(in crate::ui) search_index: Option<(Arc<Vec<CatalogApp>>, Arc<SearchIndex>)>,
    pub(in crate::ui) search_index_receiver: Option<Receiver<(Arc<Vec<CatalogApp>>, SearchIndex)>>,
    /// Maps each catalog App ID to its index in `catalog` for O(1) availability & name lookups.
    pub(in crate::ui) catalog_by_id: HashMap<u32, usize>,
    /// Pre-sorted catalog indices for the Denuvo Watch tab, rebuilt when catalog or Denuvo list changes.
    pub(in crate::ui) denuvo_catalog_indices: Vec<usize>,
    /// Pre-sorted catalog indices for the Repacks tab, rebuilt when catalog or repacks list changes.
    pub(in crate::ui) repack_catalog_indices: Vec<usize>,
    /// Cached `fix_status(root, denuvo)` per App ID so Details view never hashes on every frame.
    pub(in crate::ui) fix_status_cache: HashMap<u32, FixStatus>,
    /// On-demand resolver for catalog rows' real header art (the App-ID CDN guesses 404 for
    /// hashed-CDN titles). Shared by the Denuvo tab and the nav-search results.
    pub(in crate::ui) header_resolver: HeaderResolver,
    pub(in crate::ui) catalog_receiver: Option<Receiver<Result<Vec<CatalogApp>, String>>>,
    pub(in crate::ui) catalog_refresh_manual: bool,
    // Games that actively use Denuvo, from the "Denuvo Watch" Steam curator — the complete,
    // always-current activation-needed set, fetched once and cached, so the filter is instant.
    pub(in crate::ui) denuvo_appids: std::collections::HashSet<u32>,
    pub(in crate::ui) denuvo_loaded: bool,
    pub(in crate::ui) denuvo_receiver: Option<Receiver<Result<Vec<u32>, String>>>,
    // Per-app game fixes available in the GitHub `Files/fix` folder (Lua + zip).
    pub(in crate::ui) fixes: Vec<FixEntry>,
    pub(in crate::ui) fixes_loaded: bool,
    pub(in crate::ui) fixes_receiver: Option<Receiver<Result<Vec<FixEntry>, String>>>,
    // Per-app repacks (external download links) served by the proxy from `Files/repacks.json`.
    pub(in crate::ui) repacks: Vec<RepackApp>,
    pub(in crate::ui) repacks_loaded: bool,
    pub(in crate::ui) repacks_receiver: Option<Receiver<Result<Vec<RepackApp>, String>>>,
    // Home-search filters, plus the lookup structures they need (rebuilt when repacks/fixes load so
    // filtering the full catalog stays O(1) per app instead of scanning the repack/fix lists).
    pub(in crate::ui) repack_filter: RepackFilter,
    pub(in crate::ui) fix_filter: FixFilter,
    /// Distinct repacker names across all repacks, sorted, for the Repacks filter dropdown.
    pub(in crate::ui) available_repackers: Vec<String>,
    /// app_id -> lowercased repacker names for that app, for repack-filter matching.
    pub(in crate::ui) repackers_by_app: std::collections::HashMap<u32, Vec<String>>,
    /// The set of apps that have a Denuvo fix available, for fix-filter matching.
    pub(in crate::ui) fix_flags_by_app: std::collections::HashSet<u32>,
    pub(in crate::ui) catalog_limiter: RateLimiter,
    pub(in crate::ui) download_limiter: RateLimiter,
    pub(in crate::ui) search: String,
    pub(in crate::ui) steam_directory_draft: String,
    /// Draft of the folder fresh Drydock downloads install into. Empty means "use Steam's
    /// `steamapps\common`", which is what Drydock did before the folder was configurable.
    pub(in crate::ui) games_directory_draft: String,
    pub(in crate::ui) wine_executable_draft: String,
    /// Cache of the last validated draft path and its result, to avoid re-checking every frame.
    pub(in crate::ui) validated_steam_path: Option<(String, SteamDirValidation)>,
    /// Cache of the last validated games directory draft (`is_dir()` check).
    pub(in crate::ui) validated_games_path: Option<(String, bool)>,
    /// Cached sorted entries for the Library rail, rebuilt only when `library_dirty` is set.
    pub(in crate::ui) library_cache: Vec<LibraryEntry>,
    pub(in crate::ui) library_dirty: bool,
    /// Apps already warned about launching uncracked, so the reminder doesn't repeat on every Play
    /// click. Session-only: a fresh start reminds again, as long as the game is still uncracked.
    pub(in crate::ui) launch_warned: HashSet<u32>,
    /// Running depot-manifest guard sweep, if any.
    pub(in crate::ui) manifest_guard_receiver: Option<Receiver<ManifestGuardSweep>>,
    /// Apps whose missing depot package this session already tried to fetch, successfully or not.
    /// Session-only: a restart is a fair moment to try again, since the upstream may have finished
    /// packaging in the meantime.
    pub(in crate::ui) manifest_fetch_attempted: HashSet<u32>,
    /// Serialises the unlock writes of actions running side by side.
    pub(in crate::ui) unlock_writes: Arc<UnlockWrites>,
    pub(in crate::ui) last_manifest_check: Option<Instant>,
    /// Whether Steam was running at the previous guard tick — a flip means an account switch or a
    /// client restart may just have emptied `depotcache`, which is the moment worth re-checking.
    pub(in crate::ui) steam_was_running: bool,
    pub(in crate::ui) selected_app: Option<u32>,
    /// The game highlighted in the Steam-style Library rail (right-hand overview shows this one).
    pub(in crate::ui) library_selected: Option<u32>,
    /// The folder chosen for the "Add game to Drydock" flow; `Some` puts the Library into add-mode
    /// (pick which game the folder is), cleared when the game is added or the flow is cancelled.
    pub(in crate::ui) add_game_folder: Option<PathBuf>,
    /// The game-picker query for the "Add game to Drydock" flow.
    pub(in crate::ui) add_game_search: String,
    /// Background folder/exe detection for the "Add game to Drydock" flow.
    pub(in crate::ui) add_game_receiver: Option<Receiver<Result<AddGameOutcome, StepError>>>,
    /// Background launch-exe detection for depot downloads already registered in the library.
    pub(in crate::ui) download_install_receiver: Vec<Receiver<Result<AddGameOutcome, String>>>,
    pub(in crate::ui) language_options: Option<GameLanguageOptions>,
    pub(in crate::ui) language_directory: Option<PathBuf>,
    pub(in crate::ui) language_selection: String,
    /// The folder chosen in the Tools tab's language changer.
    pub(in crate::ui) tools_language_path: String,
    /// The App ID typed into the Tools emulator cracker.
    pub(in crate::ui) emu_appid: String,
    /// Deploy the loader proxy as `winmm.dll` instead of `version.dll`.
    pub(in crate::ui) emu_loader_winmm: bool,
    /// The emulator-cracker architecture choice (auto-detect, or forced x64/x86).
    pub(in crate::ui) emu_arch: EmuArch,
    /// Also bundle praydog's latest REFramework nightly (`dinput8.dll`) next to the exe (opt-in).
    pub(in crate::ui) emu_reframework: bool,
    /// Background job for the local emulator cracker (App ID → depots → files).
    pub(in crate::ui) emu_receiver: Option<Receiver<Result<String, String>>>,
    /// Which crack the running emu job is, so one that needs the game's executable can run again.
    /// A crack waiting for its exe to be confirmed, and the lookup that finds it.
    pub(in crate::ui) crack_plan: Option<CrackPlan>,
    pub(in crate::ui) crack_plan_receiver: Option<Receiver<Result<CrackPlan, String>>>,
    /// A step waiting for the user to pick the game's executable, asked for on the next frame.
    pub(in crate::ui) pending_exe_pick: Option<ExecutablePick>,
    pub(in crate::ui) status: String,
    pub(in crate::ui) status_error: bool,
    pub(in crate::ui) background_action: Option<Receiver<Result<String, String>>>,
    /// The game whose fix the running background action applies, to record it once it succeeded.
    pub(in crate::ui) fix_apply_app: Option<u32>,
    /// Finished downloads waiting for their fixes, bound to the exact copy just installed.
    pub(in crate::ui) pending_fixes: std::collections::VecDeque<(u32, PathBuf)>,
    pub(in crate::ui) busy_label: Option<String>,
    pub(in crate::ui) details_app_id: Option<u32>,
    pub(in crate::ui) store_details: Option<SteamStoreDetails>,
    pub(in crate::ui) store_receiver: Option<Receiver<(u32, Result<SteamStoreDetails, String>)>>,
    pub(in crate::ui) store_loading: bool,
    // Store tab (Steam-style storefront): the selected sub-tab and the live featured feed.
    pub(in crate::ui) store_tab: StoreTab,
    pub(in crate::ui) store_view: StoreView,
    /// The open source picker, when an add or a download waits for the user to pick a source.
    pub(in crate::ui) source_picker: Option<SourcePicker>,
    /// The user's Hubcap Manifest key (`drydock_core::hubcap`), when they added one.
    pub(in crate::ui) hubcap_key: Option<String>,
    pub(in crate::ui) hubcap_key_draft: String,
    /// What is left of today's Hubcap downloads, once asked (or why it could not be).
    pub(in crate::ui) hubcap_usage: Option<Result<HubcapUsage, String>>,
    /// A key check: the key being added (`None` when checking the saved one) and Hubcap's answer.
    pub(in crate::ui) hubcap_check: Option<Receiver<HubcapCheck>>,
    /// The proxy's catalogue as it came, before Hubcap's apps join it (`merged_catalog`).
    pub(in crate::ui) proxy_catalog: Arc<Vec<CatalogApp>>,
    /// Hubcap's library, `(App ID, name)`, while a key is saved.
    pub(in crate::ui) hubcap_catalog: Arc<Vec<(u32, String)>>,
    pub(in crate::ui) hubcap_catalog_receiver: Option<Receiver<Result<HubcapLibrary, String>>>,
    pub(in crate::ui) featured: Option<Arc<StoreFeatured>>,
    pub(in crate::ui) featured_loading: bool,
    pub(in crate::ui) featured_error: Option<String>,
    pub(in crate::ui) featured_receiver: Option<Receiver<Result<StoreFeatured, String>>>,
    pub(in crate::ui) screenshot_index: usize,
    pub(in crate::ui) activation_request_code: String,
    pub(in crate::ui) activation_receiver: Option<Receiver<Result<String, String>>>,
    pub(in crate::ui) activation_verify_receiver: Option<Receiver<Result<VerifiedEntitlement, String>>>,
    pub(in crate::ui) verified_entitlement: Option<VerifiedEntitlement>,
    pub(in crate::ui) entitlement_success_app: Option<String>,
    /// Whether the About dialog is open.
    pub(in crate::ui) about_open: bool,
    pub(in crate::ui) response_code: [String; 8],
    // Foreign-install activation: dynamic game search, chosen/verified game folder, and the
    // background checks that resolve the install root and screen for crack/HV artifacts.
    pub(in crate::ui) activation_search: String,
    pub(in crate::ui) activation_path: String,
    pub(in crate::ui) activation_root: Option<PathBuf>,
    pub(in crate::ui) activation_check_app: Option<u32>,
    pub(in crate::ui) activation_check_receiver: Option<Receiver<Result<ActivationCheck, StepError>>>,
    pub(in crate::ui) activation_remove_receiver: Option<Receiver<Result<(u32, PathBuf), String>>>,
    /// The game (and folder) whose files are being verified before its activation request is made.
    pub(in crate::ui) activation_verify: Option<(u32, PathBuf)>,
    pub(in crate::ui) pending_crack: Option<PendingCrack>,
    // Which store's activation is on screen, and the Ubisoft flow's state: the background
    // magicfiles+launch+capture step, the resulting activation code, and where token.ini installs.
    pub(in crate::ui) activation_provider: ActivationProvider,
    pub(in crate::ui) ubisoft_prepare_receiver: Option<Receiver<Result<UbisoftPrepared, StepError>>>,
    pub(in crate::ui) ubisoft_activation_code: String,
    pub(in crate::ui) ubisoft_exe_dir: Option<PathBuf>,
    pub(in crate::ui) update_receiver: Option<Receiver<Result<Option<PreparedUpdate>, String>>>,
    /// A downloaded and verified update, waiting for the user to say when to install it.
    pub(in crate::ui) pending_update: Option<PreparedUpdate>,
    /// Whether the dialog asking to install [`Self::pending_update`] is showing.
    pub(in crate::ui) update_prompt_open: bool,
    /// The signed-in Discord account (`drydock_core::login`), mirrored for display.
    pub(in crate::ui) discord_session: Option<drydock_core::login::Session>,
    /// What the proxy says about signing in, once asked.
    pub(in crate::ui) login_offer: Option<LoginStatus>,
    /// `Ok(None)`: this build has no proxy, so there is nothing to sign in to.
    pub(in crate::ui) login_status_receiver: Option<Receiver<Result<Option<LoginStatus>, String>>>,
    /// A sign-in running in the browser, and how to call it off.
    pub(in crate::ui) login_receiver: Option<Receiver<Result<drydock_core::login::Session, String>>>,
    pub(in crate::ui) login_cancel: Arc<AtomicBool>,
    /// Its link, once the sign-in has one (filled from the sign-in's thread).
    pub(in crate::ui) login_link: Arc<Mutex<Option<LoginLink>>>,
    /// What stands before the app: the sign-in, until the user is in (see `LoginGate`).
    pub(in crate::ui) login_gate: LoginGate,
    /// Why the last sign-in failed, for the login screen.
    pub(in crate::ui) login_error: Option<String>,
    /// Whether the start-up work that needs the proxy has been started (it waits for the sign-in).
    pub(in crate::ui) online_work_started: bool,
    pub(in crate::ui) exit_for_update: bool,
    // Cloud tab (CloudRedirect): provider form + the background DLL download / OAuth sign-in.
    pub(in crate::ui) cloud: CloudForm,
    pub(in crate::ui) cloud_download_receiver: Option<Receiver<Result<DownloadedDll, String>>>,
    pub(in crate::ui) cloud_oauth_receiver: Option<Receiver<Result<cloud::CloudAuthorization, String>>>,
    pub(in crate::ui) cloud_oauth_cancel: Arc<AtomicBool>,
    pub(in crate::ui) cloud_oauth_link: Arc<Mutex<Option<LoginLink>>>,
    /// Cached CloudRedirect DLL state — `dll_status` hashes the file, so it is refreshed on page
    /// switches and after cloud actions rather than read from the render loop. `None` = no Steam root.
    /// App IDs with an unlock Lua actually present in `<steam>/config/stplug-in`.
    ///
    /// That folder is the ground truth for what is unlocked; `settings.added_apps` is only a record
    /// of what *this* installation added, and it is lost whenever the settings file is. Refreshed on
    /// page switches and after every add/remove, so the render loop never touches the disk.
    pub(in crate::ui) plugin_luas: std::collections::BTreeSet<u32>,
    /// Drydock's own copy of each added app's Lua + depot manifests, so an install can restore them
    /// after Steam has deleted its `depotcache` entries on uninstall.
    pub(in crate::ui) payload_store: AppPayloadStore,
    pub(in crate::ui) cloud_dll_status: Option<drydock_core::DllStatus>,
    /// Cached provider from the CloudRedirect `config.json`, refreshed alongside the DLL state.
    pub(in crate::ui) cloud_provider: Option<CloudProvider>,
    pub(in crate::ui) service_status: Option<SteamServiceStatus>,
    pub(in crate::ui) service_receiver: Option<Receiver<Result<ServiceOutcome, String>>>,
    /// The running service action put up `busy_label` itself, so it is the one to take it down.
    pub(in crate::ui) service_owns_busy_label: bool,
    // Native depot download: the active download/verify job (background thread → progress channel),
    // shown in the bottom Downloads bar. The pending queue lives in `settings.download_queue` (front
    // = current), so it persists across launches and auto-resumes.
    pub(in crate::ui) download_job: Option<DownloadJob>,
    /// The current download is paused (by the user, or stopped by an error) — its queue entry stays
    /// at the front so it can resume, but no thread is running.
    pub(in crate::ui) download_paused: bool,
    /// When a download stopped because of an error (not a user pause), the message to show.
    pub(in crate::ui) download_error: Option<String>,
    /// The most recent progress tick, kept so a paused download still shows its position in the bar.
    pub(in crate::ui) download_last: Option<DownloadProgress>,
    /// Set when the running thread is being cancelled only to immediately start a reordered front
    /// (activate a queued download, or send the active one back into the queue) — not a pause.
    pub(in crate::ui) download_switch_pending: bool,
    pub(in crate::ui) dynamic_refresh_receiver: Option<Receiver<DynamicStateSnapshot>>,
    /// Something the running scan reads has changed since it started, so its result is outdated.
    pub(in crate::ui) dynamic_refresh_stale: bool,
    pub(in crate::ui) uninstall_receiver: Option<Receiver<UninstallResult>>,
    // Completion wakes the UI. A running game must not keep the app repainting.
    launch_results: Vec<Receiver<Option<String>>>,
    pub(in crate::ui) cache_clear_receiver: Option<Receiver<Result<u64, String>>>,
    pub(in crate::ui) offline_mode: bool,
    pub(in crate::ui) page_history: Vec<Page>,
    pub(in crate::ui) focus_search_requested: bool,
    pub(in crate::ui) denuvo_visible_limit: usize,
    pub(in crate::ui) repacks_visible_limit: usize,
    pub(in crate::ui) library_filter: String,
    pub(in crate::ui) download_cancel_remove: bool,
    pub(in crate::ui) status_detail_open: bool,
    pub(in crate::ui) setup_hint_dismissed: bool,
    pub(in crate::ui) manual_update_check: bool,
    gate_update_requested: bool,
    pub(in crate::ui) pending_confirm: Option<ConfirmAction>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) enum ConfirmAction {
    RelinkExecutable(u32),
    RecreateDownloadFolder(u32, PathBuf),
    ClearCache,
    DiscardBrokenSettings,
    UninstallSteamService,
    RestartSteam,
}

pub(in crate::ui) type UninstallResult = (u32, String, Result<(), String>);

pub(in crate::ui) struct DynamicStateSnapshot {
    pub(in crate::ui) cloud_dll_status: Option<drydock_core::DllStatus>,
    pub(in crate::ui) cloud_provider: Option<CloudProvider>,
    pub(in crate::ui) plugin_luas: std::collections::BTreeSet<u32>,
    pub(in crate::ui) manifests: Option<Vec<SteamManifest>>,
    pub(in crate::ui) steam_running: bool,
}

/// Outcome of the pre-activation folder check: the verified install root, and whether crack/HV
/// artifacts must be removed before a request code is generated.
pub(in crate::ui) enum ActivationCheck {
    Ready { root: PathBuf },
    NeedsRemoval { root: PathBuf, files: Vec<PathBuf> },
}

/// Why a background step that locates a game by its executable stopped.
pub(in crate::ui) enum StepError {
    /// Steam lists no launch executable for `app_id`, and none the user picked is in `folder`: the
    /// user is asked to pick the game's `.exe` there, and the step runs again.
    NeedsExecutable {
        app_id: u32,
        folder: PathBuf,
    },
    Failed(String),
}

impl From<String> for StepError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// A step waiting for the user to pick the game's executable (see [`StepError::NeedsExecutable`]).
pub(in crate::ui) struct ExecutablePick {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) folder: PathBuf,
    pub(in crate::ui) retry: PickRetry,
}

/// What runs again once the executable is picked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum PickRetry {
    SteamActivation,
    UbisoftActivation,
    AddGame,
}

/// A crack waiting for the user to confirm the game's exe (`crack_exe_window`): no file is placed
/// before they do, because a crack beside the wrong exe never reaches the game.
pub(in crate::ui) struct CrackPlan {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) name: String,
    pub(in crate::ui) target: CrackTarget,
    /// The exe the crack goes next to, found or chosen; `None` until the user chooses one.
    pub(in crate::ui) exe: Option<GameExe>,
}

/// Where a confirmed crack goes.
pub(in crate::ui) enum CrackTarget {
    /// Into the installed game's folder; another exe is chosen with a file picker there.
    Folder(PathBuf),
    /// Into a ZIP, for a game that is not installed here: the exes come from its depot file list,
    /// and the depot package already fetched for that is handed on to the crack.
    Zip {
        path: PathBuf,
        exes: Vec<String>,
        data: Box<DepotData>,
    },
}

/// Result of the Ubisoft "prepare" step: the activation code to paste into a ticket, and the exe
/// directory the response token's `token.ini` will be installed into.
pub(in crate::ui) struct UbisoftPrepared {
    pub(in crate::ui) root: PathBuf,
    pub(in crate::ui) activation_code: String,
    pub(in crate::ui) exe_dir: PathBuf,
}

/// State for the "crack files found" prompt: the app and verified root, and the paths to delete.
pub(in crate::ui) struct PendingCrack {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) root: PathBuf,
    pub(in crate::ui) files: Vec<PathBuf>,
}

/// Cloud-tab form state: the selected CloudRedirect provider and its path/credential fields.
pub(in crate::ui) struct CloudForm {
    pub(in crate::ui) provider: CloudProvider,
    pub(in crate::ui) folder_path: String,
    pub(in crate::ui) local_path: String,
    pub(in crate::ui) account_id: String,
    pub(in crate::ui) endpoint: String,
    pub(in crate::ui) region: String,
    pub(in crate::ui) access_key_id: String,
    pub(in crate::ui) secret_access_key: String,
    pub(in crate::ui) bucket: String,
    pub(in crate::ui) key_prefix: String,
}

impl Default for CloudForm {
    fn default() -> Self {
        Self {
            provider: CloudProvider::Folder,
            folder_path: String::new(),
            local_path: String::new(),
            account_id: String::new(),
            endpoint: String::new(),
            region: String::new(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            bucket: String::new(),
            key_prefix: String::new(),
        }
    }
}

impl CloudForm {
    /// The file-based settings to persist, or `None` for OAuth providers (those go through the
    /// browser sign-in, which writes the token file and settings itself).
    fn to_settings(&self) -> Option<CloudSettings> {
        let credentials = S3Credentials {
            account_id: self.account_id.trim().to_owned(),
            endpoint: self.endpoint.trim().to_owned(),
            region: self.region.trim().to_owned(),
            access_key_id: self.access_key_id.trim().to_owned(),
            secret_access_key: self.secret_access_key.clone(),
            bucket: self.bucket.trim().to_owned(),
            key_prefix: self.key_prefix.trim().to_owned(),
        };
        match self.provider {
            CloudProvider::LocalOnly => Some(CloudSettings::LocalOnly {
                path: self.local_path.trim().to_owned(),
            }),
            CloudProvider::Folder => Some(CloudSettings::Folder {
                path: self.folder_path.trim().to_owned(),
            }),
            CloudProvider::R2 => Some(CloudSettings::R2(credentials)),
            CloudProvider::S3 => Some(CloudSettings::S3(credentials)),
            CloudProvider::GoogleDrive | CloudProvider::OneDrive => None,
        }
    }
}

/// Result of a Steam Service background operation, applied on the UI thread.
pub(in crate::ui) enum ServiceOutcome {
    /// A status refresh or a completed (re)install; carries the new state.
    Status {
        status: SteamServiceStatus,
        note: String,
    },
    /// An app's unlock files were installed; persist them in settings. `files` is empty when only
    /// manifests were added, which keeps the Lua already recorded.
    Added {
        app_id: u32,
        files: Vec<String>,
        note: String,
        source: UnlockSource,
    },
    /// An app's Lua unlock files were removed; drop it from settings.
    Removed { app_id: u32, note: String },
}

impl DrydockApp {
    pub fn new(context: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&context.egui_ctx);
        install_style(&context.egui_ctx);

        let (paths, path_warning) = match PortablePaths::discover() {
            Ok(paths) => (paths, None),
            Err(error) => (
                PortablePaths::at("."),
                Some(format!(
                    "Portable paths could not be discovered ({error}); falling back to the current directory."
                )),
            ),
        };
        Self::from_paths(context.egui_ctx.clone(), paths, path_warning, true)
    }

    pub(in crate::ui) fn from_paths(
        egui_ctx: egui::Context,
        paths: PortablePaths,
        path_warning: Option<String>,
        run_startup_tasks: bool,
    ) -> Self {
        if run_startup_tasks {
            // Reclaim long-untouched cache files before anything repopulates them. Both caches grow one
            // file per app/artwork the user ever looked at and had no eviction at all, so on a
            // long-running install they only ever got bigger. Off the render path, on a detached thread:
            // it is pure disk housekeeping and nothing waits for it.
            let cache_dir = paths.cache_dir();
            std::thread::spawn(move || {
                crate::image_cache::DiskImageCache::sweep(&cache_dir);
                SteamStoreClient::sweep_stale_cache(&cache_dir.join("store-details"));
            });
            egui_extras::install_image_loaders(&egui_ctx);
            // A persistent disk cache for the storefront/library CDN images, registered after egui's
            // default HTTP loader so it takes priority (egui tries the most recently added bytes loader
            // first). Cached art is then served from disk on later frames and launches instead of being
            // downloaded again.
            egui_ctx.add_bytes_loader(std::sync::Arc::new(crate::image_cache::DiskImageCache::new(
                &paths.cache_dir(),
            )));
            egui_ctx.options_mut(|options| options.reduce_texture_memory = true);
        }
        let image_textures = Arc::new(crate::image_cache::VisibleTextureLoader::default());
        if run_startup_tasks {
            egui_ctx.add_texture_loader(image_textures.clone());
        }
        // Recovering load: a corrupt/half-written settings file falls back to the `.bak` copy, and a
        // file that cannot be salvaged is moved aside rather than silently replaced by defaults —
        // otherwise the next save would wipe `added_apps` / `installed_games` / `launch_paths`.
        let (settings, load_outcome) = Settings::load_recovering(&paths.settings_file());
        let settings_read_only = !load_outcome.save_is_safe();
        // Proxy, signing secret and update channel come from the build (or, for development, the
        // `DRYDOCK_*` environment variables). The settings file still carries the old self-hosting
        // fields for compatibility, but they are no longer applied: with no page left to see or
        // clear them, a stale entry would silently point the app at the wrong proxy for good.
        let (mut status, mut status_error) = match &load_outcome {
            LoadOutcome::Loaded => (String::from("Ready"), false),
            LoadOutcome::RecoveredFromBackup { reason } => {
                (format!("Settings recovered from the backup: {reason}"), true)
            }
            LoadOutcome::Quarantined { reason, quarantined } => (
                format!(
                    "Settings were unreadable ({reason}). The file was kept at {} and {product} started with \
                     defaults — saving is disabled so nothing is overwritten. Use Settings ▸ DISCARD \
                     BROKEN SETTINGS once you have checked it.",
                    quarantined.display(),
                    product = BRAND.name
                ),
                true,
            ),
            LoadOutcome::Unreadable { reason } => (
                format!(
                    "Settings could not be read ({reason}). Saving is disabled so your library is not \
                     overwritten — close {product}, fix the file, and start again.",
                    product = BRAND.name
                ),
                true,
            ),
        };
        if let Some(warning) = path_warning {
            status = warning;
            status_error = true;
        }
        let configured = path_if_present(&settings.steam_directory);
        let steam = discover_steam(configured);
        let manifests = match load_manifests(&steam) {
            Ok(manifests) => manifests,
            Err(error) => {
                status = format!("Steam library could not be read: {error}");
                status_error = true;
                Vec::new()
            }
        };
        let steam_directory_draft = steam.root.as_ref().map_or_else(
            || settings.steam_directory.clone(),
            |path| path.display().to_string(),
        );
        let games_directory_draft = settings.games_directory.clone();
        let wine_executable_draft = settings.wine_executable.clone();
        let conflicts = detect_conflicting_software(steam.root.as_deref());
        // Prefer the cached Ryuu game list; otherwise show the small embedded catalog instantly
        // while the full list is fetched in the background.
        let catalog = load_catalog_apps(&paths.cache_dir().join("games.json"))
            .ok()
            .filter(|apps| !apps.is_empty())
            .or_else(|| AppCatalog::embedded().ok().map(|catalog| catalog.apps))
            .unwrap_or_else(|| {
                manifests
                    .iter()
                    .map(|manifest| CatalogApp {
                        app_id: manifest.app_id,
                        name: manifest.name.clone(),
                        drm: false,
                        tags: Vec::new(),
                    })
                    .collect()
            });

        // Built before the struct literal, which moves `paths`.
        let payload_store = AppPayloadStore::new(&paths.settings_dir());
        let header_resolver = HeaderResolver::new(paths.cache_dir().join("store-details"), egui_ctx.clone());
        let mut app = Self {
            ctx: egui_ctx,
            image_textures,
            page: Page::Home,
            last_page: Page::Home,
            last_service_check: None,
            guide_flow: GuideFlow::Activation,
            paths,
            settings,
            settings_read_only,
            steam,
            conflicts,
            manifests,
            catalog: Arc::new(catalog),
            search_index: None,
            search_index_receiver: None,
            catalog_by_id: HashMap::new(),
            denuvo_catalog_indices: Vec::new(),
            repack_catalog_indices: Vec::new(),
            fix_status_cache: HashMap::new(),
            header_resolver,
            catalog_receiver: None,
            catalog_refresh_manual: false,
            denuvo_appids: std::collections::HashSet::new(),
            denuvo_loaded: false,
            denuvo_receiver: None,
            fixes: Vec::new(),
            fixes_loaded: false,
            fixes_receiver: None,
            repacks: Vec::new(),
            repacks_loaded: false,
            repacks_receiver: None,
            repack_filter: RepackFilter::Any,
            fix_filter: FixFilter::Any,
            available_repackers: Vec::new(),
            repackers_by_app: std::collections::HashMap::new(),
            fix_flags_by_app: std::collections::HashSet::new(),
            // At most one full game-list refresh per 5 minutes, and 30 unlock downloads (Lua and
            // manifests) per minute, so a single user cannot hammer the providers.
            catalog_limiter: RateLimiter::new(1, Duration::from_secs(5 * 60)),
            download_limiter: RateLimiter::new(30, Duration::from_secs(60)),
            search: String::new(),
            steam_directory_draft,
            games_directory_draft,
            wine_executable_draft,
            validated_steam_path: None,
            validated_games_path: None,
            library_cache: Vec::new(),
            library_dirty: true,
            launch_warned: HashSet::new(),
            manifest_guard_receiver: None,
            manifest_fetch_attempted: HashSet::new(),
            unlock_writes: Arc::default(),
            last_manifest_check: None,
            steam_was_running: is_steam_running(),
            selected_app: None,
            library_selected: None,
            add_game_folder: None,
            add_game_search: String::new(),
            add_game_receiver: None,
            download_install_receiver: Vec::new(),
            language_options: None,
            language_directory: None,
            language_selection: String::new(),
            tools_language_path: String::new(),
            emu_appid: String::new(),
            emu_loader_winmm: false,
            emu_arch: EmuArch::Auto,
            emu_reframework: false,
            emu_receiver: None,
            crack_plan: None,
            crack_plan_receiver: None,
            pending_exe_pick: None,
            status,
            status_error,
            background_action: None,
            fix_apply_app: None,
            pending_fixes: Default::default(),
            busy_label: None,
            details_app_id: None,
            store_details: None,
            store_receiver: None,
            store_loading: false,
            store_tab: StoreTab::default(),
            store_view: StoreView::default(),
            source_picker: None,
            hubcap_key: None,
            hubcap_key_draft: String::new(),
            hubcap_usage: None,
            hubcap_check: None,
            proxy_catalog: Arc::new(Vec::new()),
            hubcap_catalog: Arc::new(Vec::new()),
            hubcap_catalog_receiver: None,
            featured: None,
            featured_loading: false,
            featured_error: None,
            featured_receiver: None,
            screenshot_index: 0,
            activation_request_code: String::new(),
            activation_search: String::new(),
            activation_path: String::new(),
            activation_root: None,
            activation_check_app: None,
            activation_check_receiver: None,
            activation_remove_receiver: None,
            activation_verify: None,
            pending_crack: None,
            activation_provider: ActivationProvider::default(),
            ubisoft_prepare_receiver: None,
            ubisoft_activation_code: String::new(),
            ubisoft_exe_dir: None,
            activation_receiver: None,
            activation_verify_receiver: None,
            verified_entitlement: None,
            entitlement_success_app: None,
            about_open: false,
            response_code: std::array::from_fn(|_| String::new()),
            update_receiver: None,
            pending_update: None,
            update_prompt_open: false,
            discord_session: None,
            login_offer: None,
            login_status_receiver: None,
            login_receiver: None,
            login_cancel: Arc::new(AtomicBool::new(false)),
            login_link: Arc::new(Mutex::new(None)),
            login_gate: LoginGate::Checking,
            login_error: None,
            online_work_started: false,
            exit_for_update: false,
            cloud: CloudForm::default(),
            cloud_download_receiver: None,
            cloud_oauth_receiver: None,
            cloud_oauth_cancel: Arc::new(AtomicBool::new(false)),
            cloud_oauth_link: Arc::new(Mutex::new(None)),
            plugin_luas: std::collections::BTreeSet::new(),
            payload_store,
            cloud_dll_status: None,
            cloud_provider: None,
            service_status: None,
            service_receiver: None,
            service_owns_busy_label: false,
            download_job: None,
            download_paused: false,
            download_error: None,
            download_last: None,
            download_switch_pending: false,
            dynamic_refresh_receiver: None,
            dynamic_refresh_stale: false,
            uninstall_receiver: None,
            launch_results: Vec::new(),
            cache_clear_receiver: None,
            offline_mode: false,
            page_history: Vec::new(),
            focus_search_requested: false,
            denuvo_visible_limit: 200,
            repacks_visible_limit: 200,
            library_filter: String::new(),
            download_cancel_remove: false,
            status_detail_open: false,
            setup_hint_dismissed: false,
            manual_update_check: false,
            gate_update_requested: false,
            pending_confirm: None,
        };
        if run_startup_tasks {
            app.release_old_update_blocks();
            app.recompute_tags();
            // Nothing that talks to the proxy starts before the sign-in (`open_app`); first the proxy is
            // asked whether it wants one. A session saved by an earlier start comes back here, and with it
            // the login screen is skipped.
            app.discord_session = drydock_core::login::load_session(&drydock_core::login::session_path(
                &app.paths.settings_dir(),
            ));
            app.start_login_status_check();
            // Only needs GitHub, so it does not wait for the sign-in: when that is what is broken, the
            // update is the way out.
            app.start_update_check();
        }
        app.store_view = StoreView::from_settings(app.settings.store_list_view);
        // The catalogue as the proxy lists it; with a Hubcap key, its library joins it.
        app.proxy_catalog = Arc::clone(&app.catalog);
        app.hubcap_key =
            drydock_core::hubcap::load_key(&drydock_core::hubcap::key_path(&app.paths.settings_dir()));
        if app.hubcap_key.is_some() {
            app.hubcap_catalog = Arc::new(load_hubcap_catalog(&app.paths.cache_dir()));
            app.apply_catalog();
        }
        app
    }

    /// Spawns `work` on a background thread and wakes the UI immediately once its result is sent.
    pub(in crate::ui) fn spawn_with_repaint<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Receiver<T> {
        let (sender, receiver) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = work();
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        receiver
    }

    /// Rebuilds O(1) catalog lookup maps, sorted tab indices, and the background search index.
    pub(in crate::ui) fn recompute_tags(&mut self) {
        self.rebuild_search_index();
        self.catalog_by_id = self
            .catalog
            .iter()
            .enumerate()
            .map(|(index, app)| (app.app_id, index))
            .collect();
        self.rebuild_denuvo_catalog_indices();
        self.rebuild_repack_catalog_indices();
        self.library_dirty = true;
    }

    pub(in crate::ui) fn rebuild_denuvo_catalog_indices(&mut self) {
        let mut indices: Vec<usize> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.denuvo_appids.contains(&entry.app_id))
            .map(|(index, _)| index)
            .collect();
        indices.sort_by_cached_key(|&index| self.catalog[index].name.to_lowercase());
        self.denuvo_catalog_indices = indices;
    }

    pub(in crate::ui) fn rebuild_repack_catalog_indices(&mut self) {
        let mut indices: Vec<usize> = self
            .catalog
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.repackers_by_app.contains_key(&entry.app_id))
            .map(|(index, _)| index)
            .collect();
        indices.sort_by_cached_key(|&index| self.catalog[index].name.to_lowercase());
        self.repack_catalog_indices = indices;
    }

    /// Builds the search index of the current catalogue on another thread: it takes about a tenth
    /// of a second for the full list, which the interface should not stall for. Until it arrives
    /// the search boxes say they are getting ready rather than scanning the list themselves.
    pub(in crate::ui) fn rebuild_search_index(&mut self) {
        let catalog = Arc::clone(&self.catalog);
        self.search_index_receiver = Some(self.spawn_with_repaint(move || {
            let index = SearchIndex::new(catalog.iter().map(|app| (app.name.as_str(), app.app_id)));
            (catalog, index)
        }));
    }

    pub(in crate::ui) fn poll_search_index(&mut self) {
        let Some(receiver) = self.search_index_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok((catalog, index)) => {
                self.search_index_receiver = None;
                self.search_index = Some((catalog, Arc::new(index)));
            }
            Err(TryRecvError::Disconnected) => self.search_index_receiver = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    /// The search index, if the one built is for the catalogue shown now.
    pub(in crate::ui) fn current_search_index(&self) -> Option<&SearchIndex> {
        index_for(&self.search_index, &self.catalog)
    }

    pub(in crate::ui) fn start_catalog_refresh(&mut self, force: bool) {
        if self.offline_mode {
            return;
        }
        if self.catalog_receiver.is_some() {
            return;
        }
        // The list is kept for an hour; only a forced refresh bypasses that window. The
        // schema suffix invalidates caches written before the drm/tags fields were added.
        let marker = self.paths.cache_dir().join("catalog-refresh.marker");
        let marker_value = catalog_refresh_marker_value();
        if !force && refresh_marker_is_current(&marker, &marker_value, CATALOG_REFRESH_COOLDOWN) {
            return;
        }
        self.catalog_refresh_manual = force;
        self.catalog_receiver = Some(self.spawn_with_repaint(|| {
            ProxyClient::new()
                .and_then(|client| client.fetch_catalog())
                .map_err(|error| error.to_string())
        }));
    }

    /// The catalogue shown: the proxy's, plus — with a Hubcap key — the apps only Hubcap has.
    pub(in crate::ui) fn apply_catalog(&mut self) {
        if self.hubcap_key.is_none() || self.hubcap_catalog.is_empty() {
            if !Arc::ptr_eq(&self.catalog, &self.proxy_catalog) {
                self.catalog = Arc::clone(&self.proxy_catalog);
                self.recompute_tags();
            }
            return;
        }
        let merged = merged_catalog(&self.proxy_catalog, &self.hubcap_catalog);
        if merged != *self.catalog {
            self.catalog = Arc::new(merged);
            self.recompute_tags();
        }
    }

    /// Fetches Hubcap's library once a day while a key is saved; it costs nothing of the allowance.
    pub(in crate::ui) fn start_hubcap_catalog_refresh(&mut self, force: bool) {
        if self.offline_mode {
            return;
        }
        let Some(key) = self.hubcap_key.clone() else {
            return;
        };
        if self.hubcap_catalog_receiver.is_some() {
            return;
        }
        let marker = self.paths.cache_dir().join("hubcap-library.marker");
        if !force
            && !self.hubcap_catalog.is_empty()
            && refresh_marker_is_current(&marker, HUBCAP_CATALOG_MARKER, HUBCAP_CATALOG_REFRESH)
        {
            return;
        }
        self.hubcap_catalog_receiver = Some(self.spawn_with_repaint(move || {
            HubcapClient::new(&key)
                .and_then(|hubcap| hubcap.library())
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_hubcap_catalog(&mut self) {
        let Some(receiver) = self.hubcap_catalog_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.hubcap_catalog_receiver = None;
                match result {
                    // A key removed while the list loaded: it is not wanted any more.
                    Ok(_) if self.hubcap_key.is_none() => {}
                    Ok(apps) => {
                        let _ = save_hubcap_catalog(&self.paths.cache_dir(), &apps);
                        self.hubcap_catalog = Arc::new(apps);
                        self.apply_catalog();
                    }
                    Err(error) => {
                        self.status = format!("Hubcap Manifest's game list could not be loaded: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => self.hubcap_catalog_receiver = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Checks a Hubcap key with Hubcap — the one being added (`Some`), or else the saved one, for the
    /// line in Settings. Asking what is left of the day costs nothing.
    pub(in crate::ui) fn start_hubcap_check(&mut self, adding: Option<String>) {
        if !self.require_online() {
            return;
        }
        let Some(key) = adding.clone().or_else(|| self.hubcap_key.clone()) else {
            return;
        };
        if self.hubcap_check.is_some() {
            return;
        }
        self.hubcap_check = Some(self.spawn_with_repaint(move || {
            let result = HubcapClient::new(&key)
                .and_then(|hubcap| hubcap.usage())
                .map_err(|error| error.to_string());
            (adding, result)
        }));
    }

    pub(in crate::ui) fn poll_hubcap_check(&mut self) {
        let Some(receiver) = self.hubcap_check.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok((adding, result)) => {
                self.hubcap_check = None;
                match (adding, result) {
                    (Some(key), Ok(usage)) => {
                        let path = drydock_core::hubcap::key_path(&self.paths.settings_dir());
                        if let Err(error) = drydock_core::hubcap::save_key(&path, &key) {
                            self.status = format!("The Hubcap Manifest key could not be saved: {error}");
                            self.status_error = true;
                            return;
                        }
                        self.hubcap_key = Some(key);
                        self.hubcap_key_draft.clear();
                        self.hubcap_usage = Some(Ok(usage));
                        self.status = format!(
                            "Hubcap Manifest key saved — {} of {} downloads left today",
                            usage.remaining, usage.limit
                        );
                        self.status_error = false;
                        self.start_hubcap_catalog_refresh(true);
                    }
                    (Some(_), Err(error)) => {
                        self.status = format!("The key was not saved: {error}");
                        self.status_error = true;
                    }
                    (None, result) => self.hubcap_usage = Some(result),
                }
            }
            Err(TryRecvError::Disconnected) => self.hubcap_check = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    pub(in crate::ui) fn poll_catalog_refresh(&mut self) {
        let Some(receiver) = self.catalog_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.catalog_receiver = None;
                let manual = std::mem::take(&mut self.catalog_refresh_manual);
                match result {
                    Ok(apps) if !apps.is_empty() => {
                        let marker = self.paths.cache_dir().join("catalog-refresh.marker");
                        if let Some(parent) = marker.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::write(&marker, catalog_refresh_marker_value());
                        let changed = apps != *self.proxy_catalog;
                        self.proxy_catalog = Arc::new(apps);
                        self.apply_catalog();
                        // The proxy's list alone is cached: Hubcap's is kept apart, and goes with its key.
                        if let Err(error) =
                            save_catalog_apps(&self.paths.cache_dir().join("games.json"), &self.proxy_catalog)
                        {
                            self.status = format!("The refreshed game list could not be cached: {error}");
                            self.status_error = true;
                        } else if changed || manual {
                            self.status = format!("Game list updated: {} games", self.catalog.len());
                            self.status_error = false;
                        }
                    }
                    Ok(_) => {
                        if manual {
                            self.status = "The game list refresh returned no games.".into();
                            self.status_error = true;
                        }
                    }
                    Err(error) => {
                        if manual {
                            self.status = format!("Game list refresh failed: {error}");
                            self.status_error = true;
                        }
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.catalog_receiver = None;
                if std::mem::take(&mut self.catalog_refresh_manual) {
                    self.status = "Game list refresh ended unexpectedly.".into();
                    self.status_error = true;
                }
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Whether an app needs activation, i.e. actively uses Denuvo (Steam "Denuvo Watch" curator).
    /// `None` only while the list is still loading; once loaded the answer is complete for every
    /// app, so the filter needs no per-card probing.
    pub(in crate::ui) fn needs_activation(&self, app_id: u32) -> Option<bool> {
        self.denuvo_loaded.then(|| self.denuvo_appids.contains(&app_id))
    }

    /// Fetches the "Denuvo Watch" curator list in the background (cached for a day). Falls back to
    /// any cached list if the network fetch fails, so the filter still works offline.
    pub(in crate::ui) fn start_denuvo_refresh(&mut self, force: bool) {
        if self.offline_mode {
            return;
        }
        if self.denuvo_receiver.is_some() {
            return;
        }
        let cache_path = self.paths.cache_dir().join("denuvo-appids.json");
        self.denuvo_receiver = Some(self.spawn_with_repaint(move || fetch_denuvo_appids(&cache_path, force)));
    }

    pub(in crate::ui) fn poll_denuvo_refresh(&mut self) {
        let Some(receiver) = self.denuvo_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.denuvo_receiver = None;
                match result {
                    Ok(appids) => {
                        self.denuvo_appids = appids.into_iter().collect();
                        self.denuvo_loaded = true;
                        self.rebuild_denuvo_catalog_indices();
                    }
                    Err(error) => {
                        // Mark as loaded so the filter is usable (as an empty set) rather than
                        // stuck on "loading"; surface the reason in the status line.
                        self.denuvo_loaded = true;
                        self.status = format!("Denuvo list unavailable: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.denuvo_receiver = None,
        }
    }

    /// Loads the GitHub "Denuvo" fixes in the background (the DepotBox "online fix" API was removed —
    /// Drydock now only offers the build-locked Denuvo fixes from the MFB repo).
    pub(in crate::ui) fn start_fixes_refresh(&mut self) {
        if self.offline_mode {
            return;
        }
        // A product that offers neither the Denuvo fix nor the cracked version never needs the list.
        if self.fixes_receiver.is_some() || !BRAND.features.uses_fix_list() {
            return;
        }
        self.fixes_receiver = Some(self.spawn_with_repaint(|| -> Result<Vec<FixEntry>, String> {
            let client = ProxyClient::new().map_err(|error| error.to_string())?;
            let mut fixes: Vec<FixEntry> = client
                .denuvo_fixes()
                .map_err(|error| error.to_string())?
                .fixes
                .into_iter()
                .map(|(app_id, denuvo_fix)| FixEntry {
                    app_id,
                    name: String::new(),
                    denuvo: Some(denuvo_fix),
                })
                .collect();
            fixes.sort_by_key(|fix| fix.app_id);
            Ok(fixes)
        }));
    }

    pub(in crate::ui) fn poll_fixes_refresh(&mut self) {
        let Some(receiver) = self.fixes_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.fixes_receiver = None;
                match result {
                    Ok(fixes) => {
                        self.fixes = fixes;
                        self.fixes_loaded = true;
                        self.rebuild_fix_index();
                    }
                    Err(error) => {
                        self.fixes_loaded = true;
                        self.status = format!("Fix list unavailable: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.fixes_receiver = None,
        }
    }

    pub(in crate::ui) fn start_repacks_refresh(&mut self) {
        if self.offline_mode {
            return;
        }
        if self.repacks_receiver.is_some() || !BRAND.features.repacks {
            return;
        }
        self.repacks_receiver = Some(self.spawn_with_repaint(|| {
            ProxyClient::new()
                .and_then(|client| client.repacks())
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_repacks_refresh(&mut self) {
        let Some(receiver) = self.repacks_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.repacks_receiver = None;
                match result {
                    Ok(repacks) => {
                        self.repacks = repacks;
                        self.repacks_loaded = true;
                        self.rebuild_repack_index();
                    }
                    Err(error) => {
                        self.repacks_loaded = true;
                        self.status = format!("Repack list unavailable: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.repacks_receiver = None,
        }
    }

    /// The available repack sources for an app, if any.
    pub(in crate::ui) fn repack_for(&self, app_id: u32) -> Option<&RepackApp> {
        self.repacks.iter().find(|repack| repack.app_id == app_id)
    }

    /// The available fix for an app, if any.
    pub(in crate::ui) fn fix_for(&self, app_id: u32) -> Option<&FixEntry> {
        self.fixes.iter().find(|fix| fix.app_id == app_id)
    }

    /// Rebuilds the repack lookup (app -> repacker names) and the distinct-repacker list the Home
    /// filter dropdown offers. Called whenever the repack list is (re)loaded.
    pub(in crate::ui) fn rebuild_repack_index(&mut self) {
        let mut by_app = std::collections::HashMap::with_capacity(self.repacks.len());
        let mut names = std::collections::BTreeSet::new();
        for repack in &self.repacks {
            let mut lowered = Vec::with_capacity(repack.sources.len());
            for source in &repack.sources {
                names.insert(source.repacker.clone());
                lowered.push(source.repacker.to_lowercase());
            }
            by_app.insert(repack.app_id, lowered);
        }
        self.repackers_by_app = by_app;
        self.available_repackers = names.into_iter().collect();
        self.rebuild_repack_catalog_indices();
        // Drop a now-missing repacker selection so the filter can never point at nothing.
        if let RepackFilter::Repacker(name) = &self.repack_filter
            && !self.available_repackers.iter().any(|entry| entry == name)
        {
            self.repack_filter = RepackFilter::Any;
        }
    }

    /// Rebuilds the fix lookup (the set of apps with a Denuvo fix available). Called on fix reload.
    pub(in crate::ui) fn rebuild_fix_index(&mut self) {
        self.fix_flags_by_app = self
            .fixes
            .iter()
            .filter(|fix| fix.denuvo.is_some())
            .map(|fix| fix.app_id)
            .collect();
        self.fix_status_cache.clear();
        self.library_dirty = true;
    }

    /// Lifts the Steam update blocks earlier Drydock versions set (see [`release_update_blocks`]).
    /// Runs at start-up and whenever the Steam library is read again, and only speaks up in the
    /// status line when it changed something or could not.
    pub(in crate::ui) fn release_old_update_blocks(&mut self) {
        let lua_apps = self
            .steam
            .root
            .as_deref()
            .map(installed_app_luas)
            .unwrap_or_default();
        let recorded_before = self.settings.legacy_update_blocks.len();
        let release = release_update_blocks(
            &self.manifests,
            &lua_apps,
            &mut self.settings.legacy_update_blocks,
        );
        if self.settings.legacy_update_blocks.len() != recorded_before {
            // What is not saved now is simply found writable, and forgotten, next time.
            let _ = self.write_settings();
        }
        if let Some((app_id, error)) = release.failed.first() {
            self.status = format!(
                "The old Steam update block of {} game(s) could not be lifted (App {app_id}: {error}). \
                 {product} tries again at the next start.",
                release.failed.len(),
                product = BRAND.name
            );
            self.status_error = true;
        } else if !release.released.is_empty() && !self.status_error {
            self.status = format!(
                "Steam can update {} game(s) again: the update block older {product} versions set was lifted.",
                release.released.len(),
                product = BRAND.name
            );
        }
    }

    /// Looks for a newer release in the background — at every start, without holding anything up.
    /// A verified download ends in the update dialog; nothing installs without the user's word.
    pub(in crate::ui) fn start_update_check(&mut self) {
        if self.offline_mode {
            return;
        }
        if self.pending_update.is_some() || self.update_receiver.is_some() || !AppUpdater::can_self_update() {
            return;
        }
        self.update_receiver = Some(self.spawn_with_repaint(|| {
            AppUpdater::new()
                .and_then(|updater| updater.prepare_update())
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_update(&mut self) {
        let Some(receiver) = self.update_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.update_receiver = None;
                let manual = std::mem::take(&mut self.manual_update_check);
                match result {
                    // Installing closes the app, so it waits for the user's word (see
                    // `update_prompt_window`) instead of starting on its own.
                    Ok(Some(update)) => {
                        self.status = format!(
                            "{product} {} is ready to install",
                            update.version,
                            product = BRAND.name
                        );
                        self.status_error = false;
                        self.pending_update = Some(update);
                        self.update_prompt_open = true;
                    }
                    // Up to date: report only when the user asked manually; stay quiet on startup.
                    Ok(None) => {
                        if manual {
                            self.status = format!("You are up to date (v{APP_VERSION})");
                            self.status_error = false;
                        }
                    }
                    Err(error) => {
                        self.status = format!("Could not check for updates: {error}");
                        self.status_error = manual;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.update_receiver = None;
                if std::mem::take(&mut self.manual_update_check) {
                    self.status = "Update check ended unexpectedly.".into();
                    self.status_error = true;
                }
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Hands over to the pending update: the staged binary waits for this process to exit, puts
    /// itself in place and starts again.
    pub(in crate::ui) fn install_pending_update(&mut self) {
        self.update_prompt_open = false;
        let Some(update) = self.pending_update.as_ref() else {
            return;
        };
        match AppUpdater::launch(update) {
            Ok(()) => {
                self.status = format!("Installing {product} {}…", update.version, product = BRAND.name);
                self.status_error = false;
                self.exit_for_update = true;
            }
            Err(error) => {
                self.status = format!("Update could not be started: {error}");
                self.status_error = true;
            }
        }
    }

    pub(in crate::ui) fn restart_steam_in_background(&mut self) {
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.background_action.is_some() {
            return;
        }

        self.busy_label = Some("Restarting Steam…".into());
        self.background_action = Some(self.spawn_with_repaint(move || {
            restart_steam(&root)
                .map(|()| "Steam restarted".to_owned())
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_background_action(&mut self) {
        let Some(receiver) = self.background_action.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.background_action = None;
                self.busy_label = None;
                let fixed = self.fix_apply_app.take();
                self.fix_status_cache.clear();
                match result {
                    Ok(status) => {
                        self.status = status;
                        self.status_error = false;
                        if let Some(app_id) = fixed {
                            self.record_fix_applied(app_id);
                        }
                    }
                    Err(error) => {
                        self.status = error;
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.background_action = None;
                self.busy_label = None;
                self.fix_apply_app = None;
                self.status = "The background action ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Notes that a game now runs on its fix's unlock — the cracked version — so the Library offers
    /// re-applying the fix first and warns before an update replaces it.
    pub(in crate::ui) fn record_fix_applied(&mut self, app_id: u32) {
        let state = self.settings.added_apps.entry(app_id).or_default();
        state.source = Some(UnlockSource::Cracked);
        state.files.insert(format!("{app_id}.lua"), String::new());
        if self.persist_settings().is_err() {
            self.status_error = true;
        }
        self.fix_status_cache.clear();
        self.library_dirty = true;
        self.refresh_plugin_luas();
    }

    /// Applies the fix a cracked download is waiting for, once nothing else runs in the background.
    pub(in crate::ui) fn apply_pending_fix(&mut self) {
        if self.offline_mode {
            return;
        }
        if self.background_action.is_some() || self.uninstall_receiver.is_some() || !self.fixes_loaded {
            return;
        }
        let Some((app_id, root)) = self.pending_fixes.pop_front() else {
            return;
        };
        if !self.pending_fixes.is_empty() {
            self.ctx.request_repaint();
        }
        // Never fall back to another copy if the user moved or replaced this install.
        if !self
            .settings
            .installed_games
            .get(&app_id)
            .is_some_and(|game| game.cracked && Path::new(&game.install_dir) == root)
        {
            self.status = format!(
                "Skipped the pending fix because the installation of {} changed.",
                self.app_display_name(app_id)
            );
            self.status_error = true;
            return;
        }
        if self.fix_for(app_id).is_some() {
            self.apply_fix_in(app_id, root);
        } else {
            self.status = format!(
                "The cracked version of {} is downloaded, but no fix is offered for it any more.",
                self.app_display_name(app_id)
            );
            self.status_error = true;
        }
    }

    /// Refreshes the Steam Service status in the background (remote manifest + local files). Not on a
    /// platform the service cannot run on, where checking would only download its Windows DLLs.
    pub(in crate::ui) fn refresh_service_status(&mut self) {
        if self.offline_mode {
            return;
        }
        if !STEAM_SERVICE_SUPPORTED {
            return;
        }
        let Some(root) = self.steam.root.clone() else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        self.service_receiver = Some(self.spawn_with_repaint(move || {
            let manifest = OpenSteamTool::new()
                .and_then(|ost| ost.manifest())
                .map_err(|error| error.to_string())?;
            Ok(ServiceOutcome::Status {
                status: service_status(&root, &manifest),
                note: String::new(),
            })
        }));
    }

    /// Installs or updates the Steam Service: stops Steam, installs the verified package, restarts.
    pub(in crate::ui) fn install_steam_service(&mut self) {
        if !self.require_online() {
            return;
        }
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        let reinstall = matches!(
            self.service_status.as_ref().map(|status| status.state),
            Some(SteamServiceState::Current)
        );
        self.service_owns_busy_label = true;
        self.busy_label = Some(
            if reinstall {
                "Reinstalling the Steam Service…"
            } else {
                "Installing the Steam Service…"
            }
            .into(),
        );
        self.service_receiver = Some(self.spawn_with_repaint(move || {
            let package = OpenSteamTool::new()
                .and_then(|ost| ost.download_package())
                .map_err(|error| error.to_string())?;
            stop_steam(&root).map_err(|error| error.to_string())?;
            let status = install_service(&root, &package).map_err(|error| error.to_string())?;
            let note = match start_steam(&root) {
                Ok(()) => "Steam Service installed. Steam started.".to_owned(),
                Err(error) => {
                    format!("The Steam Service was installed, but Steam could not be restarted: {error}")
                }
            };
            Ok(ServiceOutcome::Status { status, note })
        }));
    }

    /// Removes the Steam Service: stops Steam, deletes the service files, restarts.
    pub(in crate::ui) fn uninstall_steam_service(&mut self) {
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        self.service_owns_busy_label = true;
        self.busy_label = Some("Removing the Steam Service…".into());
        self.service_receiver = Some(self.spawn_with_repaint(move || {
            stop_steam(&root).map_err(|error| error.to_string())?;
            let status = uninstall_service(&root).map_err(|error| error.to_string())?;
            let note = match start_steam(&root) {
                Ok(()) => "Steam Service removed. Steam started.".to_owned(),
                Err(error) => {
                    format!("The Steam Service was removed, but Steam could not be restarted: {error}")
                }
            };
            Ok(ServiceOutcome::Status { status, note })
        }));
    }

    /// Downloads and installs the Lua unlock files for `app_id`. Steam is not restarted — the Steam
    /// Service picks the Lua up on its own.
    /// Adds the app's unlock and depot manifests to Steam, from `source` (the proxy's choice when
    /// `None`).
    pub(in crate::ui) fn add_app_to_steam(&mut self, app_id: u32, source: Option<DepotSource>) {
        if !self.require_online() {
            return;
        }
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        if let Err(retry) = self.download_limiter.check() {
            self.status = format!(
                "Too many requests. Please wait {}s before adding another app.",
                retry.as_secs().max(1)
            );
            self.status_error = true;
            return;
        }
        let name = self.app_display_name(app_id);
        let (sender, receiver) = mpsc::channel();
        self.service_receiver = Some(receiver);
        // Naming the second half matters: fetching the depot package is the slow part (the upstream
        // builds it on demand), so without this the button looks stuck on a large title.
        self.service_owns_busy_label = true;
        self.busy_label = Some(match source {
            Some(source) => format!(
                "Adding {name} to Steam from {} and caching its manifests…",
                source.label()
            ),
            None => format!("Adding {name} to Steam and caching its manifests…"),
        });
        let store = self.payload_store.clone();
        let writes = Arc::clone(&self.unlock_writes);
        let hubcap_key = self
            .hubcap_key
            .clone()
            .filter(|_| source == Some(DepotSource::Hubcap));
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let client = ProxyClient::new().map_err(|error| error.to_string())?;
                let hubcap = hubcap_key
                    .as_deref()
                    .map(HubcapClient::new)
                    .transpose()
                    .map_err(|error| error.to_string())?;
                // Re-check the Steam Service is current before touching the plug-in folder.
                let manifest = OpenSteamTool::new()
                    .and_then(|ost| ost.manifest())
                    .map_err(|error| error.to_string())?;
                if service_status(&root, &manifest).state != SteamServiceState::Current {
                    return Err("Install or update the Steam Service before adding an app.".to_owned());
                }
                // One fetch for both halves. The package's own Lua is the one to install: it is cut
                // from the same build as the manifests beside it, so its `setManifestid` lines are
                // active and pin exactly those GIDs. The Lua API answers for the *current* build
                // instead, with the pins commented out — Steam then resolves a build of its own
                // choosing and the manifests cached here are never the ones it asks for.
                let depot = drydock_core::sources::depot_data(
                    &client,
                    hubcap.as_ref(),
                    app_id,
                    source,
                    &AtomicBool::new(false),
                );
                let (file_name, bytes, manifests) = match &depot {
                    Ok(data) if data.lua.is_some() => {
                        let (name, bytes) = data.lua.clone().expect("checked above");
                        (name, bytes, Ok(&data.raw_manifests))
                    }
                    // No package, or one without a Lua: fall back to the Lua API so the app can
                    // still be unlocked, and say so — that unlock is not pinned to a build. Hubcap has
                    // no Lua of its own outside its package.
                    other => {
                        if source == Some(DepotSource::Hubcap) {
                            return Err(match other {
                                Err(error) => error.to_string(),
                                Ok(_) => "Hubcap Manifest's package carried no unlock Lua".to_owned(),
                            });
                        }
                        let bytes = client
                            .download_lua_from(app_id, source.map(DepotSource::key))
                            .map_err(|error| error.to_string())?;
                        let error = match other {
                            Err(error) => error.to_string(),
                            Ok(_) => "the depot package carried no unlock Lua".to_owned(),
                        };
                        (format!("{app_id}.lua"), bytes, Err(error))
                    }
                };
                let installed_names = vec![file_name.clone()];
                let mut payload = std::collections::BTreeMap::new();
                payload.insert(file_name.clone(), bytes.clone());
                let _write = writes.write();
                add_app_files(&root, &payload).map_err(|error| error.to_string())?;

                let mut backup_note = String::new();
                let installed = match manifests {
                    Ok(raw) => {
                        let count = install_depot_manifests(&root, raw).map_err(|e| e.to_string());
                        // Our own copy of both, so a later reinstall needs no network. Failing to
                        // keep it does not undo an otherwise successful add, so it is reported beside
                        // the result rather than as it.
                        backup_note = payload_backup_note(&store, app_id, Some((&file_name, &bytes)), raw);
                        count
                    }
                    Err(error) => Err(error),
                };
                Ok(ServiceOutcome::Added {
                    app_id,
                    files: installed_names,
                    note: added_note(&name, &installed) + &backup_note,
                    source: UnlockSource::Latest,
                })
            })();
            let _ = sender.send(result);
            ctx.request_repaint();
        });
    }

    /// Adds the GitHub build-locked "Denuvo fix" Lua to the Steam plug-in folder in place of the
    /// normal token Lua, pinning the game to the cracked build. Downloads and installs on a
    /// background thread; the game files themselves are applied separately via APPLY DENUVO FIX.
    pub(in crate::ui) fn add_cracked_to_steam(&mut self, app_id: u32) {
        if !self.require_online() {
            return;
        }
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        let Some(denuvo) = self.fix_for(app_id).and_then(|fix| fix.denuvo.clone()) else {
            self.status = "No cracked version is available for this game.".into();
            self.status_error = true;
            return;
        };
        if let Err(retry) = self.download_limiter.check() {
            self.status = format!(
                "Too many requests. Please wait {}s before adding another app.",
                retry.as_secs().max(1)
            );
            self.status_error = true;
            return;
        }
        let name = self.app_display_name(app_id);
        let (sender, receiver) = mpsc::channel();
        self.service_receiver = Some(receiver);
        self.service_owns_busy_label = true;
        self.busy_label = Some(format!(
            "Adding the cracked version of {name} to Steam and caching its manifests…"
        ));
        let store = self.payload_store.clone();
        let writes = Arc::clone(&self.unlock_writes);
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let client = ProxyClient::new().map_err(|error| error.to_string())?;
                // Re-check the Steam Service is current before touching the plug-in folder.
                let manifest = OpenSteamTool::new()
                    .and_then(|ost| ost.manifest())
                    .map_err(|error| error.to_string())?;
                if service_status(&root, &manifest).state != SteamServiceState::Current {
                    return Err("Install or update the Steam Service before adding an app.".to_owned());
                }
                // The verified build-locked Lua replaces the normal token Lua for this app, so it is
                // the only unlock left in the plug-in folder.
                let bytes = client
                    .fetch_file(&denuvo.lua)
                    .map_err(|error| error.to_string())?;
                let file_name = format!("{app_id}.lua");
                let installed_names = vec![file_name.clone()];
                let mut payload = std::collections::BTreeMap::new();
                payload.insert(file_name.clone(), bytes.clone());
                let _write = writes.write();
                add_app_files(&root, &payload).map_err(|error| error.to_string())?;
                // Same as the normal add. A manifest file is named after the exact depot and
                // manifest it belongs to, so caching the provider's current build alongside a
                // build-locked Lua can never mislead Steam — it just will not find a name it is not
                // looking for.
                let manifests =
                    copy_depot_manifests_to_cache(&client, &root, &store, app_id, Some((&file_name, &bytes)));
                Ok(ServiceOutcome::Added {
                    app_id,
                    files: installed_names,
                    note: format!(
                        "Cracked version of \"{name}\" added to Steam{}. Once Steam has installed it, apply the fix, then restart Steam.{}",
                        match &manifests {
                            Ok((0, _)) | Err(_) => String::new(),
                            Ok((count, _)) => format!(" with {count} depot manifest(s)"),
                        },
                        manifests
                            .as_ref()
                            .map_or("", |(_, backup_note)| backup_note.as_str()),
                    ),
                    source: UnlockSource::Cracked,
                })
            })();
            let _ = sender.send(result);
            ctx.request_repaint();
        });
    }

    /// Removes the Lua unlock files for `app_id`. Steam is not restarted — the Steam Service drops
    /// the app on its own.
    pub(in crate::ui) fn remove_app_from_steam(&mut self, app_id: u32) {
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        let name = self.app_display_name(app_id);
        // Names to remove come from what we recorded when the app was added — plus the conventional
        // `<appid>.lua`, because a Lua that this installation did not add (a fresh settings file, a
        // moved data directory, a hand-placed file) has no record at all and would otherwise leave
        // the remove doing nothing.
        let mut names: Vec<String> = self
            .settings
            .added_apps
            .get(&app_id)
            .map(|state| state.files.keys().cloned().collect())
            .unwrap_or_default();
        let conventional = format!("{app_id}.lua");
        if self.plugin_luas.contains(&app_id) && !names.iter().any(|n| n.eq_ignore_ascii_case(&conventional))
        {
            names.push(conventional);
        }
        let writes = Arc::clone(&self.unlock_writes);
        self.service_receiver = Some(self.spawn_with_repaint(move || {
            // Fall back to the deterministic Ryuu file name when nothing was recorded.
            if names.is_empty() {
                names = vec![format!("{app_id}.lua")];
            }
            let _write = writes.write();
            remove_app_files(&root, &names).map_err(|error| error.to_string())?;
            let note = format!("\"{name}\" removed from Steam.");
            Ok(ServiceOutcome::Removed { app_id, note })
        }));
    }

    /// Adds a Lua and/or depot manifests the user picks from disk. `app_id` is the game whose page this
    /// was started from; from the library, the game is taken from the Lua.
    pub(in crate::ui) fn add_own_unlock(&mut self, app_id: Option<u32>) {
        if !self.require_online() {
            return;
        }
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if self.service_receiver.is_some() {
            return;
        }
        let Some(files) = crate::unlocks::pick_unlock_files() else {
            return;
        };
        let unlock = match read_own_unlock(&files, app_id) {
            Ok(unlock) => unlock,
            Err(error) => {
                self.status = error.to_string();
                self.status_error = true;
                return;
            }
        };
        let app_id = unlock.app_id;
        let name = self.app_display_name(app_id);
        let store = self.payload_store.clone();
        let writes = Arc::clone(&self.unlock_writes);
        self.service_receiver = Some(self.spawn_with_repaint(move || {
            let manifest = OpenSteamTool::new()
                .and_then(|ost| ost.manifest())
                .map_err(|error| error.to_string())?;
            if service_status(&root, &manifest).state != SteamServiceState::Current {
                return Err("Install or update the Steam Service before adding an app.".to_owned());
            }
            let note = crate::unlocks::install_own_unlock(&root, &store, &unlock, &writes, &name)?;
            Ok(ServiceOutcome::Added {
                app_id,
                files: unlock.lua.iter().map(|_| unlock.lua_file_name()).collect(),
                note,
                source: UnlockSource::Own,
            })
        }));
    }

    pub(in crate::ui) fn app_display_name(&self, app_id: u32) -> String {
        self.catalog_by_id
            .get(&app_id)
            .map(|&index| self.catalog[index].name.clone())
            .unwrap_or_else(|| format!("App {app_id}"))
    }

    /// Returns the Steam root path, or sets an error status and returns `None` if missing.
    pub(in crate::ui) fn steam_root_or_error(&mut self, message: &str) -> Option<PathBuf> {
        let root = self.steam.root.clone();
        if root.is_none() {
            self.status = message.to_owned();
            self.status_error = true;
        }
        root
    }

    /// Takes the busy overlay down only if the service action put it up: the silent status check must
    /// not lift the lock another action, such as an uninstall, still relies on.
    fn release_service_busy_label(&mut self) {
        if std::mem::take(&mut self.service_owns_busy_label) {
            self.busy_label = None;
        }
    }

    pub(in crate::ui) fn poll_service_action(&mut self) {
        let Some(receiver) = self.service_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.service_receiver = None;
                self.release_service_busy_label();
                match result {
                    Ok(ServiceOutcome::Status { status, note }) => {
                        if !note.is_empty() {
                            self.status = note;
                            self.status_error = false;
                        }
                        self.service_status = Some(status);
                    }
                    Ok(ServiceOutcome::Added {
                        app_id,
                        files,
                        note,
                        source,
                    }) => {
                        let mut state = AddedAppState {
                            source: Some(source),
                            ..AddedAppState::default()
                        };
                        if files.is_empty()
                            && let Some(previous) = self.settings.added_apps.get(&app_id)
                        {
                            state.files.clone_from(&previous.files);
                        }
                        for file in files {
                            state.files.insert(file, String::new());
                        }
                        self.settings.added_apps.insert(app_id, state);
                        self.status_error = self.persist_settings().is_err();
                        self.status = note;
                        self.fix_status_cache.clear();
                        self.library_dirty = true;
                        // The plug-in folder just changed; re-scan so the library and the details
                        // buttons reflect it immediately rather than at the next page switch.
                        self.refresh_plugin_luas();
                    }
                    Ok(ServiceOutcome::Removed { app_id, note }) => {
                        self.settings.added_apps.remove(&app_id);
                        // Removing an app from Steam is the user saying they are done with it, so
                        // the local copy goes too — unlike a Steam *uninstall*, which is exactly the
                        // case the store exists to survive.
                        let _ = self.payload_store.remove(app_id);
                        self.status_error = self.persist_settings().is_err();
                        self.status = note;
                        self.fix_status_cache.clear();
                        self.library_dirty = true;
                        self.refresh_plugin_luas();
                    }
                    Err(error) => {
                        self.status = error;
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.service_receiver = None;
                self.release_service_busy_label();
                self.status = "The Steam Service action ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Re-scans `<steam>/config/stplug-in` for the App IDs that actually have an unlock Lua.
    ///
    /// One directory listing, kept off the render path. Everything that asks "is this app added?"
    /// reads the cached set via [`Self::is_app_added`].
    pub(in crate::ui) fn refresh_plugin_luas(&mut self) {
        self.outdate_running_scan();
        self.plugin_luas = self
            .steam
            .root
            .as_deref()
            .map(installed_app_luas)
            .unwrap_or_default();
    }

    /// Whether an app has an unlock Lua installed — on disk, or recorded by this installation.
    ///
    /// The disk is authoritative and comes first: a Lua sitting in `config/stplug-in` counts as
    /// added even when `settings.added_apps` knows nothing about it, which is the normal situation
    /// after the settings file is reset, the data directory moves, or the user drops a Lua in by
    /// hand. The settings record is still consulted so an app added moments ago is recognised before
    /// the next re-scan.
    pub(in crate::ui) fn is_app_added(&self, app_id: u32) -> bool {
        self.plugin_luas.contains(&app_id) || self.settings.added_apps.contains_key(&app_id)
    }

    /// Makes a scan that is still running start over: it began before the change just made.
    pub(in crate::ui) fn outdate_running_scan(&mut self) {
        self.dynamic_refresh_stale = self.dynamic_refresh_receiver.is_some();
    }

    pub(in crate::ui) fn refresh_dynamic_state(&mut self) {
        if self.dynamic_refresh_receiver.is_some() {
            self.outdate_running_scan();
            return;
        }
        let steam = self.steam.clone();
        self.dynamic_refresh_receiver = Some(self.spawn_with_repaint(move || {
            let cloud_dll_status = steam.root.as_deref().map(cloud::dll_status);
            let cloud_provider = cloud::current_provider();
            let plugin_luas = steam.root.as_deref().map(installed_app_luas).unwrap_or_default();
            let manifests = if steam.root.is_some() {
                load_manifests(&steam).ok()
            } else {
                None
            };
            let steam_running = is_steam_running();
            DynamicStateSnapshot {
                cloud_dll_status,
                cloud_provider,
                plugin_luas,
                manifests,
                steam_running,
            }
        }));
    }

    pub(in crate::ui) fn poll_dynamic_refresh(&mut self) {
        let Some(receiver) = self.dynamic_refresh_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(snapshot) => {
                self.dynamic_refresh_receiver = None;
                if std::mem::take(&mut self.dynamic_refresh_stale) {
                    self.refresh_dynamic_state();
                    return;
                }
                self.cloud_dll_status = snapshot.cloud_dll_status;
                self.cloud_provider = snapshot.cloud_provider;
                self.plugin_luas = snapshot.plugin_luas;
                if let Some(manifests) = snapshot.manifests {
                    self.manifests = manifests;
                }
                self.fix_status_cache.clear();
                self.library_dirty = true;
                self.guard_depot_manifests(snapshot.steam_running);
                let due = self
                    .last_service_check
                    .is_none_or(|at| at.elapsed() >= SERVICE_RECHECK_COOLDOWN);
                if due && self.service_receiver.is_none() {
                    self.last_service_check = Some(Instant::now());
                    self.refresh_service_status();
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.dynamic_refresh_receiver = None;
                self.dynamic_refresh_stale = false;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Keeps Steam's `depotcache` stocked for every app Drydock added.
    ///
    /// Steam drops an app's manifests on an account switch, a cleared cache or an uninstall and puts
    /// nothing back, so the unlock quietly stops resolving and the user would have to press Update on
    /// each game again. This notices instead and restores Drydock's own stored copies — no network,
    /// no re-packaging upstream.
    ///
    /// Two things keep it from being a nuisance. It only looks when something plausibly changed —
    /// Steam started or stopped — or after [`MANIFEST_RECHECK_COOLDOWN`] as a backstop. And a look is
    /// one `metadata` call per manifest, never a read: the expensive part, pulling bytes back off
    /// disk, happens only for the files actually gone.
    pub(in crate::ui) fn guard_depot_manifests(&mut self, running: bool) {
        if self.manifest_guard_receiver.is_some() {
            return;
        }
        let Some(steam_root) = self.steam.root.clone() else {
            return;
        };
        let flipped = running != self.steam_was_running;
        self.steam_was_running = running;
        let due = self
            .last_manifest_check
            .is_none_or(|at| at.elapsed() >= MANIFEST_RECHECK_COOLDOWN);
        if !flipped && !due {
            return;
        }
        self.last_manifest_check = Some(Instant::now());
        // Each app with whether its manifests may come from the provider: files the user supplied
        // themselves are never mixed with the provider's.
        let apps: Vec<(u32, bool)> = self
            .settings
            .added_apps
            .iter()
            .map(|(app_id, state)| (*app_id, state.source != Some(UnlockSource::Own)))
            .collect();
        if apps.is_empty() {
            return;
        }
        let store = self.payload_store.clone();
        let fetch_attempted = self.manifest_fetch_attempted.clone();
        let online = !self.offline_mode;
        self.manifest_guard_receiver = Some(self.spawn_with_repaint(move || {
            let mut restored = 0usize;
            let mut repaired = Vec::new();
            let mut attempted: Option<u32> = None;
            // Apps the add never managed to store manifests for. Caching the depot package is best
            // effort at add time — an upstream that is slow, down, or still packaging leaves the app
            // with its unlock and nothing else, and because nothing was stored the cheap local pass
            // below can never repair it. Those need a fetch, which is expensive, so they are only
            // collected here and one is retried at the end.
            let mut never_stored = Vec::new();
            for (app_id, from_provider) in apps {
                let index = store.manifest_index(app_id);
                if index.is_empty() {
                    if from_provider {
                        never_stored.push(app_id);
                    }
                    continue;
                }
                let missing = missing_depot_manifests(&steam_root, &index);
                if missing.is_empty() {
                    continue;
                }
                // Only now is it worth reading the manifests back into memory.
                let wanted: std::collections::BTreeMap<String, Vec<u8>> = store
                    .load(app_id)
                    .manifests
                    .into_iter()
                    .filter(|(name, _)| missing.contains(name))
                    .collect();
                if wanted.is_empty() {
                    continue;
                }
                if let Ok(count) = install_depot_manifests(&steam_root, &wanted) {
                    restored += count;
                    repaired.push(app_id);
                }
            }

            // At most one fetch per sweep, and each app only once per session: packaging a depot
            // upstream takes seconds for a small title and minutes for a large one, so retrying the
            // whole backlog at once would hammer a service that is most likely already struggling.
            // The sweep interval spaces the rest out on its own.
            if online
                && let Some(app_id) = never_stored.into_iter().find(|id| !fetch_attempted.contains(id))
                && let Ok(proxy) = ProxyClient::new()
            {
                attempted = Some(app_id);
                if let Ok((count, _)) =
                    copy_depot_manifests_to_cache(&proxy, &steam_root, &store, app_id, None)
                {
                    restored += count;
                    repaired.push(app_id);
                }
            }
            (restored, repaired, attempted)
        }));
    }

    /// Reports a finished guard sweep — but only when it actually put something back. A sweep that
    /// found everything in place says nothing, which is the normal case.
    pub(in crate::ui) fn poll_manifest_guard(&mut self) {
        let Some(receiver) = self.manifest_guard_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok((restored, repaired, attempted)) => {
                self.manifest_guard_receiver = None;
                if let Some(app_id) = attempted {
                    self.manifest_fetch_attempted.insert(app_id);
                }
                if restored > 0 {
                    self.status = format!(
                        "Steam had dropped {restored} depot manifest(s) for {} game(s) — restored from \
                         {product}'s copy.",
                        repaired.len(),
                        product = BRAND.name
                    );
                    self.status_error = false;
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.manifest_guard_receiver = None,
        }
    }

    /// After a finished depot download has been registered at `root`, looks up its launch `.exe` in
    /// the background (Steam's executable list, checked against the files on disk) so the Play button
    /// under "Installed in Drydock" works.
    pub(in crate::ui) fn start_download_install_detect(&mut self, app_id: u32, name: String, root: PathBuf) {
        if self.offline_mode {
            return;
        }
        let picked = self.settings.picked_executables.get(&app_id).cloned();
        let receiver = self.spawn_with_repaint(move || {
            fetch_windows_executables(app_id)
                .map(|listed| {
                    let exe = launch_executables(listed, picked.as_deref())
                        .iter()
                        .map(|path| root.join(path))
                        .find(|path| path.is_file())
                        .unwrap_or_default();
                    AddGameOutcome {
                        app_id,
                        name,
                        root,
                        exe,
                    }
                })
                .map_err(|error| format!("Game {app_id} installed; launch detection failed: {error}"))
        });
        self.download_install_receiver.push(receiver);
    }

    /// Stores the launch exes found by [`Self::start_download_install_detect`]. This only enriches an
    /// install already registered when the download finished, so a detection failure is just reported.
    pub(in crate::ui) fn poll_download_install(&mut self) {
        let mut completed = Vec::new();
        self.download_install_receiver
            .retain(|receiver| match receiver.try_recv() {
                Ok(result) => {
                    completed.push(result);
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => false,
            });
        for result in completed {
            match result {
                Ok(outcome) => {
                    // An exe relinked inside this install is kept. One left from an earlier install
                    // elsewhere is replaced: it is gone, or it starts a different copy of the game.
                    let keep_stored = self
                        .settings
                        .launch_paths
                        .get(&outcome.app_id)
                        .is_some_and(|stored| {
                            let stored = Path::new(stored);
                            stored.starts_with(&outcome.root) && stored.is_file()
                        });
                    if self
                        .settings
                        .installed_games
                        .get(&outcome.app_id)
                        .is_some_and(|game| Path::new(&game.install_dir) == outcome.root)
                        && !outcome.exe.as_os_str().is_empty()
                        && !keep_stored
                    {
                        self.settings
                            .launch_paths
                            .insert(outcome.app_id, outcome.exe.display().to_string());
                        let _ = self.persist_settings();
                    }
                }
                Err(error) => {
                    self.status = error;
                    self.status_error = true;
                }
            }
        }
    }

    /// Asks the proxy whether a Discord login is offered or required and whether it still accepts
    /// the saved session.
    pub(in crate::ui) fn start_login_status_check(&mut self) {
        if self.login_status_receiver.is_some() {
            return;
        }
        self.login_status_receiver = Some(self.spawn_with_repaint(|| match ProxyClient::new() {
            Err(ProxyError::MissingConfig) => Ok(None),
            Err(error) => Err(error.to_string()),
            Ok(client) => client.login_status().map(Some).map_err(|error| error.to_string()),
        }));
    }

    /// Lets the user in: the login screen gives way to the app, and the start-up work that needs
    /// the proxy begins — once.
    pub(in crate::ui) fn open_app(&mut self) {
        self.gate_update_requested = false;
        let reconnecting = self.offline_mode;
        self.login_gate = LoginGate::Open;
        self.offline_mode = false;
        self.set_artwork_online(true);
        if reconnecting {
            self.status = "Connected".into();
            self.status_error = false;
        }
        if self.online_work_started {
            return;
        }
        self.online_work_started = true;
        self.featured_error = None;
        if self.page == Page::Details
            && let Some(id) = self.details_app_id
        {
            self.open_details(id);
        }
        self.start_update_check();
        self.start_denuvo_refresh(false);
        self.start_catalog_refresh(false);
        self.start_hubcap_catalog_refresh(false);
        self.start_fixes_refresh();
        self.start_repacks_refresh();
        self.refresh_service_status();
        // Resume an unfinished download from a previous session (the depot engine continues from the
        // chunks already on disk).
        self.start_front_download();
    }

    /// Enters offline mode without starting proxy/network jobs, landing straight on the Library.
    pub(in crate::ui) fn open_app_offline(&mut self) {
        self.stay_offline();
        if let Some(ids) = read_denuvo_appids(&self.paths.cache_dir().join("denuvo-appids.json")) {
            self.denuvo_appids = ids.into_iter().collect();
            self.denuvo_loaded = true;
            self.rebuild_denuvo_catalog_indices();
        }
        self.page = Page::Library;
        self.status = "Offline mode — showing your local library".into();
        self.status_error = false;
    }

    fn stay_offline(&mut self) {
        self.gate_update_requested = false;
        self.login_gate = LoginGate::Open;
        self.offline_mode = true;
        self.set_artwork_online(false);
        // A late status/login response must not silently leave offline mode.
        self.login_status_receiver = None;
        self.login_cancel.store(true, Ordering::Relaxed);
        self.login_receiver = None;
        self.cancel_cloud_oauth();
        self.pause_download();
    }

    /// Gives an actionable explanation for online-only actions while offline.
    pub(in crate::ui) fn require_online(&mut self) -> bool {
        if self.offline_mode {
            self.status = if self.login_status_receiver.is_some() {
                "Still reconnecting. Please wait for the connection check to finish.".into()
            } else {
                "This action needs a connection. Use RECONNECT to leave offline mode.".into()
            };
            self.status_error = true;
            false
        } else {
            true
        }
    }

    fn set_artwork_online(&self, online: bool) {
        self.ctx
            .data_mut(|data| data.insert_temp(egui::Id::new("drydock-offline"), !online));
        self.header_resolver.online.store(online, Ordering::Relaxed);
        if !online {
            self.header_resolver.cancel_pending();
        }
    }

    /// Keep local actions available, but only the status check may go online until it succeeds.
    pub(in crate::ui) fn reconnect_online(&mut self) {
        if !self.offline_mode {
            return;
        }
        self.status = "Reconnecting…".into();
        self.status_error = false;
        self.start_login_status_check();
    }

    fn login_status_failed(&mut self, error: String) {
        if self.login_gate != LoginGate::Open {
            self.login_gate = LoginGate::Offline(error);
        } else if self.offline_mode || !self.online_work_started {
            self.stay_offline();
            self.status = format!("Could not reconnect: {error}");
            self.status_error = true;
        }
    }

    /// The proxy blocked the signed-in account: forgets its session, says so, and asks the proxy again
    /// without it, so the user can sign in with another account.
    pub(in crate::ui) fn drop_banned_session(&mut self) {
        drydock_core::login::forget_session(&drydock_core::login::session_path(&self.paths.settings_dir()));
        self.discord_session = None;
        let message = ProxyError::Banned.to_string();
        self.login_error = Some(message.clone());
        self.status = message;
        self.status_error = true;
        if !self.offline_mode {
            self.login_gate = LoginGate::Checking;
        }
        self.start_login_status_check();
    }

    pub(in crate::ui) fn poll_login_status(&mut self) {
        let Some(receiver) = self.login_status_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.login_status_receiver = None;
                match result {
                    Ok(Some(offer)) => {
                        // A session the proxy no longer takes (expired, revoked, the account blocked)
                        // is dropped, so the user signs in afresh instead of every request failing.
                        if offer.user.is_none() && self.discord_session.is_some() {
                            drydock_core::login::forget_session(&drydock_core::login::session_path(
                                &self.paths.settings_dir(),
                            ));
                            self.discord_session = None;
                        }
                        // Someone already let in with online work running stays in (a session the
                        // proxy refuses later still brings the login back via `take_login_required`).
                        // Someone reconnecting from offline mode without a session goes straight to
                        // sign-in instead of firing doomed startup requests first.
                        let sign_in = offer.required
                            && self.discord_session.is_none()
                            && (self.offline_mode
                                || self.login_gate != LoginGate::Open
                                || !self.online_work_started);
                        self.login_offer = Some(offer);
                        if sign_in {
                            self.offline_mode = false;
                            self.login_gate = LoginGate::SignIn;
                        } else {
                            self.open_app();
                        }
                    }
                    // A build without a proxy, or a proxy without the login: nothing to sign in to.
                    Ok(None) => self.open_app(),
                    Err(error) if error == ProxyError::Banned.to_string() => self.drop_banned_session(),
                    Err(error) => self.login_status_failed(error),
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.login_status_receiver = None;
                self.login_status_failed("Connection check ended unexpectedly.".into());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Starts the Discord sign-in: the browser opens at the proxy's login page and comes back to
    /// this machine when the user has allowed it (`drydock_core::login`).
    pub(in crate::ui) fn start_discord_login(&mut self) {
        if !self.require_online() {
            return;
        }
        if self.login_receiver.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.login_cancel = Arc::clone(&cancel);
        let link = Arc::new(Mutex::new(None));
        self.login_link = Arc::clone(&link);
        self.login_error = None;
        let settings_dir = self.paths.settings_dir();
        let ctx = self.ctx.clone();
        self.status = "Waiting for Discord in your browser…".into();
        self.status_error = false;
        self.login_receiver = Some(self.spawn_with_repaint(move || {
            ProxyClient::new()
                .map_err(drydock_core::login::LoginError::from)
                .and_then(|client| {
                    drydock_core::login::discord_login(&client, &settings_dir, &cancel, |url| {
                        let browser_error = open_link(url).err().map(|error| error.to_string());
                        if let Ok(mut shown) = link.lock() {
                            *shown = Some(LoginLink {
                                url: url.to_owned(),
                                browser_error,
                                copied: false,
                            });
                        }
                        ctx.request_repaint();
                    })
                })
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_login(&mut self) {
        let Some(receiver) = self.login_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.login_receiver = None;
                match result {
                    Ok(session) => {
                        self.status = format!("Signed in with Discord as {}", session.user_name);
                        self.status_error = false;
                        self.discord_session = Some(session);
                        self.login_error = None;
                        self.open_app();
                        self.start_login_status_check();
                    }
                    Err(error) if self.login_cancel.load(Ordering::Relaxed) => {
                        let _ = error;
                        self.status = "Discord sign-in cancelled".into();
                        self.status_error = false;
                    }
                    Err(error) => {
                        self.status = format!("Discord sign-in failed: {error}");
                        self.status_error = true;
                        self.login_error = Some(error);
                    }
                }
            }
            Err(TryRecvError::Disconnected) => self.login_receiver = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    pub(in crate::ui) fn sign_out(&mut self) {
        drydock_core::login::forget_session(&drydock_core::login::session_path(&self.paths.settings_dir()));
        self.discord_session = None;
        self.login_gate =
            if !self.offline_mode && self.login_offer.as_ref().is_some_and(|offer| offer.required) {
                LoginGate::SignIn
            } else {
                LoginGate::Open
            };
        self.status = "Signed out of Discord".into();
        self.status_error = false;
    }

    pub(in crate::ui) fn render_ui(&mut self, ui: &mut egui::Ui) {
        self.set_artwork_online(!self.offline_mode);
        self.image_textures.forget_retired(ui.ctx());
        self.poll_dynamic_refresh();
        self.poll_uninstall();
        self.poll_game_launches();
        self.poll_cache_clear();
        self.poll_background_action();
        self.apply_pending_fix();
        self.poll_catalog_refresh();
        self.poll_hubcap_catalog();
        self.poll_hubcap_check();
        self.poll_source_picker();
        self.poll_search_index();
        self.poll_denuvo_refresh();
        self.poll_fixes_refresh();
        self.poll_repacks_refresh();
        self.poll_store_details();
        self.poll_featured();
        self.poll_activation_request();
        self.poll_activation_check();
        self.poll_activation_remove();
        self.poll_ubisoft_prepare();
        self.poll_activation_verification();
        self.poll_service_action();
        self.poll_emu_template();
        self.poll_crack_plan();
        self.pick_pending_executable();
        self.poll_update();
        self.poll_login_status();
        self.poll_login();
        // A proxy answer that a sign-in is needed, from whichever request ran into it: the session
        // ran out or was revoked, so the user signs in again.
        if drydock_core::login::take_login_required() && !self.offline_mode && self.login_receiver.is_none() {
            drydock_core::login::forget_session(&drydock_core::login::session_path(
                &self.paths.settings_dir(),
            ));
            self.discord_session = None;
            self.login_gate = LoginGate::SignIn;
        }
        if drydock_core::login::take_banned() && !self.offline_mode && self.login_receiver.is_none() {
            self.drop_banned_session();
        }
        self.poll_download();
        self.poll_add_game();
        self.poll_download_install();
        self.poll_manifest_guard();
        self.poll_cloud_download();
        self.poll_cloud_oauth();
        // Entering a new page re-checks installed games and the Service status, so the
        // library, the activatable list, and the per-app buttons stay current without a restart.
        if self.page != self.last_page {
            self.last_page = self.page;
            self.refresh_dynamic_state();
            // Leaving a long list drops its header backlog — those rows are off screen now, and
            // working through them would keep hitting Steam for artwork nobody is looking at.
            self.header_resolver.cancel_pending();
        }
        let context = ui.ctx().clone();
        if self.exit_for_update {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // Only repaint on user interaction or when background work is pending, plus a slow
        // refresh for the cosmetic backdrop animation.  Avoids burning CPU at 30 FPS when idle.
        let has_pending_background = self.busy_label.is_some()
            || self.catalog_receiver.is_some()
            || self.store_receiver.is_some()
            || self.featured_receiver.is_some()
            || self.activation_receiver.is_some()
            || self.activation_verify_receiver.is_some()
            || self.activation_check_receiver.is_some()
            || self.activation_remove_receiver.is_some()
            || self.ubisoft_prepare_receiver.is_some()
            || self.update_receiver.is_some()
            || self.service_receiver.is_some()
            || self.background_action.is_some()
            || self.denuvo_receiver.is_some()
            || self.fixes_receiver.is_some()
            || self.repacks_receiver.is_some()
            || self.emu_receiver.is_some()
            || self.add_game_receiver.is_some()
            || self.search_index_receiver.is_some()
            || self.login_receiver.is_some()
            || self.login_status_receiver.is_some()
            || !self.download_install_receiver.is_empty()
            || self.cloud_download_receiver.is_some()
            || self.cloud_oauth_receiver.is_some()
            || self.dynamic_refresh_receiver.is_some()
            || self.uninstall_receiver.is_some()
            || self.cache_clear_receiver.is_some()
            || self.crack_plan_receiver.is_some()
            || self.hubcap_catalog_receiver.is_some()
            || self.hubcap_check.is_some()
            || self.manifest_guard_receiver.is_some()
            || self
                .download_job
                .as_ref()
                .is_some_and(|job| job.finished.is_none());
        // egui is reactive: it only repaints on input or when a background worker calls `request_repaint`.
        // When completely idle (focused or unfocused), schedule nothing so CPU/GPU stay near 0%.
        let focused = context.input(|input| input.focused);
        let interacting = context.input(|input| {
            input.pointer.has_pointer() && (input.pointer.is_moving() || input.pointer.any_down())
                || !input.events.is_empty()
        });
        let animating = context.has_requested_repaint();
        if let Some(next_frame) =
            next_idle_repaint_interval(focused, interacting, animating, has_pending_background)
        {
            context.request_repaint_after(next_frame);
        }
        // Nothing of the app shows before the sign-in.
        if self.login_gate != LoginGate::Open {
            self.login_gate_screen(ui);
            self.update_prompt_window(&context);
            self.busy_overlay(&context);
            return;
        }
        if self.busy_label.is_none() {
            // Read memory outside `context.input(...)`: `Context::input` takes an exclusive write
            // lock on `ContextImpl`, so calling `egui_wants_keyboard_input` inside it deadlocks.
            let wants_keyboard = context.egui_wants_keyboard_input();
            let (focus_search, alt_back, escape) = context.input(|input| {
                let focus = input.modifiers.command
                    && (input.key_pressed(egui::Key::K) || input.key_pressed(egui::Key::F));
                let alt_back =
                    !wants_keyboard && input.modifiers.alt && input.key_pressed(egui::Key::ArrowLeft);
                let escape = input.key_pressed(egui::Key::Escape);
                (focus, alt_back, escape)
            });
            let any_modal = self.status_detail_open
                || self.pending_confirm.is_some()
                || self.about_open
                || self.source_picker.is_some()
                || self.pending_crack.is_some()
                || self.pending_exe_pick.is_some()
                || self.crack_plan.is_some()
                || self.entitlement_success_app.is_some()
                || self.update_prompt_open;
            if focus_search && !any_modal {
                self.focus_search_requested = true;
            } else if alt_back && !any_modal {
                self.navigate_back();
            } else if escape && !any_modal {
                if !self.search.is_empty() {
                    self.search.clear();
                } else if matches!(self.page, Page::Details | Page::Downloads | Page::Guide) {
                    self.navigate_back();
                }
            }
        }
        self.navigation(ui);
        self.status_bar(ui);
        egui::CentralPanel::default()
            // No side inner-margin: the scroll area spans the full width so its bar sits at the true
            // window edge. The horizontal gutter is applied inside, around a centred content column.
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 18,
                bottom: 0,
            }))
            .show(ui, |ui| {
                if self.busy_label.is_some() {
                    ui.disable();
                }
                paint_backdrop(ui);
                egui::ScrollArea::vertical()
                    .id_salt("page_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Centre a capped-width column, with a minimum gutter on each side, so wide
                        // windows don't stretch the content and objects stay in one aligned block.
                        let avail = ui.available_width();
                        let capped = avail.min(self.page.content_width());
                        let side = ((avail - capped) / 2.0).max(MIN_CONTENT_GUTTER);
                        let content_w = (avail - side * 2.0).max(320.0);
                        ui.horizontal_top(|ui| {
                            ui.add_space(side);
                            ui.allocate_ui_with_layout(
                                Vec2::new(content_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(content_w);
                                    // A page this product does not have is never shown, however it
                                    // was reached.
                                    if !self.page.offered() {
                                        self.page = Page::Home;
                                    }
                                    match self.page {
                                        Page::Home => self.home_page(ui),
                                        Page::Library => self.library_page(ui),
                                        Page::Details => self.details_page(ui),
                                        Page::Activation => self.activation_page(ui),
                                        Page::Tools => self.tools_page(ui),
                                        Page::Cloud => self.cloud_page(ui),
                                        Page::Settings => self.settings_page(ui),
                                        Page::Guide => self.guide_page(ui),
                                        Page::Downloads => self.downloads_page(ui),
                                    }
                                },
                            );
                        });
                    });
            });
        self.crack_removal_window(&context);
        self.entitlement_success_window(&context);
        self.about_window(&context);
        self.source_picker_window(&context);
        self.crack_exe_window(&context);
        self.update_prompt_window(&context);
        self.status_detail_window(&context);
        self.confirm_action_window(&context);
        self.busy_overlay(&context);
    }
}

impl eframe::App for DrydockApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render_ui(ui);
    }
}
