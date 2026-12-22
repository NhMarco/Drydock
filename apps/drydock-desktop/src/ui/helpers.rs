use super::*;

/// The line under a source in the picker, its tone, and whether it can be picked at all.
pub(in crate::ui) fn source_note(row: &SourceRow, steam_build: Option<u64>) -> (String, NoteTone, bool) {
    if row.listed == Some(false) {
        return ("Not available for this game".to_owned(), NoteTone::Neutral, false);
    }
    if row.source == DepotSource::DepotBox {
        return (
            "Built on request — always the current build".to_owned(),
            NoteTone::Current,
            true,
        );
    }
    let Some(updated) = row.updated else {
        let note = if row.source == DepotSource::Hubcap && row.listed.is_none() {
            "Could not be checked"
        } else {
            "No date given"
        };
        return (note.to_owned(), NoteTone::Neutral, true);
    };
    let day = day_label(updated);
    let (note, tone) = if row.needs_update {
        (format!("Updated {day} — outdated"), NoteTone::Outdated)
    } else {
        match steam_build {
            Some(build) if updated >= build => (
                format!("Updated {day} — current (Steam build from {})", day_label(build)),
                NoteTone::Current,
            ),
            Some(build) => (
                format!(
                    "Updated {day} — older than Steam's build from {}",
                    day_label(build)
                ),
                NoteTone::Outdated,
            ),
            None => (format!("Updated {day}"), NoteTone::Neutral),
        }
    };
    (note, tone, true)
}

/// The line under "Automatic": the proxy's providers in the order it tries them.
pub(in crate::ui) fn automatic_note(rows: &[SourceRow]) -> String {
    let order: Vec<&str> = rows
        .iter()
        .filter(|row| row.source != DepotSource::Hubcap)
        .map(|row| row.source.label())
        .collect();
    if order.is_empty() {
        "The server picks, in its own order".to_owned()
    } else {
        format!("The first that has it: {}", order.join(" → "))
    }
}

/// Asks who has `app_id`: the proxy for its providers, Hubcap with the user's key, steamcmd for when
/// Steam's current build went live. Runs on the picker's own thread.
pub(in crate::ui) fn source_report(app_id: u32, hubcap_key: Option<String>) -> SourceReport {
    let mut rows = Vec::new();
    let mut problems = Vec::new();
    match ProxyClient::new().and_then(|client| client.sources(app_id)) {
        Ok(sources) => rows.extend(sources.into_iter().filter_map(|source| {
            let name = DepotSource::from_key(&source.name).filter(|name| *name != DepotSource::Hubcap)?;
            Some(SourceRow {
                source: name,
                listed: source.listed,
                updated: source.updated,
                needs_update: false,
            })
        })),
        Err(error) => problems.push(format!(
            "The server could not say which sources have this game: {error}"
        )),
    }
    if let Some(key) = hubcap_key {
        match HubcapClient::new(&key).and_then(|hubcap| hubcap.status(app_id)) {
            Ok(status) => rows.push(SourceRow {
                source: DepotSource::Hubcap,
                listed: Some(status.available),
                updated: status.updated,
                needs_update: status.needs_update,
            }),
            Err(error) => {
                rows.push(SourceRow {
                    source: DepotSource::Hubcap,
                    listed: None,
                    updated: None,
                    needs_update: false,
                });
                problems.push(format!("Hubcap Manifest: {error}"));
            }
        }
    }
    SourceReport {
        rows,
        steam_build: drydock_core::fetch_public_build_time(app_id).ok().flatten(),
        problems,
    }
}

/// The `.exe` files in an app's depots, relative with forward slashes — the game folder as it would
/// be installed, for a crack that has no installed folder to look in.
pub(in crate::ui) fn depot_exes(data: &DepotData) -> Vec<String> {
    let mut exes: Vec<String> = data
        .manifests
        .iter()
        .flat_map(|manifest| manifest.files.iter())
        .filter(|file| !file.is_directory() && file.path.to_ascii_lowercase().ends_with(".exe"))
        .map(|file| file.path.replace('\\', "/"))
        .collect();
    exes.sort();
    exes.dedup();
    exes
}

/// Why the crack goes next to this exe, for the confirmation dialog.
pub(in crate::ui) fn exe_reason_text(reason: &ExeReason) -> String {
    match reason {
        ExeReason::Picked => "You chose this exe.".to_owned(),
        ExeReason::SteamListed => "Steam starts this exe.".to_owned(),
        ExeReason::UnrealShipping { launcher } => {
            format!("Steam starts {launcher}, which only starts this one — the Unreal Engine game itself.")
        }
        ExeReason::OnlyExe => "The only game exe in this folder.".to_owned(),
    }
}

/// Formats an integer with thin thousands separators (e.g. 182140 -> "182,140").
/// Runs a depot download or verify to completion on a background thread, forwarding progress ticks
/// through `sender`. Returns a human summary on success or an error message.
/// Where a generated crack is written.
pub(in crate::ui) enum EmuOutput {
    /// Deploy the files into this game install folder (root).
    Deploy(PathBuf),
    /// Save the files as a ZIP (with the game's exe-subfolder path structure) at this path.
    Zip(PathBuf),
}

