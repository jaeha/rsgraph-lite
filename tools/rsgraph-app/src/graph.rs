//! The interactive graph canvas: force-directed layout, panning, pinch-to-zoom and selection.

use crate::theme::{self, Palette};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2,
};
use rsgraph::{Node, NodeId, RelId, Relationship, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const RADIUS: f32 = 24.0;
/// Larger graphs stay readable in the table instead.
pub const MAX_NODES: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Node(NodeId),
    Rel(RelId),
}

pub enum Event {
    Select(Option<Selection>),
    Expand(NodeId),
    Hide(NodeId),
    Delete(Selection),
    /// The user clicked a node while choosing the end of a new relationship.
    Pick(NodeId),
}

struct VNode {
    id: NodeId,
    pos: Pos2,
    vel: Vec2,
    pinned: bool,
    caption: String,
    color: Color32,
    first_label: Option<Arc<str>>,
}

struct VEdge {
    id: RelId,
    a: usize,
    b: usize,
    ty: Arc<str>,
    /// Signed position among the edges joining the same two nodes, so parallel edges fan out.
    bend: f32,
}

pub struct GraphView {
    nodes: Vec<VNode>,
    index: HashMap<NodeId, usize>,
    edges: Vec<VEdge>,
    edge_ids: HashSet<RelId>,
    pan: Vec2,
    zoom: f32,
    /// Layout energy; the simulation stops once it cools down.
    heat: f32,
    dragging: Option<usize>,
    fit_pending: bool,
    pub selected: Option<Selection>,
    /// Set while choosing the far end of a new relationship.
    pub picking: bool,
    pub truncated: bool,
    dark: bool,
}

impl Default for GraphView {
    fn default() -> Self {
        GraphView {
            nodes: Vec::new(),
            index: HashMap::new(),
            edges: Vec::new(),
            edge_ids: HashSet::new(),
            pan: Vec2::ZERO,
            zoom: 1.0,
            heat: 0.0,
            dragging: None,
            fit_pending: false,
            selected: None,
            picking: false,
            truncated: false,
            dark: false,
        }
    }
}

/// The text shown for a node: a name-like property, or else its id.
pub fn caption(n: &Node) -> String {
    for key in ["name", "title", "label", "caption", "username", "email", "id", "key"] {
        if let Some(v) = n.props.get(key).filter(|v| !v.is_null()) {
            return plain(v);
        }
    }
    n.props
        .values()
        .find_map(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("#{}", n.id.0))
}

/// A value as a person would write it: strings without quotes.
pub fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string(),
        v => v.to_string(),
    }
}

impl GraphView {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    pub fn len(&self) -> (usize, usize) {
        (self.nodes.len(), self.edges.len())
    }
    pub fn node_ids(&self) -> Vec<NodeId> {
        self.nodes.iter().map(|n| n.id).collect()
    }
    pub fn contains(&self, id: NodeId) -> bool {
        self.index.contains_key(&id)
    }

    pub fn clear(&mut self) {
        *self = GraphView { dark: self.dark, ..Default::default() };
    }

    /// Replaces the contents and frames them.
    pub fn show_only(&mut self, nodes: impl IntoIterator<Item = Node>, rels: impl IntoIterator<Item = Relationship>) {
        self.clear();
        self.merge(nodes, rels, None);
        self.fit_pending = true;
    }

    /// Adds nodes and relationships; new nodes start around `near`, if given.
    pub fn merge(
        &mut self,
        nodes: impl IntoIterator<Item = Node>,
        rels: impl IntoIterator<Item = Relationship>,
        near: Option<NodeId>,
    ) {
        let center = near.and_then(|n| self.index.get(&n)).map(|i| self.nodes[*i].pos);
        let mut added = 0;
        for n in nodes {
            if let Some(&i) = self.index.get(&n.id) {
                self.update(i, &n);
                continue;
            }
            if self.nodes.len() >= MAX_NODES {
                self.truncated = true;
                continue;
            }
            // Spiral outwards so new nodes never start on top of each other.
            let k = self.nodes.len() as f32 + 1.0;
            let (r, a) = match center {
                Some(_) => (90.0 + 6.0 * added as f32, added as f32 * 2.4),
                None => (40.0 * k.sqrt(), k * 2.399_963),
            };
            let pos = center.unwrap_or(Pos2::ZERO) + Vec2::angled(a) * r;
            self.index.insert(n.id, self.nodes.len());
            self.nodes.push(VNode {
                id: n.id,
                pos,
                vel: Vec2::ZERO,
                pinned: false,
                caption: String::new(),
                color: theme::NODE,
                first_label: None,
            });
            let i = self.nodes.len() - 1;
            self.update(i, &n);
            added += 1;
        }
        for r in rels {
            if self.edge_ids.contains(&r.id) {
                continue;
            }
            let (Some(&a), Some(&b)) = (self.index.get(&r.from), self.index.get(&r.to)) else { continue };
            self.edge_ids.insert(r.id);
            self.edges.push(VEdge { id: r.id, a, b, ty: r.rel_type.clone(), bend: 0.0 });
        }
        self.assign_bends();
        self.heat = 1.0;
    }

