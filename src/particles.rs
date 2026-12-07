//! Source 1 `info_particle_system` -> CS2.
//!
//! Source 1 particles are `.pcf` files; CS2 uses `.vpcf`. There is no converter for that, so this stage does what
//! can be done mechanically:
//!  * a name map (`particle_map.txt`, `s1_effect_name = particles/xxx.vpcf`) rewrites `effect_name` for effects
//!    that have a CS2 counterpart; the entity keeps `start_active` and its control-point keys;
//!  * every other effect stays as it is and is listed in `<map>.particles.txt`, with the `.pcf` that defines it
//!    (found in the map's embedded files or the game files), and those `.pcf` files are copied to
//!    `<addon>/particles_src/` so they can be rebuilt by hand.

use crate::assets::Files;
use crate::vmf::Vmf;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

#[derive(Default)]
pub struct Output {
    /// effect name -> (entity ids, mapped vpcf if any)
    pub effects: BTreeMap<String, (Vec<String>, Option<String>)>,
    /// effect name -> pcf that defines it
    pub pcf_of: BTreeMap<String, String>,
    pub log: Vec<String>,
}

pub fn parse_map(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for l in text.lines() {
        let l = l.split("//").next().unwrap_or("").split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = l.split_once('=') {
            let v = v.trim().trim_matches('"').replace('\\', "/");
            if !k.trim().is_empty() && !v.is_empty() {
                m.insert(k.trim().trim_matches('"').to_ascii_lowercase(), v);
            }
        }
    }
    m
}

/// Particle files to search: the map's own and the game's, `particles/*.pcf` (manifest entries included).
fn pcf_candidates(files: &Files) -> Vec<String> {
    let mut v: BTreeSet<String> = files.pak.keys().filter(|k| k.starts_with("particles/") && k.ends_with(".pcf")).cloned().collect();
    if let Some(b) = files.read("particles/particles_manifest.txt") {
        for l in String::from_utf8_lossy(&b).lines() {
            let t: Vec<&str> = l.split('"').collect();
            if t.len() >= 4 && t[1].eq_ignore_ascii_case("file") {
                v.insert(t[3].trim_start_matches('!').replace('\\', "/").to_ascii_lowercase());
            }
        }
    }
    v.into_iter().collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len() + 2).any(|w| w[0] == 0 && &w[1..=needle.len()] == needle && w[needle.len() + 1] == 0)
}

pub fn convert(vmf: &mut Vmf, files: &Files, map: &HashMap<String, String>) -> Output {
    let mut o = Output::default();
    for e in vmf.roots.iter_mut().filter(|r| r.name.eq_ignore_ascii_case("entity")) {
        if !e.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("info_particle_system")) {
            continue;
        }
        let Some(name) = e.get("effect_name").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else { continue };
        let id = e.get("id").unwrap_or("?").to_string();
        let mapped = map.get(&name.to_ascii_lowercase()).cloned();
        if let Some(m) = &mapped {
            e.set("effect_name", m.clone());
        }
        let slot = o.effects.entry(name).or_insert((vec![], mapped));
        slot.0.push(id);
    }
    if o.effects.is_empty() {
        return o;
    }
    let pcfs = pcf_candidates(files);
    let need: Vec<String> = o.effects.iter().filter(|(_, v)| v.1.is_none()).map(|(k, _)| k.clone()).collect();
    for p in &pcfs {
        if need.iter().all(|n| o.pcf_of.contains_key(n)) {
            break;
        }
        let Some(b) = files.read(p) else { continue };
        for n in &need {
            if !o.pcf_of.contains_key(n) && contains(&b, n.as_bytes()) {
                o.pcf_of.insert(n.clone(), p.clone());
            }
        }
    }
    let mapped = o.effects.values().filter(|v| v.1.is_some()).count();
    o.log.push(format!("particles: {} effects on info_particle_system entities, {} mapped to .vpcf, {} need a hand-made .vpcf (see the particles report)", o.effects.len(), mapped, o.effects.len() - mapped));
    o
}

pub fn report(o: &Output) -> String {
    let mut s = String::from("# cs2imp particle report\n# Source 1 .pcf particles cannot be converted automatically; CS2 needs .vpcf.\n# Add 'effect_name = particles/your_effect.vpcf' lines to particle_map.txt and run again to rewrite the entities.\n\n");
    for (n, (ids, mapped)) in &o.effects {
        s.push_str(&match mapped {
            Some(m) => format!("{n}: mapped to {m} ({} entities)\n", ids.len()),
            None => format!("{n}: NOT mapped, {} entities (ids {}), defined in {}\n", ids.len(), ids.join(" "), o.pcf_of.get(n).map_or("an unknown .pcf", |s| s.as_str())),
        });
    }
    s
}

/// Copy the `.pcf` files the unmapped effects live in to `<addon>/particles_src/`, and write the report there.
pub fn write(o: &Output, files: &Files, addon_content: &Path, map: &str) -> Result<(), String> {
    if o.effects.is_empty() {
        return Ok(());
    }
    let dir = addon_content.join("particles_src");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    fs::write(dir.join(format!("{map}.particles.txt")), report(o)).map_err(|e| e.to_string())?;
    for p in o.pcf_of.values().collect::<BTreeSet<_>>() {
        if let (Some(b), Some(n)) = (files.read(p), p.rsplit('/').next()) {
            fs::write(dir.join(n), b).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_effects_are_rewritten_and_others_reported_with_their_pcf() {
        let mut v = Vmf::parse("entity\n{\n\"id\" \"1\"\n\"classname\" \"info_particle_system\"\n\"effect_name\" \"Torch_Fire\"\n\"start_active\" \"1\"\n}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"info_particle_system\"\n\"effect_name\" \"my_smoke\"\n}\n").unwrap();
        let mut pak = HashMap::new();
        let mut pcf = b"<!-- dmx -->\0".to_vec();
        pcf.extend_from_slice(b"my_smoke\0DmeParticleSystem\0");
        pak.insert("particles/custom.pcf".to_string(), pcf);
        let (files, _) = Files::open(None, pak);
        let map = parse_map("# c\ntorch_fire = particles/fx/torch.vpcf\n");
        let o = convert(&mut v, &files, &map);
        assert_eq!(v.roots[0].get("effect_name"), Some("particles/fx/torch.vpcf"));
        assert_eq!(v.roots[1].get("effect_name"), Some("my_smoke"));
        assert_eq!(o.pcf_of.get("my_smoke").map(|s| s.as_str()), Some("particles/custom.pcf"));
        let r = report(&o);
        assert!(r.contains("NOT mapped") && r.contains("particles/custom.pcf") && r.contains("mapped to particles/fx/torch.vpcf"));
    }
}
