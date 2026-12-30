//! OpenLTO's window. What it shows is in `ui/app`, and what it does is in `crates/service`.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod background;
#[cfg(windows)]
mod setup;

use openlto_service::home::{Home, Trouble};
use openlto_service::real::Computer;
use openlto_service::{pictures, Service};
use serde_json::{json, Value};
use tauri::Manager as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind, MessageDialogResult};

/// Whether OpenLTO started without its window. The icon next to the clock then stays until it ends.
static WITHOUT_WINDOW: AtomicBool = AtomicBool::new(false);

/// Runs away from the window's own thread, because some of it takes a while.
#[tauri::command(async)]
fn call(app: tauri::AppHandle, name: &str, args: Value) -> Result<Value, String> {
    if name == "choose_folder" {
        let picked = app.dialog().file().set_title("Choose a folder").blocking_pick_folder();
        return Ok(picked.and_then(|p| p.into_path().ok()).map_or(Value::Null, |p| json!(p)));
    }
    if name == "choose_file" && args["kind"] == "open" {
        let picked = app.dialog().file().set_title("Choose the file with your key").add_filter("Text file", &["txt"]).blocking_pick_file();
        return Ok(picked.and_then(|p| p.into_path().ok()).map_or(Value::Null, |p| json!(p)));
    }
    if name == "choose_file" {
        let (title, usual, kind, end) = match args["kind"].as_str() {
            Some("report") => ("Save the report", "Tape drive report.txt", "Text file", "txt"),
            Some("key") => ("Save your key", "OpenLTO key.txt", "Text file", "txt"),
            _ => ("Save the list", "Files.xlsx", "Excel workbook", "xlsx"),
        };
        let picked = app.dialog().file().set_title(title).set_file_name(args["name"].as_str().unwrap_or(usual)).add_filter(kind, &[end]).blocking_save_file();
        return Ok(picked.and_then(|p| p.into_path().ok()).map_or(Value::Null, |p| json!(p)));
    }
    let Some(service) = app.try_state::<Arc<Home>>() else { return Err("OpenLTO is still looking for its data.".into()) };
    if name == "set" {
        // While the data is being moved, nothing can be set.
        let Some(now) = service.settings() else { return service.call(name, args) };
        let (before, wanted) = (now.sign_in, args["sign_in"] == true);
        let icon = args["background"] == true || WITHOUT_WINDOW.load(Ordering::Relaxed);
        // First what can go wrong, so that the setting says what's true.
        if before != wanted {
            at_sign_in(wanted)?;
        }
        let done = service.call(name, args).inspect_err(|_| {
            // The setting stays as it was, so this does too.
            if before != wanted {
                let _ = at_sign_in(before);
            }
        })?;
        let to_icon = app.clone();
        let _ = app.run_on_main_thread(move || background::icon(&to_icon, icon));
        return Ok(done);
    }
    service.call(name, args)
}

fn at_sign_in(on: bool) -> Result<(), String> {
    #[cfg(windows)]
    return setup::at_sign_in(on);
    #[cfg(not(windows))]
    background::at_sign_in(on)
}

/// Starts working with the data.
fn settle(app: &tauri::AppHandle, home: Home) {
    let home = Arc::new(home);
    let settings = home.settings().unwrap_or_default();
    // Started when somebody signed in, it stays out of the way if they want that.
    let hidden = settings.minimized && std::env::args().any(|a| a == "--quietly");
    WITHOUT_WINDOW.store(hidden, Ordering::Relaxed);
    let handle = app.clone();
    background::icon(&handle, settings.background || hidden);
    // Windows and Linux can use the same settings, but each starts its own programs. On Windows, the installer takes away how
    // older versions started. Nothing is written if it's already right.
    if (cfg!(windows) || home.moved()) && std::env::var_os("OPENLTO_DATA").is_none() {
        std::thread::spawn(move || drop(at_sign_in(settings.sign_in)));
    }
    home.keep_time(move |news| background::tell(&handle, &news));
    app.manage(home);
    if !hidden {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.show();
        }
    }
}

