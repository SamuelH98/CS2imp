//! Before/after statistics and comparison output.

use crate::clean::{Reason, Report};
use crate::geom::{v3, V3};
use crate::vmf::Vmf;

#[derive(Clone, Debug)]
pub struct Stats {
    pub world_brushes: usize,
    pub detail_brushes: usize,
    pub sides: usize,
    pub nodraw_sides: usize,
    pub volume: f64,
    pub entities: usize,
    pub min: V3,
    pub max: V3,
}

pub fn stats(v: &Vmf) -> Stats {
    let mut s = Stats {
        world_brushes: 0,
        detail_brushes: 0,
        sides: 0,
        nodraw_sides: 0,
        volume: 0.0,
        entities: v.entity_count(),
        min: v3(f64::MAX, f64::MAX, f64::MAX),
        max: v3(f64::MIN, f64::MIN, f64::MIN),
    };
    for b in v.brushes() {
        if b.world {
            s.world_brushes += 1;
        } else {
            s.detail_brushes += 1;
        }
        s.sides += b.planes.len();
        s.nodraw_sides += b.nodraw_sides();
        s.volume += b.geo.volume;
        if b.geo.faces >= 4 {
            s.min = s.min.min(b.geo.min);
            s.max = s.max.max(b.geo.max);
        }
    }
    s
}

fn row(label: &str, a: f64, b: f64, fmt_int: bool) {
    let d = b - a;
    if fmt_int {
        println!("  {label:<22}{:>14.0}{:>14.0}{:>+14.0}", a, b, d);
    } else {
        println!("  {label:<22}{:>14.1}{:>14.1}{:>+14.1}", a, b, d);
    }
}

pub fn print_compare(a: &Stats, b: &Stats, la: &str, lb: &str) {
    println!("  {:<22}{:>14}{:>14}{:>14}", "", la, lb, "delta");
    row("world brushes", a.world_brushes as f64, b.world_brushes as f64, true);
    row("func_detail brushes", a.detail_brushes as f64, b.detail_brushes as f64, true);
    row("brush sides", a.sides as f64, b.sides as f64, true);
    row("nodraw sides", a.nodraw_sides as f64, b.nodraw_sides as f64, true);
    let pa = 100.0 * a.nodraw_sides as f64 / a.sides.max(1) as f64;
    let pb = 100.0 * b.nodraw_sides as f64 / b.sides.max(1) as f64;
    row("nodraw %", pa, pb, false);
    row("brush volume (u^3)", a.volume, b.volume, false);
    row("entities", a.entities as f64, b.entities as f64, true);
    if a.min.x <= a.max.x && b.min.x <= b.max.x {
        let ext = |s: &Stats| s.max - s.min;
        let (ea, eb) = (ext(a), ext(b));
        println!(
            "  {:<22}{:>16}{:>16}",
            "extent (x y z)",
            format!("{:.0}x{:.0}x{:.0}", ea.x, ea.y, ea.z),
            format!("{:.0}x{:.0}x{:.0}", eb.x, eb.y, eb.z)
        );
    }
}

pub fn print_report(rep: &Report) {
    println!("  removed by pass:");
    for r in [Reason::Degenerate, Reason::Tumor, Reason::Void, Reason::Buried] {
        println!("    {:<16}{}", r.label(), rep.count(r));
    }
    if !rep.culled.is_empty() {
        println!("    {:<16}{} sides -> nodraw", "face-cull", rep.culled.len());
    }
    for n in &rep.notes {
        println!("  note: {n}");
    }
}

pub fn report_text(rep: &Report, vmf: &Vmf) -> String {
    let mut s = String::new();
    s.push_str(&format!("skyname: {}\n", vmf.skyname().unwrap_or_else(|| "<none>".into())));
    s.push_str(&format!("spawns: {}  sky_camera: {}\n", vmf.spawns().len(), vmf.sky_cameras().len()));
    for n in &rep.notes {
        s.push_str(&format!("note: {n}\n"));
    }
    s.push_str(&format!("culled sides: {}\n", rep.culled.len()));
    s.push_str("\nsolid_id\treason\n");
    for (id, r) in &rep.removed {
        s.push_str(&format!("{id}\t{}\n", r.label()));
    }
    s.push_str("\nsolid_id\tside_index (retextured to nodraw)\n");
    for (id, si) in &rep.culled {
        s.push_str(&format!("{id}\t{si}\n"));
    }
    s
}
