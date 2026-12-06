//! Source 1 six-face skybox -> CS2 sky.
//!
//! Source 2's `sky.vfx` takes a single panoramic image. This module loads the six VTF faces, works out
//! the rotation/flip each face needs by matching the pixels along shared cube edges (so it does not
//! depend on remembering Source 1's per-face orientation quirks), then writes:
//!   * `<sky>_equirect.png|pfm`  - latitude/longitude panorama (what the Source 2 docs call for)
//!   * `<sky>_hcross.png|pfm`    - horizontal-cross cubemap, kept as a seam-check / alternative input
//!   * `<sky>.vmat`              - `sky.vfx` material pointing at the equirect image
//! LDR skies are written as PNG, HDR skies (RGBA16161616F VTFs) as float PFM.

use crate::vtf::{self, Image};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Where to find `materials/...` files: loose directories plus an optional in-memory pakfile.
#[derive(Default)]
pub struct Source {
    pub dirs: Vec<PathBuf>,
    pub pak: HashMap<String, Vec<u8>>,
}

impl Source {
    pub fn read(&self, rel: &str) -> Option<Vec<u8>> {
        let rel = rel.replace('\\', "/");
        for d in &self.dirs {
            let p = d.join(&rel);
            if let Ok(b) = fs::read(&p) {
                return Some(b);
            }
            // case-insensitive fallback for Linux checkouts of Windows content
            if let Some(found) = ci_find(d, &rel) {
                if let Ok(b) = fs::read(found) {
                    return Some(b);
                }
            }
        }
        self.pak.get(&rel.to_ascii_lowercase()).cloned()
    }
}

fn ci_find(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        let direct = cur.join(part);
        if direct.exists() {
            cur = direct;
            continue;
        }
        let want = part.to_ascii_lowercase();
        let hit = fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().to_ascii_lowercase() == want)?;
        cur = hit.path();
    }
    Some(cur)
}

const FACES: [&str; 6] = ["ft", "bk", "lf", "rt", "up", "dn"];

fn vmt_value(vmt: &str, key: &str) -> Option<String> {
    for line in vmt.lines() {
        let t: Vec<&str> = line.split('"').collect();
        let (k, v) = if t.len() >= 4 {
            (t[1], t[3])
        } else {
            let mut it = line.split_whitespace();
            match (it.next(), it.next()) {
                (Some(k), Some(v)) => (k, v),
                _ => continue,
            }
        };
        if k.eq_ignore_ascii_case(key) {
            return Some(v.trim_matches('"').to_string());
        }
    }
    None
}

fn load_face(src: &Source, base: &str, face: &str, prefer_hdr: bool, notes: &mut Vec<String>) -> Result<Image, String> {
    let mut candidates: Vec<String> = Vec::new();
    for dir in ["materials/skybox/", "materials/"] {
        if let Some(vmt) = src.read(&format!("{dir}{base}{face}.vmt")) {
            let text = String::from_utf8_lossy(&vmt).to_string();
            let keys: &[&str] = if prefer_hdr {
                &["$hdrbasetexture", "$hdrcompressedtexture", "$basetexture"]
            } else {
                &["$basetexture", "$hdrcompressedtexture", "$hdrbasetexture"]
            };
            for k in keys {
                if let Some(t) = vmt_value(&text, k) {
                    candidates.push(format!("materials/{}.vtf", t.replace('\\', "/").trim_start_matches('/')));
                }
            }
        }
    }
    for dir in ["materials/skybox/", "materials/"] {
        candidates.push(format!("{dir}{base}{face}.vtf"));
    }
    let mut last = format!("no VTF found for {base}{face}");
    for c in &candidates {
        if let Some(bytes) = src.read(c) {
            match vtf::parse(&bytes) {
                Ok(v) if !v.faces.is_empty() => {
                    notes.push(format!("  {face}: {c} ({}x{}, {:?})", v.faces[0].w, v.faces[0].h, v.format));
                    return Ok(v.faces.into_iter().next().unwrap());
                }
                Ok(_) => last = format!("{c}: no image data"),
                Err(e) => last = format!("{c}: {e}"),
            }
        }
    }
    Err(format!("face '{face}': {last}"))
}

