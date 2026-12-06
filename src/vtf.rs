//! Minimal Source 1 VTF reader (highest mip, first frame, all faces -> f32 RGBA).
//!
//! Supports the formats skyboxes actually use: DXT1/3/5, RGBA8888, ABGR8888, BGRA8888, ARGB8888,
//! RGB888, BGR888, BGRX8888, RGB565, I8, IA88, A8 and the HDR formats RGBA16161616F / RGBA16161616.
//! Layout reference: VTF 7.x spec on the Valve Developer Community wiki. Data is stored low mip first,
//! and for each mip: frame, face, slice.

#[derive(Debug, Clone)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    /// RGBA, linear for HDR sources, raw sRGB-encoded values for LDR sources. Row-major, top row first.
    pub px: Vec<[f32; 4]>,
    pub hdr: bool,
}

impl Image {
    pub fn new(w: usize, h: usize) -> Image {
        Image { w, h, px: vec![[0.0, 0.0, 0.0, 1.0]; w * h], hdr: false }
    }
    pub fn get(&self, x: usize, y: usize) -> [f32; 4] {
        self.px[y * self.w + x]
    }
    pub fn set(&mut self, x: usize, y: usize, v: [f32; 4]) {
        self.px[y * self.w + x] = v;
    }
    /// Bilinear sample with u,v in [0,1], clamped at the edges.
    pub fn sample(&self, u: f64, v: f64) -> [f32; 4] {
        let fx = (u * self.w as f64 - 0.5).clamp(0.0, (self.w - 1) as f64);
        let fy = (v * self.h as f64 - 0.5).clamp(0.0, (self.h - 1) as f64);
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (tx, ty) = ((fx - x0 as f64) as f32, (fy - y0 as f64) as f32);
        let (a, b, c, d) = (self.get(x0, y0), self.get(x1, y0), self.get(x0, y1), self.get(x1, y1));
        let mut o = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bot = c[i] + (d[i] - c[i]) * tx;
            o[i] = top + (bot - top) * ty;
        }
        o
    }
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn half_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) & 1) as u32;
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as u32;
    let v = if e == 0 {
        (m as f32) * 2f32.powi(-24)
    } else if e == 31 {
        if m == 0 { f32::INFINITY } else { 0.0 }
    } else {
        (1.0 + m as f32 / 1024.0) * 2f32.powi(e - 15)
    };
    if s == 1 { -v } else { v }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Rgba8888,
    Abgr8888,
    Rgb888,
    Bgr888,
    Rgb565,
    I8,
    Ia88,
    A8,
    Argb8888,
    Bgra8888,
    Dxt1,
    Dxt3,
    Dxt5,
    Bgrx8888,
    Dxt1OneBitAlpha,
    Rgba16161616F,
    Rgba16161616,
}

fn fmt_from_id(id: i32) -> Option<Fmt> {
    Some(match id {
        0 => Fmt::Rgba8888,
        1 => Fmt::Abgr8888,
        2 => Fmt::Rgb888,
        3 => Fmt::Bgr888,
        4 => Fmt::Rgb565,
        5 => Fmt::I8,
        6 => Fmt::Ia88,
        8 => Fmt::A8,
        11 => Fmt::Argb8888,
        12 => Fmt::Bgra8888,
        13 => Fmt::Dxt1,
        14 => Fmt::Dxt3,
        15 => Fmt::Dxt5,
        16 => Fmt::Bgrx8888,
        20 => Fmt::Dxt1OneBitAlpha,
        24 => Fmt::Rgba16161616F,
        25 => Fmt::Rgba16161616,
        _ => return None,
    })
}

fn mip_size(f: Fmt, w: usize, h: usize) -> usize {
    let (w, h) = (w.max(1), h.max(1));
    match f {
        Fmt::Dxt1 | Fmt::Dxt1OneBitAlpha => w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * 8,
        Fmt::Dxt3 | Fmt::Dxt5 => w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * 16,
        Fmt::Rgba8888 | Fmt::Abgr8888 | Fmt::Argb8888 | Fmt::Bgra8888 | Fmt::Bgrx8888 => w * h * 4,
        Fmt::Rgb888 | Fmt::Bgr888 => w * h * 3,
        Fmt::Rgb565 | Fmt::Ia88 => w * h * 2,
        Fmt::I8 | Fmt::A8 => w * h,
        Fmt::Rgba16161616F | Fmt::Rgba16161616 => w * h * 8,
    }
}