/// The architecture choice for the emulator cracker.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum EmuArch {
    /// Detect from Steam app-info (osarch / exe path), then the game exe's PE header for a deploy.
    Auto,
    X64,
    X86,
}

/// Guesses the architecture from a depot's file layout: a Windows exe/dll under a `win64`/`bin64`/
/// `x64` path means x64, `win32`/`x86` means x86. Used as an account-free fallback when Steam
/// app-info doesn't declare `osarch`.
pub(in crate::ui) fn arch_from_depot_paths(data: &DepotData) -> Option<PeArch> {
    for manifest in &data.manifests {
        for file in &manifest.files {
            let path = file.path.to_ascii_lowercase();
            if !path.ends_with(".exe") && !path.ends_with(".dll") {
                continue;
            }
            if path.contains("win64") || path.contains("bin64") || path.contains("x64") {
                return Some(PeArch::X64);
            }
            if path.contains("win32") || path.contains("bin32") || path.contains("x86") {
                return Some(PeArch::X86);
            }
        }
    }
    None
}

/// Builds a Cold Client Loader crack for `app_id`: resolves the account-free config (depots from the
/// manifest, DLCs + languages from the store, achievements from the proxy) and the architecture (from
/// `arch_choice`, else Steam app-info, else the game exe's PE header), ensures the emu toolchain is
/// cached, then deploys into the game folder or writes a ZIP. Returns a summary or an error message.
///
/// `picked` is the executable the user picked for the app (relative to the game folder), used when
/// Steam lists none.
#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn build_emu_crack(
    app_id: u32,
    output: &EmuOutput,
    arch_choice: EmuArch,
    loader_name: &str,
    include_reframework: bool,
    skeleton: Option<&Path>,
    cache_dir: &Path,
    exe: Option<&str>,
    picked: Option<&str>,
    data: Option<DepotData>,
) -> Result<String, String> {
    let proxy = ProxyClient::new().map_err(|error| error.to_string())?;
    let data = match data {
        Some(data) => data,
        None => DepotData::fetch(&proxy, app_id).map_err(|error| error.to_string())?,
    };
    // The game's exe gives the folder every file goes into (`Bin64\`) and the architecture. A deploy
    // gets the one the user confirmed; a ZIP reads it from the game's depot file list the same way
    // (`find_game_exe`, which sees through an Unreal Engine starter), else takes Steam's first.
    let exe = match exe {
        Some(exe) => Some(exe.to_owned()),
        None => {
            let listed = fetch_windows_executables(app_id).unwrap_or_default();
            find_game_exe(&depot_exes(&data), &listed, picked)
                .map(|game| game.relative)
                .or_else(|| listed.first().cloned())
        }
    };
    // Says in the result which exe the files were placed for.
    let exe_note = exe.as_deref().map_or_else(String::new, |exe| {
        format!(" Placed for {}.", exe.replace('/', "\\"))
    });
    let prefix = exe
        .as_deref()
        .and_then(|exe| {
            let normalized = exe.replace('\\', "/");
            Path::new(&normalized)
                .parent()
                .map(|parent| parent.to_string_lossy().replace('/', "\\"))
        })
        .unwrap_or_default();
    let mut depots: Vec<u32> = data.manifests.iter().map(|manifest| manifest.depot_id).collect();
    depots.sort_unstable();
    depots.dedup();

    // Architecture: an explicit choice wins; for Auto the real game exe on disk is the ground truth
    // (the loader proxy DLL is loaded by that exe, so it must match its bitness) — Steam app-info can
    // be misreported. So a deploy reads the launched exe's PE header first, falling back to Steam
    // app-info and then the depot manifest's file paths when the exe can't be read (e.g. a ZIP build).
    let arch = match arch_choice {
        EmuArch::X64 => PeArch::X64,
        EmuArch::X86 => PeArch::X86,
        EmuArch::Auto => {
            let from_exe = || {
                let EmuOutput::Deploy(folder) = output else {
                    return None;
                };
                let path = drydock_core::join_within(folder, exe.as_deref()?);
                detect_pe_arch(&std::fs::read(path).ok()?)
            };
            let from_steam = || {
                fetch_windows_arch(app_id)
                    .ok()
                    .flatten()
                    .map(|is64| if is64 { PeArch::X64 } else { PeArch::X86 })
            };
            let from_manifest = || arch_from_depot_paths(&data);
            from_exe().or_else(from_steam).or_else(from_manifest).ok_or_else(|| {
                "Could not auto-detect the architecture. Pick x64 or x86 in the Arch selector and try again."
                    .to_owned()
            })?
        }
    };

    // DLCs + supported languages from Steam's public store listing (no account).
    let (dlcs, languages) = SteamStoreClient::new(cache_dir)
        .and_then(|client| client.details(app_id))
        .map(|details| (details.dlc, details.languages))
        .unwrap_or_default();
    let achievements_json = proxy.app_schema(app_id).unwrap_or_else(|_| "[]".to_owned());
    let achievements_count = achievements_json.matches("\"name\"").count();

    let skeleton_bytes = match skeleton {
        Some(path) => Some(std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?),
        None => None,
    };

    // Files use the game's exe sub-folder as prefix, so a deploy lands next to the exe and a ZIP
    // extracts correctly at the game root.
    let input = EmuTemplateInput {
        app_id,
        depots: depots.clone(),
        dlcs: dlcs.clone(),
        languages,
        exe_dir: prefix.clone(),
        achievements_json,
    };
    let mut files = input
        .build_files(skeleton_bytes.as_deref())
        .map_err(|error| error.to_string())?;
    let config_count = files.len();

    // The emu DLLs for this architecture, at the same prefix as the config files. `ensure_toolchain`
    // re-downloads automatically if a cached DLL went missing (e.g. deleted by antivirus).
    let toolchain = ensure_toolchain(cache_dir, false).map_err(|error| error.to_string())?;
    let prefix_bs = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}\\")
    };
    for dll in toolchain_dlls(&toolchain, arch, loader_name) {
        let bytes = std::fs::read(&dll.source).map_err(|_| {
            format!(
                "Emu file {} is missing — your antivirus likely removed it. Add a Windows Security \
                 exclusion for the {product} cache and game folders, then click RE-DOWNLOAD EMU FILES.",
                dll.deploy_name,
                product = BRAND.name
            )
        })?;
        files.push((format!("{prefix_bs}{}", dll.deploy_name), bytes));
    }
    let dll_count = files.len() - config_count;

    // Static extras that complete the template like the reference tokenfiles: the gbe_fork overlay
    // sound, the SteamStub loader for this bitness in load_dlls, and (opt-in) the REFramework
    // nightly. `ss` is the
    // template's `steam_settings\` folder (already carries the exe-subfolder prefix).
    let ss = input.steam_settings_dir();
    if let Some(sound) = overlay_sound_bytes(cache_dir) {
        files.push((format!("{ss}sounds\\overlay_achievement_notification.wav"), sound));
    }
    for (rel, bytes) in load_dll_files(cache_dir, arch) {
        files.push((format!("{ss}{rel}"), bytes));
    }
    if include_reframework {
        let dll = fetch_reframework_dll(cache_dir, false).map_err(|error| error.to_string())?;
        files.push((format!("{prefix_bs}dinput8.dll"), dll));
    }

    // The interface versions the game's own steam_api uses (`drydock_core::steam_interfaces`). Only an installed game has that DLL; a ZIP is built
    // without one, and says so.
    let interfaces_note = match output {
        EmuOutput::Deploy(folder) => {
            let exe_dir = drydock_core::join_within(folder, &prefix);
            match drydock_core::steam_interfaces::original_steam_api(folder, &exe_dir, arch) {
                Some((_, original)) => match drydock_core::steam_interfaces::steam_interfaces(&original) {
                    Some(text) => {
                        let count = text.lines().count();
                        files.push((format!("{ss}steam_interfaces.txt"), text.into_bytes()));
                        format!(" steam_interfaces.txt lists {count} interface(s).")
                    }
                    None => " The game's steam_api names no interfaces, so there is no steam_interfaces.txt."
                        .to_owned(),
                },
                None => " No original steam_api was found in the game folder, so there is no \
                         steam_interfaces.txt — newer games do not need one."
                    .to_owned(),
            }
        }
        EmuOutput::Zip(_) => " steam_interfaces.txt needs the installed game's steam_api, so the ZIP \
                             has none — deploy into the game folder to get one."
            .to_owned(),
    };

    // Achievement icon images, mirrored locally so the overlay shows them offline (best-effort).
    let images = fetch_achievement_images(&achievement_image_urls(&input.achievements_json));
    let image_count = images.len();
    for (name, bytes) in images {
        files.push((format!("{ss}image\\{name}"), bytes));
    }
    let extras_note = {
        let mut parts = Vec::new();
        if image_count > 0 {
            parts.push(format!("{image_count} achievement image(s)"));
        }
        if include_reframework {
            parts.push("REFramework".to_owned());
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(" + {}", parts.join(" + "))
        }
    };

    match output {
        EmuOutput::Deploy(folder) => {
            // The game keeps its own steam_api: where an earlier crack swapped in gbe_fork's, the
            // original goes back first (`restore_original_steam_api`).
            use drydock_core::steam_interfaces::{SteamApiRestore, restore_original_steam_api};
            let exe_dir = drydock_core::join_within(folder, &prefix);
            let steam_api_note = match restore_original_steam_api(folder, &exe_dir, arch)
                .map_err(|error| format!("steam_api: {error}"))?
            {
                SteamApiRestore::Untouched => "",
                SteamApiRestore::Restored => {
                    " The game's own steam_api, replaced by an earlier crack, is back."
                }
                SteamApiRestore::Removed => {
                    " An earlier crack's steam_api next to the exe is gone, so the game's own is used again."
                }
                SteamApiRestore::OriginalMissing => {
                    " ⚠ The steam_api next to the exe is an earlier crack's and the game's own is missing — \
                     verify the game files to get it back."
                }
            };
            let mut backed_up = 0usize;
            for (relative, contents) in &files {
                // Skeleton-ZIP entries reach us as author-controlled relative paths, so every
                // segment goes through the shared safety filter — `..` and a bare `C:` alike would
                // otherwise write outside the game folder.
                let target = drydock_core::join_within(folder, relative);
                if target == *folder {
                    continue; // every segment was rejected — nothing sane to write
                }
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("{}: {error}", parent.display()))?;
                }
                // Never destroy a game file: whatever the crack would overwrite is moved to
                // `<name>.bak` first, so the install can be put back by hand.
                if back_up_before_overwrite(&target)
                    .map_err(|error| format!("{}: {error}", target.display()))?
                {
                    backed_up += 1;
                }
                std::fs::write(&target, contents)
                    .map_err(|error| format!("{}: {error}", target.display()))?;
            }
            let folder_name = folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.display().to_string());
            let backup_note = if backed_up == 0 {
                String::new()
            } else {
                format!(" {backed_up} original file(s) kept as .bak.")
            };
            Ok(format!(
                "Cracked App {app_id} ({}) into {folder_name} — {config_count} configs + \
                 {dll_count} DLLs{extras_note}, {achievements_count} achievement(s).{exe_note}{backup_note}\
                 {interfaces_note}{steam_api_note}",
                arch.folder(),
            ))
        }
        EmuOutput::Zip(zip_path) => {
            let bytes = drydock_core::zip_files(&files).map_err(|error| error.to_string())?;
            std::fs::write(zip_path, &bytes).map_err(|error| format!("{}: {error}", zip_path.display()))?;
            Ok(format!(
                "Crack ZIP for App {app_id} ({}) saved to {} — {config_count} config files + \
                 {dll_count} DLLs{extras_note}. {} depot(s), {} DLC(s), {achievements_count} achievement(s).\
                 {exe_note}{interfaces_note}",
                arch.folder(),
                zip_path.display(),
                depots.len(),
                dlcs.len()
            ))
        }
    }
}

