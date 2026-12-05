//! Meeting Recorder menu-bar app: watches Teams, asks consent, records mic + Teams audio,
//! then transcribes and summarises locally. A history window lists past meetings.

mod commands;
mod controller;
mod jobs;
mod models;
mod recording;
mod retention;
mod settings;
mod tray;
mod ui;

use std::time::Duration;

use controller::{dispatch, Shared};
use mr_core::detection::{Event, SignalSnapshot};
use tauri::{AppHandle, Manager};

/// How often Teams' audio state is sampled.
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The consent window's answer. Ids from older prompts are ignored by the detector.
#[tauri::command]
fn consent_answer(app: AppHandle, prompt_id: u64, accept: bool) {
    let at_ms = app.state::<Shared>().now_ms();
    let event = if accept {
        Event::UserAccepted { prompt_id, at_ms }
    } else {
        Event::UserDeclined { prompt_id, at_ms }
    };
    // Commands run on the main thread here; don't block it on the controller lock.
    controller::dispatch_async(&app, event);
}

/// Samples Teams activity once per second and feeds it to the detector.
fn spawn_detector_loop(app: AppHandle) {
    std::thread::Builder::new()
        .name("teams-detector".into())
        .spawn(move || loop {
            let shared = app.state::<Shared>();
            let activity = mr_platform::teams_activity().unwrap_or_default();
            let snapshot = SignalSnapshot {
                teams_running: activity.running,
                teams_input_active: activity.input_active,
                own_input_active: shared.is_recording(),
                at_ms: shared.now_ms(),
            };
            dispatch(&app, Event::Tick(snapshot));
            if let Some(mode) = shared.recording_mode() {
                let mic = mr_audio::MicSource::default_input_name();
                let system = mr_platform::system_audio_signature(mode);
                controller::device_poll(&app, mic, system);
            }
            std::thread::sleep(POLL_INTERVAL);
        })
        .expect("failed to spawn detector thread");
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .invoke_handler(tauri::generate_handler![
            consent_answer,
            commands::list_meetings,
            commands::read_meeting_text,
            commands::open_meeting_folder,
            commands::rerun_meeting,
            commands::retry_meeting,
            commands::ai_status,
            commands::download_models,
            commands::get_autostart,
            commands::set_autostart,
            commands::llm_models,
            commands::pull_llm_model,
            commands::save_note,
            commands::get_transcript_lines,
            commands::save_transcript_lines,
            settings::get_settings,
            settings::set_settings,
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let data = app.path().app_data_dir()?;
            let root = data.join("meetings");
            app.manage(Shared::new(root.clone()));
            app.manage(models::Downloader::default());
            app.manage(models::LlmPuller::default());
            app.manage(settings::SettingsStore::load(data.join("settings.json")));
            retention::spawn(root.clone(), data.join("retention-last-run.txt"));
            app.manage(jobs::JobQueue::start(app.handle().clone(), root, data.join("models")));
            tray::create(app.handle())?;
            #[cfg(target_os = "macos")]
            ui::install_app_menu(app.handle())?;
            spawn_detector_loop(app.handle().clone());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Meeting Recorder")
        .run(|app, event| match event {
            // Tray-only app: closing a window must not quit.
            tauri::RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
            // Opening the app again (Finder, Launchpad, Spotlight) shows the history window.
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => ui::show_main(app),
            _ => {}
        });
}
