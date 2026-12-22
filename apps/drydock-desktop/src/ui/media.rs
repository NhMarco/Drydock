use super::*;

/// A screenshot-carousel navigation button that paints a chevron and hovers.
/// A polished screenshot gallery: one large main image with subtle translucent circular arrows and
/// an index badge overlaid on it, plus a clickable thumbnail filmstrip below. Returns the
/// (possibly changed) index. The caller guarantees `screenshots` is non-empty.
pub(in crate::ui) fn screenshot_gallery(ui: &mut egui::Ui, screenshots: &[String], index: usize) -> usize {
    let count = screenshots.len();
    let mut new_index = index.min(count - 1);
    let corner = egui::CornerRadius::same(16);

    // Main image spans the full column width at a native 16:9 frame, filled edge-to-edge (cover) so
    // no letterbox bars ever appear. Overlay controls sit on top of it.
    let full_width = ui.available_width();
    let image_h = full_width * 0.5625;
    let (image_rect, _) = ui.allocate_exact_size(Vec2::new(full_width, image_h), Sense::hover());
    paint_remote_image_cover(ui, image_rect, &screenshots[new_index], corner);

    if count > 1 {
        let radius = 20.0;
        let cy = image_rect.center().y;
        if overlay_arrow(
            ui,
            egui::pos2(image_rect.left() + radius + 16.0, cy),
            radius,
            false,
        ) {
            new_index = if new_index == 0 { count - 1 } else { new_index - 1 };
        }
        if overlay_arrow(
            ui,
            egui::pos2(image_rect.right() - radius - 16.0, cy),
            radius,
            true,
        ) {
            new_index = (new_index + 1) % count;
        }

        // A rounded "current / total" badge tucked into the image's bottom-right corner.
        let galley = ui.painter().layout_no_wrap(
            format!("{} / {count}", new_index + 1),
            FontId::proportional(11.0),
            TEXT,
        );
        let badge_size = galley.size() + Vec2::new(20.0, 10.0);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(
                image_rect.right() - 12.0 - badge_size.x,
                image_rect.bottom() - 12.0 - badge_size.y,
            ),
            badge_size,
        );
        ui.painter()
            .rect_filled(badge_rect, egui::CornerRadius::same(255), scrim(170));
        ui.painter()
            .galley(badge_rect.center() - galley.size() * 0.5, galley, TEXT);

        // Thumbnail filmstrip: scroll horizontally, click to jump, active one ringed in violet.
        ui.add_space(10.0);
        let thumb_h = 58.0;
        let thumb_w = thumb_h / 0.5625;
        let thumb_corner = egui::CornerRadius::same(8);
        egui::ScrollArea::horizontal()
            .id_salt("screenshot_strip")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for (i, url) in screenshots.iter().enumerate() {
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(thumb_w, thumb_h), Sense::click());
                        paint_remote_image_cover(ui, rect, url, thumb_corner);
                        if i == new_index {
                            ui.painter().rect_stroke(
                                rect,
                                thumb_corner,
                                Stroke::new(2.0, ACCENT),
                                egui::StrokeKind::Inside,
                            );
                        } else {
                            // Dim the ones you're not viewing; lift the dimming on hover.
                            let dim = if response.hovered() { 25 } else { 105 };
                            ui.painter().rect_filled(rect, thumb_corner, scrim(dim));
                            if response.hovered() {
                                ui.painter().rect_stroke(
                                    rect,
                                    thumb_corner,
                                    Stroke::new(1.5, lerp_color(BORDER, ACCENT, 0.6)),
                                    egui::StrokeKind::Inside,
                                );
                            }
                        }
                        if response.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if response.clicked() {
                            new_index = i;
                        }
                    }
                });
            });
    }

    new_index
}

