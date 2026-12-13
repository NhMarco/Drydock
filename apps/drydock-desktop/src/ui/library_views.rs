use super::*;

/// A successfully detected "Add game to Drydock" result: the game, its resolved install root and the
/// launch `.exe` found inside it.
pub(in crate::ui) struct AddGameOutcome {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) name: String,
    pub(in crate::ui) root: PathBuf,
    pub(in crate::ui) exe: PathBuf,
}

/// Where a Library game comes from — decides its rail group and which management buttons it gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum LibrarySource {
    /// Its unlock Lua is in Steam, and Steam has it installed (a Steam `appmanifest.acf`).
    SteamInstalled,
    /// Drydock downloaded it through its own depot engine.
    DrydockInstalled,
    /// Its unlock Lua is in Steam, but the game itself isn't installed yet.
    Available,
}

impl LibrarySource {
    pub(in crate::ui) fn group(self) -> LibraryGroup {
        match self {
            Self::SteamInstalled | Self::Available => LibraryGroup::Steam,
            Self::DrydockInstalled => LibraryGroup::Downloaded,
        }
    }
}

/// The Library's two groups: every game that is in Steam through a Lua, installed or not, and every
/// game the app downloaded itself (titled with the product's name).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum LibraryGroup {
    Steam,
    Downloaded,
}

/// One row of the Library page: a game the user owns, with enough state to render its Play button.
pub(in crate::ui) struct LibraryEntry {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) name: String,
    /// Steam has this game installed (it launches through `steam://`).
    pub(in crate::ui) installed: bool,
    /// A remembered `.exe` for a game activated outside Steam, launched directly.
    pub(in crate::ui) launch_path: Option<String>,
    /// Which group/buttons this game belongs to.
    pub(in crate::ui) source: LibrarySource,
    /// Whether Steam has an unlock Lua for it — on disk or recorded — so it can be removed again.
    pub(in crate::ui) has_lua: bool,
    /// Whether a fix is offered for it.
    pub(in crate::ui) has_fix: bool,
    /// Whether it is the cracked build its fix is made for: downloaded as such, or with the fix's
    /// unlock in Steam.
    pub(in crate::ui) cracked: bool,
}

/// What a Library card wants the page to do once the frame is laid out (applied after the borrow of
/// the entries list ends).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum LibraryAction {
    /// Highlight this game in the rail (right-hand overview switches to it).
    Select(u32),
    Details(u32),
    Launch(u32),
    OpenFolder(u32),
    SetExe(u32),
    /// Ask Steam to install a game whose Lua is already in place (`steam://install`).
    InstallSteam(u32),
    /// Re-fetch and re-install the game's unlock Lua (latest version).
    UpdateLua(u32),
    /// Delete the game's unlock Lua from Steam (confirmed first).
    RemoveLua(u32),
    /// Verify a Drydock-downloaded game's files against its depot manifests.
    VerifyDrydock(u32),
    /// Re-download a Drydock game's changed/missing chunks from fresh depot data.
    UpdateDrydock(u32),
    /// Run the emu crack flow, deploying it straight into a Drydock game's install folder.
    CrackDrydock(u32),
    /// Apply (or re-apply) the game's fix.
    ApplyFix(u32),
    /// Download the cracked build again (in place), then re-apply its fix.
    DownloadCracked(u32),
    /// Delete a Drydock-downloaded game's install folder (confirmed first).
    UninstallDrydock(u32),
    /// Forget the local registration without deleting any game files.
    ForgetDrydock(u32),
}

