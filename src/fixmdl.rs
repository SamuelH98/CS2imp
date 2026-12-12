//! Post-conversion fix-ups for the `.vmdl` files `cs_mdl_import` writes, before they are compiled.
//!
//! Two things make `resourcecompiler` reject otherwise fine converted models:
//!  * a `BodyGroupChoice` with an empty `name` ("Invalid empty body group choice name in bodygroup 'rail'");
//!  * a mesh that points at a material that exists nowhere, such as `materials/editor/gray.vmat`, which the addon's
//!    gameinfo treats as fatal (`content_consider_missing_materials_fatal`).
//!
//! Empty choice names become `choice_<n>` (n counts the choices of one body group); missing materials get the same gray
//! stand-in `fixmat` writes. NOT verified against a real CS2 install: it follows the ModelDoc text layout
//! (`_class = "BodyGroupChoice"` objects with a `name` key).

use crate::fixmat::{Cs2Files, STAND_IN};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Outcome {
    pub names_filled: usize,
    pub files_changed: usize,
    pub stand_ins: Vec<String>,
}

const GROUP: &str = "_class = \"BodyGroup\"";
const CHOICE: &str = "_class = \"BodyGroupChoice\"";

/// Give every nameless `BodyGroupChoice` a name. Returns the new text and how many were named.
pub fn fill_choice_names(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len() + 64);
    let mut n_filled = 0;
    let mut group_n = 0usize;
    let mut rest = text;
    loop {
        let g = rest.find(GROUP);
        let c = rest.find(CHOICE);
        match (g, c) {
            (None, None) => break,
            (Some(gi), ci) if ci.map_or(true, |ci| gi < ci) => {
                out.push_str(&rest[..gi + GROUP.len()]);
                rest = &rest[gi + GROUP.len()..];
                group_n = 0;
            }
            (_, Some(ci)) => {
                out.push_str(&rest[..ci + CHOICE.len()]);
                rest = &rest[ci + CHOICE.len()..];
                let idx = group_n;
                group_n += 1;
                // the object's body: up to the brace that closes it
                let (mut depth, mut end) = (0i32, rest.len());
                let mut in_str = false;
                let mut name_at: Option<(usize, usize)> = None; // byte range of the value inside `name = "..."`
                let b = rest.as_bytes();
                let mut i = 0;
                while i < b.len() {
                    match b[i] {
                        b'"' => in_str = !in_str,
                        b'{' | b'[' if !in_str => depth += 1,
                        b'}' | b']' if !in_str => {
                            depth -= 1;
                            if depth < 0 {
                                end = i;
                                break;
                            }
                        }
                        b'n' if !in_str && depth == 0 && rest[i..].starts_with("name") && (i == 0 || !b[i - 1].is_ascii_alphanumeric() && b[i - 1] != b'_') => {
                            let after = rest[i + 4..].trim_start();
                            if let Some(v) = after.strip_prefix('=') {
                                let v0 = rest.len() - v.len();
                                let vt = v.trim_start();
                                let q = rest.len() - vt.len();
                                if vt.starts_with('"') {
                                    let close = vt[1..].find('"').map(|k| q + 1 + k).unwrap_or(q + 1);
                                    name_at = Some((q + 1, close));
                                    let _ = v0;
                                }
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                let body = &rest[..end];
                let new_name = format!("choice_{idx}");
                match name_at.filter(|(a, _)| *a <= end) {
                    Some((a, z)) if rest[a..z].trim().is_empty() => {
                        out.push_str(&body[..a]);
                        out.push_str(&new_name);
                        out.push_str(&body[z.min(body.len())..]);
                        n_filled += 1;
                    }
                    Some(_) => out.push_str(body),
                    None => {
                        out.push_str(&format!(" name = \"{new_name}\""));
                        out.push_str(body);
                        n_filled += 1;
                    }
                }
                rest = &rest[end..];
            }
            _ => unreachable!(),
        }
    }
    out.push_str(rest);
    (out, n_filled)
}

/// Every `materials/....vmat` path quoted in a model file.
pub fn materials_in(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for part in text.split('"') {
        let n = part.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
        if n.starts_with("materials/") && n.ends_with(".vmat") {
            out.insert(n);
        }
    }
    out
}

pub fn fix_all(vmdls: &[PathBuf], addon_content: &Path, cs2: &Path) -> Outcome {
    let mut out = Outcome::default();
    let files = Cs2Files::open(cs2, "");
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    for p in vmdls {
        let Ok(text) = fs::read_to_string(p) else { continue };
        let (fixed, n) = fill_choice_names(&text);
        if n > 0 && fs::write(p, fixed).is_ok() {
            out.names_filled += n;
            out.files_changed += 1;
        }
        wanted.extend(materials_in(&text));
    }
    // "missing" is only meaningful when CS2's own packs could be read
    if files.usable() {
        for m in wanted {
            if m.starts_with("materials/tools/") || files.has_material(addon_content, &m) {
                continue;
            }
            let dest = addon_content.join(&m);
            if let Some(par) = dest.parent() {
                let _ = fs::create_dir_all(par);
            }
            if fs::write(&dest, STAND_IN).is_ok() {
                out.stand_ins.push(m);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_missing_choice_names_are_filled_per_group() {
        let src = r#"{ children = [
 { _class = "BodyGroup" name = "rail" children = [
   { _class = "BodyGroupChoice" name = "" meshes = [ "a" ] },
   { _class = "BodyGroupChoice" meshes = [ ] },
   { _class = "BodyGroupChoice" name = "keep" meshes = [ "b" ] } ] },
 { _class = "BodyGroup" name = "Body" children = [
   { _class = "BodyGroupChoice" name = "" meshes = [ ] } ] } ] }"#;
        let (t, n) = fill_choice_names(src);
        assert_eq!(n, 3);
        assert!(t.contains(r#"name = "choice_0" meshes = [ "a" ]"#), "{t}");
        assert!(t.contains(r#"name = "choice_1" meshes = [ ]"#) || t.contains(r#"_class = "BodyGroupChoice" name = "choice_1""#), "{t}");
        assert!(t.contains(r#"name = "keep""#));
        assert!(t.contains(r#"name = "Body""#) && t.matches("choice_0").count() == 2);
        assert_eq!(fill_choice_names(&t).1, 0, "idempotent");
    }

    #[test]
    fn finds_materials() {
        let m = materials_in(r#"x "materials/editor/Gray.vmat" "models/a.vmdl" "materials\b.vmat""#);
        assert_eq!(m.into_iter().collect::<Vec<_>>(), vec!["materials/b.vmat", "materials/editor/gray.vmat"]);
    }
}
