//! Post-import step: make the entities in the importer's prefab `.vmap` files match what cs2imp planned.
//!
//! Valve's `source1import` does not treat cs2imp's generated entities as its own, so after the import:
//!  * our `env_combined_light_probe_volume` entities can come out with the importer's defaults (box size,
//!    no name) instead of the room boxes `probes.rs` worked out. Each one is matched back by its origin and
//!    its `box_mins` / `box_maxs` / `edge_fade_dists` / `targetname` are written into `entity_properties`;
//!  * the importer writes a default cubemap / probe entity of its own. Once at least one cs2imp probe is
//!    confirmed in the output, every other probe-like entity (`env_cubemap`, `env_cubemap_box`,
//!    `env_light_probe_volume`, `env_combined_light_probe_volume`) is removed, subtree and
//!    `map_subasset_reference_*` bookkeeping included. With no cs2imp probe found nothing is removed, so a map
//!    never ends up with no cubemap at all;
//!  * entities that had a `targetname` in the prepared VMF but came out nameless (matched by class + origin,
//!    only when that match is unique) get their name back, so outputs and `parentname` links work again.
//!
//! Same safety rules as `prefabs.rs`: every output is re-parsed and checked before it replaces anything,
//! the first backup of a file is the importer's original (`*.vmap.cs2imp_bak`, `cs2imp prefabs --restore`).
//!
//! NOT verified here (no Hammer / CS2 available): which `entity_properties` keys the importer writes for
//! `env_combined_light_probe_volume`, and in which prefab Valve's default cubemap ends up. The step logs the
//! keys it found, so a mismatch shows in `last_run.log`.

use crate::dmx::{Attr, Doc, Name, Scalar, Value};
use crate::geom::{v3, V3};
use crate::prefabs::{bump_element_refs, check, entity_class, find_prefab, read_subassets, world_of, write_subassets, write_vmap_safely, PREFABS};
use crate::probes::{f, probe_name, Probe};
use crate::vmf::{parse_origin, Vmf};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// The class cs2imp's own probes have.
pub const PROBE_CLASS: &str = "env_combined_light_probe_volume";
/// Everything that counts as "a probe / cubemap the importer made on its own".
pub const PROBE_LIKE: [&str; 4] = ["env_cubemap", "env_cubemap_box", "env_light_probe_volume", PROBE_CLASS];
/// How far (units) a prefab entity's origin may be from the planned one and still be the same probe.
const ORIGIN_TOL: f64 = 1.0;
/// ...and for name restoring (point entities only; the importer keeps origins to float precision).
const NAME_TOL: f64 = 0.5;

#[derive(Clone, Debug)]
pub struct ProbeSpec {
    pub name: String,
    pub origin: V3,
    /// Relative to `origin`.
    pub mins: V3,
    pub maxs: V3,
    pub fade: V3,
}

/// The planned probes in plan order, named like `probes::insert` names them.
pub fn specs(plan: &[Probe]) -> Vec<ProbeSpec> {
    plan.iter()
        .enumerate()
        .map(|(i, p)| ProbeSpec { name: probe_name(i), origin: p.origin, mins: p.mins, maxs: p.maxs, fade: p.fade })
        .collect()
}

#[derive(Clone, Debug)]
pub struct NameHint {
    pub class: String,
    pub origin: V3,
    pub name: String,
}

