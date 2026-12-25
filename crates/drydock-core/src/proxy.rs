//! Client for the self-hosted Drydock proxy.
//!
//! The proxy replaces both the direct Ryuu API and the direct GitHub access:
//!
//! * The catalog comes from `GET /v1/gamelist` (the active providers, cached + compacted by the proxy).
//! * Each app's unlock is a single `.lua` from `GET /v1/lua/{appid}` (30 requests/min per client), or
//!   the Lua inside its depot package from `GET /v1/depot/package/{appid}`.
//! * The Steam Service (OST) payload comes from `GET /v1/service/manifest` + `/v1/service/file/{name}`.
//! * The build-locked Denuvo fixes come from `GET /v1/denuvo-fixes` + `/v1/denuvo-fixes/file/{name}`.
//!
//! No steamtools key or GitHub token ships in the app anymore. Instead every request is signed
//! with a shared HMAC secret embedded at build time (see [`build.rs`](../build.rs)); the proxy
//! rejects anything without a valid, fresh signature. Downloaded service/fix files are still
//! verified against the git-blob SHA the proxy advertised.

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use hmac::{Hmac, Mac};
use rand::RngCore;
use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{AUTHORIZATION, DATE, USER_AGENT};
use serde::Deserialize;
use sha2::Sha256;
use thiserror::Error;

use crate::catalog::CatalogApp;
use crate::login::{Session, current_token, note_banned, note_login_required};
use crate::mfb::{
    DenuvoFix, FixList, RepositoryFile, SteamServiceManifest, SteamServicePackage, matches_git_blob_sha,
};
use crate::repacks::{RepackApp, RepackSource, is_http_url};
use crate::version::user_agent;

type HmacSha256 = Hmac<Sha256>;

const MAXIMUM_CATALOG_BYTES: u64 = 128 * 1024 * 1024;
const MAXIMUM_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAXIMUM_LUA_BYTES: u64 = 4 * 1024 * 1024;
const MAXIMUM_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Fix zip parts (game-folder payloads) can be far larger than Lua files (GitHub caps a single
/// tracked file at 100 MB).
const MAXIMUM_FIX_ZIP_BYTES: u64 = 100 * 1024 * 1024;
/// The depot package ZIP bundles every depot manifest plus the key-bearing `.lua` for one app.
const MAXIMUM_DEPOT_MANIFEST_ZIP_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone)]
pub struct ProxyClient {
    client: Client,
    base_url: String,
    secret: String,
}

