//! Windows and notifications.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

const CONSENT_LABEL: &str = "consent";
const CONSENT_W: f64 = 380.0;
const CONSENT_H: f64 = 196.0;

/// Small always-on-top window in the top-right corner asking to record.
/// `meeting_app` names the app in the prompt (a fixed key, never free text).
pub fn show_consent(app: &AppHandle, prompt_id: u64, meeting_app: Option<mr_platform::TapMode>) {
    close_consent(app);
    let key = match meeting_app {
        Some(mr_platform::TapMode::Teams) => "teams",
        Some(mr_platform::TapMode::Zoom) => "zoom",
        Some(mr_platform::TapMode::Zalo) => "zalo",
        Some(mr_platform::TapMode::Browser) => "browser",
        _ => "",
    };
    let url =
        WebviewUrl::App(format!("index.html?view=consent&prompt={prompt_id}&app={key}").into());
    let mut builder = WebviewWindowBuilder::new(app, CONSENT_LABEL, url)
        .title("Ghi âm cuộc họp?")
        .inner_size(CONSENT_W, CONSENT_H)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .decorations(false)
        .skip_taskbar(true)
        .focused(true);
    if let Some(monitor) = app.primary_monitor().ok().flatten() {
        let scale = monitor.scale_factor();
        let size = monitor.size().to_logical::<f64>(scale);
        builder = builder.position(size.width - CONSENT_W - 16.0, 40.0);
    }
    if let Err(e) = builder.build() {
        eprintln!("cannot open consent window: {e}");
    }
}

pub fn close_consent(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(CONSENT_LABEL) {
        let _ = w.close();
    }
}

const MAIN_LABEL: &str = "main";

/// While the history window is open the app behaves like a normal app (name and menu at the
/// top left, Dock icon, Cmd+Tab); once it is closed it goes back to living in the menu bar.
#[cfg(target_os = "macos")]
fn set_dock_visible(app: &AppHandle, visible: bool) {
    let policy = if visible {
        tauri::ActivationPolicy::Regular
    } else {
        tauri::ActivationPolicy::Accessory
    };
    if let Err(e) = app.set_activation_policy(policy) {
        eprintln!("cannot change activation policy: {e}");
    }
}

/// App menu shown while the history window is focused: About/Hide/Quit, and an Edit menu so
/// copy, paste and undo work in the text fields (macOS routes those shortcuts via the menu).
#[cfg(target_os = "macos")]
pub fn install_app_menu(app: &AppHandle) -> tauri::Result<()> {
    use tauri::menu::{AboutMetadata, MenuBuilder, MenuItem, PredefinedMenuItem, SubmenuBuilder};
    let close = MenuItem::with_id(
        app,
        "app_close_window",
        "Đóng cửa sổ",
        true,
        Some("CmdOrCtrl+W"),
    )?;
    let quit = MenuItem::with_id(app, "app_quit", "Thoát MeeRe", true, Some("CmdOrCtrl+Q"))?;
    let app_menu = SubmenuBuilder::new(app, "MeeRe")
        .item(&PredefinedMenuItem::about(
            app,
            Some("Giới thiệu MeeRe"),
            Some(AboutMetadata {
                comments: Some("AI meeting recorder app".into()),
                ..Default::default()
            }),
        )?)
        .separator()
        .item(&close)
        .item(&PredefinedMenuItem::hide(app, Some("Ẩn MeeRe"))?)
        .item(&PredefinedMenuItem::hide_others(
            app,
            Some("Ẩn ứng dụng khác"),
        )?)
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Sửa")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let window = SubmenuBuilder::new(app, "Cửa sổ").minimize().build()?;
    app.set_menu(
        MenuBuilder::new(app)
            .items(&[&app_menu, &edit, &window])
            .build()?,
    )?;
    app.on_menu_event(|app, event| match event.id().as_ref() {
        "app_close_window" => {
            if let Some(w) = app.get_webview_window(MAIN_LABEL) {
                let _ = w.close();
            }
        }
        "app_quit" => crate::tray::quit(app),
        _ => {}
    });
    Ok(())
}

/// History/settings window; reused if already open.
pub fn show_main(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    set_dock_visible(app, true);
    if let Some(w) = app.get_webview_window(MAIN_LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let url = WebviewUrl::App("index.html?view=main".into());
    let built = WebviewWindowBuilder::new(app, MAIN_LABEL, url)
        .title("MeeRe")
        .inner_size(1000.0, 680.0)
        .min_inner_size(760.0, 480.0)
        .center()
        .focused(true)
        .build();
    #[cfg(target_os = "macos")]
    if let Ok(w) = &built {
        let handle = app.clone();
        w.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                set_dock_visible(&handle, false);
            }
        });
    }
    match built {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("cannot open main window: {e}"),
    }
}

pub fn notify(app: &AppHandle, title: &str, body: &str) {
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        eprintln!("notification failed: {e}");
    }
}
