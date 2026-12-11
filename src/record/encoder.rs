//! Streaming animated WebP / GIF encoders. Each frame is compressed as it
//! arrives, so raw frames are never accumulated in memory.
//! Input is top-down BGRA with alpha 255; timestamps are milliseconds.
use libwebp_sys as lw;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    /// Handled by mp4.rs, not `Encoder`.
    Mp4,
    WebP,
    Gif,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Mp4 => "mp4",
            Format::WebP => "webp",
            Format::Gif => "gif",
        }
    }
}

/// One recording's options; see config.rs for the meaning and ranges.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub format: Format,
    pub fps: u32,
    pub quality: u32,
}

pub enum Encoder {
    WebP(WebPAnim),
    Gif(GifAnim),
}

impl Encoder {
    pub fn new(settings: Settings, w: u32, h: u32) -> Option<Encoder> {
        let q = settings.quality;
        match settings.format {
            Format::Mp4 => None,
            Format::WebP => WebPAnim::new(w, h, q).map(Encoder::WebP),
            Format::Gif => GifAnim::new(w, h, q).map(Encoder::Gif),
        }
    }
    /// `ts` must increase from one call to the next.
    pub fn push(&mut self, bgra: Vec<u8>, ts: u32) -> Option<()> {
        match self {
            Encoder::WebP(e) => e.push(&bgra, ts),
            Encoder::Gif(e) => e.push(bgra, ts),
        }
    }
    /// `end` is when the last frame stops being shown.
    pub fn finish(self, end: u32) -> Option<Vec<u8>> {
        match self {
            Encoder::WebP(e) => e.finish(end),
            Encoder::Gif(e) => e.finish(end),
        }
    }
}

/// libwebp's WebPAnimEncoder (the `webp` crate's wrapper keeps every raw frame).
pub struct WebPAnim {
    enc: *mut lw::WebPAnimEncoder,
    config: lw::WebPConfig,
    w: i32,
    h: i32,
    frames: u32,
}

impl WebPAnim {
    fn new(w: u32, h: u32, quality: u32) -> Option<WebPAnim> {
        if w == 0 || h == 0 || w > 16383 || h > 16383 {
            return None;
        }
        let mut config = lw::WebPConfig::new().ok()?;
        // Lowest effort keeps up with capture. In lossless mode libwebp's
        // `quality` means effort, not fidelity.
        config.lossless = (quality >= 100) as i32;
        config.quality = if quality >= 100 { 0.0 } else { quality as f32 };
        config.method = 0;
        let abi = lw::WebPGetMuxABIVersion();
        unsafe {
            let mut opts: lw::WebPAnimEncoderOptions = std::mem::zeroed();
            if lw::WebPAnimEncoderOptionsInitInternal(&mut opts, abi) == 0 {
                return None;
            }
            opts.anim_params.loop_count = 0; // forever
            let enc = lw::WebPAnimEncoderNewInternal(w as i32, h as i32, &opts, abi);
            if enc.is_null() {
                return None;
            }
            Some(WebPAnim {
                enc,
                config,
                w: w as i32,
                h: h as i32,
                frames: 0,
            })
        }
    }

    fn push(&mut self, bgra: &[u8], ts: u32) -> Option<()> {
        if bgra.len() != self.w as usize * self.h as usize * 4 {
            return None;
        }
        unsafe {
            let mut pic = lw::WebPPicture::new().ok()?;
            pic.use_argb = 1;
            pic.width = self.w;
            pic.height = self.h;
            let ok = lw::WebPPictureImportBGRA(&mut pic, bgra.as_ptr(), self.w * 4) != 0
                && lw::WebPAnimEncoderAdd(self.enc, &mut pic, ts as i32, &self.config) != 0;
            lw::WebPPictureFree(&mut pic);
            self.frames += 1;
            ok.then_some(())
        }
    }

