use super::*;

/// The catalogue with Hubcap's library: every app the proxy lists, plus those only Hubcap has.
pub(in crate::ui) fn merged_catalog(proxy: &[CatalogApp], hubcap: &[(u32, String)]) -> Vec<CatalogApp> {
    let mut known: std::collections::HashSet<u32> = proxy.iter().map(|app| app.app_id).collect();
    let mut merged = proxy.to_vec();
    merged.extend(
        hubcap
            .iter()
            .filter(|(app_id, _)| known.insert(*app_id))
            .map(|(app_id, name)| CatalogApp {
                app_id: *app_id,
                name: name.clone(),
                drm: false,
                tags: Vec::new(),
            }),
    );
    merged.sort_by_cached_key(|app| app.name.to_lowercase());
    merged
}

/// A Hubcap key check's answer: the key being added (`None` for the saved one) and what is left.
pub(in crate::ui) type HubcapCheck = (Option<String>, Result<HubcapUsage, String>);
/// Hubcap's library: `(App ID, name)` of every app it has manifests for.
pub(in crate::ui) type HubcapLibrary = Vec<(u32, String)>;

/// How long Hubcap's library is kept before it is asked for again.
pub(in crate::ui) const HUBCAP_CATALOG_REFRESH: Duration = Duration::from_secs(24 * 60 * 60);
pub(in crate::ui) const HUBCAP_CATALOG_MARKER: &str = "hubcap-library-v1";

pub(in crate::ui) fn load_hubcap_catalog(cache_dir: &Path) -> Vec<(u32, String)> {
    drydock_core::hubcap::load_library(&cache_dir.join("hubcap-library.json"))
}

pub(in crate::ui) fn save_hubcap_catalog(cache_dir: &Path, apps: &[(u32, String)]) -> std::io::Result<()> {
    drydock_core::hubcap::save_library(&cache_dir.join("hubcap-library.json"), apps)?;
    fs::write(cache_dir.join("hubcap-library.marker"), HUBCAP_CATALOG_MARKER)
}

/// The positions in `catalog` of the titles `text` finds, remembered per search box (`id`) until
/// the text or the catalogue changes. The interface redraws up to 60 times a second; searching a
/// quarter of a million titles each time kept a core busy and the window stuttering, while
/// the answer only changes with a keystroke. `None` until the catalogue's index is ready.
/// `built` if it is the index of `catalog` (see `DrydockApp::current_search_index`). A free function
/// so a caller holding another field mutably can still ask.
pub(in crate::ui) fn index_for<'a>(
    built: &'a Option<(Arc<Vec<CatalogApp>>, Arc<SearchIndex>)>,
    catalog: &Arc<Vec<CatalogApp>>,
) -> Option<&'a SearchIndex> {
    built
        .as_ref()
        .filter(|(indexed, _)| Arc::ptr_eq(indexed, catalog))
        .map(|(_, index)| index.as_ref())
}

pub(in crate::ui) fn search_hits(
    context: &egui::Context,
    id: egui::Id,
    text: &str,
    catalog: &Arc<Vec<CatalogApp>>,
    index: Option<&SearchIndex>,
) -> Option<Arc<[usize]>> {
    // Which catalogue the hits are positions in: the pointer of the list itself, which is
    // replaced (never changed) when the catalogue is.
    let list = Arc::as_ptr(catalog) as usize;
    let remembered = context.data(|data| data.get_temp::<(String, usize, Arc<[usize]>)>(id));
    if let Some((query, of, hits)) = remembered
        && of == list
        && query == text
    {
        return Some(hits);
    }
    let hits: Arc<[usize]> = index?.search(&SearchQuery::new(text)).into();
    context.data_mut(|data| data.insert_temp(id, (text.to_owned(), list, Arc::clone(&hits))));
    Some(hits)
}

