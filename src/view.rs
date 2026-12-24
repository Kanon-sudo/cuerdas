//! Score page: layout of systems/measures and drawing of standard notation + tablature.

use crate::model::*;
use crate::theme::ScorePalette;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Cursor {
    pub track: usize,
    pub measure: usize,
    pub voice: usize,
    pub beat: usize,
    pub string: u8,
}

pub struct ViewOpts {
    pub zoom: f32,
    pub notation: bool,
    pub tab: bool,
    pub multitrack: bool,
    pub width: f32,
    pub palette: ScorePalette,
}

#[derive(Clone)]
pub struct Hit {
    pub rect: Rect,
    pub track: usize,
    pub measure: usize,
    pub voice: usize,
    pub beat: usize,
    pub tab_top: f32,
    pub gap: f32,
    pub nstr: usize,
}

pub struct DrawOut {
    pub hits: Vec<Hit>,
    pub cursor_rect: Option<Rect>,
    pub play_rect: Option<Rect>,
    pub height: f32,
    pub measure_rects: Vec<(usize, Rect)>,
}

fn base_w(v: u8) -> f32 {
    match v {
        1 => 2.4,
        2 => 1.8,
        4 => 1.35,
        8 => 1.0,
        16 => 0.9,
        _ => 0.85,
    }
}

struct MLayout {
    mi: usize,
    x: f32,
    w: f32,
    lead: f32,
    clef: bool,
    key: bool,
    time: bool,
    onsets: Vec<(u32, f32, f32)>, // tick, natural cumulative x, width
    natural: f32,
    bar_len: u32,
}

impl MLayout {
    fn x_of(&self, tick: u32) -> f32 {
        let pad = 10.0;
        let area = (self.w - self.lead - pad * 2.0).max(10.0);
        let scale = if self.natural > 0.0 { area / self.natural } else { 1.0 };
        for &(t, cx, _) in &self.onsets {
            if t == tick {
                return self.x + self.lead + pad + cx * scale;
            }
        }
        // between onsets: interpolate
        let mut prev = (0u32, 0.0f32);
        for &(t, cx, _) in &self.onsets {
            if t > tick {
                let f = (tick - prev.0) as f32 / (t - prev.0).max(1) as f32;
                return self.x + self.lead + pad + (prev.1 + (cx - prev.1) * f) * scale;
            }
            prev = (t, cx);
        }
        // Past the last onset: interpolate smoothly to the right edge of the bar using bar_len
        if tick > prev.0 && self.bar_len > prev.0 {
            let f = ((tick.min(self.bar_len) - prev.0) as f32 / (self.bar_len - prev.0).max(1) as f32).clamp(0.0, 1.0);
            let cx = prev.1 + (self.natural - prev.1) * f;
            return self.x + self.lead + pad + cx * scale;
        }
        self.x + self.lead + pad + prev.1 * scale
    }
    fn slot_w(&self, tick: u32) -> f32 {
        let pad = 10.0;
        let area = (self.w - self.lead - pad * 2.0).max(10.0);
        let scale = if self.natural > 0.0 { area / self.natural } else { 1.0 };
        self.onsets.iter().find(|o| o.0 == tick).map(|o| o.2 * scale).unwrap_or(20.0)
    }
}

fn key_count(k: i8) -> usize {
    k.unsigned_abs().min(7) as usize
}

struct System {
    measures: Vec<MLayout>,
}

fn layout(song: &Song, tracks: &[usize], cur: &Cursor, o: &ViewOpts, x0: f32, avail: f32) -> Vec<System> {
    let unit = 24.0 * o.zoom;
    let mut all = vec![];
    for mi in 0..song.headers.len() {
        let h = &song.headers[mi];
        let mut map: std::collections::BTreeMap<u32, f32> = Default::default();
        for &ti in tracks {
            let t = &song.tracks[ti];
            let Some(m) = t.measures.get(mi) else { continue };
            for v in 0..2 {
                let mut pos = 0;
                for b in &m.voices[v] {
                    let mut w = base_w(b.dur.value) * unit;
                    if b.dur.dotted {
                        w *= 1.15;
                    }
                    if b.notes.iter().any(|n| n.fret >= 10) {
                        w *= 1.1;
                    }
                    let e = map.entry(pos).or_insert(w);
                    *e = e.min(w).max(unit * 0.8);
                    pos += b.dur.ticks();
                }
                let show_slot = (ti == cur.track && v == cur.voice) || v == 0;
                if show_slot && (pos < h.length() || m.voices[v].is_empty()) {
                    map.entry(pos).or_insert(unit * 1.2);
                }
            }
        }
        if map.is_empty() {
            map.insert(0, unit * 1.2);
        }
        let mut onsets = vec![];
        let mut cx = 0.0;
        for (t, w) in map {
            onsets.push((t, cx, w));
            cx += w;
        }
        all.push(MLayout {
            mi,
            x: 0.0,
            w: 0.0,
            lead: 0.0,
            clef: false,
            key: false,
            time: false,
            onsets,
            natural: cx,
            bar_len: h.length().max(1),
        });
    }
    let mut systems = vec![];
    let mut cur_sys: Vec<MLayout> = vec![];
    let mut used = 0.0;
    let lead_for = |mi: usize, first: bool| -> (f32, bool, bool, bool) {
        let h = &song.headers[mi];
        let prev = if mi > 0 { Some(&song.headers[mi - 1]) } else { None };
        let key_change = prev.map(|p| p.key != h.key).unwrap_or(true);
        let time_change = prev.map(|p| p.num != h.num || p.den != h.den).unwrap_or(true);
        let mut l = 4.0;
        let (clef, key) = (first, first || key_change);
        if clef {
            l += 30.0 * o.zoom;
        }
        if key {
            l += key_count(h.key) as f32 * 7.0 * o.zoom + 2.0;
        }
        if time_change {
            l += 16.0 * o.zoom;
        }
        if h.repeat_open {
            l += 12.0 * o.zoom;
        }
        (l, clef, key, time_change)
    };
    for mut ml in all {
        let first = cur_sys.is_empty();
        let (lead, clef, key, time) = lead_for(ml.mi, first);
        let w = (lead + 20.0 + ml.natural).max(50.0 * o.zoom).min(avail.max(60.0));
        if !first && used + w > avail {
            systems.push(System { measures: std::mem::take(&mut cur_sys) });
            used = 0.0;
            let (lead, clef, key, time) = lead_for(ml.mi, true);
            ml.lead = lead;
            ml.clef = clef;
            ml.key = key;
            ml.time = time;
            ml.w = (lead + 20.0 + ml.natural).max(50.0 * o.zoom).min(avail.max(60.0));
        } else {
            ml.lead = lead;
            ml.clef = clef;
            ml.key = key;
            ml.time = time;
            ml.w = w;
        }
        used += ml.w;
        cur_sys.push(ml);
    }
    if !cur_sys.is_empty() {
        systems.push(System { measures: cur_sys });
    }
    let n = systems.len();
    for (si, s) in systems.iter_mut().enumerate() {
        let total: f32 = s.measures.iter().map(|m| m.w).sum();
        let stretch = si + 1 < n || total > avail * 0.7;
        let extra = if stretch { (avail - total).max(0.0) } else { 0.0 };
        let cnt = s.measures.len() as f32;
        let mut x = x0;
        for m in &mut s.measures {
            m.w += extra / cnt;
            m.x = x;
            x += m.w;
        }
    }
    systems
}

