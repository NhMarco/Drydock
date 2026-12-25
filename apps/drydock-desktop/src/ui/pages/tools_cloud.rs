use super::super::*;

impl DrydockApp {
    /// Loads in-game language options from an arbitrary folder (searching its subfolders for the
    /// Steam-settings language files), for the Tools tab language changer.
    pub(in crate::ui) fn load_language_from(&mut self, directory: PathBuf) {
        self.language_options = None;
        self.language_directory = None;
        self.language_selection.clear();
        if directory.as_os_str().is_empty() {
            return;
        }
        match read_language_options(&directory) {
            Ok(Some(options)) => {
                self.language_selection = options
                    .current_language
                    .clone()
                    .or_else(|| options.languages.first().cloned())
                    .unwrap_or_default();
                self.status = format!("Found {} language option(s)", options.languages.len());
                self.status_error = false;
                self.language_directory = Some(directory);
                self.language_options = Some(options);
            }
            Ok(None) => {
                self.status = "No language files found in that folder.".into();
                self.status_error = true;
            }
            Err(error) => {
                self.status = error.to_string();
                self.status_error = true;
            }
        }
    }

    /// Re-reads the state that can change while the app is open — the installed Steam games and
    /// the Steam Service status — so switching pages reflects reality without an app restart.
    ///
    /// The Steam library scan is a cheap local `.acf` read and runs on every page switch; the
    /// Service status is network-backed and therefore throttled by [`SERVICE_RECHECK_COOLDOWN`].
    /// Re-reads the CloudRedirect DLL state and the configured provider into the cached snapshot the
    /// Cloud page renders from.
    ///
    /// Both were previously read straight out of the render closure, which meant `dll_status` hashed
    /// the whole DLL with SHA-256 and `current_provider` re-read and re-parsed `config.json` on every
    /// single frame — 60 times a second for as long as the page was open.
    pub(in crate::ui) fn refresh_cloud_state(&mut self) {
        self.outdate_running_scan();
        self.cloud_dll_status = self.steam.root.as_deref().map(cloud::dll_status);
        self.cloud_provider = cloud::current_provider();
        self.sync_service_preferences();
    }

    pub(in crate::ui) fn start_cloud_download(&mut self) {
        if !self.require_online() {
            return;
        }
        if self.cloud_download_receiver.is_some() {
            return;
        }
        self.status = "Downloading CloudRedirect…".into();
        self.status_error = false;
        self.cloud_download_receiver = Some(self.spawn_with_repaint(|| {
            CloudRedirect::new()
                .and_then(|client| client.download_dll())
                .map_err(|error| error.to_string())
        }));
    }

