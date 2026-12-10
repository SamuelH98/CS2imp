//! Native BSP -> VMF decompiler for Source 1 maps (VBSP 17-21, which covers CS:GO, Portal, Portal 2 and Left 4 Dead 2).
//!
//! This replaces bspsrc, so no Java and no separate download are needed. It rebuilds what the rest of
//! the pipeline and Valve's importer care about:
//!   * world and brush-entity solids, from the original (unsplit) brushes, with texture axes
//!   * displacements (heights, normals, alphas, triangle tags)
//!   * every entity, with I/O outputs turned back into `connections`
//!   * static props, as `prop_static` entities
//!
//! Not rebuilt: overlays, detail sprites, occluders and area portals (compile-time data that has no
//! source form worth keeping). Lumps that are LZMA-compressed are rejected with a clear message.

use crate::bsp::lump;
use crate::geom::{build_geo, v3, Plane, V3};
use crate::kv::{self, Node};
use std::collections::{BTreeSet, HashSet};

const L_ENTITIES: usize = 0;
const L_PLANES: usize = 1;
const L_TEXDATA: usize = 2;
const L_NODES: usize = 5;
const L_TEXINFO: usize = 6;
const L_VERTEXES: usize = 3;
const L_FACES: usize = 7;
const L_EDGES: usize = 12;
const L_SURFEDGES: usize = 13;
const L_LEAFS: usize = 10;
const L_MODELS: usize = 14;
const L_LEAFBRUSHES: usize = 17;
const L_BRUSHES: usize = 18;
const L_BRUSHSIDES: usize = 19;
const L_DISPINFO: usize = 26;
const L_DISPVERTS: usize = 33;
const L_GAME: usize = 35;
const L_TEXSTRDATA: usize = 43;
const L_TEXSTRTABLE: usize = 44;
const L_DISPTRIS: usize = 48;

/// How far behind a displaced face the rebuilt brush extends, in units.
const DISP_THICKNESS: f64 = 16.0;

/// 'sprp' as stored in the game-lump directory.
const GAMELUMP_SPRP: i32 = 0x7370_7270;

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub solids: usize,
    pub sides: usize,
    pub displacements: usize,
    pub entities: usize,
    pub brush_entities: usize,
    pub props: usize,
    /// Brush entities that had no geometry left (area portals, occluders...) and were dropped.
    pub dropped: usize,
}

#[derive(Debug)]
pub struct Decompiled {
    pub vmf: String,
    pub stats: Stats,
    /// Short, user-presentable notes about things that were skipped.
    pub notes: Vec<String>,
}

fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn i16_at(b: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([b[o], b[o + 1]])
}
fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Compact decimal: up to 6 places, no trailing zeros, never "-0".
fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn vec3s(x: f64, y: f64, z: f64) -> String {
    format!("{} {} {}", num(x), num(y), num(z))
}

struct SideRec {
    plane: usize,
    texinfo: i32,
    /// Axial bevel planes vbsp adds for collision; not part of the brush as authored.
    bevel: bool,
}

struct BrushRec {
    first: usize,
    num: usize,
}

struct TexInfo {
    u: [f32; 4],
    v: [f32; 4],
    texdata: i32,
}

struct DispRec {
    /// Texinfo and plane normal of the BSP face this displacement replaces (via `MapFace`).
    map_face: usize,
    face_tex: i32,
    face_normal: V3,
    start: V3,
    vert_start: usize,
    tri_start: usize,
    power: usize,
}

struct DispVert {
    vec: [f32; 3],
    dist: f32,
    alpha: f32,
}

struct Ctx {
    map: String,
    planes: Vec<Plane>,
    tex_names: Vec<String>,
    texinfo: Vec<TexInfo>,
    brushes: Vec<BrushRec>,
    sides: Vec<SideRec>,
    disps: Vec<DispRec>,
    used_disps: HashSet<usize>,
    /// (first surfedge, edge count, texinfo) per face, plus the lumps needed to walk a face's outline.
    face_recs: Vec<(i32, i32, i32)>,
    surfedges: Vec<i32>,
    edges: Vec<[u16; 2]>,
    verts: Vec<V3>,
    dverts: Vec<DispVert>,
    dtags: Vec<u16>,
    next_id: u32,
    stats: Stats,
}

impl Ctx {
    fn id(&mut self) -> String {
        self.next_id += 1;
        self.next_id.to_string()
    }

    fn material(&self, texinfo: i32) -> String {
        let name = usize::try_from(texinfo)
            .ok()
            .and_then(|i| self.texinfo.get(i))
            .and_then(|t| usize::try_from(t.texdata).ok())
            .and_then(|i| self.tex_names.get(i))
            .cloned()
            .unwrap_or_default();
        if name.is_empty() {
            "TOOLS/TOOLSNODRAW".to_string()
        } else {
            fix_material(&name, &self.map)
        }
    }

    fn axes(&self, texinfo: i32) -> (String, String) {
        self.axes_at(texinfo, v3(0.0, 0.0, 0.0))
    }

    /// Texture axes for a brush moved by `off`: the shift absorbs the move so the texture does not slide.
    fn axes_at(&self, texinfo: i32, off: V3) -> (String, String) {
        let Some(t) = usize::try_from(texinfo).ok().and_then(|i| self.texinfo.get(i)) else {
            return ("[1 0 0 0] 0.25".into(), "[0 -1 0 0] 0.25".into());
        };
        (axis(&shifted(&t.u, off), v3(1.0, 0.0, 0.0)), axis(&shifted(&t.v, off), v3(0.0, -1.0, 0.0)))
    }

    /// The tool-textured cube vbsp removed from a brush entity, rebuilt around `origin`.
    fn origin_brush(&mut self, origin: V3) -> Option<Node> {
        let h = 8.0;
        let (lo, hi) = (origin - v3(h, h, h), origin + v3(h, h, h));
        let c = |x: f64, y: f64, z: f64| v3(x, y, z);
        // three points per face, clockwise seen from outside (the winding Hammer writes)
        let faces: [[V3; 3]; 6] = [
            [c(lo.x, hi.y, hi.z), c(hi.x, hi.y, hi.z), c(hi.x, lo.y, hi.z)],
            [c(lo.x, lo.y, lo.z), c(hi.x, lo.y, lo.z), c(hi.x, hi.y, lo.z)],
            [c(lo.x, hi.y, hi.z), c(lo.x, lo.y, hi.z), c(lo.x, lo.y, lo.z)],
            [c(hi.x, hi.y, lo.z), c(hi.x, lo.y, lo.z), c(hi.x, lo.y, hi.z)],
            [c(hi.x, lo.y, lo.z), c(lo.x, lo.y, lo.z), c(lo.x, lo.y, hi.z)],
            [c(hi.x, hi.y, hi.z), c(lo.x, hi.y, hi.z), c(lo.x, hi.y, lo.z)],
        ];
        let mut solid = Node::new("solid");
        solid.props.push(("id".into(), self.id()));
        for f in faces {
            solid.children.push(self.side_node(f, -1, "TOOLS/TOOLSORIGIN".to_string()));
        }
        self.stats.sides += 6;
        Some(solid)
    }

