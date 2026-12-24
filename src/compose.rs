//! Music theory, fretboard auto-fingering, compact beat/measure serialization for LLMs,
//! scale/harmony analysis, and diatonic harmonization.

use crate::model::*;
use crate::player::sounding_pitch;
use serde_json::{json, Value};

/// Parse a musical pitch like "E2", "F#3", "F♯4", "Bb4", "B♭3", "C5", or a raw MIDI number "40".
pub fn parse_pitch(s: &str) -> Option<u8> {
    let s = s.trim();
    if let Ok(n) = s.parse::<u8>() {
        if n <= 127 {
            return Some(n);
        }
    }
    let mut ci = s.char_indices();
    let (_, first) = ci.next()?;
    let base: i32 = match first.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut alter = 0i32;
    let mut oct_start = s.len();
    for (byte_idx, ch) in ci {
        match ch {
            '#' | '♯' => alter += 1,
            'b' | '♭' => alter -= 1,
            _ => {
                oct_start = byte_idx;
                break;
            }
        }
    }
    if oct_start >= s.len() {
        return None;
    }
    let oct: i32 = s[oct_start..].parse().ok()?;
    let midi = (oct + 1) * 12 + base + alter;
    (0..=127).contains(&midi).then_some(midi as u8)
}

/// Parse common drum names or GM percussion MIDI numbers (27..=87).
pub fn parse_drum(s: &str) -> Option<u8> {
    let low = s.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    if let Ok(n) = low.parse::<u8>() {
        if (27..=87).contains(&n) {
            return Some(n);
        }
    }
    Some(match low.as_str() {
        "kick" | "bd" | "bass_drum" | "bombo" => 36,
        "kick2" | "acoustic_kick" => 35,
        "sidestick" | "rim" | "aro" => 37,
        "snare" | "sd" | "caja" | "tarola" => 38,
        "clap" | "palmas" => 39,
        "electric_snare" | "snare2" => 40,
        "floor_tom_low" | "low_floor_tom" => 41,
        "hihat" | "hh" | "closed_hihat" | "closed_hh" | "charles" => 42,
        "floor_tom" | "high_floor_tom" | "tom_floor" => 43,
        "pedal_hihat" | "pedal_hh" => 44,
        "low_tom" | "tom_low" | "tom3" => 45,
        "open_hihat" | "open_hh" | "ohh" => 46,
        "mid_tom" | "low_mid_tom" | "tom2" => 47,
        "hi_mid_tom" | "tom_mid" => 48,
        "crash" | "crash1" | "platillo" => 49,
        "high_tom" | "tom_high" | "tom1" => 50,
        "ride" | "ride1" => 51,
        "china" | "chinese" => 52,
        "ride_bell" | "bell" => 53,
        "tambourine" | "pandereta" => 54,
        "splash" => 55,
        "cowbell" | "cencerro" => 56,
        "crash2" => 57,
        "ride2" => 59,
        _ => return None,
    })
}

/// Choose the most playable (string 1-based, fret) for a single MIDI pitch on `track`,
/// avoiding already-used strings and preferring positions near `preferred_fret`.
pub fn auto_finger_single(track: &Track, pitch: u8, used_strings: &[u8], preferred_fret: Option<u8>) -> Option<(u8, u8)> {
    let max_fret = if track.frets == 0 { 24 } else { track.frets } as i32;
    let pref = preferred_fret.unwrap_or(5) as i32;
    let mut best: Option<(i32, u8, u8)> = None;
    for (i, &open) in track.strings.iter().enumerate() {
        let s = (i + 1) as u8;
        if used_strings.contains(&s) {
            continue;
        }
        let fret = pitch as i32 - (open as i32 + track.capo as i32);
        if fret < 0 || fret > max_fret {
            continue;
        }
        // Cost: distance to preferred fret; open strings are cheap near nut (pref <= 5), penalized high on neck
        let dist = if fret == 0 && pref <= 5 {
            (pref / 2).max(0)
        } else if fret == 0 {
            (pref - 4).max(1) * 2
        } else {
            (fret - pref).abs() * 2 + if fret > 15 { fret - 15 } else { 0 }
        };
        let string_bias = ((i as i32) - (track.strings.len() as i32 / 2)).abs();
        let cost = dist * 4 + string_bias;
        if best.map(|b| cost < b.0).unwrap_or(true) {
            best = Some((cost, s, fret as u8));
        }
    }
    best.map(|(_, s, f)| (s, f))
}

/// Find a compact, playable (string, fret) assignment for a simultaneous set of MIDI pitches (chord or single note).
pub fn auto_finger_chord(track: &Track, pitches: &[u8], preferred_fret: Option<u8>) -> Vec<(u8, u8)> {
    auto_finger_chord_masked(track, pitches, preferred_fret, 0)
}