fn rgb565(c: u16) -> [f32; 3] {
    [
        ((c >> 11) & 31) as f32 / 31.0,
        ((c >> 5) & 63) as f32 / 63.0,
        (c & 31) as f32 / 31.0,
    ]
}

fn dxt_color_block(b: &[u8], one_bit_alpha: bool) -> [[f32; 4]; 16] {
    let c0 = u16le(b, 0);
    let c1 = u16le(b, 2);
    let (a, bb) = (rgb565(c0), rgb565(c1));
    let mut pal = [[0.0f32; 4]; 4];
    pal[0] = [a[0], a[1], a[2], 1.0];
    pal[1] = [bb[0], bb[1], bb[2], 1.0];
    if c0 > c1 || !one_bit_alpha && c0 > c1 {
        for i in 0..3 {
            pal[2][i] = (2.0 * a[i] + bb[i]) / 3.0;
            pal[3][i] = (a[i] + 2.0 * bb[i]) / 3.0;
        }
        pal[2][3] = 1.0;
        pal[3][3] = 1.0;
    } else {
        for i in 0..3 {
            pal[2][i] = (a[i] + bb[i]) / 2.0;
        }
        pal[2][3] = 1.0;
        pal[3] = [0.0, 0.0, 0.0, if one_bit_alpha { 0.0 } else { 1.0 }];
    }
    let bits = u32le(b, 4);
    let mut out = [[0.0; 4]; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = pal[((bits >> (2 * i)) & 3) as usize];
    }
    out
}

fn decode_dxt(f: Fmt, data: &[u8], w: usize, h: usize) -> Vec<[f32; 4]> {
    let mut px = vec![[0.0f32; 4]; w * h];
    let bw = w.div_ceil(4).max(1);
    let bh = h.div_ceil(4).max(1);
    let bsz = if f == Fmt::Dxt1 || f == Fmt::Dxt1OneBitAlpha { 8 } else { 16 };
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &data[(by * bw + bx) * bsz..][..bsz];
            let mut cols = match f {
                Fmt::Dxt1 => dxt_color_block(blk, false),
                Fmt::Dxt1OneBitAlpha => dxt_color_block(blk, true),
                _ => dxt_color_block(&blk[8..], false),
            };
            match f {
                Fmt::Dxt3 => {
                    for i in 0..16 {
                        let byte = blk[i / 2];
                        let n = if i % 2 == 0 { byte & 15 } else { byte >> 4 };
                        cols[i][3] = n as f32 / 15.0;
                    }
                }
                Fmt::Dxt5 => {
                    let (a0, a1) = (blk[0] as f32, blk[1] as f32);
                    let mut pal = [0.0f32; 8];
                    pal[0] = a0;
                    pal[1] = a1;
                    if blk[0] > blk[1] {
                        for i in 1..7 {
                            pal[i + 1] = ((7 - i) as f32 * a0 + i as f32 * a1) / 7.0;
                        }
                    } else {
                        for i in 1..5 {
                            pal[i + 1] = ((5 - i) as f32 * a0 + i as f32 * a1) / 5.0;
                        }
                        pal[6] = 0.0;
                        pal[7] = 255.0;
                    }
                    let mut bits: u64 = 0;
                    for i in 0..6 {
                        bits |= (blk[2 + i] as u64) << (8 * i);
                    }
                    for (i, c) in cols.iter_mut().enumerate() {
                        c[3] = pal[((bits >> (3 * i)) & 7) as usize] / 255.0;
                    }
                }
                _ => {}
            }
            for py in 0..4 {
                for pxl in 0..4 {
                    let (x, y) = (bx * 4 + pxl, by * 4 + py);
                    if x < w && y < h {
                        px[y * w + x] = cols[py * 4 + pxl];
                    }
                }
            }
        }
    }
    px
}

