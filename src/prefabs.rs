//! Post-import step: move entities between the per-map prefab `.vmap` files that Valve's `source1import`
//! writes (`maps/prefabs/<map>/<map>_{gameplay,environment,lighting,cubemaps,audio,nav}[_prefab].vmap`)
//! so each class lives in the prefab it belongs to. Opt-in.
//!
//! What is verified, from the two real prefabs in `tests/data` (kz_redemption_csgo):
//!  * the importer leaves `point_soundevent` in `_gameplay` and writes `env_soundscape` into `_audio`;
//!  * an entity is a `CMapEntity` element owning `entity_properties`, `relayPlugData`, `transformPin`,
//!    `connectionsData` and `children` (brush entities: `CMapMesh` + polygon-mesh data), and the only
//!    thing pointing at it is `CMapWorld.children`;
//!  * `nodeID` is a per-file counter, `referenceID` a random u64, and the prefix element's
//!    `map_subasset_reference_{types,names,counts}` are parallel arrays (types `entity`, `soundevent`).
//!
//! NOT verified: that Hammer / the CS2 compiler accepts the rewritten files. I can't run Hammer here.
//! The move is conservative: it moves an entity only when its whole subtree is referenced from nowhere
//! else, writes `*.cs2imp_bak` backups first, re-reads and checks every output, and puts the originals
//! back if anything fails.

use crate::dmx::{raw_i32, raw_u64, Attr, Doc, Element, Name, Scalar, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_ROUTES: &str = include_str!("prefab_routes.txt");
pub const PREFABS: [&str; 6] = ["gameplay", "environment", "lighting", "cubemaps", "audio", "nav"];
pub const BACKUP_EXT: &str = "cs2imp_bak";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    /// `[sound]`: point_soundevent / env_soundscape -> audio.
    Sound,
    /// `[lights]`: omni lights -> lighting.
    Lights,
    /// `[environment]`: env_sky / env_gradient_fog -> environment.
    Environment,
    /// `[probes]`: light probe volumes -> cubemaps.
    Probes,
    /// `[dust]`: func_dustcloud -> environment (off unless asked for).
    Dust,
    /// `[extended]`: anything else in a user's own routes file; applied with the other "tidy" groups.
    Extended,
}

/// Which kinds of entity to sort into their prefab. Each field is one checkbox in the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tidy {
    pub sounds: bool,
    pub lights: bool,
    pub environment: bool,
    pub probes: bool,
    pub dust: bool,
}

impl Tidy {
    /// What the command line tidies by default: everything except dust clouds.
    pub fn standard() -> Tidy {
        Tidy { sounds: true, lights: true, environment: true, probes: true, dust: false }
    }

    /// What the window starts with: like [`Tidy::standard`], but omni lights stay where they are until the user
    /// ticks them (the command line is unchanged and still moves them).
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn window_default() -> Tidy {
        Tidy { lights: false, ..Tidy::standard() }
    }

    pub fn sounds_only() -> Tidy {
        Tidy { sounds: true, ..Tidy::default() }
    }

    pub fn any(&self) -> bool {
        self.sounds || self.lights || self.environment || self.probes || self.dust
    }

    pub fn groups(&self) -> Vec<Group> {
        let mut g = vec![];
        for (on, grp) in [(self.sounds, Group::Sound), (self.lights, Group::Lights), (self.environment, Group::Environment), (self.probes, Group::Probes), (self.dust, Group::Dust)] {
            if on {
                g.push(grp);
            }
        }
        // a user's own `[extended]` lines go along with any of the non-sound groups
        if self.lights || self.environment || self.probes {
            g.push(Group::Extended);
        }
        g
    }
}

#[derive(Clone, Debug, Default)]
pub struct Routes {
    map: HashMap<String, (String, Group)>,
    /// `light_omni* = lighting` style entries: (prefix, prefab, group). Exact entries win over these.
    prefixes: Vec<(String, String, Group)>,
}

impl Routes {
    /// `[sound]` / `[extended]` sections of `classname = prefab` lines; `#` starts a comment.
    pub fn parse(text: &str) -> Result<Routes, String> {
        let mut r = Routes::default();
        let mut group = Group::Sound;
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            match line {
                "[sound]" => group = Group::Sound,
                "[lights]" => group = Group::Lights,
                "[environment]" => group = Group::Environment,
                "[probes]" => group = Group::Probes,
                "[dust]" => group = Group::Dust,
                "[extended]" => group = Group::Extended,
                _ => {
                    let (k, v) = line.split_once('=').ok_or_else(|| format!("prefab routes line {}: expected `classname = prefab`", n + 1))?;
                    let (k, v) = (k.trim(), v.trim());
                    if k.is_empty() || !PREFABS.contains(&v) {
                        return Err(format!("prefab routes line {}: `{v}` is not one of {}", n + 1, PREFABS.join(", ")));
                    }
                    match k.strip_suffix('*') {
                        Some(prefix) if !prefix.is_empty() => r.prefixes.push((prefix.to_string(), v.to_string(), group)),
                        _ => {
                            r.map.insert(k.to_string(), (v.to_string(), group));
                        }
                    }
                }
            }
        }
        Ok(r)
    }

    /// Keep only the groups asked for.
    pub fn only(&self, sound: bool, extended: bool) -> Routes {
        let mut g = vec![];
        if sound {
            g.push(Group::Sound);
        }
        if extended {
            g.extend([Group::Lights, Group::Environment, Group::Probes, Group::Extended]);
        }
        self.only_groups(&g)
    }

    /// Keep only the listed groups.
    pub fn only_groups(&self, groups: &[Group]) -> Routes {
        let keep = |g: Group| groups.contains(&g);
        Routes {
            map: self.map.iter().filter(|(_, (_, g))| keep(*g)).map(|(k, v)| (k.clone(), v.clone())).collect(),
            prefixes: self.prefixes.iter().filter(|(_, _, g)| keep(*g)).cloned().collect(),
        }
    }

    pub fn target(&self, class: &str) -> Option<&str> {
        if let Some((t, _)) = self.map.get(class) {
            return Some(t.as_str());
        }
        self.prefixes.iter().find(|(p, _, _)| class.starts_with(p.as_str())).map(|(_, t, _)| t.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty() && self.prefixes.is_empty()
    }
}

// ---------------------------------------------------------------------------------------------
// Moving entities between two documents
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct MoveStats {
    /// (classname, label, elements carried)
    pub moved: Vec<(String, String, usize)>,
    /// Entities that matched a route but were left where they are, with the reason.
    pub skipped: Vec<String>,
}

pub(crate) fn world_of(d: &Doc) -> Result<usize, String> {
    let root = d.attr_el(0, "world").ok_or("no CMapWorld under the root element")?;
    if d.class_of(root) != b"CMapWorld" {
        return Err("the root's `world` is not a CMapWorld".into());
    }
    Ok(root)
}

pub fn entity_class(d: &Doc, ent: usize) -> Option<String> {
    let p = d.attr_el(ent, "entity_properties")?;
    d.attr_str(p, "classname")
}

