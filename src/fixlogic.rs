//! Pre-import step: entity I/O that cannot work in CS2 (Hammer's "Invalid Output" errors).
//!
//! Every Source 1 game has entities CS2 does not (L4D's director, TF2's control points, DoD:S flags, ...).
//! Left 4 Dead maps drive their intro cinematic through entities that CS2 does not have (`info_director`,
//! `logic_choreographed_scene`, survivor view-control cameras, ...). The importer keeps the `logic_relay`s that
//! fire them, and Hammer then reports every one of those outputs as
//! `Output connection "OnTrigger" to the input "StartIntro" of entity "director" is invalid`.
//!
//! This pass, run on the VMF before the importer:
//!  1. removes the entities of the classes in [`L4D_ONLY_CLASSES`];
//!  2. drops every connection that
//!     * calls an input in [`L4D_ONLY_INPUTS`] (director / survivor-position / intro-camera inputs), or
//!     * targets only entities whose class starts with one of [`FOREIGN_PREFIXES`] (`tf_*`, `dod_*`, ...), or
//!     * targets an entity name that no longer exists anywhere in the map (the removed entities, brushes the
//!       cleanup deleted, entities the decompiler could not rebuild).
//!     Wildcard (`*`), instance (`&`) and `!special` targets are always kept, as are targets that match a
//!     classname (Source allows firing at all entities of a class).
//!
//! Relays that lose all their outputs stay in the map (they are harmless and other entities may still target them).

use crate::vmf::Vmf;
use std::collections::{HashMap, HashSet};

/// Classes that exist only in Left 4 Dead (1/2) and have no CS2 equivalent.
pub const L4D_ONLY_CLASSES: &[&str] = &[
    "info_director",
    "logic_choreographed_scene",
    "info_game_event_proxy",
    "point_viewcontrol_survivor",
    "point_viewcontrol_multiplayer",
];

/// Inputs that only L4D's director / survivor-position / intro entities understand.
pub const L4D_ONLY_INPUTS: &[&str] = &[
    "FireConceptToAny",
    "ForceSurvivorPositions",
    "ReleaseSurvivorPositions",
    "StartIntro",
    "FinishIntro",
    "SetViewControl",
    "StartMovement",
];

/// Class families of other Source 1 games that CS2 has no counterpart for. Such entities are kept (the importer
/// carries them over as plain entities) but nothing can usefully be wired to them.
pub const FOREIGN_PREFIXES: &[&str] = &["tf_", "dod_", "info_survivor_", "info_zombie_"];

fn foreign(class: &str) -> bool {
    FOREIGN_PREFIXES.iter().any(|p| class.starts_with(p))
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// `classname targetname` of every removed entity.
    pub entities_removed: Vec<String>,
    pub connections_dropped: usize,
    /// A few dropped connections (`owner.output -> target.input`) for the log.
    pub examples: Vec<String>,
}

fn fields(v: &str) -> (&str, &str) {
    let mut f = v.split(|c| c == ',' || c == '\u{1b}');
    (f.next().unwrap_or("").trim(), f.next().unwrap_or("").trim())
}

fn keep(value: &str, names: &HashMap<String, Vec<String>>, classes: &HashSet<String>) -> bool {
    let (target, input) = fields(value);
    if L4D_ONLY_INPUTS.iter().any(|i| i.eq_ignore_ascii_case(input)) {
        return false;
    }
    if target.is_empty() || target.starts_with('!') || target.contains('*') || target.contains('&') {
        return true;
    }
    let t = target.to_ascii_lowercase();
    if let Some(cs) = names.get(&t) {
        // an entity of a game CS2 lacks is not a usable target; one that also matches a real class is
        return !cs.iter().all(|c| foreign(c));
    }
    classes.contains(&t) && !foreign(&t)
}

