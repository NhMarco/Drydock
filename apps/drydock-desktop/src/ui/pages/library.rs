use super::super::*;

impl DrydockApp {
    /// The Library page: unlike the Store (which lists every supported game), this shows only the
    /// user's own collection — games Steam has installed plus games activated through Drydock — each as
    /// a capsule with a Play button. A game activated outside Steam (no manifest) can be pointed at
    /// its own `.exe` so it launches from here too, just like a Steam-installed game.
    pub(in crate::ui) fn rebuild_library_cache(&mut self) {
        let mut entries: Vec<LibraryEntry> = Vec::new();
        let mut seen: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let has_lua = |app_id: u32| {
            self.plugin_luas.contains(&app_id) || self.settings.added_apps.contains_key(&app_id)
        };
        let has_fix = |app_id: u32| BRAND.features.denuvo_fix && self.fix_for(app_id).is_some();
        // In Steam, the cracked build is the one the fix's unlock pins.
        let steam_cracked = |app_id: u32| {
            self.settings
                .added_apps
                .get(&app_id)
                .is_some_and(|state| state.source == Some(UnlockSource::Cracked))
        };
        // Games downloaded through the app's own depot engine into the games folder.
        for (app_id, game) in &self.settings.installed_games {
            if seen.insert(*app_id) {
                entries.push(LibraryEntry {
                    app_id: *app_id,
                    name: game.name.clone(),
                    installed: true,
                    launch_path: self.settings.launch_paths.get(app_id).cloned(),
                    source: LibrarySource::DrydockInstalled,
                    has_lua: has_lua(*app_id),
                    has_fix: has_fix(*app_id),
                    cracked: game.cracked,
                });
            }
        }
        // Games with a Lua that Steam has installed.
        for manifest in &self.manifests {
            if has_lua(manifest.app_id)
                && is_real_game(manifest.app_id, &manifest.name)
                && seen.insert(manifest.app_id)
            {
                entries.push(LibraryEntry {
                    app_id: manifest.app_id,
                    name: manifest.name.clone(),
                    installed: true,
                    launch_path: self.settings.launch_paths.get(&manifest.app_id).cloned(),
                    source: LibrarySource::SteamInstalled,
                    has_lua: true,
                    has_fix: has_fix(manifest.app_id),
                    cracked: steam_cracked(manifest.app_id),
                });
            }
        }
        // Apps that have an unlock Lua but no install: the union of what is actually in
        // `config/stplug-in` and what this installation recorded. Disk first — the record is lost
        // with the settings file, and these games would then silently vanish from the library even
        // though Steam is still reading their Lua.
        let available: std::collections::BTreeSet<u32> = self
            .plugin_luas
            .iter()
            .copied()
            .chain(self.settings.added_apps.keys().copied())
            .collect();
        for app_id in available {
            if !seen.insert(app_id) {
                continue;
            }
            let name = self.app_display_name(app_id);
            if !is_real_game(app_id, &name) {
                continue;
            }
            entries.push(LibraryEntry {
                app_id,
                name,
                installed: false,
                launch_path: self.settings.launch_paths.get(&app_id).cloned(),
                source: LibrarySource::Available,
                has_lua: true,
                has_fix: has_fix(app_id),
                cracked: steam_cracked(app_id),
            });
        }
        entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
        self.library_cache = entries;
        self.library_dirty = false;
    }

