//! `cs2imp gui`: drop a .bsp, get a Source 2 addon. A tiny local web server (127.0.0.1 only) that
//! uploads the BSP to a work folder and runs this same executable's `import` command on it.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

const PAGE: &str = include_str!("gui.html");
const MAX_UPLOAD: usize = 1 << 30;

#[derive(Default)]
struct Job {
    running: bool,
    finished: bool,
    ok: bool,
    out: String,
    log: String,
}

fn job() -> &'static Arc<Mutex<Job>> {
    static J: OnceLock<Arc<Mutex<Job>>> = OnceLock::new();
    J.get_or_init(|| Arc::new(Mutex::new(Job::default())))
}

fn token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u64(std::process::id() as u64);
    format!("{:016x}", h.finish())
}

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| PathBuf::from("."))
}

/// Folder for temporary files. Valve's importer cannot handle spaces in the Source 1 content path.
fn work_dir() -> PathBuf {
    let d = exe_dir().join("cs2imp_work");
    if !d.to_string_lossy().contains(' ') {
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
            for l in t.lines() {
                let parts: Vec<&str> = l.split('"').collect();
                if parts.len() >= 4 && parts[1] == "path" {
                    extra.push(PathBuf::from(parts[3].replace("\\\\", "/")));
                }
            }
        }
    }
    v.extend(extra);
    v
}

fn find_cs2() -> Option<PathBuf> {
    steam_roots().into_iter().map(|r| r.join("steamapps/common/Counter-Strike Global Offensive")).find(|p| p.join("game/bin").is_dir())
}

fn find_s1(cs2: &Option<PathBuf>) -> Option<PathBuf> {
    let c = cs2.as_ref()?;
    [c.join("csgo"), c.join("csgo_legacy")].into_iter().find(|p| p.join("gameinfo.txt").exists())
}

/// A decompile command template for whatever bspsrc build is sitting next to us.
fn find_bspsrc() -> Option<String> {
    let ed = exe_dir();
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut roots = vec![];
    for b in [ed, cwd] {
        for s in ["", "bspsrc", "tools", "tools/bspsrc"] {
            roots.push(b.join(s));
        }
    }
    for r in roots {
        let jar = r.join("bspsrc.jar");
        if jar.exists() {
            let bundled = r.join(if cfg!(windows) { "bin/java.exe" } else { "bin/java" });
            let java = if bundled.exists() { bundled.to_string_lossy().replace('\\', "/") } else { "java".to_string() };
            return Some(format!("\"{java}\" -jar \"{}\" \"{{bsp}}\" -o \"{{vmf}}\"", jar.to_string_lossy().replace('\\', "/")));
        }
        let exe = r.join("bspsrc.exe");
        if exe.exists() {
            return Some(format!("\"{}\" \"{{bsp}}\" -o \"{{vmf}}\"", exe.to_string_lossy().replace('\\', "/")));
        }
    }
    None
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body.as_bytes());
}

fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c.to_ascii_lowercase() } else { '_' }).collect();
    if n.is_empty() { "map".into() } else { n }
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).to_string()
}

struct Req {
    first: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_req(s: &mut TcpStream) -> Option<Req> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 65536];
    let he = loop {
        let n = s.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > 1 << 20 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..he]).to_string();
    let mut lines = head.lines();
    let first = lines.next()?.to_string();
    let headers: HashMap<String, String> = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))).collect();
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_UPLOAD {
        return None;
    }
    let mut body = buf[he..].to_vec();
    while body.len() < len {
        let n = s.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    Some(Req { first, headers, body })
}

fn append(log: &Arc<Mutex<Job>>, line: &str) {
    let mut j = log.lock().unwrap();
    j.log.push_str(line);
    j.log.push('\n');
}

