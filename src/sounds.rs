//! Source 1 sound entities -> CS2 `point_soundevent` / `env_soundscape` plus `soundevents_addon.vsndevts`.
//!
//! * `ambient_generic` -> `point_soundevent` (soundName, startOnSpawn) and one soundevent per distinct sound.
//!   "Play everywhere" sounds use the stereo base; positioned ones use `amb.base` with a distance curve.
//! * `env_soundscape` / `env_soundscape_proxy` / `env_soundscape_triggerable` -> `env_soundscape`
//!   pointing at a generated soundscape parent event (`amb.soundscapeParent.base`) whose children are the
//!   `playlooping` / `playrandom` rules of the Source 1 soundscape (`playsoundscape` is inlined).
//! * The waves are copied to `<addon>/sounds/...` (CS2 compiles them to `.vsnd`), and the events are written
//!   into `<addon>/soundevents/soundevents_addon.vsndevts` between `// cs2imp begin` / `// cs2imp end`,
//!   so a rerun replaces only its own block.
//!
//! Event keys and base templates come from the addon's own `soundevents_addon.vsndevts` (the templates are
//! embedded in `soundevents_templates.txt`). Distances from sound levels are a heuristic.

use crate::assets::Files;
use crate::geom::V3;
use crate::kv::{self, Node};
use crate::vmf::{parse_origin, Vmf};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

const TEMPLATES: &str = include_str!("soundevents_templates.txt");
const HEADER: &str = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:generic:version{7412167c-06e9-4698-aff2-e63eb59037e7} -->";
pub const BEGIN: &str = "// cs2imp begin";
pub const END: &str = "// cs2imp end";

fn num(x: f64) -> String {
    let r = (x * 1000.0).round() / 1000.0;
    let s = format!("{}", if r == 0.0 { 0.0 } else { r });
    if s.contains('.') { s } else { format!("{s}.0") }
}

fn parse_f(s: &str) -> Option<f64> {
    s.trim().parse().ok()
}

/// "a,b" or "a" -> (min, max)
fn range(s: &str, def: f64, consts: &[(&str, f64)]) -> (f64, f64) {
    let one = |t: &str| -> f64 {
        let t = t.trim();
        consts.iter().find(|(k, _)| k.eq_ignore_ascii_case(t)).map(|c| c.1).or_else(|| parse_f(t)).unwrap_or(def)
    };
    let mut it = s.split(',');
    let a = it.next().map(one).unwrap_or(def);
    let b = it.next().map(one).unwrap_or(a);
    (a.min(b), a.max(b))
}

fn vol_range(s: Option<&str>) -> (f64, f64) {
    s.map_or((1.0, 1.0), |s| range(s, 1.0, &[("VOL_NORM", 1.0)]))
}
fn pitch_range(s: Option<&str>) -> (f64, f64) {
    s.map_or((100.0, 100.0), |s| range(s, 100.0, &[("PITCH_NORM", 100.0), ("PITCH_LOW", 95.0), ("PITCH_HIGH", 120.0)]))
}

/// Source sound level (dB) from `SNDLVL_70dB`, `70`, or a named level.
pub fn sound_level(s: &str) -> f64 {
    let t = s.trim().to_ascii_uppercase();
    let named = [("SNDLVL_NONE", 0.0), ("SNDLVL_IDLE", 60.0), ("SNDLVL_TALKING", 60.0), ("SNDLVL_STATIC", 66.0), ("SNDLVL_NORM", 75.0), ("SNDLVL_GUNFIRE", 140.0)];
    if let Some(n) = named.iter().find(|(k, _)| *k == t) {
        return n.1;
    }
    let digits: String = t.trim_start_matches("SNDLVL_").chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(70.0)
}

/// Heuristic audible distance in units: 70 dB = 1250 (the ambient_generic default), 6 dB per doubling.
pub fn level_to_radius(db: f64) -> f64 {
    (1250.0 * 10f64.powf((db - 70.0) / 20.0)).clamp(100.0, 12000.0)
}

/// Strip Source's leading wave-character flags (`*`, `#`, `)`, `^`, ...), normalise the path.
pub fn clean_wave(w: &str) -> String {
    let w = w.trim().replace('\\', "/").to_ascii_lowercase();
    w.trim_start_matches(|c| "*#@<>^)(}$!?~".contains(c)).trim_start_matches('/').to_string()
}

fn is_wave_path(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.ends_with(".wav") || l.ends_with(".mp3")
}

