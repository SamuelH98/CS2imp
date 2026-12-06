//! Source 1 sun / ambient / fog -> CS2 entities.
//!
//! * `light_environment`: the S1 keys (`_light`, `_ambient`, `pitch`, `angles`) are kept, and the
//!   Source 2 keys (`color`, `brightness`, `skytexture`, `skycolor`, ...) are added next to them.
//! * `env_fog_controller` -> `env_gradient_fog` (colour, start/end distance, max opacity).
//! * an `env_sky` pointing at the converted sky material is added when there is none, and
//!   `light_environment` uses it as its IBL source.
//! The brightness mapping is a heuristic (see `LightOpts::sun_scale`): tune it against a bake.

use crate::geom::V3;
use crate::kv::Node;
use crate::trim::max_id;
use crate::vmf::Vmf;

pub struct LightOpts {
    /// Material path of the converted sky, e.g. `materials/skybox/sky_hellfire/hellfire.vmat`.
    pub sky_material: Option<String>,
    /// S2 brightness = S1 `_light` intensity * sun_scale.
    pub sun_scale: f64,
    pub convert_fog: bool,
    /// World z range, so the fog gradient can be made height-independent.
    pub z_range: Option<(f64, f64)>,
}

impl Default for LightOpts {
    fn default() -> Self {
        LightOpts { sky_material: None, sun_scale: 0.01, convert_fog: true, z_range: None }
    }
}

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().filter_map(|t| t.parse().ok()).collect()
}

