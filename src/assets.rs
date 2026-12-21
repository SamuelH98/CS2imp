//! Pull the Source 1 game files a map needs (materials, textures, models, sky faces) out of CS:GO's
//! packs and loose folders and write them as loose files into the importer's content folder.
//! Valve's importer then never has to mount `pak01_dir.vpk` itself, which is what fails on some installs
//! (`FATAL ERROR: ...\pak01.vpk  Failed to load file (invalid)!`). This is the same idea as
//! cs2-map-importer (https://github.com/LaplaceTor/cs2-map-importer), which extracts with VPKEdit.

use crate::kv::Node;
use crate::vmf::Vmf;
use crate::vpk::Vpk;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// What `Files::read_from` reports for a file that came out of the map's own embedded pakfile.
pub const FROM_MAP: &str = "the map";

/// One game's files: its loose folders first, then its packs (each in the order the game searches them).
pub struct Layer {
    /// What to call this source in logs ("Portal 2", ...).
    pub label: String,
    pub dirs: Vec<PathBuf>,
    pub vpks: Vec<Vpk>,
}

/// Everything a file can come from, in priority order: the map's embedded files, then each game layer in turn
/// (so the game a map was made for is searched completely before any other installed game is).
pub struct Files {
    pub pak: HashMap<String, Vec<u8>>,
    pub layers: Vec<Layer>,
}

fn open_pack(p: &Path, notes: &mut Vec<String>) -> Option<Vpk> {
    match Vpk::open(p) {
        Ok(v) => {
            notes.push(format!("  read {} ({} files)", p.display(), v.len()));
            Some(v)
        }
        Err(e) => {
            notes.push(format!("  warning: {}: {e}. Verify the game's files in Steam.", p.display()));
            None
        }
    }
}

impl Files {
    /// `game_dir` is the Source 1 game folder (the one with `gameinfo.txt` and `pak01_dir.vpk`). Every `*_dir.vpk`
    /// in it is read.
    pub fn open(game_dir: Option<&Path>, pak: HashMap<String, Vec<u8>>) -> (Files, Vec<String>) {
        let mut notes = vec![];
        let mut f = Files { pak, layers: vec![] };
        if let Some(d) = game_dir {
            let mut layer = Layer { label: "Source 1 game files".into(), dirs: vec![d.to_path_buf()], vpks: vec![] };
            if let Ok(rd) = fs::read_dir(d) {
                let mut packs: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().to_ascii_lowercase().ends_with("_dir.vpk")))
                    .collect();
                packs.sort();
                for p in packs {
                    if let Some(v) = open_pack(&p, &mut notes) {
                        layer.vpks.push(v);
                    }
                }
            }
            if layer.vpks.is_empty() {
                notes.push(format!("  warning: no readable *_dir.vpk in {}; only loose files and the map's embedded files are available", d.display()));
            }
            f.layers.push(layer);
        }
        (f, notes)
    }

    /// The installed games' files, one layer per game, in the order given (see `games::ordered`).
    pub fn open_games(games: &[crate::games::InstalledGame], pak: HashMap<String, Vec<u8>>) -> (Files, Vec<String>) {
        let mut notes = vec![];
        let mut f = Files { pak, layers: vec![] };
        for g in games {
            notes.push(format!("  {}: {}", g.def.name, g.root.display()));
            let mut layer = Layer { label: g.def.name.to_string(), dirs: g.dirs.clone(), vpks: vec![] };
            for p in &g.packs {
                if let Some(v) = open_pack(p, &mut notes) {
                    layer.vpks.push(v);
                }
            }
            if layer.vpks.is_empty() {
                notes.push(format!("  warning: no readable pack for {} in {}; only its loose files are available", g.def.name, g.root.display()));
            }
            f.layers.push(layer);
        }
        (f, notes)
    }

    /// The file and where it came from: [`FROM_MAP`] for the map's embedded files, else the game layer's label.
    pub fn read_from(&self, rel: &str) -> Option<(Vec<u8>, &str)> {
        let rel = rel.replace('\\', "/");
        let rel = rel.trim_start_matches('/');
        if let Some(b) = self.pak.get(&rel.to_ascii_lowercase()) {
            return Some((b.clone(), FROM_MAP));
        }
        for l in &self.layers {
            for d in &l.dirs {
                if let Ok(b) = fs::read(d.join(rel)) {
                    return Some((b, l.label.as_str()));
                }
            }
            if let Some(b) = l.vpks.iter().find_map(|v| v.read(rel)) {
                return Some((b, l.label.as_str()));
            }
        }
        None
    }

    pub fn read(&self, rel: &str) -> Option<Vec<u8>> {
        self.read_from(rel).map(|(b, _)| b)
    }

    pub fn exists(&self, rel: &str) -> bool {
        let rel = rel.replace('\\', "/");
        self.pak.contains_key(&rel.to_ascii_lowercase()) || self.layers.iter().any(|l| l.dirs.iter().any(|d| d.join(&rel).exists()) || l.vpks.iter().any(|v| v.contains(&rel)))
    }
}

