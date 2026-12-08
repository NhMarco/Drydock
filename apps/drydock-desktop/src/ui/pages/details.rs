use super::super::*;

impl DrydockApp {
    /// Builds the Apply-Fix panel for the details page using a per-AppID cache so SHA-1 status
    /// never hashes files repeatedly every frame.
    pub(in crate::ui) fn details_fix_panel(&mut self, app_id: u32) -> Option<FixPanelState> {
        if !BRAND.features.uses_fix_list() {
            return None;
        }
        let fix = self.fix_for(app_id)?;
        let denuvo = fix.denuvo.as_ref()?;
        let status = match self.fix_status_cache.get(&app_id).copied() {
            Some(cached) => cached,
            None => {
                let computed = self
                    .steam
                    .root
                    .as_deref()
                    .map_or(FixStatus::NotApplied, |root| fix_status(root, denuvo));
                self.fix_status_cache.insert(app_id, computed);
                computed
            }
        };
        Some(FixPanelState {
            busy: self.background_action.is_some(),
            installed: crate::downloads::installed_directory(&self.settings, &self.manifests, app_id)
                .is_some(),
            denuvo: Some(status),
        })
    }

    /// Builds the repack Download-button panel for the details page when the app has repack sources.
    pub(in crate::ui) fn details_repack_panel(&self, app_id: Option<u32>) -> Option<RepackPanelState> {
        if !BRAND.features.repacks {
            return None;
        }
        let repack = self.repack_for(app_id?)?;
        Some(RepackPanelState {
            repackers: repack
                .sources
                .iter()
                .map(|source| source.repacker.clone())
                .collect(),
        })
    }

    pub(in crate::ui) fn details_state(&self, _manifest: &Option<SteamManifest>) -> DetailsState {
        DetailsState {
            is_added: self
                .details_app_id
                .is_some_and(|app_id| self.is_app_added(app_id)),
            service_current: matches!(
                self.service_status.as_ref().map(|status| status.state),
                Some(SteamServiceState::Current)
            ),
            busy: self.service_receiver.is_some(),
            steam_supported: STEAM_SERVICE_SUPPORTED,
        }
    }

    /// Dispatches a details-page button click to the matching Steam or unlock operation.
    pub(in crate::ui) fn perform_details_action(&mut self, app_id: u32, name: &str, action: DetailsAction) {
        match action {
            DetailsAction::None => {}
            DetailsAction::AddToSteam => {
                self.open_source_picker(app_id, name.to_owned(), SourceAction::AddToSteam)
            }
            DetailsAction::AddCracked => self.add_cracked_to_steam(app_id),
            DetailsAction::AddOwn => self.add_own_unlock(Some(app_id)),
            DetailsAction::RemoveFromSteam => self.remove_app_from_steam(app_id),
            DetailsAction::InstallService => self.install_steam_service(),
            DetailsAction::ApplyFix => self.apply_fix_for(app_id),
            DetailsAction::Download(index) => self.open_repack_source(app_id, index),
            DetailsAction::Activate => self.go_to_activation(app_id),
            DetailsAction::DepotDownload => {
                self.open_source_picker(app_id, name.to_owned(), SourceAction::Download)
            }
            DetailsAction::DepotDownloadCracked => self.enqueue_download(app_id, name.to_owned(), true, None),
            DetailsAction::DepotVerify => self.start_verify(app_id, name.to_owned()),
        }
    }

    /// Opens the chosen repack source's link in the user's browser (http(s) only).
    pub(in crate::ui) fn open_repack_source(&mut self, app_id: u32, index: usize) {
        let Some(source) = self
            .repack_for(app_id)
            .and_then(|repack| repack.sources.get(index))
        else {
            return;
        };
        let repacker = source.repacker.clone();
        let link = source.link.clone();
        match open_link(&link) {
            Ok(()) => {
                self.status = format!("Opening {repacker} in your browser");
                self.status_error = false;
            }
            Err(error) => {
                self.status = error.to_string();
                self.status_error = true;
            }
        }
    }

    pub(in crate::ui) fn details_page(&mut self, ui: &mut egui::Ui) {
        if back_button(ui, "Return to the previous page").clicked() {
            self.navigate_back();
            return;
        }
        ui.add_space(18.0);

        let manifest = self
            .details_app_id
            .and_then(|app_id| self.manifests.iter().find(|app| app.app_id == app_id))
            .cloned();
        let fallback_name = self
            .details_app_id
            .and_then(|app_id| self.catalog_by_id.get(&app_id).map(|&index| &self.catalog[index]))
            .map(|app| app.name.clone())
            .or_else(|| manifest.as_ref().map(|app| app.name.clone()))
            .unwrap_or_else(|| "GAME DETAILS".to_owned());

        if self.store_loading {
            page_heading(ui, &fallback_name);
            ui.add_space(36.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Loading details and artwork").color(MUTED));
            });
            return;
        }

