//! 3D skybox separation.
//!
//! In Source 1 the 3D skybox is geometry sitting elsewhere in the same map, tied to a `sky_camera`.
//! In CS2 it is a *separate* map (Map Type = 3D Skybox) with the `sky_camera` at the origin, and the
//! main map references it with a `skybox_reference` entity. Valve's importer often leaves the skybox
//! geometry merged into the main map; this module splits it out.

use crate::clean::build_fill;
use crate::geom::{v3, V3};
use crate::kv::Node;
use crate::vmf::{parse_origin, Vmf};
use std::collections::HashSet;

pub struct SkySplit {
    pub sky: Vmf,
    pub moved_brushes: usize,
    pub moved_entities: usize,
    pub offset: V3,
    pub warnings: Vec<String>,
}

fn fmt(x: f64) -> String {
    let r = (x * 1e4).round() / 1e4;
    let s = format!("{}", if r == 0.0 { 0.0 } else { r });
    s
}

fn nums(s: &str) -> Vec<f64> {
    let c: String = s.chars().map(|c| if "()[]".contains(c) { ' ' } else { c }).collect();
    c.split_whitespace().filter_map(|t| t.parse().ok()).collect()
}

/// Translate every absolute coordinate under `n` by `t`, keeping texture alignment intact.
fn translate(n: &mut Node, t: V3) {
    match n.name.to_ascii_lowercase().as_str() {
        "side" => {
            if let Some(pl) = n.get("plane").map(nums) {
                if pl.len() == 9 {
                    let p = |i: usize| format!("({} {} {})", fmt(pl[i] + t.x), fmt(pl[i + 1] + t.y), fmt(pl[i + 2] + t.z));
                    n.set("plane", format!("{} {} {}", p(0), p(3), p(6)));
                }
            }
            for key in ["uaxis", "vaxis"] {
                if let Some(v) = n.get(key).map(nums) {
                    if v.len() == 5 && v[4].abs() > 1e-9 {
                        let shift = v[3] - (v[0] * t.x + v[1] * t.y + v[2] * t.z) / v[4];
                        n.set(key, format!("[{} {} {} {}] {}", fmt(v[0]), fmt(v[1]), fmt(v[2]), fmt(shift), fmt(v[4])));
                    }
                }
            }
        }
        "dispinfo" => {
            if let Some(v) = n.get("startposition").map(nums) {
                if v.len() == 3 {
                    n.set("startposition", format!("[{} {} {}]", fmt(v[0] + t.x), fmt(v[1] + t.y), fmt(v[2] + t.z)));
                }
            }
        }
        "entity" => {
            if let Some(o) = n.get("origin").and_then(parse_origin) {
                n.set("origin", format!("{} {} {}", fmt(o.x + t.x), fmt(o.y + t.y), fmt(o.z + t.z)));
            }
        }
        _ => {}
    }
    for c in n.children.iter_mut() {
        translate(c, t);
    }
}