/// Texture-valued keys of a VMT. Values that name another material (`include`) are followed too.
fn vmt_refs(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut tex, mut inc) = (vec![], vec![]);
    let toks: Vec<String> = quoted_tokens(text);
    let mut i = 0;
    while i + 1 < toks.len() {
        let k = toks[i].to_ascii_lowercase();
        let v = toks[i + 1].trim();
        if k == "include" {
            inc.push(v.replace('\\', "/"));
            i += 2;
            continue;
        }
        if let Some(name) = k.strip_prefix('$') {
            let texture_key = name.ends_with("texture") || name.ends_with("texture2") || name.ends_with("map") || name.ends_with("map2") || name.ends_with("mask") || name == "detail" || name == "iris";
            if texture_key && name != "envmap" && !v.is_empty() && !v.starts_with("env_cubemap") && !v.starts_with('[') && !v.starts_with('{') {
                tex.push(v.replace('\\', "/").trim_end_matches(".vtf").to_string());
            }
        }
        i += 1;
    }
    (tex, inc)
}

/// Quote bare `[x y z]` values so the KeyValues parser keeps them as one token. Comments are dropped.
fn quote_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for line in text.lines() {
        let mut inq = false;
        let cs: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < cs.len() {
            let c = cs[i];
            if c == '"' {
                inq = !inq;
            } else if !inq && c == '/' && cs.get(i + 1) == Some(&'/') {
                break;
            } else if !inq && c == '[' {
                if let Some(j) = cs[i..].iter().position(|&x| x == ']') {
                    out.push('"');
                    out.extend(&cs[i..=i + j]);
                    out.push('"');
                    i += j + 1;
                    continue;
                }
            }
            out.push(c);
            i += 1;
        }
        out.push('\n');
    }
    out
}

/// Resolve a `patch` material (vbsp writes one per cubemap-patched face, and mappers use them for colour
/// variants such as `concrete_floor_02_blue`): the importer cannot follow `include`, so it produces no
/// `.vmat` and the faces show up as Invalid Material. Returns the plain material with the patch's
/// `insert`/`replace` values applied, or `None` if `text` is not a patch or its base cannot be found.
pub fn flatten_vmt(text: &str, read: &dyn Fn(&str) -> Option<String>, depth: u32) -> Option<String> {
    if depth > 8 {
        return None;
    }
    let root = crate::kv::parse(&quote_brackets(text)).ok()?.into_iter().next()?;
    if !root.name.eq_ignore_ascii_case("patch") {
        return None;
    }
    let inc = root.get("include")?.replace('\\', "/");
    let inc = inc.trim_start_matches('/').to_ascii_lowercase();
    let inc = if inc.starts_with("materials/") { inc } else { format!("materials/{inc}") };
    let base_text = read(&inc)?;
    let base_text = flatten_vmt(&base_text, read, depth + 1).unwrap_or(base_text);
    let mut base = crate::kv::parse(&quote_brackets(&base_text)).ok()?.into_iter().next()?;
    if base.name.eq_ignore_ascii_case("patch") {
        return None;
    }
    for blk in ["replace", "insert"] {
        let Some(b) = root.kids(blk).next() else { continue };
        for (k, v) in &b.props {
            if blk == "replace" && base.get(k).is_none() {
                continue;
            }
            base.set(k, v.clone());
        }
        for c in &b.children {
            if let Some(slot) = base.children.iter_mut().find(|x| x.name.eq_ignore_ascii_case(&c.name)) {
                *slot = c.clone();
            } else {
                base.children.push(c.clone());
            }
        }
    }
    Some(crate::kv::write(&[base]))
}

