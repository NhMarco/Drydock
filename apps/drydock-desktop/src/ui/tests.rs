use super::*;

#[test]
fn response_code_paste_is_normalized_and_distributed() {
    let mut characters = std::array::from_fn(|_| String::new());
    let focus = distribute_response_code(&mut characters, 0, " ab-12 cd34 ");
    assert_eq!(characters.concat(), "AB12CD34");
    assert_eq!(focus, 7);
}

#[test]
fn response_code_paste_respects_start_and_length() {
    let mut characters = std::array::from_fn(|_| String::new());
    let focus = distribute_response_code(&mut characters, 6, "xyTooLong");
    assert_eq!(characters[6], "X");
    assert_eq!(characters[7], "Y");
    assert_eq!(focus, 7);
}

#[test]
fn add_to_steam_main_action_switches_wording_once_added() {
    assert_eq!(add_to_steam_main(false).0, "ADD LATEST VERSION TO STEAM");
    assert_eq!(add_to_steam_main(true).0, "UPDATE VERSION IN STEAM");
}

#[test]
fn add_to_steam_dropdown_only_offers_what_applies() {
    let labels = |is_added, has_denuvo| {
        add_to_steam_extras(is_added, has_denuvo)
            .into_iter()
            .map(|(label, _, _)| label)
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(false, false), ["ADD YOUR OWN LUA / MANIFESTS"]);
    assert_eq!(
        labels(false, true),
        ["ADD CRACKED VERSION TO STEAM", "ADD YOUR OWN LUA / MANIFESTS"]
    );
    assert_eq!(
        labels(true, false),
        ["ADD YOUR OWN LUA / MANIFESTS", "REMOVE VERSION FROM STEAM"]
    );
    assert_eq!(
        labels(true, true),
        [
            "ADD CRACKED VERSION TO STEAM",
            "ADD YOUR OWN LUA / MANIFESTS",
            "REMOVE VERSION FROM STEAM"
        ]
    );
}

#[test]
fn add_to_steam_dropdown_indices_map_onto_their_actions() {
    // `split_button` returns 0 for the main action and 1.. for the entries in order, so the
    // offset the caller applies has to line up with this list.
    let extras = add_to_steam_extras(true, true);
    assert_eq!(extras[0].2, DetailsAction::AddCracked);
    assert_eq!(extras[1].2, DetailsAction::AddOwn);
    assert_eq!(extras[2].2, DetailsAction::RemoveFromSteam);
}

#[test]
fn an_existing_steam_install_outranks_the_configured_games_folder() {
    // Otherwise an update would start a second copy of the game somewhere else.
    let existing = PathBuf::from("D:/Steam/steamapps/common/Game");
    let root = crate::downloads::depot_install_root(
        480,
        Some(existing.clone()),
        Some(PathBuf::from("E:/Drydock Games")),
        Some(PathBuf::from("D:/Steam")),
    );
    assert_eq!(root.expect("an installed game resolves offline"), existing);
}

#[test]
fn a_folder_counts_as_cracked_by_its_artifacts_alone() {
    let directory = tempfile::tempdir().expect("tempdir");
    let folder = directory.path();
    assert!(!crack_deployed_in(folder));

    fs::write(folder.join("readme.txt"), b"nothing to see").expect("write");
    assert!(!crack_deployed_in(folder), "an unrelated file is not a crack");

    fs::write(folder.join("coldloader.dll"), b"stub").expect("write");
    assert!(crack_deployed_in(folder));
}

#[test]
fn steam_settings_alone_marks_a_folder_as_cracked() {
    let directory = tempfile::tempdir().expect("tempdir");
    let folder = directory.path();
    fs::create_dir(folder.join("steam_settings")).expect("mkdir");
    assert!(crack_deployed_in(folder));
}

#[test]
fn a_menu_entry_never_swells_to_fill_the_popup() {
    // Regression: `PillButton` grows to the available size in a justified layout, and a popup's
    // available height is the whole screen — which turned every dropdown entry into a
    // screen-tall block. Entries must stay button-sized.
    let mut heights = Vec::new();
    // The production buttons use an embedded named family; egui's test helper installs empty
    // fonts, so use the app's font setup before measuring this existing layout regression.
    let context = egui::Context::default();
    install_fonts(&context);
    let output = context.run_ui(Default::default(), |ui| {
        ui.allocate_ui_with_layout(Vec2::new(260.0, 600.0), Layout::top_down(Align::Min), |ui| {
            let response = ui.add(ghost_button("REMOVE VERSION FROM STEAM").min_size(Vec2::new(240.0, 34.0)));
            heights.push(response.rect.height());
        });
    });
    output.drop_without_applying_deltas();
    for height in heights {
        assert!(height < 60.0, "a dropdown entry grew to {height} px tall");
    }
}

#[test]
fn a_single_repacker_is_not_named_in_its_label() {
    let one = repack_entries(&["FitGirl".to_owned()]);
    assert_eq!(one[0].0, "DOWNLOAD REPACK");
    assert_eq!(one[0].2, DetailsAction::Download(0));

    let two = repack_entries(&["FitGirl".to_owned(), "DODI".to_owned()]);
    assert_eq!(two[0].0, "DOWNLOAD REPACK (FitGirl)");
    assert_eq!(two[1].0, "DOWNLOAD REPACK (DODI)");
    assert_eq!(
        two[1].2,
        DetailsAction::Download(1),
        "the index must address the source"
    );
}

#[test]
fn every_library_row_keeps_its_actions_reachable() {
    use LibraryAction::*;
    // Nothing may be dropped by the regrouping: each row's main action plus its dropdown has to
    // still cover everything that row can do. Arguments: has a Lua, has a fix, is cracked.
    let cases: [(LibrarySource, bool, bool, bool, Vec<LibraryAction>); 9] = [
        (
            LibrarySource::Available,
            true,
            false,
            false,
            vec![UpdateLua(7), RemoveLua(7), Details(7)],
        ),
        // Nothing installed, so nothing to apply a fix to.
        (
            LibrarySource::Available,
            true,
            true,
            true,
            vec![UpdateLua(7), RemoveLua(7), Details(7)],
        ),
        (
            LibrarySource::SteamInstalled,
            true,
            false,
            false,
            vec![UpdateLua(7), RemoveLua(7), Details(7)],
        ),
        (
            LibrarySource::SteamInstalled,
            true,
            true,
            false,
            vec![UpdateLua(7), ApplyFix(7), RemoveLua(7), Details(7)],
        ),
        // On the cracked build the fix leads and updating moves into the dropdown.
        (
            LibrarySource::SteamInstalled,
            true,
            true,
            true,
            vec![ApplyFix(7), UpdateLua(7), RemoveLua(7), Details(7)],
        ),
        (
            LibrarySource::DrydockInstalled,
            true,
            false,
            false,
            vec![
                UpdateDrydock(7),
                VerifyDrydock(7),
                CrackDrydock(7),
                SetExe(7),
                RemoveLua(7),
                ForgetDrydock(7),
                UninstallDrydock(7),
                Details(7),
            ],
        ),
        (
            LibrarySource::DrydockInstalled,
            false,
            false,
            false,
            vec![
                UpdateDrydock(7),
                VerifyDrydock(7),
                CrackDrydock(7),
                SetExe(7),
                ForgetDrydock(7),
                UninstallDrydock(7),
                Details(7),
            ],
        ),
        (
            LibrarySource::DrydockInstalled,
            false,
            true,
            false,
            vec![
                UpdateDrydock(7),
                ApplyFix(7),
                VerifyDrydock(7),
                CrackDrydock(7),
                SetExe(7),
                ForgetDrydock(7),
                UninstallDrydock(7),
                Details(7),
            ],
        ),
        (
            LibrarySource::DrydockInstalled,
            true,
            true,
            true,
            vec![
                ApplyFix(7),
                VerifyDrydock(7),
                DownloadCracked(7),
                UpdateDrydock(7),
                CrackDrydock(7),
                SetExe(7),
                RemoveLua(7),
                ForgetDrydock(7),
                UninstallDrydock(7),
                Details(7),
            ],
        ),
    ];
    for (source, has_lua, has_fix, cracked, expected) in cases {
        let (main, extras) = library_menu(source, 7, has_lua, has_fix, cracked, true);
        assert!(
            source.group() == LibraryGroup::Downloaded
                || !extras.iter().any(|entry| entry.0.contains("UNINSTALL")),
            "uninstalling a Steam game is left to Steam"
        );
        let mut actions = vec![main.2];
        actions.extend(extras.iter().map(|(_, _, action)| *action));
        assert_eq!(
            actions, expected,
            "{source:?} lua={has_lua} fix={has_fix} cracked={cracked}"
        );
        let warns = std::iter::once(&main)
            .chain(&extras)
            .any(|entry| entry.0 == "UPDATE TO LATEST VERSION");
        assert_eq!(warns, cracked, "updating a cracked game says what it replaces");
    }
}

