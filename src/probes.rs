//! Lighting probe placement.
//!
//! Source 1 maps carry `env_cubemap` entities that the CS2 importer drops, so an imported map has no
//! reflections and no ambient probes. CS2 wants `env_combined_light_probe_volume` entities (light
//! probe volume + box-projected cubemap in one) covering every playable space.
//!
//! Placement:
//!  1. The mapper's own `env_cubemap` points are the starting seeds: they were put where reflections
//!     matter. Seeds closer than `min_sep` walking distance to an already chosen one are dropped.
//!  2. Where playable air is still further than `tile` units (walking distance) from every seed, extra
//!     seeds are added at the farthest point until covered (deterministic farthest-point sampling).
//!  3. Every air cell goes to its nearest seed measured *through the air*, so a volume never reaches
//!     through a wall into the next room. Each volume's box is the tight bounds of its own air.
//!  4. Seeds that own almost no air are dropped and the partition is redone; the total is capped at
//!     `max_probes` (the most spread-out seeds win).

use crate::clean::{fill_vmf, Fx, C3};
use crate::geom::{v3, V3};
use crate::kv::Node;
use crate::vmf::Vmf;
use std::collections::{HashMap, VecDeque};
use std::hash::BuildHasherDefault;

#[derive(Clone, Debug)]
pub struct Probe {
    pub origin: V3,
    /// Relative to `origin`.
    pub mins: V3,
    pub maxs: V3,
    /// Where the origin came from: the map's own cubemap, or generated to cover the air.
    pub from_cubemap: bool,
}

pub struct ProbeOpts {
    /// Air further than this (walking distance, units) from every seed gets another seed.
    pub tile: f64,
    pub margin: f64,
    pub voxel: f64,
    pub max_probes: usize,
    /// Mapper cubemaps closer than this to a chosen one (walking distance) are merged into it.
    pub min_sep: f64,
    /// Volumes with less air than this (units^3) are folded into a neighbour.
    pub min_volume: f64,
}

impl Default for ProbeOpts {
    fn default() -> Self {
        ProbeOpts { tile: 1024.0, margin: 16.0, voxel: 16.0, max_probes: 64, min_sep: 256.0, min_volume: 96.0 * 96.0 * 96.0 }
    }
}

type Idx = HashMap<C3, u32, BuildHasherDefault<Fx>>;

const DIRS: [C3; 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];

struct Air {
    cells: Vec<C3>,
    idx: Idx,
    /// Six neighbours per cell (`NONE` where there is no air), built once so searches never hash.
    adj: Vec<[u32; 6]>,
}

const NONE: u32 = u32::MAX;

impl Air {
    fn new(cells: Vec<C3>) -> Air {
        let mut idx: Idx = HashMap::with_capacity_and_hasher(cells.len(), Default::default());
        for (i, c) in cells.iter().enumerate() {
            idx.insert(*c, i as u32);
        }
        let adj = cells
            .iter()
            .map(|c| {
                let mut a = [NONE; 6];
                for (k, d) in DIRS.iter().enumerate() {
                    if let Some(&n) = idx.get(&(c.0 + d.0, c.1 + d.1, c.2 + d.2)) {
                        a[k] = n;
                    }
                }
                a
            })
            .collect();
        Air { cells, idx, adj }
    }
}

/// Nearest-seed field over the air. Adding a seed only touches the cells it gets closer to, so building
/// it seed by seed costs about one pass over the air in total, not one pass per seed.
struct Field {
    dist: Vec<u32>,
    owner: Vec<u16>,
    q: VecDeque<u32>,
}

impl Field {
    fn new(n: usize) -> Field {
        Field { dist: vec![u32::MAX; n], owner: vec![u16::MAX; n], q: VecDeque::new() }
    }

    fn add(&mut self, air: &Air, seed: u32, k: u16) {
        if self.dist[seed as usize] == 0 {
            return;
        }
        self.dist[seed as usize] = 0;
        self.owner[seed as usize] = k;
        self.q.push_back(seed);
        while let Some(i) = self.q.pop_front() {
            let d = self.dist[i as usize] + 1;
            for &n in &air.adj[i as usize] {
                if n != NONE && d < self.dist[n as usize] {
                    self.dist[n as usize] = d;
                    self.owner[n as usize] = k;
                    self.q.push_back(n);
                }
            }
        }
    }

