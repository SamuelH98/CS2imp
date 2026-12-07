//! Geometric brush trimming.
//!
//! A decompile (or a sloppy original) often leaves brushes that run far past the playable space: a
//! floor slab that continues for thousands of units into the void, wall brushes that poke out of the
//! sealed region. Retexturing their faces (`--cull-faces`) hides the faces; this pass actually cuts
//! them: every brush crossing the playable region's padded bounding box is clipped by an
//! axis-aligned plane, which keeps it convex, and the new cut face is `tools/toolsnodraw`.

use crate::clean::build_fill;
use crate::geom::{v3, Plane, V3};
use crate::kv::Node;
use crate::vmf::{brush_from_node, Vmf, NODRAW};

pub struct TrimOptions {
    /// Keep this much beyond the playable air's bounds (wall thickness for wallbangs/clip).
    pub margin: f64,
    pub voxel: f64,
}

impl Default for TrimOptions {
    fn default() -> Self {
        TrimOptions { margin: 128.0, voxel: 8.0 }
    }
}

#[derive(Default)]
pub struct TrimReport {
    pub trimmed: Vec<(String, usize)>, // brush id, number of cuts
    pub bounds: Option<(V3, V3)>,
}

pub(crate) fn max_id(n: &Node) -> u64 {
    let mut m = n.get("id").and_then(|s| s.parse().ok()).unwrap_or(0);
    for c in &n.children {
        m = m.max(max_id(c));
    }
    m
}