/// The Library row's split button: the main action plus its dropdown entries, per row kind.
///
/// Playing (or the one thing standing in its way) is rendered separately as the prominent button, so
/// everything here is the secondary set — maintenance, removal and the store link. Pure, so the
/// composition can be checked without a frame.
pub(in crate::ui) type LibraryMenuEntry = (&'static str, &'static str, LibraryAction);
///
/// `steam` is whether the Steam Service can run here ([`STEAM_SERVICE_SUPPORTED`]): without it there
/// is no unlock to update, though a Lua left from before can still be removed.
pub(in crate::ui) fn library_menu(
    source: LibrarySource,
    app_id: u32,
    has_lua: bool,
    has_fix: bool,
    cracked: bool,
    steam: bool,
) -> (LibraryMenuEntry, Vec<LibraryMenuEntry>) {
    let store_page = (
        "STORE PAGE",
        "Open this game's details page",
        LibraryAction::Details(app_id),
    );
    // Offered on every row whose game has a Lua in Steam, whether or not the game is installed.
    let remove_lua = has_lua.then_some((
        "REMOVE LUA FROM STEAM",
        "Delete the unlock Lua from Steam (asks first; the game's files stay)",
        LibraryAction::RemoveLua(app_id),
    ));
    // Updating a cracked game replaces the build its fix is made for, so it says so.
    let update_lua = if cracked {
        (
            "UPDATE TO LATEST VERSION",
            "Replace the cracked version's unlock with the latest one — the fix stops working",
            LibraryAction::UpdateLua(app_id),
        )
    } else {
        (
            "UPDATE LUA",
            "Re-fetch and re-install the unlock Lua",
            LibraryAction::UpdateLua(app_id),
        )
    };
    let update_drydock = if cracked {
        (
            "UPDATE TO LATEST VERSION",
            "Download the latest version over the cracked one — its fix stops working",
            LibraryAction::UpdateDrydock(app_id),
        )
    } else {
        (
            "UPDATE",
            "Check the depot for updated files and download them",
            LibraryAction::UpdateDrydock(app_id),
        )
    };
    // A fix needs installed files to patch; on the cracked build it is what is kept up, so it leads.
    let installed = source != LibrarySource::Available;
    let fix = (has_fix && installed).then_some(if cracked {
        (
            "RE-APPLY FIX",
            "Re-install the fix's unlock and restore the game files it replaces",
            LibraryAction::ApplyFix(app_id),
        )
    } else {
        (
            "APPLY FIX",
            "Install the fix's unlock and unpack its files over the game",
            LibraryAction::ApplyFix(app_id),
        )
    });
    let fix_leads = cracked && fix.is_some();
    match source {
        // Uninstalling a Steam game is done in Steam; here its Lua is updated or removed.
        LibrarySource::Available | LibrarySource::SteamInstalled => {
            let update_lua = steam.then_some(update_lua);
            let mut entries: Vec<LibraryMenuEntry> = if fix_leads || update_lua.is_none() {
                fix.into_iter().chain(update_lua).collect()
            } else {
                update_lua.into_iter().chain(fix).collect()
            };
            // Removing never leads: with nothing else to offer, the store page does.
            if entries.is_empty() {
                entries.push(store_page);
                entries.extend(remove_lua);
            } else {
                entries.extend(remove_lua);
                entries.push(store_page);
            }
            let main = entries.remove(0);
            (main, entries)
        }
        LibrarySource::DrydockInstalled => {
            let verify = (
                "VERIFY FILES",
                "Verify the downloaded files against the depot manifests",
                LibraryAction::VerifyDrydock(app_id),
            );
            let repair_cracked = fix_leads.then_some((
                "REPAIR CRACKED VERSION",
                "Download the cracked version's missing or changed files again, then re-apply its fix",
                LibraryAction::DownloadCracked(app_id),
            ));
            let tools = [
                (
                    "CRACK",
                    "Generate and deploy the emu crack into this game's folder",
                    LibraryAction::CrackDrydock(app_id),
                ),
                (
                    "RELINK .EXE",
                    "Point PLAY at a different executable",
                    LibraryAction::SetExe(app_id),
                ),
            ];
            let tail = remove_lua.into_iter().chain([
                (
                    "REMOVE FROM LIBRARY (KEEP FILES)",
                    "Remove the local entry and launch shortcut; keep the game folder",
                    LibraryAction::ForgetDrydock(app_id),
                ),
                (
                    "UNINSTALL",
                    "Delete the downloaded game folder",
                    LibraryAction::UninstallDrydock(app_id),
                ),
                store_page,
            ]);
            match fix {
                Some(fix) if fix_leads => (
                    fix,
                    [verify]
                        .into_iter()
                        .chain(repair_cracked)
                        .chain([update_drydock])
                        .chain(tools)
                        .chain(tail)
                        .collect(),
                ),
                fix => (
                    update_drydock,
                    fix.into_iter().chain([verify]).chain(tools).chain(tail).collect(),
                ),
            }
        }
    }
}