    /// Build one VMF `solid` from a BSP brush. `None` when the brush has no volume.
    fn solid(&mut self, bi: usize) -> Option<Node> {
        self.solid_at(bi, v3(0.0, 0.0, 0.0))
    }

    /// Like `solid`, moved by `off`. A compiled brush entity that had an origin brush stores its geometry
    /// relative to that origin (vbsp subtracts it and writes it back as the entity's `origin` key), so the
    /// decompiler has to add it again or the entity ends up near the world origin instead of where it was.
    fn solid_at(&mut self, bi: usize, off: V3) -> Option<Node> {
        let br = self.brushes.get(bi)?;
        let (first, n) = (br.first, br.num);
        let recs: Vec<usize> = (first..first + n).filter(|&i| i < self.sides.len() && !self.sides[i].bevel).collect();
        let mut planes: Vec<Plane> = Vec::with_capacity(recs.len());
        for &i in &recs {
            let mut pl = *self.planes.get(self.sides[i].plane)?;
            pl.d += pl.n.dot(off);
            planes.push(pl);
        }
        if planes.len() < 4 {
            return None;
        }
        let mut geo = build_geo(&planes);
        if geo.faces < 4 {
            // Some tools write inward-facing normals; try the other convention before giving up.
            for p in planes.iter_mut() {
                p.n = p.n * -1.0;
                p.d = -p.d;
            }
            geo = build_geo(&planes);
            if geo.faces < 4 {
                return None;
            }
        }
        let mut solid = Node::new("solid");
        solid.props.push(("id".into(), self.id()));
        for (k, &si) in recs.iter().enumerate() {
            let poly = &geo.polys[k];
            if poly.len() < 3 {
                continue;
            }
            let Some(mut p) = pick3(poly) else { continue };
            match Plane::from_points(p[0], p[1], p[2]) {
                Some(tri) if tri.n.dot(planes[k].n) < 0.0 => p.swap(1, 2),
                None => continue,
                _ => {}
            }
            let rec_tex = self.sides[si].texinfo;
            let (ua, va) = self.axes_at(rec_tex, off);
            let mut side = Node::new("side");
            side.props.push(("id".into(), self.id()));
            side.props.push(("plane".into(), format!("({}) ({}) ({})", vec3s(p[0].x, p[0].y, p[0].z), vec3s(p[1].x, p[1].y, p[1].z), vec3s(p[2].x, p[2].y, p[2].z))));
            side.props.push(("material".into(), self.material(rec_tex)));
            side.props.push(("uaxis".into(), ua));
            side.props.push(("vaxis".into(), va));
            side.props.push(("rotation".into(), "0".into()));
            side.props.push(("lightmapscale".into(), "16".into()));
            side.props.push(("smoothing_groups".into(), "0".into()));
            if poly.len() == 4 {
                if let Some(di) = self.find_disp(rec_tex, poly, planes[k].n) {
                    if let Some(d) = self.dispinfo(di, planes[k].n) {
                        self.used_disps.insert(di);
                        side.children.push(d);
                        self.stats.displacements += 1;
                    }
                }
            }
            self.stats.sides += 1;
            solid.children.push(side);
        }
        if solid.children.len() < 4 {
            return None;
        }
        self.stats.solids += 1;
        Some(solid)
    }

    /// Corners of a BSP face, in the engine's (clockwise-from-front) order.
    fn face_polygon(&self, face: usize) -> Option<Vec<V3>> {
        let &(first, n, _) = self.face_recs.get(face)?;
        let (first, n) = (usize::try_from(first).ok()?, usize::try_from(n).ok()?);
        let mut out = Vec::with_capacity(n);
        for se in self.surfedges.get(first..first + n)? {
            let e = self.edges.get(se.unsigned_abs() as usize)?;
            out.push(*self.verts.get(e[usize::from(*se < 0)] as usize)?);
        }
        Some(out)
    }

    fn side_node(&mut self, p: [V3; 3], tex: i32, material: String) -> Node {
        let (ua, va) = self.axes(tex);
        let mut side = Node::new("side");
        side.props.push(("id".into(), self.id()));
        side.props.push(("plane".into(), format!("({}) ({}) ({})", vec3s(p[0].x, p[0].y, p[0].z), vec3s(p[1].x, p[1].y, p[1].z), vec3s(p[2].x, p[2].y, p[2].z))));
        side.props.push(("material".into(), material));
        side.props.push(("uaxis".into(), ua));
        side.props.push(("vaxis".into(), va));
        side.props.push(("rotation".into(), "0".into()));
        side.props.push(("lightmapscale".into(), "16".into()));
        side.props.push(("smoothing_groups".into(), "0".into()));
        side
    }

    /// Compiled maps do not keep displacement brushes, only the face and its dispinfo. Like bspsrc, rebuild a
    /// thin brush behind the face (nodraw on every side but the displaced one).
    fn disp_brush(&mut self, di: usize) -> Option<Node> {
        let (face, tex) = {
            let d = self.disps.get(di)?;
            (d.map_face, d.face_tex)
        };
        let poly = self.face_polygon(face)?;
        if poly.len() != 4 {
            return None;
        }
        let top = Plane::from_points(poly[0], poly[1], poly[2])?;
        let n = top.n;
        let back: Vec<V3> = poly.iter().map(|p| *p - n * DISP_THICKNESS).collect();
        let centre = (poly[0] + poly[2] + back[0] + back[2]) / 4.0;
        let outward = |a: V3, b: V3, c: V3| -> Option<[V3; 3]> {
            let pl = Plane::from_points(a, b, c)?;
            Some(if pl.dist(centre) > 0.0 { [a, c, b] } else { [a, b, c] })
        };
        let mut solid = Node::new("solid");
        solid.props.push(("id".into(), self.id()));
        let mut top_side = self.side_node([poly[0], poly[1], poly[2]], tex, self.material(tex));
        top_side.children.push(self.dispinfo(di, n)?);
        solid.children.push(top_side);
        let nodraw = || "TOOLS/TOOLSNODRAW".to_string();
        let bottom = outward(back[0], back[1], back[2])?;
        solid.children.push(self.side_node(bottom, tex, nodraw()));
        for i in 0..4 {
            let j = (i + 1) % 4;
            let pts = outward(poly[i], poly[j], back[i])?;
            solid.children.push(self.side_node(pts, tex, nodraw()));
        }
        self.used_disps.insert(di);
        self.stats.displacements += 1;
        self.stats.solids += 1;
        self.stats.sides += 6;
        Some(solid)
    }

    /// Which displacement (if any) belongs to this quad side. `brushside.dispinfo` is not usable (it is 0
    /// on every side in compiled maps), so match on what the displacement itself records: the texinfo and
    /// normal of its face, and a start position that is one of the quad's corners.
    fn find_disp(&self, texinfo: i32, poly: &[V3], normal: V3) -> Option<usize> {
        self.disps.iter().enumerate().position(|(i, d)| {
            !self.used_disps.contains(&i)
                && d.face_tex == texinfo
                && d.face_normal.dot(normal).abs() > 0.999
                && poly.iter().any(|v| (*v - d.start).len() < 1.0)
        })
    }