/// (format tag, has loop points) of a RIFF/WAVE file.
pub fn wav_info(b: &[u8]) -> Option<(u16, bool)> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let (mut p, mut fmt, mut loops) = (12usize, 0u16, false);
    while p + 8 <= b.len() {
        let id = &b[p..p + 4];
        let len = u32::from_le_bytes(b[p + 4..p + 8].try_into().unwrap()) as usize;
        let body = b.get(p + 8..(p + 8 + len).min(b.len()))?;
        match id {
            b"fmt " if body.len() >= 2 => fmt = u16::from_le_bytes([body[0], body[1]]),
            b"cue " if body.len() >= 4 => loops |= u32::from_le_bytes(body[0..4].try_into().unwrap()) > 0,
            b"smpl" if body.len() >= 32 => loops |= u32::from_le_bytes(body[28..32].try_into().unwrap()) > 0,
            _ => {}
        }
        p += 8 + len + (len & 1);
    }
    Some((fmt, loops))
}

// ---------------------------------------------------------------- script databases

/// A sound script (`game_sounds*.txt`) entry.
#[derive(Clone, Debug)]
pub struct Script {
    pub waves: Vec<String>,
    pub volume: f64,
    pub pitch: f64,
    pub level: f64,
}

fn waves_of(n: &Node) -> Vec<String> {
    let mut w: Vec<String> = n.props.iter().filter(|(k, _)| k.eq_ignore_ascii_case("wave")).map(|(_, v)| clean_wave(v)).collect();
    for r in n.kids("rndwave") {
        w.extend(r.props.iter().filter(|(k, _)| k.eq_ignore_ascii_case("wave")).map(|(_, v)| clean_wave(v)));
    }
    w.retain(|x| !x.is_empty());
    w
}

fn read_text(files: &Files, rel: &str) -> Option<Vec<Node>> {
    let b = files.read(rel)?;
    kv::parse(&String::from_utf8_lossy(&b)).ok()
}

pub struct Db {
    pub scripts: HashMap<String, Script>,
    pub soundscapes: HashMap<String, Node>,
}

impl Db {
    pub fn load(files: &Files, map: &str) -> Db {
        let mut db = Db { scripts: HashMap::new(), soundscapes: HashMap::new() };
        let mut script_files: Vec<String> = vec![format!("maps/{map}_level_sounds.txt"), format!("scripts/game_sounds_{map}.txt")];
        if let Some(m) = read_text(files, "scripts/game_sounds_manifest.txt") {
            for n in &m {
                script_files.extend(n.props.iter().filter(|(k, _)| k.eq_ignore_ascii_case("precache_file")).map(|(_, v)| v.clone()));
            }
        }
        for f in script_files.iter().rev() {
            // the map's own files are listed first, so reading in reverse lets them win
            for n in read_text(files, f).unwrap_or_default() {
                db.add_script(&n);
            }
        }
        let mut ss_files: Vec<String> = vec![format!("scripts/soundscapes_{map}.txt"), format!("maps/{map}_soundscapes.txt")];
        if let Some(m) = read_text(files, "scripts/soundscapes_manifest.txt") {
            for n in &m {
                ss_files.extend(n.props.iter().filter(|(k, _)| k.eq_ignore_ascii_case("file")).map(|(_, v)| v.clone()));
            }
        }
        for f in ss_files.iter().rev() {
            for n in read_text(files, f).unwrap_or_default() {
                db.soundscapes.insert(n.name.to_ascii_lowercase(), n);
            }
        }
        db
    }

    fn add_script(&mut self, n: &Node) {
        let waves = waves_of(n);
        if waves.is_empty() {
            return;
        }
        let v = vol_range(n.get("volume"));
        let p = pitch_range(n.get("pitch"));
        self.scripts.insert(
            n.name.to_ascii_lowercase(),
            Script { waves, volume: v.1, pitch: (p.0 + p.1) / 2.0, level: n.get("soundlevel").map_or(70.0, sound_level) },
        );
    }
}

// ---------------------------------------------------------------- soundscape rules

#[derive(Clone, Debug, PartialEq)]
pub enum Pos {
    None,
    Random,
    Index(usize),
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub looping: bool,
    pub waves: Vec<String>,
    pub time: (f64, f64),
    pub vol: (f64, f64),
    pub pitch: (f64, f64),
    pub pos: Pos,
    pub level: f64,
}

fn pos_of(s: Option<&str>) -> Pos {
    match s.map(|s| s.trim().to_ascii_lowercase()) {
        None => Pos::None,
        Some(s) if s == "random" => Pos::Random,
        Some(s) => s.parse().map(Pos::Index).unwrap_or(Pos::None),
    }
}

