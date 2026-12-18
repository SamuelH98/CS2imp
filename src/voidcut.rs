//! Faces that poke into the void: diagnostics first, cutter later.

use crate::clean::{fill_vmf, Fill};
use crate::geom::{v3, V3};
use crate::vmf::{Brush, Vmf, NODRAW};

#[derive(Debug, Clone)]
pub struct VoidFace {
    pub brush: String,
    pub side: usize,
    pub material: String,
    pub area: f64,
    pub void_frac: f64,
    pub centroid: V3,
    pub normal: V3,
    pub vmin: V3,
    pub vmax: V3,
    pub amin: V3,
    pub amax: V3,
}

/// Sample points of a convex polygon on a regular grid of pitch `step` in the polygon's plane.
fn sample_poly(poly: &[V3], n: V3, step: f64) -> Vec<V3> {
    let u = if n.z.abs() > 0.9 { v3(1.0, 0.0, 0.0) } else { v3(0.0, 0.0, 1.0).cross(n).norm() };
    let w = n.cross(u).norm();
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for p in poly {
        let (a, b) = (p.dot(u), p.dot(w));
        lo = (lo.0.min(a), lo.1.min(b));
        hi = (hi.0.max(a), hi.1.max(b));
    }
    let base = poly[0];
    let (bu, bw) = (base.dot(u), base.dot(w));
    let mut out = vec![];
    let mut a = lo.0 + step * 0.5;
    while a < hi.0 {
        let mut b = lo.1 + step * 0.5;
        while b < hi.1 {
            let p = base + u * (a - bu) + w * (b - bw);
            // inside test against polygon edges
            let mut inside = true;
            for i in 0..poly.len() {
                let (p0, p1) = (poly[i], poly[(i + 1) % poly.len()]);
                if (p1 - p0).cross(p - p0).dot(n) < -1e-6 {
                    inside = false;
                    break;
                }
            }
            if inside {
                out.push(p);
            }
            b += step;
        }
        a += step;
    }
    out
}

pub(crate) fn void_faces(vmf: &Vmf, fill: &Fill, brushes: &[Brush], step: f64) -> Vec<VoidFace> {
    let s = fill.grid.s;
    let mut out = vec![];
    for b in brushes {
        if b.disp || !b.blocking() {
            continue;
        }
        for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
            if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
                continue;
            }
            let n = pl.n;
            let pts = sample_poly(poly, n, step);
            if pts.is_empty() {
                continue;
            }
            let mut void = 0;
            let (mut vmin, mut vmax, mut amin, mut amax) = (v3(1e9,1e9,1e9), v3(-1e9,-1e9,-1e9), v3(1e9,1e9,1e9), v3(-1e9,-1e9,-1e9));
            for p in &pts {
                let q = *p + n * (s * 1.5);
                let c = fill.grid.cell_of(q);
                if !fill.air.get(c) && !fill.solid.get(c) {
                    void += 1;
                    vmin = vmin.min(*p);
                    vmax = vmax.max(*p);
                } else if fill.air.get(c) {
                    amin = amin.min(*p);
                    amax = amax.max(*p);
                }
            }
            if void == 0 {
                continue;
            }
            let area = crate::geom::area(poly);
            let mut cen = v3(0.0, 0.0, 0.0);
            for p in poly {
                cen = cen + *p;
            }
            out.push(VoidFace {
                brush: b.id.clone(),
                side: si,
                material: b.materials[si].clone(),
                area,
                void_frac: void as f64 / pts.len() as f64,
                centroid: cen / poly.len() as f64,
                normal: n,
                vmin,
                vmax,
                amin,
                amax,
            });
        }
    }
    let _ = (vmf, NODRAW);
    out
}

pub fn report(vmf: &Vmf, voxel: f64) -> Result<Vec<VoidFace>, String> {
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = fill_vmf(vmf, &brushes, &alive, voxel)?;
    Ok(void_faces(vmf, &fill, &brushes, 12.0))
}

// ---------------------------------------------------------------------------------------------------------
// The cutter
// ---------------------------------------------------------------------------------------------------------

use crate::geom::Plane;
use crate::kv::Node;
use crate::shrink::{is_sky, FrontierIndex};
use crate::trim::max_id;
use crate::vmf::brush_from_node;

