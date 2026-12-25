//! The main window: sidebar, toolbar, query editor, results and inspector.

use crate::format;
use crate::graph::{self, Event, GraphView, Selection, caption, plain};
use crate::menu::{Action, SHORTCUTS};
use crate::theme::{self, BOLD, Palette, SEMIBOLD};
use crate::widgets::{self, ButtonKind, Icon, Leading};
use eframe::egui::{
    self, Align, Color32, FontId, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers,
    Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle, Ui, UiBuilder, Vec2,
    ViewportCommand, pos2, text::LayoutJob, vec2,
};
use rsgraph::{Database, Node, NodeId, QueryResult, Relationship, Schema, TokenKind, Value, params};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

/// A change to make once the interface code no longer borrows the app.
type Deferred = Option<Box<dyn FnOnce(&mut App)>>;

const TOOLBAR: f32 = 52.0;
const TRAFFIC_LIGHTS: f32 = 78.0;
const LIMIT_HINT: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Graph,
    Table,
    Text,
}

pub struct Db {
    pub handle: Database,
    pub name: String,
    pub path: Option<PathBuf>,
    pub schema: Schema,
}

enum Purpose {
    Main,
    Expand(NodeId),
}

struct Running {
    rx: mpsc::Receiver<rsgraph::Result<(QueryResult, Vec<Relationship>)>>,
    started: Instant,
    purpose: Purpose,
}

enum Outcome {
    Rows(QueryResult),
    Failed { message: String, offset: Option<usize> },
}

enum Sheet {
    NewNode { labels: String, props: Vec<(String, String)>, focus: bool },
    NewRel { from: NodeId, to: NodeId, ty: String, focus: bool },
    Delete { what: Selection, title: String, detail: String },
    Message { title: String, detail: String },
}

/// The selected item, with editable copies of its properties.
struct Inspected {
    sel: Selection,
    node: Option<Node>,
    rel: Option<Relationship>,
    /// (key, text in the field)
    fields: Vec<(String, String)>,
    new_key: String,
    new_value: String,
    new_label: String,
}

