//! The CS2imp window: drop a .bsp, press Convert, get a CS2 addon project.
//! A native window (egui via eframe) on Windows, macOS and Linux. No browser, no local web server.
//! Logs are not shown while it works; they are saved to a file and only revealed if something fails.
//!
//! Look and feel: the palette is taken from the logo (CS orange on deep navy). The window is laid out as three
//! numbered steps (choose a map, customize, convert) so there is always one obvious thing to do next.

use crate::job::{self, Detected, Outcome, Request};
use crate::progress::{Event, Reporter};
use eframe::egui::{
    self, text::LayoutJob, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, TextFormat, TextureHandle, Ui,
};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

// ---- palette (sampled from assets/logo.png) ----
const ORANGE: Color32 = Color32::from_rgb(253, 136, 2);
const ORANGE_HOVER: Color32 = Color32::from_rgb(255, 160, 48);
const ORANGE_PRESSED: Color32 = Color32::from_rgb(222, 116, 0);
const ORANGE_TINT: Color32 = Color32::from_rgb(58, 42, 28);
const INK: Color32 = Color32::from_rgb(12, 16, 36); // dark text on orange
const BG: Color32 = Color32::from_rgb(9, 13, 28);
const CARD: Color32 = Color32::from_rgb(16, 23, 46);
const CARD_RAISED: Color32 = Color32::from_rgb(26, 36, 68);
const CARD_HOT: Color32 = Color32::from_rgb(34, 36, 56);
const INPUT_BG: Color32 = Color32::from_rgb(10, 15, 32);
const BORDER: Color32 = Color32::from_rgb(38, 50, 88);
const BORDER_STRONG: Color32 = Color32::from_rgb(70, 86, 134);
const TEXT: Color32 = Color32::from_rgb(235, 240, 252);
const MUTED: Color32 = Color32::from_rgb(142, 156, 192);
const GREEN: Color32 = Color32::from_rgb(64, 200, 124);
const AMBER: Color32 = Color32::from_rgb(244, 196, 64);
const RED: Color32 = Color32::from_rgb(240, 98, 108);
const CARD_OK: Color32 = Color32::from_rgb(14, 40, 36);
const CARD_BAD: Color32 = Color32::from_rgb(52, 22, 32);
const HERO_LEFT: Color32 = Color32::from_rgb(176, 90, 4);
const HERO_RIGHT: Color32 = Color32::from_rgb(10, 22, 62);

const CONTENT_WIDTH: f32 = 1120.0;
/// Space between the two columns.
const COLUMN_GAP: f32 = 22.0;
const LOGO_PNG: &[u8] = include_bytes!("../assets/logo-512.png");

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
    bsp_size: Option<u64>,
    name: String,
    trim: bool,
    probes: bool,
    air_gap_cull: bool,
    edge_fade: bool,
    split_detail: bool,
    delete_nodraw: bool,
    /// Current egui zoom factor, steered every frame so the whole page fits the window without scrolling.
    zoom: f32,
    tidy: crate::prefabs::Tidy,
    det: Detected,
    notice: Option<String>,
    logo: Option<TextureHandle>,
    shared: Arc<Mutex<Shared>>,
}

pub fn run() -> Result<(), String> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 800.0])
        .with_min_inner_size([1000.0, 640.0])
        .with_title("CS2imp - Source 1 to CS2")
        .with_drag_and_drop(true);
    if let Some((rgba, width, height)) = decode_png(LOGO_PNG) {
        viewport = viewport.with_icon(egui::IconData { rgba, width, height });
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("cs2imp", options, Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx))))).map_err(|e| e.to_string())
}

fn is_bsp(p: &Path) -> bool {
    p.extension().map_or(false, |e| e.eq_ignore_ascii_case("bsp"))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn human_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
    }
}

fn cr(r: u8) -> CornerRadius {
    CornerRadius::same(r)
}

// ---------------------------------------------------------------------------------------------------------------
// logo
// ---------------------------------------------------------------------------------------------------------------