/// Flatten a soundscape (inlining `playsoundscape`) into rules. `mult` scales volumes.
pub fn expand(db: &Db, name: &str, mult: f64, depth: u32, out: &mut Vec<Rule>) -> bool {
    let Some(ss) = db.soundscapes.get(&name.to_ascii_lowercase()) else { return false };
    if depth > 4 {
        return true;
    }
    for r in &ss.children {
        let kind = r.name.to_ascii_lowercase();
        match kind.as_str() {
            "playlooping" | "playrandom" => {
                let waves = waves_of(r);
                if waves.is_empty() {
                    continue;
                }
                let v = vol_range(r.get("volume"));
                out.push(Rule {
                    looping: kind == "playlooping",
                    waves,
                    time: r.get("time").map_or((10.0, 20.0), |t| range(t, 10.0, &[])),
                    vol: (v.0 * mult, v.1 * mult),
                    pitch: pitch_range(r.get("pitch")),
                    pos: pos_of(r.get("position")),
                    level: r.get("soundlevel").map_or(70.0, sound_level),
                });
            }
            "playsoundscape" => {
                if let Some(n) = r.get("name") {
                    let m = r.get("volume").and_then(parse_f).unwrap_or(1.0);
                    expand(db, n, mult * m, depth + 1, out);
                }
            }
            _ => {}
        }
    }
    true
}

// ---------------------------------------------------------------- KV3 text

fn curve(name: &str, pts: &[(f64, f64)]) -> String {
    let mut s = format!("\t\t{name} = \n\t\t[\n");
    for (x, y) in pts {
        s.push_str(&format!("\t\t\t[\n\t\t\t\t{}, {}, 0.0, 0.0,\n\t\t\t\t2.0, 3.0,\n\t\t\t],\n", num(*x), num(*y)));
    }
    s.push_str("\t\t]\n");
    s
}

fn vsnd(waves: &[String]) -> String {
    let p = |w: &str| format!("\"sounds/{}.vsnd\"", w.rsplit_once('.').map_or(w, |x| x.0));
    if waves.len() == 1 {
        format!("\t\tvsnd_files_track_01 = {}\n", p(&waves[0]))
    } else {
        let mut s = String::from("\t\tvsnd_files_track_01 = \n\t\t[\n");
        for w in waves {
            s.push_str(&format!("\t\t\t{},\n", p(w)));
        }
        s.push_str("\t\t]\n");
        s
    }
}

fn event(name: &str, base: &str, body: &str) -> String {
    format!("\t\"{name}\" = \n\t{{\n\t\tbase = \"{base}\"\n{body}\t}}\n")
}

fn dist_curve(radius: f64) -> String {
    curve("distance_volume_mapping_curve", &[(0.0, 1.0), (radius, 0.0)])
}

pub fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' }).collect()
}

// ---------------------------------------------------------------- conversion

#[derive(Default)]
pub struct Output {
    /// event name -> KV3 text, in a stable order
    pub events: BTreeMap<String, String>,
    /// waves (relative to `sound/`) that events refer to
    pub waves: BTreeSet<String>,
    pub log: Vec<String>,
}

struct Ctx<'a> {
    map: String,
    files: &'a Files,
    db: Db,
    out: Output,
    origins: HashMap<String, V3>,
    by_body: HashMap<String, String>,
    wave_ok: HashMap<String, bool>,
    n: usize,
}

