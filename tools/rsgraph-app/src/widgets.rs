//! Controls drawn to match AppKit, and a small set of line icons in the style of SF Symbols.

use crate::theme::{self, Palette, SEMIBOLD};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, Role, pos2, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sidebar,
    Inspector,
    Play,
    Stop,
    Plus,
    Minus,
    Graph,
    Table,
    Text,
    Tag,
    Arrow,
    Index,
    Clock,
    Trash,
    Database,
    Link,
    Search,
    Fit,
    Expand,
    Close,
    Doc,
    Folder,
    Check,
}

/// Draws `icon` centred in `rect`, sized like an SF Symbol at the rect's height.
pub fn paint_icon(p: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.height().min(rect.width());
    let c = rect.center();
    let u = s / 16.0;
    let at = |x: f32, y: f32| c + vec2(x * u, y * u);
    let stroke = Stroke::new((1.35 * u).max(1.0), color);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|(x, y)| at(*x, *y)).collect(), stroke));
    };
    let rrect = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        p.rect_stroke(Rect::from_two_pos(at(x0, y0), at(x1, y1)), r * u, stroke, StrokeKind::Middle);
    };
    match icon {
        Icon::Sidebar | Icon::Inspector => {
            rrect(-7.0, -5.5, 7.0, 5.5, 2.5);
            let x = if icon == Icon::Sidebar { -2.5 } else { 2.5 };
            line(&[(x, -5.5), (x, 5.5)]);
            let (a, b) = if icon == Icon::Sidebar { (-5.3, -4.2) } else { (4.2, 5.3) };
            for y in [-3.0, -1.0, 1.0] {
                line(&[(a, y), (b, y)]);
            }
        }
        Icon::Play => {
            let pts = vec![at(-3.5, -5.5), at(5.5, 0.0), at(-3.5, 5.5)];
            p.add(Shape::convex_polygon(pts, color, Stroke::new(u, color)));
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(9.0 * u)), 1.5 * u, color);
        }
        Icon::Plus => {
            line(&[(-6.0, 0.0), (6.0, 0.0)]);
            line(&[(0.0, -6.0), (0.0, 6.0)]);
        }
        Icon::Minus => line(&[(-6.0, 0.0), (6.0, 0.0)]),
        Icon::Graph => {
            let nodes = [(-4.5, -3.5), (4.5, -4.5), (0.5, 4.5)];
            for (i, a) in nodes.iter().enumerate() {
                let b = nodes[(i + 1) % 3];
                let d = vec2(b.0 - a.0, b.1 - a.1).normalized() * 2.4;
                line(&[(a.0 + d.x, a.1 + d.y), (b.0 - d.x, b.1 - d.y)]);
            }
            for (x, y) in nodes {
                p.circle_stroke(at(x, y), 2.3 * u, stroke);
            }
        }
        Icon::Table => {
            rrect(-7.0, -5.5, 7.0, 5.5, 2.0);
            line(&[(-7.0, -1.8), (7.0, -1.8)]);
            line(&[(-7.0, 1.9), (7.0, 1.9)]);
            line(&[(-2.0, -1.8), (-2.0, 5.5)]);
        }
        Icon::Text => {
            for (y, w) in [(-4.5, 6.5), (-1.5, 6.5), (1.5, 6.5), (4.5, 3.0)] {
                line(&[(-6.5, y), (w, y)]);
            }
        }
        Icon::Tag => {
            line(&[(-6.0, -6.0), (0.0, -6.0), (6.0, 0.0), (0.0, 6.0), (-6.0, 0.0), (-6.0, -6.0)]);
            p.circle_filled(at(-3.0, -3.0), 1.1 * u, color);
        }
        Icon::Arrow => {
            line(&[(-6.5, 0.0), (6.0, 0.0)]);
            line(&[(2.5, -3.5), (6.0, 0.0), (2.5, 3.5)]);
        }
        Icon::Index => {
            for y in [-4.0, 0.0, 4.0] {
                p.circle_filled(at(-5.0, y), 1.2 * u, color);
                line(&[(-2.0, y), (6.5, y)]);
            }
        }
        Icon::Clock => {
            p.circle_stroke(c, 6.5 * u, stroke);
            line(&[(0.0, -4.0), (0.0, 0.0), (3.0, 2.0)]);
        }
        Icon::Trash => {
            line(&[(-6.0, -4.0), (6.0, -4.0)]);
            line(&[(-2.0, -4.0), (-2.0, -6.0), (2.0, -6.0), (2.0, -4.0)]);
            line(&[(-4.5, -4.0), (-3.7, 6.0), (3.7, 6.0), (4.5, -4.0)]);
            line(&[(-1.2, -1.5), (-1.0, 3.5)]);
            line(&[(1.2, -1.5), (1.0, 3.5)]);
        }
        Icon::Database => {
            let ell = |y: f32| Rect::from_center_size(at(0.0, y), vec2(12.0 * u, 4.0 * u));
            p.add(Shape::ellipse_stroke(ell(-4.5).center(), ell(-4.5).size() / 2.0, stroke));
            for y in [0.0f32, 4.5] {
                let pts: Vec<Pos2> = (0..=16)
                    .map(|i| {
                        let t = std::f32::consts::PI * i as f32 / 16.0;
                        at(6.0 * t.cos(), y + 2.0 * t.sin())
                    })
                    .collect();
                p.add(Shape::line(pts, stroke));
            }
            line(&[(-6.0, -4.5), (-6.0, 4.5)]);
            line(&[(6.0, -4.5), (6.0, 4.5)]);
        }
        Icon::Link => {
            p.circle_stroke(at(-4.0, 0.0), 2.6 * u, stroke);
            p.circle_stroke(at(4.0, 0.0), 2.6 * u, stroke);
            line(&[(-1.4, 0.0), (1.4, 0.0)]);
        }
        Icon::Search => {
            p.circle_stroke(at(-1.2, -1.2), 4.6 * u, stroke);
            line(&[(2.2, 2.2), (6.0, 6.0)]);
        }
        Icon::Fit => {
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                line(&[(6.5 * sx, 2.5 * sy), (6.5 * sx, 6.0 * sy), (3.0 * sx, 6.0 * sy)]);
            }
            p.circle_stroke(c, 2.3 * u, stroke);
        }
        Icon::Expand => {
            p.circle_stroke(c, 2.5 * u, stroke);
            for (x, y) in [(0.0, -1.0), (0.87, 0.5), (-0.87, 0.5)] {
                line(&[(x * 4.0, y * 4.0), (x * 6.5, y * 6.5)]);
                p.circle_filled(at(x * 6.5, y * 6.5), 1.2 * u, color);
            }
        }
        Icon::Close => {
            line(&[(-4.5, -4.5), (4.5, 4.5)]);
            line(&[(4.5, -4.5), (-4.5, 4.5)]);
        }
        Icon::Doc => {
            line(&[(-5.0, -7.0), (2.0, -7.0), (5.0, -4.0), (5.0, 7.0), (-5.0, 7.0), (-5.0, -7.0)]);
            line(&[(2.0, -7.0), (2.0, -4.0), (5.0, -4.0)]);
        }
        Icon::Folder => {
            line(&[(-7.0, 5.5), (-7.0, -5.0), (-2.5, -5.0), (-1.0, -3.0), (7.0, -3.0), (7.0, 5.5), (-7.0, 5.5)]);
            line(&[(-7.0, -0.5), (7.0, -0.5)]);
        }
        Icon::Check => line(&[(-5.5, 0.5), (-1.5, 4.5), (6.0, -4.5)]),
    }
}