#[test]
fn without_the_steam_service_a_library_row_offers_no_unlock_to_update() {
    use LibraryAction::*;
    let actions = |source, has_lua, has_fix, cracked| {
        let (main, extras) = library_menu(source, 7, has_lua, has_fix, cracked, false);
        std::iter::once(main.2)
            .chain(extras.iter().map(|entry| entry.2))
            .collect::<Vec<_>>()
    };
    // A Lua left from before can still go, but removing it never leads.
    assert_eq!(
        actions(LibrarySource::SteamInstalled, true, false, false),
        [Details(7), RemoveLua(7)]
    );
    assert_eq!(
        actions(LibrarySource::SteamInstalled, false, true, false),
        [ApplyFix(7), Details(7)]
    );
    assert_eq!(
        actions(LibrarySource::SteamInstalled, true, true, true),
        [ApplyFix(7), RemoveLua(7), Details(7)]
    );
    // A game downloaded into the app keeps everything; it never needed Steam.
    assert_eq!(
        library_menu(LibrarySource::DrydockInstalled, 7, true, true, false, false),
        library_menu(LibrarySource::DrydockInstalled, 7, true, true, false, true)
    );
}

#[test]
fn the_download_menu_offers_the_cracked_build_only_with_a_fix() {
    let menu = |installed, busy, cracked_available, cracked_installed| {
        let (main, extras) = depot_download_menu(DepotButtons {
            downloadable: true,
            installed,
            busy,
            cracked_available,
            cracked_installed,
        });
        std::iter::once(main.2)
            .chain(extras.iter().map(|entry| entry.2))
            .collect::<Vec<_>>()
    };
    use DetailsAction::{DepotDownload, DepotDownloadCracked, DepotVerify};
    assert_eq!(menu(false, false, false, false), [DepotDownload]);
    assert_eq!(
        menu(false, false, true, false),
        [DepotDownload, DepotDownloadCracked]
    );
    assert_eq!(
        menu(true, false, true, false),
        [DepotDownload, DepotDownloadCracked, DepotVerify]
    );
    // Installed as the cracked build: repairing keeps to it, the latest is one step away.
    assert_eq!(
        menu(true, false, true, true),
        [DepotDownloadCracked, DepotDownload, DepotVerify]
    );
    // Nothing is verified while a job runs; the main action just queues.
    assert_eq!(
        menu(true, true, true, false),
        [DepotDownload, DepotDownloadCracked]
    );
    // A cracked install whose fix is no longer offered can only be updated.
    assert_eq!(menu(true, false, false, true), [DepotDownload, DepotVerify]);
}

#[test]
fn only_eight_alphanumeric_characters_are_a_short_request() {
    assert!(is_short_activation_code("AB12CD34"));
    assert!(!is_short_activation_code("AB12-CD34"));
    assert!(!is_short_activation_code("CSL1.long.request"));
}

#[test]
fn store_view_toggle_switches_both_ways_with_pointer_input() {
    let context = egui::Context::default();
    install_fonts(&context);
    let mut view = StoreView::default();
    let mut rect = egui::Rect::NOTHING;
    let output = context.run_ui(Default::default(), |ui| {
        rect = store_view_toggle(ui, &mut view).rect;
    });
    output.drop_without_applying_deltas();
    for (target, position) in [
        (StoreView::List, rect.right_center() - Vec2::new(20.0, 0.0)),
        (StoreView::Grid, rect.left_center() + Vec2::new(20.0, 0.0)),
    ] {
        for pressed in [true, false] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            };
            context
                .run_ui(input, |ui| {
                    store_view_toggle(ui, &mut view);
                })
                .drop_without_applying_deltas();
        }
        assert_eq!(view, target);
    }
}

#[test]
fn both_store_views_open_the_same_game_details() {
    for view in [StoreView::Grid, StoreView::List] {
        let context = egui::Context::default();
        install_fonts(&context);
        // No resolver workers or network are needed to test the real rendered click targets.
        let headers = HeaderResolver {
            cache_directory: PathBuf::new(),
            online: Arc::new(AtomicBool::new(true)),
            slots: Arc::new(Mutex::new(HashMap::from([(
                730,
                HeaderSlot::Failed(Instant::now()),
            )]))),
            queue: Arc::new((
                Mutex::new(std::collections::VecDeque::new()),
                std::sync::Condvar::new(),
            )),
        };
        let mut action = None;
        let mut position = egui::Pos2::ZERO;
        context
            .run_ui(Default::default(), |ui| {
                position = ui.cursor().min + Vec2::splat(20.0);
                action = store_games(
                    ui,
                    [StoreCard {
                        app_id: 730,
                        name: "Counter-Strike 2",
                        header_image_url: None,
                        selected: false,
                    }],
                    view,
                    &headers,
                );
            })
            .drop_without_applying_deltas();
        for pressed in [true, false] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            };
            context
                .run_ui(input, |ui| {
                    action = store_games(
                        ui,
                        [StoreCard {
                            app_id: 730,
                            name: "Counter-Strike 2",
                            header_image_url: None,
                            selected: false,
                        }],
                        view,
                        &headers,
                    );
                })
                .drop_without_applying_deltas();
        }
        assert!(
            matches!(action, Some(StoreAction::Details(730))),
            "{view:?} lost its details action"
        );
    }
}

