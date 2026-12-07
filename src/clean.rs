//! VMF cleanup passes: tumors, void geometry, buried nodraw.

use crate::geom::{contains, v3, V3};
use crate::vmf::{Brush, Vmf};
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Options {
    pub tumors: bool,
    pub void: bool,
    pub buried: bool,
    /// Retexture sides that never touch playable air to nodraw (opt-in; use a small --voxel like 4).
    pub cull_faces: bool,
    /// Brushes smaller than this (units^3) are tumors.
    pub min_volume: f64,
    /// Brushes thinner than this (volume / largest face) are slivers.
    pub min_thickness: f64,
    /// Keep brushes within this distance of playable air (preserves wall thickness for wallbangs).
    pub void_depth: f64,
    /// Voxel size for the flood fill (auto-enlarged for huge maps).
    pub voxel: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tumors: true,
            void: true,
            buried: true,
            cull_faces: false,
            min_volume: 1.0,
            min_thickness: 0.1,
            void_depth: 128.0,
            voxel: 8.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    Degenerate,
    Tumor,
    Void,
    Buried,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Reason::Degenerate => "degenerate",
            Reason::Tumor => "tumor/sliver",
            Reason::Void => "void",
            Reason::Buried => "buried-nodraw",
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub removed: Vec<(String, Reason)>,
    pub notes: Vec<String>,
    /// (brush id, side index) pairs to retexture to nodraw.
    pub culled: Vec<(String, usize)>,
}

impl Report {
    pub fn count(&self, r: Reason) -> usize {
        self.removed.iter().filter(|(_, x)| *x == r).count()
    }
}

// ---------- pass 1: tumors / degenerate ----------

fn tumor_pass(brushes: &[Brush], alive: &mut [bool], opts: &Options, rep: &mut Report) {
    for (i, b) in brushes.iter().enumerate() {
        if !alive[i] || !b.world || b.disp {
            continue;
        }
        let g = &b.geo;
        let reason = if g.faces < 4 || g.volume <= 1e-6 {
            Some(Reason::Degenerate)
        } else if g.volume < opts.min_volume
            || (g.max_face_area > 0.0 && g.volume / g.max_face_area < opts.min_thickness)
        {
            Some(Reason::Tumor)
        } else {
            None
        };
        if let Some(r) = reason {
            alive[i] = false;
            rep.removed.push((b.id.clone(), r));
        }
    }
}

// ---------- pass 2: void ----------
//
// Sparse chunked voxel sets: memory scales with occupied space, not with the map's bounding box,
// so a stray brush 20k units away doesn't force a coarse grid.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct Fx(u64);
impl Hasher for Fx {
    fn finish(&self) -> u64 { self.0 }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_i32(&mut self, v: i32) { self.write_u64(v as u32 as u64); }
}

pub(crate) type C3 = (i32, i32, i32);

#[derive(Default)]
pub(crate) struct Cells {
    m: HashMap<C3, Box<[u64; 512]>, BuildHasherDefault<Fx>>,
    count: u64,
}

impl Cells {
    fn loc(c: C3) -> (C3, usize, u64) {
        let local = ((c.0 & 31) | ((c.1 & 31) << 5) | ((c.2 & 31) << 10)) as usize;
        ((c.0 >> 5, c.1 >> 5, c.2 >> 5), local >> 6, 1u64 << (local & 63))
    }
    /// Visit every set cell.
    pub(crate) fn for_each(&self, mut f: impl FnMut(C3)) {
        for (k, ch) in &self.m {
            for (wi, word) in ch.iter().enumerate() {
                let mut w = *word;
                while w != 0 {
                    let bit = w.trailing_zeros() as usize;
                    w &= w - 1;
                    let local = wi * 64 + bit;
                    f((
                        (k.0 << 5) | (local & 31) as i32,
                        (k.1 << 5) | ((local >> 5) & 31) as i32,
                        (k.2 << 5) | ((local >> 10) & 31) as i32,
                    ));
                }
            }
        }
    }
    pub(crate) fn get(&self, c: C3) -> bool {
        let (k, w, m) = Self::loc(c);
        self.m.get(&k).map_or(false, |ch| ch[w] & m != 0)
    }
    /// Returns true if the cell was newly set.
    fn set(&mut self, c: C3) -> bool {
        let (k, w, m) = Self::loc(c);
        let ch = self.m.entry(k).or_insert_with(|| Box::new([0u64; 512]));
        if ch[w] & m != 0 {
            false
        } else {
            ch[w] |= m;
            self.count += 1;
            true
        }
    }
}