/// A dynamic game search: a heading-sized search field over a fixed-height results list. Returns the
/// App ID the user clicked, if any. The results box is a constant height (never resizing with the
/// match count), so neither it nor its scrollbar jumps as the query changes. When the query already
/// equals the selected game's name the list stays collapsed (the caller has its pick).
#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn game_search_box(
    ui: &mut egui::Ui,
    id: &str,
    search: &mut String,
    selected: Option<u32>,
    catalog: &Arc<Vec<CatalogApp>>,
    index: Option<&SearchIndex>,
    headers: &HeaderResolver,
    width: f32,
    // When true (a filter is active) the results stay open even with an empty query, so the user can
    // browse everything the filter matches. `extra_filter` narrows the catalog before the text match.
    allow_empty: bool,
    extra_filter: impl Fn(&CatalogApp) -> bool,
) -> Option<u32> {
    let mut clicked = None;
    // Natural height with a slightly heavier top margin so the text sits optically centred (egui
    // top-aligns the galley within the line box, which otherwise reads a touch high).
    ui.add(
        egui::TextEdit::singleline(search)
            .hint_text("Search by name or App ID")
            .font(egui::TextStyle::Heading)
            .margin(egui::Margin {
                left: 18,
                right: 18,
                top: 16,
                bottom: 12,
            })
            .desired_width(width),
    );

    // Marks and punctuation in a title are ignored on both sides (`drydock_core::search`).
    let query = SearchQuery::new(search);
    let selected_name = selected
        .and_then(|app_id| catalog.iter().find(|entry| entry.app_id == app_id))
        .map(|entry| entry.name.to_lowercase());
    // Without an active filter, an empty query (or re-selecting the current pick) collapses the list.
    if !allow_empty && (query.is_empty() || selected_name.as_deref() == Some(query.typed())) {
        return None;
    }

    let hits = search_hits(ui.ctx(), egui::Id::new(id), search, catalog, index);
    let matches: Vec<&CatalogApp> = hits
        .iter()
        .flat_map(|hits| hits.iter())
        .filter_map(|position| catalog.get(*position))
        .filter(|entry| extra_filter(entry))
        .take(100)
        .collect();

    ui.add_space(8.0);
    egui::Frame::new()
        .fill(SURFACE_RAISED)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(8)
        .show(ui, |ui| {
            // Subtract the frame's inner margin (8px each side) so the panel's OUTER width matches
            // the search field above it exactly, instead of overhanging by the margins.
            ui.set_width((width - 16.0).max(1.0));
            ui.set_height(360.0);
            if matches.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new("No matching games").size(12.0).color(MUTED));
                    });
            } else {
                // Fixed-height rows via `show_rows` so only the visible results are laid out — this
                // keeps the header-image thumbnails to the handful on screen instead of fetching one
                // per match.
                let row_height = 50.0;
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_height, matches.len(), |ui, range| {
                        for index in range {
                            let entry = matches[index];
                            if search_result_row(
                                ui,
                                entry,
                                row_height,
                                selected == Some(entry.app_id),
                                headers,
                            ) {
                                clicked = Some(entry.app_id);
                            }
                        }
                    });
            }
        });
    clicked
}

/// Whether a catalog app passes the active Home filters. Both filters must pass (AND). The lookups
/// are the ones [`DrydockApp::rebuild_repack_index`] / [`DrydockApp::rebuild_fix_index`] maintain.
pub(in crate::ui) fn catalog_matches_filters(
    entry: &CatalogApp,
    repack_filter: &RepackFilter,
    fix_filter: FixFilter,
    repackers_by_app: &std::collections::HashMap<u32, Vec<String>>,
    fix_flags_by_app: &std::collections::HashSet<u32>,
) -> bool {
    let repack_ok = match repack_filter {
        RepackFilter::Any => true,
        RepackFilter::AnyRepack => repackers_by_app.contains_key(&entry.app_id),
        RepackFilter::Repacker(name) => {
            let name = name.to_lowercase();
            repackers_by_app
                .get(&entry.app_id)
                .is_some_and(|list| list.iter().any(|entry| entry == &name))
        }
    };
    if !repack_ok {
        return false;
    }
    match fix_filter {
        FixFilter::Any => true,
        FixFilter::Available => fix_flags_by_app.contains(&entry.app_id),
    }
}