#[test]
fn each_source_says_how_current_it_is() {
    let row = |source, listed, updated, needs_update| SourceRow {
        source,
        listed,
        updated,
        needs_update,
        retry_at: None,
        catalog_stale: false,
    };
    let steam_build = Some(1_791_486_413); // 08 Oct 2026
    let note = |row: SourceRow| source_note(&row, steam_build);

    assert_eq!(
        note(row(DepotSource::Ryu, Some(false), None, false)),
        ("Not available for this game".to_owned(), NoteTone::Neutral, false)
    );
    assert_eq!(
        note(row(DepotSource::DepotBox, Some(true), None, false)).1,
        NoteTone::Neutral
    );
    let mut stale = row(DepotSource::Ryu, Some(false), None, false);
    stale.catalog_stale = true;
    stale.retry_at = Some(Instant::now() + Duration::from_secs(30));
    let (text, tone, enabled) = source_note(&stale, steam_build);
    assert!(text.contains("retry") && !enabled && tone == NoteTone::Outdated);
    stale.retry_at = Some(Instant::now() - Duration::from_secs(1));
    let (text, tone, enabled) = source_note(&stale, steam_build);
    assert!(text.contains("uncertain") && enabled && tone == NoteTone::Outdated);
    assert_eq!(
        note(row(DepotSource::SteamTools, None, None, false)),
        ("No date given".to_owned(), NoteTone::Neutral, true)
    );
    let (text, tone, _) = note(row(DepotSource::Ryu, Some(true), Some(1_791_590_400), false));
    assert_eq!(tone, NoteTone::Current, "{text}");
    assert!(text.starts_with("Updated 10 Oct 2026 — current"), "{text}");
    let (text, tone, _) = note(row(DepotSource::Ryu, Some(true), Some(1_788_000_000), false));
    assert_eq!(tone, NoteTone::Outdated);
    assert!(
        text.contains("older than Steam's build from 08 Oct 2026"),
        "{text}"
    );
    // Hubcap's own verdict wins over the dates.
    assert_eq!(
        note(row(DepotSource::Hubcap, Some(true), Some(1_791_590_400), true)).1,
        NoteTone::Outdated
    );
    assert_eq!(
        note(row(DepotSource::Hubcap, None, None, false)).0,
        "Could not be checked"
    );
    // Without Steam's build date there is nothing to compare with.
    assert_eq!(
        source_note(
            &row(DepotSource::Ryu, Some(true), Some(1_791_590_400), false),
            None
        ),
        ("Updated 10 Oct 2026".to_owned(), NoteTone::Neutral, true)
    );
}

#[test]
fn automatic_names_the_servers_order_without_hubcap() {
    let rows: Vec<SourceRow> = [
        DepotSource::DepotBox,
        DepotSource::SteamTools,
        DepotSource::Ryu,
        DepotSource::Hubcap,
    ]
    .into_iter()
    .map(|source| SourceRow {
        source,
        listed: None,
        updated: None,
        needs_update: false,
        retry_at: None,
        catalog_stale: false,
    })
    .collect();
    assert_eq!(
        automatic_note(&rows),
        "The first that has it: DEPOTBOX → STEAMTOOLS → RYU"
    );
    assert_eq!(automatic_note(&[]), "The server picks, in its own order");
}

#[test]
fn hubcaps_library_only_adds_what_the_proxy_lacks() {
    let app = |app_id, name: &str, tags: Vec<String>| CatalogApp {
        app_id,
        name: name.to_owned(),
        drm: false,
        tags,
    };
    let proxy = vec![
        app(730, "Counter-Strike 2", vec!["Action".into()]),
        app(10, "Counter-Strike", vec![]),
    ];
    let hubcap = vec![
        (730, "CS2 (Hubcap's name)".to_owned()),
        (5, "alpha".to_owned()),
        (5, "duplicate".to_owned()),
    ];
    let merged = merged_catalog(&proxy, &hubcap);
    let names: Vec<&str> = merged.iter().map(|app| app.name.as_str()).collect();
    assert_eq!(names, ["alpha", "Counter-Strike", "Counter-Strike 2"]);
    assert_eq!(merged[2].tags, ["Action"], "the proxy's entry is kept as it is");
}

#[test]
fn the_store_shows_exactly_the_tabs_this_product_offers() {
    // CI runs the tests for Drydock and again with the example brand, which turns Repacks on
    // and the Denuvo tab off, so this checks both ways — the core tabs are there in either.
    let shown: Vec<&str> = StoreTab::ALL
        .into_iter()
        .filter(|(tab, _)| tab.offered())
        .map(|(_, label)| label)
        .collect();
    assert_eq!(shown.contains(&"REPACKS"), BRAND.features.repacks);
    assert_eq!(shown.contains(&"DENUVO"), BRAND.features.denuvo_tab);
    for core in ["FEATURED", "NEW RELEASES"] {
        assert!(shown.contains(&core), "{core} is part of every product");
    }
}

#[test]
fn the_navigation_leaves_out_the_pages_this_product_does_not_have() {
    let shown: Vec<Page> = PRIMARY_DESTINATIONS
        .into_iter()
        .filter(|(page, _)| page.offered())
        .map(|(page, _)| page)
        .collect();
    assert_eq!(shown.contains(&Page::Tools), BRAND.features.tools);
    assert_eq!(shown.contains(&Page::Cloud), BRAND.features.cloud);
    for core in [Page::Home, Page::Library, Page::Activation] {
        assert!(shown.contains(&core), "{core:?} is part of every product");
    }
}

#[test]
fn product_names_reach_every_branded_text() {
    assert_eq!(
        branded!("Installed in {product}"),
        format!("Installed in {}", BRAND.name)
    );
    assert_eq!(
        branded!(upper "ADD GAME TO {product}"),
        format!("ADD GAME TO {}", BRAND.name.to_uppercase())
    );
    assert_eq!(
        with_product("point {product} at your Steam folder"),
        format!("point {} at your Steam folder", BRAND.name)
    );
    assert!(matches!(
        with_product("no placeholder"),
        std::borrow::Cow::Borrowed(_)
    ));
}

#[test]
fn catalog_refresh_marker_prevents_rapid_restart_requests() {
    let directory = tempfile::tempdir().expect("tempdir");
    let marker = directory.path().join("catalog-refresh.marker");
    assert!(!refresh_marker_is_current(
        &marker,
        "0.1.0:anonymous",
        CATALOG_REFRESH_COOLDOWN
    ));
    fs::write(&marker, "0.1.0:anonymous").expect("marker");
    assert!(refresh_marker_is_current(
        &marker,
        "0.1.0:anonymous",
        CATALOG_REFRESH_COOLDOWN
    ));
    assert!(!refresh_marker_is_current(
        &marker,
        "0.1.0:authenticated",
        CATALOG_REFRESH_COOLDOWN
    ));
}

#[test]
fn storefront_does_not_auto_retry_when_featured_has_error() {
    assert!(can_start_featured(false, false, false));
    assert!(!can_start_featured(true, false, false));
    assert!(!can_start_featured(false, true, false));
    assert!(!can_start_featured(false, false, true));
}

#[test]
fn upcoming_queue_keeps_front_item_while_verify_banner_is_shown() {
    assert_eq!(upcoming_queue_skip(false), 1);
    assert_eq!(upcoming_queue_skip(true), 0);
}

#[test]
fn idle_ui_schedules_no_periodic_repaint_when_nothing_runs() {
    assert_eq!(next_idle_repaint_interval(true, false, false, false), None);
    assert_eq!(next_idle_repaint_interval(false, false, false, false), None);
    assert!(next_idle_repaint_interval(false, false, false, true).is_some());
    assert!(next_idle_repaint_interval(true, true, false, false).is_some());
}

