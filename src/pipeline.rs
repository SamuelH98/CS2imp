//! Orchestrates the external tools (bspsrc, Valve's import script) around the cleanup stage.

use crate::clean::{self, Options};
use crate::report;
use crate::sky;
use crate::vmf::Vmf;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_CONFIG: &str = r#"# cs2imp tool configuration
# Each value is a command template. Placeholders:
#   {bsp} {vmf} {map} {s1game} {s1content} {cs2} {cs2game} {addon}
#   {cs2} is the CS2 install folder (contains game/ and content/); {cs2game} is {cs2}/game.
# Quote arguments that may contain spaces.

# BSP -> VMF. Needs Java and bspsrc.jar (https://github.com/ata4/bspsrc/releases). Exit code 0 = success.
decompile = java -jar bspsrc.jar "{bsp}" -o "{vmf}"
decompile_ok = 0

# Valve's Source 1 -> Source 2 map importer (same invocation the cs2-map-importer GUI uses).
# The map path is relative to the Source 1 content folder, which is the working directory.
# Add -usebsp here only if you want the importer to read the compiled BSP as well.
import = "{cs2game}/bin/win64/source1import.exe" -retail -nop4 -nop4sync -src1gameinfodir "{s1game}" -s2addon {addon} -game csgo maps/{map}.vmf
import_cwd = {s1content}
import_ok = 0,100
"#;