/// A small translucent circular navigation button overlaid on a screenshot edge. Returns whether
/// it was clicked.
pub(in crate::ui) fn overlay_arrow(
    ui: &mut egui::Ui,
    center: egui::Pos2,
    radius: f32,
    forward: bool,
) -> bool {
    let rect = egui::Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let response = ui.interact(rect, ui.id().with(("ss_arrow", forward)), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            if forward {
                "Next screenshot"
            } else {
                "Previous screenshot"
            },
        )
    });
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    ui.painter()
        .circle_filled(center, radius, scrim((150.0 + 80.0 * hover) as u8));
    ui.painter().circle_stroke(
        center,
        radius,
        Stroke::new(
            if response.has_focus() { 2.0 } else { 1.0 },
            lerp_color(text_alpha(45), ACCENT, hover),
        ),
    );
    let dx = if forward { 3.5 } else { -3.5 };
    ui.painter().add(egui::Shape::line(
        vec![
            egui::pos2(center.x - dx, center.y - 7.0),
            egui::pos2(center.x + dx, center.y),
            egui::pos2(center.x - dx, center.y + 7.0),
        ],
        Stroke::new(2.2, TEXT),
    ));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// One search-result row: a small Steam header thumbnail on the left, then the game name and App
/// ID stacked. Returns true when clicked. Called only for on-screen rows (via `show_rows`), so a
/// thumbnail is only ever fetched for a visible result.
/// One app's resolved header state in the [`HeaderResolver`] map.
pub(in crate::ui) enum HeaderSlot {
    /// A resolution is in flight (or queued) — don't enqueue it again.
    Pending,
    /// The real `header_image` URL from Steam's `appdetails`.
    Resolved(String),
    /// Disk-only lookup, including misses. Online requests ignore this entry.
    Offline(Option<String>),
    /// `appdetails` had no usable header or failed transiently; retried after [`HEADER_RETRY_TTL`].
    Failed(Instant),
}

pub(in crate::ui) const HEADER_RETRY_TTL: Duration = Duration::from_secs(300);

/// How many resolver threads run in parallel. Each pulls App IDs off the shared queue and calls
/// `appdetails`; the store's token-bucket limiter still caps the aggregate request rate, so this only
/// governs how many can be in flight at once (a small burst resolves together instead of one-by-one).
pub(in crate::ui) const HEADER_RESOLVER_WORKERS: usize = 4;

/// Upper bound on queued-but-unstarted header resolutions.
///
/// Scrolling a long list fast used to enqueue every row whose CDN guess failed — hundreds of App IDs,
/// which at the store's sustained refill rate meant ten-plus minutes of `appdetails` traffic that kept
/// running long after the user had left the page. The queue is now a bounded *most-recently-requested*
/// window: a push past the cap drops the oldest entry, because the oldest request is the one least
/// likely to still be on screen.
pub(in crate::ui) const HEADER_RESOLVER_QUEUE_LIMIT: usize = 48;

/// Resolves a catalog row's real header art on demand.
///
/// The App-ID-derived CDN URLs ([`steam_artwork_urls`]) 404 for titles Steam migrated to hashed
/// `store_item_assets` paths, so those rows would otherwise show a blank tile. This asks Steam's
/// `appdetails` for the current `header_image` — one lightweight request per app, cached on disk for
/// two weeks (see [`SteamStoreClient::header_image`]). Resolution is only ever requested for rows
/// whose cheap CDN guesses failed, runs on a small pool of background workers so several resolve in
/// parallel, and never blocks the render thread, which only reads the cached result.
#[derive(Clone)]
pub(in crate::ui) struct HeaderResolver {
    pub(in crate::ui) cache_directory: PathBuf,
    pub(in crate::ui) online: Arc<AtomicBool>,
    pub(in crate::ui) slots: Arc<Mutex<HashMap<u32, HeaderSlot>>>,
    pub(in crate::ui) queue: Arc<(Mutex<std::collections::VecDeque<u32>>, std::sync::Condvar)>,
}