#[test]
fn header_resolver_retries_failed_slot_only_after_ttl() {
    let headers = HeaderResolver {
        cache_directory: PathBuf::new(),
        online: Arc::new(AtomicBool::new(true)),
        slots: Arc::new(Mutex::new(HashMap::from([(
            730,
            HeaderSlot::Failed(Instant::now() - HEADER_RETRY_TTL - Duration::from_secs(1)),
        )]))),
        queue: Arc::new((
            Mutex::new(std::collections::VecDeque::new()),
            std::sync::Condvar::new(),
        )),
    };
    headers.request(730);
    let slots = headers.slots.lock().unwrap();
    assert!(matches!(slots.get(&730), Some(HeaderSlot::Pending)));
    drop(slots);

    let headers_fresh = HeaderResolver {
        cache_directory: PathBuf::new(),
        online: Arc::new(AtomicBool::new(true)),
        slots: Arc::new(Mutex::new(HashMap::from([(
            731,
            HeaderSlot::Failed(Instant::now()),
        )]))),
        queue: Arc::new((
            Mutex::new(std::collections::VecDeque::new()),
            std::sync::Condvar::new(),
        )),
    };
    headers_fresh.request(731);
    let fresh_slots = headers_fresh.slots.lock().unwrap();
    assert!(matches!(fresh_slots.get(&731), Some(HeaderSlot::Failed(_))));
}

#[test]
fn library_refresh_preserves_non_steam_activation_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.steam.root = None;
    app.selected_app = Some(42);
    app.activation_path = "custom/game".into();
    app.activation_request_code = "REQUEST".into();
    app.response_code = std::array::from_fn(|_| "A".into());
    let (tx, rx) = mpsc::channel();
    tx.send(DynamicStateSnapshot {
        cloud_dll_status: None,
        cloud_provider: None,
        plugin_luas: Default::default(),
        manifests: Some(vec![]),
        steam_running: false,
    })
    .unwrap();
    app.dynamic_refresh_receiver = Some(rx);
    app.poll_dynamic_refresh();
    assert_eq!(app.selected_app, Some(42));
    assert_eq!(app.activation_path, "custom/game");
    assert_eq!(app.activation_request_code, "REQUEST");
    assert_eq!(app.response_code.concat(), "AAAAAAAA");
}

#[test]
fn cloud_signin_copy_and_cancel_controls_work_with_pointer_input() {
    fn label_center(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| label_center(shape, label)),
            _ => None,
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    install_fonts(&ctx);
    install_style(&ctx);
    let mut app = DrydockApp::from_paths(ctx.clone(), PortablePaths::at(dir.path()), None, false);
    app.steam.root = None;
    app.cloud.provider = CloudProvider::GoogleDrive;
    let (_sender, receiver) = mpsc::channel();
    app.cloud_oauth_receiver = Some(receiver);
    let url = "https://example.test/authorize";
    *app.cloud_oauth_link.lock().unwrap() = Some(LoginLink {
        url: url.into(),
        browser_error: Some("No browser configured".into()),
        copied: false,
    });
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            Vec2::new(1200.0, 1600.0),
        )),
        ..Default::default()
    };
    for label in ["COPY LINK", "CANCEL SIGN-IN"] {
        let output = ctx.run_ui(input(), |ui| app.cloud_page(ui));
        let position = output
            .shapes
            .iter()
            .find_map(|shape| label_center(&shape.shape, label))
            .expect("visible sign-in control");
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            let mut input = input();
            input.events = vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            let output = ctx.run_ui(input, |ui| app.cloud_page(ui));
            if label == "COPY LINK" && !pressed {
                assert!(
                    output
                        .platform_output
                        .commands
                        .iter()
                        .any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == url))
                );
            }
            output.drop_without_applying_deltas();
        }
    }
    assert!(app.cloud_oauth_cancel.load(Ordering::Relaxed));
    assert!(app.cloud_oauth_link.lock().unwrap().is_none());
}

#[test]
fn cancelled_cloud_signin_clears_link_and_does_not_report_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    let (tx, rx) = mpsc::channel();
    app.cloud_oauth_receiver = Some(rx);
    *app.cloud_oauth_link.lock().unwrap() = Some(LoginLink {
        url: "https://example.test/authorize".into(),
        browser_error: Some("No browser".into()),
        copied: false,
    });
    app.cancel_cloud_oauth();
    tx.send(Err("cancelled".into())).unwrap();
    app.poll_cloud_oauth();
    assert!(app.cloud_oauth_cancel.load(Ordering::Relaxed));
    assert!(app.cloud_oauth_link.lock().unwrap().is_none());
    assert!(app.cloud_oauth_receiver.is_none());
    assert!(!app.status_error);
    assert!(app.status.contains("cancelled"));
}

#[test]
fn removing_a_registration_keeps_files_and_rolls_back_if_saving_fails() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Game.exe");
    fs::write(&file, b"game and saves stay here").unwrap();
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.settings.installed_games.insert(
        42,
        drydock_core::InstalledGame {
            name: "Imported".into(),
            install_dir: dir.path().display().to_string(),
            ..Default::default()
        },
    );
    app.settings.launch_paths.insert(42, file.display().to_string());
    app.settings.picked_executables.insert(42, "Game.exe".into());
    app.settings_read_only = true;
    app.forget_registered_game(42);
    assert!(app.status_error);
    assert!(app.settings.installed_games.contains_key(&42));
    assert!(app.settings.launch_paths.contains_key(&42));
    app.settings_read_only = false;
    app.forget_registered_game(42);
    assert!(!app.status_error);
    assert!(!app.settings.installed_games.contains_key(&42));
    assert!(!app.settings.launch_paths.contains_key(&42));
    assert!(!app.settings.picked_executables.contains_key(&42));
    assert_eq!(fs::read(&file).unwrap(), b"game and saves stay here");
    let saved = Settings::load(&app.paths.settings_file()).unwrap();
    assert!(!saved.installed_games.contains_key(&42));
}

#[test]
fn offline_actions_do_not_start_network_workers() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.open_app_offline();
    app.add_own_unlock(None);
    assert!(app.status.contains("RECONNECT"));
    app.force_catalog_refresh();
    assert!(app.status.contains("RECONNECT"));
    assert!(app.catalog_limiter.check().is_ok());
    assert!(app.denuvo_receiver.is_none());
    app.steam.root = Some(dir.path().to_owned());
    app.refresh_service_status();
    app.start_catalog_refresh(true);
    app.start_featured();
    app.open_details(42);
    app.start_verify(42, "Game".into());
    app.enqueue_download(42, "Game".into(), false, None);
    app.header_resolver.request(42);
    assert!(app.service_receiver.is_none());
    assert!(app.catalog_receiver.is_none());
    assert!(app.featured_receiver.is_none());
    assert!(app.store_receiver.is_none());
    assert!(!app.store_loading);
    assert!(app.download_job.is_none());
    assert!(app.settings.download_queue.is_empty());
    assert!(app.header_resolver.slots.lock().unwrap().is_empty());
    assert!(app.status.contains("RECONNECT"));
}

#[test]
fn failed_queue_save_keeps_order_and_does_not_start_or_report_success() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    // A folder where the save writes its temporary file: every save fails.
    fs::create_dir_all(app.paths.settings_file().with_extension("json.new")).unwrap();
    app.enqueue_download(42, "Game".into(), false, None);
    assert!(app.settings.download_queue.is_empty());
    assert!(app.download_job.is_none());
    assert!(app.status_error);
    app.download_paused = true;
    app.enqueue_download(43, "Queued game".into(), false, None);
    assert!(app.settings.download_queue.is_empty());
    assert!(app.status_error);
    assert!(!app.status.starts_with("Queued"));
    let queue = vec![
        QueuedDownload {
            app_id: 1,
            ..Default::default()
        },
        QueuedDownload {
            app_id: 2,
            ..Default::default()
        },
    ];
    app.settings.download_queue = queue.clone();
    app.activate_download(2);
    assert_eq!(app.settings.download_queue, queue);
    assert!(app.download_paused);
    assert!(app.download_job.is_none());
    assert!(!app.remove_current_download());
    assert_eq!(app.settings.download_queue, queue);
}

