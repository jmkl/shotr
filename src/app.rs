//! App lifecycle: single-instance guard, hidden top-level window, message loop.
//! The window is a hidden *top-level* window (not message-only) so it still
//! receives the TaskbarCreated broadcast and can re-add the tray icon after
//! an Explorer restart.
use crate::{clipboard, config, hotkey, image, notify, record, selection, storage, tray};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use windows::core::{w, HSTRING, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::Media::Multimedia::mciSendStringW;
use windows::Win32::UI::Shell::NIN_BALLOONUSERCLICK;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn show_error(msg: &str) {
    let wide: Vec<u16> = msg.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            w!("shotr"),
            MB_OK | MB_ICONERROR,
        )
    };
}

/// Background jobs still running (so shutdown can let them finish).
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// Counts a background job until dropped.
pub struct Job;

pub fn job() -> Job {
    PENDING.fetch_add(1, Ordering::SeqCst);
    Job
}

impl Drop for Job {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Clipboard + WebP encode + save, off the UI thread. One short-lived thread
/// per screenshot, so nothing runs while idle.
pub fn finish(mut img: image::Image) {
    play_sound();
    let job = job();
    std::thread::spawn(move || {
        let _job = job;
        let _ = clipboard::copy(&img); // a clipboard failure must not block saving
        match image::encode_webp(&mut img).and_then(|m| storage::save(&m).ok()) {
            Some(path) => notify::saved("Screenshot saved", path),
            None => unsafe {
                let _ = MessageBeep(MB_ICONHAND);
            },
        }
    });
}

fn sound_path() -> std::path::PathBuf {
    let p = std::env::temp_dir().join("shotr_sound.mp3");
    if !p.exists() {
        let _ = std::fs::write(&p, include_bytes!("../assets/sound.mp3"));
    }
    p
}

pub fn play_sound() {
    let path = sound_path();
    unsafe {
        let _ = mciSendStringW(&HSTRING::from("close shotr_sound"), None, HWND::default());
        let open_cmd = HSTRING::from(format!(
            "open \"{}\" type mpegvideo alias shotr_sound",
            path.to_string_lossy()
        ));
        let _ = mciSendStringW(&open_cmd, None, HWND::default());
        let _ = mciSendStringW(&HSTRING::from("play shotr_sound"), None, HWND::default());
    }
}

pub fn run() -> Result<()> {
    unsafe {
        // Report physical pixels on mixed-DPI multi-monitor setups.
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );

        // Single instance: second launch exits silently.
        let _mutex = CreateMutexW(None, true, w!("Local\\shotr_single_instance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("shotr_main");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_win32());
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("shotr"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )?;

        // Some file handlers need COM when opened from a notification.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        // Also creates the file, so there is one to edit.
        let (cfg, config_error) = match config::load() {
            Ok(cfg) => (cfg, None),
            Err(e) => (config::Config::default(), Some(e)),
        };
        tray::add(hwnd, &format!("shotr - {} to capture", cfg.screenshot.label))?;
        // Register before any message box, so the keys work while it is open.
        let failed: Vec<String> = [
            (hotkey::SCREENSHOT_ID, &cfg.screenshot),
            (hotkey::RECORD_ID, &cfg.record),
        ]
        .into_iter()
        .filter_map(|(id, key)| {
            let e = hotkey::register(hwnd, id, key).err()?;
            Some(format!("{}: {e}", key.label))
        })
        .collect();
        // Recoverable: stay alive in the tray so the user can quit cleanly.
        if let Some(e) = config_error {
            show_error(&format!("Invalid config, using default hotkeys: {e}"));
        }
        if !failed.is_empty() {
            show_error(&format!(
                "Could not register hotkey (in use by another app?)\n\n{}",
                failed.join("\n")
            ));
        }

        // Blocks until a message arrives: 0% CPU while idle.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// Opens the region overlay for a recording; `None` takes the configured
/// format. A broken config is reported instead, so nothing is recorded with
/// settings the user did not ask for.
fn select_recording(format: Option<record::Format>) {
    match config::load() {
        Ok(cfg) => {
            let settings = cfg.settings(format.unwrap_or(cfg.format));
            selection::show(selection::Mode::Record(settings));
        }
        Err(e) => show_error(&format!("Invalid config: {e}")),
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY if wp.0 as i32 == hotkey::SCREENSHOT_ID => {
            selection::show(selection::Mode::Shot); // ignores repeat presses while the overlay is open
            LRESULT(0)
        }
        WM_HOTKEY if wp.0 as i32 == hotkey::RECORD_ID => {
            if record::is_active() {
                record::stop();
            } else {
                select_recording(None);
            }
            LRESULT(0)
        }
        tray::WM_TRAY => {
            if lp.0 as u32 == NIN_BALLOONUSERCLICK {
                notify::open_last();
            } else if lp.0 as u32 == WM_RBUTTONUP {
                match tray::show_menu(hwnd) {
                    tray::CMD_RECORD_MP4 => select_recording(Some(record::Format::Mp4)),
                    tray::CMD_RECORD_WEBP => select_recording(Some(record::Format::WebP)),
                    tray::CMD_RECORD_GIF => select_recording(Some(record::Format::Gif)),
                    tray::CMD_QUIT => {
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            record::stop(); // save an active recording
            // Give in-flight saves up to 30 s so quitting never truncates a file.
            for _ in 0..3000 {
                if PENDING.load(Ordering::SeqCst) == 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            hotkey::unregister(hwnd);
            tray::remove(hwnd);
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
