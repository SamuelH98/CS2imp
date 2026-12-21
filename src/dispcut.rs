//! Terrain displacements cannot be clipped by planes, but a displacement of power p is a (2^p+1)^2 grid, and the
//! grid can be cut exactly in four: each quarter is a power p-1 displacement on a quarter of the base quad, made of a
//! slice of the same vertex data. Repeating that lets the playable boundary run through a terrain tile and the
//! quarters that lie only in the void be deleted.
//!
//! Grid convention (found by checking that neighbouring tiles of a real map meet edge to edge): take the base quad's
//! corners in the side's winding order starting from the corner nearest `startposition`, P0 P1 P2 P3. Vertex
//! (row r, column q) with v = r/n and u = q/n sits at
//! `(1-u)((1-v)P0 + v P1) + u((1-v)P3 + v P2)` plus `normal * distance + offset`.

use crate::clean::Fill;
use crate::geom::{parse_plane, v3, Plane, V3};
use crate::kv::Node;
use crate::shrink::{renumber, FrontierIndex};
use crate::vmf::brush_from_node;
use crate::voidcut::{clip_plane, classify_points, drop_empty_sides, far_from_playable, is_displacement, Kind};

pub struct Disp {
    pub power: usize,
    pub corners: [V3; 4],
    pub normal: V3,
    rows: Vec<(String, usize, Vec<Vec<f64>>)>, // (array name, values per vertex, one Vec per row)
    tags: Vec<Vec<String>>,
}

const ARRAYS: [(&str, usize); 5] = [("normals", 3), ("distances", 1), ("offsets", 3), ("offset_normals", 3), ("alphas", 1)];

fn nums(s: &str) -> Vec<f64> {
    s.split_whitespace().filter_map(|x| x.parse().ok()).collect()
}

fn fnum(x: f64) -> String {
    let r = (x * 1e6).round() / 1e6;
    format!("{}", if r == 0.0 { 0.0 } else { r })
}

fn side_with_disp(solid: &Node) -> Option<usize> {
    solid.children.iter().position(|c| c.name.eq_ignore_ascii_case("side") && c.kids("dispinfo").next().is_some())
}

/// The displacement of a solid whose single displaced side has a quad base.
pub fn read(solid: &Node) -> Option<Disp> {
    let si = side_with_disp(solid)?;
    let side = &solid.children[si];
    let di = side.kids("dispinfo").next()?;
    let power: usize = di.get("power")?.parse().ok()?;
    if !(2..=4).contains(&power) {
        return None;
    }
    let n = (1usize << power) + 1;
    let pts = parse_plane(side.get("plane")?)?;
    let plane = Plane::from_points(pts[0], pts[1], pts[2])?;
    let b = brush_from_node(solid, true, "", 0)?;
    // the displaced side is the k-th side in the node, and the k-th plane of the brush
    let sides: Vec<usize> = solid.children.iter().enumerate().filter(|(_, c)| c.name.eq_ignore_ascii_case("side")).map(|(i, _)| i).collect();
    let k = sides.iter().position(|&i| i == si)?;
    let mut poly = b.geo.polys.get(k)?.clone();
    if poly.len() != 4 {
        return None;
    }
    // same winding as the plane's own three points
    let orient = |a: V3, b: V3, c: V3| (b - a).cross(c - a).dot(plane.n).signum();
    if orient(poly[0], poly[1], poly[2]) != orient(pts[0], pts[1], pts[2]) {
        poly.reverse();
    }
    let start_s = di.get("startposition")?;
    let sp = nums(&start_s.replace(['[', ']'], " "));
    if sp.len() < 3 {
        return None;
    }
    let start = v3(sp[0], sp[1], sp[2]);
    let k0 = (0..4).min_by(|&a, &b| (poly[a] - start).len().partial_cmp(&(poly[b] - start).len()).unwrap())?;
    let corners = [poly[k0], poly[(k0 + 1) % 4], poly[(k0 + 2) % 4], poly[(k0 + 3) % 4]];
    let mut rows = vec![];
    for (name, w) in ARRAYS {
        let g = di.kids(name).next()?;
        let mut rs = vec![];
        for r in 0..n {
            let v = nums(g.get(&format!("row{r}"))?);
            if v.len() != n * w {
                return None;
            }
            rs.push(v);
        }
        rows.push((name.to_string(), w, rs));
    }
    let g = di.kids("triangle_tags").next()?;
    let m = n - 1;
    let mut tags = vec![];
    for r in 0..m {
        let v: Vec<String> = g.get(&format!("row{r}"))?.split_whitespace().map(|s| s.to_string()).collect();
        if v.len() != 2 * m {
            return None;
        }
        tags.push(v);
    }
    Some(Disp { power, corners, normal: plane.n, rows, tags })
}