/// Quoted or bare words of a VMT, comments removed. Enough for key/value pairs; braces are dropped.
fn quoted_tokens(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("");
        let mut chars = line.chars().peekable();
        while let Some(&c) = chars.peek() {
            if c == '"' {
                chars.next();
                let mut s = String::new();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    s.push(c);
                }
                out.push(s);
            } else if c.is_whitespace() || c == '{' || c == '}' {
                chars.next();
            } else {
                let mut s = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || c == '"' || c == '{' || c == '}' {
                        break;
                    }
                    s.push(c);
                    chars.next();
                }
                out.push(s);
            }
        }
    }
    out
}

/// Materials a `.mdl` uses: every `<cdmaterials dir>/<texture name>` pair that exists as a VMT.
fn mdl_materials(mdl: &[u8], exists: &dyn Fn(&str) -> bool) -> Vec<String> {
    let i32_at = |o: usize| mdl.get(o..o + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()));
    let cstr_at = |o: usize| -> Option<String> {
        let s = mdl.get(o..)?;
        let n = s.iter().position(|&c| c == 0)?;
        Some(String::from_utf8_lossy(&s[..n]).to_string())
    };
    if mdl.get(0..4) != Some(b"IDST") {
        return vec![];
    }
    let (Some(ntex), Some(texidx), Some(ncd), Some(cdidx)) = (i32_at(204), i32_at(208), i32_at(212), i32_at(216)) else {
        return vec![];
    };
    let mut dirs = vec![];
    for k in 0..ncd.max(0) as usize {
        if let Some(off) = i32_at(cdidx as usize + k * 4) {
            if let Some(s) = cstr_at(off as usize) {
                dirs.push(s.replace('\\', "/").trim_matches('/').to_string());
            }
        }
    }
    let mut out = vec![];
    for k in 0..ntex.max(0) as usize {
        let base = texidx as usize + k * 64;
        let Some(rel) = i32_at(base) else { continue };
        let Some(name) = cstr_at((base as i64 + rel as i64).max(0) as usize) else { continue };
        let name = name.replace('\\', "/");
        for d in &dirs {
            let m = if d.is_empty() { name.clone() } else { format!("{d}/{name}") };
            if exists(&format!("materials/{m}.vmt")) {
                out.push(m);
                break;
            }
        }
    }
    out
}

/// Materials whose VMT says light and sight pass through them (translucent, alpha-tested, additive, glass
/// surface). Used so glass and fences do not count as walls when working out what players can see.
pub fn see_through_materials(files: &Files, mats: &HashSet<String>) -> Vec<String> {
    let mut out = vec![];
    for m in mats {
        if m.starts_with("tools/") {
            continue;
        }
        let Some(b) = files.read(&format!("materials/{m}.vmt")) else { continue };
        let mut text = String::from_utf8_lossy(&b).to_string();
        let rd = |rel: &str| files.read(rel).map(|b| String::from_utf8_lossy(&b).to_string());
        if let Some(flat) = flatten_vmt(&text, &rd, 0) {
            text = flat;
        }
        let t = quoted_tokens(&text);
        let hit = t.windows(2).any(|w| {
            let (k, v) = (w[0].to_ascii_lowercase(), w[1].trim().to_ascii_lowercase());
            ((k == "$translucent" || k == "$alphatest" || k == "$additive") && v == "1") || (k == "$surfaceprop" && v.contains("glass"))
        });
        if hit {
            out.push(m.clone());
        }
    }
    out.sort();
    out
}

