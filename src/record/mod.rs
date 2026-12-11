//! Screen recording UI (UI thread only): a border around the region, a 3-2-1
//! countdown over it and a Play / Pause / Stop / Cancel bar under it.
//! None of these windows take focus or show up in the recording.
mod encoder;
mod mp4;
mod nv12;
mod worker;

pub use encoder::{Format, Settings};

use std::cell::RefCell;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const TICK_COUNTDOWN: usize = 1;
const TICK_STATUS: usize = 2;
const HOTKEY_ESC: i32 = 1;

// Toolbar layout in 96-DPI units.
const BTN_W: i32 = 76;
const BAR_H: i32 = 40;
const TIME_W: i32 = 92;
const PAD: i32 = 4;

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Play,
    Pause,
    Stop,
    Cancel,
}
const BUTTONS: [(Button, &str); 4] = [
    (Button::Play, "Play"),
    (Button::Pause, "Pause"),
    (Button::Stop, "Stop"),
    (Button::Cancel, "Cancel"),
];

struct Session {
    region: RECT,
    settings: Settings,
    dpi: i32,
    bar: HWND,
    frame: HWND,
    count: HWND,
    seconds_left: u32,
    /// None while counting down.
    ctl: Option<Arc<worker::Control>>,
}

impl Session {
    fn paused(&self) -> bool {
        self.ctl.as_ref().is_some_and(|c| c.state.load(SeqCst) == worker::PAUSE)
    }
    fn enabled(&self, b: Button) -> bool {
        match b {
            Button::Play => self.paused(),
            Button::Pause => self.ctl.is_some() && !self.paused(),
            Button::Stop => self.ctl.is_some(),
            Button::Cancel => true,
        }
    }
}

thread_local! { static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) }; }

/// The borrow must never be held across a call that can send window messages.
fn with<R>(f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSION.with(|s| s.borrow_mut().as_mut().map(f))
}

pub fn is_active() -> bool {
    SESSION.with(|s| s.borrow().is_some())
}

/// Starts the countdown for `region` (virtual-desktop pixels).
pub fn start(region: RECT, settings: Settings) {
    if is_active() {
        return;
    }
    if unsafe { create(region, settings) }.is_none() {
        end(worker::CANCEL);
        unsafe {
            let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(MB_ICONHAND);
        }
    }
}

/// Ends the session: STOP saves the recording, CANCEL discards it.
fn end(how: u8) {
    let Some(s) = SESSION.with(|s| s.borrow_mut().take()) else {
        return;
    };
    if let Some(c) = &s.ctl {
        c.state.store(how, SeqCst);
        if how == worker::STOP && !c.failed.load(SeqCst) {
            crate::app::play_sound();
        }
    }
    unsafe {
        let _ = UnregisterHotKey(s.bar, HOTKEY_ESC);
        for hwnd in [s.count, s.frame, s.bar] {
            if !hwnd.is_invalid() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Record hotkey and Quit: keep whatever has been recorded. During the
/// countdown there is nothing yet, so this just closes it.
pub fn stop() {
    end(worker::STOP);
}

unsafe fn window(
    class: PCWSTR,
    proc: WNDPROC,
    extra: WINDOW_EX_STYLE,
    r: RECT,
) -> Option<HWND> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc); // harmless failure if already registered
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra,
            class,
            w!(""),
            WS_POPUP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;
        // Windows 10 2004+; matters when the bar has to sit inside the region.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        Some(hwnd)
    }
}

