//! The one-button conversion behind the window and `cs2imp convert`: find CS2, decompile, clean,
//! convert, and export the addon project. Nothing here knows about any UI.

use crate::clean::Options;
use crate::games::{self, InstalledGame};
use crate::pipeline::{self, ImportArgs, Input};
use crate::progress::Reporter;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| PathBuf::from("."))
}

/// Folder for temporary files. Valve's importer cannot handle spaces in the Source 1 content path.
/// `CS2IMP_WORK` overrides it.
pub fn work_dir() -> PathBuf {
    if let Ok(d) = std::env::var("CS2IMP_WORK") {
        if !d.trim().is_empty() {
            return PathBuf::from(d);
        }
    }
    let d = exe_dir().join("cs2imp_work");
    if !d.to_string_lossy().contains(' ') && fs::create_dir_all(&d).is_ok() {
        return d;
    }
    if cfg!(windows) { PathBuf::from("C:/cs2imp_work") } else { std::env::temp_dir().join("cs2imp_work") }
}

/// Steam folders to look for games in: `CS2IMP_STEAM` (Steam or library folders, separated like `PATH`), the
/// default Steam install of this OS, and every library listed in their `libraryfolders.vdf`.
pub(crate) fn steam_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vec![];
    if let Some(extra) = std::env::var_os("CS2IMP_STEAM") {
        v.extend(std::env::split_paths(&extra).filter(|p| !p.as_os_str().is_empty()));
    }
    if cfg!(windows) {
        for k in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(p) = std::env::var(k) {
                v.push(PathBuf::from(p).join("Steam"));
            }
        }
        v.push("C:/Program Files (x86)/Steam".into());
    } else if let Ok(h) = std::env::var("HOME") {
        for r in [".steam/steam", ".local/share/Steam", ".var/app/com.valvesoftware.Steam/.local/share/Steam", "Library/Application Support/Steam"] {
            v.push(PathBuf::from(&h).join(r));
        }
    }
    // extra library folders listed in libraryfolders.vdf
    let mut extra = vec![];
    for r in &v {
        if let Ok(t) = fs::read_to_string(r.join("steamapps/libraryfolders.vdf")) {
            extra.extend(library_paths(&t));
        }
    }
    v.extend(extra);
    v
}

/// `"path" "D:\\SteamLibrary"` lines of libraryfolders.vdf.
fn library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split('"').collect();
            (parts.len() >= 4 && parts[1] == "path").then(|| PathBuf::from(parts[3].replace("\\\\", "/")))
        })
        .collect()
}

pub fn find_cs2() -> Option<PathBuf> {
    steam_roots().into_iter().map(|r| r.join("steamapps/common/Counter-Strike Global Offensive")).find(|p| p.join("game/bin").is_dir())
}

/// Source 1 CS:GO game folder (the one with `gameinfo.txt`). Looks inside the CS2 install first, then
/// in every Steam library for the separate "csgo legacy" app (`steamapps/common/csgo legacy/csgo`).
pub fn find_s1(cs2: &Option<PathBuf>) -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = vec![];
    if let Some(c) = cs2 {
        cands.push(c.join("csgo"));
        cands.push(c.join("csgo_legacy"));
    }
    for r in steam_roots() {
        let common = r.join("steamapps/common");
        for app in ["csgo legacy", "csgo_legacy", "Counter-Strike Global Offensive"] {
            cands.push(common.join(app).join("csgo"));
            cands.push(common.join(app));
        }
    }
    cands.into_iter().find(|p| p.join("gameinfo.txt").exists())
}

pub fn importer_exists(cs2: &Path) -> bool {
    cs2.join("game/bin/win64/source1import.exe").exists()
}

/// What the window shows before the user presses Convert.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub struct Detected {
    pub cs2: Option<PathBuf>,
    pub s1: Option<PathBuf>,
    pub importer: bool,
    /// Every Source 1 game whose files cs2imp can read here (CS:GO, Portal 2, Left 4 Dead 2, Portal), default order.
    pub games: Vec<InstalledGame>,
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn detect() -> Detected {
    detect_in(find_cs2())
}