impl HeaderResolver {
    pub(in crate::ui) fn new(cache_directory: PathBuf, ctx: egui::Context) -> Self {
        let online = Arc::new(AtomicBool::new(true));
        let slots: Arc<Mutex<HashMap<u32, HeaderSlot>>> = Arc::new(Mutex::new(HashMap::new()));
        let queue: Arc<(Mutex<std::collections::VecDeque<u32>>, std::sync::Condvar)> = Arc::new((
            Mutex::new(std::collections::VecDeque::new()),
            std::sync::Condvar::new(),
        ));
        for _ in 0..HEADER_RESOLVER_WORKERS {
            let worker_slots = Arc::clone(&slots);
            let worker_queue = Arc::clone(&queue);
            let worker_online = Arc::clone(&online);
            let cache_directory = cache_directory.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let Ok(client) = SteamStoreClient::new(&cache_directory) else {
                    return;
                };
                loop {
                    // Take the next queued App ID, waiting on the condvar while the queue is empty.
                    let app_id = {
                        let (lock, cvar) = &*worker_queue;
                        let mut queue = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        while queue.is_empty() {
                            queue = cvar
                                .wait(queue)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        queue.pop_front().expect("queue non-empty after wait")
                    };
                    if !worker_online.load(Ordering::Relaxed) {
                        if let Ok(mut map) = worker_slots.lock() {
                            map.remove(&app_id);
                        }
                        continue;
                    }
                    // The network call happens outside every lock, so the workers actually overlap
                    // (bounded only by the store's shared request limiter).
                    let slot = match client.header_image(app_id) {
                        Ok(url) => HeaderSlot::Resolved(url),
                        Err(_) => HeaderSlot::Failed(Instant::now()),
                    };
                    if let Ok(mut map) = worker_slots.lock() {
                        map.insert(app_id, slot);
                    }
                    // Wake the UI so freshly-resolved art paints even when the window is unfocused.
                    ctx.request_repaint();
                }
            });
        }
        Self {
            slots,
            queue,
            online,
            cache_directory,
        }
    }

    /// The resolved header URL if one is already known — never triggers a request. Returns `None`
    /// while unknown, pending, or failed.
    pub(in crate::ui) fn get(&self, app_id: u32) -> Option<String> {
        let map = self.slots.lock().ok()?;
        match map.get(&app_id) {
            Some(HeaderSlot::Resolved(url)) => Some(url.clone()),
            _ if self.online.load(Ordering::Relaxed) => None,
            Some(HeaderSlot::Offline(url)) => url.clone(),
            _ => {
                drop(map);
                let url = SteamStoreClient::cached_header(&self.cache_directory, app_id);
                self.slots
                    .lock()
                    .ok()?
                    .insert(app_id, HeaderSlot::Offline(url.clone()));
                url
            }
        }
    }

    /// Enqueues a one-off background resolution the first time an app is requested. A no-op once the
    /// app is pending, resolved, or known-failed, so it is safe to call every frame. Only rows whose
    /// cheap CDN guesses fail, and the visible hero with a low-resolution feed image, call this.
    /// The existing store limiter bounds `appdetails` traffic.
    ///
    /// The queue is capped at [`HEADER_RESOLVER_QUEUE_LIMIT`]; a request that overflows it evicts the
    /// oldest pending App ID (and its `Pending` marker, so it can be asked for again if still
    /// visible). Scrolling therefore keeps the work focused on what the user is actually looking at
    /// instead of working through a long backlog of rows that have scrolled away.
    pub(in crate::ui) fn request(&self, app_id: u32) {
        if !self.online.load(Ordering::Relaxed) {
            return;
        }
        let Ok(mut map) = self.slots.lock() else {
            return;
        };
        match map.get(&app_id) {
            Some(HeaderSlot::Pending | HeaderSlot::Resolved(_)) => return,
            Some(HeaderSlot::Failed(at)) if at.elapsed() < HEADER_RETRY_TTL => return,
            _ => {}
        }
        map.insert(app_id, HeaderSlot::Pending);
        drop(map);
        let (lock, cvar) = &*self.queue;
        if let Ok(mut queue) = lock.lock() {
            queue.push_back(app_id);
            while queue.len() > HEADER_RESOLVER_QUEUE_LIMIT {
                if let Some(dropped) = queue.pop_front()
                    && let Ok(mut map) = self.slots.lock()
                {
                    // Forget the marker too: the row may come back into view and should then be
                    // re-requested rather than staying `Pending` forever.
                    map.remove(&dropped);
                }
            }
            cvar.notify_one();
        }
    }

    /// Drops everything still waiting to be resolved, e.g. when the user leaves a long list.
    ///
    /// Work already in flight finishes (it is one cheap request), but the backlog does not outlive the
    /// page that created it.
    pub(in crate::ui) fn cancel_pending(&self) {
        let (lock, _) = &*self.queue;
        let Ok(mut queue) = lock.lock() else {
            return;
        };
        let dropped: Vec<u32> = queue.drain(..).collect();
        drop(queue);
        if let Ok(mut map) = self.slots.lock() {
            for app_id in dropped {
                map.remove(&app_id);
            }
        }
    }

    pub(in crate::ui) fn clear(&self) {
        let (lock, _) = &*self.queue;
        if let Ok(mut queue) = lock.lock() {
            queue.clear();
        }
        if let Ok(mut map) = self.slots.lock() {
            map.clear();
        }
    }
}

