//! Running on after the window is closed: the icon next to the clock, and messages from the system.

use openlto_service::home::Home;
use openlto_service::schedule::News;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager as _};

#[cfg(windows)]
use on_windows::message;

const TRAY: &str = "openlto";

pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Shows the icon next to the clock, or takes it away.
pub fn icon(app: &AppHandle, on: bool) {
    if !on {
        app.remove_tray_by_id(TRAY);
        return;
    }
    if app.tray_by_id(TRAY).is_some() {
        return;
    }
    let make = || -> tauri::Result<()> {
        let menu = Menu::with_items(app, &[&MenuItem::with_id(app, "open", "Open OpenLTO", true, None::<&str>)?, &MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?])?;
        let mut tray = TrayIconBuilder::with_id(TRAY).tooltip("OpenLTO").menu(&menu).show_menu_on_left_click(false);
        if let Some(i) = app.default_window_icon() {
            tray = tray.icon(i.clone());
        }
        tray.on_menu_event(|app, e| match e.id().as_ref() {
            "open" => show(app),
            "quit" if app.try_state::<Arc<Home>>().is_some_and(|h| h.busy()) => {
                show(app);
                crate::ask_first(app);
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show(tray.app_handle());
            }
        })
        .build(app)?;
        Ok(())
    };
    // Without it, OpenLTO still comes back from the Start menu, or whatever a desktop calls that. On Linux, the icon needs a
    // library that may not be there, and looking for it in vain is a panic.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(make));
}

/// Has the system show a message, unless somebody is looking at OpenLTO anyway. A click on it opens the window.
pub fn tell(app: &AppHandle, news: &News) {
    if app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false)) {
        return;
    }
    // Somebody may have turned messages off, and that's fine.
    let _ = message(app, news);
}

/// Most desktops have this. It's no loss if this one doesn't.
#[cfg(not(windows))]
fn message(_: &AppHandle, news: &News) -> std::io::Result<()> {
    let mut c = std::process::Command::new("notify-send").args(["--app-name=OpenLTO", "--icon=com.openlto.app", "--", &news.title, &news.text]).spawn()?;
    // Nobody else would clear it away.
    std::thread::spawn(move || drop(c.wait()));
    Ok(())
}

/// Has the desktop start OpenLTO, without its window, whenever this person signs in, or not anymore.
#[cfg(not(windows))]
pub fn at_sign_in(on: bool) -> Result<(), String> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
    let folder = set("XDG_CONFIG_HOME").or_else(|| set("HOME").map(|h| h.join(".config"))).ok_or("OpenLTO can't find your home folder.")?.join("autostart");
    let at = folder.join("com.openlto.app.desktop");
    let say = |e: std::io::Error| format!("OpenLTO couldn't change what starts when you sign in: {e}.");
    if !on {
        return std::fs::remove_file(at).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(say);
    }
    let program = std::env::current_exe().map_err(say)?;
    let text = entry(&program.display().to_string());
    if std::fs::read_to_string(&at).is_ok_and(|t| t == text) {
        return Ok(());
    }
    std::fs::create_dir_all(folder).and_then(|()| std::fs::write(at, text)).map_err(say)
}

/// In quotes, these four have to be marked, and a percent sign is doubled.
#[cfg(not(windows))]
fn entry(program: &str) -> String {
    let mut safe = String::new();
    for c in program.chars() {
        match c {
            '"' | '`' | '$' | '\\' => safe.extend(['\\', '\\', c]),
            '%' => safe.push_str("%%"),
            c => safe.push(c),
        }
    }
    format!("[Desktop Entry]\nType=Application\nName=OpenLTO\nComment=Runs automatic backups to tape\nExec=\"{safe}\" --quietly\nIcon=com.openlto.app\nTerminal=false\nX-GNOME-Autostart-enabled=true\n")
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn a_program_in_an_odd_place() {
        let e = super::entry("/home/me/100% \"mine\"/openlto-window");
        assert!(e.contains("Exec=\"/home/me/100%% \\\\\"mine\\\\\"/openlto-window\" --quietly\n"), "{e}");
    }
}

#[cfg(windows)]
mod on_windows {
    use super::{show, AppHandle, News};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    /// Windows only shows messages from programs it knows by a name of this kind.
    const NAME: &str = "OpenLTO.App";

    pub fn message(app: &AppHandle, news: &News) -> windows::core::Result<()> {
        let label: Vec<u16> = "OpenLTO\0".encode_utf16().collect();
        let key = HSTRING::from(format!(r"Software\Classes\AppUserModelId\{NAME}"));
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), w!("DisplayName"), REG_SZ.0, Some(label.as_ptr().cast()), (label.len() * 2) as u32) }.ok()?;
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(content(news)))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        let app = app.clone();
        toast.Activated(&TypedEventHandler::new(move |_, _| {
            show(&app);
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(NAME))?.Show(&toast)
    }

    fn content(news: &News) -> String {
        let safe = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        format!("<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>", safe(&news.title), safe(&news.text))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn names_with_odd_characters() {
            let c = content(&News { title: "R&D <old> is done".into(), text: "Verified on \"One\".".into() });
            assert!(c.contains("<text>R&amp;D &lt;old&gt; is done</text>"));
            XmlDocument::new().unwrap().LoadXml(&HSTRING::from(c)).unwrap();
        }
    }
}
