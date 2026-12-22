use super::super::*;

impl DrydockApp {
    pub(in crate::ui) fn open_details(&mut self, app_id: u32) {
        self.navigate_to(Page::Details);
        self.details_app_id = Some(app_id);
        self.store_details = None;
        self.store_loading = true;
        self.screenshot_index = 0;
        let cache_directory = self.paths.cache_dir().join("store-details");
        if self.offline_mode {
            self.store_details = SteamStoreClient::cached_details(&cache_directory, app_id);
            self.store_loading = false;
            self.store_receiver = None;
            return;
        }

        self.store_receiver = Some(self.spawn_with_repaint(move || {
            let result = SteamStoreClient::new(cache_directory)
                .and_then(|client| client.details(app_id))
                .map_err(|error| error.to_string());
            (app_id, result)
        }));
    }

    pub(in crate::ui) fn poll_store_details(&mut self) {
        let Some(receiver) = self.store_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok((app_id, result)) => {
                self.store_receiver = None;
                if self.details_app_id != Some(app_id) {
                    return;
                }
                self.store_loading = false;
                match result {
                    Ok(details) => {
                        self.status = if details.stale_cache {
                            format!(
                                "Loaded cached {} details; Steam Store is unavailable",
                                details.name
                            )
                        } else {
                            format!("Loaded {}", details.name)
                        };
                        self.status_error = details.stale_cache;
                        self.store_details = Some(details);
                    }
                    Err(error) => {
                        self.status = format!("Store details could not be loaded: {error}");
                        self.status_error = true;
                    }
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.store_receiver = None;
                self.store_loading = false;
                self.status = "The store request ended unexpectedly".into();
                self.status_error = true;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Kicks off the live storefront fetch (Steam's `featuredcategories`) unless one is already in
    /// flight or a fresh result is in hand. Called when the Store page first needs it.
    pub(in crate::ui) fn start_featured(&mut self) {
        if self.offline_mode {
            return;
        }
        if !can_start_featured(
            self.featured_receiver.is_some(),
            self.featured.is_some(),
            self.featured_error.is_some(),
        ) {
            return;
        }
        self.featured_loading = true;
        self.featured_error = None;
        let cache_directory = self.paths.cache_dir().join("store-details");
        self.featured_receiver = Some(self.spawn_with_repaint(move || {
            SteamStoreClient::new(cache_directory)
                .and_then(|client| client.featured())
                .map_err(|error| error.to_string())
        }));
    }

    pub(in crate::ui) fn poll_featured(&mut self) {
        let Some(receiver) = self.featured_receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.featured_receiver = None;
                self.featured_loading = false;
                match result {
                    Ok(featured) => {
                        self.featured = Some(Arc::new(featured));
                        self.featured_error = None;
                    }
                    Err(error) => self.featured_error = Some(error),
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.featured_receiver = None;
                self.featured_loading = false;
                self.featured_error = Some("The store feed request ended unexpectedly".into());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Home: a single centred search over the whole catalogue. Picking a game opens its details —
    /// the one place to "find everything". Fixes, cracks and repacks all live on the details page.
    /// The Store: a Steam-style storefront. The nav search drives a full-catalogue results list;
    /// with an empty query it shows the sub-tabbed featured storefront (a live feed of Steam's
    /// Featured / New Releases, filtered to the proxy gamelist, plus Drydock-only Repacks and Denuvo
    /// tabs), each capsule flagged when Drydock can activate it.
    pub(in crate::ui) fn home_page(&mut self, ui: &mut egui::Ui) {
        self.setup_hint_banner(ui);
        if !self.search.trim().is_empty() {
            self.store_search_results(ui);
            return;
        }
        if !self.offline_mode {
            self.start_featured();
        }
        // The shell centres every page at `CONTENT_WIDTH`; no nested column is needed.
        self.home_store_column(ui);
    }

    pub(in crate::ui) fn setup_hint_banner(&mut self, ui: &mut egui::Ui) {
        if self.steam.root.is_some() || self.setup_hint_dismissed {
            return;
        }
        panel(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Steam folder not found — set it in Settings to add games to Steam.")
                        .size(12.0)
                        .color(AMBER),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(ghost_button("DISMISS")).clicked() {
                        self.setup_hint_dismissed = true;
                    }
                    if ui.add(primary_button("OPEN SETTINGS")).clicked() {
                        self.navigate_to(Page::Settings);
                    }
                });
            });
        });
        ui.add_space(12.0);
    }

    /// The storefront column body: category tabs and the selected tab's content.
    pub(in crate::ui) fn home_store_column(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let mut selected = self.store_tab;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for (tab, label) in StoreTab::ALL.into_iter().filter(|(tab, _)| tab.offered()) {
                if store_subtab(ui, label, selected == tab).clicked() {
                    selected = tab;
                }
            }
        });
        if selected != self.store_tab {
            self.store_tab = selected;
            // Same reasoning as the page switch: the previous tab's rows are gone, so its queued
            // header lookups should not keep consuming the shared Steam request budget.
            self.header_resolver.cancel_pending();
        }
        ui.add_space(20.0);

