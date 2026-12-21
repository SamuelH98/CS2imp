//! Last check before Valve's importer sees a VMF. `source1import.exe` builds a polygon for every brush side and
//! reads it without checking that one exists, so a flat brush (a sliver left over from cutting) or a side that
//! bounds nothing ends the whole import with an access violation.

use crate::geom::{build_geo, parse_plane, BrushGeo, Plane};
use crate::kv::Node;

/// A brush thinner than this in any face direction is not a solid (units).
pub const MIN_THICKNESS: f64 = 0.1;
/// A side whose polygon is narrower than this has no usable polygon (units).
const MIN_FACE_WIDTH: f64 = 0.1;

#[derive(Default, Debug)]
pub struct SanitizeReport {
    pub brushes_removed: usize,
    pub sides_removed: usize,
    pub entities_removed: usize,
}

/// Width of a polygon: twice its area over its longest diagonal.
fn face_width(poly: &[crate::geom::V3]) -> f64 {
    let longest = poly.iter().flat_map(|a| poly.iter().map(move |b| (*a - *b).len())).fold(0.0, f64::max);
    if longest <= 0.0 { 0.0 } else { 2.0 * crate::geom::area(poly) / longest }
}

fn has_face(g: &BrushGeo, i: usize) -> bool {
    g.polys.get(i).map_or(false, |p| p.len() >= 3 && face_width(p) >= MIN_FACE_WIDTH)
}

/// At least a tetrahedron, and no thinner than [`MIN_THICKNESS`] measured from any of its faces.
pub fn is_solid(planes: &[Plane], g: &BrushGeo) -> bool {
    g.faces >= 4
        && planes.iter().enumerate().filter(|(i, _)| has_face(g, *i)).all(|(_, pl)| {
            g.verts.iter().map(|v| -pl.dist(*v)).fold(0.0, f64::max) >= MIN_THICKNESS
        })
}

fn side_plane(side: &Node) -> Option<Plane> {
    let p = parse_plane(side.get("plane")?)?;
    Plane::from_points(p[0], p[1], p[2])
}

/// Remove the sides of one solid that have no polygon. `false` when the solid itself has to go.
fn fix_solid(solid: &mut Node, sides_removed: &mut usize) -> bool {
    // displacements are never cut, and dropping one of their sides would lose terrain
    if solid.kids("side").any(|s| s.kids("dispinfo").next().is_some()) {
        return true;
    }
    let mut removed = 0;
    loop {
        let planes: Vec<Option<Plane>> = solid.kids("side").map(side_plane).collect();
        let valid: Vec<Plane> = planes.iter().flatten().copied().collect();
        if valid.len() < 4 {
            return false;
        }
        let geo = build_geo(&valid);
        if !is_solid(&valid, &geo) {
            return false;
        }
        // which sides (in node order) to keep: those with a plane and a polygon, one per distinct plane
        let mut next = 0;
        let mut kept: Vec<Plane> = vec![];
        let keep: Vec<bool> = planes
            .iter()
            .map(|p| {
                let Some(p) = p else { return false };
                let i = next;
                next += 1;
                let twin = kept.iter().any(|k| k.n.dot(p.n) > 0.999999 && (k.d - p.d).abs() < MIN_FACE_WIDTH);
                let ok = !twin && has_face(&geo, i);
                if ok {
                    kept.push(*p);
                }
                ok
            })
            .collect();
        if keep.iter().all(|k| *k) {
            break;
        }
        let mut it = keep.into_iter();
        solid.children.retain(|c| {
            if !c.name.eq_ignore_ascii_case("side") {
                return true;
            }
            let k = it.next().unwrap_or(true);
            removed += usize::from(!k);
            k
        });
    }
    *sides_removed += removed;
    true
}

fn walk(node: &mut Node, rep: &mut SanitizeReport) {
    node.children.retain_mut(|c| {
        if c.name.eq_ignore_ascii_case("solid") {
            let keep = fix_solid(c, &mut rep.sides_removed);
            rep.brushes_removed += usize::from(!keep);
            return keep;
        }
        let had = c.kids("solid").next().is_some();
        walk(c, rep);
        let emptied = emptied_brush_entity(c, had);
        rep.entities_removed += usize::from(emptied);
        !emptied
    });
}

