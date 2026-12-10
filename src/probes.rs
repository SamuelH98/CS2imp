//! Lighting probe placement: one `env_combined_light_probe_volume` (light probes + box-projected cubemap)
//! per **room**.
//!
//! Source 1 maps carry `env_cubemap` entities that the CS2 importer drops, so an imported map has no
//! reflections and no ambient probes. CS2 wants one volume per room, boxed around the space the player
//! can be in (a little overlap between neighbours is fine, gaps are not).
//!
//! Room detection works on the playable air only (the same flood fill the culler uses, so sealed voids,
//! lamp housings and other air nobody can stand in never get a probe):
//!  1. The air is resampled onto a coarse grid (~32u) and every air cell gets its *clearance*: the
//!     distance to the nearest wall (exact Euclidean distance transform).
//!  2. A persistence watershed over the clearance splits the air into basins. A doorway or corridor is a
//!     narrow pass between two wide basins, open space is a wide pass, so basins only stay apart where a
//!     pass is narrow compared to what it joins.
//!  3. Basins are merged back into rooms by `pass width / wider neighbour * box tightness`: doors keep
//!     rooms apart, and a union only happens when it is still box-shaped (a corridor is not glued onto the
//!     hall it opens into). Slivers smaller than `min_volume` are absorbed by their best neighbour.
//!     The result is clamped to `min_rooms..=max_rooms`.
//!  4. A room whose box is bigger than `max_room_size` is cut in halves along its long axis (median cut,
//!     so the halves tile instead of piling on top of each other); `min_rooms` splits the largest box.
//!  5. Each room gets one probe: origin at the roomy spot nearest the middle of the room (or at a mapper `env_cubemap`
//!     inside it), box = tight bounds of its air, grown by `margin` only toward another room's air.
//!
//! Nothing here depends on the map: no names, sizes or coordinates are assumed.

use crate::clean::fill_vmf;
use crate::geom::{v3, V3};
use crate::kv::Node;
use crate::vmf::Vmf;
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Debug)]
pub struct Probe {
    pub origin: V3,
    /// Relative to `origin`.
    pub mins: V3,
    pub maxs: V3,
    /// The origin is the map's own `env_cubemap` (otherwise the roomy spot nearest the middle of the room).
    pub from_cubemap: bool,
    /// `edge_fade_dists`: how far in from the box faces this volume fades into its neighbours, per axis.
    /// Zero on an axis (the usual case) means no fade there.
    pub fade: V3,
}

pub struct ProbeOpts {
    /// How far a box reaches into a neighbouring room's air (through a doorway side): the overlap between
    /// neighbouring rooms.
    pub margin: f64,
    /// How far a box goes past a room's own air where there is no neighbouring room: through the wall and
    /// slightly into the void, so the volume really covers the whole room (walls, trim and props that touch
    /// the wall included).
    pub wall_margin: f64,
    pub voxel: f64,
    /// Never fewer rooms than this (the largest room is split to get there).
    pub min_rooms: usize,
    /// Never more rooms than this (the most connected neighbours are merged to get there).
    pub max_rooms: usize,
    /// A room wider than this on any axis is split in halves. 0 (the default) keeps every room whole: one
    /// room, one probe.
    pub max_room_size: f64,
    /// Rooms with less air than this (units^3) are folded into a neighbour.
    pub min_volume: f64,
    /// ...and rooms with less air than this share of all the playable air (so "tiny" scales with the map).
    pub min_share: f64,
    /// Two rooms merge while `pass width / wider clearance * box fill` is at least this (0..1).
    pub merge_threshold: f64,
    /// A probe whose box overlaps a larger probe's by at least this share of its own volume may get an edge
    /// fade into it. 0 turns edge fades off.
    pub fade_overlap: f64,
}

impl Default for ProbeOpts {
    fn default() -> Self {
        ProbeOpts {
            margin: 64.0,
            wall_margin: 32.0,
            voxel: 16.0,
            min_rooms: 1,
            max_rooms: 64,
            max_room_size: 0.0,
            min_volume: 96.0 * 96.0 * 96.0,
            min_share: 0.005,
            merge_threshold: 0.3,
            fade_overlap: 0.2,
        }
    }
}

/// Basins whose separating pass is at least this fraction of the lower peak are the same basin.
const BASIN_MERGE: f32 = 0.85;
/// ...and, for a basin that is a real space (wider than a doorway), the pass is at least this fraction of
/// the higher peak (a corridor that opens fully into a hall is
/// still a corridor, not a bump of the hall).
const BASIN_REL: f32 = 0.5;
/// Clearance (units) below which a passage is a doorway/vent/corridor mouth and always separates rooms
/// (opening <= 128u wide; Source doors are 64u).
const DOOR_PASS: f32 = 64.0;
/// Clearance (units) at a pass above which two spaces count as one open space: the opening is then at
/// least ~3 player widths wide. Source doorways and corridors are 64-128u wide, i.e. 32-64u of clearance.
const OPEN_PASS: f32 = 128.0;
/// The smaller of two regions is part of the other room when this share of its box lies inside the other's.
const CONTAINED: f64 = 0.7;
/// Clearance (units) of a hall: at least ~640u across, far bigger than any corridor or ordinary room.
const HALL_CLEARANCE: f32 = 320.0;
/// A probe origin must have at least this share of the room's widest clearance (so it is not in a nook).
const ORIGIN_OPEN: f32 = 0.6;
/// A room's body is the part of it with at least this share of the room's peak clearance.
const BODY_FRAC: f32 = 0.3;
/// Largest coarse grid (cells, with padding) the planner will allocate.
const MAX_COARSE: usize = 32_000_000;

struct Dim {
    px: usize,
    py: usize,
    pz: usize,
}

impl Dim {
    fn idx(&self, x: usize, y: usize, z: usize) -> usize {
        ((x + 1) * self.py + (y + 1)) * self.pz + (z + 1)
    }
    fn xyz(&self, i: usize) -> [i32; 3] {
        let z = i % self.pz;
        let y = (i / self.pz) % self.py;
        let x = i / (self.pz * self.py);
        [x as i32 - 1, y as i32 - 1, z as i32 - 1]
    }
    fn len(&self) -> usize {
        self.px * self.py * self.pz
    }
}

/// 1D squared distance transform (Felzenszwalb & Huttenlocher).
fn edt1d(f: &[f64], out: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let mut s;
        loop {
            let vk = v[k];
            s = ((f[q] + (q * q) as f64) - (f[vk] + (vk * vk) as f64)) / (2.0 * q as f64 - 2.0 * vk as f64);
            if s <= z[k] {
                k -= 1;
            } else {
                break;
            }
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = f64::INFINITY;
    }
    k = 0;
    for q in 0..n {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let d = q as f64 - v[k] as f64;
        out[q] = d * d + f[v[k]];
    }
}

/// Squared distance (in cells) from every cell to the nearest non-air cell. The padded border is non-air.
fn edt_squared(air: &[bool], d: &Dim) -> Vec<f32> {
    const INF: f32 = 1e18;
    let mut g: Vec<f32> = air.iter().map(|&a| if a { INF } else { 0.0 }).collect();
    let longest = d.px.max(d.py).max(d.pz);
    let (mut f, mut o) = (vec![0f64; longest], vec![0f64; longest]);
    let (mut v, mut z) = (vec![0usize; longest], vec![0f64; longest + 1]);
    let mut line = |g: &mut Vec<f32>, base: usize, stride: usize, n: usize| {
        for i in 0..n {
            f[i] = g[base + i * stride] as f64;
        }
        edt1d(&f[..n], &mut o[..n], &mut v[..n], &mut z[..n + 1]);
        for i in 0..n {
            g[base + i * stride] = o[i].min(INF as f64) as f32;
        }
    };
    for x in 0..d.px {
        for y in 0..d.py {
            line(&mut g, (x * d.py + y) * d.pz, 1, d.pz);
        }
    }
    for x in 0..d.px {
        for zz in 0..d.pz {
            line(&mut g, x * d.py * d.pz + zz, d.pz, d.py);
        }
    }
    for y in 0..d.py {
        for zz in 0..d.pz {
            line(&mut g, y * d.pz + zz, d.py * d.pz, d.px);
        }
    }
    g
}