const DIRS: [C3; 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
const AIR_CAP: u64 = 900_000_000;

pub(crate) struct Grid {
    pub(crate) o: V3,
    pub(crate) s: f64,
    pub(crate) n: C3,
}

impl Grid {
    pub(crate) fn center(&self, c: C3) -> V3 {
        v3(
            self.o.x + (c.0 as f64 + 0.5) * self.s,
            self.o.y + (c.1 as f64 + 0.5) * self.s,
            self.o.z + (c.2 as f64 + 0.5) * self.s,
        )
    }
    pub(crate) fn cell_of(&self, p: V3) -> C3 {
        let f = |v: f64, o: f64, n: i32| (((v - o) / self.s).floor() as i64).clamp(0, n as i64 - 1) as i32;
        (f(p.x, self.o.x, self.n.0), f(p.y, self.o.y, self.n.1), f(p.z, self.o.z, self.n.2))
    }
    fn interior(&self, c: C3) -> bool {
        c.0 > 0 && c.1 > 0 && c.2 > 0 && c.0 + 1 < self.n.0 && c.1 + 1 < self.n.1 && c.2 + 1 < self.n.2
    }
    /// Does the voxel box at `c` (inflated by `extra`) overlap the brush's half-spaces?
    /// Conservative: may over-report, never under-reports.
    pub(crate) fn hits(&self, b: &Brush, c: V3, extra: f64) -> bool {
        let h = 0.5 * self.s;
        b.planes
            .iter()
            .all(|pl| pl.dist(c) <= h * (pl.n.x.abs() + pl.n.y.abs() + pl.n.z.abs()) + extra)
    }
}

/// Mark every voxel overlapping brush `b`. Per (y,z) row the overlapping x-range is an interval
/// (intersection of half-spaces), so rows are filled analytically instead of cell by cell.
fn rasterize(grid: &Grid, b: &Brush, solid: &mut Cells) {
    let (lo, hi) = (grid.cell_of(b.geo.min), grid.cell_of(b.geo.max));
    let h = 0.5 * grid.s;
    for z in lo.2..=hi.2 {
        for y in lo.1..=hi.1 {
            let cy = grid.o.y + (y as f64 + 0.5) * grid.s;
            let cz = grid.o.z + (z as f64 + 0.5) * grid.s;
            let (mut x0, mut x1) = (lo.0 as i64, hi.0 as i64);
            for pl in &b.planes {
                let rhs = pl.d - pl.n.y * cy - pl.n.z * cz + h * (pl.n.x.abs() + pl.n.y.abs() + pl.n.z.abs()) - 1e-6;
                if pl.n.x.abs() < 1e-9 {
                    if rhs < 0.0 {
                        x1 = x0 - 1;
                        break;
                    }
                } else {
                    let bound = (rhs / pl.n.x - grid.o.x) / grid.s - 0.5;
                    if pl.n.x > 0.0 {
                        x1 = x1.min(bound.floor() as i64);
                    } else {
                        x0 = x0.max(bound.ceil() as i64);
                    }
                }
            }
            for x in x0..=x1 {
                solid.set((x as i32, y, z));
            }
        }
    }
}

/// Is any sample of this face next to playable air? Samples are spread across the polygon.
pub(crate) fn side_exposed(grid: &Grid, air: &Cells, pl: &crate::geom::Plane, poly: &[V3]) -> bool {
    let c = poly.iter().fold(v3(0.0, 0.0, 0.0), |a, v| a + *v) / poly.len() as f64;
    let up = if pl.n.z.abs() < 0.9 { v3(0.0, 0.0, 1.0) } else { v3(1.0, 0.0, 0.0) };
    let u = pl.n.cross(up).norm();
    let v = pl.n.cross(u);
    let (mut u0, mut u1, mut v0, mut v1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in poly {
        let d = *p - c;
        u0 = u0.min(d.dot(u));
        u1 = u1.max(d.dot(u));
        v0 = v0.min(d.dot(v));
        v1 = v1.max(d.dot(v));
    }
    let steps = |lo: f64, hi: f64| (((hi - lo) / grid.s).ceil() as usize).clamp(1, 24);
    let (nu, nv) = (steps(u0, u1), steps(v0, v1));
    let inside = |p: V3| {
        let (mut pos, mut neg) = (false, false);
        for k in 0..poly.len() {
            let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
            let t = (b - a).cross(p - a).dot(pl.n);
            if t > 1e-6 { pos = true }
            if t < -1e-6 { neg = true }
        }
        !(pos && neg)
    };
    let probe = |p: V3| -> bool {
        let q = grid.cell_of(p + pl.n * (0.75 * grid.s));
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if air.get((q.0 + dx, q.1 + dy, q.2 + dz)) {
                        return true;
                    }
                }
            }
        }
        false
    };
    if probe(c) {
        return true;
    }
    for i in 0..=nu {
        for j in 0..=nv {
            let fu = u0 + (u1 - u0) * (i as f64 / nu as f64);
            let fv = v0 + (v1 - v0) * (j as f64 / nv as f64);
            let p = c + u * fu + v * fv;
            if inside(p) && probe(p) {
                return true;
            }
        }
    }
    false
}

