//! Lighting probe placement.
//!
//! Source 1 maps carry `env_cubemap` entities that the CS2 importer drops, so an imported map has no
//! reflections and no ambient probes. CS2 wants `env_combined_light_probe_volume` entities (light
//! probe volume + box-projected cubemap in one) covering every playable space. This pass tiles the
//! sealed playable air (from the same flood fill the cleaner uses) with such volumes.

use crate::clean::build_fill;
use crate::geom::{v3, V3};
use crate::kv::Node;
use crate::vmf::Vmf;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct Probe {
    pub origin: V3,
    /// Relative to `origin`.
    pub mins: V3,
    pub maxs: V3,
}

pub struct ProbeOpts {
    /// Max tile edge in units; tiles are shrunk to the air they contain.
    pub tile: f64,
    pub margin: f64,
    pub voxel: f64,
    pub max_probes: usize,
}

impl Default for ProbeOpts {
    fn default() -> Self {
        ProbeOpts { tile: 1024.0, margin: 16.0, voxel: 16.0, max_probes: 128 }
    }
}

pub fn plan(vmf: &Vmf, o: &ProbeOpts) -> Result<Vec<Probe>, String> {
    let spawns = vmf.spawns();
    if spawns.is_empty() {
        return Err("no info_player_* entities: cannot tell which space is playable".into());
    }
    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = build_fill(&brushes, &alive, &spawns, o.voxel)?;
    let mut tile = o.tile;
    for _ in 0..6 {
        let mut tiles: HashMap<(i64, i64, i64), (V3, V3, u64)> = HashMap::new();
        let h = 0.5 * fill.grid.s;
        fill.air.for_each(|c| {
            let p = fill.grid.center(c);
            let k = ((p.x / tile).floor() as i64, (p.y / tile).floor() as i64, (p.z / tile).floor() as i64);
            let (lo, hi) = (p - v3(h, h, h), p + v3(h, h, h));
            tiles
                .entry(k)
                .and_modify(|t| {
                    t.0 = t.0.min(lo);
                    t.1 = t.1.max(hi);
                    t.2 += 1;
                })
                .or_insert((lo, hi, 1));
        });
        let min_cells = ((64.0 / fill.grid.s).powi(3)).max(1.0) as u64;
        let mut out: Vec<Probe> = tiles
            .values()
            .filter(|t| t.2 >= min_cells)
            .map(|&(lo, hi, _)| {
                let m = v3(o.margin, o.margin, o.margin);
                let (lo, hi) = (lo - m, hi + m);
                let c = (lo + hi) * 0.5;
                Probe { origin: c, mins: lo - c, maxs: hi - c }
            })
            .collect();
        if out.len() <= o.max_probes || tile > 1e6 {
            out.sort_by(|a, b| {
                (a.origin.x, a.origin.y, a.origin.z).partial_cmp(&(b.origin.x, b.origin.y, b.origin.z)).unwrap()
            });
            return Ok(out);
        }
        tile *= 1.5;
    }
    Err("could not fit the playable space into the probe budget; raise --max-probes".into())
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
    let mut s = format!("{} env_combined_light_probe_volume entities\n\n# origin | box_mins | box_maxs\n", probes.len());
    for p in probes {
        s += &format!(
            "{} {} {} | {} {} {} | {} {} {}\n",
            f(p.origin.x), f(p.origin.y), f(p.origin.z), f(p.mins.x), f(p.mins.y), f(p.mins.z), f(p.maxs.x), f(p.maxs.y), f(p.maxs.z)
        );
    }
    s
}