/// A brush entity whose brushes are all gone has neither shape nor position.
fn emptied_brush_entity(n: &Node, had_solids: bool) -> bool {
    had_solids && n.name.eq_ignore_ascii_case("entity") && n.kids("solid").next().is_none() && n.get("origin").is_none()
}

/// Make every brush in the map one the importer can build.
pub fn run(roots: &mut Vec<Node>) -> SanitizeReport {
    let mut rep = SanitizeReport::default();
    roots.retain_mut(|r| {
        let had = r.kids("solid").next().is_some();
        walk(r, &mut rep);
        let emptied = emptied_brush_entity(r, had);
        rep.entities_removed += usize::from(emptied);
        !emptied
    });
    rep
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vmf::{brush_from_node, Vmf};

    fn solid(planes: &[&str]) -> String {
        let sides: String = planes.iter().map(|p| format!("side {{ \"plane\" \"{p}\" \"material\" \"X\" }}\n")).collect();
        format!("solid {{ \"id\" \"1\"\n{sides}}}\n")
    }

    /// Solid 38967 of kz_redemption_csgo, the one source1import crashed on: 0.001 units thick.
    const CRASHER: [&str; 6] = [
        "(-4512.0001 592.0001 -128) (-1823.9999 592.0001 -128) (-1823.9999 -2048.0001 -128)",
        "(0 0 -152.0002) (64 0 -152.0002) (0 64 -152.0002)",
        "(0 -1123.249 0) (0 -1123.249 64) (64 -1123.249 0)",
        "(-1700.718 1700.7143 0) (-1700.718 1700.7143 64) (-1745.9728 1655.4594 0)",
        "(-2394.6447 -2394.65 0) (-2394.6447 -2394.65 64) (-2349.3898 -2439.9048 0)",
        "(-2394.6443 -2394.6496 0) (-2394.6443 -2394.6496 64) (-2439.8991 -2349.3948 0)",
    ];

    const CUBE: [&str; 6] = [
        "(0 64 64) (64 64 64) (64 0 64)",
        "(0 0 0) (64 0 0) (64 64 0)",
        "(0 64 64) (0 0 64) (0 0 0)",
        "(64 64 0) (64 0 0) (64 0 64)",
        "(64 0 0) (0 0 0) (0 0 64)",
        "(64 64 64) (0 64 64) (0 64 0)",
    ];

    fn world(solids: &str) -> Vmf {
        Vmf::parse(&format!("world {{ \"id\" \"1\"\n{solids}}}\n")).unwrap()
    }

    #[test]
    fn the_brush_that_crashed_the_importer_is_removed() {
        let mut v = world(&solid(&CRASHER));
        assert_eq!(run(&mut v.roots).brushes_removed, 1);
        assert_eq!(v.roots[0].kids("solid").count(), 0);
    }

    #[test]
    fn a_good_brush_is_left_exactly_as_it_was() {
        let mut v = world(&solid(&CUBE));
        let before = v.to_text();
        let r = run(&mut v.roots);
        assert_eq!((r.brushes_removed, r.sides_removed, r.entities_removed), (0, 0, 0));
        assert_eq!(v.to_text(), before);
    }

    #[test]
    fn sides_that_bound_nothing_are_dropped_and_the_brush_stays() {
        let outside = "(0 64 128) (64 64 128) (64 0 128)";
        let collinear = "(0 0 0) (1 0 0) (2 0 0)";
        let mut p = vec![outside, collinear];
        p.extend(CUBE);
        p.push(CUBE[0]);
        let mut v = world(&solid(&p));
        assert_eq!(run(&mut v.roots).sides_removed, 3);
        let s = v.roots[0].kids("solid").next().unwrap();
        let b = brush_from_node(s, true, "", 0).unwrap();
        assert_eq!((b.planes.len(), b.geo.faces), (6, 6));
    }

    #[test]
    fn a_brush_entity_left_without_brushes_is_removed_too() {
        let text = format!("entity {{ \"classname\" \"func_detail\"\n{}}}\n", solid(&CRASHER));
        let mut v = Vmf::parse(&text).unwrap();
        assert_eq!(run(&mut v.roots).entities_removed, 1);
        assert!(v.roots.is_empty());
    }
}