#[test]
fn optional_discord_login_does_not_gate_app_or_sign_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.login_gate = LoginGate::Checking;
    app.online_work_started = true; // Avoid unrelated startup work in this state-transition test.
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(Some(drydock_core::proxy::LoginStatus {
        available: true,
        required: false,
        user: None,
    })))
    .unwrap();
    app.login_status_receiver = Some(rx);
    app.poll_login_status();
    assert_eq!(app.login_gate, LoginGate::Open);
    assert!(app.login_offer.as_ref().unwrap().available);
    app.sign_out();
    assert_eq!(app.login_gate, LoginGate::Open);
}

#[test]
fn open_app_offline_skips_online_work_and_lands_on_library() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.online_work_started = false;
    app.open_app_offline();
    assert_eq!(app.login_gate, LoginGate::Open);
    assert!(app.offline_mode);
    assert!(!app.online_work_started);
    assert_eq!(app.page, Page::Library);
}

#[test]
fn collect_notifications_prioritizes_action_errors_over_environment_warnings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.steam.root = None;
    app.offline_mode = true;
    app.status = "Download failed: disk full".into();
    app.status_error = true;
    let notes = app.collect_notifications();
    assert!(!notes.is_empty());
    assert_eq!(notes[0].title, "Download failed: disk full");
}

#[test]
fn navigation_history_tracks_and_pops_previous_pages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.page = Page::Home;
    app.page_history.clear();

    app.navigate_to(Page::Library);
    app.navigate_to(Page::Details);
    app.navigate_to(Page::Details); // duplicate switch is ignored
    assert_eq!(app.page, Page::Details);
    assert_eq!(app.page_history, vec![Page::Home, Page::Library]);

    app.navigate_back();
    assert_eq!(app.page, Page::Library);
    app.navigate_back();
    assert_eq!(app.page, Page::Home);
    app.navigate_back();
    assert_eq!(app.page, Page::Home);
}

#[test]
fn format_eta_handles_seconds_minutes_and_hours() {
    assert_eq!(format_eta(0, 5_000_000.0), None);
    assert_eq!(format_eta(100_000, 500.0), None);
    assert_eq!(format_eta(50_000, 10_000.0).as_deref(), Some("<1m left"));
    assert_eq!(
        format_eta(90 * 1_000_000, 1_000_000.0).as_deref(),
        Some("~1m 30s left")
    );
    assert_eq!(
        format_eta(3660 * 1_000_000, 1_000_000.0).as_deref(),
        Some("~1h 1m left")
    );
}

#[test]
fn open_app_frame_renders_without_context_deadlock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = egui::Context::default();
    install_fonts(&ctx);
    install_style(&ctx);
    let mut app = DrydockApp::from_paths(ctx.clone(), PortablePaths::at(dir.path()), None, false);
    app.login_gate = LoginGate::Open;

    for page in [Page::Home, Page::Library, Page::Downloads, Page::Settings] {
        app.page = page;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.render_ui(ui));
        output.textures_delta.clear();
    }
}

#[test]
fn reconnect_failure_from_offline_restores_offline_mode_and_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.open_app_offline();
    let (tx, rx) = mpsc::channel();
    app.login_status_receiver = Some(rx);
    app.reconnect_online();
    assert!(app.offline_mode);
    app.enqueue_download(730, "Game".into(), false, None);
    assert!(app.download_job.is_none() && app.settings.download_queue.is_empty());
    tx.send(Err("Could not reach the server".into())).expect("send");

    app.poll_login_status();

    assert!(app.offline_mode);
    assert!(app.status_error);
    assert!(app.status.contains("Could not reconnect"));
    assert!(crate::image_cache::is_offline(&app.ctx));
    assert!(!app.header_resolver.online.load(Ordering::Relaxed));
    assert_eq!(app.login_gate, LoginGate::Open);
    assert!(!app.online_work_started);
}

#[test]
fn reconnect_success_from_offline_without_session_opens_signin() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = DrydockApp::from_paths(
        egui::Context::default(),
        PortablePaths::at(dir.path()),
        None,
        false,
    );
    app.open_app_offline();
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(Some(drydock_core::proxy::LoginStatus {
        available: true,
        required: true,
        user: None,
    })))
    .expect("send");
    app.login_status_receiver = Some(rx);
    app.reconnect_online();

    app.poll_login_status();

    assert_eq!(app.login_gate, LoginGate::SignIn);
    assert!(!app.offline_mode);
    assert!(!app.online_work_started);
}

fn isolated_app() -> (tempfile::TempDir, DrydockApp) {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    install_fonts(&ctx);
    install_style(&ctx);
    let mut app = DrydockApp::from_paths(ctx.clone(), PortablePaths::at(dir.path()), None, false);
    app.steam.root = None;
    app.manifests.clear();
    app.settings = Settings::default();
    (dir, app)
}

fn rendered_labels(ctx: &egui::Context, mut render: impl FnMut(&mut egui::Ui)) -> String {
    fn append(texts: &mut Vec<String>, shape: &egui::Shape) {
        match shape {
            egui::Shape::Text(t) => texts.push(t.galley.text().to_owned()),
            egui::Shape::Vec(items) => {
                for item in items {
                    append(texts, item)
                }
            }
            _ => {}
        }
    }
    let mut texts = vec![];
    let result = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1200., 1000.),
            )),
            ..Default::default()
        },
        |ui| render(ui),
    );
    for shape in &result.shapes {
        append(&mut texts, &shape.shape);
    }
    result.drop_without_applying_deltas();
    texts.join(" / ")
}

#[test]
fn offline_watch_with_cached_info() {
    let (_dir, mut app) = isolated_app();
    let cache = app.paths.cache_dir().join("denuvo-appids.json");
    save_denuvo_appids(&cache, &[42]).unwrap();

    app.open_app_offline();
    app.store_tab = StoreTab::DenuvoWatch;
    let ctx = app.ctx.clone();
    let txt = rendered_labels(&ctx, |ui| app.home_page(ui));
    assert!(app.denuvo_receiver.is_none());
    assert!(txt.contains("saved Denuvo list"), "{txt}");
    assert_eq!(app.needs_activation(42), Some(true));
}

fn install_two_copies(app: &mut DrydockApp, dir: &Path) {
    let steam = SteamManifest {
        app_id: 730,
        name: "Review".into(),
        install_dir_name: "SteamCopy".into(),
        library_path: dir.join("steam"),
        manifest_path: dir.join("appmanifest_730.acf"),
        state_flags: 4,
        bytes_to_download: 0,
        bytes_downloaded: 0,
        bytes_to_stage: 0,
        bytes_staged: 0,
        size_on_disk: None,
    };
    fs::create_dir_all(steam.install_dir()).unwrap();
    app.manifests.push(steam);
    let reg = dir.join("RegisteredCopy");
    fs::create_dir_all(&reg).unwrap();
    app.settings.installed_games.insert(
        730,
        drydock_core::InstalledGame {
            name: "Review".into(),
            install_dir: reg.display().to_string(),
            ..Default::default()
        },
    );
}