/// Same as `auto_finger_chord`, excluding strings whose 0-based bit is set in `initial_used_mask`.
pub fn auto_finger_chord_masked(
    track: &Track,
    pitches: &[u8],
    preferred_fret: Option<u8>,
    initial_used_mask: u16,
) -> Vec<(u8, u8)> {
    if pitches.is_empty() {
        return vec![];
    }
    if pitches.len() == 1 {
        let used: Vec<u8> = (0..16u8)
            .filter(|&i| initial_used_mask & (1 << i) != 0)
            .map(|i| i + 1)
            .collect();
        return auto_finger_single(track, pitches[0], &used, preferred_fret).into_iter().collect();
    }
    // Sort pitches high -> low to align naturally with strings 1..N (high -> low); keep duplicates for unison double-stops
    let mut sorted = pitches.to_vec();
    sorted.sort_by(|a, b| b.cmp(a));
    let max_fret = if track.frets == 0 { 24 } else { track.frets } as i32;
    let pref = preferred_fret.unwrap_or(5) as i32;

    let mut best_cost = i32::MAX;
    let mut best_assign: Vec<(u8, u8)> = vec![];
    let mut cur: Vec<(u8, u8)> = vec![];

    fn dfs(
        track: &Track,
        pitches: &[u8],
        idx: usize,
        used_mask: u16,
        cur: &mut Vec<(u8, u8)>,
        max_fret: i32,
        pref: i32,
        best_cost: &mut i32,
        best_assign: &mut Vec<(u8, u8)>,
    ) {
        if idx == pitches.len() {
            let mut min_f = 99i32;
            let mut max_f = -1i32;
            let mut sum_dist = 0i32;
            for &(_, f) in cur.iter() {
                let fi = f as i32;
                if fi > 0 {
                    min_f = min_f.min(fi);
                    max_f = max_f.max(fi);
                    sum_dist += (fi - pref).abs();
                } else if pref > 5 {
                    sum_dist += pref - 5;
                }
            }
            let span = if max_f >= min_f { max_f - min_f } else { 0 };
            let span_penalty = if span > 4 { (span - 4) * 30 } else { span * 4 };
            let cost = span_penalty + sum_dist * 3;
            if cost < *best_cost {
                *best_cost = cost;
                *best_assign = cur.clone();
            }
            return;
        }
        let p = pitches[idx] as i32;
        for (si, &open) in track.strings.iter().enumerate() {
            if si >= 16 || used_mask & (1 << si) != 0 {
                continue;
            }
            let fret = p - (open as i32 + track.capo as i32);
            if fret < 0 || fret > max_fret {
                continue;
            }
            cur.push(((si + 1) as u8, fret as u8));
            dfs(track, pitches, idx + 1, used_mask | (1 << si), cur, max_fret, pref, best_cost, best_assign);
            cur.pop();
        }
    }

    dfs(track, &sorted, 0, initial_used_mask, &mut cur, max_fret, pref, &mut best_cost, &mut best_assign);
    if !best_assign.is_empty() {
        best_assign.sort_by_key(|x| x.0);
        return best_assign;
    }
    // Greedy fallback if full chord couldn't fit simultaneously
    let mut used: Vec<u8> = (0..16u8)
        .filter(|&i| initial_used_mask & (1 << i) != 0)
        .map(|i| i + 1)
        .collect();
    let mut out = vec![];
    for p in sorted {
        if let Some((s, f)) = auto_finger_single(track, p, &used, preferred_fret) {
            used.push(s);
            out.push((s, f));
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

fn parse_slide_spec(v: &Value) -> u8 {
    if let Some(n) = v.as_u64() {
        return n as u8;
    }
    if let Some(s) = v.as_str() {
        return match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "off" | "false" | "0" => 0,
            "shift" | "normal" | "slide" => 1,
            "legato" => 2,
            "out_down" | "down" => 4,
            "out_up" | "up" => 8,
            "in_below" | "from_below" => 16,
            "in_above" | "from_above" => 32,
            _ => 1,
        };
    }
    if v.as_bool() == Some(true) {
        return 1;
    }
    0
}

fn parse_harmonic_spec(v: &Value) -> u8 {
    if let Some(n) = v.as_u64() {
        return (n as u8).min(5);
    }
    if let Some(s) = v.as_str() {
        return match s.trim().to_ascii_lowercase().as_str() {
            "" | "none" | "off" | "false" | "0" => 0,
            "natural" | "n" => 1,
            "artificial" | "a" => 2,
            "tapped" | "tap" => 3,
            "pinch" | "p" => 4,
            "semi" => 5,
            _ => 1,
        };
    }
    if v.as_bool() == Some(true) {
        return 1;
    }
    0
}

fn parse_bend_spec(v: &Value) -> Option<Bend> {
    if let Some(val) = v.as_i64() {
        let val = val as i32;
        if val == 0 {
            return None;
        }
        return Some(Bend {
            kind: 1,
            value: val,
            points: vec![(0, 0, false), (15, val, false), (60, val, false)],
        });
    }
    if v.as_bool() == Some(true) {
        return Some(Bend::full());
    }
    let obj = v.as_object()?;
    let val = obj.get("value").and_then(|x| x.as_i64()).unwrap_or(100) as i32;
    let kind_str = obj.get("kind").and_then(|x| x.as_str()).unwrap_or("bend");
    let pts = match kind_str {
        "bend_release" | "release" => vec![(0, 0, false), (10, val, false), (20, val, false), (30, 0, false), (60, 0, false)],
        "prebend" | "pre" => vec![(0, val, false), (60, val, false)],
        "prebend_release" => vec![(0, val, false), (20, val, false), (40, 0, false), (60, 0, false)],
        "dive" => vec![(0, 0, false), (30, -val.abs(), false), (60, 0, false)],
        _ => vec![(0, 0, false), (15, val, false), (60, val, false)],
    };
    Some(Bend { kind: 1, value: val, points: pts })
}

/// Split a shorthand beat string into `(notes_body, dur_str)`, correctly handling
/// `string:fret` tokens like `"6:0:8"`, `"6:0+5:2:8"`, and durationless `"6:4"`.
fn split_beat_shorthand(s: &str, max_strings: u8) -> (&str, &str) {
    let s = s.trim();
    let last_token = s.rsplit('+').next().unwrap_or(s);
    let colons = last_token.matches(':').count();
    if colons >= 2 {
        // e.g. "6:0:8" or "6:0+5:2:8." -> last colon separates duration
        return s.rsplit_once(':').unwrap_or((s, "8"));
    }
    if colons == 1 {
        if let Some((head, tail)) = s.rsplit_once(':') {
            let last_head = head.rsplit('+').next().unwrap_or(head).trim();
            // If left of colon is a valid string number (1..=max_strings) AND right is a fret/x/~,
            // treat the whole string as string:fret with default 8th-note duration!
            if let Ok(st_num) = last_head.parse::<u8>() {
                if st_num >= 1 && st_num <= max_strings {
                    let t = tail.trim();
                    let is_fret = t.eq_ignore_ascii_case("x")
                        || t == "~"
                        || t.eq_ignore_ascii_case("tie")
                        || t.parse::<u8>().map(|f| f <= 36).unwrap_or(false);
                    if is_fret {
                        return (s, "8");
                    }
                }
            }
            return (head, tail);
        }
    }
    (s, "8")
}

/// Parse a JSON array of beats into `Vec<Beat>` for a given track, updating `hand_fret` as we go.
pub fn parse_beats(track: &Track, beats_val: &[Value], hand_fret: &mut Option<u8>) -> Result<Vec<Beat>, String> {
    let mut out = Vec::with_capacity(beats_val.len());
    let max_strings = track.strings.len().max(1) as u8;
    for (bi, bv) in beats_val.iter().enumerate() {
        // Shorthand string beat: e.g. "r:4", "E2:8", "6:0+5:2:8", "6:4"
        if let Some(s) = bv.as_str() {
            let (body, dur_str) = if track.percussion {
                s.rsplit_once(':').unwrap_or((s, "8"))
            } else {
                split_beat_shorthand(s, max_strings)
            };
            let dur = parse_dur_str(dur_str)?;
            let mut b = Beat::new(dur);
            let body = body.trim();
            if body.eq_ignore_ascii_case("r") || body.eq_ignore_ascii_case("rest") || body.is_empty() {
                b.rest = true;
            } else {
                let items: Vec<Value> = body.split('+').map(|x| Value::String(x.trim().to_string())).collect();
                fill_beat_notes(track, &mut b, &items, hand_fret)?;
            }
            b.rest = b.notes.is_empty();
            out.push(b);
            continue;
        }
        let obj = bv.as_object().ok_or_else(|| format!("Beat {bi} debe ser un objeto JSON o cadena."))?;
        let mut dur = Dur { value: 8, dotted: false, tuplet: (1, 1) };
        if let Some(dv) = obj.get("dur") {
            if let Some(n) = dv.as_u64() {
                dur.value = match n {
                    1 | 2 | 4 | 8 | 16 | 32 | 64 => n as u8,
                    _ => return Err(format!("Duración inválida '{n}' en beat {bi} (usa 1, 2, 4, 8, 16, 32 o 64).")),
                };
            } else if let Some(s) = dv.as_str() {
                dur = parse_dur_str(s)?;
            }
        }
        if let Some(dot) = obj.get("dotted").and_then(|x| x.as_bool()) {
            dur.dotted = dot;
        }
        if let Some(tup) = obj.get("tuplet").and_then(|x| x.as_i64()) {
            dur.tuplet = Dur::tuplet_from_enters(tup as i32);
        }
        let mut b = Beat::new(dur);
        if let Some(c) = obj.get("chord").and_then(|x| x.as_str()) {
            if !c.trim().is_empty() {
                b.chord = Some(c.trim().to_string());
            }
        }
        if let Some(tx) = obj.get("text").and_then(|x| x.as_str()) {
            if !tx.trim().is_empty() {
                b.text = Some(tx.trim().to_string());
            }
        }
        if let Some(tp) = obj.get("tempo").and_then(|x| x.as_u64()) {
            b.tempo = Some(tp.clamp(20, 400) as u32);
        }
        if let Some(st) = obj.get("stroke").and_then(|x| x.as_str()) {
            b.fx.stroke = match st.to_ascii_lowercase().as_str() {
                "down" | "d" => 4,
                "up" | "u" => -4,
                _ => 0,
            };
        }
        if let Some(tap) = obj.get("tap").and_then(|x| x.as_str()) {
            b.fx.tap = match tap.to_ascii_lowercase().as_str() {
                "tap" | "tapping" => 1,
                "slap" => 2,
                "pop" => 3,
                _ => 0,
            };
        }
        if obj.get("fade_in").and_then(|x| x.as_bool()) == Some(true) {
            b.fx.fade_in = true;
        }
        if obj.get("vibrato_wide").and_then(|x| x.as_bool()) == Some(true) {
            b.fx.vibrato_wide = true;
        }
        if let Some(tb) = obj.get("tremolo_bar") {
            b.fx.tremolo_bar = parse_bend_spec(tb);
        }

        let explicit_rest = obj.get("rest").and_then(|x| x.as_bool()).unwrap_or(false);
        if !explicit_rest {
            if let Some(notes_arr) = obj.get("notes").and_then(|x| x.as_array()) {
                fill_beat_notes(track, &mut b, notes_arr, hand_fret)?;
            }
        }
        b.rest = b.notes.is_empty();
        out.push(b);
    }
    Ok(out)
}

fn parse_dur_str(s: &str) -> Result<Dur, String> {
    let mut s = s.trim().to_ascii_lowercase();
    let mut tuplet = (1u8, 1u8);
    if let Some((base, tpart)) = s.rsplit_once('t') {
        if !base.is_empty() {
            if let Ok(n) = tpart.parse::<i32>() {
                tuplet = Dur::tuplet_from_enters(n);
                s = base.to_string();
            }
        }
    }
    let dotted = s.ends_with('.');
    if dotted {
        s.pop();
    }
    let value: u8 = match s.as_str() {
        "1" | "w" | "whole" => 1,
        "2" | "h" | "half" => 2,
        "4" | "q" | "quarter" => 4,
        "8" | "e" | "eighth" => 8,
        "16" | "s" | "sixteenth" => 16,
        "32" => 32,
        "64" => 64,
        _ => return Err(format!("Duración inválida '{s}'")),
    };
    Ok(Dur { value, dotted, tuplet })
}

fn next_free_drum_string(explicit: &[Note], ns: u8) -> Result<u8, String> {
    for st in 1..=ns.max(1) {
        if !explicit.iter().any(|n| n.string == st) {
            return Ok(st);
        }
    }
    Err(format!("Demasiados golpes simultáneos de percusión (máximo {}).", ns.max(1)))
}

fn fill_beat_notes(track: &Track, beat: &mut Beat, items: &[Value], hand_fret: &mut Option<u8>) -> Result<(), String> {
    let ns = track.strings.len() as u8;
    let max_fret = if track.frets == 0 { 36 } else { track.frets.max(24) };
    // Separate pitch-only items for collective chord auto-fingering
    let mut pitch_only: Vec<(usize, u8, Option<&serde_json::Map<String, Value>>)> = vec![];
    let mut explicit_notes: Vec<Note> = vec![];

    for (idx, item) in items.iter().enumerate() {
        if let Some(s) = item.as_str() {
            let s = s.trim();
            if track.percussion {
                let drum = parse_drum(s).ok_or_else(|| format!("Percusión desconocida: '{s}'"))?;
                let st = next_free_drum_string(&explicit_notes, ns)?;
                explicit_notes.push(Note::new(st, drum));
                continue;
            }
            if let Some((st_s, fr_s)) = s.split_once(':') {
                let st: u8 = st_s.trim().parse().map_err(|_| format!("Cuerda inválida en '{s}'"))?;
                if st < 1 || st > ns {
                    return Err(format!("Cuerda {st} fuera de rango (1..={ns})"));
                }
                let fr_t = fr_s.trim();
                let mut n = Note::new(st, 0);
                if fr_t.eq_ignore_ascii_case("x") {
                    n.kind = NoteKind::Dead;
                } else if fr_t == "~" || fr_t.eq_ignore_ascii_case("tie") {
                    n.kind = NoteKind::Tie;
                } else {
                    n.fret = fr_t.parse::<u8>().map_err(|_| format!("Traste inválido en '{s}'"))?.min(max_fret);
                }
                explicit_notes.push(n);
            } else if let Some(p) = parse_pitch(s) {
                pitch_only.push((idx, p, None));
            } else {
                return Err(format!("Nota no reconocida: '{s}' (usa 'cuerda:traste' como '6:0' o nota como 'E2')"));
            }
        } else if let Some(num) = item.as_u64() {
            if num > 127 {
                return Err(format!("Valor MIDI fuera de rango: {num}"));
            }
            if track.percussion {
                let st = next_free_drum_string(&explicit_notes, ns)?;
                explicit_notes.push(Note::new(st, num as u8));
            } else {
                pitch_only.push((idx, num as u8, None));
            }
        } else if let Some(obj) = item.as_object() {
            if track.percussion {
                let drum = obj
                    .get("drum")
                    .and_then(|x| x.as_str())
                    .and_then(parse_drum)
                    .or_else(|| obj.get("fret").and_then(|x| x.as_u64()).filter(|&x| x <= 127).map(|x| x as u8))
                    .or_else(|| obj.get("midi").and_then(|x| x.as_u64()).filter(|&x| x <= 127).map(|x| x as u8))
                    .ok_or("Nota de percusión requiere 'drum' o 'fret'")?;
                let st = match obj.get("string").and_then(|x| x.as_u64()) {
                    Some(s) => (s as u8).clamp(1, ns.max(1)),
                    None => next_free_drum_string(&explicit_notes, ns)?,
                };
                let mut n = Note::new(st, drum);
                apply_note_props(&mut n, obj);
                explicit_notes.push(n);
            } else if let (Some(st), fret_opt) = (
                obj.get("string").and_then(|x| x.as_u64()),
                obj.get("fret").and_then(|x| x.as_u64()),
            ) {
                let st = st as u8;
                if st < 1 || st > ns {
                    return Err(format!("Cuerda {st} fuera de rango (1..={ns})"));
                }
                let fret = fret_opt.unwrap_or(0).min(max_fret as u64) as u8;
                let mut n = Note::new(st, fret);
                apply_note_props(&mut n, obj);
                explicit_notes.push(n);
            } else if let Some(pv) = obj.get("pitch") {
                let p = pv
                    .as_str()
                    .and_then(parse_pitch)
                    .or_else(|| pv.as_u64().filter(|&x| x <= 127).map(|x| x as u8))
                    .ok_or_else(|| format!("Pitch inválido: {pv}"))?;
                pitch_only.push((idx, p, Some(obj)));
            } else {
                return Err("Objeto de nota requiere ('string'+'fret') o 'pitch'".into());
            }
        } else {
            return Err(format!("Elemento de nota inválido en posición {idx}: {item}"));
        }
    }

    // Auto-finger any pitch-only notes collectively as a playable chord/note, excluding explicit strings
    if !pitch_only.is_empty() {
        let mut used_mask = 0u16;
        for n in &explicit_notes {
            if n.string >= 1 && n.string <= 16 {
                used_mask |= 1 << (n.string - 1);
            }
        }
        let pitches: Vec<u8> = pitch_only.iter().map(|x| x.1).collect();
        let mut remaining = auto_finger_chord_masked(track, &pitches, *hand_fret, used_mask);
        for (_, p, obj_opt) in &pitch_only {
            let pos = remaining.iter().position(|&(s, f)| {
                let open = track.strings.get((s as usize).saturating_sub(1)).copied().unwrap_or(0) as i32;
                (open + track.capo as i32 + f as i32) == *p as i32
            });
            if let Some(i) = pos {
                let (s, f) = remaining.remove(i);
                let mut n = Note::new(s, f);
                if let Some(obj) = obj_opt {
                    apply_note_props(&mut n, obj);
                }
                explicit_notes.push(n);
            } else {
                return Err(format!(
                    "La nota {} (MIDI {p}) está fuera del rango o sin cuerda libre en la pista '{}'.",
                    pitch_name(*p),
                    track.name
                ));
            }
        }
    }

    // Update hand_fret heuristic from non-open frets in this beat
    let fretted: Vec<u8> = explicit_notes.iter().filter(|n| n.fret > 0).map(|n| n.fret).collect();
    if !fretted.is_empty() {
        let avg = (fretted.iter().map(|&f| f as u32).sum::<u32>() / fretted.len() as u32) as u8;
        *hand_fret = Some(avg);
    }

    explicit_notes.sort_by_key(|n| n.string);
    explicit_notes.dedup_by_key(|n| n.string);
    beat.notes = explicit_notes;
    Ok(())
}

fn apply_note_props(n: &mut Note, obj: &serde_json::Map<String, Value>) {
    if obj.get("tie").and_then(|x| x.as_bool()) == Some(true) {
        n.kind = NoteKind::Tie;
    }
    if obj.get("dead").and_then(|x| x.as_bool()) == Some(true) {
        n.kind = NoteKind::Dead;
    }
    if let Some(v) = obj.get("velocity").and_then(|x| x.as_u64()) {
        n.velocity = v.clamp(1, 127) as u8;
    } else if let Some(d) = obj.get("dynamic").and_then(|x| x.as_str()) {
        if let Some(idx) = DYN_NAMES.iter().position(|&dn| dn.eq_ignore_ascii_case(d)) {
            n.velocity = velocity_from_dyn(idx as i32 + 1);
        }
    }
    if obj.get("ghost").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.ghost = true;
    }
    if obj.get("hammer").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.hammer = true;
    }
    if let Some(sl) = obj.get("slide") {
        n.fx.slide = parse_slide_spec(sl);
    }
    if let Some(b) = obj.get("bend") {
        n.fx.bend = parse_bend_spec(b);
    }
    if obj.get("let_ring").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.let_ring = true;
    }
    if obj.get("palm_mute").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.palm_mute = true;
    }
    if obj.get("vibrato").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.vibrato = true;
    }
    if obj.get("staccato").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.staccato = true;
    }
    if obj.get("accent").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.accent = true;
    }
    if obj.get("heavy_accent").and_then(|x| x.as_bool()) == Some(true) {
        n.fx.heavy_accent = true;
    }
    if let Some(h) = obj.get("harmonic") {
        n.fx.harmonic = parse_harmonic_spec(h);
    }
    if let Some(t) = obj.get("tremolo").and_then(|x| x.as_u64()) {
        n.fx.tremolo = match t {
            0 => 0,
            8 | 16 | 32 => t as u8,
            _ => 16,
        };
    }
    if let Some(tr) = obj.get("trill").and_then(|x| x.as_object()) {
        let fret = tr.get("fret").and_then(|x| x.as_u64()).unwrap_or(n.fret as u64 + 2) as u8;
        let period = tr.get("period").and_then(|x| x.as_u64()).unwrap_or(2).clamp(1, 3) as u8;
        n.fx.trill = Some((fret, period));
    }
    if let Some(gf) = obj.get("grace_fret").and_then(|x| x.as_u64()) {
        n.fx.grace = Some(Grace {
            fret: gf.min(36) as u8,
            velocity: n.velocity,
            dead: false,
            transition: 0,
            dur: 1,
        });
    }
}

