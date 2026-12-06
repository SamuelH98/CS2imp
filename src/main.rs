mod bsp;
mod clean;
mod geom;
mod gui;
mod inspect;
mod kv;
mod lighting;
mod pipeline;
mod probes;
mod report;
mod sky;
mod trim;
mod vmf;
mod vtf;
mod skyconv;

use clean::Options;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
cs2imp - Source 1 -> CS2 map import with VMF cleanup

USAGE:
  cs2imp clean <in.vmf> [-o out.vmf] [--dry-run] [--report file.txt] [options]
  cs2imp compare <a.vmf> <b.vmf>
  cs2imp split-skybox <in.vmf> [--main out.vmf] [--sky skybox.vmf]
  cs2imp import --cs2 <CS2 install dir (has game/ and content/)> --s1 <source1 game dir>
                --s1-content <source1 content dir, no spaces> (--vmf <file> | --bsp <file>)
                [--addon NAME] [--map NAME] [--config tools.cfg] [--dry-run]
                [--no-clean] [--trim] [--cull-faces] [--split-skybox]
                [--no-sky] [--no-lighting] [--no-probes] [--sun-scale 0.01]
  cs2imp gui    [--port 8765]     drop-a-BSP window in your browser (double-click cs2imp.exe does this)
  cs2imp sky (--bsp <f.bsp> | --vmf <f.vmf> | --skyname <name>) [--search <dir>]... --out <addon content dir>
             [--width 4096] [--yaw 0] [--hdr] [--no-cross]
  cs2imp probes <in.vmf> [-o out.vmf] [--probe-size 1024] [--max-probes 128] [--voxel 16] [--dry-run]
  cs2imp lighting <in.vmf> [-o out.vmf] [--sky-vmat materials/skybox/x.vmat] [--sun-scale 0.01] [--no-fog] [--dry-run]
  cs2imp inspect <in.vmf>
  cs2imp init-config [tools.cfg]

CLEAN OPTIONS:
  --no-tumors  --no-void  --no-buried     disable a pass
  --min-volume <f>      tumor volume threshold, units^3   (default 1.0)
  --min-thickness <f>   sliver thickness threshold         (default 0.1)
  --trim                clip brushes that run past the playable region (geometric cut, keeps --void-depth margin)
  --cull-faces          retexture sides that never see playable air to nodraw (opt-in, use --voxel 4)
  --void-depth <f>      keep brushes this close to playable air (default 128)
  --voxel <f>           flood fill voxel size              (default 8)
";

struct Args {
    pos: Vec<String>,
    val: HashMap<String, String>,
    sw: HashSet<String>,
}

const VALUED: &[&str] = &[
    "o", "report", "min-volume", "min-thickness", "void-depth", "voxel", "cs2", "s1", "s1-content",
    "addon", "map", "vmf", "bsp", "config", "main", "sky", "skyname", "search", "out", "width", "yaw", "probe-size", "max-probes", "port", "sky-vmat", "sun-scale",
];

fn parse_args(raw: &[String]) -> Args {
    let mut a = Args { pos: vec![], val: HashMap::new(), sw: HashSet::new() };
    let mut i = 0;
    while i < raw.len() {
        let t = &raw[i];
        if let Some(k) = t.strip_prefix("--").or_else(|| t.strip_prefix('-').filter(|k| k.len() == 1)) {
            if VALUED.contains(&k) && i + 1 < raw.len() {
                if k == "search" && a.val.contains_key("search") {
                    let prev = a.val["search"].clone();
                    a.val.insert(k.to_string(), format!("{prev}\n{}", raw[i + 1]));
                } else {
                    a.val.insert(k.to_string(), raw[i + 1].clone());
                }
                i += 1;
            } else {
                a.sw.insert(k.to_string());
            }
        } else {
            a.pos.push(t.clone());
        }
        i += 1;
    }
    a
}

fn opts_from(a: &Args) -> Result<Options, String> {
    let mut o = Options::default();
    let num = |k: &str, dst: &mut f64| -> Result<(), String> {
        if let Some(v) = a.val.get(k) {
            *dst = v.parse().map_err(|_| format!("--{k}: '{v}' is not a number"))?;
        }
        Ok(())
    };
    num("min-volume", &mut o.min_volume)?;
    num("min-thickness", &mut o.min_thickness)?;
    num("void-depth", &mut o.void_depth)?;
    num("voxel", &mut o.voxel)?;
    o.tumors = !a.sw.contains("no-tumors");
    o.void = !a.sw.contains("no-void");
    o.buried = !a.sw.contains("no-buried");
    o.cull_faces = a.sw.contains("cull-faces");
    Ok(o)
}

fn load(path: &str) -> Result<vmf::Vmf, String> {
    let t = fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    vmf::Vmf::parse(&t).map_err(|e| format!("{path}: {e}"))
}

