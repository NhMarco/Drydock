use super::*;

/// Renders the whole details body inside a fixed-width column. Returns whether the Steam
/// action was clicked and the (possibly advanced) screenshot index. Kept free of `self` so
/// it can run inside the centring layout closures without borrow conflicts.
/// Native-depot-download button state for the details sidebar.
#[derive(Clone, Copy)]
pub(in crate::ui) struct DepotButtons {
    /// The proxy has key + manifests for this app.
    pub(in crate::ui) downloadable: bool,
    /// The game is installed (so Verify makes sense).
    pub(in crate::ui) installed: bool,
    /// A download/verify job is currently running (buttons disabled).
    pub(in crate::ui) busy: bool,
    /// The game has a fix, so the build it is made for can be asked for.
    pub(in crate::ui) cracked_available: bool,
    /// What the app downloaded is that cracked build.
    pub(in crate::ui) cracked_installed: bool,
}

pub(in crate::ui) fn install_target_label(ui: &mut egui::Ui, path: &Path) {
    ui.add(
        egui::Label::new(
            RichText::new(format!("Game folder: {}", path.display()))
                .size(11.5)
                .color(MUTED),
        )
        .wrap(),
    );
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn details_body(
    ui: &mut egui::Ui,
    details: &SteamStoreDetails,
    state: DetailsState,
    width: f32,
    shot_index: usize,
    activation_required: bool,
    panels: DetailsPanels,
    depot: DepotButtons,
    target: Option<&Path>,
) -> (DetailsAction, usize) {
    let gap = 20.0;
    let mut action = DetailsAction::None;
    let mut new_shot = shot_index;

    // The game title heads the page, Steam-store style.
    ui.add(egui::Label::new(RichText::new(&details.name).font(strong_font(30.0)).color(TEXT)).wrap());
    ui.label(
        RichText::new(format!("APP {}", details.app_id))
            .size(10.0)
            .color(ACCENT),
    );
    ui.add_space(16.0);

    // Two flowing columns so neither side leaves a big empty gap: the left stacks the media carousel
    // over "About this game"; the right stacks the store sidebar over Features & DRM and the system
    // requirements. On narrow windows everything collapses into one column.
    if width >= 900.0 {
        let right_w = (width * 0.35).clamp(320.0, 440.0);
        let left_w = width - right_w - gap;
        ui.horizontal_top(|ui| {
            // Use one gap so the two columns fit exactly within the shared page width.
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(Vec2::new(left_w, 10.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(left_w);
                new_shot = details_media(ui, details, shot_index);
                ui.add_space(24.0);
                details_about(ui, details);
            });
            ui.allocate_ui_with_layout(Vec2::new(right_w, 10.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(right_w);
                action =
                    details_store_sidebar(ui, details, state, activation_required, panels, depot, target);
                ui.add_space(24.0);
                details_features(ui, details, activation_required);
                ui.add_space(24.0);
                details_requirements(ui, details);
            });
        });
    } else {
        new_shot = details_media(ui, details, shot_index);
        ui.add_space(16.0);
        action = details_store_sidebar(ui, details, state, activation_required, panels, depot, target);
        ui.add_space(24.0);
        details_about(ui, details);
        ui.add_space(24.0);
        details_features(ui, details, activation_required);
        ui.add_space(24.0);
        details_requirements(ui, details);
    }
    (action, new_shot)
}

/// The details media column: the screenshot carousel, or the header art when a game has no shots.
pub(in crate::ui) fn details_media(
    ui: &mut egui::Ui,
    details: &SteamStoreDetails,
    shot_index: usize,
) -> usize {
    if details.screenshots.is_empty() {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, width * STEAM_HEADER_ASPECT), Sense::hover());
        paint_remote_image(
            ui,
            rect,
            &details.header_image_url,
            egui::CornerRadius::same(12),
            "ARTWORK UNAVAILABLE",
        );
        return shot_index;
    }
    screenshot_gallery(ui, &details.screenshots, shot_index)
}