    /// Poll the background CloudRedirect download; deploy the verified DLL beside `steam.exe`.
    pub(in crate::ui) fn poll_cloud_download(&mut self) {
        let Some(receiver) = &self.cloud_download_receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.cloud_download_receiver = None;
                match result {
                    Ok(download) => match self.steam.root.clone() {
                        Some(root) => match cloud::deploy_dll(&root, &download.bytes) {
                            Ok(()) => {
                                self.status =
                                    format!("CloudRedirect {} installed next to steam.exe", download.version);
                                self.status_error = false;
                            }
                            Err(error) => {
                                self.status = format!("CloudRedirect could not be installed: {error}");
                                self.status_error = true;
                            }
                        },
                        None => {
                            self.status =
                                "Downloaded, but no Steam folder is set — configure it in Settings".into();
                            self.status_error = true;
                        }
                    },
                    Err(error) => {
                        self.status = format!("CloudRedirect download failed: {error}");
                        self.status_error = true;
                    }
                }
                self.refresh_cloud_state();
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.cloud_download_receiver = None;
            }
        }
    }

    pub(in crate::ui) fn start_cloud_oauth(&mut self, provider: CloudProvider) {
        if !self.require_online() {
            return;
        }
        if self.cloud_oauth_receiver.is_some() {
            return;
        }
        self.status = format!("Opening {} sign-in in your browser…", provider.display_name());
        self.status_error = false;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cloud_oauth_cancel = Arc::clone(&cancel);
        let link = Arc::new(Mutex::new(None));
        self.cloud_oauth_link = Arc::clone(&link);
        let ctx = self.ctx.clone();
        self.cloud_oauth_receiver = Some(self.spawn_with_repaint(move || {
            cloud::authorize_cancellable(provider, &cancel, |url| {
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
            .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn cancel_cloud_oauth(&mut self) {
        if self.cloud_oauth_receiver.is_some() {
            self.cloud_oauth_cancel.store(true, Ordering::Relaxed);
            self.status = "Cancelling cloud sign-in…".into();
            self.status_error = false;
        }
        if let Ok(mut link) = self.cloud_oauth_link.lock() {
            *link = None;
        }
    }

    /// Poll the background OAuth sign-in; on success persist the provider config.
    pub(in crate::ui) fn poll_cloud_oauth(&mut self) {
        let Some(receiver) = &self.cloud_oauth_receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.cloud_oauth_receiver = None;
                if let Ok(mut link) = self.cloud_oauth_link.lock() {
                    *link = None;
                }
                if self.cloud_oauth_cancel.load(Ordering::Relaxed) {
                    self.status = "Cloud sign-in cancelled. Saved configuration was kept.".into();
                    self.status_error = false;
                    return;
                }
                match result.and_then(|authorization| {
                    authorization
                        .save_and_configure()
                        .map_err(|error| error.to_string())
                }) {
                    Ok(()) => {
                        self.status = "Cloud sign-in complete and saved. Restart Steam to apply.".into();
                        self.status_error = false;
                    }
                    Err(error) => {
                        self.status = format!("Cloud sign-in failed: {error}");
                        self.status_error = true;
                    }
                }
                self.refresh_cloud_state();
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.cloud_oauth_receiver = None;
                if let Ok(mut link) = self.cloud_oauth_link.lock() {
                    *link = None;
                }
                self.status = "Cloud sign-in ended unexpectedly. Please try again.".into();
                self.status_error = true;
            }
        }
    }

    pub(in crate::ui) fn cloud_page(&mut self, ui: &mut egui::Ui) {
        // Polled centrally in `update`, not here: a sign-in or DLL download started on this page and
        // left running while the user navigates away must still be collected, otherwise its receiver
        // stays occupied forever and blocks every later attempt.
        page_heading(ui, "CLOUD");
        ui.add_space(22.0);
        content_column(ui, FORM_CONTENT_WIDTH, |ui| {
            // What it is + the loud "back up your saves" warning.
            panel(ui, |ui| {
                section_label(ui, "STEAM CLOUD FOR LUA GAMES");
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "CloudRedirect gives lua games working Steam Cloud saves by redirecting \
                         cloud requests to a provider you choose.",
                    )
                    .size(12.0)
                    .color(TEXT),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "⚠ Experimental. Back up any saves you care about first — a bad sync can \
                         overwrite or lose them.",
                    )
                    .size(11.5)
                    .color(AMBER),
                );
            });

            // DLL install/update section.
            ui.add_space(16.0);
            panel(ui, |ui| {
                section_label(ui, "CLOUD REDIRECT");
                ui.add_space(8.0);
                let downloading = self.cloud_download_receiver.is_some();
                match self.steam.root.clone() {
                    Some(root) => {
                        // Cached snapshot (see `refresh_cloud_state`) — never hash the DLL per frame.
                        let status = self.cloud_dll_status.clone().unwrap_or_default();
                        if status.installed {
                            ui.label(RichText::new("Installed.").size(11.0).color(VERDIGRIS));
                        } else {
                            ui.label(RichText::new("Not installed.").size(11.0).color(MUTED));
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let button = if status.installed { "UPDATE" } else { "INSTALL" };
                            if ui
                                .add_enabled(!downloading, primary_button(button))
                                .on_hover_text(
                                    "Download the verified cloud_redirect.dll and place it beside steam.exe",
                                )
                                .clicked()
                            {
                                self.start_cloud_download();
                            }
                            if status.installed
                                && ui.add_enabled(!downloading, ghost_button("UNINSTALL")).clicked()
                            {
                                match cloud::remove_dll(&root) {
                                    Ok(()) => {
                                        self.status = "CloudRedirect DLL removed".into();
                                        self.status_error = false;
                                    }
                                    Err(error) => {
                                        self.status = format!("Could not remove the DLL: {error}");
                                        self.status_error = true;
                                    }
                                }
                                self.refresh_cloud_state();
                            }
                        });
                        if downloading {
                            ui.add_space(6.0);
                            ui.label(RichText::new("Downloading…").size(11.0).color(ACCENT_SOFT));
                        }
                    }
                    None => {
                        ui.label(
                            RichText::new("Set your Steam folder in Settings first.")
                                .size(11.0)
                                .color(DANGER),
                        );
                    }
                }
            });

            // Provider configuration.
            ui.add_space(16.0);
            panel(ui, |ui| {
                section_label(ui, "CLOUD PROVIDER");
                ui.add_space(8.0);
                if let Some(current) = self.cloud_provider {
                    ui.label(
                        RichText::new(format!("Saved provider: {}", current.display_name()))
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.add_space(6.0);
                }
                ui.label(RichText::new("Install CloudRedirect and save your provider here to enable it. For older setups, save again or sign in once. Restart Steam to apply.").size(11.0).color(MUTED));
                ui.add_enabled_ui(self.cloud_oauth_receiver.is_none(), |ui| {
                    egui::ComboBox::from_id_salt("cloud_provider")
                        .selected_text(self.cloud.provider.display_name())
                        .width(280.0)
                        .show_ui(ui, |ui| {
                            for provider in [
                                CloudProvider::Folder,
                                CloudProvider::LocalOnly,
                                CloudProvider::GoogleDrive,
                                CloudProvider::OneDrive,
                                CloudProvider::S3,
                                CloudProvider::R2,
                            ] {
                                ui.selectable_value(
                                    &mut self.cloud.provider,
                                    provider,
                                    provider.display_name(),
                                );
                            }
                        });
                });
                ui.add_space(10.0);

                match self.cloud.provider {
                    CloudProvider::Folder => {
                        cloud_folder_row(
                            ui,
                            "Sync folder",
                            "A folder or mapped drive (e.g. a synced Google Drive / OneDrive folder)",
                            &mut self.cloud.folder_path,
                        );
                    }
                    CloudProvider::LocalOnly => {
                        ui.label(
                            RichText::new(
                                "Saves are staged locally only — no cloud sync, just clears the \
                                 Steam Cloud error. Leave the path empty for the default.",
                            )
                            .size(11.0)
                            .color(MUTED),
                        );
                        ui.add_space(6.0);
                        cloud_folder_row(
                            ui,
                            "Local staging folder (optional)",
                            "Defaults to <Steam>/localcloud when empty",
                            &mut self.cloud.local_path,
                        );
                    }
                    CloudProvider::R2 => {
                        cloud_text_row(ui, "Account ID", &mut self.cloud.account_id, false);
                        cloud_text_row(ui, "Access Key ID", &mut self.cloud.access_key_id, false);
                        cloud_text_row(ui, "Secret Access Key", &mut self.cloud.secret_access_key, true);
                        cloud_text_row(ui, "Bucket", &mut self.cloud.bucket, false);
                        cloud_text_row(ui, "Key prefix (optional)", &mut self.cloud.key_prefix, false);
                    }
                    CloudProvider::S3 => {
                        cloud_text_row(ui, "Endpoint", &mut self.cloud.endpoint, false);
                        cloud_text_row(ui, "Region", &mut self.cloud.region, false);
                        cloud_text_row(ui, "Access Key ID", &mut self.cloud.access_key_id, false);
                        cloud_text_row(ui, "Secret Access Key", &mut self.cloud.secret_access_key, true);
                        cloud_text_row(ui, "Bucket", &mut self.cloud.bucket, false);
                        cloud_text_row(ui, "Key prefix (optional)", &mut self.cloud.key_prefix, false);
                    }
                    CloudProvider::GoogleDrive | CloudProvider::OneDrive => {
                        let provider = self.cloud.provider;
                        let in_progress = self.cloud_oauth_receiver.is_some();
                        ui.label(
                            RichText::new(format!(
                                "{} uses a browser sign-in. Click below, complete the sign-in in \
                                 your browser, and the token is saved for the DLL automatically.",
                                provider.display_name()
                            ))
                            .size(11.0)
                            .color(MUTED),
                        );
                        ui.add_space(10.0);
                        if ui
                            .add_enabled(!in_progress, primary_button("SIGN IN WITH BROWSER"))
                            .on_hover_text("Open the provider sign-in and save the token for the DLL")
                            .clicked()
                        {
                            self.start_cloud_oauth(provider);
                        }
                        if in_progress {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Waiting for the browser sign-in…")
                                    .size(11.0)
                                    .color(ACCENT_SOFT),
                            );
                            let cancelling = self.cloud_oauth_cancel.load(Ordering::Relaxed);
                            if !cancelling {
                                let link = self.cloud_oauth_link.lock().ok().and_then(|link| link.clone());
                                if let Some(link) = link {
                                    if let Some(error) = &link.browser_error {
                                        ui.label(
                                            RichText::new(format!("Browser could not be opened: {error}"))
                                                .color(AMBER),
                                        );
                                    }
                                    ui.label("Open this sign-in link in your preferred browser:");
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(ghost_button(if link.copied {
                                                "LINK COPIED"
                                            } else {
                                                "COPY LINK"
                                            }))
                                            .clicked()
                                        {
                                            ui.ctx().copy_text(link.url.clone());
                                            if let Ok(mut shown) = self.cloud_oauth_link.lock()
                                                && let Some(shown) = shown.as_mut()
                                            {
                                                shown.copied = true;
                                            }
                                        }
                                        if ui.add(ghost_button("OPEN BROWSER")).clicked() {
                                            let error =
                                                open_link(&link.url).err().map(|error| error.to_string());
                                            if let Ok(mut shown) = self.cloud_oauth_link.lock()
                                                && let Some(shown) = shown.as_mut()
                                            {
                                                shown.browser_error = error;
                                            }
                                        }
                                    });
                                }
                            }
                            if ui
                                .add_enabled(
                                    !cancelling,
                                    ghost_button(if cancelling {
                                        "CANCELLING…"
                                    } else {
                                        "CANCEL SIGN-IN"
                                    }),
                                )
                                .clicked()
                            {
                                self.cancel_cloud_oauth();
                            }
                        }
                    }
                }

                // The file-based providers save here; OAuth providers save on sign-in.
                if let Some(settings) = self.cloud.to_settings() {
                    ui.add_space(12.0);
                    if ui
                        .add(primary_button("SAVE CLOUD CONFIG"))
                        .on_hover_text("Write config.json (and credentials) so the DLL uses this provider")
                        .clicked()
                    {
                        match cloud::write_settings(&settings) {
                            Ok(()) => {
                                self.status = format!(
                                    "Cloud config saved for {}. Restart Steam to apply.",
                                    self.cloud.provider.display_name()
                                );
                                self.status_error = false;
                            }
                            Err(error) => {
                                self.status = format!("Could not save the cloud config: {error}");
                                self.status_error = true;
                            }
                        }
                        self.refresh_cloud_state();
                    }
                }
            });
        });
    }

    /// The Tools tab: a game-folder language changer. Pick the game (or repack) folder; Drydock scans
    /// its subfolders for the Steam-settings language files, lists the supported languages, and
    /// writes the chosen one. Greyed out with an explanation on non-Windows builds is not needed —
    /// language files are cross-platform — but the picker is always available here.
    pub(in crate::ui) fn tools_page(&mut self, ui: &mut egui::Ui) {
        page_heading(ui, "TOOLS");
        ui.add_space(22.0);
        content_column(ui, FORM_CONTENT_WIDTH, |ui| {
            panel(ui, |ui| {
                section_label(ui, "CHANGE GAME LANGUAGE");
                ui.add_space(10.0);
                let field_width = (ui.available_width() - 132.0).max(200.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [field_width, 40.0],
                        egui::TextEdit::singleline(&mut self.tools_language_path)
                            .hint_text("…\\steamapps\\common\\Game  (or the repack folder)")
                            .margin(egui::Margin::symmetric(12, 10)),
                    );
                    if ui
                        .add_sized([120.0, 40.0], ghost_button("CHOOSE FOLDER"))
                        .clicked()
                        && let Some(folder) = rfd::FileDialog::new().pick_folder()
                    {
                        self.tools_language_path = folder.display().to_string();
                        self.load_language_from(PathBuf::from(self.tools_language_path.trim()));
                    }
                });

                ui.add_space(12.0);
                if ui
                    .add_enabled(
                        !self.tools_language_path.trim().is_empty(),
                        ghost_button("SCAN FOLDER"),
                    )
                    .on_hover_text("Search this folder (and its subfolders) for language files")
                    .clicked()
                {
                    self.load_language_from(PathBuf::from(self.tools_language_path.trim()));
                }

                if let Some(options) = self.language_options.clone() {
                    ui.add_space(18.0);
                    section_label(ui, "LANGUAGE");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("tools_language_selection")
                            .selected_text(self.language_selection.to_uppercase())
                            .width(280.0)
                            .show_ui(ui, |ui| {
                                for language in &options.languages {
                                    ui.selectable_value(
                                        &mut self.language_selection,
                                        language.clone(),
                                        language.to_uppercase(),
                                    );
                                }
                            });
                        if ui
                            .add(primary_button("APPLY LANGUAGE"))
                            .on_hover_text("Write the selected language to this game")
                            .clicked()
                        {
                            self.apply_tools_language();
                        }
                    });
                }
            });

            ui.add_space(16.0);
            self.emu_template_panel(ui);
        });
    }

    /// The Tools emulator-cracker: builds a Cold Client Loader crack for a game entirely on the
    /// client (no Steam account). It resolves the `steam_settings` config (App ID, depots, DLCs,
    /// languages, achievements) and fetches the shared emu DLLs from the public GitHub releases
    /// (cached in AppData), then either deploys them into the game folder or saves a ZIP. The game
    /// exe is picked so the correct architecture (x64/x86) is used.
    pub(in crate::ui) fn emu_template_panel(&mut self, ui: &mut egui::Ui) {
        panel(ui, |ui| {
            section_label(ui, "STEAM EMU CRACKER (LOCAL)");
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Cracks a game with Cold Client Loader + gbe_fork — fully on your PC, no Steam \
                     account. Enter the App ID — Drydock writes the steam_settings and the \
                     matching-architecture emu DLLs, either straight into the game folder or as a \
                     ZIP. The architecture is auto-detected from Steam; the emu binaries are \
                     downloaded once and cached.",
                )
                .size(11.0)
                .color(MUTED),
            );
            ui.add_space(10.0);

            let busy = self.emu_receiver.is_some();
            ui.horizontal(|ui| {
                ui.label(RichText::new("App ID").size(11.0).color(ACCENT));
                ui.add_sized(
                    [140.0, 36.0],
                    egui::TextEdit::singleline(&mut self.emu_appid)
                        .hint_text("e.g. 2406770")
                        .margin(egui::Margin::symmetric(12, 8)),
                );
                ui.add_space(14.0);
                ui.label(RichText::new("Arch").size(11.0).color(ACCENT));
                ui.selectable_value(&mut self.emu_arch, EmuArch::Auto, "Auto");
                ui.selectable_value(&mut self.emu_arch, EmuArch::X64, "x64");
                ui.selectable_value(&mut self.emu_arch, EmuArch::X86, "x86");
                ui.add_space(14.0);
                ui.label(RichText::new("Loader").size(11.0).color(ACCENT));
                ui.selectable_value(&mut self.emu_loader_winmm, false, "version.dll");
                ui.selectable_value(&mut self.emu_loader_winmm, true, "winmm.dll");
            });

            ui.add_space(6.0);
            ui.checkbox(
                &mut self.emu_reframework,
                "Include REFramework (latest nightly dinput8.dll)",
            )
            .on_hover_text(
                "Adds praydog's REFramework next to the exe — only needed by some RE-Engine / \
                     Denuvo titles. Downloaded on demand and cached.",
            );

            ui.add_space(10.0);
            let valid = self.emu_appid.trim().parse::<u32>().is_ok_and(|id| id > 0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(valid && !busy, success_button("CRACK INTO GAME…"))
                    .on_hover_text("Pick the game's install folder — the crack is deployed into it")
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new()
                        .set_title("Pick the game's install folder")
                        .pick_folder()
                {
                    self.start_emu_crack(EmuOutput::Deploy(folder));
                }
                if ui
                    .add_enabled(valid && !busy, primary_button("SAVE AS ZIP…"))
                    .on_hover_text("Save the crack as a ZIP with the game's folder structure")
                    .clicked()
                    && let Some(zip) = rfd::FileDialog::new()
                        .add_filter("ZIP archive", &["zip"])
                        .set_file_name(format!("{}_crack.zip", self.emu_appid.trim()))
                        .save_file()
                {
                    self.start_emu_crack(EmuOutput::Zip(zip));
                }
                if busy {
                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                }
            });
            ui.add_space(8.0);
            if ui
                .add_enabled(!busy, ghost_button("RE-DOWNLOAD EMU FILES"))
                .on_hover_text("Force a fresh download of the Cold Client Loader / gbe_fork binaries")
                .clicked()
            {
                self.start_emu_toolchain_refresh();
            }
        });
    }

    /// Spawns the crack job: resolve config + architecture, ensure the emu toolchain, deploy or zip.
    /// The Tools cracker: the game's exe is confirmed first — found in the folder for a deploy
    /// (`prepare_crack`), in the game's depot file list for a ZIP (`prepare_zip_crack`).
    pub(in crate::ui) fn start_emu_crack(&mut self, output: EmuOutput) {
        if !self.require_online() {
            return;
        }
        let Ok(app_id) = self.emu_appid.trim().parse::<u32>() else {
            return;
        };
        let name = self.app_display_name(app_id);
        match output {
            EmuOutput::Deploy(folder) => {
                let picked = self.settings.picked_executables.get(&app_id).cloned();
                self.prepare_crack(app_id, name, folder, picked);
            }
            EmuOutput::Zip(path) => {
                let picked = self.settings.picked_executables.get(&app_id).cloned();
                self.prepare_zip_crack(app_id, name, path, picked);
            }
        }
    }

    /// Runs the crack job for the game's exe the user confirmed (relative to the game folder), with
    /// the depot package when it was fetched already.
    pub(in crate::ui) fn run_crack(
        &mut self,
        app_id: u32,
        name: &str,
        output: EmuOutput,
        exe: Option<String>,
        data: Option<DepotData>,
    ) {
        if self.emu_receiver.is_some() {
            return;
        }
        let skeleton = {
            let path = self.settings.emu_skeleton_path.trim();
            (!path.is_empty()).then(|| PathBuf::from(path))
        };
        let loader = if self.emu_loader_winmm {
            "winmm.dll"
        } else {
            "version.dll"
        };
        let arch = self.emu_arch;
        let reframework = self.emu_reframework;
        let cache_dir = self.paths.cache_dir();
        let picked = self.settings.picked_executables.get(&app_id).cloned();
        self.status = format!("Cracking {name} — resolving config and emu files…");
        self.status_error = false;
        self.emu_receiver = Some(self.spawn_with_repaint(move || {
            build_emu_crack(
                app_id,
                &output,
                arch,
                loader,
                reframework,
                skeleton.as_deref(),
                &cache_dir,
                exe.as_deref(),
                picked.as_deref(),
                data,
            )
        }));
    }

    /// Force-refreshes the cached emu toolchain (Cold Client Loader / gbe_fork binaries).
    pub(in crate::ui) fn start_emu_toolchain_refresh(&mut self) {
        if !self.require_online() {
            return;
        }
        if self.emu_receiver.is_some() {
            return;
        }
        let cache_dir = self.paths.cache_dir();
        self.status = "Re-downloading the emu binaries…".into();
        self.status_error = false;
        self.emu_receiver = Some(self.spawn_with_repaint(move || {
            drydock_core::ensure_toolchain(&cache_dir, true)
                .map(|_| "Emu binaries re-downloaded.".to_owned())
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_emu_template(&mut self) {
        let Some(receiver) = self.emu_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.emu_receiver = None;
                match result {
                    Ok(message) => {
                        self.status = message;
                        self.status_error = false;
                    }
                    Err(error) => {
                        self.status = error;
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.emu_receiver = None;
                self.status = "The template generator ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Writes the selected language to the folder loaded into the Tools language changer asynchronously.
    pub(in crate::ui) fn apply_tools_language(&mut self) {
        if self.background_action.is_some() {
            return;
        }
        let Some(directory) = self.language_directory.clone() else {
            return;
        };
        let language = self.language_selection.clone();
        self.busy_label = Some("Applying game language…".into());
        self.status = "Applying language setting…".into();
        self.status_error = false;
        self.background_action = Some(self.spawn_with_repaint(move || {
            apply_language(&directory, &language)
                .map(|applied| format!("Language changed to {applied}"))
                .map_err(|error| error.to_string())
        }));
    }
}