pub struct App {
    pub db: Option<Db>,
    pub query: String,
    pub view: View,
    pub graph: GraphView,
    pub show_sidebar: bool,
    pub show_inspector: bool,
    history: Vec<String>,
    recent: Vec<String>,
    running: Option<Running>,
    outcome: Option<Outcome>,
    /// The query that produced `outcome`, for marking syntax errors.
    ran: String,
    sheet: Option<Sheet>,
    inspected: Option<Inspected>,
    connect_from: Option<NodeId>,
    icon: Option<TextureHandle>,
    ctx: egui::Context,
    #[cfg(target_os = "macos")]
    menu: Option<crate::menu::MacMenu>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, db: Option<Db>) -> App {
        theme::install(&cc.egui_ctx);
        let load = |key| cc.storage.and_then(|s| eframe::get_value::<Vec<String>>(s, key)).unwrap_or_default();
        let mut app = App {
            db: None,
            query: "MATCH (n) RETURN n LIMIT 100".into(),
            view: View::Graph,
            graph: GraphView::default(),
            show_sidebar: true,
            show_inspector: true,
            history: load("history"),
            recent: load("recent"),
            running: None,
            outcome: None,
            ran: String::new(),
            sheet: None,
            inspected: None,
            connect_from: None,
            icon: None,
            ctx: cc.egui_ctx.clone(),
            #[cfg(target_os = "macos")]
            menu: None,
        };
        if let Some(db) = db {
            app.set_db(db);
        }
        app
    }

    /// Installs the native menu bar; only for the real app, not for tests.
    #[cfg(target_os = "macos")]
    pub fn with_native_menu(mut self) -> Self {
        self.menu = crate::menu::MacMenu::install(&self.ctx);
        self
    }

    pub fn open_path(path: &Path) -> rsgraph::Result<Db> {
        let handle = Database::open(path)?;
        let schema = handle.schema()?;
        let name = path.file_stem().map_or("Untitled".into(), |s| s.to_string_lossy().into_owned());
        Ok(Db { handle, name, path: Some(path.to_owned()), schema })
    }

    pub fn sample() -> Db {
        let handle = Database::open_in_memory();
        crate::sample::load(&handle).expect("the sample data is valid");
        let schema = handle.schema().expect("the database is open");
        Db { handle, name: "Movies".into(), path: None, schema }
    }

    pub fn set_db(&mut self, db: Db) {
        if let Some(path) = &db.path {
            let p = path.to_string_lossy().into_owned();
            self.recent.retain(|r| *r != p);
            self.recent.insert(0, p);
            self.recent.truncate(8);
        }
        self.db = Some(db);
        self.outcome = None;
        self.graph.clear();
        self.inspected = None;
        self.query = "MATCH (n) RETURN n LIMIT 100".into();
        self.run_query();
    }

    fn close_db(&mut self) {
        if let Some(r) = &self.running
            && let Some(db) = &self.db
        {
            db.handle.interrupt();
            let _ = r.rx.recv();
        }
        self.running = None;
        self.db = None;
        self.outcome = None;
        self.graph.clear();
        self.inspected = None;
    }

    fn refresh_schema(&mut self) {
        if let Some(db) = &mut self.db
            && let Ok(s) = db.handle.schema()
        {
            db.schema = s;
        }
    }

    fn fail(&mut self, title: &str, e: impl std::fmt::Display) {
        self.sheet = Some(Sheet::Message { title: title.into(), detail: e.to_string() });
    }

    /// The last successful result.
    pub fn result(&self) -> Option<&QueryResult> {
        match &self.outcome {
            Some(Outcome::Rows(r)) => Some(r),
            _ => None,
        }
    }
    /// The last error message.
    pub fn error(&self) -> Option<&str> {
        match &self.outcome {
            Some(Outcome::Failed { message, .. }) => Some(message),
            _ => None,
        }
    }
    /// Selects a node or relationship as if it had been clicked.
    pub fn select(&mut self, sel: Option<Selection>) {
        self.graph.selected = sel;
        self.graph_event(Event::Select(sel));
    }
    pub fn has_sheet(&self) -> bool {
        self.sheet.is_some()
    }

    // ---- running queries ----

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn run_query(&mut self) {
        let q = self.query.trim().to_owned();
        if q.is_empty() || self.running.is_some() {
            return;
        }
        self.history.retain(|h| *h != q);
        self.history.insert(0, q.clone());
        self.history.truncate(50);
        self.ran = self.query.clone();
        self.start(q, params! {}, Purpose::Main);
    }

    fn start(&mut self, q: String, params: rsgraph::Params, purpose: Purpose) {
        let Some(db) = &self.db else { return };
        let handle = db.handle.clone();
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = handle.execute_with(&q, params).and_then(|r| {
                // Show how the returned nodes connect, as Neo4j Browser does.
                let ids: Vec<NodeId> = r.nodes.keys().copied().take(graph::MAX_NODES).collect();
                let extra = if ids.len() > 1 { handle.relationships_between(&ids)? } else { vec![] };
                Ok((r, extra))
            });
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.running = Some(Running { rx, started: Instant::now(), purpose });
    }

    fn stop(&self) {
        if self.running.is_some()
            && let Some(db) = &self.db
        {
            db.handle.interrupt();
        }
    }

    fn poll(&mut self) {
        let Some(running) = &self.running else { return };
        let Ok(result) = running.rx.try_recv() else {
            self.ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        let purpose = self.running.take().expect("checked above").purpose;
        match (result, purpose) {
            (Ok((r, extra)), Purpose::Main) => {
                let rels = r.rels.values().cloned().chain(extra);
                self.graph.show_only(r.nodes.values().cloned(), rels);
                self.inspected = None;
                if r.nodes.is_empty() && self.view == View::Graph && !r.columns.is_empty() {
                    self.view = View::Table;
                } else if !r.nodes.is_empty() && self.view == View::Table && r.columns.iter().all(|c| {
                    r.rows.iter().all(|row| {
                        let i = r.columns.iter().position(|x| x == c).unwrap_or(0);
                        matches!(row[i], Value::Node(_) | Value::Rel(_) | Value::Path(_))
                    })
                }) {
                    self.view = View::Graph;
                }
                let wrote = format::changes(&r).is_some();
                self.outcome = Some(Outcome::Rows(r));
                if wrote {
                    self.refresh_schema();
                }
            }
            (Ok((r, extra)), Purpose::Expand(id)) => {
                let rels = r.rels.values().cloned().chain(extra);
                self.graph.merge(r.nodes.values().cloned(), rels, Some(id));
            }
            (Err(e), Purpose::Main) => {
                let offset = match &e {
                    rsgraph::Error::Syntax { offset, .. } => Some(*offset),
                    _ => None,
                };
                self.outcome = Some(Outcome::Failed { message: e.to_string(), offset });
            }
            (Err(e), Purpose::Expand(_)) => self.fail("Couldn’t expand the node", e),
        }
    }

    fn expand(&mut self, id: NodeId) {
        let q = "MATCH (n)-[r]-(m) WHERE id(n) = $id RETURN n, r, m LIMIT 200".to_string();
        self.start(q, params! { "id" => id.0 as i64 }, Purpose::Expand(id));
    }

    fn browse(&mut self, query: String) {
        if self.running.is_some() {
            return;
        }
        self.query = query;
        self.view = View::Graph;
        self.run_query();
    }

    // ---- editing ----

    /// Runs `f` in a transaction and reports failures.
    fn change(&mut self, what: &str, f: impl FnOnce(&mut rsgraph::Transaction) -> rsgraph::Result<()>) -> bool {
        let Some(db) = &self.db else { return false };
        let result = db.handle.begin().and_then(|mut tx| {
            f(&mut tx)?;
            tx.commit()
        });
        match result {
            Ok(()) => {
                self.refresh_schema();
                true
            }
            Err(e) => {
                self.fail(&format!("Couldn’t {what}"), e);
                false
            }
        }
    }

    fn inspect(&mut self, sel: Option<Selection>) {
        let Some(db) = &self.db else { return };
        self.inspected = sel.map(|sel| {
            let (node, rel) = match sel {
                Selection::Node(n) => (db.handle.node(n).ok().flatten(), None),
                Selection::Rel(r) => (None, db.handle.rel(r).ok().flatten()),
            };
            let props = node.as_ref().map(|n| &n.props).or(rel.as_ref().map(|r| &r.props));
            let fields =
                props.into_iter().flatten().map(|(k, v)| (k.to_string(), plain(v))).collect();
            Inspected {
                sel,
                node,
                rel,
                fields,
                new_key: String::new(),
                new_value: String::new(),
                new_label: String::new(),
            }
        });
        if self.inspected.as_ref().is_some_and(|i| i.node.is_none() && i.rel.is_none()) {
            self.inspected = None;
        }
        if let Some(Selection::Node(id)) = sel {
            let node = self.inspected.as_ref().and_then(|i| i.node.clone());
            self.graph.refresh_node(id, node.as_ref());
        }
    }

    fn reinspect(&mut self) {
        let sel = self.inspected.as_ref().map(|i| i.sel);
        self.inspect(sel);
    }

    fn set_prop(&mut self, sel: Selection, key: &str, value: Value) {
        let ok = self.change("save the property", |tx| match sel {
            Selection::Node(n) => tx.set_node_prop(n, key, value),
            Selection::Rel(r) => tx.set_rel_prop(r, key, value),
        });
        let _ = ok;
        self.reinspect();
    }

    fn delete(&mut self, what: Selection) {
        let ok = self.change("delete", |tx| match what {
            Selection::Node(n) => tx.delete_node(n).map(drop),
            Selection::Rel(r) => tx.delete_rel(r).map(drop),
        });
        if ok {
            match what {
                Selection::Node(n) => self.graph.remove(n),
                Selection::Rel(r) => self.graph.remove_rel(r),
            }
            self.inspected = None;
        }
    }

    fn ask_delete(&mut self, what: Selection) {
        let Some(db) = &self.db else { return };
        let (title, detail) = match what {
            Selection::Node(n) => {
                let name = db.handle.node(n).ok().flatten().map_or(format!("#{}", n.0), |n| caption(&n));
                let degree = db
                    .handle
                    .execute_with("MATCH (n) WHERE id(n) = $id RETURN degree(n)", params! { "id" => n.0 as i64 })
                    .ok()
                    .and_then(|r| r.rows.first()?.first()?.as_i64())
                    .unwrap_or(0);
                let rels = if degree > 0 {
                    format!(" Its {} will be deleted too.", format::count(degree as usize, "relationship"))
                } else {
                    String::new()
                };
                (format!("Delete “{name}”?"), format!("{rels} You can’t undo this action.").trim().to_owned())
            }
            Selection::Rel(r) => {
                let ty = db.handle.rel(r).ok().flatten().map_or(String::new(), |r| r.rel_type.to_string());
                (format!("Delete this {ty} relationship?"), "You can’t undo this action.".into())
            }
        };
        self.sheet = Some(Sheet::Delete { what, title, detail });
    }

    // ---- files ----

    fn new_database(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("New Database")
            .set_file_name("Untitled.gd")
            .add_filter("Graph Database", &["gd"])
            .save_file()
        else {
            return;
        };
        // The save panel already asked about replacing; start from an empty file.
        if path.exists()
            && let Err(e) = std::fs::remove_file(&path)
        {
            return self.fail("Couldn’t replace the file", e);
        }
        self.open(&path);
    }

    fn open_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Open Database")
            .add_filter("Graph Database", &["gd"])
            .add_filter("All Files", &["*"])
            .pick_file()
        {
            self.open(&path);
        }
    }

    pub fn open(&mut self, path: &Path) {
        self.close_db();
        match App::open_path(path) {
            Ok(db) => self.set_db(db),
            Err(e) => {
                let p = path.to_string_lossy();
                self.recent.retain(|r| *r != p);
                self.fail(&format!("“{}” couldn’t be opened", path.file_name().unwrap_or_default().to_string_lossy()), e);
            }
        }
    }

    fn act(&mut self, a: Action) {
        let has_db = self.db.is_some();
        match a {
            Action::NewDatabase => self.new_database(),
            Action::OpenDatabase => self.open_dialog(),
            Action::OpenSample => {
                self.close_db();
                self.set_db(App::sample());
            }
            Action::CloseDatabase => self.close_db(),
            Action::Compact => {
                if let Some(db) = &self.db {
                    let before = db.schema.file_size;
                    match db.handle.compact() {
                        Ok(()) => {
                            self.refresh_schema();
                            let after = self.db.as_ref().map_or(0, |d| d.schema.file_size);
                            self.sheet = Some(Sheet::Message {
                                title: "Database compacted".into(),
                                detail: format!("The file shrank from {} to {}.", format::bytes(before), format::bytes(after)),
                            });
                        }
                        Err(e) => self.fail("Couldn’t compact the database", e),
                    }
                }
            }
            Action::Run if has_db => self.run_query(),
            Action::Stop => self.stop(),
            Action::NewNode if has_db => {
                self.sheet = Some(Sheet::NewNode { labels: String::new(), props: vec![(String::new(), String::new())], focus: true })
            }
            Action::ShowGraph => self.view = View::Graph,
            Action::ShowTable => self.view = View::Table,
            Action::ShowText => self.view = View::Text,
            Action::ToggleSidebar => self.show_sidebar = !self.show_sidebar,
            Action::ToggleInspector => self.show_inspector = !self.show_inspector,
            Action::ZoomToFit => self.graph.fit(),
            Action::Cut => self.ctx.send_viewport_cmd(ViewportCommand::RequestCut),
            Action::Copy => self.ctx.send_viewport_cmd(ViewportCommand::RequestCopy),
            Action::Paste => self.ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Action::Run | Action::NewNode => {}
        }
    }

    // ---- layout ----

    fn draggable_titlebar(&self, ui: &Ui, rect: Rect) {
        let r = ui.interact(rect, ui.scope_id().with("titlebar"), Sense::click_and_drag());
        if r.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if r.double_clicked() {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
        }
    }

    fn sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, p.separator));
        let top = Rect::from_min_size(rect.min, vec2(rect.width(), TOOLBAR));
        self.draggable_titlebar(ui, top);
        // No toggle button: as in Finder, drag the edge past the minimum width to hide the sidebar,
        // drag the left edge to bring it back, or use View ▸ Show Sidebar.
        ui.add_space(TOOLBAR - 8.0);
        let Some(db) = &self.db else { return };
        let schema = db.schema.clone();
        let mut browse = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::NONE.inner_margin(Margin::symmetric(10, 0)).show(ui, |ui| {
                widgets::section_header(ui, "Database");
                let all = format::count(schema.node_count, "node");
                if widgets::sidebar_row(ui, Leading::Icon(Icon::Database), &db.name, Some(all), false).clicked() {
                    browse = Some("MATCH (n) RETURN n LIMIT 300".to_string());
                }
                if !schema.labels.is_empty() {
                    widgets::section_header(ui, "Node Labels");
                }
                for (label, n) in &schema.labels {
                    let dot = Leading::Dot(theme::label_color(label, p.dark));
                    if widgets::sidebar_row(ui, dot, label, Some(n.to_string()), false).clicked() {
                        browse = Some(format!("MATCH (n:{}) RETURN n LIMIT {LIMIT_HINT}", rsgraph::quote_name(label)));
                    }
                }
                if !schema.relationship_types.is_empty() {
                    widgets::section_header(ui, "Relationship Types");
                }
                for (ty, n) in &schema.relationship_types {
                    if widgets::sidebar_row(ui, Leading::Icon(Icon::Arrow), ty, Some(n.to_string()), false).clicked() {
                        browse = Some(format!(
                            "MATCH p = ()-[:{}]->() RETURN p LIMIT {LIMIT_HINT}",
                            rsgraph::quote_name(ty)
                        ));
                    }
                }
                if !schema.indexes.is_empty() {
                    widgets::section_header(ui, "Indexes");
                }
                for i in &schema.indexes {
                    let text = format!(":{}({})", i.label, i.key);
                    let kind = if i.unique { "unique" } else { "" };
                    widgets::sidebar_row(ui, Leading::Icon(Icon::Index), &text, Some(kind.into()), false)
                        .on_hover_text(&i.name);
                }
                if !self.history.is_empty() {
                    widgets::section_header(ui, "Recent Queries");
                }
                for h in self.history.iter().take(8) {
                    let one_line = h.split_whitespace().collect::<Vec<_>>().join(" ");
                    if widgets::sidebar_row(ui, Leading::Icon(Icon::Clock), &one_line, None, false)
                        .on_hover_text(h)
                        .clicked()
                    {
                        self.query = h.clone();
                    }
                }
                ui.add_space(12.0);
            });
        });
        if let Some(q) = browse {
            self.browse(q);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        self.draggable_titlebar(ui, rect);
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.separator));
        let mut child = ui.new_child(
            UiBuilder::new().max_rect(rect.shrink2(vec2(12.0, 0.0))).layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut child;
        ui.add_space(if self.show_sidebar { 6.0 } else { TRAFFIC_LIGHTS - 12.0 });
        let Some(db) = &self.db else { return };
        ui.vertical(|ui| {
            ui.add_space(9.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new(&db.name).size(13.0).variation("wght", BOLD));
            let s = &db.schema;
            let mut sub = format!("{} · {}", format::count(s.node_count, "node"), format::count(s.relationship_count, "relationship"));
            if db.path.is_none() {
                sub += " · In Memory";
            }
            ui.label(RichText::new(sub).size(11.0).color(p.secondary));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if widgets::tool_button(ui, Icon::Inspector, "Inspector", self.show_inspector).clicked() {
                self.show_inspector = !self.show_inspector;
            }
            let enabled = self.running.is_none();
            if ui
                .add_enabled_ui(enabled, |ui| widgets::tool_button(ui, Icon::Plus, "New Node", false))
                .inner
                .clicked()
            {
                self.act(Action::NewNode);
            }
            ui.add_space(8.0);
            widgets::segmented(
                ui,
                &mut self.view,
                &[(View::Graph, Icon::Graph, "Graph"), (View::Table, Icon::Table, "Table"), (View::Text, Icon::Text, "Text")],
            );
        });
    }

    fn editor(&mut self, ui: &mut Ui, p: &Palette) {
        let run_shortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);
        if ui.input_mut(|i| i.consume_shortcut(&run_shortcut)) {
            self.run_query();
        }
        let error_at = match &self.outcome {
            Some(Outcome::Failed { offset: Some(o), .. }) if self.ran == self.query => Some(*o),
            _ => None,
        };
        let dark = p.dark;
        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap: f32| {
            let mut job = highlight(text.as_str(), dark, error_at);
            job.wrap.max_width = wrap;
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let border = if p.dark { Color32::from_white_alpha(22) } else { Color32::from_black_alpha(30) };
        Frame::NONE
            .fill(p.field)
            .stroke(Stroke::new(0.5, border))
            .corner_radius(9)
            .inner_margin(Margin { left: 10, right: 8, top: 8, bottom: 8 })
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    let width = ui.available_width() - 40.0;
                    let lines = self.query.lines().count().clamp(2, 10);
                    let edit = TextEdit::multiline(&mut self.query)
                        .code_editor()
                        .frame(Frame::NONE)
                        .desired_rows(lines)
                        .desired_width(width)
                        .hint_text("Write a Cypher query, e.g. MATCH (p:Person) RETURN p")
                        .layouter(&mut layouter);
                    let r = ui.add(edit);
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Query"));
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        let running = self.running.is_some();
                        let (icon, tip) = if running { (Icon::Stop, "Stop (⌘.)") } else { (Icon::Play, "Run Query (⌘↩)") };
                        let (rect, b) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                        b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, if running { "Stop" } else { "Run" }));
                        let fill = if b.is_pointer_button_down_on() { theme::mix(p.accent, Color32::BLACK, 0.15) } else { p.accent };
                        ui.painter().circle_filled(rect.center(), 15.0, fill);
                        let icon_rect = Rect::from_center_size(rect.center() + vec2(if running { 0.0 } else { 1.0 }, 0.0), Vec2::splat(13.0));
                        widgets::paint_icon(ui.painter(), icon_rect, icon, Color32::WHITE);
                        if b.on_hover_text(tip).clicked() {
                            if running { self.stop() } else { self.run_query() }
                        }
                    });
                });
            });
    }

    fn results(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.available_rect_before_wrap();
        if let Some(Outcome::Failed { message, .. }) = &self.outcome {
            let message = message.clone();
            ui.add_space(4.0);
            Frame::NONE
                .fill(p.red.gamma_multiply(0.10))
                .stroke(Stroke::new(0.5, p.red.gamma_multiply(0.4)))
                .corner_radius(8)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 8.0, p.red);
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "!", FontId::proportional(12.0), Color32::WHITE);
                        ui.label(RichText::new(message).color(p.label));
                    });
                });
            return;
        }
        let Some(Outcome::Rows(r)) = &self.outcome else {
            if self.running.is_some() {
                ui.centered_and_justified(|ui| ui.spinner());
            } else {
                widgets::placeholder(ui, rect, Icon::Graph, "No Results", "Run a query to see your graph.");
            }
            return;
        };
        if r.columns.is_empty() {
            let text = format::changes(r).unwrap_or_else(|| "The query completed without changes.".into());
            widgets::placeholder(ui, rect, Icon::Check, &text, "Run a query with RETURN to see data.");
            return;
        }
        let body = Frame::NONE
            .fill(p.content)
            .stroke(Stroke::new(0.5, p.separator))
            .corner_radius(9);
        match self.view {
            View::Graph => {
                if self.graph.is_empty() {
                    widgets::placeholder(ui, rect, Icon::Graph, "No Nodes", "This result has no nodes to draw. Try the table view.");
                    return;
                }
                let events = body.show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    let inner = ui.max_rect();
                    // The canvas has square corners, so inset it inside the rounded frame.
                    let events = ui.scope_builder(UiBuilder::new().max_rect(inner.shrink(1.0)), |ui| {
                        ui.set_clip_rect(inner.shrink(1.0));
                        self.graph.picking = self.connect_from.is_some();
                        self.graph.ui(ui)
                    }).inner;
                    self.legend(ui, inner, p);
                    events
                }).inner;
                for e in events {
                    self.graph_event(e);
                }
            }
            View::Table => {
                body.show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    table(ui, r, p);
                });
            }
            View::Text => {
                let mut text = format::ascii_table(r, 1000);
                body.show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut text)
                                .code_editor()
                                .frame(Frame::NONE)
                                .margin(Margin::same(12))
                                .desired_width(f32::INFINITY)
                                .interactive(true),
                        );
                    });
                });
            }
        }
    }

    /// Colour key for the labels on screen, with the zoom-to-fit button.
    fn legend(&mut self, ui: &mut Ui, rect: Rect, p: &Palette) {
        let Some(db) = &self.db else { return };
        let area = Rect::from_min_size(rect.min + vec2(12.0, 10.0), vec2(rect.width() - 24.0, 24.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(area).layout(Layout::left_to_right(Align::Center)));
        child.spacing_mut().item_spacing.x = 5.0;
        let mut browse = None;
        for (label, _) in db.schema.labels.iter().take(8) {
            if widgets::chip(&mut child, label, theme::label_color(label, p.dark), false)
                .on_hover_text(format!("Show all :{label} nodes"))
                .clicked()
            {
                browse = Some(format!("MATCH (n:{}) RETURN n LIMIT {LIMIT_HINT}", rsgraph::quote_name(label)));
            }
        }
        child.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::tool_button(ui, Icon::Fit, "Zoom to Fit (⌘0)", false).clicked() {
                self.graph.fit();
            }
        });
        if let Some(q) = browse {
            self.browse(q);
        }
    }

    fn graph_event(&mut self, e: Event) {
        match e {
            Event::Select(s) => {
                self.inspect(s);
                if s.is_some() {
                    self.show_inspector = true;
                }
            }
            Event::Expand(id) => {
                if self.running.is_none() {
                    self.expand(id);
                }
            }
            Event::Hide(id) => {
                self.graph.remove(id);
                if self.inspected.as_ref().is_some_and(|i| i.sel == Selection::Node(id)) {
                    self.inspected = None;
                }
            }
            Event::Delete(s) => self.ask_delete(s),
            Event::Pick(to) => {
                if let Some(from) = self.connect_from.take() {
                    self.sheet = Some(Sheet::NewRel { from, to, ty: String::new(), focus: true });
                }
            }
        }
    }

    fn status(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.separator));
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(14.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
        let ui = &mut child;
        let small = |t: String| RichText::new(t).size(11.0).color(p.secondary);
        if let Some(r) = &self.running {
            ui.spinner();
            ui.label(small(format!("Running… {}", format::duration(r.started.elapsed()))));
        } else if let Some(Outcome::Rows(r)) = &self.outcome {
            let mut parts = vec![format::count(r.rows.len(), "row")];
            if let Some(c) = format::changes(r) {
                parts.insert(0, c);
            }
            parts.push(format::duration(r.elapsed));
            ui.label(small(parts.join(" · ")));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(db) = &self.db {
                let where_ = match &db.path {
                    Some(path) => format::bytes(db.schema.file_size) + " · " + &path.to_string_lossy(),
                    None => "Not saved to disk".into(),
                };
                let job = LayoutJob {
                    wrap: egui::text::TextWrapping::truncate_at_width(ui.available_width() * 0.6),
                    ..LayoutJob::simple_singleline(where_, FontId::proportional(11.0), p.tertiary.gamma_multiply(1.6))
                };
                ui.label(job);
            }
            if !self.graph.is_empty() && self.view == View::Graph {
                let (n, e) = self.graph.len();
                ui.label(small(format!("{} · {}   ", format::count(n, "node"), format::count(e, "relationship"))));
            }
        });
    }

    fn inspector(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.painter().vline(rect.left() + 0.5, rect.y_range(), Stroke::new(1.0, p.separator));
        ui.add_space(14.0);
        let Some(ins) = &mut self.inspected else {
            let rect = ui.available_rect_before_wrap();
            widgets::placeholder(ui, rect, Icon::Inspector, "No Selection", "Click a node or relationship.");
            return;
        };
        let disabled = self.running.is_some();
        let mut action: Deferred = None;
        let sel = ins.sel;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_enabled_ui(!disabled, |ui| {
            Frame::NONE.inner_margin(Margin::symmetric(16, 0)).show(ui, |ui| {
                ui.set_max_width(ui.available_width());
                // Header
                let (title, color, kind) = match (&ins.node, &ins.rel) {
                    (Some(n), _) => {
                        let c = n.labels.first().map_or(Color32::GRAY, |l| theme::label_color(l, p.dark));
                        (caption(n), c, format!("Node #{}", n.id.0))
                    }
                    (_, Some(r)) => (r.rel_type.to_string(), p.secondary, format!("Relationship #{}", r.id.0)),
                    _ => return,
                };
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                    if ins.node.is_some() {
                        ui.painter().circle_filled(r.center(), 18.0, color);
                    } else {
                        ui.painter().rect_filled(r.shrink(2.0), 8.0, p.fill);
                        widgets::paint_icon(ui.painter(), r.shrink(9.0), Icon::Arrow, p.secondary);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add_space(1.0);
                        ui.label(RichText::new(&title).size(15.0).variation("wght", SEMIBOLD));
                        ui.label(RichText::new(kind).size(11.0).color(p.secondary));
                    });
                });
                ui.add_space(8.0);

                if let Some(n) = &ins.node {
                    group_title(ui, "Labels", p);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                        for l in &n.labels {
                            if widgets::chip(ui, l, theme::label_color(l, p.dark), true).on_hover_text("Remove Label").clicked() {
                                let (id, l) = (n.id, l.to_string());
                                action = Some(Box::new(move |app: &mut App| {
                                    app.change("remove the label", |tx| tx.remove_label(id, &l));
                                    app.reinspect();
                                }));
                            }
                        }
                    });
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let r = widgets::text_field(ui, &mut ins.new_label, "Add Label", ui.available_width() - 1.0);
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !ins.new_label.trim().is_empty() {
                            let (id, l) = (n.id, ins.new_label.trim().to_owned());
                            action = Some(Box::new(move |app: &mut App| {
                                app.change("add the label", |tx| tx.add_label(id, &l));
                                app.reinspect();
                            }));
                        }
                    });
                }
                if let Some(r) = &ins.rel {
                    group_title(ui, "Connects", p);
                    for (dir, id) in [("From", r.from), ("To", r.to)] {
                        let name = self.db.as_ref().and_then(|d| d.handle.node(id).ok().flatten()).map_or(format!("#{}", id.0), |n| caption(&n));
                        ui.horizontal(|ui| {
                            ui.add_sized([44.0, 18.0], egui::Label::new(RichText::new(dir).color(p.secondary)));
                            if ui.link(name).clicked() {
                                action = Some(Box::new(move |app: &mut App| {
                                    app.graph.selected = Some(Selection::Node(id));
                                    app.inspect(Some(Selection::Node(id)));
                                }));
                            }
                        });
                    }
                }

                group_title(ui, "Properties", p);
                let originals: Vec<(String, Value)> = ins
                    .node
                    .as_ref()
                    .map(|n| &n.props)
                    .or(ins.rel.as_ref().map(|r| &r.props))
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect();
                if ins.fields.is_empty() {
                    ui.label(RichText::new("None").color(p.tertiary));
                }
                let label_w = 86.0;
                for (key, text) in &mut ins.fields {
                    ui.horizontal(|ui| {
                        let job = LayoutJob {
                            wrap: egui::text::TextWrapping::truncate_at_width(label_w),
                            halign: Align::RIGHT,
                            ..LayoutJob::simple_singleline(key.clone(), FontId::proportional(12.0), p.secondary)
                        };
                        ui.allocate_ui_with_layout(vec2(label_w, 22.0), Layout::right_to_left(Align::Center), |ui| {
                            ui.label(job).on_hover_text(key.as_str());
                        });
                        let w = ui.available_width() - 30.0 - ui.spacing().item_spacing.x;
                        let r = widgets::labeled_field(ui, text, key, w);
                        let original = originals.iter().find(|(k, _)| k == key).map(|(_, v)| plain(v));
                        if r.lost_focus() && original.as_deref() != Some(text.as_str()) {
                            let (k, v) = (key.clone(), format::parse_value(text));
                            action = Some(Box::new(move |app: &mut App| app.set_prop(sel, &k, v)));
                        }
                        if widgets::tool_button(ui, Icon::Minus, "Remove Property", false).clicked() {
                            let k = key.clone();
                            action = Some(Box::new(move |app: &mut App| app.set_prop(sel, &k, Value::Null)));
                        }
                    });
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 2.0 * ui.spacing().item_spacing.x - 30.0) / 2.0;
                    widgets::text_field(ui, &mut ins.new_key, "Name", w);
                    let r = widgets::text_field(ui, &mut ins.new_value, "Value", w);
                    let submit = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let add = widgets::tool_button(ui, Icon::Plus, "Add Property", false).clicked();
                    if (submit || add) && !ins.new_key.trim().is_empty() {
                        let (k, v) = (ins.new_key.trim().to_owned(), format::parse_value(&ins.new_value));
                        action = Some(Box::new(move |app: &mut App| app.set_prop(sel, &k, v)));
                    }
                });
                ui.add(egui::Label::new(RichText::new("Values like 42, true or [1, 2] are stored as numbers, booleans and lists.").size(11.0).color(p.tertiary)).wrap());

                ui.add_space(18.0);
                if let Selection::Node(id) = sel {
                    ui.horizontal(|ui| {
                        if widgets::push_button_icon(ui, Some(Icon::Expand), "Expand", ButtonKind::Normal).on_hover_text("Show this node’s neighbours (double-click)").clicked() {
                            action = Some(Box::new(move |app: &mut App| app.expand(id)));
                        }
                        if widgets::push_button_icon(ui, Some(Icon::Link), "Connect…", ButtonKind::Normal).on_hover_text("Create a relationship to another node").clicked() {
                            action = Some(Box::new(move |app: &mut App| {
                                app.connect_from = Some(id);
                                app.view = View::Graph;
                            }));
                        }
                    });
                    ui.add_space(4.0);
                }
                let label = if matches!(sel, Selection::Node(_)) { "Delete Node…" } else { "Delete Relationship…" };
                if widgets::push_button_icon(ui, Some(Icon::Trash), label, ButtonKind::Destructive).clicked() {
                    action = Some(Box::new(move |app: &mut App| app.ask_delete(sel)));
                }
            });
            });
        });
        if let Some(f) = action {
            f(self);
        }
    }

    fn sheets(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(sheet) = &mut self.sheet else { return };
        let mut close = false;
        let mut then: Deferred = None;
        let frame = Frame::NONE
            .fill(ctx.global_style().visuals.window_fill)
            .stroke(ctx.global_style().visuals.window_stroke)
            .corner_radius(12)
            .shadow(ctx.global_style().visuals.window_shadow)
            .inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("sheet"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(if p.dark { 90 } else { 40 }));
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        let alert_like = matches!(sheet, Sheet::Delete { .. } | Sheet::Message { .. });
        let response = modal.show(ctx, |ui| {
            ui.set_width(if alert_like { 220.0 } else { 380.0 });
            match sheet {
                Sheet::NewNode { labels, props, focus } => {
                    ui.label(RichText::new("New Node").size(15.0).variation("wght", BOLD));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Labels").size(12.0).color(p.secondary));
                    let r = widgets::text_field(ui, labels, "Person, Employee", ui.available_width());
                    if std::mem::take(focus) {
                        r.request_focus();
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("Properties").size(12.0).color(p.secondary));
                    let mut remove = None;
                    for (i, (k, v)) in props.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            let w = (ui.available_width() - 2.0 * ui.spacing().item_spacing.x - 30.0) / 2.0;
                            widgets::text_field(ui, k, "name", w);
                            widgets::text_field(ui, v, "Ada Lovelace", w);
                            if widgets::tool_button(ui, Icon::Minus, "Remove", false).clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        props.remove(i);
                    }
                    if widgets::push_button_icon(ui, Some(Icon::Plus), "Add Property", ButtonKind::Normal).clicked() {
                        props.push((String::new(), String::new()));
                    }
                    ui.add_space(16.0);
                    let (cancel, ok) = buttons(ui, "Create", ButtonKind::Primary);
                    close = cancel;
                    if ok || enter {
                        let labels: Vec<String> = labels
                            .split([',', ':', ' '])
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(String::from)
                            .collect();
                        let props: Vec<(String, Value)> = props
                            .iter()
                            .filter(|(k, _)| !k.trim().is_empty())
                            .map(|(k, v)| (k.trim().to_owned(), format::parse_value(v)))
                            .collect();
                        close = true;
                        then = Some(Box::new(move |app: &mut App| {
                            let mut created = None;
                            let ok = app.change("create the node", |tx| {
                                let l: Vec<&str> = labels.iter().map(String::as_str).collect();
                                let pr: Vec<(&str, Value)> = props.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                                created = Some(tx.create_node(&l, &pr)?);
                                Ok(())
                            });
                            if let (true, Some(id), Some(db)) = (ok, created, &app.db)
                                && let Ok(Some(n)) = db.handle.node(id)
                            {
                                app.view = View::Graph;
                                app.graph.merge([n], [], app.graph.node_ids().first().copied());
                                app.graph.selected = Some(Selection::Node(id));
                                app.inspect(Some(Selection::Node(id)));
                                app.show_inspector = true;
                                if app.outcome.is_none() || matches!(app.outcome, Some(Outcome::Failed { .. })) {
                                    app.outcome = Some(Outcome::Rows(QueryResult { columns: vec!["n".into()], ..Default::default() }));
                                }
                            }
                        }));
                    }
                }
                Sheet::NewRel { from, to, ty, focus } => {
                    let name = |id: &NodeId| {
                        self.db.as_ref().and_then(|d| d.handle.node(*id).ok().flatten()).map_or(format!("#{}", id.0), |n| caption(&n))
                    };
                    ui.label(RichText::new("New Relationship").size(15.0).variation("wght", BOLD));
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{}  →  {}", name(from), name(to))).color(p.secondary));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Type").size(12.0).color(p.secondary));
                    let r = widgets::text_field(ui, ty, "KNOWS", ui.available_width());
                    if std::mem::take(focus) {
                        r.request_focus();
                    }
                    ui.add_space(16.0);
                    let (cancel, ok) = buttons(ui, "Create", ButtonKind::Primary);
                    close = cancel;
                    if (ok || enter) && !ty.trim().is_empty() {
                        close = true;
                        let (from, to, ty) = (*from, *to, ty.trim().to_owned());
                        then = Some(Box::new(move |app: &mut App| {
                            let mut created = None;
                            if app.change("create the relationship", |tx| {
                                created = Some(tx.create_rel(from, &ty, to, &[])?);
                                Ok(())
                            }) && let (Some(id), Some(db)) = (created, &app.db)
                                && let Ok(Some(r)) = db.handle.rel(id)
                            {
                                app.graph.merge([], [r], None);
                                app.graph.selected = Some(Selection::Rel(id));
                                app.inspect(Some(Selection::Rel(id)));
                            }
                        }));
                    }
                }
                Sheet::Delete { what, title, detail } => {
                    let (cancel, ok) = alert(ui, p, true, title, detail, Some("Cancel"), "Delete", ButtonKind::Destructive);
                    close = cancel;
                    if ok {
                        close = true;
                        let what = *what;
                        then = Some(Box::new(move |app: &mut App| app.delete(what)));
                    }
                }
                Sheet::Message { title, detail } => {
                    let (_, ok) = alert(ui, p, false, title, detail, None, "OK", ButtonKind::Primary);
                    close = ok || enter;
                }
            }
        });
        if response.should_close() || close {
            self.sheet = None;
        }
        if let Some(f) = then {
            f(self);
        }
    }

    fn welcome(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        self.draggable_titlebar(ui, Rect::from_min_size(rect.min, vec2(rect.width(), TOOLBAR)));
        let icon = self.icon.get_or_insert_with(|| {
            let size = 256;
            let image = egui::ColorImage::from_rgba_unmultiplied([size, size], &crate::icon::rgba(size as u32));
            ui.ctx().load_texture("app-icon", image, egui::TextureOptions::LINEAR)
        });
        let icon = icon.id();
        let has_recent = !self.recent.is_empty();
        let left = if has_recent { Rect::from_min_max(rect.min, pos2(rect.left() + rect.width() * 0.58, rect.bottom())) } else { rect };
        let mut action = None;
        let col_w = 300.0;
        let top = left.center().y - 190.0;
        let mut col = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(pos2(left.center().x - col_w / 2.0, top), vec2(col_w, 420.0))).layout(Layout::top_down(Align::Center)));
        col.add(egui::Image::new((icon, Vec2::splat(128.0))));
        col.add_space(6.0);
        col.label(RichText::new("rsGraph").size(30.0).variation("wght", BOLD));
        col.label(RichText::new(format!("Version {} · {}", rsgraph::VERSION, rsgraph::RELEASE_DATE)).size(13.0).color(p.secondary));
        col.add_space(28.0);
        for (icon, title, detail, a) in [
            (Icon::Plus, "Create New Database…", "Start an empty graph in a new file", Action::NewDatabase),
            (Icon::Folder, "Open Existing Database…", "Choose a .gd file", Action::OpenDatabase),
            (Icon::Graph, "Explore Sample Movies", "Try queries on a small movie graph", Action::OpenSample),
        ] {
            if welcome_row(&mut col, icon, title, detail, p).clicked() {
                action = Some(a);
            }
        }
        if has_recent {
            let side = Rect::from_min_max(pos2(left.right(), rect.top()), rect.max);
            ui.painter().rect_filled(side, 0.0, p.sidebar);
            ui.painter().vline(side.left(), side.y_range(), Stroke::new(1.0, p.separator));
            let mut list = ui.new_child(UiBuilder::new().max_rect(side.shrink2(vec2(10.0, 0.0)).with_min_y(side.top() + TOOLBAR)).layout(Layout::top_down(Align::Min)));
            widgets::section_header(&mut list, "Recent Databases");
            let mut open = None;
            for path in &self.recent {
                let pb = PathBuf::from(path);
                let name = pb.file_stem().map_or(path.clone(), |s| s.to_string_lossy().into_owned());
                let dir = pb.parent().map(|d| d.to_string_lossy().replace(&std::env::var("HOME").unwrap_or_default(), "~")).unwrap_or_default();
                let (r, resp) = list.allocate_exact_size(vec2(list.available_width(), 40.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if resp.hovered() {
                    list.painter().rect_filled(r, 6.0, p.fill);
                }
                widgets::paint_icon(list.painter(), Rect::from_center_size(pos2(r.left() + 18.0, r.center().y), Vec2::splat(20.0)), Icon::Doc, p.accent);
                list.painter().text(pos2(r.left() + 36.0, r.top() + 7.0), egui::Align2::LEFT_TOP, &name, FontId::proportional(13.0), p.label);
                let job = LayoutJob {
                    wrap: egui::text::TextWrapping::truncate_at_width(r.width() - 44.0),
                    ..LayoutJob::simple_singleline(dir, FontId::proportional(11.0), p.secondary)
                };
                let g = list.painter().layout_job(job);
                list.painter().galley(pos2(r.left() + 36.0, r.top() + 23.0), g, p.secondary);
                if resp.on_hover_text(path).clicked() {
                    open = Some(pb);
                }
            }
            if let Some(path) = open {
                self.open(&path);
            }
        }
        if let Some(a) = action {
            self.act(a);
        }
    }
}