fn resample(img: &Image, n: usize) -> Image {
    if img.w == n && img.h == n {
        return img.clone();
    }
    let mut o = Image::new(n, n);
    o.hdr = img.hdr;
    for y in 0..n {
        for x in 0..n {
            o.set(x, y, img.sample((x as f64 + 0.5) / n as f64, (y as f64 + 0.5) / n as f64));
        }
    }
    o
}

fn hflip(i: &Image) -> Image {
    let mut o = i.clone();
    for y in 0..i.h {
        for x in 0..i.w {
            o.set(x, y, i.get(i.w - 1 - x, y));
        }
    }
    o
}

fn rot_cw(i: &Image) -> Image {
    let n = i.w;
    let mut o = i.clone();
    for y in 0..n {
        for x in 0..n {
            o.set(x, y, i.get(y, n - 1 - x));
        }
    }
    o
}

/// The 8 symmetries of a square: t in 0..4 = rotate cw t times; 4..8 = flip then rotate.
fn dihedral(i: &Image, t: usize) -> Image {
    let mut o = if t >= 4 { hflip(i) } else { i.clone() };
    for _ in 0..t % 4 {
        o = rot_cw(&o);
    }
    o
}

type Edge = Vec<[f32; 3]>;

fn tm(v: f32, hdr: bool) -> f32 {
    if hdr { v / (1.0 + v.max(0.0)) } else { v }
}
fn row(i: &Image, y: usize) -> Edge {
    (0..i.w).map(|x| { let p = i.get(x, y); [tm(p[0], i.hdr), tm(p[1], i.hdr), tm(p[2], i.hdr)] }).collect()
}
fn col(i: &Image, x: usize) -> Edge {
    (0..i.h).map(|y| { let p = i.get(x, y); [tm(p[0], i.hdr), tm(p[1], i.hdr), tm(p[2], i.hdr)] }).collect()
}
fn rev(mut e: Edge) -> Edge {
    e.reverse();
    e
}
fn err(a: &Edge, b: &Edge) -> f64 {
    let mut s = 0.0f64;
    for (p, q) in a.iter().zip(b) {
        for k in 0..3 {
            let d = (p[k] - q[k]) as f64;
            s += d * d;
        }
    }
    s / a.len() as f64
}

pub struct Faces {
    pub ft: Image,
    pub bk: Image,
    pub lf: Image,
    pub rt: Image,
    pub up: Image,
    pub dn: Image,
}

pub struct Solved {
    pub faces: Faces,
    pub mirrored_sides: bool,
    pub up_t: usize,
    pub dn_t: usize,
    pub side_err: f64,
    pub up_err: f64,
    pub dn_err: f64,
    pub notes: Vec<String>,
}

fn side_error(lf: &Image, ft: &Image, rt: &Image, bk: &Image) -> f64 {
    let n = lf.w - 1;
    err(&col(lf, n), &col(ft, 0)) + err(&col(ft, n), &col(rt, 0)) + err(&col(rt, n), &col(bk, 0)) + err(&col(bk, n), &col(lf, 0))
}

fn up_error(u: &Image, f: &Faces) -> f64 {
    let n = u.w - 1;
    err(&row(u, n), &row(&f.ft, 0))
        + err(&col(u, 0), &row(&f.lf, 0))
        + err(&col(u, n), &rev(row(&f.rt, 0)))
        + err(&row(u, 0), &rev(row(&f.bk, 0)))
}

fn dn_error(d: &Image, f: &Faces) -> f64 {
    let n = d.w - 1;
    err(&row(d, 0), &row(&f.ft, n))
        + err(&col(d, 0), &rev(row(&f.lf, n)))
        + err(&col(d, n), &row(&f.rt, n))
        + err(&row(d, n), &rev(row(&f.bk, n)))
}