impl ProxyClient {
    pub fn new() -> Result<Self, ProxyError> {
        if let Some(problem) = crate::config::proxy_base_url_problem() {
            return Err(ProxyError::InvalidAddress(problem));
        }
        let base_url = proxy_base_url().ok_or(ProxyError::MissingConfig)?;
        let secret = hmac_secret().ok_or(ProxyError::MissingConfig)?;
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(180))
            .build()?;
        Ok(Self {
            client,
            base_url,
            secret,
        })
    }

    /// Fetches and parses the catalog. The proxy already compacted the upstream gamelist to
    /// `{ appid, name, tags }` (NSFW filtered, tag prefixes stripped). Entries with a zero App ID
    /// or empty name are skipped; duplicate App IDs keep their first occurrence.
    pub fn fetch_catalog(&self) -> Result<Vec<CatalogApp>, ProxyError> {
        let response = self.send("/v1/gamelist")?;
        let bytes = read_capped(response, MAXIMUM_CATALOG_BYTES)?;
        let list: GamelistDto = serde_json::from_slice(&bytes)?;

        let mut seen = std::collections::HashSet::new();
        let mut apps = Vec::with_capacity(list.games.len());
        for game in list.games {
            let name = game.name.trim();
            if game.appid == 0 || name.is_empty() || name.len() > 200 || !seen.insert(game.appid) {
                continue;
            }
            apps.push(CatalogApp {
                app_id: game.appid,
                name: name.to_owned(),
                // Type/DRM is not in the bulk gamelist; activation need is decided separately by
                // the Denuvo Watch list. The flag is kept only for cache-schema compatibility.
                drm: false,
                tags: game.tags,
            });
        }
        apps.sort_by_cached_key(|app| app.name.to_lowercase());
        Ok(apps)
    }

    /// Downloads the single `.lua` unlock file for `app_id`.
    pub fn download_lua(&self, app_id: u32) -> Result<Vec<u8>, ProxyError> {
        self.download_lua_from(app_id, None)
    }

    /// [`Self::download_lua`] from the one provider the user picked, or the proxy's choice.
    pub fn download_lua_from(&self, app_id: u32, source: Option<&str>) -> Result<Vec<u8>, ProxyError> {
        let path = match source {
            Some(source) => {
                if !is_url_safe(source) {
                    return Err(ProxyError::Signing);
                }
                format!("/v1/lua/{app_id}?source={source}")
            }
            None => format!("/v1/lua/{app_id}"),
        };
        let response = if source.is_none() || source == Some("depotbox") {
            Self::check_status(self.get(&path, Some(Duration::from_secs(420)))?)?
        } else {
            self.send(&path)?
        };
        let bytes = read_capped(response, MAXIMUM_LUA_BYTES)?;
        if bytes.is_empty() || !looks_like_lua(&bytes) {
            return Err(ProxyError::InvalidLua(app_id));
        }
        Ok(bytes)
    }

    /// Returns the manifest describing the current Steam Service files and version.
    pub fn steam_service_manifest(&self) -> Result<SteamServiceManifest, ProxyError> {
        let response = self.send("/v1/service/manifest")?;
        let bytes = read_capped(response, MAXIMUM_MANIFEST_BYTES)?;
        let manifest: ServiceManifestDto = serde_json::from_slice(&bytes)?;
        Ok(SteamServiceManifest {
            version: manifest.version,
            files: manifest
                .files
                .into_iter()
                .map(|file| repository_file(file, "/v1/service/file/"))
                .collect(),
        })
    }

    /// Downloads and verifies every Steam Service file.
    pub fn steam_service_package(&self) -> Result<SteamServicePackage, ProxyError> {
        let manifest = self.steam_service_manifest()?;
        let mut files = std::collections::BTreeMap::new();
        for file in &manifest.files {
            files.insert(file.file_name().to_owned(), self.fetch_file(file)?);
        }
        Ok(SteamServicePackage {
            version: manifest.version,
            files,
        })
    }

    /// Downloads a single service/fix file and verifies it against its git-blob SHA.
    pub fn fetch_file(&self, file: &RepositoryFile) -> Result<Vec<u8>, ProxyError> {
        self.download_verified(file, MAXIMUM_FILE_BYTES)
    }

    /// Downloads and verifies a single Denuvo-fix zip part (larger size cap than Lua files).
    pub fn fetch_fix_part(&self, part: &RepositoryFile) -> Result<Vec<u8>, ProxyError> {
        self.download_verified(part, MAXIMUM_FIX_ZIP_BYTES)
    }

    /// Downloads the Ubisoft "magicfiles" ZIP for `app_id` (the DRM helper files Drydock places next
    /// to the game exe). A `404` means no magicfiles exist for that app, surfaced as
    /// [`ProxyError::MagicfilesUnavailable`] so the UI can say the game is not supported for Ubisoft
    /// activation rather than showing a hard error.
    pub fn magicfiles(&self, app_id: u32) -> Result<Vec<u8>, ProxyError> {
        let response = self.get(&format!("/v1/magicfiles/{app_id}"), None)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(ProxyError::MagicfilesUnavailable(app_id));
        }
        let response = Self::check_status(response)?;
        read_capped(response, MAXIMUM_FIX_ZIP_BYTES)
    }

    /// Which of the proxy's providers list `app_id` and how current their unlock is, in the order the
    /// proxy tries them (`GET /v1/sources/:appid`) — for the source picker.
    pub fn sources(&self, app_id: u32) -> Result<Vec<crate::sources::ProxySource>, ProxyError> {
        #[derive(Deserialize)]
        struct SourcesDto {
            #[serde(default)]
            sources: Vec<crate::sources::ProxySource>,
        }
        let response = self.send(&format!("/v1/sources/{app_id}"))?;
        let bytes = read_capped(response, MAXIMUM_MANIFEST_BYTES)?;
        Ok(serde_json::from_slice::<SourcesDto>(&bytes)?.sources)
    }

    /// Downloads the per-app depot package ZIP (all `<depot>_<manifest>.manifest` files plus the
    /// key-bearing `.lua`/`.key`) via the proxy. A `404` means no depot data exists for the app.
    pub fn depot_package(&self, app_id: u32) -> Result<Vec<u8>, ProxyError> {
        self.depot_package_cancellable(app_id, &AtomicBool::new(false))
    }

    /// [`Self::depot_package`], but it stops as soon as `cancel` is set. The package can be tens of
    /// megabytes and the upstream builds it on demand, so this is the one request a user is likely
    /// to wait minutes for — it must not hold a download hostage when they press Pause.
    pub fn depot_package_cancellable(&self, app_id: u32, cancel: &AtomicBool) -> Result<Vec<u8>, ProxyError> {
        self.depot_package_from(app_id, None, cancel)
    }

    /// [`Self::depot_package_cancellable`] from the one provider the user picked (`source`, a name
    /// from [`Self::sources`]), or the proxy's choice when `None`.
    pub fn depot_package_from(
        &self,
        app_id: u32,
        source: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, ProxyError> {
        self.depot_package_with_origin(app_id, source, cancel)
            .map(|(bytes, _)| bytes)
    }

    pub(crate) fn depot_package_with_origin(
        &self,
        app_id: u32,
        source: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<(Vec<u8>, Option<crate::sources::DepotSource>), ProxyError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(ProxyError::Cancelled);
        }
        let path = match source {
            Some(source) => {
                if !is_url_safe(source) {
                    return Err(ProxyError::Signing);
                }
                format!("/v1/depot/package/{app_id}?source={source}")
            }
            None => format!("/v1/depot/package/{app_id}"),
        };
        // Automatic mode can wait for all three providers in sequence (15 + 5 + 5 minutes).
        let seconds = match source {
            None => 1_620,
            Some("depotbox") => 960,
            Some(_) => 600,
        };
        let response = self.get(&path, Some(Duration::from_secs(seconds)))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(ProxyError::DepotUnavailable(app_id));
        }
        let response = Self::check_status(response)?;
        let origin = source
            .or_else(|| response.headers().get("x-depot-source")?.to_str().ok())
            .and_then(crate::sources::DepotSource::from_key);
        Ok((
            read_capped_cancellable(response, MAXIMUM_DEPOT_MANIFEST_ZIP_BYTES, cancel)?,
            origin,
        ))
    }

    /// The app's achievement schema as a gbe_fork `achievements.json` array (text), for the local
    /// emulator-template generator. The Steam Web API key lives on the proxy; when it's unset the
    /// proxy returns `[]`, so this is always a valid JSON array.
    pub fn app_schema(&self, app_id: u32) -> Result<String, ProxyError> {
        let response = self.send(&format!("/v1/app-schema/{app_id}"))?;
        let bytes = read_capped(response, MAXIMUM_MANIFEST_BYTES)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Resolves every app with a complete GitHub "Denuvo fix" (build-locked Lua + zip parts), as
    /// assembled by the proxy from the GitHub `Files/fix` directory, keyed by App ID for merging — and
    /// the manifests of the builds those fixes are locked to. The proxy only lists fixes for games
    /// that run from Steam alone.
    pub fn denuvo_fixes(&self) -> Result<FixList, ProxyError> {
        let response = self.send("/v1/denuvo-fixes")?;
        let bytes = read_capped(response, MAXIMUM_MANIFEST_BYTES)?;
        let list: DenuvoFixesDto = serde_json::from_slice(&bytes)?;
        let manifests = list
            .manifests
            .into_iter()
            .map(|file| repository_file(file, "/v1/denuvo-fixes/file/"))
            .collect();
        let fixes = list
            .fixes
            .into_iter()
            .filter_map(|fix| {
                (fix.appid != 0).then_some((
                    fix.appid,
                    DenuvoFix {
                        lua: repository_file(fix.lua, "/v1/denuvo-fixes/file/"),
                        zip_parts: fix
                            .zip_parts
                            .into_iter()
                            .map(|part| repository_file(part, "/v1/denuvo-fixes/file/"))
                            .collect(),
                    },
                ))
            })
            .collect();
        Ok(FixList { fixes, manifests })
    }

    /// Resolves every app that has one or more external repack download sources, as assembled by
    /// the proxy from the GitHub `Files/repacks.json` file. Non-http(s) links are dropped as a
    /// second line of defence (the proxy already filters them), and apps left with no valid source
    /// are omitted, so the UI only ever offers openable links.
    pub fn repacks(&self) -> Result<Vec<RepackApp>, ProxyError> {
        let response = self.send("/v1/repacks")?;
        let bytes = read_capped(response, MAXIMUM_MANIFEST_BYTES)?;
        let list: RepacksDto = serde_json::from_slice(&bytes)?;
        Ok(list
            .repacks
            .into_iter()
            .filter_map(|entry| {
                let sources: Vec<RepackSource> = entry
                    .sources
                    .into_iter()
                    .filter(|source| !source.repacker.trim().is_empty() && is_http_url(&source.link))
                    .map(|source| RepackSource {
                        repacker: source.repacker,
                        link: source.link,
                    })
                    .collect();
                (entry.appid != 0 && !sources.is_empty()).then_some(RepackApp {
                    app_id: entry.appid,
                    sources,
                })
            })
            .collect())
    }

    fn download_verified(&self, file: &RepositoryFile, limit: u64) -> Result<Vec<u8>, ProxyError> {
        // `source_url` holds the proxy-relative path (e.g. `/v1/service/file/hid.dll`), built from a
        // name the proxy supplied. Reject anything that would not survive URL encoding unchanged
        // before signing it — see `is_safe_file_name`.
        if !is_safe_file_name(file.file_name()) {
            return Err(ProxyError::UnsafeFileName(file.file_name().to_owned()));
        }
        let response = self.send(&file.source_url)?;
        let bytes = read_capped(response, limit)?;
        if !matches_git_blob_sha(&bytes, &file.sha) {
            return Err(ProxyError::ContentChanged(file.file_name().to_owned()));
        }
        Ok(bytes)
    }

    /// The proxy page that starts a Discord sign-in, opened in the browser (see `crate::login`).
    #[must_use]
    pub fn discord_login_url(&self, port: u16, state: &str) -> String {
        format!(
            "{}/v1/auth/discord/login?port={port}&state={state}",
            self.base_url
        )
    }

    /// Trades the one-time ticket the browser brought back for the session token.
    pub fn redeem_discord_login(&self, ticket: &str, state: &str) -> Result<Session, ProxyError> {
        // Both are base64url, so the path the proxy verifies is the one signed here.
        if !is_url_safe(ticket) || !is_url_safe(state) {
            return Err(ProxyError::Signing);
        }
        let response = self.send(&format!("/v1/auth/discord/redeem?ticket={ticket}&state={state}"))?;
        let redeemed: RedeemDto = serde_json::from_slice(&read_capped(response, 64 * 1024)?)?;
        Ok(Session {
            token: redeemed.token,
            user_id: redeemed.user.id,
            user_name: redeemed.user.name,
            expires_at: redeemed.expires_at,
        })
    }

    /// Whether the proxy offers or requires a Discord login, and whom the current session (if any)
    /// belongs to — `user` is `None` when no session was sent or the proxy no longer accepts it.
    ///
    /// Retries once briefly when the connection fails at startup so brief DNS, TLS, or system-proxy
    /// wakeups do not immediately send the user to the offline screen. A server that takes the
    /// connection but does not answer is given up on quickly: the user waits on this at every start.
    pub fn login_status(&self) -> Result<LoginStatus, ProxyError> {
        const TIMEOUT: Option<Duration> = Some(Duration::from_secs(15));
        let response = match self.get("/v1/auth/session", TIMEOUT) {
            Err(ProxyError::Network(err)) if err.is_connect() => {
                std::thread::sleep(Duration::from_millis(600));
                self.get("/v1/auth/session", TIMEOUT)?
            }
            answer => answer?,
        };
        let response = Self::check_status(response)?;
        let status: SessionDto = serde_json::from_slice(&read_capped(response, 64 * 1024)?)?;
        Ok(LoginStatus {
            available: status.login.available,
            required: status.login.required,
            user: status.user.map(|user| user.name),
        })
    }

    /// Builds a signed GET request for a proxy-relative path (`/v1/…`), returning the request and
    /// the [`CLOCK_OFFSET`] value used to sign it. The signature covers the exact path the proxy
    /// receives, so a captured request cannot be replayed or retargeted. A signed-in session goes
    /// along as a bearer token.
    fn signed_get_with_offset(&self, path: &str) -> Result<(RequestBuilder, i64), ProxyError> {
        let (timestamp, used_offset) = proxy_now_with_offset()?;
        let timestamp = timestamp.to_string();
        let nonce = random_nonce();
        let signing_string = format!("GET\n{path}\n{timestamp}\n{nonce}");
        let mut mac = HmacSha256::new_from_slice(self.secret.as_bytes()).map_err(|_| ProxyError::Signing)?;
        mac.update(signing_string.as_bytes());
        let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());

        let request = self
            .client
            .get(format!("{}{path}", self.base_url))
            .header(USER_AGENT, user_agent())
            .header("X-Drydock-Timestamp", timestamp)
            .header("X-Drydock-Nonce", nonce)
            .header("X-Drydock-Signature", signature);
        let request = match current_token() {
            Some(token) => request.header(AUTHORIZATION, format!("Bearer {token}")),
            None => request,
        };
        Ok((request, used_offset))
    }

    /// Sends a signed GET for `path` and hands back the proxy's answer as it is. An answer that shows
    /// this computer's clock is off corrects it (see [`CLOCK_OFFSET`]); when a `401` is not a
    /// missing Discord login and the effective offset has shifted since signing (either from this
    /// response or a concurrent request), it is signed again and sent once more.
    fn get(&self, path: &str, timeout: Option<Duration>) -> Result<Response, ProxyError> {
        let attempt = || -> Result<(Response, i64), ProxyError> {
            let (request, used_offset) = self.signed_get_with_offset(path)?;
            let request = match timeout {
                Some(timeout) => request.timeout(timeout),
                None => request,
            };
            Ok((request.send()?, used_offset))
        };
        let (response, used_offset) = attempt()?;
        note_proxy_clock(&response);
        if response.status() == StatusCode::UNAUTHORIZED {
            let shifted = (CLOCK_OFFSET.load(Ordering::Relaxed) - used_offset).abs() > CLOCK_TOLERANCE_SECS;
            let body = response.text().unwrap_or_default();
            if body.contains("login_required") {
                note_login_required();
                return Err(ProxyError::LoginRequired);
            }
            if shifted {
                return attempt().map(|(retry, _)| retry);
            }
            return Err(ProxyError::Unauthorized);
        }
        Ok(response)
    }

    /// [`Self::get`] with the status mapped onto an error.
    fn send(&self, path: &str) -> Result<Response, ProxyError> {
        Self::check_status(self.get(path, None)?)
    }

    /// Maps a proxy response's status onto a diagnosable error.
    ///
    /// `401` gets its own variant because the two realistic causes are both invisible otherwise: the
    /// signature covers a timestamp the proxy checks against a tight window, so a system clock the
    /// proxy's `Date` header could not correct rejects *every* request, and a rotated
    /// `DRYDOCK_HMAC_SECRET` looks identical. A bare "HTTP status client error (401 Unauthorized)"
    /// told the user neither.
    fn check_status(response: Response) -> Result<Response, ProxyError> {
        match response.status() {
            StatusCode::TOO_MANY_REQUESTS => Err(ProxyError::RateLimited),
            StatusCode::UNAUTHORIZED => {
                // The proxy says which: a bad signature, or a missing Discord sign-in.
                let body = response.text().unwrap_or_default();
                if body.contains("login_required") {
                    note_login_required();
                    Err(ProxyError::LoginRequired)
                } else {
                    Err(ProxyError::Unauthorized)
                }
            }
            StatusCode::FORBIDDEN => {
                let refused = response.error_for_status_ref().err();
                // Parsed rather than searched for: a CDN's own block page also says "banned".
                let banned = response
                    .json::<serde_json::Value>()
                    .is_ok_and(|body| body["error"] == "banned");
                if banned {
                    note_banned();
                    Err(ProxyError::Banned)
                } else {
                    Err(refused.map_or(ProxyError::Unauthorized, ProxyError::Network))
                }
            }
            _ => Ok(response.error_for_status()?),
        }
    }
}