/// Same, for a CS2 folder the user picked by hand.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn detect_in(cs2: Option<PathBuf>) -> Detected {
    let s1 = find_s1(&cs2);
    let importer = cs2.as_deref().map_or(false, importer_exists);
    let games = games::detect(s1.as_deref());
    Detected { cs2, s1, importer, games }
}

/// The installed Source 1 games to read files from for one map, in search order.
///
/// `game` is the user's choice (`--game`): a game key, or `auto` / nothing to go by the map itself. The map's game
/// (chosen or guessed from `bsp`) is searched first and every other installed game after it, so a material the
/// map's own game lacks is still found. Returns an empty list when none of the games is installed.
///
/// `csgo` is the CS:GO game folder when the caller already knows it; otherwise Steam is searched for it.
pub fn game_layers(game: Option<&str>, csgo: &Option<PathBuf>, bsp: Option<&crate::bsp::Bsp>, say: &Reporter) -> Result<Vec<InstalledGame>, String> {
    let csgo = csgo.clone().or_else(|| find_s1(&find_cs2()));
    let all = games::detect(csgo.as_deref());
    let chosen = match game.map(str::trim).filter(|g| !g.is_empty() && !g.eq_ignore_ascii_case("auto")) {
        Some(k) => Some((games::by_key(k).ok_or_else(|| format!("unknown game '{k}': use one of {}, or auto", games::keys()))?.id, true)),
        None => bsp.and_then(|b| games::guess(b.version, b.layout, &b.entities)).map(|id| (id, false)),
    };
    if let Some((id, asked)) = chosen {
        let d = games::def(id);
        let how = if asked { "as asked" } else { "guessed from the map" };
        if all.iter().any(|g| g.def.id == id) {
            say.line(format!("Source 1 game for this map: {} ({how})", d.name));
        } else {
            say.line(format!("Source 1 game for this map: {} ({how}), but it is not installed in any Steam library; use CS2IMP_STEAM=<folder> if Steam is somewhere else", d.name));
        }
    }
    let layers = games::ordered(all, chosen.map(|c| c.0));
    if !layers.is_empty() {
        say.line(format!("Source 1 game files searched, in order: {}", layers.iter().map(|g| g.def.name).collect::<Vec<_>>().join(", ")));
    }
    Ok(layers)
}

/// Lower-case letters, digits and underscores: safe for file names, `maps/<name>.vmf` and addon names.
pub fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' }).collect();
    let n = n.trim_matches('_').to_string();
    if n.is_empty() { "map".into() } else { n }
}

pub struct Request {
    pub bsp: PathBuf,
    pub name: String,
    pub cs2: Option<PathBuf>,
    pub s1: Option<PathBuf>,
    /// Which Source 1 game's files to prefer (`portal`, `portal2`, `l4d2`, `csgo`); `None` or `auto` goes by the map.
    /// Every installed game is searched either way.
    pub game: Option<String>,
    pub trim: bool,
    /// Generate cubemaps / light probes (one volume per detected room).
    pub probes: bool,
    /// Cull sealed air gaps (hollows too small to stand in).
    pub air_gap_cull: bool,
    /// Fade the edges of cubemaps that overlap a larger one a lot.
    pub edge_fade: bool,
    /// After the importer ran, which kinds of entity to sort into the prefab files they belong in (the window's
    /// "Tidy prefabs" checkboxes: sounds -> audio, omni lights -> lighting, sky/fog -> environment, ...).
    pub tidy: crate::prefabs::Tidy,
    /// Import plain func_detail (non-vis) brushes in a second importer run, after the vis world.
    pub split_detail: bool,
    /// Delete the faces that render nothing (tools/toolsnodraw) from the imported .vmap files.
    pub delete_nodraw: bool,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    /// `<CS2>/content/csgo_addons/<name>`
    pub addon_dir: PathBuf,
    /// False when Valve's importer was not available and only the prepared VMF was written.
    pub imported: bool,
}