    fn dispinfo(&self, di: usize, face_normal: V3) -> Option<Node> {
        let d = self.disps.get(di)?;
        if !(2..=4).contains(&d.power) {
            return None;
        }
        let n = (1usize << d.power) + 1;
        let m = n - 1;
        let vs = self.dverts.get(d.vert_start..d.vert_start + n * n)?;
        let mut node = Node::new("dispinfo");
        node.props.push(("power".into(), d.power.to_string()));
        node.props.push(("startposition".into(), format!("[{}]", vec3s(d.start.x, d.start.y, d.start.z))));
        node.props.push(("flags".into(), "0".into()));
        node.props.push(("elevation".into(), "0".into()));
        node.props.push(("subdiv".into(), "0".into()));
        let (mut normals, mut dist, mut offs, mut offn, mut alpha, mut tags) =
            (Node::new("normals"), Node::new("distances"), Node::new("offsets"), Node::new("offset_normals"), Node::new("alphas"), Node::new("triangle_tags"));
        let zero = vec3s(0.0, 0.0, 0.0);
        let fnorm = vec3s(face_normal.x, face_normal.y, face_normal.z);
        for r in 0..n {
            let row = &vs[r * n..(r + 1) * n];
            let key = format!("row{r}");
            normals.props.push((key.clone(), row.iter().map(|v| vec3s(v.vec[0] as f64, v.vec[1] as f64, v.vec[2] as f64)).collect::<Vec<_>>().join(" ")));
            dist.props.push((key.clone(), row.iter().map(|v| num(v.dist as f64)).collect::<Vec<_>>().join(" ")));
            offs.props.push((key.clone(), vec![zero.as_str(); n].join(" ")));
            offn.props.push((key.clone(), vec![fnorm.as_str(); n].join(" ")));
            alpha.props.push((key, row.iter().map(|v| num(v.alpha as f64)).collect::<Vec<_>>().join(" ")));
        }
        for r in 0..m {
            let base = d.tri_start + r * m * 2;
            let row: Vec<String> = (0..m * 2).map(|c| self.dtags.get(base + c).copied().unwrap_or(9).to_string()).collect();
            tags.props.push((format!("row{r}"), row.join(" ")));
        }
        let mut allowed = Node::new("allowed_verts");
        allowed.props.push(("10".into(), vec!["-1"; 10].join(" ")));
        node.children.extend([normals, dist, offs, offn, alpha, tags, allowed]);
        Some(node)
    }
}

/// Texture vector after the brush it belongs to moves by `off` (u = dot(p, a) + shift).
fn shifted(v: &[f32; 4], off: V3) -> [f32; 4] {
    let d = v[0] as f64 * off.x + v[1] as f64 * off.y + v[2] as f64 * off.z;
    [v[0], v[1], v[2], (v[3] as f64 - d) as f32]
}

/// `[ax ay az shift] scale` from a BSP texture vector (which stores axis / scale).
fn axis(v: &[f32; 4], fallback: V3) -> String {
    let a = v3(v[0] as f64, v[1] as f64, v[2] as f64);
    let l = a.len();
    let (n, scale) = if l < 1e-9 { (fallback, 0.25) } else { (a / l, 1.0 / l) };
    format!("[{} {} {} {}] {}", num(n.x), num(n.y), num(n.z), num(v[3] as f64), num(scale))
}

/// Three well-spread, non-collinear vertices of a face (largest triangle).
fn pick3(poly: &[V3]) -> Option<[V3; 3]> {
    let n = poly.len();
    if n < 3 {
        return None;
    }
    let idx: Vec<usize> = if n <= 32 { (0..n).collect() } else { vec![0, n / 3, 2 * n / 3] };
    let mut best: Option<[V3; 3]> = None;
    let mut best_area = 1e-6;
    for (ia, &a) in idx.iter().enumerate() {
        for (ib, &b) in idx.iter().enumerate().skip(ia + 1) {
            for &c in idx.iter().skip(ib + 1) {
                let area = (poly[b] - poly[a]).cross(poly[c] - poly[a]).len();
                if area > best_area {
                    best_area = area;
                    best = Some([poly[a], poly[b], poly[c]]);
                }
            }
        }
    }
    best
}

/// vbsp bakes env_cubemap reflections into per-map copies: `maps/<map>/<name>_<x>_<y>_<z>`.
/// Put the original material name back so the importer can find the real one.
fn fix_material(name: &str, map: &str) -> String {
    let n = name.replace('\\', "/");
    let lower = n.to_ascii_lowercase();
    let prefix = format!("maps/{}/", map.to_ascii_lowercase());
    if let Some(rest) = lower.strip_prefix(&prefix) {
        let mut parts = rest.rsplitn(4, '_');
        let (z, y, x, base) = (parts.next(), parts.next(), parts.next(), parts.next());
        if let (Some(z), Some(y), Some(x), Some(base)) = (z, y, x, base) {
            if !base.is_empty() && [x, y, z].iter().all(|p| p.parse::<i64>().is_ok()) {
                return base.to_string();
            }
        }
    }
    n
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).to_string()
}

type KvList = Vec<(String, String)>;

fn parse_entities(text: &str) -> Vec<KvList> {
    let mut out = Vec::new();
    let mut cur: Option<KvList> = None;
    for line in text.lines() {
        let t = line.trim();
        if t == "{" {
            cur = Some(Vec::new());
        } else if t == "}" {
            if let Some(e) = cur.take() {
                out.push(e);
            }
        } else if t.starts_with('"') {
            if let Some(e) = cur.as_mut() {
                let parts: Vec<&str> = t.split('"').collect();
                if parts.len() >= 4 {
                    e.push((parts[1].to_string(), parts[3].to_string()));
                }
            }
        }
    }
    out
}

/// An entity output as compiled: `target,input,param,delay,refire` (the engine may use ESC as the separator).
fn is_output(value: &str) -> bool {
    let fields: Vec<&str> = value.split(|c| c == ',' || c == '\u{1b}').collect();
    fields.len() == 5 && fields[3].trim().parse::<f64>().is_ok() && fields[4].trim().parse::<f64>().is_ok()
}

fn model_brushes(head: i32, nodes: &[[i32; 2]], leafs: &[(usize, usize)], leafbrushes: &[u16]) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut stack = vec![head];
    while let Some(n) = stack.pop() {
        if n >= 0 {
            let n = n as usize;
            if n >= nodes.len() || !seen.insert(n) {
                continue;
            }
            stack.push(nodes[n][0]);
            stack.push(nodes[n][1]);
        } else {
            let l = (-1 - n as i64) as usize;
            if let Some(&(first, count)) = leafs.get(l) {
                for i in first..first + count {
                    if let Some(&b) = leafbrushes.get(i) {
                        out.insert(b as usize);
                    }
                }
            }
        }
    }
    out
}

