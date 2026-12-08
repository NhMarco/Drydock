use super::*;

/// One choice in the source picker: a radio mark, the source's name and a line about its state.
pub(in crate::ui) fn source_option(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    note: &str,
    tone: NoteTone,
    enabled: bool,
) -> egui::Response {
    let width = ui.available_width();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 54.0), sense);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, enabled, selected, label));
    let hover = if enabled {
        ui.ctx()
            .animate_bool(response.id, response.hovered() || response.has_focus())
    } else {
        0.0
    };
    let painter = ui.painter().with_clip_rect(rect);
    let fill = if selected {
        lerp_color(SURFACE, ACCENT, 0.12)
    } else {
        lerp_color(INPUT_FILL, SURFACE_RAISED, hover)
    };
    let stroke = if selected {
        ACCENT
    } else {
        lerp_color(BORDER, ACCENT, hover * 0.6)
    };
    painter.rect(rect, 8, fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    if enabled && response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            9,
            Stroke::new(1.5, ACCENT_SOFT),
            egui::StrokeKind::Outside,
        );
    }
    let mark = egui::pos2(rect.left() + 22.0, rect.center().y);
    painter.circle_stroke(mark, 7.0, Stroke::new(1.5, if selected { ACCENT } else { MUTED }));
    if selected {
        painter.circle_filled(mark, 3.5, ACCENT);
    }
    let text = if enabled { TEXT } else { MUTED };
    painter.text(
        egui::pos2(rect.left() + 42.0, rect.top() + 18.0),
        egui::Align2::LEFT_CENTER,
        label,
        strong_font(13.0),
        text,
    );
    let note_color = match tone {
        _ if !enabled => MUTED,
        NoteTone::Current => VERDIGRIS,
        NoteTone::Outdated => AMBER,
        NoteTone::Neutral => MUTED,
    };
    painter.text(
        egui::pos2(rect.left() + 42.0, rect.top() + 37.0),
        egui::Align2::LEFT_CENTER,
        note,
        FontId::proportional(11.5),
        note_color,
    );
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// A top-nav link tab: title-case label, brightening on hover, with an accent underline when it is
/// the active page. Sized to its text so the nav packs tightly without wasting the bar.
pub(in crate::ui) fn nav_link(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let total_w = ui.ctx().content_rect().width();
    let narrow = total_w < 920.0;
    let compact = total_w < 1100.0;
    let size = if narrow {
        11.0
    } else if compact {
        11.5
    } else {
        14.0
    };
    let font = if active {
        strong_font(size)
    } else {
        FontId::proportional(size)
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, TEXT);
    let padding = Vec2::new(if narrow { 6.0 } else { 11.0 }, 0.0);
    let size = Vec2::new(galley.size().x + padding.x * 2.0, TOP_NAV_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let color = if active {
        TEXT
    } else {
        lerp_color(MUTED, TEXT, hover)
    };
    let text_pos = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text_pos, galley, color);
    // The active underline (and a faint hover hint) sit on the bar's bottom edge.
    let underline = if active {
        ACCENT
    } else if response.has_focus() {
        ACCENT_SOFT
    } else {
        BORDER.gamma_multiply(hover)
    };
    ui.painter().line_segment(
        [
            egui::pos2(rect.left() + 6.0, rect.bottom() - 2.0),
            egui::pos2(rect.right() - 6.0, rect.bottom() - 2.0),
        ],
        Stroke::new(2.0, underline),
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// One destination in the side navigation: a full-width row, the active one filled with the deep
/// accent and marked by a bar at its left edge, the others lighting up on hover.
pub(in crate::ui) fn side_nav_entry(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 38.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let fill = if active {
        lerp_color(SIDEBAR_FILL, ACCENT_DEEP, 0.55)
    } else {
        lerp_color(SIDEBAR_FILL, SURFACE_RAISED, hover)
    };
    ui.painter().rect_filled(rect, egui::CornerRadius::same(8), fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(8),
            Stroke::new(1.5, ACCENT_SOFT),
            egui::StrokeKind::Inside,
        );
    }
    if active {
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + 9.0),
            Vec2::new(3.0, rect.height() - 18.0),
        );
        ui.painter().rect_filled(bar, egui::CornerRadius::same(2), ACCENT);
    }
    let color = if active {
        TEXT
    } else {
        lerp_color(MUTED, TEXT, hover)
    };
    ui.painter().text(
        egui::pos2(rect.left() + 18.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.0),
        color,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// The card a modal dialog sits on (About, the update prompt).
pub(in crate::ui) fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(16)
        .inner_margin(28)
}

