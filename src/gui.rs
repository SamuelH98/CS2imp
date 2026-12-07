//! The cs2imp window: drop a .bsp, press Convert, get a CS2 addon project.
//! A native window (egui via eframe) on Windows, macOS and Linux. No browser, no local web server.
//! Logs are not shown while it works; they are saved to a file and only revealed if something fails.

use crate::job::{self, Detected, Outcome, Request};
use crate::progress::{Event, Reporter};
use eframe::egui;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Default)]
struct Shared {
    running: bool,
    step: u8,
    of: u8,
    label: String,
    log: Vec<String>,
    result: Option<Result<Outcome, String>>,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What one frame needs, copied out so the lock is never held while drawing.
#[derive(Default)]
struct Snap {
    running: bool,
    step: u8,
    of: u8,
    label: String,
    log: Vec<String>,
    result: Option<Result<Outcome, String>>,
}

struct App {
    bsp: Option<PathBuf>,
    name: String,
    trim: bool,
    det: Detected,
    notice: Option<String>,
    shared: Arc<Mutex<Shared>>,
}

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([580.0, 540.0])
            .with_min_inner_size([480.0, 440.0])
            .with_title("cs2imp - Source 1 to CS2")
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("cs2imp", options, Box::new(|_cc| Ok(Box::new(App::new())))).map_err(|e| e.to_string())
}