    fn update(&mut self, i: usize, n: &Node) {
        let v = &mut self.nodes[i];
        v.caption = caption(n);
        v.first_label = n.labels.first().cloned();
        v.color = theme::NODE;
    }

    /// Refreshes one node after an edit, or removes it if it was deleted.
    pub fn refresh_node(&mut self, id: NodeId, node: Option<&Node>) {
        match (self.index.get(&id).copied(), node) {
            (Some(i), Some(n)) => self.update(i, n),
            (Some(_), None) => self.remove(id),
            _ => {}
        }
    }

    pub fn remove_rel(&mut self, id: RelId) {
        self.edges.retain(|e| e.id != id);
        self.edge_ids.remove(&id);
        if self.selected == Some(Selection::Rel(id)) {
            self.selected = None;
        }
        self.assign_bends();
    }

    /// Hides a node (and its edges) from the canvas.
    pub fn remove(&mut self, id: NodeId) {
        let Some(i) = self.index.remove(&id) else { return };
        if self.selected == Some(Selection::Node(id)) {
            self.selected = None;
        }
        self.nodes.remove(i);
        self.edges.retain(|e| e.a != i && e.b != i);
        for e in &mut self.edges {
            e.a -= usize::from(e.a > i);
            e.b -= usize::from(e.b > i);
        }
        self.edge_ids = self.edges.iter().map(|e| e.id).collect();
        for v in self.index.values_mut() {
            *v -= usize::from(*v > i);
        }
        self.assign_bends();
    }

    fn assign_bends(&mut self) {
        let mut groups: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (i, e) in self.edges.iter().enumerate() {
            groups.entry((e.a.min(e.b), e.a.max(e.b))).or_default().push(i);
        }
        for list in groups.values() {
            let n = list.len() as f32;
            for (k, &i) in list.iter().enumerate() {
                let e = &mut self.edges[i];
                let mut bend = k as f32 - (n - 1.0) / 2.0;
                // Orient by the canonical direction so opposite edges spread apart too.
                if e.a > e.b {
                    bend = -bend;
                }
                e.bend = if e.a == e.b { k as f32 } else { bend };
            }
        }
    }

    pub fn fit(&mut self) {
        self.fit_pending = true;
    }

    /// One step of a force simulation. Repulsion only considers nearby nodes, via a grid.
    fn simulate(&mut self, dt: f32) {
        if self.heat < 0.002 || self.nodes.is_empty() {
            return;
        }
        const CELL: f32 = 260.0;
        let n = self.nodes.len();
        let mut force = vec![Vec2::ZERO; n];
        let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        let cell = |p: Pos2| ((p.x / CELL).floor() as i32, (p.y / CELL).floor() as i32);
        for (i, v) in self.nodes.iter().enumerate() {
            grid.entry(cell(v.pos)).or_default().push(i);
        }
        for (i, v) in self.nodes.iter().enumerate() {
            let (cx, cy) = cell(v.pos);
            for gx in cx - 1..=cx + 1 {
                for gy in cy - 1..=cy + 1 {
                    for &j in grid.get(&(gx, gy)).into_iter().flatten() {
                        if j <= i {
                            continue;
                        }
                        let mut d = v.pos - self.nodes[j].pos;
                        let mut dist2 = d.length_sq();
                        if dist2 < 0.01 {
                            d = Vec2::angled(i as f32 * 1.7);
                            dist2 = 1.0;
                        }
                        if dist2 > CELL * CELL {
                            continue;
                        }
                        let f = d / dist2.sqrt() * (9000.0 / dist2).min(60.0);
                        force[i] += f;
                        force[j] -= f;
                    }
                }
            }
        }
        for e in &self.edges {
            if e.a == e.b {
                continue;
            }
            let d = self.nodes[e.b].pos - self.nodes[e.a].pos;
            let len = d.length().max(0.01);
            let f = d / len * (len - 130.0) * 0.06;
            force[e.a] += f;
            force[e.b] -= f;
        }
        // Weak pull to the middle keeps separate components together.
        let mut moved = 0.0;
        for (v, f) in self.nodes.iter_mut().zip(force) {
            if v.pinned {
                v.vel = Vec2::ZERO;
                continue;
            }
            let f = f - v.pos.to_vec2() * 0.004;
            v.vel = (v.vel + f * dt * 60.0 * self.heat) * 0.82;
            let speed = v.vel.length();
            if speed > 40.0 {
                v.vel *= 40.0 / speed;
            }
            v.pos += v.vel * dt * 60.0;
            moved += v.vel.length();
        }
        self.heat *= 0.992;
        if moved / (n as f32) < 0.05 {
            self.heat *= 0.9;
        }
    }