pub(in crate::ui) fn search_result_row(
    ui: &mut egui::Ui,
    entry: &CatalogApp,
    row_height: f32,
    selected: bool,
    headers: &HeaderResolver,
) -> bool {
    let (slot, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), row_height), Sense::click());
    // A list of results can be long; the rows scrolled out of view only take their space.
    if !ui.is_rect_visible(slot) {
        return false;
    }
    // The card fills the top of the slot; the bottom LIST_ROW_GAP is left empty so rows separate the
    // same way the Featured cards do. Keeping the allocated slot at `row_height` means callers and
    // `show_rows` still advance by exactly one row.
    // The card fills the whole slot; the gap between rows comes from the caller's `item_spacing.y`.
    let rect = slot;
    let hover = ui.ctx().animate_bool(response.id, response.hovered());
    // A persistent card (not just a hover tint) so the gap between rows actually reads — transparent
    // rows on a flat panel show no visible spacing however big the gap is.
    let fill = if selected {
        lerp_color(SURFACE_RAISED, ACCENT, 0.22)
    } else {
        lerp_color(SURFACE, SURFACE_RAISED, 0.35 + hover * 0.65)
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(8),
        fill,
        Stroke::new(
            1.0,
            lerp_color(BORDER, ACCENT, if selected { 0.6 } else { hover }),
        ),
        egui::StrokeKind::Inside,
    );

    let pad = 8.0;
    let img_h = (rect.height() - pad * 2.0).max(1.0);
    let img_w = img_h / STEAM_HEADER_ASPECT;
    let img_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + pad),
        Vec2::new(img_w, img_h),
    );
    // Only touch artwork for rows near the viewport; off-screen rows draw a neutral tile.
    if ui.clip_rect().expand(row_height * 8.0).intersects(slot) {
        // Cheap App-ID CDN guesses first (header → capsule → library) — most games render here with
        // no API call at all. The `appdetails`-resolved URL is appended only as a last resort and is
        // requested only when the guesses actually fail, so a browse/search never fires a burst of
        // `appdetails` calls that could trip Steam's per-IP rate limit.
        let guesses = steam_artwork_urls(entry.app_id);
        let resolved = headers.get(entry.app_id);
        let mut refs: Vec<&str> = guesses.iter().map(String::as_str).collect();
        if let Some(url) = resolved.as_deref() {
            refs.push(url);
        }
        // Cover-fit so a non-header aspect (a capsule fallback) fills the thumb with no bars.
        let all_failed = paint_remote_image_cover_multi(ui, img_rect, &refs, egui::CornerRadius::same(6));
        if all_failed {
            headers.request(entry.app_id);
        }
    } else {
        ui.painter()
            .rect_filled(img_rect, egui::CornerRadius::same(6), SURFACE);
    }

    // Clip text to the row so a very long name can never bleed into neighbours.
    let text_x = img_rect.right() + 12.0;
    let painter = ui.painter().with_clip_rect(rect);
    painter.text(
        egui::pos2(text_x, rect.center().y - 8.0),
        egui::Align2::LEFT_CENTER,
        &entry.name,
        FontId::proportional(14.0),
        TEXT,
    );
    painter.text(
        egui::pos2(text_x, rect.center().y + 9.0),
        egui::Align2::LEFT_CENTER,
        format!("APP {}", entry.app_id),
        FontId::proportional(10.0),
        MUTED,
    );

    response.clicked()
}

/// Whether an installed app is a real game worth surfacing in the Home library, rather than one of
/// Steam's own runtimes/redistributables that show up as installed "apps".
pub(in crate::ui) fn is_real_game(app_id: u32, name: &str) -> bool {
    // Steamworks Common Redistributables, Steam Linux Runtime(s), various Proton builds.
    const TOOL_APP_IDS: &[u32] = &[228_980, 1_070_560, 1_391_110, 1_628_350];
    if TOOL_APP_IDS.contains(&app_id) {
        return false;
    }
    let lower = name.to_lowercase();
    !(lower.contains("redistributable")
        || lower.contains("steam linux runtime")
        || lower.starts_with("proton"))
}

/// What a storefront capsule/hero click asks the Store page to do (applied after the feed borrow).
pub(in crate::ui) enum StoreAction {
    Details(u32),
    Activate(u32),
}

/// Borrowed presentation data for both live-feed capsules and catalogue-only Denuvo entries.
pub(in crate::ui) struct StoreCard<'a> {
    pub(in crate::ui) app_id: u32,
    pub(in crate::ui) name: &'a str,
    pub(in crate::ui) header_image_url: Option<&'a str>,
    pub(in crate::ui) selected: bool,
}