#[test]
fn details_should_show_actual_target() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.open_app_offline();
    app.open_details(730);
    app.offline_mode = false; // same fallback on store timeout
    let ctx = app.ctx.clone();
    let txt = rendered_labels(&ctx, |ui| app.details_page(ui));
    let target = crate::downloads::installed_directory(&app.settings, &app.manifests, 730).unwrap();
    assert!(
        txt.contains(&target.display().to_string()),
        "actual target: {} / visible: {txt}",
        target.display()
    );
    app.store_details = Some(SteamStoreDetails {
        app_id: 730,
        name: "Game".into(),
        ..Default::default()
    });
    let loaded = rendered_labels(&ctx, |ui| app.details_page(ui));
    assert!(loaded.contains(&target.display().to_string()), "{loaded}");
}

#[test]
fn offline_watch_without_cache_explains_how_to_load_it() {
    let (_dir, mut app) = isolated_app();
    app.open_app_offline();
    let ctx = app.ctx.clone();
    let labels = rendered_labels(&ctx, |ui| {
        app.store_denuvo_watch(ui);
    });
    assert!(labels.contains("Reconnect"));
    assert!(!labels.contains("Loading"));
}

#[test]
fn missing_repair_target_waits_for_confirmation_and_rechecks_the_path() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.manifests.clear();
    let target = dir.path().join("RegisteredCopy");
    fs::remove_dir(&target).unwrap();
    app.enqueue_download(730, "Game".into(), false, None);
    assert!(app.download_paused && app.download_job.is_none());
    assert_eq!(
        app.pending_confirm.take(),
        Some(ConfirmAction::RecreateDownloadFolder(730, target.clone()))
    );
    assert!(!target.exists());
    app.settings.installed_games.remove(&730);
    app.start_front_download_checked(Some((730, &target)));
    assert!(app.download_paused && app.download_job.is_none());
    assert!(app.status_error && !target.exists());
}

#[test]
fn queued_repair_pauses_if_its_saved_target_changes() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.download_paused = true;
    app.enqueue_download(730, "Game".into(), false, None);
    let saved = Settings::load(&app.paths.settings_file()).unwrap();
    assert_eq!(
        saved.download_queue[0].install_dir,
        Some(dir.path().join("RegisteredCopy"))
    );
    app.settings.installed_games.remove(&730);
    app.download_paused = false;
    app.start_front_download();
    assert!(app.download_job.is_none());
    assert!(app.download_paused && app.status_error);
    assert!(app.status.contains("RegisteredCopy"));
}

#[test]
fn forgetting_an_install_cancels_only_its_pending_fix_after_saving() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.pending_fixes
        .push_back((730, dir.path().join("RegisteredCopy")));
    app.pending_fixes.push_back((42, dir.path().join("Another")));
    app.settings_read_only = true;
    app.forget_registered_game(730);
    assert_eq!(app.pending_fixes.len(), 2);
    assert!(app.settings.installed_games.contains_key(&730));
    app.settings_read_only = false;
    app.forget_registered_game(730);
    assert!(!app.settings.installed_games.contains_key(&730));
    assert_eq!(app.pending_fixes.len(), 1);
    assert_eq!(app.pending_fixes[0].0, 42);
}

#[test]
fn stale_pending_fix_cannot_switch_to_another_copy() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.settings.installed_games.get_mut(&730).unwrap().cracked = true;
    app.pending_fixes.push_back((730, app.manifests[0].install_dir()));
    app.fixes_loaded = true;
    app.apply_pending_fix();
    assert!(app.status_error && app.status.contains("changed"));
    assert!(app.pending_fixes.is_empty() && app.background_action.is_none());
}

#[test]
fn dropped_reconnect_keeps_the_current_page_and_offline_artwork() {
    let (_dir, mut app) = isolated_app();
    app.open_app_offline();
    app.page = Page::Downloads;
    let (tx, rx) = mpsc::channel();
    app.login_status_receiver = Some(rx);
    app.reconnect_online();
    drop(tx);
    app.poll_login_status();
    assert!(app.offline_mode && app.status_error);
    assert_eq!(app.page, Page::Downloads);
    assert!(crate::image_cache::is_offline(&app.ctx));
    assert!(!app.header_resolver.online.load(Ordering::Relaxed));
}

#[test]
fn cancel_then_switch_should_drop_only_cancelled_entry() {
    let (_dir, mut app) = isolated_app();
    app.settings.download_queue = [1, 2]
        .into_iter()
        .map(|app_id| QueuedDownload {
            app_id,
            name: format!("Game{app_id}"),
            ..Default::default()
        })
        .collect();
    app.persist_settings().unwrap();
    let (tx, receiver) = mpsc::channel();
    app.download_job = Some(DownloadJob {
        install_root: None,
        verified: None,
        app_id: 1,
        name: "Game1".into(),
        kind: DownloadKind::Download,
        cracked: false,
        source: None,
        cancel: Arc::new(AtomicBool::new(false)),
        state: Arc::new(AtomicU8::new(crate::downloads::JOB_RUNNING)),
        receiver,
        progress: None,
        preparing: None,
        started: Instant::now(),
        speed_bps: 0.,
        peak_bps: 0.,
        disk_bps: 0.,
        peak_disk_bps: 0.,
        sample: None,
        completion_rate: Default::default(),
        finished: None,
    });
    app.cancel_current_download();
    app.activate_download(2);
    app.activate_download(1); // The pending cancel must not be reversible through START NOW.
    assert_eq!(app.settings.download_queue[0].app_id, 2);
    tx.send(DownloadUpdate::Finished(Err("cancelled".into())))
        .unwrap();
    app.offline_mode = true; // Suppress a real worker for the new front.
    app.poll_download();
    let saved = Settings::load(&app.paths.settings_file()).unwrap();
    let ids: Vec<_> = saved.download_queue.iter().map(|q| q.app_id).collect();
    assert_eq!(
        ids,
        vec![2],
        "active job after cancel 1 and start 2: {:?}",
        app.download_job.as_ref().map(|job| job.app_id)
    );
}

#[test]
fn offline_header_lookup_uses_saved_urls_without_queuing_a_request() {
    let (_dir, mut app) = isolated_app();
    let headers = app.paths.cache_dir().join("store-details/headers-v2");
    fs::create_dir_all(&headers).unwrap();
    let url = "https://cdn.example.invalid/hashed/header.jpg";
    fs::write(headers.join("42.txt"), url).unwrap();
    app.open_app_offline();
    assert_eq!(app.header_resolver.get(42).as_deref(), Some(url));
    assert_eq!(app.header_resolver.get(43), None);
    assert!(app.header_resolver.queue.0.lock().unwrap().is_empty());
    app.set_artwork_online(true);
    assert!(app.header_resolver.get(42).is_none());
}

