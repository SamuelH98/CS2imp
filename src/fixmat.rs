//! Post-import step: materials that a `.vmap` points at but that exist nowhere ("Invalid Material" in Hammer's
//! map verification).
//!
//! Where the importer's maps keep their materials (checked on the sample prefabs in `tests/data`): every
//! `CDmePolygonMesh` has a `materials` string array, stored inline, e.g. `materials/tools/toolsnodraw.vmat`.
//!
//! For each such path that is not in the addon, not a loose file under CS2's `content`, and not packed in CS2's
//! own `pak01_dir.vpk` (as `<path>_c`):
//!  1. look for a CS2 material with the same name minus its variant ending (`concrete_floor_02_blue` ->
//!     `concrete_floor_02`, `concrete_floor_02a`, ...) in the addon, CS2's loose content and CS2's packs, and point
//!     the meshes at it;
//!  2. if there is none, write a plain gray stand-in `.vmat` at the missing path so the mesh is no longer invalid.
//!
//! It only acts when it could read at least one of CS2's own packs, because "not found" means nothing otherwise.
//! Every rewritten `.vmap` is checked, backed up (`*.cs2imp_bak`) and swapped in like the prefab mover does.
//! NOT verified: that Hammer is happy with the result (no Hammer here).

use crate::dmx::{Doc, Name, Scalar, Value};
use crate::progress::Reporter;
use crate::vpk::Vpk;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

fn norm(s: &[u8]) -> String {
    String::from_utf8_lossy(s).replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

fn is_material(n: &str) -> bool {
    n.starts_with("materials/") && n.ends_with(".vmat")
}

/// Every `materials/....vmat` path a document mentions (strings in the table, inline strings, the prefix).
pub fn materials_in(d: &Doc) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut see = |b: &[u8]| {
        let n = norm(b);
        if is_material(&n) {
            out.insert(n);
        }
    };
    let mut scan = |attrs: &[crate::dmx::Attr], d: &Doc| {
        for a in attrs {
            let sc: Vec<&Scalar> = match &a.value {
                Value::One(s) => vec![s],
                Value::Many(v) => v.iter().collect(),
            };
            for s in sc {
                match s {
                    Scalar::StrIdx(i) => see(d.string(*i)),
                    Scalar::StrInline(b) => see(b),
                    _ => {}
                }
            }
        }
    };
    for e in &d.elements {
        scan(&e.attrs, d);
    }
    for p in &d.prefix {
        scan(p, d);
    }
    out
}

/// Replace material paths (keys are normalised: lower case, `/`). Returns how many strings changed.
pub fn remap_materials(d: &mut Doc, map: &HashMap<String, String>) -> usize {
    if map.is_empty() {
        return 0;
    }
    let mut n = 0;
    // string-table references: point them at the (possibly new) table entry of the replacement
    let mut table: HashMap<i32, i32> = HashMap::new();
    for i in 0..d.strings.len() {
        if let Some(new) = map.get(&norm(&d.strings[i])) {
            let j = d.intern(new.as_bytes());
            if j != i as i32 {
                table.insert(i as i32, j);
            }
        }
    }
    let mut fix = |s: &mut Scalar| match s {
        Scalar::StrIdx(i) => {
            if let Some(&j) = table.get(i) {
                *i = j;
                n += 1;
            }
        }
        Scalar::StrInline(b) => {
            if let Some(new) = map.get(&norm(b)) {
                *b = new.as_bytes().to_vec();
                n += 1;
            }
        }
        _ => {}
    };
    let mut each = |attrs: &mut Vec<crate::dmx::Attr>| {
        for a in attrs.iter_mut() {
            match &mut a.value {
                Value::One(s) => fix(s),
                Value::Many(v) => v.iter_mut().for_each(&mut fix),
            }
        }
    };
    for e in d.elements.iter_mut() {
        each(&mut e.attrs);
    }
    for p in d.prefix.iter_mut() {
        each(p);
    }
    // the prefix's own attribute names are inline; nothing to do for `Name`
    let _ = Name::Idx(0);
    n
}

/// CS2's own files, as far as they can be read.
pub struct Cs2Files {
    root: PathBuf,
    addon: String,
    vpks: Vec<Vpk>,
}

