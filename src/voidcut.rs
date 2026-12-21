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
pub(crate) fn sample_poly_pub(poly: &[V3], n: V3, step: f64) -> Vec<V3> {
    sample_poly(poly, n, step)
}

fn sample_poly(poly: &[V3], n: V3, step: f64) -> Vec<V3> {
    // two orthogonal axes that lie IN the face's plane (an unprojected world axis leaves the plane on a slanted face)
    let axis = if n.z.abs() > 0.9 { v3(1.0, 0.0, 0.0) } else { v3(0.0, 0.0, 1.0) };
    let u = (axis - n * axis.dot(n)).norm();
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
    /// Run the convex hull cut (off in tests that exercise the splitter alone).
    pub hull_cut: bool,
    /// Split brushes whose face is partly seen and partly in the void (the void part becomes its own piece).
    pub split: bool,
    /// At most this many pieces come out of one brush.
    pub max_pieces: usize,
    /// Stop splitting once this many extra pieces exist in the whole map.
    pub max_total_pieces: usize,
    /// Set faces that only ever face the void (no sampled air in front anywhere) to nodraw.
    pub nodraw_void: bool,
    /// Delete displacement brushes that have no playable air within `disp_reach` units.
    pub remove_far_displacements: bool,
    /// A displacement surface can rise this far from its brush, so this much clearance is required (units).
    pub disp_reach: f64,
}

impl Default for VoidCutOptions {
    fn default() -> Self {
        VoidCutOptions { margin: 32.0, voxel: 8.0, min_gain: 4.0, max_planes: 10, hull_cut: true, split: true, max_pieces: 700, max_total_pieces: 8000, nodraw_void: true, remove_far_displacements: true, disp_reach: 160.0 }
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
    /// Extra brushes created by splitting straddling faces, and straddling faces no single plane could separate.
    pub pieces_added: usize,
    pub brushes_split: usize,
    pub unresolved_faces: usize,
    pub faces_nodrawn: usize,
    /// Pieces split off a brush that lie entirely beyond the playable space and were deleted.
    pub pieces_removed: usize,
    /// Terrain displacements with no playable air anywhere near them (they cannot be clipped, only kept or deleted).
    pub displacements_removed: usize,
    /// Terrain tiles cut into quarters where the playable boundary crosses them.
    pub displacements_split: usize,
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
pub(crate) fn clip_plane(solid: &mut Node, n: V3, h: f64, next_id: &mut u64) {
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

pub(crate) fn drop_empty_sides(solid: &mut Node) {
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
fn cut_one(solid: &Node, vis: &Vis, idx: &FrontierIndex, o: &VoidCutOptions, next_id: &mut u64) -> Option<(Node, usize)> {
    let fill = vis.fill;
    if solid.kids("side").any(|s| s.kids("dispinfo").next().is_some()) {
        return None;
    }
    let b = brush_from_node(solid, true, "", 0)?;
    if b.geo.faces < 4 || !b.blocking() || is_sky(&b.materials) {
        return None;
    }
    let s = fill.grid.s;
    let cells = idx.exposed(fill, &b, s);
    // every sampled point of a face that something can see, by exact geometry too (a slit thinner than a voxel)
    let mut seen_pts: Vec<V3> = vec![];
    for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
        if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
            continue;
        }
        for p in sample_poly(poly, pl.n, 12.0) {
            if vis.front(p, pl.n) == Some(Kind::Air) {
                seen_pts.push(p + pl.n * (s * 1.5));
            }
        }
    }
    if cells.is_empty() && seen_pts.is_empty() {
        return None;
    }
    let mut centers: Vec<V3> = cells.iter().map(|&c| fill.grid.center(c)).collect();
    centers.extend(seen_pts);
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
    if !crate::sanitize::is_solid(&nb.planes, &nb.geo) || nb.geo.volume <= 1.0 {
        return None;
    }
    // exact local guarantee: every sampled point of a face that playable air sees must still be on the brush
    for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
        if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
            continue;
        }
        for p in sample_poly(poly, pl.n, 12.0) {
            if vis.front(p, pl.n) == Some(Kind::Air) && !crate::geom::contains(&nb.planes, p, 0.05) {
                return None;
            }
        }
    }
    Some((piece, n_cuts))
}

