//! Menu-bar icon and menu.

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Wry};

use crate::controller::{dispatch, dispatch_async, Shared};
use mr_core::detection::Event;

const TRAY_ID: &str = "main";

/// Menu items whose text/enabled state changes at runtime.
pub struct TrayItems {
    status: MenuItem<Wry>,
    start: MenuItem<Wry>,
    stop: MenuItem<Wry>,
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(
        app,
        "status",
        "Đang theo dõi cuộc họp…",
        false,
        None::<&str>,
    )?;
    let start = MenuItem::with_id(app, "start", "Bắt đầu ghi âm", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Dừng ghi âm", false, None::<&str>)?;
    let history = MenuItem::with_id(app, "history", "Lịch sử cuộc họp…", true, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Mở thư mục bản ghi", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Thoát MeeRe", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &start,
            &stop,
            &PredefinedMenuItem::separator(app)?,
            &history,
            &open,
            &quit,
        ],
    )?;

    let icon = Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(icon)
        .tooltip("MeeRe — AI meeting recorder")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            let shared = app.state::<Shared>();
            match event.id.as_ref() {
                "start" => dispatch_async(
                    app,
                    Event::ManualStart {
                        at_ms: shared.now_ms(),
                    },
                ),
                "stop" => dispatch_async(
                    app,
                    Event::ManualStop {
                        at_ms: shared.now_ms(),
                    },
                ),
                "history" => crate::ui::show_main(app),
                "open" => {
                    let root = shared.meetings_root();
                    let _ = std::fs::create_dir_all(&root);
                    let _ = crate::commands::reveal(&root);
                }
                "quit" => self::quit(app),
                _ => {}
            }
        })
        .build(app)?;

    app.manage(TrayItems {
        status,
        start,
        stop,
    });
    Ok(())
}

/// Updates menu items and the menu-bar title ("● 12:34" while recording).
/// `elapsed` = seconds recorded so far, or None when idle. Must not lock `Shared`.
pub fn refresh(app: &AppHandle, elapsed: Option<u64>) {
    let Some(items) = app.try_state::<TrayItems>() else {
        return;
    };
    let recording = elapsed.is_some();
    let _ = items.start.set_enabled(!recording);
    let _ = items.stop.set_enabled(recording);
    let status = match elapsed {
        Some(s) => format!("Đang ghi âm — {:02}:{:02}", s / 60, s % 60),
        None => "Đang theo dõi cuộc họp…".to_owned(),
    };
    let _ = items.status.set_text(status);
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let title = elapsed.map(|s| format!("● {:02}:{:02}", s / 60, s % 60));
        let tooltip = match &title {
            Some(t) => format!("MeeRe — đang ghi {t}"),
            None => "MeeRe".to_owned(),
        };
        let _ = tray.set_title(title);
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

/// Stops a running recording, then exits (tray item and the app menu's Cmd+Q).
pub fn quit(app: &AppHandle) {
    let shared = app.state::<Shared>();
    if shared.is_recording() {
        dispatch(
            app,
            Event::ManualStop {
                at_ms: shared.now_ms(),
            },
        );
    }
    app.exit(0);
}