fn describe(r: &Response, kind: Role, label: &str) {
    let enabled = r.enabled();
    r.widget_info(|| WidgetInfo::labeled(kind, enabled, label));
}

/// A borderless toolbar button showing only an icon, like those in Finder's toolbar.
pub fn tool_button(ui: &mut Ui, icon: Icon, tip: &str, active: bool) -> Response {
    let p = theme::palette(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(30.0, 26.0), Sense::click());
    describe(&r, Role::Button, tip);
    if ui.is_rect_visible(rect) {
        let bg = if r.is_pointer_button_down_on() {
            p.quaternary
        } else if r.hovered() || active {
            p.fill
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 6.0, bg);
        let color = if !r.enabled() {
            p.tertiary
        } else if active {
            p.accent
        } else {
            p.secondary
        };
        paint_icon(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(16.0)), icon, color);
    }
    r.on_hover_text(tip)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Normal,
    /// The default button of a sheet or dialog, filled with the accent colour.
    Primary,
    Destructive,
}

/// An AppKit push button.
pub fn push_button(ui: &mut Ui, text: &str, kind: ButtonKind) -> Response {
    push_button_icon(ui, None, text, kind)
}

/// A push button with a fixed width, as in alerts.
pub fn push_button_sized(ui: &mut Ui, text: &str, kind: ButtonKind, width: f32) -> Response {
    push_button_inner(ui, None, text, kind, Some(width))
}