pub struct Wanted {
    pub materials: HashSet<String>,
    pub models: HashSet<String>,
}

/// Materials on brush sides and displacements, and models on entities.
pub fn wanted(vmf: &Vmf) -> Wanted {
    let mut w = Wanted { materials: HashSet::new(), models: HashSet::new() };
    fn walk(n: &Node, w: &mut Wanted) {
        if n.name.eq_ignore_ascii_case("side") {
            if let Some(m) = n.get("material") {
                if !m.is_empty() {
                    w.materials.insert(m.replace('\\', "/").to_ascii_lowercase());
                }
            }
        }
        if let Some(m) = n.get("model") {
            if m.to_ascii_lowercase().ends_with(".mdl") {
                w.models.insert(m.replace('\\', "/").to_ascii_lowercase());
            }
        }
        for c in &n.children {
            walk(c, w);
        }
    }
    for r in &vmf.roots {
        walk(r, &mut w);
    }
    w
}

#[derive(Default, Debug)]
pub struct Summary {
    pub written: usize,
    /// Every material (`materials/<name>.vmt`) that was found, for converting to `.vmat` afterwards.
    pub vmts: Vec<String>,
    pub missing_materials: Vec<String>,
    pub missing_models: Vec<String>,
    /// Every model (`models/<n>.mdl`) that was found and written, for converting to `.vmdl` afterwards.
    pub models: Vec<String>,
    /// How many of the written files came from each source (the map itself, "Portal 2", ...).
    pub sources: std::collections::BTreeMap<String, usize>,
}

const SKY_FACES: [&str; 6] = ["ft", "bk", "lf", "rt", "up", "dn"];

