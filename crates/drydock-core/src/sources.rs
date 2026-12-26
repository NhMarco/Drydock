//! Where an app's unlock and depot package come from, when the user picks it: one of the proxy's
//! providers, or Hubcap Manifest with their own key. Without a pick (`None`) the proxy chooses, in the
//! order it is configured with.

use std::sync::atomic::AtomicBool;

use serde::Deserialize;

use crate::depot::{DepotData, DepotDownloadError};
use crate::hubcap::{HubcapClient, HubcapError};
use crate::lua_clean::clean_lua;
use crate::proxy::{ProxyClient, ProxyError};

/// A provider the user can pick.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DepotSource {
    DepotBox,
    SteamTools,
    Ryu,
    /// Hubcap Manifest, with the user's own key.
    Hubcap,
}

impl DepotSource {
    pub const ALL: [Self; 4] = [Self::DepotBox, Self::SteamTools, Self::Ryu, Self::Hubcap];

    /// The name used on the wire and in the settings.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::DepotBox => "depotbox",
            Self::SteamTools => "steamtools",
            Self::Ryu => "ryu",
            Self::Hubcap => "hubcap",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DepotBox => "DEPOTBOX",
            Self::SteamTools => "STEAMTOOLS",
            Self::Ryu => "RYU",
            Self::Hubcap => "HUBCAPMANIFEST",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.key() == key)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InstallTarget {
    Steam,
    Download,
}

pub struct InstallPackage {
    pub data: DepotData,
    pub origin: Option<DepotSource>,
    pub foreign: std::collections::BTreeSet<u32>,
}

fn check_content(data: &DepotData, origin: Option<DepotSource>, target: InstallTarget) -> Result<(), String> {
    let source = origin.map_or("Automatic (provider unknown)", DepotSource::label);
    if data.has_no_content() {
        return Err(format!(
            "{source} returned no game content. No installation started."
        ));
    }
    if target == InstallTarget::Steam && data.lua.as_ref().is_none_or(|(_, bytes)| bytes.is_empty()) {
        return Err(format!("{source} returned an incomplete Steam package."));
    }
    Ok(())
}

/// Compare whole packages to one public build before either path writes anything.
/// Keep the proxy's normal fast path. Request individual alternatives only if needed.
pub fn install_package(
    proxy: &ProxyClient,
    hubcap: Option<&HubcapClient>,
    app_id: u32,
    source: Option<DepotSource>,
    target: InstallTarget,
    cancel: &AtomicBool,
) -> Result<InstallPackage, String> {
    let info = crate::steam_appinfo::fetch_app_info(app_id)
        .map_err(|why| format!("Could not verify the Windows build ({why})."))?;
    let build = crate::app_payloads::guard::PublicBuild::from_info(&info, app_id)
        .ok_or("Windows base game information is unavailable.")?;
    let (data, origin) = select_package(
        &build,
        source,
        target,
        cancel,
        || proxy.sources(app_id),
        |pick| depot_data_with_origin(proxy, hubcap, app_id, pick, cancel),
    )?;
    Ok(InstallPackage {
        data,
        origin,
        foreign: crate::steam_appinfo::non_windows_depots(&info, app_id),
    })
}

type Candidate = (DepotData, Option<DepotSource>);

fn select_package(
    build: &crate::app_payloads::guard::PublicBuild,
    source: Option<DepotSource>,
    target: InstallTarget,
    cancel: &AtomicBool,
    list: impl FnOnce() -> Result<Vec<ProxySource>, ProxyError>,
    mut load: impl FnMut(Option<DepotSource>) -> Result<Candidate, DepotDownloadError>,
) -> Result<Candidate, String> {
    use std::sync::atomic::Ordering;
    let mut queue = vec![source];
    let mut best = None;
    let mut missing = usize::MAX;
    let mut errors = Vec::new();
    let mut list = Some(list);
    while let Some(pick) = queue.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(DepotDownloadError::Cancelled.to_string());
        }
        let mut served = pick;
        match load(pick) {
            Ok((data, origin)) => {
                served = origin.or(pick);
                match check_content(&data, served, target).and_then(|()| {
                    build
                        .validate_base(&data.raw_manifests)
                        .map_err(|why| format!("{}: {why}", served.map_or("Automatic", DepotSource::label)))
                }) {
                    Err(why) => errors.push(why),
                    Ok(()) => {
                        let count = build.missing_count(&data.raw_manifests);
                        if count == 0 || source.is_some() {
                            return Ok((data, served));
                        }
                        // Optional content should never prevent a base game install.
                        if count < missing {
                            missing = count;
                            best = Some((data, served));
                        }
                    }
                }
            }
            Err(DepotDownloadError::Cancelled) => return Err(DepotDownloadError::Cancelled.to_string()),
            Err(
                error @ DepotDownloadError::Proxy(
                    ProxyError::RateLimited
                    | ProxyError::Unauthorized
                    | ProxyError::LoginRequired
                    | ProxyError::Banned
                    | ProxyError::MissingConfig,
                ),
            ) => {
                errors.push(error.to_string());
                break;
            }
            Err(error) => {
                let exhausted = pick.is_none() && matches!(error, DepotDownloadError::Proxy(_));
                errors.push(format!(
                    "{}: {error}",
                    pick.map_or("Automatic", DepotSource::label)
                ));
                if exhausted {
                    break;
                }
            }
        }
        if pick.is_none() && !cancel.load(Ordering::Relaxed) {
            let Some(fetch) = list.take() else { break };
            let providers = match fetch() {
                Ok(rows) => rows,
                Err(e) => {
                    errors.push(e.to_string());
                    break;
                }
            };
            for row in providers {
                let Some(next) = DepotSource::from_key(&row.name) else {
                    continue;
                };
                if next != DepotSource::Hubcap
                    && Some(next) != served
                    && !queue.contains(&Some(next))
                    && row.retry_after_seconds.unwrap_or_default() == 0
                {
                    queue.push(Some(next));
                }
            }
            queue.reverse();
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DepotDownloadError::Cancelled.to_string());
    }
    best.ok_or_else(|| errors.join(" "))
}