pub fn push_button_icon(ui: &mut Ui, icon: Option<Icon>, text: &str, kind: ButtonKind) -> Response {
    push_button_inner(ui, icon, text, kind, None)
}

fn push_button_inner(ui: &mut Ui, icon: Option<Icon>, text: &str, kind: ButtonKind, fixed: Option<f32>) -> Response {
    let p = theme::palette(ui.ctx());
    let font = FontId::proportional(13.0);
    let fg = match kind {
        ButtonKind::Primary => Color32::WHITE,
        ButtonKind::Destructive => p.red,
        ButtonKind::Normal => p.label,
    };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 18.0 } else { 0.0 };
    let width = fixed.unwrap_or((galley.size().x + icon_w + 22.0).max(64.0));
    let (rect, r) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
    describe(&r, Role::Button, text);
    if ui.is_rect_visible(rect) {
        let enabled = r.enabled();
        let pressed = r.is_pointer_button_down_on();
        let fill = match kind {
            ButtonKind::Primary => theme::mix(p.accent, Color32::BLACK, if pressed { 0.15 } else { 0.0 }),
            _ => theme::mix(p.control, if p.dark { Color32::WHITE } else { Color32::BLACK }, if pressed { 0.1 } else { 0.0 }),
        };
        let painter = ui.painter();
        if !p.dark && kind != ButtonKind::Primary {
            // AppKit buttons sit on a faint shadow.
            painter.rect_filled(rect.translate(vec2(0.0, 0.5)), 6.0, Color32::from_black_alpha(30));
        }
        painter.rect_filled(rect, 6.0, if enabled { fill } else { fill.gamma_multiply(0.5) });
        if kind != ButtonKind::Primary {
            let border = if p.dark { Color32::from_white_alpha(18) } else { Color32::from_black_alpha(24) };
            painter.rect_stroke(rect, 6.0, Stroke::new(0.5, border), StrokeKind::Inside);
        } else {
            // A soft highlight along the top, as on the default button.
            let top = Rect::from_min_size(rect.min, vec2(rect.width(), rect.height() / 2.0));
            painter.rect_filled(top, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, Color32::from_white_alpha(14));
        }
        let content_w = galley.size().x + icon_w;
        let mut x = rect.center().x - content_w / 2.0;
        let fg = if enabled { fg } else { fg.gamma_multiply(0.45) };
        if let Some(icon) = icon {
            paint_icon(painter, Rect::from_min_size(pos2(x, rect.center().y - 6.5), Vec2::splat(13.0)), icon, fg);
            x += icon_w;
        }
        painter.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    r
}

/// A segmented control in the style of macOS 11 and later.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, items: &[(T, Icon, &str)]) -> Response {
    let p = theme::palette(ui.ctx());
    let seg = vec2(34.0, 22.0);
    let (rect, mut response) = ui.allocate_exact_size(vec2(seg.x * items.len() as f32 + 4.0, seg.y + 2.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 7.0, p.fill);
    for (i, (item, icon, tip)) in items.iter().enumerate() {
        let r = Rect::from_min_size(rect.min + vec2(2.0 + seg.x * i as f32, 1.0), seg);
        let id = response.id.with(i);
        let hit = ui.interact(r, id, Sense::click());
        let selected = *value == *item;
        hit.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, *tip));
        if hit.clicked() && !selected {
            *value = *item;
            response.mark_changed();
        }
        if selected {
            let face = if p.dark { Color32::from_white_alpha(52) } else { Color32::WHITE };
            if !p.dark {
                painter.rect_filled(r.shrink(1.0).translate(vec2(0.0, 0.5)), 6.0, Color32::from_black_alpha(28));
            }
            painter.rect_filled(r.shrink(1.0), 6.0, face);
        } else if i > 0 && *value != items[i - 1].0 {
            let x = r.left();
            painter.line_segment([pos2(x, r.top() + 5.0), pos2(x, r.bottom() - 5.0)], Stroke::new(1.0, p.quaternary));
        }
        let color = if selected { p.label } else { p.secondary };
        paint_icon(painter, Rect::from_center_size(r.center(), Vec2::splat(14.0)), *icon, color);
        hit.on_hover_text(*tip);
    }
    response
}

