//! H.264 MP4 through Windows Media Foundation (no extra dependencies, no audio).
//! Frames are encoded straight to disk. Must stay on the thread that made it.
use super::encoder::Settings;
use super::nv12;
use std::path::PathBuf;
use windows::core::{Error, Result, GUID, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// COM + Media Foundation for the lifetime of one writer.
struct Session;

impl Session {
    fn new() -> Result<Session> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(e);
            }
        }
        Ok(Session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

pub struct Mp4 {
    writer: Option<IMFSinkWriter>,
    stream: u32,
    path: PathBuf,
    /// Source size, and the even size actually encoded.
    src: (usize, usize),
    out: (usize, usize),
    /// Written once the next timestamp gives its duration.
    pending: Option<(Vec<u8>, u32)>,
    saved: bool,
    _session: Session, // last field: dropped after the writer
}

fn pair(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

unsafe fn video_type(subtype: &GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

impl Mp4 {
    /// `path` is overwritten, and deleted again unless `finish` succeeds.
    pub fn create(path: PathBuf, settings: Settings, w: u32, h: u32) -> Result<Mp4> {
        // 4:2:0 needs even sizes; very small frames are rejected by encoders.
        let out = ((w & !1).max(64), (h & !1).max(64));
        let session = match Session::new() {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        };
        let mut mp4 = Mp4 {
            writer: None,
            stream: 0,
            path,
            src: (w as usize, h as usize),
            out: (out.0 as usize, out.1 as usize),
            pending: None,
            saved: false,
            _session: session,
        };
        // On error, dropping `mp4` removes the file.
        unsafe { mp4.open(settings, out.0, out.1)? };
        Ok(mp4)
    }

    unsafe fn open(&mut self, s: Settings, w: u32, h: u32) -> Result<()> {
        unsafe {
            let url = HSTRING::from(self.path.as_os_str());
            let writer = MFCreateSinkWriterFromURL(&url, None, None)?;

            let output = video_type(&MFVideoFormat_H264, w, h, s.fps)?;
            // Only a fallback for encoders that ignore quality-based rate control.
            let bitrate = (w as u64 * h as u64 * s.fps as u64 * s.quality as u64 / 1000)
                .clamp(500_000, 40_000_000);
            output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate as u32)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            output.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, s.fps * 5)?;
            self.stream = writer.AddStream(&output)?;

            let input = video_type(&MFVideoFormat_NV12, w, h, s.fps)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w)?;

            // Constant quality: still screens cost almost nothing, motion gets
            // the bits it needs.
            let mut params = None;
            MFCreateAttributes(&mut params, 2)?;
            let params = params.ok_or_else(|| Error::from(E_FAIL))?;
            params.SetUINT32(
                &CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_Quality.0 as u32,
            )?;
            params.SetUINT32(&CODECAPI_AVEncCommonQuality, s.quality)?;
            writer.SetInputMediaType(self.stream, &input, &params)?;

            writer.BeginWriting()?;
            self.writer = Some(writer);
            Ok(())
        }
    }

    fn write(&mut self, frame: &[u8], start: u32, end: u32) -> Result<()> {
        let Some(writer) = &self.writer else {
            return Err(E_FAIL.into());
        };
        unsafe {
            let buffer = MFCreateMemoryBuffer(frame.len() as u32)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(frame.as_ptr(), data, frame.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(frame.len() as u32)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            // 100 ns units.
            sample.SetSampleTime(start as i64 * 10_000)?;
            sample.SetSampleDuration(end.saturating_sub(start).max(1) as i64 * 10_000)?;
            writer.WriteSample(self.stream, &sample)
        }
    }

    pub fn push(&mut self, bgra: &[u8], ts: u32) -> Result<()> {
        let next = nv12::from_bgra(bgra, self.src.0, self.src.1, self.out.0, self.out.1);
        if let Some((frame, start)) = self.pending.replace((next, ts)) {
            self.write(&frame, start, ts)?;
        }
        Ok(())
    }

    pub fn finish(mut self, end: u32) -> Result<PathBuf> {
        let (frame, start) = self.pending.take().ok_or_else(|| Error::from(E_FAIL))?;
        self.write(&frame, start, end)?;
        if let Some(writer) = &self.writer {
            unsafe { writer.Finalize()? };
        }
        self.saved = true;
        Ok(self.path.clone()) // the file is closed when `self` drops here
    }
}

impl Drop for Mp4 {
    fn drop(&mut self) {
        self.writer = None; // close the file first
        if !self.saved {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