/// Decode a PNG into straight RGBA8 (the `png` crate is already a dependency, so no image library is added).
fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => data.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some((rgba, info.width, info.height))
}

/// Shrink by a whole factor with a box filter (alpha-weighted), so the logo stays crisp at small sizes.
fn box_downscale(rgba: &[u8], w: u32, h: u32, f: u32) -> (Vec<u8>, u32, u32) {
    let (nw, nh) = (w / f, h / f);
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        for x in 0..nw {
            let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
            for dy in 0..f {
                for dx in 0..f {
                    let i = (((y * f + dy) * w + (x * f + dx)) * 4) as usize;
                    let al = rgba[i + 3] as u32;
                    r += rgba[i] as u32 * al;
                    g += rgba[i + 1] as u32 * al;
                    b += rgba[i + 2] as u32 * al;
                    a += al;
                }
            }
            let n = f * f;
            if a == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                out.extend_from_slice(&[(r / a) as u8, (g / a) as u8, (b / a) as u8, (a / n) as u8]);
            }
        }
    }
    (out, nw, nh)
}

fn load_logo(ctx: &egui::Context) -> Option<TextureHandle> {
    let (rgba, w, h) = decode_png(LOGO_PNG)?;
    // drawn at 64 points: 256 px stays sharp on high-DPI screens without being scaled down by a large factor
    let (rgba, w, h) = box_downscale(&rgba, w, h, 2);
    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    Some(ctx.load_texture("cs2imp-logo", img, egui::TextureOptions::LINEAR))
}

// ---------------------------------------------------------------------------------------------------------------
// theme and small widgets
// ---------------------------------------------------------------------------------------------------------------

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.extreme_bg_color = INPUT_BG;
    v.faint_bg_color = CARD_RAISED;
    v.hyperlink_color = ORANGE;
    v.selection.bg_fill = Color32::from_rgb(150, 82, 6);
    v.selection.stroke = Stroke::new(1.0_f32, ORANGE);

    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.inactive.bg_fill = CARD_RAISED;
    w.inactive.weak_bg_fill = CARD_RAISED;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.hovered.bg_fill = Color32::from_rgb(40, 54, 100);
    w.hovered.weak_bg_fill = Color32::from_rgb(40, 54, 100);
    w.hovered.bg_stroke = Stroke::new(1.0_f32, ORANGE);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    w.active.bg_fill = Color32::from_rgb(52, 68, 120);
    w.active.weak_bg_fill = Color32::from_rgb(52, 68, 120);
    w.active.bg_stroke = Stroke::new(1.0_f32, ORANGE);
    w.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    for x in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        x.corner_radius = cr(9);
    }
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(10.0, 8.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.scroll.floating = true;
        s.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(22.0));
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.5));
        s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
    });
}

/// A closed convex outline with rounded corners, clockwise from the top-left.
fn rounded_path(rect: Rect, r: f32, seg: usize) -> Vec<Pos2> {
    let r = r.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let corners = [
        (Pos2::new(rect.left() + r, rect.top() + r), 180.0f32),
        (Pos2::new(rect.right() - r, rect.top() + r), 270.0),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
        (Pos2::new(rect.left() + r, rect.bottom() - r), 90.0),
    ];
    let mut pts = Vec::with_capacity(4 * (seg + 1));
    for (c, start) in corners {
        for i in 0..=seg {
            let a = (start + 90.0 * i as f32 / seg as f32).to_radians();
            pts.push(Pos2::new(c.x + r * a.cos(), c.y + r * a.sin()));
        }
    }
    pts
}

/// A rounded rectangle filled with a left-to-right colour gradient.
fn gradient_rounded(p: &egui::Painter, rect: Rect, r: f32, left: Color32, right: Color32) {
    let pts = rounded_path(rect, r, 8);
    let col = |x: f32| left.lerp_to_gamma(right, ((x - rect.left()) / rect.width()).clamp(0.0, 1.0));
    let mut mesh = egui::epaint::Mesh::default();
    let c = rect.center();
    mesh.colored_vertex(c, col(c.x));
    for pt in &pts {
        mesh.colored_vertex(*pt, col(pt.x));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    p.add(Shape::mesh(mesh));
}

fn dashed_border(p: &egui::Painter, rect: Rect, r: f32, stroke: Stroke) {
    let mut path = rounded_path(rect, r, 8);
    path.push(path[0]);
    p.extend(Shape::dashed_line(&path, stroke, 9.0, 7.0));
}

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(cr(14))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A small filled status dot.
fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 5.0, color);
}