/// Paints a remote image into `rect`. Returns true if the image failed to load, so callers
/// can try to resolve a better URL.
pub(in crate::ui) fn paint_remote_image(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    uri: &str,
    corner: egui::CornerRadius,
    fallback: &str,
) -> bool {
    ui.painter().rect_filled(rect, corner, SURFACE);
    let texture = ui.ctx().try_load_texture(
        uri,
        egui::TextureOptions::LINEAR,
        egui::load::SizeHint::Width(rect.width().max(1.0) as u32),
    );
    match texture {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            ui.put(
                rect,
                egui::Image::from_texture(texture)
                    .fit_to_exact_size(rect.size())
                    .corner_radius(corner),
            );
            false
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            // No spinner — the neutral tile stays until the art loads in the background.
            false
        }
        Err(_) => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                fallback,
                FontId::monospace(11.0),
                MUTED,
            );
            true
        }
    }
}

/// Paints a remote image so it *covers* `rect` — scaled up until it fills the whole rectangle, with
/// any overflow cropped (via a centred UV window) rather than letterboxed. Keeps the rounded corners.
/// Used for the screenshot carousel so the preview never shows side/top bars regardless of the
/// image's exact aspect ratio.
pub(in crate::ui) fn paint_remote_image_cover(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    uri: &str,
    corner: egui::CornerRadius,
) {
    ui.painter().rect_filled(rect, corner, SURFACE);
    let texture = ui.ctx().try_load_texture(
        uri,
        egui::TextureOptions::LINEAR,
        egui::load::SizeHint::Width(rect.width().max(1.0) as u32),
    );
    match texture {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            let img = texture.size;
            let img_aspect = if img.y > 0.0 { img.x / img.y } else { 1.0 };
            let rect_aspect = rect.height().max(1.0).recip() * rect.width();
            // Crop the dimension that would otherwise overflow, centred, so the visible window's
            // aspect matches the rect exactly — no distortion, no bars.
            let uv = if rect_aspect > img_aspect {
                let h = (img_aspect / rect_aspect).clamp(0.0, 1.0);
                egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - h) / 2.0), egui::pos2(1.0, (1.0 + h) / 2.0))
            } else {
                let w = (rect_aspect / img_aspect).clamp(0.0, 1.0);
                egui::Rect::from_min_max(egui::pos2((1.0 - w) / 2.0, 0.0), egui::pos2((1.0 + w) / 2.0, 1.0))
            };
            ui.put(
                rect,
                egui::Image::from_texture(texture)
                    .uv(uv)
                    .fit_to_exact_size(rect.size())
                    .maintain_aspect_ratio(false)
                    .corner_radius(corner),
            );
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            // No spinner — the neutral tile stays until the screenshot loads in the background.
        }
        Err(_) => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "SCREENSHOT UNAVAILABLE",
                FontId::monospace(11.0),
                MUTED,
            );
        }
    }
}

