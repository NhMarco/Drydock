use super::super::*;

impl DrydockApp {
    /// Downloads the game's fix (build-locked Lua + zip parts, each SHA-verified), installs the Lua
    /// into the plug-in folder — replacing any other Lua for the app — and extracts the zip over the
    /// game's install folder, on a background thread. The game may be installed by Steam or by the
    /// app's own downloader.
    pub(in crate::ui) fn apply_fix_for(&mut self, app_id: u32) {
        let Some(install_dir) =
            crate::downloads::installed_directory(&self.settings, &self.manifests, app_id)
        else {
            self.status =
                branded!("Install the game through Steam or {product} before applying its fix.").into();
            self.status_error = true;
            return;
        };
        self.apply_fix_in(app_id, install_dir);
    }

    pub(in crate::ui) fn apply_fix_in(&mut self, app_id: u32, install_dir: PathBuf) {
        if !self.require_online() {
            return;
        }
        if self.background_action.is_some() {
            self.status = "Another action is still running — apply the fix once it has finished.".into();
            self.status_error = true;
            return;
        }
        let Some(root) = self.steam_root_or_error("Steam was not found. Select its folder in Settings.")
        else {
            return;
        };
        if !install_dir.is_dir() {
            self.status = format!("The game folder is missing: {}", install_dir.display());
            self.status_error = true;
            return;
        }
        let Some(denuvo) = self.fix_for(app_id).and_then(|fix| fix.denuvo.clone()) else {
            self.status = "No fix is offered for this game.".into();
            self.status_error = true;
            return;
        };
        self.fix_apply_app = Some(app_id);
        self.status = "Downloading and applying the fix…".into();
        self.status_error = false;
        self.busy_label = Some("Applying the fix (this can take a while for large fixes)…".into());
        let (sender, receiver) = mpsc::channel();
        self.background_action = Some(receiver);
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<String, String> {
                let client = ProxyClient::new().map_err(|error| error.to_string())?;
                let lua = client
                    .fetch_file(&denuvo.lua)
                    .map_err(|error| error.to_string())?;
                // Reassemble the (possibly split) zip parts, in order, into a temp file so a
                // multi-hundred-MB fix never has to be held whole in memory.
                let temp_dir = std::env::temp_dir().join(BRAND.name).join("fixes");
                std::fs::create_dir_all(&temp_dir).map_err(|error| error.to_string())?;
                let zip_path = temp_dir.join(format!("{app_id}-{}.zip", std::process::id()));
                {
                    let mut file = std::fs::File::create(&zip_path).map_err(|error| error.to_string())?;
                    for part in &denuvo.zip_parts {
                        let bytes = client.fetch_fix_part(part).map_err(|error| error.to_string())?;
                        std::io::Write::write_all(&mut file, &bytes).map_err(|error| error.to_string())?;
                    }
                }
                let outcome = apply_denuvo_fix(&root, &install_dir, &denuvo, &lua, &zip_path)
                    .map_err(|error| error.to_string());
                let _ = std::fs::remove_file(&zip_path);
                let count = outcome?;
                Ok(format!(
                    "Fix applied — verified unlock installed, {count} game files replaced."
                ))
            })();
            let _ = sender.send(result);
            ctx.request_repaint();
        });
    }

    /// Verifies a chosen game folder before a request code is generated: fetches the app's Steam
    /// launch executables, resolves the real install root by their relative path, then scans the
    /// root for crack/HV artifacts. On a clean folder it proceeds straight to code generation.
    pub(in crate::ui) fn start_activation_check(&mut self, app_id: u32, chosen: PathBuf) {
        if !self.require_online() {
            return;
        }
        if self.activation_check_receiver.is_some()
            || self.activation_receiver.is_some()
            || self.activation_remove_receiver.is_some()
        {
            return;
        }
        self.invalidate_activation();
        self.status = "Verifying the game folder…".into();
        self.status_error = false;
        self.busy_label = Some("Verifying the game folder…".into());
        self.activation_check_app = Some(app_id);
        let picked = self.settings.picked_executables.get(&app_id).cloned();
        self.activation_check_receiver = Some(self.spawn_with_repaint(move || {
            if !chosen.is_dir() {
                return Err("Select the game's folder first.".to_owned().into());
            }
            let (root, _) = locate_game(app_id, &chosen, picked.as_deref())?;
            let files = scan_crack_files(&root);
            if files.is_empty() {
                Ok(ActivationCheck::Ready { root })
            } else {
                Ok(ActivationCheck::NeedsRemoval { root, files })
            }
        }));
    }

    pub(in crate::ui) fn poll_activation_check(&mut self) {
        let Some(receiver) = self.activation_check_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.activation_check_receiver = None;
                self.busy_label = None;
                let app_id = self.activation_check_app.take();
                match result {
                    Ok(ActivationCheck::Ready { root }) => match app_id {
                        Some(app_id) => self.continue_activation(app_id, root),
                        None => {
                            self.activation_path = root.display().to_string();
                            self.activation_root = Some(root);
                        }
                    },
                    Ok(ActivationCheck::NeedsRemoval { root, files }) => {
                        self.activation_path = root.display().to_string();
                        if let Some(app_id) = app_id {
                            self.pending_crack = Some(PendingCrack { app_id, root, files });
                        }
                    }
                    Err(error) => self.step_failed(error, PickRetry::SteamActivation),
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.activation_check_receiver = None;
                self.busy_label = None;
                self.status = "The folder check ended unexpectedly.".into();
                self.status_error = true;
            }
        }
    }

    /// Reports a step that stopped: an error goes to the status line, while a missing executable has
    /// the user pick one (on the next frame), after which `retry` runs again.
    pub(in crate::ui) fn step_failed(&mut self, error: StepError, retry: PickRetry) {
        match error {
            StepError::Failed(message) => {
                self.status = message;
                self.status_error = true;
            }
            StepError::NeedsExecutable { app_id, folder } => {
                self.pending_exe_pick = Some(ExecutablePick {
                    app_id,
                    folder,
                    retry,
                });
            }
        }
    }

    /// Asks for the game's `.exe` when a step found that Steam lists none, remembers it for the app
    /// (relative to the game folder, like Steam's own list) and runs the step again.
    pub(in crate::ui) fn pick_pending_executable(&mut self) {
        let Some(pick) = self.pending_exe_pick.take() else {
            return;
        };
        let name = self.app_display_name(pick.app_id);
        let Some(executable) = rfd::FileDialog::new()
            .set_title(format!(
                "Steam lists no executable for {name} — select the game's .exe"
            ))
            .set_directory(&pick.folder)
            .add_filter("Game executable", &["exe"])
            .pick_file()
        else {
            self.status =
                format!("Steam lists no executable for {name}. Select the game's .exe to continue.");
            self.status_error = true;
            return;
        };
        let Some(relative) = executable_relative_to(&pick.folder, &executable) else {
            self.status = format!(
                "Select the game's .exe inside {} — the folder you chose for the game.",
                pick.folder.display()
            );
            self.status_error = true;
            return;
        };
        self.settings.picked_executables.insert(pick.app_id, relative);
        // A failed save is reported, but the pick still counts for this session.
        let _ = self.persist_settings();
        match pick.retry {
            PickRetry::SteamActivation => self.start_activation_check(pick.app_id, pick.folder),
            PickRetry::UbisoftActivation => self.start_ubisoft_prepare(pick.app_id, pick.folder),
            PickRetry::AddGame => self.start_add_game_detect(pick.app_id, pick.folder),
        }
    }

    /// Deletes the crack/HV artifacts the check found, then continues to code generation.
    pub(in crate::ui) fn start_crack_removal(&mut self) {
        if self.activation_remove_receiver.is_some() {
            return;
        }
        let Some(PendingCrack { app_id, root, files }) = self.pending_crack.take() else {
            return;
        };
        self.status = "Removing crack files…".into();
        self.status_error = false;
        self.busy_label = Some("Removing crack files…".into());
        self.activation_remove_receiver = Some(self.spawn_with_repaint(move || {
            remove_paths(&files)
                .map(|()| (app_id, root))
                .map_err(|error| format!("Could not remove the crack files: {error}"))
        }));
    }

    pub(in crate::ui) fn poll_activation_remove(&mut self) {
        let Some(receiver) = self.activation_remove_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.activation_remove_receiver = None;
                self.busy_label = None;
                match result {
                    Ok((app_id, root)) => {
                        self.status = "Crack files removed.".into();
                        self.status_error = false;
                        self.continue_activation(app_id, root);
                    }
                    Err(error) => {
                        self.status = error;
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.activation_remove_receiver = None;
                self.busy_label = None;
                self.status = "Removing crack files ended unexpectedly.".into();
                self.status_error = true;
            }
        }
    }

    /// With a clean game folder, verifies the game's files first when the user asked for that, and
    /// otherwise makes the request code straight away. The verify runs before anything is activated:
    /// an activation installs its own files, which a verify afterwards would report as damaged.
    pub(in crate::ui) fn continue_activation(&mut self, app_id: u32, root: PathBuf) {
        self.activation_path = root.display().to_string();
        self.activation_root = Some(root.clone());
        if !self.settings.verify_before_activation {
            self.generate_activation_request(app_id);
            return;
        }
        if self.download_running() {
            self.status = "A download is running, so the game can't be verified now. Wait for it to finish, \
                           or turn off the verification."
                .into();
            self.status_error = true;
            return;
        }
        let name = self.app_display_name(app_id);
        let installed = self.settings.installed_games.get(&app_id);
        let cracked = installed.is_some_and(|game| game.cracked);
        let source = installed.and_then(|game| DepotSource::from_key(&game.source));
        if !self.spawn_job(
            app_id,
            name,
            DownloadKind::Verify,
            cracked,
            source,
            Some(root.clone()),
        ) {
            return;
        }
        self.activation_verify = Some((app_id, root));
        self.status = "Verifying the game files before activation…".into();
        self.status_error = false;
    }

    /// Continues an activation that waited for its verify: the request code is made only when every
    /// file checked out. Returns whether the finished verify belonged to one.
    pub(in crate::ui) fn finish_activation_verify(
        &mut self,
        app_id: u32,
        verified: Option<bool>,
        result: &Result<String, String>,
    ) -> bool {
        if self
            .activation_verify
            .as_ref()
            .is_none_or(|(pending, _)| *pending != app_id)
        {
            return false;
        }
        self.activation_verify = None;
        match (result, verified) {
            (Ok(_), Some(true)) => self.generate_activation_request(app_id),
            (Ok(summary), _) => {
                self.status =
                    format!("{summary}. Repair the game before activating it, or turn off the verification.");
                self.status_error = true;
            }
            (Err(error), _) => {
                self.status = format!(
                    "The game could not be verified: {error}. Try again, or turn off the verification."
                );
                self.status_error = true;
            }
        }
        true
    }

    pub(in crate::ui) fn generate_activation_request(&mut self, app_id: u32) {
        if !self.require_online() {
            return;
        }
        if self.activation_receiver.is_some() {
            return;
        }
        self.activation_request_code.clear();
        self.verified_entitlement = None;
        self.entitlement_success_app = None;
        self.response_code = std::array::from_fn(|_| String::new());
        self.busy_label = Some("Creating a protected activation request…".into());
        let settings_directory = self.paths.settings_dir();
        self.activation_receiver = Some(self.spawn_with_repaint(move || {
            ActivationRequestService::new(settings_directory)
                .and_then(|service| service.generate_delivery_code(app_id))
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn verify_activation_response(&mut self, app_id: u32) {
        if !self.require_online() {
            return;
        }
        if self.activation_verify_receiver.is_some() {
            return;
        }
        // The verified payload installs into the game folder resolved when the request code was
        // generated (a Steam install or a foreign one).
        let Some(target_root) = self.confirmed_activation_root(app_id) else {
            self.invalidate_activation();
            self.status = "Verify the game folder and generate a request code first.".into();
            self.status_error = true;
            return;
        };
        let response_code = self.response_code.concat();
        self.verified_entitlement = None;
        self.entitlement_success_app = None;
        self.busy_label = Some("Verifying and installing the activation…".into());
        let settings_directory = self.paths.settings_dir();
        self.activation_verify_receiver = Some(self.spawn_with_repaint(move || {
            ActivationRequestService::new(settings_directory)
                .and_then(|service| service.download_and_install(&response_code, app_id, &target_root))
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_activation_verification(&mut self) {
        let Some(receiver) = self.activation_verify_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.activation_verify_receiver = None;
                self.busy_label = None;
                match result {
                    Ok(entitlement) => {
                        self.entitlement_success_app = Some(
                            self.catalog
                                .iter()
                                .find(|app| app.app_id == entitlement.app_id)
                                .map_or_else(
                                    || format!("App {}", entitlement.app_id),
                                    |app| app.name.clone(),
                                ),
                        );
                        self.status = format!(
                            "Activation applied for App {} — game files installed.",
                            entitlement.app_id
                        );
                        self.status_error = false;
                        self.verified_entitlement = Some(entitlement);
                    }
                    Err(error) => {
                        self.status = format!("Activation failed: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.activation_verify_receiver = None;
                self.busy_label = None;
                self.status = "Activation verification ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    pub(in crate::ui) fn poll_activation_request(&mut self) {
        let Some(receiver) = self.activation_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.activation_receiver = None;
                self.busy_label = None;
                match result {
                    Ok(code) => {
                        self.status = if is_short_activation_code(&code) {
                            "Short activation request created".into()
                        } else {
                            "The short-code service is unavailable. A complete fallback request was created."
                                .into()
                        };
                        self.status_error = false;
                        self.activation_request_code = code;
                    }
                    Err(error) => {
                        self.status = format!("Activation request failed: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.activation_receiver = None;
                self.busy_label = None;
                self.status = "The activation request ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Opens the Activation tab with `app_id` preselected (from the details ACTIVATE button).
    pub(in crate::ui) fn go_to_activation(&mut self, app_id: u32) {
        self.select_activation_game(app_id);
        self.navigate_to(Page::Activation);
    }

    fn invalidate_activation(&mut self) {
        self.activation_verify = None;
        self.activation_request_code.clear();
        self.activation_root = None;
        self.pending_crack = None;
        self.ubisoft_activation_code.clear();
        self.ubisoft_exe_dir = None;
        self.verified_entitlement = None;
        self.entitlement_success_app = None;
        self.response_code = Default::default();
    }

    fn confirmed_activation_root(&self, app_id: u32) -> Option<PathBuf> {
        let root = self.activation_root.as_ref()?;
        (self.selected_app == Some(app_id) && root == Path::new(&self.activation_path) && root.is_dir())
            .then(|| root.clone())
    }

    // Both providers share the folder field. Only a deliberate change invalidates a request,
    // so unrelated library refreshes still preserve codes.
    fn activation_folder_field(&mut self, ui: &mut egui::Ui, width: f32, hint: &str) {
        ui.horizontal(|ui| {
            let mut changed = ui
                .add_sized(
                    [(width - 132.0).max(200.0), 40.0],
                    egui::TextEdit::singleline(&mut self.activation_path)
                        .hint_text(hint)
                        .margin(egui::Margin::symmetric(12, 10)),
                )
                .changed();
            if ui
                .add_sized([120.0, 40.0], ghost_button("CHOOSE FOLDER"))
                .clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
                && folder != Path::new(&self.activation_path)
            {
                self.activation_path = folder.display().to_string();
                changed = true;
            }
            if changed
                || self
                    .activation_root
                    .as_ref()
                    .is_some_and(|root| root != Path::new(&self.activation_path))
            {
                self.invalidate_activation();
            }
        });
    }

    /// Selects a game for activation: fills the search field with its name (collapsing the result
    /// list), prefills the registered install folder, and resets any in-flight code state.
    pub(in crate::ui) fn select_activation_game(&mut self, app_id: u32) {
        let name = self
            .catalog_by_id
            .get(&app_id)
            .map(|&index| self.catalog[index].name.clone())
            .unwrap_or_else(|| format!("APP {app_id}"));
        self.selected_app = Some(app_id);
        self.activation_search = name;
        self.invalidate_activation();
        self.activation_path = crate::downloads::installed_directory(&self.settings, &self.manifests, app_id)
            .map(|path| path.display().to_string())
            .unwrap_or_default();
    }

    pub(in crate::ui) fn activation_page(&mut self, ui: &mut egui::Ui) {
        page_heading(ui, "ACTIVATION");
        ui.add_space(18.0);
        content_column(ui, FORM_CONTENT_WIDTH, |ui| {
            self.activation_switcher(ui);
            ui.add_space(16.0);
            match self.activation_provider {
                ActivationProvider::Steam => self.activation_steam_body(ui),
                ActivationProvider::Ubisoft => self.activation_ubisoft_body(ui),
                ActivationProvider::Ea => activation_ea_body(ui),
            }
        });
    }

    /// The STEAM / UBISOFT / EA segmented switcher at the top of the Activation page.
    pub(in crate::ui) fn activation_switcher(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (provider, label) in [
                (ActivationProvider::Steam, "STEAM"),
                (ActivationProvider::Ubisoft, "UBISOFT"),
                (ActivationProvider::Ea, "EA"),
            ] {
                if activation_segment(ui, label, self.activation_provider == provider)
                    && self.activation_provider != provider
                {
                    self.invalidate_activation();
                    self.activation_provider = provider;
                }
            }
        });
    }

    /// The Steam activation flow (unchanged): pick a game and folder, generate a machine-bound
    /// request code, then paste the bot's response code to verify and install the entitlement.
    pub(in crate::ui) fn activation_steam_body(&mut self, ui: &mut egui::Ui) {
        panel(ui, |ui| {
            section_label(ui, "SELECT GAME");
            ui.add_space(8.0);
            let selector_width = ui.available_width();

            // Dynamic search: type a name or App ID, then pick from the fixed-height result list.
            if let Some(app_id) = game_search_box(
                ui,
                "activation_search",
                &mut self.activation_search,
                self.selected_app,
                &self.catalog,
                index_for(&self.search_index, &self.catalog),
                &self.header_resolver,
                selector_width,
                false,
                |_| true,
            ) {
                self.select_activation_game(app_id);
            }

            if let Some(app_id) = self.selected_app {
                ui.add_space(16.0);
                section_label(ui, "GAME FOLDER");
                ui.add_space(8.0);
                self.activation_folder_field(
                    ui,
                    selector_width,
                    "…\\steamapps\\common\\Game  (or the repack folder)",
                );

                ui.add_space(14.0);
                let previous_verify = self.settings.verify_before_activation;
                let mut verify_changed = false;
                ui.horizontal(|ui| {
                    if toggle_switch(ui, &mut self.settings.verify_before_activation, ACCENT_SOFT).changed() {
                        verify_changed = true;
                    }
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Verify the game files first")
                            .size(12.0)
                            .color(TEXT),
                    )
                    .on_hover_text(
                        "Checks every file against the game's depot manifests before the code is made, so \
                             only an intact game is activated. Needs the game's depot package.",
                    );
                });
                if verify_changed && let Err(error) = self.persist_settings() {
                    self.settings.verify_before_activation = previous_verify;
                    self.status = format!("The verification setting could not be saved: {error}");
                    self.status_error = true;
                }
                if self.activation_verify.is_some() {
                    let progress = self
                        .download_job
                        .as_ref()
                        .and_then(|job| job.progress.as_ref())
                        .filter(|progress| progress.total_bytes > 0)
                        .map_or(0, |progress| {
                            progress.done_bytes.saturating_mul(100) / progress.total_bytes
                        });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("Verifying the game files… {progress}%"))
                            .size(10.5)
                            .color(ACCENT),
                    );
                }

                ui.add_space(20.0);
                let busy = self.activation_check_receiver.is_some()
                    || self.activation_remove_receiver.is_some()
                    || self.activation_receiver.is_some()
                    || self.activation_verify.is_some();
                ui.horizontal(|ui| {
                    let can_generate = !self.activation_path.trim().is_empty() && !busy;
                    if ui
                        .add_enabled(can_generate, primary_button("GENERATE ACTIVATION CODE"))
                        .on_hover_text("Verify the game folder, then create a machine-bound request code")
                        .clicked()
                    {
                        self.start_activation_check(app_id, PathBuf::from(self.activation_path.trim()));
                    }
                });
            } else if self.catalog.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("Loading the game catalog…").size(10.5).color(MUTED));
            }
            if !self.activation_request_code.is_empty() {
                let short_request = is_short_activation_code(&self.activation_request_code);
                ui.add_space(18.0);
                egui::Frame::new()
                    .fill(SURFACE_SUNKEN)
                    .corner_radius(12)
                    .inner_margin(18)
                    .show(ui, |ui| {
                        section_label(
                            ui,
                            if short_request {
                                "REQUEST CODE"
                            } else {
                                "COMPLETE FALLBACK REQUEST"
                            },
                        );
                        if short_request {
                            ui.label(
                                RichText::new(&self.activation_request_code)
                                    .font(strong_font(22.0))
                                    .color(TEXT),
                            );
                        } else {
                            ui.add_sized(
                                [ui.available_width(), 78.0],
                                egui::TextEdit::multiline(&mut self.activation_request_code)
                                    .font(egui::TextStyle::Monospace)
                                    .margin(egui::Margin::symmetric(12, 10))
                                    .interactive(false),
                            );
                        }
                        if ui
                            .add(ghost_button("COPY CODE"))
                            .on_hover_text("Copy the activation request code to the clipboard")
                            .clicked()
                        {
                            ui.ctx().copy_text(self.activation_request_code.clone());
                            self.status = "Activation code copied".into();
                            self.status_error = false;
                        }
                        ui.add_space(18.0);
                        section_label(ui, "RESPONSE CODE FROM THE BOT");
                        ui.add_space(7.0);
                        response_code_fields(ui, &mut self.response_code);
                        ui.add_space(12.0);
                        let response_is_complete = self.response_code.iter().all(|part| {
                            part.len() == 1 && part.chars().all(|value| value.is_ascii_alphanumeric())
                        });
                        if ui
                            .add_enabled(
                                response_is_complete && self.activation_verify_receiver.is_none(),
                                primary_button("ACTIVATE"),
                            )
                            .on_hover_text("Verify and install the activation response")
                            .clicked()
                            && let Some(app_id) = self.selected_app
                        {
                            self.verify_activation_response(app_id);
                        }
                        if let Some(entitlement) = &self.verified_entitlement {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "SIGNED ENTITLEMENT VERIFIED · {} protected bytes · valid until {}",
                                    entitlement.payload_bytes, entitlement.expires_utc
                                ))
                                .size(9.5)
                                .strong()
                                .color(ACCENT_SOFT),
                            );
                        }
                    });
                ui.add_space(10.0);
                ui.label(
                    RichText::new(if short_request {
                        "Send the short request code in your Steam ticket. It expires after 30 minutes."
                    } else {
                        "The upload service could not be reached. Copy the complete fallback request into the ticket."
                    })
                    .size(10.5)
                    .color(ACCENT),
                );
            }
        });
    }

    /// The Ubisoft activation flow: pick a game + folder, PREPARE (adds magicfiles, launches the
    /// game once, captures token_req.txt into a machine-bound activation code), then paste the bot's
    /// response code to install token.ini next to the game exe.
    pub(in crate::ui) fn activation_ubisoft_body(&mut self, ui: &mut egui::Ui) {
        panel(ui, |ui| {
            section_label(ui, "SELECT GAME");
            ui.add_space(8.0);
            let selector_width = ui.available_width();
            if let Some(app_id) = game_search_box(
                ui,
                "ubisoft_search",
                &mut self.activation_search,
                self.selected_app,
                &self.catalog,
                index_for(&self.search_index, &self.catalog),
                &self.header_resolver,
                selector_width,
                false,
                |_| true,
            ) {
                self.select_activation_game(app_id);
            }

            if let Some(app_id) = self.selected_app {
                ui.add_space(16.0);
                section_label(ui, "GAME FOLDER");
                ui.add_space(8.0);
                self.activation_folder_field(ui, selector_width, "…\\steamapps\\common\\Game");

                ui.add_space(14.0);
                ui.label(
                    RichText::new(branded!(
                        "{product} adds the Ubisoft magicfiles, launches the game once, and reads the \
                         token_req.txt it generates. Close the game once the token request appears."
                    ))
                    .size(10.5)
                    .color(MUTED),
                );

                ui.add_space(12.0);
                let busy = self.ubisoft_prepare_receiver.is_some();
                let can_prepare = !self.activation_path.trim().is_empty() && !busy;
                if ui
                    .add_enabled(can_prepare, primary_button("PREPARE & LAUNCH GAME"))
                    .on_hover_text("Install magicfiles, launch the game, and capture its token request")
                    .clicked()
                {
                    self.start_ubisoft_prepare(app_id, PathBuf::from(self.activation_path.trim()));
                }
            } else if self.catalog.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("Loading the game catalog…").size(10.5).color(MUTED));
            }

            if !self.ubisoft_activation_code.is_empty() {
                ui.add_space(18.0);
                egui::Frame::new()
                    .fill(SURFACE_SUNKEN)
                    .corner_radius(12)
                    .inner_margin(18)
                    .show(ui, |ui| {
                        section_label(ui, "ACTIVATION CODE");
                        ui.label(
                            RichText::new(&self.ubisoft_activation_code)
                                .font(strong_font(22.0))
                                .color(TEXT),
                        );
                        if ui
                            .add(ghost_button("COPY CODE"))
                            .on_hover_text("Copy the Ubisoft activation code to the clipboard")
                            .clicked()
                        {
                            ui.ctx().copy_text(self.ubisoft_activation_code.clone());
                            self.status = "Activation code copied".into();
                            self.status_error = false;
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "Send this code in your Ubisoft ticket. It expires after 30 minutes.",
                            )
                            .size(10.5)
                            .color(ACCENT),
                        );

                        ui.add_space(18.0);
                        section_label(ui, "RESPONSE CODE FROM THE BOT");
                        ui.add_space(7.0);
                        response_code_fields(ui, &mut self.response_code);
                        ui.add_space(12.0);
                        let response_is_complete = self.response_code.iter().all(|part| {
                            part.len() == 1 && part.chars().all(|value| value.is_ascii_alphanumeric())
                        });
                        if ui
                            .add_enabled(
                                response_is_complete && self.activation_verify_receiver.is_none(),
                                primary_button("ACTIVATE"),
                            )
                            .on_hover_text("Verify the response and install token.ini next to the game")
                            .clicked()
                            && let Some(app_id) = self.selected_app
                        {
                            self.verify_ubisoft_response(app_id);
                        }
                        if let Some(entitlement) = &self.verified_entitlement {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "TOKEN INSTALLED · {} bytes · valid until {}",
                                    entitlement.payload_bytes, entitlement.expires_utc
                                ))
                                .size(9.5)
                                .strong()
                                .color(ACCENT_SOFT),
                            );
                        }
                    });
            }
        });
    }

    /// Runs the whole Ubisoft prepare sequence on a background thread (folder verify, magicfiles
    /// download + install, first launch, token_req.txt capture, activation-code generation).
    pub(in crate::ui) fn start_ubisoft_prepare(&mut self, app_id: u32, chosen: PathBuf) {
        if !self.require_online() {
            return;
        }
        if self.ubisoft_prepare_receiver.is_some() || self.activation_verify_receiver.is_some() {
            return;
        }
        self.invalidate_activation();
        self.status = "Preparing Ubisoft activation…".into();
        self.status_error = false;
        self.busy_label = Some("Adding magicfiles and launching the game…".into());
        let settings_directory = self.paths.settings_dir();
        let picked = self.settings.picked_executables.get(&app_id).cloned();
        let wine = self.settings.wine_executable.clone();
        self.ubisoft_prepare_receiver = Some(self.spawn_with_repaint(move || {
            prepare_ubisoft(app_id, &chosen, picked.as_deref(), &settings_directory, &wine)
        }));
    }

    pub(in crate::ui) fn poll_ubisoft_prepare(&mut self) {
        let Some(receiver) = self.ubisoft_prepare_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.ubisoft_prepare_receiver = None;
                self.busy_label = None;
                match result {
                    Ok(prepared) => {
                        self.activation_path = prepared.root.display().to_string();
                        self.activation_root = Some(prepared.root);
                        self.ubisoft_activation_code = prepared.activation_code;
                        self.ubisoft_exe_dir = Some(prepared.exe_dir);
                        self.status =
                            "Token request captured. Send the activation code in your Ubisoft ticket.".into();
                        self.status_error = false;
                    }
                    Err(error) => self.step_failed(error, PickRetry::UbisoftActivation),
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.ubisoft_prepare_receiver = None;
                self.busy_label = None;
                self.status = "Preparing Ubisoft activation ended unexpectedly.".into();
                self.status_error = true;
            }
        }
    }

    /// Downloads the bot's response token and installs its `token.ini` payload next to the game exe.
    /// Reuses the shared verify receiver/poll (the same signed-token install path as Steam).
    pub(in crate::ui) fn verify_ubisoft_response(&mut self, app_id: u32) {
        if !self.require_online() {
            return;
        }
        if self.activation_verify_receiver.is_some() {
            return;
        }
        let Some(target) = self.ubisoft_exe_dir.clone().filter(|dir| {
            self.confirmed_activation_root(app_id)
                .is_some_and(|root| dir.starts_with(root))
                && dir.is_dir()
        }) else {
            self.invalidate_activation();
            self.status = "Prepare the Ubisoft activation first.".into();
            self.status_error = true;
            return;
        };
        let response_code = self.response_code.concat();
        self.verified_entitlement = None;
        self.busy_label = Some("Verifying and installing token.ini…".into());
        let settings_directory = self.paths.settings_dir();
        self.activation_verify_receiver = Some(self.spawn_with_repaint(move || {
            ActivationRequestService::new(settings_directory)
                .and_then(|service| service.download_and_install(&response_code, app_id, &target))
                .map_err(|error| error.to_string())
        }));
    }
}