fn fmt(x: f64) -> String {
    let r = (x * 1e4).round() / 1e4;
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

/// Three points on the plane `axis = v`, wound so that Plane::from_points gives a normal along `sign`.
fn cut_points(axis: usize, sign: f64, v: f64) -> [V3; 3] {
    let mk = |a: f64, b: f64| match axis {
        0 => v3(v, a, b),
        1 => v3(a, v, b),
        _ => v3(a, b, v),
    };
    let pts = [mk(0.0, 0.0), mk(64.0, 0.0), mk(0.0, 64.0)];
    let want = match axis {
        0 => v3(sign, 0.0, 0.0),
        1 => v3(0.0, sign, 0.0),
        _ => v3(0.0, 0.0, sign),
    };
    match Plane::from_points(pts[0], pts[1], pts[2]) {
        Some(p) if p.n.dot(want) > 0.0 => pts,
        _ => [pts[0], pts[2], pts[1]],
    }
}

pub(crate) fn clip_solid(solid: &mut Node, axis: usize, sign: f64, v: f64, next_id: &mut u64) {
    let p = cut_points(axis, sign, v);
    let pt = |q: V3| format!("({} {} {})", fmt(q.x), fmt(q.y), fmt(q.z));
    let mut side = Node::new("side");
    side.set("id", next_id.to_string());
    *next_id += 1;
    side.set("plane", format!("{} {} {}", pt(p[0]), pt(p[1]), pt(p[2])));
    side.set("material", NODRAW.into());
    side.set("uaxis", "[1 0 0 0] 0.25".into());
    side.set("vaxis", "[0 -1 0 0] 0.25".into());
    side.set("rotation", "0".into());
    side.set("lightmapscale", "16".into());
    side.set("smoothing_groups", "0".into());
    solid.children.push(side);
    // drop sides the new plane removed entirely, so no phantom planes are left behind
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

pub(crate) fn trim_solid(solid: &mut Node, lo: V3, hi: V3, next_id: &mut u64) -> usize {
    if solid.kids("side").any(|s| s.kids("dispinfo").next().is_some()) {
        return 0;
    }
    let mut cuts = 0;
    for axis in 0..3 {
        for &(sign, bound) in &[(1.0, [hi.x, hi.y, hi.z][axis]), (-1.0, [lo.x, lo.y, lo.z][axis])] {
            let Some(b) = brush_from_node(solid, true, "", 0) else { return cuts };
            if b.geo.faces < 4 {
                return cuts;
            }
            let (bmin, bmax) = ([b.geo.min.x, b.geo.min.y, b.geo.min.z][axis], [b.geo.max.x, b.geo.max.y, b.geo.max.z][axis]);
            let crosses = if sign > 0.0 { bmax > bound + 0.01 && bmin < bound - 0.01 } else { bmin < bound - 0.01 && bmax > bound + 0.01 };
            if crosses {
                clip_solid(solid, axis, sign, bound, next_id);
                cuts += 1;
            }
        }
    }
    cuts
}

pub fn run(vmf: &mut Vmf, o: &TrimOptions) -> Result<TrimReport, String> {
    let spawns = vmf.spawns();
    if spawns.is_empty() {
        return Err("trim needs info_player_* spawns to find the playable space".into());
    }
    let (lo, hi) = {
        let brushes = vmf.brushes();
        let alive = vec![true; brushes.len()];
        let fill = build_fill(&brushes, &alive, &spawns, o.voxel)?;
        fill.air_bounds().ok_or("flood fill produced no air")?
    };
    let m = v3(o.margin, o.margin, o.margin);
    let (lo, hi) = (lo - m, hi + m);
    let mut next_id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    let mut rep = TrimReport { bounds: Some((lo, hi)), ..Default::default() };
    for root in vmf.roots.iter_mut() {
        let is_world = root.name.eq_ignore_ascii_case("world");
        let is_detail = root.name.eq_ignore_ascii_case("entity")
            && root.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("func_detail"));
        if !is_world && !is_detail {
            continue;
        }
        for c in root.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("solid")) {
            let id = c.get("id").unwrap_or("").to_string();
            let n = trim_solid(c, lo, hi, &mut next_id);
            if n > 0 {
                rep.trimmed.push((id, n));
            }
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(id: u32, lo: [f64; 3], hi: [f64; 3], mat: &str) -> String {
        let faces: [([f64; 3], [f64; 3]); 6] = [
            ([1., 0., 0.], [hi[0], 0., 0.]),
            ([-1., 0., 0.], [lo[0], 0., 0.]),
            ([0., 1., 0.], [0., hi[1], 0.]),
            ([0., -1., 0.], [0., lo[1], 0.]),
            ([0., 0., 1.], [0., 0., hi[2]]),
            ([0., 0., -1.], [0., 0., lo[2]]),
        ];
        let mut s = format!("solid\n{{\n\"id\" \"{id}\"\n");
        for (k, (n, p)) in faces.iter().enumerate() {
            let axis = n.iter().position(|v| *v != 0.0).unwrap();
            let val = p[axis];
            let sign = n[axis];
            let pts = cut_points(axis, sign, val);
            let f = |q: V3| format!("({} {} {})", q.x, q.y, q.z);
            s += &format!(
                "side\n{{\n\"id\" \"{}\"\n\"plane\" \"{} {} {}\"\n\"material\" \"{mat}\"\n\"uaxis\" \"[1 0 0 0] 0.25\"\n\"vaxis\" \"[0 -1 0 0] 0.25\"\n}}\n",
                id * 10 + k as u32, f(pts[0]), f(pts[1]), f(pts[2])
            );
        }
        s + "}\n"
    }

    fn map(extra: &str) -> Vmf {
        let mut t = String::from("world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n");
        // sealed 512^3 room, 32-thick walls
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

    #[test]
    fn long_slab_is_cut_at_padded_bounds_and_room_untouched() {
        // a slab that starts under the room and runs 9000 units into the void along +x
        let mut v = map(&solid(20, [100., 100., -64.], [9000., 400., -32.], "dev/floor"));
        let rep = run(&mut v, &TrimOptions { margin: 64.0, voxel: 8.0 }).unwrap();
        assert_eq!(rep.trimmed.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), vec!["20"]);
        let b = v.brushes().into_iter().find(|b| b.id == "20").unwrap();
        // room wall outer face is x=544; air bound is ~512; + margin 64 => about 576
        assert!(b.geo.max.x < 700.0 && b.geo.max.x > 520.0, "max.x = {}", b.geo.max.x);
        assert!((b.geo.min.x - 100.0).abs() < 1e-3, "min.x={} max={:?}", b.geo.min.x, b.geo.max);
        assert!(b.materials.iter().any(|m| m == NODRAW), "cut face is nodraw");
        // the room shell is not modified
        for id in ["10", "11", "12", "13", "14", "15"] {
            let b = v.brushes().into_iter().find(|b| b.id == id).unwrap();
            assert_eq!(b.planes.len(), 6, "brush {id}");
        }
    }

    #[test]
    fn brush_entirely_inside_is_untouched() {
        let mut v = map(&solid(21, [100., 100., 0.], [200., 200., 50.], "dev/crate"));
        let rep = run(&mut v, &TrimOptions::default()).unwrap();
        assert!(rep.trimmed.is_empty());
    }
}