impl Ctx<'_> {
    /// Waves that exist; remembers them for copying. Missing ones are reported once.
    fn usable(&mut self, waves: &[String]) -> Vec<String> {
        let mut ok = vec![];
        for w in waves {
            let have = *self.wave_ok.entry(w.clone()).or_insert_with(|| {
                let b = self.files.read(&format!("sound/{w}"));
                match &b {
                    None => self.out.log.push(format!("  sound: '{w}' not found in the map or game files")),
                    Some(b) => {
                        if let Some((fmt, _)) = wav_info(b) {
                            if !matches!(fmt, 1 | 3) {
                                self.out.log.push(format!("  sound: '{w}' is compressed WAV (format {fmt}); CS2 may refuse it, re-save as PCM"));
                            }
                        }
                    }
                }
                b.is_some()
            });
            if have {
                self.out.waves.insert(w.clone());
                ok.push(w.clone());
            }
        }
        ok
    }

    /// Add an event, reusing an identical earlier one. Returns its name.
    fn add(&mut self, hint: &str, base: &str, body: String) -> String {
        let key = format!("{base}\n{body}");
        if let Some(n) = self.by_body.get(&key) {
            return n.clone();
        }
        self.n += 1;
        let name = format!("{}.{}_{}", self.map, safe(hint), self.n);
        self.out.events.insert(name.clone(), event(&name, base, &body));
        self.by_body.insert(key, name.clone());
        name
    }

    /// `(event, start_on_spawn, looping_soundscape)`. Looping sounds become a one-child soundscape so an
    /// `env_soundscape` can play them; one-shots stay `point_soundevent`.
    fn ambient(&mut self, e: &Node) -> Option<(String, bool, bool)> {
        let msg = e.get("message")?.trim().to_string();
        if msg.is_empty() {
            return None;
        }
        let (waves, svol, spitch, slevel) = if is_wave_path(&clean_wave(&msg)) {
            (vec![clean_wave(&msg)], 1.0, 100.0, 70.0)
        } else if let Some(s) = self.db.scripts.get(&msg.to_ascii_lowercase()) {
            (s.waves.clone(), s.volume, s.pitch, s.level)
        } else {
            self.out.log.push(format!("  sound: ambient_generic '{msg}' is neither a wave nor a sound script I could find"));
            return None;
        };
        let waves = self.usable(&waves);
        if waves.is_empty() {
            return None;
        }
        let flags: u32 = e.get("spawnflags").and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        let health = e.get("health").and_then(parse_f).unwrap_or(10.0);
        let vol = (health / 10.0 * svol).clamp(0.0, 1.0);
        let pitch = e.get("pitch").and_then(parse_f).filter(|p| *p > 0.0).unwrap_or(spitch) / 100.0;
        let radius = e.get("radius").and_then(parse_f).filter(|r| *r > 0.0).unwrap_or_else(|| level_to_radius(slevel));
        let loops = flags & 32 == 0 && waves.iter().any(|w| self.files.read(&format!("sound/{w}")).and_then(|b| wav_info(&b)).map_or(false, |i| i.1));
        let hint = e.get("targetname").filter(|t| !t.is_empty()).unwrap_or("ambient").to_string();
        if loops {
            let origin = e.get("origin").and_then(parse_origin);
            let everywhere = flags & 1 != 0;
            let rule = Rule { looping: true, waves, time: (0.0, 0.0), vol: (vol, vol), pitch: (pitch * 100.0, pitch * 100.0), pos: Pos::None, level: 70.0 + 20.0 * (radius / 1250.0).log10() };
            let child = self.child(&rule, if everywhere { None } else { origin }, &hint)?;
            let body = format!("\t\tenable_child_events = true\n\t\tsoundevent_01 = \n\t\t[\n\t\t\t\"{child}\",\n\t\t]\n");
            return Some((self.add(&format!("{hint}_scape"), "amb.soundscapeParent.base", body), flags & 16 == 0, true));
        }
        let mut body = format!("\t\tvolume = {}\n\t\tpitch = {}\n", num(vol), num(pitch));
        let base = if flags & 1 != 0 {
            "amb.looping.stereo.base"
        } else {
            body.push_str(&dist_curve(radius));
            "amb.base"
        };
        body.push_str(&vsnd(&waves));
        Some((self.add(&hint, base, body), flags & 16 == 0, false))
    }

    fn child(&mut self, r: &Rule, pos: Option<V3>, hint: &str) -> Option<String> {
        let waves = self.usable(&r.waves);
        if waves.is_empty() {
            return None;
        }
        let pitch = (r.pitch.0 + r.pitch.1) / 2.0 / 100.0;
        let radius = level_to_radius(r.level);
        let at = |p: &V3| format!("\t\tposition = [ {}, {}, {} ]\n\t\tuse_world_position = true\n", num(p.x), num(p.y), num(p.z));
        let mut body = String::new();
        let base;
        if r.looping {
            let vol = (r.vol.0 + r.vol.1) / 2.0;
            body.push_str(&format!("\t\tvolume = {}\n\t\tpitch = {}\n", num(vol), num(pitch)));
            match &pos {
                Some(p) => {
                    base = "amb.looping.atXYZ.base";
                    body.push_str(&at(p));
                    body.push_str(&dist_curve(radius));
                }
                None => base = "amb.looping.stereo.base",
            }
        } else {
            body.push_str(&format!(
                "\t\tdelay = {}\n\t\tvolume = {}\n\t\tvolume_random_min = {}\n\t\tvolume_random_max = 0.0\n\t\tpitch = {}\n\t\tpitch_random_min = {}\n\t\tpitch_random_max = {}\n\t\tretrigger_interval_min = {}\n\t\tretrigger_interval_max = {}\n",
                num(r.time.0),
                num(r.vol.1),
                num(r.vol.0 - r.vol.1),
                num(pitch),
                num((r.pitch.0 - 100.0) / 100.0 - (pitch - 1.0)),
                num((r.pitch.1 - 100.0) / 100.0 - (pitch - 1.0)),
                num(r.time.0),
                num(r.time.1)
            ));
            match &pos {
                Some(p) => {
                    base = "amb.intermittent.atXYZ.base";
                    body.push_str(&at(p));
                    body.push_str(&dist_curve(radius));
                }
                None => base = "amb.intermittent.randomAroundPlayer.base",
            }
        }
        body.push_str(&vsnd(&waves));
        Some(self.add(hint, base, body))
    }

    /// Soundscape parent event for `name` with the given resolved positions.
    fn soundscape(&mut self, name: &str, positions: &[Option<V3>; 8]) -> Option<String> {
        let mut rules = vec![];
        if !expand(&self.db, name, 1.0, 0, &mut rules) {
            self.out.log.push(format!("  sound: soundscape '{name}' not found in the map's or the game's soundscape scripts"));
            return None;
        }
        let mut kids = vec![];
        for (i, r) in rules.iter().enumerate() {
            let pos = match &r.pos {
                Pos::Index(n) => match positions.get(*n).copied().flatten() {
                    Some(p) => Some(p),
                    None => {
                        self.out.log.push(format!("  sound: soundscape '{name}' uses position {n} but the env_soundscape has no such target; playing it non-positioned"));
                        None
                    }
                },
                _ => None,
            };
            if let Some(c) = self.child(r, pos, &format!("{}_{}", safe(name), i + 1)) {
                kids.push(c);
            }
        }
        if kids.is_empty() {
            return None;
        }
        let mut body = String::from("\t\tenable_child_events = true\n\t\tsoundevent_01 = \n\t\t[\n");
        for k in &kids {
            body.push_str(&format!("\t\t\t\"{k}\",\n"));
        }
        body.push_str("\t\t]\n");
        Some(self.add(name, "amb.soundscapeParent.base", body))
    }
}