/// A date for the source picker, `05 Oct 2026`, from Unix seconds (UTC).
#[must_use]
pub fn day_label(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .map_or_else(String::new, |time| {
            time.to_zoned(jiff::tz::TimeZone::UTC)
                .strftime("%d %b %Y")
                .to_string()
        })
}

/// What the proxy says about one of its providers for an app (`GET /v1/sources/:appid`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ProxySource {
    pub name: String,
    /// Whether the provider lists the app; `None` when its list cannot tell.
    pub listed: Option<bool>,
    /// When it last updated the app's unlock, in Unix seconds, where its list says so.
    pub updated: Option<u64>,
    pub retry_after_seconds: Option<u64>,
    #[serde(default)]
    pub catalog_stale: bool,
}

fn from_hubcap(error: HubcapError) -> DepotDownloadError {
    match error {
        HubcapError::Cancelled => DepotDownloadError::Cancelled,
        other => DepotDownloadError::Source(other.to_string()),
    }
}

/// The app's depot package from `source` (the proxy's choice when `None`), parsed and ready to
/// download, verify or add to Steam. Hubcap's Lua is cleaned here, as the proxy cleans the others'.
pub fn depot_data(
    proxy: &ProxyClient,
    hubcap: Option<&HubcapClient>,
    app_id: u32,
    source: Option<DepotSource>,
    cancel: &AtomicBool,
) -> Result<DepotData, DepotDownloadError> {
    depot_data_with_origin(proxy, hubcap, app_id, source, cancel).map(|(data, _)| data)
}