    fn of(air: &Air, seeds: &[u32]) -> Field {
        let mut f = Field::new(air.cells.len());
        for (k, &s) in seeds.iter().enumerate() {
            f.add(air, s, k as u16);
        }
        f
    }
}

/// Air cell nearest to `p` within `reach` cells (so a cubemap resting on a floor snaps up into the air).
fn snap(air: &Air, grid: &crate::clean::Grid, p: V3, reach: i32) -> Option<u32> {
    let c = grid.cell_of(p);
    let mut best: Option<(i32, u32)> = None;
    for dz in -reach..=reach {
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                if let Some(&i) = air.idx.get(&(c.0 + dx, c.1 + dy, c.2 + dz)) {
                    let d = dx * dx + dy * dy + dz * dz;
                    if best.map_or(true, |(bd, _)| d < bd) {
                        best = Some((d, i));
                    }
                }
            }
        }
    }
    best.map(|b| b.1)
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

    // compact, deterministic list of air cells
    let mut cells: Vec<C3> = Vec::new();
    fill.air.for_each(|c| cells.push(c));
    cells.sort_unstable();
    if cells.is_empty() {
        return Err("flood fill produced no air".into());
    }
    let air = Air::new(cells);

    // 1. mapper cubemaps, thinned by walking distance
    let mut cube_origins: Vec<V3> = vmf
        .roots
        .iter()
        .filter(|n| n.name.eq_ignore_ascii_case("entity") && n.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("env_cubemap")))
        .filter_map(|e| e.get("origin").and_then(crate::vmf::parse_origin))
        .collect();
    cube_origins.sort_by(|a, b| (a.x, a.y, a.z).partial_cmp(&(b.x, b.y, b.z)).unwrap());
    let mut seeds: Vec<u32> = Vec::new();
    let mut is_cube: Vec<bool> = Vec::new();
    let sep_steps = (o.min_sep / s).ceil() as u32;
    let mut field = Field::new(air.cells.len());
    for p in &cube_origins {
        let Some(i) = snap(&air, grid, *p, 3) else { continue };
        if field.dist[i as usize] < sep_steps {
            continue; // too close (walking distance) to a cubemap already chosen
        }
        field.add(&air, i, seeds.len() as u16);
        seeds.push(i);
        is_cube.push(true);
    }

    // too many mapper cubemaps: keep the most spread-out ones
    let cap = o.max_probes.max(1);
    if seeds.len() > cap {
        let mut keep: Vec<usize> = vec![0];
        let mut f = Field::new(air.cells.len());
        f.add(&air, seeds[0], 0);
        while keep.len() < cap {
            let next = (0..seeds.len())
                .filter(|k| !keep.contains(k))
                .max_by_key(|&k| (f.dist[seeds[k] as usize], std::cmp::Reverse(k)))
                .unwrap();
            f.add(&air, seeds[next], keep.len() as u16);
            keep.push(next);
        }
        keep.sort_unstable();
        seeds = keep.iter().map(|&k| seeds[k]).collect();
        is_cube = vec![true; seeds.len()];
        field = Field::of(&air, &seeds);
    }

    // 2. cover whatever is still far from every seed (farthest point first)
    // walking distance is counted in axis steps (Manhattan), which overstates straight-line distance by up
    // to ~1.4x in a corridor, so the coverage radius is `tile` stretched by that much
    let cover = (o.tile * 1.5 / s).ceil() as u32;
    if seeds.is_empty() {
        // start in the first spawn's air so the result is anchored where the player is
        let start = vmf.spawns().iter().find_map(|p| snap(&air, grid, *p, 3)).unwrap_or(0);
        seeds.push(start);
        is_cube.push(false);
    }
    if seeds.len() == 1 && field.dist[seeds[0] as usize] != 0 {
        field = Field::of(&air, &seeds);
    }
    loop {
        if seeds.len() >= o.max_probes.max(1) {
            break;
        }
        // farthest cell; ties go to the lowest index (cells are sorted) so output is stable
        let (mut far, mut fd) = (0usize, 0u32);
        for (i, &d) in field.dist.iter().enumerate() {
            if d != u32::MAX && d > fd {
                fd = d;
                far = i;
            }
        }
        if fd <= cover {
            break;
        }
        field.add(&air, far as u32, seeds.len() as u16);
        seeds.push(far as u32);
        is_cube.push(false);
    }

    // 3 + 4. partition through the air; fold tiny volumes into neighbours; respect the cap
    let min_cells = (o.min_volume / (s * s * s)).max(1.0) as usize;
    for _ in 0..6 {
        let owner = Field::of(&air, &seeds).owner;
        let mut count = vec![0usize; seeds.len()];
        for &w in &owner {
            if w != u16::MAX {
                count[w as usize] += 1;
            }
        }
        // drop the smallest sub-threshold volume first; generated seeds go before mapper cubemaps
        let victim = (0..seeds.len())
            .filter(|&k| count[k] < min_cells)
            .min_by_key(|&k| (is_cube[k], count[k]));
        match victim {
            Some(k) if seeds.len() > 1 => {
                seeds.remove(k);
                is_cube.remove(k);
            }
            _ => break,
        }
    }
    let owner = Field::of(&air, &seeds).owner;
    let mut lo = vec![v3(f64::MAX, f64::MAX, f64::MAX); seeds.len()];
    let mut hi = vec![v3(f64::MIN, f64::MIN, f64::MIN); seeds.len()];
    let h = 0.5 * s;
    for (i, &w) in owner.iter().enumerate() {
        if w == u16::MAX {
            continue;
        }
        let p = grid.center(air.cells[i]);
        lo[w as usize] = lo[w as usize].min(p - v3(h, h, h));
        hi[w as usize] = hi[w as usize].max(p + v3(h, h, h));
    }
    let m = v3(o.margin, o.margin, o.margin);
    let mut out: Vec<Probe> = Vec::new();
    for k in 0..seeds.len() {
        if lo[k].x > hi[k].x {
            continue;
        }
        let origin = grid.center(air.cells[seeds[k] as usize]);
        let (l, u) = (lo[k] - m, hi[k] + m);
        out.push(Probe { origin, mins: l - origin, maxs: u - origin, from_cubemap: is_cube[k] });
    }
    out.sort_by(|a, b| (a.origin.x, a.origin.y, a.origin.z).partial_cmp(&(b.origin.x, b.origin.y, b.origin.z)).unwrap());
    Ok(out)
}