/// Finds the game in `chosen` by its launch executables — Steam's list, or the one the user picked
/// for the app when Steam lists none — and returns its folder with the executables that locate it.
///
/// When Steam lists none and no picked one is in `chosen`, the user is asked to pick the `.exe`
/// ([`StepError::NeedsExecutable`]); a folder that does not match Steam's list stays an error.
pub(in crate::ui) fn locate_game(
    app_id: u32,
    chosen: &Path,
    picked: Option<&str>,
) -> Result<(PathBuf, Vec<String>), StepError> {
    let listed = fetch_windows_executables(app_id).map_err(|error| error.to_string())?;
    let steam_lists_some = !listed.is_empty();
    let executables = launch_executables(listed, picked);
    match resolve_game_root(chosen, &executables) {
        Some(root) => Ok((root, executables)),
        None if steam_lists_some => Err(StepError::Failed(
            "These files don't look like the selected game. Pick the correct game folder.".to_owned(),
        )),
        None => Err(StepError::NeedsExecutable {
            app_id,
            folder: chosen.to_path_buf(),
        }),
    }
}

/// The blocking Ubisoft prepare sequence (runs on a background thread): resolve the game exe via
/// Steam, download + install the magicfiles beside it, launch it once, capture the generated
/// token_req.txt, and mint the machine/App-bound activation code.
pub(in crate::ui) fn prepare_ubisoft(
    app_id: u32,
    chosen: &Path,
    picked: Option<&str>,
    settings_directory: &Path,
    wine: &str,
) -> Result<UbisoftPrepared, StepError> {
    if !chosen.is_dir() {
        return Err("Select the game's folder first.".to_owned().into());
    }
    let (root, executables) = locate_game(app_id, chosen, picked)?;
    // The first listed executable that is actually there: the folder may have matched a later one.
    let exe = executables
        .iter()
        .map(|relative| root.join(relative))
        .find(|path| path.is_file())
        .ok_or_else(|| "The game executable could not be found in the folder.".to_owned())?;
    let exe_dir = exe
        .parent()
        .ok_or_else(|| "Could not resolve the game executable's folder.".to_owned())?
        .to_path_buf();

    let command = drydock_core::game_launch::game_command(
        &exe,
        app_id,
        wine,
        &settings_directory.join("wine-prefixes"),
    )
    .map_err(|error| error.to_string())?;
    let magic = ProxyClient::new()
        .and_then(|client| client.magicfiles(app_id))
        .map_err(|error| error.to_string())?;
    install_magicfiles(&magic, &exe_dir).map_err(|error| error.to_string())?;
    clear_previous_token_files(&exe_dir);
    let token_request = drydock_core::ubisoft::run_and_capture_token_request_with_command(
        &exe,
        command,
        Duration::from_secs(180),
    )
    .map_err(|error| error.to_string())?;
    let activation_code = ActivationRequestService::new(settings_directory)
        .and_then(|service| service.generate_ubisoft_delivery_code(app_id, &token_request))
        .map_err(|error| error.to_string())?;
    Ok(UbisoftPrepared {
        root,
        activation_code,
        exe_dir,
    })
}

