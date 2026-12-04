//! Windows and notifications.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

const CONSENT_LABEL: &str = "consent";
const CONSENT_W: f64 = 380.0;
const CONSENT_H: f64 = 178.0;

/// Small always-on-top window in the top-right corner asking to record.
pub fn show_consent(app: &AppHandle, prompt_id: u64) {
    close_consent(app);
    let url = WebviewUrl::App(format!("index.html?view=consent&prompt={prompt_id}").into());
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

/// History/settings window; reused if already open.
pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN_LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let url = WebviewUrl::App("index.html?view=main".into());
    let built = WebviewWindowBuilder::new(app, MAIN_LABEL, url)
        .title("Meeting Recorder")
        .inner_size(1000.0, 680.0)
        .min_inner_size(760.0, 480.0)
        .center()
        .focused(true)
        .build();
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