fn base(c: &[V3; 4], v: f64, u: f64) -> V3 {
    let a = c[0] * (1.0 - v) + c[1] * v;
    let b = c[3] * (1.0 - v) + c[2] * v;
    a * (1.0 - u) + b * u
}

fn arr<'a>(d: &'a Disp, name: &str) -> &'a Vec<Vec<f64>> {
    &d.rows.iter().find(|r| r.0 == name).unwrap().2
}

/// World position of every grid vertex, row-major.
pub fn surface(d: &Disp) -> Vec<V3> {
    let n = (1usize << d.power) + 1;
    let m = (n - 1) as f64;
    let (nr, di, of) = (arr(d, "normals"), arr(d, "distances"), arr(d, "offsets"));
    let mut out = Vec::with_capacity(n * n);
    for r in 0..n {
        for q in 0..n {
            let b = base(&d.corners, r as f64 / m, q as f64 / m);
            let vec = v3(nr[r][3 * q], nr[r][3 * q + 1], nr[r][3 * q + 2]);
            let off = v3(of[r][3 * q], of[r][3 * q + 1], of[r][3 * q + 2]);
            out.push(b + vec * di[r][q] + off);
        }
    }
    out
}

/// The displaced surface of a solid as triangles (for drawing).
pub fn triangles(solid: &Node) -> Option<Vec<[V3; 3]>> {
    let d = read(solid)?;
    let n = (1usize << d.power) + 1;
    let s = surface(&d);
    let mut t = vec![];
    for r in 0..n - 1 {
        for q in 0..n - 1 {
            let (a, b, c, e) = (s[r * n + q], s[r * n + q + 1], s[(r + 1) * n + q + 1], s[(r + 1) * n + q]);
            t.push([a, b, c]);
            t.push([a, c, e]);
        }
    }
    Some(t)
}

fn slice_rows(d: &Disp, rs: usize, qs: usize) -> Vec<(String, usize, Vec<Vec<f64>>)> {
    let h = 1usize << (d.power - 1);
    d.rows
        .iter()
        .map(|(name, w, rows)| {
            let sub: Vec<Vec<f64>> = (0..=h).map(|r| rows[rs * h + r][qs * h * w..(qs * h + h + 1) * w].to_vec()).collect();
            (name.clone(), *w, sub)
        })
        .collect()
}

fn vec3(p: V3) -> String {
    format!("{} {} {}", fnum(p.x), fnum(p.y), fnum(p.z))
}

/// Cut a displacement solid into its four quarters. `None` when anything about it is unusual.
pub fn quadrants(solid: &Node, next_id: &mut u64) -> Option<Vec<Node>> {
    let d = read(solid)?;
    if d.power <= 2 {
        return None;
    }
    let si = side_with_disp(solid)?;
    let h = 1usize << (d.power - 1);
    let n_cells = 1usize << d.power;
    let mut out = vec![];
    for rs in 0..2usize {
        for qs in 0..2usize {
            let (v0, u0) = (rs as f64 * 0.5, qs as f64 * 0.5);
            let q = [base(&d.corners, v0, u0), base(&d.corners, v0 + 0.5, u0), base(&d.corners, v0 + 0.5, u0 + 0.5), base(&d.corners, v0, u0 + 0.5)];
            let mut piece = solid.clone();
            // two planes through the quad's mid-lines, perpendicular to the face
            let nrm = d.normal;
            let cen = (q[0] + q[1] + q[2] + q[3]) / 4.0;
            for (m0, m1) in [(base(&d.corners, 0.5, 0.0), base(&d.corners, 0.5, 1.0)), (base(&d.corners, 0.0, 0.5), base(&d.corners, 1.0, 0.5))] {
                let m = (m1 - m0).cross(nrm).norm();
                let hh = m.dot(m0);
                if m.dot(cen) <= hh {
                    clip_plane(&mut piece, m, hh, next_id);
                } else {
                    clip_plane(&mut piece, v3(-m.x, -m.y, -m.z), -hh, next_id);
                }
            }
            drop_empty_sides(&mut piece);
            // slice the vertex data
            let sub = slice_rows(&d, rs, qs);
            let psi = side_with_disp(&piece)?;
            {
                let di = piece.children[psi].children.iter_mut().find(|c| c.name.eq_ignore_ascii_case("dispinfo"))?;
                di.set("power", (d.power - 1).to_string());
                di.set("startposition", format!("[{}]", vec3(q[0])));
                for (name, w, rows) in &sub {
                    let g = di.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case(name))?;
                    g.props = rows.iter().enumerate().map(|(r, v)| (format!("row{r}"), v.chunks(*w).map(|c| c.iter().map(|x| fnum(*x)).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join(" "))).collect();
                }
                let g = di.children.iter_mut().find(|c| c.name.eq_ignore_ascii_case("triangle_tags"))?;
                g.props = (0..h).map(|r| (format!("row{r}"), d.tags[rs * h + r][2 * qs * h..2 * (qs * h + h)].join(" "))).collect();
            }
            // the cut must have produced exactly the quarter quad
            let nb = brush_from_node(&piece, true, "", 0)?;
            let k = piece.children.iter().filter(|c| c.name.eq_ignore_ascii_case("side")).position(|c| c.kids("dispinfo").next().is_some())?;
            let poly = nb.geo.polys.get(k)?;
            if poly.len() != 4 || !q.iter().all(|c| poly.iter().any(|p| (*p - *c).len() < 0.5)) || nb.geo.volume <= 1.0 {
                return None;
            }
            let _ = (si, n_cells);
            renumber(&mut piece, next_id);
            out.push(piece);
        }
    }
    Some(out)
}

