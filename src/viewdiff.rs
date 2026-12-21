//! Export "what the cleanup did" as JSON for the 3D viewer: kept faces, removed brushes, cut-away volume, faces
//! that became nodraw, and the faces that still poke into the void.

use crate::clean::fill_vmf;
use crate::geom::V3;
use crate::kv::Node;
use crate::vmf::{Brush, Vmf};
use std::collections::HashMap;

#[derive(Default)]
struct Layer {
    tris: Vec<i16>, // x,y,z of each corner, in half units
}

impl Layer {
    fn poly(&mut self, poly: &[V3]) {
        if poly.len() < 3 {
            return;
        }
        let q = |v: V3| [v.x, v.y, v.z].map(|c| (c * 2.0).round().clamp(-32767.0, 32767.0) as i16);
        for i in 1..poly.len() - 1 {
            for p in [poly[0], poly[i], poly[i + 1]] {
                self.tris.extend(q(p));
            }
        }
    }
    fn json(&self) -> String {
        // base64 of little-endian i16
        let mut bytes = Vec::with_capacity(self.tris.len() * 2);
        for v in &self.tris {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        b64(&bytes)
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(data.len() * 4 / 3 + 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        o.push(T[(n >> 18) as usize & 63] as char);
        o.push(T[(n >> 12) as usize & 63] as char);
        o.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        o.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    o
}

fn is_tool(m: &str) -> bool {
    m.to_ascii_lowercase().starts_with("tools/")
}

fn is_nodraw(m: &str) -> bool {
    m.eq_ignore_ascii_case("tools/toolsnodraw")
}

fn contains_box(outer: &Brush, inner: &Brush) -> bool {
    let (a, b) = (&outer.geo, &inner.geo);
    let t = 1.0;
    a.min.x - t <= b.min.x && a.min.y - t <= b.min.y && a.min.z - t <= b.min.z && a.max.x + t >= b.max.x && a.max.y + t >= b.max.y && a.max.z + t >= b.max.z
}

fn same_plane(a: &crate::geom::Plane, b: &crate::geom::Plane) -> bool {
    a.n.dot(b.n) > 0.9999 && (a.d - b.d).abs() < 0.6
}

/// Which original brush a final brush came from: the same id, or for split pieces the smallest original brush that
/// contains it and shares a plane with it.
fn origin_of(fin: &Brush, orig: &[Brush], by_id: &HashMap<String, usize>) -> Option<usize> {
    if let Some(&i) = by_id.get(&fin.id) {
        return Some(i);
    }
    let mut best: Option<(f64, usize)> = None;
    for (i, o) in orig.iter().enumerate() {
        if contains_box(o, fin) && fin.planes.iter().any(|p| o.planes.iter().any(|q| same_plane(p, q))) {
            if best.map_or(true, |b| o.geo.volume < b.0) {
                best = Some((o.geo.volume, i));
            }
        }
    }
    best.map(|b| b.1)
}

/// Displaced surface triangles of every terrain solid, by brush id.
fn disp_tris(v: &Vmf) -> HashMap<String, Vec<[V3; 3]>> {
    fn walk(n: &Node, out: &mut HashMap<String, Vec<[V3; 3]>>) {
        if n.name.eq_ignore_ascii_case("solid") {
            if let (Some(id), Some(t)) = (n.get("id"), crate::dispcut::triangles(n)) {
                out.insert(id.to_string(), t);
            }
        }
        for c in &n.children {
            walk(c, out);
        }
    }
    let mut out = HashMap::new();
    for r in &v.roots {
        walk(r, &mut out);
    }
    out
}

pub fn export(orig: &Vmf, fin: &Vmf, voxel: f64) -> Result<String, String> {
    let ob = orig.brushes();
    let fb = fin.brushes();
    let by_id: HashMap<String, usize> = ob.iter().enumerate().map(|(i, b)| (b.id.clone(), i)).collect();
    let final_ids: std::collections::HashSet<&str> = fb.iter().map(|b| b.id.as_str()).collect();

    let (mut kept, mut nodraw_new, mut removed, mut cut, mut poke, mut terrain) = (Layer::default(), Layer::default(), Layer::default(), Layer::default(), Layer::default(), Layer::default());
    let (otris, ftris) = (disp_tris(orig), disp_tris(fin));
    let tri = |l: &mut Layer, t: &[[V3; 3]]| t.iter().for_each(|x| l.poly(x));
    for t in ftris.values() {
        tri(&mut terrain, t);
    }
    // volume that survives per original brush (own id plus split pieces)
    let mut surviving = vec![0.0f64; ob.len()];
    let mut n_nodraw = 0usize;
    for b in &fb {
        if b.disp {
            // drawn from its displaced surface in the terrain layer, not as a flat quad
            if let Some(i) = origin_of(b, &ob, &by_id) {
                surviving[i] += b.geo.volume;
            }
            continue;
        }
        let src = origin_of(b, &ob, &by_id);
        if let Some(i) = src {
            surviving[i] += b.geo.volume;
        }
        for (si, poly) in b.geo.polys.iter().enumerate() {
            let m = b.materials.get(si).map(|s| s.as_str()).unwrap_or("");
            if is_tool(m) && !is_nodraw(m) {
                continue; // clip, trigger, skybox ... are not part of the picture
            }
            if is_nodraw(m) {
                // became nodraw in the cleanup? (the original brush had a textured face on the same plane)
                let was_textured = src.map_or(false, |i| {
                    ob[i].planes.iter().enumerate().any(|(k, q)| same_plane(&b.planes[si], q) && ob[i].materials.get(k).map_or(false, |om| !is_tool(om)))
                });
                if was_textured {
                    nodraw_new.poly(poly);
                    n_nodraw += 1;
                }
                continue;
            }
            kept.poly(poly);
        }
    }
    let (mut n_removed, mut n_cut) = (0, 0);
    let mut vol_removed = 0.0;
    for (i, b) in ob.iter().enumerate() {
        if !b.blocking() || b.materials.iter().any(|m| is_tool(m) && !is_nodraw(m)) && b.materials.iter().all(|m| is_tool(m)) {
            continue;
        }
        if !final_ids.contains(b.id.as_str()) && surviving[i] <= 0.0 {
            if let Some(t) = otris.get(&b.id) {
                tri(&mut removed, t);
            }
            for (si, poly) in b.geo.polys.iter().enumerate().filter(|_| !b.disp) {
                if !b.materials.get(si).map_or(false, |m| is_tool(m)) {
                    removed.poly(poly);
                }
            }
            n_removed += 1;
            vol_removed += b.geo.volume;
        } else if surviving[i] < b.geo.volume * 0.99 {
            match otris.get(&b.id) {
                Some(t) => tri(&mut cut, t),
                None => b.geo.polys.iter().for_each(|poly| cut.poly(poly)),
            }
            n_cut += 1;
            vol_removed += b.geo.volume - surviving[i];
        }
    }
    // faces that still run from the playable space into the void
    let brushes = fin.brushes();
    let alive = vec![true; brushes.len()];
    let fill = fill_vmf(fin, &brushes, &alive, voxel)?;
    let mut n_poke = 0;
    for f in crate::voidcut::void_faces(fin, &fill, &brushes, 12.0) {
        if f.void_frac > 0.02 && f.void_frac < 0.995 && f.area * f.void_frac > 1000.0 {
            if let Some(b) = brushes.iter().find(|b| b.id == f.brush) {
                if let Some(poly) = b.geo.polys.get(f.side) {
                    poke.poly(poly);
                    n_poke += 1;
                }
            }
        }
    }
    // visible area of the original that the result no longer covers: a small square per lost sample
    let mut holes = Layer::default();
    let mut n_holes = 0usize;
    for l in lost_visible(orig, fin, voxel).unwrap_or_default() {
        let n = l.normal;
        let axis = if n.z.abs() > 0.9 { V3 { x: 1.0, y: 0.0, z: 0.0 } } else { V3 { x: 0.0, y: 0.0, z: 1.0 } };
        let u = (axis - n * axis.dot(n)).norm();
        let w = n.cross(u).norm();
        let h = l.step * 0.5;
        for p in &l.points {
            let c = *p + n * 0.6;
            holes.poly(&[c - u * h - w * h, c + u * h - w * h, c + u * h + w * h, c - u * h + w * h]);
            n_holes += 1;
        }
    }
    let spawns: Vec<String> = fin.spawns().iter().map(|s| format!("[{:.0},{:.0},{:.0}]", s.x, s.y, s.z)).collect();
    Ok(format!(
        "{{\"kept\":\"{}\",\"terrain\":\"{}\",\"nodraw\":\"{}\",\"removed\":\"{}\",\"cut\":\"{}\",\"poke\":\"{}\",\"holes\":\"{}\",\"spawns\":[{}],\"stats\":{{\"brushes_before\":{},\"brushes_after\":{},\"removed_brushes\":{},\"cut_brushes\":{},\"nodraw_faces\":{},\"poke_faces\":{},\"hole_samples\":{},\"removed_volume\":{:.0}}}}}",
        kept.json(), terrain.json(), nodraw_new.json(), removed.json(), cut.json(), poke.json(), holes.json(), spawns.join(","), ob.len(), fb.len(), n_removed, n_cut, n_nodraw, n_poke, n_holes, vol_removed
    ))
}

// ---------------------------------------------------------------------------------------------------------
// Hole detector: visible surface of the original that the result no longer covers
// ---------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Lost {
    pub brush: String,
    pub side: usize,
    pub material: String,
    pub samples: usize,
    pub step: f64,
    pub centroid: V3,
    pub points: Vec<V3>,
    pub normal: V3,
}

struct FaceIdx {
    cells: HashMap<(i32, i32, i32), Vec<usize>>,
    faces: Vec<(crate::geom::Plane, Vec<V3>)>,
}

const CELL: f64 = 128.0;

impl FaceIdx {
    fn new(brushes: &[Brush]) -> Self {
        let mut faces = vec![];
        let mut cells: HashMap<(i32, i32, i32), Vec<usize>> = HashMap::new();
        for b in brushes {
            if b.disp {
                continue;
            }
            for (si, poly) in b.geo.polys.iter().enumerate() {
                let m = b.materials.get(si).map(|s| s.as_str()).unwrap_or("");
                if poly.len() < 3 || is_tool(m) {
                    continue;
                }
                let (mut lo, mut hi) = (poly[0], poly[0]);
                for p in poly {
                    lo = lo.min(*p);
                    hi = hi.max(*p);
                }
                let id = faces.len();
                faces.push((b.planes[si], poly.clone()));
                let c = |v: f64| (v / CELL).floor() as i32;
                for x in c(lo.x - 1.0)..=c(hi.x + 1.0) {
                    for y in c(lo.y - 1.0)..=c(hi.y + 1.0) {
                        for z in c(lo.z - 1.0)..=c(hi.z + 1.0) {
                            cells.entry((x, y, z)).or_default().push(id);
                        }
                    }
                }
            }
        }
        FaceIdx { cells, faces }
    }

    /// Is there a textured face facing `n` through `p` (inside its outline, 0.75u slack)?
    fn covers(&self, p: V3, n: V3) -> bool {
        let c = |v: f64| (v / CELL).floor() as i32;
        let Some(list) = self.cells.get(&(c(p.x), c(p.y), c(p.z))) else { return false };
        list.iter().any(|&i| {
            let (pl, poly) = &self.faces[i];
            if pl.n.dot(n) < 0.999 || (pl.n.dot(p) - pl.d).abs() > 0.75 {
                return false;
            }
            (0..poly.len()).all(|k| (poly[(k + 1) % poly.len()] - poly[k]).cross(p - poly[k]).dot(pl.n) >= -0.75 * (poly[(k + 1) % poly.len()] - poly[k]).len())
        })
    }
}

/// Points of the original's textured faces that playable air (per the result's flood fill) can see and that no
/// textured face of the result covers any more.
pub fn lost_visible(orig: &Vmf, fin: &Vmf, voxel: f64) -> Result<Vec<Lost>, String> {
    let fb = fin.brushes();
    let alive = vec![true; fb.len()];
    let fill = fill_vmf(fin, &fb, &alive, voxel)?;
    let idx = FaceIdx::new(&fb);
    let s = fill.grid.s;
    let mut out = vec![];
    for b in orig.brushes() {
        if b.disp || !b.blocking() {
            continue;
        }
        for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
            let m = b.materials.get(si).map(|s| s.as_str()).unwrap_or("");
            if poly.len() < 3 || is_tool(m) {
                continue;
            }
            let step = (crate::geom::area(poly) / 20000.0).sqrt().clamp(8.0, 32.0);
            let mut lost = vec![];
            let mut n_pts = 0;
            for p in crate::voidcut::sample_poly_pub(poly, pl.n, step) {
                // visible only if there is air right in front of the face and a bit further out (a thin plate laid
                // flat on a face leaves air beyond it but hides the face)
                if !fill.air.get(fill.grid.cell_of(p + pl.n * (s * 0.5))) || !fill.air.get(fill.grid.cell_of(p + pl.n * (s * 1.5))) {
                    continue;
                }
                n_pts += 1;
                if !idx.covers(p, pl.n) {
                    lost.push(p);
                }
            }
            if lost.is_empty() {
                continue;
            }
            let mut cen = V3 { x: 0.0, y: 0.0, z: 0.0 };
            for p in &lost {
                cen = cen + *p;
            }
            let _ = n_pts;
            out.push(Lost { brush: b.id.clone(), side: si, material: m.to_string(), samples: lost.len(), step, centroid: cen / lost.len() as f64, points: lost, normal: pl.n });
        }
    }
    out.sort_by(|a, b| (b.samples as f64 * b.step * b.step).partial_cmp(&(a.samples as f64 * a.step * a.step)).unwrap());
    Ok(out)
}
