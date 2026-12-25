use super::*;

#[cfg(feature = "screenshot")]
impl DrydockApp {
    /// Ordered pages the screenshot harness walks through (see [`crate::screenshot`]).
    pub const SCREENSHOT_PAGES: [&'static str; 27] = [
        "home",
        "home-list",
        "new-releases",
        "new-releases-list",
        "search",
        "repacks",
        "denuvo",
        "denuvo-list",
        "library",
        "add-game",
        "tools",
        "cloud",
        "details",
        "details-fix",
        "details-fix-menu",
        "activation",
        "settings",
        "guide",
        "guide-fixes",
        "downloads",
        // Last: the dialogs stay open over whatever comes after them.
        "source-picker",
        "crack-exe",
        "crack-zip",
        "about",
        "update",
        "login",
        "login-link",
    ];

    /// Switches the visible page by key so the harness can capture each one.
    pub fn screenshot_goto(&mut self, key: &str) {
        // Only the search page searches; everywhere else the query would cover the page.
        self.search.clear();
        self.store_view = StoreView::from_settings(key.ends_with("-list"));
        // Matched in memory, so a screenshot run never saves its layout over the user's choice.
        self.settings.store_list_view = self.store_view.is_list();
        if key != "source-picker" {
            self.source_picker = None;
        }
        if !key.starts_with("crack-") {
            self.crack_plan = None;
        }
        if let Ok(mut open) = SCREENSHOT_OPEN_MENU.lock() {
            *open = (key == "details-fix-menu").then_some("depot_download");
        }
        if key == "login" || key == "login-link" {
            self.about_open = false;
            self.update_prompt_open = false;
            self.login_gate = LoginGate::SignIn;
            if key == "login-link" {
                // A sign-in waiting on a browser that did not come up by itself.
                let (sender, receiver) = mpsc::channel();
                std::mem::forget(sender);
                self.login_receiver = Some(receiver);
                if let Ok(mut link) = self.login_link.lock() {
                    *link = Some(LoginLink {
                        url: "https://proxy.example/v1/auth/discord/login?port=50000&state=x".into(),
                        browser_error: Some(
                            "The link could not be opened: no program is set up in Windows to open this kind of link"
                                .into(),
                        ),
                        copied: false,
                    });
                }
            }
            return;
        }
        // Every other page is the app itself, past the sign-in.
        self.open_app();
        match key {
            "details" => {
                // Prefer an installed game so the Play buttons are exercised;
                // otherwise fall back to the first catalog app.
                let app_id = self
                    .manifests
                    .first()
                    .map(|manifest| manifest.app_id)
                    .or_else(|| self.catalog.first().map(|app| app.app_id));
                if let Some(app_id) = app_id {
                    self.open_details(app_id);
                } else {
                    self.page = Page::Details;
                }
            }
            "crack-exe" => {
                // An Unreal Engine game: Steam starts the starter, the crack goes beside the game.
                self.crack_plan = Some(CrackPlan {
                    app_id: 2_254_990,
                    name: "Permafrost".into(),
                    target: CrackTarget::Folder(PathBuf::from(r"D:\Games\Permafrost")),
                    exe: Some(GameExe {
                        relative: "Permafrost/Binaries/Win64/Permafrost-Win64-Shipping.exe".into(),
                        reason: ExeReason::UnrealShipping {
                            launcher: "Permafrost.exe".into(),
                        },
                    }),
                });
            }
            "crack-zip" => {
                // The same game as a ZIP: its exes come from the depot file list.
                let exes: Vec<String> = [
                    "Engine/Binaries/ThirdParty/CEF3/Win64/UnrealCEFSubProcess.exe",
                    "Engine/Binaries/Win64/CrashReportClient.exe",
                    "Permafrost.exe",
                    "Permafrost/Binaries/Win64/Permafrost-Win64-Shipping.exe",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect();
                self.crack_plan = Some(CrackPlan {
                    app_id: 2_254_990,
                    name: "Permafrost".into(),
                    exe: find_game_exe(&exes, &["Permafrost.exe".to_owned()], None),
                    target: CrackTarget::Zip {
                        path: PathBuf::from(r"C:\Users\Player\Desktop\2254990_crack.zip"),
                        exes,
                        data: Box::default(),
                    },
                });
            }
            "source-picker" => {
                // The picker as a download of a game every provider has, Ryu picked, no Hubcap key.
                let row = |source, listed, updated| SourceRow {
                    source,
                    listed,
                    updated,
                    needs_update: false,
                    retry_at: None,
                    catalog_stale: false,
                };
                self.source_picker = Some(SourcePicker {
                    app_id: 730,
                    name: "Counter-Strike 2".into(),
                    action: SourceAction::Download,
                    choice: Some(DepotSource::Ryu),
                    report: Some(SourceReport {
                        rows: vec![
                            row(DepotSource::DepotBox, Some(true), None),
                            row(DepotSource::SteamTools, None, None),
                            row(DepotSource::Ryu, Some(true), Some(1_791_590_400)),
                        ],
                        steam_build: Some(1_791_486_413),
                        problems: Vec::new(),
                    }),
                    receiver: None,
                });
                self.hubcap_key = None;
            }
            "details-fix" | "details-fix-menu" if BRAND.features.uses_fix_list() => {
                // A game with a fix: the installed game from "details", given a stand-in fix unless
                // the real list has one. A late list must not take it away again, so it is dropped.
                self.fixes_receiver = None;
                let app_id = self
                    .manifests
                    .first()
                    .map(|manifest| manifest.app_id)
                    .or_else(|| self.catalog.first().map(|app| app.app_id));
                if let Some(app_id) = app_id {
                    if self.fix_for(app_id).is_none() {
                        let file = |name: String| drydock_core::RepositoryFile {
                            source_url: format!("/v1/denuvo-fixes/file/{name}"),
                            relative_path: name,
                            sha: "0".repeat(40),
                        };
                        self.fixes.push(FixEntry {
                            app_id,
                            name: String::new(),
                            denuvo: Some(drydock_core::DenuvoFix {
                                lua: file(format!("{app_id}.lua")),
                                zip_parts: vec![file(format!("{app_id}.zip"))],
                            }),
                        });
                        self.fixes_loaded = true;
                        self.rebuild_fix_index();
                    }
                    self.open_details(app_id);
                }
            }
            "home" | "home-list" => {
                self.page = Page::Home;
                self.store_tab = StoreTab::Featured;
            }
            "new-releases" | "new-releases-list" => {
                self.page = Page::Home;
                self.store_tab = StoreTab::NewReleases;
            }
            "denuvo" | "denuvo-list" if BRAND.features.denuvo_tab => {
                self.page = Page::Home;
                self.store_tab = StoreTab::DenuvoWatch;
            }
            "repacks" if BRAND.features.repacks => {
                self.page = Page::Home;
                self.store_tab = StoreTab::Repacks;
            }
            "add-game" => {
                self.page = Page::Library;
                self.add_game_folder = Some(PathBuf::from("D:\\Games\\Onimusha Way of the Sword"));
            }
            "library" => self.page = Page::Library,
            "search" => {
                self.page = Page::Home;
                self.search = "counter".into();
            }
            "about" => {
                self.page = Page::Home;
                self.about_open = true;
            }
            "update" => {
                self.about_open = false;
                self.pending_update = Some(PreparedUpdate {
                    version: drydock_core::AppVersion::parse("9.9.9").expect("a valid version"),
                    source_path: PathBuf::new(),
                    target_path: PathBuf::new(),
                    sha256: String::new(),
                });
                self.update_prompt_open = true;
            }
            "tools" if BRAND.features.tools => self.page = Page::Tools,
            "cloud" if BRAND.features.cloud => self.page = Page::Cloud,
            "activation" => self.page = Page::Activation,
            "settings" => self.page = Page::Settings,
            "guide" => {
                self.guide_flow = GuideFlow::Activation;
                self.page = Page::Guide;
            }
            "guide-fixes" if BRAND.features.denuvo_fix => {
                self.guide_flow = GuideFlow::Fixes;
                self.page = Page::Guide;
            }
            "downloads" => {
                // Seed a representative in-progress job so the page renders with real chrome. Keep
                // the sender alive (leak it) so the poll doesn't flip the job to a disconnected error
                // state — the screenshot then shows the true downloading layout.
                let (sender, receiver) = mpsc::channel::<DownloadUpdate>();
                std::mem::forget(sender);
                self.download_job = Some(DownloadJob {
                    install_root: None,
                    verified: None,
                    app_id: 3_751_260,
                    name: "The Blood of Dawnwalker".into(),
                    kind: DownloadKind::Download,
                    cracked: false,
                    source: None,
                    cancel: Arc::new(AtomicBool::new(false)),
                    state: Arc::new(AtomicU8::new(crate::downloads::JOB_RUNNING)),
                    receiver,
                    preparing: None,
                    started: Instant::now(),
                    progress: Some(DownloadProgress {
                        app_id: 3_751_260,
                        stage: drydock_core::DownloadStage::Downloading,
                        done_bytes: 1_288_490_188,
                        total_bytes: 10_737_418_240,
                        network_bytes: 906_167_910,
                        disk_bytes: 1_288_490_188,
                        current_file: "Dawnwalker/Content/Paks/Dawnwalker-Windows.ucas".into(),
                    }),
                    speed_bps: 10_380_902.0,
                    peak_bps: 11_010_048.0,
                    disk_bps: 14_889_779.0,
                    peak_disk_bps: 15_728_640.0,
                    sample: None,
                    completion_rate: Default::default(),
                    finished: None,
                });
                self.page = Page::Downloads;
            }
            _ => self.page = Page::Home,
        }
    }
}