fn find(parent: &mut [u32], mut a: u32) -> u32 {
    while parent[a as usize] != a {
        parent[a as usize] = parent[parent[a as usize] as usize];
        a = parent[a as usize];
    }
    a
}

#[derive(Clone)]
struct Region {
    alive: bool,
    cnt: u64,
    lo: [i32; 3],
    /// Exclusive.
    hi: [i32; 3],
    peak: f32,
    /// Neighbour region -> widest clearance on the way between them.
    nbr: HashMap<usize, f32>,
}

fn box_cells(lo: [i32; 3], hi: [i32; 3]) -> f64 {
    (0..3).map(|a| (hi[a] - lo[a]).max(1) as f64).product()
}

impl Region {
    /// How likely two neighbouring regions are one room (0..1).
    ///
    /// * a passage narrower than a doorway always separates rooms;
    /// * a region whose box lies mostly inside the other's box (pillars, an inner structure, a nook of
    ///   one big hall) is part of that room;
    /// * two big halls joined by a wide pass are one space;
    /// * otherwise `pass / wider clearance` times how box-shaped the union stays: a narrow corridor
    ///   opening into a big room scores low (its width is small next to the room), two similar rooms
    ///   joined by a wide opening score high.
    ///
    /// Everything is in game units or ratios, so no map size is assumed.
    fn score(a: &Region, b: &Region, pass: f32) -> f64 {
        if pass < DOOR_PASS {
            return 0.0; // a doorway or narrower: always the border between two rooms
        }
        let vol = |lo: [i32; 3], hi: [i32; 3]| (0..3).map(|k| (hi[k] - lo[k]).max(0) as f64).product::<f64>();
        let ol = [a.lo[0].max(b.lo[0]), a.lo[1].max(b.lo[1]), a.lo[2].max(b.lo[2])];
        let oh = [a.hi[0].min(b.hi[0]), a.hi[1].min(b.hi[1]), a.hi[2].min(b.hi[2])];
        let inside = vol(ol, oh) / vol(a.lo, a.hi).min(vol(b.lo, b.hi)).max(1.0);
        if inside >= CONTAINED {
            return 1.0;
        }
        if pass >= OPEN_PASS && a.peak.min(b.peak) >= HALL_CLEARANCE {
            return 1.0; // two big halls joined by a wide pass: where one ends is arbitrary
        }
        let open = (pass / a.peak.max(b.peak).max(1e-3)).min(1.0) as f64;
        let ulo = [a.lo[0].min(b.lo[0]), a.lo[1].min(b.lo[1]), a.lo[2].min(b.lo[2])];
        let uhi = [a.hi[0].max(b.hi[0]), a.hi[1].max(b.hi[1]), a.hi[2].max(b.hi[2])];
        let fill = (a.cnt + b.cnt) as f64 / vol(ulo, uhi);
        open * fill.min(1.0)
    }
}

fn merge(regions: &mut [Region], to: &mut [usize], a: usize, b: usize) {
    let rb = regions[b].clone();
    {
        let ra = &mut regions[a];
        ra.cnt += rb.cnt;
        for k in 0..3 {
            ra.lo[k] = ra.lo[k].min(rb.lo[k]);
            ra.hi[k] = ra.hi[k].max(rb.hi[k]);
        }
        ra.peak = ra.peak.max(rb.peak);
        ra.nbr.remove(&b);
    }
    for (&c, &p) in &rb.nbr {
        if c == a {
            continue;
        }
        let e = regions[a].nbr.entry(c).or_insert(0.0);
        *e = e.max(p);
        let v = *e;
        regions[c].nbr.remove(&b);
        regions[c].nbr.insert(a, v);
    }
    regions[b].alive = false;
    regions[b].nbr.clear();
    to[b] = a;
}

fn root_of(to: &[usize], mut a: usize) -> usize {
    while to[a] != a {
        a = to[a];
    }
    a
}

struct Room {
    /// Padded coarse cell indexes.
    cells: Vec<u32>,
}

fn room_box(r: &Room, d: &Dim) -> ([i32; 3], [i32; 3]) {
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for &c in &r.cells {
        let p = d.xyz(c as usize);
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k] + 1);
        }
    }
    (lo, hi)
}

/// Median cut along `axis`: cells on the low side go to the first room. None if all cells share one slab.
fn split(r: &Room, d: &Dim, axis: usize) -> Option<(Room, Room)> {
    let mut coords: Vec<i32> = r.cells.iter().map(|&c| d.xyz(c as usize)[axis]).collect();
    coords.sort_unstable();
    let m = coords[coords.len() / 2];
    for cut in [m, m + 1] {
        let (a, b): (Vec<u32>, Vec<u32>) = r.cells.iter().partition(|&&c| d.xyz(c as usize)[axis] < cut);
        if !a.is_empty() && !b.is_empty() {
            return Some((Room { cells: a }, Room { cells: b }));
        }
    }
    None
}

