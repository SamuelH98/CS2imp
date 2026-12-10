//! Typed view over a VMF document.

use crate::geom::{build_geo, parse_plane, v3, BrushGeo, Plane, V3};
use crate::kv::{self, Node};
use std::collections::HashSet;

pub const NODRAW: &str = "tools/toolsnodraw";

/// Player spawn classes of the other Source 1 games cs2imp reads maps from: Left 4 Dead (2) survivor start
/// points / rescue closets / infected spawns, and Portal 2 co-op. Exact class names (not prefixes).
const OTHER_GAME_SPAWNS: &[&str] = &["info_survivor_position", "info_survivor_rescue", "info_zombie_spawn", "info_coop_spawn"];

/// Tool materials that never block movement or air for the purposes of flood fill.
const NON_BLOCKING: &[&str] = &[
    "tools/toolsclip",
    "tools/toolsplayerclip",
    "tools/toolsnpcclip",
    "tools/toolstrigger",
    "tools/toolsareaportal",
    "tools/toolshint",
    "tools/toolsskip",
    "tools/toolsoccluder",
    "tools/toolsfog",
    "tools/toolsblocklight",
    "tools/toolsblockbullets",
];

/// Materials a player sees through. Flood fills treat brushes made only of these as open, so scenery
/// visible through windows and fences is kept (it would otherwise look like unreachable void).
const SEE_THROUGH_WORDS: &[&str] = &[
    "glass", "window", "fence", "chainlink", "chain_link", "grate", "grill", "cage", "bars", "wire", "railing", "lattice", "mesh",
];

fn extra_see_through() -> &'static std::sync::RwLock<HashSet<String>> {
    static S: std::sync::OnceLock<std::sync::RwLock<HashSet<String>>> = std::sync::OnceLock::new();
    S.get_or_init(|| std::sync::RwLock::new(HashSet::new()))
}

/// Register materials (lowercase, no extension) known to be translucent / alpha-tested from their VMTs.
pub fn set_see_through(mats: impl IntoIterator<Item = String>) {
    if let Ok(mut w) = extra_see_through().write() {
        *w = mats.into_iter().map(|m| m.to_ascii_lowercase()).collect();
    }
}

pub fn is_see_through(m: &str) -> bool {
    let l = m.to_ascii_lowercase();
    if l.starts_with("tools/") {
        return false;
    }
    SEE_THROUGH_WORDS.iter().any(|w| l.contains(w)) || extra_see_through().read().map_or(false, |s| s.contains(&l))
}

pub struct Brush {
    pub id: String,
    pub world: bool,
    pub class: String,
    pub node_idx: usize,
    pub planes: Vec<Plane>,
    pub materials: Vec<String>,
    pub disp: bool,
    pub geo: BrushGeo,
}

impl Brush {
    pub fn all_nodraw(&self) -> bool {
        !self.materials.is_empty() && self.materials.iter().all(|m| m.eq_ignore_ascii_case(NODRAW))
    }
    pub fn nodraw_sides(&self) -> usize {
        self.materials.iter().filter(|m| m.eq_ignore_ascii_case(NODRAW)).count()
    }
    /// Every visible side is glass / fence / grate: light and sight pass through it.
    pub fn see_through(&self) -> bool {
        let vis: Vec<&String> = self.materials.iter().filter(|m| !m.to_ascii_lowercase().starts_with("tools/")).collect();
        !vis.is_empty() && vis.iter().all(|m| is_see_through(m))
    }
    /// Solid for flood-fill purposes: at least one side is not a non-blocking tool texture.
    pub fn blocking(&self) -> bool {
        self.materials
            .iter()
            .any(|m| !NON_BLOCKING.iter().any(|t| m.eq_ignore_ascii_case(t)))
    }
}

pub fn brush_from_node(n: &Node, world: bool, class: &str, node_idx: usize) -> Option<Brush> {
    let mut planes = Vec::new();
    let mut materials = Vec::new();
    let mut disp = false;
    for s in n.kids("side") {
        let pts = parse_plane(s.get("plane")?)?;
        planes.push(Plane::from_points(pts[0], pts[1], pts[2])?);
        materials.push(s.get("material").unwrap_or("").to_string());
        if s.kids("dispinfo").next().is_some() {
            disp = true;
        }
    }
    if planes.len() < 4 {
        return None;
    }
    let geo = build_geo(&planes);
    Some(Brush {
        id: n.get("id").unwrap_or("").to_string(),
        world,
        class: class.to_string(),
        node_idx,
        planes,
        materials,
        disp,
        geo,
    })
}

pub fn parse_origin(s: &str) -> Option<V3> {
    let v: Vec<f64> = s.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    (v.len() == 3).then(|| v3(v[0], v[1], v[2]))
}

pub struct Vmf {
    pub roots: Vec<Node>,
}

impl Vmf {
    pub fn parse(text: &str) -> Result<Vmf, String> {
        Ok(Vmf { roots: kv::parse(text)? })
    }

    pub fn to_text(&self) -> String {
        kv::write(&self.roots)
    }