    fn finish(self, end: u32) -> Option<Vec<u8>> {
        if self.frames == 0 {
            return None;
        }
        unsafe {
            if lw::WebPAnimEncoderAdd(self.enc, std::ptr::null_mut(), end as i32, std::ptr::null())
                == 0
            {
                return None;
            }
            let mut data = lw::WebPData::default();
            if lw::WebPAnimEncoderAssemble(self.enc, &mut data) == 0 {
                return None;
            }
            let out = std::slice::from_raw_parts(data.bytes, data.size).to_vec();
            lw::WebPDataClear(&mut data);
            Some(out)
        }
    }
}

impl Drop for WebPAnim {
    fn drop(&mut self) {
        unsafe { lw::WebPAnimEncoderDelete(self.enc) }
    }
}

/// GIF with only the changed rectangle stored per frame. A frame is written
/// when the next change (or the end) reveals how long it stayed on screen.
pub struct GifAnim {
    enc: gif::Encoder<Vec<u8>>,
    w: usize,
    h: usize,
    prev: Vec<u8>,
    colors: usize,
    pending: Option<(gif::Frame<'static>, u32)>,
}

impl GifAnim {
    fn new(w: u32, h: u32, quality: u32) -> Option<GifAnim> {
        if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
            return None;
        }
        let mut enc = gif::Encoder::new(Vec::new(), w as u16, h as u16, &[]).ok()?;
        enc.set_repeat(gif::Repeat::Infinite).ok()?;
        Some(GifAnim {
            enc,
            w: w as usize,
            h: h as usize,
            prev: Vec::new(),
            // NeuQuant degrades badly below 16 colors.
            colors: (quality as usize * 256 / 100).clamp(16, 256),
            pending: None,
        })
    }

    /// Bounding box (left, top, right, bottom) of pixels differing from `prev`.
    fn changed(&self, cur: &[u8]) -> Option<(usize, usize, usize, usize)> {
        if self.prev.is_empty() {
            return Some((0, 0, self.w, self.h));
        }
        let (mut l, mut t, mut r, mut b) = (self.w, self.h, 0, 0);
        let stride = self.w * 4;
        for (y, (a, p)) in cur.chunks_exact(stride).zip(self.prev.chunks_exact(stride)).enumerate() {
            if a == p {
                continue;
            }
            let differs = |x: &usize| a[x * 4..x * 4 + 4] != p[x * 4..x * 4 + 4];
            let first = (0..self.w).find(differs)?;
            let last = (0..self.w).rev().find(differs)?;
            l = l.min(first);
            r = r.max(last + 1);
            t = t.min(y);
            b = y + 1;
        }
        (b > 0).then_some((l, t, r, b))
    }

    fn write_pending(&mut self, end: u32) -> Option<()> {
        if let Some((mut frame, start)) = self.pending.take() {
            // Centiseconds, rounded on absolute time so error never accumulates.
            let cs = ((end + 5) / 10).saturating_sub((start + 5) / 10);
            frame.delay = cs.clamp(2, u16::MAX as u32) as u16;
            self.enc.write_frame(&frame).ok()?;
        }
        Some(())
    }

    fn push(&mut self, bgra: Vec<u8>, ts: u32) -> Option<()> {
        if bgra.len() != self.w * self.h * 4 {
            return None;
        }
        let Some((l, t, r, b)) = self.changed(&bgra) else {
            return Some(()); // unchanged: the pending frame just lasts longer
        };
        self.write_pending(ts)?;
        let mut rgba = Vec::with_capacity((r - l) * (b - t) * 4);
        for y in t..b {
            rgba.extend_from_slice(&bgra[(y * self.w + l) * 4..(y * self.w + r) * 4]);
        }
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let mut frame = quantize((r - l) as u16, (b - t) as u16, &mut rgba, self.colors);
        frame.left = l as u16;
        frame.top = t as u16;
        frame.dispose = gif::DisposalMethod::Keep;
        self.pending = Some((frame, ts));
        self.prev = bgra;
        Some(())
    }

    fn finish(mut self, end: u32) -> Option<Vec<u8>> {
        self.pending.as_ref()?;
        self.write_pending(end)?;
        self.enc.into_inner().ok()
    }
}