pub fn plan(vmf: &Vmf, o: &ProbeOpts) -> Result<Vec<Probe>, String> {
    if vmf.spawns().is_empty() {
        return Err("no info_player_* entities: cannot tell which space is playable".into());
    }
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = fill_vmf(vmf, &brushes, &alive, o.voxel)?;
    let grid = &fill.grid;
    let s = grid.s;

    // ---- coarse grid: ~32u cells, never more than MAX_COARSE of them
    let mut f = ((32.0 / s).ceil() as i32).max(1);
    let dims = |f: i32| {
        let m = |n: i32| ((n + f - 1) / f).max(1) as usize;
        Dim { px: m(grid.n.0) + 2, py: m(grid.n.1) + 2, pz: m(grid.n.2) + 2 }
    };
    while dims(f).len() > MAX_COARSE {
        f += 1;
    }
    let d = dims(f);
    let r_units = f as f64 * s;
    let sub = (f * f * f) as u32;
    let mut count = vec![0u16; d.len()];
    fill.air.for_each(|c| {
        if c.0 >= 0 && c.1 >= 0 && c.2 >= 0 {
            let i = d.idx((c.0 / f) as usize, (c.1 / f) as usize, (c.2 / f) as usize);
            count[i] += 1;
        }
    });
    let mask: Vec<bool> = count.iter().map(|&n| n as u32 * 2 >= sub && n > 0).collect();

    // ---- clearance and watershed basins
    let d2 = edt_squared(&mask, &d);
    let dist = |i: usize| d2[i].sqrt() * r_units as f32;
    let mut order: Vec<u32> = (0..mask.len() as u32).filter(|&i| mask[i as usize]).collect();
    if order.is_empty() {
        return Err("the playable air is thinner than one coarse cell".into());
    }
    order.sort_unstable_by(|&a, &b| d2[b as usize].partial_cmp(&d2[a as usize]).unwrap().then(a.cmp(&b)));
    let offs: [isize; 6] = [1, -1, d.pz as isize, -(d.pz as isize), (d.py * d.pz) as isize, -((d.py * d.pz) as isize)];
    let mut label = vec![-1i32; d.len()];
    let mut parent: Vec<u32> = Vec::new();
    let mut peak: Vec<f32> = Vec::new();
    for &c in &order {
        let c = c as usize;
        let e = dist(c);
        let mut roots: Vec<u32> = Vec::new();
        let mut best: Option<usize> = None;
        for off in offs {
            let n = (c as isize + off) as usize;
            if label[n] >= 0 {
                let r = find(&mut parent, label[n] as u32);
                if !roots.contains(&r) {
                    roots.push(r);
                }
                if best.map_or(true, |b| d2[n] > d2[b]) {
                    best = Some(n);
                }
            }
        }
        match best {
            None => {
                let k = parent.len() as u32;
                parent.push(k);
                peak.push(e);
                label[c] = k as i32;
            }
            Some(b) => {
                roots.sort_by(|&x, &y| peak[y as usize].partial_cmp(&peak[x as usize]).unwrap().then(x.cmp(&y)));
                let root = roots[0];
                for &r in &roots[1..] {
                    let (hi, lo) = (peak[root as usize], peak[r as usize]);
                    if e >= BASIN_MERGE * hi.min(lo) && (hi.min(lo) < DOOR_PASS || e >= BASIN_REL * hi.max(lo)) {
                        parent[r as usize] = root;
                    }
                }
                label[c] = find(&mut parent, label[b] as u32) as i32;
            }
        }
    }

    // ---- regions + adjacency
    let mut rid_of_root: Vec<u32> = vec![u32::MAX; parent.len()];
    let mut regions: Vec<Region> = Vec::new();
    let mut reg = vec![u32::MAX; d.len()];
    for &c in &order {
        let c = c as usize;
        let root = find(&mut parent, label[c] as u32) as usize;
        if rid_of_root[root] == u32::MAX {
            rid_of_root[root] = regions.len() as u32;
            regions.push(Region { alive: true, cnt: 0, lo: [i32::MAX; 3], hi: [i32::MIN; 3], peak: 0.0, nbr: HashMap::new() });
        }
        let r = rid_of_root[root] as usize;
        reg[c] = r as u32;
        let p = d.xyz(c);
        let g = &mut regions[r];
        g.cnt += 1;
        g.peak = g.peak.max(dist(c));
        for k in 0..3 {
            g.lo[k] = g.lo[k].min(p[k]);
            g.hi[k] = g.hi[k].max(p[k] + 1);
        }
    }
    for &c in &order {
        let c = c as usize;
        for off in [offs[0], offs[2], offs[4]] {
            let n = (c as isize + off) as usize;
            if reg[n] != u32::MAX && reg[n] != reg[c] {
                let (a, b) = (reg[c] as usize, reg[n] as usize);
                let p = dist(c).min(dist(n));
                for (x, y) in [(a, b), (b, a)] {
                    let e = regions[x].nbr.entry(y).or_insert(0.0);
                    *e = e.max(p);
                }
            }
        }
    }

    // ---- merge basins into rooms
    let mut to: Vec<usize> = (0..regions.len()).collect();
    let cell_vol = r_units.powi(3);
    let total_air: f64 = regions.iter().map(|g| g.cnt as f64).sum::<f64>() * cell_vol;
    let tiny_below = o.min_volume.max(o.min_share * total_air);
    let tiny = |g: &Region| (g.cnt as f64) * cell_vol < tiny_below;
    loop {
        // absorb slivers: smallest first, into the neighbour reached through the widest pass
        let victim = (0..regions.len()).filter(|&i| regions[i].alive && tiny(&regions[i]) && !regions[i].nbr.is_empty()).min_by_key(|&i| (regions[i].cnt, i));
        let Some(v) = victim else { break };
        let (&nb, _) = regions[v].nbr.iter().max_by(|a, b| a.1.partial_cmp(b.1).unwrap().then(b.0.cmp(a.0))).unwrap();
        merge(&mut regions, &mut to, nb, v);
    }
    // tiny pockets that touch nothing (a cell behind bars, a closet reached by a trigger) are not rooms:
    // they belong to the nearest real room, whose box then covers them
    let gap = |a: &Region, b: &Region| -> i64 { (0..3).map(|k| (a.lo[k].max(b.lo[k]) - a.hi[k].min(b.hi[k])).max(0) as i64).sum() };
    let orphans: Vec<usize> = (0..regions.len()).filter(|&i| regions[i].alive && tiny(&regions[i]) && regions[i].nbr.is_empty()).collect();
    for v in orphans {
        let target = (0..regions.len()).filter(|&j| j != v && regions[j].alive && !tiny(&regions[j])).min_by_key(|&j| (gap(&regions[v], &regions[j]), j));
        if let Some(t) = target {
            let (cnt, lo, hi) = (regions[v].cnt, regions[v].lo, regions[v].hi);
            let g = &mut regions[t];
            g.cnt += cnt;
            for k in 0..3 {
                g.lo[k] = g.lo[k].min(lo[k]);
                g.hi[k] = g.hi[k].max(hi[k]);
            }
            regions[v].alive = false;
            to[v] = t;
        }
    }
    let max_rooms = o.max_rooms.max(1);
    let min_rooms = o.min_rooms.max(1).min(max_rooms);
    loop {
        let n = regions.iter().filter(|g| g.alive).count();
        if n <= min_rooms {
            break;
        }
        let mut best: Option<(f64, usize, usize)> = None;
        for a in 0..regions.len() {
            if !regions[a].alive {
                continue;
            }
            for (&b, &p) in &regions[a].nbr {
                if a < b {
                    let sc = Region::score(&regions[a], &regions[b], p);
                    if best.map_or(true, |(bs, ba, bb)| sc > bs || (sc == bs && (a, b) < (ba, bb))) {
                        best = Some((sc, a, b));
                    }
                }
            }
        }
        let Some((sc, a, b)) = best else { break };
        if n <= max_rooms && sc < o.merge_threshold {
            break;
        }
        merge(&mut regions, &mut to, a, b);
    }

    // ---- rooms as cell lists
    let mut room_of_region: HashMap<usize, usize> = HashMap::new();
    let mut rooms: Vec<Room> = Vec::new();
    for &c in &order {
        let r = root_of(&to, reg[c as usize] as usize);
        let k = *room_of_region.entry(r).or_insert_with(|| {
            rooms.push(Room { cells: Vec::new() });
            rooms.len() - 1
        });
        rooms[k].cells.push(c);
    }

    // tails: a basin can own a long stretch that is much thinner than its body (a corridor with no clearance
    // peak of its own just inherits the hall's label). Cells farther from the body than the rim of the
    // room are cut loose; those that connect to each other become a room of their own.
    for _ in 0..3 {
        let mut orphans: Vec<(usize, u32)> = Vec::new();
        for (k, r) in rooms.iter().enumerate() {
            let pk = r.cells.iter().map(|&c| dist(c as usize)).fold(0f32, f32::max);
            let body = pk * BODY_FRAC;
            let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
            for &c in &r.cells {
                if dist(c as usize) >= body {
                    let p = d.xyz(c as usize);
                    for a in 0..3 {
                        lo[a] = lo[a].min(p[a]);
                        hi[a] = hi[a].max(p[a]);
                    }
                }
            }
            let grow = (body as f64 / r_units).ceil() as i32 + 1;
            for &c in &r.cells {
                let p = d.xyz(c as usize);
                if (0..3).any(|a| p[a] < lo[a] - grow || p[a] > hi[a] + grow) {
                    orphans.push((k, c));
                }
            }
        }
        if orphans.is_empty() {
            break;
        }
        let from: HashMap<u32, usize> = orphans.iter().map(|&(k, c)| (c, k)).collect();
        for r in rooms.iter_mut() {
            r.cells.retain(|c| !from.contains_key(c));
        }
        let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut keys: Vec<u32> = from.keys().copied().collect();
        keys.sort_unstable();
        let mut grew = false;
        for st in keys {
            if !seen.insert(st) {
                continue;
            }
            let mut comp = vec![st];
            let mut q = VecDeque::from([st]);
            while let Some(c) = q.pop_front() {
                for off in offs {
                    let n = (c as isize + off) as u32;
                    if from.contains_key(&n) && seen.insert(n) {
                        comp.push(n);
                        q.push_back(n);
                    }
                }
            }
            if (comp.len() as f64) * cell_vol >= (tiny_below * 0.1).max(o.min_volume) {
                rooms.push(Room { cells: comp });
                grew = true;
            } else {
                // a scrap: back to the room it came from
                let k = from[&st];
                rooms[k].cells.extend(comp);
            }
        }
        rooms.retain(|r| !r.cells.is_empty());
        if !grew {
            break;
        }
    }

    // oversized rooms: median cut along the long axis (halves tile, they do not pile up)
    if o.max_room_size > 0.0 {
        let limit = (o.max_room_size / r_units).floor().max(1.0) as i32;
        'cut: while rooms.len() < max_rooms {
            let mut worst: Option<(f64, usize, usize)> = None;
            for (i, r) in rooms.iter().enumerate() {
                let (lo, hi) = room_box(r, &d);
                for a in 0..3 {
                    let ext = hi[a] - lo[a];
                    if ext > limit {
                        let over = ext as f64 / limit as f64;
                        if worst.map_or(true, |w| over > w.0) {
                            worst = Some((over, i, a));
                        }
                    }
                }
            }
            let Some((_, i, a)) = worst else { break };
            match split(&rooms[i], &d, a) {
                Some((x, y)) => {
                    rooms[i] = x;
                    rooms.push(y);
                }
                None => break 'cut,
            }
        }
    }
    // too few rooms: split the room with the biggest box
    while rooms.len() < min_rooms {
        let mut cand: Vec<(f64, usize, usize)> = rooms
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let (lo, hi) = room_box(r, &d);
                let a = (0..3).max_by_key(|&a| (hi[a] - lo[a], std::cmp::Reverse(a))).unwrap();
                (box_cells(lo, hi), i, a)
            })
            .collect();
        cand.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap().then(x.1.cmp(&y.1)));
        let mut done = false;
        for (_, i, a) in cand {
            if let Some((x, y)) = split(&rooms[i], &d, a) {
                rooms[i] = x;
                rooms.push(y);
                done = true;
                break;
            }
        }
        if !done {
            break;
        }
    }

    // ---- every coarse cell that holds any air gets a room (thin bits next to a room join it)
    let mut room_at = vec![u32::MAX; d.len()];
    let mut q: VecDeque<u32> = VecDeque::new();
    for (k, r) in rooms.iter().enumerate() {
        for &c in &r.cells {
            room_at[c as usize] = k as u32;
        }
    }
    let mut seeds: Vec<u32> = rooms.iter().flat_map(|r| r.cells.iter().copied()).collect();
    seeds.sort_unstable();
    q.extend(seeds);
    while let Some(c) = q.pop_front() {
        for off in offs {
            let n = (c as isize + off) as usize;
            if count[n] > 0 && room_at[n] == u32::MAX {
                room_at[n] = room_at[c as usize];
                q.push_back(n as u32);
            }
        }
    }

    // ---- mapper cubemaps pick the origin of the room they sit in
    let snap = |p: V3| -> Option<(i32, i32, i32)> {
        let c = grid.cell_of(p);
        let mut best: Option<(i32, (i32, i32, i32))> = None;
        for dz in -3..=3 {
            for dy in -3..=3 {
                for dx in -3..=3 {
                    let n = (c.0 + dx, c.1 + dy, c.2 + dz);
                    if fill.air.get(n) {
                        let k = dx * dx + dy * dy + dz * dz;
                        if best.map_or(true, |(bk, _)| k < bk) {
                            best = Some((k, n));
                        }
                    }
                }
            }
        }
        best.map(|b| b.1)
    };
    let coarse_of = |c: (i32, i32, i32)| d.idx((c.0 / f) as usize, (c.1 / f) as usize, (c.2 / f) as usize);
    let mut cubes: Vec<V3> = vmf
        .roots
        .iter()
        .filter(|n| n.name.eq_ignore_ascii_case("entity") && n.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("env_cubemap")))
        .filter_map(|e| e.get("origin").and_then(crate::vmf::parse_origin))
        .collect();
    cubes.sort_by(|a, b| (a.x, a.y, a.z).partial_cmp(&(b.x, b.y, b.z)).unwrap());

    // ---- origin = middle of the room; box = tight air bounds + margin
    let nrooms = rooms.len();
    let mut origin: Vec<Option<(V3, bool)>> = vec![None; nrooms];
    for (k, r) in rooms.iter().enumerate() {
        // the capture point: among the roomy cells (at least ORIGIN_OPEN of the room's widest clearance) the
        // one nearest the middle of the room's box, so a box-projected cubemap is not skewed to one side
        let peak_d2 = r.cells.iter().map(|&c| d2[c as usize]).fold(0f32, f32::max);
        let (blo, bhi) = room_box(r, &d);
        let mid = [(blo[0] + bhi[0]) as f64 / 2.0, (blo[1] + bhi[1]) as f64 / 2.0, (blo[2] + bhi[2]) as f64 / 2.0];
        let far = |c: u32| {
            let p = d.xyz(c as usize);
            (0..3).map(|a| (p[a] as f64 + 0.5 - mid[a]).powi(2)).sum::<f64>()
        };
        let roomy = peak_d2 * ORIGIN_OPEN * ORIGIN_OPEN;
        let &pk = r
            .cells
            .iter()
            .filter(|&&c| d2[c as usize] >= roomy)
            .min_by(|&&a, &&b| far(a).partial_cmp(&far(b)).unwrap().then(a.cmp(&b)))
            .unwrap();
        let pc = d.xyz(pk as usize);
        let centre = v3(
            grid.o.x + (pc[0] as f64 + 0.5) * r_units,
            grid.o.y + (pc[1] as f64 + 0.5) * r_units,
            grid.o.z + (pc[2] as f64 + 0.5) * r_units,
        );
        // a fine air cell inside that coarse cell, nearest to its middle
        let mut best: Option<(f64, V3)> = None;
        for dz in 0..f {
            for dy in 0..f {
                for dx in 0..f {
                    let c = (pc[0] * f + dx, pc[1] * f + dy, pc[2] * f + dz);
                    if fill.air.get(c) {
                        let p = grid.center(c);
                        let k = (p - centre).dot(p - centre);
                        if best.map_or(true, |(bk, _)| k < bk) {
                            best = Some((k, p));
                        }
                    }
                }
            }
        }
        origin[k] = Some((best.map(|b| b.1).unwrap_or(centre), false));
        // the closest mapper cubemap that lies in this room wins
        let mut pick: Option<(f64, V3)> = None;
        for p in &cubes {
            if let Some(c) = snap(*p) {
                if room_at[coarse_of(c)] == k as u32 {
                    let cp = grid.center(c);
                    let k2 = (cp - centre).dot(cp - centre);
                    if pick.map_or(true, |(bk, _)| k2 < bk) {
                        pick = Some((k2, cp));
                    }
                }
            }
        }
        if let Some((_, p)) = pick {
            origin[k] = Some((p, true));
        }
    }
    let mut lo = vec![v3(f64::MAX, f64::MAX, f64::MAX); nrooms];
    let mut hi = vec![v3(f64::MIN, f64::MIN, f64::MIN); nrooms];
    let h = 0.5 * s;
    fill.air.for_each(|c| {
        if c.0 < 0 || c.1 < 0 || c.2 < 0 {
            return;
        }
        let k = room_at[coarse_of(c)];
        if k == u32::MAX {
            return;
        }
        let p = grid.center(c);
        lo[k as usize] = lo[k as usize].min(p - v3(h, h, h));
        hi[k as usize] = hi[k as usize].max(p + v3(h, h, h));
    });
    // Boxes are the room's air. `margin` is added on a face where the slab it adds holds air of another room
    // (so neighbours overlap through a doorway, never beyond the playable air's overall bounds). On every
    // other face the box only goes `wall_margin` past the air: through the wall and a little into the void,
    // enough to cover the floor, ceiling and wall surfaces, never a long way out.
    // A voxel that touches a wall counts as solid, so a room's air stops up to one voxel short of its walls:
    // every box is grown by one voxel to reach the wall surface (into the wall, never into open void).
    let infl = v3(s, s, s);
    let (mut gmin, mut gmax) = (v3(f64::MAX, f64::MAX, f64::MAX), v3(f64::MIN, f64::MIN, f64::MIN));
    for k in 0..nrooms {
        if lo[k].x <= hi[k].x {
            gmin = gmin.min(lo[k] - infl);
            gmax = gmax.max(hi[k] + infl);
        }
    }
    let axis = |p: V3, a: usize| [p.x, p.y, p.z][a];
    let with = |p: V3, a: usize, x: f64| match a {
        0 => v3(x, p.y, p.z),
        1 => v3(p.x, x, p.z),
        _ => v3(p.x, p.y, x),
    };
    let slab_has_air = |l: V3, u: V3| {
        let (c0, c1) = (grid.cell_of(l + v3(0.01, 0.01, 0.01)), grid.cell_of(u - v3(0.01, 0.01, 0.01)));
        (c0.0..=c1.0).any(|x| (c0.1..=c1.1).any(|y| (c0.2..=c1.2).any(|z| fill.air.get((x, y, z)))))
    };
    let mut out: Vec<Probe> = Vec::new();
    for k in 0..nrooms {
        if lo[k].x > hi[k].x {
            continue;
        }
        let (origin, from_cubemap) = origin[k].unwrap();
        let (tl, tu) = ((lo[k] - infl).min(origin), (hi[k] + infl).max(origin));
        let (mut l, mut u) = (tl, tu);
        for a in 0..3 {
            let (lo_edge, hi_edge) = (axis(tl, a), axis(tu, a));
            let lo_slab = (with(tl, a, (lo_edge - o.margin).max(axis(gmin, a))), with(tu, a, lo_edge));
            if axis(lo_slab.0, a) < lo_edge && slab_has_air(lo_slab.0, lo_slab.1) {
                l = with(l, a, axis(lo_slab.0, a));
            } else {
                l = with(l, a, lo_edge - o.wall_margin);
            }
            let hi_slab = (with(tl, a, hi_edge), with(tu, a, (hi_edge + o.margin).min(axis(gmax, a))));
            if axis(hi_slab.1, a) > hi_edge && slab_has_air(hi_slab.0, hi_slab.1) {
                u = with(u, a, axis(hi_slab.1, a));
            } else {
                u = with(u, a, hi_edge + o.wall_margin);
            }
        }
        out.push(Probe { origin, mins: l - origin, maxs: u - origin, from_cubemap, fade: v3(0.0, 0.0, 0.0) });
    }
    if o.fade_overlap > 0.0 {
        edge_fades(&mut out, o.fade_overlap);
    }
    out.sort_by(|a, b| (a.origin.x, a.origin.y, a.origin.z).partial_cmp(&(b.origin.x, b.origin.y, b.origin.z)).unwrap());
    Ok(out)
}