/// The Steam-style store sidebar: the header capsule, the short description, the facts block
/// (reviews / release / developer / publisher), the tag chips, and the Drydock action buttons.
pub(in crate::ui) fn details_store_sidebar(
    ui: &mut egui::Ui,
    details: &SteamStoreDetails,
    state: DetailsState,
    activation_required: bool,
    panels: DetailsPanels,
    depot: DepotButtons,
    target: Option<&Path>,
) -> DetailsAction {
    let mut action = DetailsAction::None;
    panel(ui, |ui| {
        let inner = ui.available_width();
        if !details.header_image_url.is_empty() {
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(inner, inner * STEAM_HEADER_ASPECT), Sense::hover());
            paint_remote_image(
                ui,
                rect,
                &details.header_image_url,
                egui::CornerRadius::same(8),
                "",
            );
            ui.add_space(12.0);
        }
        if !details.short_description.is_empty() {
            ui.add(egui::Label::new(RichText::new(&details.short_description).size(12.0).color(TEXT)).wrap());
            ui.add_space(14.0);
        }

        sidebar_fact(ui, "ALL REVIEWS", &details.reviews.display_text(), ACCENT_SOFT);
        sidebar_fact(ui, "RELEASED", &value_or_unknown(&details.release_date), TEXT);
        sidebar_fact(ui, "DEVELOPER", &joined_or_unknown(&details.developers), ACCENT);
        sidebar_fact(ui, "PUBLISHER", &joined_or_unknown(&details.publishers), ACCENT);
        if activation_required {
            let notice = details.drm_notice.trim();
            let text = if notice.is_empty() {
                "Denuvo — activation required".to_owned()
            } else {
                format!("{notice} — activation required")
            };
            sidebar_fact(ui, "DRM", &text, AMBER);
        }

        if !details.genres.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("TAGS").size(8.5).strong().color(MUTED));
            ui.add_space(6.0);
            tag_chip_flow(ui, &details.genres);
        }

        ui.add_space(14.0);
        ui.separator();
        ui.add_space(12.0);
        // The Drydock action hub (Add to Steam / Activate / Apply Fix / Download).
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            action = steam_button_row(ui, state, panels, activation_required);
        });

        // Native depot download: real game files via manifest + key, shown only when the proxy has
        // download data for this app. One split button, like Add to Steam: the download is the main
        // action, the cracked build and a verify hang off its dropdown.
        if depot.downloadable {
            ui.add_space(8.0);
            if let Some(path) = target {
                install_target_label(ui, path);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                let (main, extras) = depot_download_menu(depot);
                let items: Vec<MenuItem> = extras
                    .iter()
                    .map(|(label, hover, _)| MenuItem { label, hover })
                    .collect();
                if let Some(index) = split_button_of(
                    ButtonKind::Success,
                    ui,
                    "depot_download",
                    main.0,
                    main.1,
                    true,
                    &items,
                ) {
                    action = index.checked_sub(1).map_or(main.2, |extra| extras[extra].2);
                }
            });
        }
    });
    action
}

/// One label + value line in the store sidebar, Steam-store style: a fixed-width right-aligned grey
/// label column and a value column that starts at the same x on every row and wraps if needed.
pub(in crate::ui) fn sidebar_fact(ui: &mut egui::Ui, label: &str, value: &str, value_color: Color32) {
    const LABEL_W: f32 = 96.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        // Left-aligned label column of a fixed width, so labels sit flush left (aligned with TAGS)
        // and all values still line up in one column.
        ui.allocate_ui_with_layout(Vec2::new(LABEL_W, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(LABEL_W);
            ui.add_space(1.0);
            ui.add(egui::Label::new(RichText::new(label).size(9.5).color(MUTED)));
        });
        ui.add(egui::Label::new(RichText::new(value).size(11.5).color(value_color)).wrap());
    });
    ui.add_space(8.0);
}

/// Lays out tag chips across as many rows as needed, breaking a row before a chip that would
/// overflow the available width. egui's `horizontal_wrapped` squeezes an over-wide Frame chip into
/// the leftover space (which then clips or char-wraps) instead of moving it to the next row, so the
/// row breaks are computed here from each chip's measured width.
pub(in crate::ui) fn tag_chip_flow(ui: &mut egui::Ui, tags: &[String]) {
    const GAP: f32 = 6.0;
    const CHIP_PAD: f32 = 9.0 * 2.0 + 2.0; // symmetric inner margin + stroke
    let avail = ui.available_width();

    let mut rows: Vec<Vec<&str>> = vec![Vec::new()];
    let mut used = 0.0_f32;
    for tag in tags.iter().take(14) {
        let galley = ui
            .painter()
            .layout_no_wrap(tag.clone(), FontId::proportional(10.5), TEXT);
        let w = galley.size().x + CHIP_PAD;
        let row = rows.last_mut().expect("one row always present");
        if !row.is_empty() && used + GAP + w > avail {
            rows.push(vec![tag.as_str()]);
            used = w;
        } else {
            if !row.is_empty() {
                used += GAP;
            }
            used += w;
            row.push(tag.as_str());
        }
    }

    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            ui.add_space(GAP);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for tag in row {
                tag_chip(ui, tag);
            }
        });
    }
}