/// One segment of the Activation page's STEAM/UBISOFT/EA switcher. Returns true when clicked.
pub(in crate::ui) fn activation_segment(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(108.0, 34.0), Sense::click());
    let hover = ui.ctx().animate_bool(response.id, response.hovered());
    let fill = if active {
        ACCENT_DEEP
    } else {
        lerp_color(SURFACE, SURFACE_RAISED, hover)
    };
    let stroke = if active {
        Stroke::NONE
    } else {
        Stroke::new(1.0, lerp_color(BORDER, ACCENT, hover))
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(10),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.5),
        TEXT,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// The EA provider body — a placeholder until EA activation ships.
pub(in crate::ui) fn activation_ea_body(ui: &mut egui::Ui) {
    panel(ui, |ui| {
        section_label(ui, "EA ACTIVATION");
        ui.add_space(8.0);
        ui.label(
            RichText::new("EA activation is coming soon.")
                .size(13.0)
                .strong()
                .color(TEXT),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("This provider isn't available yet — use STEAM or UBISOFT for now.")
                .size(10.5)
                .color(MUTED),
        );
    });
}

/// Which sidebar Steam Service button the user clicked this frame.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::ui) enum SteamServiceCardAction {
    None,
    Install,
    Uninstall,
    Reinstall,
    Restart,
}

