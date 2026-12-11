//! BGRA to NV12 (BT.709, limited range), the H.264 encoder's native input.

/// `out_w` x `out_h` must be even. The source is cropped or padded with black.
pub fn from_bgra(bgra: &[u8], w: usize, h: usize, out_w: usize, out_h: usize) -> Vec<u8> {
    let mut out = vec![16u8; out_w * out_h * 3 / 2];
    let (luma, chroma) = out.split_at_mut(out_w * out_h);
    chroma.fill(128);
    let (cw, ch) = (w.min(out_w), h.min(out_h));
    let px = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        [bgra[i + 2] as i32, bgra[i + 1] as i32, bgra[i] as i32] // RGB
    };
    for y in 0..ch {
        for x in 0..cw {
            let [r, g, b] = px(x, y);
            luma[y * out_w + x] = (16 + ((47 * r + 157 * g + 16 * b + 128) >> 8)) as u8;
        }
    }
    // One U,V pair per 2x2 block.
    for y in (0..ch).step_by(2) {
        for x in (0..cw).step_by(2) {
            let (x1, y1) = ((x + 1).min(cw - 1), (y + 1).min(ch - 1));
            let mut sum = [0; 3];
            for p in [px(x, y), px(x1, y), px(x, y1), px(x1, y1)] {
                for i in 0..3 {
                    sum[i] += p[i];
                }
            }
            let [r, g, b] = sum.map(|v| (v + 2) / 4);
            let i = y / 2 * out_w + x;
            chroma[i] = (128 + ((-26 * r - 86 * g + 112 * b + 128) >> 8)) as u8;
            chroma[i + 1] = (128 + ((112 * r - 102 * g - 10 * b + 128) >> 8)) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primaries() {
        let cases = [
            ([0, 0, 0], (16, 128, 128)),
            ([255, 255, 255], (235, 128, 128)),
            ([0, 0, 255], (63, 102, 240)), // red, given as BGR
        ];
        for ([b, g, r], (y, u, v)) in cases {
            let out = from_bgra(&[b, g, r, 255].repeat(4), 2, 2, 2, 2);
            assert_eq!(out, [y, y, y, y, u, v]);
        }
    }

    #[test]
    fn odd_sizes_crop_and_small_sizes_pad() {
        let white = [255u8; 5 * 3 * 4];
        let cropped = from_bgra(&white, 5, 3, 4, 2);
        assert_eq!(cropped.len(), 12);
        assert!(cropped[..8].iter().all(|&y| y == 235));

        let padded = from_bgra(&white, 5, 3, 8, 8);
        assert_eq!((padded[0], padded[5], padded[3 * 8]), (235, 16, 16));
        assert_eq!(padded.len(), 96);
    }
}