pub struct Config {
    pub decompile: String,
    pub decompile_ok: Vec<i32>,
    pub import: String,
    pub import_cwd: String,
    pub import_ok: Vec<i32>,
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

fn run(template: &str, vars: &HashMap<&str, String>, cwd: Option<&str>, ok: &[i32], dry: bool) -> Result<(), String> {
    let args: Vec<String> = split_args(template).iter().map(|a| subst(a, vars)).collect();
    let Some((prog, rest)) = args.split_first() else {
        return Err("empty command template".into());
    };
    let cwd = cwd.map(|c| subst(c, vars));
    println!("> {} {}{}", prog, rest.join(" "), cwd.as_ref().map(|c| format!("   (in {c})")).unwrap_or_default());
    if dry {
        return Ok(());
    }
    let mut cmd = Command::new(prog);
    cmd.args(rest);
    if let Some(c) = &cwd {
        cmd.current_dir(c);
    }
    let st = cmd.status().map_err(|e| format!("failed to start '{prog}': {e}"))?;
    let code = st.code().unwrap_or(-1);
    if (ok.is_empty() && st.success()) || ok.contains(&code) {
        Ok(())
    } else {
        Err(format!("'{prog}' exited with {st} (accepted codes: {ok:?})"))
    }
}

pub enum Input {
    Vmf(PathBuf),
    Bsp(PathBuf),
}

pub struct ImportArgs {
    pub cs2game: PathBuf,
    pub s1game: PathBuf,
    pub s1content: PathBuf,
    pub addon: String,
    pub map: String,
    pub input: Input,
    pub opts: Options,
    pub skip_clean: bool,
    pub split_skybox: bool,
    pub config: Option<PathBuf>,
    pub trim: bool,
    pub sky: bool,
    pub lighting: bool,
    pub probes: bool,
    pub dry_run: bool,
    pub no_import: bool,
    pub sun_scale: f64,
}

pub fn run_import(a: ImportArgs) -> Result<(), String> {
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

    println!("== [1/5] Prepare VMF");
    let mut bsp_pak: HashMap<String, Vec<u8>> = HashMap::new();
    match &a.input {
        Input::Bsp(p) => {
            if let Ok(bytes) = fs::read(p) {
                if let Ok(b) = crate::bsp::parse(&bytes) {
                    println!("  BSP has {} embedded files (sky textures are read from there)", b.pak.len());
                    bsp_pak = b.pak;
                }
            }
            run(&cfg.decompile, &vars, None, &cfg.decompile_ok, a.dry_run)?
        }
        Input::Vmf(p) => {
            if p != &vmf_path && !a.dry_run {
                fs::copy(p, &vmf_path).map_err(|e| format!("copy VMF: {e}"))?;
            }
        }
    }
    if a.dry_run {
        println!("  (dry run: stopping after printing the external commands)");
        let mut v2 = vars.clone();
        v2.insert("map", a.map.clone());
        run(&cfg.import, &v2, Some(&cfg.import_cwd), &cfg.import_ok, true)?;
        return Ok(());
    }
    fs::copy(&vmf_path, &raw_path).map_err(|e| format!("backup raw VMF: {e}"))?;

    let text = fs::read_to_string(&vmf_path).map_err(|e| e.to_string())?;
    let mut vmf = Vmf::parse(&text)?;
    let before = report::stats(&vmf);
    let mut sky_map: Option<String> = None;

    if a.split_skybox {
        println!("== [2/5] Split 3D skybox");
        match sky::split_skybox(&mut vmf, a.opts.voxel)? {
            None => println!("  no sky_camera found; nothing to split"),
            Some(mut split) => {
                for w in &split.warnings {
                    println!("  warning: {w}");
                }
                println!(
                    "  moved {} brushes and {} entities into the skybox map (offset {:.0} {:.0} {:.0})",
                    split.moved_brushes, split.moved_entities, split.offset.x, split.offset.y, split.offset.z
                );
                if !a.skip_clean {
                    let mut so = a.opts.clone();
                    so.void = false;
                    so.cull_faces = false;
                    let r = clean::analyze(&split.sky, &so);
                    clean::apply(&mut split.sky, &r);
                }
                let name = format!("{}_skybox", a.map);
                fs::write(maps_dir.join(format!("{name}.vmf")), split.sky.to_text()).map_err(|e| e.to_string())?;
                sky_map = Some(name);
            }
        }
    }

    if !a.skip_clean {
        println!("== [2/5] Clean VMF");
        let rep = clean::analyze(&vmf, &a.opts);
        clean::apply(&mut vmf, &rep);
        fs::write(work_dir.join(format!("{}.clean_report.txt", a.map)), report::report_text(&rep, &vmf))
            .map_err(|e| e.to_string())?;
        report::print_report(&rep);
        if a.trim {
            let to = crate::trim::TrimOptions { margin: a.opts.void_depth, voxel: a.opts.voxel };
            match crate::trim::run(&mut vmf, &to) {
                Ok(t) => println!("  trim: {} brushes cut to the playable region", t.trimmed.len()),
                Err(e) => println!("  trim skipped: {e}"),
            }
        }
    } else {
        println!("== [2/5] Clean VMF (skipped)");
    }

    println!("== [3/5] Sky, lighting, fog, probes");
    let mut sky_vmat_rel: Option<String> = None;
    if a.sky {
        match vmf.skyname() {
            None => println!("  sky: map has no skyname"),
            Some(name) => {
                let src = crate::skyconv::Source { dirs: vec![a.s1game.clone(), a.s1content.clone()], pak: std::mem::take(&mut bsp_pak) };
                match crate::skyconv::convert(&src, &name, &addon_content, &crate::skyconv::SkyOpts::default()) {
                    Ok(r) => {
                        println!("{}", r.report);
                        let rel = r.vmat.strip_prefix(&addon_content).unwrap_or(&r.vmat).to_string_lossy().replace('\\', "/");
                        sky_vmat_rel = Some(rel);
                    }
                    Err(e) => println!("  sky conversion failed: {e}\n  (put the sky VTFs under {}/materials/skybox or use `cs2imp sky --bsp`)", a.s1game.display()),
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
            println!("  {l}");
        }
    }
    if a.probes {
        match crate::probes::plan(&vmf, &crate::probes::ProbeOpts::default()) {
            Ok(plan) => {
                let n = crate::probes::insert(&mut vmf, &plan);
                fs::write(work_dir.join(format!("{}.probes.txt", a.map)), crate::probes::describe(&plan)).map_err(|e| e.to_string())?;
                println!("  probes: added {n} env_combined_light_probe_volume entities");
            }
            Err(e) => println!("  probes skipped: {e}"),
        }
    }
    let after = report::stats(&vmf);
    fs::write(&vmf_path, vmf.to_text()).map_err(|e| e.to_string())?;
    report::print_compare(&before, &after, "raw", "final");

    println!("== [4/5] Import into Source 2");
    if a.no_import {
        let keep = addon_content.join("prepared");
        fs::create_dir_all(&keep).map_err(|e| e.to_string())?;
        fs::copy(&vmf_path, keep.join(format!("{}.vmf", a.map))).map_err(|e| e.to_string())?;
        for ext in ["clean_report.txt", "probes.txt"] {
            let _ = fs::copy(work_dir.join(format!("{}.{ext}", a.map)), keep.join(format!("{}.{ext}", a.map)));
        }
        println!("  skipped (--no-import). Prepared VMF copied to {}", keep.display());
        println!("  Run Valve's source1import on it later: {}", cfg.import);
        println!("== [5/5] Done");
        return Ok(());
    }
    run(&cfg.import, &vars, Some(&cfg.import_cwd), &cfg.import_ok, false)?;
    if let Some(name) = &sky_map {
        let mut v2 = vars.clone();
        v2.insert("map", name.clone());
        v2.insert("vmf", s(&maps_dir.join(format!("{name}.vmf"))));
        run(&cfg.import, &v2, Some(&cfg.import_cwd), &cfg.import_ok, false)?;
        println!("{}", sky::MANUAL_STEPS);
    }

    println!("== [5/5] Done");
    println!("  raw VMF kept at {}", raw_path.display());
    println!("  In Hammer: open the imported map, run Build > Lighting (bake), and check env_sky / light_environment.");
    Ok(())
}