/// Height of one game row in the Library rail.
pub(in crate::ui) const RAIL_ROW_H: f32 = 44.0;

/// Per-frame selection and download/queue indicators shared across Library rail groups.
#[derive(Clone, Copy)]
pub(in crate::ui) struct LibraryRailState<'a> {
    pub(in crate::ui) selected: Option<u32>,
    pub(in crate::ui) active_download: Option<(u32, DownloadKind)>,
    pub(in crate::ui) queued_ids: &'a HashSet<u32>,
}

/// One collapsible Library rail group ("STEAM" or the product's): a header with the game count and,
/// when expanded, the group's rows. Always rendered (even empty), open by default. Returns the App ID
/// of a row the user clicked, if any.
pub(in crate::ui) fn library_rail_group(
    ui: &mut egui::Ui,
    title: &str,
    group: LibraryGroup,
    entries: &[&LibraryEntry],
    rail_state: LibraryRailState<'_>,
    headers: &HeaderResolver,
) -> Option<u32> {
    let group: Vec<&LibraryEntry> = entries
        .iter()
        .copied()
        .filter(|entry| entry.source.group() == group)
        .collect();
    let mut clicked = None;
    let header = format!("{title}  ({})", group.len());
    egui::CollapsingHeader::new(RichText::new(header).size(12.0).strong().color(TEXT))
        .id_salt(("library_group", title))
        .default_open(true)
        .show(ui, |ui| {
            if group.is_empty() {
                ui.add_space(2.0);
                ui.label(RichText::new("No games here yet.").size(11.0).color(MUTED));
                ui.add_space(2.0);
                return;
            }
            for entry in group {
                let badge = match rail_state.active_download {
                    Some((id, DownloadKind::Verify)) if id == entry.app_id => Some(("VERIFY", ACCENT)),
                    Some((id, DownloadKind::Download)) if id == entry.app_id => Some(("DL", ACCENT)),
                    _ if rail_state.queued_ids.contains(&entry.app_id) => Some(("QUEUED", AMBER)),
                    _ => None,
                };
                if library_rail_row(
                    ui,
                    entry,
                    rail_state.selected == Some(entry.app_id),
                    badge,
                    headers,
                ) {
                    clicked = Some(entry.app_id);
                }
            }
        });
    ui.add_space(4.0);
    clicked
}