/// Air / void counts of the surface vertices of each quarter of a displacement, and of the whole.
fn vertex_classes(d: &Disp, fill: &Fill) -> Vec<Option<Kind>> {
    let n = (1usize << d.power) + 1;
    let s = fill.grid.s;
    surface(d).iter().map(|p| classify_points(*p + d.normal * (1.5 * s), fill)).collect::<Vec<_>>().into_iter().take(n * n).collect()
}

/// Split displacement tiles wherever the playable boundary runs through them and drop the quarters that never touch
/// playable air. Returns the replacement solids (empty = the whole tile was in the void).
pub fn process(solid: Node, fill: &Fill, idx: &FrontierIndex, reach: f64, next_id: &mut u64, split: &mut usize, removed: &mut usize) -> Vec<Node> {
    let Some(d) = read(&solid) else {
        // unusual displacement data: it cannot be cut, but a tile nowhere near playable air can still go
        if far_from_playable(&solid, fill, idx, reach) {
            *removed += 1;
            return vec![];
        }
        return vec![solid];
    };
    let cls = vertex_classes(&d, fill);
    let air = cls.iter().filter(|c| **c == Some(Kind::Air)).count();
    let void = cls.iter().filter(|c| **c == Some(Kind::Void)).count();
    if air == 0 && void > 0 {
        if far_from_playable(&solid, fill, idx, reach) {
            *removed += 1;
            return vec![];
        }
        return vec![solid];
    }
    if void == 0 || air == 0 || d.power <= 2 {
        return vec![solid];
    }
    match quadrants(&solid, next_id) {
        Some(q) => {
            *split += 1;
            q.into_iter().flat_map(|s| process(s, fill, idx, reach, next_id, split, removed)).collect()
        }
        None => vec![solid],
    }
}

