#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use rsgraph_app::App;
use std::path::PathBuf;

fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    // Used by build.sh to make the .icns file.
    if first.as_deref() == Some("--write-icon") {
        let path = PathBuf::from(args.next().expect("--write-icon PATH SIZE"));
        let size = args.next().and_then(|s| s.parse().ok()).unwrap_or(1024);
        rsgraph_app::icon::write_png(&path, size).expect("could write the icon");
        return Ok(());
    }
    let file = first.map(PathBuf::from);

    let icon = egui::IconData { rgba: rsgraph_app::icon::rgba(256), width: 256, height: 256 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rsGraph")
            .with_app_id("dev.rsgraph.app")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 480.0])
            .with_icon(icon)
            .with_fullsize_content_view(true)
            .with_title_shown(false)
            .with_titlebar_shown(false),
        persist_window: true,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "rsGraph",
        options,
        Box::new(move |cc| {
            let db = match &file {
                Some(path) => App::open_path(path).ok(),
                None => None,
            };
            let app = App::new(cc, db);
            #[cfg(target_os = "macos")]
            let app = app.with_native_menu();
            Ok(Box::new(app))
        }),
    )
}
