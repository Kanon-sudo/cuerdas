//! Bold modern metal studio theme ("Obsidian & Crimson Forge") for Cuerdas,
//! with dual score-sheet palette support (High-Contrast Studio Paper or Midnight Shred Dark).

use eframe::egui::{self, Color32, Rounding, Stroke, Style, Visuals};

// Chassis & Surfaces
pub const BG_VOID: Color32 = Color32::from_rgb(11, 12, 16);       // #0B0C10
pub const BG_PANEL: Color32 = Color32::from_rgb(18, 20, 26);      // #12141A
pub const BG_ELEVATED: Color32 = Color32::from_rgb(26, 29, 38);   // #1A1D26
pub const BG_CONTROL: Color32 = Color32::from_rgb(33, 37, 49);    // #212531
pub const BG_HOVER: Color32 = Color32::from_rgb(44, 50, 66);      // #2C3242
pub const BORDER_STEEL: Color32 = Color32::from_rgb(52, 58, 76);  // #343A4C
pub const BORDER_BRIGHT: Color32 = Color32::from_rgb(82, 91, 116);

// Brand Accents
pub const CRIMSON: Color32 = Color32::from_rgb(232, 28, 60);      // #E81C3C
pub const CRIMSON_DIM: Color32 = Color32::from_rgb(138, 18, 39);
pub const CRIMSON_GLOW: Color32 = Color32::from_rgb(255, 62, 94);
pub const AMBER: Color32 = Color32::from_rgb(255, 168, 38);       // #FFA826
pub const AMBER_DIM: Color32 = Color32::from_rgb(156, 98, 20);
pub const SIGNAL_GREEN: Color32 = Color32::from_rgb(38, 217, 112);// #26D970
pub const CYAN_STEEL: Color32 = Color32::from_rgb(88, 180, 255);

// Typography
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(240, 242, 248);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(156, 165, 186);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(98, 106, 128);

/// Palette used by `view::draw` for the score sheet itself.
#[derive(Clone, Copy, Debug)]
pub struct ScorePalette {
    pub paper: Color32,
    pub paper_shadow: Color32,
    pub paper_border: Color32,
    pub ink: Color32,
    pub staff_line: Color32,
    pub grey: Color32,
    pub voice2: Color32,
    pub accent_red: Color32,
    pub bar_num: Color32,
    pub cursor_fill: Color32,
    pub cursor_stroke: Color32,
    pub play_fill: Color32,
    pub play_accent: Color32,
    pub selection_fill: Color32,
}

impl ScorePalette {
    /// Crisp studio paper floating in the dark chassis — maximum notation readability.
    pub fn studio_light() -> Self {
        Self {
            paper: Color32::from_rgb(248, 247, 243),
            paper_shadow: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
            paper_border: Color32::from_rgb(64, 70, 90),
            ink: Color32::from_rgb(18, 20, 26),
            staff_line: Color32::from_rgb(122, 128, 142),
            grey: Color32::from_rgb(138, 142, 152),
            voice2: Color32::from_rgb(168, 92, 30),
            accent_red: Color32::from_rgb(212, 24, 54),
            bar_num: Color32::from_rgb(102, 108, 124),
            cursor_fill: Color32::from_rgba_unmultiplied(232, 28, 60, 26),
            cursor_stroke: CRIMSON,
            play_fill: Color32::from_rgba_unmultiplied(255, 168, 38, 62),
            play_accent: Color32::from_rgb(216, 110, 0),
            selection_fill: Color32::from_rgba_unmultiplied(232, 28, 60, 32),
        }
    }

    /// "Midnight Shred" dark score sheet — high-contrast bone ink on deep obsidian.
    pub fn midnight_dark() -> Self {
        Self {
            paper: Color32::from_rgb(20, 22, 29),
            paper_shadow: Color32::from_rgba_unmultiplied(0, 0, 0, 175),
            paper_border: Color32::from_rgb(56, 62, 82),
            ink: Color32::from_rgb(238, 240, 246),
            staff_line: Color32::from_rgb(76, 84, 106),
            grey: Color32::from_rgb(112, 120, 142),
            voice2: Color32::from_rgb(255, 166, 77),
            accent_red: CRIMSON_GLOW,
            bar_num: Color32::from_rgb(142, 150, 174),
            cursor_fill: Color32::from_rgba_unmultiplied(232, 28, 60, 48),
            cursor_stroke: CRIMSON_GLOW,
            play_fill: Color32::from_rgba_unmultiplied(255, 168, 38, 52),
            play_accent: AMBER,
            selection_fill: Color32::from_rgba_unmultiplied(232, 28, 60, 42),
        }
    }
}

