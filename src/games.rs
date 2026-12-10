//! Which Source 1 games are installed, and where their files (materials, models, sounds, scripts) live.
//!
//! A map made for Portal, Portal 2 or Left 4 Dead 2 uses that game's materials and models, not CS:GO's. For each
//! game that is installed this module works out the folders and packs the game itself searches, in its order:
//!
//! * the install is found through Steam's own `appmanifest_<appid>.acf` (which names the folder), then by the
//!   usual folder name under `steamapps/common`, in every Steam library;
//! * the search paths are read from the game's own `gameinfo.txt` (`SearchPaths`): `|gameinfo_path|`,
//!   `|all_source_engine_paths|`, relative folders and `.vpk` entries are understood, `custom/*` style wildcards,
//!   `gamebin`, download and low-violence (`game_lv`) entries are skipped. A built-in list for each game fills in
//!   anything the file does not give (and stands in for a missing or unreadable `gameinfo.txt`);
//! * folders and packs that are not there (a DLC that is not installed) are dropped.
//!
//! Which game a map belongs to only decides the *order* the installed games are searched in; every installed
//! game is still searched, so a material the map's own game lacks is found in another one.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GameId {
    Csgo,
    Portal,
    Portal2,
    L4d2,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GameDef {
    pub id: GameId,
    /// Short name for `--game`.
    pub key: &'static str,
    pub name: &'static str,
    pub app_id: u32,
    /// Other spellings `--game` accepts (compared with letters and digits only, any case).
    pub aliases: &'static [&'static str],
    /// Folder names under `steamapps/common`, tried when Steam's app manifest is not found.
    pub install_dirs: &'static [&'static str],
    /// Folder inside the install that holds `gameinfo.txt`.
    pub game_dir: &'static str,
    /// `SearchPaths` lines (same syntax as gameinfo.txt) added after the game's own.
    pub fallback: &'static str,
}

pub const GAMES: &[GameDef] = &[
    GameDef {
        id: GameId::Csgo,
        key: "csgo",
        name: "Counter-Strike: Global Offensive",
        app_id: 730,
        aliases: &["cs:go", "csgolegacy", "counterstrikeglobaloffensive"],
        install_dirs: &["csgo legacy", "csgo_legacy", "Counter-Strike Global Offensive"],
        game_dir: "csgo",
        fallback: "game |gameinfo_path|.",
    },
    GameDef {
        id: GameId::Portal2,
        key: "portal2",
        name: "Portal 2",
        app_id: 620,
        aliases: &["p2"],
        install_dirs: &["Portal 2"],
        game_dir: "portal2",
        // Valve's mod template for Portal 2 mounts dlc2, dlc1 and the game folder; dlc3 is where the
        // Perpetual Testing Initiative and workshop overrides live when present.
        fallback: "game update\ngame portal2_dlc3\ngame portal2_dlc2\ngame portal2_dlc1\ngame |gameinfo_path|.",
    },
    GameDef {
        id: GameId::L4d2,
        key: "l4d2",
        name: "Left 4 Dead 2",
        app_id: 550,
        aliases: &["lfd2", "left4dead2", "left4dead"],
        install_dirs: &["Left 4 Dead 2"],
        game_dir: "left4dead2",
        // From Left 4 Dead 2's own gameinfo.txt: update, dlc3..dlc1, the game folder, hl2.
        fallback: "game update\ngame left4dead2_dlc3\ngame left4dead2_dlc2\ngame left4dead2_dlc1\ngame |gameinfo_path|.\ngame hl2",
    },
    GameDef {
        id: GameId::Portal,
        key: "portal",
        name: "Portal",
        app_id: 400,
        aliases: &["portal1"],
        install_dirs: &["Portal"],
        game_dir: "portal",
        // Portal keeps its content in packs and borrows Half-Life 2's textures, sounds and models.
        fallback: "game |all_source_engine_paths|portal/portal_pak.vpk\n\
                   game |all_source_engine_paths|hl2/hl2_pak.vpk\n\
                   game |all_source_engine_paths|hl2/hl2_textures.vpk\n\
                   game |all_source_engine_paths|hl2/hl2_sound_vo_english.vpk\n\
                   game |all_source_engine_paths|hl2/hl2_sound_misc.vpk\n\
                   game |all_source_engine_paths|hl2/hl2_misc.vpk\n\
                   platform |all_source_engine_paths|platform/platform_misc.vpk\n\
                   game |all_source_engine_paths|portal\n\
                   game |all_source_engine_paths|hl2",
    },
];

