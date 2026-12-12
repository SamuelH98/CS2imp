//! Post-import: remove the entity connections Hammer's "Check Map for Problems" reports as `Invalid Output`.
//!
//! The importer carries every Source 1 connection over, including ones that cannot work in CS2: outputs of classes
//! CS2 has no definition for (`prop_car_alarm`), inputs the target class does not have (`ShowSprite`, `LightOn`),
//! and targets that no longer exist anywhere. Instead of a per-map or per-game list, this checks each connection
//! of the importer's prefab files against CS2's own entity definitions (see `fgd.rs`):
//!
//!  * the source entity's class must declare the output;
//!  * the target name must exist in the same prefab file, and its class must accept the input.
//!
//! A class that is missing from the FGDs has no valid inputs or outputs (that is how Hammer sees `prop_car_alarm`),
//! but only when the definitions really loaded (`Defs::looks_complete`). It leaves alone `!activator`-style /
//! wildcard / instance targets and a target that is a class name. A target that only exists in a *different* prefab file is dropped too: entity names
//! are local to a prefab file and Hammer reports such a connection as invalid.
//!
//! Connections are DMX elements (`connectionsData` of each entity) with the string attributes `outputName`,
//! `targetName` and `inputName`. A connection without all three is not touched. Like `probefix`, the files are
//! verified before anything is written and the importer's originals are kept as `*.cs2imp_bak`.

use crate::dmx::{Doc, Name, Scalar, Value};
use crate::fgd::Defs;
use crate::prefabs::{bump_element_refs, check, find_prefab, write_vmap_safely, PREFABS};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Default)]
pub struct Outcome {
    /// Connections removed.
    pub dropped: usize,
    pub by_reason: [usize; 3],
    /// Entity keys (`point_template`'s `Template01..16`, other target-typed keys) cleared because they name nothing.
    pub keys_cleared: usize,
    /// Dropped because the target only lives in another prefab file (also counted in `by_reason[2]`).
    pub cross_prefab: usize,
    /// Connections without `outputName` / `targetName` / `inputName` (schema not recognised): left alone.
    pub unrecognized: usize,
    /// Targets whose spelling differed from the entity's real name (case, stray spaces): rewritten to match exactly.
    pub renamed: usize,
    pub examples: Vec<String>,
    pub log: Vec<String>,
}

pub const REASONS: [&str; 3] = ["output not defined on its class", "input not defined on the target's class", "target does not exist in this prefab file"];

struct Ent {
    props: usize,
    class: String,
    name: String,
    /// `name` as written (not lower-cased): connections have to match it exactly for Hammer.
    exact: String,
    conns: Vec<usize>,
}

fn entities(d: &Doc) -> Vec<Ent> {
    let mut v = vec![];
    for e in 0..d.elements.len() {
        let Some(p) = d.attr_el(e, "entity_properties") else { continue };
        v.push(Ent {
            props: p,
            class: d.attr_str(p, "classname").unwrap_or_default().to_ascii_lowercase(),
            name: d.attr_str(p, "targetname").unwrap_or_default().to_ascii_lowercase(),
            exact: d.attr_str(p, "targetname").unwrap_or_default(),
            conns: d.attr_els(e, "connectionsData"),
        });
    }
    v
}

