//! Pre-import step: entity I/O that cannot work in CS2 (Hammer's "Invalid Output" errors).
//!
//! Every Source 1 game has entities CS2 does not (L4D's director, TF2's control points, DoD:S flags, ...).
//! Left 4 Dead maps drive their intro cinematic through entities that CS2 does not have (`info_director`,
//! `logic_choreographed_scene`, survivor view-control cameras, ...). The importer keeps the `logic_relay`s that
//! fire them, and Hammer then reports every one of those outputs as
//! `Output connection "OnTrigger" to the input "StartIntro" of entity "director" is invalid`.
//!
//! This pass, run on the VMF before the importer:
//!  1. removes the entities of the classes in [`L4D_ONLY_CLASSES`] and the helpers only they drove;
//!  2. drops every connection that
//!     * calls an input in [`L4D_ONLY_INPUTS`] (director / survivor-position / intro-camera inputs), or
//!     * targets only entities whose class starts with one of [`FOREIGN_PREFIXES`] (`tf_*`, `dod_*`, ...), or
//!     * targets an entity name that no longer exists anywhere in the map (the removed entities, brushes the
//!       cleanup deleted, entities the decompiler could not rebuild).
//!     Wildcard (`*`), instance (`&`) and `!special` targets are always kept, as are targets that match a
//!     classname (Source allows firing at all entities of a class).
//!
//! Besides cutting wires, the pass modernizes what those wires belonged to:
//!  * `prop_car_alarm` (L4D) is a car whose alarm is engine code CS2 does not have. It becomes a plain `prop_static`
//!    (model, position, skin and collision kept); see [`STATIC_PROP_CLASSES`].
//!  * The helpers that only drove such dead entities are removed: `logic_relay` / `logic_timer` / `logic_case`
//!    reached from them, plus the alarm's `env_sprite` / `ambient_generic` leaves. A helper that anything else
//!    still triggers is kept, so real map logic is never cut. Relays whose outputs were all dropped are removed too.

use crate::vmf::Vmf;
use crate::kv::Node;
use std::collections::{HashMap, HashSet};

/// Classes that exist only in Left 4 Dead (1/2) and have no CS2 equivalent.
pub const L4D_ONLY_CLASSES: &[&str] = &[
    "info_director",
    "logic_choreographed_scene",
    "info_game_event_proxy",
    "point_viewcontrol_survivor",
    "point_viewcontrol_multiplayer",
];

/// Source 1 classes that are a prop plus engine-side behaviour CS2 lacks. They become `prop_static`.
pub const STATIC_PROP_CLASSES: &[&str] = &["prop_car_alarm"];

/// Helpers that are removed when only dead entities drive them (and that the search passes through).
const HELPERS: &[&str] = &["logic_relay", "logic_timer", "logic_case"];
/// Leaves of an alarm/intro setup (light sprite, alarm sound) removed under the same rule.
const LEAVES: &[&str] = &["env_sprite", "ambient_generic"];
/// Keys a converted prop keeps.
const STATIC_KEEP: &[&str] = &["id", "targetname", "origin", "angles", "model", "skin", "fademindist", "fademaxdist", "rendercolor", "renderamt", "disableshadows"];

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

/// Classes that are baked into the map and cannot receive I/O in CS2 (Hammer: "input ... of entity ... is invalid").
pub const UNTARGETABLE_CLASSES: &[&str] = &["prop_static"];