pub fn split_skybox(vmf: &mut Vmf, voxel: f64) -> Result<Option<SkySplit>, String> {
    let cams = vmf.sky_cameras();
    let Some(&cam) = cams.first() else { return Ok(None) };
    let mut warnings = Vec::new();
    if cams.len() > 1 {
        warnings.push(format!("{} sky_camera entities found; using the first", cams.len()));
    }

    let brushes = vmf.brushes();
    let alive = vec![true; brushes.len()];
    let fill = build_fill(&brushes, &alive, &[cam], voxel).map_err(|e| format!("3D skybox: {e}"))?;

    // Region = bounds of everything bordering the sky camera's sealed air.
    let mut bounds: Option<(V3, V3)> = None;
    for b in &brushes {
        if b.geo.faces >= 4 && fill.touches_air(b) {
            bounds = Some(match bounds {
                None => (b.geo.min, b.geo.max),
                Some((a, z)) => (a.min(b.geo.min), z.max(b.geo.max)),
            });
        }
    }
    let Some((rmin, rmax)) = bounds else {
        return Err("3D skybox: no geometry surrounds the sky_camera".into());
    };
    let m = v3(2.0, 2.0, 2.0);
    let (lo, hi) = (rmin - m, rmax + m);
    let inside = |a: V3, z: V3| a.x >= lo.x && a.y >= lo.y && a.z >= lo.z && z.x <= hi.x && z.y <= hi.y && z.z <= hi.z;

    // the playable map must not live inside the sky region
    for sp in vmf.spawns() {
        if inside(sp, sp) {
            return Err("3D skybox: player spawns lie inside the sky region; sky_camera is probably in the playable map".into());
        }
    }

    let sky_ids: HashSet<String> = brushes
        .iter()
        .filter(|b| b.world && b.geo.faces >= 4 && inside(b.geo.min, b.geo.max))
        .map(|b| b.id.clone())
        .collect();

    // collect world solids + entities to move
    let t = v3(-cam.x, -cam.y, -cam.z);
    let mut sky_world: Vec<Node> = Vec::new();
    if let Some(w) = vmf.roots.iter().find(|n| n.name.eq_ignore_ascii_case("world")) {
        for c in &w.children {
            if c.name.eq_ignore_ascii_case("solid") && c.get("id").map_or(false, |i| sky_ids.contains(i)) {
                sky_world.push(c.clone());
            }
        }
    }
    let mut sky_entities: Vec<Node> = Vec::new();
    let mut keep: Vec<Node> = Vec::new();
    let all = std::mem::take(&mut vmf.roots);
    let mut template_world: Option<Node> = None;
    let mut version: Option<Node> = None;
    for n in all {
        if n.name.eq_ignore_ascii_case("versioninfo") {
            version = Some(n.clone());
        }
        if n.name.eq_ignore_ascii_case("world") {
            let mut w = Node::new("world");
            w.props = n.props.clone();
            template_world = Some(w);
        }
        if n.name.eq_ignore_ascii_case("entity") {
            let class = n.get("classname").unwrap_or("").to_string();
            let moved = if let Some((a, z)) = Vmf::node_bounds(&n) {
                inside(a, z)
            } else if let Some(o) = n.get("origin").and_then(parse_origin) {
                inside(o, o)
            } else {
                false
            };
            if moved || class == "sky_camera" {
                sky_entities.push(n);
                continue;
            }
        }
        keep.push(n);
    }
    vmf.roots = keep;
    let removed = vmf.remove_world_solids(&sky_ids);

    let mut world = template_world.unwrap_or_else(|| Node::new("world"));
    world.children = sky_world;
    let mut roots = Vec::new();
    if let Some(v) = version {
        roots.push(v);
    }
    roots.push(world);
    roots.extend(sky_entities.iter().cloned());
    for r in roots.iter_mut().filter(|r| !r.name.eq_ignore_ascii_case("versioninfo")) {
        translate(r, t);
    }
    let moved_entities = sky_entities.len();
    Ok(Some(SkySplit { sky: Vmf { roots }, moved_brushes: removed, moved_entities, offset: t, warnings }))
}

pub const MANUAL_STEPS: &str = "\
Next steps in CS2 Hammer after importing both maps:
  1. Open the imported *_skybox map -> Map > Map Properties -> Map Type = 3D Skybox.
  2. In the main map, add a skybox_reference entity at the world origin and point the map's
     skybox setting at the skybox map (see Valve's '3D Skybox Creation' page).
  3. Copy (don't move) the main map's light_environment and env_sky into the skybox map.";

#[cfg(test)]
mod tests {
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
    fn splits_sky_region_and_recenters() {
        let mut main = Vmf::parse(&gen("--sky")).unwrap();
        let before = main.brushes().len();
        let split = split_skybox(&mut main, 8.0).unwrap().expect("sky_camera present");
        assert_eq!(split.moved_brushes, 7, "6 shell brushes + 1 floating brush");
        assert_eq!(main.brushes().len(), before - 7);
        assert!(main.sky_cameras().is_empty(), "main must not keep the sky_camera");
        // sky map: camera at origin, all brushes centred around it
        let cams = split.sky.sky_cameras();
        assert_eq!(cams.len(), 1);
        assert!(cams[0].len() < 1e-6);
        let sb = split.sky.brushes();
        assert_eq!(sb.len(), 7);
        assert!(sb.iter().all(|b| b.geo.max.x < 300.0 && b.geo.min.x > -300.0));
        // prop moved too (entity w/o solids, origin inside region)
        assert_eq!(split.moved_entities, 2);
        // texture alignment preserved: uaxis [1 0 0 0] 0.25 shifted by -T.x/scale = +4*20128
        let w = split.sky.roots.iter().find(|n| n.name == "world").unwrap();
        let side = w.children[0].kids("side").next().unwrap();
        let u = nums(side.get("uaxis").unwrap());
        assert!((u[3] - 4.0 * 20128.0).abs() < 1e-3, "got {}", u[3]);
    }

    #[test]
    fn no_sky_camera_is_a_noop() {
        let mut v = Vmf::parse(&gen("")).unwrap();
        assert!(split_skybox(&mut v, 8.0).unwrap().is_none());
    }

    #[test]
    fn main_map_still_cleans_after_split() {
        use crate::clean::{analyze, Options, Reason};
        let mut main = Vmf::parse(&gen("--sky")).unwrap();
        split_skybox(&mut main, 8.0).unwrap();
        let r = analyze(&main, &Options::default());
        // far brush, brush behind the wall and the nodraw filler in the floor; none from the sky
        assert_eq!(r.count(Reason::Void), 3, "no sky brushes removed");
    }
}