pub fn def(id: GameId) -> &'static GameDef {
    GAMES.iter().find(|g| g.id == id).expect("every GameId has a definition")
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// `--game` value -> game. Accepts the short key, the full name and the aliases, in any case.
pub fn by_key(s: &str) -> Option<&'static GameDef> {
    let want = squash(s);
    if want.is_empty() {
        return None;
    }
    GAMES.iter().find(|g| squash(g.key) == want || squash(g.name) == want || g.aliases.iter().any(|a| squash(a) == want))
}

/// The keys `--game` accepts, for error messages.
pub fn keys() -> String {
    GAMES.iter().map(|g| g.key).collect::<Vec<_>>().join(", ")
}

/// One entry of a gameinfo `SearchPaths` block that mounts game content.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Mount {
    /// A folder: its loose files, and the `pak01_dir.vpk` the engine mounts automatically from it.
    Dir(PathBuf),
    /// One named pack (`foo.vpk` in gameinfo means `foo_dir.vpk` and its numbered chunks on disk).
    Pack(PathBuf),
}

/// A game found on this PC, with everything cs2imp reads from it.
#[derive(Clone, Debug)]
pub struct InstalledGame {
    pub def: &'static GameDef,
    /// The install folder (`steamapps/common/Portal 2`); `|all_source_engine_paths|` in gameinfo means this.
    pub root: PathBuf,
    /// The folder with `gameinfo.txt`.
    pub game_dir: PathBuf,
    /// Loose-file folders, in search order.
    pub dirs: Vec<PathBuf>,
    /// `*_dir.vpk` packs, in search order.
    pub packs: Vec<PathBuf>,
}

impl InstalledGame {
    /// CS:GO as cs2imp has always handled it: the game folder plus every `*_dir.vpk` in it.
    pub fn csgo(game_dir: &Path) -> InstalledGame {
        let mut packs: Vec<PathBuf> = fs::read_dir(game_dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().to_ascii_lowercase().ends_with("_dir.vpk")))
                    .collect()
            })
            .unwrap_or_default();
        packs.sort();
        InstalledGame { def: def(GameId::Csgo), root: game_dir.parent().map(Path::to_path_buf).unwrap_or_else(|| game_dir.to_path_buf()), game_dir: game_dir.to_path_buf(), dirs: vec![game_dir.to_path_buf()], packs }
    }

    /// A Steam install of `def` at `root`: read its gameinfo.txt, add the built-in list, keep what exists.
    pub fn from_install(def: &'static GameDef, root: &Path) -> InstalledGame {
        let game_dir = root.join(def.game_dir);
        let info = fs::read_to_string(game_dir.join("gameinfo.txt")).unwrap_or_default();
        let mut mounts = parse_search_paths(&info, root, &game_dir);
        mounts.extend(parse_search_paths(&format!("SearchPaths\n{{\n{}\n}}\n", def.fallback), root, &game_dir));
        let (mut dirs, mut packs) = (vec![], vec![]);
        let mut seen: HashSet<Mount> = HashSet::new();
        for m in mounts {
            if !seen.insert(m.clone()) {
                continue;
            }
            match m {
                Mount::Dir(d) => {
                    if d.is_dir() {
                        let pak01 = d.join("pak01_dir.vpk");
                        if pak01.is_file() && !packs.contains(&pak01) {
                            packs.push(pak01);
                        }
                        dirs.push(d);
                    }
                }
                Mount::Pack(p) => {
                    if p.is_file() && !packs.contains(&p) {
                        packs.push(p);
                    }
                }
            }
        }
        InstalledGame { def, root: root.to_path_buf(), game_dir, dirs, packs }
    }

    /// Human-readable lines for `cs2imp games`.
    pub fn describe(&self) -> Vec<String> {
        let mut v = vec![format!("{} ({})", self.def.name, self.def.key), format!("  install: {}", self.root.display()), format!("  game folder: {}", self.game_dir.display())];
        for d in &self.dirs {
            v.push(format!("  folder: {}", d.display()));
        }
        for p in &self.packs {
            v.push(format!("  pack:   {}", p.display()));
        }
        v
    }
}

