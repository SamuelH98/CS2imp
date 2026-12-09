//! The cs2imp window: drop a .bsp, press Convert, get a CS2 addon project.
//! A native window (egui via eframe) on Windows, macOS and Linux. No browser, no local web server.
//! Logs are not shown while it works; they are saved to a file and only revealed if something fails.

use crate::job::{self, Detected, Outcome, Request};
use crate::progress::{Event, Reporter};
use eframe::egui::{self, Color32, RichText};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const ACCENT: Color32 = Color32::from_rgb(92, 134, 255);
const GREEN: Color32 = Color32::from_rgb(76, 190, 110);
const AMBER: Color32 = Color32::from_rgb(235, 165, 55);
const RED: Color32 = Color32::from_rgb(232, 88, 88);
const CARD: Color32 = Color32::from_rgb(30, 33, 41);
const CARD_HOT: Color32 = Color32::from_rgb(34, 42, 66);
const CARD_OK: Color32 = Color32::from_rgb(24, 44, 33);
const CARD_BAD: Color32 = Color32::from_rgb(52, 28, 30);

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
    probes: bool,
    /// Some(n) = the user fixed the number of rooms; None = detect it.
    rooms: Option<usize>,
    air_gap_cull: bool,
    edge_fade: bool,
    tidy: crate::prefabs::Tidy,
    det: Detected,
    notice: Option<String>,
    shared: Arc<Mutex<Shared>>,
}

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([620.0, 620.0])
            .with_min_inner_size([520.0, 480.0])
            .with_title("cs2imp - Source 1 to CS2")
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("cs2imp", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx))))).map_err(|e| e.to_string())
}

fn is_bsp(p: &Path) -> bool {
    p.extension().map_or(false, |e| e.eq_ignore_ascii_case("bsp"))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// Dark theme with one accent colour, roomier spacing and slightly larger text.
fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgb(20, 22, 27);
    v.extreme_bg_color = Color32::from_rgb(14, 15, 19);
    v.faint_bg_color = Color32::from_rgb(26, 28, 34);
    v.selection.bg_fill = ACCENT;
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(44, 48, 59);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(60, 66, 82);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(76, 84, 104);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 10.0);
        s.spacing.button_padding = egui::vec2(16.0, 7.0);
        s.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::monospace(13.0));
    });
}

/// A small filled status dot.
fn dot(ui: &mut egui::Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 5.0, color);
}

