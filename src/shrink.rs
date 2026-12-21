//! Per-brush shrink: cut every brush down to the part the playable space can actually see.
//!
//! `trim` clips against one box around all the playable air, so a floor slab that is visible in one room
//! but runs 8000 units under the void next to it only loses the part outside the *whole map's* box. This
//! pass looks at each brush on its own: it finds the air that touches the brush, keeps that region plus
//! a wall-thickness margin, and cuts the rest off with axis-aligned planes (the brush stays convex; the
//! new faces are nodraw).
//!
//! When a brush is exposed in two or more places with a long stretch in between that nothing sees (a beam
//! that borders two rooms, a wall with a buried middle), it is split and the unseen stretch is dropped,
//! so the cut can follow the exposure instead of only the outer bounding box.

use crate::clean::{fill_vmf, Fill, C3};
use crate::geom::{v3, V3};
use crate::kv::Node;
use crate::trim::{max_id, trim_solid};
use crate::vmf::{brush_from_node, Vmf};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct ShrinkOptions {
    /// Wall thickness kept behind every visible face (units). Raised to two voxels if smaller.
    pub margin: f64,
    pub voxel: f64,
    /// Most pieces one brush may be split into. Past this the exposure boxes are merged back together.
    pub max_pieces: usize,
}

impl Default for ShrinkOptions {
    fn default() -> Self {
        ShrinkOptions { margin: 32.0, voxel: 8.0, max_pieces: 8 }
    }
}

#[derive(Default, Debug)]
pub struct ShrinkReport {
    /// Brush id, pieces it became, cuts made in total.
    pub shrunk: Vec<(String, usize, usize)>,
    pub brushes_seen: usize,
}

/// Air cells that touch solid, bucketed so a brush only looks at the cells near it.
pub(crate) struct FrontierIndex {
    m: HashMap<C3, Vec<C3>>,
}

const SHIFT: i32 = 4;

impl FrontierIndex {
    pub(crate) fn new(fill: &Fill) -> Self {
        let mut m: HashMap<C3, Vec<C3>> = HashMap::new();
        for &c in &fill.frontier {
            m.entry((c.0 >> SHIFT, c.1 >> SHIFT, c.2 >> SHIFT)).or_default().push(c);
        }
        FrontierIndex { m }
    }

