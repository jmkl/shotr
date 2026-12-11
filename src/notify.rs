//! "Saved" notification from the tray icon (a toast on Windows 10/11).
//! Clicking it opens the file in its default app.
use crate::tray;
use std::path::PathBuf;
use std::sync::Mutex;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONHAND, SW_SHOWNORMAL};

/// The file behind the latest notification. Windows does not say which
/// notification was clicked, so a click opens the newest file.
static LAST: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Safe to call from any thread.
pub fn saved(title: &str, path: PathBuf) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let text = format!("{name}\nClick to open");
    if let Ok(mut last) = LAST.lock() {
        *last = Some(path);
    }
    tray::balloon(title, &text);
}

/// Call when the notification is clicked.
pub fn open_last() {
    let Some(path) = LAST.lock().ok().and_then(|p| p.clone()) else {
        return;
    };
    let file = HSTRING::from(path.as_os_str());
    unsafe {
        let result = ShellExecuteW(
            HWND::default(),
            w!("open"),
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        // 32 or less means failure, e.g. the file was moved or deleted.
        if result.0 as isize <= 32 {
            let _ = MessageBeep(MB_ICONHAND);
        }
    }
}