/// Format a range of measures (0-based inclusive `from..=to`) into compact LLM-readable JSON.
pub fn format_measures(song: &Song, track_idx: usize, from: usize, to: usize) -> Result<Value, String> {
    let t = song
        .tracks
        .get(track_idx)
        .ok_or_else(|| format!("Pista {} no existe (hay {}).", track_idx + 1, song.tracks.len()))?;
    let n = song.headers.len();
    if n == 0 {
        return Ok(json!({ "measures": [] }));
    }
    let a = from.min(n - 1);
    let b = to.min(n - 1).max(a);
    let mut measures = vec![];

    for mi in a..=b {
        let h = &song.headers[mi];
        let Some(m) = t.measures.get(mi) else { continue };
        let mut voices_json = vec![];
        for v in 0..2 {
            if v == 1 && m.voices[1].is_empty() {
                continue;
            }
            let beats: Vec<Value> = m.voices[v]
                .iter()
                .map(|bt| {
                    let mut dur_s = format!("{}", bt.dur.value);
                    if bt.dur.dotted {
                        dur_s.push('.');
                    }
                    if bt.dur.tuplet != (1, 1) {
                        dur_s.push_str(&format!("t{}", bt.dur.tuplet.0));
                    }
                    let notes: Vec<Value> = bt
                        .notes
                        .iter()
                        .map(|nt| {
                            let mut fx = vec![];
                            if nt.kind == NoteKind::Tie { fx.push("tie".to_string()); }
                            if nt.kind == NoteKind::Dead { fx.push("dead".to_string()); }
                            if nt.fx.palm_mute { fx.push("pm".to_string()); }
                            if nt.fx.let_ring { fx.push("lr".to_string()); }
                            if nt.fx.hammer { fx.push("h".to_string()); }
                            if nt.fx.vibrato { fx.push("vib".to_string()); }
                            if nt.fx.ghost { fx.push("ghost".to_string()); }
                            if nt.fx.accent { fx.push("acc".to_string()); }
                            if nt.fx.heavy_accent { fx.push("heavy_acc".to_string()); }
                            if nt.fx.staccato { fx.push("stac".to_string()); }
                            if nt.fx.slide != 0 { fx.push(format!("slide:{}", nt.fx.slide)); }
                            if let Some(bd) = &nt.fx.bend { fx.push(format!("bend:{}", bd.max_value())); }
                            if nt.fx.harmonic != 0 { fx.push(format!("harm:{}", nt.fx.harmonic)); }
                            if nt.fx.tremolo != 0 { fx.push(format!("trem:{}", nt.fx.tremolo)); }
                            if let Some((tf, p)) = nt.fx.trill { fx.push(format!("trill:{tf}/{p}")); }
                            if let Some(g) = &nt.fx.grace { fx.push(format!("grace:{}", g.fret)); }
                            let pitch_label = if t.percussion {
                                crate::data::DRUMS
                                    .iter()
                                    .find(|d| d.0 == nt.fret)
                                    .map(|d| d.1.to_string())
                                    .unwrap_or_else(|| format!("drum_{}", nt.fret))
                            } else {
                                pitch_name(sounding_pitch(t, nt))
                            };
                            let mut obj = json!({
                                "string": nt.string,
                                "fret": nt.fret,
                                "pitch": pitch_label,
                                "vel": nt.velocity,
                            });
                            if !fx.is_empty() {
                                obj["fx"] = json!(fx);
                            }
                            obj
                        })
                        .collect();
                    let mut bobj = json!({
                        "dur": dur_s,
                        "notes": notes,
                    });
                    if bt.notes.is_empty() {
                        bobj["rest"] = json!(true);
                    }
                    if let Some(c) = &bt.chord {
                        bobj["chord"] = json!(c);
                    }
                    if let Some(tx) = &bt.text {
                        bobj["text"] = json!(tx);
                    }
                    if let Some(tp) = bt.tempo {
                        bobj["tempo"] = json!(tp);
                    }
                    if bt.fx.stroke != 0 {
                        bobj["stroke"] = json!(if bt.fx.stroke > 0 { "down" } else { "up" });
                    }
                    if bt.fx.tap != 0 {
                        bobj["tap"] = json!(match bt.fx.tap { 1 => "tap", 2 => "slap", _ => "pop" });
                    }
                    if bt.fx.fade_in {
                        bobj["fade_in"] = json!(true);
                    }
                    if bt.fx.vibrato_wide {
                        bobj["vibrato_wide"] = json!(true);
                    }
                    if let Some(tb) = &bt.fx.tremolo_bar {
                        bobj["tremolo_bar"] = json!(tb.value);
                    }
                    bobj
                })
                .collect();
            voices_json.push(json!({
                "voice": v + 1,
                "ticks": m.ticks(v),
                "expected_ticks": h.length(),
                "beats": beats,
            }));
        }
        let mut mobj = json!({
            "measure": mi + 1,
            "time_sig": format!("{}/{}", h.num, h.den),
            "key": h.key,
            "voices": voices_json,
        });
        if let Some(mk) = &h.marker {
            mobj["marker"] = json!(mk.title);
        }
        if h.repeat_open {
            mobj["repeat_open"] = json!(true);
        }
        if h.repeat_close > 0 {
            mobj["repeat_close"] = json!(h.repeat_close);
        }
        if h.double_bar {
            mobj["double_bar"] = json!(true);
        }
        measures.push(mobj);
    }

    Ok(json!({
        "track": track_idx + 1,
        "name": t.name,
        "percussion": t.percussion,
        "tuning": t.strings.iter().map(|&p| pitch_name(p)).collect::<Vec<_>>(),
        "measures": measures,
    }))
}