fn status_row(ui: &mut Ui, color: Color32, text: &str) {
    ui.horizontal_wrapped(|ui| {
        dot(ui, color);
        ui.label(RichText::new(text).color(TEXT));
    });
}

fn group_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).size(11.5).strong().color(ORANGE));
}

fn divider(ui: &mut Ui) {
    ui.add_space(4.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, BORDER);
    ui.add_space(4.0);
}

/// Draw a galley slightly thickened. egui's bundled fonts have no bold weight, and the logo lettering is heavy.
fn bold_galley(p: &egui::Painter, pos: Pos2, galley: Arc<egui::Galley>, color: Color32) {
    p.galley(pos + vec2(0.7, 0.0), galley.clone(), color);
    p.galley(pos, galley, color);
}

/// An on/off switch.
fn toggle(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    let enabled = ui.is_enabled();
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, *on, ""));
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let track = Color32::from_rgb(44, 56, 96).lerp_to_gamma(if resp.hovered() && enabled { ORANGE_HOVER } else { ORANGE }, t);
    let p = ui.painter();
    p.rect_filled(rect, cr(11), if enabled { track } else { track.gamma_multiply(0.5) });
    let knob_x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    p.circle_filled(Pos2::new(knob_x, rect.center().y), 8.0, if *on { INK } else { Color32::from_rgb(214, 222, 242) });
    resp
}

/// One setting: a switch with a title and a plain-language line underneath. Clicking the text flips it too.
fn option(ui: &mut Ui, on: &mut bool, title: &str, desc: &str) {
    ui.horizontal_top(|ui| {
        ui.add_space(2.0);
        toggle(ui, on);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let t = ui.add(egui::Label::new(RichText::new(title).size(15.0).strong().color(TEXT)).sense(Sense::click()));
            let d = ui.add(egui::Label::new(RichText::new(desc).size(13.0).color(MUTED)).sense(Sense::click()));
            if t.clicked() || d.clicked() {
                *on = !*on;
            }
            if ui.is_enabled() && (t.hovered() || d.hovered()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        });
    });
}

fn step_header(ui: &mut Ui, n: u8, title: &str, sub: &str, done: bool) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
        let (c, p) = (r.center(), ui.painter());
        if done {
            p.circle_filled(c, 15.0, GREEN);
            let s = Stroke::new(2.4_f32, INK);
            p.line_segment([c + vec2(-6.0, 0.5), c + vec2(-2.0, 5.0)], s);
            p.line_segment([c + vec2(-2.0, 5.0), c + vec2(6.5, -4.5)], s);
        } else {
            p.circle_filled(c, 15.0, ORANGE);
            p.text(c, Align2::CENTER_CENTER, n.to_string(), FontId::proportional(15.0), INK);
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(title).size(17.5).strong().color(TEXT));
            ui.label(RichText::new(sub).size(13.0).color(MUTED));
        });
    });
}