pub fn convert(req: Request, say: Reporter) -> Result<Outcome, String> {
    let work = work_dir();
    fs::create_dir_all(&work).map_err(|e| format!("cannot create {}: {e}", work.display()))?;
    let name = safe_name(&req.name);

    let bytes = fs::read(&req.bsp).map_err(|e| format!("cannot read {}: {e}", req.bsp.display()))?;
    let bsp = crate::bsp::parse(&bytes)?;

    let cs2 = req.cs2.clone().or_else(find_cs2);
    let s1 = req.s1.clone().or_else(|| find_s1(&cs2));
    let can_import = cs2.as_deref().map_or(false, importer_exists);

    // Source 1 side. Valve's importer always gets a small folder of our own called "csgo" (it expects that name
    // and fails on a space in the path or when it has to mount CS:GO's pak01_dir.vpk). The real installs (CS:GO,
    // Portal, Portal 2, Left 4 Dead 2: whichever are there) are only used to extract the files this map needs
    // (see assets.rs and games.rs).
    let layers = game_layers(req.game.as_deref(), &s1, Some(&bsp), &say)?;
    let used_stub = layers.is_empty();
    let s1dir = {
        let d = work.join("csgo");
        let _ = fs::remove_dir_all(&d);
        for (n, data) in &bsp.pak {
            if n.contains("..") || n.starts_with('/') || n.contains(':') {
                continue;
            }
            let p = d.join(n);
            if let Some(par) = p.parent() {
                let _ = fs::create_dir_all(par);
            }
            let _ = fs::write(p, data);
        }
        fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        fs::write(d.join("gameinfo.txt"), "\"GameInfo\"\n{\n\tgame \"csgo\"\n\tFileSystem\n\t{\n\t\tSteamAppId 730\n\t\tSearchPaths\n\t\t{\n\t\t\tgame |gameinfo_path|.\n\t\t}\n\t}\n}\n").map_err(|e| e.to_string())?;
        if layers.is_empty() {
            say.line(format!("(no Source 1 game folder found: using the {} files embedded in the BSP)", bsp.pak.len()));
        } else {
            say.line("Source 1 game files are extracted as needed; the importer gets a clean copy of the folder");
        }
        d
    };
    let cs2dir = cs2.clone().unwrap_or_else(|| work.join("prepared"));
    let addon_dir = cs2dir.join("content/csgo_addons").join(&name);

    pipeline::run_import(ImportArgs {
        cs2game: cs2dir,
        s1game: s1dir,
        s1src: s1,
        games: layers,
        s1content: work.join("s1content"),
        addon: name.clone(),
        map: name.clone(),
        input: Input::Bsp(req.bsp.clone()),
        opts: Options::default(),
        skip_clean: false,
        split_skybox: false,
        split_detail: req.split_detail,
        delete_nodraw: req.delete_nodraw,
        config: None,
        trim: req.trim,
        sky: true,
        lighting: true,
        probes: req.probes,
        air_gap_cull: req.air_gap_cull,
        edge_fade: req.edge_fade,
        sounds: true,
        particles: true,
        particle_map: None,
        tidy: req.tidy,
        prefab_routes: None,
        dry_run: false,
        no_import: !can_import,
        sun_scale: 0.01,
        say: say.clone(),
    })
    .map_err(|e| {
        if used_stub && can_import && e.contains("stopped with exit code") {
            format!("{e}\n\nNo Source 1 game files (CS:GO, Portal, Portal 2 or Left 4 Dead 2) were found on this PC, so the importer only had the {} files embedded in the map. If it needs textures or models from the game's own files, that can make it fail.", bsp.pak.len())
        } else {
            e
        }
    })?;
    Ok(Outcome { addon_dir: native_path(&addon_dir), imported: can_import })
}