/// A compact bottom-left status card: a coloured accent dot with a title and optional detail.
pub(in crate::ui) struct Notification {
    pub(in crate::ui) accent: Color32,
    pub(in crate::ui) title: String,
    pub(in crate::ui) detail: String,
}

impl Notification {
    pub(in crate::ui) fn error(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            accent: DANGER,
            title: title.into(),
            detail: detail.into(),
        }
    }

    pub(in crate::ui) fn warn(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            accent: AMBER,
            title: title.into(),
            detail: detail.into(),
        }
    }

    pub(in crate::ui) fn ok(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            accent: ACCENT_SOFT,
            title: title.into(),
            detail: detail.into(),
        }
    }

    pub(in crate::ui) fn info(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            accent: ACCENT,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

/// The Steam Service card where the service cannot run (see [`STEAM_SERVICE_SUPPORTED`]): says why
/// there is nothing to install, and what to do instead.
pub(in crate::ui) fn steam_service_unsupported_card(ui: &mut egui::Ui) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(14)
        .show(ui, |ui| {
            section_label(ui, "STEAM SERVICE");
            ui.add_space(6.0);
            status_pill(ui, "WINDOWS ONLY", MUTED);
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(branded!(
                        "Steam on Linux never loads the Steam Service, so games can't be added to Steam \
                         here. Download them in {product} instead."
                    ))
                    .size(10.0)
                    .color(MUTED),
                )
                .wrap(),
            );
        });
}

pub(in crate::ui) fn steam_service_card(
    ui: &mut egui::Ui,
    steam: &SteamDiscovery,
    status: Option<&SteamServiceStatus>,
    service_busy: bool,
    restart_enabled: bool,
) -> SteamServiceCardAction {
    let mut action = SteamServiceCardAction::None;
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(14)
        .show(ui, |ui| {
            section_label(ui, "STEAM SERVICE");
            let Some(root) = &steam.root else {
                ui.label(RichText::new("STEAM NOT FOUND").size(15.0).strong().color(DANGER));
                ui.label(
                    RichText::new("Set the Steam folder in Settings.")
                        .size(8.5)
                        .color(MUTED),
                );
                return;
            };

            let (state_label, color, message, installed) = match status {
                Some(status) => {
                    let (label, color) = match status.state {
                        SteamServiceState::Current => ("CURRENT", ACCENT_SOFT),
                        SteamServiceState::UpdateAvailable => ("UPDATE AVAILABLE", ACCENT),
                        SteamServiceState::NotInstalled => ("NOT INSTALLED", MUTED),
                        SteamServiceState::Error => ("ATTENTION", DANGER),
                    };
                    let installed = status.state != SteamServiceState::NotInstalled;
                    (label, color, status.message.clone(), installed)
                }
                None if service_busy => ("CHECKING…", MUTED, String::new(), false),
                None => ("UNKNOWN", MUTED, String::new(), false),
            };
            ui.add_space(6.0);
            status_pill(ui, state_label, color);
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(RichText::new(root.display().to_string()).size(8.5).color(MUTED)).truncate(),
            );
            if !message.is_empty() {
                ui.add(egui::Label::new(RichText::new(message).size(9.0).color(MUTED)).wrap());
            }
            ui.add_space(10.0);

            let full = ui.available_width();
            let is_current = matches!(
                status.map(|status| status.state),
                Some(SteamServiceState::Current)
            );
            // The primary button carries the state action (Install/Update/Repair). When the
            // service is already current there is nothing to install, so it is hidden and the
            // Reinstall/Uninstall pair below takes over.
            if !is_current {
                let primary_label = status
                    .map_or("INSTALL", SteamServiceStatus::action_text)
                    .to_uppercase();
                if ui
                    .add_enabled(
                        !service_busy,
                        primary_button(&primary_label).min_size(Vec2::new(full, 34.0)),
                    )
                    .clicked()
                {
                    action = SteamServiceCardAction::Install;
                }
                if installed {
                    ui.add_space(6.0);
                }
            }
            // Reinstall and uninstall only make sense once the service is installed. They are
            // stacked full-width so their labels never overflow the narrow sidebar card.
            if installed {
                if ui
                    .add_enabled(
                        !service_busy,
                        ghost_button("REINSTALL").min_size(Vec2::new(full, 30.0)),
                    )
                    .on_hover_text("Download and reinstall the Steam Service files")
                    .clicked()
                {
                    action = SteamServiceCardAction::Reinstall;
                }
                ui.add_space(6.0);
                if ui
                    .add_enabled(
                        !service_busy,
                        ghost_button("UNINSTALL").min_size(Vec2::new(full, 30.0)),
                    )
                    .on_hover_text("Remove the Steam Service files and restart Steam")
                    .clicked()
                {
                    action = SteamServiceCardAction::Uninstall;
                }
            }
            ui.add_space(6.0);
            if ui
                .add_enabled(
                    restart_enabled && !service_busy,
                    ghost_button("RESTART STEAM").min_size(Vec2::new(full, 30.0)),
                )
                .on_hover_text("Stop and restart the Steam client")
                .clicked()
            {
                action = SteamServiceCardAction::Restart;
            }
        });
    action
}