fn static_props(b: &[u8], notes: &mut Vec<String>) -> Vec<Node> {
    let mut out = Vec::new();
    let Ok(gl) = lump(b, L_GAME) else { return out };
    if gl.len() < 4 {
        return out;
    }
    let count = i32_at(gl, 0).max(0) as usize;
    let gl_ofs = crate::bsp::lump_range(b, L_GAME).map(|r| r.0).unwrap_or(0);
    for i in 0..count {
        let o = 4 + i * 16;
        if o + 16 > gl.len() || i32_at(gl, o) != GAMELUMP_SPRP {
            continue;
        }
        let (flags, ver) = (u16_at(gl, o + 4), u16_at(gl, o + 6));
        let (fofs, flen) = (i32_at(gl, o + 8).max(0) as usize, i32_at(gl, o + 12).max(0) as usize);
        if flags & 1 != 0 {
            notes.push("static props are compressed and were skipped".into());
            return out;
        }
        // File offset in PC maps; fall back to lump-relative for oddly packed files.
        let data = b.get(fofs..fofs + flen).filter(|_| fofs >= 8 + 64 * 16).or_else(|| b.get(gl_ofs + fofs..gl_ofs + fofs + flen));
        let Some(s) = data else { return out };
        if ver < 4 || s.len() < 4 {
            notes.push(format!("static prop format v{ver} is not supported; props skipped"));
            return out;
        }
        let dict = i32_at(s, 0).max(0) as usize;
        let mut p = 4 + dict * 128;
        if p + 4 > s.len() {
            return out;
        }
        let leaf_n = i32_at(s, p).max(0) as usize;
        p += 4 + leaf_n * 2;
        if p + 4 > s.len() {
            return out;
        }
        let n = i32_at(s, p).max(0) as usize;
        p += 4;
        if n == 0 {
            return out;
        }
        let stride = (s.len() - p) / n;
        if !(56..=160).contains(&stride) {
            notes.push("static props have an unexpected layout and were skipped".into());
            return out;
        }
        for k in 0..n {
            let r = &s[p + k * stride..p + (k + 1) * stride];
            let ty = u16_at(r, 24) as usize;
            if ty >= dict {
                continue;
            }
            let model = cstr(&s[4 + ty * 128..4 + (ty + 1) * 128]);
            let (fmin, fmax) = (f32_at(r, 36) as f64, f32_at(r, 40) as f64);
            let mut e = Node::new("entity");
            e.props.push(("classname".into(), "prop_static".into()));
            e.props.push(("origin".into(), vec3s(f32_at(r, 0) as f64, f32_at(r, 4) as f64, f32_at(r, 8) as f64)));
            e.props.push(("angles".into(), vec3s(f32_at(r, 12) as f64, f32_at(r, 16) as f64, f32_at(r, 20) as f64)));
            e.props.push(("model".into(), model));
            e.props.push(("skin".into(), i32_at(r, 32).to_string()));
            e.props.push(("solid".into(), r[30].to_string()));
            if fmax > 0.0 {
                e.props.push(("fademindist".into(), num(fmin)));
                e.props.push(("fademaxdist".into(), num(fmax)));
            }
            out.push(e);
        }
        return out;
    }
    out
}