pub fn solve(f: Faces) -> Solved {
    let mut notes = vec![];
    let n = [&f.ft, &f.bk, &f.lf, &f.rt, &f.up, &f.dn].iter().map(|i| i.w.max(i.h)).max().unwrap();
    let hdr = f.ft.hdr;
    let r = |i: &Image| {
        let mut o = resample(i, n);
        o.hdr = hdr;
        o
    };
    let mut faces = Faces { ft: r(&f.ft), bk: r(&f.bk), lf: r(&f.lf), rt: r(&f.rt), up: r(&f.up), dn: r(&f.dn) };

    // How do the four side faces connect left-to-right? Try the textbook order (lf ft rt bk), the
    // order with lf/rt swapped (what many Source skies actually need, e.g. sky_hellfire), and a
    // fully mirrored panorama. Keep whichever has the most continuous seams.
    let natural = side_error(&faces.lf, &faces.ft, &faces.rt, &faces.bk);
    let swapped = side_error(&faces.rt, &faces.ft, &faces.lf, &faces.bk);
    let (mlf, mft, mrt, mbk) = (hflip(&faces.rt), hflip(&faces.ft), hflip(&faces.lf), hflip(&faces.bk));
    let mirrored = side_error(&mlf, &mft, &mrt, &mbk);
    let mut is_mirrored = false;
    let mut side_err = natural;
    if swapped < natural && swapped <= mirrored {
        std::mem::swap(&mut faces.lf, &mut faces.rt);
        side_err = swapped;
        notes.push("side faces connect as rt|ft|lf|bk (lf and rt swapped relative to their names)".into());
    } else if mirrored < natural {
        faces.lf = mlf;
        faces.ft = mft;
        faces.rt = mrt;
        faces.bk = mbk;
        is_mirrored = true;
        side_err = mirrored;
        notes.push("side faces looked mirrored; flipped them to make the panorama continuous".into());
    }
    if side_err > 0.01 {
        notes.push(format!("warning: side seams still do not match well (error {side_err:.4}); check the hcross image"));
    }

    let best = |score: &dyn Fn(&Image) -> f64, img: &Image| -> (usize, f64, f64) {
        let mut s: Vec<(f64, usize)> = (0..8).map(|t| (score(&dihedral(img, t)), t)).collect();
        s.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        (s[0].1, s[0].0, s[1].0)
    };
    let fc = &faces;
    let (ut, ue, u2) = best(&|i| up_error(i, fc), &faces.up);
    let (dt, de, d2) = best(&|i| dn_error(i, fc), &faces.dn);
    if ue > 0.0 && u2 / ue.max(1e-9) < 1.5 {
        notes.push("'up' orientation is ambiguous (near-uniform sky?); check the hcross image".into());
    }
    if de > 0.0 && d2 / de.max(1e-9) < 1.5 {
        notes.push("'dn' orientation is ambiguous (near-uniform floor?); check the hcross image".into());
    }
    faces.up = dihedral(&faces.up, ut);
    faces.dn = dihedral(&faces.dn, dt);
    Solved { faces, mirrored_sides: is_mirrored, up_t: ut, dn_t: dt, side_err, up_err: ue, dn_err: de, notes }
}

/// Direction (x forward = ft, y left = lf, z up) for face-local coords s (right), t (down) in [-1,1].
#[cfg(test)]
fn face_dir(face: usize, s: f64, t: f64) -> [f64; 3] {
    match face {
        0 => [1.0, -s, -t],  // ft
        1 => [-1.0, s, -t],  // bk
        2 => [s, 1.0, -t],   // lf
        3 => [-s, -1.0, -t], // rt
        4 => [t, -s, 1.0],   // up
        _ => [-t, -s, -1.0], // dn
    }
}