/// Scales used for analysis & diatonic harmonization (great for rock, metal & SNES RPG).
pub const SCALES: &[(&str, &[u8])] = &[
    ("major", &[0, 2, 4, 5, 7, 9, 11]),
    ("minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("harmonic_minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("phrygian_dominant", &[0, 1, 4, 5, 7, 8, 10]),
    ("dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("lydian", &[0, 2, 4, 6, 7, 9, 11]),
    ("pentatonic_minor", &[0, 3, 5, 7, 10]),
    ("pentatonic_major", &[0, 2, 4, 7, 9]),
    ("blues", &[0, 3, 5, 6, 7, 10]),
];

pub fn parse_root_pc(s: &str) -> Option<u8> {
    let s = s.trim();
    let mut chars = s.chars();
    let base: i32 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut alter = 0i32;
    for c in chars {
        match c {
            '#' | '♯' => alter += 1,
            'b' | '♭' => alter -= 1,
            _ => break,
        }
    }
    Some((base + alter).rem_euclid(12) as u8)
}

/// Analyze pitch content, likely keys/scales, chords, and bar duration integrity over `from..=to`.
pub fn analyze_section(song: &Song, from: usize, to: usize) -> Value {
    let n = song.headers.len();
    if n == 0 {
        return json!({ "error": "La canción no tiene compases." });
    }
    let a = from.min(n - 1);
    let b = to.min(n - 1).max(a);

    let mut pc_counts = [0u32; 12];
    let mut total_notes = 0u32;
    let mut chords: Vec<Value> = vec![];
    let mut bar_issues: Vec<String> = vec![];

    for mi in a..=b {
        let expected = song.headers[mi].length();
        for (ti, t) in song.tracks.iter().enumerate() {
            let Some(m) = t.measures.get(mi) else { continue };
            for v in 0..2 {
                if !m.voices[v].is_empty() && m.ticks(v) != expected {
                    bar_issues.push(format!(
                        "Compás {} pista {} ({}) voz {}: {} ticks (esperado {})",
                        mi + 1,
                        ti + 1,
                        t.name,
                        v + 1,
                        m.ticks(v),
                        expected
                    ));
                }
                for bt in &m.voices[v] {
                    if let Some(c) = &bt.chord {
                        chords.push(json!({ "measure": mi + 1, "track": ti + 1, "chord": c }));
                    }
                    if !t.percussion {
                        for nt in &bt.notes {
                            if nt.kind == NoteKind::Dead || nt.kind == NoteKind::Tie {
                                continue;
                            }
                            let p = sounding_pitch(t, nt);
                            pc_counts[(p % 12) as usize] += 1;
                            total_notes += 1;
                        }
                    }
                }
            }
        }
    }

    // Rank best matching scales
    let mut scale_scores: Vec<(f32, String, u32)> = vec![];
    if total_notes > 0 {
        for root in 0..12u8 {
            for &(mode, intervals) in SCALES {
                let mut in_scale = 0u32;
                for &iv in intervals {
                    in_scale += pc_counts[((root + iv) % 12) as usize];
                }
                let coverage = in_scale as f32 / total_notes as f32;
                // Slight tie-breaker favoring root note prominence and 7-note diatonic scales
                let root_weight = pc_counts[root as usize] as f32 / total_notes as f32 * 0.12;
                let size_bonus = if intervals.len() == 7 { 0.02 } else { 0.0 };
                let score = coverage + root_weight + size_bonus;
                scale_scores.push((score, format!("{} {}", NOTE_NAMES[root as usize], mode), in_scale));
            }
        }
        scale_scores.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    }

    let top_scales: Vec<Value> = scale_scores
        .into_iter()
        .take(5)
        .map(|(score, name, hits)| {
            json!({
                "scale": name,
                "in_scale_notes": hits,
                "total_notes": total_notes,
                "fit_percent": ((hits as f32 / total_notes.max(1) as f32) * 100.0).round(),
                "score": (score * 100.0).round() / 100.0,
            })
        })
        .collect();

    let histogram: Vec<Value> = NOTE_NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| pc_counts[*i] > 0)
        .map(|(i, &name)| json!({ "note": name, "count": pc_counts[i] }))
        .collect();

    json!({
        "range": [a + 1, b + 1],
        "total_melodic_notes": total_notes,
        "pitch_histogram": histogram,
        "likely_scales": top_scales,
        "chords": chords,
        "bar_duration_issues": bar_issues,
    })
}

/// Shift a MIDI pitch diatonically by `degree_steps` (e.g. +2 = third up, -2 = third down, +4 = fifth up)
/// within the specified root pitch class & scale intervals (using circular mod-12 nearest degree).
pub fn diatonic_shift(pitch: u8, root_pc: u8, intervals: &[u8], degree_steps: i32) -> u8 {
    let rel = ((pitch as i32 - root_pc as i32).rem_euclid(12)) as i32;
    let mut best_deg = 0usize;
    let mut best_abs = 99i32;
    let mut best_signed = 0i32;
    for (i, &iv) in intervals.iter().enumerate() {
        let mut diff = (rel - iv as i32).rem_euclid(12);
        if diff > 6 {
            diff -= 12;
        }
        if diff.abs() < best_abs {
            best_abs = diff.abs();
            best_signed = diff;
            best_deg = i;
        }
    }
    let len = intervals.len() as i32;
    let target_total = best_deg as i32 + degree_steps;
    let oct_delta = target_total.div_euclid(len);
    let target_deg = target_total.rem_euclid(len) as usize;
    let base_oct = (pitch as i32 - rel) + oct_delta * 12;
    (base_oct + intervals[target_deg] as i32 + best_signed).clamp(0, 127) as u8
}

/// Transpose a melodic track over `a..=b` by `semis` semitones, preserving intervals by
/// re-fingering notes onto adjacent strings when shifting would cross fret 0 or max_fret.
pub fn transpose_track_range(t: &mut Track, a: usize, b: usize, semis: i32) {
    if t.percussion || semis == 0 || t.measures.is_empty() {
        return;
    }
    let max_fret = if t.frets == 0 { 24 } else { t.frets } as i32;
    let meta = t.clone();
    let end = b.min(t.measures.len().saturating_sub(1));
    let start = a.min(end);

    for mi in start..=end {
        for v in 0..2 {
            let mut hand_fret: Option<u8> = None;
            for bt in &mut t.measures[mi].voices[v] {
                // Check if all non-dead notes fit cleanly on their existing strings
                let all_fit = bt.notes.iter().all(|nt| {
                    if nt.kind == NoteKind::Dead {
                        return true;
                    }
                    let nf = nt.fret as i32 + semis;
                    (0..=max_fret).contains(&nf)
                });
                if all_fit {
                    for nt in &mut bt.notes {
                        if nt.kind == NoteKind::Dead {
                            continue;
                        }
                        nt.fret = (nt.fret as i32 + semis) as u8;
                        if let Some((tf, per)) = nt.fx.trill {
                            nt.fx.trill = Some(((tf as i32 + semis).clamp(0, max_fret) as u8, per));
                        }
                        if let Some(g) = &mut nt.fx.grace {
                            g.fret = (g.fret as i32 + semis).clamp(0, max_fret) as u8;
                        }
                    }
                } else {
                    // Re-finger the entire beat at target sounding pitches so intervals are never flattened!
                    let mut targets: Vec<(u8, Note)> = vec![];
                    let mut deads: Vec<Note> = vec![];
                    for nt in &bt.notes {
                        if nt.kind == NoteKind::Dead {
                            deads.push(nt.clone());
                        } else {
                            let target_p = (meta.pitch(nt) as i32 + semis).clamp(0, 127) as u8;
                            targets.push((target_p, nt.clone()));
                        }
                    }
                    let pitches: Vec<u8> = targets.iter().map(|x| x.0).collect();
                    let mut assigned = auto_finger_chord(&meta, &pitches, hand_fret);
                    let mut new_notes = deads;
                    for (tp, orig) in targets {
                        if let Some(pos) = assigned.iter().position(|&(s, f)| {
                            let open = meta.strings.get((s as usize).saturating_sub(1)).copied().unwrap_or(0) as i32;
                            (open + meta.capo as i32 + f as i32) == tp as i32
                        }) {
                            let (st, fr) = assigned.remove(pos);
                            let mut nn = Note::new(st, fr);
                            nn.velocity = orig.velocity;
                            nn.kind = orig.kind;
                            nn.fx = orig.fx;
                            if st != orig.string {
                                nn.fx.trill = None;
                                nn.fx.grace = None;
                            } else {
                                if let Some((tf, per)) = nn.fx.trill {
                                    nn.fx.trill = Some(((tf as i32 + semis).clamp(0, max_fret) as u8, per));
                                }
                                if let Some(g) = &mut nn.fx.grace {
                                    g.fret = (g.fret as i32 + semis).clamp(0, max_fret) as u8;
                                }
                            }
                            new_notes.push(nn);
                        }
                    }
                    new_notes.sort_by_key(|n| n.string);
                    new_notes.dedup_by_key(|n| n.string);
                    bt.notes = new_notes;
                    bt.rest = bt.notes.is_empty();
                }
                let fretted: Vec<u8> = bt.notes.iter().filter(|n| n.fret > 0).map(|n| n.fret).collect();
                if !fretted.is_empty() {
                    hand_fret = Some((fretted.iter().map(|&f| f as u32).sum::<u32>() / fretted.len() as u32) as u8);
                }
            }
        }
    }
}

/// Harmonize `src_track` into `dst_track` over `from..=to` using a diatonic interval (e.g., 3, -3, 5, 6, 8).
pub fn harmonize_section(
    song: &mut Song,
    src_idx: usize,
    dst_idx: usize,
    from: usize,
    to: usize,
    interval: i32,
    root_str: &str,
    mode_str: &str,
    preferred_fret: Option<u8>,
) -> Result<usize, String> {
    if src_idx >= song.tracks.len() || dst_idx >= song.tracks.len() {
        return Err("Índice de pista fuera de rango.".into());
    }
    if song.tracks[src_idx].percussion || song.tracks[dst_idx].percussion {
        return Err("No se puede armonizar una pista de percusión.".into());
    }
    let root_pc = parse_root_pc(root_str).ok_or_else(|| format!("Tónica inválida: '{root_str}'"))?;
    let intervals = SCALES
        .iter()
        .find(|s| s.0.eq_ignore_ascii_case(mode_str))
        .map(|s| s.1)
        .ok_or_else(|| format!("Escala desconocida: '{mode_str}'"))?;

    let n = song.headers.len();
    if n == 0 {
        return Ok(0);
    }

    // Convert musical interval (e.g. +3 = 3rd = +2 scale steps, -3 = -2 steps, +8 = octave)
    let degree_steps = if interval > 0 {
        interval - 1
    } else if interval < 0 {
        interval + 1
    } else {
        0
    };

    let a = from.min(n - 1);
    let b = to.min(n - 1).max(a);
    let src_track = song.tracks[src_idx].clone();
    let dst_track_meta = song.tracks[dst_idx].clone();
    let mut hand = preferred_fret;
    let mut notes_written = 0usize;
    // Map src_string -> (dst_string, dst_fret) from previous beat per voice to preserve ties accurately
    let mut prev_map: [std::collections::HashMap<u8, (u8, u8)>; 2] = Default::default();

    for mi in a..=b {
        let mut new_measure = Measure::default();
        for v in 0..2 {
            for bt in &src_track.measures[mi].voices[v] {
                let mut nb = Beat::new(bt.dur);
                nb.fx = bt.fx.clone();
                let mut pending_normal: Vec<(u8, &Note)> = vec![];
                let mut fixed_ties: Vec<Note> = vec![];
                let mut used_mask = 0u16;

                for nt in &bt.notes {
                    if nt.kind == NoteKind::Dead {
                        continue;
                    }
                    if nt.kind == NoteKind::Tie {
                        if let Some(&(dst_s, dst_f)) = prev_map[v].get(&nt.string) {
                            let mut nn = Note::new(dst_s, dst_f);
                            nn.velocity = nt.velocity;
                            nn.kind = NoteKind::Tie;
                            nn.fx = nt.fx.clone();
                            nn.fx.trill = None;
                            nn.fx.grace = None;
                            if dst_s >= 1 && dst_s <= 16 {
                                used_mask |= 1 << (dst_s - 1);
                            }
                            fixed_ties.push(nn);
                            continue;
                        }
                    }
                    let orig_p = sounding_pitch(&src_track, nt);
                    let harm_p = if interval == 8 {
                        (orig_p as i32 + 12).clamp(0, 127) as u8
                    } else if interval == -8 {
                        (orig_p as i32 - 12).clamp(0, 127) as u8
                    } else {
                        diatonic_shift(orig_p, root_pc, intervals, degree_steps)
                    };
                    pending_normal.push((harm_p, nt));
                }

                let target_pitches: Vec<u8> = pending_normal.iter().map(|x| x.0).collect();
                let mut assigned = auto_finger_chord_masked(&dst_track_meta, &target_pitches, hand, used_mask);
                let mut fretted_sum = 0u32;
                let mut fretted_cnt = 0u32;
                let mut next_prev: std::collections::HashMap<u8, (u8, u8)> = prev_map[v].clone();

                for n in fixed_ties {
                    nb.notes.push(n);
                    notes_written += 1;
                }
                for (harm_p, orig) in pending_normal {
                    if let Some(pos) = assigned.iter().position(|&(s, f)| {
                        let open = dst_track_meta.strings.get((s as usize).saturating_sub(1)).copied().unwrap_or(0) as i32;
                        (open + dst_track_meta.capo as i32 + f as i32) == harm_p as i32
                    }) {
                        let (st, fr) = assigned.remove(pos);
                        let mut nn = Note::new(st, fr);
                        nn.velocity = orig.velocity;
                        nn.kind = NoteKind::Normal;
                        nn.fx = orig.fx.clone();
                        // Clear fret-absolute FX that would reference wrong frets on the new string/pitch
                        nn.fx.trill = None;
                        nn.fx.grace = None;
                        if fr > 0 {
                            fretted_sum += fr as u32;
                            fretted_cnt += 1;
                        }
                        next_prev.insert(orig.string, (st, fr));
                        nb.notes.push(nn);
                        notes_written += 1;
                    }
                }
                prev_map[v] = next_prev;
                if fretted_cnt > 0 {
                    hand = Some((fretted_sum / fretted_cnt) as u8);
                }
                nb.notes.sort_by_key(|n| n.string);
                nb.notes.dedup_by_key(|n| n.string);
                nb.rest = nb.notes.is_empty();
                new_measure.voices[v].push(nb);
            }
        }
        song.tracks[dst_idx].measures[mi] = new_measure;
    }
    song.resolve_ties();
    Ok(notes_written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitch_and_drum_parsing() {
        assert_eq!(parse_pitch("E2"), Some(40));
        assert_eq!(parse_pitch("A4"), Some(69));
        assert_eq!(parse_pitch("Bb3"), Some(58));
        assert_eq!(parse_pitch("F#4"), Some(66));
        assert_eq!(parse_drum("kick"), Some(36));
        assert_eq!(parse_drum("snare"), Some(38));
        assert_eq!(parse_drum("hihat"), Some(42));
    }

    #[test]
    fn auto_fingering_picks_playable_power_chord() {
        let g = Track::guitar("Metal", 1);
        // E5 power chord: E2 (40), B2 (47), E3 (52)
        let res = auto_finger_chord(&g, &[40, 47, 52], Some(0));
        assert_eq!(res.len(), 3);
        // Verify sounding pitches match exactly
        let mut sounded: Vec<u8> = res.iter().map(|&(s, f)| g.strings[s as usize - 1] + f).collect();
        sounded.sort();
        assert_eq!(sounded, vec![40, 47, 52]);
    }

    #[test]
    fn parse_beats_and_harmonize_minor_thirds() {
        let mut s = Song::new_blank();
        s.tracks.push(Track::guitar("Lead 2", s.headers.len()));
        let spec = json!([
            { "dur": 8, "notes": ["E4"], "chord": "Em" },
            { "dur": 8, "notes": ["F#4"] },
            { "dur": 8, "notes": ["G4"] },
            { "dur": 8, "notes": [{ "pitch": "A4", "vibrato": true }] }
        ]);
        let mut hand = Some(7);
        let beats = parse_beats(&s.tracks[0], spec.as_array().unwrap(), &mut hand).unwrap();
        s.tracks[0].measures[0].voices[0] = beats;

        let count = harmonize_section(&mut s, 0, 1, 0, 0, 3, "E", "minor", Some(7)).unwrap();
        assert_eq!(count, 4);
        // E4 + 3rd in E minor = G4 (67), F#4 -> A4 (69), G4 -> B4 (71), A4 -> C5 (72)
        let pitches: Vec<u8> = s.tracks[1].measures[0].voices[0]
            .iter()
            .map(|b| s.tracks[1].pitch(&b.notes[0]))
            .collect();
        assert_eq!(pitches, vec![67, 69, 71, 72]);

        let analysis = analyze_section(&s, 0, 0);
        assert_eq!(analysis["total_melodic_notes"], 8);
    }

    #[test]
    fn shorthand_unicode_durations_and_transpose_work_cleanly() {
        assert_eq!(parse_pitch("F♯4"), Some(66));
        assert_eq!(parse_pitch("B♭3"), Some(58));
        assert_eq!(parse_dur_str("quarter").unwrap().value, 4);
        assert_eq!(parse_dur_str("eighth").unwrap().value, 8);
        assert_eq!(parse_dur_str("sixteenth").unwrap().value, 16);
        assert_eq!(parse_dur_str("8t3").unwrap().tuplet, (3, 2));

        let mut g = Track::guitar("G", 1);
        let spec = json!(["6:0:8", "6:0+5:2:4", "6:4"]);
        let mut hand = None;
        let beats = parse_beats(&g, spec.as_array().unwrap(), &mut hand).unwrap();
        assert_eq!(beats.len(), 3);
        assert_eq!(beats[0].dur.value, 8);
        assert_eq!(beats[0].notes[0].string, 6);
        assert_eq!(beats[0].notes[0].fret, 0);
        assert_eq!(beats[1].dur.value, 4);
        assert_eq!(beats[1].notes.len(), 2);
        // Durationless "6:4" must parse as string 6 fret 4, NOT a rest!
        assert!(!beats[2].rest);
        assert_eq!(beats[2].notes[0].string, 6);
        assert_eq!(beats[2].notes[0].fret, 4);

        // Transposing open string 5 (A2=45) down -2 semitones must re-finger onto string 6 fret 3 (G2=43)
        let mut b = Beat::new(Dur::default());
        b.notes.push(Note::new(5, 0));
        b.rest = false;
        g.measures[0].voices[0] = vec![b];
        transpose_track_range(&mut g, 0, 0, -2);
        let n = &g.measures[0].voices[0][0].notes[0];
        assert_eq!(g.pitch(n), 43);
        assert_eq!((n.string, n.fret), (6, 3));
    }
}
