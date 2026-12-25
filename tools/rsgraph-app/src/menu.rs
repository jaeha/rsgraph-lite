//! Commands, and the native macOS menu bar that triggers them.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewDatabase,
    OpenDatabase,
    OpenSample,
    CloseDatabase,
    Compact,
    Run,
    Stop,
    NewNode,
    ShowGraph,
    ShowTable,
    ShowText,
    ToggleSidebar,
    ToggleInspector,
    ZoomToFit,
    Cut,
    Copy,
    Paste,
}

/// Shortcuts handled inside egui when there is no native menu to deliver them.
pub const SHORTCUTS: &[(egui::Modifiers, egui::Key, Action)] = {
    use egui::{Key, Modifiers as M};
    const CMD_SHIFT: M = M { shift: true, ..M::COMMAND };
    &[
        (M::COMMAND, Key::N, Action::NewDatabase),
        (M::COMMAND, Key::O, Action::OpenDatabase),
        (M::COMMAND, Key::W, Action::CloseDatabase),
        (M::COMMAND, Key::Enter, Action::Run),
        (M::COMMAND, Key::Period, Action::Stop),
        (CMD_SHIFT, Key::N, Action::NewNode),
        (M::COMMAND, Key::Num1, Action::ShowGraph),
        (M::COMMAND, Key::Num2, Action::ShowTable),
        (M::COMMAND, Key::Num3, Action::ShowText),
        (M::COMMAND, Key::Num0, Action::ZoomToFit),
    ]
};
use eframe::egui;

#[cfg(target_os = "macos")]
pub use mac::MacMenu;

#[cfg(target_os = "macos")]
mod mac {
    use super::Action;
    use eframe::egui;
    use muda::{AboutMetadata, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
    use std::sync::mpsc;

    pub struct MacMenu {
        _menu: Menu,
        items: Vec<(MenuId, Action)>,
        rx: mpsc::Receiver<MenuEvent>,
    }

    impl MacMenu {
        /// Replaces the default menu bar. Call once the application is running.
        pub fn install(ctx: &egui::Context) -> Option<MacMenu> {
            let mut items = Vec::new();
            let mut item = |text: &str, accel: Option<&str>, action: Action| {
                let accel = accel.map(|a| a.parse().expect("valid accelerator"));
                let m = MenuItem::new(text, true, accel);
                items.push((m.id().clone(), action));
                m
            };
            let sep = PredefinedMenuItem::separator;
            let about = AboutMetadata {
                name: Some("rsGraph".into()),
                // macOS shows "Version <short_version> (<version>)".
                short_version: Some(rsgraph::VERSION.into()),
                version: Some(rsgraph::RELEASE_DATE.into()),
                authors: Some(vec![rsgraph::AUTHOR.into()]),
                copyright: Some(format!("© {} {}", &rsgraph::RELEASE_DATE[..4], rsgraph::AUTHOR)),
                comments: Some("An embedded graph database".into()),
                ..Default::default()
            };
            let app = Submenu::with_items(
                "rsGraph",
                true,
                &[
                    &PredefinedMenuItem::about(Some("About rsGraph"), Some(about)),
                    &sep(),
                    &PredefinedMenuItem::services(None),
                    &sep(),
                    &PredefinedMenuItem::hide(Some("Hide rsGraph")),
                    &PredefinedMenuItem::hide_others(None),
                    &PredefinedMenuItem::show_all(None),
                    &sep(),
                    &PredefinedMenuItem::quit(Some("Quit rsGraph")),
                ],
            )
            .ok()?;
            let file = Submenu::with_items(
                "File",
                true,
                &[
                    &item("New Database…", Some("CmdOrCtrl+N"), Action::NewDatabase),
                    &item("Open…", Some("CmdOrCtrl+O"), Action::OpenDatabase),
                    &item("Open Sample Database", None, Action::OpenSample),
                    &sep(),
                    &item("Close", Some("CmdOrCtrl+W"), Action::CloseDatabase),
                    &sep(),
                    &item("Compact Database", None, Action::Compact),
                ],
            )
            .ok()?;
            let edit = Submenu::with_items(
                "Edit",
                true,
                &[
                    &item("Cut", Some("CmdOrCtrl+X"), Action::Cut),
                    &item("Copy", Some("CmdOrCtrl+C"), Action::Copy),
                    &item("Paste", Some("CmdOrCtrl+V"), Action::Paste),
                    &PredefinedMenuItem::select_all(None),
                ],
            )
            .ok()?;
            let query = Submenu::with_items(
                "Query",
                true,
                &[
                    &item("Run Query", Some("CmdOrCtrl+Enter"), Action::Run),
                    &item("Stop", Some("CmdOrCtrl+."), Action::Stop),
                    &sep(),
                    &item("New Node…", Some("CmdOrCtrl+Shift+N"), Action::NewNode),
                ],
            )
            .ok()?;
            let view = Submenu::with_items(
                "View",
                true,
                &[
                    &item("as Graph", Some("CmdOrCtrl+1"), Action::ShowGraph),
                    &item("as Table", Some("CmdOrCtrl+2"), Action::ShowTable),
                    &item("as Text", Some("CmdOrCtrl+3"), Action::ShowText),
                    &sep(),
                    &item("Zoom to Fit", Some("CmdOrCtrl+0"), Action::ZoomToFit),
                    &sep(),
                    &item("Show Sidebar", Some("Ctrl+CmdOrCtrl+S"), Action::ToggleSidebar),
                    &item("Show Inspector", Some("Alt+CmdOrCtrl+I"), Action::ToggleInspector),
                    &sep(),
                    &PredefinedMenuItem::fullscreen(Some("Enter Full Screen")),
                ],
            )
            .ok()?;
            let window = Submenu::with_items(
                "Window",
                true,
                &[&PredefinedMenuItem::minimize(None), &PredefinedMenuItem::maximize(Some("Zoom"))],
            )
            .ok()?;
            let menu = Menu::with_items(&[&app, &file, &edit, &query, &view, &window]).ok()?;
            menu.init_for_nsapp();
            window.set_as_windows_menu_for_nsapp();

            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e| {
                let _ = tx.send(e);
                ctx.request_repaint();
            })));
            Some(MacMenu { _menu: menu, items, rx })
        }

        pub fn poll(&self) -> Vec<Action> {
            self.rx
                .try_iter()
                .filter_map(|e| self.items.iter().find(|(id, _)| *id == e.id).map(|(_, a)| *a))
                .collect()
        }
    }
}