fn foreign(class: &str) -> bool {
    FOREIGN_PREFIXES.iter().any(|p| class.starts_with(p)) || UNTARGETABLE_CLASSES.contains(&class)
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// `classname targetname` of every removed entity.
    pub entities_removed: Vec<String>,
    pub connections_dropped: usize,
    /// Entities turned into `prop_static`.
    pub props_converted: usize,
    /// `classname targetname` of every helper removed because only dead entities drove it.
    pub helpers_removed: Vec<String>,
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

fn is_entity(n: &Node) -> bool {
    n.name.eq_ignore_ascii_case("entity")
}

fn class_of(n: &Node) -> String {
    n.get("classname").unwrap_or("").to_ascii_lowercase()
}

fn label(n: &Node) -> String {
    format!("{} {}", class_of(n), n.get("targetname").unwrap_or("")).trim().to_string()
}

/// Lower-cased, plain target names this entity fires at (no `!special`, wildcard or instance targets).
fn targets_of(n: &Node) -> Vec<String> {
    let mut v = vec![];
    for c in n.kids("connections") {
        for (_, val) in &c.props {
            let (t, _) = fields(val);
            if !t.is_empty() && !t.starts_with('!') && !t.contains('*') && !t.contains('&') {
                v.push(t.to_ascii_lowercase());
            }
        }
    }
    v
}

fn has_connections(n: &Node) -> bool {
    n.kids("connections").any(|c| !c.props.is_empty())
}

/// Indices (into `roots`) of the helpers/leaves only dead entities drive.
fn dead_helpers(roots: &[Node], dead: &HashSet<usize>) -> HashSet<usize> {
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, n) in roots.iter().enumerate().filter(|(_, n)| is_entity(n)) {
        if let Some(t) = n.get("targetname").filter(|t| !t.is_empty()) {
            by_name.entry(t.to_ascii_lowercase()).or_default().push(i);
        }
    }
    let mut inbound: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, n) in roots.iter().enumerate().filter(|(_, n)| is_entity(n)) {
        for t in targets_of(n) {
            for &j in by_name.get(&t).into_iter().flatten() {
                inbound.entry(j).or_default().push(i);
            }
        }
    }
    // everything reachable from the dead entities through helpers
    let mut cand: HashSet<usize> = HashSet::new();
    let mut queue: Vec<usize> = dead.iter().copied().collect();
    while let Some(i) = queue.pop() {
        for t in targets_of(&roots[i]) {
            for &j in by_name.get(&t).into_iter().flatten() {
                if dead.contains(&j) || cand.contains(&j) {
                    continue;
                }
                let c = class_of(&roots[j]);
                if HELPERS.contains(&c.as_str()) {
                    cand.insert(j);
                    queue.push(j);
                } else if LEAVES.contains(&c.as_str()) {
                    cand.insert(j);
                }
            }
        }
    }
    // anything something else still triggers stays (and so does whatever hangs only off it)
    loop {
        let drop: Vec<usize> = cand
            .iter()
            .copied()
            .filter(|c| inbound.get(c).map_or(false, |v| v.iter().any(|s| !dead.contains(s) && !cand.contains(s))))
            .collect();
        if drop.is_empty() {
            break;
        }
        for d in drop {
            cand.remove(&d);
        }
    }
    cand
}

fn to_static_prop(n: &mut Node) {
    n.props.retain(|(k, _)| STATIC_KEEP.iter().any(|w| w.eq_ignore_ascii_case(k)));
    n.children.clear();
    n.set("classname", "prop_static".to_string());
    n.set("solid", "6".to_string());
}