/// Apply the Obsidian & Crimson Forge visuals to the egui context.
pub fn apply(ctx: &egui::Context) {
    let mut style = Style::default();
    let mut v = Visuals::dark();

    v.dark_mode = true;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.panel_fill = BG_PANEL;
    v.window_fill = BG_ELEVATED;
    v.faint_bg_color = Color32::from_rgb(22, 25, 34);
    v.extreme_bg_color = BG_VOID;
    v.code_bg_color = BG_VOID;
    v.window_rounding = Rounding::same(6.0);
    v.menu_rounding = Rounding::same(5.0);
    v.window_stroke = Stroke::new(1.0_f32, BORDER_STEEL);

    v.selection.bg_fill = CRIMSON_DIM;
    v.selection.stroke = Stroke::new(1.2_f32, CRIMSON_GLOW);

    v.widgets.noninteractive.bg_fill = BG_PANEL;
    v.widgets.noninteractive.weak_bg_fill = BG_ELEVATED;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_STEEL);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    v.widgets.noninteractive.rounding = Rounding::same(4.0);

    v.widgets.inactive.bg_fill = BG_CONTROL;
    v.widgets.inactive.weak_bg_fill = BG_CONTROL;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_STEEL);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    v.widgets.inactive.rounding = Rounding::same(4.0);

    v.widgets.hovered.bg_fill = BG_HOVER;
    v.widgets.hovered.weak_bg_fill = BG_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, CRIMSON);
    v.widgets.hovered.fg_stroke = Stroke::new(1.2_f32, Color32::WHITE);
    v.widgets.hovered.rounding = Rounding::same(4.0);

    v.widgets.active.bg_fill = CRIMSON_DIM;
    v.widgets.active.weak_bg_fill = CRIMSON_DIM;
    v.widgets.active.bg_stroke = Stroke::new(1.2_f32, CRIMSON_GLOW);
    v.widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    v.widgets.active.rounding = Rounding::same(4.0);

    v.widgets.open.bg_fill = BG_HOVER;
    v.widgets.open.weak_bg_fill = BG_HOVER;
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, CRIMSON);
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    style.visuals = v;
    style.spacing.button_padding = egui::vec2(7.0, 3.0);
    style.spacing.item_spacing = egui::vec2(5.0, 4.0);
    style.spacing.window_margin = egui::Margin::same(12.0);
    // Lock Obsidian & Crimson Forge regardless of macOS Light/Dark system appearance
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style.clone());
    ctx.set_style(style);
}

fn config_path() -> Option<std::path::PathBuf> {
    Some(crate::data_dir()?.join("config.json"))
}

pub fn load_dark_paper_pref() -> bool {
    let Some(path) = config_path() else { return true };
    let Ok(data) = std::fs::read_to_string(path) else { return true };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) else { return true };
    v.get("dark_paper").and_then(|x| x.as_bool()).unwrap_or(true)
}

fn write_config_atomic(path: &std::path::Path, text: &str) {
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub fn save_dark_paper_pref(dark: bool) {
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut obj = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    obj.insert("dark_paper".into(), serde_json::Value::Bool(dark));
    if let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(obj)) {
        write_config_atomic(&path, &text);
    }
}

pub fn load_recent_files() -> Vec<std::path::PathBuf> {
    let Some(path) = config_path() else { return vec![] };
    let Ok(data) = std::fs::read_to_string(path) else { return vec![] };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&data) else { return vec![] };
    v.get("recent_files")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(std::path::PathBuf::from))
                .filter(|p| p.exists())
                .take(10)
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_recent_files(files: &[std::path::PathBuf]) {
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut obj = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let arr: Vec<serde_json::Value> = files
        .iter()
        .take(10)
        .map(|p| serde_json::Value::String(p.to_string_lossy().to_string()))
        .collect();
    obj.insert("recent_files".into(), serde_json::Value::Array(arr));
    if let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(obj)) {
        write_config_atomic(&path, &text);
    }
}

/// Paint the fierce custom Cuerdas pick + lightning emblem.
pub fn paint_emblem(p: &egui::Painter, rect: egui::Rect) {
    let c = rect.center();
    let r = rect.height() * 0.46;
    // Guitar pick silhouette (sharp metal V-pick)
    let pts = vec![
        egui::pos2(c.x - r * 0.85, c.y - r * 0.65),
        egui::pos2(c.x, c.y - r * 0.92),
        egui::pos2(c.x + r * 0.85, c.y - r * 0.65),
        egui::pos2(c.x + r * 0.52, c.y + r * 0.25),
        egui::pos2(c.x, c.y + r * 0.98),
        egui::pos2(c.x - r * 0.52, c.y + r * 0.25),
    ];
    p.add(egui::Shape::convex_polygon(pts, CRIMSON, Stroke::new(1.0_f32, CRIMSON_GLOW)));
    // White-hot lightning bolt inside
    let bolt = vec![
        egui::pos2(c.x + r * 0.14, c.y - r * 0.52),
        egui::pos2(c.x - r * 0.28, c.y + r * 0.04),
        egui::pos2(c.x + r * 0.04, c.y + r * 0.04),
        egui::pos2(c.x - r * 0.14, c.y + r * 0.56),
    ];
    p.add(egui::Shape::line(bolt, Stroke::new(1.8_f32, Color32::WHITE)));
}

