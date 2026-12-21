// No console window when the double-clicked window app starts (Windows release builds only).
// Command-line use re-attaches to the parent terminal in `attach_parent_console`.
#![cfg_attr(all(windows, feature = "gui", not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod bsp;
mod clean;
mod decompile;
mod detail;
mod dispcut;
mod dmx;
mod fgd;
mod fixlogic;
mod fixmat;
mod fixmdl;
mod games;
mod geom;
#[cfg(feature = "gui")]
mod gui;
mod inspect;
mod ioprune;
mod job;
mod kv;
// KV3 reader/writer for the planned .pcf -> .vpcf conversion (see README, Limits); tested but not wired in yet
#[allow(dead_code)]
mod kv3;
mod lighting;
mod pipeline;
mod particles;
mod prefabs;
mod probefix;
mod probes;
mod progress;
mod report;
mod sanitize;
mod sky;
mod skyconv;
mod sounds;
#[cfg(test)]
mod testutil;
mod shrink;
mod trim;
mod nodrawdel;
mod viewdiff;
mod voidcut;
mod vmf;
mod vpk;
mod vtf;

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
                [--game auto|csgo|portal2|l4d2|portal]   (also read files from the installed Source 1 games)
                [--no-clean] [--trim] [--cull-faces] [--split-skybox] [--split-detail] [--delete-nodraw]
                [--no-sky] [--no-lighting] [--no-probes] [--no-edge-fade] [--keep-air-gaps] [--no-sounds] [--no-particles] [--particle-map particle_map.txt] [--sun-scale 0.01]
                [--tidy-prefabs | --move-sound-to-audio-prefab | --organize-prefabs] [--tidy-dust] [--prefab-routes routes.txt]
  cs2imp prefabs <maps/prefabs/<map> dir> --map <map> [--extended] [--prefab-routes routes.txt] [--dry-run] [--restore]
                                  move entities between the importer's per-map prefab .vmap files (backs up first; EXPERIMENTAL)
  cs2imp                          opens the window: drop a .bsp, get a CS2 addon project (same as `cs2imp gui`)
  cs2imp convert <map.bsp> [--name NAME] [--cs2 <CS2 dir>] [--s1 <source1 game dir>] [--game GAME] [--no-trim] [--no-tidy-prefabs] [--tidy-dust] [--split-detail] [--delete-nodraw]
                                  the same one-step conversion, from the command line (prefabs are tidied unless --no-tidy-prefabs)
                                  Materials, models and sounds are read from every installed Source 1 game (CS:GO, Portal 2,
                                  Left 4 Dead 2, Portal); the map's own game is searched first. GAME = auto (default; guessed
                                  from the map) | csgo | portal2 | l4d2 | portal
  cs2imp games [--steam <Steam or library folder>]
                                  list the Source 1 games found on this PC and the folders and packs cs2imp reads from each
                                  (CS2IMP_STEAM=<folder> does the same for convert, if Steam is not in its default place)
  cs2imp decompile <map.bsp> [-o map.vmf]   BSP -> VMF only (built in; no Java or bspsrc needed)
  cs2imp sky (--bsp <f.bsp> | --vmf <f.vmf> | --skyname <name>) [--search <dir>]... --out <addon content dir>
             [--width 4096] [--yaw 0] [--hdr] [--no-cross]
  cs2imp delnodraw <addon content dir> --map <map> [--dry-run] [--restore]   delete the faces that render nothing from the imported .vmap files (EXPERIMENTAL; backs up first)
  cs2imp voidcut <in.vmf> [-o out.vmf]      cut every brush at any angle down to what the playable air sees (needs a sealed map + spawns; the same step runs inside --trim)
  cs2imp voidfaces <in.vmf> [--at X,Y,Z [--radius 1500]]   list faces that are partly seen, partly in the void (use the console's getpos for --at)
  cs2imp probes <in.vmf> [-o out.vmf] [--rooms 8-12 | --rooms 10] [--max-room-size 0] [--margin 64]
                [--merge-threshold 0.3] [--fade-overlap 0.2 | --no-edge-fade] [--voxel 16] [--dry-run]    one light probe + cubemap volume per detected room
  cs2imp lighting <in.vmf> [-o out.vmf] [--sky-vmat materials/skybox/x.vmat] [--sun-scale 0.01] [--no-fog] [--dry-run]
  cs2imp inspect <in.vmf>
  cs2imp init-config [tools.cfg]

CLEAN OPTIONS:
  --no-tumors  --no-void  --no-buried     disable a pass
  --min-volume <f>      tumor volume threshold, units^3   (default 1.0)
  --min-thickness <f>   sliver thickness threshold         (default 0.1)
  --trim                clip brushes to the playable region: global box, then per-brush shrink/split, then hide unseen faces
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
    "o", "report", "min-volume", "min-thickness", "void-depth", "voxel", "cs2", "s1", "s1-content", "game", "steam",
    "addon", "map", "vmf", "bsp", "config", "main", "sky", "skyname", "search", "out", "width", "yaw", "probe-size", "max-probes", "rooms", "max-room-size", "margin", "wall-margin", "merge-threshold", "fade-overlap", "sky-vmat", "sun-scale", "name", "particle-map", "prefab-routes", "at", "radius",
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
    let t = std::time::Instant::now();
    let rep = clean::analyze(&v, &opts);
    let removed = clean::apply(&mut v, &rep);
    println!("  analysis: {:.1}s", t.elapsed().as_secs_f64());
    if a.sw.contains("trim") {
        let t = std::time::Instant::now();
        let mut to = trim::TrimOptions::default();
        to.voxel = opts.voxel;
        to.margin = opts.void_depth;
        let tr = trim::run(&mut v, &to)?;
        println!("  trim: {} brushes cut to the playable region +{:.0}u ({:.1}s)", tr.trimmed.len(), to.margin, t.elapsed().as_secs_f64());
        for (id, n) in tr.trimmed.iter().take(20) {
            println!("    brush {id}: {n} cut(s)");
        }
        let so = shrink::ShrinkOptions { voxel: opts.voxel, ..Default::default() };
        let t = std::time::Instant::now();
        let sr = shrink::run(&mut v, &so)?;
        println!("  shrink: {} of {} brushes cut down to what the playable space sees ({:.1}s)", sr.shrunk.len(), sr.brushes_seen, t.elapsed().as_secs_f64());
        for (id, pieces, cuts) in sr.shrunk.iter().take(20) {
            println!("    brush {id}: {pieces} piece(s), {cuts} cut(s)");
        }
        let t = std::time::Instant::now();
        match voidcut::run(&mut v, &voidcut::VoidCutOptions { voxel: opts.voxel, ..Default::default() }) {
            Ok(r) => println!("  voidcut: {} brushes cut at any angle, {} split along the seen/void boundary (+{} pieces, {} faces unresolved), {} void-only faces set to nodraw, {} void pieces and {} terrain quarters/tiles deleted ({} tiles cut in quarters); void-facing area {:.0} -> {:.0}; {:.1}s", r.brushes_cut.len(), r.brushes_split, r.pieces_added, r.unresolved_faces, r.faces_nodrawn, r.pieces_removed, r.displacements_removed, r.displacements_split, r.void_area_before, r.void_area_after, t.elapsed().as_secs_f64()),
            Err(e) => println!("  voidcut skipped: {e}"),
        }
        let t = std::time::Instant::now();
        let r = clean::cull_faces(&mut v, opts.voxel.min(4.0))?;
        println!("  face cull: {} hidden faces set to nodraw, {} fully hidden brushes removed (voxel {}, {:.1}s)", r.faces, r.removed, r.voxel, t.elapsed().as_secs_f64());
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

/// `--rooms 10` = exactly 10 rooms; `--rooms 8-12` = anything from 8 to 12.
fn parse_rooms(x: &str) -> Result<(usize, usize), String> {
    let bad = || "--rooms must be N or MIN-MAX, e.g. 10 or 8-12".to_string();
    let (lo, hi) = match x.split_once('-') {
        Some((lo, hi)) => (lo.trim().parse().map_err(|_| bad())?, hi.trim().parse().map_err(|_| bad())?),
        None => {
            let n: usize = x.trim().parse().map_err(|_| bad())?;
            (n, n)
        }
    };
    if lo == 0 || lo > hi {
        return Err(bad());
    }
    Ok((lo, hi))
}

fn cmd_probes(a: &Args) -> Result<(), String> {
    let input = a.pos.get(1).ok_or("missing input VMF")?;
    let mut v = load(input)?;
    let mut o = probes::ProbeOpts::default();
    // --probe-size / --max-probes are the old names of --max-room-size / the room cap
    if let Some(x) = a.val.get("max-room-size").or(a.val.get("probe-size")) {
        o.max_room_size = x.parse().map_err(|_| "--max-room-size must be a number (0 = no limit)")?;
    }
    if let Some(x) = a.val.get("max-probes") {
        o.max_rooms = x.parse().map_err(|_| "--max-probes must be an integer")?;
    }
    if a.sw.contains("no-edge-fade") {
        o.fade_overlap = 0.0;
    }
    if let Some(x) = a.val.get("fade-overlap") {
        o.fade_overlap = x.parse().map_err(|_| "--fade-overlap must be a number between 0 and 1 (0 = off)")?;
    }
    if let Some(x) = a.val.get("wall-margin") {
        o.wall_margin = x.parse().map_err(|_| "--wall-margin must be a number")?;
    }
    if let Some(x) = a.val.get("margin") {
        o.margin = x.parse().map_err(|_| "--margin must be a number")?;
    }
    if let Some(x) = a.val.get("merge-threshold") {
        o.merge_threshold = x.parse().map_err(|_| "--merge-threshold must be a number between 0 and 1")?;
    }
    if let Some(x) = a.val.get("rooms") {
        let (lo, hi) = parse_rooms(x)?;
        o.min_rooms = lo;
        o.max_rooms = hi;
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
    // `--game` opts in to reading files from the installed Source 1 games (CS:GO, Portal, Portal 2, Left 4 Dead 2);
    // without it `import` uses only the --s1 folder, as before.
    let reporter = progress::Reporter::console();
    let games = match a.val.get("game") {
        Some(g) => {
            let parsed = match &input {
                pipeline::Input::Bsp(p) => fs::read(p).ok().and_then(|b| bsp::parse(&b).ok()),
                pipeline::Input::Vmf(_) => None,
            };
            job::game_layers(Some(g), &None, parsed.as_ref(), &reporter)?
        }
        None => vec![],
    };
    pipeline::run_import(pipeline::ImportArgs {
        cs2game: PathBuf::from(req("cs2")?),
        s1game: PathBuf::from(req("s1")?),
        s1src: None,
        games,
        s1content: PathBuf::from(req("s1-content")?),
        addon,
        map,
        input,
        opts: opts_from(a)?,
        skip_clean: a.sw.contains("no-clean"),
        split_skybox: a.sw.contains("split-skybox"),
        split_detail: a.sw.contains("split-detail"),
        delete_nodraw: a.sw.contains("delete-nodraw"),
        config: a.val.get("config").map(PathBuf::from),
        trim: a.sw.contains("trim"),
        sky: !a.sw.contains("no-sky"),
        lighting: !a.sw.contains("no-lighting"),
        probes: !a.sw.contains("no-probes"),
        air_gap_cull: !a.sw.contains("keep-air-gaps"),
        edge_fade: !a.sw.contains("no-edge-fade"),
        sounds: !a.sw.contains("no-sounds"),
        particles: !a.sw.contains("no-particles"),
        particle_map: a.val.get("particle-map").map(PathBuf::from),
        tidy: tidy_from_switches(a, false),
        prefab_routes: a.val.get("prefab-routes").map(PathBuf::from),
        dry_run: a.sw.contains("dry-run"),
        no_import: a.sw.contains("no-import"),
        sun_scale: a.val.get("sun-scale").and_then(|x| x.parse().ok()).unwrap_or(0.01),
        say: reporter,
    })
}

/// Which entity kinds to sort into prefabs. `--tidy-prefabs` / `--organize-prefabs` = sounds, omni lights, sky/fog and
/// probes; `--move-sound-to-audio-prefab` = sounds only; `--tidy-dust` adds func_dustcloud. `convert` tidies by default
/// (`--no-tidy-prefabs` turns it off); `import` only when asked.
fn tidy_from_switches(a: &Args, by_default: bool) -> prefabs::Tidy {
    let mut t = prefabs::Tidy::default();
    if a.sw.contains("tidy-prefabs") || a.sw.contains("organize-prefabs") || (by_default && !a.sw.contains("no-tidy-prefabs")) {
        t = prefabs::Tidy::standard();
    }
    if a.sw.contains("move-sound-to-audio-prefab") {
        t.sounds = true;
    }
    if a.sw.contains("tidy-dust") {
        t.dust = true;
    }
    t
}

/// `cs2imp delnodraw <addon content dir> --map <map> [--dry-run] [--restore]`
fn cmd_delnodraw(a: &Args) -> Result<(), String> {
    let dir = PathBuf::from(a.pos.get(1).ok_or("missing the addon content folder: cs2imp delnodraw <.../content/csgo_addons/<addon>> --map <map>")?);
    let map = a.val.get("map").cloned().ok_or("--map <map name> is required")?;
    if a.sw.contains("restore") {
        for d in [dir.join("maps"), prefabs::prefab_dir(&dir, &map)] {
            if d.is_dir() {
                for l in prefabs::restore(&d)? {
                    println!("{l}");
                }
            }
        }
        return Ok(());
    }
    let out = nodrawdel::delete_nodraw_addon(&dir, &map, a.sw.contains("dry-run"))?;
    for l in &out.log {
        println!("{l}");
    }
    println!("{} file(s) rewritten", out.files_changed.len());
    Ok(())
}

/// `cs2imp viewdiff <original.vmf> <cleaned.vmf> -o out.json`: data for a 3D "what was removed" viewer.
fn cmd_viewdiff(a: &Args) -> Result<(), String> {
    let rd = |i: usize| -> Result<vmf::Vmf, String> {
        vmf::Vmf::parse(&fs::read_to_string(a.pos.get(i).ok_or("usage: cs2imp viewdiff <original.vmf> <cleaned.vmf> -o out.json")?).map_err(|e| e.to_string())?)
    };
    let j = viewdiff::export(&rd(1)?, &rd(2)?, 8.0)?;
    fs::write(a.val.get("o").ok_or("-o out.json is required")?, j).map_err(|e| e.to_string())
}

/// `cs2imp probe <in.vmf> --at "x,y,z;x,y,z"`: what the flood fill says about points (air / solid / void).
/// `cs2imp holes <original.vmf> <cleaned.vmf>`: visible surface of the original that the result no longer covers.
fn cmd_holes(a: &Args) -> Result<(), String> {
    let rd = |i: usize| -> Result<vmf::Vmf, String> { vmf::Vmf::parse(&fs::read_to_string(a.pos.get(i).ok_or("usage: cs2imp holes <original.vmf> <cleaned.vmf>")?).map_err(|e| e.to_string())?) };
    let lost = viewdiff::lost_visible(&rd(1)?, &rd(2)?, 8.0)?;
    let total: f64 = lost.iter().map(|l| l.samples as f64 * l.step * l.step).sum();
    println!("{} faces lost visible area, about {:.0} u^2 in total", lost.len(), total);
    for l in lost.iter().take(30) {
        println!("brush {} side {} {:<40} ~{:>8.0} u^2 lost ({} samples) around ({:.0} {:.0} {:.0}) n=({:.2} {:.2} {:.2})", l.brush, l.side, l.material, l.samples as f64 * l.step * l.step, l.samples, l.centroid.x, l.centroid.y, l.centroid.z, l.normal.x, l.normal.y, l.normal.z);
    }
    Ok(())
}

fn cmd_probe(a: &Args) -> Result<(), String> {
    let v = vmf::Vmf::parse(&fs::read_to_string(a.pos.get(1).ok_or("missing vmf")?).map_err(|e| e.to_string())?)?;
    let pts: Vec<geom::V3> = a
        .val
        .get("at")
        .ok_or("--at \"x,y,z;x,y,z\" is required")?
        .split(';')
        .filter_map(|t| {
            let c: Vec<f64> = t.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            (c.len() == 3).then(|| geom::v3(c[0], c[1], c[2]))
        })
        .collect();
    for (p, k) in pts.iter().zip(voidcut::probe(&v, 8.0, &pts)?) {
        println!("({:.0} {:.0} {:.0}) {k}", p.x, p.y, p.z);
        if a.sw.contains("brushes") {
            for l in voidcut::brushes_at(&v, *p, 2.0) {
                println!("    {l}");
            }
        }
    }
    Ok(())
}

fn cmd_voidcut(a: &Args) -> Result<(), String> {
    let inp = a.pos.get(1).ok_or("missing vmf")?;
    let mut v = vmf::Vmf::parse(&std::fs::read_to_string(inp).map_err(|e| e.to_string())?)?;
    let r = voidcut::run(&mut v, &voidcut::VoidCutOptions::default())?;
    println!("{} brushes cut ({} planes), {} brushes split into {} extra pieces ({} faces no plane could separate), {} void-only faces set to nodraw, {} void pieces and {} terrain quarters/tiles deleted ({} tiles cut in quarters); void-facing face area {:.0} -> {:.0}; air-facing samples {} -> {}", r.brushes_cut.len(), r.planes, r.brushes_split, r.pieces_added, r.unresolved_faces, r.faces_nodrawn, r.pieces_removed, r.displacements_removed, r.displacements_split, r.void_area_before, r.void_area_after, r.seen_samples_before, r.seen_samples_after);
    if let Some(o) = a.val.get("o") {
        std::fs::write(o, v.to_text()).map_err(|e| e.to_string())?;
        println!("wrote {o}");
    }
    Ok(())
}

fn cmd_voidfaces(a: &Args) -> Result<(), String> {
    let v = vmf::Vmf::parse(&std::fs::read_to_string(a.pos.get(1).ok_or("missing vmf")?).map_err(|e| e.to_string())?)?;
    let mut r = voidcut::report(&v, 8.0)?;
    let (all_void, all_area): (usize, f64) = r.iter().filter(|f| f.void_frac >= 0.995).fold((0, 0.0), |(n, a), f| (n + 1, a + f.area));
    println!("{all_void} faces are entirely in front of void (total area {all_area:.0}) and still textured");
    r.retain(|f| f.void_frac > 0.005 && f.void_frac < 0.995 && f.amax.x > -1e8);
    // --at "x y z" [--radius R]: only faces whose seen or void part is near that point (use the console's `getpos`)
    if let Some(at) = a.val.get("at") {
        let c: Vec<f64> = at.split(|ch: char| ch.is_whitespace() || ch == ',').filter_map(|x| x.parse().ok()).collect();
        if c.len() < 3 {
            return Err("--at needs three numbers: X,Y,Z (the console's getpos shows them)".into());
        }
        let p = geom::v3(c[0], c[1], c[2]);
        let rad: f64 = a.val.get("radius").and_then(|x| x.parse().ok()).unwrap_or(1500.0);
        let near = |lo: geom::V3, hi: geom::V3| {
            let q = geom::v3(p.x.clamp(lo.x, hi.x), p.y.clamp(lo.y, hi.y), p.z.clamp(lo.z, hi.z));
            (q - p).len() <= rad
        };
        r.retain(|f| near(f.amin, f.amax) || near(f.vmin, f.vmax));
    }
    r.sort_by(|x, y| (y.area * y.void_frac).partial_cmp(&(x.area * x.void_frac)).unwrap());
    println!("{} faces partly in view, partly in the void", r.len());
    for f in r.iter().take(25) {
        println!("brush {} side {} {:<34} area {:>8.0} void {:>3.0}% n=({:.2} {:.2} {:.2})\n    void part {:.0} {:.0} {:.0} .. {:.0} {:.0} {:.0}\n    seen part {:.0} {:.0} {:.0} .. {:.0} {:.0} {:.0}", f.brush, f.side, f.material, f.area, f.void_frac * 100.0, f.normal.x, f.normal.y, f.normal.z, f.vmin.x, f.vmin.y, f.vmin.z, f.vmax.x, f.vmax.y, f.vmax.z, f.amin.x, f.amin.y, f.amin.z, f.amax.x, f.amax.y, f.amax.z);
    }
    Ok(())
}

fn cmd_prefabs(a: &Args) -> Result<(), String> {
    let dir = PathBuf::from(a.pos.get(1).ok_or("missing the folder with the prefab .vmap files: cs2imp prefabs <maps/prefabs/<map>> --map <map>")?);
    if a.sw.contains("restore") {
        for l in prefabs::restore(&dir)? {
            println!("{l}");
        }
        return Ok(());
    }
    let map = a.val.get("map").cloned().ok_or("--map <map name> is required")?;
    let text = match a.val.get("prefab-routes") {
        Some(p) => fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?,
        None => prefabs::DEFAULT_ROUTES.to_string(),
    };
    let routes = prefabs::Routes::parse(&text)?.only(true, a.sw.contains("extended"));
    let o = prefabs::organize(&dir, &map, &routes, a.sw.contains("dry-run"))?;
    for l in &o.log {
        println!("{l}");
    }
    println!("{} entities moved", o.moved);
    Ok(())
}

fn cmd_convert(a: &Args) -> Result<(), String> {
    let bsp = PathBuf::from(a.pos.get(1).ok_or("missing the .bsp file: cs2imp convert <map.bsp>")?);
    let stem = bsp.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let out = job::convert(
        job::Request {
            name: a.val.get("name").cloned().unwrap_or(stem),
            cs2: a.val.get("cs2").map(PathBuf::from),
            s1: a.val.get("s1").map(PathBuf::from),
            game: a.val.get("game").cloned(),
            trim: !a.sw.contains("no-trim"),
            probes: !a.sw.contains("no-probes"),
            air_gap_cull: !a.sw.contains("keep-air-gaps"),
            edge_fade: !a.sw.contains("no-edge-fade"),
            tidy: tidy_from_switches(a, true),
            split_detail: a.sw.contains("split-detail"),
            delete_nodraw: a.sw.contains("delete-nodraw"),
            bsp,
        },
        progress::Reporter::console(),
    )?;
    println!(
        "{}: {}",
        if out.imported { "Done. CS2 addon project" } else { "Done. Prepared map (Valve's importer was not available)" },
        out.addon_dir.display()
    );
    Ok(())
}

/// `cs2imp games`: what was found, and exactly what will be read from it.
fn cmd_games(a: &Args) -> Result<(), String> {
    if let Some(d) = a.val.get("steam") {
        std::env::set_var("CS2IMP_STEAM", d);
    }
    let mut shown: Vec<PathBuf> = vec![];
    println!("Steam folders searched:");
    for r in job::steam_roots() {
        if shown.contains(&r) {
            continue;
        }
        println!("  {}{}", r.display(), if r.join("steamapps").is_dir() { "" } else { "  (no steamapps folder)" });
        shown.push(r);
    }
    let found = job::detect().games;
    println!();
    for g in &found {
        for l in g.describe() {
            println!("{l}");
        }
        println!();
    }
    for d in games::GAMES {
        if !found.iter().any(|g| g.def.id == d.id) {
            println!("{}: not found", d.name);
        }
    }
    if found.is_empty() {
        println!("\nNo supported game found. If Steam is installed somewhere else, pass --steam <folder> (or set CS2IMP_STEAM).");
    }
    Ok(())
}

fn cmd_decompile(a: &Args) -> Result<(), String> {
    let input = a.pos.get(1).ok_or("missing the .bsp file: cs2imp decompile <map.bsp>")?;
    let bytes = fs::read(input).map_err(|e| format!("cannot read {input}: {e}"))?;
    let stem = PathBuf::from(input).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let d = decompile::decompile(&bytes, &stem)?;
    let out = a.val.get("o").cloned().unwrap_or_else(|| input.trim_end_matches(".bsp").to_string() + ".vmf");
    fs::write(&out, &d.vmf).map_err(|e| format!("cannot write {out}: {e}"))?;
    println!(
        "wrote {out}: {} brushes ({} displacements), {} entities, {} static props",
        d.stats.solids, d.stats.displacements, d.stats.entities, d.stats.props
    );
    for n in &d.notes {
        println!("note: {n}");
    }
    Ok(())
}

#[cfg(feature = "gui")]
fn launch_gui() -> Result<(), String> {
    gui::run()
}

#[cfg(not(feature = "gui"))]
fn launch_gui() -> Result<(), String> {
    Err("this build was made without the window. Use `cs2imp convert <map.bsp>`, or rebuild with default features.".into())
}

/// The release build is a Windows GUI-subsystem program (so double-clicking shows no console). When it is
/// run from a terminal with arguments, hook up to that terminal so normal output still appears.
#[cfg(all(windows, feature = "gui", not(debug_assertions)))]
fn attach_parent_console() {
    use std::os::windows::io::IntoRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn SetStdHandle(std_handle: u32, handle: *mut core::ffi::c_void) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4; // (DWORD)-12
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        if let Ok(f) = fs::OpenOptions::new().write(true).open("CONOUT$") {
            SetStdHandle(STD_OUTPUT_HANDLE, f.into_raw_handle() as *mut _);
        }
        if let Ok(f) = fs::OpenOptions::new().write(true).open("CONOUT$") {
            SetStdHandle(STD_ERROR_HANDLE, f.into_raw_handle() as *mut _);
        }
    }
}

#[cfg(not(all(windows, feature = "gui", not(debug_assertions))))]
fn attach_parent_console() {}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if !raw.is_empty() {
        attach_parent_console();
    }
    let a = parse_args(&raw);
    let res = match a.pos.first().map(|s| s.as_str()) {
        Some("clean") => cmd_clean(&a),
        Some("compare") => cmd_compare(&a),
        Some("sky") => cmd_sky(&a),
        Some("gui") => launch_gui(),
        Some("convert") => cmd_convert(&a),
        Some("games") => cmd_games(&a),
        Some("voidfaces") => cmd_voidfaces(&a),
        Some("voidcut") => cmd_voidcut(&a),
        Some("viewdiff") => cmd_viewdiff(&a),
        Some("probe") => cmd_probe(&a),
        Some("holes") => cmd_holes(&a),
        Some("delnodraw") => cmd_delnodraw(&a),
        Some("prefabs") => cmd_prefabs(&a),
        Some("decompile") => cmd_decompile(&a),
        Some("lighting") => cmd_lighting(&a),
        Some("probes") => cmd_probes(&a),
        Some("inspect") => a.pos.get(1).ok_or("missing input VMF".to_string()).and_then(|p| load(p)).map(|v| print!("{}{}", inspect::run(&v), inspect::box_stats(&v))),
        Some("import") => cmd_import(&a),
        Some("split-skybox") => cmd_split_skybox(&a),
        Some("init-config") => {
            let p = a.pos.get(1).cloned().unwrap_or_else(|| "tools.cfg".into());
            fs::write(&p, pipeline::DEFAULT_CONFIG).map_err(|e| e.to_string()).map(|_| println!("wrote {p}"))
        }
        None if raw.is_empty() && cfg!(feature = "gui") => launch_gui(),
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