fn entity_label(d: &Doc, ent: usize) -> String {
    let p = match d.attr_el(ent, "entity_properties") {
        Some(p) => p,
        None => return format!("node {}", d.attr_i32(ent, "nodeID").unwrap_or(-1)),
    };
    match d.attr_str(p, "targetname").filter(|s| !s.is_empty()) {
        Some(t) => t,
        None => format!("hammerid {}", d.attr_str(p, "hammerid").unwrap_or_default()),
    }
}

/// Parallel `map_subasset_reference_*` arrays of the prefix element.
#[derive(Debug, Default)]
pub(crate) struct Subassets {
    types: Vec<Vec<u8>>,
    names: Vec<Vec<u8>>,
    counts: Vec<i32>,
}

fn prefix_attr<'a>(d: &'a Doc, name: &str) -> Option<&'a Attr> {
    d.prefix.first()?.iter().find(|a| matches!(&a.name, Name::Inline(n) if n == name.as_bytes()))
}

fn inline_strs(a: &Attr) -> Option<Vec<Vec<u8>>> {
    match &a.value {
        Value::Many(v) => v.iter().map(|s| if let Scalar::StrInline(b) = s { Some(b.clone()) } else { None }).collect(),
        _ => None,
    }
}

pub(crate) fn read_subassets(d: &Doc) -> Result<Option<Subassets>, String> {
    let (t, n, c) = match (prefix_attr(d, "map_subasset_reference_types"), prefix_attr(d, "map_subasset_reference_names"), prefix_attr(d, "map_subasset_reference_counts")) {
        (Some(t), Some(n), Some(c)) => (t, n, c),
        (None, None, None) => return Ok(None),
        _ => return Err("prefix element has only some of map_subasset_reference_{types,names,counts}".into()),
    };
    let bad = || "unexpected encoding of map_subasset_reference_* in the prefix element".to_string();
    let types = inline_strs(t).ok_or_else(bad)?;
    let names = inline_strs(n).ok_or_else(bad)?;
    let counts: Vec<i32> = match &c.value {
        Value::Many(v) => v.iter().map(|s| if let Scalar::Raw(b) = s { (b.len() == 4).then(|| i32::from_le_bytes([b[0], b[1], b[2], b[3]])) } else { None }).collect::<Option<_>>().ok_or_else(bad)?,
        _ => return Err(bad()),
    };
    if types.len() != names.len() || names.len() != counts.len() {
        return Err("map_subasset_reference_* arrays have different lengths".into());
    }
    Ok(Some(Subassets { types, names, counts }))
}

pub(crate) fn write_subassets(d: &mut Doc, s: &Subassets) {
    for a in d.prefix[0].iter_mut() {
        if let Name::Inline(n) = &a.name {
            match n.as_slice() {
                b"map_subasset_reference_types" => a.value = Value::Many(s.types.iter().map(|x| Scalar::StrInline(x.clone())).collect()),
                b"map_subasset_reference_names" => a.value = Value::Many(s.names.iter().map(|x| Scalar::StrInline(x.clone())).collect()),
                b"map_subasset_reference_counts" => a.value = Value::Many(s.counts.iter().map(|c| Scalar::Raw(c.to_le_bytes().to_vec())).collect()),
                _ => {}
            }
        }
    }
}

impl Subassets {
    fn find(&self, ty: &str, name: &str) -> Option<usize> {
        (0..self.types.len()).find(|&i| self.types[i] == ty.as_bytes() && self.names[i] == name.as_bytes())
    }
    fn add(&mut self, ty: &str, name: &str, n: i32) {
        match self.find(ty, name) {
            Some(i) => self.counts[i] += n,
            None => {
                self.types.push(ty.into());
                self.names.push(name.into());
                self.counts.push(n);
            }
        }
    }
    /// Take up to `n` references away; returns how many were actually there (0 when the entry does not exist).
    pub(crate) fn remove(&mut self, ty: &str, name: &str, n: i32) -> i32 {
        match self.find(ty, name) {
            Some(i) if self.counts[i] > n => {
                self.counts[i] -= n;
                n
            }
            Some(i) => {
                let had = self.counts[i];
                self.types.remove(i);
                self.names.remove(i);
                self.counts.remove(i);
                had
            }
            None => 0,
        }
    }
}

/// Sound-event names an entity refers to. Verified for `soundName` (point_soundevent, count 1 in the sample);
/// `soundevent` (env_soundscape) is counted once per entity even when `soundscape` has the same value, as in the sample.
fn sound_refs(d: &Doc, props: usize) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for k in ["soundName", "soundevent"] {
        if let Some(s) = d.attr_str(props, k).filter(|s| !s.is_empty()) {
            if !v.contains(&s) {
                v.push(s);
            }
        }
    }
    v
}

fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Asset paths (anything the prefix's `map_asset_references` knows) used by strings of these elements.
fn used_assets(src: &Doc, elems: &[usize], known: &HashSet<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = vec![];
    let mut see = |b: &[u8]| {
        if known.contains(b) && !out.iter().any(|x| x == b) {
            out.push(b.to_vec());
        }
    };
    for &e in elems {
        for a in &src.elements[e].attrs {
            let ss: Vec<&Scalar> = match &a.value {
                Value::One(s) => vec![s],
                Value::Many(v) => v.iter().collect(),
            };
            for s in ss {
                match s {
                    Scalar::StrIdx(i) => see(src.string(*i)),
                    Scalar::StrInline(b) => see(b),
                    _ => {}
                }
            }
        }
    }
    out
}

fn remap_attr(a: &Attr, src: &Doc, dst: &mut Doc, new_index: &HashMap<usize, i32>) -> Result<Attr, String> {
    let name = match &a.name {
        Name::Idx(i) => Name::Idx(dst.intern(&src.string(*i).to_vec())),
        n => n.clone(),
    };
    let map1 = |s: &Scalar, dst: &mut Doc| -> Result<Scalar, String> {
        Ok(match s {
            Scalar::StrIdx(i) => Scalar::StrIdx(dst.intern(&src.string(*i).to_vec())),
            Scalar::Element(i) if *i >= 0 => Scalar::Element(new_index.get(&(*i as usize)).copied().ok_or("an element outside the moved subtree is referenced")?),
            o => o.clone(),
        })
    };
    let value = match &a.value {
        Value::One(s) => Value::One(map1(s, dst)?),
        Value::Many(v) => Value::Many(v.iter().map(|s| map1(s, dst)).collect::<Result<_, _>>()?),
    };
    Ok(Attr { name, ty: a.ty, value })
}

pub(crate) fn bump_element_refs(el: &mut Element, remap: &[i32]) -> Result<(), String> {
    for a in el.attrs.iter_mut() {
        if a.ty & !0x20 != 1 {
            continue;
        }
        let fix = |s: &mut Scalar| -> Result<(), String> {
            if let Scalar::Element(i) = s {
                if *i >= 0 {
                    let n = remap[*i as usize];
                    if n < 0 {
                        return Err("a remaining element still points at a removed one".into());
                    }
                    *i = n;
                }
            }
            Ok(())
        };
        match &mut a.value {
            Value::One(s) => fix(s)?,
            Value::Many(v) => {
                for s in v.iter_mut() {
                    fix(s)?;
                }
            }
        }
    }
    Ok(())
}

/// Structural invariants a Hammer prefab must keep. Returns the number of elements not reachable from the root.
pub fn check(d: &Doc) -> Result<usize, String> {
    let w = world_of(d)?;
    let mut nodes = HashSet::new();
    let mut refs = HashSet::new();
    for i in 0..d.elements.len() {
        if let Some(n) = d.attr_i32(i, "nodeID") {
            if !nodes.insert(n) {
                return Err(format!("duplicate nodeID {n}"));
            }
        }
        if let Some(r) = d.attr_u64(i, "referenceID").filter(|&r| r != 0) {
            if !refs.insert(r) {
                return Err(format!("duplicate referenceID {r:#x}"));
            }
        }
    }
    let mut guids = HashSet::new();
    for e in &d.elements {
        if !guids.insert(e.guid) {
            return Err("duplicate element GUID".into());
        }
    }
    for c in d.attr_els(w, "children") {
        if d.class_of(c) != b"CMapEntity" && d.class_of(c) != b"CMapMesh" {
            // other node types are legal in a world; only the ones we move must be intact
            continue;
        }
        if d.class_of(c) == b"CMapEntity" && (d.attr_el(c, "entity_properties").is_none() || entity_class(d, c).is_none()) {
            return Err("a world child entity has no classname".into());
        }
    }
    let mut seen = vec![false; d.elements.len()];
    let mut st = vec![0usize];
    while let Some(e) = st.pop() {
        if std::mem::replace(&mut seen[e], true) {
            continue;
        }
        st.extend(d.refs_of(e));
    }
    Ok(seen.iter().filter(|s| !**s).count())
}

/// Name-based wiring of one prefab file, indexed once so each candidate entity is checked without rescanning the file.
/// Entity names are local to a prefab file, so an entity whose name is wired to or from entities that would stay
/// behind must not move: the connection would become an Invalid Output / Invalid Target in Hammer.
struct IoIndex {
    /// lower-case target name -> connection elements aimed at it
    incoming: HashMap<String, Vec<usize>>,
    /// lower-case entity name -> the entities (their element index) carrying it
    owners: HashMap<String, Vec<usize>>,
}

impl IoIndex {
    fn new(src: &Doc) -> IoIndex {
        let mut incoming: HashMap<String, Vec<usize>> = HashMap::new();
        let mut owners: HashMap<String, Vec<usize>> = HashMap::new();
        for i in 0..src.elements.len() {
            if src.attr_str(i, "outputName").is_some() {
                if let Some(t) = src.attr_str(i, "targetName") {
                    let t = t.trim().to_ascii_lowercase();
                    if !t.is_empty() {
                        incoming.entry(t).or_default().push(i);
                    }
                }
            }
            if let Some(p) = src.attr_el(i, "entity_properties") {
                if let Some(n) = src.attr_str(p, "targetname").filter(|n| !n.is_empty()) {
                    owners.entry(n.to_ascii_lowercase()).or_default().push(i);
                }
            }
        }
        IoIndex { incoming, owners }
    }

    fn link(&self, src: &Doc, c: usize, inset: &HashSet<usize>) -> Option<String> {
        let mine = src.attr_el(c, "entity_properties").and_then(|p| src.attr_str(p, "targetname")).unwrap_or_default().to_ascii_lowercase();
        if !mine.is_empty() && self.incoming.get(&mine).map_or(false, |v| v.iter().any(|i| !inset.contains(i))) {
            return Some(format!("`{mine}` is the target of connections from entities that stay"));
        }
        for conn in src.attr_els(c, "connectionsData") {
            let Some(t) = src.attr_str(conn, "targetName").map(|t| t.trim().to_ascii_lowercase()) else { continue };
            if t != mine && self.owners.get(&t).map_or(false, |v| v.iter().any(|i| !inset.contains(i))) {
                return Some(format!("it connects to `{t}`, which stays in the source prefab"));
            }
        }
        None
    }
}

/// Move every direct child entity of `src`'s world whose class satisfies `want` (with its whole subtree)
/// into `dst`'s world. Entities whose subtree is shared with the rest of the file are left alone and reported.
pub fn move_entities(src: &mut Doc, dst: &mut Doc, want: &dyn Fn(&str) -> bool) -> Result<MoveStats, String> {
    let sw = world_of(src)?;
    let dw = world_of(dst)?;
    let mut stats = MoveStats::default();

    // who points at whom
    let mut referrers: Vec<Vec<usize>> = vec![vec![]; src.elements.len()];
    for i in 0..src.elements.len() {
        for r in src.refs_of(i) {
            referrers[r].push(i);
        }
    }
    let src_ref_ids: HashMap<u64, usize> = (0..src.elements.len()).filter_map(|i| src.attr_u64(i, "referenceID").filter(|&r| r != 0).map(|r| (r, i))).collect();

    let io = IoIndex::new(src);
    let mut picked: Vec<(usize, Vec<usize>)> = vec![];
    let mut claimed: HashSet<usize> = HashSet::new();
    for c in src.attr_els(sw, "children") {
        if src.class_of(c) != b"CMapEntity" {
            continue;
        }
        let class = match entity_class(src, c) {
            Some(c) => c,
            None => continue,
        };
        if !want(&class) {
            continue;
        }
        let label = format!("{class} ({})", entity_label(src, c));
        // closure over element references
        let mut set: Vec<usize> = vec![];
        let mut inset: HashSet<usize> = HashSet::new();
        let mut st = vec![c];
        while let Some(e) = st.pop() {
            if inset.insert(e) {
                set.push(e);
                st.extend(src.refs_of(e));
            }
        }
        set.sort_unstable();
        let mut why: Option<String> = None;
        if inset.contains(&0) || inset.contains(&sw) {
            why = Some("its subtree reaches the root or world element".into());
        } else if referrers[c].iter().any(|&r| r != sw) {
            why = Some("it is referenced by something other than the world's children".into());
        } else if let Some(&m) = set.iter().find(|&&m| m != c && referrers[m].iter().any(|r| !inset.contains(r))) {
            why = Some(format!("{} is shared with elements outside it", String::from_utf8_lossy(src.class_of(m))));
        } else if set.iter().any(|m| claimed.contains(m)) {
            why = Some("its subtree overlaps another moved entity".into());
        } else {
            // pins that target another node by referenceID must stay inside the moved group
            let mine: HashSet<u64> = set.iter().filter_map(|&m| src.attr_u64(m, "referenceID").filter(|&r| r != 0)).collect();
            for &m in &set {
                if let Some(t) = src.attr_u64(m, "targetReferenceID").filter(|&t| t != 0) {
                    if !mine.contains(&t) {
                        why = Some("a transform pin targets a node that stays behind".into());
                    }
                }
            }
            if why.is_none() {
                for i in 0..src.elements.len() {
                    if !inset.contains(&i) {
                        if let Some(t) = src.attr_u64(i, "targetReferenceID").filter(|t| mine.contains(t)) {
                            let _ = (t, src_ref_ids.get(&t));
                            why = Some("another node is pinned to it".into());
                            break;
                        }
                    }
                }
            }
        }
        if why.is_none() {
            why = io.link(src, c, &inset);
        }
        match why {
            Some(w) => stats.skipped.push(format!("{label}: left in place, {w}")),
            None => {
                claimed.extend(set.iter().copied());
                picked.push((c, set));
            }
        }
    }
    if picked.is_empty() {
        return Ok(stats);
    }

    // ---- copy into dst
    let mut next_node = (0..dst.elements.len()).filter_map(|i| dst.attr_i32(i, "nodeID")).max().map(|m| m + 1).unwrap_or(0);
    let mut dst_refs: HashSet<u64> = (0..dst.elements.len()).filter_map(|i| dst.attr_u64(i, "referenceID").filter(|&r| r != 0)).collect();
    let dst_guids: HashSet<[u8; 16]> = dst.elements.iter().map(|e| e.guid).collect();
    let known_assets: HashSet<Vec<u8>> = prefix_attr(src, "map_asset_references").and_then(inline_strs).unwrap_or_default().into_iter().collect();

    let mut src_sub = read_subassets(src)?;
    let mut dst_sub = read_subassets(dst)?;
    let mut new_assets: Vec<Vec<u8>> = vec![];
    let mut new_children: Vec<i32> = vec![];
    let mut all_removed: HashSet<usize> = HashSet::new();

    for (c, set) in &picked {
        let class = entity_class(src, *c).unwrap_or_default();
        let label = entity_label(src, *c);
        let base = dst.elements.len();
        let new_index: HashMap<usize, i32> = set.iter().enumerate().map(|(k, &old)| (old, (base + k) as i32)).collect();
        // referenceID remap (so pins that target a moved node follow it)
        let mut ref_map: HashMap<u64, u64> = HashMap::new();
        let mut copies: Vec<Element> = vec![];
        for &old in set {
            let e = &src.elements[old];
            if dst_guids.contains(&e.guid) {
                return Err(format!("element GUID of {label} already exists in the destination"));
            }
            let attrs = e.attrs.iter().map(|a| remap_attr(a, src, dst, &new_index)).collect::<Result<Vec<_>, _>>()?;
            copies.push(Element { class: dst.intern(&src.string(e.class).to_vec()), name: dst.intern(&src.string(e.name).to_vec()), guid: e.guid, attrs });
        }
        for (k, el) in copies.iter_mut().enumerate() {
            let old = set[k];
            // nodeID: next free number in the destination
            if let Some(a) = el.attrs.iter_mut().find(|a| matches!(a.name, Name::Idx(i) if dst.string(i) == b"nodeID")) {
                a.value = raw_i32(next_node);
                next_node += 1;
            }
            // referenceID: keep when free, else a fresh unique one
            let oldref = src.attr_u64(old, "referenceID").filter(|&r| r != 0);
            if let (Some(r), Some(a)) = (oldref, el.attrs.iter_mut().find(|a| matches!(a.name, Name::Idx(i) if dst.string(i) == b"referenceID"))) {
                let mut nr = r;
                let mut seed = r ^ 0xC52D_1A5E_ED00_0001;
                while nr == 0 || dst_refs.contains(&nr) {
                    nr = splitmix(&mut seed);
                }
                dst_refs.insert(nr);
                ref_map.insert(r, nr);
                a.value = raw_u64(nr);
            }
        }
        for el in copies.iter_mut() {
            for a in el.attrs.iter_mut() {
                if matches!(a.name, Name::Idx(i) if dst.string(i) == b"targetReferenceID") {
                    if let Value::One(Scalar::Raw(b)) = &a.value {
                        if b.len() == 8 {
                            let t = u64::from_le_bytes(b[..8].try_into().unwrap());
                            if t != 0 {
                                a.value = raw_u64(*ref_map.get(&t).ok_or("a transform pin target was not carried along")?);
                            }
                        }
                    }
                }
            }
        }
        // sound-event / entity bookkeeping in both prefix elements
        let props = src.attr_el(*c, "entity_properties").ok_or("entity without entity_properties")?;
        let sev = sound_refs(src, props);
        // Carry exactly what the source listed: an entry the importer never wrote is not invented in the destination.
        let mut carried: Vec<(&str, String, i32)> = vec![];
        if let Some(s) = src_sub.as_mut() {
            let n = s.remove("entity", &class, 1);
            carried.push(("entity", class.clone(), n));
            for e in &sev {
                let n = s.remove("soundevent", e, 1);
                carried.push(("soundevent", e.clone(), n));
            }
        }
        if let Some(s) = dst_sub.as_mut() {
            for (ty, name, n) in carried.iter().filter(|c| c.2 > 0) {
                s.add(ty, name, *n);
            }
        }
        for a in used_assets(src, set, &known_assets) {
            if !new_assets.contains(&a) {
                new_assets.push(a);
            }
        }
        new_children.push(new_index[c]);
        dst.elements.extend(copies);
        all_removed.extend(set.iter().copied());
        stats.moved.push((class, label, set.len()));
    }

    // dst world: append the moved entities
    {
        let kids = dst.attr_mut(dw, "children").ok_or("destination world has no `children`")?;
        match &mut kids.value {
            Value::Many(v) => v.extend(new_children.iter().map(|&i| Scalar::Element(i))),
            _ => return Err("destination world `children` is not an array".into()),
        }
    }
    // dst prefix: asset references and subasset tables
    if let Some(s) = &dst_sub {
        write_subassets(dst, s);
    }
    if !new_assets.is_empty() && prefix_attr(dst, "map_asset_references").is_some() {
        let have: HashSet<Vec<u8>> = prefix_attr(dst, "map_asset_references").and_then(inline_strs).unwrap_or_default().into_iter().collect();
        for a in dst.prefix[0].iter_mut() {
            if matches!(&a.name, Name::Inline(n) if n == b"map_asset_references") {
                if let Value::Many(v) = &mut a.value {
                    v.extend(new_assets.iter().filter(|x| !have.contains(*x)).map(|x| Scalar::StrInline(x.clone())));
                }
            }
        }
    }
    if let Some(s) = &src_sub {
        write_subassets(src, s);
    }

    // ---- remove from src and re-index
    {
        let kids = src.attr_mut(sw, "children").ok_or("source world has no `children`")?;
        if let Value::Many(v) = &mut kids.value {
            v.retain(|s| !matches!(s, Scalar::Element(i) if *i >= 0 && picked.iter().any(|(c, _)| *c == *i as usize)));
        }
    }
    let mut remap = vec![-1i32; src.elements.len()];
    let mut n = 0;
    for i in 0..src.elements.len() {
        if !all_removed.contains(&i) {
            remap[i] = n;
            n += 1;
        }
    }
    let old = std::mem::take(&mut src.elements);
    for (i, mut el) in old.into_iter().enumerate() {
        if all_removed.contains(&i) {
            continue;
        }
        bump_element_refs(&mut el, &remap)?;
        src.elements.push(el);
    }
    Ok(stats)
}

// ---------------------------------------------------------------------------------------------
// On disk
// ---------------------------------------------------------------------------------------------

/// `<map>_<prefab>_prefab.vmap` (as written for `_audio` in the sample) or `<map>_<prefab>.vmap` (as `_gameplay`).
pub fn find_prefab(dir: &Path, map: &str, prefab: &str) -> Option<PathBuf> {
    [format!("{map}_{prefab}_prefab.vmap"), format!("{map}_{prefab}.vmap")].into_iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

pub fn prefab_dir(addon_content: &Path, map: &str) -> PathBuf {
    addon_content.join("maps").join("prefabs").join(map)
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub log: Vec<String>,
    pub moved: usize,
    pub changed: Vec<PathBuf>,
}

fn backup_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".");
    s.push(BACKUP_EXT);
    PathBuf::from(s)
}

