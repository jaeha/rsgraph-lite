//! macOS look: system colours for light and dark mode, San Francisco fonts, and control metrics.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Theme, Vec2, epaint::text::FontTweak,
};
use std::sync::Arc;

/// Apple's semantic colours, as AppKit draws them.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub window: Color32,
    pub sidebar: Color32,
    pub content: Color32,
    pub field: Color32,
    pub separator: Color32,
    pub label: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub quaternary: Color32,
    /// Background of controls such as push buttons.
    pub control: Color32,
    /// Fill behind selected sidebar rows when the list is not focused, hover tints and similar.
    pub fill: Color32,
    pub accent: Color32,
    pub red: Color32,
    pub green: Color32,
    pub orange: Color32,
    pub alternate_row: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
const fn black(a: u8) -> Color32 {
    Color32::from_black_alpha(a)
}
const fn white(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(a, a, a, a)
}

pub const LIGHT: Palette = Palette {
    dark: false,
    window: rgb(236, 236, 236),
    sidebar: rgb(232, 230, 234),
    content: rgb(255, 255, 255),
    field: rgb(255, 255, 255),
    separator: black(26),
    label: black(217),
    secondary: black(128),
    tertiary: black(66),
    quaternary: black(25),
    control: rgb(255, 255, 255),
    fill: black(13),
    accent: rgb(0, 122, 255),
    red: rgb(255, 59, 48),
    green: rgb(40, 205, 65),
    orange: rgb(255, 149, 0),
    alternate_row: rgb(244, 245, 245),
};

pub const DARK: Palette = Palette {
    dark: true,
    window: rgb(40, 40, 40),
    sidebar: rgb(38, 37, 41),
    content: rgb(30, 30, 30),
    field: rgb(48, 48, 50),
    separator: white(26),
    label: white(217),
    secondary: white(140),
    tertiary: white(64),
    quaternary: white(26),
    control: rgb(92, 92, 94),
    fill: white(15),
    accent: rgb(10, 132, 255),
    red: rgb(255, 69, 58),
    green: rgb(50, 215, 75),
    orange: rgb(255, 159, 10),
    alternate_row: rgb(38, 38, 38),
};

pub fn palette(ctx: &egui::Context) -> Palette {
    if ctx.global_style().visuals.dark_mode { DARK } else { LIGHT }
}

/// Fill of every node on the graph canvas: light blue, in both light and dark mode.
pub const NODE: Color32 = rgb(142, 202, 255);
/// Caption drawn on a node; dark so it stays readable on the light-blue fill.
pub const NODE_TEXT: Color32 = rgb(16, 42, 84);

/// Colours for node labels, in the order Apple lists its system colours.
pub fn label_color(name: &str, dark: bool) -> Color32 {
    const LIGHT: [Color32; 11] = [
        rgb(0, 122, 255), rgb(255, 149, 0), rgb(52, 199, 89), rgb(175, 82, 222), rgb(255, 45, 85),
        rgb(48, 176, 199), rgb(255, 204, 0), rgb(88, 86, 214), rgb(162, 132, 94), rgb(0, 199, 190),
        rgb(255, 59, 48),
    ];
    const DARK: [Color32; 11] = [
        rgb(10, 132, 255), rgb(255, 159, 10), rgb(48, 209, 88), rgb(191, 90, 242), rgb(255, 55, 95),
        rgb(64, 200, 224), rgb(255, 214, 10), rgb(94, 92, 230), rgb(172, 142, 104), rgb(99, 230, 226),
        rgb(255, 69, 58),
    ];
    // FNV-1a: stable across runs, so a label keeps its colour.
    let h = name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let i = h as usize % LIGHT.len();
    if dark { DARK[i] } else { LIGHT[i] }
}

/// Font weights for the variable San Francisco font.
pub const REGULAR: f32 = 400.0;
pub const MEDIUM: f32 = 510.0;
pub const SEMIBOLD: f32 = 590.0;
pub const BOLD: f32 = 700.0;