fn status_row(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.horizontal_wrapped(|ui| {
        dot(ui, color);
        ui.label(text);
    });
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        style(ctx);
        App { bsp: None, name: String::new(), trim: true, probes: true, rooms: None, air_gap_cull: true, edge_fade: true, tidy: crate::prefabs::Tidy::standard(), det: job::detect(), notice: None, shared: Arc::new(Mutex::new(Shared::default())) }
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

    fn browse(&mut self) {
        if let Some(p) = rfd::FileDialog::new().set_title("Choose a Source 1 map").add_filter("Source 1 map", &["bsp"]).pick_file() {
            self.load(p);
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let Some(bsp) = self.bsp.clone() else { return };
        *lock(&self.shared) = Shared { running: true, step: 0, of: 5, label: "Starting".into(), ..Default::default() };
        let req = Request { bsp, name: self.name.clone(), cs2: self.det.cs2.clone(), s1: self.det.s1.clone(), trim: self.trim, probes: self.probes, probe_rooms: if self.probes { self.rooms } else { None }, air_gap_cull: self.air_gap_cull, edge_fade: self.edge_fade, tidy: self.tidy };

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

    fn drop_zone(&mut self, ui: &mut egui::Ui, busy: bool, hovering: bool) {
        let (fill, border) = if hovering { (CARD_HOT, ACCENT) } else { (CARD, Color32::from_gray(70)) };
        let framed = egui::Frame::group(ui.style()).fill(fill).stroke(egui::Stroke::new(1.5, border)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(92.0);
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);
                if hovering {
                    ui.label(RichText::new("Release to load this map").size(18.0).strong().color(ACCENT));
                } else if let Some(p) = &self.bsp {
                    ui.label(RichText::new(file_name(p)).size(18.0).strong());
                    ui.label(RichText::new("Drop another .bsp here, or click to change").weak());
                } else {
                    ui.label(RichText::new("Drop a .bsp here").size(18.0).strong());
                    ui.label(RichText::new("or click to browse").weak());
                }
                ui.add_space(12.0);
            });
        });
        let click = ui.interact(framed.response.rect, ui.id().with("drop_zone"), egui::Sense::click());
        if !busy && click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if !busy && click.clicked() {
            self.browse();
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui, snap: &Snap, hovering: bool) {
        let busy = snap.running;

        ui.add_space(4.0);
        ui.label(RichText::new("cs2imp").size(30.0).strong().color(ACCENT));
        ui.label(RichText::new("Turn a Source 1 map (.bsp) into a Counter-Strike 2 addon project.").weak());
        ui.add_space(4.0);

        self.drop_zone(ui, busy, hovering && !busy);

        if self.bsp.is_some() {
            egui::Frame::group(ui.style()).fill(CARD).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label("Addon name");
                    ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.name).hint_text("addon name").desired_width(f32::INFINITY));
                });
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.trim, "Remove faces in the void and behind walls (trim, shrink and cull to the playable area)"));
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.air_gap_cull, "Cull sealed air gaps (hollows too small to stand in, e.g. lamp housings)"));
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.probes, "Cubemaps and light probes (one volume per detected room)"));
                if self.probes {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.add_enabled(!busy, egui::Checkbox::new(&mut self.edge_fade, "Fade the edges of cubemaps that overlap a lot (only where it is safe; avoids seams)"));
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        let mut manual = self.rooms.is_some();
                        if ui.add_enabled(!busy, egui::Checkbox::new(&mut manual, "Choose the number of rooms myself (otherwise it is worked out from the map)")).changed() {
                            self.rooms = if manual { Some(self.rooms.unwrap_or(10)) } else { None };
                        }
                        if let Some(n) = self.rooms.as_mut() {
                            ui.add_enabled(!busy, egui::DragValue::new(n).clamp_range(1..=64));
                        }
                    });
                }
                ui.label(RichText::new("Tidy prefabs: move these into their own prefab").strong());
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.tidy.sounds, "Sounds (point_soundevent, soundscapes) -> audio"));
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.tidy.lights, "Omni lights -> lighting"));
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.tidy.environment, "Sky and fog -> environment"));
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.tidy.probes, "Light probes -> cubemaps"));
                ui.add_enabled(!busy, egui::Checkbox::new(&mut self.tidy.dust, "Dust clouds (func_dustcloud) -> environment"));
            });
        }

        // ---- environment status ----
        egui::Frame::group(ui.style()).fill(CARD).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match self.det.cs2.clone() {
                Some(p) => {
                    status_row(ui, GREEN, &format!("Counter-Strike 2 found: {}", p.display()));
                    if self.det.importer {
                        status_row(ui, GREEN, "Valve's map importer is available");
                    } else {
                        status_row(ui, AMBER, "Valve's map importer isn't available here (it is Windows-only). The prepared map will be saved so you can import it later.");
                    }
                }
                None => {
                    status_row(ui, AMBER, "Counter-Strike 2 wasn't found. The prepared map will be saved so you can import it later.");
                    if ui.add_enabled(!busy, egui::Button::new("Choose CS2 folder...")).clicked() {
                        self.choose_cs2();
                    }
                }
            }
            if let Some(n) = self.notice.clone() {
                status_row(ui, RED, &n);
            }
        });

        // ---- the one big button ----
        let can_go = self.bsp.is_some() && !busy && !self.name.trim().is_empty();
        let go = egui::Button::new(RichText::new(if busy { "Converting..." } else { "Convert" }).size(17.0).strong().color(Color32::WHITE))
            .fill(ACCENT)
            .min_size(egui::vec2(ui.available_width(), 44.0));
        if ui.add_enabled(can_go, go).clicked() {
            self.start(ui.ctx());
        }

        if busy {
            let frac = if snap.of == 0 { 0.0 } else { snap.step.saturating_sub(1) as f32 / snap.of as f32 };
            ui.add(egui::ProgressBar::new(frac).desired_height(20.0).fill(ACCENT).animate(true).text(format!("Step {} of {}", snap.step.max(1), snap.of.max(1))));
            ui.label(RichText::new(format!("{}...", snap.label)).weak());
        }

        match &snap.result {
            Some(Ok(out)) => {
                egui::Frame::group(ui.style()).fill(CARD_OK).stroke(egui::Stroke::new(1.0, GREEN)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(if out.imported { "Done. Your CS2 addon project is ready." } else { "Done. The prepared map is ready." }).size(17.0).strong().color(GREEN));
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
                });
            }
            Some(Err(e)) => {
                egui::Frame::group(ui.style()).fill(CARD_BAD).stroke(egui::Stroke::new(1.0, RED)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("This map couldn't be converted.").size(17.0).strong().color(RED));
                    ui.label(e.as_str());
                    ui.horizontal(|ui| {
                        if ui.button("Try again").clicked() {
                            self.start(ui.ctx());
                        }
                        if ui.button("Open log folder").clicked() {
                            job::open_folder(&job::work_dir());
                        }
                    });
                    ui.collapsing("Details", |ui| {
                        // a read-only text box so the log can be selected and copied
                        let mut text = snap.log.join("\n");
                        egui::ScrollArea::vertical().max_height(240.0).stick_to_bottom(true).show(ui, |ui| {
                            ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY).desired_rows(8));
                        });
                        ui.label(RichText::new(format!("A copy is saved at {}", job::work_dir().join("last_run.log").display())).weak());
                    });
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
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.draw(ui, &snap, hovering);
            });
        });
    }
}