fn new_input(old: &str, soundscape: bool) -> Option<&'static str> {
    match (old.to_ascii_lowercase().as_str(), soundscape) {
        ("playsound", false) => Some("StartSound"),
        ("stopsound", false) => Some("StopSound"),
        ("playsound", true) => Some("Enable"),
        ("stopsound", true) => Some("Disable"),
        _ => None,
    }
}

pub fn convert(vmf: &mut Vmf, files: &Files, map: &str) -> Output {
    let mut cx = Ctx { map: safe(map), files, db: Db::load(files, map), out: Output::default(), origins: HashMap::new(), by_body: HashMap::new(), wave_ok: HashMap::new(), n: 0 };
    for e in vmf.roots.iter().filter(|r| r.name.eq_ignore_ascii_case("entity")) {
        if let (Some(t), Some(o)) = (e.get("targetname"), e.get("origin").and_then(parse_origin)) {
            cx.origins.entry(t.to_string()).or_insert(o);
        }
    }
    let (mut n_amb, mut n_ss, mut n_loop) = (0, 0, 0);
    // converted ambient_generic targetnames (their inputs get renamed afterwards)
    let mut io: BTreeMap<String, bool> = BTreeMap::new();
    for i in 0..vmf.roots.len() {
        if !vmf.roots[i].name.eq_ignore_ascii_case("entity") {
            continue;
        }
        let class = vmf.roots[i].get("classname").unwrap_or("").to_ascii_lowercase();
        match class.as_str() {
            "ambient_generic" => {
                let e = vmf.roots[i].clone();
                let Some((ev, start, scape)) = cx.ambient(&e) else { continue };
                let radius = e.get("radius").and_then(parse_f).filter(|r| *r > 0.0).unwrap_or(1250.0);
                let everywhere = e.get("spawnflags").and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(0) & 1 != 0;
                let e = &mut vmf.roots[i];
                e.props.retain(|(k, _)| !["message", "health", "radius", "pitch", "pitchstart", "spawnflags", "sourceentityname", "preset", "volstart", "fadeinsecs", "fadeoutsecs", "lfotype", "lforate", "lfomodpitch", "lfomodvol", "cspinup"].iter().any(|x| k.eq_ignore_ascii_case(x)));
                if scape {
                    e.set("classname", "env_soundscape".into());
                    e.set("soundscape", ev);
                    e.set("radius", if everywhere { "-1".to_string() } else { num(radius).trim_end_matches(".0").to_string() });
                    e.set("StartDisabled", if start { "0" } else { "1" }.into());
                    n_loop += 1;
                } else {
                    e.set("classname", "point_soundevent".into());
                    e.set("soundName", ev);
                    e.set("startOnSpawn", if start { "1" } else { "0" }.into());
                    n_amb += 1;
                }
                if let Some(t) = e.get("targetname").filter(|t| !t.is_empty()) {
                    io.insert(t.to_string(), scape);
                }
            }
            "env_soundscape" | "env_soundscape_proxy" | "env_soundscape_triggerable" => {
                let e = vmf.roots[i].clone();
                let name = e.get("soundscape").or_else(|| e.get("MainSoundscapeName")).unwrap_or("").trim().to_string();
                if name.is_empty() {
                    continue;
                }
                let mut pos: [Option<V3>; 8] = [None; 8];
                let mut src = e.clone();
                if class == "env_soundscape_proxy" {
                    // the proxy borrows the positions of the soundscape entity it names
                    if let Some(main) = vmf.roots.iter().find(|r| r.get("targetname").map_or(false, |t| t.eq_ignore_ascii_case(&name))) {
                        src = main.clone();
                    }
                }
                let sname = if class == "env_soundscape_proxy" { src.get("soundscape").unwrap_or(&name).to_string() } else { name.clone() };
                for (k, slot) in pos.iter_mut().enumerate() {
                    if let Some(t) = src.get(&format!("position{k}")).filter(|t| !t.is_empty()) {
                        *slot = cx.origins.get(t).copied();
                    }
                }
                let Some(ev) = cx.soundscape(&sname, &pos) else { continue };
                let e = &mut vmf.roots[i];
                e.props.retain(|(k, _)| !k.eq_ignore_ascii_case("MainSoundscapeName"));
                e.set("classname", "env_soundscape".into());
                e.set("soundscape", ev);
                if class == "env_soundscape_triggerable" {
                    cx.out.log.push("  sound: env_soundscape_triggerable has no CS2 equivalent for its trigger; it became a plain radius env_soundscape".into());
                }
                n_ss += 1;
            }
            _ => {}
        }
    }
    // I/O aimed at converted ambient_generics
    let mut dropped_io = 0;
    if !io.is_empty() {
        for r in vmf.roots.iter_mut() {
            for c in r.children.iter_mut().filter(|c| c.name.eq_ignore_ascii_case("connections")) {
                for (_, v) in c.props.iter_mut() {
                    let parts: Vec<&str> = v.splitn(5, ',').collect();
                    if parts.len() >= 2 && io.contains_key(parts[0]) {
                        match new_input(parts[1], io[parts[0]]) {
                            Some(ni) => {
                                let mut p: Vec<String> = parts.iter().map(|s| s.to_string()).collect();
                                p[1] = ni.to_string();
                                *v = p.join(",");
                            }
                            None => dropped_io += 1,
                        }
                    }
                }
            }
        }
    }
    cx.out.log.insert(0, format!("sound: {n_amb} one-shot ambient_generic -> point_soundevent, {n_loop} looping ambient_generic -> env_soundscape, {n_ss} soundscape entities -> env_soundscape, {} soundevents, {} sound files", cx.out.events.len(), cx.out.waves.len()));
    if dropped_io > 0 {
        cx.out.log.push(format!("  sound: {dropped_io} outputs target sound inputs with no point_soundevent equivalent (ToggleSound, FadeIn, Volume, ...); they are left as they were"));
    }
    if vmf.roots.iter().any(|r| r.get("classname").map_or(false, |c| c.eq_ignore_ascii_case("trigger_soundscape"))) {
        cx.out.log.push("  sound: trigger_soundscape is not converted (CS2 only has env_soundscape radii)".into());
    }
    cx.out
}