/// A partial split never makes a piece thinner than this (units).
const MIN_PIECE: f64 = 24.0;
/// Bisecting stops when a piece would be narrower than twice this (units).
const MIN_BISECT: f64 = 16.0;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Air,
    Void,
}

/// What a point on a face looks at, judged by the voxel grid AND by exact geometry. The grid alone is wrong for
/// features thinner than a voxel: two brushes with a 12-unit slit between them rasterise into solid cells across the
/// slit, so a face seen only through it looks buried. A solid-looking cell whose exact points are free space next to
/// air therefore still counts as air.
pub(crate) struct Vis<'a> {
    pub fill: &'a Fill,
    brushes: Vec<Brush>,
    alive: Vec<bool>,
    index: crate::clean::Index,
}

impl<'a> Vis<'a> {
    pub(crate) fn new(vmf: &Vmf, fill: &'a Fill) -> Self {
        let brushes = vmf.brushes();
        let alive = vec![true; brushes.len()];
        let index = crate::clean::Index::new(&brushes, &alive, |b| b.blocking() && !b.disp && !b.see_through());
        Vis { fill, brushes, alive, index }
    }

    pub(crate) fn front(&self, p: V3, n: V3) -> Option<Kind> {
        let g = &self.fill.grid;
        let c = g.cell_of(p + n * (g.s * 1.5));
        if self.fill.air.get(c) {
            return Some(Kind::Air);
        }
        if self.fill.solid.get(c) {
            let free = |q: V3| !self.index.covered(&self.brushes, &self.alive, q, usize::MAX);
            if free(p + n * 2.0) && free(p + n * (g.s * 1.5)) && self.fill.air.any_in_box((c.0 - 3, c.1 - 3, c.2 - 3), (c.0 + 3, c.1 + 3, c.2 + 3)) {
                return Some(Kind::Air);
            }
            return None;
        }
        Some(Kind::Void)
    }
}

/// Air or void (None: solid or anything else) for one point, by what the cell holds.
pub(crate) fn classify_points(p: V3, fill: &Fill) -> Option<Kind> {
    let c = fill.grid.cell_of(p);
    if fill.air.get(c) {
        Some(Kind::Air)
    } else if !fill.solid.get(c) {
        Some(Kind::Void)
    } else {
        None
    }
}

/// Classify the sample points of one face by what is in front of them. Solid fronts are neutral and left out.
pub(crate) fn classify(b: &Brush, si: usize, vis: &Vis, step: f64) -> Vec<(V3, Kind)> {
    let (pl, poly) = (&b.planes[si], &b.geo.polys[si]);
    let mut out = vec![];
    for p in sample_poly(poly, pl.n, step) {
        if let Some(k) = vis.front(p, pl.n) {
            out.push((p, k));
        }
    }
    out
}

/// A cut plane through a face, perpendicular to it: `m . x = h`, with the void side at `m . x > h`.
struct SplitPlane {
    m: V3,
    h: f64,
    errors: usize,
}