/// OpenLTO's data isn't where it was. Somebody may only have to connect a drive, or the folder is gone for good.
fn ask_where(app: &tauri::AppHandle, own: &Path, mut trouble: Trouble) -> Option<Home> {
    loop {
        let text = format!("OpenLTO can't open its data in {}.\n\n{}", trouble.folder.display(), trouble.text);
        let (again, other) = ("Try again", "Choose another folder");
        let buttons = MessageDialogButtons::YesNoCancelCustom(again.into(), other.into(), "Quit".into());
        match app.dialog().message(text).title("OpenLTO").kind(MessageDialogKind::Error).buttons(buttons).blocking_show_with_result() {
            MessageDialogResult::Custom(c) if c == again => {}
            MessageDialogResult::Yes => {}
            r if r == MessageDialogResult::No || r == MessageDialogResult::Custom(other.into()) => {
                let Some(picked) = app.dialog().file().set_title("Choose a folder for OpenLTO's data").blocking_pick_folder().and_then(|p| p.into_path().ok()) else { continue };
                if !Home::found(&picked) {
                    let text = format!("There's no OpenLTO data in {}.\n\nStart over there with empty lists? Nothing on your tapes changes, and you can add them again.", picked.display());
                    if !app.dialog().message(text).title("OpenLTO").kind(MessageDialogKind::Warning).buttons(MessageDialogButtons::OkCancelCustom("Start over".into(), "Cancel".into())).blocking_show() {
                        continue;
                    }
                }
                if let Err(text) = Home::choose(own, &picked) {
                    trouble = Trouble { folder: picked, text };
                    continue;
                }
            }
            _ => return None,
        }
        match Home::open(own, Box::new(|| Box::new(Computer))) {
            Ok(home) => return Some(home),
            Err(t) => trouble = t,
        }
    }
}

/// The window asks whether to stop what's going on.
fn ask_first(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.eval("closing()");
    }
}

fn main() {
    if std::env::args().nth(1).is_some_and(|a| a == pictures::ARGUMENT) {
        return pictures::serve();
    }
    if let Ok(me) = std::env::current_exe() {
        pictures::made_by(me);
    }
    #[cfg(windows)]
    if let setup::Next::Leave = setup::begin() {
        return;
    }
    let mut builder = tauri::Builder::default();
    // Two windows working on the same tape would spoil it. A second start brings the first one forward. One with a data folder
    // of its own is for trying things out.
    if std::env::var_os("OPENLTO_DATA").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }));
    }
    let built = builder
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            openlto_service::admin::settle_in();
            let own = Service::usual_folder();
            let own = std::path::absolute(&own).unwrap_or(own);
            match Home::open(&own, Box::new(|| Box::new(Computer))) {
                Ok(home) => settle(app.handle(), home),
                // Away from the window's own thread, which has to show the questions.
                Err(t) => {
                    let app = app.handle().clone();
                    std::thread::spawn(move || match ask_where(&app, &own, t) {
                        Some(home) => {
                            let to = app.clone();
                            let _ = app.run_on_main_thread(move || {
                                settle(&to, home);
                                if let Some(w) = to.get_webview_window("main") {
                                    let _ = w.eval("location.reload()");
                                }
                            });
                        }
                        None => app.exit(1),
                    });
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let Some(service) = window.try_state::<Arc<Home>>() else { return };
                if service.moving() {
                    // The window shows how far it is.
                    api.prevent_close();
                } else if service.in_background() {
                    // It goes on next to the clock, with whatever it's doing.
                    api.prevent_close();
                    let _ = window.hide();
                } else if service.busy() {
                    api.prevent_close();
                    ask_first(window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![call])
        .run(tauri::generate_context!());
    if built.is_err() {
        std::process::exit(1);
    }
}