fn is_bsp(p: &Path) -> bool {
    p.extension().map_or(false, |e| e.eq_ignore_ascii_case("bsp"))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

impl App {
    fn new() -> Self {
        App { bsp: None, name: String::new(), trim: false, det: job::detect(), notice: None, shared: Arc::new(Mutex::new(Shared::default())) }
    }

    fn snapshot(&self) -> Snap {
        let s = lock(&self.shared);
        let failed = matches!(s.result, Some(Err(_)));
        Snap {
            running: s.running,
            step: s.step,
            of: s.of,
            label: s.label.clone(),
            // only copy the log when it can actually be shown
            log: if failed { s.log.clone() } else { Vec::new() },
            result: s.result.clone(),
        }
    }

    fn load(&mut self, p: PathBuf) {
        self.name = job::safe_name(&p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        self.bsp = Some(p);
        self.notice = None;
        *lock(&self.shared) = Shared::default();
    }

    fn start(&mut self, ctx: &egui::Context) {
        let Some(bsp) = self.bsp.clone() else { return };
        *lock(&self.shared) = Shared { running: true, step: 0, of: 5, label: "Starting".into(), ..Default::default() };
        let req = Request { bsp, name: self.name.clone(), cs2: self.det.cs2.clone(), s1: self.det.s1.clone(), trim: self.trim };

        let (sh, c) = (self.shared.clone(), ctx.clone());
        let say = Reporter::with(move |e| {
            {
                let mut s = lock(&sh);
                match e {
                    Event::Step { n, of, label } => {
                        s.step = n;
                        s.of = of;
                        s.label = label;
                    }
                    Event::Line(l) => s.log.push(l),
                }
            }
            c.request_repaint();
        });

        let (sh, c) = (self.shared.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(AssertUnwindSafe(|| job::convert(req, say)))
                .unwrap_or_else(|_| Err("Something unexpected went wrong while converting this map.".to_string()));
            let mut s = lock(&sh);
            // Keep the full log on disk for troubleshooting; the window stays quiet.
            let _ = std::fs::write(job::work_dir().join("last_run.log"), s.log.join("\n"));
            s.running = false;
            s.result = Some(res);
            drop(s);
            c.request_repaint();
        });
    }

    fn choose_cs2(&mut self) {
        let Some(p) = rfd::FileDialog::new().set_title("Choose your Counter-Strike Global Offensive folder (the one that contains game and content)").pick_folder() else {
            return;
        };
        if p.join("game").is_dir() && p.join("content").is_dir() {
            self.det = job::detect_in(Some(p));
            self.notice = None;
        } else {
            self.notice = Some("That folder doesn't look like the Counter-Strike Global Offensive folder. It should contain 'game' and 'content'.".into());
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, snap: &Snap, hovering: bool) {
        let busy = snap.running;
        let ok = egui::Color32::from_rgb(70, 170, 90);
        let warn = egui::Color32::from_rgb(220, 150, 40);
        let bad = egui::Color32::from_rgb(210, 70, 70);

        ui.add_space(4.0);
        ui.heading("cs2imp");
        ui.label("Convert a Source 1 map (.bsp) into a Counter-Strike 2 addon project.");
        ui.add_space(10.0);

        let zone_text = if hovering {
            "Release to load this map".to_string()
        } else if let Some(p) = &self.bsp {
            format!("{}\ndrop another .bsp or click to change", file_name(p))
        } else {
            "Drop a .bsp here\nor click to browse".to_string()
        };
        let zone = egui::Button::new(egui::RichText::new(zone_text).size(16.0)).min_size(egui::vec2(ui.available_width(), 90.0));
        if ui.add_enabled(!busy, zone).clicked() {
            if let Some(p) = rfd::FileDialog::new().set_title("Choose a Source 1 map").add_filter("Source 1 map", &["bsp"]).pick_file() {
                self.load(p);
            }
        }
        ui.add_space(10.0);

        if self.bsp.is_some() {
            ui.horizontal(|ui| {
                ui.label("Addon name:");
                ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.name).desired_width(260.0));
            });
            ui.add_enabled(!busy, egui::Checkbox::new(&mut self.trim, "Trim geometry that runs outside the playable area"));
            ui.add_space(6.0);
        }

        let cs2 = self.det.cs2.clone();
        let importer = self.det.importer;
        match cs2 {
            Some(p) => {
                ui.colored_label(ok, format!("Counter-Strike 2 found: {}", p.display()));
                if !importer {
                    ui.colored_label(warn, "Valve's map importer isn't available here (it is Windows-only). The prepared map will be saved so you can import it later.");
                }
            }
            None => {
                ui.colored_label(warn, "Counter-Strike 2 wasn't found. The prepared map will be saved so you can import it later.");
            }
        }
        if !busy && self.det.cs2.is_none() && ui.button("Choose CS2 folder...").clicked() {
            self.choose_cs2();
        }
        if let Some(n) = self.notice.clone() {
            ui.colored_label(bad, n);
        }
        ui.add_space(10.0);

        let can_go = self.bsp.is_some() && !busy && !self.name.trim().is_empty();
        if ui.add_enabled(can_go, egui::Button::new(egui::RichText::new("Convert").size(16.0)).min_size(egui::vec2(140.0, 34.0))).clicked() {
            self.start(ui.ctx());
        }
        ui.add_space(10.0);

        if busy {
            let frac = if snap.of == 0 { 0.0 } else { snap.step.saturating_sub(1) as f32 / snap.of as f32 };
            ui.add(egui::ProgressBar::new(frac).text(format!("{}  ({} of {})", snap.label, snap.step.max(1), snap.of.max(1))).animate(true));
        }

        match &snap.result {
            Some(Ok(out)) => {
                ui.colored_label(ok, egui::RichText::new(if out.imported { "Done. Your CS2 addon project is ready." } else { "Done. The prepared map is ready." }).size(16.0));
                ui.monospace(out.addon_dir.display().to_string());
                if !out.imported {
                    ui.label("Run Valve's map importer on the prepared map when you're on a machine with the CS2 tools.");
                }
                ui.horizontal(|ui| {
                    if ui.button("Open folder").clicked() {
                        job::open_folder(&out.addon_dir);
                    }
                    if ui.button("Convert another map").clicked() {
                        self.bsp = None;
                        self.name.clear();
                        *lock(&self.shared) = Shared::default();
                    }
                });
            }
            Some(Err(e)) => {
                ui.colored_label(bad, egui::RichText::new("This map couldn't be converted.").size(16.0));
                ui.label(e.as_str());
                ui.collapsing("Details", |ui| {
                    egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                        for l in &snap.log {
                            ui.monospace(l.as_str());
                        }
                    });
                    ui.label(format!("A copy is saved at {}", job::work_dir().join("last_run.log").display()));
                });
            }
            None => {}
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.snapshot();
        if !snap.running {
            let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
            if let Some(p) = dropped.into_iter().find(|p| is_bsp(p)) {
                self.load(p);
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if snap.running {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        egui::CentralPanel::default().show(ctx, |ui| self.draw(ui, &snap, hovering));
    }
}
