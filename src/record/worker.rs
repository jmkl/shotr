//! Recording threads: one grabs the region at a steady rate, one encodes and
//! saves. If encoding falls behind, frames are dropped; timestamps stay true,
//! so playback speed is unaffected.
use super::encoder::{Encoder, Format, Settings};
use super::mp4::Mp4;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::SeqCst};
use std::sync::mpsc::{sync_channel, Receiver, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const RUN: u8 = 0;
pub const PAUSE: u8 = 1;
pub const STOP: u8 = 2;
pub const CANCEL: u8 = 3;

/// Auto-stop: the encoded animation is held in memory until saved.
pub const MAX_MS: u32 = 5 * 60 * 1000;

#[derive(Default)]
pub struct Control {
    pub state: AtomicU8,
    /// Recorded time, excluding pauses.
    pub elapsed_ms: AtomicU32,
    /// Set when capturing has ended for any reason.
    pub done: AtomicBool,
    /// Set when it ended because encoding failed.
    pub failed: AtomicBool,
}

enum Msg {
    Frame(Vec<u8>, u32),
    End(u32),
}

/// `r` is in virtual-desktop pixels.
pub fn spawn(r: RECT, settings: Settings) -> Arc<Control> {
    let ctl = Arc::new(Control::default());
    // A short queue bounds memory when the encoder is slower than capture.
    let (tx, rx) = sync_channel::<Msg>(4);

    let job = crate::app::job(); // lets Quit wait for the file to be written
    let c = ctl.clone();
    std::thread::spawn(move || {
        let _job = job;
        // `rx` is dropped when this returns, which stops the capture thread.
        if let Err(e) = encode(rx, &c, r, settings) {
            if c.state.load(SeqCst) == CANCEL {
                return;
            }
            if settings.format == Format::Mp4 {
                crate::app::show_error(&format!("MP4 recording failed: {e}"));
            } else {
                unsafe {
                    let _ = MessageBeep(MB_ICONHAND);
                }
            }
        }
    });

    let c = ctl.clone();
    std::thread::spawn(move || {
        if let Some(grabber) = Grabber::new(r) {
            // Let the countdown window leave the screen.
            std::thread::sleep(Duration::from_millis(60));
            let interval = Duration::from_secs(1) / settings.fps;
            let start = Instant::now();
            let mut paused = Duration::ZERO;
            let mut next = start;
            let mut last = 0;
            loop {
                match c.state.load(SeqCst) {
                    STOP | CANCEL => break,
                    PAUSE => {
                        let since = Instant::now();
                        while c.state.load(SeqCst) == PAUSE {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        paused += since.elapsed();
                        next = Instant::now();
                        continue;
                    }
                    _ => {}
                }
                let ts = (start.elapsed() - paused).as_millis() as u32;
                c.elapsed_ms.store(ts, SeqCst);
                if ts >= MAX_MS {
                    break;
                }
                // A failed grab (locked screen, UAC prompt) is just skipped.
                if let Some(frame) = grabber.grab() {
                    match tx.try_send(Msg::Frame(frame, ts)) {
                        Ok(()) => last = ts,
                        Err(TrySendError::Full(_)) => {}
                        Err(TrySendError::Disconnected(_)) => {
                            c.failed.store(true, SeqCst);
                            break;
                        }
                    }
                }
                next += interval;
                match next.checked_duration_since(Instant::now()) {
                    Some(wait) => std::thread::sleep(wait),
                    None => next = Instant::now(),
                }
            }
            if c.state.load(SeqCst) != CANCEL {
                let end = (start.elapsed() - paused).as_millis() as u32;
                let _ = tx.send(Msg::End(end.max(last + 20)));
            }
        }
        c.done.store(true, SeqCst);
    });
    ctl
}

enum Sink {
    Anim(Encoder),
    Mp4(Mp4),
}

impl Sink {
    fn new(r: RECT, settings: Settings) -> Result<Sink, String> {
        let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        if settings.format != Format::Mp4 {
            return Encoder::new(settings, w, h)
                .map(Sink::Anim)
                .ok_or_else(|| "encoder setup failed".into());
        }
        // The sink writer needs a path; reserving it avoids overwriting.
        let (file, path) = crate::storage::create("Recording", settings.format.ext())
            .map_err(|e| e.to_string())?;
        drop(file);
        Mp4::create(path, settings, w, h).map(Sink::Mp4).map_err(|e| {
            format!("{e}\n\nH.264 is limited to about 4096 x 2304; try a smaller region.")
        })
    }

    fn push(&mut self, frame: Vec<u8>, ts: u32) -> Result<(), String> {
        match self {
            Sink::Anim(e) => e.push(frame, ts).ok_or_else(|| "encoding failed".into()),
            Sink::Mp4(m) => m.push(&frame, ts).map_err(|e| e.to_string()),
        }
    }

    fn finish(self, end: u32, settings: Settings) -> Result<PathBuf, String> {
        match self {
            Sink::Anim(e) => {
                let data = e.finish(end).ok_or("encoding failed")?;
                crate::storage::save_as(&data, "Recording", settings.format.ext())
                    .map_err(|e| e.to_string())
            }
            Sink::Mp4(m) => m.finish(end).map_err(|e| e.to_string()),
        }
    }
}

/// Saves on `End`. Dropping the channel without it discards the recording.
fn encode(rx: Receiver<Msg>, ctl: &Control, r: RECT, settings: Settings) -> Result<(), String> {
    let mut sink = Sink::new(r, settings)?;
    for msg in rx {
        if ctl.state.load(SeqCst) == CANCEL {
            break;
        }
        match msg {
            Msg::Frame(f, ts) => sink.push(f, ts)?,
            Msg::End(ts) => {
                let path = sink.finish(ts, settings)?;
                crate::notify::saved("Recording saved", path);
                return Ok(());
            }
        }
    }
    Err("nothing was captured".into())
}

/// Reusable DIB for repeated grabs of one screen region, cursor included.
struct Grabber {
    screen: HDC,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
    r: RECT,
}

impl Grabber {
    fn new(r: RECT) -> Option<Grabber> {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(screen);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            match CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bmp) if !bits.is_null() => Some(Grabber {
                    screen,
                    dc,
                    bmp,
                    old: SelectObject(dc, HGDIOBJ(bmp.0)),
                    bits: bits as *const u8,
                    r,
                }),
                _ => {
                    let _ = DeleteDC(dc);
                    ReleaseDC(None, screen);
                    None
                }
            }
        }
    }

    fn grab(&self) -> Option<Vec<u8>> {
        let (w, h) = (self.r.right - self.r.left, self.r.bottom - self.r.top);
        unsafe {
            // No CAPTUREBLT: it makes the real cursor flicker when repeated.
            BitBlt(self.dc, 0, 0, w, h, self.screen, self.r.left, self.r.top, SRCCOPY).ok()?;
            self.draw_cursor();
            let _ = GdiFlush();
            let mut out = std::slice::from_raw_parts(self.bits, w as usize * h as usize * 4).to_vec();
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
            Some(out)
        }
    }

    unsafe fn draw_cursor(&self) {
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_err() || ci.flags != CURSOR_SHOWING {
                return;
            }
            let icon = HICON(ci.hCursor.0);
            let mut info = ICONINFO::default();
            if GetIconInfo(icon, &mut info).is_err() {
                return;
            }
            let x = ci.ptScreenPos.x - self.r.left - info.xHotspot as i32;
            let y = ci.ptScreenPos.y - self.r.top - info.yHotspot as i32;
            let _ = DrawIconEx(self.dc, x, y, icon, 0, 0, 0, None, DI_NORMAL);
            // GetIconInfo hands us copies of the bitmaps.
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
            ReleaseDC(None, self.screen);
        }
    }
}