// ---- gameinfo.txt ----

fn strip_comment(line: &str) -> &str {
    let mut inq = false;
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => inq = !inq,
            b'/' if !inq && b.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

/// Quoted or bare words of a line; `{` and `}` outside quotes are words of their own. The flag says "was quoted".
fn tokens(line: &str) -> Vec<(String, bool)> {
    let mut out = vec![];
    let cs: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '"' {
            let mut s = String::new();
            i += 1;
            while i < cs.len() && cs[i] != '"' {
                s.push(cs[i]);
                i += 1;
            }
            i += 1;
            out.push((s, true));
        } else if c == '{' || c == '}' {
            out.push((c.to_string(), false));
            i += 1;
        } else {
            let mut s = String::new();
            while i < cs.len() && !cs[i].is_whitespace() && cs[i] != '"' && cs[i] != '{' && cs[i] != '}' {
                s.push(cs[i]);
                i += 1;
            }
            out.push((s, false));
        }
    }
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| &s[prefix.len()..])
}

/// A `SearchPaths` value as a path. `|gameinfo_path|` is the folder with gameinfo.txt, `|all_source_engine_paths|`
/// the install folder; anything else relative is relative to the install folder. `None` for wildcard entries.
fn resolve(value: &str, root: &Path, game_dir: &Path) -> Option<PathBuf> {
    let v = value.trim().replace('\\', "/");
    if v.is_empty() || v.ends_with('*') {
        return None;
    }
    let (base, rest): (&Path, &str) = if let Some(r) = strip_prefix_ci(&v, "|gameinfo_path|") {
        (game_dir, r)
    } else if let Some(r) = strip_prefix_ci(&v, "|all_source_engine_paths|") {
        (root, r)
    } else if v.starts_with('/') || v.as_bytes().get(1) == Some(&b':') {
        // an absolute path
        return Some(PathBuf::from(v));
    } else {
        (root, v.as_str())
    };
    let mut p = base.to_path_buf();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            x => p.push(x),
        }
    }
    Some(p)
}

/// The content-mounting entries of the `SearchPaths` block in `gameinfo`, in file order, without repeats.
/// Entries whose keys are `gamebin`, `game_lv` (low-violence replacements) or `download`, wildcard folders
/// (`custom/*`) and anything that is not a folder or a `.vpk` are left out.
pub fn parse_search_paths(gameinfo: &str, root: &Path, game_dir: &Path) -> Vec<Mount> {
    let mut out: Vec<Mount> = vec![];
    let (mut pending, mut inside, mut depth) = (false, false, 0usize);
    'lines: for raw in gameinfo.lines() {
        let toks = tokens(strip_comment(raw));
        let mut i = 0;
        while i < toks.len() {
            let (t, quoted) = (&toks[i].0, toks[i].1);
            if !quoted && t == "{" {
                if inside {
                    depth += 1;
                } else if pending {
                    inside = true;
                    pending = false;
                    depth = 1;
                }
                i += 1;
                continue;
            }
            if !quoted && t == "}" {
                if inside {
                    depth -= 1;
                    if depth == 0 {
                        break 'lines;
                    }
                }
                i += 1;
                continue;
            }
            if !inside {
                if t.eq_ignore_ascii_case("searchpaths") {
                    pending = true;
                }
                i += 1;
                continue;
            }
            // inside SearchPaths: `key value`
            let Some((value, _)) = toks.get(i + 1).filter(|(v, q)| *q || (v != "{" && v != "}")) else {
                i += 1;
                continue;
            };
            let parts: Vec<String> = t.to_ascii_lowercase().split('+').map(|s| s.to_string()).collect();
            let excluded = parts.iter().any(|p| matches!(p.as_str(), "gamebin" | "game_lv" | "download"));
            let mounts = parts.iter().any(|p| matches!(p.as_str(), "game" | "mod" | "platform"));
            if mounts && !excluded {
                if let Some(path) = resolve(value, root, game_dir) {
                    let m = if path.to_string_lossy().to_ascii_lowercase().ends_with(".vpk") { Mount::Pack(pack_path(&path)) } else { Mount::Dir(path) };
                    if !out.contains(&m) {
                        out.push(m);
                    }
                }
            }
            i += 2;
        }
    }
    out
}

