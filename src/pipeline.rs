//! Orchestrates the cleanup stage and Valve's import script around the built-in BSP decompiler.

use crate::clean::{self, Options};
use crate::progress::Reporter;
use crate::report;
use crate::sky;
use crate::vmf::Vmf;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub const DEFAULT_CONFIG: &str = r#"# cs2imp tool configuration
# Each value is a command template. Placeholders:
#   {bsp} {vmf} {map} {s1game} {s1content} {cs2} {cs2game} {addon}
#   {cs2} is the CS2 install folder (contains game/ and content/); {cs2game} is {cs2}/game.
# Quote arguments that may contain spaces.

# BSP -> VMF. "builtin" is cs2imp's own decompiler: no Java, nothing to download.
# To use bspsrc instead, put its command here, e.g.:
#   decompile = java -jar bspsrc.jar "{bsp}" -o "{vmf}"
decompile = builtin
decompile_ok = 0

# Valve's Source 1 -> Source 2 map importer (same invocation the cs2-map-importer GUI uses).
# The map path is relative to the Source 1 content folder (-src1contentdir). Like cs2-map-importer
# (https://github.com/LaplaceTor/cs2-map-importer) it runs from game/csgo/import_scripts.
# Add -usebsp here only if you want the importer to read the compiled BSP as well.
import = "{cs2game}/bin/win64/source1import.exe" -retail -nop4 -nop4sync -src1gameinfodir "{s1game}" -src1contentdir "{s1content}" -s2addon {addon} -game csgo maps/{map}.vmf
import_cwd = {cs2game}/csgo/import_scripts
import_ok = 0,100

# Materials: Valve's importer converts the map but not its .vmt materials. They are converted from a file
# list ({filelist}) and then compiled, the way cs2-map-importer does it.
import_materials = "{cs2game}/bin/win64/source1import.exe" -retail -nop4 -nop4sync -src1gameinfodir "{s1game}" -src1contentdir "{s1content}" -s2addon {addon} -game csgo -usefilelist "{filelist}"
compile_materials = "{cs2game}/bin/win64/resourcecompiler.exe" -retail -nop4 -game csgo -filelist "{filelist}"

# Models: Valve's map importer only writes the map. Each .mdl is converted to .vmdl with cs_mdl_import, the way
# cs2-map-importer does it ({model} is the path relative to {s1game}, {addon_content} the addon's content folder),
# then the .vmdl files are compiled. Without this every prop shows as "Reference to missing asset ... .vmdl".
import_model = "{cs2game}/bin/win64/cs_mdl_import.exe" -nop4 -i "{s1game}" -o "{addon_content}" "{model}"
compile_models = "{cs2game}/bin/win64/resourcecompiler.exe" -retail -nop4 -game csgo -filelist "{filelist}"
"#;

pub struct Config {
    pub decompile: String,
    pub decompile_ok: Vec<i32>,
    pub import: String,
    pub import_cwd: String,
    pub import_ok: Vec<i32>,
    pub import_materials: String,
    pub compile_materials: String,
    pub import_model: String,
    pub compile_models: String,
}

impl Config {
    pub fn builtin_decompiler(&self) -> bool {
        let d = self.decompile.trim();
        d.is_empty() || d.eq_ignore_ascii_case("builtin")
    }
}

fn parse_cfg(text: &str, cfg: &mut HashMap<String, String>) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            cfg.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
}

pub fn load_config(path: Option<&Path>) -> Result<Config, String> {
    let mut m = HashMap::new();
    parse_cfg(DEFAULT_CONFIG, &mut m);
    if let Some(p) = path {
        let t = fs::read_to_string(p).map_err(|e| format!("cannot read config {}: {e}", p.display()))?;
        parse_cfg(&t, &mut m);
    }
    let g = |k: &str| m.get(k).cloned().unwrap_or_default();
    let codes = |k: &str| -> Vec<i32> { g(k).split(',').filter_map(|t| t.trim().parse().ok()).collect() };
    Ok(Config {
        decompile: g("decompile"),
        decompile_ok: codes("decompile_ok"),
        import: g("import"),
        import_cwd: g("import_cwd"),
        import_ok: codes("import_ok"),
        import_materials: g("import_materials"),
        compile_materials: g("compile_materials"),
        import_model: g("import_model"),
        compile_models: g("compile_models"),
    })
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut has = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_q = !in_q;
                has = true;
            }
            c if c.is_whitespace() && !in_q => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

fn subst(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut r = s.to_string();
    for (k, v) in vars {
        r = r.replace(&format!("{{{k}}}"), v);
    }
    r
}

/// Keep child tools from flashing a console window (Windows); no-op elsewhere.
pub fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Forward a child's output line by line. Reads bytes so a tool that prints in a legacy code page
/// can never stop the pump.
fn pump(r: impl Read, mut f: impl FnMut(String)) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                if !line.is_empty() {
                    f(line);
                }
            }
        }
    }
}

/// `yes`: answer "y" to any confirmation prompt the tool shows (Valve's importer asks before importing
/// from a game folder it does not recognise, then waits; with no input it gives up with exit code -1).
fn run(say: &Reporter, template: &str, vars: &HashMap<&str, String>, cwd: Option<&str>, ok: &[i32], dry: bool, yes: bool) -> Result<Vec<String>, String> {
    let (code, last, prog) = run_raw(say, template, vars, cwd, dry, yes, true)?;
    if (ok.is_empty() && code == 0) || ok.contains(&code) {
        Ok(last)
    } else {
        let name = Path::new(&prog).file_name().map_or(prog.clone(), |n| n.to_string_lossy().to_string());
        Err(format!("{name} stopped with exit code {code} (expected one of {ok:?}). {}", last_output(&last)))
    }
}