fn group_title(ui: &mut Ui, text: &str, p: &Palette) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).size(11.0).variation("wght", SEMIBOLD).color(p.secondary));
    ui.add_space(2.0);
}

/// Cancel and a default button, right-aligned in that order as on macOS.
fn buttons(ui: &mut Ui, ok: &str, kind: ButtonKind) -> (bool, bool) {
    let mut out = (false, false);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 24.0), Layout::right_to_left(Align::Center), |ui| {
        out.1 = widgets::push_button(ui, ok, kind).clicked();
        out.0 = widgets::push_button(ui, "Cancel", ButtonKind::Normal).clicked();
    });
    out
}

/// An alert in the style of macOS 11 and later: centred icon, title and text, with buttons
/// sharing the full width.
#[allow(clippy::too_many_arguments)]
fn alert(
    ui: &mut Ui,
    p: &Palette,
    warn: bool,
    title: &str,
    detail: &str,
    cancel: Option<&str>,
    ok: &str,
    kind: ButtonKind,
) -> (bool, bool) {
    let mut out = (false, false);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        let c = r.center();
        let painter = ui.painter();
        if warn {
            let color = p.orange;
            let pts = vec![c + vec2(0.0, -23.0), c + vec2(26.0, 21.0), c + vec2(-26.0, 21.0)];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::new(4.0, color)));
            painter.text(c + vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, "!", FontId::proportional(26.0), Color32::WHITE);
        } else {
            painter.circle_filled(c, 26.0, p.accent);
            painter.text(c, egui::Align2::CENTER_CENTER, "i", FontId::proportional(28.0), Color32::WHITE);
        }
        ui.add_space(8.0);
        ui.label(RichText::new(title).size(13.0).variation("wght", BOLD));
        ui.add_space(2.0);
        ui.label(RichText::new(detail).size(11.0));
        ui.add_space(14.0);
    });
    let n = if cancel.is_some() { 2.0 } else { 1.0 };
    let w = (ui.available_width() - ui.spacing().item_spacing.x * (n - 1.0)) / n;
    ui.horizontal(|ui| {
        if let Some(c) = cancel {
            out.0 = widgets::push_button_sized(ui, c, ButtonKind::Normal, w).clicked();
        }
        out.1 = widgets::push_button_sized(ui, ok, kind, w).clicked();
    });
    out
}