fn cmd_clean(a: &Args) -> Result<(), String> {
    let input = a.pos.get(1).ok_or("missing input VMF")?;
    let opts = opts_from(a)?;
    let mut v = load(input)?;
    let before = report::stats(&v);
    println!("sky: {}", v.skyname().unwrap_or_else(|| "<none>".into()));
    let rep = clean::analyze(&v, &opts);
    let removed = clean::apply(&mut v, &rep);
    if a.sw.contains("trim") {
        let mut to = trim::TrimOptions::default();
        to.voxel = opts.voxel;
        to.margin = opts.void_depth;
        let tr = trim::run(&mut v, &to)?;
        println!("  trim: {} brushes cut to the playable region +{:.0}u", tr.trimmed.len(), to.margin);
        for (id, n) in tr.trimmed.iter().take(20) {
            println!("    brush {id}: {n} cut(s)");
        }
    }
    let after = report::stats(&v);
    report::print_report(&rep);
    report::print_compare(&before, &after, "before", "after");
    if let Some(p) = a.val.get("report") {
        fs::write(p, report::report_text(&rep, &v)).map_err(|e| e.to_string())?;
        println!("report written to {p}");
    }
    if a.sw.contains("dry-run") {
        println!("dry run: nothing written ({removed} brushes would be removed)");
    } else {
        let out = a
            .val
            .get("o")
            .cloned()
            .unwrap_or_else(|| input.trim_end_matches(".vmf").to_string() + ".clean.vmf");
        fs::write(&out, v.to_text()).map_err(|e| e.to_string())?;
        println!("wrote {out} ({removed} brushes removed)");
    }
    Ok(())
}

fn cmd_compare(a: &Args) -> Result<(), String> {
    let (p1, p2) = (a.pos.get(1).ok_or("need two VMFs")?, a.pos.get(2).ok_or("need two VMFs")?);
    let (v1, v2) = (load(p1)?, load(p2)?);
    report::print_compare(&report::stats(&v1), &report::stats(&v2), "A", "B");
    Ok(())
}

fn cmd_split_skybox(a: &Args) -> Result<(), String> {
    let input = a.pos.get(1).ok_or("missing input VMF")?;
    let mut v = load(input)?;
    let stem = input.trim_end_matches(".vmf").to_string();
    match sky::split_skybox(&mut v, opts_from(a)?.voxel)? {
        None => println!("no sky_camera found; nothing to split"),
        Some(split) => {
            for w in &split.warnings {
                println!("warning: {w}");
            }
            let main_out = a.val.get("main").cloned().unwrap_or(format!("{stem}.main.vmf"));
            let sky_out = a.val.get("sky").cloned().unwrap_or(format!("{stem}_skybox.vmf"));
            fs::write(&main_out, v.to_text()).map_err(|e| e.to_string())?;
            fs::write(&sky_out, split.sky.to_text()).map_err(|e| e.to_string())?;
            println!(
                "moved {} brushes and {} entities (offset {:.0} {:.0} {:.0})\nmain:   {main_out}\nskybox: {sky_out}\n{}",
                split.moved_brushes, split.moved_entities, split.offset.x, split.offset.y, split.offset.z, sky::MANUAL_STEPS
            );
        }
    }
    Ok(())
}

fn cmd_probes(a: &Args) -> Result<(), String> {
    let input = a.pos.get(1).ok_or("missing input VMF")?;
    let mut v = load(input)?;
    let mut o = probes::ProbeOpts::default();
    if let Some(x) = a.val.get("probe-size") {
        o.tile = x.parse().map_err(|_| "--probe-size must be a number")?;
    }
    if let Some(x) = a.val.get("max-probes") {
        o.max_probes = x.parse().map_err(|_| "--max-probes must be an integer")?;
    }
    if let Some(x) = a.val.get("voxel") {
        o.voxel = x.parse().map_err(|_| "--voxel must be a number")?;
    }
    let plan = probes::plan(&v, &o)?;
    let txt = probes::describe(&plan);
    print!("{txt}");
    let stem = input.trim_end_matches(".vmf").to_string();
    fs::write(format!("{stem}.probes.txt"), &txt).map_err(|e| e.to_string())?;
    if !a.sw.contains("dry-run") {
        probes::insert(&mut v, &plan);
        let out = a.val.get("o").cloned().unwrap_or(format!("{stem}.probes.vmf"));
        fs::write(&out, v.to_text()).map_err(|e| e.to_string())?;
        println!("wrote {out}");
    }
    Ok(())
}

fn cmd_lighting(a: &Args) -> Result<(), String> {
    let input = a.pos.get(1).ok_or("missing input VMF")?;
    let mut v = load(input)?;
    let mut o = lighting::LightOpts::default();
    o.sky_material = a.val.get("sky-vmat").cloned();
    if let Some(x) = a.val.get("sun-scale") {
        o.sun_scale = x.parse().map_err(|_| "--sun-scale must be a number")?;
    }
    o.convert_fog = !a.sw.contains("no-fog");
    let log = lighting::convert(&mut v, &o);
    for l in &log {
        println!("{l}");
    }
    let stem = input.trim_end_matches(".vmf").to_string();
    fs::write(format!("{stem}.lighting.txt"), log.join("\n")).map_err(|e| e.to_string())?;
    if !a.sw.contains("dry-run") {
        let out = a.val.get("o").cloned().unwrap_or(format!("{stem}.lit.vmf"));
        fs::write(&out, v.to_text()).map_err(|e| e.to_string())?;
        println!("wrote {out}");
    }
    Ok(())
}