fn sample_dir(f: &Faces, d: [f64; 3]) -> [f32; 4] {
    let (ax, ay, az) = (d[0].abs(), d[1].abs(), d[2].abs());
    let (face, s, t) = if ax >= ay && ax >= az {
        if d[0] > 0.0 { (0, -d[1] / ax, -d[2] / ax) } else { (1, d[1] / ax, -d[2] / ax) }
    } else if ay >= az {
        if d[1] > 0.0 { (2, d[0] / ay, -d[2] / ay) } else { (3, -d[0] / ay, -d[2] / ay) }
    } else if d[2] > 0.0 {
        (4, -d[1] / az, d[0] / az)
    } else {
        (5, -d[1] / az, -d[0] / az)
    };
    let img = match face {
        0 => &f.ft,
        1 => &f.bk,
        2 => &f.lf,
        3 => &f.rt,
        4 => &f.up,
        _ => &f.dn,
    };
    img.sample((s + 1.0) * 0.5, (t + 1.0) * 0.5)
}

pub fn equirect(f: &Faces, w: usize, h: usize, yaw_deg: f64) -> Image {
    let mut out = Image::new(w, h);
    out.hdr = f.ft.hdr;
    let yaw = yaw_deg.to_radians();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let rows_per = h.div_ceil(threads);
    std::thread::scope(|sc| {
        for (ci, chunk) in out.px.chunks_mut(rows_per * w).enumerate() {
            sc.spawn(move || {
                for (ri, rowpx) in chunk.chunks_mut(w).enumerate() {
                    let y = ci * rows_per + ri;
                    let lat = (0.5 - (y as f64 + 0.5) / h as f64) * std::f64::consts::PI;
                    for (x, px) in rowpx.iter_mut().enumerate() {
                        // image centre looks along +X (ft); moving right turns right (towards -Y)
                        let lon = (0.5 - (x as f64 + 0.5) / w as f64) * 2.0 * std::f64::consts::PI + yaw;
                        let d = [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()];
                        *px = sample_dir(f, d);
                    }
                }
            });
        }
    });
    out
}