/// `dir/foo.vpk` as written in gameinfo -> `dir/foo_dir.vpk` on disk.
fn pack_path(p: &Path) -> PathBuf {
    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let stem = name[..name.len() - 4].to_string();
    let stem = stem.strip_suffix("_dir").unwrap_or(&stem).to_string();
    p.with_file_name(format!("{stem}_dir.vpk"))
}

// ---- finding installs ----

/// `"installdir" "Portal 2"` from a Steam `appmanifest_<appid>.acf`.
pub fn parse_acf_installdir(acf: &str) -> Option<String> {
    acf.lines().find_map(|l| {
        let p: Vec<&str> = l.split('"').collect();
        (p.len() >= 4 && p[1].eq_ignore_ascii_case("installdir") && !p[3].is_empty()).then(|| p[3].to_string())
    })
}

/// The install folder of `def` in one of the Steam libraries `roots`, or `None`. A folder only counts when its
/// game folder holds a `gameinfo.txt`.
pub fn find_install(def: &GameDef, roots: &[PathBuf]) -> Option<PathBuf> {
    for r in roots {
        let steamapps = r.join("steamapps");
        let mut names: Vec<String> = vec![];
        if let Ok(t) = fs::read_to_string(steamapps.join(format!("appmanifest_{}.acf", def.app_id))) {
            names.extend(parse_acf_installdir(&t));
        }
        names.extend(def.install_dirs.iter().map(|s| s.to_string()));
        for n in names {
            let root = steamapps.join("common").join(n);
            if root.join(def.game_dir).join("gameinfo.txt").is_file() {
                return Some(root);
            }
        }
    }
    None
}

/// Every supported game found in the Steam libraries `roots`, in the default search order: CS:GO (given by the
/// caller, who knows where it is), Portal 2, Left 4 Dead 2, Portal.
pub fn detect_in(roots: &[PathBuf], csgo: Option<&Path>) -> Vec<InstalledGame> {
    let mut v = vec![];
    if let Some(d) = csgo {
        v.push(InstalledGame::csgo(d));
    }
    for id in [GameId::Portal2, GameId::L4d2, GameId::Portal] {
        let d = def(id);
        if let Some(root) = find_install(d, roots) {
            v.push(InstalledGame::from_install(d, &root));
        }
    }
    v
}

/// Same, in this PC's Steam libraries.
pub fn detect(csgo: Option<&Path>) -> Vec<InstalledGame> {
    detect_in(&crate::job::steam_roots(), csgo)
}

/// `all` with `preferred` (the game the map was made for) moved to the front; the others keep their order.
pub fn ordered(mut all: Vec<InstalledGame>, preferred: Option<GameId>) -> Vec<InstalledGame> {
    if let Some(p) = preferred {
        if let Some(i) = all.iter().position(|g| g.def.id == p) {
            let g = all.remove(i);
            all.insert(0, g);
        }
    }
    all
}

// ---- which game is a map from? ----

fn classnames(entities: &str) -> HashSet<String> {
    entities
        .lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.split('"').collect();
            (p.len() >= 4 && p[1].eq_ignore_ascii_case("classname")).then(|| p[3].to_ascii_lowercase())
        })
        .collect()
}

