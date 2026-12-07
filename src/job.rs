//! The one-button conversion behind the window and `cs2imp convert`: find CS2, decompile, clean,
//! convert, and export the addon project. Nothing here knows about any UI.

use crate::clean::Options;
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

fn steam_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        for k in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Ok(p) = std::env::var(k) {
                v.push(PathBuf::from(p).join("Steam"));
            }
        }
        v.push("C:/Program Files (x86)/Steam".into());
    } else if let Ok(h) = std::env::var("HOME") {
        for r in [".steam/steam", ".local/share/Steam", "Library/Application Support/Steam"] {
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

/// Valve's importer fails on a Source 1 game path with spaces, e.g.
/// `...\csgo legacy\csgo\pak01.vpk  Failed to load file (invalid)!`. On Windows, link the real folder
/// into our work folder (no spaces, leaf named `csgo`, as the importer expects) with a directory junction,
/// which needs no admin rights. cs2-map-importer does the same with a symlink.
fn no_space_game_dir(work: &Path, real: &Path, say: &Reporter) -> PathBuf {
    if !real.to_string_lossy().contains(' ') {
        return real.to_path_buf();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let dir = work.join("s1link");
        let link = dir.join("csgo");
        let _ = fs::create_dir_all(&dir);
        let _ = fs::remove_dir(&link); // removes only the junction, never its target
        let (l, r) = (windowsify(&link.to_string_lossy()), windowsify(&real.to_string_lossy()));
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(format!("/C mklink /J \"{l}\" \"{r}\""));
        pipeline::hide_window(&mut cmd);
        if cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().map_or(false, |s| s.success()) && link.join("gameinfo.txt").exists() {
            say.line(format!("(linked {} -> {} so the importer sees a path without spaces)", link.display(), real.display()));
            return link;
        }
        say.line(format!("warning: could not link {}; the importer may fail on the space in its path", real.display()));
    }
    let _ = (work, say);
    real.to_path_buf()
}

/// Cheap sanity check of the Source 1 pack file, so a broken install is reported instead of a cryptic importer crash.
fn vpk_problem(s1dir: &Path) -> Option<String> {
    let dir = s1dir.join("pak01_dir.vpk");
    let bytes = fs::read(&dir).ok().map(|b| b.into_iter().take(12).collect::<Vec<u8>>());
    match bytes {
        None => Some(format!("{} is missing; verify the game's files in Steam", dir.display())),
        Some(b) if b.len() < 12 || b[0..4] != [0x34, 0x12, 0xAA, 0x55] => {
            Some(format!("{} is not a valid VPK; verify the game's files in Steam", dir.display()))
        }
        Some(_) => {
            let n = fs::read_dir(s1dir).map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("pak01_0")).count()).unwrap_or(0);
            (n == 0).then(|| format!("no pak01_000.vpk next to {}; the download looks incomplete, verify the game's files in Steam", dir.display()))
        }
    }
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
    Detected { cs2, s1, importer }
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
    pub trim: bool,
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

    // Source 1 side: use the real game folder if we have one, else a stub filled with the BSP's own files.
    let used_stub = s1.is_none();
    let s1dir = match s1 {
        Some(p) => {
            if let Some(w) = vpk_problem(&p) {
                say.line(format!("warning: {w}"));
            }
            no_space_game_dir(&work, &p, &say)
        }
        None => {
            // Valve's importer expects the Source 1 game folder to be called "csgo" and asks before continuing if not.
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
            say.line(format!("(no Source 1 game folder found: using the {} files embedded in the BSP)", bsp.pak.len()));
            d
        }
    };
    let cs2dir = cs2.clone().unwrap_or_else(|| work.join("prepared"));
    let addon_dir = cs2dir.join("content/csgo_addons").join(&name);

    pipeline::run_import(ImportArgs {
        cs2game: cs2dir,
        s1game: s1dir,
        s1content: work.join("s1content"),
        addon: name.clone(),
        map: name.clone(),
        input: Input::Bsp(req.bsp.clone()),
        opts: Options::default(),
        skip_clean: false,
        split_skybox: false,
        config: None,
        trim: req.trim,
        sky: true,
        lighting: true,
        probes: true,
        dry_run: false,
        no_import: !can_import,
        sun_scale: 0.01,
        say: say.clone(),
    })
    .map_err(|e| {
        if used_stub && can_import && e.contains("stopped with exit code") {
            format!("{e}\n\nNo Source 1 CS:GO files were found on this PC, so the importer only had the {} files embedded in the map. If it needs textures or models from CS:GO's own game files, that can make it fail.", bsp.pak.len())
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
    while !dir.exists() && dir.pop() {}
    let prog = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(prog).arg(&dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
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
            Request { bsp: bsp.clone(), name: "My Test Map".into(), cs2: Some(dir.join("no_cs2_here")), s1: None, trim: false },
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
        let e = convert(Request { bsp: f, name: "x".into(), cs2: None, s1: None, trim: false }, Reporter::with(|_| {})).err().unwrap();
        assert!(e.contains("VBSP"), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }
}
