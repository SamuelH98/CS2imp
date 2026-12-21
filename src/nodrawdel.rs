//! Delete the faces that render nothing (`tools/toolsnodraw`) from the importer's `.vmap` files.
//!
//! A VMF brush cannot lose a side, so this works on the finished `.vmap`: every `CMapMesh` is a half-edge mesh
//! (`CDmePolygonMesh`), and a face is removed by rebuilding the mesh's tables from the faces that stay:
//!
//! * a half-edge is kept when the face on either of its two sides is kept; the side whose face was deleted becomes
//!   a boundary half-edge (`edgeFaceIndices` = -1) and gets a new `edgeNextIndices` that walks the hole's outline;
//! * vertices, vertex data, corner data, edge data and face data that nothing kept refers to are dropped and every
//!   index is renumbered, so no orphaned rows are left behind;
//! * every rebuilt mesh is validated (opposite pairs, next-loops, face and boundary loops, index ranges) and the
//!   surviving faces must have exactly the same corner positions and materials as before, or nothing is written.
//!
//! Meshes made only of nodraw faces are left alone: they are blockers, and deleting every face would delete their
//! collision. Note that an open mesh no longer has a closed volume, so a brush whose hidden sides were its only
//! backing may stop colliding from behind; this option is for cleaning up, check the result in Hammer.

use crate::dmx::*;
use crate::prefabs::{bump_element_refs, check, prefab_dir, write_vmap_safely};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Stats {
    pub faces_before: usize,
    pub faces_deleted: usize,
    pub meshes_edited: usize,
    pub meshes_all_nodraw_kept: usize,
}

impl Stats {
    pub fn line(&self) -> String {
        format!(
            "{} of {} faces deleted in {} meshes ({} all-nodraw blocker meshes left as they are)",
            self.faces_deleted, self.faces_before, self.meshes_edited, self.meshes_all_nodraw_kept
        )
    }
}

fn many<'a>(d: &'a Doc, el: usize, name: &str) -> Option<&'a Vec<Scalar>> {
    match &d.attr(el, name)?.value {
        Value::Many(v) => Some(v),
        _ => None,
    }
}