/// Write everything `want` (plus the sky) needs into `out` (the importer's Source 1 content folder).
/// Files already present under `out` are left alone.
pub fn extract(files: &Files, want: &Wanted, skyname: Option<&str>, out: &Path) -> Summary {
    let mut sum = Summary::default();
    let mut done: HashSet<String> = HashSet::new();
    let mut put = |rel: &str, sum: &mut Summary| -> bool {
        let key = rel.to_ascii_lowercase();
        if !done.insert(key.clone()) {
            return true;
        }
        let dest = out.join(&key);
        if dest.exists() {
            return true;
        }
        match files.read_from(&key) {
            Some((b, from)) => {
                if let Some(p) = dest.parent() {
                    let _ = fs::create_dir_all(p);
                }
                if fs::write(&dest, b).is_ok() {
                    sum.written += 1;
                    *sum.sources.entry(from.to_string()).or_insert(0) += 1;
                    true
                } else {
                    false
                }
            }
            None => false,
        }
    };

    let mut queue: VecDeque<String> = want.materials.iter().cloned().collect();
    if let Some(s) = skyname {
        for f in SKY_FACES {
            queue.push_back(format!("skybox/{}{}", s.to_ascii_lowercase(), f));
        }
    }
    for m in &want.models {
        let stem = m.trim_end_matches(".mdl").to_string();
        if put(m, &mut sum) {
            sum.models.push(m.clone());
            for ext in ["vvd", "dx90.vtx", "dx80.vtx", "sw.vtx", "phy"] {
                put(&format!("{stem}.{ext}"), &mut sum);
            }
            if let Some(b) = files.read(m) {
                for mat in mdl_materials(&b, &|p| files.exists(p)) {
                    queue.push_back(mat.to_ascii_lowercase());
                }
            }
        } else {
            sum.missing_models.push(m.clone());
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(m) = queue.pop_front() {
        if !seen.insert(m.clone()) {
            continue;
        }
        let vmt = format!("materials/{m}.vmt");
        if m.starts_with("tools/") {
            continue;
        }
        if put(&vmt, &mut sum) {
            if !m.starts_with("skybox/") {
                sum.vmts.push(vmt.clone());
            }
            if let Some(b) = files.read(&vmt) {
                let mut text = String::from_utf8_lossy(&b).to_string();
                let rd = |rel: &str| files.read(rel).map(|b| String::from_utf8_lossy(&b).to_string());
                if let Some(flat) = flatten_vmt(&text, &rd, 0) {
                    // overwrite the copy just written: the importer gets a plain material
                    let _ = fs::write(out.join(&vmt), &flat);
                    text = flat;
                }
                let (tex, inc) = vmt_refs(&text);
                for t in tex {
                    put(&format!("materials/{}.vtf", t.to_ascii_lowercase()), &mut sum);
                }
                for i in inc {
                    let i = i.to_ascii_lowercase();
                    let i = i.strip_prefix("materials/").unwrap_or(&i).trim_end_matches(".vmt").to_string();
                    queue.push_back(i);
                }
            }
        } else if put(&format!("materials/{m}.vtf"), &mut sum) {
            // a bare texture without a material (sky faces are looked up this way)
        } else if !m.starts_with("skybox/") {
            sum.missing_materials.push(m.clone());
        }
        // sky faces and any material whose texture shares its name
        put(&format!("materials/{m}.vtf"), &mut sum);
    }
    sum.vmts.sort();
    sum.missing_materials.sort();
    sum.missing_models.sort();
    sum
}

/// Copy the VMT and textures of the map's `tools/` materials into the importer's game folder. The importer
/// reads them to get texture sizes, but they are never converted (CS2 has its own), so they are left out of
/// [`extract`]. Returns how many materials were found.
pub fn extract_tool_materials(files: &Files, mats: &HashSet<String>, game: &Path) -> usize {
    let put = |rel: &str| -> Option<Vec<u8>> {
        let rel = rel.to_ascii_lowercase();
        let bytes = files.read(&rel)?;
        let dest = game.join(&rel);
        fs::create_dir_all(dest.parent()?).ok()?;
        fs::write(dest, &bytes).ok()?;
        Some(bytes)
    };
    let mut found = 0;
    for m in mats.iter().filter(|m| m.starts_with("tools/")) {
        let Some(vmt) = put(&format!("materials/{m}.vmt")) else { continue };
        found += 1;
        for t in vmt_refs(&String::from_utf8_lossy(&vmt)).0 {
            put(&format!("materials/{t}.vtf"));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vmt_texture_keys_and_includes() {
        let (tex, inc) = vmt_refs("\"LightmappedGeneric\"\n{\n\t\"$basetexture\" \"de_dust/Wall01\"\n\t$bumpmap de_dust/wall01_normal // c\n\t\"$envmap\" \"env_cubemap\"\n\t\"$surfaceprop\" \"rock\"\n}\n");
        assert_eq!(tex, vec!["de_dust/Wall01", "de_dust/wall01_normal"]);
        assert!(inc.is_empty());
        let (_, inc) = vmt_refs("\"patch\" { \"include\" \"materials/a/b.vmt\" }");
        assert_eq!(inc, vec!["materials/a/b.vmt"]);
    }

    #[test]
    fn collects_materials_and_models_from_a_vmf() {
        let v = Vmf::parse("world { solid { side { \"material\" \"DE_DUST/Wall01\" } side { \"material\" \"TOOLS/TOOLSNODRAW\" } } }\nentity { \"classname\" \"prop_static\" \"model\" \"models/props/Crate.mdl\" }\n").unwrap();
        let w = wanted(&v);
        assert!(w.materials.contains("de_dust/wall01") && w.materials.contains("tools/toolsnodraw"));
        assert!(w.models.contains("models/props/crate.mdl"));
    }

    #[test]
    fn extracts_materials_and_their_textures_from_a_pack_and_a_loose_folder() {
        let tmp = std::env::temp_dir().join(format!("cs2imp_assets_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let game = tmp.join("game");
        let out = tmp.join("out");
        fs::create_dir_all(game.join("materials/a")).unwrap();
        fs::write(game.join("materials/a/wall.vmt"), "\"LightmappedGeneric\" { \"$basetexture\" \"a/wall_d\" \"$bumpmap\" \"a/wall_n\" }").unwrap();
        fs::write(game.join("materials/a/wall_d.vtf"), b"VTF-d").unwrap();
        let mut pak = HashMap::new();
        pak.insert("materials/a/wall_n.vtf".to_string(), b"VTF-n".to_vec());
        let (files, _) = Files::open(Some(&game), pak);
        let w = Wanted { materials: ["a/wall".to_string(), "a/ghost".to_string()].into_iter().collect(), models: HashSet::new() };
        let s = extract(&files, &w, None, &out);
        assert_eq!(s.missing_materials, vec!["a/ghost"]);
        for f in ["materials/a/wall.vmt", "materials/a/wall_d.vtf", "materials/a/wall_n.vtf"] {
            assert!(out.join(f).exists(), "{f} not written");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn reads_material_names_from_a_minimal_mdl() {
        let mut m = vec![0u8; 300];
        m[0..4].copy_from_slice(b"IDST");
        let put = |m: &mut Vec<u8>, o: usize, v: i32| m[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut m, 204, 1); // numtextures
        put(&mut m, 208, 224); // textureindex
        put(&mut m, 212, 1); // numcdtextures
        put(&mut m, 216, 240); // cdtextureindex
        put(&mut m, 224, 40); // texture name at 224+40 = 264
        put(&mut m, 240, 270); // cd dir at 270
        m[264..269].copy_from_slice(b"crate");
        m[270..281].copy_from_slice(b"models/box/");
        let got = mdl_materials(&m, &|p| p == "materials/models/box/crate.vmt");
        assert_eq!(got, vec!["models/box/crate"]);
    }

    #[test]
    fn patch_material_is_flattened_onto_its_base() {
        let base = "\"LightmappedGeneric\"\n{\n\t\"$basetexture\" \"concrete/concrete_floor_02\"\n\t$color [1 1 1]\n\t\"$surfaceprop\" \"concrete\"\n}\n";
        let patch = "patch\n{\n\tinclude \"materials/concrete/concrete_floor_02.vmt\"\n\tinsert\n\t{\n\t\t$color \"[0.4 0.5 1]\"\n\t\t$envmap env_cubemap\n\t}\n\treplace\n\t{\n\t\t$surfaceprop \"metal\"\n\t\t$nothere \"x\"\n\t}\n}\n";
        let rd = |p: &str| (p == "materials/concrete/concrete_floor_02.vmt").then(|| base.to_string());
        let flat = flatten_vmt(patch, &rd, 0).expect("flattened");
        let n = crate::kv::parse(&flat).unwrap().remove(0);
        assert_eq!(n.name, "LightmappedGeneric");
        assert_eq!(n.get("$basetexture"), Some("concrete/concrete_floor_02"));
        assert_eq!(n.get("$color"), Some("[0.4 0.5 1]"));
        assert_eq!(n.get("$surfaceprop"), Some("metal"));
        assert!(n.get("$nothere").is_none(), "replace only changes keys that exist");
        // plain material and missing base are left alone
        assert!(flatten_vmt(base, &rd, 0).is_none());
        assert!(flatten_vmt(patch, &|_: &str| None, 0).is_none());
    }

    #[test]
    fn tool_materials_reach_the_importer_game_folder() {
        let game = std::env::temp_dir().join(format!("cs2imp_tools_{}", std::process::id()));
        let pak = HashMap::from([
            ("materials/tools/toolsnodraw.vmt".to_string(), b"\"LightmappedGeneric\" { \"$basetexture\" \"TOOLS/TOOLSNODRAW\" }".to_vec()),
            ("materials/tools/toolsnodraw.vtf".to_string(), b"VTF".to_vec()),
        ]);
        let (files, _) = Files::open(None, pak);
        let mats = HashSet::from(["tools/toolsnodraw".to_string(), "tools/missing".to_string()]);
        assert_eq!(extract_tool_materials(&files, &mats, &game), 1);
        assert!(game.join("materials/tools/toolsnodraw.vmt").is_file());
        assert!(game.join("materials/tools/toolsnodraw.vtf").is_file());
        let _ = fs::remove_dir_all(&game);
    }
}