        let state = self.details_state(&manifest);
        let app_id = self.details_app_id;
        let fix = app_id.and_then(|id| self.details_fix_panel(id));
        let repack = self.details_repack_panel(app_id);

        let Some(details) = self.store_details.as_ref() else {
            page_heading(ui, &fallback_name);
            ui.add_space(20.0);
            let mut action = DetailsAction::None;
            let mut retry_clicked = false;
            panel(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(if self.offline_mode {
                            "Offline mode — live Steam Store details are not loaded."
                        } else {
                            "Store information is currently unavailable."
                        })
                        .color(MUTED),
                    );
                    if app_id.is_some() && ui.add(ghost_button("RETRY")).clicked() {
                        retry_clicked = true;
                    }
                });
                if let Some(app) = &manifest {
                    ui.label(RichText::new(format!("APP {}", app.app_id)).color(ACCENT));
                    ui.label(RichText::new(app.install_dir().display().to_string()).color(MUTED));
                } else if let Some(id) = app_id {
                    ui.label(RichText::new(format!("APP {id}")).color(ACCENT));
                    ui.label(RichText::new("Not installed through Steam").color(MUTED));
                }
                if let Some(id) = app_id {
                    let activation_required = self.needs_activation(id) == Some(true);
                    let depot = DepotButtons {
                        downloadable: is_real_game(id, &fallback_name),
                        installed: crate::downloads::installed_directory(&self.settings, &self.manifests, id)
                            .is_some(),
                        busy: self
                            .download_job
                            .as_ref()
                            .is_some_and(|job| job.finished.is_none()),
                        cracked_available: BRAND.features.cracked_version && self.fix_for(id).is_some(),
                        cracked_installed: self
                            .settings
                            .installed_games
                            .get(&id)
                            .is_some_and(|game| game.cracked),
                    };
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        action = steam_button_row(
                            ui,
                            state,
                            DetailsPanels {
                                fix: fix.as_ref(),
                                repack: repack.as_ref(),
                            },
                            activation_required,
                        );
                        if depot.downloadable {
                            let (main, extras) = depot_download_menu(depot);
                            let items: Vec<MenuItem> = extras
                                .iter()
                                .map(|(label, hover, _)| MenuItem { label, hover })
                                .collect();
                            if let Some(index) = split_button_of(
                                ButtonKind::Success,
                                ui,
                                "depot_download_fallback",
                                main.0,
                                main.1,
                                true,
                                &items,
                            ) {
                                action = index.checked_sub(1).map_or(main.2, |extra| extras[extra].2);
                            }
                        }
                    });
                }
            });
            if let Some(id) = app_id {
                if retry_clicked {
                    if self.offline_mode {
                        self.reconnect_online();
                    }
                    self.open_details(id);
                } else {
                    self.perform_details_action(id, &fallback_name, action);
                }
            }
            return;
        };

        // Centre the details in a comfortable max-width column: symmetric margins on wide
        // screens read as intentional, and text lines stay readable instead of stretching
        // edge to edge.
        // The page is already centred and width-capped by the shell, so render at full column width.
        let content_width = ui.available_width();
        let shot = self.screenshot_index;
        // Activation is offered only for real Denuvo games: the Steam "Denuvo Watch" curator, or
        // Steam's own store DRM notice for this app (`uses_denuvo`). The MFB fix list never factors
        // in here — it drives only the separate "Add cracked version" button.
        let activation_required = self.needs_activation(details.app_id) == Some(true) || details.uses_denuvo;
        let depot = DepotButtons {
            // Depot availability isn't cheaply probeable, so offer Download for any real game and
            // report "no depot data" at download time if the package turns out to be missing.
            downloadable: is_real_game(details.app_id, &details.name),
            installed: crate::downloads::installed_directory(&self.settings, &self.manifests, details.app_id)
                .is_some(),
            busy: self
                .download_job
                .as_ref()
                .is_some_and(|job| job.finished.is_none()),
            cracked_available: BRAND.features.cracked_version && self.fix_for(details.app_id).is_some(),
            cracked_installed: self
                .settings
                .installed_games
                .get(&details.app_id)
                .is_some_and(|game| game.cracked),
        };
        let (action, new_shot) = details_body(
            ui,
            details,
            state,
            content_width,
            shot,
            activation_required,
            DetailsPanels {
                fix: fix.as_ref(),
                repack: repack.as_ref(),
            },
            depot,
        );
        self.screenshot_index = new_shot;
        let name = details.name.clone();
        self.perform_details_action(details.app_id, &name, action);
    }
}