/// Decompile a compiled `.bsp` into VMF text. `map_name` is the map's file stem.
pub fn decompile(b: &[u8], map_name: &str) -> Result<Decompiled, String> {
    if b.len() < 8 + 64 * 16 || &b[0..4] != b"VBSP" {
        return Err("this is not a Source 1 BSP (VBSP) file".into());
    }
    let version = i32_at(b, 4);
    if !(17..=21).contains(&version) {
        return Err(format!("unsupported BSP version {version} (cs2imp reads versions 17-21)"));
    }

    let planes: Vec<Plane> = lump(b, L_PLANES)?
        .chunks_exact(20)
        .map(|c| Plane { n: v3(f32_at(c, 0) as f64, f32_at(c, 4) as f64, f32_at(c, 8) as f64), d: f32_at(c, 12) as f64 })
        .collect();

    let table = lump(b, L_TEXSTRTABLE)?;
    let strings = lump(b, L_TEXSTRDATA)?;
    let tex_names: Vec<String> = lump(b, L_TEXDATA)?
        .chunks_exact(32)
        .map(|c| {
            let id = i32_at(c, 12);
            let at = usize::try_from(id).ok().filter(|i| i * 4 + 4 <= table.len()).map(|i| i32_at(table, i * 4));
            at.and_then(|o| usize::try_from(o).ok()).and_then(|o| strings.get(o..)).map(cstr).unwrap_or_default()
        })
        .collect();

    let texinfo: Vec<TexInfo> = lump(b, L_TEXINFO)?
        .chunks_exact(72)
        .map(|c| TexInfo {
            u: [f32_at(c, 0), f32_at(c, 4), f32_at(c, 8), f32_at(c, 12)],
            v: [f32_at(c, 16), f32_at(c, 20), f32_at(c, 24), f32_at(c, 28)],
            texdata: i32_at(c, 68),
        })
        .collect();

    let brushes: Vec<BrushRec> = lump(b, L_BRUSHES)?
        .chunks_exact(12)
        .map(|c| BrushRec { first: i32_at(c, 0).max(0) as usize, num: i32_at(c, 4).max(0) as usize })
        .collect();
    let sides: Vec<SideRec> = lump(b, L_BRUSHSIDES)?
        .chunks_exact(8)
        // last two bytes are `bevel` and `thin`; only the first marks a bevel plane
        .map(|c| SideRec { plane: u16_at(c, 0) as usize, texinfo: i16_at(c, 2) as i32, bevel: c[6] != 0 })
        .collect();

    let faces = lump(b, L_FACES).unwrap_or(&[]);
    let face_recs: Vec<(i32, i32, i32)> = faces.chunks_exact(56).map(|c| (i32_at(c, 4), i16_at(c, 8) as i32, i16_at(c, 10) as i32)).collect();
    let surfedges: Vec<i32> = lump(b, L_SURFEDGES).unwrap_or(&[]).chunks_exact(4).map(|c| i32_at(c, 0)).collect();
    let edges: Vec<[u16; 2]> = lump(b, L_EDGES).unwrap_or(&[]).chunks_exact(4).map(|c| [u16_at(c, 0), u16_at(c, 2)]).collect();
    let verts: Vec<V3> = lump(b, L_VERTEXES).unwrap_or(&[]).chunks_exact(12).map(|c| v3(f32_at(c, 0) as f64, f32_at(c, 4) as f64, f32_at(c, 8) as f64)).collect();
    let disps: Vec<DispRec> = lump(b, L_DISPINFO).unwrap_or(&[])
        .chunks_exact(176)
        .map(|c| {
            let face = faces.get(u16_at(c, 36) as usize * 56..).filter(|f| f.len() >= 56);
            let normal = face.and_then(|f| planes.get(u16_at(f, 0) as usize)).map_or(v3(0.0, 0.0, 0.0), |p| p.n);
            DispRec {
            map_face: u16_at(c, 36) as usize,
            face_tex: face.map_or(-1, |f| i16_at(f, 10) as i32),
            face_normal: normal,
            start: v3(f32_at(c, 0) as f64, f32_at(c, 4) as f64, f32_at(c, 8) as f64),
            vert_start: i32_at(c, 12).max(0) as usize,
            tri_start: i32_at(c, 16).max(0) as usize,
            power: i32_at(c, 20).max(0) as usize,
            }
        })
        .collect();
    let dverts: Vec<DispVert> = lump(b, L_DISPVERTS).unwrap_or(&[])
        .chunks_exact(20)
        .map(|c| DispVert { vec: [f32_at(c, 0), f32_at(c, 4), f32_at(c, 8)], dist: f32_at(c, 12), alpha: f32_at(c, 16) })
        .collect();
    let dtags: Vec<u16> = lump(b, L_DISPTRIS).unwrap_or(&[]).chunks_exact(2).map(|c| u16_at(c, 0)).collect();

    let nodes: Vec<[i32; 2]> = lump(b, L_NODES)?.chunks_exact(32).map(|c| [i32_at(c, 4), i32_at(c, 8)]).collect();
    let leaf_data = lump(b, L_LEAFS)?;
    let preferred = if version <= 19 { 56 } else { 32 };
    let leaf_stride = [preferred, 88 - preferred].into_iter().find(|s| leaf_data.len() % s == 0).unwrap_or(preferred);
    let leafs: Vec<(usize, usize)> = leaf_data.chunks_exact(leaf_stride).map(|c| (u16_at(c, 24) as usize, u16_at(c, 26) as usize)).collect();
    let leafbrushes: Vec<u16> = lump(b, L_LEAFBRUSHES)?.chunks_exact(2).map(|c| u16_at(c, 0)).collect();
    let model_heads: Vec<i32> = lump(b, L_MODELS)?.chunks_exact(48).map(|c| i32_at(c, 36)).collect();
    if model_heads.is_empty() {
        return Err("the BSP has no world model".into());
    }

    let entities = parse_entities(&String::from_utf8_lossy(lump(b, L_ENTITIES)?));

    let mut notes: Vec<String> = Vec::new();
    let mut cx = Ctx { map: map_name.to_string(), planes, tex_names, texinfo, brushes, sides, disps, used_disps: HashSet::new(), face_recs, surfedges, edges, verts, dverts, dtags, next_id: 1, stats: Stats::default() };

    // ---- world ----
    let mut world = Node::new("world");
    world.props.push(("id".into(), "1".into()));
    world.props.push(("mapversion".into(), "1".into()));
    world.props.push(("classname".into(), "worldspawn".into()));
    let world_ent = entities.iter().find(|e| e.iter().any(|(k, v)| k == "classname" && v == "worldspawn"));
    if let Some(w) = world_ent {
        for (k, v) in w {
            if !matches!(k.as_str(), "classname" | "id" | "mapversion" | "model") {
                world.props.push((k.clone(), v.clone()));
            }
        }
    }
    let mut skipped_brushes = 0usize;
    for bi in model_brushes(model_heads[0], &nodes, &leafs, &leafbrushes) {
        match cx.solid(bi) {
            Some(s) => world.children.push(s),
            None => skipped_brushes += 1,
        }
    }
    if skipped_brushes > 0 {
        notes.push(format!("{skipped_brushes} degenerate brushes were skipped"));
    }

    // ---- entities ----
    let mut ent_nodes: Vec<Node> = Vec::new();
    for e in &entities {
        let class = e.iter().find(|(k, _)| k == "classname").map(|(_, v)| v.as_str()).unwrap_or("");
        if class == "worldspawn" {
            continue;
        }
        let model_idx = e.iter().find(|(k, v)| k == "model" && v.starts_with('*')).and_then(|(_, v)| v[1..].parse::<usize>().ok());
        let mut node = Node::new("entity");
        node.props.push(("id".into(), cx.id()));
        node.props.push(("classname".into(), class.to_string()));
        let mut conns = Node::new("connections");
        for (k, v) in e {
            if k == "classname" || (k == "model" && v.starts_with('*')) {
                continue;
            }
            if is_output(v) {
                conns.props.push((k.clone(), v.replace('\u{1b}', ",")));
            } else {
                node.props.push((k.clone(), v.clone()));
            }
        }
        if !conns.props.is_empty() {
            node.children.push(conns);
        }
        if let Some(mi) = model_idx {
            let mut got = 0;
            // geometry is stored relative to the entity's origin; move it back to where it was in the map
            let origin = node.get("origin").and_then(crate::vmf::parse_origin);
            let off = origin.unwrap_or(v3(0.0, 0.0, 0.0));
            if let Some(&head) = model_heads.get(mi) {
                for bi in model_brushes(head, &nodes, &leafs, &leafbrushes) {
                    if let Some(s) = cx.solid_at(bi, off) {
                        node.children.push(s);
                        got += 1;
                    }
                }
            }
            if got == 0 {
                cx.stats.dropped += 1;
                continue;
            }
            if let Some(o) = origin {
                if let Some(ob) = cx.origin_brush(o) {
                    node.children.push(ob);
                }
            }
            cx.stats.brush_entities += 1;
        }
        cx.stats.entities += 1;
        ent_nodes.push(node);
    }
    let mut props = static_props(b, &mut notes);
    cx.stats.props = props.len();
    for p in props.iter_mut() {
        p.props.insert(0, ("id".into(), cx.id()));
    }
    ent_nodes.extend(props);

    // displacements that had no brush in the lump (the normal case): rebuild one behind each face
    let mut lost_disps = 0;
    for di in 0..cx.disps.len() {
        if !cx.used_disps.contains(&di) {
            match cx.disp_brush(di) {
                Some(sol) => world.children.push(sol),
                None => lost_disps += 1,
            }
        }
    }
    if lost_disps > 0 {
        notes.push(format!("{lost_disps} displacements could not be rebuilt and were skipped"));
    }

    // ---- assemble ----
    let mut info = Node::new("versioninfo");
    for (k, v) in [("editorversion", "400"), ("editorbuild", "8864"), ("mapversion", "1"), ("formatversion", "100"), ("prefab", "0")] {
        info.props.push((k.into(), v.into()));
    }
    let mut view = Node::new("viewsettings");
    for (k, v) in [("bSnapToGrid", "1"), ("bShowGrid", "1"), ("bShowLogicalGrid", "0"), ("nGridSpacing", "64"), ("bShow3DGrid", "0")] {
        view.props.push((k.into(), v.into()));
    }
    let mut cams = Node::new("cameras");
    cams.props.push(("activecamera".into(), "-1".into()));
    let mut cord = Node::new("cordons");
    cord.props.push(("active".into(), "0".into()));

    let mut roots = vec![info, Node::new("visgroups"), view, world];
    roots.extend(ent_nodes);
    roots.push(cams);
    roots.push(cord);

    if cx.stats.dropped > 0 {
        notes.push(format!("{} empty brush entities (area portals, occluders) were left out", cx.stats.dropped));
    }
    Ok(Decompiled { vmf: kv::write(&roots), stats: cx.stats, notes })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::vmf::Vmf;

    // ---- a tiny VBSP writer, just enough for the decompiler ----

    #[derive(Default)]
    struct Builder {
        planes: Vec<u8>,
        nplanes: u16,
        brushes: Vec<u8>,
        nbrushes: i32,
        sides: Vec<u8>,
        nsides: i32,
        dispinfo: Vec<u8>,
        dispverts: Vec<u8>,
    }

    fn le32(v: &mut Vec<u8>, x: i32) {
        v.extend_from_slice(&x.to_le_bytes());
    }
    fn lef(v: &mut Vec<u8>, x: f32) {
        v.extend_from_slice(&x.to_le_bytes());
    }
    fn le16(v: &mut Vec<u8>, x: i16) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    impl Builder {
        /// Axis-aligned box brush. `inward` writes inward-facing plane normals (the fallback case).
        /// `texinfos` is one texinfo per side in the order +x -x +y -y +z -z; `disp_on_top` attaches dispinfo 0 to +z.
        fn cube(&mut self, lo: [f32; 3], hi: [f32; 3], texinfos: [i16; 6], inward: bool, _disp_on_top: bool) {
            le32(&mut self.brushes, self.nsides);
            le32(&mut self.brushes, 6);
            le32(&mut self.brushes, 1);
            self.nbrushes += 1;
            let defs: [([f32; 3], f32); 6] = [
                ([1.0, 0.0, 0.0], hi[0]),
                ([-1.0, 0.0, 0.0], -lo[0]),
                ([0.0, 1.0, 0.0], hi[1]),
                ([0.0, -1.0, 0.0], -lo[1]),
                ([0.0, 0.0, 1.0], hi[2]),
                ([0.0, 0.0, -1.0], -lo[2]),
            ];
            for (i, (n, d)) in defs.iter().enumerate() {
                let s = if inward { -1.0 } else { 1.0 };
                for c in n {
                    lef(&mut self.planes, c * s);
                }
                lef(&mut self.planes, d * s);
                le32(&mut self.planes, 0);
                le16(&mut self.sides, self.nplanes as i16);
                le16(&mut self.sides, texinfos[i]);
                le16(&mut self.sides, 0); // dispinfo is 0 on every side in compiled maps
                le16(&mut self.sides, 256); // bevel=0, thin=1: a real side, not a bevel plane
                self.nplanes += 1;
                self.nsides += 1;
            }
        }

        fn disp(&mut self, start: [f32; 3], power: i32, dist: f32) {
            let mut d = Vec::new();
            for c in start {
                lef(&mut d, c);
            }
            le32(&mut d, 0); // vert start
            le32(&mut d, 0); // tri start
            le32(&mut d, power);
            d.resize(176, 0);
            self.dispinfo = d;
            let n = (1usize << power) + 1;
            for i in 0..n * n {
                for c in [0.0, 0.0, 1.0] {
                    lef(&mut self.dispverts, c);
                }
                lef(&mut self.dispverts, dist * (i % 3) as f32);
                lef(&mut self.dispverts, 255.0);
            }
        }
    }

    fn build_bsp(version: i32, b: &Builder, entities: &str, with_prop: bool) -> Vec<u8> {
        let mut lumps: Vec<(usize, Vec<u8>)> = vec![];
        lumps.push((0, entities.as_bytes().to_vec()));
        lumps.push((1, b.planes.clone()));
        // texdata: two materials; string table points into the string data
        let names = ["DEV/DEV_WALL", "maps/testmap/metal/panel_-12_340_56", "TOOLS/TOOLSNODRAW"];
        let mut sdata = Vec::new();
        let mut table = Vec::new();
        let mut texdata = Vec::new();
        for (i, n) in names.iter().enumerate() {
            le32(&mut table, sdata.len() as i32);
            sdata.extend_from_slice(n.as_bytes());
            sdata.push(0);
            for _ in 0..3 {
                lef(&mut texdata, 1.0);
            }
            le32(&mut texdata, i as i32);
            for _ in 0..4 {
                le32(&mut texdata, 64);
            }
        }
        lumps.push((2, texdata));
        lumps.push((43, sdata));
        lumps.push((44, table));
        // texinfo i -> texdata i, u axis scale 0.25 (vec = axis/scale = 4), v axis scale 0.5
        let mut ti = Vec::new();
        for i in 0..3 {
            for v in [4.0f32, 0.0, 0.0, 8.0, 0.0, -2.0, 0.0, 16.0] {
                lef(&mut ti, v);
            }
            for _ in 0..8 {
                lef(&mut ti, 0.0);
            }
            le32(&mut ti, 0);
            le32(&mut ti, i);
        }
        lumps.push((6, ti));
        lumps.push((18, b.brushes.clone()));
        lumps.push((19, b.sides.clone()));
        // no nodes: model heads are leaf references (-1 - leaf)
        lumps.push((5, vec![]));
        let leaf_size = if version <= 19 { 56 } else { 32 };
        let mut leafs = Vec::new();
        // leaf 0 = world: brushes [0, 1]; leaf 1 = model 1: brush 2
        for (first, count) in [(0i16, 2i16), (2, 1)] {
            let mut l = vec![0u8; leaf_size];
            l[24..26].copy_from_slice(&first.to_le_bytes());
            l[26..28].copy_from_slice(&count.to_le_bytes());
            leafs.extend(l);
        }
        lumps.push((10, leafs));
        let mut lb = Vec::new();
        for i in 0..3i16 {
            le16(&mut lb, i);
        }
        lumps.push((17, lb));
        let mut models = Vec::new();
        for head in [-1i32, -2] {
            models.extend_from_slice(&[0u8; 36]);
            le32(&mut models, head);
            le32(&mut models, 0);
            le32(&mut models, 0);
        }
        lumps.push((14, models));
        if !b.dispinfo.is_empty() {
            // the displacement's face: a quad at z=16 (clockwise seen from above), texinfo 1, away from every brush.
            // Like a real map, there is NO brush for it: only vertexes, edges, surfedges and the face.
            let mut vtx = Vec::new();
            for v in [[300.0f32, 64.0, 16.0], [364.0, 64.0, 16.0], [364.0, 0.0, 16.0], [300.0, 0.0, 16.0]] {
                for c in v {
                    lef(&mut vtx, c);
                }
            }
            lumps.push((3, vtx));
            let mut edges = vec![0u8; 4]; // edge 0 is a dummy in real BSPs
            for (a, b2) in [(0u16, 1u16), (1, 2), (2, 3), (3, 0)] {
                edges.extend_from_slice(&a.to_le_bytes());
                edges.extend_from_slice(&b2.to_le_bytes());
            }
            lumps.push((12, edges));
            let mut se = Vec::new();
            for e in [1i32, 2, 3, 4] {
                le32(&mut se, e);
            }
            lumps.push((13, se));
            let mut face = vec![0u8; 56];
            face[0..2].copy_from_slice(&10u16.to_le_bytes());
            face[4..8].copy_from_slice(&0i32.to_le_bytes());
            face[8..10].copy_from_slice(&4i16.to_le_bytes());
            face[10..12].copy_from_slice(&1i16.to_le_bytes());
            lumps.push((7, face));
            lumps.push((26, b.dispinfo.clone()));
            lumps.push((33, b.dispverts.clone()));
        }

        // game lump with one static prop (version 10 layout: 76 bytes per prop)
        let mut game_payload = Vec::new();
        if with_prop {
            le32(&mut game_payload, 1);
            let mut name = b"models/props/crate01.mdl".to_vec();
            name.resize(128, 0);
            game_payload.extend(name);
            le32(&mut game_payload, 0); // leaf entries
            le32(&mut game_payload, 1); // props
            let mut p = Vec::new();
            for v in [100.0f32, 200.0, 300.0, 0.0, 90.0, 0.0] {
                lef(&mut p, v);
            }
            p.extend_from_slice(&0u16.to_le_bytes()); // type
            p.extend_from_slice(&0u16.to_le_bytes()); // first leaf
            p.extend_from_slice(&0u16.to_le_bytes()); // leaf count
            p.push(6); // solid
            p.push(0); // flags
            le32(&mut p, 2); // skin
            lef(&mut p, 256.0);
            lef(&mut p, 512.0);
            p.resize(76, 0);
            game_payload.extend(p);
        }

        // header
        let header_len = 8 + 64 * 16 + 4;
        let mut body: Vec<u8> = Vec::new();
        let mut entries = vec![(0i32, 0i32); 64];
        for (idx, data) in &lumps {
            entries[*idx] = ((header_len + body.len()) as i32, data.len() as i32);
            body.extend(data);
            while body.len() % 4 != 0 {
                body.push(0);
            }
        }
        if with_prop {
            let dir_ofs = header_len + body.len();
            let payload_ofs = dir_ofs + 4 + 16;
            let mut gl = Vec::new();
            le32(&mut gl, 1);
            le32(&mut gl, GAMELUMP_SPRP);
            gl.extend_from_slice(&0u16.to_le_bytes());
            gl.extend_from_slice(&10u16.to_le_bytes());
            le32(&mut gl, payload_ofs as i32);
            le32(&mut gl, game_payload.len() as i32);
            entries[35] = (dir_ofs as i32, gl.len() as i32);
            body.extend(gl);
            body.extend(game_payload);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"VBSP");
        le32(&mut out, version);
        for (ofs, len) in entries {
            le32(&mut out, ofs);
            le32(&mut out, len);
            le32(&mut out, 0);
            le32(&mut out, 0);
        }
        le32(&mut out, 1);
        out.extend(body);
        out
    }

    const ENTS: &str = "{\n\"classname\" \"worldspawn\"\n\"skyname\" \"sky_day01\"\n}\n\
{\n\"classname\" \"info_player_counterterrorist\"\n\"origin\" \"32 32 8\"\n}\n\
{\n\"classname\" \"func_button\"\n\"model\" \"*1\"\n\"OnPressed\" \"door\u{1b}Open\u{1b}\u{1b}0\u{1b}-1\"\n}\n\
{\n\"classname\" \"func_areaportal\"\n\"model\" \"*9\"\n}\n";

    pub(crate) fn sample(version: i32, inward: bool, disp: bool, prop: bool) -> Vec<u8> {
        let mut b = Builder::default();
        b.cube([0.0; 3], [64.0; 3], [0, 0, 0, 0, 0, 2], inward, false);
        b.cube([200.0, 0.0, 0.0], [264.0, 64.0, 16.0], [1, 1, 1, 1, 1, 1], inward, disp);
        b.cube([500.0, 0.0, 0.0], [532.0, 32.0, 32.0], [0; 6], inward, false);
        if disp {
            b.disp([300.0, 64.0, 16.0], 2, 8.0);
        }
        build_bsp(version, &b, ENTS, prop)
    }

    #[test]
    fn brush_entity_origin_is_added_back_and_gets_an_origin_brush() {
        let ents = "{\n\"classname\" \"worldspawn\"\n}\n\
{\n\"classname\" \"info_player_terrorist\"\n\"origin\" \"32 32 8\"\n}\n\
{\n\"classname\" \"func_door_rotating\"\n\"origin\" \"1000 2000 300\"\n\"model\" \"*1\"\n}\n";
        let mut b = Builder::default();
        b.cube([0.0; 3], [64.0; 3], [0, 0, 0, 0, 0, 2], false, false);
        b.cube([200.0, 0.0, 0.0], [264.0, 64.0, 16.0], [0; 6], false, false);
        b.cube([-16.0, -16.0, -16.0], [16.0, 16.0, 16.0], [0; 6], false, false); // model 1, stored around its origin
        let d = decompile(&build_bsp(21, &b, ents, false), "testmap").unwrap();
        let v = parse(&d);
        let door = v.roots.iter().find(|n| n.get("classname") == Some("func_door_rotating")).unwrap();
        assert_eq!(door.get("origin"), Some("1000 2000 300"));
        let mut real = None;
        let mut origin_brush = None;
        for s in door.kids("solid") {
            let br = crate::vmf::brush_from_node(s, false, "func_door_rotating", 0).unwrap();
            if br.materials.iter().all(|m| m == "TOOLS/TOOLSORIGIN") {
                origin_brush = Some(br);
            } else {
                real = Some(br);
            }
        }
        let real = real.expect("door geometry");
        assert!((real.geo.min.x - 984.0).abs() < 1e-3 && (real.geo.max.x - 1016.0).abs() < 1e-3, "{:?} {:?}", real.geo.min, real.geo.max);
        assert!((real.geo.min.z - 284.0).abs() < 1e-3 && (real.geo.max.z - 316.0).abs() < 1e-3);
        let ob = origin_brush.expect("origin brush rebuilt");
        assert_eq!(ob.geo.faces, 6);
        assert!((ob.geo.centroid.x - 1000.0).abs() < 1e-3 && (ob.geo.centroid.y - 2000.0).abs() < 1e-3 && (ob.geo.centroid.z - 300.0).abs() < 1e-3);
    }

    #[test]
    fn moving_a_brush_keeps_its_texture_in_place() {
        // u = dot(p, axis) / scale + shift must give the same value before and after the move
        let t = [4.0f32, 0.0, 0.0, 8.0];
        let off = v3(100.0, 0.0, 0.0);
        let moved = shifted(&t, off);
        let before = 4.0 * 5.0 + 8.0;
        let after = 4.0 * (5.0 + 100.0) + moved[3] as f64;
        assert!((before - after).abs() < 1e-4);
    }

    fn parse(d: &Decompiled) -> Vmf {
        Vmf::parse(&d.vmf).expect("decompiler output must parse as a VMF")
    }

    #[test]
    fn rebuilds_brushes_with_correct_volume_and_orientation() {
        let d = decompile(&sample(21, false, false, false), "testmap").unwrap();
        assert_eq!(d.stats.solids, 3);
        let v = parse(&d);
        let bs = v.brushes();
        assert_eq!(bs.len(), 2, "two world brushes (the third belongs to the entity)");
        for b in &bs {
            assert_eq!(b.geo.faces, 6);
        }
        // 64^3 cube and 64x64x16 slab; sign/winding mistakes make build_geo come out empty
        let vols: Vec<f64> = bs.iter().map(|b| b.geo.volume).collect();
        assert!(vols.iter().any(|v| (v - 262_144.0).abs() < 50.0), "{vols:?}");
        assert!(vols.iter().any(|v| (v - 65_536.0).abs() < 50.0), "{vols:?}");
        assert_eq!(v.skyname().as_deref(), Some("sky_day01"));
    }

    #[test]
    fn falls_back_when_planes_face_inward() {
        let d = decompile(&sample(21, true, false, false), "testmap").unwrap();
        let v = parse(&d);
        assert_eq!(v.brushes().len(), 2);
        assert!((v.brushes()[0].geo.volume - 262_144.0).abs() < 50.0);
    }

    #[test]
    fn reads_both_leaf_layouts() {
        for ver in [19, 20, 21] {
            let d = decompile(&sample(ver, false, false, false), "testmap").unwrap();
            assert_eq!(d.stats.solids, 3, "version {ver}");
        }
    }

    #[test]
    fn texture_axes_and_material_names() {
        let d = decompile(&sample(21, false, false, false), "testmap").unwrap();
        assert!(d.vmf.contains("\"uaxis\" \"[1 0 0 8] 0.25\""), "{}", d.vmf);
        assert!(d.vmf.contains("\"vaxis\" \"[0 -1 0 16] 0.5\""), "{}", d.vmf);
        assert!(d.vmf.contains("\"material\" \"DEV/DEV_WALL\""));
        // cubemap-patched copy is mapped back to the real material
        assert!(d.vmf.contains("\"material\" \"metal/panel\""), "{}", d.vmf);
        assert!(!d.vmf.contains("-12_340_56"));
        // texinfo 2 -> nodraw
        assert!(d.vmf.contains("\"material\" \"TOOLS/TOOLSNODRAW\""));
    }

    #[test]
    fn material_fix_only_touches_patched_names() {
        assert_eq!(fix_material("maps/kz_a/glass/win_1_2_3", "kz_a"), "glass/win");
        assert_eq!(fix_material("maps/kz_a/glass/win_1_2", "kz_a"), "maps/kz_a/glass/win_1_2");
        assert_eq!(fix_material("maps/other/glass/win_1_2_3", "kz_a"), "maps/other/glass/win_1_2_3");
        assert_eq!(fix_material("DEV\\DEV_WALL", "kz_a"), "DEV/DEV_WALL");
    }

    #[test]
    fn entities_outputs_and_brush_models() {
        let d = decompile(&sample(21, false, false, false), "testmap").unwrap();
        let v = parse(&d);
        let ents: Vec<_> = v.roots.iter().filter(|n| n.name == "entity").collect();
        let button = ents.iter().find(|e| e.get("classname") == Some("func_button")).expect("func_button kept");
        assert_eq!(button.kids("solid").count(), 1, "its brush model was rebuilt");
        assert!(button.get("model").is_none(), "*N reference removed");
        let conn = button.kids("connections").next().expect("outputs became connections");
        assert_eq!(conn.get("OnPressed"), Some("door,Open,,0,-1"));
        assert!(ents.iter().all(|e| e.get("classname") != Some("func_areaportal")), "empty brush entity dropped");
        assert_eq!(d.stats.dropped, 1);
        assert_eq!(v.spawns().len(), 1);
    }

    #[test]
    fn displacement_is_rebuilt() {
        let d = decompile(&sample(21, false, true, false), "testmap").unwrap();
        assert_eq!(d.stats.displacements, 1);
        let v = parse(&d);
        let disp = v.brushes().into_iter().find(|b| b.disp).expect("displacement brush rebuilt");
        assert_eq!(disp.geo.faces, 6, "valid closed slab");
        assert!((disp.geo.volume - 64.0 * 64.0 * DISP_THICKNESS).abs() < 50.0, "{}", disp.geo.volume);
        assert_eq!(disp.materials.iter().filter(|m| m.eq_ignore_ascii_case("TOOLS/TOOLSNODRAW")).count(), 5, "{:?}", disp.materials);
        let w = v.roots.iter().find(|n| n.name == "world").unwrap();
        let side = w.kids("solid").flat_map(|s| s.kids("side")).find(|s| s.kids("dispinfo").next().is_some()).unwrap();
        let di = side.kids("dispinfo").next().unwrap();
        assert_eq!(di.get("power"), Some("2"));
        assert_eq!(di.get("startposition"), Some("[300 64 16]"));
        let rows = di.kids("distances").next().unwrap();
        assert_eq!(rows.props.len(), 5, "(2^2)+1 rows");
        assert_eq!(rows.get("row1").unwrap().split_whitespace().count(), 5);
        // dist = 8 * (index % 3): row0 = 0 8 16 0 8
        assert_eq!(rows.get("row0"), Some("0 8 16 0 8"));
        assert_eq!(di.kids("triangle_tags").next().unwrap().props.len(), 4);
    }

    #[test]
    fn static_props_become_prop_static() {
        let d = decompile(&sample(21, false, false, true), "testmap").unwrap();
        assert_eq!(d.stats.props, 1);
        let v = parse(&d);
        let p = v.roots.iter().find(|n| n.get("classname") == Some("prop_static")).unwrap();
        assert_eq!(p.get("model"), Some("models/props/crate01.mdl"));
        assert_eq!(p.get("origin"), Some("100 200 300"));
        assert_eq!(p.get("angles"), Some("0 90 0"));
        assert_eq!(p.get("skin"), Some("2"));
        assert_eq!(p.get("solid"), Some("6"));
        assert_eq!(p.get("fademaxdist"), Some("512"));
    }

    #[test]
    fn ids_are_unique() {
        let d = decompile(&sample(21, false, true, true), "testmap").unwrap();
        let mut seen = HashSet::new();
        for l in d.vmf.lines() {
            let t = l.trim();
            if let Some(rest) = t.strip_prefix("\"id\" \"") {
                assert!(seen.insert(rest.trim_end_matches('"').to_string()), "duplicate id in {t}");
            }
        }
        assert!(seen.len() > 10);
    }

    #[test]
    fn rejects_bad_input_with_readable_errors() {
        assert!(decompile(b"nope", "x").unwrap_err().contains("not a Source 1 BSP"));
        let mut b = sample(21, false, false, false);
        b[4..8].copy_from_slice(&29i32.to_le_bytes());
        assert!(decompile(&b, "x").unwrap_err().contains("unsupported BSP version 29"));
        // an LZMA-compressed lump must produce the friendly message, not a panic
        let mut c = sample(21, false, false, false);
        let o = 8 + 1 * 16 + 12;
        c[o..o + 4].copy_from_slice(&1234i32.to_le_bytes());
        assert!(decompile(&c, "x").unwrap_err().contains("LZMA"));
    }
}
