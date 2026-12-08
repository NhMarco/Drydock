use super::*;

// The palette comes from the product being built (`brand.rs`); these names are what the rest of the
// UI paints with, so a product's colours re-skin every screen without anything below changing. Keep
// colour literals out of this file — a new shade belongs in `Palette`, or one product misses it.
pub(in crate::ui) const BACKGROUND: Color32 = BRAND.palette.background;
pub(in crate::ui) const SURFACE: Color32 = BRAND.palette.surface;
pub(in crate::ui) const SURFACE_RAISED: Color32 = BRAND.palette.surface_raised;
/// Inset areas: code blocks, log views, response fields.
pub(in crate::ui) const SURFACE_SUNKEN: Color32 = BRAND.palette.surface_sunken;
pub(in crate::ui) const BORDER: Color32 = BRAND.palette.border;
/// The hairline between the navigation or status bar and the page.
pub(in crate::ui) const EDGE: Color32 = BRAND.palette.edge;
pub(in crate::ui) const TEXT: Color32 = BRAND.palette.text;
pub(in crate::ui) const MUTED: Color32 = BRAND.palette.muted;
/// The product colour. Primary buttons, active nav, focus.
pub(in crate::ui) const ACCENT: Color32 = BRAND.palette.accent;
/// Lighter accent for secondary emphasis, spinners and inline highlights.
pub(in crate::ui) const ACCENT_SOFT: Color32 = BRAND.palette.accent_soft;
/// Darker accent for badges, selections and the gradient's far stop.
pub(in crate::ui) const ACCENT_DEEP: Color32 = BRAND.palette.accent_deep;
/// "Installed", "ready", "play" (Drydock's oxidised copper, hence the name).
pub(in crate::ui) const VERDIGRIS: Color32 = BRAND.palette.success;
pub(in crate::ui) const VERDIGRIS_HOVER: Color32 = BRAND.palette.success_hover;
/// Text on a success-coloured button.
pub(in crate::ui) const ON_VERDIGRIS: Color32 = BRAND.palette.on_success;
/// Warnings. Always paired with a ⚠ glyph rather than carrying meaning alone.
pub(in crate::ui) const AMBER: Color32 = BRAND.palette.warning;
/// Destructive actions and errors.
pub(in crate::ui) const DANGER: Color32 = BRAND.palette.danger;
/// The navigation and status bars.
pub(in crate::ui) const SIDEBAR_FILL: Color32 = BRAND.palette.chrome;
/// What dark scrims over artwork are made of; each one picks its own opacity.
pub(in crate::ui) const SCRIM: Color32 = BRAND.palette.scrim;
/// Text-field backgrounds.
pub(in crate::ui) const INPUT_FILL: Color32 = BRAND.palette.input;
/// The second, slower glow drifting behind the pages (the first is the accent).
pub(in crate::ui) const AMBIENT: Color32 = BRAND.palette.ambient;

/// A text from a `const` table with `{product}` where the product's name goes — for the tables
/// `branded!` cannot reach because they are evaluated at compile time. Texts without the
/// placeholder pass through without a copy.
pub(in crate::ui) fn with_product(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains("{product}") {
        std::borrow::Cow::Owned(text.replace("{product}", BRAND.name))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// A scrim over artwork at the given opacity.
pub(in crate::ui) fn scrim(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(SCRIM.r(), SCRIM.g(), SCRIM.b(), alpha)
}

/// Foreground tint at the given opacity derived from the palette's primary text colour.
pub(in crate::ui) fn text_alpha(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(TEXT.r(), TEXT.g(), TEXT.b(), alpha)
}

/// Embeds the regular/semibold interface fonts, retaining egui's symbols and Noto CJK fallback
/// so Chinese, Japanese, and Korean game titles render real glyphs instead of tofu boxes.
pub(in crate::ui) fn install_fonts(context: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        (
            "barlow",
            include_bytes!("../../../../assets/fonts/Barlow-Regular.ttf").as_slice(),
        ),
        (
            "barlow-semibold",
            include_bytes!("../../../../assets/fonts/Barlow-SemiBold.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(egui::FontData::from_static(bytes)));
    }
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "barlow".to_owned());
    fonts.font_data.insert(
        "noto-cjk".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../../../assets/fonts/NotoSansCJKsc-Regular.otf"
        ))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("noto-cjk".to_owned());
    }
    let mut strong = fonts.families[&egui::FontFamily::Proportional].clone();
    strong.insert(0, "barlow-semibold".to_owned());
    fonts
        .families
        .insert(egui::FontFamily::Name("strong".into()), strong);
    context.set_fonts(fonts);
}