fn int_of(s: &Scalar) -> Option<i32> {
    match s {
        Scalar::Raw(b) if b.len() == 4 => Some(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        _ => None,
    }
}

fn ints(d: &Doc, el: usize, name: &str) -> Option<Vec<i32>> {
    many(d, el, name)?.iter().map(int_of).collect()
}

fn set_ints(d: &mut Doc, el: usize, name: &str, v: &[i32]) -> Result<(), String> {
    match d.attr_mut(el, name) {
        Some(Attr { value: Value::Many(m), .. }) => {
            *m = v.iter().map(|x| Scalar::Raw(x.to_le_bytes().to_vec())).collect();
            Ok(())
        }
        _ => Err(format!("{name} missing")),
    }
}

fn scalar_bytes<'a>(d: &'a Doc, s: &'a Scalar) -> &'a [u8] {
    match s {
        Scalar::StrInline(b) => b,
        Scalar::StrIdx(i) => d.string(*i),
        _ => b"",
    }
}

fn streams(d: &Doc, arr: usize) -> Vec<(usize, String)> {
    d.attr_els(arr, "streams").into_iter().map(|s| (s, d.attr_str(s, "standardAttributeName").unwrap_or_default())).collect()
}

const DATA_ARRAYS: [&str; 4] = ["vertexData", "faceVertexData", "edgeData", "faceData"];

/// All index tables of one mesh, read once.
struct Tables {
    ve: Vec<i32>,
    vdi: Vec<i32>,
    ev: Vec<i32>,
    eo: Vec<i32>,
    en: Vec<i32>,
    ef: Vec<i32>,
    edi: Vec<i32>,
    evdi: Vec<i32>,
    fe: Vec<i32>,
    fdi: Vec<i32>,
    data_sizes: [usize; 4],
}

fn read_tables(d: &Doc, pm: usize) -> Result<Tables, String> {
    let g = |n: &str| ints(d, pm, n).ok_or_else(|| format!("{n} missing"));
    let mut data_sizes = [0usize; 4];
    for (k, an) in DATA_ARRAYS.iter().enumerate() {
        let arr = d.attr_el(pm, an).ok_or("data array missing")?;
        data_sizes[k] = d.attr_i32(arr, "size").ok_or("data array size missing")?.max(0) as usize;
    }
    Ok(Tables {
        ve: g("vertexEdgeIndices")?,
        vdi: g("vertexDataIndices")?,
        ev: g("edgeVertexIndices")?,
        eo: g("edgeOppositeIndices")?,
        en: g("edgeNextIndices")?,
        ef: g("edgeFaceIndices")?,
        edi: g("edgeDataIndices")?,
        evdi: g("edgeVertexDataIndices")?,
        fe: g("faceEdgeIndices")?,
        fdi: g("faceDataIndices")?,
        data_sizes,
    })
}

/// Structural validation of a mesh: everything the rebuild promises.
fn validate(t: &Tables) -> Result<(), String> {
    let (nv, ne, nf) = (t.ve.len(), t.ev.len(), t.fe.len());
    let inr = |x: i32, n: usize| x >= 0 && (x as usize) < n;
    if t.vdi.len() != nv || [t.eo.len(), t.en.len(), t.ef.len(), t.edi.len(), t.evdi.len()].iter().any(|&l| l != ne) || t.fdi.len() != nf {
        return Err("table lengths disagree".into());
    }
    for e in 0..ne {
        if !inr(t.ev[e], nv) || !inr(t.eo[e], ne) || !inr(t.en[e], ne) {
            return Err(format!("half-edge {e} points out of range"));
        }
        if t.eo[e] as usize == e || t.eo[t.eo[e] as usize] != e as i32 {
            return Err(format!("half-edge {e}: opposite is not symmetric"));
        }
        if t.ef[e] != -1 && !inr(t.ef[e], nf) {
            return Err(format!("half-edge {e}: face out of range"));
        }
        if !inr(t.edi[e], t.data_sizes[2]) || !inr(t.evdi[e], t.data_sizes[1]) {
            return Err(format!("half-edge {e}: data row out of range"));
        }
        // the next half-edge starts where this one ends: origin(next) == dest(this) == origin of the opposite's dest
        let origin_next = t.ev[t.eo[t.en[e] as usize] as usize];
        if origin_next != t.ev[e] {
            return Err(format!("half-edge {e}: next does not start at its end"));
        }
    }
    for v in 0..nv {
        let e = t.ve[v];
        if !inr(e, ne) || t.ev[t.eo[e as usize] as usize] != v as i32 {
            return Err(format!("vertex {v}: its edge does not start there"));
        }
        if !inr(t.vdi[v], t.data_sizes[0]) {
            return Err(format!("vertex {v}: data row out of range"));
        }
    }
    let mut seen = vec![false; ne];
    for f in 0..nf {
        if !inr(t.fe[f], ne) || !inr(t.fdi[f], t.data_sizes[3]) {
            return Err(format!("face {f}: out of range"));
        }
        let start = t.fe[f] as usize;
        let mut e = start;
        for step in 0..4097 {
            if t.ef[e] != f as i32 || seen[e] {
                return Err(format!("face {f}: loop leaves the face"));
            }
            seen[e] = true;
            e = t.en[e] as usize;
            if e == start {
                break;
            }
            if step == 4096 {
                return Err(format!("face {f}: loop does not close"));
            }
        }
    }
    for s in 0..ne {
        if t.ef[s] != -1 || seen[s] {
            continue;
        }
        let mut e = s;
        for step in 0..=ne {
            if t.ef[e] != -1 || seen[e] {
                return Err("boundary loop leaves the boundary".into());
            }
            seen[e] = true;
            e = t.en[e] as usize;
            if e == s {
                break;
            }
            if step == ne {
                return Err("boundary loop does not close".into());
            }
        }
    }
    if seen.iter().any(|x| !x) {
        return Err("a half-edge belongs to no loop".into());
    }
    Ok(())
}

/// Old row numbers used (sorted, unique) and the old -> new map (-1 = dropped).
fn remap_rows(used: impl Iterator<Item = i32>, size: usize) -> (Vec<usize>, Vec<i32>) {
    let mut mark = vec![false; size];
    for r in used {
        if r >= 0 && (r as usize) < size {
            mark[r as usize] = true;
        }
    }
    let mut map = vec![-1i32; size];
    let mut keep = vec![];
    for (i, m) in mark.iter().enumerate() {
        if *m {
            map[i] = keep.len() as i32;
            keep.push(i);
        }
    }
    (keep, map)
}

struct Rebuilt {
    t: Tables,
    keep_he: Vec<usize>,
    keep_rows: [Vec<usize>; 4],
}

fn rebuild(t: &Tables, del: &[bool]) -> Result<Rebuilt, String> {
    let (nv, ne, nf) = (t.ve.len(), t.ev.len(), t.fe.len());
    let kept_face = |e: usize| t.ef[e] >= 0 && !del[t.ef[e] as usize];
    let keep: Vec<bool> = (0..ne).map(|e| kept_face(e) || kept_face(t.eo[e] as usize)).collect();
    let mut prev = vec![0usize; ne];
    for e in 0..ne {
        prev[t.en[e] as usize] = e;
    }
    // new numbering of half-edges (pairs stay adjacent because both halves are kept together)
    let mut new_he = vec![-1i32; ne];
    let mut keep_he = vec![];
    for e in 0..ne {
        if keep[e] {
            new_he[e] = keep_he.len() as i32;
            keep_he.push(e);
        }
    }
    // next: inner half-edges keep their loop; a boundary half-edge goes round the hole's outline
    let mut next = vec![0i32; ne];
    for &e in &keep_he {
        if kept_face(e) {
            next[e] = t.en[e];
        } else {
            let mut cur = t.eo[e] as usize; // inner half-edge that starts where `e` ends
            let mut found = None;
            for _ in 0..4096 {
                let c = t.eo[prev[cur]] as usize; // starts at the same vertex, one step round it
                if !keep[c] {
                    return Err("boundary walk met a dropped half-edge".into());
                }
                if !kept_face(c) {
                    found = Some(c);
                    break;
                }
                cur = c;
            }
            next[e] = found.ok_or("boundary walk did not find the next boundary half-edge")? as i32;
        }
    }
    // vertices
    let mut keep_v_mark = vec![false; nv];
    for &e in &keep_he {
        keep_v_mark[t.ev[e] as usize] = true;
    }
    let mut new_v = vec![-1i32; nv];
    let mut keep_v = vec![];
    for v in 0..nv {
        if keep_v_mark[v] {
            new_v[v] = keep_v.len() as i32;
            keep_v.push(v);
        }
    }
    let mut out_he = vec![-1i32; nv]; // some kept half-edge starting at each vertex
    for &e in &keep_he {
        let o = t.ev[t.eo[e] as usize] as usize;
        if out_he[o] < 0 {
            out_he[o] = e as i32;
        }
    }
    // faces
    let mut new_f = vec![-1i32; nf];
    let mut keep_f = vec![];
    for f in 0..nf {
        if !del[f] {
            new_f[f] = keep_f.len() as i32;
            keep_f.push(f);
        }
    }
    // data rows
    let (rows_v, map_v) = remap_rows(keep_v.iter().map(|&v| t.vdi[v]), t.data_sizes[0]);
    let (rows_fv, map_fv) = remap_rows(keep_he.iter().map(|&e| t.evdi[e]), t.data_sizes[1]);
    let (rows_e, map_e) = remap_rows(keep_he.iter().map(|&e| t.edi[e]), t.data_sizes[2]);
    let (rows_f, map_f) = remap_rows(keep_f.iter().map(|&f| t.fdi[f]), t.data_sizes[3]);

    let nt = Tables {
        ve: keep_v
            .iter()
            .map(|&v| {
                let old = t.ve[v];
                let e = if old >= 0 && keep[old as usize] && t.ev[t.eo[old as usize] as usize] == v as i32 { old } else { out_he[v] };
                new_he[e as usize]
            })
            .collect(),
        vdi: keep_v.iter().map(|&v| map_v[t.vdi[v] as usize]).collect(),
        ev: keep_he.iter().map(|&e| new_v[t.ev[e] as usize]).collect(),
        eo: keep_he.iter().map(|&e| new_he[t.eo[e] as usize]).collect(),
        en: keep_he.iter().map(|&e| new_he[next[e] as usize]).collect(),
        ef: keep_he.iter().map(|&e| if kept_face(e) { new_f[t.ef[e] as usize] } else { -1 }).collect(),
        edi: keep_he.iter().map(|&e| map_e[t.edi[e] as usize]).collect(),
        evdi: keep_he.iter().map(|&e| map_fv[t.evdi[e] as usize]).collect(),
        fe: keep_f.iter().map(|&f| new_he[t.fe[f] as usize]).collect(),
        fdi: keep_f.iter().map(|&f| map_f[t.fdi[f] as usize]).collect(),
        data_sizes: [rows_v.len(), rows_fv.len(), rows_e.len(), rows_f.len()],
    };
    Ok(Rebuilt { t: nt, keep_he, keep_rows: [rows_v, rows_fv, rows_e, rows_f] })
}

fn is_nodraw(name: &[u8]) -> bool {
    String::from_utf8_lossy(name).to_ascii_lowercase().contains("toolsnodraw")
}

/// Which faces of a mesh use a nodraw material.
fn nodraw_faces(d: &Doc, pm: usize, t: &Tables) -> Result<Vec<bool>, String> {
    let mats: Vec<bool> = many(d, pm, "materials").ok_or("no materials")?.iter().map(|s| is_nodraw(scalar_bytes(d, s))).collect();
    let fd = d.attr_el(pm, "faceData").ok_or("no faceData")?;
    let mi = streams(d, fd).into_iter().find(|s| s.1 == "materialindex").ok_or("no materialindex")?.0;
    let mi = ints(d, mi, "data").ok_or("bad materialindex")?;
    t.fdi
        .iter()
        .map(|&r| {
            let m = *mi.get(r as usize).ok_or("face data row out of range")?;
            Ok(*mats.get(m as usize).ok_or("material index out of range")?)
        })
        .collect()
}

/// Write rebuilt tables and filtered data streams back into the document.
fn apply(d: &mut Doc, pm: usize, r: &Rebuilt, old_ne: usize) -> Result<(), String> {
    let t = &r.t;
    for (name, v) in [
        ("vertexEdgeIndices", &t.ve),
        ("vertexDataIndices", &t.vdi),
        ("edgeVertexIndices", &t.ev),
        ("edgeOppositeIndices", &t.eo),
        ("edgeNextIndices", &t.en),
        ("edgeFaceIndices", &t.ef),
        ("edgeDataIndices", &t.edi),
        ("edgeVertexDataIndices", &t.evdi),
        ("faceEdgeIndices", &t.fe),
        ("faceDataIndices", &t.fdi),
    ] {
        set_ints(d, pm, name, v)?;
    }
    for (k, an) in DATA_ARRAYS.iter().enumerate() {
        let arr = d.attr_el(pm, an).ok_or("data array missing")?;
        for (st, _) in streams(d, arr) {
            if let Some(Attr { value: Value::Many(v), .. }) = d.attr_mut(st, "data") {
                let old = std::mem::take(v);
                *v = r.keep_rows[k].iter().map(|&i| old[i].clone()).collect();
            }
        }
        if let Some(a) = d.attr_mut(arr, "size") {
            a.value = raw_i32(t.data_sizes[k] as i32);
        }
    }
    // subdivision levels are one int per half-edge
    let sd = d.attr_el(pm, "subdivisionData").ok_or("no subdivisionData")?;
    match d.attr_mut(sd, "subdivisionLevels") {
        Some(Attr { value: Value::Many(v), .. }) if v.len() == old_ne => {
            let old = std::mem::take(v);
            *v = r.keep_he.iter().map(|&e| old[e].clone()).collect();
        }
        _ => return Err("subdivisionLevels do not match the half-edge count".into()),
    }
    Ok(())
}

fn subtree(d: &Doc, root: usize) -> HashSet<usize> {
    let mut seen = HashSet::new();
    let mut st = vec![root];
    while let Some(e) = st.pop() {
        if seen.insert(e) {
            st.extend(d.refs_of(e));
        }
    }
    seen
}

fn f3(s: &Scalar) -> Option<[f32; 3]> {
    match s {
        Scalar::Raw(b) if b.len() == 12 => Some([
            f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            f32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            f32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        ]),
        _ => None,
    }
}

fn meshes(d: &Doc) -> Vec<usize> {
    (0..d.elements.len()).filter(|&i| d.class_of(i) == b"CMapMesh").collect()
}

type FaceKey = (Vec<[i64; 3]>, String);

/// Corner positions (world, 1/16 unit) and material of every face that is not nodraw, as a sorted list.
pub fn visible_faces(d: &Doc) -> Result<Vec<FaceKey>, String> {
    let mut out = vec![];
    for m in meshes(d) {
        let pm = d.attr_el(m, "meshData").ok_or("mesh without meshData")?;
        let t = read_tables(d, pm)?;
        let origin = match d.attr(m, "origin").map(|a| &a.value) {
            Some(Value::One(s)) => f3(s).unwrap_or([0.0; 3]),
            _ => [0.0; 3],
        };
        let names: Vec<String> = many(d, pm, "materials").ok_or("no materials")?.iter().map(|s| String::from_utf8_lossy(scalar_bytes(d, s)).into_owned()).collect();
        let nd = nodraw_faces(d, pm, &t)?;
        let vd = d.attr_el(pm, "vertexData").ok_or("no vertexData")?;
        let pos_st = streams(d, vd).into_iter().find(|s| s.1 == "position").ok_or("no position stream")?.0;
        let pos: Vec<[f32; 3]> = many(d, pos_st, "data").ok_or("no position data")?.iter().filter_map(f3).collect();
        let fd = d.attr_el(pm, "faceData").ok_or("no faceData")?;
        let mi = ints(d, streams(d, fd).into_iter().find(|s| s.1 == "materialindex").ok_or("no materialindex")?.0, "data").ok_or("bad materialindex")?;
        for f in 0..t.fe.len() {
            if nd[f] {
                continue;
            }
            let start = t.fe[f] as usize;
            let mut e = start;
            let mut loop_pts = vec![];
            loop {
                let v = t.ev[e] as usize;
                let p = pos[t.vdi[v] as usize];
                loop_pts.push([0, 1, 2].map(|k| ((p[k] + origin[k]) * 16.0).round() as i64));
                e = t.en[e] as usize;
                if e == start || loop_pts.len() > 4096 {
                    break;
                }
            }
            // canonical start: the smallest corner first
            let k = (0..loop_pts.len()).min_by_key(|&i| loop_pts[i]).unwrap_or(0);
            loop_pts.rotate_left(k);
            let mat = names[mi[t.fdi[f] as usize] as usize].clone();
            out.push((loop_pts, mat));
        }
    }
    out.sort();
    Ok(out)
}

fn remove_meshes(d: &mut Doc, gone_meshes: &[usize]) -> Result<(), String> {
    if gone_meshes.is_empty() {
        return Ok(());
    }
    let mut all: HashSet<usize> = HashSet::new();
    for &m in gone_meshes {
        all.extend(subtree(d, m));
    }
    let gm: HashSet<i32> = gone_meshes.iter().map(|&m| m as i32).collect();
    for i in 0..d.elements.len() {
        if all.contains(&i) {
            continue;
        }
        if let Some(Attr { value: Value::Many(v), .. }) = d.attr_mut(i, "children") {
            v.retain(|s| !matches!(s, Scalar::Element(x) if gm.contains(x)));
        }
    }
    let mut remap = vec![-1i32; d.elements.len()];
    let mut n = 0;
    for i in 0..d.elements.len() {
        if !all.contains(&i) {
            remap[i] = n;
            n += 1;
        }
    }
    let old = std::mem::take(&mut d.elements);
    for (i, mut el) in old.into_iter().enumerate() {
        if all.contains(&i) {
            continue;
        }
        bump_element_refs(&mut el, &remap)?;
        d.elements.push(el);
    }
    Ok(())
}

/// Delete the nodraw faces of every mesh in `d`. All-or-nothing: on any error `d` is left as it was.
pub fn delete_nodraw(d: &mut Doc) -> Result<Stats, String> {
    let before_visible = visible_faces(d)?;
    let orphans = check(d)?;
    let mut work = d.clone();
    let mut st = Stats::default();
    for m in meshes(&work) {
        let pm = work.attr_el(m, "meshData").ok_or("mesh without meshData")?;
        let t = read_tables(&work, pm)?;
        st.faces_before += t.fe.len();
        let del = nodraw_faces(&work, pm, &t)?;
        let n = del.iter().filter(|x| **x).count();
        if n == 0 {
            continue;
        }
        if n == del.len() {
            st.meshes_all_nodraw_kept += 1;
            continue;
        }
        if validate(&t).is_err() {
            continue; // a mesh that is not well-formed to begin with is not touched
        }
        let r = rebuild(&t, &del)?;
        validate(&r.t).map_err(|e| format!("rebuilt mesh is invalid: {e}"))?;
        apply(&mut work, pm, &r, t.ev.len())?;
        st.faces_deleted += n;
        st.meshes_edited += 1;
    }
    // the faces that were visible must be exactly the same afterwards: same corners, same material
    if visible_faces(&work)? != before_visible {
        return Err("the surviving faces changed; refusing to keep the result".into());
    }
    if check(&work)? != orphans {
        return Err("the rebuild left unreachable elements; refusing to keep the result".into());
    }
    *d = work;
    Ok(st)
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub log: Vec<String>,
    pub files_changed: Vec<PathBuf>,
}

/// The `.vmap` files of one addon map: `maps/<map>.vmap` and everything in `maps/prefabs/<map>/`.
pub fn map_files(addon_content: &Path, map: &str) -> Vec<PathBuf> {
    let mut v = vec![];
    let main = addon_content.join("maps").join(format!("{map}.vmap"));
    if main.is_file() {
        v.push(main);
    }
    if let Ok(rd) = fs::read_dir(prefab_dir(addon_content, map)) {
        let mut x: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().map(|e| e == "vmap").unwrap_or(false)).collect();
        x.sort();
        v.extend(x);
    }
    v
}