    fn to_screen(&self, rect: Rect, p: Pos2) -> Pos2 {
        rect.center() + self.pan + p.to_vec2() * self.zoom
    }
    fn to_world(&self, rect: Rect, p: Pos2) -> Pos2 {
        ((p - rect.center() - self.pan) / self.zoom).to_pos2()
    }

    fn do_fit(&mut self, rect: Rect) {
        let Some(first) = self.nodes.first() else { return };
        let mut b = Rect::from_center_size(first.pos, Vec2::ZERO);
        for v in &self.nodes {
            b.extend_with(v.pos);
        }
        let b = b.expand(RADIUS * 2.5);
        self.zoom = (rect.width() / b.width()).min(rect.height() / b.height()).clamp(0.08, 1.6);
        self.pan = -b.center().to_vec2() * self.zoom;
    }

    /// Edge geometry in screen space: start, control point, end, and whether it is a loop.
    fn edge_curve(&self, rect: Rect, e: &VEdge) -> [Pos2; 3] {
        let a = self.to_screen(rect, self.nodes[e.a].pos);
        let b = self.to_screen(rect, self.nodes[e.b].pos);
        let r = RADIUS * self.zoom;
        if e.a == e.b {
            let up = Vec2::angled(-std::f32::consts::FRAC_PI_2 + e.bend * 0.7);
            let side = up.rot90();
            return [a + (up - side * 0.6) * r, a + up * r * (3.2 + e.bend * 0.6), a + (up + side * 0.6) * r];
        }
        let d = (b - a).normalized();
        let mid = a + (b - a) / 2.0;
        let ctrl = mid + d.rot90() * e.bend * 34.0 * self.zoom;
        // Trim the ends to the node outlines.
        let start = a + (ctrl - a).normalized() * r;
        let end = b + (ctrl - b).normalized() * (r + 1.0);
        [start, ctrl, end]
    }