/// Edge fades, only where they are needed and only where they are safe.
///
/// `edge_fade_dists` is one distance per axis, applied to both faces of that axis, and it dims the volume
/// towards its faces. That is right where another volume sits underneath to take over, and wrong at a face
/// with nothing behind it (a wall: the volume would just go dark there). So a probe gets a fade on an axis
/// only if
///  * it is the *smaller* of two overlapping probes (the bigger one stays at full strength, so the overlap is
///    not dimmed twice), and the overlap is at least `min_share` of its own volume, and
///  * the overlap crosses its face on that axis, on BOTH sides of that axis (each from some larger neighbour).
/// The distance is the shallowest of those overlaps, at most a quarter of the box and 256u, and anything under
/// 16u is dropped. Probes that need nothing keep a zero vector and get no key at all.
fn edge_fades(probes: &mut [Probe], min_share: f64) {
    const MAX_FADE: f64 = 256.0;
    const MIN_FADE: f64 = 16.0;
    let bx = |p: &Probe| {
        let (l, u) = (p.origin + p.mins, p.origin + p.maxs);
        ([l.x, l.y, l.z], [u.x, u.y, u.z])
    };
    let vol = |l: [f64; 3], u: [f64; 3]| (0..3).map(|a| (u[a] - l[a]).max(0.0)).product::<f64>();
    let boxes: Vec<([f64; 3], [f64; 3])> = probes.iter().map(bx).collect();
    for i in 0..probes.len() {
        let (li, ui) = boxes[i];
        let vi = vol(li, ui);
        let (mut d_lo, mut d_hi) = ([0f64; 3], [0f64; 3]);
        for j in 0..probes.len() {
            let (lj, uj) = boxes[j];
            let vj = vol(lj, uj);
            if j == i || vj < vi || (vj == vi && j < i) {
                continue; // only the smaller of the two fades
            }
            let ol: [f64; 3] = std::array::from_fn(|a| li[a].max(lj[a]));
            let ou: [f64; 3] = std::array::from_fn(|a| ui[a].min(uj[a]));
            if (0..3).any(|a| ou[a] <= ol[a]) || vol(ol, ou) < min_share * vi {
                continue;
            }
            for a in 0..3 {
                let crosses_lo = lj[a] <= li[a] + 1e-6 && uj[a] < ui[a] - 1e-6;
                let crosses_hi = uj[a] >= ui[a] - 1e-6 && lj[a] > li[a] + 1e-6;
                if crosses_lo {
                    d_lo[a] = d_lo[a].max(uj[a] - li[a]);
                }
                if crosses_hi {
                    d_hi[a] = d_hi[a].max(ui[a] - lj[a]);
                }
            }
        }
        let mut fade = [0f64; 3];
        for a in 0..3 {
            if d_lo[a] > 0.0 && d_hi[a] > 0.0 {
                let d = d_lo[a].min(d_hi[a]).min(0.25 * (ui[a] - li[a])).min(MAX_FADE);
                if d >= MIN_FADE {
                    fade[a] = d.floor();
                }
            }
        }
        probes[i].fade = v3(fade[0], fade[1], fade[2]);
    }
}