/// Both views consume the same filtered, ordered entries and expose the same details action.
pub(in crate::ui) fn store_games<'a>(
    ui: &mut egui::Ui,
    cards: impl IntoIterator<Item = StoreCard<'a>>,
    view: StoreView,
    headers: &HeaderResolver,
) -> Option<StoreAction> {
    match view {
        StoreView::Grid => store_game_grid(ui, cards, headers),
        StoreView::List => {
            let mut action = None;
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for card in cards {
                    ui.push_id(card.app_id, |ui| {
                        if let Some(hit) = store_list_row(ui, &card, headers) {
                            action = Some(hit);
                        }
                        ui.add_space(LIST_ROW_GAP);
                    });
                }
            });
            ui.add_space(24.0);
            action
        }
    }
}

impl<'a> From<&'a StoreCapsule> for StoreCard<'a> {
    fn from(capsule: &'a StoreCapsule) -> Self {
        Self {
            app_id: capsule.app_id,
            name: &capsule.name,
            header_image_url: Some(&capsule.header_image_url),
            selected: false,
        }
    }
}

/// One responsive grid for Featured, New Releases and Denuvo. The page's existing vertical scroll
/// owns overflow; offscreen cards reserve their space without painting or requesting artwork.
pub(in crate::ui) fn store_game_grid<'a>(
    ui: &mut egui::Ui,
    cards: impl IntoIterator<Item = StoreCard<'a>>,
    headers: &HeaderResolver,
) -> Option<StoreAction> {
    let cards: Vec<_> = cards.into_iter().collect();
    let gap = 16.0;
    let columns = ((ui.available_width() + gap) / (240.0 + gap))
        .floor()
        .clamp(1.0, 6.0) as usize;
    let width = (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
    let mut action = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        for row in cards.chunks(columns) {
            ui.horizontal_top(|ui| {
                for card in row {
                    ui.push_id(card.app_id, |ui| {
                        if let Some(hit) = store_game_card(ui, card, width, headers) {
                            action = Some(hit);
                        }
                    });
                }
            });
        }
    });
    ui.add_space(24.0);
    action
}

/// A store category with an accent selection, a visible focus state and a comfortable hit target.
pub(in crate::ui) fn store_subtab(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    store_selector(ui, label, active, 116.0)
}

/// The view controls belong to the catalogue section, below the category tabs and Featured hero.
pub(in crate::ui) fn store_section_heading(ui: &mut egui::Ui, title: &str, view: &mut StoreView) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(strong_font(26.0)).color(TEXT));
        ui.add_space(16.0);
        store_view_toggle(ui, view);
    });
    ui.add_space(12.0);
}

/// Draw the view icons directly so they do not depend on the product's font glyph coverage.
pub(in crate::ui) fn store_view_toggle(ui: &mut egui::Ui, view: &mut StoreView) -> egui::Response {
    ui.horizontal_top(|ui| {
        for (choice, label, tooltip) in [
            (StoreView::Grid, "Grid view", "Show game artwork in a grid"),
            (StoreView::List, "List view", "Show games in a compact list"),
        ] {
            let (response, color) = store_selection_frame(ui, label, *view == choice, Vec2::splat(40.0));
            let origin = response.rect.center() - Vec2::splat(8.0);
            match choice {
                StoreView::Grid => {
                    for row in 0..2 {
                        for column in 0..2 {
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    origin + Vec2::new(column as f32 * 10.0, row as f32 * 10.0),
                                    Vec2::splat(6.0),
                                ),
                                1,
                                color,
                            );
                        }
                    }
                }
                StoreView::List => {
                    for row in 0..3 {
                        let left = origin + Vec2::new(0.0, row as f32 * 6.0 + 2.0);
                        ui.painter().rect_filled(
                            egui::Rect::from_center_size(left + Vec2::splat(1.0), Vec2::splat(3.0)),
                            1,
                            color,
                        );
                        ui.painter().line_segment(
                            [left + Vec2::new(6.0, 1.0), left + Vec2::new(16.0, 1.0)],
                            Stroke::new(1.5, color),
                        );
                    }
                }
            }
            if response.on_hover_text(tooltip).clicked() {
                *view = choice;
            }
        }
    })
    .response
}

pub(in crate::ui) fn store_selector(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    min_width: f32,
) -> egui::Response {
    let font = if active {
        strong_font(14.0)
    } else {
        FontId::proportional(14.0)
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), TEXT);
    let size = Vec2::new((galley.size().x + 32.0).max(min_width), 40.0);
    let (response, color) = store_selection_frame(ui, label, active, size);
    ui.painter().text(
        response.rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font,
        color,
    );
    response
}