    fn hit(&self, rect: Rect, pos: Pos2) -> Option<Selection> {
        let r = RADIUS * self.zoom;
        for v in self.nodes.iter().rev() {
            if self.to_screen(rect, v.pos).distance(pos) <= r {
                return Some(Selection::Node(v.id));
            }
        }
        let mut best = (6.0f32, None);
        for e in &self.edges {
            let [s, c, t] = self.edge_curve(rect, e);
            for k in 0..=16 {
                let t_ = k as f32 / 16.0;
                let p = bezier(s, c, t, t_);
                let d = p.distance(pos);
                if d < best.0 {
                    best = (d, Some(Selection::Rel(e.id)));
                }
            }
        }
        best.1
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Vec<Event> {
        let p = theme::palette(ui.ctx());
        if p.dark != self.dark {
            self.dark = p.dark;
            for v in &mut self.nodes {
                v.color = theme::NODE;
            }
        }
        let mut events = Vec::new();
        let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let rect = resp.rect;
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Graph"));
        painter.rect_filled(rect, 0.0, p.content);
        paint_dots(&painter, rect, self.pan, self.zoom, &p);

        if self.fit_pending {
            // Settle the layout before framing it, so the first frame already looks right.
            for _ in 0..240 {
                self.simulate(1.0 / 60.0);
            }
            self.do_fit(rect.shrink(20.0));
            self.fit_pending = false;
        }

        // ---- input ----
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let hovered = pointer.filter(|p| rect.contains(*p)).and_then(|p| self.hit(rect, p));
        if resp.drag_started() {
            self.dragging = ui
                .input(|i| i.pointer.press_origin())
                .and_then(|p| match self.hit(rect, p) {
                    Some(Selection::Node(id)) => self.index.get(&id).copied(),
                    _ => None,
                });
        }
        if resp.dragged() {
            let delta = resp.drag_delta();
            match self.dragging {
                Some(i) => {
                    self.nodes[i].pos += delta / self.zoom;
                    self.nodes[i].pinned = true;
                    self.heat = self.heat.max(0.3);
                }
                None => self.pan += delta,
            }
        }
        if resp.drag_stopped() {
            self.dragging = None;
        }
        if resp.hovered() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            self.pan += scroll;
            if zoom != 1.0
                && let Some(at) = pointer
            {
                let before = self.to_world(rect, at);
                self.zoom = (self.zoom * zoom).clamp(0.05, 4.0);
                let after = self.to_screen(rect, before);
                self.pan += at - after;
            }
        }
        if resp.clicked() {
            let hit = pointer.and_then(|p| self.hit(rect, p));
            if self.picking {
                if let Some(Selection::Node(id)) = hit {
                    events.push(Event::Pick(id));
                }
            } else {
                self.selected = hit;
                events.push(Event::Select(hit));
            }
        }
        if resp.double_clicked()
            && let Some(Selection::Node(id)) = hovered
        {
            events.push(Event::Expand(id));
        }
        resp.context_menu(|ui| {
            let target = ui.input(|i| i.pointer.press_origin()).and_then(|p| self.hit(rect, p));
            match target {
                Some(Selection::Node(id)) => {
                    if ui.button("Expand Neighbors").clicked() {
                        events.push(Event::Expand(id));
                    }
                    if ui.button("Hide").clicked() {
                        events.push(Event::Hide(id));
                    }
                    ui.separator();
                    if ui.button("Delete Node…").clicked() {
                        events.push(Event::Delete(Selection::Node(id)));
                    }
                }
                Some(s @ Selection::Rel(_)) => {
                    if ui.button("Delete Relationship…").clicked() {
                        events.push(Event::Delete(s));
                    }
                }
                None => {
                    if ui.button("Zoom to Fit").clicked() {
                        self.fit_pending = true;
                    }
                }
            }
        });
        if hovered.is_some() {
            ui.ctx().set_cursor_icon(if self.picking { CursorIcon::Crosshair } else { CursorIcon::PointingHand });
        } else if resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }

        let dt = ui.input(|i| i.stable_dt).min(1.0 / 30.0);
        self.simulate(dt);
        if self.heat >= 0.002 {
            ui.ctx().request_repaint();
        }