pub(crate) struct Fill {
    pub(crate) grid: Grid,
    pub(crate) air: Cells,
    pub(crate) frontier: Vec<C3>,
}

impl Fill {
    /// Does brush `b` border (or sit in) the flood-filled air?
    pub(crate) fn touches_air(&self, b: &Brush) -> bool {
        let pad = v3(2.0 * self.grid.s, 2.0 * self.grid.s, 2.0 * self.grid.s);
        let (lo, hi) = (self.grid.cell_of(b.geo.min - pad), self.grid.cell_of(b.geo.max + pad));
        for z in lo.2..=hi.2 {
            for y in lo.1..=hi.1 {
                for x in lo.0..=hi.0 {
                    let c = (x, y, z);
                    if self.air.get(c) && self.grid.hits(b, self.grid.center(c), self.grid.s) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// Rasterize blocking brushes and flood-fill air outward from `seeds`.
/// Errors describe why the fill is unusable (leak, seeds buried, ...).
pub(crate) fn build_fill(brushes: &[Brush], alive: &[bool], seeds: &[V3], s: f64) -> Result<Fill, String> {
    let s = s.max(0.5);
    let mut mn = seeds[0];
    let mut mx = seeds[0];
    for (i, b) in brushes.iter().enumerate() {
        if alive[i] && b.geo.faces >= 4 {
            mn = mn.min(b.geo.min);
            mx = mx.max(b.geo.max);
        }
    }
    for p in seeds {
        mn = mn.min(*p);
        mx = mx.max(*p);
    }
    let pad = 3.0 * s;
    let o = mn - v3(pad, pad, pad);
    let ext = (mx + v3(pad, pad, pad)) - o;
    let dim = |e: f64| (e / s).ceil() as i64 + 1;
    let (nx, ny, nz) = (dim(ext.x), dim(ext.y), dim(ext.z));
    if nx.max(ny).max(nz) > (i32::MAX / 4) as i64 {
        return Err("map extents too large for the voxel size".into());
    }
    let grid = Grid { o, s, n: (nx as i32, ny as i32, nz as i32) };

    let mut solid = Cells::default();
    for (i, b) in brushes.iter().enumerate() {
        if alive[i] && b.geo.faces >= 4 && b.blocking() {
            rasterize(&grid, b, &mut solid);
        }
    }

    // seeds (nudged to the nearest non-solid voxel within 2 cells)
    let mut air = Cells::default();
    let mut stack: Vec<C3> = Vec::new();
    let mut seeded = 0;
    for p in seeds {
        let c = grid.cell_of(*p);
        let mut found = None;
        'search: for r in 0..=2i32 {
            for dz in -r..=r {
                for dy in -r..=r {
                    for dx in -r..=r {
                        let n = (c.0 + dx, c.1 + dy, c.2 + dz);
                        if grid.interior(n) && !solid.get(n) {
                            found = Some(n);
                            break 'search;
                        }
                    }
                }
            }
        }
        if let Some(n) = found {
            if air.set(n) {
                stack.push(n);
            }
            seeded += 1;
        }
    }
    if seeded == 0 {
        return Err("every seed point was inside solid geometry".into());
    }

    // flood fill; frontier = air cells touching solid
    let mut frontier: Vec<C3> = Vec::new();
    while let Some(c) = stack.pop() {
        if !grid.interior(c) {
            return Err("the space is not sealed (the flood fill escaped the map). Fix the leak or add skybox brushes and re-run.".into());
        }
        if air.count > AIR_CAP {
            return Err("flood fill exceeded the size cap (probably a leak).".into());
        }
        let mut edge = false;
        for d in DIRS {
            let nb = (c.0 + d.0, c.1 + d.1, c.2 + d.2);
            if solid.get(nb) {
                edge = true;
            } else if air.set(nb) {
                stack.push(nb);
            }
        }
        if edge {
            frontier.push(c);
        }
    }
    Ok(Fill { grid, air, frontier })
}

fn void_pass(
    brushes: &[Brush],
    alive: &mut [bool],
    seeds: &[V3],
    opts: &Options,
    rep: &mut Report,
) {
    let fill = match build_fill(brushes, alive, seeds, opts.voxel) {
        Ok(f) => f,
        Err(e) => {
            rep.notes.push(format!("void pass skipped: {e}"));
            return;
        }
    };
    let Fill { grid, air, mut frontier } = fill;
    let s = grid.s;

    // dilate reachable air through solid by void_depth (preserves wall thickness)
    let mut near = Cells::default();
    let layers = (opts.void_depth / s).ceil() as usize;
    for _ in 0..layers {
        let mut next = Vec::new();
        for c in &frontier {
            for d in DIRS {
                let nb = (c.0 + d.0, c.1 + d.1, c.2 + d.2);
                if !air.get(nb) && near.set(nb) {
                    next.push(nb);
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }

    // classify
    for (i, b) in brushes.iter().enumerate() {
        if !alive[i] || !b.world || b.disp || b.geo.faces < 4 {
            continue;
        }
        let pad = v3(2.0 * s, 2.0 * s, 2.0 * s);
        let (lo, hi) = (grid.cell_of(b.geo.min - pad), grid.cell_of(b.geo.max + pad));
        let mut keep = false;
        'scan: for z in lo.2..=hi.2 {
            for y in lo.1..=hi.1 {
                for x in lo.0..=hi.0 {
                    let c = (x, y, z);
                    if (air.get(c) || near.get(c)) && grid.hits(b, grid.center(c), s) {
                        keep = true;
                        break 'scan;
                    }
                }
            }
        }
        if !keep {
            alive[i] = false;
            rep.removed.push((b.id.clone(), Reason::Void));
        }
    }

    if opts.cull_faces {
        for (i, b) in brushes.iter().enumerate() {
            if !alive[i] || !b.world || b.disp {
                continue;
            }
            for (si, pl) in b.planes.iter().enumerate() {
                let poly = &b.geo.polys[si];
                if poly.len() < 3 || b.materials[si].to_ascii_lowercase().starts_with("tools/") {
                    continue;
                }
                if !side_exposed(&grid, &air, pl, poly) {
                    rep.culled.push((b.id.clone(), si));
                }
            }
        }
    }
}

// ---------- pass 3: buried nodraw ----------

const CELL: f64 = 256.0;

fn cell_key(p: V3) -> (i64, i64, i64) {
    ((p.x / CELL).floor() as i64, (p.y / CELL).floor() as i64, (p.z / CELL).floor() as i64)
}

fn buried_pass(brushes: &[Brush], alive: &mut [bool], rep: &mut Report) {
    let mut grid: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
    for (i, b) in brushes.iter().enumerate() {
        if !alive[i] || b.disp || b.geo.faces < 4 || !b.blocking() {
            continue;
        }
        let (a, c) = (cell_key(b.geo.min), cell_key(b.geo.max));
        for x in a.0..=c.0 {
            for y in a.1..=c.1 {
                for z in a.2..=c.2 {
                    grid.entry((x, y, z)).or_default().push(i);
                }
            }
        }
    }

    let mut doomed = Vec::new();
    for (i, b) in brushes.iter().enumerate() {
        if !alive[i] || !b.world || b.disp || !b.all_nodraw() || b.geo.faces < 4 {
            continue;
        }
        let g = &b.geo;
        let mut samples = vec![g.centroid];
        for v in &g.verts {
            let to_c = g.centroid - *v;
            let l = to_c.len();
            samples.push(if l > 2.0 { *v + to_c / l } else { g.centroid });
        }
        let all_covered = samples.iter().all(|p| {
            grid.get(&cell_key(*p)).map_or(false, |cands| {
                cands.iter().any(|&j| {
                    j != i
                        && alive[j]
                        && !doomed.contains(&j)
                        && brushes[j].geo.min.x - 0.01 <= p.x
                        && p.x <= brushes[j].geo.max.x + 0.01
                        && brushes[j].geo.min.y - 0.01 <= p.y
                        && p.y <= brushes[j].geo.max.y + 0.01
                        && brushes[j].geo.min.z - 0.01 <= p.z
                        && p.z <= brushes[j].geo.max.z + 0.01
                        && contains(&brushes[j].planes, *p, 0.01)
                })
            })
        });
        if all_covered {
            doomed.push(i);
        }
    }
    for i in doomed {
        alive[i] = false;
        rep.removed.push((brushes[i].id.clone(), Reason::Buried));
    }
}

// ---------- driver ----------

pub fn analyze(vmf: &Vmf, opts: &Options) -> Report {
    let brushes = vmf.brushes();
    let mut alive = vec![true; brushes.len()];
    let mut rep = Report::default();

    if opts.tumors {
        tumor_pass(&brushes, &mut alive, opts, &mut rep);
    }
    if opts.void {
        let spawns = vmf.spawns();
        let mut seeds = spawns.clone();
        seeds.extend(vmf.sky_cameras());
        if spawns.is_empty() {
            rep.notes.push("void pass skipped: no info_player_* entities found to seed the flood fill".into());
        } else {
            void_pass(&brushes, &mut alive, &seeds, opts, &mut rep);
        }
    }
    if opts.buried {
        buried_pass(&brushes, &mut alive, &mut rep);
    }
    rep
}

pub fn apply(vmf: &mut Vmf, rep: &Report) -> usize {
    for (id, si) in &rep.culled {
        vmf.set_side_material(id, *si, "TOOLS/TOOLSNODRAW");
    }
    let ids: HashSet<String> = rep.removed.iter().map(|(id, _)| id.clone()).collect();
    vmf.remove_world_solids(&ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &str) -> String {
        let out = std::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/make_test_vmf.py"))
            .args(args.split_whitespace())
            .output()
            .expect("python3 needed for this test");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn sealed_map_cleans_expected_brushes() {
        let v = Vmf::parse(&run("")).unwrap();
        let r = analyze(&v, &Options::default());
        assert_eq!(r.count(Reason::Tumor), 2);
        assert_eq!(r.count(Reason::Void), 2);
        assert_eq!(r.count(Reason::Buried), 1);
    }

    #[test]
    fn leaky_map_skips_void_pass() {
        let v = Vmf::parse(&run("--leak")).unwrap();
        let r = analyze(&v, &Options::default());
        assert_eq!(r.count(Reason::Void), 0);
        assert!(r.notes.iter().any(|n| n.contains("not sealed")));
    }
}

#[cfg(test)]
mod tests_cull {
    use super::*;

    fn gen(args: &str) -> String {
        let out = std::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/make_test_vmf.py"))
            .args(args.split_whitespace())
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn requested_voxel_size_is_respected_despite_far_brush() {
        // far-away void brush must not coarsen the grid anymore
        let v = Vmf::parse(&gen("")).unwrap();
        let o = Options { voxel: 4.0, ..Options::default() };
        let r = analyze(&v, &o);
        assert!(r.notes.iter().all(|n| !n.contains("voxel size raised")));
        assert_eq!(r.count(Reason::Void), 2);
    }

    #[test]
    fn face_cull_keeps_interior_faces_and_culls_outer_ones() {
        let v = Vmf::parse(&gen("")).unwrap();
        let o = Options { voxel: 4.0, cull_faces: true, ..Options::default() };
        let r = analyze(&v, &o);
        let brushes = v.brushes();
        // top face of every brush that borders the room interior must not be culled: crate top (z=100)
        let crate_b = brushes
            .iter()
            .find(|b| (b.geo.max.z - 100.0).abs() < 1e-2 && (b.geo.min.x - 400.0).abs() < 1e-2)
            .unwrap();
        let culled_for_crate: Vec<usize> =
            r.culled.iter().filter(|(id, _)| *id == crate_b.id).map(|(_, i)| *i).collect();
        assert_eq!(culled_for_crate, vec![1], "only the crate bottom (side 1) is hidden");
        // floor's top face (side 0) borders air -> kept; floor's bottom (side 1) -> culled
        let floor = brushes.iter().find(|b| (b.geo.min.z + 64.0).abs() < 1e-2 && b.geo.max.x > 1000.0).unwrap();
        let fc: Vec<usize> = r.culled.iter().filter(|(id, _)| *id == floor.id).map(|(_, i)| *i).collect();
        assert!(!fc.contains(&0) && fc.contains(&1));
    }

    #[test]
    fn no_spawns_means_no_void_pass() {
        let t = gen("").replace("info_player_terrorist", "info_target");
        let v = Vmf::parse(&t).unwrap();
        let r = analyze(&v, &Options::default());
        assert_eq!(r.count(Reason::Void), 0);
    }
}

#[cfg(test)]
mod tests_depth {
    use super::*;

    #[test]
    fn zero_void_depth_still_keeps_every_shell_brush() {
        // regression: adjacency tolerance must cover the voxel gap left by conservative rasterization
        let out = std::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/make_test_vmf.py"))
            .output()
            .unwrap();
        let v = Vmf::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
        for voxel in [3.0, 4.0, 8.0, 10.0, 13.0] {
            let o = Options { void_depth: 0.0, voxel, ..Options::default() };
            let r = analyze(&v, &o);
            // room shell (6) + crate must survive. With zero depth margin the removed set is exactly:
            // far brush, brush 500u behind the wall, and the nodraw brush buried inside the floor.
            // (coarse voxels may keep the floor-buried one; what must never happen is losing shell brushes)
            let n = r.count(Reason::Void);
            assert!((2..=3).contains(&n), "voxel {voxel}: {n} void removals");
        }
    }
}

impl Fill {
    /// Axis-aligned bounds of the flood-filled playable air.
    pub(crate) fn air_bounds(&self) -> Option<(V3, V3)> {
        let h = 0.5 * self.grid.s;
        let mut acc: Option<(V3, V3)> = None;
        self.air.for_each(|c| {
            let p = self.grid.center(c);
            let (lo, hi) = (p - v3(h, h, h), p + v3(h, h, h));
            acc = Some(match acc {
                None => (lo, hi),
                Some((a, z)) => (a.min(lo), z.max(hi)),
            });
        });
        acc
    }
}

/// Flood-fill seeds: spawns, teleport destinations and sky cameras.
pub(crate) fn fill_seeds(vmf: &Vmf) -> Vec<V3> {
    let mut seeds = vmf.spawns();
    seeds.extend(vmf.sky_cameras());
    seeds
}

/// Retexture every world side that no playable air can see to nodraw. Runs on its own fill so it can be
/// used after geometry was changed (the side indexes of a trimmed or split brush are different).
/// Returns the number of sides changed.
pub fn cull_faces(vmf: &mut Vmf, voxel: f64) -> Result<usize, String> {
    let seeds = fill_seeds(vmf);
    if vmf.spawns().is_empty() {
        return Err("face cull needs info_player_* spawns".into());
    }
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = build_fill(&brushes, &alive, &seeds, voxel)?;
    let mut culled: Vec<(String, usize)> = Vec::new();
    for b in brushes.iter() {
        if !b.world || b.disp || b.geo.faces < 4 {
            continue;
        }
        for (si, pl) in b.planes.iter().enumerate() {
            let poly = &b.geo.polys[si];
            if poly.len() < 3 || b.materials[si].to_ascii_lowercase().starts_with("tools/") {
                continue;
            }
            if !side_exposed(&fill.grid, &fill.air, pl, poly) {
                culled.push((b.id.clone(), si));
            }
        }
    }
    for (id, si) in &culled {
        vmf.set_side_material(id, *si, "TOOLS/TOOLSNODRAW");
    }
    Ok(culled.len())
}