fn load_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let candidates: [(&str, &[&str], FontFamily); 2] = [
        ("SF Pro", &["/System/Library/Fonts/SFNS.ttf"], FontFamily::Proportional),
        (
            "SF Mono",
            &["/System/Library/Fonts/SFNSMono.ttf", "/System/Library/Fonts/Menlo.ttc"],
            FontFamily::Monospace,
        ),
    ];
    for (name, paths, family) in candidates {
        // Read at run time from the system: Apple's fonts are not redistributed with the app.
        let Some(bytes) = paths.iter().find_map(|p| std::fs::read(p).ok()) else { continue };
        let mut data = FontData::from_owned(bytes);
        data.tweak = FontTweak { y_offset_factor: 0.02, ..Default::default() };
        fonts.font_data.insert(name.into(), Arc::new(data));
        fonts.families.entry(family).or_default().insert(0, name.into());
    }
    fonts
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(load_fonts());
    for theme in [Theme::Light, Theme::Dark] {
        let p = if theme == Theme::Dark { DARK } else { LIGHT };
        ctx.style_mut_of(theme, |s| style(s, &p));
    }
}

fn style(s: &mut egui::Style, p: &Palette) {
    use FontFamily::{Monospace, Proportional};
    s.text_styles = [
        (TextStyle::Small, FontId::new(11.0, Proportional)),
        (TextStyle::Body, FontId::new(13.0, Proportional)),
        (TextStyle::Button, FontId::new(13.0, Proportional)),
        (TextStyle::Heading, FontId::new(17.0, Proportional)),
        (TextStyle::Monospace, FontId::new(12.0, Monospace)),
    ]
    .into();
    s.animation_time = 0.18;
    s.interaction.selectable_labels = false;
    s.interaction.tooltip_delay = 0.6;
    s.url_in_tooltip = false;

    let sp = &mut s.spacing;
    sp.item_spacing = Vec2::new(8.0, 6.0);
    sp.button_padding = Vec2::new(10.0, 3.0);
    sp.interact_size = Vec2::new(22.0, 22.0);
    sp.menu_margin = Margin::same(5);
    sp.window_margin = Margin::same(20);
    sp.icon_width = 14.0;
    sp.icon_width_inner = 8.0;
    sp.scroll.floating = true;
    sp.scroll.bar_width = 7.0;
    sp.scroll.floating_width = 7.0;
    sp.scroll.floating_allocated_width = 0.0;
    sp.scroll.dormant_handle_opacity = 0.0;
    sp.scroll.dormant_background_opacity = 0.0;
    sp.scroll.active_background_opacity = 0.0;
    sp.scroll.interact_background_opacity = 0.0;

    let v = &mut s.visuals;
    *v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.override_text_color = Some(p.label);
    v.weak_text_color = Some(p.secondary);
    v.panel_fill = p.content;
    v.window_fill = if p.dark { rgb(44, 44, 46) } else { rgb(246, 246, 246) };
    v.window_stroke = Stroke::new(1.0, if p.dark { white(36) } else { black(30) });
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = Shadow { offset: [0, 10], blur: 40, spread: 0, color: black(if p.dark { 140 } else { 70 }) };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 20, spread: 0, color: black(if p.dark { 120 } else { 45 }) };
    v.extreme_bg_color = p.field;
    v.text_edit_bg_color = Some(p.field);
    v.faint_bg_color = p.alternate_row;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.red;
    v.warn_fg_color = p.orange;
    v.selection.bg_fill = p.accent.gamma_multiply(if p.dark { 0.5 } else { 0.25 });
    v.selection.stroke = Stroke::new(1.0, p.label);
    v.text_cursor.stroke = Stroke::new(1.5, p.accent);
    v.button_frame = true;
    v.indent_has_left_vline = false;

    let radius = CornerRadius::same(6);
    let control = p.control;
    let border = if p.dark { white(20) } else { black(32) };
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.content;
    w.noninteractive.weak_bg_fill = p.content;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.label);
    w.noninteractive.corner_radius = radius;
    for (state, darken) in [(&mut w.inactive, 0.0), (&mut w.hovered, 0.0), (&mut w.active, 0.1), (&mut w.open, 0.05)] {
        let fill = mix(control, Color32::BLACK, darken);
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(0.5, border);
        state.fg_stroke = Stroke::new(1.0, p.label);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
}

/// Linear blend from `a` (t = 0) to `b` (t = 1).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}