/// The text between the two markers, or the fresh file.
pub fn merge_vsndevts(existing: Option<&str>, events: &BTreeMap<String, String>) -> String {
    let mut block = format!("\t{BEGIN}\n");
    for e in events.values() {
        block.push_str(e);
    }
    block.push_str(&format!("\t{END}\n"));
    let existing = existing.map(|t| t.replace("\r\n", "\n"));
    match existing {
        None => format!("{HEADER}\n{{\n{block}\n{TEMPLATES}}}\n"),
        Some(mut t) => {
            if let (Some(a), Some(b)) = (t.find(BEGIN), t.find(END)) {
                let a = t[..a].rfind('\n').map_or(0, |i| i + 1);
                let b = t[b..].find('\n').map_or(t.len(), |i| b + i + 1);
                t.replace_range(a..b, "");
            }
            let open = t.find("\n{").map(|i| i + 2).and_then(|i| t[i..].find('\n').map(|j| i + j + 1));
            match open {
                Some(i) => {
                    t.insert_str(i, &block);
                    t
                }
                None => format!("{HEADER}\n{{\n{block}\n{TEMPLATES}}}\n"),
            }
        }
    }
}

/// Copy the waves and write the soundevents file into the addon's content folder.
pub fn write(out: &Output, files: &Files, addon_content: &Path) -> Result<(), String> {
    for w in &out.waves {
        let dest = addon_content.join("sounds").join(w);
        if dest.exists() {
            continue;
        }
        if let Some(b) = files.read(&format!("sound/{w}")) {
            if let Some(p) = dest.parent() {
                fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
            }
            fs::write(&dest, b).map_err(|e| format!("{}: {e}", dest.display()))?;
        }
    }
    if out.events.is_empty() {
        return Ok(());
    }
    let dest = addon_content.join("soundevents/soundevents_addon.vsndevts");
    let existing = fs::read_to_string(&dest).ok();
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    fs::write(&dest, merge_vsndevts(existing.as_deref(), &out.events).replace('\n', "\r\n")).map_err(|e| format!("{}: {e}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(loop_cue: bool) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
        b.extend_from_slice(b"fmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0");
        if loop_cue {
            b.extend_from_slice(b"cue \x1c\0\0\0\x01\0\0\0");
            b.extend_from_slice(&[0u8; 24]);
        }
        b
    }

    fn files(items: &[(&str, Vec<u8>)]) -> Files {
        let pak = items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        Files::open(None, pak).0
    }

    #[test]
    fn wave_names_and_levels() {
        assert_eq!(clean_wave("*#Ambient\\Wind.WAV"), "ambient/wind.wav");
        assert_eq!(sound_level("SNDLVL_80dB"), 80.0);
        assert_eq!(sound_level("SNDLVL_NORM"), 75.0);
        assert!((level_to_radius(70.0) - 1250.0).abs() < 1.0);
        assert!(level_to_radius(76.0) > 2400.0);
    }

    #[test]
    fn wav_loop_detection() {
        assert_eq!(wav_info(&wav(true)), Some((1, true)));
        assert_eq!(wav_info(&wav(false)), Some((1, false)));
        assert_eq!(wav_info(b"nope"), None);
    }

    #[test]
    fn ambient_generic_becomes_point_soundevent_and_io_is_renamed() {
        let mut v = Vmf::parse("entity\n{\n\"id\" \"4\"\n\"classname\" \"ambient_generic\"\n\"targetname\" \"hum\"\n\"origin\" \"10 20 30\"\n\"message\" \"#redemption/hum.wav\"\n\"health\" \"5\"\n\"radius\" \"800\"\n\"spawnflags\" \"16\"\n}\nentity\n{\n\"id\" \"5\"\n\"classname\" \"func_button\"\nconnections\n{\n\"OnPressed\" \"hum,PlaySound,,0,-1\"\n\"OnDamaged\" \"hum,ToggleSound,,0,-1\"\n}\n}\n").unwrap();
        let f = files(&[("sound/redemption/hum.wav", wav(false))]);
        let o = convert(&mut v, &f, "kz_x");
        let e = &v.roots[0];
        assert_eq!(e.get("classname"), Some("point_soundevent"));
        assert_eq!(e.get("startOnSpawn"), Some("0"));
        assert!(e.get("message").is_none());
        let name = e.get("soundName").unwrap();
        let text = &o.events[name];
        assert!(text.contains("base = \"amb.base\"") && text.contains("volume = 0.5") && text.contains("sounds/redemption/hum.vsnd") && text.contains("800.0, 0.0"), "{text}");
        let c = &v.roots[1].children[0];
        assert_eq!(c.props[0].1, "hum,StartSound,,0,-1");
        assert_eq!(c.props[1].1, "hum,ToggleSound,,0,-1");
        assert!(o.waves.contains("redemption/hum.wav"));
    }

    #[test]
    fn looping_ambient_becomes_env_soundscape() {
        let mut v = Vmf::parse("entity\n{\n\"id\" \"4\"\n\"classname\" \"ambient_generic\"\n\"targetname\" \"wind\"\n\"origin\" \"10 20 30\"\n\"message\" \"amb/wind.wav\"\n\"radius\" \"900\"\n}\nentity\n{\n\"id\" \"5\"\n\"classname\" \"func_button\"\nconnections\n{\n\"OnPressed\" \"wind,StopSound,,0,-1\"\n}\n}\n").unwrap();
        let o = convert(&mut v, &files(&[("sound/amb/wind.wav", wav(true))]), "m");
        let e = &v.roots[0];
        assert_eq!(e.get("classname"), Some("env_soundscape"));
        assert_eq!(e.get("radius"), Some("900"));
        assert_eq!(e.get("StartDisabled"), Some("0"));
        assert_eq!(e.get("origin"), Some("10 20 30"));
        let parent = &o.events[e.get("soundscape").unwrap()];
        assert!(parent.contains("amb.soundscapeParent.base") && parent.contains("enable_child_events = true"));
        let all: String = o.events.values().cloned().collect();
        assert!(all.contains("amb.looping.atXYZ.base") && all.contains("position = [ 10.0, 20.0, 30.0 ]"), "{all}");
        assert_eq!(v.roots[1].children[0].props[0].1, "wind,Disable,,0,-1");
    }

    #[test]
    fn play_everywhere_uses_the_stereo_base() {
        let mut v = Vmf::parse("entity\n{\n\"id\" \"4\"\n\"classname\" \"ambient_generic\"\n\"origin\" \"0 0 0\"\n\"message\" \"a.wav\"\n\"spawnflags\" \"1\"\n}\n").unwrap();
        let o = convert(&mut v, &files(&[("sound/a.wav", wav(false))]), "m");
        assert!(o.events.values().next().unwrap().contains("amb.looping.stereo.base"));
    }

    #[test]
    fn missing_wave_leaves_the_entity_alone() {
        let mut v = Vmf::parse("entity\n{\n\"id\" \"4\"\n\"classname\" \"ambient_generic\"\n\"message\" \"gone.wav\"\n}\n").unwrap();
        let o = convert(&mut v, &files(&[]), "m");
        assert_eq!(v.roots[0].get("classname"), Some("ambient_generic"));
        assert!(o.log.iter().any(|l| l.contains("not found")));
    }

    #[test]
    fn soundscape_rules_become_child_events() {
        let ss = "\"Map.Wind\"\n{\n\"dsp\" \"1\"\n\"playlooping\"\n{\n\"volume\" \"0.6\"\n\"pitch\" \"100\"\n\"wave\" \"ambient/wind.wav\"\n}\n\"playrandom\"\n{\n\"time\" \"10,20\"\n\"volume\" \"0.2,0.4\"\n\"pitch\" \"90,110\"\n\"position\" \"0\"\n\"soundlevel\" \"SNDLVL_70dB\"\n\"rndwave\"\n{\n\"wave\" \"ambient/a.wav\"\n\"wave\" \"ambient/b.wav\"\n}\n}\n}\n";
        let mut v = Vmf::parse("entity\n{\n\"id\" \"1\"\n\"classname\" \"info_target\"\n\"targetname\" \"p0\"\n\"origin\" \"100 200 300\"\n}\nentity\n{\n\"id\" \"2\"\n\"classname\" \"env_soundscape\"\n\"origin\" \"0 0 0\"\n\"radius\" \"500\"\n\"soundscape\" \"Map.Wind\"\n\"position0\" \"p0\"\n}\n").unwrap();
        let f = files(&[("scripts/soundscapes_m.txt", ss.as_bytes().to_vec()), ("sound/ambient/wind.wav", wav(true)), ("sound/ambient/a.wav", wav(false)), ("sound/ambient/b.wav", wav(false))]);
        let o = convert(&mut v, &f, "m");
        let e = &v.roots[1];
        let parent = e.get("soundscape").unwrap();
        assert_ne!(parent, "Map.Wind");
        let ptext = &o.events[parent];
        assert!(ptext.contains("amb.soundscapeParent.base") && ptext.contains("enable_child_events = true"), "{ptext}");
        let all: String = o.events.values().cloned().collect();
        assert!(all.contains("amb.looping.stereo.base"));
        assert!(all.contains("amb.intermittent.atXYZ.base") && all.contains("position = [ 100.0, 200.0, 300.0 ]"), "{all}");
        assert!(all.contains("retrigger_interval_max = 20.0") && all.contains("ambient/b.vsnd"));
        assert_eq!(e.get("radius"), Some("500"));
    }

    #[test]
    fn vsndevts_merge_is_idempotent_and_keeps_templates() {
        let mut ev = BTreeMap::new();
        ev.insert("a".to_string(), "\t\"a\" = \n\t{\n\t}\n".to_string());
        let first = merge_vsndevts(None, &ev);
        assert!(first.contains("\"amb.base\"") && first.contains(BEGIN));
        ev.insert("b".to_string(), "\t\"b\" = \n\t{\n\t}\n".to_string());
        let second = merge_vsndevts(Some(&first), &ev);
        assert_eq!(second.matches(BEGIN).count(), 1);
        assert!(second.contains("\"b\"") && second.contains("\"amb.base\""));
        assert_eq!(merge_vsndevts(Some(&second), &ev), second);
        assert!(second.trim_end().ends_with('}'));
    }
}
