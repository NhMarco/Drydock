use super::super::*;

impl DrydockApp {
    /// Forgets the Hubcap key; the games only Hubcap has leave the catalogue with it.
    pub(in crate::ui) fn remove_hubcap_key(&mut self) {
        drydock_core::hubcap::forget_key(&drydock_core::hubcap::key_path(&self.paths.settings_dir()));
        self.hubcap_key = None;
        self.hubcap_usage = None;
        self.hubcap_catalog = Arc::new(Vec::new());
        self.apply_catalog();
        self.status = "Hubcap Manifest key removed".into();
        self.status_error = false;
    }

    /// The HUBCAP MANIFEST panel in Settings: add, check or remove the key.
    pub(in crate::ui) fn hubcap_controls(&mut self, ui: &mut egui::Ui) {
        section_label(ui, "HUBCAP MANIFEST");
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                RichText::new(branded!(
                    "With your own API key from hubcapmanifest.com, HUBCAPMANIFEST becomes a source you can \
                     pick when you add or download a game, and the games only Hubcap has join the Store. The \
                     key stays on this computer and is never sent to the {product} server."
                ))
                .size(11.0)
                .color(MUTED),
            )
            .wrap(),
        );
        ui.add_space(10.0);
        if self.hubcap_key.is_some() {
            if !self.offline_mode && self.hubcap_usage.is_none() && self.hubcap_check.is_none() {
                self.start_hubcap_check(None);
            }
            let (text, color) = match &self.hubcap_usage {
                Some(Ok(usage)) => (
                    format!(
                        "Key saved · {} of {} downloads left today",
                        usage.remaining, usage.limit
                    ),
                    VERDIGRIS,
                ),
                Some(Err(error)) => (format!("Key saved · {error}"), AMBER),
                None if self.offline_mode => ("Key saved · offline".to_owned(), MUTED),
                None => ("Key saved · checking…".to_owned(), MUTED),
            };
            ui.label(RichText::new(text).size(12.0).color(color));
            ui.add_space(8.0);
            if ui
                .add(ghost_button("REMOVE KEY"))
                .on_hover_text("Forget the key on this computer")
                .clicked()
            {
                self.remove_hubcap_key();
            }
        } else {
            let checking = self.hubcap_check.is_some();
            ui.add_sized(
                [ui.available_width(), 42.0],
                egui::TextEdit::singleline(&mut self.hubcap_key_draft)
                    .password(true)
                    .hint_text("Your Hubcap Manifest API key")
                    .margin(egui::Margin::symmetric(12, 10)),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ready = !checking && !self.hubcap_key_draft.trim().is_empty();
                if ui
                    .add_enabled(ready, primary_button("SAVE KEY"))
                    .on_hover_text("Checks the key with Hubcap Manifest, then keeps it")
                    .clicked()
                {
                    let key = self.hubcap_key_draft.trim().to_owned();
                    self.start_hubcap_check(Some(key));
                }
                if checking {
                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                    ui.label(RichText::new("Checking the key…").size(11.5).color(MUTED));
                }
            });
        }
    }

    /// Forces a game-list refresh from the Settings button, subject to the rate limiter.
    pub(in crate::ui) fn force_catalog_refresh(&mut self) {
        if !self.require_online() {
            return;
        }
        if self.catalog_receiver.is_some() {
            self.status = "A game-list refresh is already running.".into();
            self.status_error = false;
            return;
        }
        match self.catalog_limiter.check() {
            Ok(()) => {
                self.start_catalog_refresh(true);
                self.denuvo_loaded = false;
                self.start_denuvo_refresh(true);
                self.status = "Refreshing the game list…".into();
                self.status_error = false;
            }
            Err(retry) => {
                self.status = format!(
                    "Too many refreshes. Please wait {}s before trying again.",
                    retry.as_secs().max(1)
                );
                self.status_error = true;
            }
        }
    }

    /// Re-opens the prompt when an update is already staged, or triggers a fresh background check.
    pub(in crate::ui) fn start_manual_update_check(&mut self) {
        if self.pending_update.is_some() {
            self.update_prompt_open = true;
            return;
        }
        if !self.require_online() {
            return;
        }
        self.manual_update_check = true;
        self.status = "Checking for updates…".into();
        self.status_error = false;
        self.start_update_check();
    }

    pub(in crate::ui) fn refresh_steam(&mut self) {
        self.outdate_running_scan();
        self.steam = discover_steam(path_if_present(&self.steam_directory_draft));
        self.conflicts = detect_conflicting_software(self.steam.root.as_deref());
        self.fix_status_cache.clear();
        self.library_dirty = true;
        match load_manifests(&self.steam) {
            Ok(manifests) => {
                self.manifests = manifests;
                self.status = if self.steam.root.is_some() {
                    format!("Loaded {} installed Steam games", self.manifests.len())
                } else {
                    "Steam was not found. Select its folder in Settings.".into()
                };
                self.status_error = self.steam.root.is_none();
                self.release_old_update_blocks();
            }
            Err(error) => {
                self.manifests.clear();
                self.status = format!("Steam library could not be read: {error}");
                self.status_error = true;
            }
        }
        self.service_status = None;
        self.sync_service_preferences();
        self.refresh_service_status();
    }

    /// Validates the Steam directory draft text field, returning a cached result.
    ///
    /// The cache key is the trimmed draft string; stat() only runs when the user
    /// actually changes the text. The check verifies:
    ///   1. The path exists on disk.
    ///   2. The platform Steam launcher is present (`steam.exe` / `steam.sh`).
    ///   3. The `steamapps` directory is present (required for a usable root).
    pub(in crate::ui) fn validate_steam_draft(&mut self) -> SteamDirValidation {
        let draft = self.steam_directory_draft.trim().to_owned();
        if let Some((ref cached, ref result)) = self.validated_steam_path
            && cached == &draft
        {
            return result.clone();
        }
        let result = if draft.is_empty() {
            SteamDirValidation::Empty
        } else {
            let path = Path::new(&draft);
            if !path.is_dir() {
                SteamDirValidation::NotFound
            } else if !is_valid_steam_directory(Some(path)) {
                SteamDirValidation::MissingExecutable
            } else if !path.join("steamapps").is_dir() {
                SteamDirValidation::MissingSteamapps
            } else {
                SteamDirValidation::Valid
            }
        };
        self.validated_steam_path = Some((draft, result.clone()));
        result
    }

    /// The configured games folder, if one is set — where a fresh Drydock download installs. `None`
    /// falls back to Steam's `steamapps\common`, see [`crate::downloads::depot_install_root`].
    pub(in crate::ui) fn games_directory(&self) -> Option<PathBuf> {
        path_if_present(&self.settings.games_directory).map(Path::to_path_buf)
    }

    pub(in crate::ui) fn save_games_directory(&mut self) -> bool {
        self.validated_games_path = None;
        let previous = std::mem::replace(
            &mut self.settings.games_directory,
            self.games_directory_draft.trim().to_owned(),
        );
        match self.write_settings() {
            Ok(()) => {
                self.status = "Settings saved".into();
                self.status_error = false;
                true
            }
            Err(error) => {
                self.settings.games_directory = previous;
                self.status = format!("Settings could not be saved: {error}");
                self.status_error = true;
                false
            }
        }
    }

    pub(in crate::ui) fn save_steam_directory(&mut self) -> bool {
        let previous = std::mem::replace(
            &mut self.settings.steam_directory,
            self.steam_directory_draft.trim().to_owned(),
        );
        match self.write_settings() {
            Ok(()) => {
                self.status = "Settings saved".into();
                self.status_error = false;
                true
            }
            Err(error) => {
                self.settings.steam_directory = previous;
                self.status = format!("Settings could not be saved: {error}");
                self.status_error = true;
                false
            }
        }
    }

    /// Writes the settings to disk, refusing while the on-disk file is quarantined or unreadable.
    ///
    /// In that state the real `added_apps` / `installed_games` / `launch_paths` may still be in the
    /// file (or its quarantined copy) while `self.settings` holds defaults, so saving would destroy
    /// them. `discard_broken_settings` clears the block once the user has decided.
    pub(in crate::ui) fn write_settings(&self) -> Result<(), String> {
        if self.settings_read_only {
            return Err(
                "the settings file on disk is unreadable — saving is disabled so your library is not \
                 overwritten (Settings ▸ DISCARD BROKEN SETTINGS to start fresh)"
                    .to_owned(),
            );
        }
        self.settings
            .save(&self.paths.settings_file())
            .map_err(|error| error.to_string())
    }

    /// Persists the settings, **always** surfacing a failure in the status bar.
    ///
    /// Every queue/library mutation goes through here. Callers used to discard the result, so a
    /// failed write (full disk, antivirus lock, missing rights) left the user believing their
    /// change was stored while it only lived in memory until the next launch.
    pub(in crate::ui) fn persist_settings(&mut self) -> Result<(), String> {
        self.library_dirty = true;
        let result = self.write_settings();
        if let Err(error) = &result {
            self.status = ellipsize(&format!("Your change could not be saved: {error}"), 160);
            self.status_error = true;
        }
        result
    }

    /// Accepts the loss of an unreadable settings file and re-enables saving, starting from whatever
    /// is currently in memory (the defaults). The quarantined copy stays on disk either way.
    pub(in crate::ui) fn discard_broken_settings(&mut self) {
        self.settings_read_only = false;
        match self.write_settings() {
            Ok(()) => {
                self.status = "Started a fresh settings file. The unreadable one was kept beside it.".into();
                self.status_error = false;
            }
            Err(error) => {
                self.settings_read_only = true;
                self.status = format!("A fresh settings file could not be written: {error}");
                self.status_error = true;
            }
        }
    }

    pub(in crate::ui) fn settings_page(&mut self, ui: &mut egui::Ui) {
        page_heading(ui, "SETTINGS");
        ui.add_space(22.0);
        content_column(ui, FORM_CONTENT_WIDTH, |ui| {
            if self.offline_mode {
                panel(ui, |ui| {
                    section_label(ui, "OFFLINE MODE");
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(branded!(
                            "{product} is running offline. Connect to browse the store, refresh catalogs, and download."
                        ))
                        .size(11.5)
                        .color(MUTED),
                    );
                    ui.add_space(10.0);
                    if ui.add(primary_button("RECONNECT / SIGN IN")).clicked() {
                        self.reconnect_online();
                    }
                });
                ui.add_space(16.0);
            }
            if self.discord_session.is_some()
                || self.login_offer.as_ref().is_some_and(|offer| offer.available)
            {
                panel(ui, |ui| {
                    section_label(ui, "DISCORD LOGIN");
                    ui.add_space(8.0);
                    self.login_controls(ui, false);
                });
                ui.add_space(16.0);
            }
            panel(ui, |ui| self.hubcap_controls(ui));
            ui.add_space(16.0);
            // Where Drydock installs the games it downloads itself. Empty keeps the old behaviour
            // (Steam's own library), so an existing setup is unaffected until the user picks a folder.
            panel(ui, |ui| {
                ui.horizontal(|ui| {
                    section_label(ui, "GAMES FOLDER");
                    if self.games_directory_draft.trim() != self.settings.games_directory.trim() {
                        ui.add_space(10.0);
                        ui.label(RichText::new("Unsaved changes").size(10.5).strong().color(AMBER));
                    }
                });
                ui.add_space(10.0);
                ui.add_sized(
                    [ui.available_width(), 42.0],
                    egui::TextEdit::singleline(&mut self.games_directory_draft)
                        .hint_text(branded!("Install folder for games downloaded in {product}"))
                        .margin(egui::Margin::symmetric(12, 10)),
                );
                let draft = self.games_directory_draft.trim().to_owned();
                if draft.is_empty() {
                    let fallback = self.steam.root.as_ref().map_or_else(
                        || "Steam folder not set — pick a games folder here".to_owned(),
                        |root| root.join("steamapps").join("common").display().to_string(),
                    );
                    ui.label(
                        RichText::new(format!("Using Steam's library: {fallback}"))
                            .size(11.0)
                            .color(MUTED),
                    );
                } else {
                    let exists = if let Some((ref cached, exists)) = self.validated_games_path
                        && cached == &draft
                    {
                        exists
                    } else {
                        let exists = Path::new(&draft).is_dir();
                        self.validated_games_path = Some((draft, exists));
                        exists
                    };
                    if exists {
                        ui.label(RichText::new("Folder found").size(11.0).color(VERDIGRIS));
                    } else {
                        ui.label(
                            RichText::new("Folder does not exist yet — it is created on the first download")
                                .size(11.0)
                                .color(AMBER),
                        );
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(primary_button("SAVE"))
                        .on_hover_text("Save the folder new downloads install into")
                        .clicked()
                    {
                        self.save_games_directory();
                    }
                    if ui
                        .add(ghost_button("BROWSE"))
                        .on_hover_text("Open a file picker to select the games folder")
                        .clicked()
                    {
                        let mut dialog = rfd::FileDialog::new().set_title("Select games folder");
                        let current = Path::new(self.games_directory_draft.trim());
                        if current.is_dir() {
                            dialog = dialog.set_directory(current);
                        }
                        if let Some(folder) = dialog.pick_folder() {
                            self.games_directory_draft = folder.display().to_string();
                            self.validated_games_path = None;
                            self.status = "Games folder selected. Save to apply it.".into();
                            self.status_error = false;
                        }
                    }
                    if !self.games_directory_draft.trim().is_empty()
                        && ui
                            .add(ghost_button("USE STEAM LIBRARY"))
                            .on_hover_text("Clear the folder and install into Steam's library again")
                            .clicked()
                    {
                        self.games_directory_draft.clear();
                        self.validated_games_path = None;
                        self.save_games_directory();
                    }
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Only applies to new downloads. Updates use the folder registered in your \
                         library, or the Steam install when no folder is registered.",
                    )
                    .size(10.0)
                    .color(MUTED),
                );
            });

            ui.add_space(16.0);
            if cfg!(target_os = "linux") {
                panel(ui, |ui| {
                    section_label(ui, "WINDOWS GAMES ON LINUX");
                    ui.label("Install Wine to launch downloaded Windows games. Each game keeps its own Wine environment.");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.wine_executable_draft)
                            .hint_text("wine (default), or path to Wine executable"),
                    );
                    ui.horizontal(|ui| {
                        if ui.add(ghost_button("BROWSE")).clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .set_title("Choose Wine executable")
                                .pick_file()
                        {
                            self.wine_executable_draft = path.display().to_string();
                        }
                        if ui.add(primary_button("SAVE")).clicked() {
                            let previous = std::mem::replace(
                                &mut self.settings.wine_executable,
                                self.wine_executable_draft.trim().to_owned(),
                            );
                            if self.persist_settings().is_err() {
                                self.settings.wine_executable = previous;
                            } else {
                                self.status = "Wine executable saved".into();
                                self.status_error = false;
                            }
                        }
                    });
                });
                ui.add_space(16.0);
            }
            panel(ui, |ui| {
                ui.horizontal(|ui| {
                    section_label(ui, "STEAM FOLDER");
                    if self.steam_directory_draft.trim() != self.settings.steam_directory.trim() {
                        ui.add_space(10.0);
                        ui.label(RichText::new("Unsaved changes").size(10.5).strong().color(AMBER));
                    }
                });
                ui.add_space(10.0);
                ui.add_sized(
                    [ui.available_width(), 42.0],
                    egui::TextEdit::singleline(&mut self.steam_directory_draft)
                        .hint_text("Steam directory")
                        .margin(egui::Margin::symmetric(12, 10)),
                );
                // Real-time validation indicator below the text field.
                match self.validate_steam_draft() {
                    SteamDirValidation::Empty => {}
                    SteamDirValidation::NotFound => {
                        ui.label(RichText::new("Folder does not exist").size(11.0).color(DANGER));
                    }
                    SteamDirValidation::MissingExecutable => {
                        ui.label(
                            RichText::new("Not a Steam folder — missing steam.exe / steam.sh")
                                .size(11.0)
                                .color(DANGER),
                        );
                    }
                    SteamDirValidation::MissingSteamapps => {
                        ui.label(
                            RichText::new("Steam executable found, but steamapps folder is missing")
                                .size(11.0)
                                .color(AMBER),
                        );
                    }
                    SteamDirValidation::Valid => {
                        ui.label(RichText::new("Steam folder found").size(11.0).color(VERDIGRIS));
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(primary_button("SAVE AND RELOAD"))
                        .on_hover_text("Save the Steam directory and reload installed games")
                        .clicked()
                        && self.save_steam_directory()
                    {
                        self.refresh_steam();
                    }
                    if ui
                        .add(ghost_button("AUTO-DETECT"))
                        .on_hover_text("Automatically find the Steam installation folder")
                        .clicked()
                    {
                        let discovery = discover_steam(None);
                        if let Some(root) = discovery.root {
                            self.steam_directory_draft = root.display().to_string();
                            self.validated_steam_path = None;
                            self.status = "Steam folder detected".into();
                            self.status_error = false;
                        } else {
                            self.status = "Steam could not be detected automatically".into();
                            self.status_error = true;
                        }
                    }
                    if ui
                        .add(ghost_button("BROWSE"))
                        .on_hover_text("Open a file picker to select the Steam folder")
                        .clicked()
                    {
                        let mut dialog = rfd::FileDialog::new().set_title("Select Steam folder");
                        let current = std::path::Path::new(self.steam_directory_draft.trim());
                        if current.is_dir() {
                            dialog = dialog.set_directory(current);
                        }
                        if let Some(folder) = dialog.pick_folder() {
                            self.steam_directory_draft = folder.display().to_string();
                            self.validated_steam_path = None;
                            self.status = "Steam folder selected. Save to apply it.".into();
                            self.status_error = false;
                        }
                    }
                });
                ui.add_space(16.0);
                ui.separator();
                ui.add_space(10.0);
                ui.label(RichText::new("DATA FOLDER").size(9.5).strong().color(ACCENT));
                let data_dir = self.paths.settings_dir();
                ui.label(
                    RichText::new(data_dir.display().to_string())
                        .size(10.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(ghost_button("OPEN FOLDER")).clicked()
                        && let Err(error) = open_directory(&data_dir)
                    {
                        self.status = format!("Folder could not be opened: {error}");
                        self.status_error = true;
                    }
                    if ui.add(ghost_button("COPY PATH")).clicked() {
                        ui.ctx().copy_text(data_dir.display().to_string());
                        self.status = "Data folder path copied to clipboard".into();
                        self.status_error = false;
                    }
                });
            });

            // The Steam Service controls (install / reinstall / uninstall / restart Steam) live here.
            ui.add_space(16.0);
            let service_action = if STEAM_SERVICE_SUPPORTED {
                steam_service_card(
                    ui,
                    &self.steam,
                    self.service_status.as_ref(),
                    self.service_receiver.is_some(),
                    self.background_action.is_none(),
                )
            } else {
                steam_service_unsupported_card(ui);
                SteamServiceCardAction::None
            };
            match service_action {
                SteamServiceCardAction::Install | SteamServiceCardAction::Reinstall => {
                    self.install_steam_service();
                }
                SteamServiceCardAction::Uninstall => {
                    self.pending_confirm = Some(ConfirmAction::UninstallSteamService);
                }
                SteamServiceCardAction::Restart => {
                    self.pending_confirm = Some(ConfirmAction::RestartSteam);
                }
                SteamServiceCardAction::None => {}
            }

            ui.add_space(16.0);
            panel(ui, |ui| {
                section_label(ui, "GAME LIST");
                ui.add_space(6.0);
                ui.label(RichText::new(format!("{} games available", self.catalog.len())).color(TEXT));
                ui.add_space(10.0);
                let refreshing = self.catalog_receiver.is_some();
                if ui
                    .add_enabled(
                        !refreshing && !self.offline_mode,
                        primary_button("FORCE REFRESH GAME LIST"),
                    )
                    .on_disabled_hover_text(if self.offline_mode {
                        "Reconnect to refresh the game list"
                    } else {
                        "Refresh in progress"
                    })
                    .on_hover_text("Re-download the full game list (cached locally for 24 hours)")
                    .clicked()
                {
                    self.force_catalog_refresh();
                }
            });

            ui.add_space(16.0);
            panel(ui, |ui| {
                section_label(ui, "DOWNLOADS");
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Applies to new and resumed downloads (pause + resume to re-apply to a running one).",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add_space(12.0);

                // Max parallel CDN connections (0 in an old settings file migrates to the default).
                let mut connections = match self.settings.max_download_connections {
                    0 => Settings::DEFAULT_DOWNLOAD_CONNECTIONS,
                    n => n.clamp(1, Settings::MAXIMUM_DOWNLOAD_CONNECTIONS),
                };
                let conn_response = ui
                    .horizontal(|ui| {
                        ui.label(RichText::new("Max connections").size(12.0).color(ACCENT));
                        ui.add(egui::Slider::new(
                            &mut connections,
                            1..=Settings::MAXIMUM_DOWNLOAD_CONNECTIONS,
                        ))
                    })
                    .inner;
                let conn_changed = connections != self.settings.max_download_connections;
                if conn_changed {
                    self.settings.max_download_connections = connections;
                }
                if conn_response.drag_stopped()
                    || conn_response.lost_focus()
                    || (conn_changed && !conn_response.dragged())
                {
                    self.status_error = self.persist_settings().is_err();
                }

                ui.add_space(10.0);
                let mut mbps = self.settings.max_download_mbps;
                let mbps_response = ui
                    .horizontal(|ui| {
                        ui.label(RichText::new("Max speed").size(12.0).color(ACCENT));
                        let resp = ui.add(
                            egui::DragValue::new(&mut mbps)
                                .range(0..=100_000)
                                .speed(1.0)
                                .suffix(" MB/s"),
                        );
                        ui.label(
                            RichText::new(if mbps == 0 { "unlimited" } else { "" })
                                .size(11.0)
                                .color(MUTED),
                        );
                        resp
                    })
                    .inner;
                let mbps_changed = mbps != self.settings.max_download_mbps;
                if mbps_changed {
                    self.settings.max_download_mbps = mbps;
                }
                if mbps_response.drag_stopped()
                    || mbps_response.lost_focus()
                    || (mbps_changed && !mbps_response.dragged())
                {
                    self.status_error = self.persist_settings().is_err();
                }

                ui.add_space(10.0);
                let mut verify_threads = self.settings.verify_threads.min(MAXIMUM_VERIFY_THREADS);
                let verify_response = ui
                    .horizontal(|ui| {
                        ui.label(RichText::new("Verify threads").size(12.0).color(ACCENT))
                            .on_hover_text(VERIFY_THREADS_HOVER);
                        ui.add(
                            egui::Slider::new(&mut verify_threads, 0..=MAXIMUM_VERIFY_THREADS)
                                .custom_formatter(|value, _| {
                                    if value < 0.5 {
                                        "Auto".to_owned()
                                    } else {
                                        format!("{value:.0}")
                                    }
                                }),
                        )
                        .on_hover_text(VERIFY_THREADS_HOVER)
                    })
                    .inner;
                let verify_changed = verify_threads != self.settings.verify_threads;
                if verify_changed {
                    self.settings.verify_threads = verify_threads;
                }
                if verify_response.drag_stopped()
                    || verify_response.lost_focus()
                    || (verify_changed && !verify_response.dragged())
                {
                    self.status_error = self.persist_settings().is_err();
                }
            });

            ui.add_space(16.0);
            panel(ui, |ui| {
                section_label(ui, "CACHE");
                ui.add_space(6.0);
                let cache_dir = self.paths.cache_dir();
                ui.label(
                    RichText::new(cache_dir.display().to_string())
                        .size(9.5)
                        .color(MUTED),
                );
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.cache_clear_receiver.is_none(), ghost_button("CLEAR CACHE"))
                        .on_hover_text(
                            "Delete cached game list, Denuvo list, and store artwork — safe; everything re-downloads. Settings and activation are kept.",
                        )
                        .clicked()
                    {
                        self.pending_confirm = Some(ConfirmAction::ClearCache);
                    }
                    if ui.add(ghost_button("OPEN FOLDER")).clicked()
                        && let Err(error) = open_directory(&cache_dir)
                    {
                        self.status = format!("Folder could not be opened: {error}");
                        self.status_error = true;
                    }
                    if ui.add(ghost_button("COPY PATH")).clicked() {
                        ui.ctx().copy_text(cache_dir.display().to_string());
                        self.status = "Cache folder path copied to clipboard".into();
                        self.status_error = false;
                    }
                });
            });

            ui.add_space(16.0);
            panel(ui, |ui| {
                section_label(ui, "UPDATES");
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("Current version: v{APP_VERSION}"))
                        .size(11.5)
                        .color(TEXT),
                );
                ui.add_space(10.0);
                if let Some(update) = &self.pending_update {
                    if ui
                        .add(primary_button(&format!("INSTALL UPDATE v{}", update.version)))
                        .clicked()
                    {
                        self.update_prompt_open = true;
                    }
                } else {
                    let can_check = self.update_receiver.is_none() && AppUpdater::can_self_update();
                    let label = if self.update_receiver.is_some() {
                        "CHECKING…"
                    } else {
                        "CHECK FOR UPDATES"
                    };
                    if ui.add_enabled(can_check, ghost_button(label)).clicked() {
                        self.start_manual_update_check();
                    }
                    if !AppUpdater::can_self_update() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Self-update is unavailable in local development builds.")
                                .size(10.0)
                                .color(MUTED),
                        );
                    }
                }
            });

            // Only shown when the settings file on disk could not be parsed at startup. Until the
            // user decides, every save is blocked so their real library is not replaced by defaults.
            if self.settings_read_only {
                ui.add_space(16.0);
                panel(ui, |ui| {
                    section_label(ui, "BROKEN SETTINGS FILE");
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(branded!(
                            "Your settings file could not be read, so {product} started with defaults and \
                             is not saving anything. The original file was kept next to it — if your \
                             library is in there, close {product} and repair it. Otherwise start fresh:"
                        ))
                        .size(11.0)
                        .color(AMBER),
                    );
                    ui.add_space(10.0);
                    if ui
                        .add(ghost_button("DISCARD BROKEN SETTINGS"))
                        .on_hover_text(
                            "Start a new settings file from the current state. The unreadable one stays on disk.",
                        )
                        .clicked()
                    {
                        self.pending_confirm = Some(ConfirmAction::DiscardBrokenSettings);
                    }
                });
            }
        });
    }

    /// Deletes the on-disk cache asynchronously and drops the in-memory caches derived from it.
    pub(in crate::ui) fn clear_drydock_cache(&mut self) {
        if self.cache_clear_receiver.is_some() {
            return;
        }
        self.busy_label = Some("Clearing cache…".into());
        self.status = "Clearing cache…".into();
        self.status_error = false;
        let paths = self.paths.clone();
        self.cache_clear_receiver =
            Some(self.spawn_with_repaint(move || paths.clear_cache().map_err(|error| error.to_string())));
    }

    pub(in crate::ui) fn poll_cache_clear(&mut self) {
        let Some(receiver) = self.cache_clear_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.cache_clear_receiver = None;
                self.busy_label = None;
                match result {
                    Ok(freed) => {
                        self.ctx.forget_all_images();
                        self.header_resolver.clear();
                        self.store_details = None;
                        self.featured = None;
                        self.featured_error = None;
                        self.denuvo_appids.clear();
                        self.denuvo_catalog_indices.clear();
                        self.denuvo_loaded = false;
                        self.start_denuvo_refresh(true);
                        self.status = format!("Cache cleared — {} freed.", human_bytes(freed));
                        self.status_error = false;
                    }
                    Err(error) => {
                        self.status = format!("Cache could not be cleared: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.cache_clear_receiver = None;
                self.busy_label = None;
                self.status = "Clearing the cache ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }
}