#[derive(Clone, Debug)]
pub struct VoidCutOptions {
    /// Material kept behind every face that can be seen from playable air (units; at least two voxels).
    pub margin: f64,
    pub voxel: f64,
    /// A cut is only worth making when it removes at least this much from the brush along its normal (units).
    pub min_gain: f64,
    pub max_planes: usize,
}

impl Default for VoidCutOptions {
    fn default() -> Self {
        VoidCutOptions { margin: 32.0, voxel: 8.0, min_gain: 4.0, max_planes: 10 }
    }
}

#[derive(Default, Debug)]
pub struct VoidCutReport {
    pub brushes_cut: Vec<(String, usize)>,
    pub planes: usize,
    pub void_area_before: f64,
    pub void_area_after: f64,
    pub seen_samples_before: usize,
    pub seen_samples_after: usize,
}

/// The cut directions: the 3 axes, the 6 edge diagonals and the 4 body diagonals (both signs of each), then the
/// brush's own slanted side normals, so a rotated roof or wall is followed by a plane at its own angle.
fn directions(b: &Brush) -> Vec<V3> {
    let r2 = 0.5f64.sqrt();
    let r3 = (1.0f64 / 3.0).sqrt();
    let mut base = vec![
        v3(1.0, 0.0, 0.0), v3(0.0, 1.0, 0.0), v3(0.0, 0.0, 1.0),
        v3(r2, r2, 0.0), v3(r2, -r2, 0.0), v3(r2, 0.0, r2), v3(r2, 0.0, -r2), v3(0.0, r2, r2), v3(0.0, r2, -r2),
        v3(r3, r3, r3), v3(r3, r3, -r3), v3(r3, -r3, r3), v3(-r3, r3, r3),
    ];
    for p in &b.planes {
        let n = p.n.norm();
        if base.iter().all(|d| d.dot(n).abs() < 0.9995) {
            base.push(n);
        }
    }
    let mut out = Vec::with_capacity(base.len() * 2);
    for d in base {
        out.push(d);
        out.push(v3(-d.x, -d.y, -d.z));
    }
    out
}