fn welcome_row(ui: &mut Ui, icon: Icon, title: &str, detail: &str, p: &Palette) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(r, 8.0, p.fill);
    }
    let badge = Rect::from_center_size(pos2(r.left() + 24.0, r.center().y), Vec2::splat(30.0));
    painter.rect_filled(badge, 7.0, p.accent.gamma_multiply(0.14));
    widgets::paint_icon(painter, badge.shrink(7.0), icon, p.accent);
    let font = |s| FontId::proportional(s);
    painter.text(pos2(r.left() + 50.0, r.top() + 8.0), egui::Align2::LEFT_TOP, title, font(13.0), p.label);
    painter.text(pos2(r.left() + 50.0, r.top() + 26.0), egui::Align2::LEFT_TOP, detail, font(11.0), p.secondary);
    resp
}

/// Colours for Cypher, following Xcode's default themes.
fn highlight(src: &str, dark: bool, error_at: Option<usize>) -> LayoutJob {
    let pick = |light: (u8, u8, u8), dark_: (u8, u8, u8)| {
        let (r, g, b) = if dark { dark_ } else { light };
        Color32::from_rgb(r, g, b)
    };
    let p = if dark { theme::DARK } else { theme::LIGHT };
    let color = |k: TokenKind| match k {
        TokenKind::Keyword => pick((155, 35, 147), (252, 95, 163)),
        TokenKind::String => pick((196, 26, 22), (252, 106, 93)),
        TokenKind::Number => pick((28, 0, 207), (208, 191, 105)),
        TokenKind::Function => pick((50, 109, 116), (103, 183, 164)),
        TokenKind::Label => pick((11, 79, 121), (93, 216, 255)),
        TokenKind::Parameter => pick((108, 54, 169), (161, 103, 230)),
        TokenKind::Comment => pick((93, 108, 121), (108, 121, 134)),
        TokenKind::Name | TokenKind::Symbol => p.label,
        TokenKind::Invalid => p.label,
    };
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    let mut at = 0;
    let fmt = |c: Color32, err: bool| egui::TextFormat {
        font_id: font.clone(),
        color: c,
        underline: if err { Stroke::new(1.5, p.red) } else { Stroke::NONE },
        background: if err { p.red.gamma_multiply(0.15) } else { Color32::TRANSPARENT },
        line_height: Some(18.0),
        ..Default::default()
    };
    let spans = rsgraph::highlight(src);
    let err_range = error_at.map(|o| {
        let o = o.min(src.len());
        // Mark the token at the error, or the last character when the query ended early.
        match spans.iter().find(|(r, _)| r.start <= o && o < r.end.max(r.start + 1)) {
            Some((r, _)) => r.clone(),
            None => {
                let start = src[..o].char_indices().next_back().map_or(0, |(i, _)| i);
                start..o.max(start + 1).min(src.len())
            }
        }
    });
    let overlaps = |a: &std::ops::Range<usize>| err_range.as_ref().is_some_and(|e| a.start < e.end && e.start < a.end);
    for (range, kind) in spans {
        if range.start > at {
            let gap = at..range.start;
            job.append(&src[gap.clone()], 0.0, fmt(p.label, overlaps(&gap)));
        }
        job.append(&src[range.clone()], 0.0, fmt(color(kind), overlaps(&range)));
        at = range.end;
    }
    if at < src.len() {
        let rest = at..src.len();
        job.append(&src[rest.clone()], 0.0, fmt(p.label, overlaps(&rest)));
    }
    job
}