/// Run a tool and return `(exit code, its last lines, program)`; an error only when it cannot be started.
/// `echo` forwards the tool's output to the log (off for the many small runs of the model converter).
fn run_raw(say: &Reporter, template: &str, vars: &HashMap<&str, String>, cwd: Option<&str>, dry: bool, yes: bool, echo: bool) -> Result<(i32, Vec<String>, String), String> {
    let args: Vec<String> = split_args(template).iter().map(|a| subst(a, vars)).collect();
    let Some((prog, rest)) = args.split_first() else {
        return Err("empty command template".into());
    };
    let cwd = cwd.map(|c| subst(c, vars));
    if echo {
        say.line(format!("> {} {}{}", prog, rest.join(" "), cwd.as_ref().map(|c| format!("   (in {c})")).unwrap_or_default()));
    }
    if dry {
        return Ok((0, Vec::new(), prog.clone()));
    }
    let mut cmd = Command::new(prog);
    cmd.args(rest).stdin(if yes { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    hide_window(&mut cmd);
    if let Some(c) = cwd.as_ref().filter(|c| Path::new(c.as_str()).is_dir()) {
        cmd.current_dir(c);
    }
    let mut child = cmd.spawn().map_err(|e| format!("failed to start '{prog}': {e}"))?;
    if yes {
        if let Some(mut stdin) = child.stdin.take() {
            std::thread::spawn(move || {
                use std::io::Write;
                for _ in 0..4 {
                    if stdin.write_all(b"y\n").is_err() {
                        break;
                    }
                }
            });
        }
    }
    // Remember the last lines the tool printed, so a failure can say what it last said.
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    fn keep(t: &Mutex<VecDeque<String>>, l: &str) {
        let mut t = t.lock().unwrap_or_else(|e| e.into_inner());
        if t.len() >= 24 {
            t.pop_front();
        }
        t.push_back(l.to_string());
    }
    let err_thread = child.stderr.take().map(|e| {
        let (s, t) = (say.clone(), tail.clone());
        std::thread::spawn(move || {
            pump(e, |l| {
                keep(&t, &l);
                if echo {
                    s.line(l)
                }
            })
        })
    });
    if let Some(o) = child.stdout.take() {
        pump(o, |l| {
            keep(&tail, &l);
            if echo {
                say.line(l)
            }
        });
    }
    if let Some(t) = err_thread {
        let _ = t.join();
    }
    let st = child.wait().map_err(|e| format!("'{prog}': {e}"))?;
    let code = st.code().unwrap_or(-1);
    let last: Vec<String> = tail.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
    Ok((code, last, prog.clone()))
}

fn last_output(last: &[String]) -> String {
    if last.is_empty() {
        "It printed nothing.".to_string()
    } else {
        format!("Its last output:\n{}", last[last.len().saturating_sub(8)..].join("\n"))
    }
}

/// True if a `.vmap` exists anywhere (shallowly) under `dir`.
fn has_vmap(dir: &Path, depth: u32) -> bool {
    if depth == 0 {
        return false;
    }
    fs::read_dir(dir).ok().into_iter().flatten().flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            has_vmap(&p, depth - 1)
        } else {
            p.extension().map_or(false, |x| x.eq_ignore_ascii_case("vmap"))
        }
    })
}

/// Valve's importer looks for `maps/<map>.vmf` in the Source 1 *game* folder it is given with
/// `-src1gameinfodir` (its IMPORT_GAME search path), not in the working directory. When that folder
/// is not under a `game/` directory it cannot derive a content folder either ("Failed to map ... to
/// game-path", IMPORT_CONTENT = ".../absolutely_nothing_is_in_content_fake_dir/"), so a VMF that only
/// lives in our own content folder is never found. Stage a copy where the importer looks, and put
/// things back afterwards.
struct Staged {
    dest: Option<PathBuf>,
    backup: Option<PathBuf>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(d) = &self.dest {
            let _ = fs::remove_file(d);
            if let Some(b) = &self.backup {
                let _ = fs::rename(b, d);
            }
        }
    }
}

fn stage_vmf(say: &Reporter, s1game: &Path, vmf: &Path) -> Result<Staged, String> {
    let name = vmf.file_name().ok_or("VMF has no file name")?;
    let dir = s1game.join("maps");
    let dest = dir.join(name);
    let same = match (fs::canonicalize(vmf), fs::canonicalize(&dest)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if same {
        return Ok(Staged { dest: None, backup: None });
    }
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut backup = None;
    if dest.exists() {
        let b = dir.join(format!("{}.cs2imp_bak", name.to_string_lossy()));
        fs::rename(&dest, &b).map_err(|e| format!("cannot move aside {}: {e}", dest.display()))?;
        backup = Some(b);
    }
    fs::copy(vmf, &dest).map_err(|e| format!("cannot stage {} for the importer: {e}", dest.display()))?;
    say.line(format!("  staged {} for the importer", dest.display()));
    Ok(Staged { dest: Some(dest), backup })
}

fn check_importer_found_map(said: &[String]) -> Result<(), String> {
    if said.iter().any(|l| l.contains("Found no files matching")) {
        return Err(format!(
            "Valve's importer could not find the VMF (\"Found no files matching specification\"). It searches the Source 1 game folder given with -src1gameinfodir, so the VMF must be under <that folder>/maps/. {}",
            last_output(said)
        ));
    }
    Ok(())
}

/// Run the importer on `vmf`. The VMF is found through `-src1contentdir`; if the importer still says it
/// found no such file, stage a copy under `<s1game>/maps/` and try once more.
fn run_importer(say: &Reporter, cfg: &Config, vars: &HashMap<&str, String>, s1game: &Path, vmf: &Path) -> Result<(Vec<String>, Staged), String> {
    let said = run(say, &cfg.import, vars, Some(&cfg.import_cwd), &cfg.import_ok, false, true)?;
    if check_importer_found_map(&said).is_ok() {
        return Ok((said, Staged { dest: None, backup: None }));
    }
    say.line("  importer did not find the VMF; staging a copy in the Source 1 game folder and retrying");
    let staged = stage_vmf(say, s1game, vmf)?;
    let said = run(say, &cfg.import, vars, Some(&cfg.import_cwd), &cfg.import_ok, false, true)?;
    check_importer_found_map(&said)?;
    Ok((said, staged))
}

/// `importfilelist` KeyValues for Valve's importer (`-usefilelist`).
fn import_filelist(vmts: &[String]) -> String {
    let mut t = String::from("importfilelist\n{\n");
    for v in vmts {
        t.push_str(&format!("\t\"file\"\t\"{}\"\n", v.replace('\\', "/")));
    }
    t.push_str("}\n");
    t
}

/// Convert the map's `.vmt` materials to `.vmat` (and their textures) and compile them.
/// Returns the materials that did not come out as a `.vmat`.
fn import_materials(say: &Reporter, cfg: &Config, vars: &HashMap<&str, String>, addon_content: &Path, work_dir: &Path, vmts: &[String]) -> Result<Vec<String>, String> {
    let vmat_of = |v: &str| addon_content.join(format!("{}.vmat", v.trim_end_matches(".vmt")));
    let todo: Vec<String> = vmts.iter().filter(|v| !vmat_of(v).exists()).cloned().collect();
    if todo.is_empty() {
        return Ok(vec![]);
    }
    let list = work_dir.join("temp_mtl_import.txt");
    fs::write(&list, import_filelist(&todo)).map_err(|e| format!("cannot write {}: {e}", list.display()))?;
    let mut v = vars.clone();
    v.insert("filelist", list.to_string_lossy().to_string());
    say.line(format!("  converting {} materials", todo.len()));
    // The importer looks each .vmt up in both the game and the content folder (cs2imp mirrors the files into both), so
    // it reports a failed second copy of every material and exits non-zero even though the .vmat came out. Judge it by
    // what was written, not by the exit code, so the compile step below is not skipped.
    let (code, last, prog) = run_raw(say, &cfg.import_materials, &v, None, false, true, true)?;
    let _ = fs::remove_file(&list);
    if !(cfg.import_ok.is_empty() && code == 0) && !cfg.import_ok.contains(&code) {
        let written = todo.iter().filter(|m| vmat_of(m).exists()).count();
        if written == 0 {
            let name = Path::new(&prog).file_name().map_or(prog.clone(), |n| n.to_string_lossy().to_string());
            return Err(format!("{name} stopped with exit code {code} and wrote no materials. {}", last_output(&last)));
        }
        say.line(format!("  note: the importer exited with code {code} but wrote {written} of {} materials (it reports a second, failed copy of each one from the content folder; harmless)", todo.len()));
    }

    let made: Vec<&String> = todo.iter().filter(|m| vmat_of(m).exists()).collect();
    if !made.is_empty() {
        let clist = work_dir.join("temp_mtl_compile.txt");
        let text: String = made.iter().map(|m| format!("{}\n", vmat_of(m).to_string_lossy().replace('/', "\\"))).collect();
        fs::write(&clist, text).map_err(|e| format!("cannot write {}: {e}", clist.display()))?;
        let mut v = vars.clone();
        v.insert("filelist", clist.to_string_lossy().to_string());
        // compiling is best effort: Hammer compiles missing .vmat_c files on demand
        if let Err(e) = run(say, &cfg.compile_materials, &v, None, &[], false, false) {
            say.line(format!("  warning: compiling materials: {e}"));
        }
        let _ = fs::remove_file(&clist);
    }
    Ok(todo.into_iter().filter(|m| !vmat_of(m).exists()).collect())
}

/// Valve's importer and `cs_mdl_import` look for `.vmt`/`.vtf`/`.mdl` files in the Source 1 *game* folder they are
/// given (`-src1gameinfodir` / `-i`), but the game files cs2imp pulls out of the VPKs land in the content folder.
/// Left alone, the importer logs `GetMappingDimensionsForVMT: can't open ...` for every material (texture
/// scales come out wrong) and every `.vmt` fails with `*** Error Importing` because its `.vtf` is not found.
/// Copy `materials/` and `models/` over (files already there, such as the BSP's embedded ones, win).
fn mirror_to_game(from: &Path, to: &Path) -> usize {
    fn walk(from: &Path, to: &Path, n: &mut usize) {
        let Ok(rd) = fs::read_dir(from) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let dest = to.join(e.file_name());
            if p.is_dir() {
                walk(&p, &dest, n);
            } else if !dest.exists() {
                if let Some(d) = dest.parent() {
                    let _ = fs::create_dir_all(d);
                }
                if fs::copy(&p, &dest).is_ok() {
                    *n += 1;
                }
            }
        }
    }
    if from == to {
        return 0;
    }
    let mut n = 0;
    for sub in ["materials", "models"] {
        walk(&from.join(sub), &to.join(sub), &mut n);
    }
    n
}