/// Under the region; above it if there is no room; else inside its bottom edge.
fn bar_rect(region: RECT, work: RECT, w: i32, h: i32, gap: i32) -> RECT {
    let x = ((region.left + region.right - w) / 2)
        .min(work.right - w)
        .max(work.left);
    let y = if region.bottom + gap + h <= work.bottom {
        region.bottom + gap
    } else if region.top - gap - h >= work.top {
        region.top - gap - h
    } else {
        region.bottom.min(work.bottom) - gap - h
    };
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

unsafe fn create(region: RECT, settings: Settings) -> Option<()> {
    unsafe {
        let monitor = MonitorFromRect(&region, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut mi).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx as i32;
        let s = |v: i32| v * dpi / 96;

        SESSION.with(|cell| {
            *cell.borrow_mut() = Some(Session {
                region,
                settings,
                dpi,
                bar: HWND::default(),
                frame: HWND::default(),
                count: HWND::default(),
                seconds_left: 3,
                ctl: None,
            })
        });

        // Border: a ring just outside the region, so it is never recorded.
        let t = s(3).max(2);
        let outer = RECT {
            left: region.left - t,
            top: region.top - t,
            right: region.right + t,
            bottom: region.bottom + t,
        };
        let frame = window(w!("shotr_rec_frame"), Some(frame_proc), WINDOW_EX_STYLE(0), outer)?;
        with(|x| x.frame = frame);
        let (ow, oh) = (outer.right - outer.left, outer.bottom - outer.top);
        let ring = CreateRectRgn(0, 0, ow, oh);
        let hole = CreateRectRgn(t, t, ow - t, oh - t);
        CombineRgn(ring, ring, hole, RGN_DIFF);
        let _ = DeleteObject(HGDIOBJ(hole.0));
        SetWindowRgn(frame, ring, false); // the window now owns `ring`
        let _ = ShowWindow(frame, SW_SHOWNOACTIVATE);

        // Countdown: translucent, click-through, centred on the region.
        let side = s(140)
            .min(region.right - region.left)
            .min(region.bottom - region.top)
            .max(s(48));
        let cx = (region.left + region.right - side) / 2;
        let cy = (region.top + region.bottom - side) / 2;
        let count = window(
            w!("shotr_rec_count"),
            Some(count_proc),
            WS_EX_LAYERED | WS_EX_TRANSPARENT,
            RECT { left: cx, top: cy, right: cx + side, bottom: cy + side },
        )?;
        with(|x| x.count = count);
        SetWindowRgn(count, CreateRoundRectRgn(0, 0, side + 1, side + 1, side / 4, side / 4), false);
        let _ = SetLayeredWindowAttributes(count, COLORREF(0), 200, LWA_ALPHA);
        let _ = ShowWindow(count, SW_SHOWNOACTIVATE);

        let bar_w = s(PAD * 2 + BTN_W * 4 + TIME_W);
        let rect = bar_rect(region, mi.rcWork, bar_w, s(BAR_H), s(8));
        let bar = window(w!("shotr_rec_bar"), Some(bar_proc), WINDOW_EX_STYLE(0), rect)?;
        with(|x| x.bar = bar);
        let _ = ShowWindow(bar, SW_SHOWNOACTIVATE);
        // Nothing has focus, so Esc is a hotkey for the countdown only.
        let _ = RegisterHotKey(bar, HOTKEY_ESC, MOD_NOREPEAT, VK_ESCAPE.0 as u32);
        if SetTimer(bar, TICK_COUNTDOWN, 1000, None) == 0 {
            return None;
        }
        Some(())
    }
}

fn redraw() {
    if let Some(hwnds) = with(|s| [s.bar, s.frame, s.count]) {
        for hwnd in hwnds.into_iter().filter(|h| !h.is_invalid()) {
            let _ = unsafe { InvalidateRect(hwnd, None, false) };
        }
    }
}

fn countdown_tick() {
    let Some((left, bar, count)) = with(|s| {
        s.seconds_left = s.seconds_left.saturating_sub(1);
        (s.seconds_left, s.bar, s.count)
    }) else {
        return;
    };
    if left > 0 {
        return redraw();
    }
    with(|s| s.count = HWND::default());
    unsafe {
        let _ = KillTimer(bar, TICK_COUNTDOWN);
        let _ = UnregisterHotKey(bar, HOTKEY_ESC);
        let _ = DestroyWindow(count);
        SetTimer(bar, TICK_STATUS, 200, None);
    }
    with(|s| s.ctl = Some(worker::spawn(s.region, s.settings)));
    redraw();
}

fn press(b: Button) {
    if with(|s| s.enabled(b)) != Some(true) {
        return;
    }
    match b {
        Button::Play => {
            with(|s| s.ctl.as_ref().map(|c| c.state.store(worker::RUN, SeqCst)));
        }
        Button::Pause => {
            with(|s| s.ctl.as_ref().map(|c| c.state.store(worker::PAUSE, SeqCst)));
        }
        Button::Stop => end(worker::STOP),
        Button::Cancel => end(worker::CANCEL),
    }
    redraw();
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

unsafe fn fill(dc: HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, &r, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

unsafe fn label(dc: HDC, text: &str, mut r: RECT, height: i32, color: COLORREF) {
    unsafe {
        let font = CreateFontW(
            -height, 0, 0, 0, FW_SEMIBOLD.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, 0, w!("Segoe UI"),
        );
        let old = SelectObject(dc, HGDIOBJ(font.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, color);
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(dc, &mut wide, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

unsafe fn icon(dc: HDC, b: Button, x: i32, cy: i32, size: i32, color: COLORREF) {
    unsafe {
        let h = size / 2;
        let block = |l: i32, r: i32| RECT { left: l, top: cy - h, right: r, bottom: cy + h };
        match b {
            Button::Play => {
                let brush = CreateSolidBrush(color);
                let old_brush = SelectObject(dc, HGDIOBJ(brush.0));
                let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
                let _ = Polygon(
                    dc,
                    &[
                        POINT { x, y: cy - h },
                        POINT { x: x + size, y: cy },
                        POINT { x, y: cy + h },
                    ],
                );
                SelectObject(dc, old_pen);
                SelectObject(dc, old_brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            Button::Pause => {
                fill(dc, block(x, x + size / 3), color);
                fill(dc, block(x + size - size / 3, x + size), color);
            }
            Button::Stop => fill(dc, block(x, x + size), color),
            Button::Cancel => {
                let pen = CreatePen(PS_SOLID, (size / 5).max(2), color);
                let old = SelectObject(dc, HGDIOBJ(pen.0));
                for (a, b) in [(cy - h, cy + h), (cy + h, cy - h)] {
                    let _ = MoveToEx(dc, x, a, None);
                    let _ = LineTo(dc, x + size, b);
                }
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
    }
}

/// Double-buffered WM_PAINT.
unsafe fn paint(hwnd: HWND, draw: impl FnOnce(HDC, RECT)) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        draw(mem, rc);
        let _ = BitBlt(hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn frame_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let color = match with(|s| (s.ctl.is_some(), s.paused())) {
            Some((true, true)) => rgb(255, 190, 0),
            Some((true, false)) => rgb(230, 40, 40),
            _ => rgb(255, 255, 255),
        };
        unsafe { paint(hwnd, |dc, rc| fill(dc, rc, color)) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn count_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let n = with(|s| s.seconds_left).unwrap_or(0);
        unsafe {
            paint(hwnd, |dc, rc| {
                fill(dc, rc, rgb(20, 20, 20));
                label(dc, &n.to_string(), rc, rc.bottom * 2 / 3, rgb(255, 255, 255));
            })
        };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe fn paint_bar(dc: HDC, rc: RECT) {
    let Some((dpi, enabled, status)) = with(|s| {
        let status = match &s.ctl {
            None => "Ready".to_string(),
            Some(c) => {
                let sec = c.elapsed_ms.load(SeqCst) / 1000;
                let tag = if s.paused() { "II" } else { "REC" };
                format!("{tag} {:02}:{:02}", sec / 60, sec % 60)
            }
        };
        (s.dpi, BUTTONS.map(|(b, _)| s.enabled(b)), status)
    }) else {
        return;
    };
    let s = |v: i32| v * dpi / 96;
    unsafe {
        fill(dc, rc, rgb(32, 32, 32));
        for (i, (b, name)) in BUTTONS.iter().enumerate() {
            let left = s(PAD + BTN_W * i as i32);
            let color = if enabled[i] { rgb(255, 255, 255) } else { rgb(105, 105, 105) };
            icon(dc, *b, left + s(10), rc.bottom / 2, s(12), color);
            let text = RECT { left: left + s(24), top: 0, right: left + s(BTN_W), bottom: rc.bottom };
            label(dc, name, text, s(13), color);
        }
        let time = RECT { left: s(PAD + BTN_W * 4), top: 0, right: rc.right - s(PAD), bottom: rc.bottom };
        label(dc, &status, time, s(13), rgb(200, 200, 200));
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER if wp.0 == TICK_COUNTDOWN => {
            countdown_tick();
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TICK_STATUS => {
            // Hit the time limit or the encoder failed.
            if with(|s| s.ctl.as_ref().is_some_and(|c| c.done.load(SeqCst))) == Some(true) {
                end(worker::STOP);
            } else {
                let _ = unsafe { InvalidateRect(hwnd, None, false) };
            }
            LRESULT(0)
        }
        WM_HOTKEY if wp.0 as i32 == HOTKEY_ESC => {
            end(worker::CANCEL);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            if let Some(dpi) = with(|s| s.dpi) {
                let i = (x - PAD * dpi / 96).div_euclid(BTN_W * dpi / 96);
                if let Some((b, _)) = usize::try_from(i).ok().and_then(|i| BUTTONS.get(i)) {
                    press(*b);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            unsafe { paint(hwnd, |dc, rc| paint_bar(dc, rc)) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
