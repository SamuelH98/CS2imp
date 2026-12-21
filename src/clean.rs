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

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
pub(crate) struct Fx(u64);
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

/// Sparse voxel set: 32^3-cell bitset chunks in a vector, found through a hash map. Flood fills touch neighbouring cells
/// almost always inside the chunk they just used, so the last chunk looked up is remembered (a miss is remembered too)
/// and most lookups skip the hash.
pub(crate) struct Cells {
    index: HashMap<C3, u32, BuildHasherDefault<Fx>>,
    keys: Vec<C3>,
    chunks: Vec<Box<[u64; 512]>>,
    count: u64,
    /// (chunk key, chunk number or `ABSENT`) of the last lookup.
    last: Cell<(C3, u32)>,
}

const ABSENT: u32 = u32::MAX;

impl Default for Cells {
    fn default() -> Self {
        Cells { index: HashMap::default(), keys: vec![], chunks: vec![], count: 0, last: Cell::new(((i32::MIN, 0, 0), ABSENT)) }
    }
}

impl Cells {
    #[inline]
    fn loc(c: C3) -> (C3, usize, u64) {
        let local = ((c.0 & 31) | ((c.1 & 31) << 5) | ((c.2 & 31) << 10)) as usize;
        ((c.0 >> 5, c.1 >> 5, c.2 >> 5), local >> 6, 1u64 << (local & 63))
    }
    #[inline]
    fn chunk_of(&self, k: C3) -> u32 {
        let (lk, li) = self.last.get();
        if lk == k {
            return li;
        }
        let i = self.index.get(&k).copied().unwrap_or(ABSENT);
        self.last.set((k, i));
        i
    }
    /// Does a chunk exist at `k`? (Chunks are only created when a cell is set, so a missing one is entirely empty.)
    #[inline]
    fn has_chunk(&self, k: C3) -> bool {
        self.chunk_of(k) != ABSENT
    }
    /// Is any cell of the inclusive box `lo..=hi` set? Whole missing chunks are skipped and each row of 32 cells in a
    /// chunk is tested with one mask, so a box costs a few operations instead of one lookup per cell.
    pub(crate) fn any_in_box(&self, lo: C3, hi: C3) -> bool {
        for kz in (lo.2 >> 5)..=(hi.2 >> 5) {
            for ky in (lo.1 >> 5)..=(hi.1 >> 5) {
                for kx in (lo.0 >> 5)..=(hi.0 >> 5) {
                    let i = self.chunk_of((kx, ky, kz));
                    if i == ABSENT {
                        continue;
                    }
                    let ch = &self.chunks[i as usize];
                    let (bx, by, bz) = (kx << 5, ky << 5, kz << 5);
                    let (x0, x1) = (lo.0.max(bx) - bx, hi.0.min(bx + 31) - bx);
                    let (y0, y1) = (lo.1.max(by) - by, hi.1.min(by + 31) - by);
                    let (z0, z1) = (lo.2.max(bz) - bz, hi.2.min(bz + 31) - bz);
                    let mask = ((1u64 << (x1 - x0 + 1)) - 1) << x0;
                    for z in z0..=z1 {
                        for y in y0..=y1 {
                            let local = ((y << 5) | (z << 10)) as usize;
                            if (ch[local >> 6] >> (local & 63)) & mask != 0 {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }
    /// Visit every set cell.
    pub(crate) fn for_each(&self, mut f: impl FnMut(C3)) {
        for (k, ch) in self.keys.iter().zip(&self.chunks) {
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
    #[inline]
    pub(crate) fn get(&self, c: C3) -> bool {
        let (k, w, m) = Self::loc(c);
        match self.chunk_of(k) {
            ABSENT => false,
            i => self.chunks[i as usize][w] & m != 0,
        }
    }
    /// Returns true if the cell was newly set.
    #[inline]
    fn set(&mut self, c: C3) -> bool {
        let (k, w, m) = Self::loc(c);
        let i = match self.chunk_of(k) {
            ABSENT => {
                let i = self.chunks.len() as u32;
                self.chunks.push(Box::new([0u64; 512]));
                self.keys.push(k);
                self.index.insert(k, i);
                self.last.set((k, i));
                i
            }
            i => i,
        };
        let ch = &mut self.chunks[i as usize];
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

pub(crate) struct Fill {
    pub(crate) grid: Grid,
    pub(crate) air: Cells,
    /// Conservatively rasterized blocking brushes (a cell touched by any blocking brush).
    pub(crate) solid: Cells,
    pub(crate) frontier: Vec<C3>,
    /// How many extra seeds were accepted / rejected (for the report).
    pub(crate) extra_accepted: usize,
    pub(crate) extra_rejected: usize,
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
    build_fill_ex(brushes, alive, seeds, &[], s, false)
}

static POCKET_FILTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Turn the sealed-pocket filter on (default) or off. Off restores the old behaviour: every sealed pocket
/// with a light, prop or cubemap in it counts as playable air, however small.
pub fn set_pocket_filter(on: bool) {
    POCKET_FILTER.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Smallest cube (side, units) a sealed pocket must be able to hold before it is trusted as playable.
/// Lamp housings, wall cavities and slivers between walls are all smaller than this; real rooms, closets
/// with a door and crawl tunnels that connect to the map are not affected (they are reached by the primary
/// fill from the spawns, which never goes through this test).
pub const POCKET_MIN_SIDE: f64 = 96.0;

/// Does a cube of `k` x `k` x `k` cells fit entirely inside `cells`? Separable erosion: a cell survives an
/// axis pass when the `k - 1` cells after it on that axis are all still in the set.
fn pocket_fits_cube(cells: &[C3], k: i32) -> bool {
    if k <= 1 {
        return !cells.is_empty();
    }
    if (cells.len() as u64) < (k as u64).pow(3) {
        return false;
    }
    let mut cur: Vec<C3> = cells.to_vec();
    for axis in 0..3 {
        let set: HashSet<C3> = cur.iter().copied().collect();
        let step = |c: C3, i: i32| match axis {
            0 => (c.0 + i, c.1, c.2),
            1 => (c.0, c.1 + i, c.2),
            _ => (c.0, c.1, c.2 + i),
        };
        cur.retain(|c| (1..k).all(|i| set.contains(&step(*c, i))));
        if cur.is_empty() {
            return false;
        }
    }
    true
}

/// A pocket too small to hold a player can still be a visible, open space: a cell behind a cage or a grate
/// is sealed at the coarse voxel size (the bars are a voxel apart) but leaks at 4u. Re-run the fill from the
/// pocket over just the brushes around it at 4u: if it escapes, the pocket is open to the room next to it
/// and must be kept. A lamp housing or wall cavity is sealed at every size and stays rejected. Brushes
/// longer than 1024u are left out of the local fill, which can only make a pocket look more open.
fn pocket_leaks_when_finer(brushes: &[Brush], alive: &[bool], seed: V3, cells: &[C3], grid: &Grid, open: bool) -> bool {
    let (mut lo, mut hi) = (v3(f64::MAX, f64::MAX, f64::MAX), v3(f64::MIN, f64::MIN, f64::MIN));
    for &c in cells {
        let p = grid.center(c);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let pad = 96.0 + grid.s;
    let (lo, hi) = (lo - v3(pad, pad, pad), hi + v3(pad, pad, pad));
    let near: Vec<bool> = brushes
        .iter()
        .enumerate()
        .map(|(i, b)| {
            alive[i]
                && b.geo.max.x >= lo.x && b.geo.min.x <= hi.x
                && b.geo.max.y >= lo.y && b.geo.min.y <= hi.y
                && b.geo.max.z >= lo.z && b.geo.min.z <= hi.z
                && (b.geo.max.x - b.geo.min.x).max(b.geo.max.y - b.geo.min.y).max(b.geo.max.z - b.geo.min.z) <= 1024.0
        })
        .collect();
    match build_fill_ex(brushes, &near, &[seed], &[], 4.0, open) {
        Err(e) => e.contains("not sealed"),
        Ok(_) => false,
    }
}

/// Pocket flood for one extra seed. `Ok` = a sealed pocket (all its cells), `Err` = it escaped the map
/// (the cells visited so far, so other seeds inside the same void are skipped).
fn flood_pocket(grid: &Grid, solid: &Cells, seed: C3) -> Result<Vec<C3>, Vec<C3>> {
    const POCKET_CAP: u64 = 60_000_000;
    let mut seen = Cells::default();
    let mut list: Vec<C3> = Vec::new();
    let mut stack = vec![seed];
    seen.set(seed);
    while let Some(c) = stack.pop() {
        if !grid.interior(c) || seen.count > POCKET_CAP {
            return Err(list);
        }
        list.push(c);
        for d in DIRS {
            let nb = (c.0 + d.0, c.1 + d.1, c.2 + d.2);
            if !solid.get(nb) && seen.set(nb) {
                stack.push(nb);
            }
        }
    }
    Ok(list)
}

/// 32 cells of one x-row as a `u32` (bit x), rows indexed `y | z << 5`.
type Rows = [u32; 1024];

fn to_rows(ch: &[u64; 512]) -> Rows {
    let mut r = [0u32; 1024];
    for (i, w) in ch.iter().enumerate() {
        r[2 * i] = *w as u32;
        r[2 * i + 1] = (*w >> 32) as u32;
    }
    r
}

fn from_rows(r: &Rows, ch: &mut [u64; 512]) {
    for i in 0..512 {
        ch[i] = r[2 * i] as u64 | (r[2 * i + 1] as u64) << 32;
    }
}

/// Spread `g` towards higher bits through the set bits of `p` (Kogge-Stone occluded fill); `g` must be inside `p`.
#[inline]
fn spread_up(mut g: u32, mut p: u32) -> u32 {
    g |= p & (g << 1);
    p &= p << 1;
    g |= p & (g << 2);
    p &= p << 2;
    g |= p & (g << 4);
    p &= p << 4;
    g |= p & (g << 8);
    p &= p << 8;
    g | (p & (g << 16))
}

#[inline]
fn spread_down(mut g: u32, mut p: u32) -> u32 {
    g |= p & (g >> 1);
    p &= p >> 1;
    g |= p & (g >> 2);
    p &= p >> 2;
    g |= p & (g >> 4);
    p &= p >> 4;
    g |= p & (g >> 8);
    p &= p >> 8;
    g | (p & (g >> 16))
}

/// Row `i` of an optional chunk (a missing chunk is all zeros).
#[inline]
fn row_of(ch: Option<&[u64; 512]>, i: usize) -> u32 {
    ch.map_or(0, |c| (c[i >> 1] >> ((i & 1) * 32)) as u32)
}

impl Cells {
    fn chunk(&self, k: C3) -> Option<&[u64; 512]> {
        match self.chunk_of(k) {
            ABSENT => None,
            i => Some(&self.chunks[i as usize]),
        }
    }
    fn chunk_index_or_create(&mut self, k: C3) -> usize {
        match self.chunk_of(k) {
            ABSENT => {
                let i = self.chunks.len() as u32;
                self.chunks.push(Box::new([0u64; 512]));
                self.keys.push(k);
                self.index.insert(k, i);
                self.last.set((k, i));
                i as usize
            }
            i => i as usize,
        }
    }
}

/// The first cell of chunk `k` (rows `a`) that lies outside the grid's interior, if any.
fn first_non_interior(g: &Grid, k: C3, a: &Rows) -> Option<C3> {
    let base = (k.0 << 5, k.1 << 5, k.2 << 5);
    let (xlo, xhi) = ((1 - base.0).clamp(0, 32), (g.n.0 - 1 - base.0).clamp(0, 32)); // interior x are [xlo, xhi)
    let xmask: u32 = if xhi <= xlo { 0 } else { (((1u64 << xhi) - 1) as u32) & !(((1u64 << xlo) - 1) as u32) };
    for z in 0..32usize {
        for y in 0..32usize {
            let r = a[y | (z << 5)];
            if r == 0 {
                continue;
            }
            let (cy, cz) = (base.1 + y as i32, base.2 + z as i32);
            let row_ok = cy > 0 && cy + 1 < g.n.1 && cz > 0 && cz + 1 < g.n.2;
            let bad = if row_ok { r & !xmask } else { r };
            if bad != 0 {
                return Some((base.0 + bad.trailing_zeros() as i32, cy, cz));
            }
        }
    }
    None
}

/// Flood air from the cells already set in `air` (listed in `seeds`) through every non-solid cell, 32^3 cells at a
/// time with bit operations. Fails when air reaches a cell outside the grid's interior (a leak) or the size cap.
/// `frontier` receives the air cells that touch a solid cell.
fn flood_chunks(grid: &Grid, solid: &Cells, air: &mut Cells, seeds: &[C3], frontier: &mut Vec<C3>) -> Result<(), String> {
    let key_of = |c: C3| (c.0 >> 5, c.1 >> 5, c.2 >> 5);
    let mut queued: std::collections::HashSet<C3, BuildHasherDefault<Fx>> = Default::default();
    let mut work: Vec<C3> = Vec::new();
    for &c in seeds {
        if queued.insert(key_of(c)) {
            work.push(key_of(c));
        }
    }
    const NB: [C3; 6] = [(-1, 0, 0), (1, 0, 0), (0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1)];
    while let Some(k) = work.pop() {
        queued.remove(&k);
        let ai = air.chunk_index_or_create(k);
        let mut a = to_rows(&air.chunks[ai]);
        let p: Rows = match solid.chunk(k) {
            Some(s) => {
                let mut r = to_rows(s);
                r.iter_mut().for_each(|x| *x = !*x);
                r
            }
            None => [!0u32; 1024],
        };
        let before: u32 = a.iter().map(|x| x.count_ones()).sum();
        // sweep until nothing changes (forward then backward so a bend in either direction is picked up quickly)
        loop {
            let mut changed = false;
            for pass in 0..2 {
                for step in 0..1024usize {
                    let i = if pass == 0 { step } else { 1023 - step };
                    let (y, z) = (i & 31, i >> 5);
                    let mut nb = 0u32;
                    if y > 0 { nb |= a[i - 1]; }
                    if y < 31 { nb |= a[i + 1]; }
                    if z > 0 { nb |= a[i - 32]; }
                    if z < 31 { nb |= a[i + 32]; }
                    let g = (a[i] | (nb & p[i])) & p[i];
                    if g == a[i] && nb & p[i] == 0 && g == 0 {
                        continue;
                    }
                    let r = spread_up(g, p[i]) | spread_down(g, p[i]);
                    if r != a[i] {
                        a[i] = r;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let after: u32 = a.iter().map(|x| x.count_ones()).sum();
        let grew = after != before;
        if grew {
            air.count += (after - before) as u64;
            from_rows(&a, &mut air.chunks[ai]);
            if let Some(c) = first_non_interior(grid, k, &a) {
                let pt = grid.center(c);
                return Err(format!(
                    "the space is not sealed (the flood fill escaped the map near {:.0} {:.0} {:.0}). Fix the leak or add skybox brushes and re-run.",
                    pt.x, pt.y, pt.z
                ));
            }
            if air.count > AIR_CAP {
                return Err("flood fill exceeded the size cap (probably a leak).".into());
            }
        }
        // hand the faces over to the six neighbouring chunks (also on the first visit, when only seeds were set)
        for d in NB {
            let nk = (k.0 + d.0, k.1 + d.1, k.2 + d.2);
            let ns = solid.chunk(nk);
            // rows to read here, and the matching rows in the neighbour, as (mine, theirs, bit-shift)
            let mut pushed: Vec<(usize, u32)> = Vec::new(); // (row in neighbour, bits to add)
            match (d.0, d.1, d.2) {
                (-1, 0, 0) | (1, 0, 0) => {
                    for i in 0..1024usize {
                        let (mine, theirs) = if d.0 < 0 { (a[i] & 1, 1u32 << 31) } else { (a[i] >> 31, 1u32) };
                        if mine != 0 && row_of(ns, i) & theirs == 0 {
                            pushed.push((i, theirs));
                        }
                    }
                }
                (0, dy, 0) => {
                    for z in 0..32usize {
                        let (mi, ti) = if dy < 0 { (z << 5, (z << 5) | 31) } else { ((z << 5) | 31, z << 5) };
                        let add = a[mi] & !row_of(ns, ti);
                        if add != 0 {
                            pushed.push((ti, add));
                        }
                    }
                }
                _ => {
                    for y in 0..32usize {
                        let (mi, ti) = if d.2 < 0 { (y, y | (31 << 5)) } else { (y | (31 << 5), y) };
                        let add = a[mi] & !row_of(ns, ti);
                        if add != 0 {
                            pushed.push((ti, add));
                        }
                    }
                }
            }
            if pushed.is_empty() {
                continue;
            }
            let ni = air.chunk_index_or_create(nk);
            let mut gained = 0u32;
            for (row, bits) in pushed {
                let cur = (air.chunks[ni][row >> 1] >> ((row & 1) * 32)) as u32;
                let add = bits & !cur;
                if add != 0 {
                    air.chunks[ni][row >> 1] |= (add as u64) << ((row & 1) * 32);
                    gained += add.count_ones();
                }
            }
            if gained > 0 {
                air.count += gained as u64;
                if queued.insert(nk) {
                    work.push(nk);
                }
            }
        }
    }

    // frontier: air cells with a solid cell in any of their six neighbours
    let keys: Vec<C3> = air.keys.clone();
    for k in keys {
        let Some(ach) = air.chunk(k) else { continue };
        let a = to_rows(ach);
        let s_self = solid.chunk(k);
        if s_self.is_none() && NB.iter().all(|d| solid.chunk((k.0 + d.0, k.1 + d.1, k.2 + d.2)).is_none()) {
            continue;
        }
        let (smx, spx, smy, spy, smz, spz) = (
            solid.chunk((k.0 - 1, k.1, k.2)),
            solid.chunk((k.0 + 1, k.1, k.2)),
            solid.chunk((k.0, k.1 - 1, k.2)),
            solid.chunk((k.0, k.1 + 1, k.2)),
            solid.chunk((k.0, k.1, k.2 - 1)),
            solid.chunk((k.0, k.1, k.2 + 1)),
        );
        for i in 0..1024usize {
            if a[i] == 0 {
                continue;
            }
            let (y, z) = (i & 31, i >> 5);
            let s = row_of(s_self, i);
            let mut t = (s << 1) | (s >> 1) | (row_of(smx, i) >> 31) | ((row_of(spx, i) & 1) << 31);
            t |= if y > 0 { row_of(s_self, i - 1) } else { row_of(smy, i + 31) };
            t |= if y < 31 { row_of(s_self, i + 1) } else { row_of(spy, i - 31) };
            t |= if z > 0 { row_of(s_self, i - 32) } else { row_of(smz, i + 992) };
            t |= if z < 31 { row_of(s_self, i + 32) } else { row_of(spz, i - 992) };
            let mut bits = a[i] & t;
            while bits != 0 {
                let x = bits.trailing_zeros() as i32;
                bits &= bits - 1;
                frontier.push(((k.0 << 5) + x, (k.1 << 5) + y as i32, (k.2 << 5) + z as i32));
            }
        }
    }
    Ok(())
}

/// Like `build_fill`, plus:
///  * `extra` seeds (lights, props, cubemaps...) that each get their own flood. A pocket that is sealed
///    joins the playable air (so areas reached by triggers, pushes or drops are not mistaken for void);
///    a pocket that escapes the map is thrown away.
///  * `open_see_through`: glass / fence / grate brushes do not block the fill, so what a player sees
///    through them counts as visible space.
pub(crate) fn build_fill_ex(
    brushes: &[Brush],
    alive: &[bool],
    seeds: &[V3],
    extra: &[V3],
    s: f64,
    open_see_through: bool,
) -> Result<Fill, String> {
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
        if alive[i] && b.geo.faces >= 4 && b.blocking() && !(open_see_through && b.see_through()) {
            rasterize(&grid, b, &mut solid);
        }
    }

    // seeds (nudged to the nearest non-solid voxel within 2 cells)
    let nudge = |p: V3, reach: i32, solid: &Cells| -> Option<C3> {
        let c = grid.cell_of(p);
        for r in 0..=reach {
            for dz in -r..=r {
                for dy in -r..=r {
                    for dx in -r..=r {
                        let n = (c.0 + dx, c.1 + dy, c.2 + dz);
                        if grid.interior(n) && !solid.get(n) {
                            return Some(n);
                        }
                    }
                }
            }
        }
        None
    };
    let mut air = Cells::default();
    let mut stack: Vec<C3> = Vec::new();
    let mut seeded = 0;
    for p in seeds {
        if let Some(n) = nudge(*p, 2, &solid) {
            if air.set(n) {
                stack.push(n);
            }
            seeded += 1;
        }
    }
    if seeded == 0 {
        return Err("every seed point was inside solid geometry".into());
    }

    // flood fill (bitset, one 32^3 chunk at a time); frontier = air cells touching solid
    let mut frontier: Vec<C3> = Vec::new();
    flood_chunks(&grid, &solid, &mut air, &stack, &mut frontier)?;

    // extra seeds: each one may add a sealed pocket the first fill could not reach
    let (mut accepted, mut rejected_n) = (0usize, 0usize);
    let mut rejected = Cells::default();
    let mut tried = Cells::default();
    for p in extra {
        if rejected_n + accepted > 4000 {
            break;
        }
        let Some(n) = nudge(*p, 1, &solid) else { continue };
        if air.get(n) || rejected.get(n) || !tried.set(n) {
            continue;
        }
        match flood_pocket(&grid, &solid, n) {
            Ok(cells)
                if POCKET_FILTER.load(std::sync::atomic::Ordering::Relaxed)
                    && !pocket_fits_cube(&cells, (POCKET_MIN_SIDE / s).ceil() as i32)
                    && !pocket_leaks_when_finer(brushes, alive, grid.center(n), &cells, &grid, open_see_through) =>
            {
                // a hollow too small for a player (lamp housing, wall cavity, sliver): not playable air,
                // so the culler treats it like any other sealed void
                rejected_n += 1;
                for c in cells {
                    rejected.set(c);
                }
            }
            Ok(cells) => {
                accepted += 1;
                for c in cells {
                    if !air.set(c) {
                        continue;
                    }
                    if DIRS.iter().any(|d| solid.get((c.0 + d.0, c.1 + d.1, c.2 + d.2))) {
                        frontier.push(c);
                    }
                }
            }
            Err(visited) => {
                rejected_n += 1;
                for c in visited {
                    rejected.set(c);
                }
            }
        }
    }
    Ok(Fill { grid, air, solid, frontier, extra_accepted: accepted, extra_rejected: rejected_n })
}

/// Fill for a whole VMF: spawns/teleports/sky cameras as primary seeds, entities as extra seeds, glass held
/// open. If the map does not seal with glass open (a window to the void), retry with glass closed.
///
/// A crack a few units wide can be sealed at one voxel size or grid alignment and open at another (trim and
/// shrink move the grid origin), so when the fill leaks it is retried at coarser voxels (1.5x, 2x, 3x, up to
/// 32u). A real leak stays a leak at every size and still reports the first error.
pub(crate) fn fill_vmf(vmf: &Vmf, brushes: &[Brush], alive: &[bool], s: f64) -> Result<Fill, String> {
    let seeds = fill_seeds(vmf);
    let extra = vmf.extra_seeds();
    let try_at = |s: f64| match build_fill_ex(brushes, alive, &seeds, &extra, s, true) {
        Ok(f) => Ok(f),
        Err(_) => build_fill_ex(brushes, alive, &seeds, &extra, s, false),
    };
    let first = match try_at(s) {
        Ok(f) => return Ok(f),
        Err(e) => e,
    };
    if !(first.contains("not sealed") || first.contains("size cap")) {
        return Err(first);
    }
    for k in [1.5, 2.0, 3.0] {
        let c = s * k;
        if c > 32.0 {
            break;
        }
        if let Ok(f) = try_at(c) {
            return Ok(f);
        }
    }
    Err(first)
}

fn void_pass(vmf: &Vmf, brushes: &[Brush], alive: &mut [bool], opts: &Options, rep: &mut Report) {
    let fill = match fill_vmf(vmf, brushes, alive, opts.voxel) {
        Ok(f) => f,
        Err(e) => {
            rep.notes.push(format!("void pass skipped: {e}"));
            return;
        }
    };
    if fill.extra_accepted + fill.extra_rejected > 0 {
        rep.notes.push(format!(
            "playable space: {} extra sealed pockets found from entities (lights, props, cubemaps); {} entity points were outside the map and ignored",
            fill.extra_accepted, fill.extra_rejected
        ));
    }
    let s = fill.grid.s;
    let grid = &fill.grid;
    let air = &fill.air;
    let solid = &fill.solid;
    let mut frontier = fill.frontier.clone();

    // Dilate the playable air *through solid cells only*, void_depth units deep. (Spreading through empty
    // cells too would carry the margin through thin walls into the void outside and keep everything there.)
    let mut near = Cells::default();
    let layers = (opts.void_depth / s).ceil() as usize;
    for _ in 0..layers {
        let mut next = Vec::new();
        for c in &frontier {
            for d in DIRS {
                let nb = (c.0 + d.0, c.1 + d.1, c.2 + d.2);
                if !air.get(nb) && solid.get(nb) && near.set(nb) {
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
        let (mut touches, mut inside_wall) = (false, false);
        'scan: for z in lo.2..=hi.2 {
            for y in lo.1..=hi.1 {
                for x in lo.0..=hi.0 {
                    let c = (x, y, z);
                    let a = air.get(c);
                    let n = near.get(c);
                    if (a || n) && grid.hits(b, grid.center(c), s) {
                        if a {
                            touches = true;
                            break 'scan;
                        }
                        inside_wall = true;
                    }
                }
            }
        }
        // A brush that only has nodraw faces is invisible; the only reason to keep it is that players or
        // bullets can touch it, i.e. it borders playable air. Wall thickness behind a visible face is not
        // its job (CS2 has no VIS, so nodraw filler has no other purpose).
        let keep = touches || (inside_wall && !b.all_nodraw());
        if !keep {
            alive[i] = false;
            rep.removed.push((b.id.clone(), Reason::Void));
        }
    }

    if opts.cull_faces {
        let index = Index::new(brushes, alive, |b| b.blocking() && !b.disp && !b.see_through());
        for (i, b) in brushes.iter().enumerate() {
            if !alive[i] || !b.world || b.disp {
                continue;
            }
            for si in 0..b.planes.len() {
                if face_hidden(&fill, &index, brushes, alive, i, si) {
                    rep.culled.push((b.id.clone(), si));
                }
            }
        }
    }
}

// ---------- hidden-face test ----------

/// Brushes bucketed in a coarse hash so point-in-brush queries only look at nearby candidates.
pub(crate) struct Index {
    m: HashMap<(i64, i64, i64), Vec<usize>>,
}

const CELL: f64 = 256.0;

fn cell_key(p: V3) -> (i64, i64, i64) {
    ((p.x / CELL).floor() as i64, (p.y / CELL).floor() as i64, (p.z / CELL).floor() as i64)
}

impl Index {
    pub(crate) fn new(brushes: &[Brush], alive: &[bool], keep: impl Fn(&Brush) -> bool) -> Index {
        let mut m: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
        for (i, b) in brushes.iter().enumerate() {
            if !alive[i] || b.geo.faces < 4 || !keep(b) {
                continue;
            }
            let (a, c) = (cell_key(b.geo.min), cell_key(b.geo.max));
            for x in a.0..=c.0 {
                for y in a.1..=c.1 {
                    for z in a.2..=c.2 {
                        m.entry((x, y, z)).or_default().push(i);
                    }
                }
            }
        }
        Index { m }
    }

    /// Is `p` inside an indexed brush other than `skip`?
    pub(crate) fn covered(&self, brushes: &[Brush], alive: &[bool], p: V3, skip: usize) -> bool {
        self.m.get(&cell_key(p)).map_or(false, |c| {
            c.iter().any(|&j| {
                let g = &brushes[j].geo;
                j != skip
                    && alive[j]
                    && g.min.x - 0.01 <= p.x && p.x <= g.max.x + 0.01
                    && g.min.y - 0.01 <= p.y && p.y <= g.max.y + 0.01
                    && g.min.z - 0.01 <= p.z && p.z <= g.max.z + 0.01
                    && contains(&brushes[j].planes, p, 0.01)
            })
        })
    }
}

/// Sample points across a face polygon (centroid, corners pulled in, and a grid in between).
fn face_samples(pl: &crate::geom::Plane, poly: &[V3]) -> Vec<V3> {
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
    // a window of visible surface can be small: sample every 16 units, up to 48 steps across (coarser only on huge faces)
    let steps = |lo: f64, hi: f64| (((hi - lo) / 16.0).ceil() as usize).clamp(1, 48);
    let (nu, nv) = (steps(u0, u1), steps(v0, v1));
    let mut out = vec![c];
    for p in poly {
        let to_c = c - *p;
        let l = to_c.len();
        out.push(if l > 2.0 { *p + to_c / l } else { c });
    }
    for i in 0..=nu {
        for j in 0..=nv {
            let p = c + u * (u0 + (u1 - u0) * (i as f64 / nu as f64)) + v * (v0 + (v1 - v0) * (j as f64 / nv as f64));
            if inside(p) {
                out.push(p);
            }
        }
    }
    out
}

/// Is side `si` of brush `bi` certain to be invisible and untouchable from playable space?
///
/// A side is hidden only when *every* sample just outside it is either inside another opaque brush
/// (buried: exact test, independent of the voxel size, so narrow gaps between railings or trim keep
/// their faces) or in empty space the playable air provably cannot reach (an unreached, non-solid cell
/// with no air within a few cells). Anything uncertain stays visible.
pub(crate) fn face_hidden(fill: &Fill, index: &Index, brushes: &[Brush], alive: &[bool], bi: usize, si: usize) -> bool {
    let b = &brushes[bi];
    let pl = &b.planes[si];
    let poly = &b.geo.polys[si];
    if poly.len() < 3 || b.materials[si].to_ascii_lowercase().starts_with("tools/") {
        return false;
    }
    let g = &fill.grid;
    let reach = 3;
    for p in face_samples(pl, poly) {
        let q = p + pl.n * 0.5;
        if index.covered(brushes, alive, q, bi) {
            continue;
        }
        // a cell outside the grid is void: the fill sealed, so no air can be out there
        let mut c = g.cell_of(q);
        if fill.air.get(c) {
            return false;
        }
        if fill.solid.get(c) {
            // the voxel right at the face is marked solid by the brush itself (conservative rasterisation),
            // which says nothing about what the face looks at: look one and a half voxels further out
            c = g.cell_of(p + pl.n * (g.s * 1.5 + 0.5));
            if fill.solid.get(c) || fill.air.get(c) {
                return false;
            }
        }
        if fill.air.any_in_box((c.0 - reach, c.1 - reach, c.2 - reach), (c.0 + reach, c.1 + reach, c.2 + reach)) {
            return false;
        }
    }
    true
}

// ---------- pass 3: buried nodraw ----------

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
        if vmf.spawns().is_empty() {
            rep.notes.push("void pass skipped: no info_player_* entities found to seed the flood fill".into());
        } else {
            void_pass(vmf, &brushes, &mut alive, opts, &mut rep);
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
    fn any_in_box_agrees_with_cell_by_cell_lookup() {
        let mut c = Cells::default();
        let pts = [(0, 0, 0), (31, 31, 31), (32, 0, 5), (-1, -1, -1), (-33, 70, 12), (100, -40, 3), (7, 8, 9)];
        for p in pts {
            c.set(p);
        }
        for (lo, hi) in [((-3, -3, -3), (3, 3, 3)), ((30, 30, 30), (33, 33, 33)), ((-40, 60, 10), (-30, 80, 14)), ((8, 8, 8), (20, 20, 20)), ((90, -50, 0), (110, -30, 8)), ((200, 200, 200), (210, 210, 210)), ((5, 5, 5), (7, 8, 9))] {
            let mut want = false;
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        want |= c.get((x, y, z));
                    }
                }
            }
            assert_eq!(c.any_in_box(lo, hi), want, "{lo:?}..{hi:?}");
        }
    }

    #[test]
    fn sealed_map_cleans_expected_brushes() {
        let v = Vmf::parse(&run("")).unwrap();
        let r = analyze(&v, &Options::default());
        assert_eq!(r.count(Reason::Tumor), 2);
        // far brush, brush 500u behind the wall, and the nodraw filler buried in the floor (it has no
        // contact with playable air, so the void pass takes it before the buried pass sees it)
        assert_eq!(r.count(Reason::Void), 3);
        assert_eq!(r.count(Reason::Buried), 0);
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
        assert_eq!(r.count(Reason::Void), 3);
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

/// Result of the standalone face cull.
#[derive(Default, Debug)]
pub struct CullResult {
    /// Sides set to nodraw.
    pub faces: usize,
    /// Brushes that ended up all-nodraw with no contact with playable air, and were deleted.
    pub removed: usize,
    /// Voxel size the fill finally used (coarser than requested when the map only seals at a coarser size).
    pub voxel: f64,
}

/// Retexture every world side that provably nothing can see to nodraw, then delete brushes that are left
/// with nothing but nodraw faces and do not border playable air. Runs on its own fill so it can be used
/// after geometry was changed (the side indexes of a trimmed or split brush are different).
pub fn cull_faces(vmf: &mut Vmf, voxel: f64) -> Result<CullResult, String> {
    if vmf.spawns().is_empty() {
        return Err("face cull needs info_player_* spawns".into());
    }
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = fill_vmf(vmf, &brushes, &alive, voxel)?;
    let index = Index::new(&brushes, &alive, |b| b.blocking() && !b.disp && !b.see_through());
    let mut culled: Vec<(String, usize)> = Vec::new();
    let mut doomed: HashSet<String> = HashSet::new();
    for (i, b) in brushes.iter().enumerate() {
        if !b.world || b.disp || b.geo.faces < 4 {
            continue;
        }
        let mut hidden = vec![false; b.planes.len()];
        for si in 0..b.planes.len() {
            if face_hidden(&fill, &index, &brushes, &alive, i, si) {
                culled.push((b.id.clone(), si));
                hidden[si] = true;
            }
        }
        // would every side be nodraw/tool afterwards, and does it stay away from playable air?
        let all_dead = b.planes.iter().enumerate().all(|(si, _)| {
            hidden[si] || b.geo.polys[si].is_empty() || b.materials[si].eq_ignore_ascii_case(crate::vmf::NODRAW)
        });
        if all_dead && b.blocking() && !fill.touches_air(b) {
            doomed.insert(b.id.clone());
        }
    }
    let mut res = CullResult { voxel: fill.grid.s, ..CullResult::default() };
    for (id, si) in &culled {
        if !doomed.contains(id) {
            vmf.set_side_material(id, *si, "TOOLS/TOOLSNODRAW");
            res.faces += 1;
        }
    }
    res.removed = vmf.remove_world_solids(&doomed);
    Ok(res)
}

#[cfg(test)]
mod tests_robust {
    use super::*;

    fn solid(id: u32, lo: [f64; 3], hi: [f64; 3], mat: &str) -> String {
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
            s += &format!(
                "side\n{{\n\"id\" \"{}\"\n\"plane\" \"{} {} {}\"\n\"material\" \"{mat}\"\n\"uaxis\" \"[1 0 0 0] 0.25\"\n\"vaxis\" \"[0 -1 0 0] 0.25\"\n}}\n",
                id * 10 + k as u32, f(t[0]), f(t[1]), f(t[2])
            );
        }
        s + "}\n"
    }

    /// Sealed 512^3 room, 32-thick walls, spawn inside; `world` extra brushes, `ents` extra entities.
    fn room(world: &str, ents: &str) -> Vmf {
        room_with(&solid(13, [512., -32., 0.], [544., 544., 512.], "dev/w"), world, ents)
    }

    fn room_with(east: &str, world: &str, ents: &str) -> Vmf {
        let mut t = String::from("world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n");
        t += &solid(10, [-32., -32., -32.], [544., 544., 0.], "dev/floor");
        t += &solid(11, [-32., -32., 512.], [544., 544., 544.], "dev/ceil");
        t += &solid(12, [-32., -32., 0.], [0., 544., 512.], "dev/w");
        t += east;
        t += &solid(14, [0., -32., 0.], [512., 0., 512.], "dev/w");
        t += &solid(15, [0., 512., 0.], [512., 544., 512.], "dev/w");
        t += world;
        t += "}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"256 256 32\"\n}\n";
        t += ents;
        Vmf::parse(&t).unwrap()
    }

    fn removed(r: &Report, id: &str) -> bool {
        r.removed.iter().any(|(i, _)| i == id)
    }

    fn opts() -> Options {
        Options { voxel: 8.0, ..Options::default() }
    }

    #[test]
    fn brush_floating_just_outside_the_wall_is_void_not_kept_by_depth_spill() {
        // 16u of empty space between the wall and the brush: nothing inside can see it
        let v = room(&solid(20, [-120., 100., 0.], [-80., 200., 100.], "dev/ext"), "");
        let r = analyze(&v, &opts());
        assert!(removed(&r, "20"), "{:?}", r.removed);
    }

    #[test]
    fn nodraw_filler_glued_to_the_outside_of_a_wall_goes_but_visible_backing_stays() {
        let v = room(
            &(solid(21, [-96., 100., 0.], [-32., 200., 100.], "tools/toolsnodraw") + &solid(22, [-96., 300., 0.], [-32., 400., 100.], "dev/brick")),
            "",
        );
        let r = analyze(&v, &opts());
        assert!(removed(&r, "21"), "nodraw filler is invisible and untouchable");
        assert!(!removed(&r, "22"), "visible brush within wall depth is kept");
    }

    #[test]
    fn nodraw_invisible_wall_that_borders_playable_air_is_kept() {
        let v = room(&solid(23, [100., 100., 0.], [110., 400., 200.], "tools/toolsnodraw"), "");
        let r = analyze(&v, &opts());
        assert!(!removed(&r, "23"), "players collide with it");
    }

    #[test]
    fn scenery_seen_through_a_window_is_kept() {
        // east wall with a glass window; a building stands outside inside a sealed sky box
        let mut east = solid(50, [512., -32., 0.], [544., 100., 512.], "dev/w");
        east += &solid(51, [512., 400., 0.], [544., 544., 512.], "dev/w");
        east += &solid(52, [512., 100., 0.], [544., 400., 100.], "dev/w");
        east += &solid(53, [512., 100., 400.], [544., 400., 512.], "dev/w");
        east += &solid(54, [512., 100., 100.], [528., 400., 400.], "glass/glasswindow001a");
        let mut w = solid(31, [700., 100., 0.], [900., 400., 300.], "dev/building");
        w += &solid(40, [-200., -200., -200.], [1200., 1200., -168.], "tools/toolsskybox");
        w += &solid(41, [-200., -200., 900.], [1200., 1200., 932.], "tools/toolsskybox");
        w += &solid(42, [-200., -200., -168.], [-168., 1200., 900.], "tools/toolsskybox");
        w += &solid(43, [1168., -200., -168.], [1200., 1200., 900.], "tools/toolsskybox");
        w += &solid(44, [-168., -200., -168.], [1168., -168., 900.], "tools/toolsskybox");
        w += &solid(45, [-168., 1168., -168.], [1168., 1200., 900.], "tools/toolsskybox");
        let v = room_with(&east, &w, "");
        let r = analyze(&v, &opts());
        assert!(!removed(&r, "31"), "building behind glass is visible and must stay: {:?} {:?}", r.removed, r.notes);
        // same map with the window bricked up: the building really is unreachable void? (it is inside the
        // sealed sky box but nothing can see it)
        let bricked = east.replace("glass/glasswindow001a", "dev/w");
        let r2 = analyze(&room_with(&bricked, &w, ""), &opts());
        assert!(removed(&r2, "31"), "{:?}", r2.removed);
    }

    #[test]
    fn pocket_reached_only_by_a_trigger_is_kept_when_an_entity_marks_it() {
        // second sealed room 2000u away with no spawn or teleport destination in it, but a light and a prop
        let x0 = 2000.0;
        let mut w = String::new();
        w += &solid(60, [x0 - 32., -32., -32.], [x0 + 544., 544., 0.], "dev/floor");
        w += &solid(61, [x0 - 32., -32., 512.], [x0 + 544., 544., 544.], "dev/ceil");
        w += &solid(62, [x0 - 32., -32., 0.], [x0, 544., 512.], "dev/w");
        w += &solid(63, [x0 + 512., -32., 0.], [x0 + 544., 544., 512.], "dev/w");
        w += &solid(64, [x0, -32., 0.], [x0 + 512., 0., 512.], "dev/w");
        w += &solid(65, [x0, 512., 0.], [x0 + 512., 544., 512.], "dev/w");
        let lit = "entity\n{\n\"id\" \"9\"\n\"classname\" \"light\"\n\"origin\" \"2256 256 400\"\n}\n";
        let with = analyze(&room(&w, lit), &opts());
        let without = analyze(&room(&w, ""), &opts());
        for id in ["60", "61", "62", "63", "64", "65"] {
            assert!(!removed(&with, id), "{id} must stay when a light marks the room: {:?}", with.removed);
        }
        assert!(removed(&without, "60"), "unmarked, unreachable room is void");
    }

    #[test]
    fn entity_outside_the_map_does_not_open_the_void() {
        let stray = "entity\n{\n\"id\" \"9\"\n\"classname\" \"prop_static\"\n\"origin\" \"-300 -300 300\"\n}\n";
        let v = room(&solid(20, [-600., 0., 0.], [-500., 100., 100.], "dev/ext"), stray);
        let r = analyze(&v, &opts());
        assert!(removed(&r, "20"), "{:?} {:?}", r.removed, r.notes);
    }

    #[test]
    fn narrow_gap_faces_are_not_culled_but_buried_ones_are() {
        // two railing bars 4u apart: the faces that look into the gap are visible from above
        let bars = solid(70, [100., 100., 0.], [104., 300., 60.], "dev/bar") + &solid(71, [108., 100., 0.], [112., 300., 60.], "dev/bar");
        let mut v = room(&bars, "");
        let res = cull_faces(&mut v, 4.0).unwrap();
        let bs = v.brushes();
        for id in ["70", "71"] {
            let b = bs.iter().find(|b| b.id == id).unwrap();
            let nd = b.materials.iter().filter(|m| m.eq_ignore_ascii_case("tools/toolsnodraw")).count();
            // only the bottom (resting on the floor) may be hidden
            assert!(nd <= 1, "bar {id}: {:?}", b.materials);
        }
        // the floor's underside and the walls' outer faces are buried / unreachable -> hidden
        assert!(res.faces >= 3, "{res:?}");
    }

    /// Six brushes forming a hollow box with a `side`-wide cubic cavity, centred at `c`.
    fn hollow(id: u32, c: [f64; 3], side: f64) -> String {
        let (h, t) = (side / 2.0, 16.0);
        let (lo, hi) = ([c[0] - h, c[1] - h, c[2] - h], [c[0] + h, c[1] + h, c[2] + h]);
        solid(id, [lo[0] - t, lo[1] - t, lo[2] - t], [hi[0] + t, hi[1] + t, lo[2]], "dev/lamp")
            + &solid(id + 1, [lo[0] - t, lo[1] - t, hi[2]], [hi[0] + t, hi[1] + t, hi[2] + t], "dev/lamp")
            + &solid(id + 2, [lo[0] - t, lo[1] - t, lo[2]], [lo[0], hi[1] + t, hi[2]], "dev/lamp")
            + &solid(id + 3, [hi[0], lo[1] - t, lo[2]], [hi[0] + t, hi[1] + t, hi[2]], "dev/lamp")
            + &solid(id + 4, [lo[0], lo[1] - t, lo[2]], [hi[0], lo[1], hi[2]], "dev/lamp")
            + &solid(id + 5, [lo[0], hi[1], lo[2]], [hi[0], hi[1] + t, hi[2]], "dev/lamp")
    }

    fn pockets(v: &Vmf) -> (usize, usize) {
        let brushes = v.brushes();
        let alive = vec![true; brushes.len()];
        let f = fill_vmf(v, &brushes, &alive, 8.0).unwrap();
        (f.extra_accepted, f.extra_rejected)
    }

    #[test]
    fn sealed_hollow_too_small_for_a_player_is_not_playable_even_with_a_light_in_it() {
        // a lamp housing: 64u cavity hanging in the room with a light inside
        let lit = "entity\n{\n\"id\" \"9\"\n\"classname\" \"light\"\n\"origin\" \"232 232 232\"\n}\n";
        let (acc, rej) = pockets(&room(&hollow(200, [232., 232., 232.], 64.0), lit));
        assert_eq!((acc, rej), (0, 1), "lamp housing must be rejected");
    }

    #[test]
    fn sealed_hollow_big_enough_for_a_player_is_still_trusted() {
        let lit = "entity\n{\n\"id\" \"9\"\n\"classname\" \"light\"\n\"origin\" \"232 232 232\"\n}\n";
        let (acc, rej) = pockets(&room(&hollow(200, [232., 232., 232.], 160.0), lit));
        assert_eq!((acc, rej), (1, 0), "a 160u sealed room with a light stays playable");
    }

    #[test]
    fn a_crack_that_only_leaks_at_a_fine_voxel_size_still_culls_at_a_coarser_one() {
        // east wall split by a 6u crack: open at voxel 4 (the crack is wider than a cell), closed at 8
        let east = solid(13, [512., -32., 0.], [544., 250., 512.], "dev/w") + &solid(16, [512., 256., 0.], [544., 544., 512.], "dev/w");
        let mut v = room_with(&east, "", "");
        let res = cull_faces(&mut v, 4.0).expect("face cull must not give up on a hairline crack");
        assert!(res.voxel > 4.0, "{res:?}");
    }

    #[test]
    fn a_real_leak_is_still_an_error_at_every_voxel_size() {
        let east = solid(13, [512., -32., 0.], [544., 200., 512.], "dev/w") + &solid(16, [512., 300., 0.], [544., 544., 512.], "dev/w");
        let mut v = room_with(&east, "", "");
        assert!(cull_faces(&mut v, 4.0).is_err());
    }

    /// A cell like the ones in a cage wall: solid on five sides, the sixth is two bars with a slit between them.
    /// A slit of 8u is sealed at voxel 8 (the pocket test then sees a sealed hollow) but open at 4u.
    fn caged_cell(id: u32, c: [f64; 3], side: f64, gap: f64) -> String {
        let (h, t) = (side / 2.0, 16.0);
        let (lo, hi) = ([c[0] - h, c[1] - h, c[2] - h], [c[0] + h, c[1] + h, c[2] + h]);
        let mut s = solid(id, [lo[0] - t, lo[1] - t, lo[2] - t], [hi[0] + t, hi[1] + t, lo[2]], "dev/rock")
            + &solid(id + 1, [lo[0] - t, lo[1] - t, hi[2]], [hi[0] + t, hi[1] + t, hi[2] + t], "dev/rock")
            + &solid(id + 2, [lo[0] - t, lo[1] - t, lo[2]], [lo[0], hi[1] + t, hi[2]], "dev/rock")
            + &solid(id + 3, [hi[0], lo[1] - t, lo[2]], [hi[0] + t, hi[1] + t, hi[2]], "dev/rock")
            + &solid(id + 4, [lo[0], hi[1], lo[2]], [hi[0], hi[1] + t, hi[2]], "dev/rock");
        // the sixth side: two bars with a slit of `gap` units between them
        s += &solid(id + 10, [lo[0], lo[1] - t, lo[2]], [c[0] - gap / 2.0, lo[1], hi[2]], "dev/metal_slats");
        s += &solid(id + 11, [c[0] + gap / 2.0, lo[1] - t, lo[2]], [hi[0], lo[1], hi[2]], "dev/metal_slats");
        s
    }

    #[test]
    fn a_small_cell_behind_bars_is_kept_but_a_sealed_lamp_housing_is_not() {
        let lit = "entity\n{\n\"id\" \"9\"\n\"classname\" \"light\"\n\"origin\" \"232 232 232\"\n}\n";
        let (acc, rej) = pockets(&room(&caged_cell(200, [232., 232., 232.], 64.0, 8.0), lit));
        assert_eq!((acc, rej), (1, 0), "a cell whose bars leak at 4u is open to the room and must stay playable");
        let (acc, rej) = pockets(&room(&hollow(200, [232., 232., 232.], 64.0), lit));
        assert_eq!((acc, rej), (0, 1), "the same cell with a solid front is a lamp housing");
    }
}