/// A rounded genre/tag pill for the store sidebar.
pub(in crate::ui) fn tag_chip(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(lerp_color(SURFACE_RAISED, ACCENT_SOFT, 0.10))
        .stroke(Stroke::new(1.0, lerp_color(BORDER, ACCENT_SOFT, 0.30)))
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(9, 4))
        .show(ui, |ui| {
            // Keep the chip on one line: never let the label wrap character-by-character. If it
            // doesn't fit the row, the flow layout moves the whole chip to the next line.
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(10.5)
                        .color(lerp_color(TEXT, ACCENT_SOFT, 0.4)),
                )
                .wrap_mode(egui::TextWrapMode::Extend),
            );
        });
}

/// The features / DRM rail beside "About this game": platforms, Metacritic and the DRM notice.
pub(in crate::ui) fn details_features(
    ui: &mut egui::Ui,
    details: &SteamStoreDetails,
    activation_required: bool,
) {
    section_label(ui, "FEATURES & DRM");
    ui.add_space(8.0);
    panel(ui, |ui| {
        detail_field(ui, "PLATFORMS", joined_or_unknown(&details.platforms));
        detail_field(
            ui,
            "METACRITIC",
            details
                .metacritic_score
                .map_or_else(|| "Not rated".to_owned(), |score| format!("{score} / 100")),
        );
        let drm = if activation_required {
            let notice = details.drm_notice.trim();
            if notice.is_empty() {
                branded!("Denuvo Anti-Tamper — {product} activation required").to_owned()
            } else {
                format!("{notice} — {product} activation required", product = BRAND.name)
            }
        } else {
            "None — no activation needed".to_owned()
        };
        ui.label(RichText::new("THIRD-PARTY DRM").size(8.5).strong().color(ACCENT));
        ui.add(
            egui::Label::new(RichText::new(drm).size(11.0).color(if activation_required {
                AMBER
            } else {
                TEXT
            }))
            .wrap(),
        );
    });
}

/// A button the user pressed on an app's details page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum DetailsAction {
    None,
    /// Add the normal unlock Lua so Steam installs/updates the game to its latest build.
    AddToSteam,
    /// Add the fix's build-locked Lua so the game is pinned to the cracked build.
    AddCracked,
    /// Add a Lua and/or depot manifests the user picks from disk.
    AddOwn,
    RemoveFromSteam,
    /// Install the Steam Service (shown in place of Add to Steam when it is not installed).
    InstallService,
    /// Apply the app's fix (its build-locked Lua and game files).
    ApplyFix,
    /// Open the repack source at this index (into the app's repack sources) in the browser.
    Download(usize),
    /// Jump to the Activation tab with this game preselected.
    Activate,
    /// Download the real game files via the native depot downloader (manifest + key → Steam CDN).
    DepotDownload,
    /// Download the build the game's fix is made for, then apply the fix.
    DepotDownloadCracked,
    /// Verify the installed files against the depot manifest.
    DepotVerify,
}

/// Fix availability and button state for the app currently on the details page — a build-locked
/// Denuvo fix from the GitHub MFB repo (the DepotBox "online fix" API path was removed).
#[derive(Clone)]
pub(in crate::ui) struct FixPanelState {
    /// A background action (e.g. this fix, or an add-to-Steam) is running.
    pub(in crate::ui) busy: bool,
    /// The game is installed, so there is a folder to extract the fix into.
    pub(in crate::ui) installed: bool,
    /// The Denuvo fix's installed status, if the app has a Denuvo fix.
    pub(in crate::ui) denuvo: Option<FixStatus>,
}