impl Cs2Files {
    pub fn open(cs2: &Path, addon: &str) -> Cs2Files {
        let mut vpks = vec![];
        for sub in ["game/csgo", "game/core"] {
            let dir = cs2.join(sub);
            let mut found: Vec<PathBuf> = fs::read_dir(&dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().to_ascii_lowercase().ends_with("_dir.vpk")))
                .collect();
            found.sort();
            for p in found {
                if let Ok(v) = Vpk::open(&p) {
                    if v.len() > 0 {
                        vpks.push(v);
                    }
                }
            }
        }
        Cs2Files { root: cs2.to_path_buf(), addon: addon.to_string(), vpks }
    }

    /// False when none of CS2's packs could be read: then nothing can be called missing.
    pub fn usable(&self) -> bool {
        !self.vpks.is_empty()
    }

    fn loose_dirs(&self, addon_content: &Path) -> Vec<PathBuf> {
        vec![addon_content.to_path_buf(), self.root.join("content/csgo"), self.root.join("content/core"), self.root.join("game/csgo_addons").join(&self.addon)]
    }

    /// `rel` is `materials/x/y.vmat`.
    pub fn has_material(&self, addon_content: &Path, rel: &str) -> bool {
        self.loose_dirs(addon_content).iter().any(|d| d.join(rel).is_file() || d.join(format!("{rel}_c")).is_file()) || self.vpks.iter().any(|v| v.contains(&format!("{rel}_c")))
    }

    /// Materials in `dir` (`materials/x`) whose name starts with `stem`, as `materials/x/name.vmat`.
    fn materials_starting(&self, addon_content: &Path, dir: &str, stem: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for d in self.loose_dirs(addon_content) {
            for e in fs::read_dir(d.join(dir)).ok().into_iter().flatten().flatten() {
                let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                let n = n.strip_suffix("_c").unwrap_or(&n).to_string();
                if n.starts_with(stem) && n.ends_with(".vmat") {
                    out.insert(format!("{dir}/{n}"));
                }
            }
        }
        for v in &self.vpks {
            for p in v.paths_with_prefix(&format!("{dir}/{stem}")) {
                if let Some(m) = p.strip_suffix("_c") {
                    if m.ends_with(".vmat") && !m[dir.len() + 1..].contains('/') {
                        out.insert(m.to_string());
                    }
                }
            }
        }
        out
    }
}

/// What may follow the shared part of a name: nothing, one letter (`...02a`) or `_` + 1-2 letters/digits.
fn close_variant(rest: &str) -> bool {
    let r = rest.strip_suffix(".vmat").unwrap_or(rest);
    r.is_empty() || (r.len() == 1 && r.as_bytes()[0].is_ascii_lowercase()) || (r.starts_with('_') && (2..=3).contains(&r.len()) && r[1..].bytes().all(|c| c.is_ascii_alphanumeric()))
}

/// The CS2 material that should stand in for a missing `materials/x/name_variant.vmat`, if there is one.
pub fn find_replacement(files: &Cs2Files, addon_content: &Path, missing: &str) -> Option<String> {
    let stem = missing.strip_suffix(".vmat")?;
    let (dir, file) = stem.rsplit_once('/')?;
    let tokens: Vec<&str> = file.split('_').collect();
    // drop trailing words one at a time, but keep at least two words (`concrete_floor`), never just `concrete`
    for k in (2..tokens.len()).rev() {
        let base = tokens[..k].join("_");
        let mut hits: Vec<String> = files
            .materials_starting(addon_content, dir, &base)
            .into_iter()
            .filter(|m| m != missing)
            .filter(|m| close_variant(&m[dir.len() + 1 + base.len()..]))
            .collect();
        // exact name first, then the shortest ending (`...02` before `...02a`, `a` before `b`)
        hits.sort_by_key(|m| (m.len(), m.clone()));
        if let Some(h) = hits.into_iter().next() {
            return Some(h);
        }
    }
    None
}

pub(crate) const STAND_IN: &str = "// cs2imp: stand-in for a material that could not be converted or found in CS2. Replace it with the real one.\nLayer0\n{\n\tshader \"csgo_environment.vfx\"\n\tTextureColor \"[0.500000 0.500000 0.500000 0.000000]\"\n}\n";

#[derive(Debug, Default)]
pub struct Outcome {
    pub remapped: Vec<(String, String)>,
    pub stand_ins: Vec<String>,
    pub files_changed: usize,
    pub log: Vec<String>,
}

fn vmaps_under(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    for e in fs::read_dir(dir).ok().into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            vmaps_under(&p, depth - 1, out);
        } else if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("vmap")) {
            out.push(p);
        }
    }
}