/// Embedded semibold with the same symbol and CJK fallbacks as body text.
pub(in crate::ui) fn strong_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("strong".into()))
}

pub(in crate::ui) fn install_style(context: &egui::Context) {
    let mut style = (*context.style_of(egui::Theme::Dark)).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(16.0, 10.0);
    style
        .text_styles
        .insert(egui::TextStyle::Heading, strong_font(26.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, strong_font(12.0));
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BACKGROUND;
    style.visuals.window_fill = SURFACE;
    style.visuals.window_stroke = Stroke::new(1.0, BORDER);
    style.visuals.window_corner_radius = egui::CornerRadius::same(12);
    style.visuals.extreme_bg_color = INPUT_FILL;
    style.visuals.faint_bg_color = SURFACE_RAISED;
    style.visuals.widgets.inactive.bg_fill = SURFACE_RAISED;
    style.visuals.widgets.inactive.weak_bg_fill = SURFACE_RAISED;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    style.visuals.widgets.hovered.bg_fill = SURFACE_RAISED;
    style.visuals.widgets.hovered.weak_bg_fill = SURFACE_RAISED;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    style.visuals.widgets.active.bg_fill = ACCENT_DEEP;
    style.visuals.widgets.active.weak_bg_fill = ACCENT_DEEP;
    style.visuals.selection.bg_fill = lerp_color(BACKGROUND, ACCENT_DEEP, 0.55);
    style.visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    style.visuals.override_text_color = Some(TEXT);
    // The scroll handle reads these foreground colours (see the floating scroll setup below),
    // giving a muted bar at rest that brightens to the brand accent on hover.
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, BORDER);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, ACCENT);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, ACCENT_DEEP);
    style.visuals.text_cursor.stroke = Stroke::new(2.0, ACCENT);

    // Soften every widget's corners for a consistent, modern look.
    let radius = egui::CornerRadius::same(9);
    for widget in [
        &mut style.visuals.widgets.noninteractive,
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        widget.corner_radius = radius;
    }

    // Thin floating scrollbars, themed with the current brand's accent.
    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 9.0;
    scroll.floating_width = 9.0;
    scroll.floating_allocated_width = 0.0;
    scroll.handle_min_length = 32.0;
    scroll.bar_inner_margin = 2.0;
    scroll.foreground_color = true;
    scroll.dormant_handle_opacity = 0.55;
    scroll.interact_handle_opacity = 1.0;
    scroll.active_handle_opacity = 1.0;
    scroll.dormant_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    style.spacing.scroll = scroll;

    context.set_style_of(egui::Theme::Dark, style);
    // Always render in our dark theme, regardless of the OS setting. Without this, a machine
    // set to a light system theme makes egui fall back to its light visuals for text fields,
    // combo boxes, scrollbars, and panel separators — which then show up white against the
    // app's dark chrome. Pinning both the preference and the fallback keeps the UI consistent.
    context.options_mut(|options| {
        options.theme_preference = egui::ThemePreference::Dark;
        options.fallback_theme = egui::Theme::Dark;
    });
}

pub(in crate::ui) fn next_idle_repaint_interval(
    focused: bool,
    interacting: bool,
    animating: bool,
    has_pending_background: bool,
) -> Option<std::time::Duration> {
    const INTERACTIVE_FRAME: std::time::Duration = std::time::Duration::from_micros(16_667); // 60 FPS
    const BACKGROUND_FRAME: std::time::Duration = std::time::Duration::from_micros(33_333); // 30 FPS
    if focused && (interacting || animating) {
        Some(INTERACTIVE_FRAME)
    } else if has_pending_background {
        Some(BACKGROUND_FRAME)
    } else {
        None
    }
}

pub(in crate::ui) fn paint_backdrop(ui: &mut egui::Ui) {
    let rect = ui.max_rect();
    let painter = ui.painter();
    // Static ambient glow: zero per-frame drift keeps idle CPU/GPU near 0%.
    paint_glow(
        painter,
        egui::pos2(rect.right() - 110.0, rect.top() + 90.0),
        420.0,
        ACCENT,
        12,
    );
    paint_glow(
        painter,
        egui::pos2(rect.left() + 240.0, rect.bottom() - 60.0),
        360.0,
        AMBIENT,
        10,
    );
}

pub(in crate::ui) fn paint_glow(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    color: Color32,
    alpha: u8,
) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(
        center,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
    );
    const SEGMENTS: u32 = 48;
    for index in 0..=SEGMENTS {
        let angle = index as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + Vec2::angled(angle) * radius, Color32::TRANSPARENT);
        if index > 0 {
            mesh.add_triangle(0, index, index + 1);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

pub(in crate::ui) fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Color32::from_rgb(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
    )
}