    fn world(&self) -> Option<&Node> {
        self.roots.iter().find(|n| n.name.eq_ignore_ascii_case("world"))
    }

    /// World solids plus func_detail solids. Brushes that fail to parse are skipped (and so never touched).
    pub fn brushes(&self) -> Vec<Brush> {
        let mut out = Vec::new();
        if let Some(w) = self.world() {
            for (i, c) in w.children.iter().enumerate() {
                if c.name.eq_ignore_ascii_case("solid") {
                    if let Some(b) = brush_from_node(c, true, "worldspawn", i) {
                        out.push(b);
                    }
                }
            }
        }
        for e in self.roots.iter().filter(|n| n.name.eq_ignore_ascii_case("entity")) {
            let class = e.get("classname").unwrap_or("");
            if class.eq_ignore_ascii_case("func_detail") {
                for c in e.kids("solid") {
                    if let Some(b) = brush_from_node(c, false, class, 0) {
                        out.push(b);
                    }
                }
            }
        }
        out
    }

    fn entity_origins(&self, prefix: &str) -> Vec<V3> {
        self.roots
            .iter()
            .filter(|n| n.name.eq_ignore_ascii_case("entity"))
            .filter(|e| e.get("classname").map_or(false, |c| c.starts_with(prefix)))
            .filter_map(|e| e.get("origin").and_then(parse_origin))
            .collect()
    }

    /// Points known to be playable space: player spawns plus teleport destinations (KZ / surf / jump
    /// maps routinely teleport players into areas the flood fill cannot reach from spawn).
    ///
    /// Other Source games spawn players with their own classes: Left 4 Dead (2) survivors and infected, and
    /// Portal 2 co-op (single-player Portal and Portal 2 use `info_player_start`).
    pub fn spawns(&self) -> Vec<V3> {
        let mut v = self.entity_origins("info_player_");
        v.extend(self.entity_origins("info_teleport_destination"));
        for class in OTHER_GAME_SPAWNS {
            v.extend(self.entity_origins(class));
        }
        v
    }

    /// Extra points that are very likely playable space: lights, props, items, cubemaps, info targets.
    /// They are only trusted when the space around them is sealed (see `build_fill_ex`), so one stray
    /// entity outside the map cannot turn the whole void into "playable" air.
    pub fn extra_seeds(&self) -> Vec<V3> {
        const CLASSES: &[&str] = &[
            "light", "info_target", "info_landmark", "weapon_", "item_", "ambient_generic", "env_cubemap",
            "env_soundscape", "prop_physics", "prop_dynamic", "prop_static", "prop_door", "env_sprite",
        ];
        self.roots
            .iter()
            .filter(|n| n.name.eq_ignore_ascii_case("entity"))
            .filter(|e| {
                e.get("classname").map_or(false, |c| {
                    let c = c.to_ascii_lowercase();
                    c != "light_environment" && CLASSES.iter().any(|p| c.starts_with(p))
                })
            })
            .filter_map(|e| e.get("origin").and_then(parse_origin))
            .collect()
    }

    pub fn sky_cameras(&self) -> Vec<V3> {
        self.entity_origins("sky_camera")
    }

    pub fn skyname(&self) -> Option<String> {
        self.world().and_then(|w| w.get("skyname")).map(|s| s.to_string())
    }

    pub fn node_bounds(n: &Node) -> Option<(V3, V3)> {
        let mut acc: Option<(V3, V3)> = None;
        for c in n.kids("solid") {
            if let Some(b) = brush_from_node(c, false, "", 0) {
                if b.geo.faces >= 4 {
                    acc = Some(match acc {
                        None => (b.geo.min, b.geo.max),
                        Some((a, z)) => (a.min(b.geo.min), z.max(b.geo.max)),
                    });
                }
            }
        }
        acc
    }

    pub fn entity_count(&self) -> usize {
        self.roots.iter().filter(|n| n.name.eq_ignore_ascii_case("entity")).count()
    }

    pub fn set_side_material(&mut self, brush_id: &str, side: usize, mat: &str) {
        let Some(w) = self.roots.iter_mut().find(|n| n.name.eq_ignore_ascii_case("world")) else {
            return;
        };
        for c in w.children.iter_mut() {
            if c.name.eq_ignore_ascii_case("solid") && c.get("id") == Some(brush_id) {
                if let Some(sn) = c.children.iter_mut().filter(|k| k.name.eq_ignore_ascii_case("side")).nth(side) {
                    sn.set("material", mat.to_string());
                }
                return;
            }
        }
    }

    pub fn remove_world_solids(&mut self, ids: &HashSet<String>) -> usize {
        let Some(w) = self
            .roots
            .iter_mut()
            .find(|n| n.name.eq_ignore_ascii_case("world"))
        else {
            return 0;
        };
        let before = w.children.len();
        w.children.retain(|c| {
            !(c.name.eq_ignore_ascii_case("solid") && c.get("id").map_or(false, |i| ids.contains(i)))
        });
        before - w.children.len()
    }
}