pub fn prune(vmf: &mut Vmf) -> Outcome {
    let mut out = Outcome::default();
    vmf.roots.retain(|n| {
        if !n.name.eq_ignore_ascii_case("entity") {
            return true;
        }
        let class = n.get("classname").unwrap_or("").to_ascii_lowercase();
        if L4D_ONLY_CLASSES.contains(&class.as_str()) {
            out.entities_removed.push(format!("{class} {}", n.get("targetname").unwrap_or("")).trim().to_string());
            false
        } else {
            true
        }
    });

    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    let mut classes: HashSet<String> = HashSet::new();
    for n in vmf.roots.iter().filter(|n| n.name.eq_ignore_ascii_case("entity")) {
        if let Some(t) = n.get("targetname") {
            if !t.is_empty() {
                names.entry(t.to_ascii_lowercase()).or_default().push(n.get("classname").unwrap_or("").to_ascii_lowercase());
            }
        }
        if let Some(c) = n.get("classname") {
            classes.insert(c.to_ascii_lowercase());
        }
    }

    for n in vmf.roots.iter_mut().filter(|n| n.name.eq_ignore_ascii_case("entity")) {
        let owner = n.get("targetname").filter(|t| !t.is_empty()).or(n.get("classname")).unwrap_or("?").to_string();
        for c in n.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("connections")) {
            let before = c.props.len();
            let mut dropped: Vec<String> = vec![];
            c.props.retain(|(k, v)| {
                let ok = keep(v, &names, &classes);
                if !ok {
                    let (t, i) = fields(v);
                    dropped.push(format!("{owner}.{k} -> {t}.{i}"));
                }
                ok
            });
            out.connections_dropped += before - c.props.len();
            for d in dropped {
                if out.examples.len() < 6 {
                    out.examples.push(d);
                }
            }
        }
        // an empty connections block is noise
        n.children.retain(|c| !(c.name.eq_ignore_ascii_case("connections") && c.props.is_empty() && c.children.is_empty()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const VMF: &str = r#"
entity { "id" "1" "classname" "info_director" "targetname" "director"
  connections { "OnGameplayStart" "relay_intro_start,Trigger,,0,-1" } }
entity { "id" "2" "classname" "logic_choreographed_scene" "targetname" "lcs_intro"
  connections { "OnTrigger1" "director,FireConceptToAny,x,0,-1" } }
entity { "id" "3" "classname" "logic_relay" "targetname" "relay_intro_start"
  connections {
    "OnTrigger" "director,StartIntro,,0,-1"
    "OnTrigger" "lcs_intro,Start,,0,-1"
    "OnTrigger" "survivorPos_intro_01,SetViewControl,cam,0,-1"
    "OnTrigger" "ghostanim_intro,SetAnimation,idle,0,-1"
    "OnTrigger" "door1,Open,,0,-1"
    "OnTrigger" "!activator,Kill,,0,-1"
    "OnTrigger" "relay_*,Disable,,0,-1"
    "OnTrigger" "prop_physics,Wake,,0,-1"
  } }
entity { "id" "4" "classname" "func_door" "targetname" "door1" }
entity { "id" "5" "classname" "prop_physics" "model" "models/a.mdl" }
"#;

    #[test]
    fn removes_l4d_entities_and_dead_connections_but_keeps_live_ones() {
        let mut v = Vmf::parse(VMF).unwrap();
        let o = prune(&mut v);
        assert_eq!(o.entities_removed.len(), 2, "{o:?}");
        let relay = v.roots.iter().find(|n| n.get("targetname") == Some("relay_intro_start")).unwrap();
        let c = relay.kids("connections").next().unwrap();
        let kept: Vec<&str> = c.props.iter().map(|(_, v)| v.split(',').next().unwrap()).collect();
        assert_eq!(kept, vec!["door1", "!activator", "relay_*", "prop_physics"]);
        assert_eq!(o.connections_dropped, 4);
        assert!(v.roots.iter().all(|n| n.get("classname") != Some("info_director")));
    }

    #[test]
    fn drops_connections_to_other_games_entities() {
        let src = r#"
entity { "id" "1" "classname" "logic_relay" "targetname" "r"
  connections { "OnTrigger" "cp1,SetOwner,2,0,-1"
                "OnTrigger" "door,Open,,0,-1" } }
entity { "id" "2" "classname" "team_control_point" "targetname" "cp1" }
entity { "id" "3" "classname" "tf_logic_arena" "targetname" "cp1" }
entity { "id" "4" "classname" "func_door" "targetname" "door" }
"#;
        let mut v = Vmf::parse(src).unwrap();
        let o = prune(&mut v);
        // team_control_point is not in the foreign list, so cp1 still resolves to a usable entity
        assert_eq!(o.connections_dropped, 0);
        let src2 = src.replace("team_control_point", "tf_logic_koth");
        let mut v = Vmf::parse(&src2).unwrap();
        assert_eq!(prune(&mut v).connections_dropped, 1);
    }

    #[test]
    fn is_idempotent() {
        let mut v = Vmf::parse(VMF).unwrap();
        prune(&mut v);
        let again = prune(&mut v);
        assert_eq!((again.entities_removed.len(), again.connections_dropped), (0, 0));
    }
}