/// A left-arrow back button used to return from a detail page to the list it was opened from.
pub(in crate::ui) fn back_button(ui: &mut egui::Ui, tooltip: &str) -> egui::Response {
    let size = Vec2::new(34.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tooltip));
    let hover = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || response.has_focus());
    let fill = lerp_color(SURFACE, SURFACE_RAISED, hover);
    let stroke = Stroke::new(
        if response.has_focus() { 1.5 } else { 1.0 },
        lerp_color(BORDER, ACCENT, hover),
    );
    ui.painter().rect(rect, 9, fill, stroke, egui::StrokeKind::Inside);
    let center = rect.center();
    let color = lerp_color(MUTED, TEXT, hover);
    let dx = 4.0;
    ui.painter().add(egui::Shape::line(
        vec![
            egui::pos2(center.x + dx, center.y - 8.0),
            egui::pos2(center.x - dx, center.y),
            egui::pos2(center.x + dx, center.y + 8.0),
        ],
        Stroke::new(2.2, color),
    ));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(tooltip)
}

/// Visual weight of a [`PillButton`].
#[derive(Clone, Copy)]
pub(in crate::ui) enum ButtonKind {
    Primary,
    Ghost,
    Success,
}

/// Shared paint values keep ordinary and split buttons consistent without touching their actions.
pub(in crate::ui) fn button_visuals(
    kind: ButtonKind,
    enabled: bool,
    hover: f32,
) -> (Color32, Stroke, Color32) {
    let (fill, stroke, text) = match kind {
        ButtonKind::Primary => (lerp_color(ACCENT, ACCENT_SOFT, hover), Stroke::NONE, BACKGROUND),
        ButtonKind::Ghost => (
            lerp_color(INPUT_FILL, SURFACE_RAISED, hover),
            Stroke::new(1.0, lerp_color(BORDER, ACCENT, hover)),
            TEXT,
        ),
        ButtonKind::Success => (
            lerp_color(VERDIGRIS, VERDIGRIS_HOVER, hover),
            Stroke::NONE,
            ON_VERDIGRIS,
        ),
    };
    if enabled {
        (fill, stroke, text)
    } else {
        (
            lerp_color(fill, BACKGROUND, 0.45),
            Stroke::new(stroke.width, lerp_color(stroke.color, BACKGROUND, 0.5)),
            MUTED,
        )
    }
}

/// A rounded button that animates its fill/stroke on hover. Implements [`egui::Widget`]
/// so every existing `add`, `add_enabled`, and `add_sized` call site keeps working.
pub(in crate::ui) struct PillButton {
    pub(in crate::ui) label: String,
    pub(in crate::ui) kind: ButtonKind,
    pub(in crate::ui) min_size: Vec2,
}

impl PillButton {
    pub(in crate::ui) fn min_size(mut self, size: Vec2) -> Self {
        self.min_size = size;
        self
    }
}

pub(in crate::ui) fn primary_button(label: &str) -> PillButton {
    PillButton {
        label: label.to_owned(),
        kind: ButtonKind::Primary,
        min_size: Vec2::ZERO,
    }
}

/// A labelled single-line text field for the Cloud provider form. `secret` masks the input.
pub(in crate::ui) fn cloud_text_row(ui: &mut egui::Ui, label: &str, value: &mut String, secret: bool) {
    ui.label(RichText::new(label).size(10.5).color(ACCENT));
    ui.add_sized(
        [ui.available_width(), 38.0],
        egui::TextEdit::singleline(value)
            .password(secret)
            .margin(egui::Margin::symmetric(12, 9)),
    );
    ui.add_space(8.0);
}