/// Shared tab/icon selection styling, including focus feedback and accessible selected state.
pub(in crate::ui) fn store_selection_frame(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    size: Vec2,
) -> (egui::Response, Color32) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, ui.is_enabled(), active, label)
    });
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let fill = if active {
        lerp_color(SURFACE, ACCENT, 0.12)
    } else {
        lerp_color(BACKGROUND, SURFACE_RAISED, hover)
    };
    let stroke = if active || response.has_focus() {
        Stroke::new(1.0, ACCENT)
    } else {
        Stroke::new(1.0, lerp_color(BORDER, ACCENT, hover * 0.5))
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(8),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let color = if active {
        ACCENT_SOFT
    } else {
        lerp_color(MUTED, TEXT, hover)
    };
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (response, color)
}

/// Featured artwork with a smooth scrim and bounded text, so bright art and long game names remain
/// readable. Reuses the existing cached header resolver for newer Steam artwork paths.
pub(in crate::ui) fn store_banner(
    ui: &mut egui::Ui,
    capsule: &StoreCapsule,
    rank: usize,
    activatable: bool,
    headers: &HeaderResolver,
) -> Option<StoreAction> {
    let mut action = None;
    let width = ui.available_width();
    let compact = width < 1000.0;
    let height = (width / STORE_HERO_ASPECT).clamp(280.0, 380.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let corner = egui::CornerRadius::same(12);
    // A feed capsule may be only 231×87. Prefer hero art, then the current resolved header's
    // double-resolution sibling; retain the feed art when sharper assets aren't available.
    let mut urls = Vec::new();
    artwork::push_variants(
        &mut urls,
        &format!(
            "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/library_hero.jpg",
            capsule.app_id
        ),
    );
    if let Some(header) = headers.get(capsule.app_id) {
        artwork::push_variants(&mut urls, &header);
    } else if ui.is_rect_visible(rect) && capsule.header_image_url.contains("capsule_231x87") {
        headers.request(capsule.app_id);
    }
    artwork::push_variants(&mut urls, &capsule.header_image_url);
    let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
    // Cover-fit (fill + crop) so any art fills the banner edge to edge instead of leaving bars.
    paint_remote_image_cover_multi_preview(ui, rect, &refs, corner, Some(&capsule.header_image_url));
    let response = ui.interact(rect, ui.id().with(("banner", capsule.app_id)), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &capsule.name));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, corner, scrim(if compact { 100 } else { 28 }));
    let fade_start = rect.left() + width * if compact { 0.55 } else { 0.36 };
    let fade_end = rect.right() - 12.0;
    painter.rect_filled(
        egui::Rect::from_min_max(rect.min, egui::pos2(fade_start, rect.bottom())),
        egui::CornerRadius {
            nw: 12,
            sw: 12,
            ne: 0,
            se: 0,
        },
        scrim(230),
    );
    // Interpolated vertex colours avoid the visible bands of a stack of translucent strips.
    let mut fade = egui::Mesh::default();
    fade.colored_vertex(egui::pos2(fade_start, rect.top()), scrim(230));
    fade.colored_vertex(egui::pos2(fade_end, rect.top()), scrim(0));
    fade.colored_vertex(egui::pos2(fade_end, rect.bottom()), scrim(0));
    fade.colored_vertex(egui::pos2(fade_start, rect.bottom()), scrim(230));
    fade.add_triangle(0, 1, 2);
    fade.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(fade));
    painter.rect_stroke(
        rect,
        corner,
        Stroke::new(1.0, lerp_color(BORDER, ACCENT, hover)),
        egui::StrokeKind::Inside,
    );
    let padding = if compact { 24.0 } else { 36.0 };
    let left = rect.left() + padding;
    // Rank + Activatable eyebrow line.
    let mut eyebrow = format!("#{rank} TOP SELLER");
    if activatable {
        eyebrow.push_str(branded!(upper "   ·   ACTIVATABLE IN {product}"));
    }
    painter.text(
        egui::pos2(left, rect.top() + padding),
        egui::Align2::LEFT_TOP,
        eyebrow,
        strong_font(12.0),
        ACCENT_SOFT,
    );
    let text_width = if compact {
        width - padding * 2.0
    } else {
        (width * 0.48).min(680.0)
    };
    let title_size = if compact { 32.0 } else { 56.0 };
    let title_top = rect.top() + padding + 28.0;
    let title_height = rect.bottom() - padding - 42.0 - 42.0 - title_top;
    let display_name = if compact {
        capsule.name.clone()
    } else {
        capsule.name.replacen(": ", ":\n", 1)
    };
    let mut title = egui::text::LayoutJob::simple(display_name, strong_font(title_size), TEXT, text_width);
    title.wrap.max_rows = (title_height / (title_size * 1.25)).floor().clamp(1.0, 3.0) as usize;
    let title = painter.layout_job(title);
    let elided = title.elided;
    painter.galley(egui::pos2(left, title_top), title, TEXT);
    painter.text(
        egui::pos2(left, rect.bottom() - padding - 68.0),
        egui::Align2::LEFT_TOP,
        BRAND.tagline,
        FontId::proportional(if compact { 14.0 } else { 17.0 }),
        TEXT,
    );
    if elided {
        response.clone().on_hover_text(&capsule.name);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        action = Some(StoreAction::Details(capsule.app_id));
    }
    // The CTA button, anchored bottom-left.
    let (label, primary) = if activatable {
        (branded!(upper "ACTIVATE IN {product}"), true)
    } else {
        ("VIEW IN STORE", false)
    };
    let btn_w = if activatable { 200.0 } else { 168.0 };
    let btn_rect = egui::Rect::from_min_size(
        egui::pos2(left, rect.bottom() - padding - 42.0),
        Vec2::new(btn_w, 42.0),
    );
    let button = if primary {
        ui.put(btn_rect, success_button(label).min_size(btn_rect.size()))
    } else {
        ui.put(btn_rect, primary_button(label).min_size(btn_rect.size()))
    };
    if button.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        action = Some(if activatable {
            StoreAction::Activate(capsule.app_id)
        } else {
            StoreAction::Details(capsule.app_id)
        });
    }
    // `ui.put` positions the CTA inside the banner; subsequent content must follow the full banner.
    ui.advance_cursor_after_rect(rect);
    action
}