#[test]
fn offline_paint_second_cached_image() {
    let (dir, mut app) = isolated_app();
    let ctx = app.ctx.clone();
    egui_extras::install_image_loaders(&ctx);
    let bytes = Arc::new(crate::image_cache::DiskImageCache::new(dir.path()));
    ctx.add_bytes_loader(bytes.clone());
    ctx.add_texture_loader(app.image_textures.clone());
    app.open_app_offline();
    let urls = steam_artwork_urls(730);
    let path = bytes.path_for(&urls[0]);
    image::RgbImage::new(10, 10)
        .save_with_format(path, image::ImageFormat::Jpeg)
        .unwrap();
    let draw = |uris: &[&str]| {
        rendered_labels(&ctx, |ui| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(170., 90.));
            paint_remote_image_cover_multi(ui, rect, uris, egui::CornerRadius::same(3));
        });
        egui::load::BytesLoader::byte_size(&*bytes)
    };
    let mixed = draw(&[&urls[1], &urls[0]]);
    let direct = draw(&[&urls[0]]);
    assert!(direct > 0);
    assert_eq!(mixed, direct, "no hero cached, header is cached");
}
#[test]
fn missing_executable_reports_the_link_and_relink_option() {
    let (dir, mut app) = isolated_app();
    app.settings
        .launch_paths
        .insert(42, dir.path().join("missing.exe").display().to_string());
    app.launch_library_game(42);
    assert!(app.status_error && app.status.contains("missing.exe") && app.status.contains("RELINK .EXE"));
    assert_eq!(app.pending_confirm, Some(ConfirmAction::RelinkExecutable(42)));
    assert!(app.launch_results.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn immediate_wine_failure_reaches_the_library() {
    let (dir, mut app) = isolated_app();
    let exe = dir.path().join("Game.exe");
    fs::write(&exe, []).unwrap();
    app.settings.launch_paths.insert(42, exe.display().to_string());
    app.settings.wine_executable = "/bin/false".to_string();
    app.launch_library_game(42);
    assert!(!app.status_error);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !app.launch_results.is_empty() && Instant::now() < deadline {
        app.poll_game_launches();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.status_error && app.status.contains("Wine") && app.status.contains("Game.exe"));
}

#[test]
fn changing_the_activation_path_clears_the_previous_codes() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.select_activation_game(730);
    app.activation_root = Some(PathBuf::from(&app.activation_path));
    app.activation_request_code = "REQUEST2".into();
    app.response_code[0] = "A".into();
    app.activation_path = app.manifests[0].install_dir().display().to_string();
    let ctx = app.ctx.clone();
    let labels = rendered_labels(&ctx, |ui| app.activation_page(ui));
    assert!(!labels.contains("REQUEST2"));
    assert!(app.activation_root.is_none() && app.activation_request_code.is_empty());
    assert!(app.response_code.concat().is_empty());
}

#[test]
fn both_providers_reject_a_changed_folder_even_before_the_next_frame() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    for provider in [ActivationProvider::Steam, ActivationProvider::Ubisoft] {
        app.activation_provider = provider;
        app.select_activation_game(730);
        app.activation_root = Some(PathBuf::from(&app.activation_path));
        app.ubisoft_exe_dir = app.activation_root.clone();
        app.ubisoft_activation_code = "OLD".into();
        app.activation_path = app.manifests[0].install_dir().display().to_string();
        if provider == ActivationProvider::Steam {
            app.verify_activation_response(730);
        } else {
            app.verify_ubisoft_response(730);
        }
        assert!(app.status_error && app.activation_verify_receiver.is_none());
        assert!(app.activation_root.is_none() && app.ubisoft_exe_dir.is_none());
        assert!(app.ubisoft_activation_code.is_empty());
    }
}

#[test]
fn a_registered_folder_that_is_gone_gives_way_to_the_steam_copy() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    let target =
        |app: &DrydockApp| crate::downloads::installed_directory(&app.settings, &app.manifests, 730).unwrap();
    assert_eq!(target(&app), dir.path().join("RegisteredCopy"));
    fs::remove_dir(dir.path().join("RegisteredCopy")).unwrap();
    assert_eq!(target(&app), app.manifests[0].install_dir());
}

#[test]
fn the_silent_service_check_leaves_the_uninstall_lock_up() {
    let (dir, mut app) = isolated_app();
    let (_uninstall, receiver) = mpsc::channel();
    app.uninstall = Some(UninstallJob {
        app_id: 42,
        name: "Game".into(),
        folder: app.install_folders.reserve(dir.path()).unwrap(),
        receiver,
    });
    app.busy_label = Some("Uninstalling…".into());
    let (tx, receiver) = mpsc::channel();
    tx.send(Err("offline".into())).unwrap();
    app.service_receiver = Some(receiver);
    app.poll_service_action();
    assert!(app.busy_label.is_some());
    app.enqueue_download(42, "Game".into(), false, None);
    assert!(app.settings.download_queue.is_empty() && app.status_error);
}

fn wait_for_uninstall(app: &mut DrydockApp) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.uninstall.is_some() && Instant::now() < deadline {
        app.poll_uninstall();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.uninstall.is_none() && app.busy_label.is_none());
}

fn queue_repair_behind_download(app: &mut DrydockApp) -> mpsc::Sender<DownloadUpdate> {
    let tx = verify_with_queue(app);
    let running = app.download_job.as_mut().unwrap();
    running.app_id = 1;
    running.kind = DownloadKind::Download;
    app.settings.download_queue.truncate(1);
    app.enqueue_download(730, "Review".into(), false, None);
    tx
}

#[test]
fn uninstall_removes_a_queued_repair_before_another_download_can_advance() {
    for uninstall_first in [false, true] {
        let (dir, mut app) = isolated_app();
        install_two_copies(&mut app, dir.path());
        let tx = queue_repair_behind_download(&mut app);
        // A missing target makes the next job observable without a network request.
        let next = dir.path().join("Next");
        app.settings.installed_games.insert(
            2,
            drydock_core::InstalledGame {
                install_dir: next.display().to_string(),
                ..Default::default()
            },
        );
        app.enqueue_download(2, "Next".into(), false, None);
        app.start_uninstall(730, "Review".into(), dir.path().join("RegisteredCopy"));
        let saved = Settings::load(&app.paths.settings_file()).unwrap();
        assert_eq!(
            saved.download_queue.iter().map(|q| q.app_id).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(saved.installed_games.contains_key(&730));
        assert!(!app.download_job.as_ref().unwrap().cancel.load(Ordering::Relaxed));
        if uninstall_first {
            wait_for_uninstall(&mut app);
        }
        // Cancellation advances the queue without starting online launch detection.
        app.cancel_current_download();
        tx.send(DownloadUpdate::Finished(Err("cancelled".into())))
            .unwrap();
        app.poll_download();
        assert_eq!(
            app.pending_confirm,
            Some(ConfirmAction::RecreateDownloadFolder(2, next))
        );
        wait_for_uninstall(&mut app);
        assert!(!dir.path().join("RegisteredCopy").exists());
        assert!(app.manifests[0].install_dir().is_dir());
        let saved = Settings::load(&app.paths.settings_file()).unwrap();
        assert!(!saved.installed_games.contains_key(&730));
        assert_eq!(saved.download_queue.len(), 1);
        assert_eq!(saved.download_queue[0].app_id, 2);
    }
}

#[test]
fn uninstall_removes_the_waiting_front_while_the_previous_download_is_stopping() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    let tx = queue_repair_behind_download(&mut app);
    app.activate_download(730);
    assert!(app.download_switch_pending);
    assert_eq!(app.settings.download_queue[0].app_id, 730);

    app.start_uninstall(730, "Review".into(), dir.path().join("RegisteredCopy"));
    let saved = Settings::load(&app.paths.settings_file()).unwrap();
    assert_eq!(saved.download_queue.len(), 1);
    assert_eq!(saved.download_queue[0].app_id, 1);
    app.offline_mode = true; // Keep the resumed download from contacting a provider.
    tx.send(DownloadUpdate::Finished(Err("cancelled".into())))
        .unwrap();
    app.poll_download();
    wait_for_uninstall(&mut app);
    assert!(!app.download_switch_pending && !app.download_paused);
    assert!(!app.settings.installed_games.contains_key(&730));
}

