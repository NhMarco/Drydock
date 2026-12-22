use super::*;

impl DrydockApp {
    /// Pushes the current page onto navigation history and switches to `next`.
    pub(in crate::ui) fn navigate_to(&mut self, next: Page) {
        if next != self.page {
            if self.page_history.len() >= 20 {
                self.page_history.remove(0);
            }
            self.page_history.push(self.page);
            self.page = next;
        }
    }

    /// Returns to the most recent offered page in history, or falls back to `Page::Home`.
    pub(in crate::ui) fn navigate_back(&mut self) {
        while let Some(previous) = self.page_history.pop() {
            if previous != self.page && previous.offered() {
                self.page = previous;
                return;
            }
        }
        self.page = Page::Home;
    }

    /// The main navigation, in the layout the product uses (`brand.rs`). Both layouts offer the same
    /// destinations from [`PRIMARY_DESTINATIONS`] / [`SECONDARY_DESTINATIONS`] and the same search,
    /// so a page added there appears in every product.
    pub(in crate::ui) fn navigation(&mut self, root: &mut egui::Ui) {
        match BRAND.navigation {
            Navigation::Top => self.top_nav(root),
            Navigation::Side => self.side_nav(root),
        }
    }

    /// The game search that sits in the navigation: typing jumps to the Store's results.
    pub(in crate::ui) fn nav_search(&mut self, ui: &mut egui::Ui, width: f32) {
        // A rounded search pill; typing anything jumps to the Store's search results.
        let before = self.search.clone();
        let has_query = !self.search.is_empty();
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search games… (Ctrl+K)")
                .desired_width(width)
                .margin(egui::Margin {
                    left: 32,
                    right: if has_query { 28 } else { 12 },
                    top: 9,
                    bottom: 9,
                }),
        );
        if std::mem::take(&mut self.focus_search_requested) {
            response.request_focus();
        }
        // A magnifying-glass icon painted at the pill's left (a font glyph rendered as tofu on the
        // bundled font, so it's drawn as a circle + handle instead).
        let center = egui::pos2(response.rect.left() + 17.0, response.rect.center().y);
        let radius = 5.0;
        let painter = ui.painter();
        painter.circle_stroke(center, radius, Stroke::new(1.6, MUTED));
        let d = radius * std::f32::consts::FRAC_1_SQRT_2;
        painter.line_segment(
            [
                egui::pos2(center.x + d, center.y + d),
                egui::pos2(center.x + d + 3.5, center.y + d + 3.5),
            ],
            Stroke::new(1.6, MUTED),
        );
        if has_query {
            let clear_center = egui::pos2(response.rect.right() - 14.0, response.rect.center().y);
            let clear_rect = egui::Rect::from_center_size(clear_center, Vec2::splat(20.0));
            let clear_resp = ui.interact(clear_rect, ui.id().with("nav_search_clear"), Sense::click());
            clear_resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "Clear search")
            });
            let clear_color = if clear_resp.hovered() || clear_resp.has_focus() {
                TEXT
            } else {
                MUTED
            };
            ui.painter().line_segment(
                [
                    clear_center + Vec2::new(-4.0, -4.0),
                    clear_center + Vec2::new(4.0, 4.0),
                ],
                Stroke::new(1.6, clear_color),
            );
            ui.painter().line_segment(
                [
                    clear_center + Vec2::new(-4.0, 4.0),
                    clear_center + Vec2::new(4.0, -4.0),
                ],
                Stroke::new(1.6, clear_color),
            );
            if clear_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if clear_resp.on_hover_text("Clear search").clicked() {
                self.search.clear();
                response.request_focus();
            }
        }
        if response.changed() && self.search != before && !self.search.trim().is_empty() {
            self.navigate_to(Page::Home);
        }
    }

    /// The side navigation: the product's logo at the head, the search, the primary destinations as
    /// full-width rows, and the secondary pages pinned to the foot of the column.
    pub(in crate::ui) fn side_nav(&mut self, root: &mut egui::Ui) {
        egui::Panel::left("side_nav")
            .exact_size(SIDE_NAV_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(SIDEBAR_FILL)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 20,
                        bottom: 14,
                    })
                    .stroke(Stroke::new(1.0, EDGE)),
            )
            .show(root, |ui| {
                if self.busy_label.is_some() {
                    ui.disable();
                }
                ui.vertical_centered(|ui| {
                    // A soft glow of the accent behind the logo, so it sits in the column rather
                    // than on it.
                    let (rect, response) = ui.allocate_exact_size(Vec2::splat(SIDE_NAV_LOGO), Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "Go to Store")
                    });
                    let glow = Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 28);
                    ui.painter()
                        .circle_filled(rect.center(), SIDE_NAV_LOGO * 0.5 + 6.0, glow);
                    egui::Image::new(brand::logo())
                        .corner_radius((SIDE_NAV_LOGO / 2.0) as u8)
                        .paint_at(ui, rect);
                    if response.clicked() {
                        self.search.clear();
                        self.navigate_to(Page::Home);
                    }
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if !BRAND.logo_is_wordmark {
                        ui.add_space(8.0);
                        ui.label(RichText::new(BRAND.name).font(strong_font(18.0)).color(TEXT));
                        ui.label(RichText::new(BRAND.tagline).size(10.5).color(MUTED));
                    }
                });
                ui.add_space(18.0);
                let width = ui.available_width();
                self.nav_search(ui, width);
                ui.add_space(16.0);
                egui::ScrollArea::vertical()
                    .id_salt("side_nav_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Rows sit close together, like a list — the default widget spacing reads as gaps.
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (page, label) in PRIMARY_DESTINATIONS
                            .into_iter()
                            .filter(|(page, _)| page.offered())
                        {
                            if side_nav_entry(ui, label, self.page == page).clicked() {
                                if page == Page::Home {
                                    self.search.clear();
                                }
                                self.navigate_to(page);
                            }
                        }
                        ui.add_space(12.0);
                        let rule = ui.available_rect_before_wrap();
                        ui.painter().line_segment(
                            [
                                egui::pos2(rule.left(), rule.top()),
                                egui::pos2(rule.right(), rule.top()),
                            ],
                            Stroke::new(1.0, BORDER),
                        );
                        ui.add_space(10.0);
                        for (page, label) in SECONDARY_DESTINATIONS {
                            if side_nav_entry(ui, label, self.page == page).clicked() {
                                self.navigate_to(page);
                            }
                        }
                        if side_nav_entry(ui, "ABOUT", self.about_open)
                            .on_hover_text(branded!("About {product}"))
                            .clicked()
                        {
                            self.about_open = true;
                        }
                        if BRAND.discord.is_some()
                            && side_nav_entry(ui, "DISCORD", false)
                                .on_hover_text(branded!("Open the {product} Discord in your browser"))
                                .clicked()
                        {
                            self.open_discord();
                        }
                    });
            });
    }

    /// The top navigation bar (Steam-store style): the product's mark and name, the primary
    /// destinations as horizontal links, a live game search on the right, and a small overflow group
    /// for the secondary pages (Guide / Updates / Settings).
    pub(in crate::ui) fn top_nav(&mut self, root: &mut egui::Ui) {
        let total_w = root.ctx().content_rect().width();
        let narrow = total_w < 920.0;
        let compact = total_w < 1100.0;
        egui::Panel::top("top_nav")
            .exact_size(TOP_NAV_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(SIDEBAR_FILL)
                    .inner_margin(egui::Margin::symmetric(if narrow { 10 } else { 20 }, 0))
                    .stroke(Stroke::new(1.0, EDGE)),
            )
            .show(root, |ui| {
                if self.busy_label.is_some() {
                    ui.disable();
                }
                ui.horizontal_centered(|ui| {
                    // The product's mark on its disc, then its name (clickable back to Store).
                    let logo_size = if narrow {
                        22.0
                    } else if compact {
                        26.0
                    } else {
                        32.0
                    };
                    let (logo_rect, logo_resp) =
                        ui.allocate_exact_size(Vec2::splat(logo_size), Sense::click());
                    logo_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), BRAND.name)
                    });
                    ui.painter()
                        .circle_filled(logo_rect.center(), logo_size * 0.5, ACCENT_DEEP);
                    egui::Image::new(brand::logo())
                        .corner_radius((logo_size * 0.5) as u8)
                        .paint_at(ui, logo_rect);
                    ui.add_space(if narrow { 6.0 } else { 9.0 });
                    let title_resp = ui.add(
                        egui::Label::new(
                            RichText::new(BRAND.name)
                                .font(strong_font(if narrow {
                                    15.0
                                } else if compact {
                                    17.0
                                } else {
                                    22.0
                                }))
                                .color(TEXT),
                        )
                        .sense(Sense::click()),
                    );
                    if logo_resp.hovered() || title_resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if logo_resp.clicked() || title_resp.clicked() {
                        self.search.clear();
                        self.navigate_to(Page::Home);
                    }

                    ui.add_space(if narrow {
                        6.0
                    } else if compact {
                        12.0
                    } else {
                        24.0
                    });
                    // Primary destinations as underlined link tabs.
                    for (page, label) in PRIMARY_DESTINATIONS
                        .into_iter()
                        .filter(|(page, _)| page.offered())
                    {
                        if nav_link(ui, label, self.page == page).clicked() {
                            if page == Page::Home {
                                self.search.clear();
                            }
                            self.navigate_to(page);
                        }
                        ui.add_space(if narrow { 1.0 } else { 4.0 });
                    }

                    // Right side: search field, then the secondary-page overflow group. The layout
                    // runs right to left, so the group is walked backwards to read left to right.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // About and Discord at the far end, as links like the pages before them —
                        // they open a dialog and the browser instead of a page.
                        if BRAND.discord.is_some()
                            && nav_link(ui, "DISCORD", false)
                                .on_hover_text(branded!("Open the {product} Discord in your browser"))
                                .clicked()
                        {
                            self.open_discord();
                        }
                        ui.add_space(if narrow { 0.0 } else { 2.0 });
                        if nav_link(ui, "ABOUT", self.about_open)
                            .on_hover_text(branded!("About {product}"))
                            .clicked()
                        {
                            self.about_open = true;
                        }
                        ui.add_space(if narrow { 0.0 } else { 2.0 });
                        for (page, label) in SECONDARY_DESTINATIONS.iter().rev() {
                            if nav_link(ui, label, self.page == *page).clicked() {
                                self.navigate_to(*page);
                            }
                            ui.add_space(if narrow { 0.0 } else { 2.0 });
                        }
                        ui.add_space(if narrow { 4.0 } else { 8.0 });
                        let search_width = ui.available_width().clamp(72.0, 300.0);
                        self.nav_search(ui, search_width);
                    });
                });
            });
    }

    /// A slim status strip pinned to the bottom of the window: the single most relevant live
    /// notification on the left (Steam/Service/conflict state or the latest activity), the app
    /// version on the right. Replaces the sidebar footer from the old layout.
    /// The Steam-style Downloads bar: shown above the status bar while a depot download or verify is
    /// running (or just finished), with the game name, a progress bar, and Cancel/Dismiss.
    /// The centred download status shown in the bottom bar. Always present (so the Downloads page is
    /// one click away), reading "Downloads" at rest and reflecting the active job otherwise. Per-job
    /// detail (name, %, speed) lives only on the Downloads page.
    pub(in crate::ui) fn download_status_label(&self) -> (String, Color32) {
        let pct = self
            .download_job
            .as_ref()
            .filter(|job| job.finished.is_none())
            .and_then(|job| job.progress.as_ref())
            .filter(|p| p.total_bytes > 0)
            .map(|p| ((p.done_bytes as f64 / p.total_bytes as f64) * 100.0).clamp(0.0, 100.0));
        if let Some(job) = self.download_job.as_ref().filter(|job| job.finished.is_none()) {
            let prefix = if job.kind == DownloadKind::Verify {
                "Verifying"
            } else {
                "Downloads"
            };
            let label = match pct {
                Some(p) => format!("{prefix} · {p:.0}%"),
                None => format!("{prefix} active"),
            };
            (label, ACCENT)
        } else if self.download_paused {
            ("Downloads paused".to_owned(), DANGER)
        } else if !self.settings.download_queue.is_empty() {
            ("Downloads queued".to_owned(), AMBER)
        } else {
            ("Downloads".to_owned(), MUTED)
        }
    }

    pub(in crate::ui) fn status_bar(&mut self, root: &mut egui::Ui) {
        let (download_label, download_accent) = self.download_status_label();
        let mut open_downloads = false;
        let mut open_status_details = false;
        let mut reconnect_clicked = false;
        egui::Panel::bottom("status_bar")
            .exact_size(STATUS_BAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(SIDEBAR_FILL)
                    .inner_margin(egui::Margin::symmetric(18, 0))
                    .stroke(Stroke::new(1.0, EDGE)),
            )
            .show(root, |ui| {
                if self.busy_label.is_some() {
                    ui.disable();
                }
                let bar = ui.max_rect();
                // Centred download status, painted on top of the bar with a single padded hit rect
                // shared by hover and click so the visual highlight and hit box match 1:1.
                let dl_font = FontId::proportional(11.5);
                let dl_galley =
                    ui.painter()
                        .layout_no_wrap(download_label.clone(), dl_font.clone(), download_accent);
                let dl_rect = egui::Rect::from_center_size(bar.center(), dl_galley.size())
                    .expand2(Vec2::new(10.0, 6.0));
                let dl_resp = ui.interact(dl_rect, ui.id().with("dl_status"), Sense::click());
                dl_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &download_label)
                });
                let color = if dl_resp.hovered() || dl_resp.has_focus() {
                    lerp_color(download_accent, TEXT, 0.5)
                } else {
                    download_accent
                };
                ui.painter().text(
                    bar.center(),
                    egui::Align2::CENTER_CENTER,
                    &download_label,
                    dl_font,
                    color,
                );
                if dl_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if dl_resp.clicked() {
                    open_downloads = true;
                }
                ui.horizontal_centered(|ui| {
                    let notes = self.collect_notifications();
                    // Bound by pixels rather than character count: a narrow window must keep its
                    // notifications clear of Downloads. The complete message remains in a tooltip/modal.
                    let left_width = (bar.width() * 0.5 - dl_rect.width() * 0.5 - 24.0).max(100.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_width, bar.height()),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if let Some(note) = notes.first() {
                                let more_width = if notes.len() > 1 { 58.0 } else { 0.0 };
                                let title_width = (ui.available_width() - more_width - 14.0).max(40.0);
                                let title = if bar.width() >= 1200.0 && !note.detail.is_empty() {
                                    format!("{} · {}", note.title, note.detail)
                                } else {
                                    note.title.clone()
                                };
                                let strip_resp = ui
                                    .horizontal(|ui| {
                                        let (dot, _) =
                                            ui.allocate_exact_size(Vec2::new(9.0, 9.0), Sense::hover());
                                        ui.painter().circle_filled(dot.center(), 4.0, note.accent);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(title_width, 18.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.set_width(title_width);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(title).size(11.0).color(TEXT),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    })
                                    .response
                                    .interact(Sense::click());
                                strip_resp.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        ui.is_enabled(),
                                        &note.title,
                                    )
                                });
                                if strip_resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if strip_resp
                                    .on_hover_text(format!(
                                        "{}\n{}\nClick for details",
                                        note.title, note.detail
                                    ))
                                    .clicked()
                                {
                                    open_status_details = true;
                                }
                                if notes.len() > 1 {
                                    let more_resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("+{} more", notes.len() - 1))
                                                .size(10.0)
                                                .color(MUTED),
                                        )
                                        .sense(Sense::click()),
                                    );
                                    if more_resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if more_resp
                                        .on_hover_text(
                                            notes
                                                .iter()
                                                .skip(1)
                                                .map(|note| note.title.as_str())
                                                .collect::<Vec<_>>()
                                                .join("\n"),
                                        )
                                        .clicked()
                                    {
                                        open_status_details = true;
                                    }
                                }
                            }
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("v{APP_VERSION}")).size(10.0).color(MUTED));
                        if self.offline_mode {
                            ui.add_space(8.0);
                            if self.login_status_receiver.is_some() {
                                ui.label(RichText::new("RECONNECTING…").size(10.0).color(MUTED));
                            } else if nav_link(ui, "RECONNECT", false)
                                .on_hover_text("Reconnect to the server")
                                .clicked()
                            {
                                reconnect_clicked = true;
                            }
                        } else if bar.width() >= 960.0 {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("Developed with ♥ from gamers for gamers")
                                    .size(10.0)
                                    .color(MUTED),
                            );
                        }
                    });
                });
            });
        if open_downloads {
            self.navigate_to(Page::Downloads);
        }
        if open_status_details {
            self.status_detail_open = true;
        }
        if reconnect_clicked {
            self.reconnect_online();
        }
    }

    /// Live status for the bottom bar, most-important-first: active action error (so immediate
    /// feedback is never hidden behind a persistent setup warning), then environment problems
    /// (Settings/Offline/Steam/Service/conflicts), then normal activity, then benign state.
    pub(in crate::ui) fn collect_notifications(&self) -> Vec<Notification> {
        let mut errors: Vec<Notification> = Vec::new();
        let mut env_warnings: Vec<Notification> = Vec::new();
        let mut activity: Vec<Notification> = Vec::new();
        let mut benign: Vec<Notification> = Vec::new();

        let status = self.status.trim();
        if !status.is_empty() {
            if self.status_error {
                errors.push(Notification::error(status, ""));
            } else {
                activity.push(Notification::info(status, ""));
            }
        }

        if self.settings_read_only {
            env_warnings.push(Notification::warn(
                "Settings read-only",
                "Settings file was unreadable — open Settings to recover or reset.",
            ));
        }

        if self.offline_mode && self.login_status_receiver.is_some() {
            env_warnings.push(Notification::warn(
                "Reconnecting…",
                "Checking the connection. You can still use your local library.",
            ));
        } else if self.offline_mode {
            env_warnings.push(Notification::warn(
                "Offline mode",
                "Connected features are paused — click RECONNECT to go online.",
            ));
        }

        if self.steam.root.is_none() {
            env_warnings.push(Notification::error(
                "Steam not found",
                "Set the Steam folder in Settings.",
            ));
        }

        match self
            .service_status
            .as_ref()
            .map(|status| status.state)
            .filter(|_| STEAM_SERVICE_SUPPORTED)
        {
            Some(SteamServiceState::NotInstalled) => env_warnings.push(Notification::warn(
                "Steam Service not installed",
                "Install it in Settings to enable Add to Steam.",
            )),
            Some(SteamServiceState::UpdateAvailable) => env_warnings.push(Notification::warn(
                "Steam Service out of date",
                "Reinstall it in Settings to update.",
            )),
            Some(SteamServiceState::Error) => env_warnings.push(Notification::error(
                "Steam Service problem",
                self.service_status
                    .as_ref()
                    .map_or("", |status| status.message.as_str()),
            )),
            Some(SteamServiceState::Current) => {
                benign.push(Notification::ok("Steam Service ready", ""));
            }
            None if self.service_receiver.is_some() => {
                benign.push(Notification::info("Checking Steam Service…", ""));
            }
            None => {}
        }

        for name in &self.conflicts.names {
            let detail = if name == "Modified Steam files" {
                "Foreign backup files were found in the Steam folder. They can break the Steam Service."
            } else {
                "Manages the same Steam files and can break activation. Remove it, then restart Steam."
            };
            env_warnings.push(Notification::error(name, detail));
        }

        errors.extend(env_warnings);
        errors.extend(activity);
        errors.extend(benign);
        errors
    }
}