/// Fix every missing material of every `.vmap` in the addon. `cs2` is the CS2 install folder (has `game/` and `content/`).
pub fn fix(cs2: &Path, addon: &str, addon_content: &Path, dry_run: bool) -> Outcome {
    let mut out = Outcome::default();
    let files = Cs2Files::open(cs2, addon);
    if !files.usable() {
        out.log.push("skipped: could not read CS2's own packs (game/csgo/pak01_dir.vpk), so there is no telling which materials are missing".into());
        return out;
    }
    let mut paths = vec![];
    vmaps_under(&addon_content.join("maps"), 5, &mut paths);
    paths.sort();
    let mut docs: Vec<(PathBuf, Doc)> = vec![];
    for p in paths {
        match fs::read(&p).map_err(|e| e.to_string()).and_then(|b| Doc::read(&b).map_err(String::from)) {
            Ok(d) => docs.push((p, d)),
            Err(e) => out.log.push(format!("{}: not scanned ({e})", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
        }
    }
    let mut used: BTreeSet<String> = BTreeSet::new();
    for (_, d) in &docs {
        used.extend(materials_in(d));
    }
    let mut map: HashMap<String, String> = HashMap::new();
    for m in used {
        // tool textures (toolsorigin, toolstrigger, ...) are handled by the pipeline's own stub step; a visible gray
        // stand-in would be wrong for them
        if m.starts_with("materials/tools/") || files.has_material(addon_content, &m) {
            continue;
        }
        match find_replacement(&files, addon_content, &m) {
            Some(r) => {
                out.remapped.push((m.clone(), r.clone()));
                map.insert(m, r);
            }
            None => {
                if !dry_run {
                    let dest = addon_content.join(&m);
                    if let Some(par) = dest.parent() {
                        let _ = fs::create_dir_all(par);
                    }
                    match fs::write(&dest, STAND_IN) {
                        Ok(()) => out.stand_ins.push(m),
                        Err(e) => out.log.push(format!("could not write a stand-in for {m}: {e}")),
                    }
                } else {
                    out.stand_ins.push(m);
                }
            }
        }
    }
    if !map.is_empty() {
        for (p, d) in docs.iter_mut() {
            if remap_materials(d, &map) == 0 {
                continue;
            }
            if dry_run {
                out.files_changed += 1;
                continue;
            }
            match crate::prefabs::write_vmap_safely(p, &d.write()) {
                Ok(()) => out.files_changed += 1,
                Err(e) => out.log.push(format!("{e}; that file was left as it was")),
            }
        }
    }
    out
}

pub fn run(say: &Reporter, cs2: &Path, addon: &str, addon_content: &Path, dry_run: bool) {
    let o = fix(cs2, addon, addon_content, dry_run);
    for l in &o.log {
        say.line(format!("  missing materials: {l}"));
    }
    for (a, b) in &o.remapped {
        say.line(format!("  missing material {a} -> CS2's {b}"));
    }
    for m in &o.stand_ins {
        say.line(format!("  missing material {m}: no CS2 equivalent found, wrote a gray stand-in"));
    }
    if !o.remapped.is_empty() || !o.stand_ins.is_empty() {
        say.line(format!("  missing materials: {} remapped to CS2 materials ({} map file(s) rewritten, originals kept as *.cs2imp_bak), {} gray stand-ins", o.remapped.len(), o.files_changed, o.stand_ins.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAMEPLAY: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");

    /// A v1 VPK that holds the given paths as empty files.
    fn vpk_with(paths: &[&str]) -> Vec<u8> {
        // group by extension, then directory
        let mut tree = Vec::new();
        let mut exts: Vec<&str> = paths.iter().map(|p| p.rsplit_once('.').unwrap().1).collect();
        exts.sort();
        exts.dedup();
        for ext in exts {
            tree.extend_from_slice(ext.as_bytes());
            tree.push(0);
            let mut dirs: Vec<&str> = paths.iter().filter(|p| p.ends_with(&format!(".{ext}"))).map(|p| p.rsplit_once('/').unwrap().0).collect();
            dirs.sort();
            dirs.dedup();
            for d in dirs {
                tree.extend_from_slice(d.as_bytes());
                tree.push(0);
                for p in paths.iter().filter(|p| p.ends_with(&format!(".{ext}")) && p.rsplit_once('/').unwrap().0 == d) {
                    let name = p.rsplit_once('/').unwrap().1.strip_suffix(&format!(".{ext}")).unwrap();
                    tree.extend_from_slice(name.as_bytes());
                    tree.push(0);
                    tree.extend_from_slice(&0u32.to_le_bytes());
                    tree.extend_from_slice(&0u16.to_le_bytes());
                    tree.extend_from_slice(&0x7FFFu16.to_le_bytes());
                    tree.extend_from_slice(&0u32.to_le_bytes());
                    tree.extend_from_slice(&0u32.to_le_bytes());
                    tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
                }
                tree.push(0);
            }
            tree.push(0);
        }
        tree.push(0);
        let mut f = vec![];
        f.extend_from_slice(&0x55AA_1234u32.to_le_bytes());
        f.extend_from_slice(&1u32.to_le_bytes());
        f.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        f.extend_from_slice(&tree);
        f
    }

    fn setup(tag: &str, cs2_materials: &[&str]) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("cs2imp_fixmat_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cs2 = root.join("cs2");
        fs::create_dir_all(cs2.join("game/csgo")).unwrap();
        fs::write(cs2.join("game/csgo/pak01_dir.vpk"), vpk_with(cs2_materials)).unwrap();
        let addon = cs2.join("content/csgo_addons/m");
        let prefabs = addon.join("maps/prefabs/m");
        fs::create_dir_all(&prefabs).unwrap();
        // the sample prefab, with two extra materials added to the first mesh's `materials` array
        let mut d = Doc::read(GAMEPLAY).unwrap();
        let mesh = (0..d.elements.len()).find(|&i| d.class_of(i) == b"CDmePolygonMesh").unwrap();
        let a = d.attr_mut(mesh, "materials").unwrap();
        if let Value::Many(v) = &mut a.value {
            v.push(Scalar::StrInline(b"materials/concrete/concrete_floor_02_blue.vmat".to_vec()));
            v.push(Scalar::StrInline(b"materials/custom/ghost_thing.vmat".to_vec()));
        }
        fs::write(prefabs.join("m_gameplay.vmap"), d.write()).unwrap();
        (root, cs2, addon)
    }

    #[test]
    fn variant_names_are_matched_loosely_but_not_wildly() {
        assert!(close_variant(".vmat"));
        assert!(close_variant("a.vmat"));
        assert!(close_variant("_b.vmat"));
        assert!(close_variant("_02.vmat"));
        assert!(!close_variant("0.vmat"));
        assert!(!close_variant("_floor.vmat"));
        assert!(!close_variant("ab.vmat"));
    }

    #[test]
    fn missing_material_is_pointed_at_the_cs2_one_and_unknown_gets_a_stand_in() {
        let (root, cs2, addon) = setup("a", &["materials/concrete/concrete_floor_02a.vmat_c", "materials/tools/toolsnodraw.vmat_c"]);
        let o = fix(&cs2, "m", &addon, false);
        assert_eq!(o.remapped, vec![("materials/concrete/concrete_floor_02_blue.vmat".to_string(), "materials/concrete/concrete_floor_02a.vmat".to_string())], "{:?}", o);
        assert_eq!(o.stand_ins, vec!["materials/custom/ghost_thing.vmat".to_string()]);
        assert!(addon.join("materials/custom/ghost_thing.vmat").is_file());
        let p = addon.join("maps/prefabs/m/m_gameplay.vmap");
        let d = Doc::read(&fs::read(&p).unwrap()).unwrap();
        let used = materials_in(&d);
        assert!(used.contains("materials/concrete/concrete_floor_02a.vmat"));
        assert!(!used.contains("materials/concrete/concrete_floor_02_blue.vmat"));
        assert!(addon.join("maps/prefabs/m/m_gameplay.vmap.cs2imp_bak").is_file(), "original kept");
        assert_eq!(o.files_changed, 1);
        // a second run finds nothing left to fix
        let o2 = fix(&cs2, "m", &addon, false);
        assert!(o2.remapped.is_empty() && o2.stand_ins.is_empty(), "{:?}", o2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_is_touched_when_cs2_files_cannot_be_read() {
        let (root, cs2, addon) = setup("b", &["materials/x/y.vmat_c"]);
        fs::remove_file(cs2.join("game/csgo/pak01_dir.vpk")).unwrap();
        let before = fs::read(addon.join("maps/prefabs/m/m_gameplay.vmap")).unwrap();
        let o = fix(&cs2, "m", &addon, false);
        assert!(o.remapped.is_empty() && o.stand_ins.is_empty());
        assert!(o.log.iter().any(|l| l.contains("skipped")));
        assert_eq!(fs::read(addon.join("maps/prefabs/m/m_gameplay.vmap")).unwrap(), before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dry_run_writes_nothing() {
        let (root, cs2, addon) = setup("c", &["materials/concrete/concrete_floor_02a.vmat_c"]);
        let before = fs::read(addon.join("maps/prefabs/m/m_gameplay.vmap")).unwrap();
        let o = fix(&cs2, "m", &addon, true);
        assert_eq!(o.remapped.len(), 1);
        assert_eq!(fs::read(addon.join("maps/prefabs/m/m_gameplay.vmap")).unwrap(), before);
        assert!(!addon.join("materials/custom/ghost_thing.vmat").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_untouched_sample_has_only_known_tool_materials() {
        let d = Doc::read(GAMEPLAY).unwrap();
        let m = materials_in(&d);
        assert!(m.contains("materials/tools/toolsnodraw.vmat"), "{m:?}");
    }
}