/// diatonic step of a MIDI pitch + accidental (-1 flat, 0, 1 sharp) for the key (including E#, B#, Cb, Fb)
fn spell(p: i32, key: i8) -> (i32, i32) {
    let pc = p.rem_euclid(12);
    let oct = p.div_euclid(12) - 1;
    let (letter, acc, oct_adj) = if key <= -7 && pc == 4 {
        (3, -1, 0) // Fb
    } else if key <= -6 && pc == 11 {
        (0, -1, 1) // Cb (next octave)
    } else if key >= 6 && pc == 5 {
        (2, 1, 0) // E#
    } else if key >= 7 && pc == 0 {
        (6, 1, -1) // B# (prev octave)
    } else if key < 0 {
        let (l, a) = [(0, 0), (1, -1), (1, 0), (2, -1), (2, 0), (3, 0), (4, -1), (4, 0), (5, -1), (5, 0), (6, -1), (6, 0)][pc as usize];
        (l, a, 0)
    } else {
        let (l, a) = [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (3, 0), (3, 1), (4, 0), (4, 1), (5, 0), (5, 1), (6, 0)][pc as usize];
        (l, a, 0)
    };
    ((oct + oct_adj) * 7 + letter, acc)
}

fn key_alter(letter: i32, key: i8) -> i32 {
    // sharps: F C G D A E B ; flats: B E A D G C F
    const SH: [i32; 7] = [3, 0, 4, 1, 5, 2, 6];
    const FL: [i32; 7] = [6, 2, 5, 1, 4, 0, 3];
    let l = letter.rem_euclid(7);
    if key > 0 && SH[..key_count(key)].contains(&l) {
        1
    } else if key < 0 && FL[..key_count(key)].contains(&l) {
        -1
    } else {
        0
    }
}

fn font(sz: f32) -> FontId {
    FontId::new(sz, FontFamily::Proportional)
}
fn music_font(sz: f32) -> FontId {
    FontId::new(sz, FontFamily::Name("music".into()))
}