/// At most `colors` palette entries. Frames that already fit are kept exact.
fn quantize(w: u16, h: u16, rgba: &mut [u8], colors: usize) -> gif::Frame<'static> {
    let mut seen = std::collections::HashSet::new();
    let reduce = colors < 256
        && rgba.chunks_exact(4).any(|px| {
            seen.insert([px[0], px[1], px[2]]);
            seen.len() > colors
        });
    if !reduce {
        return gif::Frame::from_rgba_speed(w, h, rgba, 10);
    }
    let nq = color_quant::NeuQuant::new(10, colors, rgba);
    let pixels: Vec<u8> = rgba.chunks_exact(4).map(|px| nq.index_of(px) as u8).collect();
    gif::Frame::from_palette_pixels(w, h, pixels, nq.color_map_rgb(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, bgr: [u8; 3]) -> Vec<u8> {
        [bgr[0], bgr[1], bgr[2], 255].repeat(w * h)
    }

    fn settings(format: Format, quality: u32) -> Settings {
        Settings { format, fps: 10, quality }
    }

    #[test]
    fn lower_quality_gives_smaller_files() {
        // A smooth gradient: thousands of distinct colors.
        let img: Vec<u8> = (0..128 * 128)
            .flat_map(|i| [(i % 128 * 2) as u8, (i / 128 * 2) as u8, (i % 251) as u8, 255])
            .collect();
        for format in [Format::WebP, Format::Gif] {
            let size = |q| {
                let mut e = Encoder::new(settings(format, q), 128, 128).unwrap();
                e.push(img.clone(), 0).unwrap();
                e.finish(100).unwrap().len()
            };
            // Not compared with 100 for WebP: lossless can beat lossy.
            assert!(size(20) < size(80), "{format:?}");
        }
    }

    #[test]
    fn gif_merges_identical_frames_and_keeps_timing() {
        let mut e = Encoder::new(settings(Format::Gif, 100), 32, 24).unwrap();
        e.push(solid(32, 24, [255, 0, 0]), 0).unwrap();
        e.push(solid(32, 24, [255, 0, 0]), 100).unwrap();
        let mut second = solid(32, 24, [255, 0, 0]);
        second[(5 * 32 + 7) * 4 + 2] = 255;
        e.push(second, 200).unwrap();
        let data = e.finish(500).unwrap();

        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut d = opts.read_info(&data[..]).unwrap();
        let a = d.read_next_frame().unwrap().unwrap();
        assert_eq!((a.delay, a.width, a.height), (20, 32, 24));
        assert_eq!(&a.buffer[..4], &[0, 0, 255, 255]); // BGRA blue -> RGBA
        let b = d.read_next_frame().unwrap().unwrap();
        assert_eq!((b.delay, b.left, b.top, b.width, b.height), (30, 7, 5, 1, 1));
        assert!(d.read_next_frame().unwrap().is_none());
    }

    #[test]
    fn webp_animation_round_trips() {
        let mut e = Encoder::new(settings(Format::WebP, 100), 33, 25).unwrap();
        e.push(solid(33, 25, [255, 0, 0]), 0).unwrap();
        e.push(solid(33, 25, [0, 255, 0]), 100).unwrap();
        let data = e.finish(400).unwrap();
        unsafe {
            let src = lw::WebPData {
                bytes: data.as_ptr(),
                size: data.len(),
            };
            let mut opts = std::mem::zeroed();
            lw::WebPAnimDecoderOptionsInit(&mut opts);
            let dec = lw::WebPAnimDecoderNew(&src, &opts);
            assert!(!dec.is_null());
            let mut times = Vec::new();
            while lw::WebPAnimDecoderHasMoreFrames(dec) > 0 {
                let (mut buf, mut ts) = (std::ptr::null_mut(), 0);
                assert!(lw::WebPAnimDecoderGetNext(dec, &mut buf, &mut ts) != 0);
                times.push(ts);
            }
            lw::WebPAnimDecoderDelete(dec);
            assert_eq!(times, [100, 400]);
        }
    }

    #[test]
    fn nothing_recorded_gives_no_file() {
        for f in [Format::WebP, Format::Gif] {
            assert!(Encoder::new(settings(f, 100), 8, 8).unwrap().finish(100).is_none());
        }
    }
}