    /// Frontier cells within `extra` of the brush.
    pub(crate) fn exposed(&self, fill: &Fill, b: &crate::vmf::Brush, extra: f64) -> Vec<C3> {
        let s = fill.grid.s;
        let pad = v3(2.0 * s, 2.0 * s, 2.0 * s);
        let (lo, hi) = (fill.grid.cell_of(b.geo.min - pad), fill.grid.cell_of(b.geo.max + pad));
        let mut out = Vec::new();
        for cz in (lo.2 >> SHIFT)..=(hi.2 >> SHIFT) {
            for cy in (lo.1 >> SHIFT)..=(hi.1 >> SHIFT) {
                for cx in (lo.0 >> SHIFT)..=(hi.0 >> SHIFT) {
                    if let Some(cells) = self.m.get(&(cx, cy, cz)) {
                        for &c in cells {
                            if fill.grid.hits(b, fill.grid.center(c), extra) {
                                out.push(c);
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

fn comp(c: C3, axis: usize) -> i32 {
    [c.0, c.1, c.2][axis]
}

fn vcomp(v: V3, axis: usize) -> f64 {
    [v.x, v.y, v.z][axis]
}

/// Intervals (world units) along `axis` that cover all exposed cells, with gaps wider than `2 * margin`
/// left out.
fn segments(cells: &[C3], axis: usize, o: f64, s: f64, margin: f64) -> Vec<(f64, f64)> {
    let mut coords: Vec<i32> = cells.iter().map(|c| comp(*c, axis)).collect();
    coords.sort_unstable();
    coords.dedup();
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut start = coords[0];
    let mut prev = coords[0];
    let flush = |a: i32, b: i32, out: &mut Vec<(f64, f64)>| {
        out.push((o + a as f64 * s - margin, o + (b + 1) as f64 * s + margin));
    };
    for &c in &coords[1..] {
        if ((c - prev - 1) as f64) * s > 2.0 * margin {
            flush(start, prev, &mut out);
            start = c;
        }
        prev = c;
    }
    flush(start, prev, &mut out);
    out
}

pub(crate) fn renumber(n: &mut Node, next: &mut u64) {
    n.set("id", next.to_string());
    *next += 1;
    for c in n.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("side")) {
        c.set("id", next.to_string());
        *next += 1;
    }
}

pub(crate) fn is_sky(mats: &[String]) -> bool {
    mats.iter().any(|m| {
        let l = m.to_ascii_lowercase();
        l.starts_with("tools/toolsskybox") || l.starts_with("tools/toolsskip")
    })
}

/// Shrink one solid. `None` when nothing changes.
fn shrink_one(
    solid: &Node,
    fill: &Fill,
    idx: &FrontierIndex,
    vis: &crate::voidcut::Vis,
    o: &ShrinkOptions,
    next_id: &mut u64,
) -> Option<(Vec<Node>, usize)> {
    if solid.kids("side").any(|s| s.kids("dispinfo").next().is_some()) {
        return None;
    }
    let b = brush_from_node(solid, true, "", 0)?;
    if b.geo.faces < 4 || !b.blocking() || is_sky(&b.materials) {
        return None;
    }
    let s = fill.grid.s;
    let margin = o.margin.max(2.0 * s);
    let mut cells = idx.exposed(fill, &b, s);
    // faces that something sees only through a gap thinner than a voxel look buried to the grid: add the cells in
    // front of every sampled point that exact geometry says is seen
    for (si, (pl, poly)) in b.planes.iter().zip(&b.geo.polys).enumerate() {
        if poly.len() < 3 || b.materials.get(si).map_or(true, |m| m.to_ascii_lowercase().starts_with("tools/")) {
            continue;
        }
        for p in crate::voidcut::sample_poly_pub(poly, pl.n, 12.0) {
            if vis.front(p, pl.n) == Some(crate::voidcut::Kind::Air) {
                cells.push(fill.grid.cell_of(p + pl.n * (s * 1.5)));
            }
        }
    }
    cells.sort();
    cells.dedup();
    if cells.is_empty() {
        // not touching playable air: the void/buried passes decide whether it stays
        return None;
    }
    let go = fill.grid.o;
    let mut segs: [Vec<(f64, f64)>; 3] = [
        segments(&cells, 0, go.x, s, margin),
        segments(&cells, 1, go.y, s, margin),
        segments(&cells, 2, go.z, s, margin),
    ];
    // too many pieces: merge the most fragmented axis back into one interval
    while segs.iter().map(|v| v.len()).product::<usize>() > o.max_pieces.max(1) {
        let worst = (0..3).max_by_key(|&a| segs[a].len()).unwrap();
        let lo = segs[worst].first().unwrap().0;
        let hi = segs[worst].last().unwrap().1;
        segs[worst] = vec![(lo, hi)];
    }

    let mut pieces: Vec<Node> = Vec::new();
    let mut cuts = 0;
    for &(x0, x1) in &segs[0] {
        for &(y0, y1) in &segs[1] {
            for &(z0, z1) in &segs[2] {
                let (lo, hi) = (v3(x0, y0, z0), v3(x1, y1, z1));
                // an L-shaped exposure makes some boxes empty
                let any = cells.iter().any(|&c| {
                    let p = fill.grid.center(c);
                    (0..3).all(|a| vcomp(p, a) >= vcomp(lo, a) - s && vcomp(p, a) <= vcomp(hi, a) + s)
                });
                if !any {
                    continue;
                }
                let mut piece = solid.clone();
                let n = trim_solid(&mut piece, lo, hi, next_id);
                let ok = brush_from_node(&piece, true, "", 0).map_or(false, |g| crate::sanitize::is_solid(&g.planes, &g.geo) && g.geo.volume > 1.0);
                if !ok {
                    continue;
                }
                cuts += n;
                pieces.push(piece);
            }
        }
    }
    if pieces.is_empty() || (pieces.len() == 1 && cuts == 0) {
        return None;
    }
    // first piece keeps the original ids; the others need their own so ids stay unique
    for p in pieces.iter_mut().skip(1) {
        renumber(p, next_id);
    }
    if let Some(first) = pieces.first_mut() {
        if let Some(id) = solid.get("id") {
            first.set("id", id.to_string());
        }
    }
    Some((pieces, cuts))
}

pub fn run(vmf: &mut Vmf, o: &ShrinkOptions) -> Result<ShrinkReport, String> {
    if vmf.spawns().is_empty() {
        return Err("shrink needs info_player_* spawns to find the playable space".into());
    }
    let fill = {
        let brushes = vmf.brushes();
        let alive = vec![true; brushes.len()];
        fill_vmf(vmf, &brushes, &alive, o.voxel)?
    };
    let idx = FrontierIndex::new(&fill);
    let vis = crate::voidcut::Vis::new(vmf, &fill);
    let mut next_id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    let mut rep = ShrinkReport::default();
    for root in vmf.roots.iter_mut() {
        let is_world = root.name.eq_ignore_ascii_case("world");
        let is_detail = root.name.eq_ignore_ascii_case("entity")
            && root.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("func_detail"));
        if !is_world && !is_detail {
            continue;
        }
        let old = std::mem::take(&mut root.children);
        let mut new = Vec::with_capacity(old.len());
        for c in old {
            if c.name.eq_ignore_ascii_case("solid") {
                rep.brushes_seen += 1;
                if let Some((pieces, cuts)) = shrink_one(&c, &fill, &idx, &vis, o, &mut next_id) {
                    rep.shrunk.push((c.get("id").unwrap_or("").to_string(), pieces.len(), cuts));
                    new.extend(pieces);
                    continue;
                }
            }
            new.push(c);
        }
        root.children = new;
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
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

    /// Sealed 512^3 room with 32-thick walls, plus `extra` brushes and a spawn.
    fn room(extra: &str) -> Vmf {
        let mut t = String::from("world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n");
        t += &solid(10, [-32., -32., -32.], [544., 544., 0.], "dev/floor");
        t += &solid(11, [-32., -32., 512.], [544., 544., 544.], "dev/ceil");
        t += &solid(12, [-32., -32., 0.], [0., 544., 512.], "dev/w");
        t += &solid(13, [512., -32., 0.], [544., 544., 512.], "dev/w");
        t += &solid(14, [0., -32., 0.], [512., 0., 512.], "dev/w");
        t += &solid(15, [0., 512., 0.], [512., 544., 512.], "dev/w");
        t += extra;
        t += "}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"256 256 32\"\n}\n";
        Vmf::parse(&t).unwrap()
    }

    fn find(v: &Vmf, id: &str) -> Vec<crate::vmf::Brush> {
        v.brushes().into_iter().filter(|b| b.id == id).collect()
    }

    #[test]
    fn slab_visible_in_one_spot_is_cut_to_that_spot() {
        // a platform 400 wide in the room that continues 6000 units out under the void
        let mut v = room(&solid(20, [100., 100., 0.], [6000., 300., 16.], "dev/plat"));
        let rep = run(&mut v, &ShrinkOptions { margin: 24.0, voxel: 8.0, max_pieces: 8 }).unwrap();
        assert!(rep.shrunk.iter().any(|s| s.0 == "20"), "{rep:?}");
        let b = &find(&v, "20")[0];
        assert!(b.geo.max.x < 700.0, "max.x = {}", b.geo.max.x);
        assert!((b.geo.min.x - 100.0).abs() < 1e-3);
        assert!(b.materials.iter().any(|m| m == crate::vmf::NODRAW));
    }

    #[test]
    fn beam_seen_at_both_ends_is_split_and_middle_dropped() {
        // two sealed rooms 2.5km apart joined by one long beam; the stretch between them is void
        let x0 = 3000.0;
        let mut extra = solid(30, [100., 100., 100.], [3100., 140., 140.], "dev/beam");
        extra += &solid(40, [x0 - 32., -32., -32.], [x0 + 544., 544., 0.], "dev/floor");
        extra += &solid(41, [x0 - 32., -32., 512.], [x0 + 544., 544., 544.], "dev/ceil");
        extra += &solid(42, [x0 - 32., -32., 0.], [x0, 544., 512.], "dev/w");
        extra += &solid(43, [x0 + 512., -32., 0.], [x0 + 544., 544., 512.], "dev/w");
        extra += &solid(44, [x0, -32., 0.], [x0 + 512., 0., 512.], "dev/w");
        extra += &solid(45, [x0, 512., 0.], [x0 + 512., 544., 512.], "dev/w");
        let mut text = room(&extra).to_text();
        text.push_str("entity\n{\n\"id\" \"3\"\n\"classname\" \"info_teleport_destination\"\n\"origin\" \"3256 256 32\"\n}\n");
        let mut v = Vmf::parse(&text).unwrap();
        let rep = run(&mut v, &ShrinkOptions { margin: 24.0, voxel: 8.0, max_pieces: 8 }).unwrap();
        let beams: Vec<_> = v.brushes().into_iter().filter(|b| b.geo.min.z > 99.0 && b.geo.max.z < 141.0 && b.geo.max.y < 141.0).collect();
        let spans: Vec<(f64, f64)> = beams.iter().map(|b| (b.geo.min.x, b.geo.max.x)).collect();
        assert_eq!(beams.len(), 2, "{spans:?}");
        assert!(beams.iter().all(|b| b.geo.max.x - b.geo.min.x < 1000.0), "{spans:?}");
        assert!(rep.shrunk.iter().any(|s| s.0 == "30" && s.1 == 2), "{rep:?}");
        let mut ids = std::collections::HashSet::new();
        for l in v.to_text().lines() {
            if let Some(r) = l.trim().strip_prefix("\"id\" \"") {
                assert!(ids.insert(r.to_string()), "duplicate id {r}");
            }
        }
    }

    #[test]
    fn brush_fully_inside_view_is_untouched() {
        let mut v = room(&solid(21, [100., 100., 0.], [200., 200., 50.], "dev/crate"));
        let rep = run(&mut v, &ShrinkOptions::default()).unwrap();
        assert!(rep.shrunk.iter().all(|s| s.0 != "21"));
        // shell brushes only lose what is far outside the room; the room-facing surfaces stay put
        let floor = &find(&v, "10")[0];
        assert!(floor.geo.min.x <= 0.0 && floor.geo.max.x >= 512.0 && (floor.geo.max.z - 0.0).abs() < 1e-3);
    }

    #[test]
    fn sky_and_clip_brushes_are_left_alone() {
        let mut v = room(&(solid(22, [100., 100., 0.], [9000., 300., 16.], "tools/toolsskybox") + &solid(23, [100., 320., 0.], [9000., 400., 16.], "tools/toolsplayerclip")));
        let rep = run(&mut v, &ShrinkOptions::default()).unwrap();
        assert!(rep.shrunk.iter().all(|s| s.0 != "22" && s.0 != "23"), "{rep:?}");
    }
}