/// The best plane perpendicular to the face that parts its seen samples from its void samples.
fn best_plane(b: &Brush, si: usize, pts: &[(V3, Kind)], step: f64) -> Option<SplitPlane> {
    let n = b.planes[si].n.norm();
    let poly = &b.geo.polys[si];
    let mut dirs: Vec<V3> = vec![];
    let mut push = |d: V3| {
        let t = (d - n * d.dot(n)).norm();
        if t.len() > 0.5 && dirs.iter().all(|e| e.dot(t).abs() < 0.9995) {
            dirs.push(t);
        }
    };
    for k in 0..poly.len() {
        push(poly[(k + 1) % poly.len()] - poly[k]);
    }
    push(v3(1.0, 0.0, 0.0));
    push(v3(0.0, 1.0, 0.0));
    push(v3(0.0, 0.0, 1.0));
    let (na, nv) = (pts.iter().filter(|p| p.1 == Kind::Air).count(), pts.iter().filter(|p| p.1 == Kind::Void).count());
    let tol = ((na + nv) as f64 * 0.01).ceil() as usize;
    let mut best: Option<SplitPlane> = None;
    let mut partial: Option<(usize, SplitPlane)> = None;
    for t in dirs.clone() {
        // fallback: the plane that leaves the fewest samples on the "wrong" side, found with prefix counts
        let m = n.cross(t).norm();
        let mut all: Vec<(f64, bool)> = pts.iter().map(|p| (m.dot(p.0), p.1 == Kind::Air)).collect();
        all.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap());
        let (mut al, mut vl) = (0usize, 0usize);
        for i in 0..all.len().saturating_sub(1) {
            if all[i].1 {
                al += 1;
            } else {
                vl += 1;
            }
            if all[i + 1].0 - all[i].0 < 1e-6 {
                continue;
            }
            let cost = al.min(vl) + (na - al).min(nv - vl);
            let h = 0.5 * (all[i].0 + all[i + 1].0);
            let thick = h - all[0].0 >= MIN_PIECE && all[all.len() - 1].0 - h >= MIN_PIECE;
            if thick && partial.as_ref().map_or(true, |p| cost < p.0) && al + vl > 0 && al + vl < all.len() {
                partial = Some((cost, SplitPlane { m, h, errors: cost }));
            }
        }
    }
    for t in dirs {
        let m0 = n.cross(t).norm();
        for sign in [1.0, -1.0] {
            let m = m0 * sign;
            // seen samples on the low side, void samples on the high side
            let mut a: Vec<f64> = pts.iter().filter(|p| p.1 == Kind::Air).map(|p| m.dot(p.0)).collect();
            let mut v: Vec<f64> = pts.iter().filter(|p| p.1 == Kind::Void).map(|p| m.dot(p.0)).collect();
            a.sort_by(|x, y| x.partial_cmp(y).unwrap());
            v.sort_by(|x, y| x.partial_cmp(y).unwrap());
            // drop up to `tol` outliers on each side of the gap: seen samples past the void, void samples before the seen
            for drop in 0..=tol {
                let amax = a[a.len() - 1 - drop.min(a.len() - 1)];
                let vmin = v[drop.min(v.len() - 1)];
                if amax < vmin {
                    // keep every seen sample (plus half a step and a cell) on the seen side
                    let h = (amax + 0.5 * step + 8.0).min(0.5 * (amax + vmin)).max(amax + 1.0);
                    let errors = drop * 2;
                    if best.as_ref().map_or(true, |bp| errors < bp.errors) {
                        best = Some(SplitPlane { m, h, errors });
                    }
                    break;
                }
            }
        }
    }
    if best.is_none() {
        // no clean separation: take the partial one if it clearly makes the face purer
        if let Some((cost, sp)) = partial {
            // any real improvement is enough: the recursion peels the face like a k-d tree until the pieces are pure
            if (cost as f64) <= 0.97 * na.min(nv) as f64 {
                return Some(sp);
            }
        }
    }
    best
}

/// No cell of playable air within 64 units of the brush.
fn beyond_playable(solid: &Node, fill: &Fill, idx: &FrontierIndex) -> bool {
    match brush_from_node(solid, true, "", 0) {
        Some(b) => idx.exposed(fill, &b, 64.0).is_empty(),
        None => false,
    }
}

/// No cut separates or even improves this face: halve it across its longest direction so the recursion can keep
/// narrowing in on the boundary. Only while both halves stay at least 2 * MIN_BISECT wide.
fn bisect_plane(b: &Brush, si: usize) -> Option<SplitPlane> {
    let n = b.planes[si].n.norm();
    let poly = &b.geo.polys[si];
    let mut best: Option<(f64, SplitPlane)> = None;
    for k in 0..poly.len() {
        let t = {
            let d = poly[(k + 1) % poly.len()] - poly[k];
            (d - n * d.dot(n)).norm()
        };
        if t.len() < 0.5 {
            continue;
        }
        let m = n.cross(t).norm();
        let proj: Vec<f64> = poly.iter().map(|p| m.dot(*p)).collect();
        let (lo, hi) = (proj.iter().cloned().fold(f64::MAX, f64::min), proj.iter().cloned().fold(f64::MIN, f64::max));
        let ext = hi - lo;
        if ext >= 2.0 * MIN_BISECT && best.as_ref().map_or(true, |b| ext > b.0) {
            best = Some((ext, SplitPlane { m, h: 0.5 * (lo + hi), errors: 0 }));
        }
    }
    best.map(|b| b.1)
}