fn decode_raw(f: Fmt, d: &[u8], w: usize, h: usize) -> Vec<[f32; 4]> {
    let n = w * h;
    let mut px = Vec::with_capacity(n);
    let c = |v: u8| v as f32 / 255.0;
    for i in 0..n {
        let p = match f {
            Fmt::Rgba8888 => [c(d[i * 4]), c(d[i * 4 + 1]), c(d[i * 4 + 2]), c(d[i * 4 + 3])],
            Fmt::Abgr8888 => [c(d[i * 4 + 3]), c(d[i * 4 + 2]), c(d[i * 4 + 1]), c(d[i * 4])],
            Fmt::Argb8888 => [c(d[i * 4 + 1]), c(d[i * 4 + 2]), c(d[i * 4 + 3]), c(d[i * 4])],
            Fmt::Bgra8888 => [c(d[i * 4 + 2]), c(d[i * 4 + 1]), c(d[i * 4]), c(d[i * 4 + 3])],
            Fmt::Bgrx8888 => [c(d[i * 4 + 2]), c(d[i * 4 + 1]), c(d[i * 4]), 1.0],
            Fmt::Rgb888 => [c(d[i * 3]), c(d[i * 3 + 1]), c(d[i * 3 + 2]), 1.0],
            Fmt::Bgr888 => [c(d[i * 3 + 2]), c(d[i * 3 + 1]), c(d[i * 3]), 1.0],
            Fmt::Rgb565 => {
                let r = rgb565(u16le(d, i * 2));
                [r[0], r[1], r[2], 1.0]
            }
            Fmt::I8 => [c(d[i]), c(d[i]), c(d[i]), 1.0],
            Fmt::A8 => [1.0, 1.0, 1.0, c(d[i])],
            Fmt::Ia88 => [c(d[i * 2]), c(d[i * 2]), c(d[i * 2]), c(d[i * 2 + 1])],
            Fmt::Rgba16161616F => {
                let g = |k: usize| half_to_f32(u16le(d, i * 8 + k * 2));
                [g(0), g(1), g(2), g(3)]
            }
            Fmt::Rgba16161616 => {
                let g = |k: usize| u16le(d, i * 8 + k * 2) as f32 / 65535.0;
                [g(0), g(1), g(2), g(3)]
            }
            _ => unreachable!(),
        };
        px.push(p);
    }
    px
}

pub struct Vtf {
    /// One image per face. Skybox VTFs have 1 face; cubemap VTFs have 6 (or 7).
    pub faces: Vec<Image>,
    pub format: Fmt,
}

pub fn parse(b: &[u8]) -> Result<Vtf, String> {
    if b.len() < 64 || &b[0..4] != b"VTF\0" {
        return Err("not a VTF file".into());
    }
    let ver = (u32le(b, 4), u32le(b, 8));
    let hdr_size = u32le(b, 12) as usize;
    let w = u16le(b, 16) as usize;
    let h = u16le(b, 18) as usize;
    let flags = u32le(b, 20);
    let frames = (u16le(b, 24) as usize).max(1);
    let mips = (b[56] as usize).max(1);
    let fmt_id = u32le(b, 52) as i32;
    let fmt = fmt_from_id(fmt_id).ok_or_else(|| format!("unsupported VTF image format id {fmt_id}"))?;
    let thumb_fmt = u32le(b, 57) as i32; // low-res image format at 57
    let (tw, th) = (b[61] as usize, b[62] as usize);
    let _ = thumb_fmt;
    let slices = if ver.1 >= 2 { (u16le(b, 63) as usize).max(1) } else { 1 };
    let envmap = flags & 0x4000 != 0;
    let faces = if envmap { if ver.1 < 5 && frames > 1 { 7 } else { 6 } } else { 1 };

    // low-res thumbnail is DXT1
    let thumb = if tw > 0 && th > 0 { mip_size(Fmt::Dxt1, tw, th) } else { 0 };
    let mut off = hdr_size + thumb;
    if w == 0 || h == 0 {
        return Err("VTF has zero size".into());
    }
    // data: mips from smallest (index mips-1) to largest (index 0)
    let mut result_faces: Vec<Vec<[f32; 4]>> = vec![];
    for m in (0..mips).rev() {
        let (mw, mh) = ((w >> m).max(1), (h >> m).max(1));
        let sz = mip_size(fmt, mw, mh);
        for _frame in 0..frames {
            for face in 0..faces {
                for _s in 0..slices {
                    if off + sz > b.len() {
                        return Err("VTF data truncated".into());
                    }
                    if m == 0 && _frame == 0 && _s == 0 {
                        let d = &b[off..off + sz];
                        let px = match fmt {
                            Fmt::Dxt1 | Fmt::Dxt1OneBitAlpha | Fmt::Dxt3 | Fmt::Dxt5 => decode_dxt(fmt, d, mw, mh),
                            _ => decode_raw(fmt, d, mw, mh),
                        };
                        if result_faces.len() <= face {
                            result_faces.resize(face + 1, vec![]);
                        }
                        result_faces[face] = px;
                    }
                    off += sz;
                }
            }
        }
    }
    let hdr = matches!(fmt, Fmt::Rgba16161616F | Fmt::Rgba16161616);
    Ok(Vtf {
        faces: result_faces.into_iter().map(|px| Image { w, h, px, hdr }).collect(),
        format: fmt,
    })
}