/// An artwork-led Store card. Its whole surface opens the same details page as the old row;
/// only the existing details action is exposed. Portrait art gives the grid a stronger composition.
pub(in crate::ui) fn store_game_card(
    ui: &mut egui::Ui,
    card: &StoreCard<'_>,
    width: f32,
    headers: &HeaderResolver,
) -> Option<StoreAction> {
    let image_height = width * 0.9;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, image_height + 114.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), card.name));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let corner = egui::CornerRadius::same(10);
    let fill = if card.selected {
        lerp_color(SURFACE, ACCENT_DEEP, 0.2)
    } else {
        lerp_color(SURFACE, SURFACE_RAISED, hover)
    };
    let border = if card.selected {
        ACCENT
    } else {
        lerp_color(BORDER, ACCENT, hover)
    };
    ui.painter().rect_filled(rect, corner, fill);
    let artwork = egui::Rect::from_min_size(rect.min, Vec2::new(width, image_height));
    // Cards use standard-size portrait/header assets; optional _2x requests belong to the hero.
    let resolved = headers.get(card.app_id);
    let urls = artwork::card_urls(card.app_id, resolved.as_deref(), card.header_image_url);
    let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
    let image_corner = egui::CornerRadius {
        nw: 10,
        ne: 10,
        sw: 0,
        se: 0,
    };
    if paint_remote_image_cover_multi_preview(ui, artwork, &refs, image_corner, card.header_image_url) {
        headers.request(card.app_id);
    }
    let painter = ui.painter().with_clip_rect(rect);
    let mut title =
        egui::text::LayoutJob::simple(card.name.to_owned(), strong_font(17.0), TEXT, width - 28.0);
    title.wrap.max_rows = 2;
    let title = painter.layout_job(title);
    let elided = title.elided;
    painter.galley(
        egui::pos2(rect.left() + 14.0, artwork.bottom() + 13.0),
        title,
        TEXT,
    );
    let footer = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 14.0, rect.bottom() - 48.0),
        egui::pos2(rect.right() - 14.0, rect.bottom() - 12.0),
    );
    painter.rect(
        footer,
        6,
        lerp_color(INPUT_FILL, SURFACE, hover),
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    painter.text(
        footer.left_center() + Vec2::new(12.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "VIEW GAME",
        FontId::proportional(13.0),
        TEXT,
    );
    let arrow = footer.right_center() - Vec2::new(15.0, 0.0);
    painter.add(egui::Shape::line(
        vec![
            arrow + Vec2::new(-3.0, -4.0),
            arrow + Vec2::new(1.0, 0.0),
            arrow + Vec2::new(-3.0, 4.0),
        ],
        Stroke::new(1.5, lerp_color(TEXT, ACCENT_SOFT, hover)),
    ));
    painter.rect_stroke(rect, corner, Stroke::new(1.0, border), egui::StrokeKind::Inside);
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let clicked = response.clicked();
    if card.header_image_url.is_none() {
        // Catalogue rows previously showed the App ID; retain that information on hover.
        response.on_hover_text(format!("{}\nAPP {}", card.name, card.app_id));
    } else if elided {
        response.on_hover_text(card.name);
    }
    ui.advance_cursor_after_rect(rect);
    clicked.then_some(StoreAction::Details(card.app_id))
}

/// Height of a Steam-style list row (thumbnail + title + meta + a right-hand control).
pub(in crate::ui) const LIST_ROW_HEIGHT: f32 = 62.0;
/// Transparent gap baked below each row so a visible space always separates the cards, independent
/// of layout item-spacing (which the right-hand `ui.put` control otherwise swallows).
pub(in crate::ui) const LIST_ROW_GAP: f32 = 5.0;

/// The previous Store list layout: a landscape thumbnail, bounded title and VIEW control.
/// Catalogue-only entries retain their App ID and selection; invisible rows do not request art.
pub(in crate::ui) fn store_list_row(
    ui: &mut egui::Ui,
    card: &StoreCard<'_>,
    headers: &HeaderResolver,
) -> Option<StoreAction> {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), LIST_ROW_HEIGHT), Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), card.name));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    ui.painter().rect(
        rect,
        8,
        lerp_color(SURFACE, SURFACE_RAISED, 0.35 + hover * 0.65),
        Stroke::new(
            1.0,
            if card.selected {
                ACCENT
            } else {
                lerp_color(BORDER, ACCENT, hover)
            },
        ),
        egui::StrokeKind::Inside,
    );
    let image_height = LIST_ROW_HEIGHT - 16.0;
    let thumb = egui::Rect::from_min_size(
        rect.min + Vec2::splat(8.0),
        Vec2::new(image_height / STEAM_HEADER_ASPECT, image_height),
    );
    let fallback = steam_artwork_urls(card.app_id);
    let resolved = headers.get(card.app_id);
    let mut refs: Vec<&str> = card.header_image_url.into_iter().collect();
    refs.extend(fallback.iter().map(String::as_str));
    refs.extend(resolved.as_deref());
    if paint_remote_image_cover_multi(ui, thumb, &refs, egui::CornerRadius::same(4)) {
        headers.request(card.app_id);
    }
    let button_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 96.0, rect.center().y - 16.0),
        Vec2::new(84.0, 32.0),
    );
    let text_left = thumb.right() + 16.0;
    let text_width = (button_rect.left() - text_left - 12.0).max(1.0);
    let mut title = egui::text::LayoutJob::simple(card.name.to_owned(), strong_font(15.0), TEXT, text_width);
    title.wrap.max_rows = 1;
    let title = ui.painter().layout_job(title);
    let elided = title.elided;
    let has_meta = card.header_image_url.is_none();
    let title_y = if has_meta {
        rect.center().y - 18.0
    } else {
        rect.center().y - title.size().y / 2.0
    };
    ui.painter().galley(egui::pos2(text_left, title_y), title, TEXT);
    if has_meta {
        ui.painter().text(
            egui::pos2(text_left, rect.center().y + 9.0),
            egui::Align2::LEFT_CENTER,
            format!("APP {}", card.app_id),
            FontId::proportional(11.0),
            MUTED,
        );
    }
    let button_clicked = ui
        .put(button_rect, ghost_button("VIEW").min_size(button_rect.size()))
        .clicked();
    let clicked = response.clicked() || button_clicked;
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if elided {
        response.on_hover_text(card.name);
    }
    ui.advance_cursor_after_rect(rect);
    clicked.then_some(StoreAction::Details(card.app_id))
}

/// Runs `contents` inside a fixed-height row slot (`LIST_ROW_HEIGHT`); the caller adds the gap below.
pub(in crate::ui) fn list_row_slot(ui: &mut egui::Ui, width: f32, contents: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, LIST_ROW_HEIGHT),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(width);
            contents(ui);
        },
    );
}