/// A labelled folder field with a Browse button that opens a native folder picker.
pub(in crate::ui) fn cloud_folder_row(ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String) {
    ui.label(RichText::new(label).size(10.5).color(ACCENT));
    ui.horizontal(|ui| {
        ui.add_sized(
            [ui.available_width() - 96.0, 38.0],
            egui::TextEdit::singleline(value)
                .hint_text(hint)
                .margin(egui::Margin::symmetric(12, 9)),
        );
        if ui.add(ghost_button("BROWSE")).clicked() {
            let mut dialog = rfd::FileDialog::new().set_title(label);
            let current = std::path::Path::new(value.trim());
            if current.is_dir() {
                dialog = dialog.set_directory(current);
            }
            if let Some(folder) = dialog.pick_folder() {
                *value = folder.display().to_string();
            }
        }
    });
    ui.add_space(8.0);
}

pub(in crate::ui) fn ghost_button(label: &str) -> PillButton {
    PillButton {
        label: label.to_owned(),
        kind: ButtonKind::Ghost,
        min_size: Vec2::ZERO,
    }
}

/// A Steam-green call-to-action button, used for the Library's Play control.
pub(in crate::ui) fn success_button(label: &str) -> PillButton {
    PillButton {
        label: label.to_owned(),
        kind: ButtonKind::Success,
        min_size: Vec2::ZERO,
    }
}

impl egui::Widget for PillButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let enabled = ui.is_enabled();
        let font = strong_font(12.0);
        let galley = ui
            .painter()
            .layout_no_wrap(self.label.clone(), font.clone(), TEXT);
        let padding = Vec2::new(14.0, 8.0);
        let mut size = (galley.size() + 2.0 * padding).max(self.min_size);
        size.y = size.y.max(32.0);
        // Fill the allocated box when placed by `add_sized` (a justified layout).
        let layout = *ui.layout();
        if layout.main_justify || layout.cross_justify {
            size = size.max(ui.available_size_before_wrap());
        }
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &self.label));

        let hover = if enabled {
            ui.ctx()
                .animate_bool(response.id, response.hovered() || response.has_focus())
        } else {
            0.0
        };
        let (fill, stroke, text_color) = button_visuals(self.kind, enabled, hover);

        if ui.is_rect_visible(rect) {
            ui.painter().rect(rect, 8, fill, stroke, egui::StrokeKind::Inside);
            if enabled && response.has_focus() {
                ui.painter().rect_stroke(
                    rect.expand(2.0),
                    10,
                    Stroke::new(1.0, ACCENT_SOFT),
                    egui::StrokeKind::Outside,
                );
            }
            let galley = ui.painter().layout_no_wrap(self.label, font, text_color);
            let pos = rect.center() - galley.size() / 2.0;
            ui.painter().galley(pos, galley, text_color);
        }
        if enabled && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        response
    }
}

/// Screenshots only: the split button whose dropdown is shown open.
#[cfg(feature = "screenshot")]
pub(in crate::ui) static SCREENSHOT_OPEN_MENU: Mutex<Option<&'static str>> = Mutex::new(None);

/// One entry in a [`split_button`] dropdown.
pub(in crate::ui) struct MenuItem<'a> {
    pub(in crate::ui) label: &'a str,
    pub(in crate::ui) hover: &'a str,
}

/// A primary pill with a dropdown arrow on its right: clicking the label runs the main action,
/// clicking the arrow opens the rest. Returns what was picked — `0` for the main action, `1..` for
/// `items` in order.
///
/// With no items it renders as an ordinary pill and the arrow is left off entirely, so a game with
/// nothing extra to offer doesn't grow a control that opens an empty menu.
pub(in crate::ui) fn split_button(
    ui: &mut egui::Ui,
    id_source: &str,
    label: &str,
    hover: &str,
    enabled: bool,
    items: &[MenuItem],
) -> Option<usize> {
    split_button_of(ButtonKind::Primary, ui, id_source, label, hover, enabled, items)
}