/// Generate the runtime Dock / window icon so eframe never falls back to its default 'e' icon.
pub fn app_icon() -> egui::IconData {
    const SZ: u32 = 128;
    let mut rgba = Vec::with_capacity((SZ * SZ * 4) as usize);
    let pick: [(f32, f32); 6] = [
        (-0.56, -0.44),
        (0.0, -0.66),
        (0.56, -0.44),
        (0.42, 0.14),
        (0.0, 0.68),
        (-0.42, 0.14),
    ];
    let bolt_segs: [(f32, f32, f32, f32); 3] = [
        (0.10, -0.36, -0.20, 0.04),
        (-0.20, 0.04, 0.06, 0.04),
        (0.06, 0.04, -0.10, 0.42),
    ];

    let in_poly = |x: f32, y: f32| -> bool {
        let mut inside = false;
        let n = pick.len();
        for i in 0..n {
            let (x1, y1) = pick[i];
            let (x2, y2) = pick[(i + 1) % n];
            if ((y1 > y) != (y2 > y)) && (x < (x2 - x1) * (y - y1) / (y2 - y1 + 1e-6) + x1) {
                inside = !inside;
            }
        }
        inside
    };
    let dist_seg = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy + 1e-6)).clamp(0.0, 1.0);
        (px - (ax + t * dx)).hypot(py - (ay + t * dy))
    };

    for py in 0..SZ {
        let y = (py as f32 + 0.5) / SZ as f32 * 2.0 - 1.0;
        for px in 0..SZ {
            let x = (px as f32 + 0.5) / SZ as f32 * 2.0 - 1.0;
            let d_sq = (x.abs().powf(4.4) + y.abs().powf(4.4)).powf(1.0 / 4.4);
            if d_sq > 0.94 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let rad = x.hypot(y).min(1.0);
            let sheen = 10.0 * ((x + y) * 6.0).sin();
            let mut r = 16.0 + 18.0 * (1.0 - rad) + sheen * 0.4;
            let mut g = 18.0 + 18.0 * (1.0 - rad) + sheen * 0.4;
            let mut b = 24.0 + 26.0 * (1.0 - rad) + sheen * 0.6;

            if d_sq > 0.87 {
                let edge = (d_sq - 0.87) / 0.07;
                r = r * (1.0 - edge) + 232.0 * edge;
                g = g * (1.0 - edge) + 28.0 * edge;
                b = b * (1.0 - edge) + 60.0 * edge;
            }
            for sy in [-0.52_f32, -0.32, -0.12, 0.08, 0.28, 0.48] {
                let ds = (y - sy).abs();
                if ds < 0.018 {
                    let k = (1.0 - ds / 0.018) * 0.45;
                    r = r * (1.0 - k) + 170.0 * k;
                    g = g * (1.0 - k) + 180.0 * k;
                    b = b * (1.0 - k) + 200.0 * k;
                }
            }
            let glow = (-((x * 1.4).powi(2) + (y * 1.3).powi(2)) * 2.4).exp();
            r += glow * 95.0;
            g += glow * 8.0;
            b += glow * 22.0;

            if in_poly(x, y) {
                let grad = 0.65 + 0.35 * (1.0 - (y + 0.66) / 1.34);
                r = 220.0 * grad + 25.0 * (1.0 - x.abs());
                g = 22.0 * grad;
                b = 52.0 * grad + 10.0;
                let mut min_ed = f32::MAX;
                for i in 0..pick.len() {
                    let (ax, ay) = pick[i];
                    let (bx, by) = pick[(i + 1) % pick.len()];
                    min_ed = min_ed.min(dist_seg(x, y, ax, ay, bx, by));
                }
                if min_ed < 0.036 {
                    let k = (1.0 - min_ed / 0.036) * 0.85;
                    r = r * (1.0 - k) + 255.0 * k;
                    g = g * (1.0 - k) + 110.0 * k;
                    b = b * (1.0 - k) + 135.0 * k;
                }
            }
            let mut bd = f32::MAX;
            for (ax, ay, bx, by) in bolt_segs {
                bd = bd.min(dist_seg(x, y, ax, ay, bx, by));
            }
            if bd < 0.072 {
                if bd < 0.044 {
                    r = 255.0;
                    g = 248.0;
                    b = 240.0;
                } else {
                    let k = 1.0 - (bd - 0.044) / 0.028;
                    r = r * (1.0 - k) + 255.0 * k;
                    g = g * (1.0 - k) + 190.0 * k;
                    b = b * (1.0 - k) + 90.0 * k;
                }
            }
            let a = if d_sq <= 0.925 { 255.0 } else { ((0.94 - d_sq) / 0.015 * 255.0).clamp(0.0, 255.0) };
            rgba.extend_from_slice(&[
                r.clamp(0.0, 255.0) as u8,
                g.clamp(0.0, 255.0) as u8,
                b.clamp(0.0, 255.0) as u8,
                a as u8,
            ]);
        }
    }
    egui::IconData { rgba, width: SZ, height: SZ }
}