/// Run on every `.vmap` of a map. Files that cannot be processed and verified are left untouched and reported.
pub fn delete_nodraw_addon(addon_content: &Path, map: &str, dry_run: bool) -> Result<Outcome, String> {
    let files = map_files(addon_content, map);
    if files.is_empty() {
        return Err(format!("no .vmap files for `{map}` under {}", addon_content.display()));
    }
    let mut out = Outcome::default();
    for p in files {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let bytes = match fs::read(&p) {
            Ok(b) => b,
            Err(e) => {
                out.log.push(format!("{name}: {e}"));
                continue;
            }
        };
        let mut d = match Doc::read(&bytes) {
            Ok(d) => d,
            Err(e) => {
                out.log.push(format!("{name}: skipped, {e}"));
                continue;
            }
        };
        match delete_nodraw(&mut d) {
            Ok(s) if s.faces_deleted == 0 => out.log.push(format!("{name}: no nodraw faces to delete")),
            Ok(s) => {
                out.log.push(format!("{name}: {}", s.line()));
                if !dry_run {
                    match write_vmap_safely(&p, &d.write()) {
                        Ok(()) => out.files_changed.push(p),
                        Err(e) => out.log.push(format!("{name}: not written, {e}")),
                    }
                }
            }
            Err(e) => out.log.push(format!("{name}: skipped, {e}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAMEPLAY: &[u8] = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");
    const NODRAW: &[u8] = b"materials/tools/toolsnodraw.vmat";

    /// Make the given faces of a mesh use nodraw.
    fn mark_nodraw(d: &mut Doc, pm: usize, faces: &[usize]) {
        let idx = match many(d, pm, "materials").unwrap().iter().position(|s| scalar_bytes(d, s) == NODRAW) {
            Some(i) => i,
            None => {
                if let Some(Attr { value: Value::Many(v), .. }) = d.attr_mut(pm, "materials") {
                    v.push(Scalar::StrInline(NODRAW.to_vec()));
                    v.len() - 1
                } else {
                    unreachable!()
                }
            }
        };
        let t = read_tables(d, pm).unwrap();
        let fd = d.attr_el(pm, "faceData").unwrap();
        let st = streams(d, fd).into_iter().find(|s| s.1 == "materialindex").unwrap().0;
        let mut mi = ints(d, st, "data").unwrap();
        for &f in faces {
            mi[t.fdi[f] as usize] = idx as i32;
        }
        set_ints(d, st, "data", &mi).unwrap();
    }

    fn doc() -> Doc {
        Doc::read(GAMEPLAY).unwrap()
    }

    /// A 6-face mesh that has no nodraw face yet (the sample already contains all-nodraw trigger meshes).
    fn plain_cube(d: &Doc) -> usize {
        pms(d)
            .into_iter()
            .find(|&pm| {
                let t = read_tables(d, pm).unwrap();
                t.fe.len() == 6 && !nodraw_faces(d, pm, &t).unwrap().iter().any(|x| *x)
            })
            .expect("a plain cube in the sample")
    }

    fn pms(d: &Doc) -> Vec<usize> {
        meshes(d).into_iter().map(|m| d.attr_el(m, "meshData").unwrap()).collect()
    }

    #[test]
    fn sample_meshes_are_well_formed_to_begin_with() {
        let d = doc();
        for pm in pms(&d) {
            validate(&read_tables(&d, pm).unwrap()).unwrap();
        }
    }

    #[test]
    fn deleting_faces_of_a_cube_leaves_a_valid_open_mesh_with_the_same_other_faces() {
        let mut d = doc();
        let pm = plain_cube(&d);
        let before = visible_faces(&d).unwrap();
        mark_nodraw(&mut d, pm, &[0, 2]);
        let t0 = read_tables(&d, pm).unwrap();
        let st = delete_nodraw(&mut d).unwrap();
        assert_eq!((st.faces_deleted, st.meshes_edited), (2, 1));
        let t = read_tables(&d, pm).unwrap();
        validate(&t).unwrap();
        assert_eq!(t.fe.len(), 4);
        // half-edges kept = those with a surviving face on either side; boundary ones now have face -1
        let kept_expected = (0..t0.ev.len()).filter(|&e| [t0.ef[e], t0.ef[t0.eo[e] as usize]].iter().any(|&f| f >= 0 && f != 0 && f != 2)).count();
        assert_eq!(t.ev.len(), kept_expected);
        assert!(t.ef.iter().any(|&f| f == -1));
        // data rows were compacted, not orphaned
        assert_eq!(t.data_sizes[3], 4);
        // the other four faces are exactly where they were; the two marked ones are gone from the visible list
        let after = visible_faces(&d).unwrap();
        assert_eq!(after.len(), before.len() - 2);
        let mut b = before.clone();
        for f in &after {
            let i = b.iter().position(|x| x == f).expect("a face appeared or moved");
            b.remove(i);
        }
        assert_eq!(b.len(), 2);
        // and the document survives a write and read
        assert_eq!(Doc::read(&d.write()).unwrap(), d);
    }

    #[test]
    fn mesh_made_only_of_nodraw_is_left_alone() {
        let mut d = doc();
        let pm = plain_cube(&d);
        let pre = delete_nodraw(&mut d.clone()).unwrap().meshes_all_nodraw_kept;
        mark_nodraw(&mut d, pm, &[0, 1, 2, 3, 4, 5]);
        let base = delete_nodraw(&mut d.clone()).unwrap().meshes_all_nodraw_kept;
        let before = d.clone();
        let st = delete_nodraw(&mut d).unwrap();
        assert_eq!((st.faces_deleted, st.meshes_all_nodraw_kept), (0, base));
        assert_eq!(base, pre + 1);
        assert_eq!(d, before);
    }

    #[test]
    fn every_mesh_of_a_real_map_survives_losing_a_third_of_its_faces() {
        let mut d = doc();
        let mut marked = 0;
        for pm in pms(&d) {
            let t = read_tables(&d, pm).unwrap();
            let n = t.fe.len();
            let faces: Vec<usize> = (0..n).filter(|f| f % 3 == 0).collect();
            // meshes that already have nodraw faces (the sample's trigger meshes) are left out of the arithmetic
            if faces.len() < n && !faces.is_empty() && !nodraw_faces(&d, pm, &t).unwrap().iter().any(|x| *x) {
                marked += faces.len();
                mark_nodraw(&mut d, pm, &faces);
            }
        }
        let faces_before: usize = pms(&d).iter().map(|&pm| read_tables(&d, pm).unwrap().fe.len()).sum();
        let st = delete_nodraw(&mut d).unwrap();
        assert_eq!(st.faces_deleted, marked);
        let faces_after: usize = pms(&d).iter().map(|&pm| read_tables(&d, pm).unwrap().fe.len()).sum();
        assert_eq!(faces_after, faces_before - marked);
        for pm in pms(&d) {
            validate(&read_tables(&d, pm).unwrap()).unwrap();
        }
        assert_eq!(Doc::read(&d.write()).unwrap(), d);
    }

    #[test]
    fn file_without_nodraw_stays_byte_identical() {
        let mut d = doc();
        let st = delete_nodraw(&mut d).unwrap();
        assert_eq!(st.faces_deleted, 0);
        assert_eq!(d.write(), GAMEPLAY);
    }

    #[test]
    fn addon_run_writes_a_backup_and_dry_run_writes_nothing() {
        let root = std::env::temp_dir().join(format!("cs2imp_nd_{}", std::process::id()));
        let dir = prefab_dir(&root, "m");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&dir).unwrap();
        let mut d = doc();
        let pm = plain_cube(&d);
        mark_nodraw(&mut d, pm, &[1]);
        let bytes = d.write();
        let f = dir.join("m_gameplay.vmap");
        fs::write(&f, &bytes).unwrap();
        delete_nodraw_addon(&root, "m", true).unwrap();
        assert_eq!(fs::read(&f).unwrap(), bytes);
        let out = delete_nodraw_addon(&root, "m", false).unwrap();
        assert_eq!(out.files_changed.len(), 1);
        assert_ne!(fs::read(&f).unwrap(), bytes);
        assert!(dir.join("m_gameplay.vmap.cs2imp_bak").is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