/// Every named entity of the VMF that has an origin (what the importer was given).
pub fn hints_from_vmf(vmf: &Vmf) -> Vec<NameHint> {
    vmf.roots
        .iter()
        .filter(|n| n.name.eq_ignore_ascii_case("entity"))
        .filter_map(|e| {
            let name = e.get("targetname").filter(|t| !t.is_empty())?;
            let class = e.get("classname")?;
            let origin = e.get("origin").and_then(parse_origin)?;
            Some(NameHint { class: class.to_string(), origin, name: name.to_string() })
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Fixes {
    /// cs2imp probes found in the prefabs.
    pub matched: usize,
    /// ...of which got at least one property written.
    pub patched: usize,
    pub renamed: usize,
    pub removed: usize,
    pub log: Vec<String>,
}

fn class_matches(vmap_class: &str, vmf_class: &str) -> bool {
    vmap_class.eq_ignore_ascii_case(vmf_class) || (vmf_class.eq_ignore_ascii_case("light") && vmap_class.to_ascii_lowercase().starts_with("light_omni"))
}

fn attr_name(d: &Doc, a: &Attr) -> String {
    match &a.name {
        Name::Idx(i) => String::from_utf8_lossy(d.string(*i)).into_owned(),
        Name::Inline(b) => String::from_utf8_lossy(b).into_owned(),
    }
}

/// A CMapEntity's `origin` (three little-endian f32).
fn origin_of(d: &Doc, ent: usize) -> Option<V3> {
    match &d.attr(ent, "origin")?.value {
        Value::One(Scalar::Raw(b)) if b.len() == 12 => {
            let g = |i: usize| f32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]) as f64;
            Some(v3(g(0), g(1), g(2)))
        }
        _ => None,
    }
}

fn dist(a: V3, b: V3) -> f64 {
    let d = a - b;
    d.dot(d).sqrt()
}

fn v3s(p: V3) -> String {
    format!("{} {} {}", f(p.x), f(p.y), f(p.z))
}

/// Set a string property of `entity_properties`, adding it when the importer did not write it. Returns whether
/// anything changed.
fn set_prop(d: &mut Doc, props: usize, key: &str, val: &str) -> bool {
    if d.attr_str(props, key).as_deref() == Some(val) {
        return false;
    }
    let vi = d.intern(val.as_bytes());
    if let Some(a) = d.attr_mut(props, key) {
        if a.ty == 5 {
            a.value = Value::One(Scalar::StrIdx(vi));
            return true;
        }
        return false; // not a plain string property: leave it alone
    }
    let ni = d.intern(key.as_bytes());
    d.elements[props].attrs.push(Attr { name: Name::Idx(ni), ty: 5, value: Value::One(Scalar::StrIdx(vi)) });
    true
}

fn is_empty_prop(d: &Doc, props: usize, key: &str) -> bool {
    d.attr_str(props, key).map_or(true, |s| s.is_empty())
}

/// Delete world-child entities (with their subtrees) and everything that only they referenced. An entity whose
/// subtree is shared with the rest of the file is kept and reported, like `prefabs::move_entities` does.
fn remove_entities(d: &mut Doc, targets: &[usize]) -> Result<(usize, Vec<String>), String> {
    let w = world_of(d)?;
    let mut referrers: Vec<Vec<usize>> = vec![vec![]; d.elements.len()];
    for i in 0..d.elements.len() {
        for r in d.refs_of(i) {
            referrers[r].push(i);
        }
    }
    let mut skipped = vec![];
    let mut picked: Vec<usize> = vec![];
    let mut gone: HashSet<usize> = HashSet::new();
    let mut classes: Vec<String> = vec![];
    for &c in targets {
        let class = entity_class(d, c).unwrap_or_default();
        let mut set: Vec<usize> = vec![];
        let mut inset: HashSet<usize> = HashSet::new();
        let mut st = vec![c];
        while let Some(e) = st.pop() {
            if inset.insert(e) {
                set.push(e);
                st.extend(d.refs_of(e));
            }
        }
        let why = if inset.contains(&0) || inset.contains(&w) {
            Some("its subtree reaches the root or world element")
        } else if referrers[c].iter().any(|&r| r != w) {
            Some("it is referenced by something other than the world's children")
        } else if set.iter().any(|&m| m != c && referrers[m].iter().any(|r| !inset.contains(r))) {
            Some("part of it is shared with elements outside it")
        } else if set.iter().any(|m| gone.contains(m)) {
            Some("its subtree overlaps another removed entity")
        } else {
            None
        };
        match why {
            Some(w) => skipped.push(format!("{class}: kept, {w}")),
            None => {
                gone.extend(set);
                picked.push(c);
                classes.push(class);
            }
        }
    }
    if picked.is_empty() {
        return Ok((0, skipped));
    }
    // the prefix's per-class entity counter
    if let Some(mut s) = read_subassets(d)? {
        for class in &classes {
            s.remove("entity", class, 1);
        }
        write_subassets(d, &s);
    }
    {
        let kids = d.attr_mut(w, "children").ok_or("world has no `children`")?;
        if let Value::Many(v) = &mut kids.value {
            v.retain(|s| !matches!(s, Scalar::Element(i) if *i >= 0 && picked.contains(&(*i as usize))));
        }
    }
    let mut remap = vec![-1i32; d.elements.len()];
    let mut n = 0;
    for i in 0..d.elements.len() {
        if !gone.contains(&i) {
            remap[i] = n;
            n += 1;
        }
    }
    let old = std::mem::take(&mut d.elements);
    for (i, mut el) in old.into_iter().enumerate() {
        if gone.contains(&i) {
            continue;
        }
        bump_element_refs(&mut el, &remap)?;
        d.elements.push(el);
    }
    Ok((picked.len(), skipped))
}

/// The pure part: patch / rename / remove inside already-parsed prefab documents. Returns what happened and
/// which documents changed.
pub fn fix_docs(docs: &mut [Option<Doc>], probes: &[ProbeSpec], hints: &[NameHint]) -> Result<(Fixes, Vec<bool>), String> {
    let mut fx = Fixes::default();
    let mut changed = vec![false; docs.len()];
    let mut used = vec![false; probes.len()];
    // probe-like entities that are not ours, per document
    let mut others: Vec<Vec<(usize, String, V3)>> = vec![vec![]; docs.len()];
    let mut keys_logged = false;

    for (di, slot) in docs.iter_mut().enumerate() {
        let Some(d) = slot.as_mut() else { continue };
        let w = world_of(d)?;
        for c in d.attr_els(w, "children") {
            if d.class_of(c) != b"CMapEntity" {
                continue;
            }
            let (Some(class), Some(props)) = (entity_class(d, c), d.attr_el(c, "entity_properties")) else { continue };
            let origin = origin_of(d, c).unwrap_or(v3(0.0, 0.0, 0.0));
            if PROBE_LIKE.iter().any(|k| k.eq_ignore_ascii_case(&class)) {
                // ours? the same origin as a planned probe that is still unclaimed
                let best = if class.eq_ignore_ascii_case(PROBE_CLASS) {
                    (0..probes.len()).filter(|&j| !used[j]).map(|j| (dist(origin, probes[j].origin), j)).filter(|(dd, _)| *dd <= ORIGIN_TOL).min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
                } else {
                    None
                };
                match best {
                    Some((_, j)) => {
                        used[j] = true;
                        fx.matched += 1;
                        let p = &probes[j];
                        if !keys_logged {
                            keys_logged = true;
                            let keys: Vec<String> = d.elements[props]
                                .attrs
                                .iter()
                                .map(|a| attr_name(d, a))
                                .filter(|k| k.contains("box") || k.contains("fade") || k.contains("cubemap") || k.contains("probe") || k == "targetname")
                                .collect();
                            fx.log.push(format!(
                                "importer's probe entity has: {} (box_mins was {:?}, box_maxs {:?})",
                                keys.join(", "),
                                d.attr_str(props, "box_mins").unwrap_or_default(),
                                d.attr_str(props, "box_maxs").unwrap_or_default()
                            ));
                        }
                        let mut any = false;
                        if is_empty_prop(d, props, "targetname") {
                            any |= set_prop(d, props, "targetname", &p.name);
                        }
                        any |= set_prop(d, props, "box_mins", &v3s(p.mins));
                        any |= set_prop(d, props, "box_maxs", &v3s(p.maxs));
                        if p.fade.x > 0.0 || p.fade.y > 0.0 || p.fade.z > 0.0 {
                            any |= set_prop(d, props, "edge_fade_dists", &v3s(p.fade));
                        }
                        if any {
                            fx.patched += 1;
                            changed[di] = true;
                        }
                    }
                    None => others[di].push((c, class, origin)),
                }
                continue;
            }
            // not a probe: give a lost name back
            if is_empty_prop(d, props, "targetname") {
                let cand: Vec<&NameHint> = hints.iter().filter(|h| class_matches(&class, &h.class) && dist(origin, h.origin) <= NAME_TOL).collect();
                if cand.len() == 1 && set_prop(d, props, "targetname", &cand[0].name) {
                    fx.renamed += 1;
                    changed[di] = true;
                }
            }
        }
    }

    let n_other: usize = others.iter().map(|o| o.len()).sum();
    if !probes.is_empty() && fx.matched == 0 {
        fx.log.push(format!(
            "none of the {} planned probes was found in the prefabs (the importer may have dropped them): {n_other} existing probe/cubemap entities left alone",
            probes.len()
        ));
    } else if fx.matched < probes.len() {
        fx.log.push(format!("{} of {} planned probes were found in the prefabs", fx.matched, probes.len()));
    }
    if fx.matched > 0 {
        for (di, list) in others.iter().enumerate() {
            if list.is_empty() {
                continue;
            }
            let d = docs[di].as_mut().unwrap();
            let ids: Vec<usize> = list.iter().map(|(c, _, _)| *c).collect();
            let (n, skipped) = remove_entities(d, &ids)?;
            if n > 0 {
                changed[di] = true;
                fx.removed += n;
                let what: Vec<String> = list.iter().map(|(_, k, o)| format!("{k} at {}", v3s(*o))).collect();
                fx.log.push(format!("removed the importer's default {}: {}", PREFABS[di], what.join("; ")));
            }
            fx.log.extend(skipped);
        }
    }
    Ok((fx, changed))
}

/// Read the map's prefab files, fix them in memory, verify, and (unless `dry_run`) write them back with backups.
pub fn run(dir: &Path, map: &str, probes: &[ProbeSpec], hints: &[NameHint], dry_run: bool) -> Result<Fixes, String> {
    let mut paths = vec![];
    let mut docs: Vec<Option<Doc>> = vec![];
    let mut orphans = vec![];
    for p in PREFABS {
        match find_prefab(dir, map, p) {
            Some(path) => {
                let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                let d = Doc::read(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
                orphans.push(check(&d).map_err(|e| format!("{}: {e}", path.display()))?);
                paths.push(Some(path));
                docs.push(Some(d));
            }
            None => {
                paths.push(None);
                docs.push(None);
                orphans.push(0);
            }
        }
    }
    if docs.iter().all(|d| d.is_none()) {
        return Err(format!("no prefab .vmap files for `{map}` in {}", dir.display()));
    }
    let (mut fx, changed) = fix_docs(&mut docs, probes, hints)?;
    // serialize + verify everything before the first byte is written
    let mut out: Vec<(usize, Vec<u8>)> = vec![];
    for i in 0..docs.len() {
        if !changed[i] {
            continue;
        }
        let name = paths[i].as_ref().unwrap().display().to_string();
        let b = docs[i].as_ref().unwrap().write();
        let back = Doc::read(&b).map_err(|e| format!("{name}: rewritten file does not parse: {e}"))?;
        let o = check(&back).map_err(|e| format!("{name}: rewritten file is inconsistent: {e}"))?;
        if o > orphans[i] {
            return Err(format!("{name}: rewrite would leave {o} unreachable elements (was {})", orphans[i]));
        }
        out.push((i, b));
    }
    if out.is_empty() {
        return Ok(fx);
    }
    if dry_run {
        fx.log.push("(dry run: nothing written)".into());
        return Ok(fx);
    }
    for (i, b) in &out {
        write_vmap_safely(paths[*i].as_ref().unwrap(), b)?;
    }
    fx.log.push(format!("backups: *.{} next to each changed file (restore with `cs2imp prefabs --restore`)", crate::prefabs::BACKUP_EXT));
    Ok(fx)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAMEPLAY: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");
    const AUDIO: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_audio_prefab.vmap");

    fn world_entities(d: &Doc) -> Vec<usize> {
        let w = world_of(d).unwrap();
        d.attr_els(w, "children").into_iter().filter(|&c| d.class_of(c) == b"CMapEntity").collect()
    }

    fn set_origin(d: &mut Doc, ent: usize, p: V3) {
        let mut raw = vec![];
        for v in [p.x, p.y, p.z] {
            raw.extend_from_slice(&(v as f32).to_le_bytes());
        }
        d.attr_mut(ent, "origin").unwrap().value = Value::One(Scalar::Raw(raw));
    }

    fn turn_into(d: &mut Doc, ent: usize, class: &str, origin: V3) {
        let props = d.attr_el(ent, "entity_properties").unwrap();
        assert!(set_prop(d, props, "classname", class));
        set_prop(d, props, "targetname", "");
        set_origin(d, ent, origin);
    }

    fn spec(name: &str, o: V3) -> ProbeSpec {
        ProbeSpec { name: name.into(), origin: o, mins: v3(-100.0, -90.0, -80.0), maxs: v3(100.0, 90.0, 120.0), fade: v3(0.0, 0.0, 0.0) }
    }

    fn props_of(d: &Doc, ent: usize) -> usize {
        d.attr_el(ent, "entity_properties").unwrap()
    }

    /// Doc with: entity 0 = our probe (importer defaults, no name), entity 1 = Valve's default cubemap,
    /// entity 2 = a nameless env_cubemap_box the importer wrote.
    fn doc_with_probes() -> (Doc, Vec<usize>) {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let ents = world_entities(&d);
        assert!(ents.len() > 4);
        turn_into(&mut d, ents[0], PROBE_CLASS, v3(1000.0, 2000.0, 300.0));
        turn_into(&mut d, ents[1], PROBE_CLASS, v3(0.0, 0.0, 0.0));
        turn_into(&mut d, ents[2], "env_cubemap_box", v3(5.0, 5.0, 5.0));
        (d, ents)
    }

    #[test]
    fn probe_gets_its_box_and_name_and_valves_default_cubemaps_go() {
        let (d, ents) = doc_with_probes();
        let before = world_entities(&d).len();
        let mut docs = vec![Some(d)];
        let (fx, changed) = fix_docs(&mut docs, &[spec("cs2imp_probe_01", v3(1000.0, 2000.0, 300.0))], &[]).unwrap();
        assert_eq!((fx.matched, fx.patched, fx.removed), (1, 1, 2), "{:?}", fx.log);
        assert!(changed[0]);
        let d = docs[0].as_ref().unwrap();
        assert_eq!(world_entities(d).len(), before - 2);
        let ours: Vec<usize> = world_entities(d).into_iter().filter(|&c| entity_class(d, c).as_deref() == Some(PROBE_CLASS)).collect();
        assert_eq!(ours.len(), 1);
        let p = props_of(d, ours[0]);
        assert_eq!(d.attr_str(p, "targetname").as_deref(), Some("cs2imp_probe_01"));
        assert_eq!(d.attr_str(p, "box_mins").as_deref(), Some("-100 -90 -80"));
        assert_eq!(d.attr_str(p, "box_maxs").as_deref(), Some("100 90 120"));
        assert!(d.attr_str(p, "edge_fade_dists").is_none(), "no fade planned, none written");
        assert!(!world_entities(d).iter().any(|&c| entity_class(d, c).as_deref() == Some("env_cubemap_box")));
        // the file is still a consistent prefab
        let b = d.write();
        let back = Doc::read(&b).unwrap();
        check(&back).unwrap();
        let _ = ents;
    }

    #[test]
    fn nothing_is_removed_when_none_of_our_probes_made_it_into_the_prefabs() {
        let (d, _) = doc_with_probes();
        let before = world_entities(&d).len();
        let mut docs = vec![Some(d)];
        // planned probe is somewhere else entirely: no match, so Valve's default stays (a map needs a cubemap)
        let (fx, _) = fix_docs(&mut docs, &[spec("cs2imp_probe_01", v3(-5000.0, 0.0, 0.0))], &[]).unwrap();
        assert_eq!((fx.matched, fx.removed), (0, 0));
        assert!(fx.log.iter().any(|l| l.contains("left alone")), "{:?}", fx.log);
        assert_eq!(world_entities(docs[0].as_ref().unwrap()).len(), before);
    }

    #[test]
    fn fade_is_written_only_when_planned_and_a_manual_name_is_kept() {
        let (mut d, ents) = doc_with_probes();
        let p = props_of(&d, ents[0]);
        set_prop(&mut d, p, "targetname", "my_probe");
        let mut s = spec("cs2imp_probe_01", v3(1000.0, 2000.0, 300.0));
        s.fade = v3(0.0, 0.0, 48.0);
        let mut docs = vec![Some(d)];
        fix_docs(&mut docs, &[s], &[]).unwrap();
        let d = docs[0].as_ref().unwrap();
        let ours = world_entities(d).into_iter().find(|&c| entity_class(d, c).as_deref() == Some(PROBE_CLASS)).unwrap();
        let p = props_of(d, ours);
        assert_eq!(d.attr_str(p, "targetname").as_deref(), Some("my_probe"));
        assert_eq!(d.attr_str(p, "edge_fade_dists").as_deref(), Some("0 0 48"));
    }

    #[test]
    fn rerunning_changes_nothing() {
        let (d, _) = doc_with_probes();
        let mut docs = vec![Some(d)];
        let sp = [spec("cs2imp_probe_01", v3(1000.0, 2000.0, 300.0))];
        fix_docs(&mut docs, &sp, &[]).unwrap();
        let first = docs[0].as_ref().unwrap().write();
        let (fx, changed) = fix_docs(&mut docs, &sp, &[]).unwrap();
        assert_eq!((fx.matched, fx.patched, fx.removed, fx.renamed), (1, 0, 0, 0));
        assert!(!changed[0]);
        assert_eq!(docs[0].as_ref().unwrap().write(), first);
    }

    #[test]
    fn lost_names_come_back_only_for_a_unique_class_and_origin_match() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let ents = world_entities(&d);
        // two nameless entities of one class, at different origins
        for (k, o) in [(0usize, v3(10.0, 20.0, 30.0)), (1, v3(10.0, 20.0, 31.0))] {
            turn_into(&mut d, ents[k], "info_target", o);
        }
        let hints = vec![
            NameHint { class: "info_target".into(), origin: v3(10.0, 20.0, 30.0), name: "alpha".into() },
            NameHint { class: "info_target".into(), origin: v3(10.0, 20.0, 31.9), name: "too_far".into() },
            NameHint { class: "info_target".into(), origin: v3(900.0, 0.0, 0.0), name: "nowhere".into() },
        ];
        let mut docs = vec![Some(d)];
        let (fx, _) = fix_docs(&mut docs, &[], &hints).unwrap();
        assert_eq!(fx.renamed, 1, "{:?}", fx.log);
        let d = docs[0].as_ref().unwrap();
        assert_eq!(d.attr_str(props_of(d, ents[0]), "targetname").as_deref(), Some("alpha"));
        assert_eq!(d.attr_str(props_of(d, ents[1]), "targetname").as_deref(), Some(""), "no hint within 0.5u, stays nameless");
    }

    #[test]
    fn two_hints_on_one_spot_are_not_guessed() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let ents = world_entities(&d);
        turn_into(&mut d, ents[0], "info_target", v3(1.0, 2.0, 3.0));
        let h = |n: &str| NameHint { class: "info_target".into(), origin: v3(1.0, 2.0, 3.0), name: n.into() };
        let mut docs = vec![Some(d)];
        let (fx, _) = fix_docs(&mut docs, &[], &[h("a"), h("b")]).unwrap();
        assert_eq!(fx.renamed, 0);
    }

    #[test]
    fn an_existing_name_is_never_overwritten() {
        let d = Doc::read(GAMEPLAY).unwrap();
        let ents = world_entities(&d);
        let named = ents.iter().copied().find(|&c| d.attr_str(props_of(&d, c), "targetname").map_or(false, |s| !s.is_empty())).expect("sample has a named entity");
        let (class, name, o) = (entity_class(&d, named).unwrap(), d.attr_str(props_of(&d, named), "targetname").unwrap(), origin_of(&d, named).unwrap());
        let mut docs = vec![Some(d)];
        let (fx, _) = fix_docs(&mut docs, &[], &[NameHint { class, origin: o, name: "other".into() }]).unwrap();
        assert_eq!(fx.renamed, 0);
        let d = docs[0].as_ref().unwrap();
        assert_eq!(d.attr_str(props_of(d, named), "targetname"), Some(name));
    }

    #[test]
    fn cubemap_class_removal_works_across_files_and_keeps_other_files_intact() {
        let (g, _) = doc_with_probes();
        let a = Doc::read(AUDIO).unwrap();
        let a_bytes = a.write();
        let mut docs = vec![Some(g), None, None, Some(a)];
        let (fx, changed) = fix_docs(&mut docs, &[spec("cs2imp_probe_01", v3(1000.0, 2000.0, 300.0))], &[]).unwrap();
        assert_eq!(fx.removed, 2);
        assert_eq!(changed, vec![true, false, false, false]);
        assert_eq!(docs[3].as_ref().unwrap().write(), a_bytes);
    }

    #[test]
    fn run_on_disk_writes_backup_and_a_dry_run_writes_nothing() {
        let (d, _) = doc_with_probes();
        let dir = std::env::temp_dir().join(format!("cs2imp_probefix_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("m_gameplay.vmap");
        let original = d.write();
        fs::write(&file, &original).unwrap();
        let sp = [spec("cs2imp_probe_01", v3(1000.0, 2000.0, 300.0))];
        let dry = run(&dir, "m", &sp, &[], true).unwrap();
        assert_eq!(dry.removed, 2);
        assert_eq!(fs::read(&file).unwrap(), original, "dry run must not write");
        let fx = run(&dir, "m", &sp, &[], false).unwrap();
        assert_eq!((fx.patched, fx.removed), (1, 2));
        assert_ne!(fs::read(&file).unwrap(), original);
        assert_eq!(fs::read(dir.join("m_gameplay.vmap.cs2imp_bak")).unwrap(), original, "first backup is the importer's file");
        let again = run(&dir, "m", &sp, &[], false).unwrap();
        assert_eq!((again.patched, again.removed, again.renamed), (0, 0, 0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hints_and_specs_come_from_the_plan_and_the_vmf() {
        let v = Vmf::parse("entity\n{\n\"id\" \"1\"\n\"classname\" \"func_button\"\n\"targetname\" \"b1\"\n\"origin\" \"1 2 3\"\n}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"info_target\"\n\"origin\" \"4 5 6\"\n}\nentity\n{\n\"id\" \"3\"\n\"classname\" \"func_wall\"\n\"targetname\" \"brush_no_origin\"\n}\n").unwrap();
        let h = hints_from_vmf(&v);
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].class.as_str(), h[0].name.as_str()), ("func_button", "b1"));
        let plan = vec![
            Probe { origin: v3(1.0, 2.0, 3.0), mins: v3(-1.0, -1.0, -1.0), maxs: v3(1.0, 1.0, 1.0), from_cubemap: false, fade: v3(0.0, 0.0, 0.0) },
            Probe { origin: v3(9.0, 2.0, 3.0), mins: v3(-1.0, -1.0, -1.0), maxs: v3(1.0, 1.0, 1.0), from_cubemap: true, fade: v3(0.0, 0.0, 0.0) },
        ];
        let s = specs(&plan);
        assert_eq!(s[0].name, "cs2imp_probe_01");
        assert_eq!(s[1].name, "cs2imp_probe_02");
    }
}