/// Decide, in memory, what moves where; then (unless `dry_run`) write it with backups and roll back on any error.
pub fn organize(dir: &Path, map: &str, routes: &Routes, dry_run: bool) -> Result<Outcome, String> {
    let mut out = Outcome::default();
    if routes.is_empty() {
        return Ok(out);
    }
    let mut paths: Vec<Option<PathBuf>> = vec![];
    let mut docs: Vec<Option<Doc>> = vec![];
    let mut orphans: Vec<usize> = vec![];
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
    let mut changed = vec![false; PREFABS.len()];
    for si in 0..PREFABS.len() {
        for ti in 0..PREFABS.len() {
            if si == ti || docs[si].is_none() {
                continue;
            }
            let target = PREFABS[ti];
            let want = |c: &str| routes.target(c) == Some(target);
            if docs[ti].is_none() {
                // report what we could not place
                let s = docs[si].as_ref().unwrap();
                let w = world_of(s)?;
                let n = s.attr_els(w, "children").into_iter().filter(|&c| s.class_of(c) == b"CMapEntity" && entity_class(s, c).map_or(false, |c| want(&c))).count();
                if n > 0 {
                    out.log.push(format!("{n} entities belong in the {target} prefab, but there is no {map}_{target}[_prefab].vmap; left in {}", PREFABS[si]));
                }
                continue;
            }
            let mut s = docs[si].take().unwrap();
            let mut t = docs[ti].take().unwrap();
            let r = move_entities(&mut s, &mut t, &want);
            docs[si] = Some(s);
            docs[ti] = Some(t);
            let st = r.map_err(|e| format!("{} -> {target}: {e}", PREFABS[si]))?;
            if !st.moved.is_empty() {
                changed[si] = true;
                changed[ti] = true;
                out.moved += st.moved.len();
                let mut by: Vec<(String, usize)> = vec![];
                for (c, _, _) in &st.moved {
                    match by.iter_mut().find(|(k, _)| k == c) {
                        Some(e) => e.1 += 1,
                        None => by.push((c.clone(), 1)),
                    }
                }
                out.log.push(format!("{} -> {}: {}", PREFABS[si], target, by.iter().map(|(c, n)| format!("{n} {c}")).collect::<Vec<_>>().join(", ")));
            }
            for k in st.skipped {
                out.log.push(k);
            }
        }
    }
    if out.moved == 0 {
        out.log.push("nothing to move".into());
        return Ok(out);
    }

    // serialize + verify everything before the first byte is written
    let mut bytes: Vec<Option<Vec<u8>>> = vec![None; PREFABS.len()];
    for i in 0..PREFABS.len() {
        if !changed[i] {
            continue;
        }
        let name = paths[i].as_ref().unwrap().display().to_string();
        let b = docs[i].as_ref().unwrap().write();
        let back = Doc::read(&b).map_err(|e| format!("{name}: rewritten file does not parse: {e}"))?;
        let o = check(&back).map_err(|e| format!("{name}: rewritten file is inconsistent: {e}"))?;
        if o > orphans[i] {
            return Err(format!("{name}: rewrite would leave {} unreachable elements (was {})", o, orphans[i]));
        }
        bytes[i] = Some(b);
    }
    if dry_run {
        out.log.push("(dry run: nothing written)".into());
        return Ok(out);
    }

    // backups, then temp files, then renames; roll back on any failure
    let mut backed: Vec<(PathBuf, PathBuf, bool)> = vec![]; // (file, backup, backup created now)
    let fail = |backed: &Vec<(PathBuf, PathBuf, bool)>, written: &[PathBuf], e: String| -> String {
        let mut notes = vec![];
        for (f, b, _) in backed {
            if written.contains(f) {
                if let Err(x) = fs::copy(b, f) {
                    notes.push(format!("could not restore {}: {x}", f.display()));
                }
            }
        }
        for (_, b, created) in backed {
            if *created && notes.is_empty() {
                let _ = fs::remove_file(b);
            }
        }
        for f in written {
            let _ = fs::remove_file(tmp_path(f));
        }
        if notes.is_empty() {
            format!("{e}; the original prefab files were left or put back unchanged")
        } else {
            format!("{e}; ROLLBACK PROBLEM: {} (originals are in the *.{BACKUP_EXT} files)", notes.join("; "))
        }
    };
    let todo: Vec<usize> = (0..PREFABS.len()).filter(|&i| bytes[i].is_some()).collect();
    for &i in &todo {
        let f = paths[i].clone().unwrap();
        let mut b = backup_path(&f);
        let current = fs::read(&f).map_err(|e| fail(&backed, &[], format!("{}: {e}", f.display())))?;
        let mut created = true;
        let mut n = 1;
        while b.exists() {
            if fs::read(&b).map(|x| x == current).unwrap_or(false) {
                created = false;
                break;
            }
            n += 1;
            let mut s = backup_path(&f).into_os_string();
            s.push(format!(".{n}"));
            b = PathBuf::from(s);
        }
        if created {
            if let Err(e) = fs::write(&b, &current) {
                return Err(fail(&backed, &[], format!("could not write backup {}: {e}", b.display())));
            }
        }
        backed.push((f, b, created));
    }
    let mut written: Vec<PathBuf> = vec![];
    for &i in &todo {
        let f = paths[i].clone().unwrap();
        let tmp = tmp_path(&f);
        if let Err(e) = fs::write(&tmp, bytes[i].as_ref().unwrap()) {
            return Err(fail(&backed, &written, format!("{}: {e}", tmp.display())));
        }
        if let Err(e) = fs::rename(&tmp, &f) {
            let _ = fs::remove_file(&tmp);
            return Err(fail(&backed, &written, format!("{}: {e}", f.display())));
        }
        written.push(f);
    }
    // final read-back
    for &i in &todo {
        let f = paths[i].as_ref().unwrap();
        let ok = fs::read(f).ok().map(|b| Some(&b) == bytes[i].as_ref()).unwrap_or(false);
        if !ok {
            return Err(fail(&backed, &written, format!("{}: file on disk is not what was written", f.display())));
        }
    }
    out.changed = written;
    out.log.push(format!("backups: *.{BACKUP_EXT} next to each changed file (restore with `cs2imp prefabs --restore`)"));
    Ok(out)
}