/// A segmented-control tab for switching How It Works walkthroughs.
pub(in crate::ui) fn guide_tab(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let font = FontId::proportional(11.0);
    let width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), TEXT)
        .size()
        .x;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width + 40.0, 34.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let fill = if active {
        ACCENT_DEEP
    } else {
        lerp_color(Color32::TRANSPARENT, SURFACE_RAISED, hover)
    };
    let text_color = if active {
        TEXT
    } else {
        lerp_color(MUTED, TEXT, hover)
    };
    ui.painter().rect_filled(rect, 8, fill);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, 8, Stroke::new(1.5, ACCENT_SOFT), egui::StrokeKind::Inside);
    }
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, text_color);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// One stage of the How It Works guide: a gradient index badge with a title and subtitle, then
/// its numbered steps laid out as a connected vertical timeline. `step_number` continues across
/// stages so the steps read 1..N over the whole flow.
pub(in crate::ui) fn guide_stage(
    ui: &mut egui::Ui,
    index: usize,
    title: &str,
    subtitle: &str,
    steps: &[(&str, &str)],
    step_number: &mut usize,
) {
    panel(ui, |ui| {
        // Header: a rounded gradient badge carrying the stage index, then the stage title.
        ui.horizontal(|ui| {
            let (badge, _) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(badge, 12, ACCENT_DEEP);
            // A soft top highlight fakes a vertical gradient on the badge.
            painter.rect_filled(
                egui::Rect::from_min_size(badge.min, Vec2::new(42.0, 21.0)),
                egui::CornerRadius {
                    nw: 12,
                    ne: 12,
                    sw: 0,
                    se: 0,
                },
                text_alpha(24),
            );
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                format!("{index:02}"),
                FontId::proportional(17.0),
                TEXT,
            );
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(with_product(title)).size(16.0).strong().color(TEXT));
                ui.label(RichText::new(with_product(subtitle)).size(10.5).color(ACCENT));
            });
        });
        ui.add_space(16.0);

        // Steps as a timeline: the connecting rail is drawn behind the numbered nodes so it reads
        // as one continuous flow. Node centres are collected during layout, then painted after.
        let rail_width = 34.0;
        let node_radius = 11.0;
        let mut nodes: Vec<f32> = Vec::new();
        let mut rail_x = 0.0_f32;
        ui.vertical(|ui| {
            for (offset, (step_title, detail)) in steps.iter().enumerate() {
                if offset > 0 {
                    ui.add_space(16.0);
                }
                ui.horizontal_top(|ui| {
                    rail_x = ui.cursor().min.x + rail_width / 2.0;
                    ui.add_space(rail_width);
                    let content = ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(with_product(step_title))
                                    .size(12.5)
                                    .strong()
                                    .color(TEXT),
                            )
                            .wrap(),
                        );
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(RichText::new(with_product(detail)).size(10.5).color(MUTED))
                                .wrap(),
                        );
                    });
                    nodes.push(content.response.rect.top() + 9.0);
                });
            }
        });

        if let (Some(&first), Some(&last)) = (nodes.first(), nodes.last())
            && nodes.len() > 1
        {
            ui.painter().line_segment(
                [egui::pos2(rail_x, first), egui::pos2(rail_x, last)],
                Stroke::new(2.0, lerp_color(BORDER, ACCENT_DEEP, 0.5)),
            );
        }
        for &y in &nodes {
            let center = egui::pos2(rail_x, y);
            ui.painter()
                .circle_filled(center, node_radius, lerp_color(SURFACE, ACCENT_DEEP, 0.32));
            ui.painter().circle_stroke(
                center,
                node_radius,
                Stroke::new(1.0, lerp_color(BORDER, ACCENT, 0.6)),
            );
            ui.painter().text(
                center,
                egui::Align2::CENTER_CENTER,
                step_number.to_string(),
                FontId::proportional(10.5),
                TEXT,
            );
            *step_number += 1;
        }
    });
}