    pub(in crate::ui) fn library_page(&mut self, ui: &mut egui::Ui) {
        // When a folder has been chosen for "Add game to Drydock", the page becomes the add-mode picker.
        if self.add_game_folder.is_some() {
            self.render_add_game_panel(ui);
            return;
        }
        if self.library_dirty {
            self.rebuild_library_cache();
        }

        ui.add_space(20.0);
        if self.offline_mode {
            self.setup_hint_banner(ui);
        }
        let entries = &self.library_cache;

        // Set by the "Add game to Drydock" and "Add your own Lua" buttons; the pickers run after the
        // borrow of `entries` and the UI closures end (a native dialog can't open mid-layout).
        let mut add_game_requested = false;
        let mut add_own_requested = false;

        page_heading(ui, "Library");
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            RichText::new(branded!(
                "Your installed and activated games — launch any of them straight from {product}."
            ))
            .size(12.5)
            .color(MUTED),
        ));
        ui.add_space(16.0);

        if entries.is_empty() {
            panel(ui, |ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("No games in your library yet.")
                        .size(13.5)
                        .strong()
                        .color(TEXT),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(branded!(
                        "Install a game through Steam or activate one in {product} and it will show up here."
                    ))
                    .size(11.5)
                    .color(MUTED),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("BROWSE THE STORE")).clicked() {
                        self.page = Page::Home;
                    }
                    if ui
                        .add(ghost_button(branded!(upper "＋  ADD GAME TO {product}")))
                        .clicked()
                    {
                        add_game_requested = true;
                    }
                    if STEAM_SERVICE_SUPPORTED
                        && ui
                            .add(ghost_button("＋  ADD YOUR OWN LUA / MANIFESTS"))
                            .on_hover_text(OWN_UNLOCK_HOVER)
                            .clicked()
                    {
                        add_own_requested = true;
                    }
                });
            });
            if add_game_requested {
                self.begin_add_game();
            }
            if add_own_requested {
                self.add_own_unlock(None);
            }
            return;
        }

        // Keep the highlighted game valid: default to the first, and drop a stale selection.
        if self
            .library_selected
            .is_none_or(|id| !entries.iter().any(|entry| entry.app_id == id))
        {
            self.library_selected = entries.first().map(|entry| entry.app_id);
        }

        // A fixed-height body so the rail and the overview each get their own scroll — a nested
        // scroll area needs a definite height, which the growing outer page scroll doesn't provide.
        let top_used = TOP_NAV_HEIGHT + STATUS_BAR_HEIGHT + 18.0;
        let screen_h = ui
            .ctx()
            .input(|input| input.raw.screen_rect.map(|rect| rect.height()))
            .unwrap_or(900.0);
        let body_h = (screen_h - top_used - 130.0).max(220.0);
        let rail_w = 300.0_f32.min(ui.available_width() * 0.42);
        let active_download = self
            .download_job
            .as_ref()
            .filter(|job| job.finished.is_none())
            .map(|job| (job.app_id, job.kind));
        let queued_ids: HashSet<u32> = self
            .settings
            .download_queue
            .iter()
            .map(|item| item.app_id)
            .collect();
        let filter_query = self.library_filter.trim().to_lowercase();
        let filtered_entries: Vec<&LibraryEntry> = if filter_query.is_empty() {
            entries.iter().collect()
        } else {
            entries
                .iter()
                .filter(|entry| {
                    entry.name.to_lowercase().contains(&filter_query)
                        || entry.app_id.to_string().contains(&filter_query)
                })
                .collect()
        };
        let selected_has_folder = self.library_selected.is_some_and(|id| {
            crate::downloads::installed_directory(&self.settings, &self.manifests, id).is_some()
        });

        let mut action: Option<LibraryAction> = None;
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), body_h),
            Layout::left_to_right(Align::Min),
            |ui| {
                // Left rail: every game, activated-only ones dimmed grey (Steam-style).
                ui.allocate_ui_with_layout(Vec2::new(rail_w, body_h), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(rail_w);
                    egui::Frame::new()
                        .fill(SIDEBAR_FILL)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(12)
                        .inner_margin(6)
                        .show(ui, |ui| {
                            ui.set_min_height(body_h - 14.0);
                            let add_w = ui.available_width();
                            if ui
                                .add(
                                    ghost_button(branded!(upper "＋  ADD GAME TO {product}"))
                                        .min_size(Vec2::new(add_w, 34.0)),
                                )
                                .clicked()
                            {
                                add_game_requested = true;
                            }
                            if STEAM_SERVICE_SUPPORTED {
                                ui.add_space(4.0);
                                if ui
                                    .add(
                                        ghost_button("＋  ADD YOUR OWN LUA / MANIFESTS")
                                            .min_size(Vec2::new(add_w, 34.0)),
                                    )
                                    .on_hover_text(OWN_UNLOCK_HOVER)
                                    .clicked()
                                {
                                    add_own_requested = true;
                                }
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let has_filter = !self.library_filter.is_empty();
                                let filter_w =
                                    (ui.available_width() - if has_filter { 28.0 } else { 0.0 }).max(80.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.library_filter)
                                        .hint_text("Filter library…")
                                        .desired_width(filter_w)
                                        .margin(egui::Margin::symmetric(10, 6)),
                                );
                                if has_filter
                                    && ui
                                        .add(ghost_button("×").min_size(Vec2::new(24.0, 26.0)))
                                        .on_hover_text("Clear filter")
                                        .clicked()
                                {
                                    self.library_filter.clear();
                                }
                            });
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical()
                                .id_salt("library_rail")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let rail_state = LibraryRailState {
                                        selected: self.library_selected,
                                        active_download,
                                        queued_ids: &queued_ids,
                                    };
                                    // Steam-style collapsible groups, all open by default.
                                    for (title, group) in [
                                        ("STEAM", LibraryGroup::Steam),
                                        (branded!(upper "{product}"), LibraryGroup::Downloaded),
                                    ] {
                                        if let Some(id) = library_rail_group(
                                            ui,
                                            title,
                                            group,
                                            &filtered_entries,
                                            rail_state,
                                            &self.header_resolver,
                                        ) {
                                            action = Some(LibraryAction::Select(id));
                                        }
                                    }
                                });
                        });
                });
                ui.add_space(20.0);
                // Right overview of the highlighted game. It needs its own top-down layout, or the
                // banner + info would flow horizontally inside this left-to-right row.
                if let Some(entry) = self
                    .library_selected
                    .and_then(|id| entries.iter().find(|entry| entry.app_id == id))
                {
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), body_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            if let Some(overview_action) = library_overview(
                                ui,
                                entry,
                                body_h,
                                selected_has_folder,
                                &self.header_resolver,
                            ) {
                                action = Some(overview_action);
                            }
                        },
                    );
                }
            },
        );

        match action {
            Some(LibraryAction::Select(app_id)) => self.library_selected = Some(app_id),
            Some(LibraryAction::Details(app_id)) => self.open_details(app_id),
            Some(LibraryAction::Launch(app_id)) => self.launch_library_game(app_id),
            Some(LibraryAction::OpenFolder(app_id)) => {
                if let Some(dir) =
                    crate::downloads::installed_directory(&self.settings, &self.manifests, app_id)
                {
                    if let Err(error) = open_directory(&dir) {
                        self.status = format!("Folder could not be opened: {error}");
                        self.status_error = true;
                    }
                } else {
                    self.status = "Install folder could not be found.".into();
                    self.status_error = true;
                }
            }
            Some(LibraryAction::SetExe(app_id)) => self.set_library_launch_path(app_id),
            Some(LibraryAction::InstallSteam(app_id)) => self.install_steam_game(app_id),
            Some(LibraryAction::UpdateLua(app_id)) => {
                let name = self.app_display_name(app_id);
                self.open_source_picker(app_id, name, SourceAction::AddToSteam);
            }
            Some(LibraryAction::RemoveLua(app_id)) => self.remove_lua_confirmed(app_id),
            Some(LibraryAction::VerifyDrydock(app_id)) => {
                let name = self.app_display_name(app_id);
                self.start_verify(app_id, name);
            }
            Some(LibraryAction::UpdateDrydock(app_id)) => {
                let name = self.app_display_name(app_id);
                self.open_source_picker(app_id, name, SourceAction::Download);
            }
            Some(LibraryAction::DownloadCracked(app_id)) => {
                let name = self.app_display_name(app_id);
                self.enqueue_download(app_id, name, true, None);
            }
            Some(LibraryAction::ApplyFix(app_id)) => self.apply_fix_for(app_id),
            Some(LibraryAction::CrackDrydock(app_id)) => self.crack_drydock_game(app_id),
            Some(LibraryAction::UninstallDrydock(app_id)) => self.uninstall_drydock_game(app_id),
            Some(LibraryAction::ForgetDrydock(app_id)) => self.forget_game_confirmed(app_id),
            None => {}
        }

        if add_game_requested {
            self.begin_add_game();
        }
        if add_own_requested {
            self.add_own_unlock(None);
        }
    }

    /// Launches a library game: a stored `.exe` (for games activated outside Steam) wins; otherwise
    /// Steam is asked to run the App ID.
    pub(in crate::ui) fn launch_library_game(&mut self, app_id: u32) {
        let executable = self.settings.launch_paths.get(&app_id).map(PathBuf::from);
        if let Some(exe) = &executable
            && !exe.is_file()
        {
            self.status = format!(
                "Cannot find the game at {}. Choose RELINK .EXE to update the path.",
                exe.display()
            );
            self.pending_confirm = Some(ConfirmAction::RelinkExecutable(app_id));
            self.status_error = true;
            return;
        }
        if !self.confirm_uncracked_launch(app_id) {
            return;
        }
        if let Some(exe) = executable {
            let uses_wine = cfg!(target_os = "linux")
                && exe.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
            let result = drydock_core::game_launch::game_command(
                &exe,
                app_id,
                &self.settings.wine_executable,
                &self.paths.settings_dir().join("wine-prefixes"),
            )
            .and_then(|mut command| command.spawn());
            match result {
                Ok(mut child) => {
                    if cfg!(target_os = "linux") {
                        let started = Instant::now();
                        self.launch_results.push(self.spawn_with_repaint(move || {
                            let exit = child.wait();
                            if started.elapsed() > Duration::from_secs(5) {
                                return None;
                            }
                            let runner = if uses_wine { "Wine" } else { "The game" };
                            match exit {
                                Ok(status) if status.success() => None,
                                Ok(status) => Some(format!(
                                    "{runner} exited immediately ({status}) while starting {}.",
                                    exe.display()
                                )),
                                Err(error) => Some(format!(
                                    "Could not check the launch of {}: {error}",
                                    exe.display()
                                )),
                            }
                        }));
                    }
                    self.status = "Launching the game".into();
                    self.status_error = false;
                }
                Err(error) => {
                    self.status = format!("The game could not be launched: {error}");
                    if uses_wine {
                        self.status.push_str(
                            ". Check the Wine executable in Settings and make sure Wine is installed.",
                        );
                    }
                    self.status_error = true;
                }
            }
            return;
        }
        match open_steam_uri(app_id, SteamUriAction::Run) {
            Ok(()) => {
                self.status = "Asking Steam to launch the game".into();
                self.status_error = false;
            }
            Err(error) => {
                self.status = error.to_string();
                self.status_error = true;
            }
        }
    }

    pub(in crate::ui) fn poll_game_launches(&mut self) {
        self.launch_results.retain(|receiver| match receiver.try_recv() {
            Ok(Some(error)) => {
                self.status = error;
                self.status_error = true;
                false
            }
            Ok(None) | Err(TryRecvError::Disconnected) => false,
            Err(TryRecvError::Empty) => true,
        });
    }

    /// Warns before launching a game Drydock downloaded that has no crack deployed, because it will
    /// simply refuse to start. Returns whether the launch should go ahead.
    ///
    /// Only Drydock's own installs are checked — a game Steam installed is Steam's business, and an
    /// unlock Lua covers it there. The question is asked once per app per session: it is a reminder,
    /// not a gate, and repeating it on every Play click would be noise.
    pub(in crate::ui) fn confirm_uncracked_launch(&mut self, app_id: u32) -> bool {
        if self.launch_warned.contains(&app_id) {
            return true;
        }
        let Some(game) = self.settings.installed_games.get(&app_id).cloned() else {
            return true;
        };
        // Prefer the folder the launch exe sits in — that is where the cracker deploys — and fall
        // back to the install root when no exe has been picked yet.
        let folder = self
            .settings
            .launch_paths
            .get(&app_id)
            .map(PathBuf::from)
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from(&game.install_dir));
        if crack_deployed_in(&folder) {
            return true;
        }
        self.launch_warned.insert(app_id);
        let name = if game.name.is_empty() {
            self.app_display_name(app_id)
        } else {
            game.name.clone()
        };
        let answer = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Game is not cracked")
            .set_description(format!(
                "\"{name}\" has no crack in its folder, so it will most likely refuse to start — a \
                 game downloaded in Drydock needs one (or an activation, for Denuvo titles).\n\n\
                 Crack it now?"
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if answer == rfd::MessageDialogResult::Yes {
            self.crack_drydock_game(app_id);
            // Cracking runs in the background; the user presses Play again once it reports success.
            return false;
        }
        true
    }

    /// Picks the launch `.exe` for a game activated outside Steam, and remembers it so the Play
    /// button starts it directly next time.
    pub(in crate::ui) fn set_library_launch_path(&mut self, app_id: u32) {
        let mut dialog = rfd::FileDialog::new().set_title("Select the game's .exe");
        if let Some(current) = self
            .settings
            .launch_paths
            .get(&app_id)
            .map(PathBuf::from)
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .filter(|parent| parent.is_dir())
        {
            dialog = dialog.set_directory(current);
        }
        #[cfg(windows)]
        {
            dialog = dialog.add_filter("Executable", &["exe"]);
        }
        if let Some(file) = dialog.pick_file() {
            self.settings
                .launch_paths
                .insert(app_id, file.display().to_string());
            self.status_error = self.persist_settings().is_err();
            if self.status_error {
                self.status = "The launch path could not be saved".into();
            } else {
                self.status = "Launch path saved".into();
            }
        }
    }

    /// Asks Steam to install a game whose unlock Lua is already in place (`steam://install`).
    /// Restores the app's Lua and depot manifests, then asks Steam to install it.
    ///
    /// The restore has to happen first, and it has to happen every time: Steam deletes an app's
    /// manifests from `depotcache` when it is uninstalled, and putting them back afterwards is too
    /// late — Steam has already decided to fetch them itself. Restoring from the local store keeps a
    /// reinstall instant and works with no network at all.
    pub(in crate::ui) fn install_steam_game(&mut self, app_id: u32) {
        let restored = match self.steam.root.clone() {
            Some(root) => {
                let _lock = self.unlock_writes.write();
                restore_payload_into_steam(&self.payload_store, &root, app_id)
            }
            None => Ok((false, 0)),
        };
        // A failed restore is worth saying out loud but must not block the install: Steam can still
        // fetch what it needs, it is just slower.
        let prefix = match &restored {
            Ok((_, 0)) => String::new(),
            Ok((lua, manifests)) => {
                let lua = if *lua { "unlock and " } else { "" };
                format!("Restored the {lua}{manifests} depot manifest(s). ")
            }
            Err(error) => {
                self.status_error = true;
                format!("The stored files could not be restored ({error}). ")
            }
        };
        match open_steam_uri(app_id, SteamUriAction::Install) {
            Ok(()) => {
                self.status = format!("{prefix}Asking Steam to install the game");
                self.status_error = restored.is_err();
            }
            Err(error) => {
                self.status = format!("{prefix}{error}");
                self.status_error = true;
            }
        }
    }

    /// Asks Steam to uninstall a Steam-installed game (`steam://uninstall`); Steam shows its own
    /// confirmation, so no extra dialog here.
    /// Removes a game's unlock Lua from Steam after a confirmation prompt.
    pub(in crate::ui) fn remove_lua_confirmed(&mut self, app_id: u32) {
        let name = self.app_display_name(app_id);
        let confirmed = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Remove unlock Lua")
            .set_description(format!(
                "Delete the unlock Lua for \"{name}\" from Steam? You can add it again any time."
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if confirmed == rfd::MessageDialogResult::Yes {
            self.remove_app_from_steam(app_id);
        }
    }

    pub(in crate::ui) fn forget_game_confirmed(&mut self, app_id: u32) {
        let name = self.app_display_name(app_id);
        if rfd::MessageDialog::new()
            .set_title("Remove from library")
            .set_description(format!("Remove the local entry for \"{name}\"?\n\nAll game files and saves stay on disk. You can add the folder again later. A separate Steam entry, if present, stays available."))
            .set_buttons(rfd::MessageButtons::YesNo).show() == rfd::MessageDialogResult::Yes
        {
            self.forget_registered_game(app_id);
        }
    }

    fn download_queued(&self, app_id: u32) -> bool {
        self.settings
            .download_queue
            .iter()
            .any(|entry| entry.app_id == app_id)
    }

    pub(in crate::ui) fn forget_registered_game(&mut self, app_id: u32) {
        if !self.settings.installed_games.contains_key(&app_id) {
            return;
        }
        if self.download_queued(app_id)
            || self
                .download_job
                .as_ref()
                .is_some_and(|job| job.app_id == app_id && job.finished.is_none())
            || self.background_action.is_some()
            || self.uninstall.is_some()
        {
            self.status = "Finish the current operation and remove this game from the download queue before removing its library entry.".into();
            self.status_error = true;
            return;
        }
        let previous = self.settings.clone();
        self.settings.installed_games.remove(&app_id);
        self.settings.launch_paths.remove(&app_id);
        self.settings.picked_executables.remove(&app_id);
        if self.persist_settings().is_err() {
            self.settings = previous;
            return;
        }
        self.pending_fixes.retain(|(id, _)| *id != app_id);
        if self.library_selected == Some(app_id) {
            self.library_selected = None;
        }
        self.fix_status_cache.remove(&app_id);
        self.status = "Local library entry removed. Game files and saves were kept.".into();
        self.status_error = false;
    }

    /// Deletes a Drydock-downloaded game's install folder asynchronously (after confirmation) and forgets it.
    pub(in crate::ui) fn uninstall_drydock_game(&mut self, app_id: u32) {
        if self.uninstall.is_some() {
            return;
        }
        let Some(game) = self.settings.installed_games.get(&app_id).cloned() else {
            return;
        };
        let name = if game.name.is_empty() {
            self.app_display_name(app_id)
        } else {
            game.name.clone()
        };
        if self
            .download_job
            .as_ref()
            .is_some_and(|job| job.app_id == app_id && job.finished.is_none())
        {
            self.status =
                format!("Stop the active download or verify for \"{name}\" before uninstalling it.");
            self.status_error = true;
            return;
        }
        let notice = if self.download_queued(app_id) {
            "This will also remove the game from the download queue.\n\n"
        } else {
            ""
        };
        let confirmed = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Uninstall game")
            .set_description(format!(
                "Delete \"{name}\" and all of its downloaded files from:\n{}\n\n{notice}This cannot be undone.",
                game.install_dir
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if confirmed == rfd::MessageDialogResult::Yes {
            self.start_uninstall(app_id, name, PathBuf::from(game.install_dir));
        }
    }

    pub(in crate::ui) fn start_uninstall(&mut self, app_id: u32, name: String, dir: PathBuf) {
        let Some(folder) = self.install_folders.reserve(&dir) else {
            self.status = "Stop the download or verification using this folder before uninstalling.".into();
            self.status_error = true;
            return;
        };
        // A different download can finish while the folder is being deleted. Remove this
        // entry durably before that worker can advance the queue, even across a restart.
        if self.download_queued(app_id) {
            if self.settings_read_only {
                self.status = "Cannot uninstall a queued game while saving is disabled.".into();
                self.status_error = true;
                return;
            }
            if !self.remove_queued_download(app_id) {
                return;
            }
        }
        self.busy_label = Some(format!("Uninstalling \"{name}\"…"));
        self.status = format!("Removing \"{name}\" files…");
        self.status_error = false;
        let receiver = self.spawn_with_repaint(move || {
            if matches!(dir.try_exists(), Ok(false)) {
                return Ok(());
            }
            fs::remove_dir_all(&dir).map_err(|error| error.to_string())
        });
        self.uninstall = Some(UninstallJob {
            app_id,
            name,
            folder,
            receiver,
        });
    }

    pub(in crate::ui) fn poll_uninstall(&mut self) {
        let Some(job) = &self.uninstall else {
            return;
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err("The uninstall worker stopped unexpectedly.".into()),
            Err(TryRecvError::Empty) => return,
        };
        let job = self.uninstall.take().unwrap();
        self.busy_label = None;
        self.finish_uninstall(job.app_id, &job.name, result);
    }

    pub(in crate::ui) fn finish_uninstall(&mut self, app_id: u32, name: &str, result: Result<(), String>) {
        if let Err(error) = result {
            self.status = format!("Could not delete the game folder: {error}");
            self.status_error = true;
            return;
        }
        self.settings.installed_games.remove(&app_id);
        self.pending_fixes.retain(|(id, _)| *id != app_id);
        self.fix_status_cache.clear();
        self.status_error = self.persist_settings().is_err();
        self.status = if self.status_error {
            format!("\"{name}\" was deleted, but the change could not be saved")
        } else {
            format!("\"{name}\" was uninstalled")
        };
    }

    /// Runs the emu crack flow for a Drydock-downloaded game, deploying it straight into the game's
    /// install folder. Reuses the same generator as the Tools cracker (and the Tools panel's arch /
    /// loader / REFramework choices), just with the output fixed to this game's folder.
    pub(in crate::ui) fn crack_drydock_game(&mut self, app_id: u32) {
        if !self.require_online() {
            return;
        }
        let Some(game) = self.settings.installed_games.get(&app_id).cloned() else {
            return;
        };
        if self.emu_receiver.is_some() {
            self.status = "A crack job is already running.".into();
            self.status_error = true;
            return;
        }
        let root = PathBuf::from(&game.install_dir);
        if !root.is_dir() {
            self.status = "The game's install folder no longer exists.".into();
            self.status_error = true;
            return;
        }
        let name = if game.name.is_empty() {
            self.app_display_name(app_id)
        } else {
            game.name.clone()
        };
        // An exe chosen for the app before, else the one its Play button launches: the lookup puts it
        // first, and the user confirms either way.
        let picked = self
            .settings
            .picked_executables
            .get(&app_id)
            .cloned()
            .or_else(|| {
                self.settings
                    .launch_paths
                    .get(&app_id)
                    .and_then(|exe| executable_relative_to(&root, Path::new(exe)))
            });
        self.prepare_crack(app_id, name, root, picked);
    }

    /// Looks for the game's exe in `root` before a crack — the one Steam starts, or the game an Unreal
    /// Engine starter starts (`drydock_core::find_game_exe`) — and then has the user confirm it, or
    /// choose it when it cannot be told apart (`crack_exe_window`).
    pub(in crate::ui) fn prepare_crack(
        &mut self,
        app_id: u32,
        name: String,
        root: PathBuf,
        picked: Option<String>,
    ) {
        if !self.require_online() {
            return;
        }
        if self.emu_receiver.is_some() || self.crack_plan_receiver.is_some() {
            self.status = "A crack job is already running.".into();
            self.status_error = true;
            return;
        }
        self.busy_label = Some(format!("Looking for the game exe of {name}…"));
        self.crack_plan_receiver = Some(self.spawn_with_repaint(move || {
            let listed = fetch_windows_executables(app_id).unwrap_or_default();
            let exe = find_game_exe(&exes_under(&root), &listed, picked.as_deref());
            Ok(CrackPlan {
                app_id,
                name,
                target: CrackTarget::Folder(root),
                exe,
            })
        }));
    }

    /// [`Self::prepare_crack`] for a ZIP: with no installed game to look in, the exes come from the
    /// game's depot file list (the package the crack needs anyway), and the user confirms one of them.
    pub(in crate::ui) fn prepare_zip_crack(
        &mut self,
        app_id: u32,
        name: String,
        path: PathBuf,
        picked: Option<String>,
    ) {
        if !self.require_online() {
            return;
        }
        if self.emu_receiver.is_some() || self.crack_plan_receiver.is_some() {
            self.status = "A crack job is already running.".into();
            self.status_error = true;
            return;
        }
        self.busy_label = Some(format!("Reading the game files of {name} from its depots…"));
        self.crack_plan_receiver = Some(self.spawn_with_repaint(move || {
            let proxy = ProxyClient::new().map_err(|error| error.to_string())?;
            let data = DepotData::fetch(&proxy, app_id).map_err(|error| error.to_string())?;
            let listed = fetch_windows_executables(app_id).unwrap_or_default();
            let exes = depot_exes(&data);
            let exe = find_game_exe(&exes, &listed, picked.as_deref());
            Ok(CrackPlan {
                app_id,
                name,
                target: CrackTarget::Zip {
                    path,
                    exes,
                    data: Box::new(data),
                },
                exe,
            })
        }));
    }

    pub(in crate::ui) fn poll_crack_plan(&mut self) {
        let Some(receiver) = self.crack_plan_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.crack_plan_receiver = None;
                self.busy_label = None;
                match result {
                    Ok(plan) => self.crack_plan = Some(plan),
                    Err(error) => {
                        self.status = format!("The crack could not be prepared: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.crack_plan_receiver = None;
                self.busy_label = None;
                self.status = "Looking for the game exe ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// The file picker behind CHOOSE ANOTHER EXE…: any `.exe` inside the game folder.
    pub(in crate::ui) fn choose_crack_exe(&mut self) {
        let Some(plan) = self.crack_plan.as_mut() else {
            return;
        };
        let CrackTarget::Folder(root) = &plan.target else {
            return;
        };
        let root = root.clone();
        let start = plan
            .exe
            .as_ref()
            .map(|exe| drydock_core::join_within(&root, &exe.relative))
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| root.clone());
        let Some(executable) = rfd::FileDialog::new()
            .set_title(format!("Select the game exe of {}", plan.name))
            .set_directory(start)
            .add_filter("Game executable", &["exe"])
            .pick_file()
        else {
            return;
        };
        match executable_relative_to(&root, &executable) {
            Some(relative) => {
                plan.exe = Some(GameExe {
                    relative,
                    reason: ExeReason::Picked,
                });
            }
            None => {
                self.status = format!("Choose an exe inside {} — the game's folder.", root.display());
                self.status_error = true;
            }
        }
    }

    /// Starts the "Add game to Drydock" flow: pick the game's folder. Picking one puts the Library into
    /// add-mode, where the user then says which game the folder is.
    pub(in crate::ui) fn begin_add_game(&mut self) {
        if !self.require_online() {
            return;
        }
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Select the game's folder")
            .pick_folder()
        {
            self.add_game_folder = Some(folder);
            self.add_game_search.clear();
        }
    }

    /// Detects a chosen folder in the background: it fetches the game's launch executables from Steam,
    /// resolves the real game root inside the folder, and finds the launch `.exe` — exactly as the
    /// activation folder check does — so the game can be added to the Drydock library and played.
    pub(in crate::ui) fn start_add_game_detect(&mut self, app_id: u32, folder: PathBuf) {
        if !self.require_online() {
            return;
        }
        if self.add_game_receiver.is_some() {
            return;
        }
        let name = self.app_display_name(app_id);
        let picked = self.settings.picked_executables.get(&app_id).cloned();
        self.busy_label = Some(format!("Detecting {name}…"));
        self.add_game_receiver = Some(self.spawn_with_repaint(move || {
            if !folder.is_dir() {
                return Err("Select the game's folder first.".to_owned().into());
            }
            let (root, executables) = locate_game(app_id, &folder, picked.as_deref())?;
            // resolve_game_root guarantees at least one executable exists under the root; use the
            // first one that does as the Play launcher.
            let exe = executables
                .iter()
                .map(|relative| root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR)))
                .find(|path| path.is_file())
                .ok_or_else(|| "The launch executable could not be found in the folder.".to_owned())?;
            Ok(AddGameOutcome {
                app_id,
                name,
                root,
                exe,
            })
        }));
    }

    /// Applies a finished "Add game to Drydock" detection: records the game under the Drydock library and
    /// remembers its launch `.exe` so Play works.
    pub(in crate::ui) fn poll_add_game(&mut self) {
        let Some(receiver) = self.add_game_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.add_game_receiver = None;
                self.busy_label = None;
                match result {
                    Ok(outcome) => {
                        self.pending_fixes.retain(|(id, _)| *id != outcome.app_id);
                        self.settings.installed_games.insert(
                            outcome.app_id,
                            drydock_core::InstalledGame {
                                name: outcome.name.clone(),
                                install_dir: outcome.root.display().to_string(),
                                cracked: false,
                                source: String::new(),
                            },
                        );
                        self.settings
                            .launch_paths
                            .insert(outcome.app_id, outcome.exe.display().to_string());
                        self.status_error = self.persist_settings().is_err();
                        self.status = if self.status_error {
                            format!(
                                "\"{}\" was added, but the change could not be saved",
                                outcome.name
                            )
                        } else {
                            format!(
                                "\"{}\" was added to your {product} library",
                                outcome.name,
                                product = BRAND.name
                            )
                        };
                        self.add_game_folder = None;
                        self.add_game_search.clear();
                        self.library_selected = Some(outcome.app_id);
                    }
                    Err(error) => self.step_failed(error, PickRetry::AddGame),
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.add_game_receiver = None;
                self.busy_label = None;
                self.status = "Adding the game ended unexpectedly.".into();
                self.status_error = true;
            }
        }
    }

    /// The add-mode panel shown in place of the Library while a folder is chosen: the picked folder
    /// plus a game picker to say which game it is (then background detection runs).
    pub(in crate::ui) fn render_add_game_panel(&mut self, ui: &mut egui::Ui) {
        let Some(folder) = self.add_game_folder.clone() else {
            return;
        };
        ui.add_space(20.0);
        page_heading(ui, branded!("Add a game to {product}"));
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            RichText::new(branded!("Point {product} at a game you already have on disk — it detects the folder and the launch .exe so you can play it from here."))
                .size(12.5)
                .color(MUTED),
        ));
        ui.add_space(16.0);

        let busy = self.add_game_receiver.is_some();
        let mut picked: Option<u32> = None;
        let mut cancel = false;
        panel(ui, |ui| {
            ui.label(RichText::new("GAME FOLDER").size(9.0).strong().color(ACCENT));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(folder.display().to_string()).size(12.5).color(TEXT)).wrap(),
            );
            ui.add_space(16.0);
            ui.label(
                RichText::new("WHICH GAME IS THIS?")
                    .size(9.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.add_space(6.0);
            if busy {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Detecting the game folder…")
                            .size(12.5)
                            .color(MUTED),
                    );
                });
            } else {
                let width = ui.available_width();
                picked = game_search_box(
                    ui,
                    "add_game_pick",
                    &mut self.add_game_search,
                    None,
                    &self.catalog,
                    index_for(&self.search_index, &self.catalog),
                    &self.header_resolver,
                    width,
                    true,
                    |_| true,
                );
            }
            ui.add_space(16.0);
            if ui
                .add(ghost_button("CANCEL").min_size(Vec2::new(120.0, 38.0)))
                .clicked()
            {
                cancel = true;
            }
        });

        if cancel {
            self.add_game_folder = None;
            self.add_game_search.clear();
        } else if let Some(app_id) = picked {
            self.start_add_game_detect(app_id, folder);
        }
    }
}