pub fn hcross(f: &Faces) -> Image {
    let n = f.ft.w;
    let mut o = Image::new(4 * n, 3 * n);
    o.hdr = f.ft.hdr;
    let mut put = |img: &Image, gx: usize, gy: usize| {
        for y in 0..n {
            for x in 0..n {
                o.set(gx * n + x, gy * n + y, img.get(x, y));
            }
        }
    };
    put(&f.up, 1, 0);
    put(&f.lf, 0, 1);
    put(&f.ft, 1, 1);
    put(&f.rt, 2, 1);
    put(&f.bk, 3, 1);
    put(&f.dn, 1, 2);
    o
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

pub fn write_png(path: &Path, img: &Image) -> Result<(), String> {
    let mut data = Vec::with_capacity(img.w * img.h * 3);
    for p in &img.px {
        data.extend_from_slice(&[to_u8(p[0]), to_u8(p[1]), to_u8(p[2])]);
    }
    let file = fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().map_err(|e| e.to_string())?.write_image_data(&data).map_err(|e| e.to_string())
}

pub fn write_pfm(path: &Path, img: &Image) -> Result<(), String> {
    let mut out = format!("PF\n{} {}\n-1.0\n", img.w, img.h).into_bytes();
    for y in (0..img.h).rev() {
        for x in 0..img.w {
            let p = img.get(x, y);
            for c in &p[..3] {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

pub struct SkyOpts {
    pub width: usize,
    pub yaw: f64,
    pub prefer_hdr: bool,
    pub write_cross: bool,
}

impl Default for SkyOpts {
    fn default() -> Self {
        SkyOpts { width: 4096, yaw: 0.0, prefer_hdr: false, write_cross: true }
    }
}

pub struct SkyResult {
    pub vmat: PathBuf,
    pub files: Vec<PathBuf>,
    pub report: String,
}

/// `out_dir` is the addon content root (the folder that contains `materials/`).
pub fn convert(src: &Source, skyname: &str, out_dir: &Path, o: &SkyOpts) -> Result<SkyResult, String> {
    let base = skyname.trim().replace('\\', "/").trim_start_matches('/').to_string();
    let base = base.strip_prefix("skybox/").unwrap_or(&base).to_string();
    if base.is_empty() {
        return Err("empty skyname".into());
    }
    let mut notes = vec![format!("sky '{base}': loading faces")];
    let mut imgs: Vec<Image> = Vec::new();
    for f in FACES {
        imgs.push(load_face(src, &base, f, o.prefer_hdr, &mut notes)?);
    }
    let hdr = imgs.iter().any(|i| i.hdr);
    if hdr {
        for i in imgs.iter_mut() {
            i.hdr = true;
        }
    }
    let mut it = imgs.into_iter();
    let faces = Faces {
        ft: it.next().unwrap(),
        bk: it.next().unwrap(),
        lf: it.next().unwrap(),
        rt: it.next().unwrap(),
        up: it.next().unwrap(),
        dn: it.next().unwrap(),
    };
    if std::env::var("CS2IMP_DUMP_FACES").is_ok() {
        let d = out_dir.join("raw_faces");
        fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        for (n, i) in [("ft", &faces.ft), ("bk", &faces.bk), ("lf", &faces.lf), ("rt", &faces.rt), ("up", &faces.up), ("dn", &faces.dn)] {
            write_png(&d.join(format!("{n}.png")), i)?;
        }
    }
    let s = solve(faces);
    notes.push(format!(
        "orientation: side seam error {:.5}{}, up -> transform {} (err {:.5}), dn -> transform {} (err {:.5})",
        s.side_err,
        if s.mirrored_sides { " (mirrored)" } else { "" },
        s.up_t,
        s.up_err,
        s.dn_t,
        s.dn_err
    ));
    notes.extend(s.notes.iter().map(|n| format!("  note: {n}")));

    let tex_dir = out_dir.join("materials/skybox");
    let leaf = Path::new(&base).file_name().unwrap().to_string_lossy().to_string();
    let sub = Path::new(&base).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let dir = tex_dir.join(&sub);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ext = if hdr { "pfm" } else { "png" };
    let write = |p: &Path, i: &Image| if hdr { write_pfm(p, i) } else { write_png(p, i) };

    let mut files = vec![];
    let w = o.width.max(64);
    let eq = equirect(&s.faces, w, w / 2, o.yaw);
    let eq_name = format!("{leaf}_equirect.{ext}");
    write(&dir.join(&eq_name), &eq)?;
    files.push(dir.join(&eq_name));
    if o.write_cross {
        let cr_name = format!("{leaf}_hcross.{ext}");
        write(&dir.join(&cr_name), &hcross(&s.faces))?;
        files.push(dir.join(&cr_name));
    }
    let rel = if sub.as_os_str().is_empty() { format!("materials/skybox/{eq_name}") } else { format!("materials/skybox/{}/{eq_name}", sub.to_string_lossy().replace('\\', "/")) };
    let vmat = dir.join(format!("{leaf}.vmat"));
    fs::write(&vmat, format!("// generated by cs2imp from Source 1 sky '{base}'\nLayer0\n{{\n\tshader \"sky.vfx\"\n\n\tSkyTexture \"{rel}\"\n}}\n"))
        .map_err(|e| e.to_string())?;
    files.push(vmat.clone());
    notes.push(format!("wrote {} files; sky material: {}", files.len(), vmat.display()));
    Ok(SkyResult { vmat, files, report: notes.join("\n") })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smooth synthetic sky: colour is a function of the 3D view direction.
    fn synth(n: usize) -> Faces {
        let mk = |face: usize| {
            let mut i = Image::new(n, n);
            for y in 0..n {
                for x in 0..n {
                    let s = (x as f64 + 0.5) / n as f64 * 2.0 - 1.0;
                    let t = (y as f64 + 0.5) / n as f64 * 2.0 - 1.0;
                    let d = face_dir(face, s, t);
                    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                    i.set(x, y, [(d[0] / l * 0.5 + 0.5) as f32, (d[1] / l * 0.5 + 0.5) as f32, (d[2] / l * 0.5 + 0.5) as f32, 1.0]);
                }
            }
            i
        };
        Faces { ft: mk(0), bk: mk(1), lf: mk(2), rt: mk(3), up: mk(4), dn: mk(5) }
    }

    #[test]
    fn solver_recovers_scrambled_up_and_dn() {
        let good = synth(32);
        for (ut, dt) in [(0, 0), (1, 3), (2, 5), (3, 6), (5, 7)] {
            // scramble with the inverse-ish transform: any transform t' such that solve finds a correcting one
            let scrambled = Faces {
                ft: good.ft.clone(), bk: good.bk.clone(), lf: good.lf.clone(), rt: good.rt.clone(),
                up: dihedral(&good.up, ut), dn: dihedral(&good.dn, dt),
            };
            let s = solve(scrambled);
            assert!(!s.mirrored_sides);
            let diff = |a: &Image, b: &Image| a.px.iter().zip(&b.px).map(|(p, q)| (p[0] - q[0]).abs() + (p[1] - q[1]).abs() + (p[2] - q[2]).abs()).fold(0.0f32, f32::max);
            assert!(diff(&s.faces.up, &good.up) < 1e-5, "up t={ut}");
            assert!(diff(&s.faces.dn, &good.dn) < 1e-5, "dn t={dt}");
        }
    }

    #[test]
    fn mirrored_panorama_is_detected() {
        let g = synth(32);
        let m = Faces { ft: hflip(&g.ft), bk: hflip(&g.bk), lf: hflip(&g.rt), rt: hflip(&g.lf), up: g.up.clone(), dn: g.dn.clone() };
        // m is the mirror of g: solving must re-mirror the sides so that seams are continuous
        let s = solve(Faces { ft: m.ft.clone(), bk: m.bk.clone(), lf: m.lf.clone(), rt: m.rt.clone(), up: m.up, dn: m.dn });
        assert!(s.side_err < 1e-3);
    }

    #[test]
    fn equirect_matches_direction_colours() {
        let g = synth(64);
        let e = equirect(&g, 256, 128, 0.0);
        // centre of image looks at +X: colour ~ (1, .5, .5)
        let c = e.get(128, 64);
        assert!(c[0] > 0.95 && (c[1] - 0.5).abs() < 0.03 && (c[2] - 0.5).abs() < 0.03, "{c:?}");
        // top row looks up: z ~ 1
        assert!(e.get(10, 0)[2] > 0.95);
        // quarter turn right (x=3/4 of width) looks along -Y => g channel ~0
        assert!(e.get(192, 64)[1] < 0.05);
    }

    #[test]
    fn converts_from_vtf_bytes_end_to_end() {
        use crate::vtf::testutil::make_vtf;
        let mut src = Source::default();
        for (i, f) in FACES.iter().enumerate() {
            let px: Vec<u8> = (0..16).flat_map(|_| [i as u8 * 40, 100, 200, 255]).collect();
            src.pak.insert(format!("materials/skybox/sky_t/x{f}.vtf"), make_vtf(4, 4, 0, &px));
        }
        let dir = std::env::temp_dir().join(format!("cs2imp_sky_{}", std::process::id()));
        let r = convert(&src, "sky_t/x", &dir, &SkyOpts { width: 64, ..Default::default() }).unwrap();
        assert!(r.vmat.exists());
        let text = fs::read_to_string(&r.vmat).unwrap();
        assert!(text.contains("sky.vfx") && text.contains("materials/skybox/sky_t/x_equirect.png"));
        assert!(dir.join("materials/skybox/sky_t/x_equirect.png").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}

pub const USE_STEPS: &str = "\
In CS2 Hammer: place (or select) the env_sky entity and set its Sky Material to the .vmat above,
then set light_environment's 'Sky IBL Source' to that env_sky. If the sun/sky look rotated against
each other, re-run with --yaw 90 / 180 / 270.";