/// [`split_button`] in the colours of a pill of `kind` — a download is a success-coloured action.
pub(in crate::ui) fn split_button_of(
    kind: ButtonKind,
    ui: &mut egui::Ui,
    id_source: &str,
    label: &str,
    hover: &str,
    enabled: bool,
    items: &[MenuItem],
) -> Option<usize> {
    if items.is_empty() {
        let pill = PillButton {
            label: label.to_owned(),
            kind,
            min_size: Vec2::ZERO,
        };
        return ui
            .add_enabled(enabled, pill)
            .on_hover_text(hover)
            .clicked()
            .then_some(0);
    }

    const ARROW_WIDTH: f32 = 30.0;
    let font = strong_font(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), TEXT);
    // Same padding as `PillButton` (14/8) so the two sit flush next to each other in a row.
    let mut size = galley.size() + Vec2::new(28.0 + ARROW_WIDTH, 16.0);
    size.y = size.y.max(32.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let split_x = rect.right() - ARROW_WIDTH;
    let main_rect = egui::Rect::from_min_max(rect.min, egui::pos2(split_x, rect.max.y));
    let arrow_rect = egui::Rect::from_min_max(egui::pos2(split_x, rect.min.y), rect.max);

    // A disabled split button must not swallow clicks, so it only senses hover.
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let id = ui.make_persistent_id(id_source);
    let main = ui.interact(main_rect, id.with("main"), sense);
    let arrow = ui.interact(arrow_rect, id.with("arrow"), sense);
    main.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    arrow.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            enabled,
            format!("More actions: {label}"),
        )
    });

    let fade = |response: &egui::Response| {
        if enabled {
            ui.ctx()
                .animate_bool(response.id, response.hovered() || response.has_focus())
        } else {
            0.0
        }
    };
    let (fill_main, stroke_main, text_color) = button_visuals(kind, enabled, fade(&main));
    let (fill_arrow, stroke_arrow, _) = button_visuals(kind, enabled, fade(&arrow));

    if ui.is_rect_visible(rect) {
        let left = egui::CornerRadius {
            nw: 8,
            sw: 8,
            ne: 0,
            se: 0,
        };
        let right = egui::CornerRadius {
            nw: 0,
            sw: 0,
            ne: 8,
            se: 8,
        };
        let painter = ui.painter();
        painter.rect(main_rect, left, fill_main, stroke_main, egui::StrokeKind::Inside);
        painter.rect(
            arrow_rect,
            right,
            fill_arrow,
            stroke_arrow,
            egui::StrokeKind::Inside,
        );
        // Hairline between the halves, so it reads as two targets rather than one wide button.
        painter.line_segment(
            [
                egui::pos2(split_x, rect.top() + 7.0),
                egui::pos2(split_x, rect.bottom() - 7.0),
            ],
            Stroke::new(1.0, BACKGROUND.gamma_multiply(0.28)),
        );
        if enabled && (main.has_focus() || arrow.has_focus()) {
            painter.rect_stroke(
                rect.expand(2.0),
                10,
                Stroke::new(1.0, ACCENT_SOFT),
                egui::StrokeKind::Outside,
            );
        }
        let galley = painter.layout_no_wrap(label.to_owned(), font, text_color);
        painter.galley(main_rect.center() - galley.size() / 2.0, galley, text_color);
        let center = arrow_rect.center();
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(center.x - 4.0, center.y - 2.0),
                egui::pos2(center.x + 4.0, center.y - 2.0),
                egui::pos2(center.x, center.y + 3.0),
            ],
            text_color,
            Stroke::NONE,
        ));
    }
    if enabled && (main.hovered() || arrow.hovered()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    main.clone().on_hover_text(hover);

    // The entries are sized here rather than left to the popup's own justified layout: `PillButton`
    // grows to the available size in a justified layout, and inside a popup that is the whole screen,
    // which turns every entry into a screen-tall block. A plain top-down layout plus one shared width
    // keeps them tidy and correct.
    let entry_width = items
        .iter()
        .map(|item| {
            ui.painter()
                .layout_no_wrap(item.label.to_owned(), strong_font(12.0), TEXT)
                .size()
                .x
        })
        .fold(rect.width(), f32::max)
        + 28.0;

    let mut chosen = if enabled && main.clicked() { Some(0) } else { None };
    #[cfg(feature = "screenshot")]
    if SCREENSHOT_OPEN_MENU
        .lock()
        .is_ok_and(|open| *open == Some(id_source))
    {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&arrow));
    }
    egui::Popup::menu(&arrow)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .layout(Layout::top_down(Align::Min))
        .show(|ui| {
            for (index, item) in items.iter().enumerate() {
                if ui
                    .add(ghost_button(item.label).min_size(Vec2::new(entry_width, 34.0)))
                    .on_hover_text(item.hover)
                    .clicked()
                {
                    chosen = Some(index + 1);
                }
            }
        });
    chosen
}

