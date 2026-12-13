pub mod activation;
pub mod administrator;
pub mod app_payloads;
pub mod brand;
pub mod catalog;
pub mod cloud;
pub mod config;
pub mod conflicts;
pub mod cracked;
pub mod denuvo;
pub mod depot;
pub mod download_queue;
pub mod emu_template;
pub mod emu_toolchain;
pub(crate) mod file_transaction;
pub mod fixes;
pub mod game_exe;
pub mod game_folder;
pub mod game_launch;
pub mod harden;
pub mod hubcap;
pub mod language;
pub mod login;
pub mod lua_clean;
pub mod mfb;
pub mod models;
pub mod open_steam_tool;
mod opener;
pub mod own_unlock;
pub mod paths;
pub mod proxy;
pub mod repacks;
#[cfg(test)]
mod review_regressions;
pub mod safe_path;
pub mod search;
pub mod self_test;
pub mod settings;
pub mod sources;
pub mod steam;
pub mod steam_appinfo;
pub mod steam_interfaces;
pub mod steam_process;
pub mod steam_service;
pub mod steam_uri;
pub mod store;
pub mod ubisoft;
pub mod update_blocks;
pub mod updater;
pub mod version;

pub use activation::{ActivationError, ActivationRequestService, VerifiedEntitlement, normalize_short_code};
pub use administrator::{ElevationError, ensure_elevated};
pub use app_payloads::{AppPayloadStore, StoredPayload};
pub use brand::{PRODUCT, Product};
pub use catalog::{AppCatalog, CatalogApp, CatalogError, load_catalog_apps, save_catalog_apps};
pub use cloud::{
    CloudError, CloudProvider, CloudRedirect, CloudSettings, DllStatus, DownloadedDll, S3Credentials,
};
pub use config::{
    ConfigEntry, Source as ConfigSource, UserOverrides, describe as describe_config, set_user_overrides,
};
pub use conflicts::{ConflictingSoftwareStatus, detect_conflicting_software};
pub use cracked::{CrackedBuildError, cracked_depot_data, pinned_manifests};
pub use denuvo::{
    DenuvoError, DenuvoWatchClient, load_cached_denuvo_appids, read_denuvo_appids, save_denuvo_appids,
};
pub use depot::{
    CdnClient, DepotData, DepotDownloadError, DepotManifest, DownloadOutcome, DownloadProgress,
    DownloadStage, VerifyOutcome, depot_list,
};
pub use download_queue::QueueEffect;
pub use emu_template::{
    EmuTemplateError, EmuTemplateInput, PeArch, achievement_image_urls, detect_pe_arch, zip_files,
};
pub use emu_toolchain::{
    EmuToolchainError, ToolchainDll, ensure_toolchain, fetch_achievement_images, fetch_reframework_dll,
    load_dll_files, overlay_sound_bytes, toolchain_dlls, toolchain_ready,
};
pub use fixes::{FixError, FixStatus, apply_denuvo_fix, fix_status};
pub use game_exe::{ExeReason, GameExe, exes_under, find_game_exe};
pub use game_folder::{
    CRACK_ARTIFACT_NAMES, back_up_before_overwrite, executable_relative_to, launch_executables, remove_paths,
    resolve_game_root, scan_crack_files,
};
pub use harden::harden_dll_search;
pub use hubcap::{HubcapClient, HubcapError, HubcapStatus, HubcapUsage};
pub use language::{GameLanguageError, GameLanguageOptions, apply_language, read_language_options};
pub use mfb::{
    DenuvoFix, FixEntry, FixList, RepositoryFile, SteamServiceManifest, SteamServicePackage,
    compute_git_blob_sha, matches_git_blob_sha,
};
pub use models::{AddedAppState, AppInfo, SteamManifest, UnlockSource};
pub use open_steam_tool::{OpenSteamTool, OstError};
pub use opener::open_directory;
pub use own_unlock::{OwnUnlock, OwnUnlockError, read_own_unlock};
pub use paths::PortablePaths;
pub use proxy::{LoginStatus, ProxyClient, ProxyError, hmac_secret, proxy_base_url, proxy_clock_now};
pub use repacks::{LinkError, RepackApp, RepackSource, is_http_url, open_link};
pub use safe_path::{is_safe_path_segment, join_within, safe_segments};
pub use search::{SearchIndex, SearchQuery, normalize as normalize_search};
pub use self_test::{SelfTestError, SelfTestReport, run_self_test};
pub use settings::{InstalledGame, LoadOutcome, QueuedDownload, Settings, SettingsError};
pub use sources::{DepotSource, ProxySource};
pub use steam::{SteamDiscovery, SteamError, discover_steam, is_valid_steam_directory, load_manifests};
pub use steam_appinfo::{
    SteamAppInfoError, fetch_install_dir, fetch_non_windows_depots, fetch_public_build_time,
    fetch_windows_arch, fetch_windows_executables,
};
pub use steam_process::{SteamProcessError, is_steam_running, restart_steam, start_steam, stop_steam};
pub use steam_service::{
    STEAM_SERVICE_SUPPORTED, ServiceError, SteamServiceState, SteamServiceStatus, add_app_files,
    build_app_payload, has_app_lua_files, install_depot_manifests, install_service, installed_app_luas,
    missing_depot_manifests, remove_app_files, service_status, uninstall_service,
};
pub use steam_uri::{SteamUriAction, SteamUriError, open_steam_uri};
pub use store::{
    SteamReviewSummary, SteamStoreClient, SteamStoreDetails, SteamStoreError, SteamSystemRequirements,
    StoreCapsule, StoreFeatured,
};
pub use ubisoft::{
    TOKEN_FILE, TOKEN_REQUEST_FILE, UbisoftError, clear_previous_token_files, install_magicfiles,
    run_and_capture_token_request, token_directory,
};
pub use update_blocks::{UpdateBlockError, UpdateBlockRelease, release_update_blocks};
pub use updater::{AppUpdater, AppVersion, PreparedUpdate, UpdateError};
pub use version::APP_VERSION;