const L4D_ENTITIES: &[&str] = &[
    "info_survivor_position", "info_survivor_rescue", "info_zombie_spawn", "info_director", "trigger_finale", "func_playerinfected_clip",
    "prop_door_rotating_checkpoint",
];
const PORTAL2_ONLY_ENTITIES: &[&str] = &[
    "env_portal_laser", "prop_laser_catcher", "prop_laser_relay", "prop_tractor_beam", "projected_wall_entity", "prop_wall_projector",
    "trigger_catapult", "info_coop_spawn", "prop_weighted_cube", "func_portal_orientation", "prop_under_button", "prop_under_floor_button",
    "func_placement_clip",
];
const PORTAL_ENTITIES: &[&str] = &[
    "prop_portal", "weapon_portalgun", "func_portal_detector", "func_portal_bumper", "trigger_portal_cleanser", "npc_portal_turret_floor",
    "prop_energy_ball", "point_energy_ball_launcher", "prop_testchamber_door", "func_portalled",
];
const CSGO_ENTITIES: &[&str] = &["info_player_terrorist", "info_player_counterterrorist", "func_buyzone", "func_bomb_target", "hostage_entity"];

/// Best guess at the game a map was made for, from its header and entities. Only a hint for search order: a wrong
/// guess costs nothing but which game's version of a shared material wins. `None` when nothing gives it away.
///
/// * a Left 4 Dead 2 style lump directory, or Left 4 Dead entities -> Left 4 Dead 2
/// * Portal 2 only entities (lasers, tractor beams, co-op spawns) -> Portal 2
/// * portal gun / portal entities: Portal on a BSP version 20 or older (Portal is 19), else Portal 2 (21)
/// * buy zones, bomb targets, T / CT spawns -> CS:GO
pub fn guess(version: i32, layout: crate::bsp::Layout, entities: &str) -> Option<GameId> {
    let c = classnames(entities);
    let has = |list: &[&str]| list.iter().any(|n| c.contains(*n));
    if layout == crate::bsp::Layout::L4d2 || has(L4D_ENTITIES) {
        Some(GameId::L4d2)
    } else if has(PORTAL2_ONLY_ENTITIES) {
        Some(GameId::Portal2)
    } else if has(PORTAL_ENTITIES) {
        Some(if version <= 20 { GameId::Portal } else { GameId::Portal2 })
    } else if has(CSGO_ENTITIES) {
        Some(GameId::Csgo)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cs2imp_games_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn p(root: &Path, rel: &str) -> PathBuf {
        let mut x = root.to_path_buf();
        for part in rel.split('/') {
            x.push(part);
        }
        x
    }

    const L4D2_GAMEINFO: &str = "\"GameInfo\"\n{\n\tgame\t\"Left 4 Dead 2\"\n\tFileSystem\n\t{\n\t\tSteamAppId\t550\n\t\tSearchPaths\n\t\t{\n\t\t\tGame\t\t\t\tupdate\n\t\t\tGame\t\t\t\tleft4dead2_dlc3\n\t\t\tGame\t\t\t\tleft4dead2_dlc2\n\t\t\tGame\t\t\t\tleft4dead2_dlc1\n\t\t\tGame\t\t\t\t|gameinfo_path|.\n\t\t\tGame\t\t\t\thl2\n\t\t}\n\t}\n}\n";

    // Portal as Valve's SteamPipe guide for mods writes it (a superset of what the retail game mounts).
    const PORTAL_SEARCH: &str = "\"GameInfo\"\n{\n\tFileSystem\n\t{\n\t\tSteamAppId 400\n\t\tSearchPaths\n\t\t{\n\t\t\tgame+mod |gameinfo_path|.\n\t\t\tplatform |gameinfo_path|.\n\t\t\tgame_lv hl2/hl2_lv.vpk // low violence\n\t\t\tgame |all_source_engine_paths|portal/portal_pak.vpk\n\t\t\tgame |all_source_engine_paths|hl2/hl2_textures.vpk\n\t\t\tgame |all_source_engine_paths|hl2/hl2_misc.vpk\n\t\t\tplatform |all_source_engine_paths|platform/platform_misc.vpk\n\t\t\tmod+mod_write+default_write_path |gameinfo_path|.\n\t\t\tgame+game_write |gameinfo_path|.\n\t\t\tgamebin portal/bin\n\t\t\tgame |all_source_engine_paths|portal\n\t\t\tgame |all_source_engine_paths|hl2\n\t\t\tgame+custom_mod \"portal/custom/*\"\n\t\t\tgame+download portal/download\n\t\t\tplatform |all_source_engine_paths|platform\n\t\t}\n\t}\n}\n";

    #[test]
    fn reads_l4d2_search_paths_in_order() {
        let root = PathBuf::from("/steam/common/Left 4 Dead 2");
        let gd = root.join("left4dead2");
        let m = parse_search_paths(L4D2_GAMEINFO, &root, &gd);
        assert_eq!(
            m,
            vec![
                Mount::Dir(root.join("update")),
                Mount::Dir(root.join("left4dead2_dlc3")),
                Mount::Dir(root.join("left4dead2_dlc2")),
                Mount::Dir(root.join("left4dead2_dlc1")),
                Mount::Dir(gd.clone()),
                Mount::Dir(root.join("hl2")),
            ]
        );
    }

    #[test]
    fn pack_entries_become_dir_vpks_and_noise_is_skipped() {
        let root = PathBuf::from("/s/Portal");
        let gd = root.join("portal");
        let m = parse_search_paths(PORTAL_SEARCH, &root, &gd);
        assert_eq!(
            m,
            vec![
                Mount::Dir(gd.clone()),
                Mount::Pack(root.join("portal/portal_pak_dir.vpk")),
                Mount::Pack(root.join("hl2/hl2_textures_dir.vpk")),
                Mount::Pack(root.join("hl2/hl2_misc_dir.vpk")),
                Mount::Pack(root.join("platform/platform_misc_dir.vpk")),
                Mount::Dir(root.join("hl2")),
                Mount::Dir(root.join("platform")),
            ],
            "gamebin, game_lv, download and custom/* wildcards are not content folders"
        );
    }

    #[test]
    fn gameinfo_without_search_paths_gives_nothing() {
        assert!(parse_search_paths("\"GameInfo\" { game \"x\" }", Path::new("/r"), Path::new("/r/g")).is_empty());
        assert!(parse_search_paths("", Path::new("/r"), Path::new("/r/g")).is_empty());
    }

    #[test]
    fn acf_install_dir() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal 2\"\n\t\"installdir\"\t\t\"Portal 2 Renamed\"\n}\n";
        assert_eq!(parse_acf_installdir(acf).as_deref(), Some("Portal 2 Renamed"));
        assert_eq!(parse_acf_installdir("\"AppState\" { }"), None);
    }

    #[test]
    fn game_names_are_forgiving() {
        assert_eq!(by_key("portal2").map(|g| g.id), Some(GameId::Portal2));
        assert_eq!(by_key("Portal 2").map(|g| g.id), Some(GameId::Portal2));
        assert_eq!(by_key("portal").map(|g| g.id), Some(GameId::Portal));
        assert_eq!(by_key("LFD 2").map(|g| g.id), Some(GameId::L4d2));
        assert_eq!(by_key("left-4-dead-2").map(|g| g.id), Some(GameId::L4d2));
        assert_eq!(by_key("CS:GO").map(|g| g.id), Some(GameId::Csgo));
        assert_eq!(by_key("half-life"), None);
        assert_eq!(by_key(""), None);
    }

    #[test]
    fn finds_games_in_a_steam_library_by_manifest_and_by_folder_name() {
        let lib = tmp("lib");
        // Portal 2: a renamed install folder, found only through the app manifest
        let p2 = p(&lib, "steamapps/common/My Portal Two");
        fs::create_dir_all(p2.join("portal2")).unwrap();
        fs::create_dir_all(p2.join("portal2_dlc1")).unwrap();
        fs::write(p2.join("portal2/gameinfo.txt"), "\"GameInfo\" { }").unwrap();
        fs::write(p(&lib, "steamapps/appmanifest_620.acf"), "\"AppState\"\n{\n\t\"installdir\"\t\"My Portal Two\"\n}\n").unwrap();
        crate::vpk::write_test_vpk(&p2.join("portal2"), "pak01", &[("materials/metal/black_wall.vmt", b"p2 base")]);
        crate::vpk::write_test_vpk(&p2.join("portal2_dlc1"), "pak01", &[("materials/metal/dlc_only.vmt", b"p2 dlc1")]);
        // L4D2: default folder name, no manifest
        let l4 = p(&lib, "steamapps/common/Left 4 Dead 2");
        fs::create_dir_all(l4.join("left4dead2")).unwrap();
        fs::write(l4.join("left4dead2/gameinfo.txt"), L4D2_GAMEINFO).unwrap();
        crate::vpk::write_test_vpk(&l4.join("left4dead2"), "pak01", &[("materials/metal/black_wall.vmt", b"l4d2 base")]);
        // Portal: pack names from gameinfo, hl2 packs borrowed
        let po = p(&lib, "steamapps/common/Portal");
        fs::create_dir_all(po.join("portal")).unwrap();
        fs::write(po.join("portal/gameinfo.txt"), PORTAL_SEARCH).unwrap();
        crate::vpk::write_test_vpk(&po.join("portal"), "portal_pak", &[("materials/metal/portal_only.vmt", b"portal pak")]);
        crate::vpk::write_test_vpk(&po.join("hl2"), "hl2_textures", &[("materials/concrete/hl2_wall.vmt", b"hl2 tex")]);

        let games = detect_in(&[lib.clone()], None);
        let names: Vec<&str> = games.iter().map(|g| g.def.key).collect();
        assert_eq!(names, vec!["portal2", "l4d2", "portal"]);

        let p2g = &games[0];
        assert_eq!(p2g.root, p2);
        assert_eq!(p2g.dirs, vec![p2.join("portal2_dlc1"), p2.join("portal2")], "only folders that exist, dlc before base");
        assert_eq!(p2g.packs, vec![p2.join("portal2_dlc1/pak01_dir.vpk"), p2.join("portal2/pak01_dir.vpk")]);

        let pg = &games[2];
        assert!(pg.packs.contains(&po.join("portal/portal_pak_dir.vpk")) && pg.packs.contains(&po.join("hl2/hl2_textures_dir.vpk")), "{:?}", pg.packs);
        assert!(!pg.packs.iter().any(|x| x.to_string_lossy().contains("hl2_lv")));

        // layered lookup: the preferred game wins a shared name, the others still fill gaps
        let order = ordered(games.clone(), Some(GameId::L4d2));
        assert_eq!(order[0].def.key, "l4d2");
        let (files, notes) = crate::assets::Files::open_games(&order, Default::default());
        assert!(notes.iter().all(|n| !n.contains("warning")), "{notes:?}");
        let (b, from) = files.read_from("materials/metal/black_wall.vmt").unwrap();
        assert_eq!((b.as_slice(), from), (&b"l4d2 base"[..], "Left 4 Dead 2"));
        let (files2, _) = crate::assets::Files::open_games(&ordered(games.clone(), Some(GameId::Portal2)), Default::default());
        assert_eq!(files2.read_from("materials/metal/black_wall.vmt").unwrap().1, "Portal 2");
        assert_eq!(files2.read_from("materials/metal/dlc_only.vmt").unwrap().0, b"p2 dlc1");
        assert_eq!(files2.read_from("materials/metal/portal_only.vmt").unwrap().1, "Portal");
        assert_eq!(files2.read_from("materials/concrete/hl2_wall.vmt").unwrap().1, "Portal");
        assert!(files2.read_from("materials/nope.vmt").is_none());
        assert!(files2.exists("materials/metal/dlc_only.vmt") && !files2.exists("materials/nope.vmt"));
        let _ = fs::remove_dir_all(&lib);
    }

    #[test]
    fn a_game_with_an_unreadable_gameinfo_uses_the_built_in_list() {
        let lib = tmp("fallback");
        let l4 = p(&lib, "steamapps/common/Left 4 Dead 2");
        fs::create_dir_all(l4.join("left4dead2")).unwrap();
        fs::create_dir_all(l4.join("left4dead2_dlc1")).unwrap();
        fs::write(l4.join("left4dead2/gameinfo.txt"), "garbage").unwrap();
        let games = detect_in(&[lib.clone()], None);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].dirs, vec![l4.join("left4dead2_dlc1"), l4.join("left4dead2")]);
        let _ = fs::remove_dir_all(&lib);
    }

    #[test]
    fn nothing_installed_means_nothing_found() {
        let lib = tmp("empty");
        assert!(detect_in(&[lib.clone()], None).is_empty());
        // a folder without gameinfo.txt is not an install
        fs::create_dir_all(p(&lib, "steamapps/common/Portal 2/portal2")).unwrap();
        assert!(detect_in(&[lib.clone()], None).is_empty());
        let _ = fs::remove_dir_all(&lib);
    }

    #[test]
    fn csgo_keeps_its_old_behaviour_and_the_preferred_game_goes_first() {
        let lib = tmp("csgo");
        let cs = p(&lib, "csgo");
        crate::vpk::write_test_vpk(&cs, "pak01", &[("materials/dev/dev_floor.vmt", b"csgo")]);
        let p2 = p(&lib, "steamapps/common/Portal 2");
        fs::create_dir_all(p2.join("portal2")).unwrap();
        fs::write(p2.join("portal2/gameinfo.txt"), "").unwrap();
        let games = detect_in(&[lib.clone()], Some(&cs));
        assert_eq!(games.iter().map(|g| g.def.key).collect::<Vec<_>>(), vec!["csgo", "portal2"]);
        assert_eq!(games[0].dirs, vec![cs.clone()]);
        assert_eq!(games[0].packs, vec![cs.join("pak01_dir.vpk")]);
        assert_eq!(ordered(games.clone(), Some(GameId::Portal2))[0].def.key, "portal2");
        assert_eq!(ordered(games.clone(), None)[0].def.key, "csgo");
        assert_eq!(ordered(games, Some(GameId::L4d2))[0].def.key, "csgo", "a preferred game that is not installed changes nothing");
        let _ = fs::remove_dir_all(&lib);
    }

    #[test]
    fn maps_are_matched_to_their_game() {
        use crate::bsp::Layout::*;
        let ents = |classes: &[&str]| classes.iter().map(|c| format!("{{\n\"classname\" \"{c}\"\n}}\n")).collect::<String>();
        assert_eq!(guess(21, L4d2, &ents(&["worldspawn"])), Some(GameId::L4d2), "the L4D2 lump directory alone is enough");
        assert_eq!(guess(20, Standard, &ents(&["info_survivor_position", "func_brush"])), Some(GameId::L4d2));
        assert_eq!(guess(21, Standard, &ents(&["info_player_start", "env_portal_laser"])), Some(GameId::Portal2));
        assert_eq!(guess(21, Standard, &ents(&["info_coop_spawn"])), Some(GameId::Portal2));
        assert_eq!(guess(19, Standard, &ents(&["info_player_start", "prop_portal", "weapon_portalgun"])), Some(GameId::Portal));
        assert_eq!(guess(21, Standard, &ents(&["info_player_start", "prop_portal"])), Some(GameId::Portal2));
        assert_eq!(guess(21, Standard, &ents(&["info_player_terrorist", "func_buyzone"])), Some(GameId::Csgo));
        assert_eq!(guess(21, Standard, &ents(&["info_player_start", "func_door"])), None);
        assert_eq!(guess(21, Standard, ""), None);
    }
}