/// Convert the map's `.mdl` models to `.vmdl` with `cs_mdl_import` (one run per model, a few at a time) and compile
/// them. Returns the models that did not come out as a `.vmdl`.
fn import_models(say: &Reporter, cfg: &Config, vars: &HashMap<&str, String>, cs2: &Path, addon_content: &Path, work_dir: &Path, mdls: &[String]) -> Result<Vec<String>, String> {
    let vmdl_of = |m: &str| addon_content.join(format!("{}.vmdl", m.trim_end_matches(".mdl")));
    let todo: Vec<String> = mdls.iter().filter(|m| !vmdl_of(m).exists()).cloned().collect();
    if todo.is_empty() {
        return Ok(vec![]);
    }
    if cfg.import_model.trim().is_empty() {
        return Err("no import_model command is configured".into());
    }
    let mut v0 = vars.clone();
    v0.insert("addon_content", addon_content.to_string_lossy().to_string());
    let prog = split_args(&cfg.import_model).first().map(|p| subst(p, &v0)).unwrap_or_default();
    if !Path::new(&prog).exists() {
        return Err(format!("{prog} not found (the CS2 install needs cs_mdl_import.exe; models stay unconverted)"));
    }
    say.line(format!("  converting {} models", todo.len()));
    let queue = Mutex::new(todo.iter().cloned().collect::<VecDeque<String>>());
    let failed: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    std::thread::scope(|sc| {
        for _ in 0..workers {
            let (queue, failed, v0, s) = (&queue, &failed, &v0, say.clone());
            let template = cfg.import_model.as_str();
            sc.spawn(move || loop {
                let Some(m) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { break };
                let mut v = v0.clone();
                v.insert("model", m.replace('/', std::path::MAIN_SEPARATOR_STR));
                let vmdl = PathBuf::from(&v["addon_content"]).join(format!("{}.vmdl", m.trim_end_matches(".mdl")));
                let res = run_raw(&s, template, &v, None, false, false, false);
                let done = matches!(&res, Ok((_, last, _)) if last.iter().any(|l| l.to_ascii_lowercase().contains("successfully converted"))) || vmdl.exists();
                if !done {
                    let why = match res {
                        Ok((code, last, _)) => last.last().cloned().unwrap_or_else(|| format!("exit code {code}, no output")),
                        Err(e) => e,
                    };
                    failed.lock().unwrap_or_else(|e| e.into_inner()).push((m, why));
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap_or_else(|e| e.into_inner());
    for (m, why) in failed.iter().take(5) {
        say.line(format!("    {m}: {why}"));
    }

    let made: Vec<&String> = todo.iter().filter(|m| vmdl_of(m).exists()).collect();
    if !made.is_empty() {
        let paths: Vec<PathBuf> = made.iter().map(|m| vmdl_of(m)).collect();
        let fx = crate::fixmdl::fix_all(&paths, addon_content, cs2);
        if fx.names_filled > 0 || !fx.stand_ins.is_empty() {
            say.line(format!(
                "  models: gave {} empty body group choices a name in {} .vmdl files, wrote {} stand-in materials the models point at ({})",
                fx.names_filled,
                fx.files_changed,
                fx.stand_ins.len(),
                fx.stand_ins.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let clist = work_dir.join("temp_mdl_compile.txt");
        let text: String = made.iter().map(|m| format!("{}\n", vmdl_of(m).to_string_lossy().replace('/', "\\"))).collect();
        fs::write(&clist, text).map_err(|e| format!("cannot write {}: {e}", clist.display()))?;
        let mut v = vars.clone();
        v.insert("filelist", clist.to_string_lossy().to_string());
        // compiling is best effort: Hammer compiles missing .vmdl_c files on demand
        if let Err(e) = run(say, &cfg.compile_models, &v, None, &[], false, false) {
            say.line(format!("  warning: compiling models: {e}"));
        }
        let _ = fs::remove_file(&clist);
    }
    Ok(todo.into_iter().filter(|m| !vmdl_of(m).exists()).collect())
}

/// Source 1 tool textures that have no CS2 counterpart but still end up on imported meshes. `toolsorigin`
/// is the pivot cube of brush entities (doors, rotators): without a material it shows as Invalid Material.
/// Prefer a copy of CS2's own nodraw material (invisible); otherwise write a minimal one.
fn tool_stubs(say: &Reporter, cs2: &Path, addon_content: &Path, vmf: &Path) {
    let uses_origin = fs::read_to_string(vmf).map_or(false, |t| t.to_ascii_lowercase().contains("tools/toolsorigin"));
    if !uses_origin {
        return;
    }
    let dest = addon_content.join("materials/tools/toolsorigin.vmat");
    if dest.exists() {
        return;
    }
    let nodraw = ["content/csgo/materials/tools/toolsnodraw.vmat", "content/core/materials/tools/toolsnodraw.vmat"]
        .iter()
        .find_map(|r| fs::read_to_string(cs2.join(r)).ok());
    let (text, how) = match nodraw {
        Some(t) => (t, "copied from CS2's toolsnodraw"),
        None => (
            "// cs2imp: stand-in for the Source 1 origin-brush texture (pivot cube of brush entities)\nLayer0\n{\n\tshader \"generic.vfx\"\n\tF_TRANSLUCENT 1\n\tg_flOpacityScale 0.000\n\tTextureColor \"[0.000000 0.000000 0.000000 0.000000]\"\n}\n".to_string(),
            "minimal invisible material; replace it with CS2's toolsnodraw if the pivot cubes show",
        ),
    };
    if let Some(d) = dest.parent() {
        let _ = fs::create_dir_all(d);
    }
    match fs::write(&dest, text) {
        Ok(()) => say.line(format!("  wrote materials/tools/toolsorigin.vmat ({how})")),
        Err(e) => say.line(format!("  could not write {}: {e}", dest.display())),
    }
}

pub enum Input {
    Vmf(PathBuf),
    Bsp(PathBuf),
}

pub struct ImportArgs {
    pub cs2game: PathBuf,
    pub s1game: PathBuf,
    /// Real Source 1 install to pull game files from (materials, models). `s1game` is what the importer gets.
    pub s1src: Option<PathBuf>,
    /// Installed Source 1 games to pull files from, in search order (see `games.rs`). When empty, `s1src` alone is
    /// used, which is the CS:GO-only behaviour of `cs2imp import --s1`.
    pub games: Vec<crate::games::InstalledGame>,
    pub s1content: PathBuf,
    pub addon: String,
    pub map: String,
    pub input: Input,
    pub opts: Options,
    pub skip_clean: bool,
    pub split_skybox: bool,
    /// Take plain func_detail (non-vis) brushes out of the main VMF and import them afterwards as `<map>_detail`,
    /// so Valve's importer can merge the vis world on its own.
    pub split_detail: bool,
    /// After the import, delete the faces that render nothing (tools/toolsnodraw) from the .vmap files.
    pub delete_nodraw: bool,
    pub config: Option<PathBuf>,
    pub trim: bool,
    pub sky: bool,
    pub lighting: bool,
    pub probes: bool,
    /// Cull sealed air gaps (hollows too small to stand in); off keeps every pocket with an entity in it.
    pub air_gap_cull: bool,
    /// Fade the edges of cubemaps that overlap a larger one a lot (only where that is safe, see probes.rs).
    pub edge_fade: bool,
    pub sounds: bool,
    pub particles: bool,
    /// `particle_map.txt` (Source 1 effect name = CS2 .vpcf path). Defaults to `<s1content>/particle_map.txt`.
    pub particle_map: Option<PathBuf>,
    /// After the importer ran, which kinds of entity to sort into their prefab (nothing by default).
    pub tidy: crate::prefabs::Tidy,
    /// Replacement for the built-in `prefab_routes.txt`.
    pub prefab_routes: Option<PathBuf>,
    pub dry_run: bool,
    pub no_import: bool,
    pub sun_scale: f64,
    pub say: Reporter,
}

const STEPS: u8 = 5;

/// Opt-in post-import step. Never fails the conversion: on any problem the prefab files are left (or put back)
/// exactly as the importer wrote them.
fn organize_prefabs(say: &Reporter, a: &ImportArgs, addon_content: &Path) {
    organize_prefabs_with(say, a.tidy, a.prefab_routes.as_deref(), &a.map, a.dry_run, addon_content);
}

/// Post-import: put cs2imp's probe boxes and names into the importer's prefab files and drop the importer's own
/// default cubemap (see `probefix.rs`). Never fails the conversion; originals are kept as `*.cs2imp_bak`.
fn fix_after_import(say: &Reporter, map: &str, dry_run: bool, addon_content: &Path, probes: &[crate::probefix::ProbeSpec], hints: &[crate::probefix::NameHint]) {
    if probes.is_empty() && hints.is_empty() {
        return;
    }
    let dir = crate::prefabs::prefab_dir(addon_content, map);
    if !dir.is_dir() {
        say.line(format!("  import fix-up skipped: {} does not exist (did the importer write prefabs?)", dir.display()));
        return;
    }
    match crate::probefix::run(&dir, map, probes, hints, dry_run) {
        Ok(fx) => {
            say.line(format!(
                "  import fix-up: {} of {} probes found ({} updated), {} entity names restored, {} default cubemap/probe entities removed",
                fx.matched,
                probes.len(),
                fx.patched,
                fx.renamed,
                fx.removed
            ));
            for l in &fx.log {
                say.line(format!("    {l}"));
            }
        }
        Err(e) => say.line(format!("  import fix-up skipped, nothing changed: {e}")),
    }
}

/// Post-import: drop the entity connections Hammer would flag as "Invalid Output", judged against CS2's own FGD
/// entity definitions (see `ioprune.rs`). Never fails the conversion; originals are kept as `*.cs2imp_bak`.
fn prune_prefab_io(say: &Reporter, cs2game: &Path, map: &str, dry_run: bool, addon_content: &Path) {
    let dir = crate::prefabs::prefab_dir(addon_content, map);
    if !dir.is_dir() {
        return;
    }
    let (defs, files) = match crate::fgd::Defs::load(cs2game) {
        Ok(x) => x,
        Err(e) => {
            say.line(format!("  I/O check skipped: {e}"));
            return;
        }
    };
    match crate::ioprune::run(&dir, map, &defs, dry_run) {
        Ok(o) => {
            say.line(format!(
                "  I/O check against CS2's entity definitions ({} classes from {}): {} invalid connections dropped",
                defs.len(),
                files.join(", "),
                o.dropped
            ));
            if o.keys_cleared > 0 {
                say.line(format!("    {} x entity key that names a missing entity (Template01..16 and other target keys) cleared", o.keys_cleared));
            }
            for (n, why) in o.by_reason.iter().zip(crate::ioprune::REASONS) {
                if *n > 0 {
                    say.line(format!("    {n} x {why}"));
                }
            }
            for e in &o.examples {
                say.line(format!("    e.g. {e}"));
            }
            if o.cross_prefab > 0 {
                say.line(format!("    {} of those pointed into a different prefab file (names are local to a prefab)", o.cross_prefab));
            }
            if o.renamed > 0 {
                say.line(format!("    {} connection targets re-spelled to match the entity's exact name", o.renamed));
            }
            if o.unrecognized > 0 {
                say.line(format!("    {} connections were not in the expected format and were left alone", o.unrecognized));
            }
            for l in &o.log {
                say.line(format!("    {l}"));
            }
        }
        Err(e) => say.line(format!("  I/O check skipped, nothing changed: {e}")),
    }
}

/// Opt-in post-import step: delete the faces that render nothing from the importer's .vmap files.
fn delete_nodraw_step(say: &Reporter, maps: &[&str], dry_run: bool, addon_content: &Path) {
    say.line("  delete-nodraw: removing faces that render nothing (EXPERIMENTAL: a mesh that loses faces is open, check it in Hammer)");
    for map in maps {
        match crate::nodrawdel::delete_nodraw_addon(addon_content, map, dry_run) {
            Ok(out) => {
                for l in &out.log {
                    say.line(format!("  delete-nodraw: {l}"));
                }
            }
            Err(e) => say.line(format!("  delete-nodraw skipped for {map}: {e}")),
        }
    }
}

fn organize_prefabs_with(say: &Reporter, tidy: crate::prefabs::Tidy, routes_file: Option<&Path>, map: &str, dry_run: bool, addon_content: &Path) {
    say.line("  prefabs: moving entities between the importer's prefab files (EXPERIMENTAL: not yet opened in Hammer)");
    let text = match routes_file {
        Some(p) => fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display())),
        None => Ok(crate::prefabs::DEFAULT_ROUTES.to_string()),
    };
    let routes = match text.and_then(|t| crate::prefabs::Routes::parse(&t)) {
        Ok(r) => r.only_groups(&tidy.groups()),
        Err(e) => {
            say.line(format!("  prefabs skipped: {e}"));
            return;
        }
    };
    let dir = crate::prefabs::prefab_dir(addon_content, map);
    if !dir.is_dir() {
        say.line(format!("  prefabs skipped: {} does not exist (did the importer write prefabs?)", dir.display()));
        return;
    }
    match crate::prefabs::organize(&dir, map, &routes, dry_run) {
        Ok(o) => {
            for l in &o.log {
                say.line(format!("  prefabs: {l}"));
            }
            say.line(format!("  prefabs: {} entities moved", o.moved));
        }
        Err(e) => say.line(format!("  prefabs skipped, nothing changed: {e}")),
    }
}

pub fn run_import(a: ImportArgs) -> Result<(), String> {
    let say = a.say.clone();
    crate::clean::set_pocket_filter(a.air_gap_cull);
    let cfg = load_config(a.config.as_deref())?;
    let s = |p: &Path| p.to_string_lossy().to_string();
    if s(&a.s1content).contains(' ') {
        return Err("Valve's importer requires the Source 1 content path to contain no spaces".into());
    }
    let cs2game = a.cs2game.join("game");
    let addon_content = a.cs2game.join("content/csgo_addons").join(&a.addon);

    let maps_dir = a.s1content.join("maps");
    let work_dir = a.s1content.join("cs2imp_work");
    if !a.dry_run {
        fs::create_dir_all(&maps_dir).map_err(|e| e.to_string())?;
        fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;
    }
    let vmf_path = maps_dir.join(format!("{}.vmf", a.map));
    let raw_path = work_dir.join(format!("{}.raw.vmf", a.map));

    let vars: HashMap<&str, String> = HashMap::from([
        ("vmf", s(&vmf_path)),
        ("map", a.map.clone()),
        ("s1game", s(&a.s1game)),
        ("s1content", s(&a.s1content)),
        ("cs2", s(&a.cs2game)),
        ("cs2game", s(&cs2game)),
        ("addon", a.addon.clone()),
        ("bsp", match &a.input { Input::Bsp(p) => s(p), Input::Vmf(_) => String::new() }),
    ]);

    say.step(1, STEPS, "Reading the map");
    let mut bsp_pak: HashMap<String, Vec<u8>> = HashMap::new();
    match &a.input {
        Input::Bsp(p) => {
            let bytes = fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
            if let Ok(b) = crate::bsp::parse(&bytes) {
                say.line(format!("  BSP has {} embedded files (sky textures are read from there)", b.pak.len()));
                bsp_pak = b.pak;
            }
            if cfg.builtin_decompiler() {
                say.line(format!("> built-in decompiler: {} -> {}", p.display(), vmf_path.display()));
                if !a.dry_run {
                    // vbsp names its cubemap-patched material copies after the BSP file, which can differ from the addon name
                    let bsp_name = p.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| a.map.clone());
                    let d = crate::decompile::decompile(&bytes, &bsp_name)?;
                    fs::write(&vmf_path, &d.vmf).map_err(|e| format!("cannot write {}: {e}", vmf_path.display()))?;
                    let st = &d.stats;
                    say.line(format!(
                        "  decompiled {} brushes ({} displacements), {} entities, {} static props",
                        st.solids, st.displacements, st.entities, st.props
                    ));
                    for n in &d.notes {
                        say.line(format!("  note: {n}"));
                    }
                }
            } else {
                run(&say, &cfg.decompile, &vars, None, &cfg.decompile_ok, a.dry_run, false)?;
            }
        }
        Input::Vmf(p) => {
            if p != &vmf_path && !a.dry_run {
                fs::copy(p, &vmf_path).map_err(|e| format!("copy VMF: {e}"))?;
            }
        }
    }
    if a.dry_run {
        say.line("  (dry run: stopping after printing the external commands)");
        let mut v2 = vars.clone();
        v2.insert("map", a.map.clone());
        run(&say, &cfg.import, &v2, Some(&cfg.import_cwd), &cfg.import_ok, true, false)?;
        return Ok(());
    }
    fs::copy(&vmf_path, &raw_path).map_err(|e| format!("backup raw VMF: {e}"))?;

    let text = fs::read_to_string(&vmf_path).map_err(|e| e.to_string())?;
    let mut vmf = Vmf::parse(&text)?;
    let before = report::stats(&vmf);
    let mut sky_map: Option<String> = None;

    // game files are needed early: which materials are glass / fences decides what counts as a wall
    let (files, file_notes) = if a.games.is_empty() {
        crate::assets::Files::open(a.s1src.as_deref(), bsp_pak.clone())
    } else {
        crate::assets::Files::open_games(&a.games, bsp_pak.clone())
    };
    for n in file_notes {
        say.line(n);
    }
    {
        let st = crate::assets::see_through_materials(&files, &crate::assets::wanted(&vmf).materials);
        if !st.is_empty() {
            say.line(format!("  {} see-through materials (glass, fences, grates) will not count as walls", st.len()));
        }
        crate::vmf::set_see_through(st);
    }

    say.step(2, STEPS, "Cleaning up geometry");
    if a.split_skybox {
        match sky::split_skybox(&mut vmf, a.opts.voxel)? {
            None => say.line("  no sky_camera found; nothing to split"),
            Some(mut split) => {
                for w in &split.warnings {
                    say.line(format!("  warning: {w}"));
                }
                say.line(format!(
                    "  moved {} brushes and {} entities into the skybox map (offset {:.0} {:.0} {:.0})",
                    split.moved_brushes, split.moved_entities, split.offset.x, split.offset.y, split.offset.z
                ));
                if !a.skip_clean {
                    let mut so = a.opts.clone();
                    so.void = false;
                    so.cull_faces = false;
                    let r = clean::analyze(&split.sky, &so);
                    clean::apply(&mut split.sky, &r);
                }
                crate::sanitize::run(&mut split.sky.roots);
                let name = format!("{}_skybox", a.map);
                fs::write(maps_dir.join(format!("{name}.vmf")), split.sky.to_text()).map_err(|e| e.to_string())?;
                sky_map = Some(name);
            }
        }
    }
    if !a.skip_clean {
        let t = std::time::Instant::now();
        let rep = clean::analyze(&vmf, &a.opts);
        clean::apply(&mut vmf, &rep);
        say.line(format!("  cleanup analysis: {:.1}s", t.elapsed().as_secs_f64()));
        fs::write(work_dir.join(format!("{}.clean_report.txt", a.map)), report::report_text(&rep, &vmf)).map_err(|e| e.to_string())?;
        if !say.is_quiet() {
            report::print_report(&rep);
        }
        if a.trim {
            let to = crate::trim::TrimOptions { margin: a.opts.void_depth, voxel: a.opts.voxel };
            let t0 = std::time::Instant::now();
            match crate::trim::run(&mut vmf, &to) {
                Ok(t) => say.line(format!("  trim: {} brushes cut to the playable region ({:.1}s)", t.trimmed.len(), t0.elapsed().as_secs_f64())),
                Err(e) => say.line(format!("  trim skipped: {e}")),
            }
            // per brush: keep only what the playable space sees (+ wall thickness), split brushes that are
            // seen in separate places, then hide whatever face is left that nothing can see
            let so = crate::shrink::ShrinkOptions { voxel: a.opts.voxel, ..Default::default() };
            let t0 = std::time::Instant::now();
            match crate::shrink::run(&mut vmf, &so) {
                Ok(r) => say.line(format!("  shrink: {} of {} brushes cut down to what is visible ({:.1}s)", r.shrunk.len(), r.brushes_seen, t0.elapsed().as_secs_f64())),
                Err(e) => say.line(format!("  shrink skipped: {e}")),
            }
            // then cut at any angle to the hull of the air that sees each brush (verified: the map must still seal
            // and no air-facing surface may be lost, otherwise nothing is changed)
            let t0 = std::time::Instant::now();
            match crate::voidcut::run(&mut vmf, &crate::voidcut::VoidCutOptions { voxel: a.opts.voxel, ..Default::default() }) {
                Ok(r) => say.line(format!("  voidcut: {} brushes cut at any angle to what the playable space sees ({:.1}s)", r.brushes_cut.len(), t0.elapsed().as_secs_f64())),
                Err(e) => say.line(format!("  voidcut skipped: {e}")),
            }
            let t0 = std::time::Instant::now();
            match clean::cull_faces(&mut vmf, a.opts.voxel.min(4.0)) {
                Ok(r) => say.line(format!("  face cull: {} hidden faces set to nodraw, {} fully hidden brushes removed (voxel {}, {:.1}s)", r.faces, r.removed, r.voxel, t0.elapsed().as_secs_f64())),
                Err(e) => say.line(format!("  face cull skipped: {e}")),
            }
        }
    } else {
        say.line("  (cleanup skipped)");
    }

    // the importer crashes on a brush side without a polygon, so this runs even when cleanup is skipped
    let san = crate::sanitize::run(&mut vmf.roots);
    if san.brushes_removed + san.sides_removed + san.entities_removed > 0 {
        say.line(format!(
            "  importer safety: removed {} flat brushes, {} empty sides, {} emptied brush entities",
            san.brushes_removed, san.sides_removed, san.entities_removed
        ));
    }

    let repaired: usize = vmf.roots.iter_mut().map(crate::vmf::repair_texture_axes).sum();
    if repaired > 0 {
        say.line(format!("  texture axes: repaired {repaired} faces whose texture was projected edge-on"));
    }

    let mut map_vmts: Vec<String> = vec![];
    let mut map_mdls: Vec<String> = vec![];
    {
        let want = crate::assets::wanted(&vmf);
        let sum = crate::assets::extract(&files, &want, vmf.skyname().as_deref(), &a.s1content);
        map_vmts = sum.vmts.clone();
        map_mdls = sum.models.clone();
        crate::assets::extract_tool_materials(&files, &want.materials, &a.s1game);
        let mirrored = mirror_to_game(&a.s1content, &a.s1game);
        if mirrored > 0 {
            say.line(format!("  copied {mirrored} extracted materials/models into the importer's game folder (it reads them from there)"));
        }
        say.line(format!(
            "  Source 1 files: wrote {} ({} materials, {} models used by the map)",
            sum.written,
            want.materials.len(),
            want.models.len()
        ));
        if sum.sources.len() > 1 || (sum.sources.len() == 1 && files.layers.len() > 1) {
            say.line(format!("  files came from: {}", sum.sources.iter().map(|(k, n)| format!("{k} ({n})")).collect::<Vec<_>>().join(", ")));
        }
        if !sum.missing_materials.is_empty() {
            let rp = work_dir.join(format!("{}.missing_materials.txt", a.map));
            let _ = fs::write(&rp, sum.missing_materials.join("\n") + "\n");
            say.line(format!("  full list of missing materials: {}", rp.display()));
            say.line(format!("  {} materials not found in the game files (they will import as missing): {}", sum.missing_materials.len(), sum.missing_materials.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
        }
        if !sum.missing_models.is_empty() {
            say.line(format!("  {} models not found: {}", sum.missing_models.len(), sum.missing_models.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
        }
    }

    say.step(3, STEPS, "Converting sky, lighting and probes");
    let mut sky_vmat_rel: Option<String> = None;
    if a.sky {
        match vmf.skyname() {
            None => say.line("  sky: map has no skyname"),
            Some(name) => {
                let src = crate::skyconv::Source { dirs: [Some(a.s1game.clone()), a.s1src.clone(), Some(a.s1content.clone())].into_iter().flatten().collect(), pak: std::mem::take(&mut bsp_pak) };
                match crate::skyconv::convert(&src, &name, &addon_content, &crate::skyconv::SkyOpts::default()) {
                    Ok(r) => {
                        say.line(r.report.clone());
                        let rel = r.vmat.strip_prefix(&addon_content).unwrap_or(&r.vmat).to_string_lossy().replace('\\', "/");
                        sky_vmat_rel = Some(rel);
                    }
                    Err(e) => say.line(format!("  sky conversion failed: {e}\n  (put the sky VTFs under {}/materials/skybox or use `cs2imp sky --bsp`)", a.s1game.display())),
                }
            }
        }
    }
    if a.lighting {
        let mut lo = crate::lighting::LightOpts { sky_material: sky_vmat_rel.clone(), sun_scale: a.sun_scale, ..Default::default() };
        let bs = vmf.brushes();
        if !bs.is_empty() {
            lo.z_range = Some((bs.iter().map(|b| b.geo.min.z).fold(f64::MAX, f64::min), bs.iter().map(|b| b.geo.max.z).fold(f64::MIN, f64::max)));
        }
        for l in crate::lighting::convert(&mut vmf, &lo) {
            say.line(format!("  {l}"));
        }
    }
    let mut probe_specs: Vec<crate::probefix::ProbeSpec> = Vec::new();
    if a.probes {
        let mut popts = crate::probes::ProbeOpts::default();
        if !a.edge_fade {
            popts.fade_overlap = 0.0;
        }
        match crate::probes::plan(&vmf, &popts) {
            Ok(plan) => {
                let n = crate::probes::insert(&mut vmf, &plan);
                probe_specs = crate::probefix::specs(&plan);
                fs::write(work_dir.join(format!("{}.probes.txt", a.map)), crate::probes::describe(&plan)).map_err(|e| e.to_string())?;
                say.line(format!("  probes: added {n} env_combined_light_probe_volume entities"));
            }
            Err(e) => say.line(format!("  probes skipped: {e}")),
        }
    }
    if a.sounds {
        let out = crate::sounds::convert(&mut vmf, &files, &a.map);
        for l in &out.log {
            say.line(format!("  {}", l.trim_start()));
        }
        if let Err(e) = crate::sounds::write(&out, &files, &addon_content) {
            say.line(format!("  sound files could not be written: {e}"));
        }
    }
    if a.particles {
        let mp = a.particle_map.clone().unwrap_or_else(|| a.s1content.join("particle_map.txt"));
        let map = fs::read_to_string(&mp).map(|t| crate::particles::parse_map(&t)).unwrap_or_default();
        let out = crate::particles::convert(&mut vmf, &files, &map);
        for l in &out.log {
            say.line(format!("  {l}"));
        }
        if let Err(e) = crate::particles::write(&out, &files, &addon_content, &a.map) {
            say.line(format!("  particle report could not be written: {e}"));
        }
    }
    {
        let o = crate::fixlogic::prune(&mut vmf);
        if !o.entities_removed.is_empty() || o.connections_dropped > 0 || o.props_converted > 0 || !o.helpers_removed.is_empty() {
            say.line(format!(
                "  I/O cleanup: removed {} entities CS2 has no class for ({}), converted {} to prop_static, removed {} helpers only they drove, dropped {} connections to missing or unusable targets",
                o.entities_removed.len(),
                o.entities_removed.iter().take(6).cloned().collect::<Vec<_>>().join(", "),
                o.props_converted,
                o.helpers_removed.len(),
                o.connections_dropped
            ));
            for e in &o.examples {
                say.line(format!("    e.g. {e}"));
            }
        }
    }
    let mut detail_map: Option<String> = None;
    if a.split_detail {
        match crate::detail::split_detail(&mut vmf) {
            None => say.line("  split-detail: no plain func_detail brushes; nothing to split"),
            Some(sp) => {
                let name = format!("{}_detail", a.map);
                fs::write(maps_dir.join(format!("{name}.vmf")), sp.detail.to_text()).map_err(|e| e.to_string())?;
                say.line(format!("  split-detail: {} func_detail entities ({} brushes) moved to {name}; imported after the vis world", sp.entities, sp.solids));
                if !cfg.import.contains("-usebsp") {
                    say.line("  split-detail: NOTE the import command has no -usebsp. Valve merges faces in that vbsp pass; without it the importer converts each brush as it is and nothing is merged, split or not. Add -usebsp to `import` in the cs2imp config if you want the merge.");
                }
                detail_map = Some(name);
            }
        }
    }
    let after = report::stats(&vmf);
    // what the importer is about to be given: names and probe boxes to put back if it drops or resets them
    let name_hints = crate::probefix::hints_from_vmf(&vmf);
    fs::write(&vmf_path, vmf.to_text()).map_err(|e| e.to_string())?;
    if !say.is_quiet() {
        report::print_compare(&before, &after, "raw", "final");
    }

    say.step(4, STEPS, "Creating the CS2 addon");
    if a.no_import {
        let keep = addon_content.join("prepared");
        fs::create_dir_all(&keep).map_err(|e| e.to_string())?;
        fs::copy(&vmf_path, keep.join(format!("{}.vmf", a.map))).map_err(|e| e.to_string())?;
        for ext in ["clean_report.txt", "probes.txt"] {
            let _ = fs::copy(work_dir.join(format!("{}.{ext}", a.map)), keep.join(format!("{}.{ext}", a.map)));
        }
        say.line(format!("  skipped (--no-import). Prepared VMF copied to {}", keep.display()));
        say.line(format!("  Run Valve's source1import on it later: {}", cfg.import));
        say.step(5, STEPS, "Done");
        return Ok(());
    }
    let (said, _staged) = run_importer(&say, &cfg, &vars, &a.s1game, &vmf_path)?;
    // The importer can exit "successfully" without producing anything; never report that as done.
    let game_addon = a.cs2game.join("game/csgo_addons").join(&a.addon);
    if !has_vmap(&addon_content, 4) && !has_vmap(&game_addon, 4) {
        return Err(format!(
            "Valve's importer ran, but it didn't create a map (.vmap) for the addon, so there is nothing to open in Hammer yet. {}",
            last_output(&said)
        ));
    }
    if let Some(name) = &detail_map {
        // the non-vis brushes come last, in their own importer run, so they never sit on the vis world while it merges
        let mut v2 = vars.clone();
        v2.insert("map", name.clone());
        let detail_vmf = maps_dir.join(format!("{name}.vmf"));
        v2.insert("vmf", s(&detail_vmf));
        match run_importer(&say, &cfg, &v2, &a.s1game, &detail_vmf) {
            Ok(_) => say.line(format!("  split-detail: {name} imported; load it next to the main map in Hammer")),
            Err(e) => say.line(format!("  split-detail: importing {name} failed ({e}); the detail VMF is kept at {}", detail_vmf.display())),
        }
    }
    if let Some(name) = &sky_map {
        let mut v2 = vars.clone();
        v2.insert("map", name.clone());
        let sky_vmf = maps_dir.join(format!("{name}.vmf"));
        v2.insert("vmf", s(&sky_vmf));
        let (_said2, _staged_sky) = run_importer(&say, &cfg, &v2, &a.s1game, &sky_vmf)?;
        say.line(sky::MANUAL_STEPS);
    }

    fix_after_import(&say, &a.map, a.dry_run, &addon_content, &probe_specs, &name_hints);

    if a.tidy.any() {
        organize_prefabs(&say, &a, &addon_content);
    }

    // the FGDs live under <CS2>/game, not the CS2 root (passing the root made the I/O check skip silently)
    prune_prefab_io(&say, &cs2game, &a.map, a.dry_run, &addon_content);
    if a.delete_nodraw {
        let mut maps = vec![a.map.as_str()];
        if let Some(n) = &detail_map {
            maps.push(n.as_str());
        }
        delete_nodraw_step(&say, &maps, a.dry_run, &addon_content);
    }

    if !map_vmts.is_empty() {
        match import_materials(&say, &cfg, &vars, &addon_content, &work_dir, &map_vmts) {
            Ok(failed) if failed.is_empty() => say.line(format!("  materials: all {} converted", map_vmts.len())),
            Ok(failed) => say.line(format!("  materials: {} did not convert (they stay missing in Hammer): {}", failed.len(), failed.iter().take(10).cloned().collect::<Vec<_>>().join(", "))),
            Err(e) => say.line(format!("  materials: conversion failed: {e}")),
        }
    }

    if !map_mdls.is_empty() {
        match import_models(&say, &cfg, &vars, &a.cs2game, &addon_content, &work_dir, &map_mdls) {
            Ok(failed) if failed.is_empty() => say.line(format!("  models: all {} converted", map_mdls.len())),
            Ok(failed) => say.line(format!("  models: {} did not convert (they stay missing in Hammer): {}", failed.len(), failed.iter().take(10).cloned().collect::<Vec<_>>().join(", "))),
            Err(e) => say.line(format!("  models: conversion failed: {e}")),
        }
    }

    tool_stubs(&say, &a.cs2game, &addon_content, &vmf_path);
    // last: whatever the maps still reference that exists nowhere becomes a CS2 material (or a gray stand-in)
    crate::fixmat::run(&say, &a.cs2game, &a.addon, &addon_content, false);

    say.step(5, STEPS, "Done");
    say.line(format!("  raw VMF kept at {}", raw_path.display()));
    say.line("  In Hammer: open the imported map, run Build > Lighting (bake), and check env_sky / light_environment.");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_config_has_model_commands() {
        let c = load_config(None).unwrap();
        assert!(c.import_model.contains("cs_mdl_import"));
        assert!(c.import_model.contains("{model}") && c.import_model.contains("{addon_content}"));
        assert!(c.compile_models.contains("resourcecompiler"));
    }

    #[test]
    fn mirror_copies_materials_and_models_but_never_overwrites() {
        let t = std::env::temp_dir().join(format!("cs2imp_mirror_{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let (from, to) = (t.join("content"), t.join("game"));
        for f in ["materials/a/x.vmt", "materials/a/x.vtf", "models/m/y.mdl", "maps/skip.vmf"] {
            let p = from.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "from").unwrap();
        }
        fs::create_dir_all(to.join("materials/a")).unwrap();
        fs::write(to.join("materials/a/x.vmt"), "kept").unwrap();
        assert_eq!(mirror_to_game(&from, &to), 2);
        assert_eq!(fs::read_to_string(to.join("materials/a/x.vmt")).unwrap(), "kept");
        assert!(to.join("models/m/y.mdl").exists() && !to.join("maps").exists());
        assert_eq!(mirror_to_game(&from, &from), 0);
        let _ = fs::remove_dir_all(&t);
    }

    use super::*;

    fn capture() -> (Reporter, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let l2 = lines.clone();
        let r = Reporter::with(move |e| {
            if let crate::progress::Event::Line(s) = e {
                l2.lock().unwrap().push(s);
            }
        });
        (r, lines)
    }

    #[test]
    fn prefab_step_moves_sound_entities_and_is_quiet_about_a_missing_folder() {
        let root = std::env::temp_dir().join(format!("cs2imp_pipe_prefabs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (say, lines) = capture();
        // no prefab folder at all: skipped, nothing created
        organize_prefabs_with(&say, crate::prefabs::Tidy::sounds_only(), None, "kz_redemption_csgo", false, &root);
        assert!(lines.lock().unwrap().iter().any(|l| l.contains("prefabs skipped")), "{:?}", lines.lock().unwrap());
        assert!(!root.exists());
        // with the importer's files present
        let dir = crate::prefabs::prefab_dir(&root, "kz_redemption_csgo");
        fs::create_dir_all(&dir).unwrap();
        let ga = include_bytes!("../tests/data/kz_redemption_csgo_gameplay.vmap");
        fs::write(dir.join("kz_redemption_csgo_gameplay.vmap"), ga).unwrap();
        fs::write(dir.join("kz_redemption_csgo_audio_prefab.vmap"), include_bytes!("../tests/data/kz_redemption_csgo_audio_prefab.vmap")).unwrap();
        organize_prefabs_with(&say, crate::prefabs::Tidy::sounds_only(), None, "kz_redemption_csgo", false, &root);
        assert!(lines.lock().unwrap().iter().any(|l| l.contains("1 entities moved")), "{:?}", lines.lock().unwrap());
        assert!(fs::read(dir.join("kz_redemption_csgo_gameplay.vmap")).unwrap() != ga.to_vec());
        assert!(dir.join("kz_redemption_csgo_gameplay.vmap.cs2imp_bak").is_file());
        // a bad routes file leaves everything alone
        let (say2, lines2) = capture();
        let bad = root.join("bad_routes.txt");
        fs::write(&bad, "x = nowhere").unwrap();
        organize_prefabs_with(&say2, crate::prefabs::Tidy::sounds_only(), Some(&bad), "kz_redemption_csgo", false, &root);
        assert!(lines2.lock().unwrap().iter().any(|l| l.contains("prefabs skipped")), "{:?}", lines2.lock().unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn default_config_uses_builtin_decompiler() {
        let c = load_config(None).unwrap();
        assert!(c.builtin_decompiler());
        assert_eq!(c.import_ok, vec![0, 100]);
    }

    #[test]
    fn config_can_still_point_at_bspsrc() {
        let dir = std::env::temp_dir().join(format!("cs2imp_cfg_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tools.cfg");
        fs::write(&p, "decompile = java -jar bspsrc.jar \"{bsp}\" -o \"{vmf}\"\n").unwrap();
        let c = load_config(Some(&p)).unwrap();
        assert!(!c.builtin_decompiler());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_and_substitute() {
        let vars = HashMap::from([("map", "kz_a".to_string()), ("s1game", "C:/my games/csgo".to_string())]);
        let a: Vec<String> = split_args("tool -src \"{s1game}\" maps/{map}.vmf").iter().map(|x| subst(x, &vars)).collect();
        assert_eq!(a, vec!["tool", "-src", "C:/my games/csgo", "maps/kz_a.vmf"]);
    }

    /// Valve's importer asks "continue? ('y')" and exits -1 if nobody answers.
    #[cfg(unix)]
    #[test]
    fn confirmation_prompts_are_answered() {
        let say = Reporter::with(|_| {});
        let vars = HashMap::new();
        let tool = "sh -c \"read a && test $a = y\"";
        assert!(run(&say, tool, &vars, None, &[0], false, true).is_ok(), "answering y must satisfy the tool");
        let e = run(&say, tool, &vars, None, &[0], false, false).unwrap_err();
        assert!(e.contains("stopped with exit code 1"), "{e}");
    }

    #[test]
    fn vmap_detection_looks_inside_the_addon() {
        let dir = std::env::temp_dir().join(format!("cs2imp_vmap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("materials/skybox")).unwrap();
        fs::write(dir.join("materials/skybox/sky.vmat"), "x").unwrap();
        assert!(!has_vmap(&dir, 4), "materials alone are not a map");
        fs::create_dir_all(dir.join("maps")).unwrap();
        fs::write(dir.join("maps/kz.VMAP"), "x").unwrap();
        assert!(has_vmap(&dir, 4));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn staging_puts_the_vmf_where_the_importer_looks_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("cs2imp_stage_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (game, content) = (dir.join("csgo"), dir.join("s1content/maps"));
        fs::create_dir_all(&game).unwrap();
        fs::create_dir_all(&content).unwrap();
        let vmf = content.join("m.vmf");
        fs::write(&vmf, "new").unwrap();
        fs::create_dir_all(game.join("maps")).unwrap();
        fs::write(game.join("maps/m.vmf"), "user's own").unwrap();
        let say = Reporter::with(|_| {});
        {
            let _g = stage_vmf(&say, &game, &vmf).unwrap();
            assert_eq!(fs::read_to_string(game.join("maps/m.vmf")).unwrap(), "new");
        }
        assert_eq!(fs::read_to_string(game.join("maps/m.vmf")).unwrap(), "user's own");
        assert!(!game.join("maps/m.vmf.cs2imp_bak").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn importer_not_finding_the_map_is_an_error() {
        let said = vec!["*** Found no files matching specification \"maps/x.vmf\" exists for this mod!".to_string()];
        assert!(check_importer_found_map(&said).unwrap_err().contains("maps/"));
        assert!(check_importer_found_map(&[]).is_ok());
    }

    #[test]
    fn material_filelist_uses_forward_slashes() {
        let t = import_filelist(&["materials\\a\\b.vmt".to_string(), "materials/c.vmt".to_string()]);
        assert_eq!(t, "importfilelist\n{\n\t\"file\"\t\"materials/a/b.vmt\"\n\t\"file\"\t\"materials/c.vmt\"\n}\n");
    }

    #[test]
    fn pump_survives_non_utf8_and_blank_lines() {
        let mut got = vec![];
        pump(&b"ok\n\xff\xfe bad\n\nlast"[..], |l| got.push(l));
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], "ok");
        assert_eq!(got[2], "last");
    }
}