/// Whether a proxy-supplied file name is safe to put in a request path.
///
/// The name goes straight into the URL that gets HMAC-signed. Anything reqwest would percent-encode
/// on the wire (spaces, non-ASCII) makes the path the proxy verifies differ from the one we signed,
/// so the request fails with an opaque `401` — and a name containing `/` or `..` would retarget the
/// request entirely. Restricting to characters that survive a URL round-trip unchanged avoids both.
fn is_safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+'))
}

fn repository_file(file: FileDto, path_prefix: &str) -> RepositoryFile {
    RepositoryFile {
        source_url: format!("{path_prefix}{}", file.name),
        relative_path: file.name,
        sha: file.sha,
    }
}

fn read_capped(response: Response, limit: u64) -> Result<Vec<u8>, ProxyError> {
    if response.content_length().is_some_and(|length| length > limit) {
        return Err(ProxyError::TooLarge);
    }
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(ProxyError::TooLarge);
    }
    Ok(bytes)
}

/// [`read_capped`] that gives up mid-body when `cancel` is set, so a slow or stalled transfer can
/// be abandoned instead of being waited out until the request timeout.
fn read_capped_cancellable(
    response: Response,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ProxyError> {
    if response.content_length().is_some_and(|length| length > limit) {
        return Err(ProxyError::TooLarge);
    }
    let mut reader = response.take(limit + 1);
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ProxyError::Cancelled);
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    if bytes.len() as u64 > limit {
        return Err(ProxyError::TooLarge);
    }
    Ok(bytes)
}

