//! Global hotkeys via RegisterHotKey: event-driven (WM_HOTKEY), zero polling.
use crate::config::Hotkey;
use windows::core::Result;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const SCREENSHOT_ID: i32 = 1;
pub const RECORD_ID: i32 = 2;

/// MOD_NOREPEAT suppresses auto-repeat so holding the key fires once.
/// Fails (Err) if another app already owns the combination.
pub fn register(hwnd: HWND, id: i32, key: &Hotkey) -> Result<()> {
    unsafe { RegisterHotKey(hwnd, id, HOT_KEY_MODIFIERS(key.mods) | MOD_NOREPEAT, key.vk) }
}

pub fn unregister(hwnd: HWND) {
    for id in [SCREENSHOT_ID, RECORD_ID] {
        unsafe {
            let _ = UnregisterHotKey(hwnd, id);
        }
    }
}