/// One entry in the Steam-style Library rail: a small landscape thumbnail + title. Games that exist
/// only through Drydock' lua/manifest activation (not installed by Steam) are dimmed grey; the
/// highlighted game gets a violet fill and accent bar. Returns true when clicked.
pub(in crate::ui) fn library_rail_row(
    ui: &mut egui::Ui,
    entry: &LibraryEntry,
    selected: bool,
    badge: Option<(&'static str, Color32)>,
    headers: &HeaderResolver,
) -> bool {
    let dim = !entry.installed;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), RAIL_ROW_H), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), selected, &entry.name)
    });
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let hover = ui.ctx().animate_bool(resp.id, resp.hovered() || resp.has_focus());
    let fill = if selected {
        lerp_color(SIDEBAR_FILL, ACCENT_DEEP, 0.40)
    } else {
        lerp_color(SIDEBAR_FILL, SURFACE_RAISED, hover)
    };
    ui.painter().rect_filled(rect, egui::CornerRadius::same(6), fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(6),
            Stroke::new(2.0, ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    if selected {
        let bar = egui::Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height()));
        ui.painter().rect_filled(bar, egui::CornerRadius::same(2), ACCENT);
    }
    let th = RAIL_ROW_H - 16.0;
    let tw = th / STEAM_HEADER_ASPECT;
    let thumb = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 9.0, rect.center().y - th / 2.0),
        Vec2::new(tw, th),
    );
    // The same path the store rows take: cheap App-ID CDN guesses, then the -resolved
    // header for the titles Steam moved to hashed asset paths — without it those games sat here with
    // an empty tile forever, however often they were looked at.
    let urls = steam_artwork_urls(entry.app_id);
    let resolved = headers.get(entry.app_id);
    let mut refs: Vec<&str> = urls.iter().map(String::as_str).collect();
    if let Some(url) = resolved.as_deref() {
        refs.push(url);
    }
    // Cover-fit so the thumbnail fills its rect with no letterbox bars.
    if paint_remote_image_cover_multi(ui, thumb, &refs, egui::CornerRadius::same(3)) {
        headers.request(entry.app_id);
    }
    let badge_reserve = if let Some((badge_text, badge_color)) = badge {
        let font = strong_font(9.0);
        let galley = ui
            .painter()
            .layout_no_wrap(badge_text.to_owned(), font, badge_color);
        let badge_w = galley.size().x + 12.0;
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - badge_w - 8.0, rect.center().y - 9.0),
            Vec2::new(badge_w, 18.0),
        );
        ui.painter().rect_filled(
            badge_rect,
            egui::CornerRadius::same(4),
            lerp_color(SIDEBAR_FILL, badge_color, 0.22),
        );
        ui.painter()
            .galley(badge_rect.center() - galley.size() * 0.5, galley, badge_color);
        badge_w + 14.0
    } else {
        8.0
    };
    let color = if dim && !selected { MUTED } else { TEXT };
    let text_clip = egui::Rect::from_min_max(
        egui::pos2(thumb.right() + 8.0, rect.top()),
        egui::pos2(
            (rect.right() - badge_reserve).max(thumb.right() + 24.0),
            rect.bottom(),
        ),
    );
    ui.painter().with_clip_rect(text_clip).text(
        egui::pos2(thumb.right() + 11.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        &entry.name,
        FontId::proportional(13.0),
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// The right-hand Library overview of the highlighted game: a full-width header banner, the title,
/// an Installed/Activated status line, and the Play / Set-.exe / Store-page controls.
pub(in crate::ui) fn library_overview(
    ui: &mut egui::Ui,
    entry: &LibraryEntry,
    body_h: f32,
    has_install_folder: bool,
    headers: &HeaderResolver,
) -> Option<LibraryAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(14)
        .inner_margin(0)
        .show(ui, |ui| {
            ui.set_min_height(body_h - 2.0);
            let width = ui.available_width();
            let hero_h = (width * STEAM_HEADER_ASPECT).min(body_h * 0.5);
            let (hero, _) = ui.allocate_exact_size(Vec2::new(width, hero_h), Sense::hover());
            // Prefer the wide `library_hero.jpg` (built for banners), then the header/capsules, and
            // cover-fit (fill + crop) so the art fills the banner edge to edge — no letterbox bars,
            // whatever the source image's aspect ratio.
            let urls = [
                format!(
                    "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/library_hero.jpg",
                    entry.app_id
                ),
                format!(
                    "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/header.jpg",
                    entry.app_id
                ),
            ];
            // …and, for the titles whose art Steam moved to a hashed asset path, the header the
            // store rows resolve through `appdetails`. Without it the banner stayed empty for them.
            let resolved = headers.get(entry.app_id);
            let mut refs: Vec<&str> = urls.iter().map(String::as_str).collect();
            if let Some(url) = resolved.as_deref() {
                refs.push(url);
            }
            let all_failed = paint_remote_image_cover_multi(
                ui,
                hero,
                &refs,
                egui::CornerRadius {
                    nw: 14,
                    ne: 14,
                    sw: 0,
                    se: 0,
                },
            );
            if all_failed {
                headers.request(entry.app_id);
            }
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(22, 18))
                .show(ui, |ui| {
                    ui.label(RichText::new(&entry.name).font(strong_font(22.0)).color(TEXT));
                    ui.add_space(8.0);
                    let amber = AMBER;
                    let (status, color) = match entry.source {
                        LibrarySource::SteamInstalled => ("Installed in Steam — ready to play", VERDIGRIS),
                        LibrarySource::DrydockInstalled if entry.launch_path.is_some() => (
                            branded!("Installed by {product} · launches from a linked .exe"),
                            ACCENT_SOFT,
                        ),
                        LibrarySource::DrydockInstalled => (
                            branded!("Installed by {product} · link a launcher to play"),
                            amber,
                        ),
                        LibrarySource::Available => ("Lua ready in Steam · not installed yet", amber),
                    };
                    ui.horizontal(|ui| {
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, color);
                        ui.add_space(5.0);
                        ui.label(RichText::new(status).size(12.5).color(color));
                    });
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(format!("App ID {}", entry.app_id))
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.add_space(20.0);
                    let bh = 42.0;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        let mut click = |a: LibraryAction| action = Some(a);
                        // One prominent action per row — playing, or whatever stands in its way —
                        // and every other action folded into the split button beside it.
                        match entry.source {
                            LibrarySource::Available => {
                                if ui
                                    .add(primary_button("INSTALL").min_size(Vec2::new(150.0, bh)))
                                    .on_hover_text("Ask Steam to install the game")
                                    .clicked()
                                {
                                    click(LibraryAction::InstallSteam(entry.app_id));
                                }
                            }
                            LibrarySource::DrydockInstalled if entry.launch_path.is_none() => {
                                if ui
                                    .add(primary_button("SET .EXE").min_size(Vec2::new(150.0, bh)))
                                    .on_hover_text("Link the game's .exe so PLAY can launch it")
                                    .clicked()
                                {
                                    click(LibraryAction::SetExe(entry.app_id));
                                }
                            }
                            LibrarySource::SteamInstalled | LibrarySource::DrydockInstalled => {
                                if ui
                                    .add(success_button("▶  PLAY").min_size(Vec2::new(150.0, bh)))
                                    .clicked()
                                {
                                    click(LibraryAction::Launch(entry.app_id));
                                }
                            }
                        }
                        let (main, entries) = library_menu(
                            entry.source,
                            entry.app_id,
                            entry.has_lua,
                            entry.has_fix,
                            entry.cracked,
                            STEAM_SERVICE_SUPPORTED,
                        );
                        let items: Vec<MenuItem> = entries
                            .iter()
                            .map(|(label, hover, _)| MenuItem { label, hover })
                            .collect();
                        if let Some(index) = split_button(
                            ui,
                            &format!("library_actions_{}", entry.app_id),
                            main.0,
                            main.1,
                            true,
                            &items,
                        ) {
                            click(match index.checked_sub(1) {
                                None => main.2,
                                Some(extra) => entries[extra].2,
                            });
                        }
                        if has_install_folder
                            && ui
                                .add(ghost_button("OPEN FOLDER").min_size(Vec2::new(0.0, bh)))
                                .on_hover_text("Open the game's install folder")
                                .clicked()
                        {
                            click(LibraryAction::OpenFolder(entry.app_id));
                        }
                    });
                });
        });
    action
}

/// Whether a crack has been deployed into `folder`.
///
/// Only that one folder is looked at, never the tree below it: this runs on a Play click, and
/// walking a multi-gigabyte install would stall the UI. The cracker deploys next to the exe, so the
/// shallow check is the accurate one anyway.
pub(in crate::ui) fn crack_deployed_in(folder: &Path) -> bool {
    folder.join("steam_settings").is_dir()
        || CRACK_ARTIFACT_NAMES
            .iter()
            .any(|artifact| folder.join(artifact).exists())
}