/// The big call-to-action button.
fn primary_button(ui: &mut Ui, text: &str, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
    let (fill, fg) = if !enabled {
        (CARD_RAISED, MUTED)
    } else if resp.is_pointer_button_down_on() {
        (ORANGE_PRESSED, INK)
    } else if resp.hovered() {
        (ORANGE_HOVER, INK)
    } else {
        (ORANGE, INK)
    };
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    p.rect_filled(rect, cr(13), fill);
    if !enabled {
        p.rect_stroke(rect, cr(13), Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
    }
    let galley = p.layout_no_wrap(text.to_string(), FontId::proportional(18.0), fg);
    let (arrow_w, gap) = (if enabled { 22.0 } else { 0.0 }, 10.0);
    let total = galley.size().x + if enabled { gap + arrow_w } else { 0.0 };
    let x0 = rect.center().x - total / 2.0;
    bold_galley(p, Pos2::new(x0, rect.center().y - galley.size().y / 2.0), galley.clone(), fg);
    if enabled {
        let (a0, y) = (x0 + galley.size().x + gap, rect.center().y);
        let s = Stroke::new(2.4_f32, fg);
        p.line_segment([Pos2::new(a0, y), Pos2::new(a0 + arrow_w, y)], s);
        p.line_segment([Pos2::new(a0 + arrow_w - 7.0, y - 7.0), Pos2::new(a0 + arrow_w, y)], s);
        p.line_segment([Pos2::new(a0 + arrow_w - 7.0, y + 7.0), Pos2::new(a0 + arrow_w, y)], s);
    }
    resp
}

fn secondary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(TEXT)).fill(CARD_RAISED).stroke(Stroke::new(1.0_f32, BORDER_STRONG)).corner_radius(cr(9))
}

fn pill(p: &egui::Painter, right_top: Pos2, text: &str, fg: Color32, bg: Color32) {
    let galley = p.layout_no_wrap(text.to_string(), FontId::proportional(12.0), fg);
    let size = galley.size() + vec2(18.0, 8.0);
    let r = Rect::from_min_size(Pos2::new(right_top.x - size.x, right_top.y), size);
    p.rect_filled(r, cr(255), bg);
    p.galley(r.min + vec2(9.0, 4.0), galley, fg);
}

