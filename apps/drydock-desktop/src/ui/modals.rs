use super::*;

impl DrydockApp {
    /// Opens the source picker for an add or a download; the lookup of who has the game starts at
    /// once, and "Automatic" can be picked before it answers.
    pub(in crate::ui) fn open_source_picker(&mut self, app_id: u32, name: String, action: SourceAction) {
        if !self.require_online() {
            return;
        }
        let hubcap_key = self.hubcap_key.clone();
        let receiver = self.spawn_with_repaint(move || source_report(app_id, hubcap_key));
        self.source_picker = Some(SourcePicker {
            app_id,
            name,
            action,
            choice: None,
            report: None,
            receiver: Some(receiver),
        });
    }

    pub(in crate::ui) fn poll_source_picker(&mut self) {
        let Some(picker) = self.source_picker.as_mut() else {
            return;
        };
        let Some(receiver) = picker.receiver.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(report) => {
                picker.receiver = None;
                picker.report = Some(report);
            }
            Err(TryRecvError::Disconnected) => picker.receiver = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    /// The source picker: "Automatic" and every source with how current it is, then the action.
    pub(in crate::ui) fn source_picker_window(&mut self, context: &egui::Context) {
        let has_key = self.hubcap_key.is_some();
        let Some(picker) = self.source_picker.as_mut() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::new("source_picker"))
            .backdrop_color(scrim(170))
            .frame(dialog_frame())
            .show(context, |ui| {
                let width = (context.content_rect().width() - 48.0).clamp(280.0, 500.0);
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new("CHOOSE A SOURCE")
                        .size(9.5)
                        .extra_letter_spacing(2.0)
                        .color(ACCENT),
                );
                ui.add(
                    egui::Label::new(RichText::new(&picker.name).font(strong_font(20.0)).color(TEXT)).wrap(),
                );
                ui.label(
                    RichText::new("Where the unlock Lua and the depot manifests come from.")
                        .size(11.5)
                        .color(MUTED),
                );
                ui.add_space(6.0);
                let max_scroll_h = (context.content_rect().height() - 210.0).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("source_picker_scroll")
                    .max_height(max_scroll_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let automatic = picker.report.as_ref().map_or_else(
                            || "The server picks, in its own order".to_owned(),
                            |report| automatic_note(&report.rows),
                        );
                        if source_option(
                            ui,
                            picker.choice.is_none(),
                            "AUTOMATIC",
                            &automatic,
                            NoteTone::Neutral,
                            true,
                        )
                        .clicked()
                        {
                            picker.choice = None;
                        }
                        match &picker.report {
                            None => {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                                    ui.label(
                                        RichText::new("Checking which sources have this game…")
                                            .size(11.5)
                                            .color(MUTED),
                                    );
                                });
                            }
                            Some(report) => {
                                for row in &report.rows {
                                    let (note, tone, enabled) = source_note(row, report.steam_build);
                                    if row.retry_at.is_some_and(|retry| retry > Instant::now()) {
                                        ui.ctx().request_repaint_after(Duration::from_secs(1));
                                    }
                                    let selected = picker.choice == Some(row.source);
                                    if source_option(ui, selected, row.source.label(), &note, tone, enabled)
                                        .clicked()
                                        && enabled
                                    {
                                        picker.choice = Some(row.source);
                                    }
                                }
                                if !has_key {
                                    source_option(
                                        ui,
                                        false,
                                        DepotSource::Hubcap.label(),
                                        "Add your API key in Settings to use it",
                                        NoteTone::Neutral,
                                        false,
                                    );
                                }
                                for problem in &report.problems {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("⚠ {problem}")).size(11.0).color(AMBER),
                                        )
                                        .wrap(),
                                    );
                                }
                            }
                        }
                    });
                ui.add_space(12.0);
                let label = match picker.action {
                    SourceAction::AddToSteam => "ADD TO STEAM",
                    SourceAction::Download => "DOWNLOAD",
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 34.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        confirm = ui
                            .add(primary_button(label).min_size(Vec2::new(130.0, 34.0)))
                            .clicked();
                        ui.add_space(8.0);
                        cancel = ui
                            .add(ghost_button("CANCEL").min_size(Vec2::new(110.0, 34.0)))
                            .clicked();
                    },
                );
            });
        if confirm && let Some(picker) = self.source_picker.take() {
            match picker.action {
                SourceAction::AddToSteam => self.add_app_to_steam(picker.app_id, picker.choice),
                SourceAction::Download => {
                    self.enqueue_download(picker.app_id, picker.name, false, picker.choice);
                }
            }
        } else if cancel || response.should_close() {
            self.source_picker = None;
        }
    }

    /// Confirms the exe the crack goes next to, with why it was taken, and lets the user choose
    /// another. The choice is remembered for the game.
    pub(in crate::ui) fn crack_exe_window(&mut self, context: &egui::Context) {
        let Some(plan) = self.crack_plan.as_mut() else {
            return;
        };
        let mut confirm = false;
        let mut choose = false;
        let mut cancel = false;
        let zip = matches!(plan.target, CrackTarget::Zip { .. });
        let response = egui::Modal::new(egui::Id::new("crack_exe"))
            .backdrop_color(scrim(170))
            .frame(dialog_frame())
            .show(context, |ui| {
                ui.set_width(520.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new("CRACK — GAME EXE")
                        .size(9.5)
                        .extra_letter_spacing(2.0)
                        .color(ACCENT),
                );
                ui.add(egui::Label::new(RichText::new(&plan.name).font(strong_font(20.0)).color(TEXT)).wrap());
                ui.label(
                    RichText::new(if zip {
                        "In the ZIP, the crack's files go next to the game's own exe:"
                    } else {
                        "The crack's files go next to the game's own exe:"
                    })
                    .size(11.5)
                    .color(MUTED),
                );
                egui::Frame::new()
                    .fill(INPUT_FILL)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match &plan.exe {
                            Some(exe) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(exe.relative.replace('/', "\\"))
                                            .monospace()
                                            .size(12.0)
                                            .color(TEXT),
                                    )
                                    .wrap(),
                                );
                                ui.label(
                                    RichText::new(exe_reason_text(&exe.reason))
                                        .size(11.0)
                                        .color(VERDIGRIS),
                                );
                            }
                            None => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "⚠ The game's exe could not be told apart in this folder — choose it.",
                                        )
                                        .size(11.5)
                                        .color(AMBER),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    });
                match &plan.target {
                    CrackTarget::Folder(root) => {
                        ui.label(
                            RichText::new(format!("In {}", root.display()))
                                .size(10.5)
                                .color(MUTED),
                        );
                    }
                    CrackTarget::Zip { path, exes, .. } => {
                        ui.label(
                            RichText::new(format!("ZIP: {}", path.display()))
                                .size(10.5)
                                .color(MUTED),
                        );
                        // Another exe from the game's depots: no installed folder to pick a file in.
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Or choose another exe from the game's depots:")
                                .size(11.0)
                                .color(MUTED),
                        );
                        let current = plan.exe.as_ref().map(|exe| exe.relative.clone());
                        let mut picked = None;
                        egui::ComboBox::from_id_salt("crack_zip_exe")
                            .width(ui.available_width())
                            .selected_text(
                                current
                                    .as_deref()
                                    .map_or_else(|| "Choose the game's exe".to_owned(), |exe| exe.replace('/', "\\")),
                            )
                            .show_ui(ui, |ui| {
                                for exe in exes {
                                    if ui
                                        .selectable_label(current.as_deref() == Some(exe), exe.replace('/', "\\"))
                                        .clicked()
                                    {
                                        picked = Some(exe.clone());
                                    }
                                }
                            });
                        if let Some(relative) = picked.filter(|exe| current.as_ref() != Some(exe)) {
                            plan.exe = Some(GameExe {
                                relative,
                                reason: ExeReason::Picked,
                            });
                        }
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if !zip {
                        choose = ui
                            .add(ghost_button("CHOOSE ANOTHER EXE…").min_size(Vec2::new(0.0, 34.0)))
                            .on_hover_text("Pick the game's .exe in its folder yourself")
                            .clicked();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        confirm = ui
                            .add_enabled(
                                plan.exe.is_some(),
                                success_button(if zip { "SAVE ZIP" } else { "CRACK" })
                                    .min_size(Vec2::new(110.0, 34.0)),
                            )
                            .clicked();
                        ui.add_space(8.0);
                        cancel = ui
                            .add(ghost_button("CANCEL").min_size(Vec2::new(110.0, 34.0)))
                            .clicked();
                    });
                });
            });
        if choose {
            self.choose_crack_exe();
        } else if confirm && let Some(plan) = self.crack_plan.take() {
            let Some(exe) = plan.exe else {
                return;
            };
            if exe.reason == ExeReason::Picked {
                self.settings
                    .picked_executables
                    .insert(plan.app_id, exe.relative.clone());
                // A failed save is reported, but the choice still counts for this session.
                let _ = self.persist_settings();
            }
            let (output, data) = match plan.target {
                CrackTarget::Folder(root) => (EmuOutput::Deploy(root), None),
                CrackTarget::Zip { path, data, .. } => (EmuOutput::Zip(path), Some(*data)),
            };
            self.run_crack(plan.app_id, &plan.name, output, Some(exe.relative), data);
        } else if cancel || response.should_close() {
            self.crack_plan = None;
        }
    }

    /// Opens the product's Discord (`brand.rs`) in the browser. Only reachable from a button that is
    /// shown when the product has one.
    pub(in crate::ui) fn open_discord(&mut self) {
        let Some(invite) = BRAND.discord else {
            return;
        };
        match open_link(invite) {
            Ok(()) => {
                self.status = branded!("Opening the {product} Discord in your browser").to_owned();
                self.status_error = false;
            }
            Err(error) => {
                self.status = error.to_string();
                self.status_error = true;
            }
        }
    }

    /// The "crack / hypervisor files found" prompt shown when the pre-activation scan finds
    /// artifacts. Remove deletes them and continues to code generation; Cancel aborts.
    pub(in crate::ui) fn crack_removal_window(&mut self, context: &egui::Context) {
        let Some(pending) = &self.pending_crack else {
            return;
        };
        let count = pending.files.len();
        let names: Vec<String> = pending
            .files
            .iter()
            .take(14)
            .map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string())
            })
            .collect();
        let mut remove = false;
        let mut cancel = false;
        egui::Window::new("Crack / hypervisor files found")
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(context, |ui| {
                ui.label(
                    RichText::new(
                        "Hypervisor- or crackfiles were found, the files need to be removed to activate it.",
                    )
                    .strong()
                    .color(DANGER),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "{count} file(s)/folder(s) will be deleted from the game folder:"
                    ))
                    .size(10.5)
                    .color(MUTED),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for name in &names {
                        ui.label(RichText::new(format!("•  {name}")).size(10.5).color(TEXT));
                    }
                    if count > names.len() {
                        ui.label(
                            RichText::new(format!("…and {} more", count - names.len()))
                                .size(10.0)
                                .color(MUTED),
                        );
                    }
                });
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(primary_button("REMOVE"))
                        .on_hover_text("Delete these files, then continue")
                        .clicked()
                    {
                        remove = true;
                    }
                    if ui.add(ghost_button("CANCEL")).clicked() {
                        cancel = true;
                    }
                });
            });
        if remove {
            self.start_crack_removal();
        } else if cancel {
            self.pending_crack = None;
            self.status = "Activation cancelled — crack files were not removed.".into();
            self.status_error = false;
        }
    }

    pub(in crate::ui) fn entitlement_success_window(&mut self, context: &egui::Context) {
        let Some(app_name) = self.entitlement_success_app.clone() else {
            return;
        };
        let mut open = true;
        let mut close = false;
        let mut discord = false;
        egui::Window::new(format!("{app_name} entitlement verified!"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .show(context, |ui| {
                ui.label(
                    RichText::new("The signed activation response is valid for this game and this device.")
                        .strong()
                        .color(ACCENT_SOFT),
                );
                ui.add_space(12.0);
                ui.label(RichText::new("We hope you have a great time with your game!").color(TEXT));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Please take a moment to leave a review and share your experience with the community in Discord.",
                    )
                    .color(MUTED),
                );
                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.add(primary_button("CLOSE")).on_hover_text("Close this dialog").clicked();
                    if BRAND.discord.is_some() {
                        ui.add_space(8.0);
                        discord = ui
                            .add(ghost_button("OPEN DISCORD"))
                            .on_hover_text(branded!("Open the {product} Discord in your browser"))
                            .clicked();
                    }
                });
            });
        if discord {
            self.open_discord();
        }
        if !open || close {
            self.entitlement_success_app = None;
        }
    }

    /// Who is signed in and the buttons to change it, for the Settings panel and the dialog.
    /// `in_dialog` puts the buttons on the right, as dialogs have them.
    pub(in crate::ui) fn login_controls(&mut self, ui: &mut egui::Ui, in_dialog: bool) {
        let required = self.login_offer.as_ref().is_some_and(|offer| offer.required);
        match &self.discord_session {
            Some(session) => {
                let days = session.expires_at.saturating_sub(drydock_core::proxy_clock_now()) / 86_400;
                ui.label(
                    RichText::new(format!("Signed in as {}", session.user_name))
                        .size(13.0)
                        .color(VERDIGRIS),
                );
                ui.label(
                    RichText::new(format!(
                        "Valid for {days} more day(s); sign in again when it runs out."
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add_space(10.0);
                if ui.add(ghost_button("SIGN OUT")).clicked() {
                    self.sign_out();
                }
            }
            None => {
                ui.label(
                    RichText::new(if required {
                        branded!("{product} needs a Discord sign-in to reach its servers.")
                    } else {
                        branded!("Sign in with Discord — {product} will soon need it to reach its servers.")
                    })
                    .size(12.0)
                    .color(TEXT),
                );
                ui.label(
                    RichText::new(
                        "Only your Discord ID and name are used — no password, no server to join. It \
                         keeps the servers from being misused by people who are not using the app.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add_space(10.0);
                let layout = if in_dialog {
                    Layout::right_to_left(Align::Center)
                } else {
                    Layout::left_to_right(Align::Center)
                };
                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 34.0), layout, |ui| {
                    if self.login_receiver.is_some() {
                        if ui.add(ghost_button("CANCEL")).clicked() {
                            self.login_cancel.store(true, Ordering::Relaxed);
                        }
                        ui.add_space(8.0);
                        ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                        ui.label(
                            RichText::new("Waiting for Discord in your browser…")
                                .size(11.5)
                                .color(ACCENT_SOFT),
                        );
                    } else if ui.add(primary_button("SIGN IN WITH DISCORD")).clicked() {
                        self.start_discord_login();
                    }
                });
                if self.login_receiver.is_some() {
                    ui.add_space(8.0);
                    self.login_link_hint(ui);
                }
            }
        }
    }

    /// While a sign-in waits: its link to copy into a browser, and why when no browser came up.
    pub(in crate::ui) fn login_link_hint(&mut self, ui: &mut egui::Ui) {
        let Some(link) = self.login_link.lock().ok().and_then(|link| link.clone()) else {
            return;
        };
        if let Some(error) = &link.browser_error {
            ui.label(
                RichText::new(format!("⚠ {}", ellipsize(error, 120)))
                    .size(11.0)
                    .color(AMBER),
            );
            ui.add_space(4.0);
        }
        ui.label(
            RichText::new("No browser, or the wrong one? Copy the link into the browser you use Discord in.")
                .size(11.0)
                .color(MUTED),
        );
        ui.add_space(6.0);
        let label = if link.copied { "LINK COPIED" } else { "COPY LINK" };
        if ui
            .add(ghost_button(label).min_size(Vec2::new(160.0, 34.0)))
            .on_hover_text("Copy the sign-in link to the clipboard")
            .clicked()
        {
            ui.ctx().copy_text(link.url);
            if let Some(shown) = self
                .login_link
                .lock()
                .ok()
                .as_mut()
                .and_then(|link| link.as_mut())
            {
                shown.copied = true;
            }
        }
    }

    /// The first thing on screen: the product, and the Discord sign-in that lets the user in. Also
    /// says when the server cannot be reached, with a way to go on offline (installed games still
    /// play; downloads and activation wait for the server).
    pub(in crate::ui) fn login_gate_screen(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BACKGROUND))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("login_gate_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        const WIDTH: f32 = 420.0;
                        ui.add_space((ui.available_height() * 0.5 - 250.0).max(24.0));
                        ui.vertical_centered(|ui| {
                            ui.set_max_width(WIDTH.min((ui.available_width() - 32.0).max(260.0)));
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(128.0), Sense::hover());
                            let glow = Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 30);
                            ui.painter().circle_filled(rect.center(), 72.0, glow);
                            egui::Image::new(brand::logo()).corner_radius(64).paint_at(ui, rect);
                            // A logo that already spells the name and tagline is not captioned with them again.
                            if !BRAND.logo_is_wordmark {
                                ui.add_space(18.0);
                                ui.label(RichText::new(BRAND.name).font(strong_font(30.0)).color(TEXT));
                                ui.label(RichText::new(BRAND.tagline).size(12.5).color(MUTED));
                            }
                            ui.add_space(30.0);
                            match self.login_gate.clone() {
                                LoginGate::Checking => {
                                    ui.add(egui::Spinner::new().size(22.0).color(ACCENT));
                                    ui.add_space(8.0);
                                    ui.label(RichText::new("Connecting…").size(12.0).color(MUTED));
                                }
                                LoginGate::Offline(error) => {
                                    ui.label(
                                        RichText::new("The server could not be reached.")
                                            .size(14.0)
                                            .color(TEXT),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(RichText::new(ellipsize(&error, 140)).size(11.0).color(MUTED));
                                    ui.add_space(18.0);
                                    if ui
                                        .add(primary_button("TRY AGAIN").min_size(Vec2::new(240.0, 40.0)))
                                        .clicked()
                                    {
                                        self.login_gate = LoginGate::Checking;
                                        self.start_login_status_check();
                                    }
                                    ui.add_space(8.0);
                                    if ui
                                        .add(ghost_button("CONTINUE OFFLINE").min_size(Vec2::new(240.0, 34.0)))
                                        .on_hover_text(
                                            "Play installed games; downloads and activation wait for the server",
                                        )
                                        .clicked()
                                    {
                                        self.open_app_offline();
                                    }
                                    if AppUpdater::can_self_update() {
                                        ui.add_space(8.0);
                                        let label = if self.pending_update.is_some() {
                                            "VIEW UPDATE"
                                        } else {
                                            "CHECK FOR UPDATES"
                                        };
                                        if ui.add_enabled(
                                            self.update_receiver.is_none(),
                                            ghost_button(label).min_size(Vec2::new(240.0, 34.0)),
                                        ).on_hover_text("Check GitHub for updates without connecting to the server").clicked() {
                                            self.gate_update_requested = true;
                                            self.start_manual_update_check();
                                        }
                                        if self.gate_update_requested {
                                            let color = if self.status_error { DANGER } else { MUTED };
                                            ui.label(RichText::new(&self.status).size(11.5).color(color));
                                        }
                                    }
                                }
                                LoginGate::SignIn | LoginGate::Open => {
                                    ui.label(
                                        RichText::new("Sign in with Discord to continue")
                                            .size(15.0)
                                            .color(TEXT),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(
                                            "Only your Discord ID and name are used — no password, no server to join.",
                                        )
                                        .size(11.0)
                                        .color(MUTED),
                                    );
                                    ui.add_space(20.0);
                                    if self.login_receiver.is_some() {
                                        ui.add(egui::Spinner::new().size(20.0).color(ACCENT));
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new("Waiting for Discord in your browser…")
                                                .size(12.0)
                                                .color(ACCENT_SOFT),
                                        );
                                        ui.add_space(14.0);
                                        self.login_link_hint(ui);
                                        ui.add_space(8.0);
                                        if ui
                                            .add(ghost_button("CANCEL").min_size(Vec2::new(160.0, 34.0)))
                                            .clicked()
                                        {
                                            self.login_cancel.store(true, Ordering::Relaxed);
                                        }
                                    } else if ui
                                        .add(
                                            primary_button("SIGN IN WITH DISCORD")
                                                .min_size(Vec2::new(260.0, 44.0)),
                                        )
                                        .clicked()
                                    {
                                        self.start_discord_login();
                                    }
                                    if let Some(error) = &self.login_error {
                                        ui.add_space(12.0);
                                        ui.label(RichText::new(error).size(11.5).color(DANGER));
                                    }
                                }
                            }
                            ui.add_space(40.0);
                            ui.label(RichText::new(format!("v{APP_VERSION}")).size(10.0).color(MUTED));
                        });
                    });
            });
    }

    /// Asks before installing a downloaded, verified update. Installing closes the app, which used to
    /// happen without a word the moment the update was ready; now the user picks the moment, and
    /// Cancel leaves it for now; the next start asks again.
    pub(in crate::ui) fn update_prompt_window(&mut self, context: &egui::Context) {
        if !self.update_prompt_open {
            return;
        }
        let Some(version) = self
            .pending_update
            .as_ref()
            .map(|update| update.version.to_string())
        else {
            self.update_prompt_open = false;
            return;
        };
        let downloading = self.download_running();
        let mut install = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::new("update_prompt"))
            .backdrop_color(scrim(170))
            .frame(dialog_frame())
            .show(context, |ui| {
                ui.set_width(420.0);
                ui.label(
                    RichText::new("UPDATE AVAILABLE")
                        .size(9.5)
                        .extra_letter_spacing(2.0)
                        .color(ACCENT),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(branded!("{product} update is available"))
                        .font(strong_font(22.0))
                        .color(TEXT),
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new(format!("Version {APP_VERSION}  →  {version}"))
                        .size(12.5)
                        .color(ACCENT_SOFT),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(branded!(
                        "Downloaded and verified. {product} closes to install it and starts again right after."
                    ))
                    .size(11.5)
                    .color(MUTED),
                );
                if downloading {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("⚠ The running download stops and continues after the restart.")
                            .size(11.5)
                            .color(AMBER),
                    );
                }
                ui.add_space(22.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 34.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        install = ui
                            .add(primary_button("UPDATE").min_size(Vec2::new(110.0, 34.0)))
                            .clicked();
                        ui.add_space(8.0);
                        cancel = ui
                            .add(ghost_button("CANCEL").min_size(Vec2::new(110.0, 34.0)))
                            .clicked();
                    },
                );
            });
        if install {
            self.install_pending_update();
        } else if cancel || response.should_close() {
            self.update_prompt_open = false;
            self.status = format!(
                "{product} {version} is available — you will be asked again at the next start",
                product = BRAND.name
            );
            self.status_error = false;
        }
    }

    /// The About dialog: the product, its version and who made it, over its logo as a faint
    /// watermark — and, for a white-label product, the free software it is built on.
    pub(in crate::ui) fn about_window(&mut self, context: &egui::Context) {
        if !self.about_open {
            return;
        }
        const SIZE: Vec2 = Vec2::new(400.0, 372.0);
        let mut close = false;
        let mut discord = false;
        let response = egui::Modal::new(egui::Id::new("about"))
            .backdrop_color(scrim(170))
            .frame(dialog_frame())
            .show(context, |ui| {
                let (rect, _) = ui.allocate_exact_size(SIZE, Sense::hover());
                // The watermark: the logo again, large, tilted and barely there.
                egui::Image::new(brand::logo())
                    .tint(text_alpha(12))
                    .rotate(-0.26, Vec2::splat(0.5))
                    .paint_at(
                        ui,
                        egui::Rect::from_center_size(
                            rect.center() + Vec2::new(0.0, 10.0),
                            Vec2::splat(300.0),
                        ),
                    );

                let mut content = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::top_down(Align::Center)),
                );
                content.add(
                    egui::Image::new(brand::logo())
                        .fit_to_exact_size(Vec2::splat(72.0))
                        .corner_radius(36),
                );
                content.add_space(12.0);
                content.label(RichText::new(BRAND.name).font(strong_font(26.0)).color(TEXT));
                content.label(RichText::new(BRAND.tagline).size(12.0).color(MUTED));
                content.add_space(2.0);
                content.label(
                    RichText::new(format!("Version {APP_VERSION}"))
                        .size(10.5)
                        .color(MUTED),
                );
                content.add_space(20.0);
                let (rule, _) = content.allocate_exact_size(Vec2::new(120.0, 1.0), Sense::hover());
                content.painter().rect_filled(rule, 0.0, BORDER);
                content.add_space(18.0);
                content.label(
                    RichText::new("DEVELOPED BY")
                        .size(9.5)
                        .extra_letter_spacing(2.0)
                        .color(MUTED),
                );
                content.add_space(2.0);
                content.label(
                    RichText::new(BRAND.developer)
                        .size(24.0)
                        .italics()
                        .color(ACCENT_SOFT),
                );
                content.add_space(18.0);
                content.label(
                    RichText::new(if drydock_core::brand::IS_WHITE_LABEL {
                        "Built on Drydock"
                    } else {
                        "Free software under the GPL-2.0"
                    })
                    .size(10.0)
                    .color(MUTED),
                );

                let mut footer = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::bottom_up(Align::Center)),
                );
                let buttons = if BRAND.discord.is_some() { 2.0 } else { 1.0 };
                footer.allocate_ui_with_layout(
                    Vec2::new(120.0 * buttons + 8.0 * (buttons - 1.0), 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if BRAND.discord.is_some() {
                            discord = ui
                                .add(ghost_button("DISCORD").min_size(Vec2::new(120.0, 34.0)))
                                .on_hover_text(branded!("Open the {product} Discord in your browser"))
                                .clicked();
                        }
                        close = ui
                            .add(primary_button("CLOSE").min_size(Vec2::new(120.0, 34.0)))
                            .clicked();
                    },
                );
            });
        if discord {
            self.open_discord();
        }
        if close || response.should_close() {
            self.about_open = false;
        }
    }

    pub(in crate::ui) fn status_detail_window(&mut self, context: &egui::Context) {
        if !self.status_detail_open {
            return;
        }
        let notes = self.collect_notifications();
        let width = (context.content_rect().width() - 48.0).clamp(280.0, 520.0);
        let max_h = (context.content_rect().height() - 180.0).max(140.0);
        let mut close = false;
        let mut open_settings = false;
        let mut reconnect = false;
        let response = egui::Modal::new(egui::Id::new("status_detail_modal"))
            .backdrop_color(scrim(170))
            .frame(dialog_frame())
            .show(context, |ui| {
                ui.set_width(width);
                section_label(ui, "STATUS & NOTIFICATIONS");
                ui.add_space(10.0);
                egui::ScrollArea::vertical()
                    .id_salt("status_detail_scroll")
                    .max_height(max_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if notes.is_empty() {
                            ui.label(RichText::new("Everything looks good.").size(12.0).color(MUTED));
                        } else {
                            for note in &notes {
                                ui.horizontal_top(|ui| {
                                    let (dot, _) =
                                        ui.allocate_exact_size(Vec2::new(10.0, 14.0), Sense::hover());
                                    ui.painter().circle_filled(dot.center(), 4.0, note.accent);
                                    ui.vertical(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&note.title).size(12.5).strong().color(TEXT),
                                            )
                                            .wrap(),
                                        );
                                        if !note.detail.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&note.detail).size(11.0).color(MUTED),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    });
                                });
                                ui.add_space(8.0);
                            }
                        }
                    });
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                    if !notes.is_empty() && ui.add(ghost_button("COPY ERROR")).clicked() {
                        let summary = notes
                            .iter()
                            .map(|note| {
                                if note.detail.is_empty() {
                                    note.title.clone()
                                } else {
                                    format!("{}: {}", note.title, note.detail)
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.ctx().copy_text(summary);
                        self.status = "Status details copied to clipboard".into();
                        self.status_error = false;
                    }
                    if (self.steam.root.is_none() || self.settings_read_only)
                        && ui.add(ghost_button("OPEN SETTINGS")).clicked()
                    {
                        open_settings = true;
                    }
                    if self.offline_mode && ui.add(primary_button("RECONNECT")).clicked() {
                        reconnect = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(primary_button("CLOSE")).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if open_settings {
            self.status_detail_open = false;
            self.navigate_to(Page::Settings);
        } else if reconnect {
            self.status_detail_open = false;
            self.reconnect_online();
        } else if close || response.should_close() {
            self.status_detail_open = false;
        }
    }

    pub(in crate::ui) fn confirm_action_window(&mut self, context: &egui::Context) {
        let Some(action) = self.pending_confirm.as_ref() else {
            return;
        };
        let (title, body, confirm_label) = match action {
            ConfirmAction::RelinkExecutable(_) => (
                "Game executable missing",
                "The saved file could not be found. Select the game's current executable?",
                "RELINK .EXE",
            ),
            ConfirmAction::RecreateDownloadFolder(..) => (
                "Game folder missing",
                "Create the saved folder again and download the game there? Cancel to keep the download paused.",
                "CREATE AND DOWNLOAD",
            ),
            ConfirmAction::ClearCache => (
                "Clear local cache?",
                "This deletes cached game lists, Denuvo data, and store artwork. Settings and activations are kept.",
                "CLEAR CACHE",
            ),
            ConfirmAction::DiscardBrokenSettings => (
                "Discard broken settings?",
                "Starts a fresh settings file from defaults. The unreadable file stays kept next to it.",
                "DISCARD SETTINGS",
            ),
            ConfirmAction::UninstallSteamService => (
                "Uninstall Steam Service?",
                "Removes the Steam Service files. Games already downloaded stay on disk, but Add to Steam will be disabled until reinstalled.",
                "UNINSTALL SERVICE",
            ),
            ConfirmAction::RestartSteam => (
                "Restart Steam?",
                "Closes and restarts the Steam client so service or unlock changes take effect.",
                "RESTART STEAM",
            ),
        };
        let width = (context.content_rect().width() - 48.0).clamp(280.0, 440.0);
        let mut confirmed = false;
        let mut cancelled = false;
        let response = egui::Modal::new(egui::Id::new("confirm_action_modal"))
            .backdrop_color(scrim(170))
            .frame(dialog_frame())
            .show(context, |ui| {
                ui.set_width(width);
                ui.label(RichText::new(title).font(strong_font(18.0)).color(TEXT));
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(body).size(12.0).color(MUTED)).wrap());
                match action {
                    ConfirmAction::RelinkExecutable(id) => {
                        if let Some(path) = self.settings.launch_paths.get(id) {
                            ui.add(egui::Label::new(path).wrap());
                        }
                    }
                    ConfirmAction::RecreateDownloadFolder(id, path) => {
                        ui.add(
                            egui::Label::new(format!("{}\n{}", self.app_display_name(*id), path.display()))
                                .wrap(),
                        );
                    }
                    _ => {}
                }
                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(primary_button(confirm_label)).clicked() {
                        confirmed = true;
                    }
                    ui.add_space(8.0);
                    if ui.add(ghost_button("CANCEL")).clicked() {
                        cancelled = true;
                    }
                });
            });
        if confirmed {
            let action = self.pending_confirm.take().expect("displayed a confirmation");
            match action {
                ConfirmAction::RelinkExecutable(id) => self.set_library_launch_path(id),
                ConfirmAction::RecreateDownloadFolder(id, path) => {
                    self.start_front_download_checked(Some((id, &path)));
                }
                ConfirmAction::ClearCache => self.clear_drydock_cache(),
                ConfirmAction::DiscardBrokenSettings => self.discard_broken_settings(),
                ConfirmAction::UninstallSteamService => self.uninstall_steam_service(),
                ConfirmAction::RestartSteam => self.restart_steam_in_background(),
            }
        } else if cancelled || response.should_close() {
            self.pending_confirm = None;
        }
    }

    pub(in crate::ui) fn busy_overlay(&self, context: &egui::Context) {
        let Some(label) = &self.busy_label else {
            return;
        };
        let screen = context.content_rect();
        egui::Area::new("busy_overlay".into())
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(context, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
                ui.painter().rect_filled(rect, 0.0, BRAND.palette.overlay);
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.add_space(12.0);
                            ui.label(RichText::new(label).size(13.0).strong().color(TEXT));
                        });
                    });
                });
            });
    }
}