/// The repacker names for the app on the details page, one Download button each. The link for each
/// is resolved by index from the app's repack sources when the button is clicked.
#[derive(Clone)]
pub(in crate::ui) struct RepackPanelState {
    pub(in crate::ui) repackers: Vec<String>,
}

/// The optional action panels shown on the details page: the Apply-Fix buttons and the repack
/// Download buttons. Bundled so the render helpers stay under the argument limit.
#[derive(Clone, Copy)]
pub(in crate::ui) struct DetailsPanels<'a> {
    pub(in crate::ui) fix: Option<&'a FixPanelState>,
    pub(in crate::ui) repack: Option<&'a RepackPanelState>,
}

/// The state that decides which app-page buttons are shown and enabled.
#[derive(Clone, Copy)]
pub(in crate::ui) struct DetailsState {
    /// The unlock Lua has been added to the Steam plug-in folder.
    pub(in crate::ui) is_added: bool,
    /// The Steam Service is current, so an app may be added.
    pub(in crate::ui) service_current: bool,
    /// A Steam Service background operation is in progress.
    pub(in crate::ui) busy: bool,
    /// The Steam Service can run on this platform at all ([`STEAM_SERVICE_SUPPORTED`]).
    pub(in crate::ui) steam_supported: bool,
}

/// The Add-to-Steam split button's main action: label and hover text. Adding and updating are the
/// same operation ([`DetailsAction::AddToSteam`]) — only the wording changes once the app is added.
pub(in crate::ui) fn add_to_steam_main(is_added: bool) -> (&'static str, &'static str) {
    if is_added {
        (
            "UPDATE VERSION IN STEAM",
            "Re-fetch and re-install the unlock Lua and its depot manifests",
        )
    } else {
        (
            "ADD LATEST VERSION TO STEAM",
            "Add the normal unlock so Steam installs the latest build",
        )
    }
}

/// The dropdown entries beside that main action. The cracked variant is offered only when a
/// build-locked Denuvo fix exists for the app, and removing only once something is actually added.
/// Adding your own files is always there.
pub(in crate::ui) fn add_to_steam_extras(
    is_added: bool,
    has_denuvo: bool,
) -> Vec<(&'static str, &'static str, DetailsAction)> {
    let mut extras = Vec::new();
    if has_denuvo {
        extras.push((
            "ADD CRACKED VERSION TO STEAM",
            "Add the build-locked unlock that pins the game to the cracked build",
            DetailsAction::AddCracked,
        ));
    }
    extras.push((
        "ADD YOUR OWN LUA / MANIFESTS",
        "Pick a Lua and/or depot manifests from your disk",
        DetailsAction::AddOwn,
    ));
    if is_added {
        extras.push((
            "REMOVE VERSION FROM STEAM",
            "Remove the unlock Lua and its depot manifests again",
            DetailsAction::RemoveFromSteam,
        ));
    }
    extras
}

/// The repack sources as dropdown entries, one per repacker. Named only when there is more than one
/// to tell apart.
pub(in crate::ui) fn repack_entries(repackers: &[String]) -> Vec<(String, String, DetailsAction)> {
    let single = repackers.len() == 1;
    repackers
        .iter()
        .enumerate()
        .map(|(index, repacker)| {
            let label = if single {
                "DOWNLOAD REPACK".to_owned()
            } else {
                format!("DOWNLOAD REPACK ({repacker})")
            };
            (
                label,
                format!("Open {repacker} in your browser"),
                DetailsAction::Download(index),
            )
        })
        .collect()
}