pub(in crate::ui) fn page_heading(ui: &mut egui::Ui, title: &str) {
    ui.add(egui::Label::new(RichText::new(title).font(strong_font(32.0)).color(TEXT)).wrap());
}

/// Lays out content within the shared page width, keeping nested panels aligned with page headings.
pub(in crate::ui) fn content_column(
    ui: &mut egui::Ui,
    max_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let width = ui.available_width().min(max_width);
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        add_contents(ui);
    });
}

/// A card-styled filter dropdown: a small uppercase caption above a bordered combo box of fixed
/// `width`, so the Home filters match the surrounding cards instead of egui's default widget look.
pub(in crate::ui) fn filter_dropdown(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    selected: &str,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(9.0).strong().color(MUTED));
        ui.add_space(5.0);
        // Restyle the combo (button + popup) to the app's card palette for this widget only.
        let mut style = (**ui.style()).clone();
        let round = egui::CornerRadius::same(10);
        for widget in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            widget.corner_radius = round;
            widget.bg_fill = SURFACE_RAISED;
            widget.weak_bg_fill = SURFACE_RAISED;
            widget.bg_stroke = Stroke::new(1.0, BORDER);
            widget.expansion = 0.0;
        }
        let lit = Stroke::new(1.0, lerp_color(BORDER, ACCENT, 0.55));
        style.visuals.widgets.hovered.bg_stroke = lit;
        style.visuals.widgets.hovered.weak_bg_fill = lerp_color(SURFACE_RAISED, ACCENT, 0.10);
        style.visuals.widgets.active.bg_stroke = lit;
        style.visuals.widgets.open.bg_stroke = lit;
        style.spacing.button_padding = Vec2::new(12.0, 8.0);
        style.spacing.combo_width = width;
        ui.set_style(style);
        egui::ComboBox::from_id_salt(id)
            .selected_text(RichText::new(selected).size(12.0).color(TEXT))
            .width(width)
            .show_ui(ui, add_contents);
    });
}

/// Formats a byte-per-second rate as a compact human string (e.g. `9.9 MB/s`).
pub(in crate::ui) fn human_bps(bytes_per_sec: f64) -> String {
    if bytes_per_sec < 1.0 {
        return "0 B/s".to_owned();
    }
    const UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut value = bytes_per_sec;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub(in crate::ui) fn format_eta(remaining_bytes: u64, speed_bps: f64) -> Option<String> {
    if !speed_bps.is_finite() || speed_bps < 1024.0 || remaining_bytes == 0 {
        return None;
    }
    let secs = (remaining_bytes as f64 / speed_bps).round().max(1.0) as u64;
    if secs < 60 {
        Some("<1m left".to_owned())
    } else if secs < 3600 {
        Some(format!("~{}m {}s left", secs / 60, secs % 60))
    } else {
        Some(format!("~{}h {}m left", secs / 3600, (secs % 3600) / 60))
    }
}

/// A compact Downloads-panel stat: an accent-coloured caption over its value.
pub(in crate::ui) fn download_mini_stat(ui: &mut egui::Ui, caption: &str, value: &str, accent: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(RichText::new(caption).size(9.0).strong().color(accent));
        ui.label(RichText::new(value).size(15.0).strong().color(TEXT));
    });
}