/// A stacked label/value field for the narrow details column.
pub(in crate::ui) fn detail_field(ui: &mut egui::Ui, label: &str, value: String) {
    ui.label(RichText::new(label).size(8.5).strong().color(ACCENT));
    ui.add(egui::Label::new(RichText::new(value).size(11.0).color(TEXT)).wrap());
    ui.add_space(10.0);
}

pub(in crate::ui) fn response_code_fields(ui: &mut egui::Ui, characters: &mut [String; 8]) {
    let pasted = ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::Paste(value) => Some(value.clone()),
            _ => None,
        })
    });
    let focused = (0..characters.len()).find(|index| {
        ui.memory(|memory| memory.has_focus(egui::Id::new(("response_code_character", *index))))
    });
    if let (Some(value), Some(index)) = (pasted, focused) {
        let focus = distribute_response_code(characters, index, &value);
        ui.memory_mut(|memory| {
            memory.request_focus(egui::Id::new(("response_code_character", focus)));
        });
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for index in 0..characters.len() {
            let id = egui::Id::new(("response_code_character", index));
            let was_empty = characters[index].is_empty();
            let response = ui.add_sized(
                [42.0, 48.0],
                egui::TextEdit::singleline(&mut characters[index])
                    .id(id)
                    .char_limit(1)
                    .font(egui::TextStyle::Heading)
                    .horizontal_align(egui::Align::Center),
            );
            if response.changed() {
                characters[index] = normalize_response_fragment(&characters[index])
                    .chars()
                    .next()
                    .map_or_else(String::new, |character| character.to_string());
                if !characters[index].is_empty() && index + 1 < characters.len() {
                    ui.memory_mut(|memory| {
                        memory.request_focus(egui::Id::new(("response_code_character", index + 1)));
                    });
                }
            }
            if response.has_focus() {
                let move_left = ui.input(|input| input.key_pressed(egui::Key::ArrowLeft));
                let move_right = ui.input(|input| input.key_pressed(egui::Key::ArrowRight));
                let back_to_previous = was_empty && ui.input(|input| input.key_pressed(egui::Key::Backspace));
                if (move_left || back_to_previous) && index > 0 {
                    if back_to_previous {
                        characters[index - 1].clear();
                    }
                    ui.memory_mut(|memory| {
                        memory.request_focus(egui::Id::new(("response_code_character", index - 1)));
                    });
                } else if move_right && index + 1 < characters.len() {
                    ui.memory_mut(|memory| {
                        memory.request_focus(egui::Id::new(("response_code_character", index + 1)));
                    });
                }
            }
        }
    });
}

pub(in crate::ui) fn is_short_activation_code(value: &str) -> bool {
    value.len() == 8 && value.chars().all(|character| character.is_ascii_alphanumeric())
}

pub(in crate::ui) fn normalize_response_fragment(value: &str) -> String {
    value
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|character| character.to_ascii_uppercase())
        .collect()
}

pub(in crate::ui) fn distribute_response_code(
    characters: &mut [String; 8],
    start: usize,
    value: &str,
) -> usize {
    let normalized = normalize_response_fragment(value);
    let mut next = start.min(characters.len() - 1);
    for (offset, character) in normalized.chars().enumerate() {
        let index = start + offset;
        if index >= characters.len() {
            break;
        }
        characters[index] = character.to_string();
        next = (index + 1).min(characters.len() - 1);
    }
    next
}

/// Loads the active-Denuvo App IDs: a fresh cache when available, otherwise a live curator fetch
/// (persisted for next time), falling back to any stale cache if the network is unavailable.
pub(in crate::ui) fn fetch_denuvo_appids(cache_path: &Path, force: bool) -> Result<Vec<u32>, String> {
    const DENUVO_CACHE_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
    if !force && let Some(appids) = load_cached_denuvo_appids(cache_path, DENUVO_CACHE_LIFETIME) {
        return Ok(appids);
    }
    match DenuvoWatchClient::new().and_then(|client| client.fetch_active_appids()) {
        Ok(appids) => {
            let _ = save_denuvo_appids(cache_path, &appids);
            Ok(appids)
        }
        Err(error) => read_denuvo_appids(cache_path).ok_or_else(|| error.to_string()),
    }
}