fn cmd_sky(a: &Args) -> Result<(), String> {
    let mut src = skyconv::Source::default();
    let mut skyname = a.val.get("skyname").cloned();
    if let Some(b) = a.val.get("bsp") {
        let bytes = fs::read(b).map_err(|e| format!("cannot read {b}: {e}"))?;
        let bsp = bsp::parse(&bytes)?;
        println!("BSP: {} embedded files", bsp.pak.len());
        if skyname.is_none() {
            skyname = bsp::skyname(&bsp.entities);
        }
        src.pak = bsp.pak;
    }
    if let Some(v) = a.val.get("vmf") {
        if skyname.is_none() {
            skyname = load(v)?.skyname();
        }
    }
    if let Some(dirs) = a.val.get("search") {
        src.dirs = dirs.lines().map(PathBuf::from).collect();
    }
    let skyname = skyname.ok_or("no sky name: pass --skyname, or --bsp/--vmf that has one")?;
    let out = PathBuf::from(a.val.get("out").cloned().unwrap_or_else(|| ".".into()));
    let mut o = skyconv::SkyOpts::default();
    if let Some(w) = a.val.get("width") {
        o.width = w.parse().map_err(|_| "--width must be an integer")?;
    }
    if let Some(y) = a.val.get("yaw") {
        o.yaw = y.parse().map_err(|_| "--yaw must be a number")?;
    }
    o.prefer_hdr = a.sw.contains("hdr");
    o.write_cross = !a.sw.contains("no-cross");
    let r = skyconv::convert(&src, &skyname, &out, &o)?;
    println!("{}", r.report);
    println!("{}", skyconv::USE_STEPS);
    Ok(())
}

fn cmd_import(a: &Args) -> Result<(), String> {
    let req = |k: &str| a.val.get(k).cloned().ok_or(format!("missing --{k}"));
    let input = match (a.val.get("vmf"), a.val.get("bsp")) {
        (Some(v), None) => pipeline::Input::Vmf(PathBuf::from(v)),
        (None, Some(b)) => pipeline::Input::Bsp(PathBuf::from(b)),
        _ => return Err("provide exactly one of --vmf or --bsp".into()),
    };
    let src = match &input {
        pipeline::Input::Vmf(p) | pipeline::Input::Bsp(p) => p.clone(),
    };
    let map = a.val.get("map").cloned().unwrap_or_else(|| {
        src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    });
    let addon = a.val.get("addon").cloned().unwrap_or_else(|| map.clone());
    pipeline::run_import(pipeline::ImportArgs {
        cs2game: PathBuf::from(req("cs2")?),
        s1game: PathBuf::from(req("s1")?),
        s1content: PathBuf::from(req("s1-content")?),
        addon,
        map,
        input,
        opts: opts_from(a)?,
        skip_clean: a.sw.contains("no-clean"),
        split_skybox: a.sw.contains("split-skybox"),
        config: a.val.get("config").map(PathBuf::from),
        trim: a.sw.contains("trim"),
        sky: !a.sw.contains("no-sky"),
        lighting: !a.sw.contains("no-lighting"),
        probes: !a.sw.contains("no-probes"),
        dry_run: a.sw.contains("dry-run"),
        no_import: a.sw.contains("no-import"),
        sun_scale: a.val.get("sun-scale").and_then(|x| x.parse().ok()).unwrap_or(0.01),
    })
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let a = parse_args(&raw);
    let res = match a.pos.first().map(|s| s.as_str()) {
        Some("clean") => cmd_clean(&a),
        Some("compare") => cmd_compare(&a),
        Some("sky") => cmd_sky(&a),
        Some("gui") => gui::serve(a.val.get("port").and_then(|p| p.parse().ok()).unwrap_or(8765)),
        Some("lighting") => cmd_lighting(&a),
        Some("probes") => cmd_probes(&a),
        Some("inspect") => a.pos.get(1).ok_or("missing input VMF".to_string()).and_then(|p| load(p)).map(|v| print!("{}{}", inspect::run(&v), inspect::box_stats(&v))),
        Some("import") => cmd_import(&a),
        Some("split-skybox") => cmd_split_skybox(&a),
        Some("init-config") => {
            let p = a.pos.get(1).cloned().unwrap_or_else(|| "tools.cfg".into());
            fs::write(&p, pipeline::DEFAULT_CONFIG).map_err(|e| e.to_string()).map(|_| println!("wrote {p}"))
        }
        None if raw.is_empty() => gui::serve(8765),
        _ => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
