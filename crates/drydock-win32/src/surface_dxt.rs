//! S3TC (DXT1/3/5) blocks and RGBA8 pixels.

use crate::surface::Fmt;

fn rgb565(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 31) as u32;
    let g = ((c >> 5) & 63) as u32;
    let b = (c & 31) as u32;
    [
        ((r << 3) | (r >> 2)) as u8,
        ((g << 2) | (g >> 4)) as u8,
        ((b << 3) | (b >> 2)) as u8,
    ]
}

fn color_block(b: &[u8], out: &mut [[u8; 4]; 16], dxt1: bool) {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let pal = color_palette(c0, c1, dxt1);
    let bits = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    for (i, px) in out.iter_mut().enumerate() {
        *px = pal[((bits >> (2 * i)) & 3) as usize];
    }
}

fn color_palette(c0: u16, c1: u16, dxt1: bool) -> [[u8; 4]; 4] {
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    let mut pal = [[0u8; 4]; 4];
    pal[0] = [p0[0], p0[1], p0[2], 255];
    pal[1] = [p1[0], p1[1], p1[2], 255];
    if c0 > c1 || !dxt1 {
        for k in 0..3 {
            pal[2][k] = ((2 * p0[k] as u32 + p1[k] as u32) / 3) as u8;
            pal[3][k] = ((p0[k] as u32 + 2 * p1[k] as u32) / 3) as u8;
        }
        pal[2][3] = 255;
        pal[3][3] = 255;
    } else {
        for k in 0..3 {
            pal[2][k] = ((p0[k] as u32 + p1[k] as u32) / 2) as u8;
        }
        pal[2][3] = 255;
        pal[3] = [0, 0, 0, 0];
    }
    pal
}

fn alpha_palette(a0: u8, a1: u8) -> [u8; 8] {
    let mut alpha = [a0, a1, 0, 0, 0, 0, 0, 255];
    let (a0, a1) = (u16::from(a0), u16::from(a1));
    let n = if a0 > a1 { 7 } else { 5 };
    for k in 1..n {
        alpha[k as usize + 1] = (((n - k) * a0 + k * a1) / n) as u8;
    }
    alpha
}

pub fn decode(fmt: Fmt, w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let bw = w.div_ceil(4);
    let bh = h.div_ceil(4);
    let bsize = if fmt == Fmt::Dxt1 { 8 } else { 16 };
    let mut out = vec![0u8; (w * h * 4) as usize];
    for by in 0..bh {
        for bx in 0..bw {
            let o = ((by * bw + bx) * bsize) as usize;
            if o + bsize as usize > data.len() {
                continue;
            }
            let blk = &data[o..o + bsize as usize];
            let mut px = [[0u8; 4]; 16];
            match fmt {
                Fmt::Dxt1 => color_block(blk, &mut px, true),
                Fmt::Dxt3 => {
                    color_block(&blk[8..], &mut px, false);
                    for (i, p) in px.iter_mut().enumerate() {
                        let a = (blk[i / 2] >> ((i % 2) * 4)) & 15;
                        p[3] = a * 17;
                    }
                }
                _ => {
                    color_block(&blk[8..], &mut px, false);
                    let alpha = alpha_palette(blk[0], blk[1]);
                    let bits = u64::from_le_bytes([blk[2], blk[3], blk[4], blk[5], blk[6], blk[7], 0, 0]);
                    for (i, p) in px.iter_mut().enumerate() {
                        p[3] = alpha[((bits >> (3 * i)) & 7) as usize];
                    }
                }
            }
            for (i, p) in px.iter().enumerate() {
                let x = bx * 4 + (i as u32 % 4);
                let y = by * 4 + (i as u32 / 4);
                if x < w && y < h {
                    let d = ((y * w + x) * 4) as usize;
                    out[d..d + 4].copy_from_slice(p);
                }
            }
        }
    }
    out
}

fn rgb_distance(a: &[u8; 4], b: &[u8; 4]) -> u32 {
    a[..3]
        .iter()
        .zip(&b[..3])
        .map(|(&a, &b)| (i32::from(a) - i32::from(b)).pow(2) as u32)
        .sum()
}

fn pack_rgb565(pixel: &[u8; 4]) -> u16 {
    (u16::from(pixel[0] >> 3) << 11) | (u16::from(pixel[1] >> 2) << 5) | u16::from(pixel[2] >> 3)
}