pub(crate) fn is_displacement(solid: &Node) -> bool {
    solid.kids("side").any(|s| s.kids("dispinfo").next().is_some())
}

/// No cell of playable air within `reach` units of the brush (its displaced surface stays inside `reach`).
pub(crate) fn far_from_playable(solid: &Node, fill: &Fill, idx: &FrontierIndex, reach: f64) -> bool {
    brush_from_node(solid, true, "", 0).map_or(false, |b| idx.exposed(fill, &b, reach).is_empty())
}

fn split_solid(solid: &Node, sp: &SplitPlane, next_id: &mut u64) -> (Node, Node) {
    let mut seen = solid.clone();
    let mut void = solid.clone();
    clip_plane(&mut seen, sp.m, sp.h, next_id);
    clip_plane(&mut void, v3(-sp.m.x, -sp.m.y, -sp.m.z), -sp.h, next_id);
    drop_empty_sides(&mut seen);
    drop_empty_sides(&mut void);
    crate::shrink::renumber(&mut void, next_id);
    (seen, void)
}

/// Split a solid wherever one of its faces is partly seen and partly in the void, recursively, so that afterwards
/// the void part of every such face belongs to a piece of its own (which the face cull then sets to nodraw).
/// Splitting never changes the geometry: the pieces together are exactly the brush.
fn split_rec(solid: Node, vis: &Vis, o: &VoidCutOptions, next_id: &mut u64, budget: &mut usize, unresolved: &mut usize) -> Vec<Node> {
    if *budget == 0 {
        return vec![solid];
    }
    let b = match brush_from_node(&solid, true, "", 0) {
        Some(b) if b.geo.faces >= 4 && b.blocking() && !b.disp && !is_sky(&b.materials) => b,
        _ => return vec![solid],
    };
    // the most mixed face
    let mut pick: Option<(usize, Vec<(V3, Kind)>, f64, usize)> = None;
    for si in 0..b.planes.len() {
        let poly = &b.geo.polys[si];
        if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
            continue;
        }
        let area = crate::geom::area(poly);
        let step = (area / 4000.0).sqrt().max(vis.fill.grid.s);
        let pts = classify(&b, si, vis, step);
        let (na, nv) = (pts.iter().filter(|p| p.1 == Kind::Air).count(), pts.iter().filter(|p| p.1 == Kind::Void).count());
        let void_area = nv as f64 * step * step;
        if na < 2 || nv < 2 || void_area < 256.0 {
            continue;
        }
        let score = na.min(nv);
        if pick.as_ref().map_or(true, |p| score > p.3) {
            pick = Some((si, pts, step, score));
        }
    }
    let Some((si, pts, step, _)) = pick else { return vec![solid] };
    let sp = match best_plane(&b, si, &pts, step).or_else(|| bisect_plane(&b, si)) {
        Some(sp) => sp,
        None => {
            *unresolved += 1;
            return vec![solid];
        }
    };
    let (seen, void) = split_solid(&solid, &sp, next_id);
    let ok = |n: &Node| brush_from_node(n, true, "", 0).map_or(false, |g| crate::sanitize::is_solid(&g.planes, &g.geo) && g.geo.volume > 1.0);
    if !ok(&seen) || !ok(&void) {
        *unresolved += 1;
        return vec![solid];
    }
    *budget -= 1;
    let mut out = split_rec(seen, vis, o, next_id, budget, unresolved);
    out.extend(split_rec(void, vis, o, next_id, budget, unresolved));
    out
}