/// Windows Explorer cannot open a path that mixes `\` and `/` (it falls back to Documents), and the
/// addon path is built from both. Use one separator everywhere on Windows.
fn windowsify(s: &str) -> String {
    s.replace('/', "\\")
}

pub fn native_path(p: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(windowsify(&p.to_string_lossy())) } else { p.to_path_buf() }
}

/// Reveal a folder in the system file manager (or the nearest existing parent if it is not there yet).
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn open_folder(p: &Path) {
    let mut dir = native_path(p);
    // Only ever hand a directory to the file manager: given a file, it would open it with whatever
    // program is registered for that type.
    while !dir.is_dir() && dir.pop() {}
    if !dir.is_dir() {
        return;
    }
    // On Windows, name Explorer by its full path rather than relying on the program search order.
    let prog = if cfg!(target_os = "windows") {
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from).join("explorer.exe")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/usr/bin/open")
    } else {
        PathBuf::from("xdg-open")
    };
    if let Ok(mut child) = Command::new(prog).arg(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        // Collect the exit status so no zombie process is left behind.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn windows_paths_use_one_separator() {
        assert_eq!(windowsify("C:\\Steam\\common\\CS\\content/csgo_addons\\kz"), "C:\\Steam\\common\\CS\\content\\csgo_addons\\kz");
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("kz_Redemption-CSGO"), "kz_redemption_csgo");
        assert_eq!(safe_name("  My Map! "), "my_map");
        assert_eq!(safe_name("***"), "map");
    }

    #[test]
    fn reads_library_folders() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\Games\\\\SteamLibrary\"\n\t}\n}\n";
        let p = library_paths(vdf);
        assert_eq!(p, vec![PathBuf::from("C:/Program Files (x86)/Steam"), PathBuf::from("D:/Games/SteamLibrary")]);
    }

    #[test]
    fn converts_a_bsp_end_to_end_without_cs2() {
        let dir = std::env::temp_dir().join(format!("cs2imp_job_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("CS2IMP_WORK", dir.join("work"));
        let bsp = dir.join("My Test Map.bsp");
        fs::write(&bsp, crate::decompile::tests::sample(21, false, false, true)).unwrap();

        let steps: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(vec![]));
        let s = steps.clone();
        let say = Reporter::with(move |e| {
            if let crate::progress::Event::Step { n, .. } = e {
                s.lock().unwrap().push(n);
            }
        });
        let out = convert(
            Request { bsp: bsp.clone(), name: "My Test Map".into(), cs2: Some(dir.join("no_cs2_here")), s1: None, game: None, trim: false, probes: true, air_gap_cull: true, edge_fade: true, tidy: Default::default(), split_detail: false, delete_nodraw: false },
            say,
        )
        .expect("conversion should succeed without CS2 installed");
        assert!(!out.imported);
        assert!(out.addon_dir.ends_with("content/csgo_addons/my_test_map"), "{}", out.addon_dir.display());
        let prepared = out.addon_dir.join("prepared/my_test_map.vmf");
        let text = fs::read_to_string(&prepared).expect("prepared VMF written");
        assert!(text.contains("prop_static"));
        assert!(crate::vmf::Vmf::parse(&text).is_ok());
        assert_eq!(*steps.lock().unwrap(), vec![1, 2, 3, 4, 5]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_bsp_gives_a_readable_error() {
        let dir = std::env::temp_dir().join(format!("cs2imp_job2_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.bsp");
        fs::write(&f, b"this is not a bsp at all").unwrap();
        let e = convert(Request { bsp: f, name: "x".into(), cs2: None, s1: None, game: None, trim: false, probes: true, air_gap_cull: true, edge_fade: true, tidy: Default::default(), split_detail: false, delete_nodraw: false }, Reporter::with(|_| {})).err().unwrap();
        assert!(e.contains("VBSP"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }
}