/// A row in a source list, as in the Finder sidebar.
pub fn sidebar_row(
    ui: &mut Ui,
    leading: Leading,
    text: &str,
    trailing: Option<String>,
    selected: bool,
) -> Response {
    let p = theme::palette(ui.ctx());
    let width = ui.available_width();
    let (rect, r) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    describe(&r, Role::Button, text);
    if !ui.is_rect_visible(rect) {
        return r;
    }
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 5.0, p.quaternary);
    } else if r.hovered() {
        painter.rect_filled(rect, 5.0, p.fill);
    }
    let icon_rect = Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), Vec2::splat(15.0));
    match leading {
        Leading::Icon(icon) => paint_icon(painter, icon_rect, icon, p.accent),
        Leading::Dot(color) => {
            painter.circle_filled(icon_rect.center(), 5.0, color);
        }
    }
    let right = if let Some(t) = trailing {
        let g = painter.layout_no_wrap(t, FontId::proportional(11.0), p.secondary);
        let at = pos2(rect.right() - 8.0 - g.size().x, rect.center().y - g.size().y / 2.0);
        let left = at.x;
        painter.galley(at, g, p.secondary);
        left - 6.0
    } else {
        rect.right() - 8.0
    };
    let max = (right - rect.left() - 32.0).max(10.0);
    let job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width(max),
        ..egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(13.0), p.label)
    };
    let g = painter.layout_job(job);
    painter.galley(pos2(rect.left() + 30.0, rect.center().y - g.size().y / 2.0), g, p.label);
    r
}

pub enum Leading {
    Icon(Icon),
    Dot(Color32),
}

/// The small grey heading above a group of sidebar rows.
pub fn section_header(ui: &mut Ui, text: &str) {
    let p = theme::palette(ui.ctx());
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(RichText::new(text).size(11.0).variation("wght", SEMIBOLD).color(p.secondary));
    });
    ui.add_space(1.0);
}

/// A text field with AppKit's focus ring.
pub fn text_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    field(ui, TextEdit::singleline(text).hint_text(hint).desired_width(width - 16.0), hint)
}

/// A text field whose accessible name differs from its placeholder.
pub fn labeled_field(ui: &mut Ui, text: &mut String, label: &str, width: f32) -> Response {
    field(ui, TextEdit::singleline(text).desired_width(width - 16.0), label)
}

/// Draws the field background and focus ring around any `TextEdit`.
pub fn field(ui: &mut Ui, edit: TextEdit, label: &str) -> Response {
    let p = theme::palette(ui.ctx());
    let border = if p.dark { Color32::from_white_alpha(28) } else { Color32::from_black_alpha(40) };
    let inner = egui::Frame::NONE
        .fill(p.field)
        .stroke(Stroke::new(0.5, border))
        .corner_radius(5)
        .inner_margin(egui::Margin { left: 7, right: 7, top: 3, bottom: 3 })
        .show(ui, |ui| {
            let r = ui.add(edit.frame(egui::Frame::NONE).margin(egui::Margin::ZERO));
            describe(&r, Role::TextInput, label);
            r
        });
    let r = inner.inner;
    if r.has_focus() {
        ui.painter().rect_stroke(
            inner.response.rect.expand(1.5),
            6.5,
            Stroke::new(3.0, p.accent.gamma_multiply(0.55)),
            StrokeKind::Middle,
        );
    }
    r
}

/// A rounded "chip" for a label or relationship type.
pub fn chip(ui: &mut Ui, text: &str, color: Color32, removable: bool) -> Response {
    let font = FontId::proportional(12.0);
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE);
    let extra = if removable { 14.0 } else { 0.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 16.0 + extra, 20.0), Sense::click());
    describe(&r, Role::Button, text);
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, color);
    painter.galley(pos2(rect.left() + 8.0, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
    if removable {
        let x = Rect::from_center_size(pos2(rect.right() - 11.0, rect.center().y), Vec2::splat(9.0));
        let alpha = if r.hovered() { 255 } else { 190 };
        paint_icon(painter, x, Icon::Close, Color32::from_white_alpha(alpha));
    }
    r
}

/// Text centred in a rect, for empty states.
pub fn placeholder(ui: &mut Ui, rect: Rect, icon: Icon, title: &str, detail: &str) {
    let p = theme::palette(ui.ctx());
    let c = rect.center();
    paint_icon(ui.painter(), Rect::from_center_size(c - vec2(0.0, 34.0), Vec2::splat(40.0)), icon, p.tertiary);
    ui.painter().text(
        c + vec2(0.0, 4.0),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(17.0),
        p.secondary,
    );
    ui.painter().text(c + vec2(0.0, 26.0), Align2::CENTER_CENTER, detail, FontId::proportional(13.0), p.tertiary);
}

/// Thin horizontal separator across the whole width.
pub fn hairline(ui: &Ui, y: f32, x: std::ops::RangeInclusive<f32>, p: &Palette) {
    ui.painter().hline(x, y, Stroke::new(1.0, p.separator));
}
