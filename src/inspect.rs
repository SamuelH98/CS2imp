//! `cs2imp inspect`: structural summary of a VMF, used to tune the cleaner against real decompiles.

use crate::geom::V3;
use crate::vmf::Vmf;
use std::collections::BTreeMap;

pub fn run(v: &Vmf) -> String {
    let mut o = String::new();
    let brushes = v.brushes();
    let spawns = v.spawns();
    o += &format!("skyname: {}\n", v.skyname().unwrap_or_else(|| "<none>".into()));
    o += &format!("sky_cameras: {}   spawns: {}   brushes: {}\n", v.sky_cameras().len(), spawns.len(), brushes.len());
    if let Some(first) = spawns.first() {
        let (mut lo, mut hi): (V3, V3) = (*first, *first);
        for s in &spawns {
            lo = lo.min(*s);
            hi = hi.max(*s);
        }
        o += &format!("spawn bounds: ({:.0} {:.0} {:.0}) .. ({:.0} {:.0} {:.0})\n", lo.x, lo.y, lo.z, hi.x, hi.y, hi.z);
    }
    let mut cat: BTreeMap<&str, usize> = BTreeMap::new();
    let mut sky_brushes = vec![];
    let mut huge = vec![];
    for b in &brushes {
        let thick = if b.geo.max_face_area > 0.0 { b.geo.volume / b.geo.max_face_area } else { 0.0 };
        let ext = b.geo.max - b.geo.min;
        let c = if b.geo.faces < 4 {
            "degenerate (<4 faces)"
        } else if b.geo.volume < 1.0 {
            "volume < 1"
        } else if thick < 0.1 {
            "sliver (<0.1 thick)"
        } else if thick < 1.0 {
            "thin (0.1-1)"
        } else if thick < 2.0 {
            "thin (1-2)"
        } else if b.all_nodraw() {
            "all-nodraw"
        } else {
            "normal"
        };
        *cat.entry(c).or_default() += 1;
        if b.materials.iter().any(|m| m.eq_ignore_ascii_case("tools/toolsskybox")) {
            sky_brushes.push((b.id.clone(), b.geo.min, b.geo.max, b.materials.len(), b.world));
        }
        if ext.x.max(ext.y).max(ext.z) > 4096.0 {
            huge.push((b.id.clone(), b.class.clone(), ext, thick, b.materials.clone()));
        }
    }
    o += "brush categories:\n";
    for (k, n) in cat {
        o += &format!("  {k:<24} {n}\n");
    }
    o += &format!("brushes using tools/toolsskybox: {}\n", sky_brushes.len());
    for (id, a, z, n, w) in sky_brushes.iter().take(10) {
        o += &format!("  id {id} world={w} sides={n} ({:.0} {:.0} {:.0})..({:.0} {:.0} {:.0})\n", a.x, a.y, a.z, z.x, z.y, z.z);
    }
    o += &format!("brushes with an extent > 4096: {}\n", huge.len());
    for (id, class, e, t, m) in huge.iter().take(15) {
        let mut mm = m.clone();
        mm.sort();
        mm.dedup();
        o += &format!("  id {id} {class} ext {:.0}x{:.0}x{:.0} thick {:.1} mats {:?}\n", e.x, e.y, e.z, t, mm);
    }
    o
}

/// How many brushes are axis-aligned boxes, and how many pairs share a complete face (mergeable fragments).
pub fn box_stats(v: &Vmf) -> String {
    use std::collections::HashMap;
    let brushes = v.brushes();
    let mut boxes = 0usize;
    let mut faces: HashMap<(i64, i64, i64, i64, i64, i64, u8), Vec<usize>> = HashMap::new();
    let q = |x: f64| (x * 8.0).round() as i64;
    for (i, b) in brushes.iter().enumerate() {
        let e = b.geo.max - b.geo.min;
        if b.geo.faces != 6 || (b.geo.volume - e.x * e.y * e.z).abs() > 1e-3 * (1.0 + b.geo.volume) {
            continue;
        }
        boxes += 1;
        let (a, z) = (b.geo.min, b.geo.max);
        // rectangle on each of the 6 sides: (axis, side, rect)
        let r = [
            (0u8, q(a.x), q(a.y), q(a.z), q(z.y), q(z.z), 0u8),
            (0, q(z.x), q(a.y), q(a.z), q(z.y), q(z.z), 1),
            (1, q(a.y), q(a.x), q(a.z), q(z.x), q(z.z), 0),
            (1, q(z.y), q(a.x), q(a.z), q(z.x), q(z.z), 1),
            (2, q(a.z), q(a.x), q(a.y), q(z.x), q(z.y), 0),
            (2, q(z.z), q(a.x), q(a.y), q(z.x), q(z.y), 1),
        ];
        for (k, f) in r.iter().enumerate() {
            let _ = k;
            faces.entry((f.0 as i64, f.1, f.2, f.3, f.4, f.5, 0)).or_default().push(i * 2 + f.6 as usize);
        }
    }
    let mut pairs = 0;
    for (_, v) in &faces {
        if v.len() >= 2 && v.iter().any(|x| x % 2 == 0) && v.iter().any(|x| x % 2 == 1) {
            pairs += 1;
        }
    }
    format!("axis-aligned boxes: {boxes}/{}   full-face-sharing pairs: {pairs}\n", brushes.len())
}