/// A virtualised table with a sticky header and alternating rows, like an AppKit table view.
fn table(ui: &mut Ui, r: &QueryResult, p: &Palette) {
    const ROW: f32 = 24.0;
    let sample = r.rows.len().min(200);
    let widths: Vec<f32> = (0..r.columns.len())
        .map(|i| {
            let header = r.columns[i].chars().count() as f32 * 7.5 + 28.0;
            let body = r.rows[..sample].iter().map(|row| format::cell(&row[i], r).0.chars().count() as f32 * 7.0 + 30.0).fold(0.0, f32::max);
            header.max(body).clamp(70.0, 420.0)
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 16.0;
    let full = ui.available_rect_before_wrap();
    ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = total.max(full.width());
        let (header, _) = ui.allocate_exact_size(vec2(width, ROW + 4.0), Sense::hover());
        let mut x = header.left() + 8.0;
        for (i, c) in r.columns.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(x, header.top()), vec2(widths[i], header.height()));
            ui.painter().text(cell.left_center() + vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, c, FontId::proportional(12.0), p.secondary);
            if i > 0 {
                ui.painter().vline(x, cell.y_range().shrink(6.0), Stroke::new(1.0, p.separator));
            }
            x += widths[i];
        }
        ui.painter().hline(header.x_range(), header.bottom() - 0.5, Stroke::new(1.0, p.separator));
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, ROW, r.rows.len(), |ui, range| {
            for i in range {
                let (row_rect, resp) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
                let row_rect = row_rect.shrink2(vec2(6.0, 0.0));
                if i % 2 == 1 {
                    ui.painter().rect_filled(row_rect, 5.0, p.alternate_row);
                }
                if resp.hovered() {
                    ui.painter().rect_filled(row_rect, 5.0, p.fill);
                }
                let mut x = row_rect.left() + 2.0;
                for (j, v) in r.rows[i].iter().enumerate() {
                    let cell = Rect::from_min_size(pos2(x, row_rect.top()), vec2(widths[j], ROW));
                    let (text, label) = format::cell(v, r);
                    let mut tx = cell.left() + 8.0;
                    if let Some(l) = label {
                        ui.painter().circle_filled(pos2(tx + 4.0, cell.center().y), 4.0, theme::label_color(&l, p.dark));
                        tx += 14.0;
                    }
                    let color = match v {
                        Value::Null => p.tertiary,
                        Value::Int(_) | Value::Float(_) => if p.dark { Color32::from_rgb(208, 191, 105) } else { Color32::from_rgb(28, 0, 207) },
                        _ => p.label,
                    };
                    let job = LayoutJob {
                        wrap: egui::text::TextWrapping::truncate_at_width(cell.right() - tx - 6.0),
                        ..LayoutJob::simple_singleline(text, FontId::proportional(13.0), color)
                    };
                    let g = ui.painter().layout_job(job);
                    ui.painter().galley(pos2(tx, cell.center().y - g.size().y / 2.0), g, color);
                    x += widths[j];
                }
                resp.on_hover_ui(|ui| {
                    ui.set_max_width(420.0);
                    for (c, v) in r.columns.iter().zip(&r.rows[i]) {
                        ui.label(RichText::new(c).size(11.0).color(p.secondary));
                        ui.label(RichText::new(format::detailed(v, r)).monospace());
                    }
                });
            }
        });
    });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(&ctx);
        frame.set_traffic_lights_position(&ctx, egui::Rangef::new(0.0, TOOLBAR), 20.0);
        self.poll();

        #[cfg(target_os = "macos")]
        let has_menu = self.menu.is_some();
        #[cfg(not(target_os = "macos"))]
        let has_menu = false;
        #[cfg(target_os = "macos")]
        let mut actions: Vec<Action> = self.menu.as_ref().map(|m| m.poll()).unwrap_or_default();
        #[cfg(not(target_os = "macos"))]
        let mut actions: Vec<Action> = Vec::new();
        if !has_menu && self.sheet.is_none() {
            for (m, k, a) in SHORTCUTS {
                if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(*m, *k))) {
                    actions.push(*a);
                }
            }
        }
        for a in actions {
            self.act(a);
        }

        if self.db.is_none() {
            egui::CentralPanel::no_frame().show(ui, |ui| {
                ui.painter().rect_filled(ui.max_rect(), 0.0, p.content);
                self.welcome(ui, &p);
            });
            self.sheets(&ctx, &p);
            return;
        }

        let (before, mut shown) = (self.show_sidebar, self.show_sidebar);
        egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(230.0)
            .size_range(190.0..=340.0)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(p.sidebar))
            .show_collapsible(ui, &mut shown, |ui| self.sidebar(ui, &p));
        if self.show_sidebar == before {
            self.show_sidebar = shown;
        }
        egui::Panel::top("toolbar")
            .exact_size(TOOLBAR)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(p.window_toolbar()))
            .show(ui, |ui| self.toolbar(ui, &p));
        let (before, mut shown) = (self.show_inspector, self.show_inspector);
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(300.0)
            .size_range(250.0..=440.0)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(p.window_toolbar()))
            .show_collapsible(ui, &mut shown, |ui| self.inspector(ui, &p));
        if self.show_inspector == before {
            self.show_inspector = shown;
        }
        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(p.window_toolbar()))
            .show(ui, |ui| self.status(ui, &p));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            ui.painter().rect_filled(rect, 0.0, p.window_toolbar());
            let mut inner = ui.new_child(UiBuilder::new().max_rect(rect.shrink(12.0)).layout(Layout::top_down(Align::Min)));
            self.editor(&mut inner, &p);
            inner.add_space(10.0);
            self.results(&mut inner, &p);
        });
        self.sheets(&ctx, &p);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "history", &self.history);
        eframe::set_value(storage, "recent", &self.recent);
    }
}

impl Palette {
    /// Background of the toolbar and the area around the editor and results.
    pub fn window_toolbar(&self) -> Color32 {
        if self.dark { Color32::from_rgb(36, 36, 38) } else { Color32::from_rgb(246, 246, 246) }
    }
}
