//! Drives the real interface headlessly and saves screenshots to target/screenshots.

use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, HarnessBuilder};
use rsgraph::{NodeId, Value};
use rsgraph_app::App;
use rsgraph_app::graph::Selection;

fn builder(dark: bool) -> HarnessBuilder<App> {
    let theme = if dark { eframe::egui::Theme::Dark } else { eframe::egui::Theme::Light };
    Harness::builder().with_size([1180.0, 760.0]).with_pixels_per_point(2.0).with_theme(theme).wgpu()
}

fn sample(dark: bool) -> Harness<'static, App> {
    let mut h = builder(dark).build_eframe(|cc| App::new(cc, Some(App::sample())));
    settle(&mut h);
    h
}

/// Steps until no query is running, then lets the layout and animations finish.
fn settle(h: &mut Harness<App>) {
    for _ in 0..500 {
        h.step();
        if !h.state().is_running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!h.state().is_running(), "query did not finish");
    for _ in 0..40 {
        h.step();
    }
}

fn run(h: &mut Harness<App>, query: &str) {
    h.state_mut().query = query.into();
    h.get_by_label("Run").click();
    h.step();
    settle(h);
}

/// Clicks a text field and types into it.
fn type_into(h: &mut Harness<App>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.step();
    h.get_by_label(label).type_text(text);
    h.step();
}

fn screenshot(h: &mut Harness<App>, name: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
    std::fs::create_dir_all(&dir).unwrap();
    h.render().expect("rendering works").save(dir.join(format!("{name}.png"))).unwrap();
}

#[test]
fn welcome_screen() {
    for dark in [false, true] {
        let mut h = builder(dark).build_eframe(|cc| App::new(cc, None));
        h.run_steps(5);
        h.get_by_label("Create New Database…");
        h.get_by_label("Open Existing Database…");
        screenshot(&mut h, if dark { "welcome-dark" } else { "welcome" });
        h.get_by_label("Explore Sample Movies").click();
        h.step();
        settle(&mut h);
        assert_eq!(h.state().db.as_ref().unwrap().name, "Movies");
    }
}

#[test]
fn browsing_the_sample() {
    for dark in [false, true] {
        let mut h = sample(dark);
        let (nodes, rels) = h.state().graph.len();
        assert_eq!((nodes, rels), (22, 36), "all nodes, connected");
        screenshot(&mut h, if dark { "graph-dark" } else { "graph" });

        // The sidebar lists labels; clicking one shows those nodes.
        h.get_all_by_label("Director").next().unwrap().click();
        h.step();
        settle(&mut h);
        assert_eq!(h.state().result().unwrap().rows.len(), 4);

        h.state_mut().select(Some(Selection::Node(NodeId(8))));
        settle(&mut h);
        // The inspector keeps its width; nothing in it may push it wider.
        let title = h.get_by_label("Keanu Reeves").rect();
        for _ in 0..100 {
            h.step();
        }
        let later = h.get_by_label("Keanu Reeves").rect();
        assert_eq!(title, later, "the inspector grew");
        assert!(1180.0 - title.left() < 300.0, "inspector too wide: {title:?}");
        screenshot(&mut h, if dark { "inspector-dark" } else { "inspector" });
    }
}

#[test]
fn table_text_and_errors() {
    let mut h = sample(false);
    run(&mut h, "MATCH (p:Person)-[r:ACTED_IN]->(m:Movie)\nRETURN p.name AS actor, m.title AS movie, r.roles AS roles, m.released AS year\nORDER BY year DESC, actor");
    assert_eq!(h.state().view, rsgraph_app::app::View::Table, "no nodes, so the table is chosen");
    assert_eq!(h.state().result().unwrap().rows.len(), 21);
    screenshot(&mut h, "table");
    h.get_by_label("Text").click();
    h.step();
    screenshot(&mut h, "text");

    run(&mut h, "MATCH (p:Person RETURN p");
    assert!(h.state().error().unwrap().contains("Expected"));
    screenshot(&mut h, "error");
}

#[test]
fn creating_editing_and_deleting() {
    let mut h = sample(false);
    // New node through the sheet.
    h.get_by_label("New Node").click();
    h.step();
    h.step();
    assert!(h.state().has_sheet());
    type_into(&mut h, "Person, Employee", "Person");
    type_into(&mut h, "name", "name");
    type_into(&mut h, "Ada Lovelace", "Ada");
    h.step();
    screenshot(&mut h, "new-node");
    h.get_by_label("Create").click();
    settle(&mut h);
    assert!(!h.state().has_sheet());
    let db = h.state().db.as_ref().unwrap().handle.clone();
    let r = db.execute("MATCH (p:Person {name: 'Ada'}) RETURN id(p)").unwrap();
    let id = NodeId(r.rows[0][0].as_i64().unwrap() as u64);
    assert!(h.state().graph.contains(id), "the new node is drawn");

    // Add a property in the inspector; "1815" is stored as a number.
    type_into(&mut h, "Name", "born");
    type_into(&mut h, "Value", "1815");
    h.get_by_label("Add Property").click();
    settle(&mut h);
    let born = db.node(id).unwrap().unwrap().props.get("born").cloned();
    assert_eq!(born, Some(Value::Int(1815)));

    // Delete, confirming in the alert.
    h.get_by_label("Delete Node…").click();
    h.step();
    h.step();
    screenshot(&mut h, "delete-alert");
    h.get_by_label("Delete").click();
    settle(&mut h);
    assert!(db.node(id).unwrap().is_none());
    assert!(!h.state().graph.contains(id));
}

#[test]
fn icon_png_is_valid() {
    let path = std::env::temp_dir().join(format!("rsgraph-icon-{}.png", std::process::id()));
    rsgraph_app::icon::write_png(&path, 64).unwrap();
    let img = image::open(&path).unwrap().to_rgba8();
    assert_eq!(img.dimensions(), (64, 64));
    assert_eq!(img.get_pixel(0, 0)[3], 0, "transparent corner");
    assert_eq!(img.get_pixel(32, 20)[3], 255, "opaque body");
    std::fs::remove_file(path).unwrap();
}