fn run_conversion(bsp_path: PathBuf, name: String, cs2: Option<PathBuf>, s1: Option<PathBuf>, trim: bool) {
    let j = job().clone();
    let work = work_dir();
    let result: Result<String, String> = (|| {
        let bytes = fs::read(&bsp_path).map_err(|e| e.to_string())?;
        let bsp = crate::bsp::parse(&bytes)?;
        let decompile = find_bspsrc().ok_or("bspsrc was not found. Put bspsrc.jar (or bspsrc.exe) in a folder named 'bspsrc' next to cs2imp. Download: https://github.com/ata4/bspsrc/releases")?;
        fs::write(work.join("tools.cfg"), format!("decompile = {decompile}\ndecompile_ok = 0\n")).map_err(|e| e.to_string())?;

        // Source 1 side: use the real game folder if we have one, else a stub filled with the BSP's own files.
        let s1dir = match s1 {
            Some(p) => p,
            None => {
                let d = work.join("s1game");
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
                fs::write(d.join("gameinfo.txt"), "\"GameInfo\"\n{\n\tgame \"csgo\"\n\tFileSystem\n\t{\n\t\tSteamAppId 730\n\t\tSearchPaths\n\t\t{\n\t\t\tgame |gameinfo_path|.\n\t\t}\n\t}\n}\n").map_err(|e| e.to_string())?;
                append(&j, &format!("(no Source 1 game folder found: using the {} files embedded in the BSP)", bsp.pak.len()));
                d
            }
        };
        let can_import = cs2.as_ref().map_or(false, |c| c.join("game/bin/win64/source1import.exe").exists());
        let cs2dir = cs2.clone().unwrap_or_else(|| work.join("prepared"));
        let addon_dir = cs2dir.join("content/csgo_addons").join(&name);

        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.arg("import")
            .args(["--cs2", &cs2dir.to_string_lossy()])
            .args(["--s1", &s1dir.to_string_lossy()])
            .args(["--s1-content", &work.join("s1content").to_string_lossy()])
            .args(["--bsp", &bsp_path.to_string_lossy()])
            .args(["--addon", &name, "--map", &name])
            .args(["--config", &work.join("tools.cfg").to_string_lossy()]);
        if trim {
            cmd.arg("--trim");
        }
        if !can_import {
            cmd.arg("--no-import");
            append(&j, "(Valve's importer not found: preparing everything except the final import step)");
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let (so, se) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let j2 = j.clone();
        let t = std::thread::spawn(move || {
            for l in BufReader::new(se).lines().flatten() {
                append(&j2, &l);
            }
        });
        for l in BufReader::new(so).lines().flatten() {
            append(&j, &l);
        }
        let _ = t.join();
        let st = child.wait().map_err(|e| e.to_string())?;
        if !st.success() {
            return Err(format!("conversion failed ({st}); see the log"));
        }
        Ok(if can_import { addon_dir.to_string_lossy().to_string() } else { format!("{} (importer step skipped)", addon_dir.to_string_lossy()) })
    })();
    let mut g = j.lock().unwrap();
    g.running = false;
    g.finished = true;
    match result {
        Ok(o) => {
            g.ok = true;
            g.out = o;
        }
        Err(e) => {
            g.ok = false;
            g.log.push_str(&format!("ERROR: {e}\n"));
        }
    }
}

fn handle(mut s: TcpStream, tok: &str) {
    let Some(req) = read_req(&mut s) else { return };
    let path = req.first.split_whitespace().nth(1).unwrap_or("/").to_string();
    let is_get = req.first.starts_with("GET");
    if is_get && path.split('?').next() == Some("/") {
        return respond(&mut s, "200 OK", "text/html", &PAGE.replace("__TOKEN__", tok));
    }
    if req.headers.get("x-token").map(|t| t.as_str()) != Some(tok) {
        return respond(&mut s, "403 Forbidden", "text/plain", "bad token");
    }
    if is_get && path.starts_with("/defaults") {
        let cs2 = find_cs2();
        let s1 = find_s1(&cs2);
        let body = format!(
            "cs2={}\ns1={}\nbspsrc={}\nimporter={}\n",
            cs2.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
            s1.map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
            if find_bspsrc().is_some() { "ok" } else { "missing" },
            if cs2.as_ref().map_or(false, |c| c.join("game/bin/win64/source1import.exe").exists()) { "ok" } else { "missing" }
        );
        return respond(&mut s, "200 OK", "text/plain", &body);
    }
    if is_get && path.starts_with("/status") {
        let j = job().lock().unwrap();
        let state = if j.running { "RUNNING" } else if j.finished { if j.ok { "DONE" } else { "FAILED" } } else { "IDLE" };
        return respond(&mut s, "200 OK", "text/plain", &format!("{state}\n{}\n{}", j.out, j.log));
    }
    if req.first.starts_with("POST /convert") {
        {
            let mut j = job().lock().unwrap();
            if j.running {
                return respond(&mut s, "409 Conflict", "text/plain", "a conversion is already running");
            }
            *j = Job { running: true, ..Default::default() };
        }
        let h = |k: &str| req.headers.get(k).map(|v| pct_decode(v)).unwrap_or_default();
        let name = safe_name(Path::new(&h("x-name")).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default().as_str());
        let work = work_dir();
        let _ = fs::create_dir_all(&work);
        let bsp_path = work.join(format!("{name}.bsp"));
        if let Err(e) = fs::write(&bsp_path, &req.body) {
            job().lock().unwrap().running = false;
            return respond(&mut s, "500 Internal Server Error", "text/plain", &format!("cannot save upload: {e}"));
        }
        let opt = |v: String| if v.trim().is_empty() { None } else { Some(PathBuf::from(v.trim())) };
        let (cs2, s1) = (opt(h("x-cs2")).or_else(find_cs2), opt(h("x-s1")));
        let s1 = s1.or_else(|| find_s1(&cs2));
        let trim = h("x-trim") == "1";
        std::thread::spawn(move || run_conversion(bsp_path, name, cs2, s1, trim));
        return respond(&mut s, "200 OK", "text/plain", "started");
    }
    respond(&mut s, "404 Not Found", "text/plain", "not found");
}

pub fn serve(port: u16) -> Result<(), String> {
    let l = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
    let tok = token();
    let url = format!("http://127.0.0.1:{port}/");
    println!("cs2imp is running at {url}  (close this window to stop)");
    let opener: (&str, Vec<&str>) = if cfg!(target_os = "windows") { ("cmd", vec!["/C", "start", "", url.as_str()]) } else if cfg!(target_os = "macos") { ("open", vec![url.as_str()]) } else { ("xdg-open", vec![url.as_str()]) };
    let _ = Command::new(opener.0).args(opener.1).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    for c in l.incoming().flatten() {
        let t = tok.clone();
        std::thread::spawn(move || handle(c, &t));
    }
    Ok(())
}