/// Whether a value is plain base64url, which goes into a signed path unencoded.
fn is_url_safe(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// What the proxy says about signing in (see [`ProxyClient::login_status`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginStatus {
    /// The proxy offers a Discord login.
    pub available: bool,
    /// The proxy refuses requests without one.
    pub required: bool,
    /// The name of the account the current session belongs to, if the proxy accepts it.
    pub user: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RedeemDto {
    token: String,
    user: SessionUserDto,
    expires_at: u64,
}

#[derive(Debug, Deserialize)]
struct SessionUserDto {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct SessionDto {
    login: LoginOfferDto,
    user: Option<SessionUserDto>,
}

#[derive(Debug, Deserialize)]
struct LoginOfferDto {
    available: bool,
    required: bool,
}

/// Seconds to add to this computer's clock to get the proxy's.
///
/// The proxy accepts a signature only within a short window around its own time, so a clock a few
/// minutes off would have every request turned away. Each answer carries the proxy's time in its
/// `Date` header; the difference is kept here and added to every timestamp signed after it.
static CLOCK_OFFSET: AtomicI64 = AtomicI64::new(0);

/// How far the two clocks may differ before [`CLOCK_OFFSET`] is corrected: well inside the proxy's
/// window, and well above the second the `Date` header is rounded to plus the time an answer takes.
const CLOCK_TOLERANCE_SECS: i64 = 15;

fn local_now() -> Option<i64> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(elapsed.as_secs()).ok()
}

/// The proxy's time as far as this computer can tell, Unix seconds, paired with the offset used.
fn proxy_now_with_offset() -> Result<(u64, i64), ProxyError> {
    let local = local_now().ok_or(ProxyError::Clock)?;
    let offset = CLOCK_OFFSET.load(Ordering::Relaxed);
    let adjusted = u64::try_from(local + offset).map_err(|_| ProxyError::Clock)?;
    Ok((adjusted, offset))
}

/// The proxy's time as far as this computer knows it, falling back to local Unix seconds.
pub(crate) fn proxy_now_or_local() -> u64 {
    proxy_now_with_offset()
        .map(|(now, _)| now)
        .ok()
        .or_else(|| local_now().and_then(|secs| u64::try_from(secs).ok()))
        .unwrap_or(0)
}

/// The proxy's time as far as this computer knows it, Unix seconds.
#[must_use]
pub fn proxy_clock_now() -> u64 {
    proxy_now_or_local()
}

/// Takes the proxy's time from `response`'s `Date` header, and reports whether that corrected
/// [`CLOCK_OFFSET`].
fn note_proxy_clock(response: &Response) -> bool {
    let Some(proxy) = response
        .headers()
        .get(DATE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_http_date)
    else {
        return false;
    };
    let Some(local) = local_now() else {
        return false;
    };
    match corrected_offset(CLOCK_OFFSET.load(Ordering::Relaxed), proxy - local) {
        Some(offset) => {
            CLOCK_OFFSET.store(offset, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// The offset to keep once an answer showed `observed`, or `None` to keep `current`: a difference
/// within the tolerance is the rounding of the `Date` header, not a clock that is off.
fn corrected_offset(current: i64, observed: i64) -> Option<i64> {
    ((observed - current).abs() > CLOCK_TOLERANCE_SECS).then_some(observed)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

/// Unix seconds of an HTTP date in the one form servers send (`Sun, 06 Nov 1994 08:49:37 GMT`).
fn parse_http_date(text: &str) -> Option<i64> {
    let (weekday, rest) = text.split_once(", ")?;
    if !matches!(weekday, "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat" | "Sun") {
        return None;
    }
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month_name = parts.next()?;
    let month = MONTHS.iter().position(|name| *name == month_name)? as u32 + 1;
    let year: u32 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':');
    let hour: u32 = clock.next()?.parse().ok()?;
    let minute: u32 = clock.next()?.parse().ok()?;
    let second: u32 = clock.next()?.parse().ok()?;
    if clock.next().is_some() || parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    if !(1970..=9999).contains(&year)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some(
        days_from_civil(i64::from(year), i64::from(month), i64::from(day)) * 86_400
            + i64::from(hour) * 3_600
            + i64::from(minute) * 60
            + i64::from(second),
    )
}

/// Days from 1970-01-01 to a Gregorian date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    // Months counted from March, so the leap day ends the year.
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn random_nonce() -> String {
    let mut raw = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut raw);
    let mut hex = String::with_capacity(32);
    for byte in raw {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether `bytes` is an unlock Lua: a line that starts with an `addappid(` or `setManifestid(` call,
/// commented out or not. The whole body is searched, since providers put a header of comments first,
/// and an HTML or JSON error page never counts.
pub(crate) fn looks_like_lua(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let start = text.trim_start();
    if start.starts_with('<') || start.starts_with('{') {
        return false;
    }
    text.lines().any(|line| {
        let line = line.trim_start();
        let line = line.strip_prefix("--").map_or(line, str::trim_start);
        ["addappid", "setManifestid"].iter().any(|call| {
            line.strip_prefix(call)
                .is_some_and(|rest| rest.trim_start().starts_with('('))
        })
    })
}

/// Resolves the proxy base URL (origin only, e.g. `https://proxy.example`).
///
/// Thin re-export of [`crate::config::proxy_base_url`]; see that module for the resolution order
/// (environment → Settings → build-time default).
#[must_use]
pub fn proxy_base_url() -> Option<String> {
    crate::config::proxy_base_url()
}

/// Resolves the shared HMAC secret used to sign proxy requests.
///
/// Thin re-export of [`crate::config::hmac_secret`].
#[must_use]
pub fn hmac_secret() -> Option<String> {
    crate::config::hmac_secret()
}

#[derive(Debug, Deserialize)]
struct GamelistDto {
    #[serde(default)]
    games: Vec<GameDto>,
}

#[derive(Debug, Deserialize)]
struct GameDto {
    #[serde(default)]
    appid: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ServiceManifestDto {
    #[serde(default)]
    version: String,
    #[serde(default)]
    files: Vec<FileDto>,
}

#[derive(Debug, Deserialize)]
struct DenuvoFixesDto {
    #[serde(default)]
    fixes: Vec<DenuvoFixDto>,
    #[serde(default)]
    manifests: Vec<FileDto>,
}

#[derive(Debug, Deserialize)]
struct DenuvoFixDto {
    #[serde(default)]
    appid: u32,
    lua: FileDto,
    #[serde(default)]
    zip_parts: Vec<FileDto>,
}

#[derive(Debug, Deserialize)]
struct FileDto {
    #[serde(default)]
    name: String,
    #[serde(default)]
    sha: String,
}

#[derive(Debug, Deserialize)]
struct RepacksDto {
    #[serde(default)]
    repacks: Vec<RepackDto>,
}

#[derive(Debug, Deserialize)]
struct RepackDto {
    #[serde(default)]
    appid: u32,
    #[serde(default)]
    sources: Vec<RepackSourceDto>,
}

#[derive(Debug, Deserialize)]
struct RepackSourceDto {
    #[serde(default)]
    repacker: String,
    #[serde(default)]
    link: String,
}

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("The proxy address or access secret is not configured in this build")]
    MissingConfig,
    #[error("Too many requests — wait a minute before adding another game")]
    RateLimited,
    #[error(
        "The proxy rejected this build's credentials. Check that your system clock is correct (requests \
         are signed with a timestamp) — if it is, this Drydock build is too old and needs updating."
    )]
    Unauthorized,
    #[error("Sign in with Discord first (Settings ▸ Discord login)")]
    LoginRequired,
    #[error("This Discord account is blocked")]
    Banned,
    #[error("The configured proxy address cannot be used: {0}")]
    InvalidAddress(&'static str),
    #[error("The proxy offered a file with an unusable name: {0}")]
    UnsafeFileName(String),
    #[error("A proxy response exceeded the maximum allowed size")]
    TooLarge,
    #[error("The unlock file for App {0} was empty or not a valid Lua script")]
    InvalidLua(u32),
    #[error("This game is not available for Ubisoft activation (no magicfiles for App {0})")]
    MagicfilesUnavailable(u32),
    #[error("No depot download data is available for App {0}")]
    DepotUnavailable(u32),
    #[error("{0} changed while it was being loaded. Refresh and try again.")]
    ContentChanged(String),
    #[error("The request was cancelled")]
    Cancelled,
    #[error("The proxy request could not be signed")]
    Signing,
    #[error("The system clock is set before the Unix epoch")]
    Clock,
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{}", format_network_error(.0, "the server"))]
    Network(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

fn deepest_error_cause(err: &dyn std::error::Error) -> Option<String> {
    let mut current = err.source()?;
    while let Some(source) = current.source() {
        current = source;
    }
    let normalized = current
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.is_empty() {
        return None;
    }
    const MAX_CAUSE_CHARS: usize = 100;
    if normalized.chars().count() <= MAX_CAUSE_CHARS {
        Some(normalized)
    } else {
        let truncated: String = normalized.chars().take(MAX_CAUSE_CHARS - 1).collect();
        Some(format!("{}…", truncated.trim_end()))
    }
}

pub(crate) fn format_network_error(err: &reqwest::Error, target: &str) -> String {
    if let Some(status) = err.status() {
        return format!("{target} returned HTTP {}", status.as_u16());
    }
    let detail = deepest_error_cause(err);
    let base = if err.is_timeout() {
        format!("Timed out connecting to {target}")
    } else if err.is_connect() {
        match &detail {
            Some(_) => format!("Could not reach {target}"),
            None => format!("Could not reach {target} (check your internet connection)"),
        }
    } else if err.is_body() || err.is_decode() {
        format!("Connection to {target} was interrupted")
    } else {
        format!("Network error talking to {target}")
    };
    match detail {
        Some(detail) => format!("{base}: {detail}"),
        None => base,
    }
}

#[cfg(test)]
pub(crate) struct ClockTestGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for ClockTestGuard {
    fn drop(&mut self) {
        CLOCK_OFFSET.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(crate) fn lock_clock_for_test() -> ClockTestGuard {
    static CLOCK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = CLOCK_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    CLOCK_OFFSET.store(0, Ordering::Relaxed);
    ClockTestGuard { _lock: guard }
}

#[cfg(test)]
pub(crate) fn set_clock_offset_for_test(_guard: &ClockTestGuard, offset: i64) {
    CLOCK_OFFSET.store(offset, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_dates_read_as_unix_seconds() {
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            parse_http_date("Thu, 29 Feb 2024 00:00:00 GMT"),
            Some(1_709_164_800)
        );
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_http_date("Fri, 27 Nov 2026 23:59:59 GMT"),
            Some(1_795_823_999)
        );
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 CET"), None);
        assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), None);
        assert_eq!(parse_http_date("Thu, 31 Feb 2024 00:00:00 GMT"), None);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 -1:00:00 GMT"), None);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT extra"), None);
        assert_eq!(parse_http_date(""), None);
    }

    #[test]
    fn a_request_turned_away_for_the_clock_is_signed_again_with_the_proxys_time() {
        use std::io::{BufRead, BufReader, Write};

        let _clock = lock_clock_for_test();
        // A proxy whose clock reads 1994: anything signed more than a minute from that is refused.
        const PROXY_NOW: i64 = 784_111_777;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let mut answered = Vec::new();
            for stream in listener.incoming().take(2) {
                let mut stream = stream.expect("connection");
                let mut timestamp = None;
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("request line");
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("x-drydock-timestamp:") {
                        timestamp = value.trim().parse::<i64>().ok();
                    }
                }
                let fresh = timestamp.is_some_and(|signed| (signed - PROXY_NOW).abs() <= 60);
                let (status, body) = if fresh {
                    (
                        "200 OK",
                        r#"{"login":{"available":true,"required":true},"user":null}"#,
                    )
                } else {
                    ("401 Unauthorized", r#"{"error":"unauthorized"}"#)
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nDate: Sun, 06 Nov 1994 08:49:37 GMT\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("answer");
                answered.push(fresh);
            }
            answered
        });

        let client = ProxyClient {
            client: Client::builder().build().expect("client"),
            base_url: format!("http://127.0.0.1:{port}"),
            secret: "test".to_owned(),
        };
        let status = client.login_status();
        assert!(status.expect("answered after the correction").required);
        assert_eq!(server.join().expect("server"), [false, true]);
    }

    #[test]
    fn concurrent_requests_both_retry_when_another_request_updated_the_clock_offset() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::Barrier;

        let _clock = lock_clock_for_test();
        const PROXY_NOW: i64 = 784_111_777;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let barrier = std::sync::Arc::new(Barrier::new(2));
        let server_barrier = std::sync::Arc::clone(&barrier);

        let server = std::thread::spawn(move || {
            let mut s1 = listener.incoming().next().expect("s1").expect("conn1");
            let mut s2 = listener.incoming().next().expect("s2").expect("conn2");
            let read_ts = |stream: &mut std::net::TcpStream| {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut ts = None;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("line");
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("x-drydock-timestamp:") {
                        ts = value.trim().parse::<i64>().ok();
                    }
                }
                ts
            };
            let send = |stream: &mut std::net::TcpStream, status: &str, body: &str| {
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nDate: Sun, 06 Nov 1994 08:49:37 GMT\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("write");
            };
            // Both initial requests arrive with unadjusted clock -> both receive 401.
            let _ = read_ts(&mut s1);
            let _ = read_ts(&mut s2);
            send(&mut s1, "401 Unauthorized", r#"{"error":"unauthorized"}"#);
            // Wait until both threads have sent initial requests and s1's retry arrives, ensuring
            // CLOCK_OFFSET was already updated by thread 1 before thread 2 reads its 401.
            let mut s3 = listener.incoming().next().expect("s3").expect("conn3");
            let ts3 = read_ts(&mut s3).expect("ts3");
            assert!((ts3 - PROXY_NOW).abs() <= 60);
            send(
                &mut s3,
                "200 OK",
                r#"{"login":{"available":true,"required":true},"user":null}"#,
            );
            drop(server_barrier);
            // Now let thread 2 see its 401 after CLOCK_OFFSET is already PROXY_NOW - local.
            send(&mut s2, "401 Unauthorized", r#"{"error":"unauthorized"}"#);
            let mut s4 = listener.incoming().next().expect("s4").expect("conn4");
            let ts4 = read_ts(&mut s4).expect("ts4");
            assert!((ts4 - PROXY_NOW).abs() <= 60);
            send(
                &mut s4,
                "200 OK",
                r#"{"login":{"available":true,"required":true},"user":null}"#,
            );
        });

        let c1 = ProxyClient {
            client: Client::builder().build().expect("client"),
            base_url: format!("http://127.0.0.1:{port}"),
            secret: "test".to_owned(),
        };
        let c2 = ProxyClient {
            client: Client::builder().build().expect("client"),
            base_url: format!("http://127.0.0.1:{port}"),
            secret: "test".to_owned(),
        };
        let t1 = std::thread::spawn(move || c1.login_status());
        let t2 = std::thread::spawn(move || c2.login_status());
        assert!(t1.join().expect("t1").expect("t1 ok").required);
        assert!(t2.join().expect("t2").expect("t2 ok").required);
        server.join().expect("server");
    }

    #[test]
    fn login_required_401_does_not_retry_even_when_clock_differs() {
        use std::io::{BufRead, BufReader, Write};

        let _clock = lock_clock_for_test();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let mut count = 0;
            for stream in listener.incoming().take(1) {
                let mut stream = stream.expect("connection");
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("line");
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let body = r#"{"error":"login_required"}"#;
                write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nDate: Sun, 06 Nov 1994 08:49:37 GMT\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("write");
                count += 1;
            }
            count
        });

        let client = ProxyClient {
            client: Client::builder().build().expect("client"),
            base_url: format!("http://127.0.0.1:{port}"),
            secret: "test".to_owned(),
        };
        let err = client.login_status().expect_err("must require login");
        assert!(matches!(err, ProxyError::LoginRequired));
        assert_eq!(server.join().expect("server"), 1);
    }

    #[test]
    fn only_the_proxys_own_ban_answer_counts_as_a_blocked_account() {
        use std::io::{BufRead, BufReader, Write};

        let _clock = lock_clock_for_test();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            for body in [r#"{"error":"banned"}"#, "<h1>Your IP has been banned</h1>"] {
                let (mut stream, _) = listener.accept().expect("connection");
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                while reader.read_line(&mut line).expect("line") > 2 {
                    line.clear();
                }
                write!(
                    stream,
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .expect("write");
            }
        });
        let client = ProxyClient {
            client: Client::builder().build().expect("client"),
            base_url: format!("http://127.0.0.1:{port}"),
            secret: "test".to_owned(),
        };
        assert!(matches!(client.login_status(), Err(ProxyError::Banned)));
        assert!(crate::login::take_banned());
        assert!(matches!(client.login_status(), Err(ProxyError::Network(_))));
        assert!(!crate::login::take_banned());
        server.join().expect("server");
    }

    #[test]
    fn invalid_source_parameter_is_rejected_before_signing() {
        let client = ProxyClient {
            client: Client::builder().build().expect("client"),
            base_url: "http://127.0.0.1:1".to_owned(),
            secret: "test".to_owned(),
        };
        assert!(matches!(
            client.download_lua_from(730, Some("ryu&admin=1")),
            Err(ProxyError::Signing)
        ));
        assert!(matches!(
            client.depot_package_from(730, Some("../evil"), &AtomicBool::new(false)),
            Err(ProxyError::Signing)
        ));
    }

    #[test]
    fn only_a_clock_that_is_off_moves_the_offset() {
        // The `Date` header is rounded to the second and arrives a moment late.
        assert_eq!(corrected_offset(0, 1), None);
        assert_eq!(corrected_offset(0, -CLOCK_TOLERANCE_SECS), None);
        // Five minutes behind, then the user fixed the clock.
        assert_eq!(corrected_offset(0, 300), Some(300));
        assert_eq!(corrected_offset(300, 299), None);
        assert_eq!(corrected_offset(300, 0), Some(0));
    }

    #[test]
    fn only_lua_looking_payloads_are_accepted() {
        assert!(looks_like_lua(b"addappid(440)\n"));
        assert!(looks_like_lua(b"-- setManifestid(440,\"1\")"));
        assert!(!looks_like_lua(b"<!DOCTYPE html><html>error</html>"));
        assert!(!looks_like_lua(b"{\"error\":\"addappid(440)\"}"));
        assert!(!looks_like_lua(b"print('addappid(440)')"));
        // Providers start with a header of comments that can run past the first few hundred bytes.
        let mut long = "-- Downloaded using DepotBox - https://depotbox.org/\n".repeat(10);
        long.push_str("addappid(440, 1, \"00\")\n");
        assert!(long.len() > 256 && looks_like_lua(long.as_bytes()));
    }

    #[test]
    fn builds_relative_source_url() {
        let file = repository_file(
            FileDto {
                name: "hid.dll".to_owned(),
                sha: "aa".to_owned(),
            },
            "/v1/service/file/",
        );
        assert_eq!(file.source_url, "/v1/service/file/hid.dll");
        assert_eq!(file.relative_path, "hid.dll");
        assert_eq!(file.file_name(), "hid.dll");
    }

    #[test]
    fn only_url_safe_file_names_are_signed() {
        assert!(is_safe_file_name("hid.dll"));
        assert!(is_safe_file_name("fix_part-01.zip"));
        // These all change under URL encoding, so the proxy would verify a different path than the
        // one we signed and answer 401 with no way for the user to tell why.
        assert!(!is_safe_file_name("my file.dll"));
        assert!(!is_safe_file_name("größe.dll"));
        assert!(!is_safe_file_name("a%20b.dll"));
        // …and these would retarget the request entirely.
        assert!(!is_safe_file_name("../../etc/passwd"));
        assert!(!is_safe_file_name("sub/file.dll"));
        assert!(!is_safe_file_name(""));
        assert!(!is_safe_file_name(".."));
    }

    #[test]
    fn hmac_matches_known_answer_vector() {
        // Same vector as proxy/README.md so both sides are provably identical.
        let signing_string = "GET\n/v1/lua/730\n1700000000\nabc123def4567890";
        let mut mac = HmacSha256::new_from_slice(b"test-secret").expect("hmac key");
        mac.update(signing_string.as_bytes());
        let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        assert_eq!(signature, "l+/pk0jM9UXgbgGYkAfnE+IS3yJ51BvqxMv8MMoY5cs=");
    }

    #[test]
    fn deepest_error_cause_unwraps_normalizes_and_truncates() {
        use std::fmt;

        #[derive(Debug)]
        struct Leaf(String);
        impl fmt::Display for Leaf {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl std::error::Error for Leaf {}

        #[derive(Debug)]
        struct Wrapper(Leaf);
        impl fmt::Display for Wrapper {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("outer url leaked")
            }
        }
        impl std::error::Error for Wrapper {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        assert_eq!(deepest_error_cause(&Leaf("no source".into())), None);
        assert_eq!(
            deepest_error_cause(&Wrapper(Leaf("  line1\n\tline2  ".into()))).as_deref(),
            Some("line1 line2")
        );

        let long = "ä".repeat(150);
        let truncated = deepest_error_cause(&Wrapper(Leaf(long))).expect("cause");
        assert!(truncated.chars().count() <= 100);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn network_error_formatting_surfaces_cause_without_leaking_url() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        drop(listener);

        let client = Client::builder().no_proxy().build().expect("client");
        let err = client
            .get(format!("http://{addr}/v1/auth/session"))
            .send()
            .expect_err("closed port must fail");
        let formatted = format_network_error(&err, "the server");
        assert!(
            formatted.starts_with("Could not reach the server: "),
            "unexpected format: {formatted}"
        );
        assert!(!formatted.contains("http://"), "must not leak URL: {formatted}");
        assert!(
            !formatted.contains("/v1/auth/session"),
            "must not leak path: {formatted}"
        );
    }
}