/// Set the material of every face that never has playable air in front of it (only void, or solid) to nodraw.
/// Sampling is at most 16 units apart, so a sliver of air in front of a big face cannot slip through unseen.
fn nodraw_void_faces(root: &mut Node, vis: &Vis) -> usize {
    let mut n = 0;
    for c in root.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("solid")) {
        if c.kids("side").any(|s| s.kids("dispinfo").next().is_some()) {
            continue;
        }
        let Some(b) = brush_from_node(c, true, "", 0) else { continue };
        if !b.blocking() || is_sky(&b.materials) {
            continue;
        }
        let mut hide = vec![];
        for si in 0..b.planes.len() {
            let poly = &b.geo.polys[si];
            if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
                continue;
            }
            let area = crate::geom::area(poly);
            let step = (area / 20000.0).sqrt().clamp(vis.fill.grid.s.min(8.0), 16.0);
            let pts = classify(&b, si, vis, step);
            if pts.iter().any(|p| p.1 == Kind::Air) || !pts.iter().any(|p| p.1 == Kind::Void) {
                continue;
            }
            hide.push(si);
        }
        // sides appear in the node in the same order as the brush's planes (empty faces keep their slot)
        let mut idx = 0;
        for sd in c.children.iter_mut().filter(|x| x.name.eq_ignore_ascii_case("side")) {
            if hide.contains(&idx) {
                sd.set("material", NODRAW.into());
                n += 1;
            }
            idx += 1;
        }
    }
    n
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
    let vis = Vis::new(vmf, &fill);
    let mut next_id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    let mut work = Vmf { roots: vmf.roots.clone() };
    let mut rep = VoidCutReport { void_area_before: void_before, seen_samples_before: seen_before, ..Default::default() };
    for root in work.roots.iter_mut() {
        let is_world = root.name.eq_ignore_ascii_case("world");
        let is_detail = root.name.eq_ignore_ascii_case("entity") && root.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("func_detail"));
        if !is_world && !is_detail {
            continue;
        }
        let mut added: Vec<Node> = vec![];
        if o.remove_far_displacements {
            // terrain tiles: cut exactly into quarters where the playable boundary crosses them, drop what is in the void
            let kids = std::mem::take(&mut root.children);
            let mut out = Vec::with_capacity(kids.len());
            for c in kids {
                if c.name.eq_ignore_ascii_case("solid") && is_displacement(&c) {
                    out.extend(crate::dispcut::process(c, &fill, &idx, o.disp_reach, &mut next_id, &mut rep.displacements_split, &mut rep.displacements_removed));
                } else {
                    out.push(c);
                }
            }
            root.children = out;
        }
        for c in root.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("solid")) {
            if o.hull_cut {
                if let Some((piece, n)) = cut_one(c, &vis, &idx, o, &mut next_id) {
                    rep.brushes_cut.push((c.get("id").unwrap_or("").to_string(), n));
                    rep.planes += n;
                    *c = piece;
                }
            }
            if o.split {
                let mut budget = if rep.pieces_added >= o.max_total_pieces { 0 } else { o.max_pieces.saturating_sub(1) };
                let mut pieces = split_rec(c.clone(), &vis, o, &mut next_id, &mut budget, &mut rep.unresolved_faces);
                if pieces.len() > 1 {
                    rep.brushes_split += 1;
                    // a piece with no playable air within 64 units cannot be seen, stood on or needed to seal: delete it
                    // (never all of them, and only pieces of a split: whole brushes are the earlier passes' business)
                    let gone: Vec<bool> = pieces.iter().map(|p| beyond_playable(p, &fill, &idx)).collect();
                    if gone.iter().any(|g| !*g) {
                        let before = pieces.len();
                        let mut it = gone.iter();
                        pieces.retain(|_| !*it.next().unwrap());
                        rep.pieces_removed += before - pieces.len();
                    }
                    rep.pieces_added += pieces.len().saturating_sub(1);
                    if !pieces.is_empty() {
                        *c = pieces.remove(0);
                        added.extend(pieces);
                    }
                }
            }
        }
        root.children.extend(added);
        if o.nodraw_void {
            rep.faces_nodrawn += nodraw_void_faces(root, &vis);
        }
    }
    if rep.brushes_cut.is_empty() && rep.pieces_added == 0 && rep.faces_nodrawn == 0 && rep.pieces_removed == 0 && rep.displacements_removed == 0 && rep.displacements_split == 0 {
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

    #[test]
    fn samples_of_a_slanted_face_lie_on_its_plane() {
        // a 17-degree ramp, 400 x 300
        let n = v3(-0.2845, 0.0, 0.9587).norm();
        let (a, b) = (v3(0.0, 0.0, 0.0), v3(400.0, 0.0, 400.0 * 0.2967));
        let (c, d) = (v3(400.0, 300.0, 400.0 * 0.2967), v3(0.0, 300.0, 0.0));
        let poly = [a, b, c, d];
        let n = (b - a).cross(d - a).norm();
        let n = if n.z < 0.0 { v3(-n.x, -n.y, -n.z) } else { n };
        let pts = sample_poly(&poly, n, 12.0);
        assert!(pts.len() > 500);
        for p in pts {
            assert!(n.dot(p - a).abs() < 1e-6, "sample {p:?} is off the plane by {}", n.dot(p - a));
        }
    }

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

    fn box_extent(b: &Brush) -> (V3, V3) {
        (b.geo.min, b.geo.max)
    }

    #[test]
    fn ledge_running_out_through_the_wall_is_split_where_the_seen_part_ends_and_the_rest_goes_nodraw() {
        // a ledge in the room that continues 1500 units through the wall into the void: one brush, one top face,
        // seen in the room and in front of nothing outside
        let beam = boxed(30, [100., 400., 100.], [200., 1900., 140.], "dev/beam");
        let original = 100.0 * 1500.0 * 40.0;
        let mut v = map(&beam);
        let opts = VoidCutOptions { hull_cut: false, ..VoidCutOptions::default() };
        let rep = run(&mut v, &opts).unwrap();
        assert!(rep.pieces_added >= 1 && rep.brushes_split == 1, "{rep:?}");
        let room = ["10", "11", "12", "13", "14", "15"];
        let pieces: Vec<Brush> = v.brushes().into_iter().filter(|b| !room.contains(&b.id.as_str())).collect();
        // splitting is exact: the pieces add up to the original brush
        let vol: f64 = pieces.iter().map(|b| b.geo.volume).sum();
        assert!((vol - original).abs() < original * 1e-4, "{vol} vs {original}");
        // the piece out in the void shows nothing; the piece in the room keeps its texture
        let far: Vec<&Brush> = pieces.iter().filter(|b| box_extent(b).0.y > 500.0).collect();
        let near: Vec<&Brush> = pieces.iter().filter(|b| box_extent(b).0.y < 460.0).collect();
        assert!(!far.is_empty() && !near.is_empty());
        for b in &far {
            assert!(b.materials.iter().all(|m| !m.eq_ignore_ascii_case("dev/beam")), "void piece still textured: {:?}", b.materials);
        }
        assert!(near.iter().any(|b| b.materials.iter().any(|m| m == "dev/beam")), "the seen part lost its texture");
        // the room still seals
        assert!(fill_vmf(&v, &v.brushes(), &vec![true; v.brushes().len()], 8.0).is_ok());
    }

    /// `boxed` with a (minimal) dispinfo on the top side, i.e. a terrain tile.
    fn disp_box(id: u32, lo: [f64; 3], hi: [f64; 3]) -> String {
        boxed(id, lo, hi, "dev/terrain").replacen("\"material\" \"dev/terrain\"\n", "\"material\" \"dev/terrain\"\ndispinfo\n{\n\"power\" \"2\"\n}\n", 1)
    }

    #[test]
    fn terrain_tiles_far_from_playable_air_are_deleted_and_those_near_it_stay() {
        // one tile in the void far outside the room, one inside it
        let extra = disp_box(40, [2000., 2000., 0.], [2300., 2300., 16.]) + &disp_box(41, [100., 100., 0.], [200., 200., 16.]);
        let mut v = map(&extra);
        let rep = run(&mut v, &VoidCutOptions::default()).unwrap();
        assert_eq!(rep.displacements_removed, 1, "{rep:?}");
        let ids: Vec<String> = v.brushes().into_iter().map(|b| b.id).collect();
        assert!(!ids.contains(&"40".to_string()) && ids.contains(&"41".to_string()), "{ids:?}");
        assert!(fill_vmf(&v, &v.brushes(), &vec![true; v.brushes().len()], 8.0).is_ok());
    }

    #[test]
    fn a_face_seen_only_through_a_slit_thinner_than_a_voxel_is_kept() {
        // a wall slab between the room's side walls, backed by a block and fronted by two plates with a 12-unit slit:
        // its only exposure to air is its top and the slit. The voxel grid rasterises the slit solid, so only exact
        // geometry knows the -x face is seen there.
        let wall = boxed(50, [60., 0., 0.], [68., 512., 300.], "dev/wall");
        let back = boxed(53, [68., 0., 0.], [200., 512., 300.], "dev/back");
        let c1 = boxed(51, [36., 0., 0.], [60., 250., 300.], "dev/plate");
        let c2 = boxed(52, [36., 262., 0.], [60., 512., 300.], "dev/plate");
        let mut v = map(&(wall + &back + &c1 + &c2));
        run(&mut v, &VoidCutOptions::default()).unwrap();
        // some brush still has its x=60 face over the middle of the slit
        let probe = v3(60.0, 256.0, 150.0);
        let kept = v.brushes().iter().any(|b| {
            b.planes.iter().zip(&b.geo.polys).zip(&b.materials).any(|((pl, poly), m)| {
                m == "dev/wall"
                    && pl.n.dot(v3(-1.0, 0.0, 0.0)) > 0.999
                    && (pl.n.dot(probe) - pl.d).abs() < 0.5
                    && (0..poly.len()).all(|k| (poly[(k + 1) % poly.len()] - poly[k]).cross(probe - poly[k]).dot(pl.n) >= -0.5)
            })
        });
        assert!(kept, "the face seen through the slit was cut away");
    }

    #[test]
    fn nothing_is_split_or_nodrawn_when_every_face_is_seen() {
        let mut v = map(&boxed(31, [100., 100., 0.], [200., 200., 50.], "dev/crate"));
        let rep = run(&mut v, &VoidCutOptions::default()).unwrap();
        // (the room's own outer shell faces face the void and do go to nodraw, so only the crate is checked)
        assert_eq!(rep.pieces_added, 0, "{rep:?}");
        let b = v.brushes().into_iter().find(|b| b.id == "31").unwrap();
        assert!(b.materials.iter().filter(|m| *m == "dev/crate").count() >= 5);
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

/// Diagnostic: what the flood fill says about the cell containing `p`: "air", "solid" or "void".
pub fn probe(vmf: &Vmf, voxel: f64, pts: &[V3]) -> Result<Vec<&'static str>, String> {
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = fill_vmf(vmf, &brushes, &alive, voxel)?;
    Ok(pts.iter().map(|p| {
        let c = fill.grid.cell_of(*p);
        if fill.air.get(c) { "air" } else if fill.solid.get(c) { "solid" } else { "void" }
    }).collect())
}

/// Diagnostic: the brushes (by their real extents) whose box contains `p`, with `pad` slack.
pub fn brushes_at(vmf: &Vmf, p: V3, pad: f64) -> Vec<String> {
    vmf.brushes()
        .into_iter()
        .filter(|b| {
            let (lo, hi) = (b.geo.min, b.geo.max);
            p.x >= lo.x - pad && p.x <= hi.x + pad && p.y >= lo.y - pad && p.y <= hi.y + pad && p.z >= lo.z - pad && p.z <= hi.z + pad
        })
        .map(|b| format!("brush {} {} box ({:.0} {:.0} {:.0})..({:.0} {:.0} {:.0}) {}", b.id, if b.world { "world" } else { "entity" }, b.geo.min.x, b.geo.min.y, b.geo.min.z, b.geo.max.x, b.geo.max.y, b.geo.max.z, b.materials.iter().map(|m| m.rsplit('/').next().unwrap_or(m).to_string()).collect::<Vec<_>>().join(",")))
        .collect()
}