/// The details page's download split button: its main action and dropdown entries, per install
/// state. Pure, so the composition can be checked without a frame.
pub(in crate::ui) type DetailsMenuEntry = (&'static str, &'static str, DetailsAction);
pub(in crate::ui) fn depot_download_menu(depot: DepotButtons) -> (DetailsMenuEntry, Vec<DetailsMenuEntry>) {
    // Enabled even while another download runs — it just goes into the queue and starts when the
    // current one finishes (enqueue_download won't add the same game twice).
    let queue_hint = "Queue this game — it starts once the current download finishes";
    let verify = (depot.installed && !depot.busy).then_some((
        "VERIFY FILES",
        "Check the installed files against the depot manifest",
        DetailsAction::DepotVerify,
    ));
    if depot.cracked_installed && depot.cracked_available {
        // The cracked build is installed: repairing keeps to it, updating leaves it.
        let main = if depot.busy {
            ("ADD TO QUEUE", queue_hint, DetailsAction::DepotDownloadCracked)
        } else {
            (
                "REPAIR CRACKED VERSION",
                "Download the cracked version's missing or changed files again, then re-apply its fix",
                DetailsAction::DepotDownloadCracked,
            )
        };
        let latest = (
            "UPDATE TO LATEST VERSION",
            "Download the latest version over the cracked one — its fix stops working",
            DetailsAction::DepotDownload,
        );
        return (main, [Some(latest), verify].into_iter().flatten().collect());
    }
    let main = if depot.busy {
        ("ADD TO QUEUE", queue_hint, DetailsAction::DepotDownload)
    } else if depot.installed {
        (
            "DOWNLOAD / REPAIR",
            "Download the latest version's missing or changed files",
            DetailsAction::DepotDownload,
        )
    } else {
        (
            branded!(upper "DOWNLOAD IN {product}"),
            "Download the real game files (manifest + depot key → Steam CDN)",
            DetailsAction::DepotDownload,
        )
    };
    let cracked = depot.cracked_available.then_some((
        "DOWNLOAD CRACKED VERSION",
        "Download the version the game's fix is made for, then apply the fix",
        DetailsAction::DepotDownloadCracked,
    ));
    (main, [cracked, verify].into_iter().flatten().collect())
}

/// Renders the details-page action buttons (the hub for a game) and returns the one that was
/// clicked: add the latest or cracked unlock, apply the fix, download a repack, or jump to
/// Activation.
pub(in crate::ui) fn steam_button_row(
    ui: &mut egui::Ui,
    state: DetailsState,
    panels: DetailsPanels,
    activation_required: bool,
) -> DetailsAction {
    let mut action = DetailsAction::None;
    let busy_fix = panels.fix.is_some_and(|fix| fix.busy);
    // The cracked variant needs a Denuvo fix to pin to, and a product that offers it at all.
    let has_denuvo = BRAND.features.cracked_version && panels.fix.is_some_and(|fix| fix.denuvo.is_some());

    // The whole Add-to-Steam workflow plus the repack sources, collapsed into one split button:
    // adding (or, once added, updating) the latest unlock is the primary action and everything else
    // hangs off the dropdown, so the row stays two controls wide however many repackers there are.
    let mut extras: Vec<(String, String, DetailsAction)> = Vec::new();
    let can_add = state.steam_supported && (state.is_added || state.service_current);
    if can_add {
        extras.extend(
            add_to_steam_extras(state.is_added, has_denuvo)
                .into_iter()
                .map(|(label, hover, action)| (label.to_owned(), hover.to_owned(), action)),
        );
    }
    if let Some(repack) = panels.repack {
        extras.extend(repack_entries(&repack.repackers));
    }
    let items: Vec<MenuItem> = extras
        .iter()
        .map(|(label, hover, _)| MenuItem { label, hover })
        .collect();

    if can_add {
        let (main_label, main_hover) = add_to_steam_main(state.is_added);
        if let Some(index) = split_button(ui, "add_to_steam", main_label, main_hover, !state.busy, &items) {
            action = match index.checked_sub(1) {
                None => DetailsAction::AddToSteam,
                Some(extra) => extras[extra].2,
            };
        }
    } else if !state.steam_supported {
        // Nothing on this platform reads an unlock, so the repack sources are all this menu has
        // left: the first leads and the others ride in its dropdown.
        if let Some(((label, hover, first), rest)) = extras.split_first() {
            let items: Vec<MenuItem> = rest
                .iter()
                .map(|(label, hover, _)| MenuItem { label, hover })
                .collect();
            if let Some(index) = split_button(ui, "add_to_steam", label, hover, true, &items) {
                action = index.checked_sub(1).map_or(*first, |extra| rest[extra].2);
            }
        }
    } else if !items.is_empty() {
        // Without the Steam Service nothing can be added, so installing it becomes the main action —
        // the repack sources still ride along in the dropdown rather than disappearing.
        if let Some(index) = split_button(
            ui,
            "add_to_steam",
            "INSTALL STEAM SERVICE",
            "The Steam Service must be installed before adding games. Click to install it now.",
            !state.busy,
            &items,
        ) {
            action = match index.checked_sub(1) {
                None => DetailsAction::InstallService,
                Some(extra) => extras[extra].2,
            };
        }
    } else {
        // The Steam Service must be installed before any app can be added, so offer to install it
        // right here instead of just disabling the button.
        let response = ui
            .add_enabled(!state.busy, primary_button("INSTALL STEAM SERVICE"))
            .on_hover_text(
                "The Steam Service must be installed before adding games. Click to install it now.",
            );
        if response.clicked() {
            action = DetailsAction::InstallService;
        }
    }

    // Apply Fix (the fix's build-locked Lua + game files), labelled with its installed status. Only
    // once the game is installed — by Steam or by the app — as there is nothing to patch before; the
    // cracked build itself is fetched from the Add-to-Steam and Download menus.
    if let Some(status) = panels
        .fix
        .filter(|fix| BRAND.features.denuvo_fix && fix.installed)
        .and_then(|fix| fix.denuvo)
    {
        let text = match status {
            FixStatus::Applied => "RE-APPLY FIX",
            FixStatus::IncompatibleLua | FixStatus::NotApplied => "APPLY FIX",
        };
        let response = ui.add_enabled(!busy_fix, ghost_button(text));
        let response = if busy_fix {
            response.on_hover_text("A background action is already running.")
        } else {
            response.on_hover_text(match status {
                FixStatus::Applied => {
                    "The fix's unlock is installed. Re-apply to restore the game files it replaces."
                }
                FixStatus::IncompatibleLua => {
                    "Another Lua is installed for this game — applying replaces it with the fix's unlock."
                }
                FixStatus::NotApplied => "Install the fix's unlock and unpack its files over the game.",
            })
        };
        if response.clicked() {
            action = DetailsAction::ApplyFix;
        }
    }

    // Activate — only for Denuvo games; opens the Activation tab with this game preselected.
    if activation_required
        && ui
            .add(ghost_button("ACTIVATE"))
            .on_hover_text("Open Activation with this game preselected")
            .clicked()
    {
        action = DetailsAction::Activate;
    }
    action
}