        // ---- drawing ----
        let painter = painter.with_clip_rect(rect);
        let sel_node = match self.selected {
            Some(Selection::Node(n)) => Some(n),
            _ => None,
        };
        let edge_color = if p.dark { Color32::from_gray(110) } else { Color32::from_gray(170) };
        for e in &self.edges {
            let selected = self.selected == Some(Selection::Rel(e.id));
            let touching = sel_node.is_some_and(|n| self.nodes[e.a].id == n || self.nodes[e.b].id == n);
            let hot = hovered == Some(Selection::Rel(e.id));
            let color = if selected {
                p.accent
            } else if touching || hot {
                theme::mix(edge_color, p.label, 0.5)
            } else {
                edge_color
            };
            let width = if selected { 2.5 } else { 1.4 } * self.zoom.clamp(0.6, 1.4);
            let [s, c, t] = self.edge_curve(rect, e);
            let pts: Vec<Pos2> = (0..=20).map(|k| bezier(s, c, t, k as f32 / 20.0)).collect();
            painter.add(Shape::line(pts, Stroke::new(width, color)));
            // Arrowhead along the curve's final direction.
            let dir = (t - bezier(s, c, t, 0.92)).normalized();
            let size = (9.0 * self.zoom.clamp(0.5, 1.4)).max(4.0);
            let base = t - dir * size;
            let arrow = vec![t, base + dir.rot90() * size * 0.45, base - dir.rot90() * size * 0.45];
            painter.add(Shape::convex_polygon(arrow, color, Stroke::NONE));
            if self.zoom > 0.55 {
                let mid = bezier(s, c, t, 0.5);
                let mut ang = (t - s).angle();
                if e.a == e.b {
                    ang = 0.0;
                } else if ang.abs() > std::f32::consts::FRAC_PI_2 {
                    ang += std::f32::consts::PI;
                }
                let font = FontId::proportional(10.0 * self.zoom.min(1.3));
                let text_color = if selected { p.accent } else { p.secondary };
                let galley = painter.layout_no_wrap(e.ty.to_string(), font, text_color);
                let size = galley.size();
                let rot = egui::emath::Rot2::from_angle(ang);
                let pad = vec2(4.0, 1.0);
                // A small plate behind the text so the line does not run through it.
                let corners = [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0)]
                    .map(|k| mid + rot * vec2(k.x * (size.x / 2.0 + pad.x), k.y * (size.y / 2.0 + pad.y)));
                painter.add(Shape::convex_polygon(corners.to_vec(), p.content, Stroke::NONE));
                let origin = mid - rot * (size / 2.0);
                painter.add(egui::epaint::TextShape::new(origin, galley, text_color).with_angle(ang));
            }
        }
        let r = RADIUS * self.zoom;
        for v in &self.nodes {
            let c = self.to_screen(rect, v.pos);
            if !rect.expand(r * 2.0).contains(c) {
                continue;
            }
            let selected = sel_node == Some(v.id);
            let hot = hovered == Some(Selection::Node(v.id));
            if selected {
                painter.circle_filled(c, r + 4.5, p.accent.gamma_multiply(0.35));
            }
            let fill = if hot && !selected { theme::mix(v.color, Color32::WHITE, 0.15) } else { v.color };
            painter.circle(c, r, fill, Stroke::new(1.5, theme::mix(v.color, Color32::BLACK, 0.18)));
            if selected {
                painter.circle_stroke(c, r + 2.0, Stroke::new(2.0, p.accent));
            }
            if self.zoom > 0.35 {
                let font = FontId::proportional((11.0 * self.zoom).clamp(7.0, 16.0));
                let job = egui::text::LayoutJob {
                    wrap: egui::text::TextWrapping::truncate_at_width(r * 1.75),
                    ..egui::text::LayoutJob::simple_singleline(v.caption.clone(), font, theme::NODE_TEXT)
                };
                let g = painter.layout_job(job);
                painter.galley(c - g.size() / 2.0, g, theme::NODE_TEXT);
            }
        }
        if self.picking {
            let tip = "Click the node the new relationship should point to. Press Esc to cancel.";
            let g = painter.layout_no_wrap(tip.into(), FontId::proportional(12.0), Color32::WHITE);
            let at = pos2(rect.center().x - g.size().x / 2.0, rect.top() + 14.0);
            let plate = Rect::from_min_size(at, g.size()).expand2(vec2(12.0, 6.0));
            painter.rect_filled(plate, plate.height() / 2.0, Color32::from_black_alpha(190));
            painter.galley(at, g, Color32::WHITE);
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.picking = false;
            }
        }
        if self.truncated {
            painter.text(
                rect.left_bottom() + vec2(12.0, -10.0),
                Align2::LEFT_BOTTOM,
                format!("Showing the first {MAX_NODES} nodes"),
                FontId::proportional(11.0),
                p.secondary,
            );
        }
        events
    }
}

fn bezier(a: Pos2, c: Pos2, b: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    (a.to_vec2() * u * u + c.to_vec2() * 2.0 * u * t + b.to_vec2() * t * t).to_pos2()
}

/// A faint dot grid that moves with the canvas, as in Freeform.
fn paint_dots(painter: &egui::Painter, rect: Rect, pan: Vec2, zoom: f32, p: &Palette) {
    let mut step = 28.0 * zoom;
    while step < 14.0 {
        step *= 2.0;
    }
    let color = if p.dark { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(18) };
    let origin = rect.center() + pan;
    let x0 = origin.x - ((origin.x - rect.left()) / step).floor() * step;
    let y0 = origin.y - ((origin.y - rect.top()) / step).floor() * step;
    let mut y = y0;
    while y < rect.bottom() {
        let mut x = x0;
        while x < rect.right() {
            painter.circle_filled(pos2(x, y), 1.0, color);
            x += step;
        }
        y += step;
    }
}