        // The whole storefront reads from an owned snapshot so the render helpers can borrow `self`
        // immutably for the Activatable check without fighting the feed borrow.
        let featured = self.featured.clone();
        let action = match self.store_tab {
            StoreTab::Featured => self.store_featured(ui, featured.as_deref()),
            StoreTab::NewReleases => {
                self.store_shelf(ui, featured.as_ref().map(|feed| feed.new_releases.as_slice()))
            }
            StoreTab::Repacks => self.store_repacks(ui),
            StoreTab::DenuvoWatch => self.store_denuvo_watch(ui),
        };
        // A layout picked beside a catalogue heading is kept for the next start.
        if self.store_view.is_list() != self.settings.store_list_view {
            self.settings.store_list_view = self.store_view.is_list();
            if let Err(error) = self.persist_settings() {
                self.status = format!("The Store layout could not be saved: {error}");
                self.status_error = true;
            }
        }
        match action {
            Some(StoreAction::Details(app_id)) => self.open_details(app_id),
            Some(StoreAction::Activate(app_id)) => self.go_to_activation(app_id),
            None => {}
        }
    }

    /// A small "loading / offline" line shared by the storefront tabs while the live feed resolves.
    pub(in crate::ui) fn store_feed_status(&mut self, ui: &mut egui::Ui) -> bool {
        if self.featured.is_some() {
            return true;
        }
        if self.offline_mode {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Offline mode — connect to browse the live storefront.")
                        .size(12.5)
                        .color(MUTED),
                );
                if ui.add(primary_button("RECONNECT")).clicked() {
                    self.reconnect_online();
                }
            });
        } else if self.featured_loading {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Loading the live storefront from Steam…")
                        .size(12.5)
                        .color(MUTED),
                );
            });
        } else if let Some(error) = self.featured_error.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Steam storefront is unavailable: {error}"))
                        .size(12.5)
                        .color(AMBER),
                );
                if ui.add(ghost_button("RETRY")).clicked() {
                    self.featured_error = None;
                    self.start_featured();
                }
            });
        }
        false
    }

    /// The Featured tab: a banner for the first available top seller, followed by a responsive
    /// grid or list, keeping the feed's ordering and twenty recommendations.
    pub(in crate::ui) fn store_featured(
        &mut self,
        ui: &mut egui::Ui,
        featured: Option<&StoreFeatured>,
    ) -> Option<StoreAction> {
        if !self.store_feed_status(ui) {
            return None;
        }
        let feed = featured?;
        if self.catalog.is_empty() {
            ui.label(RichText::new("Loading the game list…").color(MUTED));
            return None;
        }
        // Steam's ranked top sellers, narrowed to the games actually in our catalog (proxy gamelist),
        // so every card is one Drydock can get.
        let available: Vec<&StoreCapsule> = feed
            .top_sellers
            .iter()
            .filter(|capsule| self.catalog_by_id.contains_key(&capsule.app_id))
            .collect();
        let mut items = available.into_iter();
        let Some(hero) = items.next() else {
            ui.label(
                RichText::new(branded!(
                    "None of Steam's top sellers are available in {product} right now."
                ))
                .color(MUTED),
            );
            return None;
        };
        let mut action = None;
        // Full-width cinematic banner for the headline title. The storefront only ever offers "View"
        // — Activate lives on the details page, driven by the game's real Denuvo status.
        if let Some(hit) = store_banner(ui, hero, 1, false, &self.header_resolver) {
            action = Some(hit);
        }

        ui.add_space(26.0);
        store_section_heading(ui, "FEATURED & RECOMMENDED", &mut self.store_view);
        // Only presentation changes: keep the same next twenty games and details action.
        if let Some(hit) = store_games(
            ui,
            items.take(20).map(StoreCard::from),
            self.store_view,
            &self.header_resolver,
        ) {
            action = Some(hit);
        }
        action
    }

    /// New Releases uses the same price-free grid or list as Featured, retaining the feed's order.
    pub(in crate::ui) fn store_shelf(
        &mut self,
        ui: &mut egui::Ui,
        capsules: Option<&[StoreCapsule]>,
    ) -> Option<StoreAction> {
        store_section_heading(ui, "RECENTLY RELEASED GAMES", &mut self.store_view);
        if !self.store_feed_status(ui) {
            return None;
        }
        let capsules = capsules.unwrap_or_default();
        if capsules.is_empty() {
            ui.label(RichText::new("Nothing to show in this category right now.").color(MUTED));
            return None;
        }
        // Narrow the category to games actually in our catalog (proxy gamelist), so every card is
        // one Drydock can get.
        let available: Vec<&StoreCapsule> = capsules
            .iter()
            .filter(|capsule| self.catalog_by_id.contains_key(&capsule.app_id))
            .collect();
        if available.is_empty() {
            ui.label(
                RichText::new(branded!(
                    "None of this category's games are available in {product} right now."
                ))
                .color(MUTED),
            );
            return None;
        }
        store_games(
            ui,
            available.into_iter().map(StoreCard::from),
            self.store_view,
            &self.header_resolver,
        )
    }

    /// The Drydock-only Denuvo Watch tab: the live set of games that actually use Denuvo — i.e. the
    /// ones that need Drydock to activate them — in the shared view. Independent of the Steam feed.
    pub(in crate::ui) fn store_denuvo_watch(&mut self, ui: &mut egui::Ui) -> Option<StoreAction> {
        store_section_heading(ui, "GAMES WITH DENUVO", &mut self.store_view);
        if !self.denuvo_loaded {
            if self.offline_mode {
                ui.label(RichText::new("No saved Denuvo list. Reconnect to load it.").color(MUTED));
                return None;
            }
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Loading the Denuvo watch list…")
                        .size(12.5)
                        .color(MUTED),
                );
            });
            return None;
        }
        let count = group_thousands(self.denuvo_appids.len());
        let description = if self.offline_mode {
            format!("Offline — showing {count} games from the saved Denuvo list.")
        } else {
            format!(
                "{count} games currently ship with Denuvo — these are the titles {} activates.",
                BRAND.name
            )
        };
        ui.label(RichText::new(description).size(12.5).color(MUTED));
        ui.add_space(14.0);
        let limit = self.denuvo_visible_limit;
        let total = self.denuvo_catalog_indices.len();
        let cards = self
            .denuvo_catalog_indices
            .iter()
            .filter_map(|&index| self.catalog.get(index))
            .take(limit)
            .map(|entry| StoreCard {
                app_id: entry.app_id,
                name: &entry.name,
                header_image_url: None,
                selected: self.selected_app == Some(entry.app_id),
            });
        let action = store_games(ui, cards, self.store_view, &self.header_resolver);
        if total > limit {
            ui.add_space(12.0);
            if ui
                .add(ghost_button(&format!(
                    "SHOW MORE (showing {} of {})",
                    limit,
                    group_thousands(total)
                )))
                .clicked()
            {
                self.denuvo_visible_limit = self.denuvo_visible_limit.saturating_add(200);
            }
        }
        action
    }

    /// The Repacks tab: every catalogue game Drydock has an external repack download for, as a
    /// searchable list. Independent of the Steam feed.
    pub(in crate::ui) fn store_repacks(&mut self, ui: &mut egui::Ui) -> Option<StoreAction> {
        if !self.repacks_loaded {
            if self.offline_mode {
                ui.label(RichText::new("Reconnect to load the repack list.").color(MUTED));
                return None;
            }
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                ui.add_space(8.0);
                ui.label(RichText::new("Loading the repack list…").size(12.5).color(MUTED));
            });
            return None;
        }
        if self.repack_catalog_indices.is_empty() {
            ui.label(RichText::new("No repacks available right now.").color(MUTED));
            return None;
        }
        ui.label(
            RichText::new(format!(
                "{} games have a repack download available.",
                group_thousands(self.repack_catalog_indices.len())
            ))
            .size(12.5)
            .color(MUTED),
        );
        ui.add_space(14.0);

        let mut action = None;
        // Same row structure as the Featured list (fixed slot + explicit gap) for identical spacing.
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        let limit = self.repacks_visible_limit;
        let total = self.repack_catalog_indices.len();
        for &index in self.repack_catalog_indices.iter().take(limit) {
            let Some(entry) = self.catalog.get(index) else {
                continue;
            };
            let selected = self.selected_app == Some(entry.app_id);
            let mut clicked = false;
            list_row_slot(ui, width, |ui| {
                clicked = search_result_row(ui, entry, LIST_ROW_HEIGHT, selected, &self.header_resolver);
            });
            ui.add_space(LIST_ROW_GAP);
            if clicked {
                action = Some(StoreAction::Details(entry.app_id));
            }
        }
        if total > limit {
            ui.add_space(12.0);
            if ui
                .add(ghost_button(&format!(
                    "SHOW MORE (showing {} of {})",
                    limit,
                    group_thousands(total)
                )))
                .clicked()
            {
                self.repacks_visible_limit = self.repacks_visible_limit.saturating_add(200);
            }
        }
        action
    }

    /// The nav-search results view: the whole catalogue filtered by the query and the repack/fix
    /// dropdowns, as a list of rows that open the details page.
    pub(in crate::ui) fn store_search_results(&mut self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        self.home_filter_row(ui);
        ui.add_space(12.0);
        // Titles carry marks nobody types — "EA SPORTS FC™ 27" — so both sides are reduced to the
        // same plain form before they are compared (see `drydock_core::search`).
        let Some(hits) = search_hits(
            ui.ctx(),
            egui::Id::new("store_search"),
            &self.search,
            &self.catalog,
            self.current_search_index(),
        ) else {
            ui.label(RichText::new("Getting the search ready…").size(11.0).color(MUTED));
            return;
        };
        let open = {
            let repack_filter = self.repack_filter.clone();
            let fix_filter = self.fix_filter;
            let repackers = &self.repackers_by_app;
            let fix_flags = &self.fix_flags_by_app;
            let total_matches = hits
                .iter()
                .filter_map(|position| self.catalog.get(*position))
                .filter(|entry| {
                    catalog_matches_filters(entry, &repack_filter, fix_filter, repackers, fix_flags)
                })
                .count();
            let matches: Vec<&CatalogApp> = hits
                .iter()
                .filter_map(|position| self.catalog.get(*position))
                .filter(|entry| {
                    catalog_matches_filters(entry, &repack_filter, fix_filter, repackers, fix_flags)
                })
                .take(200)
                .collect();
            let summary = if total_matches > 200 {
                format!(
                    "Showing 200 of {} results — refine your search to narrow it down",
                    group_thousands(total_matches)
                )
            } else {
                format!(
                    "{} result{}",
                    matches.len(),
                    if matches.len() == 1 { "" } else { "s" }
                )
            };
            ui.label(RichText::new(summary).size(11.0).color(MUTED));
            ui.add_space(8.0);
            let mut open = None;
            if matches.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("No games match your search.").color(MUTED));
                ui.add_space(6.0);
            }
            // Same row structure as the Featured list (fixed slot + explicit gap below) for identical
            // card spacing.
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = ui.available_width();
            for entry in &matches {
                let selected = self.selected_app == Some(entry.app_id);
                let mut clicked = false;
                list_row_slot(ui, width, |ui| {
                    clicked = search_result_row(ui, entry, LIST_ROW_HEIGHT, selected, &self.header_resolver);
                });
                ui.add_space(LIST_ROW_GAP);
                if clicked {
                    open = Some(entry.app_id);
                }
            }
            open
        };
        if let Some(app_id) = open {
            self.open_details(app_id);
        }
    }

    /// The Home filter bar: a Repacks dropdown (Any / All repacks / each repacker) and a Fixes
    /// dropdown (Any / Online / Denuvo), styled to match the cards, plus a Clear link when active.
    pub(in crate::ui) fn home_filter_row(&mut self, ui: &mut egui::Ui) {
        let features = BRAND.features;
        // Both filters narrow by an optional feature; a product without either has no filter row.
        if !features.repacks && !features.denuvo_fix {
            return;
        }
        let active = self.repack_filter != RepackFilter::Any || self.fix_filter != FixFilter::Any;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;

            if features.repacks {
                filter_dropdown(
                    ui,
                    "home_repack_filter",
                    "REPACKS",
                    &self.repack_filter.label(),
                    168.0,
                    |ui| {
                        ui.selectable_value(&mut self.repack_filter, RepackFilter::Any, "Any");
                        ui.selectable_value(&mut self.repack_filter, RepackFilter::AnyRepack, "All repacks");
                        for name in &self.available_repackers {
                            let selected = self.repack_filter == RepackFilter::Repacker(name.clone());
                            if ui.selectable_label(selected, name).clicked() {
                                self.repack_filter = RepackFilter::Repacker(name.clone());
                            }
                        }
                    },
                );
            }

            if features.denuvo_fix {
                filter_dropdown(
                    ui,
                    "home_fix_filter",
                    "FIXES",
                    self.fix_filter.label(),
                    148.0,
                    |ui| {
                        ui.selectable_value(&mut self.fix_filter, FixFilter::Any, "Any");
                        ui.selectable_value(&mut self.fix_filter, FixFilter::Available, "Available");
                    },
                );
            }

            if active {
                // Align the Clear link with the dropdown boxes (a label sits above those).
                ui.vertical(|ui| {
                    ui.add_space(17.0);
                    if ui
                        .add(
                            egui::Button::new(RichText::new("✕  Clear").size(11.0).color(ACCENT))
                                .frame(false),
                        )
                        .clicked()
                    {
                        self.repack_filter = RepackFilter::Any;
                        self.fix_filter = FixFilter::Any;
                    }
                });
            }
        });
    }
}