pub fn depot_data_with_origin(
    proxy: &ProxyClient,
    hubcap: Option<&HubcapClient>,
    app_id: u32,
    source: Option<DepotSource>,
    cancel: &AtomicBool,
) -> Result<(DepotData, Option<DepotSource>), DepotDownloadError> {
    match source {
        Some(DepotSource::Hubcap) => {
            let hubcap = hubcap.ok_or_else(|| {
                DepotDownloadError::Source("add your Hubcap Manifest API key in Settings first".to_owned())
            })?;
            let package = hubcap.package(app_id, cancel).map_err(from_hubcap)?;
            let mut data = DepotData::parse_package(app_id, package)?;
            if let Some((_, lua)) = data.lua.as_mut() {
                *lua = clean_lua(&String::from_utf8_lossy(lua), Some(app_id)).into_bytes();
            }
            Ok((data, source))
        }
        other => {
            let (package, origin) = proxy
                .depot_package_with_origin(app_id, other.map(DepotSource::key), cancel)
                .map_err(|error| match error {
                    ProxyError::Cancelled => DepotDownloadError::Cancelled,
                    other => DepotDownloadError::Proxy(other),
                })?;
            DepotData::parse_package(app_id, package).map(|data| (data, origin))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use DepotSource::{DepotBox, Ryu, SteamTools};
    use InstallTarget::{Download, Steam};

    fn public_build() -> crate::app_payloads::guard::PublicBuild {
        crate::app_payloads::guard::PublicBuild::from_info(
            &serde_json::json!({"data":{"10":{"depots":{
                "branches":{"public":{"buildid":"9"}},
                "11":{"manifests":{"public":{"gid":"101"}}},
                "12":{"manifests":{"public":{"gid":"102"}}},
                "13":{"dlcappid":"33","manifests":{"public":{"gid":"103"}}}
            }}}}),
            10,
        )
        .unwrap()
    }

    fn fixture(ids: &[u32]) -> DepotData {
        let mut data = DepotData {
            app_id: 10,
            lua: Some(("10.lua".into(), vec![1])),
            ..DepotData::default()
        };
        for &id in ids {
            let gid = u64::from(id) + 90;
            data.raw_manifests.insert(format!("{id}_{gid}.manifest"), vec![1]);
            data.manifests.push(crate::depot::DepotManifest {
                depot_id: id,
                manifest_gid: gid,
                filenames_encrypted: false,
                files: vec![],
            });
        }
        data
    }

    fn providers() -> Vec<ProxySource> {
        serde_json::from_value(serde_json::json!([
            {"name":"depotbox"},{"name":"hubcap"},{"name":"steamtools"},{"name":"steamtools"},{"name":"ryu"}
        ]))
        .unwrap()
    }

    #[test]
    fn both_paths_replace_incomplete_packages_and_keep_the_actual_origin() {
        for target in [Steam, Download] {
            for ids in [&[11][..], &[11, 12], &[]] {
                let mut calls = vec![];
                let result = select_package(
                    &public_build(),
                    None,
                    target,
                    &AtomicBool::new(false),
                    || Ok(providers()),
                    |pick| {
                        calls.push(pick);
                        match pick {
                            None => Ok((fixture(ids), Some(DepotBox))),
                            Some(SteamTools) => Err(DepotDownloadError::Archive("invalid".into())),
                            Some(Ryu) => Ok((fixture(&[11, 12, 13]), pick)),
                            _ => panic!(),
                        }
                    },
                )
                .unwrap();
                assert_eq!(calls, [None, Some(SteamTools), Some(Ryu)]);
                assert_eq!(result.1, Some(Ryu));
                assert_eq!(result.0.raw_manifests.len(), 3);
            }
        }
    }

    #[test]
    fn manual_is_pinned_and_all_missing_is_an_error() {
        for target in [Steam, Download] {
            for source in [None, Some(DepotBox)] {
                let mut count = 0;
                let result = select_package(
                    &public_build(),
                    source,
                    target,
                    &AtomicBool::new(false),
                    || {
                        assert!(source.is_none());
                        Ok(providers())
                    },
                    |pick| {
                        count += 1;
                        Ok((fixture(&[11, 13]), pick.or(Some(DepotBox))))
                    },
                );
                assert!(result.is_err());
                assert_eq!(count, if source.is_some() { 1 } else { 3 });
            }
        }
    }

    #[test]
    fn skip_cooldown_and_keep_complete_base_if_dlc_unavailable() {
        let mut rows = providers();
        rows.last_mut().unwrap().retry_after_seconds = Some(60);
        let result = select_package(
            &public_build(),
            None,
            Steam,
            &AtomicBool::new(false),
            || Ok(rows),
            |pick| {
                if pick.is_none() {
                    return Ok((fixture(&[11, 12]), Some(DepotBox)));
                }
                assert_eq!(pick, Some(SteamTools));
                let mut data = fixture(&[11, 12, 13]);
                data.lua = None;
                Ok((data, pick))
            },
        )
        .unwrap();
        assert_eq!(result.1, Some(DepotBox));
    }

    #[test]
    fn cancellation_and_proxy_limits_stop_fallback() {
        let cancel = AtomicBool::new(false);
        for limited in [true, false] {
            let result = select_package(
                &public_build(),
                None,
                Download,
                &cancel,
                || panic!(),
                |_| {
                    if limited {
                        return Err(DepotDownloadError::Proxy(ProxyError::RateLimited));
                    }
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok((fixture(&[11, 12]), Some(DepotBox)))
                },
            );
            assert!(result.is_err());
        }
    }

    #[test]
    fn empty_install_package_reports_the_provider_without_network() {
        let data = DepotData::default();
        for source in DepotSource::ALL {
            assert!(
                check_content(&data, Some(source), InstallTarget::Download)
                    .unwrap_err()
                    .contains(source.label())
            );
        }
        assert!(
            check_content(&data, None, InstallTarget::Steam)
                .unwrap_err()
                .contains("Automatic")
        );
    }

    #[test]
    fn every_source_round_trips_its_key() {
        for source in DepotSource::ALL {
            assert_eq!(DepotSource::from_key(source.key()), Some(source));
        }
        assert_eq!(DepotSource::from_key(""), None);
        assert_eq!(DepotSource::from_key("automatic"), None);
    }

    #[test]
    fn dates_read_as_days() {
        assert_eq!(day_label(1_791_486_413), "08 Oct 2026");
    }
}