fn fmt(x: f64) -> String {
    let r = (x * 1e4).round() / 1e4;
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

/// Add the half-space `n . x <= h` to a solid as a nodraw side.
fn clip_plane(solid: &mut Node, n: V3, h: f64, next_id: &mut u64) {
    let u = if n.z.abs() < 0.9 { v3(0.0, 0.0, 1.0).cross(n).norm() } else { v3(1.0, 0.0, 0.0).cross(n).norm() };
    let w = n.cross(u).norm();
    let p0 = n * h;
    let mut pts = [p0, p0 + u * 64.0, p0 + w * 64.0];
    match Plane::from_points(pts[0], pts[1], pts[2]) {
        Some(pl) if pl.n.dot(n) > 0.0 => {}
        _ => pts.swap(1, 2),
    }
    let pt = |q: V3| format!("({} {} {})", fmt(q.x), fmt(q.y), fmt(q.z));
    let mut side = Node::new("side");
    side.set("id", next_id.to_string());
    *next_id += 1;
    side.set("plane", format!("{} {} {}", pt(pts[0]), pt(pts[1]), pt(pts[2])));
    side.set("material", NODRAW.into());
    side.set("uaxis", "[1 0 0 0] 0.25".into());
    side.set("vaxis", "[0 -1 0 0] 0.25".into());
    side.set("rotation", "0".into());
    side.set("lightmapscale", "16".into());
    side.set("smoothing_groups", "0".into());
    solid.children.push(side);
}

fn drop_empty_sides(solid: &mut Node) {
    if let Some(b) = brush_from_node(solid, true, "", 0) {
        let mut idx = 0;
        solid.children.retain(|c| {
            if !c.name.eq_ignore_ascii_case("side") {
                return true;
            }
            let keep = b.geo.polys.get(idx).map_or(true, |p| !p.is_empty());
            idx += 1;
            keep
        });
    }
}

/// Cut one solid down to the hull (in 26+ directions) of the air that sees it, plus the margin. `None` = unchanged.
fn cut_one(solid: &Node, fill: &Fill, idx: &FrontierIndex, o: &VoidCutOptions, next_id: &mut u64) -> Option<(Node, usize)> {
    if solid.kids("side").any(|s| s.kids("dispinfo").next().is_some()) {
        return None;
    }
    let b = brush_from_node(solid, true, "", 0)?;
    if b.geo.faces < 4 || !b.blocking() || is_sky(&b.materials) {
        return None;
    }
    let s = fill.grid.s;
    let cells = idx.exposed(fill, &b, s);
    if cells.is_empty() {
        return None;
    }
    let centers: Vec<V3> = cells.iter().map(|&c| fill.grid.center(c)).collect();
    let margin = o.margin.max(2.0 * s);
    let mut cand: Vec<(f64, V3, f64)> = vec![];
    for d in directions(&b) {
        let reach = centers.iter().map(|c| c.dot(d)).fold(f64::MIN, f64::max);
        // a cell is a box: its far corner along d is half the box's extent in that direction further than its centre
        let h = reach + margin + 0.5 * s * (d.x.abs() + d.y.abs() + d.z.abs());
        let bmax = b.geo.verts.iter().map(|v| v.dot(d)).fold(f64::MIN, f64::max);
        let gain = bmax - h;
        if gain > o.min_gain {
            cand.push((gain, d, h));
        }
    }
    if cand.is_empty() {
        return None;
    }
    cand.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let mut piece = solid.clone();
    let mut n_cuts = 0;
    for (_, d, h) in cand.into_iter().take(o.max_planes) {
        // an earlier cut may already have taken this one's job
        let cur = brush_from_node(&piece, true, "", 0)?;
        let bmax = cur.geo.verts.iter().map(|v| v.dot(d)).fold(f64::MIN, f64::max);
        if bmax - h <= o.min_gain {
            continue;
        }
        clip_plane(&mut piece, d, h, next_id);
        n_cuts += 1;
    }
    if n_cuts == 0 {
        return None;
    }
    drop_empty_sides(&mut piece);
    let nb = brush_from_node(&piece, true, "", 0)?;
    if nb.geo.faces < 4 || nb.geo.volume <= 1.0 {
        return None;
    }
    // exact local guarantee: every sampled point of a face that playable air sees must still be on the brush
    for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
        if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
            continue;
        }
        for p in sample_poly(poly, pl.n, 12.0) {
            if fill.air.get(fill.grid.cell_of(p + pl.n * (s * 1.5))) && !crate::geom::contains(&nb.planes, p, 0.05) {
                return None;
            }
        }
    }
    Some((piece, n_cuts))
}

fn void_area(vmf: &Vmf, voxel: f64) -> Result<(f64, usize), String> {
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = fill_vmf(vmf, &brushes, &alive, voxel)?;
    let step = 12.0;
    let faces = void_faces(vmf, &fill, &brushes, step);
    let a: f64 = faces.iter().map(|f| f.area * f.void_frac).sum();
    // samples with air in front, as a "nothing visible was lost" check
    let mut seen = 0usize;
    let s = fill.grid.s;
    for b in &brushes {
        if b.disp || !b.blocking() {
            continue;
        }
        for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
            if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
                continue;
            }
            for p in sample_poly(poly, pl.n, step) {
                if fill.air.get(fill.grid.cell_of(p + pl.n * (s * 1.5))) {
                    seen += 1;
                }
            }
        }
    }
    Ok((a, seen))
}