/// Encode a 4×4 block. Endpoints span the block's widest RGB direction, and
/// each texel selects the nearest colour from the resulting palette.
pub fn encode_block(fmt: Fmt, pixels: &[[u8; 4]; 16], out: &mut [u8]) {
    let dxt1 = fmt == Fmt::Dxt1;
    let transparent = dxt1 && pixels.iter().any(|p| p[3] < 128);
    let opaque = pixels.iter().filter(|p| !transparent || p[3] >= 128);
    let (mut c0, mut c1) = (0, 0);
    if let Some(first) = opaque.clone().next() {
        (c0, c1) = (pack_rgb565(first), pack_rgb565(first));
        let mut widest = 0;
        for (i, a) in opaque.clone().enumerate() {
            for b in opaque.clone().skip(i + 1) {
                let distance = rgb_distance(a, b);
                if distance > widest {
                    widest = distance;
                    (c0, c1) = (pack_rgb565(a), pack_rgb565(b));
                }
            }
        }
    }
    if (transparent && c0 > c1) || (!transparent && c0 < c1) {
        std::mem::swap(&mut c0, &mut c1);
    }
    if dxt1 && !transparent && c0 == c1 {
        // BC1 uses the four-colour palette only when endpoint zero is larger.
        if c0 == 0 { c0 = 1 } else { c1 -= 1 }
    }
    let palette = color_palette(c0, c1, dxt1);
    let mut selectors = 0u32;
    for (i, pixel) in pixels.iter().enumerate() {
        let index = if transparent && pixel[3] < 128 {
            3
        } else {
            palette[..if transparent { 3 } else { 4 }]
                .iter()
                .enumerate()
                .min_by_key(|(_, color)| rgb_distance(pixel, color))
                .unwrap()
                .0
        };
        selectors |= (index as u32) << (i * 2);
    }
    if !dxt1 {
        if fmt == Fmt::Dxt3 {
            let mut alpha = 0u64;
            for (i, pixel) in pixels.iter().enumerate() {
                alpha |= u64::from(pixel[3] >> 4) << (i * 4);
            }
            out[..8].copy_from_slice(&alpha.to_le_bytes());
        } else {
            let a0 = pixels.iter().map(|p| p[3]).max().unwrap();
            let a1 = pixels.iter().map(|p| p[3]).min().unwrap();
            let palette = alpha_palette(a0, a1);
            let mut alpha = 0u64;
            for (i, pixel) in pixels.iter().enumerate() {
                let index = palette
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, a)| a.abs_diff(pixel[3]))
                    .unwrap()
                    .0;
                alpha |= (index as u64) << (i * 3);
            }
            out[0] = a0;
            out[1] = a1;
            out[2..8].copy_from_slice(&alpha.to_le_bytes()[..6]);
        }
    }
    let color = if dxt1 { out } else { &mut out[8..] };
    color[..2].copy_from_slice(&c0.to_le_bytes());
    color[2..4].copy_from_slice(&c1.to_le_bytes());
    color[4..8].copy_from_slice(&selectors.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dxt1_solid_block() {
        // c0 = pure red 0xf800, c1 = 0, all indices 0.
        let blk = [0x00, 0xf8, 0, 0, 0, 0, 0, 0];
        let out = decode(Fmt::Dxt1, 4, 4, &blk);
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(&out[60..64], &[255, 0, 0, 255]);
    }

    #[test]
    fn encoded_blocks_preserve_alpha_endpoints() {
        let pixels = std::array::from_fn(|i| if i % 2 == 0 { [255, 0, 0, 255] } else { [0, 255, 0, 0] });
        for fmt in [Fmt::Dxt1, Fmt::Dxt3, Fmt::Dxt5] {
            let mut packed = vec![0; fmt.pitch_for(4) as usize];
            encode_block(fmt, &pixels, &mut packed);
            let decoded = decode(fmt, 4, 4, &packed);
            for (i, pixel) in decoded.chunks_exact(4).enumerate() {
                let expected = if fmt == Fmt::Dxt1 && i % 2 != 0 {
                    [0; 4]
                } else {
                    pixels[i]
                };
                assert_eq!(pixel, expected);
            }
        }
    }
}