/// Progress as one segment per pipeline step; the current one pulses softly.
fn segmented_bar(ui: &mut Ui, step: u8, of: u8) {
    let n = of.max(1) as usize;
    let cur = step.max(1) as usize - 1;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let gap = 6.0;
    let w = (rect.width() - gap * (n as f32 - 1.0)) / n as f32;
    let pulse = 0.65 + 0.35 * ((ui.input(|i| i.time) * 4.0).sin() as f32 * 0.5 + 0.5);
    for i in 0..n {
        let r = Rect::from_min_size(Pos2::new(rect.left() + i as f32 * (w + gap), rect.top()), vec2(w, rect.height()));
        let c = if i < cur {
            ORANGE
        } else if i == cur {
            ORANGE.gamma_multiply(pulse)
        } else {
            CARD_RAISED
        };
        ui.painter().rect_filled(r, cr(5), c);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the app
// ---------------------------------------------------------------------------------------------------------------

impl App {
    fn new(ctx: &egui::Context) -> Self {
        style(ctx);
        App {
            bsp: None,
            bsp_size: None,
            name: String::new(),
            trim: true,
            probes: true,
            air_gap_cull: true,
            edge_fade: true,
            split_detail: false,
            delete_nodraw: false,
            zoom: 1.0,
            // omni lights -> lighting is off until the user ticks it
            tidy: crate::prefabs::Tidy::window_default(),
            det: job::detect(),
            notice: None,
            logo: load_logo(ctx),
            shared: Arc::new(Mutex::new(Shared::default())),
        }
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
        self.bsp_size = std::fs::metadata(&p).ok().map(|m| m.len());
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
        let req = Request { bsp, name: self.name.clone(), cs2: self.det.cs2.clone(), s1: self.det.s1.clone(), game: None, trim: self.trim, probes: self.probes, air_gap_cull: self.air_gap_cull, edge_fade: self.edge_fade, tidy: self.tidy, split_detail: self.split_detail, delete_nodraw: self.delete_nodraw };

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

    // ---- header ----

    fn header(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 112.0), Sense::hover());
        let p = ui.painter().clone();
        gradient_rounded(&p, rect, 18.0, HERO_LEFT, HERO_RIGHT);
        p.rect_stroke(rect, cr(18), Stroke::new(1.0_f32, BORDER_STRONG), StrokeKind::Inside);

        let logo_rect = Rect::from_min_size(rect.min + vec2(20.0, 24.0), vec2(64.0, 64.0));
        if let Some(t) = &self.logo {
            egui::Image::new((t.id(), logo_rect.size())).corner_radius(cr(14)).paint_at(ui, logo_rect);
            p.rect_stroke(logo_rect, cr(14), Stroke::new(1.5_f32, Color32::from_white_alpha(70)), StrokeKind::Inside);
        }

        // "CS2imp", set like the logo: the 2 in orange
        let mut job = LayoutJob::default();
        for (s, c) in [("CS", Color32::WHITE), ("2", ORANGE_HOVER), ("imp", Color32::WHITE)] {
            job.append(s, 0.0, TextFormat { font_id: FontId::proportional(36.0), color: c, italics: true, ..Default::default() });
        }
        let title = p.layout_job(job);
        let x = logo_rect.right() + 18.0;
        bold_galley(&p, Pos2::new(x, rect.top() + 20.0), title, Color32::WHITE);
        p.text(Pos2::new(x, rect.top() + 70.0), Align2::LEFT_TOP, "Turn Source 1 maps into Counter-Strike 2 addons", FontId::proportional(15.0), Color32::from_rgb(232, 238, 252));
        pill(&p, Pos2::new(rect.right() - 16.0, rect.top() + 14.0), concat!("v", env!("CARGO_PKG_VERSION")), Color32::from_rgb(220, 228, 250), Color32::from_black_alpha(90));
    }

    // ---- step 1 ----

    fn drop_zone(&mut self, ui: &mut Ui, busy: bool, hovering: bool) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 156.0), if busy { Sense::hover() } else { Sense::click() });
        let hot = hovering || (resp.hovered() && !busy);
        let p = ui.painter();
        p.rect_filled(rect, cr(16), if hot { CARD_HOT } else { CARD });
        dashed_border(p, rect.shrink(1.0), 16.0, Stroke::new(1.6_f32, if hot { ORANGE } else { BORDER_STRONG }));

        // a tray with a downward arrow
        let c = Pos2::new(rect.center().x, rect.top() + 42.0);
        let s = Stroke::new(2.6_f32, ORANGE);
        p.line_segment([c + vec2(0.0, -16.0), c + vec2(0.0, 6.0)], s);
        p.line_segment([c + vec2(-8.0, -2.0), c + vec2(0.0, 7.0)], s);
        p.line_segment([c + vec2(8.0, -2.0), c + vec2(0.0, 7.0)], s);
        p.add(Shape::line(vec![c + vec2(-16.0, 2.0), c + vec2(-16.0, 14.0), c + vec2(16.0, 14.0), c + vec2(16.0, 2.0)], s));

        p.text(Pos2::new(rect.center().x, rect.top() + 82.0), Align2::CENTER_CENTER, if hovering { "Release to load this map" } else { "Drop your .bsp map here" }, FontId::proportional(19.0), TEXT);
        p.text(Pos2::new(rect.center().x, rect.top() + 108.0), Align2::CENTER_CENTER, "or click to browse your files", FontId::proportional(14.0), MUTED);
        p.text(Pos2::new(rect.center().x, rect.top() + 130.0), Align2::CENTER_CENTER, "Works with CS:GO, Portal 2, L4D2 and Portal maps", FontId::proportional(12.5), MUTED.gamma_multiply(0.75));

        if !busy && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if !busy && resp.clicked() {
            self.browse();
        }
    }

    fn map_card(&mut self, ui: &mut Ui, busy: bool) {
        let Some(path) = self.bsp.clone() else { return };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                ui.painter().rect_filled(r, cr(11), ORANGE_TINT);
                ui.painter().rect_stroke(r, cr(11), Stroke::new(1.0_f32, ORANGE.gamma_multiply(0.5)), StrokeKind::Inside);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, ".bsp", FontId::monospace(14.0), ORANGE);

                let btn_w = 96.0;
                ui.allocate_ui_with_layout(vec2((ui.available_width() - btn_w - 10.0).max(60.0), 48.0), Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add(egui::Label::new(RichText::new(file_name(&path)).size(17.0).strong().color(TEXT)).truncate());
                    let dir = path.parent().map(|d| d.display().to_string()).unwrap_or_default();
                    let meta = match self.bsp_size {
                        Some(sz) => format!("{}  ·  {}", human_size(sz), dir),
                        None => dir,
                    };
                    ui.add(egui::Label::new(RichText::new(meta).size(12.5).color(MUTED)).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!busy, secondary_button("Change...")).clicked() {
                        self.browse();
                    }
                });
            });

            divider(ui);
            ui.label(RichText::new("Addon name").strong().color(TEXT));
            let empty = self.name.trim().is_empty();
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut self.name).hint_text("e.g. my_map").desired_width(f32::INFINITY).margin(vec2(12.0, 9.0)),
            );
            if empty {
                ui.label(RichText::new("Give your addon a name to continue.").size(12.5).color(AMBER));
            } else {
                ui.label(RichText::new("This is the folder name your CS2 addon project will be created with.").size(12.5).color(MUTED));
            }
        });
    }

    // ---- step 2 ----

    fn settings_card(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            group_label(ui, "Optimization");
            option(ui, &mut self.trim, "Remove hidden geometry", "Trims faces in the void and behind walls, and culls everything outside the playable area.");
            option(ui, &mut self.air_gap_cull, "Remove sealed air gaps", "Culls hollows too small to stand in, such as lamp housings.");

            divider(ui);
            group_label(ui, "Lighting");
            option(ui, &mut self.probes, "Cubemaps and light probes", "Places one per room. Rooms are detected from the map automatically.");
            if self.probes {
                ui.horizontal_top(|ui| {
                    ui.add_space(30.0);
                    ui.vertical(|ui| option(ui, &mut self.edge_fade, "Soften cubemap edges", "Fades the edges of heavily overlapping cubemaps, only where it is safe. Avoids visible seams."));
                });
            }

            divider(ui);
            group_label(ui, "Import order");
            option(ui, &mut self.split_detail, "Import detail brushes separately", "Takes func_detail (non-vis) brushes out first, so Valve's importer merges the vis world on its own, then imports them afterwards as a second map (<name>_detail).");

            divider(ui);
            group_label(ui, "Result");
            option(ui, &mut self.delete_nodraw, "Delete hidden (nodraw) faces", "Removes the faces that render nothing from the imported map, so what is left is only what can be seen. Experimental: edits the importer's .vmap files (backed up first).");

            divider(ui);
            let t = self.tidy;
            let on = [t.sounds, t.lights, t.environment, t.probes, t.dust].iter().filter(|b| **b).count();
            egui::CollapsingHeader::new(RichText::new(format!("Tidy prefabs   ·   {on} of 5 on")).strong().color(TEXT))
                .id_salt("tidy_prefabs")
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(RichText::new("Move these kinds of entities into their own prefab so the main map stays easy to edit.").size(13.0).color(MUTED));
                    ui.add_space(2.0);
                    option(ui, &mut self.tidy.sounds, "Sounds", "Sound events and soundscapes go to the audio prefab.");
                    option(ui, &mut self.tidy.lights, "Omni lights", "Omni lights go to the lighting prefab. Off by default.");
                    option(ui, &mut self.tidy.environment, "Sky and fog", "Go to the environment prefab.");
                    option(ui, &mut self.tidy.probes, "Light probes", "Go to the cubemaps prefab.");
                    option(ui, &mut self.tidy.dust, "Dust clouds", "func_dustcloud goes to the environment prefab. Off by default.");
                });
        });
    }

    // ---- step 3 ----

    fn setup_card(&mut self, ui: &mut Ui, busy: bool) {
        card(ui, |ui| {
            group_label(ui, "Your setup");
            match self.det.cs2.clone() {
                Some(p) => {
                    status_row(ui, GREEN, &format!("Counter-Strike 2 found: {}", p.display()));
                    if self.det.importer {
                        status_row(ui, GREEN, "Valve's map importer is available");
                    } else {
                        status_row(ui, AMBER, "Valve's map importer isn't available here (it is Windows-only). The prepared map will be saved so you can import it later.");
                    }
                    if ui.add_enabled(!busy, secondary_button("Change CS2 folder...")).clicked() {
                        self.choose_cs2();
                    }
                }
                None => {
                    status_row(ui, AMBER, "Counter-Strike 2 wasn't found. The prepared map will be saved so you can import it later.");
                    if ui.add_enabled(!busy, secondary_button("Choose CS2 folder...")).clicked() {
                        self.choose_cs2();
                    }
                }
            }
            if let Some(n) = self.notice.clone() {
                status_row(ui, RED, &n);
            }
        });
    }

    fn results(&mut self, ui: &mut Ui, snap: &Snap) {
        match &snap.result {
            Some(Ok(out)) => {
                egui::Frame::new().fill(CARD_OK).stroke(Stroke::new(1.0_f32, GREEN)).corner_radius(cr(14)).inner_margin(Margin::same(18)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(if out.imported { "All done. Your CS2 addon project is ready." } else { "All done. The prepared map is ready." }).size(18.0).strong().color(GREEN));
                    ui.label(RichText::new("Saved to").size(12.5).color(MUTED));
                    ui.add(egui::Label::new(RichText::new(out.addon_dir.display().to_string()).monospace().color(TEXT)).wrap());
                    if !out.imported {
                        ui.label(RichText::new("Run Valve's map importer on the prepared map when you're on a machine with the CS2 tools.").color(TEXT));
                    }
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let open = egui::Button::new(RichText::new("Open folder").strong().color(INK)).fill(GREEN).corner_radius(cr(9));
                        if ui.add(open).clicked() {
                            job::open_folder(&out.addon_dir);
                        }
                        if ui.add(secondary_button("Convert another map")).clicked() {
                            self.bsp = None;
                            self.bsp_size = None;
                            self.name.clear();
                            *lock(&self.shared) = Shared::default();
                        }
                    });
                });
            }
            Some(Err(e)) => {
                egui::Frame::new().fill(CARD_BAD).stroke(Stroke::new(1.0_f32, RED)).corner_radius(cr(14)).inner_margin(Margin::same(18)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("This map couldn't be converted.").size(18.0).strong().color(RED));
                    ui.label(RichText::new(e.as_str()).color(TEXT));
                    ui.horizontal(|ui| {
                        let retry = egui::Button::new(RichText::new("Try again").strong().color(INK)).fill(ORANGE).corner_radius(cr(9));
                        if ui.add(retry).clicked() {
                            self.start(ui.ctx());
                        }
                        if ui.add(secondary_button("Open log folder")).clicked() {
                            job::open_folder(&job::work_dir());
                        }
                    });
                    ui.collapsing(RichText::new("Details").color(MUTED), |ui| {
                        // a read-only text box so the log can be selected and copied
                        let mut text = snap.log.join("\n");
                        egui::ScrollArea::vertical().max_height(240.0).stick_to_bottom(true).show(ui, |ui| {
                            ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY).desired_rows(8));
                        });
                        ui.label(RichText::new(format!("A copy is saved at {}", job::work_dir().join("last_run.log").display())).size(12.5).color(MUTED));
                    });
                });
            }
            None => {}
        }
    }

    /// Left column: pick the map, check the setup, convert, and follow progress / the result.
    fn left_column(&mut self, ui: &mut Ui, snap: &Snap, hovering: bool) {
        let busy = snap.running;
        let has_map = self.bsp.is_some();
        let finished = matches!(snap.result, Some(Ok(_)));

        step_header(ui, 1, "Choose your map", "Pick the Source 1 .bsp you want to bring over.", has_map);
        if has_map {
            self.map_card(ui, busy);
        } else {
            self.drop_zone(ui, busy, hovering && !busy);
        }

        step_header(ui, 3, "Convert", "CS2imp will build your addon project in one go.", finished);
        self.setup_card(ui, busy);
        ui.add_space(2.0);

        let can_go = has_map && !busy && !self.name.trim().is_empty();
        if primary_button(ui, if busy { "Converting..." } else { "Convert map" }, can_go).clicked() {
            self.start(ui.ctx());
        }
        if !can_go && !busy {
            let hint = if !has_map { "Choose a .bsp map above to get started." } else { "Give your addon a name to continue." };
            ui.vertical_centered(|ui| ui.label(RichText::new(hint).size(13.0).color(MUTED)));
        }

        if busy {
            card(ui, |ui| {
                segmented_bar(ui, snap.step, snap.of);
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}...", snap.label)).strong().color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("Step {} of {}", snap.step.max(1), snap.of.max(1))).color(MUTED));
                    });
                });
                ui.label(RichText::new("Large maps can take a few minutes. You can leave this window open.").size(12.5).color(MUTED));
            });
        }

        self.results(ui, snap);
    }

    /// Right column: the options.
    fn right_column(&mut self, ui: &mut Ui, snap: &Snap) {
        let has_map = self.bsp.is_some();
        step_header(ui, 2, "Customize", "The defaults suit most maps. Change them only if you need to.", false);
        ui.add_enabled_ui(has_map && !snap.running, |ui| self.settings_card(ui));
    }

    fn draw(&mut self, ui: &mut Ui, snap: &Snap, hovering: bool) {
        self.header(ui);
        ui.add_space(4.0);

        // two columns side by side: map + convert on the left, options on the right
        let w = ui.available_width();
        let col = ((w - COLUMN_GAP) / 2.0).floor();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = COLUMN_GAP;
            ui.allocate_ui_with_layout(vec2(col, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(col);
                self.left_column(ui, snap, hovering);
            });
            ui.allocate_ui_with_layout(vec2(col, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(col);
                self.right_column(ui, snap);
            });
        });

        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(format!("CS2imp v{}  ·  GPL-3.0-or-later", env!("CARGO_PKG_VERSION"))).size(12.0).color(MUTED.gamma_multiply(0.8)));
        });
        ui.add_space(8.0);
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
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        // No scrolling: the page is measured every frame and the zoom is steered so it always fits the window.
        let z = self.zoom;
        ctx.set_zoom_factor(z);
        let unscaled = ctx.screen_rect().size() * z; // window size in points at zoom 1
        let mut content_h = 0.0f32;
        let mut avail_h = 0.0f32;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ctx, |ui| {
            avail_h = ui.max_rect().height();
            let w = (ui.available_width() - 40.0).clamp(300.0, CONTENT_WIDTH);
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                let r = ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(w);
                    self.draw(ui, &snap, hovering);
                });
                content_h = r.response.rect.height() + 14.0;
            });
        });
        // two columns need about MIN_PAGE_WIDTH points; the page height decides the rest. Shrink as soon as it
        // overflows, grow only when there is clearly spare room (the dead band stops it from flickering).
        const MIN_PAGE_WIDTH: f32 = 900.0;
        let max_by_width = unscaled.x / MIN_PAGE_WIDTH;
        let mut target = z;
        if content_h > avail_h {
            target = z * avail_h / content_h * 0.985;
        } else if content_h < avail_h * 0.9 {
            target = z * avail_h / content_h * 0.97;
        }
        target = target.min(max_by_width).clamp(0.45, 1.5);
        if (target - z).abs() > 0.012 {
            self.zoom = target;
            ctx.request_repaint();
        }

        // while a file is being dragged over the window, the whole window becomes a drop target
        if hovering && !snap.running {
            let screen = ctx.screen_rect();
            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop_overlay")));
            p.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(6, 9, 20, 200));
            let r = screen.shrink(20.0);
            p.rect_filled(r, cr(20), Color32::from_rgba_unmultiplied(20, 30, 62, 235));
            dashed_border(&p, r, 20.0, Stroke::new(2.0_f32, ORANGE));
            p.text(r.center() + vec2(0.0, -10.0), Align2::CENTER_CENTER, "Release to load this map", FontId::proportional(26.0), TEXT);
            p.text(r.center() + vec2(0.0, 22.0), Align2::CENTER_CENTER, "Only .bsp files are accepted", FontId::proportional(14.0), MUTED);
        }
    }
}