/// Keeps only the last `max` characters of `text`, prefixing an ellipsis when it was truncated.
pub(in crate::ui) fn tail(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let start = count - max;
    let mut out = String::from("…");
    out.extend(text.chars().skip(start));
    out
}

/// Truncates `text` to at most `max` characters, appending an ellipsis when it was cut (respecting
/// char boundaries). Used to keep status-bar messages from overrunning the bar.
pub(in crate::ui) fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

pub(in crate::ui) fn group_thousands(value: usize) -> String {
    let digits = value.to_string();
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && (bytes.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(*byte as char);
    }
    out
}

pub(in crate::ui) fn section_label(ui: &mut egui::Ui, label: &str) {
    ui.label(RichText::new(label).font(strong_font(12.0)).color(ACCENT));
}

pub(in crate::ui) fn panel(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(24)
        .show(ui, |ui| {
            // Fill the container width so stacked panels line up instead of shrinking to content.
            ui.set_width(ui.available_width());
            content(ui);
        });
}

/// A small rounded status chip with a translucent tint of `color`.
/// A small rounded chip. `warning` prepends a drawn triangle. Both variants share the exact
/// same structure so status and activation pills always render at the same height.
pub(in crate::ui) fn pill(ui: &mut egui::Ui, text: &str, color: Color32, warning: bool) {
    egui::Frame::new()
        .fill(lerp_color(SURFACE, color, 0.18))
        .stroke(Stroke::new(1.0, lerp_color(BORDER, color, 0.55)))
        .corner_radius(255)
        .inner_margin(egui::Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if warning {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(11.0, 10.0), Sense::hover());
                    draw_warning_triangle(ui.painter(), rect, color);
                }
                ui.label(RichText::new(text).size(9.5).strong().color(color));
            });
        });
}

pub(in crate::ui) fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    pill(ui, text, color, false);
}

/// An amber "activation needed" chip with a drawn warning triangle, for DRM-protected games.
/// Paints a small warning triangle with an exclamation mark inside `rect`.
pub(in crate::ui) fn draw_warning_triangle(painter: &egui::Painter, rect: egui::Rect, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let top = egui::pos2(rect.center().x, rect.top());
    let bottom_left = egui::pos2(rect.left(), rect.bottom());
    let bottom_right = egui::pos2(rect.right(), rect.bottom());
    painter.add(egui::Shape::closed_line(
        vec![top, bottom_left, bottom_right],
        stroke,
    ));
    let cx = rect.center().x;
    painter.line_segment(
        [
            egui::pos2(cx, rect.top() + rect.height() * 0.38),
            egui::pos2(cx, rect.top() + rect.height() * 0.66),
        ],
        stroke,
    );
    painter.circle_filled(egui::pos2(cx, rect.bottom() - rect.height() * 0.13), 0.9, color);
}

/// A modern sliding toggle switch. Returns a response whose `changed()` fires on flip.
pub(in crate::ui) fn toggle_switch(ui: &mut egui::Ui, on: &mut bool, accent: Color32) -> egui::Response {
    let size = Vec2::new(40.0, 22.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, ""));

    let how_on = ui.ctx().animate_bool(response.id, *on);
    let painter = ui.painter();
    let radius = rect.height() / 2.0;
    let track = lerp_color(BORDER, accent, how_on);
    painter.rect_filled(rect, radius, track);
    let knob_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
    painter.circle_filled(egui::pos2(knob_x, rect.center().y), radius - 3.0, TEXT);
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.0),
            radius + 2.0,
            Stroke::new(1.5, ACCENT_SOFT),
            egui::StrokeKind::Outside,
        );
    }
    response
}