#[test]
fn uninstall_keeps_queue_and_files_when_saving_is_disabled_or_fails() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    app.download_paused = true;
    app.enqueue_download(730, "Review".into(), false, None);
    app.download_error = Some("paused repair".into());
    let previous = app.settings.download_queue.clone();
    let root = dir.path().join("RegisteredCopy");
    app.settings_read_only = true;
    app.start_uninstall(730, "Review".into(), root.clone());
    assert!(app.uninstall.is_none() && app.status_error && root.is_dir());
    assert_eq!(app.settings.download_queue, previous);
    app.settings_read_only = false;
    app.status_error = false;
    fs::create_dir_all(app.paths.settings_file().with_extension("json.new")).unwrap();
    app.start_uninstall(730, "Review".into(), root.clone());
    assert!(app.uninstall.is_none() && app.status_error);
    assert_eq!(app.settings.download_queue, previous);
    assert_eq!(
        Settings::load(&app.paths.settings_file()).unwrap().download_queue,
        previous
    );
    assert!(app.download_paused && app.download_error.as_deref() == Some("paused repair"));
    assert!(root.is_dir());
    assert!(app.install_folders.reserve(&root).is_some());
}

#[test]
fn uninstall_clears_only_the_removed_fronts_error_and_keeps_an_intentional_pause() {
    for more in [false, true] {
        let (dir, mut app) = isolated_app();
        install_two_copies(&mut app, dir.path());
        app.download_paused = true;
        app.enqueue_download(730, "Review".into(), false, None);
        if more {
            app.enqueue_download(2, "Next".into(), false, None);
        }
        app.download_error = Some("old repair error".into());
        app.start_uninstall(730, "Review".into(), dir.path().join("RegisteredCopy"));
        wait_for_uninstall(&mut app);
        assert_eq!(app.download_paused, more);
        assert!(app.download_error.is_none() && app.download_job.is_none());
        assert_eq!(app.settings.download_queue.is_empty(), !more);
    }
}

#[test]
fn uninstall_refuses_active_jobs_and_blocks_conflicting_starts_until_failure_is_handled() {
    let (dir, mut app) = isolated_app();
    install_two_copies(&mut app, dir.path());
    let _tx = verify_with_queue(&mut app);
    for kind in [DownloadKind::Download, DownloadKind::Verify] {
        let job = app.download_job.as_mut().unwrap();
        job.kind = kind;
        job.app_id = 730;
        app.uninstall_drydock_game(730);
        assert!(app.status_error && app.uninstall.is_none());
    }
    app.download_job = None;
    let root = dir.path().join("RegisteredCopy");
    let (tx, receiver) = mpsc::channel();
    app.uninstall = Some(UninstallJob {
        app_id: 730,
        name: "Review".into(),
        folder: app.install_folders.reserve(&root).unwrap(),
        receiver,
    });
    app.settings.download_queue[0].app_id = 730;
    app.start_front_download();
    assert!(app.download_job.is_none() && app.download_paused && app.status_error);
    assert!(!app.spawn_job(
        2,
        "Other".into(),
        DownloadKind::Verify,
        false,
        None,
        Some(root.clone())
    ));
    assert!(app.download_job.is_none());
    tx.send(Err("in use".into())).unwrap();
    app.poll_uninstall();
    assert!(app.settings.installed_games.contains_key(&730));
    assert!(app.status_error && app.status.contains("in use"));
    assert!(app.install_folders.reserve(&root).is_some());
}

#[test]
fn a_scan_that_started_before_a_change_is_not_applied() {
    let (_dir, mut app) = isolated_app();
    let (tx, receiver) = mpsc::channel();
    app.dynamic_refresh_receiver = Some(receiver);
    app.refresh_plugin_luas();
    tx.send(DynamicStateSnapshot {
        cloud_dll_status: None,
        cloud_provider: None,
        plugin_luas: [42].into_iter().collect(),
        manifests: Some(vec![]),
        steam_running: false,
    })
    .unwrap();
    app.poll_dynamic_refresh();
    assert!(!app.plugin_luas.contains(&42));
    assert!(app.dynamic_refresh_receiver.is_some(), "it scans again");
}

#[test]
fn the_queue_works_in_memory_while_saving_is_disabled() {
    let (_dir, mut app) = isolated_app();
    app.settings_read_only = true;
    app.download_paused = true;
    app.enqueue_download(42, "Game".into(), false, None);
    assert_eq!(app.settings.download_queue.len(), 1);
    assert!(app.remove_current_download());
    assert!(app.settings.download_queue.is_empty());
}

/// A running verify of game 9 with games 1 and 2 queued.
fn verify_with_queue(app: &mut DrydockApp) -> mpsc::Sender<DownloadUpdate> {
    app.settings.download_queue = [1, 2]
        .into_iter()
        .map(|app_id| QueuedDownload {
            app_id,
            name: format!("Game{app_id}"),
            ..Default::default()
        })
        .collect();
    let (tx, receiver) = mpsc::channel();
    app.download_job = Some(DownloadJob {
        install_root: None,
        verified: None,
        app_id: 9,
        name: "Verified".into(),
        kind: DownloadKind::Verify,
        cracked: false,
        source: None,
        cancel: Arc::new(AtomicBool::new(false)),
        state: Arc::new(AtomicU8::new(crate::downloads::JOB_RUNNING)),
        receiver,
        progress: None,
        preparing: None,
        started: Instant::now(),
        speed_bps: 0.,
        peak_bps: 0.,
        disk_bps: 0.,
        peak_disk_bps: 0.,
        sample: None,
        completion_rate: Default::default(),
        finished: None,
    });
    tx
}

#[test]
fn start_now_during_a_verify_stops_it_and_does_not_stay_switching() {
    for app_id in [1, 2] {
        let (_dir, mut app) = isolated_app();
        let tx = verify_with_queue(&mut app);
        app.download_paused = true;
        app.activate_download(app_id);
        assert!(app.download_job.as_ref().unwrap().cancel.load(Ordering::Relaxed));
        assert!(app.download_switch_pending);
        assert_eq!(app.settings.download_queue[0].app_id, app_id);
        tx.send(DownloadUpdate::Finished(Err("cancelled".into())))
            .unwrap();
        app.offline_mode = true; // Suppress a real worker for the front.
        app.poll_download();
        assert!(!app.download_switch_pending && !app.download_paused);
    }
}

#[test]
fn the_front_entry_can_be_removed_while_a_verify_is_shown() {
    let (_dir, mut app) = isolated_app();
    let _tx = verify_with_queue(&mut app);
    app.download_paused = true;
    app.remove_queued_download(1);
    assert_eq!(app.settings.download_queue.len(), 1);
    assert!(app.download_paused);
    app.remove_queued_download(2);
    assert!(app.settings.download_queue.is_empty() && !app.download_paused);
    assert_eq!(app.download_job.as_ref().unwrap().app_id, 9);
}

#[test]
fn a_blocked_account_is_signed_out_and_told_so() {
    let (_dir, mut app) = isolated_app();
    app.login_gate = LoginGate::Open;
    // A check already in flight keeps this test from starting a real one.
    let (_tx, receiver) = mpsc::channel();
    app.login_status_receiver = Some(receiver);
    app.drop_banned_session();
    assert!(app.discord_session.is_none());
    assert_eq!(app.login_gate, LoginGate::Checking);
    assert!(
        app.login_error
            .as_deref()
            .is_some_and(|error| error.contains("blocked"))
    );
}