fn n(x: f64) -> String {
    let r = (x * 1000.0).round() / 1000.0;
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

fn class(e: &Node) -> String {
    e.get("classname").unwrap_or("").to_ascii_lowercase()
}

/// RGB (0..255) and intensity from a Source 1 "R G B I" string. HDR "-1 -1 -1 1" means "use LDR".
fn rgbi(e: &Node, hdr_key: &str, ldr_key: &str) -> Option<([f64; 3], f64)> {
    let v = nums(e.get(ldr_key).or_else(|| e.get(hdr_key))?);
    if v.len() < 3 {
        return None;
    }
    Some(([v[0], v[1], v[2]], v.get(3).copied().unwrap_or(200.0)))
}

pub fn convert(vmf: &mut Vmf, o: &LightOpts) -> Vec<String> {
    let mut log = vec![];
    let mut next_id = vmf.roots.iter().map(max_id).max().unwrap_or(0) + 1;
    let sky_name = "cs2imp_sky";
    let mut have_env_sky = false;
    let mut sun_origin = V3 { x: 0.0, y: 0.0, z: 0.0 };

    for e in vmf.roots.iter_mut().filter(|r| r.name.eq_ignore_ascii_case("entity")) {
        if class(e) == "env_sky" {
            have_env_sky = true;
        }
    }

    let mut new_ents: Vec<Node> = vec![];
    let mut sun_seen = false;
    let mut fog_done = false;
    let mut drop_ids: Vec<String> = vec![];

    for e in vmf.roots.iter_mut().filter(|r| r.name.eq_ignore_ascii_case("entity")) {
        match class(e).as_str() {
            "light_environment" if !sun_seen => {
                sun_seen = true;
                if let Some(v) = nums(e.get("origin").unwrap_or("0 0 0")).get(0..3) {
                    sun_origin = V3 { x: v[0], y: v[1], z: v[2] };
                }
                if let Some((c, i)) = rgbi(e, "_lightHDR", "_light") {
                    // HDR keys of -1 mean "same as LDR"; prefer the LDR value in that case
                    e.set("color", format!("{} {} {}", c[0] as i64, c[1] as i64, c[2] as i64));
                    e.set("brightness", n(i * o.sun_scale));
                    log.push(format!("light_environment: sun colour {:?} intensity {} -> brightness {}", c, i, n(i * o.sun_scale)));
                }
                // direction: `pitch` is the negated pitch and overrides angles[0]
                let ang = nums(e.get("angles").unwrap_or("0 0 0"));
                let yaw = ang.get(1).copied().unwrap_or(0.0);
                let pitch = match e.get("pitch").and_then(|p| p.trim().parse::<f64>().ok()) {
                    Some(p) => -p,
                    None => ang.first().copied().unwrap_or(0.0),
                };
                e.set("angles", format!("{} {} 0", n(pitch), n(yaw)));
                log.push(format!("light_environment: sun direction pitch {} yaw {}", n(pitch), n(yaw)));
                if o.sky_material.is_some() {
                    e.set("skytexture", sky_name.into());
                    e.set("skytexturescale", "1".into());
                    log.push(format!("light_environment: sky IBL source -> env_sky '{sky_name}'"));
                }
                if let Some((c, i)) = rgbi(e, "_ambientHDR", "_ambient") {
                    e.set("skycolor", format!("{} {} {}", c[0] as i64, c[1] as i64, c[2] as i64));
                    e.set("skyintensity", n(i / 200.0));
                    log.push(format!("light_environment: ambient {:?} x{} -> skycolor / skyintensity (used when no IBL sky is set)", c, n(i / 200.0)));
                }
                e.set("angulardiameter", "1".into());
            }
            "env_fog_controller" if o.convert_fog => {
                if fog_done {
                    continue;
                }
                fog_done = true;
                let enabled = e.get("fogenable").map_or(true, |v| v.trim() != "0");
                if let Some(id) = e.get("id") {
                    drop_ids.push(id.to_string());
                }
                if !enabled {
                    log.push("env_fog_controller: fog disabled in the source map, not converted".into());
                    continue;
                }
                let col = nums(e.get("fogcolor").unwrap_or("128 128 128"));
                let start = nums(e.get("fogstart").unwrap_or("0")).first().copied().unwrap_or(0.0);
                let end = nums(e.get("fogend").unwrap_or("0")).first().copied().unwrap_or(0.0);
                let dens = nums(e.get("fogmaxdensity").unwrap_or("1")).first().copied().unwrap_or(1.0);
                let (z0, z1) = o.z_range.unwrap_or((-16384.0, 16384.0));
                let mut g = Node::new("entity");
                g.set("id", next_id.to_string());
                next_id += 1;
                g.set("classname", "env_gradient_fog".into());
                g.set("origin", e.get("origin").unwrap_or("0 0 0").into());
                g.set("fogcolor", format!("{} {} {}", col.first().copied().unwrap_or(128.0) as i64, col.get(1).copied().unwrap_or(128.0) as i64, col.get(2).copied().unwrap_or(128.0) as i64));
                g.set("fogstart", n(start));
                g.set("fogend", n(end));
                g.set("fogmaxopacity", n(dens));
                // S1 fog is distance-only; make the height gradient so wide it is flat across the map
                g.set("fogstartheight", n(z0 - 50000.0));
                g.set("fogendheight", n(z1 + 50000.0));
                log.push(format!("env_fog_controller -> env_gradient_fog: colour {:?} start {} end {} max opacity {}", &col[..col.len().min(3)], n(start), n(end), n(dens)));
                new_ents.push(g);
            }
            _ => {}
        }
    }
    vmf.roots.retain(|r| !(r.name.eq_ignore_ascii_case("entity") && r.get("id").map_or(false, |i| drop_ids.iter().any(|d| d == i))));

    if let (Some(mat), false) = (&o.sky_material, have_env_sky) {
        let mut s = Node::new("entity");
        s.set("id", next_id.to_string());
        next_id += 1;
        s.set("classname", "env_sky".into());
        s.set("targetname", sky_name.into());
        s.set("origin", format!("{} {} {}", n(sun_origin.x), n(sun_origin.y), n(sun_origin.z)));
        s.set("skyname", mat.clone());
        s.set("tint_color", "255 255 255".into());
        log.push(format!("added env_sky '{sky_name}' -> {mat}"));
        new_ents.push(s);
    }
    let _ = next_id;
    vmf.roots.extend(new_ents);
    if !sun_seen {
        log.push("no light_environment in the map: no sun/ambient converted".into());
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vmf() -> Vmf {
        Vmf::parse(
            "world\n{\n\"id\" \"1\"\n\"classname\" \"worldspawn\"\n\"skyname\" \"x\"\n}\n\
             entity\n{\n\"id\" \"5\"\n\"origin\" \"1 2 3\"\n\"pitch\" \"-60\"\n\"angles\" \"60 45 0\"\n\"_light\" \"249 205 176 222\"\n\"_lightHDR\" \"-1 -1 -1 1\"\n\"_ambient\" \"233 142 44 200\"\n\"classname\" \"light_environment\"\n}\n\
             entity\n{\n\"id\" \"6\"\n\"origin\" \"9 9 9\"\n\"fogenable\" \"1\"\n\"fogstart\" \"0.0\"\n\"fogend\" \"9000.0\"\n\"fogmaxdensity\" \"0.8\"\n\"fogcolor\" \"162 79 23\"\n\"classname\" \"env_fog_controller\"\n}\n",
        )
        .unwrap()
    }

    fn ent<'a>(v: &'a Vmf, c: &str) -> Option<&'a Node> {
        v.roots.iter().find(|r| r.get("classname").map_or(false, |x| x == c))
    }

    #[test]
    fn sun_fog_and_sky_are_converted() {
        let mut v = vmf();
        let log = convert(&mut v, &LightOpts { sky_material: Some("materials/skybox/x.vmat".into()), z_range: Some((0.0, 1000.0)), ..Default::default() });
        assert!(!log.is_empty());
        let sun = ent(&v, "light_environment").unwrap();
        assert_eq!(sun.get("color"), Some("249 205 176"));
        assert_eq!(sun.get("brightness"), Some("2.22"));
        assert_eq!(sun.get("angles"), Some("60 45 0"));
        assert_eq!(sun.get("skytexture"), Some("cs2imp_sky"));
        assert_eq!(sun.get("_light"), Some("249 205 176 222"), "source keys are preserved");
        assert!(ent(&v, "env_fog_controller").is_none());
        let fog = ent(&v, "env_gradient_fog").unwrap();
        assert_eq!(fog.get("fogcolor"), Some("162 79 23"));
        assert_eq!(fog.get("fogend"), Some("9000"));
        assert_eq!(fog.get("fogmaxopacity"), Some("0.8"));
        let sky = ent(&v, "env_sky").unwrap();
        assert_eq!(sky.get("skyname"), Some("materials/skybox/x.vmat"));
        // ids are unique
        let mut ids: Vec<_> = v.roots.iter().filter_map(|r| r.get("id")).collect();
        let l = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), l);
    }

    #[test]
    fn disabled_fog_is_dropped_not_converted() {
        let mut v = vmf();
        for r in v.roots.iter_mut() {
            if r.get("classname") == Some("env_fog_controller") {
                r.set("fogenable", "0".into());
            }
        }
        convert(&mut v, &LightOpts::default());
        assert!(ent(&v, "env_gradient_fog").is_none());
    }
}