/// Cut every brush down to what the playable air can see. Works on a copy and only commits when the map still
/// seals and no sampled air-facing surface was lost.
pub fn run(vmf: &mut Vmf, o: &VoidCutOptions) -> Result<VoidCutReport, String> {
    if vmf.spawns().is_empty() {
        return Err("voidcut needs info_player_* spawns to find the playable space".into());
    }
    let (void_before, seen_before) = void_area(vmf, o.voxel)?;
    let fill = {
        let brushes = vmf.brushes();
        let alive = vec![true; brushes.len()];
        fill_vmf(vmf, &brushes, &alive, o.voxel)?
    };
    let idx = FrontierIndex::new(&fill);
    let mut next_id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    let mut work = Vmf { roots: vmf.roots.clone() };
    let mut rep = VoidCutReport { void_area_before: void_before, seen_samples_before: seen_before, ..Default::default() };
    for root in work.roots.iter_mut() {
        let is_world = root.name.eq_ignore_ascii_case("world");
        let is_detail = root.name.eq_ignore_ascii_case("entity") && root.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("func_detail"));
        if !is_world && !is_detail {
            continue;
        }
        for c in root.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("solid")) {
            if let Some((piece, n)) = cut_one(c, &fill, &idx, o, &mut next_id) {
                rep.brushes_cut.push((c.get("id").unwrap_or("").to_string(), n));
                rep.planes += n;
                *c = piece;
            }
        }
    }
    if rep.brushes_cut.is_empty() {
        rep.void_area_after = void_before;
        rep.seen_samples_after = seen_before;
        return Ok(rep);
    }
    let (void_after, seen_after) = void_area(&work, o.voxel).map_err(|e| format!("after the cut the map no longer seals ({e}); nothing was changed"))?;
    // (the exact "no visible surface lost" guarantee is checked per brush in `cut_one`; the recount here moves a few
    // samples around because cutting shifts the voxel grid, so it is only a sanity bound)
    if (seen_after as f64) < seen_before as f64 * 0.98 {
        return Err(format!("the cut would have removed visible surface ({seen_before} -> {seen_after} samples); nothing was changed"));
    }
    rep.void_area_after = void_after;
    rep.seen_samples_after = seen_after;
    vmf.roots = work.roots;
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box brush as VMF text from min/max corners.
    fn boxed(id: u32, lo: [f64; 3], hi: [f64; 3], mat: &str) -> String {
        let f = |q: [f64; 3]| format!("({} {} {})", q[0], q[1], q[2]);
        let faces: [[[f64; 3]; 3]; 6] = [
            [[lo[0], hi[1], hi[2]], [hi[0], hi[1], hi[2]], [hi[0], lo[1], hi[2]]],
            [[lo[0], lo[1], lo[2]], [hi[0], lo[1], lo[2]], [hi[0], hi[1], lo[2]]],
            [[lo[0], hi[1], hi[2]], [lo[0], lo[1], hi[2]], [lo[0], lo[1], lo[2]]],
            [[hi[0], hi[1], lo[2]], [hi[0], lo[1], lo[2]], [hi[0], lo[1], hi[2]]],
            [[hi[0], lo[1], lo[2]], [lo[0], lo[1], lo[2]], [lo[0], lo[1], hi[2]]],
            [[hi[0], hi[1], hi[2]], [lo[0], hi[1], hi[2]], [lo[0], hi[1], lo[2]]],
        ];
        let mut s = format!("solid\n{{\n\"id\" \"{id}\"\n");
        for (k, t) in faces.iter().enumerate() {
            s += &format!("side\n{{\n\"id\" \"{}\"\n\"plane\" \"{} {} {}\"\n\"material\" \"{mat}\"\n\"uaxis\" \"[1 0 0 0] 0.25\"\n\"vaxis\" \"[0 -1 0 0] 0.25\"\n}}\n", id * 10 + k as u32, f(t[0]), f(t[1]), f(t[2]));
        }
        s + "}\n"
    }

    /// A slab running at 45 degrees in the xy plane from `start`, `len` long, `w` wide, `h` tall, as VMF text.
    fn diagonal_slab(id: u32, start: [f64; 3], len: f64, w: f64, h: f64, mat: &str) -> String {
        let r = 0.5f64.sqrt();
        let (d, side) = ((r, r), (-r, r));
        let corner = |a: f64, b: f64, z: f64| format!("({} {} {})", start[0] + d.0 * a + side.0 * b, start[1] + d.1 * a + side.1 * b, z);
        let (z0, z1) = (start[2], start[2] + h);
        let quads: [[String; 3]; 6] = [
            [corner(0.0, w, z1), corner(len, w, z1), corner(len, 0.0, z1)],
            [corner(0.0, 0.0, z0), corner(len, 0.0, z0), corner(len, w, z0)],
            [corner(0.0, w, z1), corner(0.0, 0.0, z1), corner(0.0, 0.0, z0)],
            [corner(len, w, z0), corner(len, 0.0, z0), corner(len, 0.0, z1)],
            [corner(len, 0.0, z0), corner(0.0, 0.0, z0), corner(0.0, 0.0, z1)],
            [corner(len, w, z1), corner(0.0, w, z1), corner(0.0, w, z0)],
        ];
        let mut s = format!("solid\n{{\n\"id\" \"{id}\"\n");
        for (k, q) in quads.iter().enumerate() {
            s += &format!("side\n{{\n\"id\" \"{}\"\n\"plane\" \"{} {} {}\"\n\"material\" \"{mat}\"\n\"uaxis\" \"[1 0 0 0] 0.25\"\n\"vaxis\" \"[0 -1 0 0] 0.25\"\n}}\n", id * 10 + k as u32, q[0], q[1], q[2]);
        }
        s + "}\n"
    }

    /// Sealed 512^3 room (32-thick walls) plus `extra`, one spawn inside.
    fn map(extra: &str) -> Vmf {
        let mut t = String::from("world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n");
        t += &boxed(10, [-32., -32., -32.], [544., 544., 0.], "dev/floor");
        t += &boxed(11, [-32., -32., 512.], [544., 544., 544.], "dev/ceil");
        t += &boxed(12, [-32., -32., 0.], [0., 544., 512.], "dev/w");
        t += &boxed(13, [512., -32., 0.], [544., 544., 512.], "dev/w");
        t += &boxed(14, [0., -32., 0.], [512., 0., 512.], "dev/w");
        t += &boxed(15, [0., 512., 0.], [512., 544., 512.], "dev/w");
        t += extra;
        t += "}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"256 256 32\"\n}\n";
        Vmf::parse(&t).unwrap()
    }

    fn volume_of(v: &Vmf, id: &str) -> f64 {
        v.brushes().into_iter().find(|b| b.id == id).map(|b| b.geo.volume).unwrap_or(0.0)
    }

    #[test]
    fn diagonal_overshoot_is_cut_at_its_own_angle_and_beats_the_axis_aligned_shrink() {
        // a beam inside the room that runs diagonally out through the wall and 3000 units into the void
        let extra = diagonal_slab(20, [40.0, 40.0, 64.0], 3200.0, 64.0, 64.0, "dev/beam");
        let mut shrink_only = map(&extra);
        crate::shrink::run(&mut shrink_only, &crate::shrink::ShrinkOptions::default()).unwrap();
        let mut v = map(&extra);
        let rep = run(&mut v, &VoidCutOptions::default()).unwrap();
        assert!(rep.brushes_cut.iter().any(|(id, _)| id == "20"), "{rep:?}");
        // the axis-aligned box leaves a slanted end on a diagonal beam; the oblique cut squares it off
        assert!(volume_of(&v, "20") < volume_of(&shrink_only, "20") - 1000.0, "{} vs {}", volume_of(&v, "20"), volume_of(&shrink_only, "20"));
        // one of the new cut planes is oblique (not axis-aligned)
        let b = v.brushes().into_iter().find(|b| b.id == "20").unwrap();
        assert!(b.planes.iter().any(|p| p.n.x.abs() > 0.3 && p.n.y.abs() > 0.3), "no oblique plane");
        // the room is still sealed and untouched
        assert!(fill_vmf(&v, &v.brushes(), &vec![true; v.brushes().len()], 8.0).is_ok());
        // the room shell keeps every visible face: only hidden outer corners may be shaved
        for id in ["10", "11", "12", "13", "14", "15"] {
            assert!(volume_of(&v, id) > volume_of(&map(""), id) * 0.5, "room brush {id} lost too much");
        }
        assert!(rep.seen_samples_after as f64 >= rep.seen_samples_before as f64 * 0.98);
    }

    #[test]
    fn brush_fully_seen_by_the_room_is_not_cut() {
        let mut v = map(&boxed(21, [100., 100., 0.], [200., 200., 50.], "dev/crate"));
        let rep = run(&mut v, &VoidCutOptions::default()).unwrap();
        assert!(!rep.brushes_cut.iter().any(|(id, _)| id == "21"), "{rep:?}");
    }

    #[test]
    fn leaking_map_is_refused_and_nothing_changes() {
        let mut t = String::from("world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n");
        t += &boxed(10, [-32., -32., -32.], [544., 544., 0.], "dev/floor");
        t += "}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"256 256 32\"\n}\n";
        let mut v = Vmf::parse(&t).unwrap();
        let before = v.to_text();
        assert!(run(&mut v, &VoidCutOptions::default()).is_err());
        assert_eq!(v.to_text(), before);
    }
}