pub fn prune(vmf: &mut Vmf) -> Outcome {
    let mut out = Outcome::default();

    // 1. what is dead: L4D-only entities (removed) and props whose behaviour CS2 lacks (converted)
    let dead: HashSet<usize> = vmf
        .roots
        .iter()
        .enumerate()
        .filter(|(_, n)| is_entity(n))
        .filter(|(_, n)| {
            let c = class_of(n);
            L4D_ONLY_CLASSES.contains(&c.as_str()) || STATIC_PROP_CLASSES.contains(&c.as_str())
        })
        .map(|(i, _)| i)
        .collect();
    let helpers = dead_helpers(&vmf.roots, &dead);

    // helpers that have outputs now: if all of them end up dropped, the helper goes too
    let had_outputs: HashSet<String> = vmf
        .roots
        .iter()
        .filter(|n| is_entity(n) && HELPERS.contains(&class_of(n).as_str()) && has_connections(n))
        .filter_map(|n| n.get("id").map(str::to_string))
        .collect();

    let mut idx = 0usize;
    vmf.roots.retain(|n| {
        let i = idx;
        idx += 1;
        if !is_entity(n) {
            return true;
        }
        if L4D_ONLY_CLASSES.contains(&class_of(n).as_str()) {
            out.entities_removed.push(label(n));
            false
        } else if helpers.contains(&i) {
            out.helpers_removed.push(label(n));
            false
        } else {
            true
        }
    });
    for n in vmf.roots.iter_mut().filter(|n| is_entity(n) && STATIC_PROP_CLASSES.contains(&class_of(n).as_str())) {
        to_static_prop(n);
        out.props_converted += 1;
    }

    // 2. cut connections that cannot work; a helper left with no outputs at all does nothing, so it goes
    for _ in 0..6 {
        let mut names: HashMap<String, Vec<String>> = HashMap::new();
        let mut classes: HashSet<String> = HashSet::new();
        for n in vmf.roots.iter().filter(|n| is_entity(n)) {
            if let Some(t) = n.get("targetname").filter(|t| !t.is_empty()) {
                names.entry(t.to_ascii_lowercase()).or_default().push(class_of(n));
            }
            classes.insert(class_of(n));
        }
        for n in vmf.roots.iter_mut().filter(|n| is_entity(n)) {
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
        let before = vmf.roots.len();
        vmf.roots.retain(|n| {
            let emptied = is_entity(n)
                && HELPERS.contains(&class_of(n).as_str())
                && n.get("id").map_or(false, |id| had_outputs.contains(id))
                && !has_connections(n);
            if emptied {
                out.helpers_removed.push(label(n));
            }
            !emptied
        });
        if vmf.roots.len() == before {
            break;
        }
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
entity { "id" "6" "classname" "func_button" "targetname" "btn"
  connections { "OnPressed" "relay_intro_start,Trigger,,0,-1" } }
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

    const ALARM: &str = r#"
entity { "id" "1" "classname" "prop_car_alarm" "targetname" "InstanceAuto12-caralarm1" "model" "models/props_vehicles/cara_95sedan.mdl"
  "origin" "10 20 30" "angles" "0 90 0" "skin" "1" "alarmsound" "x" "chirpsound" "y"
  connections { "OnCarAlarmStart" "InstanceAuto12-alarmtimer1,Enable,,0,-1"
                "OnCarAlarmChirpStart" "InstanceAuto12-light1,ShowSprite,,0,-1"
                "OnCarAlarmChirpStart" "InstanceAuto12-chirp1,StartSound,,0,-1" } }
entity { "id" "2" "classname" "logic_timer" "targetname" "InstanceAuto12-alarmtimer1"
  connections { "OnTimer" "InstanceAuto12-light1,HideSprite,,0,-1"
                "OnTimer" "InstanceAuto12-glass,Disable,,0,-1" } }
entity { "id" "3" "classname" "env_sprite" "targetname" "InstanceAuto12-light1" }
entity { "id" "4" "classname" "ambient_generic" "targetname" "InstanceAuto12-chirp1" }
entity { "id" "5" "classname" "prop_dynamic" "targetname" "InstanceAuto12-glass" "model" "models/g.mdl" }
entity { "id" "6" "classname" "logic_relay" "targetname" "shared"
  connections { "OnTrigger" "InstanceAuto12-alarmtimer1,Disable,,0,-1" } }
entity { "id" "7" "classname" "logic_relay" "targetname" "other"
  connections { "OnTrigger" "shared,Trigger,,0,-1" } }
"#;

    #[test]
    fn car_alarm_becomes_a_static_prop_and_its_helpers_go() {
        let mut v = Vmf::parse(ALARM).unwrap();
        // the timer is also disabled by an unrelated relay, so it is not purely the alarm's: it must stay
        let o = prune(&mut v);
        assert_eq!(o.props_converted, 1);
        let car = v.roots.iter().find(|n| n.get("id") == Some("1")).unwrap();
        assert_eq!(car.get("classname"), Some("prop_static"));
        assert_eq!(car.get("model"), Some("models/props_vehicles/cara_95sedan.mdl"));
        assert_eq!((car.get("origin"), car.get("angles"), car.get("skin"), car.get("solid")), (Some("10 20 30"), Some("0 90 0"), Some("1"), Some("6")));
        assert!(car.get("alarmsound").is_none() && car.kids("connections").next().is_none());
        let has = |id: &str| v.roots.iter().any(|n| n.get("id") == Some(id));
        assert!(has("2"), "a helper something else still triggers is kept");
        assert!(!has("4"), "the chirp is only the alarm's: {o:?}");
        assert!(has("3"), "the sprite is also wired to the kept timer, so it stays");
        assert!(has("5"));
        // the kept timer keeps its wires to things that still exist
        let t = v.roots.iter().find(|n| n.get("id") == Some("2")).unwrap();
        assert_eq!(t.kids("connections").next().unwrap().props.len(), 2);
    }

    #[test]
    fn helpers_only_the_alarm_drives_are_removed_with_their_wires() {
        let src = ALARM.replace("\"OnTrigger\" \"InstanceAuto12-alarmtimer1,Disable,,0,-1\"", "\"OnTrigger\" \"InstanceAuto12-glass,Enable,,0,-1\"");
        let mut v = Vmf::parse(&src).unwrap();
        let o = prune(&mut v);
        let has = |id: &str| v.roots.iter().any(|n| n.get("id") == Some(id));
        assert!(!has("2") && !has("3") && !has("4"), "{o:?}");
        assert!(has("5") && has("6") && has("7"));
    }

    #[test]
    fn intro_chain_driven_only_by_the_director_is_removed() {
        let src = r#"
entity { "id" "1" "classname" "info_director" "targetname" "director"
  connections { "OnGameplayStart" "relay_intro_start,Trigger,,0,-1" } }
entity { "id" "2" "classname" "logic_relay" "targetname" "relay_intro_start"
  connections { "OnTrigger" "fx_intro,Enable,,0,-1"
                "OnTrigger" "relay_intro_finished,Trigger,,5,-1" } }
entity { "id" "3" "classname" "logic_relay" "targetname" "relay_intro_finished"
  connections { "OnTrigger" "gate,Open,,0,-1" } }
entity { "id" "4" "classname" "info_particle_system" "targetname" "fx_intro" }
entity { "id" "5" "classname" "func_door" "targetname" "gate" }
"#;
        let mut v = Vmf::parse(src).unwrap();
        let o = prune(&mut v);
        let has = |id: &str| v.roots.iter().any(|n| n.get("id") == Some(id));
        assert!(!has("1") && !has("2") && !has("3"), "{o:?}");
        assert!(has("4") && has("5"), "non-helper targets stay, now with no dangling wires");
    }

    #[test]
    fn relay_whose_outputs_are_all_invalid_is_removed() {
        let src = r#"
entity { "id" "1" "classname" "logic_relay" "targetname" "r"
  connections { "OnTrigger" "gone,Kill,,0,-1" } }
entity { "id" "2" "classname" "logic_relay" "targetname" "empty" }
"#;
        let mut v = Vmf::parse(src).unwrap();
        prune(&mut v);
        assert!(!v.roots.iter().any(|n| n.get("id") == Some("1")));
        assert!(v.roots.iter().any(|n| n.get("id") == Some("2")), "a relay that never had outputs is left alone");
    }

    #[test]
    fn is_idempotent() {
        let mut v = Vmf::parse(VMF).unwrap();
        prune(&mut v);
        let again = prune(&mut v);
        assert_eq!((again.entities_removed.len(), again.connections_dropped), (0, 0));
    }
}