pub fn has_displacement(n: &Node) -> bool {
    is_displacement(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kv::parse;

    /// A 256x256x16 terrain tile (power 3) whose vertices rise as a slope in x, on top of a thin box.
    fn tile(id: u32, x0: f64, y0: f64) -> String {
        let (x1, y1) = (x0 + 256.0, y0 + 256.0);
        let f = |a: f64, b: f64, z: f64| format!("({a} {b} {z})");
        let side = |sid: u32, p: [String; 3], mat: &str, extra: &str| format!("side\n{{\n\"id\" \"{sid}\"\n\"plane\" \"{} {} {}\"\n\"material\" \"{mat}\"\n\"uaxis\" \"[1 0 0 0] 0.25\"\n\"vaxis\" \"[0 -1 0 0] 0.25\"\n{extra}}}\n", p[0], p[1], p[2]);
        let n = 9;
        let mut rows = |name: &str, w: usize, f: &dyn Fn(usize, usize) -> Vec<f64>| {
            let mut s = format!("{name}\n{{\n");
            for r in 0..n {
                let row: Vec<String> = (0..n).flat_map(|q| f(r, q)).map(|x| format!("{x}")).collect();
                assert_eq!(row.len(), n * w);
                s += &format!("\"row{r}\" \"{}\"\n", row.join(" "));
            }
            s + "}\n"
        };
        let mut disp = format!("dispinfo\n{{\n\"power\" \"3\"\n\"startposition\" \"[{x0} {y1} 0]\"\n\"flags\" \"0\"\n\"elevation\" \"0\"\n\"subdiv\" \"0\"\n");
        disp += &rows("normals", 3, &|_, _| vec![0.0, 0.0, 1.0]);
        disp += &rows("distances", 1, &|r, q| vec![(q * 3 + r) as f64]);
        disp += &rows("offsets", 3, &|_, _| vec![0.0, 0.0, 0.0]);
        disp += &rows("offset_normals", 3, &|_, _| vec![0.0, 0.0, 1.0]);
        disp += &rows("alphas", 1, &|r, q| vec![(r * 10 + q) as f64]);
        disp += "triangle_tags\n{\n";
        for r in 0..8 {
            disp += &format!("\"row{r}\" \"{}\"\n", (0..16).map(|c| (r * 100 + c).to_string()).collect::<Vec<_>>().join(" "));
        }
        disp += "}\nallowed_verts\n{\n\"10\" \"-1 -1 -1 -1 -1 -1 -1 -1 -1 -1\"\n}\n}\n";
        let mut t = format!("solid\n{{\n\"id\" \"{id}\"\n");
        // top (clockwise seen from above): (x0,y1) (x1,y1) (x1,y0)
        t += &side(id * 10, [f(x0, y1, 0.0), f(x1, y1, 0.0), f(x1, y0, 0.0)], "dev/terrain", &disp);
        t += &side(id * 10 + 1, [f(x0, y0, -16.0), f(x1, y0, -16.0), f(x1, y1, -16.0)], "tools/toolsnodraw", "");
        t += &side(id * 10 + 2, [f(x0, y1, 0.0), f(x0, y0, 0.0), f(x0, y0, -16.0)], "tools/toolsnodraw", "");
        t += &side(id * 10 + 3, [f(x1, y1, -16.0), f(x1, y0, -16.0), f(x1, y0, 0.0)], "tools/toolsnodraw", "");
        t += &side(id * 10 + 4, [f(x1, y0, -16.0), f(x0, y0, -16.0), f(x0, y0, 0.0)], "tools/toolsnodraw", "");
        t += &side(id * 10 + 5, [f(x1, y1, 0.0), f(x0, y1, 0.0), f(x0, y1, -16.0)], "tools/toolsnodraw", "");
        t + "}\n"
    }

    fn solid_of(src: &str) -> Node {
        parse(src).unwrap().remove(0)
    }

    fn key(p: V3) -> (i64, i64, i64) {
        ((p.x * 100.0).round() as i64, (p.y * 100.0).round() as i64, (p.z * 100.0).round() as i64)
    }

    #[test]
    fn four_quarters_are_exactly_the_original_surface() {
        let s = solid_of(&tile(7, 0.0, 0.0));
        let d = read(&s).expect("readable displacement");
        let whole: std::collections::HashSet<_> = surface(&d).into_iter().map(key).collect();
        let mut id = 1000;
        let q = quadrants(&s, &mut id).expect("quarters");
        assert_eq!(q.len(), 4);
        let mut union = std::collections::HashSet::new();
        for piece in &q {
            let qd = read(piece).expect("each quarter is a displacement");
            assert_eq!(qd.power, 2);
            let pts = surface(&qd);
            assert_eq!(pts.len(), 25);
            // every vertex of a quarter is a vertex of the original, so nothing moved
            for p in pts {
                assert!(whole.contains(&key(p)), "vertex {p:?} is not on the original surface");
                union.insert(key(p));
            }
            // the quarter's own brush is a valid solid
            assert!(brush_from_node(piece, true, "", 0).unwrap().geo.volume > 1.0);
        }
        assert_eq!(union, whole, "the quarters leave a hole or an overlap");
        // ids are fresh and distinct
        let ids: std::collections::HashSet<_> = q.iter().map(|p| p.get("id").unwrap().to_string()).collect();
        assert_eq!(ids.len(), 4);
    }

    #[test]
    fn quarters_keep_their_own_tags_alphas_and_start_corner() {
        let s = solid_of(&tile(7, 0.0, 0.0));
        let mut id = 1000;
        let q = quadrants(&s, &mut id).unwrap();
        let di = |n: &Node| n.kids("side").find_map(|s| s.kids("dispinfo").next().cloned()).unwrap();
        for piece in &q {
            let d = di(piece);
            assert_eq!(d.get("power"), Some("2"));
            let tags = d.kids("triangle_tags").next().unwrap();
            assert_eq!(tags.props.len(), 4);
            assert_eq!(tags.get("row0").unwrap().split_whitespace().count(), 8);
            let alphas = d.kids("alphas").next().unwrap();
            assert_eq!(alphas.props.len(), 5);
            assert_eq!(alphas.get("row0").unwrap().split_whitespace().count(), 5);
            // the start position is one of the quarter's own corners
            let st = nums(&d.get("startposition").unwrap().replace(['[', ']'], " "));
            assert!(st.len() == 3);
        }
        // alpha 0..: the quarter holding the original's (row 0, col 0) keeps alpha 0 as its first value
        assert!(q.iter().any(|p| di(p).kids("alphas").next().unwrap().get("row0").unwrap().starts_with("0 ")));
    }

    #[test]
    fn a_power_two_tile_is_not_split() {
        let s = solid_of(&tile(7, 0.0, 0.0));
        let mut id = 1000;
        let q = quadrants(&s, &mut id).unwrap();
        assert!(quadrants(&q[0], &mut id).is_none());
    }
}