/// `point_template`'s `Template01` .. `Template16` keys.
fn is_template_key(class: &str, key: &str) -> bool {
    class == "point_template" && key.strip_prefix("template").map_or(false, |n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

fn special(target: &str) -> bool {
    target.is_empty() || target.starts_with('!') || target.contains('*') || target.contains('&')
}

/// Delete connection elements (leaves referenced only by their entity's `connectionsData`) and compact the file.
fn remove_connections(d: &mut Doc, gone: &HashSet<usize>) -> Result<(), String> {
    for el in d.elements.iter_mut() {
        for a in el.attrs.iter_mut() {
            // element-array attributes only (type 1 | array flag)
            if a.ty != 0x20 | 1 {
                continue;
            }
            if let Value::Many(v) = &mut a.value {
                v.retain(|s| !matches!(s, Scalar::Element(i) if *i >= 0 && gone.contains(&(*i as usize))));
            }
        }
    }
    let mut remap = vec![-1i32; d.elements.len()];
    let mut n = 0;
    for (i, r) in remap.iter_mut().enumerate() {
        if !gone.contains(&i) {
            *r = n;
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
    Ok(())
}

/// The pure part: prune inside already-parsed prefab documents. Returns what happened and which changed.
pub fn prune_docs(docs: &mut [Option<Doc>], defs: &Defs) -> Result<(Outcome, Vec<bool>), String> {
    let mut out = Outcome::default();
    let ents: Vec<Vec<Ent>> = docs.iter().map(|d| d.as_ref().map(entities).unwrap_or_default()).collect();
    // every entity name in the map's prefab files -> its classes, and which file(s) it lives in
    let mut names: HashMap<String, Vec<(usize, String)>> = HashMap::new();
    let mut classes_present: HashSet<String> = HashSet::new();
    for (fi, es) in ents.iter().enumerate() {
        for e in es {
            if !e.name.is_empty() {
                names.entry(e.name.clone()).or_default().push((fi, e.class.clone()));
            }
            classes_present.insert(e.class.clone());
        }
    }

    let mut changed = vec![false; docs.len()];
    for fi in 0..docs.len() {
        let Some(d) = docs[fi].as_ref() else { continue };
        let mut gone: HashSet<usize> = HashSet::new();
        // lower-cased name -> every spelling used by an entity of this file (Source 1 compares names without case,
        // Hammer may not, so a connection must use the entity's own spelling)
        let mut spellings: HashMap<String, HashSet<String>> = HashMap::new();
        for e in &ents[fi] {
            if !e.name.is_empty() {
                spellings.entry(e.name.clone()).or_default().insert(e.exact.clone());
            }
        }
        let mut renames: Vec<(usize, String)> = vec![];
        // who references each element, so only a plain leaf connection is ever removed (built on first use: most
        // files have nothing to drop)
        let mut referrers: Option<Vec<usize>> = None;
        for e in &ents[fi] {
            for &c in &e.conns {
                let (Some(output), Some(target), Some(input)) = (d.attr_str(c, "outputName"), d.attr_str(c, "targetName"), d.attr_str(c, "inputName")) else {
                    out.unrecognized += 1;
                    continue;
                };
                let (output, target_l, input_l) = (output.trim().to_string(), target.trim().to_ascii_lowercase(), input.trim().to_string());
                let reason = if !defs.declares_output(&e.class, &output) {
                    Some(0)
                } else if special(&target_l) {
                    None
                } else if let Some(hits) = names.get(&target_l) {
                    let here: Vec<&(usize, String)> = hits.iter().filter(|(f, _)| *f == fi).collect();
                    if here.is_empty() {
                        // names are local to a prefab file: Hammer reports a target that only lives in another one
                        out.cross_prefab += 1;
                        Some(2)
                    } else if here.iter().any(|(_, cl)| !defs.accepts_input(cl, &input_l)) {
                        // Hammer checks the input against every entity of that name: one that rejects it is enough
                        Some(1)
                    } else {
                        // valid: make sure it is spelled exactly like the entity it reaches
                        if let Some(sp) = spellings.get(&target_l) {
                            if sp.len() == 1 {
                                let exact = sp.iter().next().unwrap();
                                if exact != &target {
                                    renames.push((c, exact.clone()));
                                }
                            }
                        }
                        None
                    }
                } else if defs.knows(&target_l) || classes_present.contains(&target_l) {
                    None // a class name used as the target
                } else {
                    Some(2)
                };
                let Some(r) = reason else { continue };
                let referrers = referrers.get_or_insert_with(|| {
                    let mut r = vec![0usize; d.elements.len()];
                    for i in 0..d.elements.len() {
                        for t in d.refs_of(i) {
                            r[t] += 1;
                        }
                    }
                    r
                });
                if referrers[c] != 1 || !d.refs_of(c).is_empty() {
                    continue; // shared or not a leaf: leave it
                }
                gone.insert(c);
                out.by_reason[r] += 1;
                if out.examples.len() < 8 {
                    let who = if e.name.is_empty() { &e.class } else { &e.name };
                    out.examples.push(format!("{who}.{output} -> {target}.{input_l}: {}", REASONS[r]));
                }
            }
        }
        // keys that name an entity which does not exist ("Invalid Target": point_template's Template01..16, ...)
        let mut clear: Vec<(usize, usize)> = vec![];
        for e in &ents[fi] {
            for (ai, a) in d.elements[e.props].attrs.iter().enumerate() {
                let Value::One(Scalar::StrIdx(si)) = &a.value else { continue };
                let key = match &a.name {
                    Name::Idx(i) => String::from_utf8_lossy(d.string(*i)).to_ascii_lowercase(),
                    Name::Inline(b) => String::from_utf8_lossy(b).to_ascii_lowercase(),
                };
                if !is_template_key(&e.class, &key) && !defs.is_target_key(&e.class, &key) {
                    continue;
                }
                let val = String::from_utf8_lossy(d.string(*si)).trim().to_ascii_lowercase();
                if special(&val) || names.contains_key(&val) || defs.knows(&val) || classes_present.contains(&val) {
                    continue;
                }
                if out.examples.len() < 8 {
                    out.examples.push(format!("{}.{key} = {val}: target does not exist", if e.name.is_empty() { &e.class } else { &e.name }));
                }
                clear.push((e.props, ai));
            }
        }
        if !clear.is_empty() {
            let d = docs[fi].as_mut().unwrap();
            let empty = d.intern(b"");
            for (el, ai) in &clear {
                d.elements[*el].attrs[*ai].value = Value::One(Scalar::StrIdx(empty));
            }
            out.keys_cleared += clear.len();
            changed[fi] = true;
        }
        if !renames.is_empty() {
            let d = docs[fi].as_mut().unwrap();
            let mut n = 0;
            for (c, exact) in &renames {
                if gone.contains(c) {
                    continue;
                }
                let vi = d.intern(exact.as_bytes());
                if let Some(a) = d.attr_mut(*c, "targetName") {
                    if let Value::One(Scalar::StrIdx(si)) = &mut a.value {
                        *si = vi;
                        n += 1;
                    }
                }
            }
            if n > 0 {
                out.renamed += n;
                changed[fi] = true;
            }
        }
        if !gone.is_empty() {
            out.dropped += gone.len();
            remove_connections(docs[fi].as_mut().unwrap(), &gone)?;
            changed[fi] = true;
        }
    }
    Ok((out, changed))
}

/// Read the map's prefab files, prune them in memory, verify, and (unless `dry_run`) write them back with backups.
pub fn run(dir: &Path, map: &str, defs: &Defs, dry_run: bool) -> Result<Outcome, String> {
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
    let (mut out, changed) = prune_docs(&mut docs, defs)?;
    let mut write: Vec<(usize, Vec<u8>)> = vec![];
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
        write.push((i, b));
    }
    if write.is_empty() {
        return Ok(out);
    }
    if dry_run {
        out.log.push("(dry run: nothing written)".into());
        return Ok(out);
    }
    for (i, b) in &write {
        write_vmap_safely(paths[*i].as_ref().unwrap(), b)?;
    }
    out.log.push(format!("backups: *.{} next to each changed file (restore with `cs2imp prefabs --restore`)", crate::prefabs::BACKUP_EXT));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmx::{Attr, Element, Name};

    fn attr_name(d: &Doc, a: &Attr) -> String {
        match &a.name {
            Name::Idx(i) => String::from_utf8_lossy(d.string(*i)).into_owned(),
            Name::Inline(b) => String::from_utf8_lossy(b).into_owned(),
        }
    }

    const GAMEPLAY: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");
    const AUDIO: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_audio_prefab.vmap");

    const FGD: &str = r#"
@BaseClass = Targetname [ input Kill(void) output OnUser1(void) ]
@PointClass base(Targetname) = logic_relay [ output OnTrigger(void) input Trigger(void) input Enable(void) ]
@PointClass base(Targetname) = prop_dynamic [ input SetAnimation(string) ]
"#;

    fn small_defs() -> Defs {
        let mut d = Defs::default();
        d.parse(FGD);
        d
    }

    /// The same, plus enough filler classes that it counts as CS2's real definitions.
    fn defs() -> Defs {
        let mut d = small_defs();
        for i in 0..200 {
            d.parse(&format!("@PointClass = filler_{i} [ ]"));
        }
        assert!(d.looks_complete());
        d
    }

    fn set_str(d: &mut Doc, el: usize, key: &str, val: &str) {
        let p = d.attr_el(el, "entity_properties").unwrap();
        let vi = d.intern(val.as_bytes());
        if let Some(a) = d.attr_mut(p, key) {
            a.value = Value::One(Scalar::StrIdx(vi));
        } else {
            let ni = d.intern(key.as_bytes());
            d.elements[p].attrs.push(Attr { name: Name::Idx(ni), ty: 5, value: Value::One(Scalar::StrIdx(vi)) });
        }
    }

    fn make_entity(d: &mut Doc, el: usize, class: &str, name: &str) {
        set_str(d, el, "classname", class);
        set_str(d, el, "targetname", name);
        // start from a clean slate: no connections
        if let Some(a) = d.attr_mut(el, "connectionsData") {
            a.value = Value::Many(vec![]);
        }
    }

    /// Append a connection element to entity `el`.
    fn connect(d: &mut Doc, el: usize, out: &str, target: &str, input: &str) -> usize {
        let class = d.intern(b"DmElement");
        let name = d.intern(b"");
        let mut attrs = vec![];
        for (k, v) in [("outputName", out), ("targetName", target), ("inputName", input), ("overrideParam", "")] {
            let (ni, vi) = (d.intern(k.as_bytes()), d.intern(v.as_bytes()));
            attrs.push(Attr { name: Name::Idx(ni), ty: 5, value: Value::One(Scalar::StrIdx(vi)) });
        }
        let mut guid = [0u8; 16];
        guid[..8].copy_from_slice(&(0xC0FFEE00u64 + d.elements.len() as u64).to_le_bytes());
        d.elements.push(Element { class, name, guid, attrs });
        let idx = (d.elements.len() - 1) as i32;
        if let Some(a) = d.attr_mut(el, "connectionsData") {
            if let Value::Many(v) = &mut a.value {
                v.push(Scalar::Element(idx));
            }
        }
        idx as usize
    }

    fn entity_els(d: &Doc) -> Vec<usize> {
        (0..d.elements.len()).filter(|&e| d.attr_el(e, "entity_properties").is_some()).collect()
    }

    fn conn_targets(d: &Doc, el: usize) -> Vec<String> {
        d.attr_els(el, "connectionsData").iter().map(|&c| format!("{}>{}", d.attr_str(c, "targetName").unwrap(), d.attr_str(c, "inputName").unwrap())).collect()
    }

    /// relay A (-> relay B Trigger [ok], B Frobnicate [bad input], ghost Kill [dangling], class-target, !activator,
    /// other-prefab target), plus a prop_car_alarm whose output CS2 does not define.
    fn scene() -> (Doc, Vec<usize>) {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "logic_relay", "relay_a");
        make_entity(&mut d, e[1], "logic_relay", "relay_b");
        make_entity(&mut d, e[2], "prop_car_alarm", "alarm");
        make_entity(&mut d, e[3], "prop_dynamic", "car");
        for (out, t, i) in [
            ("OnTrigger", "relay_b", "Trigger"),
            ("OnTrigger", "relay_b", "Frobnicate"),
            ("OnTrigger", "ghost", "Kill"),
            ("OnTrigger", "logic_relay", "Enable"),
            ("OnTrigger", "!activator", "Kill"),
            ("OnTrigger", "in_audio", "StartSound"),
            ("OnTrigger", "relay_b", "kill"),
            ("OnTrigger", "car", "Enable"),
        ] {
            connect(&mut d, e[0], out, t, i);
        }
        connect(&mut d, e[2], "OnCarAlarmStart", "relay_b", "Enable");
        connect(&mut d, e[2], "OnUser1", "relay_b", "Enable");
        assert_eq!(d.attr_els(e[0], "connectionsData").len(), 8, "sample entities carry a connectionsData array");
        (d, e)
    }

    fn audio_with(name: &str) -> Doc {
        let mut a = Doc::read(AUDIO).unwrap();
        let e = entity_els(&a);
        make_entity(&mut a, e[0], "logic_relay", name);
        a
    }

    #[test]
    fn drops_only_what_cs2s_definitions_say_is_invalid() {
        let (d, e) = scene();
        let mut docs = vec![Some(d), Some(audio_with("in_audio"))];
        let (o, changed) = prune_docs(&mut docs, &defs()).unwrap();
        assert!(changed[0] && !changed[1]);
        let d = docs[0].as_ref().unwrap();
        // relay_a: bad input on relay_b, dangling ghost, and prop_dynamic lacking `Enable` go; the rest stays
        let a = entity_els(d)[0];
        assert_eq!(conn_targets(d, a), vec!["relay_b>Trigger", "logic_relay>Enable", "!activator>Kill", "relay_b>kill"]);
        // the alarm's undefined output goes, its universal OnUser1 stays
        assert_eq!(conn_targets(d, entity_els(d)[2]), vec!["relay_b>Enable"]);
        assert_eq!(o.dropped, 5, "{o:?}");
        assert_eq!(o.by_reason, [1, 2, 2]);
        assert_eq!(o.cross_prefab, 1, "in_audio lives in the other prefab");
        let _ = e;
    }

    #[test]
    fn a_name_shared_by_entities_must_be_accepted_by_all_of_them() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "logic_relay", "relay");
        make_entity(&mut d, e[1], "logic_relay", "twin");
        make_entity(&mut d, e[2], "prop_dynamic", "twin");
        connect(&mut d, e[0], "OnTrigger", "twin", "Enable"); // logic_relay has it, prop_dynamic does not
        connect(&mut d, e[0], "OnTrigger", "twin", "Kill");
        let mut docs = vec![Some(d)];
        let (o, _) = prune_docs(&mut docs, &defs()).unwrap();
        assert_eq!(o.by_reason, [0, 1, 0], "{o:?}");
        let d = docs[0].as_ref().unwrap();
        assert_eq!(conn_targets(d, entity_els(d)[0]), vec!["twin>Kill"]);
    }

    #[test]
    fn target_spelling_is_made_to_match_the_entity() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "logic_relay", "InstanceAuto12-relay_off");
        make_entity(&mut d, e[1], "logic_relay", "InstanceAuto12-Glass1");
        connect(&mut d, e[0], "OnTrigger", "instanceauto12-glass1", "Trigger");
        connect(&mut d, e[0], "OnTrigger", " InstanceAuto12-Glass1 ", "Enable");
        let mut docs = vec![Some(d)];
        let (o, changed) = prune_docs(&mut docs, &defs()).unwrap();
        assert!(changed[0]);
        assert_eq!((o.dropped, o.renamed), (0, 2), "{o:?}");
        let d = docs[0].as_ref().unwrap();
        assert_eq!(conn_targets(d, entity_els(d)[0]), vec!["InstanceAuto12-Glass1>Trigger", "InstanceAuto12-Glass1>Enable"]);
    }

    #[test]
    fn point_template_keys_naming_nothing_are_cleared() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "point_template", "tmpl");
        make_entity(&mut d, e[1], "logic_relay", "relay_b");
        set_str(&mut d, e[0], "Template01", "relay_b");
        set_str(&mut d, e[0], "Template02", "ghost");
        let mut docs = vec![Some(d)];
        let (o, changed) = prune_docs(&mut docs, &defs()).unwrap();
        assert_eq!((o.keys_cleared, changed[0]), (1, true), "{o:?}");
        let d = docs[0].as_ref().unwrap();
        let p = d.attr_el(entity_els(d)[0], "entity_properties").unwrap();
        assert_eq!(d.attr_str(p, "Template01").as_deref(), Some("relay_b"));
        assert_eq!(d.attr_str(p, "Template02").as_deref(), Some(""));
        let back = Doc::read(&d.write()).unwrap();
        assert!(check(&back).is_ok());
    }

    #[test]
    fn nothing_is_judged_when_the_definitions_did_not_really_load() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "mystery_a", "ma");
        make_entity(&mut d, e[1], "mystery_b", "mb");
        connect(&mut d, e[0], "OnWhatever", "mb", "DoAnything");
        let mut docs = vec![Some(d)];
        let (o, changed) = prune_docs(&mut docs, &small_defs()).unwrap();
        assert_eq!((o.dropped, changed[0]), (0, false), "a tiny definition set must never delete anything");
    }

    #[test]
    fn a_class_cs2_has_no_definition_for_loses_its_outputs() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "mystery_a", "ma");
        make_entity(&mut d, e[1], "logic_relay", "relay");
        connect(&mut d, e[0], "OnWhatever", "relay", "Trigger");
        connect(&mut d, e[1], "OnTrigger", "ma", "DoAnything");
        connect(&mut d, e[1], "OnTrigger", "ma", "Kill");
        let mut docs = vec![Some(d)];
        let (o, _) = prune_docs(&mut docs, &defs()).unwrap();
        // undefined class = no valid input at all, `Kill` included (the L4D2 car alarm's `info_remarkable`)
        assert_eq!(o.by_reason, [1, 2, 0], "{o:?}");
        let d = docs[0].as_ref().unwrap();
        assert!(conn_targets(d, entity_els(d)[1]).is_empty());
    }

    #[test]
    fn rewritten_file_parses_is_consistent_and_leaves_no_orphans() {
        let (d, _) = scene();
        let before = check(&d).unwrap();
        let mut docs = vec![Some(d)];
        prune_docs(&mut docs, &defs()).unwrap();
        let back = Doc::read(&docs[0].as_ref().unwrap().write()).unwrap();
        assert!(check(&back).unwrap() <= before);
        assert_eq!(conn_targets(&back, entity_els(&back)[2]), vec!["relay_b>Enable"]);
    }

    #[test]
    fn connections_without_the_expected_fields_are_left_alone() {
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let e = entity_els(&d);
        make_entity(&mut d, e[0], "logic_relay", "r");
        let c = connect(&mut d, e[0], "OnTrigger", "ghost", "Kill");
        let keep: Vec<bool> = d.elements[c].attrs.iter().map(|a| attr_name(&d, a) != "inputName").collect();
        let mut k = keep.into_iter();
        d.elements[c].attrs.retain(|_| k.next().unwrap());
        let mut docs = vec![Some(d)];
        let (o, changed) = prune_docs(&mut docs, &defs()).unwrap();
        assert_eq!((o.dropped, o.unrecognized, changed[0]), (0, 1, false));
    }

    #[test]
    fn run_writes_backup_and_a_dry_run_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("cs2imp_ioprune_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (d, _) = scene();
        let bytes = d.write();
        fs::write(dir.join("m_gameplay.vmap"), &bytes).unwrap();
        let o = run(&dir, "m", &defs(), true).unwrap();
        assert!(o.dropped > 0);
        assert_eq!(fs::read(dir.join("m_gameplay.vmap")).unwrap(), bytes, "dry run changes nothing");
        run(&dir, "m", &defs(), false).unwrap();
        assert_ne!(fs::read(dir.join("m_gameplay.vmap")).unwrap(), bytes);
        assert_eq!(fs::read(dir.join("m_gameplay.vmap.cs2imp_bak")).unwrap(), bytes, "first backup is the importer's file");
        let again = run(&dir, "m", &defs(), false).unwrap();
        assert_eq!(again.dropped, 0, "idempotent");
        let _ = fs::remove_dir_all(&dir);
    }
}