pub(in crate::ui) fn details_about(ui: &mut egui::Ui, details: &SteamStoreDetails) {
    section_label(ui, "ABOUT THIS GAME");
    ui.add_space(8.0);
    panel(ui, |ui| {
        let empty = details.about_the_game.is_empty();
        // Show the full description at its natural height (no inner scrollbar); the page scrolls.
        ui.add(
            egui::Label::new(
                RichText::new(if empty {
                    "No description is available."
                } else {
                    &details.about_the_game
                })
                .size(12.0)
                .color(if empty { MUTED } else { TEXT }),
            )
            .wrap(),
        );
    });
}

pub(in crate::ui) fn details_requirements(ui: &mut egui::Ui, details: &SteamStoreDetails) {
    section_label(ui, "SYSTEM REQUIREMENTS");
    ui.add_space(8.0);
    // In the narrow right column the two side-by-side columns get cramped, so stack them there.
    let stacked = ui.available_width() < 520.0;
    panel(ui, |ui| {
        if stacked {
            requirement_column(ui, "MINIMUM", &details.requirements.minimum);
            ui.add_space(12.0);
            requirement_column(ui, "RECOMMENDED", &details.requirements.recommended);
        } else {
            ui.columns(2, |columns| {
                requirement_column(&mut columns[0], "MINIMUM", &details.requirements.minimum);
                requirement_column(&mut columns[1], "RECOMMENDED", &details.requirements.recommended);
            });
        }
    });
}

pub(in crate::ui) fn requirement_column(ui: &mut egui::Ui, heading: &str, value: &str) {
    ui.label(RichText::new(heading).size(10.0).strong().color(ACCENT));
    ui.add_space(6.0);
    ui.label(
        RichText::new(if value.is_empty() { "Not specified" } else { value })
            .size(10.5)
            .color(if value.is_empty() { MUTED } else { TEXT }),
    );
}

pub(in crate::ui) fn joined_or_unknown(values: &[String]) -> String {
    if values.is_empty() {
        "Not available".into()
    } else {
        values.join(", ")
    }
}

pub(in crate::ui) fn value_or_unknown(value: &str) -> String {
    if value.trim().is_empty() {
        "Not available".into()
    } else {
        value.to_owned()
    }
}