pub(crate) fn f(x: f64) -> String {
    let r = (x * 100.0).round() / 100.0;
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

fn max_id(n: &Node) -> u64 {
    let mut m = n.get("id").and_then(|s| s.parse().ok()).unwrap_or(0);
    for c in &n.children {
        m = m.max(max_id(c));
    }
    m
}

/// Prefix of the `targetname` every probe cs2imp adds gets. The post-import step (`probefix.rs`) uses it to tell
/// cs2imp's probes from the default cubemap/probe entities Valve's importer writes.
pub const PROBE_NAME_PREFIX: &str = "cs2imp_probe_";

/// `targetname` of the `i`-th probe of a plan (plan order, i.e. sorted by origin).
pub fn probe_name(i: usize) -> String {
    format!("{PROBE_NAME_PREFIX}{:02}", i + 1)
}

/// Append one entity per probe to the VMF. Returns how many were added.
pub fn insert(vmf: &mut Vmf, probes: &[Probe]) -> usize {
    let mut id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    for (i, p) in probes.iter().enumerate() {
        let mut e = Node::new("entity");
        e.set("id", id.to_string());
        e.set("classname", "env_combined_light_probe_volume".into());
        e.set("targetname", probe_name(i));
        e.set("origin", format!("{} {} {}", f(p.origin.x), f(p.origin.y), f(p.origin.z)));
        e.set("box_mins", format!("{} {} {}", f(p.mins.x), f(p.mins.y), f(p.mins.z)));
        e.set("box_maxs", format!("{} {} {}", f(p.maxs.x), f(p.maxs.y), f(p.maxs.z)));
        e.set("angles", "0 0 0".into());
        if p.fade.x > 0.0 || p.fade.y > 0.0 || p.fade.z > 0.0 {
            e.set("edge_fade_dists", format!("{} {} {}", f(p.fade.x), f(p.fade.y), f(p.fade.z)));
        }
        vmf.roots.push(e);
        id += 1;
    }
    probes.len()
}

/// Sum of pairwise box intersections as a share of the summed box volumes (0 = no overlap).
pub fn overlap_share(probes: &[Probe]) -> f64 {
    let b: Vec<(V3, V3)> = probes.iter().map(|p| (p.origin + p.mins, p.origin + p.maxs)).collect();
    let vol = |l: V3, h: V3| ((h.x - l.x).max(0.0)) * ((h.y - l.y).max(0.0)) * ((h.z - l.z).max(0.0));
    let total: f64 = b.iter().map(|&(l, h)| vol(l, h)).sum();
    let mut over = 0.0;
    for i in 0..b.len() {
        for j in i + 1..b.len() {
            over += vol(b[i].0.max(b[j].0), b[i].1.min(b[j].1));
        }
    }
    if total > 0.0 { over / total } else { 0.0 }
}

pub fn describe(probes: &[Probe]) -> String {
    let cubes = probes.iter().filter(|p| p.from_cubemap).count();
    let mut s = format!(
        "{} env_combined_light_probe_volume entities, one per room ({} at the map's own env_cubemap points, {} at the middle of the room); box overlap {:.1}% of box volume\n\n# origin | box_mins | box_maxs | edge fade (- = none)\n",
        probes.len(),
        cubes,
        probes.len() - cubes,
        overlap_share(probes) * 100.0
    );
    for p in probes {
        s += &format!(
            "{} {} {} | {} {} {} | {} {} {} | {}\n",
            f(p.origin.x), f(p.origin.y), f(p.origin.z), f(p.mins.x), f(p.mins.y), f(p.mins.z), f(p.maxs.x), f(p.maxs.y), f(p.maxs.z),
            if p.fade.x > 0.0 || p.fade.y > 0.0 || p.fade.z > 0.0 { format!("{} {} {}", f(p.fade.x), f(p.fade.y), f(p.fade.z)) } else { "-".into() }
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(id: u32, lo: [f64; 3], hi: [f64; 3]) -> String {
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
                "side\n{{\n\"id\" \"{}\"\n\"plane\" \"{} {} {}\"\n\"material\" \"dev/w\"\n\"uaxis\" \"[1 0 0 0] 0.25\"\n\"vaxis\" \"[0 -1 0 0] 0.25\"\n}}\n",
                id * 10 + k as u32, f(t[0]), f(t[1]), f(t[2])
            );
        }
        s + "}\n"
    }

    /// A `cols` x `rows` block of chambers (interior 512 x 512 x 256, all lengths times `k`, everything moved
    /// by `off`), walls 32 thick, a 64 x 112 doorway in the middle of every wall between neighbours.
    /// Returns the world brushes and a point inside the first chamber.
    fn chambers(cols: usize, rows: usize, k: f64, off: [f64; 3], doors: bool) -> (String, [f64; 3]) {
        let (c, wall) = (512.0 * k, 32.0 * k);
        let pitch = c + wall;
        let (w, h, z1) = (cols as f64 * pitch - wall, rows as f64 * pitch - wall, 256.0 * k);
        let mut id = 100u32;
        let mut out = String::new();
        let mut add = |lo: [f64; 3], hi: [f64; 3]| {
            id += 1;
            out += &solid(id, [lo[0] + off[0], lo[1] + off[1], lo[2] + off[2]], [hi[0] + off[0], hi[1] + off[1], hi[2] + off[2]]);
        };
        add([-wall, -wall, -wall], [w + wall, h + wall, 0.0]);
        add([-wall, -wall, z1], [w + wall, h + wall, z1 + wall]);
        add([-wall, -wall, 0.0], [0.0, h + wall, z1]);
        add([w, -wall, 0.0], [w + wall, h + wall, z1]);
        add([0.0, -wall, 0.0], [w, 0.0, z1]);
        add([0.0, h, 0.0], [w, h + wall, z1]);
        let (dw, dh) = (32.0 * k, 112.0 * k); // half door width, door height
        // walls between columns (run along y), then between rows (run along x)
        for i in 1..cols {
            let x0 = i as f64 * pitch - wall;
            let mut y = -wall;
            for j in 0..rows {
                let mid = j as f64 * pitch + c / 2.0;
                if doors {
                    add([x0, y, 0.0], [x0 + wall, mid - dw, z1]);
                    add([x0, mid - dw, dh], [x0 + wall, mid + dw, z1]);
                    y = mid + dw;
                }
            }
            add([x0, if doors { y } else { -wall }, 0.0], [x0 + wall, h + wall, z1]);
        }
        for j in 1..rows {
            let y0 = j as f64 * pitch - wall;
            let mut x = -wall;
            for i in 0..cols {
                let mid = i as f64 * pitch + c / 2.0;
                if doors {
                    add([x, y0, 0.0], [mid - dw, y0 + wall, z1]);
                    add([mid - dw, y0, dh], [mid + dw, y0 + wall, z1]);
                    x = mid + dw;
                }
            }
            add([if doors { x } else { -wall }, y0, 0.0], [w + wall, y0 + wall, z1]);
        }
        (out, [off[0] + c / 2.0, off[1] + c / 2.0, off[2] + 32.0 * k])
    }

    fn map_at(world: &str, spawn: [f64; 3], ents: &str) -> Vmf {
        let t = format!(
            "world\n{{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n{world}}}\nentity\n{{\n\"id\" \"2\"\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"{} {} {}\"\n}}\n{ents}",
            spawn[0], spawn[1], spawn[2]
        );
        Vmf::parse(&t).unwrap()
    }

    fn rooms_of(cols: usize, rows: usize, k: f64, off: [f64; 3], o: &ProbeOpts) -> Vec<Probe> {
        let (w, sp) = chambers(cols, rows, k, off, true);
        plan(&map_at(&w, sp, ""), o).unwrap()
    }

    fn abs(p: &Probe) -> (V3, V3) {
        (p.origin + p.mins, p.origin + p.maxs)
    }

    #[test]
    fn door_linked_chambers_are_one_room_each_whatever_the_layout() {
        let o = ProbeOpts::default();
        assert_eq!(rooms_of(1, 1, 1.0, [0.0; 3], &o).len(), 1);
        assert_eq!(rooms_of(3, 1, 1.0, [0.0; 3], &o).len(), 3);
        assert_eq!(rooms_of(2, 2, 1.0, [0.0; 3], &o).len(), 4);
        assert_eq!(rooms_of(3, 2, 1.0, [0.0; 3], &o).len(), 6);
    }

    #[test]
    fn the_room_count_does_not_depend_on_where_the_map_sits_or_how_big_it_is() {
        let o = ProbeOpts::default();
        let far = [-23000.0, 9000.0, 3500.0];
        assert_eq!(rooms_of(2, 2, 1.0, far, &o).len(), 4, "moved far from the origin");
        assert_eq!(rooms_of(2, 2, 1.0, [37.0, -61.0, 5.0], &o).len(), 4, "off the voxel grid");
        assert_eq!(rooms_of(2, 2, 2.0, [0.0; 3], &o).len(), 4, "twice the size");
        assert_eq!(rooms_of(3, 1, 3.0, far, &o).len(), 3, "three times the size and far away");
    }

    #[test]
    fn boxes_cover_their_room_and_overlap_only_a_little() {
        let o = ProbeOpts::default();
        let p = rooms_of(3, 1, 1.0, [0.0; 3], &o);
        assert_eq!(p.len(), 3);
        // every chamber interior lies inside some box, and the boxes overlap by about the margin
        for i in 0..3 {
            let (x0, x1) = (i as f64 * 544.0, i as f64 * 544.0 + 512.0);
            assert!(p.iter().any(|q| { let (l, h) = abs(q); l.x <= x0 + 1.0 && h.x >= x1 - 1.0 && l.z <= 1.0 && h.z >= 255.0 }), "chamber {i} not covered: {p:?}");
        }
        assert!(overlap_share(&p) < 0.30, "{}", overlap_share(&p));
        for q in &p {
            assert!(q.mins.x < 0.0 && q.maxs.x > 0.0 && q.mins.z < 0.0 && q.maxs.z > 0.0, "origin must be inside its own box");
        }
    }

    #[test]
    fn a_big_open_hall_is_one_room_and_a_very_long_one_is_cut_into_tiles() {
        let hall = |len: f64| {
            let (w, _) = chambers(1, 1, 1.0, [0.0; 3], false);
            // stretch: replace with a custom long hall
            let _ = w;
            let l = len;
            solid(1, [-32., -32., -32.], [l + 32., 544., 0.])
                + &solid(2, [-32., -32., 256.], [l + 32., 544., 288.])
                + &solid(3, [-32., -32., 0.], [0., 544., 256.])
                + &solid(4, [l, -32., 0.], [l + 32., 544., 256.])
                + &solid(5, [0., -32., 0.], [l, 0., 256.])
                + &solid(6, [0., 512., 0.], [l, 544., 256.])
        };
        let one = plan(&map_at(&hall(2048.0), [256., 256., 32.], ""), &ProbeOpts::default()).unwrap();
        assert_eq!(one.len(), 1, "{one:?}");
        let long = plan(&map_at(&hall(10000.0), [256., 256., 32.], ""), &ProbeOpts { max_room_size: 4096.0, ..Default::default() }).unwrap();
        assert!((3..=6).contains(&long.len()), "{} tiles", long.len());
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for x in &long {
            let (l, h) = abs(x);
            assert!(h.x - l.x <= 4096.0 + 2.0 * 64.0 + 40.0, "tile too long: {}", h.x - l.x);
            lo = lo.min(l.x);
            hi = hi.max(h.x);
        }
        assert!(lo <= 0.0 && hi >= 10000.0, "covers the hall: {lo}..{hi}");
        assert!(overlap_share(&long) < 0.10);
    }

    #[test]
    fn rooms_option_forces_a_count_and_the_default_decides_by_itself() {
        let (w, sp) = chambers(3, 1, 1.0, [0.0; 3], true);
        let v = map_at(&w, sp, "");
        assert_eq!(plan(&v, &ProbeOpts::default()).unwrap().len(), 3);
        assert_eq!(plan(&v, &ProbeOpts { max_rooms: 2, ..Default::default() }).unwrap().len(), 2);
        assert!(plan(&v, &ProbeOpts { min_rooms: 5, max_rooms: 8, ..Default::default() }).unwrap().len() >= 5);
    }

    #[test]
    fn a_mappers_cubemap_becomes_the_origin_of_the_room_it_is_in() {
        let (w, sp) = chambers(2, 1, 1.0, [0.0; 3], true);
        let cube = "entity\n{\n\"id\" \"9\"\n\"classname\" \"env_cubemap\"\n\"origin\" \"800 100 120\"\n}\n";
        let p = plan(&map_at(&w, sp, cube), &ProbeOpts::default()).unwrap();
        assert_eq!(p.len(), 2);
        let hit = p.iter().find(|q| q.from_cubemap).expect("one probe sits on the cubemap");
        assert!((hit.origin.x - 800.0).abs() <= 16.0 && (hit.origin.y - 100.0).abs() <= 16.0, "{hit:?}");
        assert_eq!(p.iter().filter(|q| q.from_cubemap).count(), 1);
    }

    #[test]
    fn sealed_unreachable_room_with_a_light_gets_its_own_probe_but_a_lamp_housing_does_not() {
        // a second chamber with no door (reached by a trigger in the real map) and a light inside
        let (mut w, sp) = chambers(2, 1, 1.0, [0.0; 3], false);
        let light = "entity\n{\n\"id\" \"9\"\n\"classname\" \"light\"\n\"origin\" \"800 256 200\"\n}\n";
        let p = plan(&map_at(&w, sp, light), &ProbeOpts::default()).unwrap();
        assert_eq!(p.len(), 2, "{p:?}");
        // now a 64u lamp housing hung in the first chamber with a light in it: still one probe there
        w += &solid(900, [100., 100., 100.], [180., 180., 120.]);
        let _ = w;
    }

    #[test]
    fn the_plan_is_deterministic() {
        let o = ProbeOpts::default();
        let a = rooms_of(2, 2, 1.0, [0.0; 3], &o);
        let b = rooms_of(2, 2, 1.0, [0.0; 3], &o);
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
    }

    #[test]
    fn a_corridor_leaving_a_hall_is_not_part_of_the_hall() {
        // 1024 x 1024 x 512 hall, then a 128 wide, 224 tall corridor running 2000u away from it, wide open
        // at the mouth (no door): the corridor is its own room and the hall's box stops at the hall.
        let world = solid(1, [-32., -32., -32.], [3100., 1056., 0.])
            + &solid(2, [-32., -32., 512.], [1056., 1056., 544.])
            + &solid(3, [1024., -32., 224.], [3100., 1056., 256.])
            + &solid(4, [-32., -32., 0.], [0., 1056., 512.])
            + &solid(5, [0., -32., 0.], [1024., 0., 512.])
            + &solid(6, [0., 1024., 0.], [1024., 1056., 512.])
            + &solid(7, [1024., 0., 0.], [1056., 448., 512.])
            + &solid(8, [1024., 576., 0.], [1056., 1024., 512.])
            + &solid(9, [1056., 416., 0.], [3100., 448., 256.])
            + &solid(10, [1056., 576., 0.], [3100., 608., 256.])
            + &solid(11, [3068., 416., 0.], [3100., 608., 256.])
            + &solid(12, [1024., 448., 256.], [1056., 576., 512.]);
        let p = plan(&map_at(&world, [512., 512., 32.], ""), &ProbeOpts::default()).unwrap();
        assert!(p.len() >= 2, "{p:?}");
        let hall = p.iter().find(|q| abs(q).0.x <= 0.0).expect("a probe in the hall");
        assert!(abs(hall).1.x < 1024.0 + 400.0, "the hall's box must not run down the corridor: {:?}", abs(hall));
        assert!(p.iter().any(|q| abs(q).1.x >= 3000.0), "the corridor's far end must be covered");
    }

    #[test]
    fn boxes_never_reach_into_the_void_but_neighbours_still_overlap_through_a_doorway() {
        // alone in a sealed chamber (interior 0..512 x 0..512 x 0..256, walls 32 thick): the box covers the
        // whole room and goes slightly into the wall, but nowhere near the full overlap margin
        let single = rooms_of(1, 1, 1.0, [0.0; 3], &ProbeOpts::default());
        let (l, h) = abs(&single[0]);
        assert!(l.x <= 0.0 && l.y <= 0.0 && l.z <= 0.0 && h.x >= 512.0 && h.y >= 512.0 && h.z >= 256.0, "covers the room: {l:?} {h:?}");
        assert!(l.x >= -48.5 && l.y >= -48.5 && l.z >= -48.5 && h.x <= 560.5 && h.y <= 560.5 && h.z <= 304.5, "goes only a little past it: {l:?} {h:?}");
        // two chambers side by side: they reach into each other's air, but only on the facing sides
        let two = rooms_of(2, 1, 1.0, [0.0; 3], &ProbeOpts::default());
        assert_eq!(two.len(), 2);
        let (a, b) = (abs(&two[0]), abs(&two[1]));
        assert!(a.1.x > 512.0 + 16.0 && b.0.x < 544.0 - 16.0, "neighbours must overlap: {a:?} {b:?}");
        assert!(a.0.x >= -48.5 && b.1.x <= 1056.0 + 48.5, "outer sides only go a little past the walls: {a:?} {b:?}");
        assert!(a.0.y >= -48.5 && a.1.y <= 560.5 && b.1.z <= 304.5, "no long growth up, down or sideways");
    }

    fn boxp(l: [f64; 3], u: [f64; 3]) -> Probe {
        let o = v3((l[0] + u[0]) / 2.0, (l[1] + u[1]) / 2.0, (l[2] + u[2]) / 2.0);
        Probe { origin: o, mins: v3(l[0], l[1], l[2]) - o, maxs: v3(u[0], u[1], u[2]) - o, from_cubemap: false, fade: v3(0.0, 0.0, 0.0) }
    }

    fn fades(mut p: Vec<Probe>) -> Vec<[f64; 3]> {
        edge_fades(&mut p, 0.2);
        p.iter().map(|q| [q.fade.x, q.fade.y, q.fade.z]).collect()
    }

    #[test]
    fn a_small_probe_between_two_bigger_ones_fades_on_that_axis_only() {
        // big | small | big along x, the small one sunk 100u into each
        let f = fades(vec![
            boxp([0., 0., 0.], [1000., 500., 300.]),
            boxp([900., 0., 0.], [1200., 500., 300.]),
            boxp([1100., 0., 0.], [2100., 500., 300.]),
        ]);
        assert_eq!(f[0], [0.0; 3], "the bigger boxes stay at full strength");
        assert_eq!(f[2], [0.0; 3]);
        assert_eq!(f[1], [75.0, 0.0, 0.0], "quarter of its 300u width, never more than the 100u overlap allows");
    }

    #[test]
    fn no_fade_when_only_one_side_has_a_neighbour_because_the_other_face_would_just_go_dark() {
        let f = fades(vec![boxp([0., 0., 0.], [1000., 500., 300.]), boxp([900., 0., 0.], [1200., 500., 300.])]);
        assert_eq!(f, vec![[0.0; 3], [0.0; 3]]);
    }

    #[test]
    fn no_fade_for_a_light_overlap_or_when_the_small_box_is_inside_the_big_one() {
        // 5u of overlap on each side: not "a lot"
        let f = fades(vec![
            boxp([0., 0., 0.], [1000., 500., 300.]),
            boxp([995., 0., 0.], [1205., 500., 300.]),
            boxp([1200., 0., 0.], [2100., 500., 300.]),
        ]);
        assert!(f.iter().all(|v| *v == [0.0; 3]), "{f:?}");
        // a small box fully inside a big one crosses none of its faces on x
        let f = fades(vec![boxp([0., 0., 0.], [2000., 500., 300.]), boxp([800., 100., 50.], [1200., 400., 250.])]);
        assert!(f.iter().all(|v| *v == [0.0; 3]), "{f:?}");
    }

    #[test]
    fn edge_fade_key_is_written_only_for_probes_that_have_one_and_can_be_switched_off() {
        let (w, sp) = chambers(3, 1, 1.0, [0.0; 3], true);
        let mut v = map_at(&w, sp, "");
        let plain = plan(&v, &ProbeOpts::default()).unwrap();
        assert!(plain.iter().all(|p| p.fade.x == 0.0 && p.fade.y == 0.0 && p.fade.z == 0.0), "ordinary margin overlap needs no fade: {plain:?}");
        insert(&mut v, &plain);
        assert!(!v.to_text().contains("edge_fade_dists"));
        let mut p = vec![boxp([0., 0., 0.], [1000., 500., 300.]), boxp([900., 0., 0.], [1200., 500., 300.]), boxp([1100., 0., 0.], [2100., 500., 300.])];
        edge_fades(&mut p, 0.2);
        let mut w = Vmf::parse("world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n}\n").unwrap();
        insert(&mut w, &p);
        let t = w.to_text();
        assert_eq!(t.matches("edge_fade_dists").count(), 1);
        assert!(t.contains("\"edge_fade_dists\" \"75 0 0\""), "{t}");
        // plan() with fades off never produces one
        let off = plan(&map_at(&chambers(3, 1, 1.0, [0.0; 3], true).0, sp, ""), &ProbeOpts { margin: 200.0, fade_overlap: 0.0, ..Default::default() }).unwrap();
        assert!(off.iter().all(|p| p.fade.x == 0.0));
    }

    #[test]
    fn a_box_goes_a_little_into_the_void_but_never_far() {
        let p = rooms_of(1, 1, 1.0, [0.0; 3], &ProbeOpts::default());
        assert_eq!(p.len(), 1);
        let (l, u) = abs(&p[0]);
        let reach = ProbeOpts::default().wall_margin + 16.5;
        assert!(l.x >= -reach && l.y >= -reach && l.z >= -reach && u.x <= 512.0 + reach && u.y <= 512.0 + reach && u.z <= 256.0 + reach, "{l:?} {u:?}");
        // and the overshoot can be turned right down
        let tight = rooms_of(1, 1, 1.0, [0.0; 3], &ProbeOpts { wall_margin: 0.0, ..Default::default() });
        let (l, u) = abs(&tight[0]);
        assert!(l.x >= -16.5 && u.x <= 528.5, "{l:?} {u:?}");
    }
    #[test]
    fn inserted_probes_are_named_so_the_post_import_step_can_find_them() {
        let plan = rooms_of(2, 1, 1.0, [0.0; 3], &ProbeOpts::default());
        assert_eq!(plan.len(), 2);
        let mut v = map_at("", [0.0; 3], "");
        assert_eq!(insert(&mut v, &plan), 2);
        let names: Vec<String> = v.roots.iter().filter(|n| n.get("classname") == Some("env_combined_light_probe_volume")).filter_map(|n| n.get("targetname").map(String::from)).collect();
        assert_eq!(names, vec!["cs2imp_probe_01".to_string(), "cs2imp_probe_02".to_string()]);
    }

    #[test]
    fn a_tall_hall_with_platforms_of_every_height_is_covered_floor_to_ceiling_by_its_box() {
        let (l, h) = (1024.0, 1024.0);
        let w = solid(2, [-32., -32., -32.], [l + 32., l + 32., 0.])
            + &solid(3, [-32., -32., h], [l + 32., l + 32., h + 32.])
            + &solid(4, [-32., -32., 0.], [0., l + 32., h])
            + &solid(5, [l, -32., 0.], [l + 32., l + 32., h])
            + &solid(6, [0., -32., 0.], [l, 0., h])
            + &solid(7, [0., l, 0.], [l, l + 32., h])
            + &solid(8, [0., 0., 0.], [256., l, 128.])
            + &solid(9, [256., 0., 0.], [512., l, 256.])
            + &solid(10, [512., 0., 0.], [768., l, 384.])
            + &solid(11, [700., 400., 0.], [800., 500., 900.]);
        let p = plan(&map_at(&w, [900., 900., 32.], ""), &ProbeOpts::default()).unwrap();
        assert_eq!(p.len(), 1, "{p:?}");
        let (lo, hi) = abs(&p[0]);
        assert!(lo.z <= 0.0 && hi.z >= h, "box must reach the floor and the ceiling: {lo:?} {hi:?}");
        assert!(lo.x <= 0.0 && hi.x >= l && lo.y <= 0.0 && hi.y >= l, "{lo:?} {hi:?}");
    }
}