pub(in crate::ui) fn path_if_present(value: &str) -> Option<&Path> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| Path::new(trimmed))
}

pub(in crate::ui) fn catalog_refresh_marker_value() -> String {
    format!("{APP_VERSION}:catalog-v2")
}

pub(in crate::ui) fn can_start_featured(in_flight: bool, has_feed: bool, has_error: bool) -> bool {
    !in_flight && !has_feed && !has_error
}

pub(in crate::ui) fn upcoming_queue_skip(is_verify: bool) -> usize {
    usize::from(!is_verify)
}

pub(in crate::ui) fn refresh_marker_is_current(path: &Path, expected: &str, maximum_age: Duration) -> bool {
    fs::read_to_string(path).is_ok_and(|value| value == expected)
        && fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age <= maximum_age)
}

/// Fetches the app's depot package and copies its manifests into `<steam>/depotcache`.
///
/// Runs after the unlock Lua is in place, on the same background thread. Deliberately **best
/// effort**: the Lua alone is what unlocks the app, so a depot package that is slow, unavailable or
/// still being built upstream must not undo an otherwise successful add. The outcome is folded into
/// the status note instead.
///
/// Note that this is the slow half of the operation — the upstream packages a depot on demand, which
/// takes seconds for a small title and minutes for a large one.
/// Also writes the payload to Drydock's own store, so a later install can restore it without the
/// network — see [`drydock_core::app_payloads`]. Steam deletes an app's manifests when it is
/// uninstalled, so this local copy is the only one that survives. Returns the number of manifests
/// installed and the [`payload_backup_note`] for the status line.
pub(in crate::ui) fn copy_depot_manifests_to_cache(
    proxy: &ProxyClient,
    steam_root: &Path,
    store: &AppPayloadStore,
    app_id: u32,
    lua: Option<(&str, &[u8])>,
) -> Result<(usize, String), String> {
    let data = DepotData::fetch(proxy, app_id).map_err(|error| error.to_string())?;
    let installed =
        install_depot_manifests(steam_root, &data.raw_manifests).map_err(|error| error.to_string())?;
    // Without a Lua of its own the stored one is kept: saving replaces the app's whole stored copy.
    let stored_lua = if lua.is_none() {
        store.stored_lua(app_id)
    } else {
        None
    };
    let lua = lua.or(stored_lua
        .as_ref()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice())));
    // Keeping our own copy is the point of the exercise, but failing to would not undo a successful
    // add — the next install just falls back to fetching.
    Ok((
        installed,
        payload_backup_note(store, app_id, lua, &data.raw_manifests),
    ))
}

/// Keeps Drydock's own copy of an app's payload. Steam already has the files, so a failure is not an
/// error of the add: it comes back as a sentence to append to the status note (empty on success).
pub(in crate::ui) fn payload_backup_note(
    store: &AppPayloadStore,
    app_id: u32,
    lua: Option<(&str, &[u8])>,
    manifests: &std::collections::BTreeMap<String, Vec<u8>>,
) -> String {
    match store.save(app_id, lua, manifests) {
        Ok(()) => String::new(),
        Err(error) => format!(
            " {product} could not keep its own copy ({error}), so reinstalling it will need the network.",
            product = BRAND.name
        ),
    }
}

/// Puts a stored payload back where Steam expects it, before asking Steam to install.
///
/// Steam clears an app's manifests out of `depotcache` on uninstall, and re-adds nothing on
/// install — so without this a reinstall would have to pull the depot package again. Returns
/// `(lua restored, manifests restored)`.
pub(in crate::ui) fn restore_payload_into_steam(
    store: &AppPayloadStore,
    steam_root: &Path,
    app_id: u32,
) -> Result<(bool, usize), String> {
    let payload = store.load(app_id);
    if payload.is_empty() {
        return Ok((false, 0));
    }
    let mut lua_restored = false;
    if let Some((name, bytes)) = &payload.lua {
        let mut files = std::collections::BTreeMap::new();
        files.insert(name.clone(), bytes.clone());
        add_app_files(steam_root, &files).map_err(|error| error.to_string())?;
        lua_restored = true;
    }
    let manifests =
        install_depot_manifests(steam_root, &payload.manifests).map_err(|error| error.to_string())?;
    Ok((lua_restored, manifests))
}

/// Renders the note shown after an add/update, folding in how the depot-manifest copy went.
pub(in crate::ui) fn added_note(name: &str, manifests: &Result<usize, String>) -> String {
    match manifests {
        Ok(0) => format!("\"{name}\" added to Steam. No depot manifests were packaged for it."),
        Ok(count) => format!("\"{name}\" added to Steam, with {count} depot manifest(s) cached."),
        // Worth spelling out: without the package the unlock came from the Lua API, whose
        // `setManifestid` lines are commented out — Steam is then free to install any build.
        Err(reason) => format!(
            "\"{name}\" added to Steam, but its depot package was unavailable ({reason}), so no \
             manifests were cached and the unlock is not pinned to a build. Press Update later."
        ),
    }
}