#[cfg(test)]
pub(crate) mod testutil {
    /// Build a single-mip VTF 7.2 in the given raw format id with the given data.
    pub fn make_vtf(w: u16, h: u16, fmt: i32, data: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 80];
        b[0..4].copy_from_slice(b"VTF\0");
        b[4..8].copy_from_slice(&7u32.to_le_bytes());
        b[8..12].copy_from_slice(&2u32.to_le_bytes());
        b[12..16].copy_from_slice(&80u32.to_le_bytes());
        b[16..18].copy_from_slice(&w.to_le_bytes());
        b[18..20].copy_from_slice(&h.to_le_bytes());
        b[24..26].copy_from_slice(&1u16.to_le_bytes());
        b[52..56].copy_from_slice(&fmt.to_le_bytes());
        b[56] = 1; // mips
        b[57..61].copy_from_slice(&(-1i32).to_le_bytes()); // no thumbnail
        b[61] = 0;
        b[62] = 0;
        b[63..65].copy_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(data);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use testutil::make_vtf;

    #[test]
    fn rgba8888_roundtrip() {
        let d = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 10, 20, 30, 255];
        let v = parse(&make_vtf(2, 2, 0, &d)).unwrap();
        assert_eq!(v.faces[0].get(0, 0), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(v.faces[0].get(1, 0), [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(v.faces[0].get(0, 1), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn bgr888_channel_order() {
        let d = [0, 0, 255, 0, 255, 0, 255, 0, 0, 1, 2, 3]; // BGR: red, green, blue, ...
        let v = parse(&make_vtf(2, 2, 3, &d)).unwrap();
        assert_eq!(v.faces[0].get(0, 0)[0], 1.0);
        assert_eq!(v.faces[0].get(1, 0)[1], 1.0);
        assert_eq!(v.faces[0].get(0, 1)[2], 1.0);
    }

    #[test]
    fn dxt1_solid_block() {
        // c0 = pure red (0xF800), c1 = 0, all indices 0 -> every pixel red
        let d = [0x00, 0xF8, 0x00, 0x00, 0, 0, 0, 0];
        let v = parse(&make_vtf(4, 4, 13, &d)).unwrap();
        assert!(v.faces[0].px.iter().all(|p| (p[0] - 1.0).abs() < 1e-6 && p[1] == 0.0 && p[2] == 0.0));
    }

    #[test]
    fn dxt5_alpha_and_color() {
        let mut d = vec![255, 0, 0, 0, 0, 0, 0, 0]; // alpha0=255, all index 0
        d.extend_from_slice(&[0xE0, 0x07, 0, 0, 0, 0, 0, 0]); // c0 = green
        let v = parse(&make_vtf(4, 4, 15, &d)).unwrap();
        let p = v.faces[0].get(2, 2);
        assert!((p[1] - 1.0).abs() < 1e-6 && (p[3] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn half_float_hdr() {
        // 1.0 = 0x3C00, 2.0 = 0x4000, 0.5 = 0x3800
        let px = [0x00u8, 0x3C, 0x00, 0x40, 0x00, 0x38, 0x00, 0x3C];
        let v = parse(&make_vtf(1, 1, 24, &px)).unwrap();
        assert!(v.faces[0].hdr);
        assert_eq!(v.faces[0].get(0, 0), [1.0, 2.0, 0.5, 1.0]);
    }

    #[test]
    fn rejects_non_vtf() {
        assert!(parse(&[0u8; 100]).is_err());
    }
}
