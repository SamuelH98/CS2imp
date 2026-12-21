//! Vis / non-vis split for Valve's importer.
//!
//! In Source 1, world brushes split the map's vis leaves ("vis contributors"); `func_detail` brushes do not.
//! When both sit in the same VMF the importer finds non-vis brushes lying on top of vis brushes and gives up merging
//! their faces. Instead of merging meshes ourselves afterwards (Hammer and the compiler do not like hand-merged
//! faces), this module takes the non-vis brushes out of the main VMF so the importer sees the vis world on its own
//! and merges it as it normally would. The detail brushes are imported *later*, in a second importer run, as
//! `<map>_detail`.
//!
//! Only plain `func_detail` entities move: anything with a targetname or connections stays where it is, because
//! entity names and I/O are local to one map file.

use crate::kv::Node;
use crate::vmf::Vmf;

pub struct DetailSplit {
    pub detail: Vmf,
    pub entities: usize,
    pub solids: usize,
}

fn is_plain_detail(n: &Node) -> bool {
    n.name.eq_ignore_ascii_case("entity")
        && n.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("func_detail"))
        && n.get("targetname").map_or(true, |t| t.trim().is_empty())
        && n.kids("connections").next().is_none()
        && n.kids("solid").next().is_some()
}

/// Move every plain `func_detail` out of `vmf`. `None` when there is nothing to move.
pub fn split_detail(vmf: &mut Vmf) -> Option<DetailSplit> {
    if !vmf.roots.iter().any(is_plain_detail) {
        return None;
    }
    let all = std::mem::take(&mut vmf.roots);
    let (mut keep, mut moved) = (Vec::new(), Vec::new());
    let mut version = None;
    let mut world = None;
    for n in all {
        if n.name.eq_ignore_ascii_case("versioninfo") {
            version = Some(n.clone());
        }
        if n.name.eq_ignore_ascii_case("world") {
            let mut w = Node::new("world");
            w.props = n.props.clone();
            world = Some(w);
        }
        if is_plain_detail(&n) {
            moved.push(n);
        } else {
            keep.push(n);
        }
    }
    vmf.roots = keep;
    let solids = moved.iter().map(|e| e.kids("solid").count()).sum();
    let entities = moved.len();
    let mut roots = Vec::new();
    roots.extend(version);
    roots.push(world.unwrap_or_else(|| Node::new("world")));
    roots.extend(moved);
    Some(DetailSplit { detail: Vmf { roots }, entities, solids })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOLID: &str = "solid { \"id\" \"1\" side { \"id\" \"1\" \"plane\" \"(0 0 0) (0 1 0) (1 0 0)\" \"material\" \"DEV/DEV_MEASUREWALL01A\" } }";

    fn vmf() -> Vmf {
        Vmf::parse(&format!(
            "versioninfo {{ \"mapversion\" \"1\" }}\nworld {{ \"id\" \"1\" \"classname\" \"worldspawn\" \"skyname\" \"sky_day01_01\" {SOLID} }}\n\
             entity {{ \"id\" \"2\" \"classname\" \"func_detail\" {SOLID} }}\n\
             entity {{ \"id\" \"3\" \"classname\" \"func_detail\" \"targetname\" \"named\" {SOLID} }}\n\
             entity {{ \"id\" \"4\" \"classname\" \"func_detail\" {SOLID} connections {{ \"OnUser1\" \"x,Kill,,0,-1\" }} }}\n\
             entity {{ \"id\" \"5\" \"classname\" \"func_brush\" {SOLID} }}\n\
             entity {{ \"id\" \"6\" \"classname\" \"info_player_start\" \"origin\" \"0 0 0\" }}\n"
        ))
        .unwrap()
    }

    #[test]
    fn plain_detail_moves_and_everything_else_stays() {
        let mut v = vmf();
        let s = split_detail(&mut v).expect("a plain func_detail exists");
        assert_eq!((s.entities, s.solids), (1, 1));
        let ids = |v: &Vmf| v.roots.iter().filter(|n| n.name == "entity").map(|n| n.get("id").unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(&v), ["3", "4", "5", "6"]);
        assert_eq!(ids(&s.detail), ["2"]);
        // world solids stay in the main map; the detail map gets an empty world with the same properties
        let w = |v: &Vmf| v.roots.iter().find(|n| n.name == "world").unwrap().kids("solid").count();
        assert_eq!((w(&v), w(&s.detail)), (1, 0));
        assert_eq!(s.detail.roots.iter().find(|n| n.name == "world").unwrap().get("skyname"), Some("sky_day01_01"));
        assert!(s.detail.roots.iter().any(|n| n.name == "versioninfo"));
        // both halves still parse after being written
        assert!(Vmf::parse(&s.detail.to_text()).is_ok() && Vmf::parse(&v.to_text()).is_ok());
    }

    #[test]
    fn nothing_to_move_means_none_and_no_change() {
        let mut v = Vmf::parse("world { \"id\" \"1\" }\nentity { \"id\" \"2\" \"classname\" \"info_player_start\" }").unwrap();
        let before = v.to_text();
        assert!(split_detail(&mut v).is_none());
        assert_eq!(v.to_text(), before);
    }
}