fn f(x: f64) -> String {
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

/// Append one entity per probe to the VMF. Returns how many were added.
pub fn insert(vmf: &mut Vmf, probes: &[Probe]) -> usize {
    let mut id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    for p in probes {
        let mut e = Node::new("entity");
        e.set("id", id.to_string());
        e.set("classname", "env_combined_light_probe_volume".into());
        e.set("origin", format!("{} {} {}", f(p.origin.x), f(p.origin.y), f(p.origin.z)));
        e.set("box_mins", format!("{} {} {}", f(p.mins.x), f(p.mins.y), f(p.mins.z)));
        e.set("box_maxs", format!("{} {} {}", f(p.maxs.x), f(p.maxs.y), f(p.maxs.z)));
        e.set("angles", "0 0 0".into());
        vmf.roots.push(e);
        id += 1;
    }
    probes.len()
}

pub fn describe(probes: &[Probe]) -> String {
    let cubes = probes.iter().filter(|p| p.from_cubemap).count();
    let mut s = format!(
        "{} env_combined_light_probe_volume entities ({} at the map's own env_cubemap points, {} added to cover the air)\n\n# origin | box_mins | box_maxs\n",
        probes.len(),
        cubes,
        probes.len() - cubes
    );
    for p in probes {
        s += &format!(
            "{} {} {} | {} {} {} | {} {} {}\n",
            f(p.origin.x), f(p.origin.y), f(p.origin.z), f(p.mins.x), f(p.mins.y), f(p.mins.z), f(p.maxs.x), f(p.maxs.y), f(p.maxs.z)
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

    /// Sealed room with interior x0..x0+w, y 0..512, z 0..256, 32-thick walls.
    fn shell(id: u32, x0: f64, w: f64) -> String {
        let (x1, id) = (x0 + w, id * 10);
        solid(id, [x0 - 32., -32., -32.], [x1 + 32., 544., 0.])
            + &solid(id + 1, [x0 - 32., -32., 256.], [x1 + 32., 544., 288.])
            + &solid(id + 2, [x0 - 32., -32., 0.], [x0, 544., 256.])
            + &solid(id + 3, [x1, -32., 0.], [x1 + 32., 544., 256.])
            + &solid(id + 4, [x0, -32., 0.], [x1, 0., 256.])
            + &solid(id + 5, [x0, 512., 0.], [x1, 544., 256.])
    }

    fn map(world: &str, ents: &str) -> Vmf {
        let t = format!(
            "world\n{{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n{world}}}\nentity\n{{\n\"id\" \"2\"\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"256 256 32\"\n}}\n{ents}"
        );
        Vmf::parse(&t).unwrap()
    }

    fn cube(id: u32, o: &str) -> String {
        format!("entity\n{{\n\"id\" \"{id}\"\n\"classname\" \"env_cubemap\"\n\"origin\" \"{o}\"\n}}\n")
    }

    fn abs(p: &Probe) -> (V3, V3) {
        (p.origin + p.mins, p.origin + p.maxs)
    }

    #[test]
    fn one_volume_per_room_at_the_mappers_cubemap_and_none_through_the_wall() {
        // two rooms 128u apart (two 32-thick walls with void between), each with a cubemap, plus a stray
        // duplicate cubemap 44u from the first
        let w = shell(1, 0., 512.) + &shell(2, 640., 512.);
        let e = cube(10, "256 256 100") + &cube(11, "300 256 100") + &cube(12, "900 256 100");
        let p = plan(&map(&w, &e), &ProbeOpts::default()).unwrap();
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p.iter().all(|x| x.from_cubemap));
        let (a, b) = if p[0].origin.x < p[1].origin.x { (&p[0], &p[1]) } else { (&p[1], &p[0]) };
        let (alo, ahi) = abs(a);
        let (blo, bhi) = abs(b);
        assert!(alo.x >= -20.0 && ahi.x <= 530.0, "room A box {alo:?} {ahi:?}");
        assert!(blo.x >= 620.0 && bhi.x <= 1170.0, "room B box {blo:?} {bhi:?}");
        assert!(ahi.x < blo.x, "boxes must not overlap");
    }

    #[test]
    fn no_cubemaps_in_a_small_room_gives_a_single_volume() {
        let p = plan(&map(&shell(1, 0., 512.), ""), &ProbeOpts::default()).unwrap();
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(!p[0].from_cubemap);
    }

    #[test]
    fn long_hall_gets_evenly_spaced_volumes_and_the_result_is_stable() {
        // 4096-long hall, no cubemaps: expect a handful of volumes that cover it, same on every run
        let w = shell(1, 0., 4096.);
        let a = plan(&map(&w, ""), &ProbeOpts::default()).unwrap();
        let b = plan(&map(&w, ""), &ProbeOpts::default()).unwrap();
        assert!((2..=5).contains(&a.len()), "{} volumes", a.len());
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for x in &a {
            let (l, h) = abs(x);
            lo = lo.min(l.x);
            hi = hi.max(h.x);
        }
        assert!(lo <= 0.0 && hi >= 4096.0, "covers the hall: {lo}..{hi}");
    }

    #[test]
    fn more_cubemaps_than_the_cap_are_thinned() {
        let w = shell(1, 0., 4096.);
        let mut e = String::new();
        for i in 0..40 {
            e += &cube(100 + i, &format!("{} 256 100", 100 + i * 100));
        }
        let o = ProbeOpts { max_probes: 8, min_sep: 64.0, ..Default::default() };
        let p = plan(&map(&w, &e), &o).unwrap();
        assert!(p.len() <= 8, "{}", p.len());
    }
}