/// Like [`paint_remote_image_cover`] but tries several URIs in order, advancing to the next only when
/// one definitively fails to load. Cover-fills the rect (no letterbox bars) — used for the Downloads
/// banner, where the card is much wider than the source art.
pub(in crate::ui) fn paint_remote_image_cover_multi(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    uris: &[&str],
    corner: egui::CornerRadius,
) -> bool {
    paint_remote_image_cover_multi_preview(ui, rect, uris, corner, None)
}

/// Keep the feed thumbnail visible while sharper Store artwork loads. Existing callers preserve
/// their neutral loading tile; only the Store supplies a preview through the same cached loader.
pub(in crate::ui) fn paint_remote_image_cover_multi_preview(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    uris: &[&str],
    corner: egui::CornerRadius,
    preview: Option<&str>,
) -> bool {
    ui.painter().rect_filled(rect, corner, SURFACE);
    for (index, uri) in uris.iter().enumerate() {
        let is_last = index + 1 == uris.len();
        let texture = ui.ctx().try_load_texture(
            uri,
            egui::TextureOptions::LINEAR,
            egui::load::SizeHint::Width(rect.width().max(1.0) as u32),
        );
        match texture {
            Ok(egui::load::TexturePoll::Ready { texture }) => {
                let img = texture.size;
                let img_aspect = if img.y > 0.0 { img.x / img.y } else { 1.0 };
                let rect_aspect = rect.height().max(1.0).recip() * rect.width();
                let uv = if rect_aspect > img_aspect {
                    let h = (img_aspect / rect_aspect).clamp(0.0, 1.0);
                    egui::Rect::from_min_max(
                        egui::pos2(0.0, (1.0 - h) / 2.0),
                        egui::pos2(1.0, (1.0 + h) / 2.0),
                    )
                } else {
                    let w = (rect_aspect / img_aspect).clamp(0.0, 1.0);
                    egui::Rect::from_min_max(
                        egui::pos2((1.0 - w) / 2.0, 0.0),
                        egui::pos2((1.0 + w) / 2.0, 1.0),
                    )
                };
                ui.put(
                    rect,
                    egui::Image::from_texture(texture)
                        .uv(uv)
                        .fit_to_exact_size(rect.size())
                        .maintain_aspect_ratio(false)
                        .corner_radius(corner),
                );
                return false;
            }
            Ok(egui::load::TexturePoll::Pending { .. }) => {
                // A disk miss stays pending while offline so it can be retried after reconnecting.
                if !is_last && crate::image_cache::is_offline(ui.ctx()) {
                    continue;
                }
                if let Some(preview) = preview.filter(|uri| uri.starts_with("https://")) {
                    paint_remote_image_cover_multi(ui, rect, &[preview], corner);
                }
                // No spinner — the preview/neutral tile stays until the art loads in the background.
                return false;
            }
            Err(_) if !is_last => {}
            Err(_) => {
                if let Some(preview) = preview.filter(|uri| uri.starts_with("https://")) {
                    paint_remote_image_cover_multi(ui, rect, &[preview], corner);
                }
                return true;
            }
        }
    }
    true
}

/// The Steam artwork URLs to try for an app, in order of preference. Steam has no single image that
/// exists for every app — some (unreleased titles, soundtracks, some DLC) are missing the classic
/// `header.jpg` but do have a capsule or a portrait library image — so the caller falls through the
/// list until one loads. Every entry is a real, per-app CDN path when it exists.
pub(in crate::ui) fn steam_artwork_urls(app_id: u32) -> [String; 5] {
    let base = "https://cdn.cloudflare.steamstatic.com/steam/apps";
    [
        format!("{base}/{app_id}/header.jpg"),
        // Newer / unreleased titles often have only the wide hero art on the CDN (header.jpg and the
        // capsules 404), so try it before the capsules — otherwise the library shows a blank tile.
        format!("{base}/{app_id}/library_hero.jpg"),
        format!("{base}/{app_id}/capsule_616x353.jpg"),
        format!("{base}/{app_id}/capsule_231x87.jpg"),
        format!("{base}/{app_id}/library_600x900.jpg"),
    ]
}