/// Replace one `.vmap` with new bytes the same careful way `organize` does: the new bytes must parse, the original
/// is kept as `*.cs2imp_bak` (a later backup gets `.2`, `.3`, ... so the first one stays the importer's original),
/// and the file is swapped in through a temp file.
pub fn write_vmap_safely(path: &Path, bytes: &[u8]) -> Result<(), String> {
    Doc::read(bytes).map_err(|e| format!("{}: rewritten file does not parse: {e}", path.display()))?;
    let current = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut b = backup_path(path);
    let mut n = 1;
    let mut create = true;
    while b.exists() {
        if fs::read(&b).map(|x| x == current).unwrap_or(false) {
            create = false;
            break;
        }
        n += 1;
        let mut s = backup_path(path).into_os_string();
        s.push(format!(".{n}"));
        b = PathBuf::from(s);
    }
    if create {
        fs::write(&b, &current).map_err(|e| format!("could not write backup {}: {e}", b.display()))?;
    }
    let tmp = tmp_path(path);
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

fn tmp_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".cs2imp_tmp");
    PathBuf::from(s)
}

/// Put every `*.vmap.cs2imp_bak` back over its file.
pub fn restore(dir: &Path) -> Result<Vec<String>, String> {
    let mut log = vec![];
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in rd.flatten() {
        let p = e.path();
        let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if let Some(orig) = n.strip_suffix(&format!(".{BACKUP_EXT}")) {
            if orig.ends_with(".vmap") {
                fs::copy(&p, dir.join(orig)).map_err(|e| format!("{orig}: {e}"))?;
                log.push(format!("restored {orig}"));
            }
        }
    }
    if log.is_empty() {
        log.push("no *.vmap.cs2imp_bak backups found".into());
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUDIO: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_audio_prefab.vmap");
    const GAMEPLAY: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");
    const MAP: &str = "kz_redemption_csgo";

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cs2imp_prefabs_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn classes(d: &Doc) -> Vec<String> {
        let w = world_of(d).unwrap();
        d.attr_els(w, "children").into_iter().filter(|&c| d.class_of(c) == b"CMapEntity").filter_map(|c| entity_class(d, c)).collect()
    }

    fn count(d: &Doc, c: &str) -> usize {
        classes(d).iter().filter(|x| *x == c).count()
    }

    fn sub(d: &Doc, ty: &str, name: &str) -> Option<i32> {
        let s = read_subassets(d).unwrap().unwrap();
        s.find(ty, name).map(|i| s.counts[i])
    }

    #[test]
    fn sample_files_satisfy_the_invariants() {
        for b in [AUDIO, GAMEPLAY] {
            let d = Doc::read(b).unwrap();
            check(&d).unwrap();
        }
    }

    #[test]
    fn moves_point_soundevent_into_audio_and_keeps_ids_unique() {
        let mut g = Doc::read(GAMEPLAY).unwrap();
        let mut a = Doc::read(AUDIO).unwrap();
        let n_g = g.elements.len();
        let n_a = a.elements.len();
        let st = move_entities(&mut g, &mut a, &|c| c == "point_soundevent").unwrap();
        assert_eq!(st.moved.len(), 1);
        assert_eq!(st.moved[0].0, "point_soundevent");
        assert_eq!(st.moved[0].1, "hammerid 31023");
        assert_eq!(st.moved[0].2, 4, "entity + properties + plug list + transform pin");
        assert!(st.skipped.is_empty());
        assert_eq!(g.elements.len(), n_g - 4);
        assert_eq!(a.elements.len(), n_a + 4);
        assert_eq!(count(&g, "point_soundevent"), 0);
        assert_eq!(count(&a, "point_soundevent"), 1);
        assert_eq!(count(&a, "env_soundscape"), 1);
        check(&g).unwrap();
        check(&a).unwrap();
        // both still serialize and parse
        Doc::read(&g.write()).unwrap();
        let a2 = Doc::read(&a.write()).unwrap();
        assert_eq!(a2, a);
        // the moved entity got a fresh node id and kept its keyvalues and origin
        let w = world_of(&a).unwrap();
        let ent = *a.attr_els(w, "children").last().unwrap();
        assert_eq!(a.attr_i32(ent, "nodeID"), Some(3), "audio had nodeIDs 0..=2");
        let p = a.attr_el(ent, "entity_properties").unwrap();
        assert_eq!(a.attr_str(p, "soundName").as_deref(), Some("kz_redemption_csgo.ambient_1"));
        assert_eq!(a.attr_str(p, "startOnSpawn").as_deref(), Some("0"));
        assert_eq!(a.attr_u64(ent, "referenceID"), Some(u64::from_le_bytes([0x29, 0xe4, 0xfb, 0x1c, 0x48, 0x7b, 0xcc, 0xff])));
    }

    #[test]
    fn entities_wired_to_ones_that_stay_are_left_in_place() {
        let mut src = Doc::read(GAMEPLAY).unwrap();
        let mut dst = Doc::read(AUDIO).unwrap();
        let w = world_of(&src).unwrap();
        let kids = src.attr_els(w, "children");
        let snd = *kids.iter().find(|&&k| entity_class(&src, k).as_deref() == Some("point_soundevent")).expect("sample has a point_soundevent");
        let p = src.attr_el(snd, "entity_properties").unwrap();
        let ni = src.intern(b"snd_wired");
        src.attr_mut(p, "targetname").unwrap().value = Value::One(Scalar::StrIdx(ni));
        // give a staying entity a connection element aimed at it
        let other = *kids.iter().find(|&&k| entity_class(&src, k).as_deref() != Some("point_soundevent")).unwrap();
        let cls = src.intern(b"DmElement");
        let nm = src.intern(b"");
        let mut attrs = vec![];
        for (k, v) in [("outputName", "OnTrigger"), ("targetName", "snd_wired"), ("inputName", "StartSound")] {
            let (a, b) = (src.intern(k.as_bytes()), src.intern(v.as_bytes()));
            attrs.push(Attr { name: Name::Idx(a), ty: 5, value: Value::One(Scalar::StrIdx(b)) });
        }
        let mut guid = [0u8; 16];
        guid[0] = 0xAB;
        src.elements.push(Element { class: cls, name: nm, guid, attrs });
        let idx = (src.elements.len() - 1) as i32;
        if let Some(a) = src.attr_mut(other, "connectionsData") {
            if let Value::Many(v) = &mut a.value {
                v.push(Scalar::Element(idx));
            }
        }
        let st = move_entities(&mut src, &mut dst, &|c| c == "point_soundevent").unwrap();
        assert!(st.moved.is_empty() && st.skipped.iter().any(|s| s.contains("snd_wired")), "{st:?}");
    }

    #[test]
    fn subasset_tables_follow_the_entity() {
        let mut g = Doc::read(GAMEPLAY).unwrap();
        let mut a = Doc::read(AUDIO).unwrap();
        assert_eq!(sub(&g, "entity", "point_soundevent"), Some(1));
        assert_eq!(sub(&g, "soundevent", "kz_redemption_csgo.ambient_1"), Some(1));
        assert_eq!(sub(&g, "soundevent", "0"), Some(4));
        move_entities(&mut g, &mut a, &|c| c == "point_soundevent").unwrap();
        // gone from the source (count was 1), the unrelated "0" entry untouched
        assert_eq!(sub(&g, "entity", "point_soundevent"), None);
        assert_eq!(sub(&g, "soundevent", "kz_redemption_csgo.ambient_1"), None);
        assert_eq!(sub(&g, "soundevent", "0"), Some(4));
        assert_eq!(sub(&g, "entity", "info_teleport_destination"), Some(43));
        // present in the destination next to what was there
        assert_eq!(sub(&a, "entity", "point_soundevent"), Some(1));
        assert_eq!(sub(&a, "entity", "env_soundscape"), Some(1));
        assert_eq!(sub(&a, "soundevent", "kz_redemption_csgo.ambient_1"), Some(1));
        assert_eq!(sub(&a, "soundevent", "kz_redemption_csgo.ambient_scape_3"), Some(1));
        let s = read_subassets(&a).unwrap().unwrap();
        assert_eq!(s.types.len(), s.names.len());
        assert_eq!(s.names.len(), s.counts.len());
    }

    #[test]
    fn brush_entities_carry_their_meshes() {
        // trigger_teleport has CMapMesh children with polygon-mesh data; the whole tree must follow.
        let mut g = Doc::read(GAMEPLAY).unwrap();
        let mut a = Doc::read(AUDIO).unwrap();
        let tele_elems: usize = {
            let w = world_of(&g).unwrap();
            g.attr_els(w, "children").into_iter().filter(|&c| entity_class(&g, c).as_deref() == Some("trigger_teleport")).map(|c| {
                let mut seen = HashSet::new();
                let mut st = vec![c];
                while let Some(e) = st.pop() {
                    if seen.insert(e) {
                        st.extend(g.refs_of(e));
                    }
                }
                seen.len()
            }).sum()
        };
        assert!(tele_elems > 16 * 4, "teleports should have meshes: {tele_elems}");
        let meshes_before = g.elements.iter().filter(|e| g.string(e.class) == b"CMapMesh").count();
        let total_g = g.elements.len();
        let total_a = a.elements.len();
        let st = move_entities(&mut g, &mut a, &|c| c == "trigger_teleport").unwrap();
        assert_eq!(st.moved.len(), 16);
        assert_eq!(st.moved.iter().map(|m| m.2).sum::<usize>(), tele_elems);
        assert_eq!(g.elements.len(), total_g - tele_elems);
        assert_eq!(a.elements.len(), total_a + tele_elems);
        let meshes_after_g = g.elements.iter().filter(|e| g.string(e.class) == b"CMapMesh").count();
        let meshes_in_a = a.elements.iter().filter(|e| a.string(e.class) == b"CMapMesh").count();
        assert!(meshes_in_a > 0);
        assert_eq!(meshes_after_g + meshes_in_a, meshes_before);
        check(&g).unwrap();
        check(&a).unwrap();
        Doc::read(&g.write()).unwrap();
        Doc::read(&a.write()).unwrap();
        // the mesh materials travelled into the destination's asset list
        let have = inline_strs(prefix_attr(&a, "map_asset_references").unwrap()).unwrap();
        assert!(have.iter().any(|x| x == b"materials/tools/toolstrigger.vmat"), "{have:?}");
        // nothing left unreachable that was reachable before
        assert_eq!(check(&g).unwrap(), check(&Doc::read(GAMEPLAY).unwrap()).unwrap());
    }

    #[test]
    fn reference_ids_that_collide_are_replaced() {
        let mut g = Doc::read(GAMEPLAY).unwrap();
        let mut a = Doc::read(AUDIO).unwrap();
        // give the destination's soundscape the same referenceID as the entity being moved
        let w = world_of(&a).unwrap();
        let ent = a.attr_els(w, "children")[0];
        a.attr_mut(ent, "referenceID").unwrap().value = raw_u64(u64::from_le_bytes([0x29, 0xe4, 0xfb, 0x1c, 0x48, 0x7b, 0xcc, 0xff]));
        move_entities(&mut g, &mut a, &|c| c == "point_soundevent").unwrap();
        check(&a).unwrap();
        let moved = *a.attr_els(w, "children").last().unwrap();
        assert_ne!(a.attr_u64(moved, "referenceID"), a.attr_u64(ent, "referenceID"));
        assert_ne!(a.attr_u64(moved, "referenceID"), Some(0));
    }

    #[test]
    fn shared_or_pinned_subtrees_are_left_in_place() {
        let mut g = Doc::read(GAMEPLAY).unwrap();
        let mut a = Doc::read(AUDIO).unwrap();
        // make the point_soundevent's plug list also referenced from a second element
        let w = world_of(&g).unwrap();
        let ent = g.attr_els(w, "children").into_iter().find(|&c| entity_class(&g, c).as_deref() == Some("point_soundevent")).unwrap();
        let plug = g.attr_el(ent, "relayPlugData").unwrap();
        let other = g.attr_els(w, "children").into_iter().find(|&c| entity_class(&g, c).as_deref() == Some("info_player_start")).unwrap();
        g.attr_mut(other, "relayPlugData").unwrap().value = Value::One(Scalar::Element(plug as i32));
        let before = g.write();
        let st = move_entities(&mut g, &mut a, &|c| c == "point_soundevent").unwrap();
        assert!(st.moved.is_empty());
        assert_eq!(st.skipped.len(), 1, "{:?}", st.skipped);
        assert!(st.skipped[0].contains("shared"), "{:?}", st.skipped);
        assert!(g.write() == before, "a skipped entity must leave the document untouched");
    }

    #[test]
    fn untouched_documents_stay_byte_identical_when_nothing_matches() {
        let mut g = Doc::read(GAMEPLAY).unwrap();
        let mut a = Doc::read(AUDIO).unwrap();
        let st = move_entities(&mut g, &mut a, &|c| c == "no_such_class").unwrap();
        assert!(st.moved.is_empty());
        assert!(g.write() == GAMEPLAY);
        assert!(a.write() == AUDIO);
    }

    #[test]
    fn organize_writes_backups_and_restore_reverts() {
        let d = tmpdir("ok");
        let ga = d.join(format!("{MAP}_gameplay.vmap"));
        let au = d.join(format!("{MAP}_audio_prefab.vmap"));
        fs::write(&ga, GAMEPLAY).unwrap();
        fs::write(&au, AUDIO).unwrap();
        let routes = Routes::parse(DEFAULT_ROUTES).unwrap().only(true, false);
        let dry = organize(&d, MAP, &routes, true).unwrap();
        assert_eq!(dry.moved, 1);
        assert!(fs::read(&ga).unwrap() == GAMEPLAY, "dry run must not write");
        let o = organize(&d, MAP, &routes, false).unwrap();
        assert_eq!(o.moved, 1);
        assert_eq!(o.changed.len(), 2);
        assert!(fs::read(backup_path(&ga)).unwrap() == GAMEPLAY);
        assert!(fs::read(backup_path(&au)).unwrap() == AUDIO);
        let g2 = Doc::read(&fs::read(&ga).unwrap()).unwrap();
        let a2 = Doc::read(&fs::read(&au).unwrap()).unwrap();
        assert_eq!(count(&g2, "point_soundevent"), 0);
        assert_eq!(count(&a2, "point_soundevent"), 1);
        // a second run finds nothing left to do and writes nothing
        let again = organize(&d, MAP, &routes, false).unwrap();
        assert_eq!(again.moved, 0);
        assert!(again.changed.is_empty());
        // restore puts the importer's originals back
        restore(&d).unwrap();
        assert!(fs::read(&ga).unwrap() == GAMEPLAY);
        assert!(fs::read(&au).unwrap() == AUDIO);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn organize_rolls_back_when_a_file_cannot_be_replaced() {
        let d = tmpdir("rollback");
        let ga = d.join(format!("{MAP}_gameplay.vmap"));
        let au = d.join(format!("{MAP}_audio_prefab.vmap"));
        fs::write(&ga, GAMEPLAY).unwrap();
        fs::write(&au, AUDIO).unwrap();
        // a directory squatting on the temp name of the *second* file makes its write fail after the first succeeded
        let blocker = tmp_path(&au);
        fs::create_dir_all(&blocker).unwrap();
        let routes = Routes::parse(DEFAULT_ROUTES).unwrap().only(true, false);
        let r = organize(&d, MAP, &routes, false);
        assert!(r.is_err(), "expected a failure");
        assert!(fs::read(&ga).unwrap() == GAMEPLAY, "gameplay must be back to the original");
        assert!(fs::read(&au).unwrap() == AUDIO, "audio must be untouched");
        assert!(!backup_path(&ga).exists(), "backups created by the failed run are cleaned up");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn organize_refuses_files_it_cannot_parse() {
        let d = tmpdir("bad");
        fs::write(d.join(format!("{MAP}_gameplay.vmap")), b"<!-- dmx encoding binary 9 format vmap 40 -->\n\0garbage").unwrap();
        fs::write(d.join(format!("{MAP}_audio_prefab.vmap")), AUDIO).unwrap();
        let routes = Routes::parse(DEFAULT_ROUTES).unwrap().only(true, false);
        assert!(organize(&d, MAP, &routes, false).is_err());
        assert!(fs::read(d.join(format!("{MAP}_audio_prefab.vmap"))).unwrap() == AUDIO);
        assert!(!backup_path(&d.join(format!("{MAP}_audio_prefab.vmap"))).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_destination_prefab_is_reported_not_created() {
        let d = tmpdir("nodest");
        fs::write(d.join(format!("{MAP}_gameplay.vmap")), GAMEPLAY).unwrap();
        let routes = Routes::parse(DEFAULT_ROUTES).unwrap().only(true, false);
        let o = organize(&d, MAP, &routes, false).unwrap();
        assert_eq!(o.moved, 0);
        assert!(o.log.iter().any(|l| l.contains("no kz_redemption_csgo_audio")), "{:?}", o.log);
        assert!(!d.join(format!("{MAP}_audio_prefab.vmap")).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn routes_parse_and_filter() {
        let r = Routes::parse(DEFAULT_ROUTES).unwrap();
        assert_eq!(r.target("point_soundevent"), Some("audio"));
        assert_eq!(r.target("env_gradient_fog"), Some("environment"));
        let s = r.only(true, false);
        assert_eq!(s.target("point_soundevent"), Some("audio"));
        assert_eq!(s.target("env_gradient_fog"), None);
        assert!(r.only(false, false).is_empty());
        assert!(Routes::parse("foo = nowhere").is_err());
        assert!(Routes::parse("just text").is_err());
    }

    #[test]
    fn custom_routes_move_other_classes_and_only_carry_listed_subassets() {
        let d = tmpdir("ext");
        fs::write(d.join(format!("{MAP}_gameplay.vmap")), GAMEPLAY).unwrap();
        fs::write(d.join(format!("{MAP}_environment_prefab.vmap")), AUDIO).unwrap(); // stand-in destination
        let routes = Routes::parse("[extended]\nfunc_dustcloud = environment\ninfo_teleport_destination = environment\n").unwrap().only(false, true);
        let o = organize(&d, MAP, &routes, false).unwrap();
        assert_eq!(o.moved, 22 + 43, "{:?}", o.log);
        let g = Doc::read(&fs::read(d.join(format!("{MAP}_gameplay.vmap"))).unwrap()).unwrap();
        let e = Doc::read(&fs::read(d.join(format!("{MAP}_environment_prefab.vmap"))).unwrap()).unwrap();
        assert_eq!(count(&g, "func_dustcloud"), 0);
        assert_eq!(count(&e, "func_dustcloud"), 22);
        assert_eq!(count(&g, "trigger_teleport"), 16);
        // listed by the importer -> carried with its count; never listed -> not invented
        assert_eq!(sub(&e, "entity", "info_teleport_destination"), Some(43));
        assert_eq!(sub(&e, "entity", "func_dustcloud"), None);
        assert_eq!(sub(&g, "entity", "info_teleport_destination"), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn default_extended_routes_only_touch_cs2_classes_cs2imp_creates() {
        let r = Routes::parse(DEFAULT_ROUTES).unwrap().only(false, true);
        assert_eq!(r.target("env_sky"), Some("environment"));
        assert_eq!(r.target("env_combined_light_probe_volume"), Some("cubemaps"));
        assert_eq!(r.target("func_dustcloud"), None);
        assert_eq!(r.target("trigger_teleport"), None);
        assert_eq!(r.target("point_soundevent"), None);
    }

    #[test]
    fn wildcard_routes_match_by_prefix_and_exact_entries_win() {
        let r = Routes::parse("[extended]\nlight_omni* = lighting\nlight_omni_special = gameplay\n").unwrap().only(false, true);
        assert_eq!(r.target("light_omni2"), Some("lighting"));
        assert_eq!(r.target("light_omni"), Some("lighting"));
        assert_eq!(r.target("light_omni_special"), Some("gameplay"));
        assert_eq!(r.target("light_spot"), None);
        assert!(Routes::parse("[extended]\nlight_omni* = lighting\n").unwrap().only(true, false).is_empty());
        let d = Routes::parse(DEFAULT_ROUTES).unwrap().only(true, true);
        assert_eq!(d.target("light_omni2"), Some("lighting"));
        assert_eq!(d.target("point_soundevent"), Some("audio"));
    }

    #[test]
    fn each_tidy_checkbox_switches_on_only_its_own_routes() {
        let all = Routes::parse(DEFAULT_ROUTES).unwrap();
        let r = all.only_groups(&Tidy::standard().groups());
        assert_eq!(r.target("point_soundevent"), Some("audio"));
        assert_eq!(r.target("light_omni2"), Some("lighting"));
        assert_eq!(r.target("env_sky"), Some("environment"));
        assert_eq!(r.target("env_combined_light_probe_volume"), Some("cubemaps"));
        assert_eq!(r.target("func_dustcloud"), None, "dust clouds are opt-in");
        let only_lights = all.only_groups(&Tidy { lights: true, ..Tidy::default() }.groups());
        assert_eq!(only_lights.target("light_omni2"), Some("lighting"));
        assert_eq!(only_lights.target("point_soundevent"), None);
        assert_eq!(only_lights.target("env_sky"), None);
        let dust = all.only_groups(&Tidy { dust: true, ..Tidy::default() }.groups());
        assert_eq!(dust.target("func_dustcloud"), Some("environment"));
        assert_eq!(dust.target("light_omni2"), None);
        assert!(!Tidy::default().any());
        assert!(all.only_groups(&Tidy::default().groups()).is_empty());
    }

    #[test]
    fn the_window_starts_with_omni_lights_off() {
        let w = Tidy::window_default();
        assert!(!w.lights, "omni lights -> lighting is opt-in in the window");
        assert!(w.sounds && w.environment && w.probes && !w.dust);
        let r = Routes::parse(DEFAULT_ROUTES).unwrap().only_groups(&w.groups());
        assert_eq!(r.target("light_omni2"), None);
        assert_eq!(r.target("point_soundevent"), Some("audio"));
        // the command line default is untouched
        assert!(Tidy::standard().lights);
    }
}