pub fn draw(p: &Painter, song: &Song, cur: &Cursor, playing: Option<(usize, u32)>, o: &ViewOpts, origin: Pos2, has_music_font: bool) -> DrawOut {
    let mut out = DrawOut { hits: vec![], cursor_rect: None, play_rect: None, height: 120.0, measure_rects: vec![] };
    if song.tracks.is_empty() || song.headers.is_empty() {
        return out;
    }
    let pal = o.palette;
    let z = o.zoom;
    let left_margin = if o.multitrack { 68.0 * z } else { 30.0 * z };
    let page_l = origin.x + left_margin;
    let avail = (o.width - left_margin - 30.0 * z).max(80.0);
    let tracks: Vec<usize> = if o.multitrack {
        (0..song.tracks.len()).collect()
    } else {
        vec![cur.track.min(song.tracks.len() - 1)]
    };
    let systems = layout(song, &tracks, cur, o, page_l, avail);
    let clip = p.clip_rect();
    // header
    let mut y = origin.y + 24.0 * z;
    let cx = origin.x + o.width / 2.0;
    let title = if song.title.is_empty() { "Sin título".to_string() } else { song.title.clone() };
    p.text(pos2(cx, y), Align2::CENTER_TOP, &title, font(26.0 * z), pal.ink);
    y += 34.0 * z;
    if !song.subtitle.is_empty() {
        p.text(pos2(cx, y), Align2::CENTER_TOP, &song.subtitle, font(15.0 * z), pal.grey);
        y += 20.0 * z;
    }
    if !song.artist.is_empty() {
        p.text(pos2(cx, y), Align2::CENTER_TOP, &song.artist, font(15.0 * z), pal.grey);
        y += 20.0 * z;
    }
    let mut right = vec![];
    if !song.music.is_empty() {
        right.push(format!("Música: {}", song.music));
    }
    if !song.words.is_empty() {
        right.push(format!("Letra: {}", song.words));
    }
    if !song.tab.is_empty() {
        right.push(format!("Tab: {}", song.tab));
    }
    for r in &right {
        p.text(pos2(origin.x + o.width - 30.0 * z, y), Align2::RIGHT_TOP, r, font(11.0 * z), pal.ink);
        y += 14.0 * z;
    }
    let t0 = &song.tracks[tracks[0]];
    if !t0.percussion && !o.multitrack {
        let std6 = [64u8, 59, 55, 50, 45, 40];
        if t0.strings.as_slice() != std6 {
            let names: Vec<String> = t0.strings.iter().rev().map(|&s| NOTE_NAMES[(s % 12) as usize].to_string()).collect();
            p.text(pos2(page_l, y), Align2::LEFT_TOP, format!("Afinación: {}", names.join(" ")), font(11.0 * z), pal.accent_red);
            y += 14.0 * z;
        }
        if t0.capo > 0 {
            p.text(pos2(page_l, y), Align2::LEFT_TOP, format!("Cejilla en traste {}", t0.capo), font(11.0 * z), pal.ink);
            y += 14.0 * z;
        }
    }
    p.text(pos2(page_l, y), Align2::LEFT_TOP, format!("♩ = {}", song.tempo), font(13.0 * z), pal.ink);
    y += 22.0 * z;

    let gap = 8.0 * z; // notation line gap
    let sgap = 13.0 * z; // tab string gap
    let starts_tempo = song.tempo;
    let _ = starts_tempo;
    for sys in &systems {
        let sys_top = y;
        // per-track staffs
        let mut ty = y + 30.0 * z; // room for texts/markers
        let mut sys_bottom = ty;
        let mut staff_rows: Vec<(usize, f32, f32)> = vec![]; // track, notation top, tab top
        for &ti in &tracks {
            let t = &song.tracks[ti];
            let mut ntop = -1.0;
            if o.notation {
                ntop = ty + 26.0 * z;
                ty = ntop + 4.0 * gap + 30.0 * z;
            }
            let mut ttop = -1.0;
            if o.tab {
                ty += 18.0 * z; // effects lane
                ttop = ty;
                ty = ttop + (t.strings.len().max(1) - 1) as f32 * sgap + 22.0 * z;
            }
            if o.multitrack {
                ty += 8.0 * z;
            }
            staff_rows.push((ti, ntop, ttop));
            sys_bottom = ty;
        }
        let visible = sys_bottom >= clip.top() - 50.0 && sys_top <= clip.bottom() + 50.0;
        // measure rects for scrolling / clicks even if invisible
        for ml in &sys.measures {
            out.measure_rects.push((ml.mi, Rect::from_min_max(pos2(ml.x, sys_top), pos2(ml.x + ml.w, sys_bottom))));
        }
        if visible {
            draw_system(p, song, sys, &staff_rows, cur, playing, o, has_music_font, sys_top, gap, sgap, &mut out);
        } else {
            // still register hits for cursor scroll
            for ml in &sys.measures {
                if ml.mi == cur.measure {
                    out.cursor_rect = Some(Rect::from_min_max(pos2(ml.x, sys_top), pos2(ml.x + ml.w, sys_bottom)));
                }
                if let Some((pm, _)) = playing {
                    if pm == ml.mi {
                        out.play_rect = Some(Rect::from_min_max(pos2(ml.x, sys_top), pos2(ml.x + ml.w, sys_bottom)));
                    }
                }
            }
        }
        y = sys_bottom + 14.0 * z;
    }
    out.height = y - origin.y + 40.0;
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_system(p: &Painter, song: &Song, sys: &System, rows: &[(usize, f32, f32)], cur: &Cursor, playing: Option<(usize, u32)>, o: &ViewOpts, mf: bool, sys_top: f32, gap: f32, sgap: f32, out: &mut DrawOut) {
    let pal = o.palette;
    let z = o.zoom;
    let x_start = sys.measures.first().map(|m| m.x).unwrap_or(0.0);
    let x_end = sys.measures.last().map(|m| m.x + m.w).unwrap_or(0.0);
    let thin = Stroke::new(1.0_f32, pal.staff_line);
    let ink1 = Stroke::new(1.0_f32, pal.ink);
    for &(ti, ntop, ttop) in rows {
        let t = &song.tracks[ti];
        let ns = t.strings.len().max(1);
        if o.multitrack {
            let yy = if ntop > 0.0 { ntop + 2.0 * gap } else { ttop + (ns - 1) as f32 * sgap / 2.0 };
            let raw_col = Color32::from_rgb(t.color[0], t.color[1], t.color[2]);
            let swatch_r = Rect::from_center_size(pos2(x_start - 58.0 * z, yy), vec2(4.0 * z, 12.0 * z));
            p.rect_filled(swatch_r, 1.5, raw_col);
            p.text(
                pos2(x_start - 52.0 * z, yy),
                Align2::LEFT_CENTER,
                t.name.chars().take(8).collect::<String>(),
                font(9.5 * z),
                pal.ink,
            );
        }
        if ntop > 0.0 {
            for k in 0..5 {
                let yy = ntop + k as f32 * gap;
                p.line_segment([pos2(x_start, yy), pos2(x_end, yy)], thin);
            }
        }
        if ttop > 0.0 {
            for k in 0..ns {
                let yy = ttop + k as f32 * sgap;
                p.line_segment([pos2(x_start, yy), pos2(x_end, yy)], thin);
            }
        }
        // left bracket line
        let top = if ntop > 0.0 { ntop } else { ttop };
        let bot = if ttop > 0.0 { ttop + (ns - 1) as f32 * sgap } else { ntop + 4.0 * gap };
        p.line_segment([pos2(x_start, top), pos2(x_start, bot)], ink1);
        let bass = !t.percussion && t.lowest() < 35;
        // Guitars (24..31), electric/acoustic bass (32..39), and banjo (105) transpose +12 (8vb).
        // Pianos/keyboards (0..23), strings, winds, vocals, synths read at concert pitch (+0).
        let is_8vb = !t.percussion && ((24..=39).contains(&t.program) || t.program == 105);
        for ml in &sys.measures {
            let mi = ml.mi;
            let h = &song.headers[mi];
            let Some(m) = t.measures.get(mi) else { continue };
            let x = ml.x;
            // bar lines
            let xr = x + ml.w;
            let bar_err = (0..2).any(|v| !m.voices[v].is_empty() && m.ticks(v) != h.length());
            let barcol = if bar_err { pal.accent_red } else { pal.ink };
            if ntop > 0.0 {
                p.line_segment([pos2(xr, ntop), pos2(xr, ntop + 4.0 * gap)], Stroke::new(1.0_f32, pal.ink));
            }
            if ttop > 0.0 {
                p.line_segment([pos2(xr, ttop), pos2(xr, ttop + (ns - 1) as f32 * sgap)], Stroke::new(1.0_f32, pal.ink));
            }
            if h.double_bar {
                let xx = xr - 3.0;
                p.line_segment([pos2(xx, top), pos2(xx, bot)], ink1);
            }
            if h.repeat_open {
                let xx = x + if ml.clef || ml.key || ml.time { ml.lead - 12.0 * z } else { 2.0 };
                p.line_segment([pos2(xx, top), pos2(xx, bot)], Stroke::new(3.0_f32, pal.ink));
                p.line_segment([pos2(xx + 4.0, top), pos2(xx + 4.0, bot)], ink1);
                for (a, b) in [(ntop, 4.0 * gap), (ttop, (ns - 1) as f32 * sgap)] {
                    if a > 0.0 {
                        p.circle_filled(pos2(xx + 8.0, a + b * 0.38), 1.6 * z, pal.ink);
                        p.circle_filled(pos2(xx + 8.0, a + b * 0.62), 1.6 * z, pal.ink);
                    }
                }
            }
            if h.repeat_close > 0 {
                p.line_segment([pos2(xr - 1.5, top), pos2(xr - 1.5, bot)], Stroke::new(3.0_f32, pal.ink));
                p.line_segment([pos2(xr - 5.0, top), pos2(xr - 5.0, bot)], ink1);
                for (a, b) in [(ntop, 4.0 * gap), (ttop, (ns - 1) as f32 * sgap)] {
                    if a > 0.0 {
                        p.circle_filled(pos2(xr - 9.0, a + b * 0.38), 1.6 * z, pal.ink);
                        p.circle_filled(pos2(xr - 9.0, a + b * 0.62), 1.6 * z, pal.ink);
                    }
                }
                if ti == rows[0].0 {
                    p.text(pos2(xr - 12.0 * z, top - 3.0), Align2::RIGHT_BOTTOM, format!("x{}", h.repeat_close as u32 + 1), font(11.0 * z), pal.ink);
                }
            }
            // measure number & markers on first row
            if ti == rows[0].0 {
                p.text(pos2(x + 2.0, top - 3.0), Align2::LEFT_BOTTOM, format!("{}", mi + 1), font(9.0 * z), if barcol == pal.accent_red { pal.accent_red } else { pal.bar_num });
                if let Some(mk) = &h.marker {
                    p.text(pos2(x + 16.0 * z, sys_top + 2.0), Align2::LEFT_TOP, &mk.title, FontId::new(13.0 * z, FontFamily::Proportional), pal.accent_red);
                }
                if h.alt != 0 {
                    let nums: Vec<String> = (0..8).filter(|b| h.alt & (1 << b) != 0).map(|b| format!("{}.", b + 1)).collect();
                    let yy = sys_top + 18.0 * z;
                    p.line_segment([pos2(x + 2.0, yy + 10.0), pos2(x + 2.0, yy)], ink1);
                    p.line_segment([pos2(x + 2.0, yy), pos2(xr - 4.0, yy)], ink1);
                    p.text(pos2(x + 5.0, yy + 1.0), Align2::LEFT_TOP, nums.join(" "), font(10.0 * z), pal.ink);
                }
            }
            // clef / key / time
            let mut lx = x + 4.0;
            if ml.clef {
                if ntop > 0.0 {
                    if t.percussion {
                        p.rect_filled(Rect::from_min_size(pos2(lx + 8.0, ntop + gap), vec2(3.0 * z, 2.0 * gap)), 0.0, pal.ink);
                        p.rect_filled(Rect::from_min_size(pos2(lx + 14.0, ntop + gap), vec2(3.0 * z, 2.0 * gap)), 0.0, pal.ink);
                    } else if mf {
                        let (g, dy) = if bass { ("\u{1D122}", 1.0 * gap) } else { ("\u{1D11E}", 3.0 * gap) };
                        p.text(pos2(lx + 2.0, ntop + dy), Align2::LEFT_CENTER, g, music_font(gap * 4.6), pal.ink);
                    } else {
                        p.text(pos2(lx + 2.0, ntop + 2.0 * gap), Align2::LEFT_CENTER, if bass { "F" } else { "G" }, font(gap * 3.0), pal.ink);
                    }
                    if is_8vb {
                        p.text(pos2(lx + 9.0 * z, ntop + 4.0 * gap + 10.0 * z), Align2::CENTER_CENTER, "8", font(8.0 * z), pal.ink);
                    }
                }
                if ttop > 0.0 {
                    let mid = ttop + (ns - 1) as f32 * sgap / 2.0;
                    let lab = ["T", "A", "B"];
                    for (k, l) in lab.iter().enumerate() {
                        p.text(pos2(lx + 9.0 * z, mid + (k as f32 - 1.0) * 11.0 * z), Align2::CENTER_CENTER, *l, FontId::new(11.0 * z, FontFamily::Proportional), pal.ink);
                    }
                }
                lx += 30.0 * z;
            }
            if ml.key && ntop > 0.0 && !t.percussion {
                let n = key_count(h.key);
                const SHP: [i32; 7] = [8, 5, 9, 6, 3, 7, 4]; // treble staff steps above bottom line (F5 C5 G5 D5 A4 E5 B4)
                const FLP: [i32; 7] = [4, 7, 3, 6, 2, 5, 1];
                for k in 0..n {
                    let st = if h.key > 0 { SHP[k] } else { FLP[k] } - if bass { 2 } else { 0 };
                    let yy = ntop + 4.0 * gap - st as f32 * gap / 2.0;
                    p.text(pos2(lx + k as f32 * 7.0 * z, yy), Align2::LEFT_CENTER, if h.key > 0 { "♯" } else { "♭" }, font(gap * 1.8), pal.ink);
                }
                lx += n as f32 * 7.0 * z + 2.0;
            } else if ml.key {
                lx += key_count(h.key) as f32 * 7.0 * z + 2.0;
            }
            if ml.time {
                for (a, hh) in [(ntop, 4.0 * gap), (ttop, (ns - 1) as f32 * sgap)] {
                    if a > 0.0 {
                        let fs = if hh > 30.0 { 15.0 * z } else { 12.0 * z };
                        p.text(pos2(lx + 6.0 * z, a + hh * 0.27), Align2::CENTER_CENTER, format!("{}", h.num), FontId::new(fs, FontFamily::Proportional), pal.ink);
                        p.text(pos2(lx + 6.0 * z, a + hh * 0.73), Align2::CENTER_CENTER, format!("{}", h.den), FontId::new(fs, FontFamily::Proportional), pal.ink);
                    }
                }
            }
            // highlight current measure / beat
            let is_cur = ti == cur.track && mi == cur.measure;
            for v in 0..2 {
                let voice = &m.voices[v];
                let mut pos = 0u32;
                let mut accs: std::collections::HashMap<i32, i32> = Default::default();
                // beam groups
                let positions: Vec<u32> = voice
                    .iter()
                    .scan(0u32, |acc, b| {
                        let r = *acc;
                        *acc += b.dur.ticks();
                        Some(r)
                    })
                    .collect();
                let mut stem_tips: Vec<Option<(f32, f32, f32, u8, bool, Color32)>> = vec![None; voice.len()];
                for (bi, b) in voice.iter().enumerate() {
                    let bx = ml.x_of(pos);
                    let sw = ml.slot_w(pos);
                    let is_play = playing
                        .map(|(pm, pt)| pm == mi && pt >= pos && pt < pos + b.dur.ticks().max(1))
                        .unwrap_or(false);
                    let base_col = if crate::defaults::GREY_OTHER_VOICE && ti == cur.track && v != cur.voice && !m.voices[cur.voice.min(1)].is_empty() { pal.grey } else if v == 1 { pal.voice2 } else { pal.ink };
                    let col = if is_play { pal.play_accent } else { base_col };
                    let rect_top = if ntop > 0.0 { ntop - 20.0 * z } else { ttop - 18.0 * z };
                    let rect_bot = if ttop > 0.0 { ttop + (ns - 1) as f32 * sgap + 8.0 } else { ntop + 4.0 * gap + 20.0 * z };
                    let brect = Rect::from_min_max(pos2(bx - sw * 0.35, rect_top), pos2(bx + sw * 0.55, rect_bot));
                    if is_play {
                        p.rect_filled(brect, 3.0, pal.play_fill);
                        out.play_rect = Some(brect);
                    }
                    if is_cur && v == cur.voice && bi == cur.beat {
                        p.rect_filled(brect, 2.0, pal.cursor_fill);
                    }
                    out.hits.push(Hit { rect: brect, track: ti, measure: mi, voice: v, beat: bi, tab_top: ttop, gap: sgap, nstr: ns });
                    // ---- tablature
                    if ttop > 0.0 {
                        for n in &b.notes {
                            let yy = ttop + (n.string as f32 - 1.0) * sgap;
                            let label = if t.percussion {
                                format!("{}", n.fret)
                            } else {
                                match n.kind {
                                    NoteKind::Dead => "X".to_string(),
                                    NoteKind::Tie => format!("({})", n.fret),
                                    _ if n.fx.ghost => format!("({})", n.fret),
                                    _ => format!("{}", n.fret),
                                }
                            };
                            let label = if n.fx.harmonic == 1 { format!("<{}>", n.fret) } else { label };
                            let fid = FontId::new(11.0 * z, FontFamily::Proportional);
                            let gal = p.layout_no_wrap(label.clone(), fid.clone(), col);
                            let r = Rect::from_center_size(pos2(bx, yy), gal.size() + vec2(2.0, -2.0));
                            p.rect_filled(r, 0.0, pal.paper);
                            let tc = if n.kind == NoteKind::Tie { pal.grey } else { col };
                            p.text(pos2(bx, yy), Align2::CENTER_CENTER, label, fid, tc);
                            // slide / hammer to the next beat
                            if let Some(nb) = voice.get(bi + 1) {
                                if let Some(nn) = nb.note(n.string) {
                                    let nx = ml.x_of(pos + b.dur.ticks());
                                    if n.fx.hammer {
                                        let mid = pos2((bx + nx) / 2.0, yy - 10.0 * z);
                                        p.add(Shape::QuadraticBezier(egui::epaint::QuadraticBezierShape::from_points_stroke([pos2(bx + 3.0, yy - 6.0 * z), mid, pos2(nx - 3.0, yy - 6.0 * z)], false, Color32::TRANSPARENT, Stroke::new(1.0_f32, col))));
                                        let lab = if nn.fret >= n.fret { "H" } else { "P" };
                                        p.text(pos2((bx + nx) / 2.0, yy - 13.0 * z), Align2::CENTER_BOTTOM, lab, font(8.0 * z), col);
                                    }
                                    if n.fx.slide & 3 != 0 {
                                        let up = nn.fret > n.fret;
                                        let (a, bb) = if up { (yy + 3.0, yy - 3.0) } else { (yy - 3.0, yy + 3.0) };
                                        p.line_segment([pos2(bx + 7.0 * z, a), pos2(nx - 7.0 * z, bb)], Stroke::new(1.0_f32, col));
                                    }
                                }
                            }
                            if n.fx.slide & 12 != 0 {
                                let d = if n.fx.slide & 4 != 0 { 4.0 } else { -4.0 };
                                p.line_segment([pos2(bx + 7.0 * z, yy - d * 0.5), pos2(bx + 15.0 * z, yy + d)], Stroke::new(1.0_f32, col));
                            }
                            if n.fx.slide & 48 != 0 {
                                let d = if n.fx.slide & 16 != 0 { 4.0 } else { -4.0 };
                                p.line_segment([pos2(bx - 15.0 * z, yy + d), pos2(bx - 7.0 * z, yy - d * 0.5)], Stroke::new(1.0_f32, col));
                            }
                            if let Some(bend) = &n.fx.bend {
                                let mv = bend.max_value();
                                let top_y = ttop - 14.0 * z;
                                let x1 = bx + 6.0 * z;
                                let x2 = bx + sw * 0.5;
                                p.add(Shape::QuadraticBezier(egui::epaint::QuadraticBezierShape::from_points_stroke([pos2(x1, yy), pos2(x2, yy), pos2(x2, top_y + 4.0)], false, Color32::TRANSPARENT, Stroke::new(1.0_f32, col))));
                                p.add(Shape::convex_polygon(vec![pos2(x2, top_y), pos2(x2 - 3.0, top_y + 5.0), pos2(x2 + 3.0, top_y + 5.0)], col, Stroke::NONE));
                                let lab = match mv {
                                    100 => "full".to_string(),
                                    50 => "½".to_string(),
                                    25 => "¼".to_string(),
                                    x if x % 100 == 0 => format!("{}", x / 100),
                                    x => format!("{:.1}", x as f32 / 100.0),
                                };
                                p.text(pos2(x2, top_y - 1.0), Align2::CENTER_BOTTOM, lab, font(8.0 * z), col);
                            }
                            if let Some(g) = &n.fx.grace {
                                p.text(pos2(bx - 12.0 * z, yy), Align2::CENTER_CENTER, format!("{}", g.fret), font(8.0 * z), col);
                            }
                        }
                        // effect lane above the tab
                        let lane = ttop - 14.0 * z;
                        let mut fx_txt: Vec<&str> = vec![];
                        if b.notes.iter().any(|n| n.fx.palm_mute) {
                            fx_txt.push("P.M.");
                        }
                        if b.notes.iter().any(|n| n.fx.let_ring) {
                            fx_txt.push("let ring");
                        }
                        if b.notes.iter().any(|n| n.fx.vibrato) || b.fx.vibrato_wide {
                            fx_txt.push("~~");
                        }
                        if b.notes.iter().any(|n| n.fx.harmonic >= 2) {
                            fx_txt.push("A.H.");
                        }
                        if b.notes.iter().any(|n| n.fx.tremolo != 0) {
                            fx_txt.push("///");
                        }
                        if b.notes.iter().any(|n| n.fx.trill.is_some()) {
                            fx_txt.push("tr");
                        }
                        match b.fx.tap {
                            1 => fx_txt.push("T"),
                            2 => fx_txt.push("S"),
                            3 => fx_txt.push("P"),
                            _ => {}
                        }
                        if b.fx.tremolo_bar.is_some() {
                            fx_txt.push("w/bar");
                        }
                        if b.fx.fade_in {
                            fx_txt.push("<");
                        }
                        if !fx_txt.is_empty() {
                            let fx_y = if b.notes.iter().any(|n| n.fx.bend.is_some()) { lane - 9.0 * z } else { lane };
                            p.text(pos2(bx, fx_y), Align2::CENTER_CENTER, fx_txt.join(" "), font(8.5 * z), col);
                        }
                        if b.fx.stroke != 0 && !b.notes.is_empty() {
                            let a = ttop;
                            let bb = ttop + (ns - 1) as f32 * sgap;
                            let xx = bx - 9.0 * z;
                            p.line_segment([pos2(xx, a), pos2(xx, bb)], Stroke::new(1.0_f32, col));
                            let (tip, dir) = if b.fx.stroke > 0 { (a, 1.0) } else { (bb, -1.0) };
                            p.add(Shape::convex_polygon(vec![pos2(xx, tip), pos2(xx - 3.0, tip + 5.0 * dir), pos2(xx + 3.0, tip + 5.0 * dir)], col, Stroke::NONE));
                        }
                        if b.notes.is_empty() && ntop < 0.0 {
                            // rest in tab-only view
                            draw_rest(p, b.dur.value, pos2(bx, ttop + (ns - 1) as f32 * sgap / 2.0), sgap * 0.6, col);
                        }
                    }
                    // text and chord above
                    let above = if ntop > 0.0 { ntop - 18.0 * z } else { ttop - 22.0 * z };
                    if let Some(c) = &b.chord {
                        p.text(pos2(bx, above - 8.0 * z), Align2::CENTER_BOTTOM, c, FontId::new(12.0 * z, FontFamily::Proportional), pal.accent_red);
                    }
                    if let Some(tx) = &b.text {
                        p.text(pos2(bx, above), Align2::LEFT_BOTTOM, tx, FontId::new(10.0 * z, FontFamily::Proportional), pal.ink);
                    }
                    if let Some(tp) = b.tempo {
                        if ti == rows[0].0 && v == 0 && (mi > 0 || pos > 0) {
                            p.text(pos2(bx, sys_top + 4.0), Align2::LEFT_TOP, format!("♩ = {tp}"), font(11.0 * z), pal.ink);
                        }
                    }
                    // ---- standard notation
                    if ntop > 0.0 {
                        let bottom = ntop + 4.0 * gap;
                        let ref_step = if bass { 18 } else { 30 };
                        if b.notes.is_empty() {
                            let ry = ntop + 2.0 * gap + if v == 1 { gap * 1.5 } else if !m.voices[1].is_empty() { -gap * 1.5 } else { 0.0 };
                            draw_rest(p, b.dur.value, pos2(bx, ry), gap, col);
                            if b.dur.dotted {
                                p.circle_filled(pos2(bx + gap * 1.2, ry - gap * 0.5), 1.5 * z, col);
                            }
                        } else {
                            let mut ys = vec![];
                            for n in &b.notes {
                                let (step, acc, y) = if t.percussion {
                                    let st = drum_step(n.fret);
                                    (st, 0, bottom - st as f32 * gap / 2.0)
                                } else {
                                    let pitch = t.pitch(n) as i32 + if is_8vb { 12 } else { 0 };
                                    let (st, acc) = spell(pitch, h.key);
                                    (st - ref_step, acc, bottom - (st - ref_step) as f32 * gap / 2.0)
                                };
                                ys.push(y);
                                // ledger lines
                                let mut k = -2;
                                while k >= step {
                                    let ly = bottom - k as f32 * gap / 2.0;
                                    p.line_segment([pos2(bx - gap * 1.0, ly), pos2(bx + gap * 1.0, ly)], Stroke::new(1.0_f32, pal.ink));
                                    k -= 2;
                                }
                                let mut k = 10;
                                while k <= step {
                                    let ly = bottom - k as f32 * gap / 2.0;
                                    p.line_segment([pos2(bx - gap * 1.0, ly), pos2(bx + gap * 1.0, ly)], Stroke::new(1.0_f32, pal.ink));
                                    k += 2;
                                }
                                // accidental
                                if !t.percussion {
                                    let abs_step = step + ref_step;
                                    let natural_in_key = key_alter(abs_step, h.key);
                                    let shown = *accs.get(&abs_step).unwrap_or(&natural_in_key);
                                    let real = acc;
                                    if real != shown {
                                        let sym = match real {
                                            1 => "♯",
                                            -1 => "♭",
                                            _ => "♮",
                                        };
                                        p.text(pos2(bx - gap * 1.4, y), Align2::CENTER_CENTER, sym, font(gap * 1.7), col);
                                        accs.insert(abs_step, real);
                                    }
                                }
                                let r = vec2(gap * 0.62, gap * 0.46);
                                if t.percussion && matches!(n.fret, 42 | 44 | 46 | 49 | 51 | 52 | 53 | 55 | 57 | 59) {
                                    let s = Stroke::new(1.4_f32, col);
                                    p.line_segment([pos2(bx - r.x, y - r.y), pos2(bx + r.x, y + r.y)], s);
                                    p.line_segment([pos2(bx - r.x, y + r.y), pos2(bx + r.x, y - r.y)], s);
                                } else if b.dur.value <= 2 {
                                    p.add(Shape::ellipse_stroke(pos2(bx, y), r, Stroke::new(1.5_f32, col)));
                                } else {
                                    p.add(Shape::ellipse_filled(pos2(bx, y), r, col));
                                }
                                if n.kind == NoteKind::Dead {
                                    p.text(pos2(bx + gap * 1.0, y), Align2::LEFT_CENTER, "x", font(gap), col);
                                }
                                if b.dur.dotted {
                                    p.circle_filled(pos2(bx + gap * 1.1, y - if step % 2 == 0 { gap * 0.4 } else { 0.0 }), 1.5 * z, col);
                                }
                                if n.kind == NoteKind::Tie {
                                    let px = if bi > 0 {
                                        ml.x_of(positions[bi - 1])
                                    } else {
                                        (ml.x + ml.lead).max(ml.x + 2.0)
                                    };
                                    let mid = pos2((px + bx) / 2.0, y + gap * 1.0);
                                    p.add(Shape::QuadraticBezier(egui::epaint::QuadraticBezierShape::from_points_stroke([pos2(px + 4.0, y + gap * 0.5), mid, pos2(bx - 4.0, y + gap * 0.5)], false, Color32::TRANSPARENT, Stroke::new(1.0_f32, col))));
                                }
                            }
                            if b.dur.value >= 2 {
                                let ymin = ys.iter().cloned().fold(f32::MAX, f32::min);
                                let ymax = ys.iter().cloned().fold(f32::MIN, f32::max);
                                let mid = ntop + 2.0 * gap;
                                let up = if !m.voices[1].is_empty() { v == 0 } else { (ymin + ymax) / 2.0 > mid };
                                stem_tips[bi] = Some((bx, ymin, ymax, b.dur.value, up, col));
                            }
                        }
                    }
                    pos += b.dur.ticks();
                }
                // Draw unified stems, beams, flags, and tuplet numbers
                if ntop > 0.0 {
                    let voice_col = if crate::defaults::GREY_OTHER_VOICE && ti == cur.track && v != cur.voice && !m.voices[cur.voice.min(1)].is_empty() {
                        pal.grey
                    } else if v == 1 {
                        pal.voice2
                    } else {
                        pal.ink
                    };
                    draw_stems_and_beams(p, voice, &positions, &stem_tips, h, ntop, gap, !m.voices[1].is_empty(), v, voice_col);
                }
                if v == 0 && voice.is_empty() && m.voices[1].is_empty() {
                    let cx = ml.x + ml.lead + (ml.w - ml.lead) / 2.0;
                    if ntop > 0.0 {
                        draw_rest(p, 1, pos2(cx, ntop + 2.0 * gap), gap, pal.grey);
                    } else if ttop > 0.0 {
                        draw_rest(p, 1, pos2(cx, ttop + (ns - 1) as f32 * sgap / 2.0), sgap * 0.6, pal.grey);
                    }
                }
                // placeholder slot (empty position at the end) for the cursor
                let fill = m.ticks(v);
                if (fill < h.length() || voice.is_empty()) && (v == 0 || (ti == cur.track && v == cur.voice)) {
                    let bx = ml.x_of(fill);
                    let sw = ml.slot_w(fill).max(14.0);
                    let rect_top = if ntop > 0.0 { ntop - 20.0 * z } else { ttop - 18.0 * z };
                    let rect_bot = if ttop > 0.0 { ttop + (ns - 1) as f32 * sgap + 8.0 } else { ntop + 4.0 * gap + 20.0 * z };
                    let brect = Rect::from_min_max(pos2(bx - sw * 0.35, rect_top), pos2(bx + sw * 0.55, rect_bot));
                    out.hits.push(Hit { rect: brect, track: ti, measure: mi, voice: v, beat: voice.len(), tab_top: ttop, gap: sgap, nstr: ns });
                    if is_cur && v == cur.voice && cur.beat >= voice.len() {
                        p.rect_filled(brect, 2.0, pal.cursor_fill);
                    }
                }
            }
            // cursor box on the current string
            let cv = cur.voice.min(1);
            if is_cur && ttop > 0.0 {
                let voice = &m.voices[cv];
                let tick: u32 = voice.iter().take(cur.beat).map(|b| b.dur.ticks()).sum();
                let bx = ml.x_of(tick);
                let yy = ttop + (cur.string.max(1) as f32 - 1.0) * sgap;
                let r = Rect::from_center_size(pos2(bx, yy), vec2(16.0 * z, sgap));
                p.rect_stroke(r, 2.0, Stroke::new(1.8_f32, pal.cursor_stroke));
                out.cursor_rect = Some(Rect::from_min_max(pos2(ml.x, sys_top), pos2(ml.x + ml.w, ttop + ns as f32 * sgap + 10.0)));
            } else if is_cur && ntop > 0.0 {
                out.cursor_rect = Some(Rect::from_min_max(pos2(ml.x, sys_top), pos2(ml.x + ml.w, ntop + 4.0 * gap + 20.0)));
                let voice = &m.voices[cv];
                let tick: u32 = voice.iter().take(cur.beat).map(|b| b.dur.ticks()).sum();
                let bx = ml.x_of(tick);
                p.rect_stroke(Rect::from_center_size(pos2(bx, ntop + 2.0 * gap), vec2(14.0 * z, 5.0 * gap)), 2.0, Stroke::new(1.8_f32, pal.cursor_stroke));
            }
            // continuous karaoke playhead sweep line across notation + tab
            if let Some((pm, ptick)) = playing {
                if pm == mi {
                    let frac_x = if h.length() > 0 && m.voices[0].is_empty() && m.voices[1].is_empty() {
                        let start_x = ml.x + ml.lead + 10.0;
                        let span = (ml.w - ml.lead - 20.0).max(8.0);
                        start_x + span * (ptick.min(h.length()) as f32 / h.length() as f32)
                    } else {
                        ml.x_of(ptick.min(h.length()))
                    };
                    let top_line = if ntop > 0.0 { ntop - 16.0 * z } else { ttop - 14.0 * z };
                    let bot_line = if ttop > 0.0 { ttop + (ns - 1) as f32 * sgap + 8.0 * z } else { ntop + 4.0 * gap + 16.0 * z };
                    let glow = Color32::from_rgba_unmultiplied(pal.play_accent.r(), pal.play_accent.g(), pal.play_accent.b(), 65);
                    p.line_segment([pos2(frac_x, top_line), pos2(frac_x, bot_line)], Stroke::new(6.0_f32, glow));
                    p.line_segment([pos2(frac_x, top_line), pos2(frac_x, bot_line)], Stroke::new(2.0_f32, pal.play_accent));
                    if ti == rows[0].0 {
                        let cap = vec![
                            pos2(frac_x - 5.0 * z, top_line - 6.0 * z),
                            pos2(frac_x + 5.0 * z, top_line - 6.0 * z),
                            pos2(frac_x, top_line + 1.0 * z),
                        ];
                        p.add(Shape::convex_polygon(cap, pal.play_accent, Stroke::NONE));
                    }
                    out.play_rect = Some(Rect::from_min_max(pos2(ml.x, sys_top), pos2(ml.x + ml.w, bot_line + 10.0)));
                }
            }
        }
    }
}

fn drum_step(n: u8) -> i32 {
    match n {
        35 | 36 => 1,
        38 | 40 | 37 => 5,
        41 | 43 => 3,
        45 | 47 => 6,
        48 | 50 => 7,
        42 | 44 => 9,
        46 => 9,
        49 | 57 | 55 | 52 => 10,
        51 | 53 | 59 => 8,
        _ => 4,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_stems_and_beams(
    p: &Painter,
    voice: &[Beat],
    positions: &[u32],
    tips: &[Option<(f32, f32, f32, u8, bool, Color32)>],
    h: &Header,
    ntop: f32,
    gap: f32,
    two_voices: bool,
    v: usize,
    beam_col: Color32,
) {
    let group_len = if h.den == 8 && h.num % 3 == 0 {
        QUARTER * 3 / 2
    } else {
        QUARTER * 4 / h.den.max(1) as u32
    };
    let mid = ntop + 2.0 * gap;
    let stem_len = gap * 3.5;

    let mut i = 0;
    while i < voice.len() {
        let Some((bx, ymin, ymax, val, single_up, col)) = tips[i] else {
            i += 1;
            continue;
        };
        if val < 8 {
            // Unbeamed half / quarter note: draw stem + optional tuplet numeral
            let (sx, y0, y1) = if single_up {
                (bx + gap * 0.58, ymax, ymin - stem_len)
            } else {
                (bx - gap * 0.58, ymin, ymax + stem_len)
            };
            p.line_segment([pos2(sx, y0), pos2(sx, y1)], Stroke::new(1.0_f32, col));
            let tp = voice[i].dur.tuplet;
            if tp != (1, 1) {
                let yy = y1 + if single_up { -gap * 0.9 } else { gap * 0.9 };
                p.text(pos2(sx, yy), Align2::CENTER_CENTER, format!("{}", tp.0), FontId::new(gap * 1.15, FontFamily::Proportional), col);
            }
            i += 1;
            continue;
        }
        let g = positions[i] / group_len.max(1);
        let mut j = i;
        while j + 1 < voice.len()
            && matches!(tips[j + 1], Some((_, _, _, v2, _, _)) if v2 >= 8)
            && positions[j + 1] / group_len.max(1) == g
        {
            j += 1;
        }
        if j == i {
            // Single 8th/16th/32nd/64th note: stem + flags + optional tuplet numeral
            let (sx, y0, y1) = if single_up {
                (bx + gap * 0.58, ymax, ymin - stem_len)
            } else {
                (bx - gap * 0.58, ymin, ymax + stem_len)
            };
            p.line_segment([pos2(sx, y0), pos2(sx, y1)], Stroke::new(1.0_f32, col));
            let n = ((val.max(1) as f32).log2() as i32 - 2).clamp(0, 4);
            for k in 0..n {
                let yy = y1 + if single_up { k as f32 * gap * 0.8 } else { -(k as f32) * gap * 0.8 };
                let dy = if single_up { gap * 1.6 } else { -gap * 1.6 };
                p.line_segment([pos2(sx, yy), pos2(sx + gap * 0.9, yy + dy)], Stroke::new(1.6_f32, col));
            }
            let tp = voice[i].dur.tuplet;
            if tp != (1, 1) {
                let yy = y1 + if single_up { -gap * 0.9 } else { gap * 0.9 };
                p.text(pos2(sx, yy), Align2::CENTER_CENTER, format!("{}", tp.0), FontId::new(gap * 1.15, FontFamily::Proportional), col);
            }
        } else {
            // Unified stem direction for the entire beam group so mixed heights never cross noteheads!
            let up = if two_voices {
                v == 0
            } else {
                let sum_mid: f32 = (i..=j)
                    .filter_map(|k| tips[k].map(|t| (t.1 + t.2) * 0.5))
                    .sum();
                let cnt = (j - i + 1) as f32;
                (sum_mid / cnt) > mid
            };
            let tip_y = (i..=j)
                .filter_map(|k| {
                    tips[k].map(|t| if up { t.1 - stem_len } else { t.2 + stem_len })
                })
                .fold(if up { f32::MAX } else { f32::MIN }, |a, b| if up { a.min(b) } else { a.max(b) });

            let mut xs = vec![0.0f32; j - i + 1];
            for k in i..=j {
                if let Some((kbx, kymin, kymax, _, _, kcol)) = tips[k] {
                    let sx = if up { kbx + gap * 0.58 } else { kbx - gap * 0.58 };
                    let y0 = if up { kymax } else { kymin };
                    p.line_segment([pos2(sx, y0), pos2(sx, tip_y)], Stroke::new(1.0_f32, kcol));
                    xs[k - i] = sx;
                }
            }
            let maxl = (i..=j)
                .filter_map(|k| tips[k].map(|t| ((t.3.max(1) as f32).log2() as i32 - 2).clamp(1, 4)))
                .max()
                .unwrap_or(1);
            for l in 0..maxl {
                let yy = tip_y + if up { l as f32 * gap * 0.75 } else { -(l as f32) * gap * 0.75 };
                let mut k = i;
                while k <= j {
                    let lv = |q: usize| {
                        tips[q]
                            .map(|t| ((t.3.max(1) as f32).log2() as i32 - 2).clamp(0, 4))
                            .unwrap_or(0)
                    };
                    if lv(k) > l {
                        let mut e = k;
                        while e < j && lv(e + 1) > l {
                            e += 1;
                        }
                        let x0 = xs[k - i];
                        let x1 = if e > k {
                            xs[e - i]
                        } else if k < j {
                            x0 + gap * 1.2
                        } else {
                            x0 - gap * 1.2
                        };
                        let (a, b) = (x0.min(x1), x0.max(x1));
                        p.rect_filled(Rect::from_min_max(pos2(a, yy - gap * 0.22), pos2(b, yy + gap * 0.22)), 0.0, beam_col);
                        k = e + 1;
                    } else {
                        k += 1;
                    }
                }
            }
            let tp = voice[i].dur.tuplet;
            if tp != (1, 1) {
                let x0 = xs[0];
                let x1 = xs[j - i];
                let yy = tip_y + if up { -gap * 0.9 } else { gap * 0.9 };
                p.text(pos2((x0 + x1) / 2.0, yy), Align2::CENTER_CENTER, format!("{}", tp.0), FontId::new(gap * 1.2, FontFamily::Proportional), beam_col);
            }
        }
        i = j + 1;
    }
}

pub fn draw_rest(p: &Painter, value: u8, c: Pos2, gap: f32, col: Color32) {
    match value.max(1) {
        1 => {
            p.rect_filled(Rect::from_min_size(pos2(c.x - gap * 0.6, c.y - gap), vec2(gap * 1.2, gap * 0.5)), 0.0, col);
        }
        2 => {
            p.rect_filled(Rect::from_min_size(pos2(c.x - gap * 0.6, c.y - gap * 0.5), vec2(gap * 1.2, gap * 0.5)), 0.0, col);
        }
        4 => {
            let pts = vec![
                pos2(c.x - gap * 0.2, c.y - gap * 1.5),
                pos2(c.x + gap * 0.4, c.y - gap * 0.7),
                pos2(c.x - gap * 0.3, c.y + gap * 0.1),
                pos2(c.x + gap * 0.4, c.y + gap * 0.8),
                pos2(c.x - gap * 0.1, c.y + gap * 0.6),
                pos2(c.x + gap * 0.2, c.y + gap * 1.4),
            ];
            p.add(Shape::line(pts, Stroke::new(gap * 0.28, col)));
        }
        v => {
            let n = ((v as f32).log2() as i32 - 2).clamp(1, 4);
            let x0 = c.x + gap * 0.3;
            let y0 = c.y - gap;
            p.line_segment([pos2(x0, y0), pos2(x0 - gap * 0.6, y0 + gap * (1.2 + n as f32 * 0.8))], Stroke::new(1.3_f32, col));
            for k in 0..n {
                let yy = y0 + k as f32 * gap * 0.8;
                let xx = x0 - k as f32 * gap * 0.3;
                p.circle_filled(pos2(xx - gap * 0.6, yy + gap * 0.15), gap * 0.25, col);
                p.line_segment([pos2(xx - gap * 0.6, yy + gap * 0.2), pos2(xx, yy)], Stroke::new(1.2_f32, col));
            }
        }
    }
}

/// Toolbar icon painted with shapes (no font glyph needed).
pub fn paint_icon(p: &Painter, r: Rect, kind: &str, col: Color32) {
    let c = r.center();
    let g = (r.height() * 0.22).max(3.0);
    let head = |filled: bool, at: Pos2| {
        let rr = vec2(g * 0.8, g * 0.58);
        if filled {
            p.add(Shape::ellipse_filled(at, rr, col));
        } else {
            p.add(Shape::ellipse_stroke(at, rr, Stroke::new(1.4_f32, col)));
        }
    };
    match kind {
        "whole" => head(false, c),
        "half" | "quarter" | "8" | "16" => {
            let at = pos2(c.x - g * 0.4, c.y + g * 1.2);
            head(kind != "half", at);
            let sx = at.x + g * 0.72;
            let top = at.y - g * 3.6;
            p.line_segment([pos2(sx, at.y), pos2(sx, top)], Stroke::new(1.2_f32, col));
            let flags = match kind { "8" => 1, "16" => 2, _ => 0 };
            for k in 0..flags {
                let yy = top + k as f32 * g * 0.8;
                p.line_segment([pos2(sx, yy), pos2(sx + g * 0.9, yy + g * 1.4)], Stroke::new(1.5_f32, col));
            }
        }
        "rest" => draw_rest(p, 4, c, g, col),
        "dead" => {
            let s = Stroke::new(1.8_f32, col);
            p.line_segment([pos2(c.x - g, c.y - g), pos2(c.x + g, c.y + g)], s);
            p.line_segment([pos2(c.x - g, c.y + g), pos2(c.x + g, c.y - g)], s);
        }
        _ => {}
    }
}
