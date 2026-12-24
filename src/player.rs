//! Turns a song into timed MIDI events (repeats, alternate endings, tempo changes,
//! harmonics, smooth bends, slides, vibrato, tremolo picking, trills, tremolo bar,
//! fade-in, hammer-on/pull-off, let ring, palm mute, chorus/reverb, and metronome).

use crate::audio::Ev;
use crate::gp::assign_channels;
use crate::model::*;

/// Compute real-time per-track (is_muted, midi_channel) state for the audio engine.
pub fn track_mute_state(song: &Song) -> Vec<(bool, u8)> {
    let mut s = song.clone();
    assign_channels(&mut s);
    let any_solo = s.tracks.iter().any(|t| t.solo);
    s.tracks
        .iter()
        .map(|t| (t.mute || (any_solo && !t.solo), t.channel))
        .collect()
}

/// Assigned MIDI channel for a specific track index (matching playback channel layout).
pub fn track_channel(song: &Song, track_idx: usize) -> u8 {
    let mut s = song.clone();
    assign_channels(&mut s);
    s.tracks.get(track_idx).map(|t| t.channel).unwrap_or(0)
}

/// Order of measures to play, following repeat signs and 1st/2nd/multi-bar alternate endings.
pub fn play_order(song: &Song, from: usize) -> Vec<usize> {
    let n = song.headers.len();
    if n == 0 {
        return vec![];
    }
    let from = from.min(n - 1);
    let mut order = vec![];
    let mut i = from;

    // Scan backwards from `from` to find any enclosing repeat_open (stopping after a prior repeat_close)
    let mut repeat_start = from;
    if from > 0 {
        for j in (0..=from).rev() {
            if j < from && song.headers[j].repeat_close > 0 {
                break;
            }
            if song.headers[j].repeat_open {
                repeat_start = j;
                break;
            }
        }
    }

    // If starting inside an alternate ending (e.g. 2nd ending), start on that ending's pass
    let mut pass: u32 = if song.headers[from].alt != 0 {
        song.headers[from].alt.trailing_zeros() + 1
    } else {
        1
    };
    let mut active_alt: u8 = song.headers[from].alt;
    let mut skipped_close = false;
    let mut counts: Vec<u32> = vec![0; n];
    let mut guard = 0;

    while i < n && guard < 20_000 {
        guard += 1;
        let h = &song.headers[i];

        if h.repeat_open && (counts[i] == 0 || repeat_start != i) {
            if repeat_start != i {
                pass = 1;
                active_alt = 0;
                skipped_close = false;
            }
            repeat_start = i;
        }

        if h.alt != 0 {
            active_alt = h.alt;
        }

        let pass_bit = 1u8 << ((pass.saturating_sub(1)).min(7));
        if active_alt != 0 && (active_alt & pass_bit) == 0 {
            if h.repeat_close > 0 {
                skipped_close = true;
                active_alt = 0;
            }
            i += 1;
            continue;
        }

        order.push(i);

        if h.repeat_close > 0 {
            if counts[i] < h.repeat_close as u32 {
                counts[i] += 1;
                pass += 1;
                active_alt = 0;
                i = repeat_start;
                continue;
            } else {
                counts[i] = 0;
                pass = 1;
                active_alt = 0;
                skipped_close = false;
                repeat_start = i + 1;
            }
        } else if skipped_close {
            // We are playing a final/subsequent ending after skipping an earlier repeat_close.
            // Reset repeat state as soon as the ending finishes (next bar has no alt or opens a new repeat).
            let next_exits_volta = i + 1 >= n || song.headers[i + 1].alt == 0 || song.headers[i + 1].repeat_open;
            if next_exits_volta {
                pass = 1;
                active_alt = 0;
                skipped_close = false;
                repeat_start = i + 1;
            }
        }

        i += 1;
    }
    order
}

/// Order of measures to play for either a full run or an explicit inclusive selection range.
pub fn play_order_range(song: &Song, from: usize, end_inclusive: Option<usize>) -> Vec<usize> {
    let n = song.headers.len();
    if n == 0 {
        return vec![];
    }
    if let Some(end) = end_inclusive {
        let a = from.min(n - 1);
        let b = end.min(n - 1).max(a);
        (a..=b).collect()
    } else {
        play_order(song, from)
    }
}

/// Sounding MIDI pitch of a note, taking guitar harmonics into account.
pub fn sounding_pitch(t: &Track, n: &Note) -> u8 {
    if t.percussion {
        return n.fret.min(127);
    }
    let base = t.pitch(n) as i32;
    match n.fx.harmonic {
        0 => base.clamp(0, 127) as u8,
        1 => {
            // Natural harmonic physics relative to open string + capo
            let open = n
                .string
                .checked_sub(1)
                .and_then(|idx| t.strings.get(idx as usize))
                .copied()
                .unwrap_or(40) as i32
                + t.capo as i32;
            let semi = match n.fret {
                12 => 12,
                7 | 19 => 19,
                5 | 24 => 24,
                4 | 9 | 16 => 28,
                3 => 31,
                2 => 36,
                f => f as i32 + 12,
            };
            (open + semi).clamp(0, 127) as u8
        }
        2 | 3 | 4 | 5 => (base + 12).clamp(0, 127) as u8,
        _ => base.clamp(0, 127) as u8,
    }
}

fn pitch_bend_msg(ch: u8, semitones: f64) -> [u8; 3] {
    let v = (8192.0 + semitones / 12.0 * 8191.0).clamp(0.0, 16383.0) as u16;
    [0xE0 | (ch & 0x0F), (v & 0x7f) as u8, (v >> 7) as u8]
}

/// Emit a bend curve guaranteed to finish strictly BEFORE its pitch-bend center reset.
/// If the curve starts with a pre-bend (`p0 == 0 && v0 != 0`), emits the initial bend
/// slightly before `st` so `NoteOn` attacks cleanly at the pre-bent pitch.
fn emit_bend_curve(ev: &mut Vec<Ev>, track: i16, ch: u8, st: f64, dur: f64, bend: &Bend) {
    if bend.points.is_empty() {
        return;
    }
    let reset_t = (st + dur - 0.0005).max(st + 0.002);
    let max_curve_t = (reset_t - 0.0005).max(st);

    // Pre-bend: apply initial bend before NoteOn at `st`
    let (p0_first, v0_first, _) = bend.points[0];
    if p0_first == 0 && v0_first != 0 {
        ev.push(Ev {
            t: (st - 0.0005).max(0.0),
            msg: pitch_bend_msg(ch, v0_first as f64 / 50.0),
            track,
        });
    }

    let steps_per_seg = 6usize;
    for w in bend.points.windows(2) {
        let (p0, v0, _) = w[0];
        let (p1, v1, _) = w[1];
        let t0 = (st + dur * p0.clamp(0, 60) as f64 / 60.0).min(max_curve_t);
        let t1 = (st + dur * p1.clamp(0, 60) as f64 / 60.0).min(max_curve_t);
        let s0 = v0 as f64 / 50.0;
        let s1 = v1 as f64 / 50.0;
        if (s1 - s0).abs() < 0.001 || (t1 - t0) < 0.003 {
            let tt = (t0 + 0.0002).min(max_curve_t);
            ev.push(Ev { t: tt, msg: pitch_bend_msg(ch, s0), track });
        } else {
            for k in 0..steps_per_seg {
                let frac = k as f64 / steps_per_seg as f64;
                let tt = (t0 + (t1 - t0) * frac).min(max_curve_t);
                let ss = s0 + (s1 - s0) * frac;
                ev.push(Ev { t: tt, msg: pitch_bend_msg(ch, ss), track });
            }
        }
    }
    if let Some(&(pl, vl, _)) = bend.points.last() {
        let tl = (st + dur * pl.clamp(0, 60) as f64 / 60.0).min(max_curve_t);
        ev.push(Ev { t: tl, msg: pitch_bend_msg(ch, vl as f64 / 50.0), track });
    }
    ev.push(Ev { t: reset_t, msg: [0xE0 | (ch & 0x0F), 0, 64], track });
}

fn emit_slide_ramp(ev: &mut Vec<Ev>, track: i16, ch: u8, t0: f64, t1: f64, from_semi: f64, to_semi: f64, steps: usize) {
    if t1 <= t0 {
        return;
    }
    let steps = steps.max(2);
    for k in 0..=steps {
        let frac = k as f64 / steps as f64;
        let tt = t0 + (t1 - t0) * frac;
        let ss = from_semi + (to_semi - from_semi) * frac;
        ev.push(Ev { t: tt, msg: pitch_bend_msg(ch, ss), track });
    }
}

/// Collect tempo changes within measure `mi` across ALL tracks and BOTH voices,
/// filtered to `pos < h.length()` and clamped to `>= 20.0` BPM.
fn measure_tempo_changes(song: &Song, mi: usize) -> Vec<(u32, f64)> {
    let mlen = song.headers.get(mi).map(|h| h.length()).unwrap_or(QUARTER * 4);
    let mut changes: Vec<(u32, f64)> = vec![];
    for t in &song.tracks {
        let Some(m) = t.measures.get(mi) else { continue };
        for v in 0..2 {
            let mut pos = 0u32;
            for b in &m.voices[v] {
                if pos >= mlen {
                    break;
                }
                if let Some(tp) = b.tempo {
                    changes.push((pos, (tp as f64).clamp(20.0, 400.0)));
                }
                pos = pos.saturating_add(b.dur.ticks());
            }
        }
    }
    changes.sort_by_key(|c| c.0);
    changes.dedup_by_key(|c| c.0);
    changes
}

/// Compute the active tempo entering measure `target_mi` in score order.
fn tempo_entering_measure(song: &Song, target_mi: usize, include_tick0: bool) -> f64 {
    let mut tempo = (song.tempo as f64).clamp(20.0, 400.0);
    let limit = target_mi.min(song.headers.len());
    for mi in 0..limit {
        let changes = measure_tempo_changes(song, mi);
        if let Some(&(_, tp)) = changes.last() {
            tempo = tp;
        }
    }
    if include_tick0 && target_mi < song.headers.len() {
        let changes = measure_tempo_changes(song, target_mi);
        if let Some(&(_, tp)) = changes.iter().find(|&&(p, _)| p == 0) {
            tempo = tp;
        }
    }
    tempo
}

pub struct Timeline {
    pub events: Vec<Ev>,
    /// (seconds, measure index, tick offset within measure) for smooth karaoke playhead across all tracks & voices
    pub playhead: Vec<(f64, usize, u32)>,
    pub total: f64,
}

#[derive(Clone, Copy)]
struct ActiveNote {
    note_off_idx: usize,
    onset_time: f64,
    /// Exact end time of the note's beat (without let_ring tail); a Tie is only valid if `st <= tie_end + 0.025`.
    tie_end: f64,
}

pub fn build(
    song: &Song,
    from_measure: usize,
    end_measure: Option<usize>,
    metronome: bool,
    count_in: bool,
    cur_track: usize,
    speed: f32,
) -> Timeline {
    let mut song = song.clone();
    song.normalize();
    assign_channels(&mut song);
    let mut ev: Vec<Ev> = vec![];
    let mut playhead: Vec<(f64, usize, u32)> = vec![];
    let speed = speed.clamp(0.1, 3.0) as f64;

    if song.headers.is_empty() || song.tracks.is_empty() {
        return Timeline { events: ev, playhead, total: 0.0 };
    }

    // Setup programs / volume / pan / chorus / reverb / pitch-bend range (±12 semitones)
    let mut ch9_initialized = false;
    for (ti, t) in song.tracks.iter().enumerate() {
        let ch = t.channel & 0x0F;
        let tr = ti as i16;
        if t.percussion {
            ch9_initialized = true;
            // GM Drum Kit Bank Select + Program 0 so AUMIDISynth preloads percussion on ch 9
            ev.push(Ev { t: 0.0, msg: [0xB9, 0, 0x78], track: tr });
            ev.push(Ev { t: 0.0, msg: [0xB9, 32, 0], track: tr });
            ev.push(Ev { t: 0.0, msg: [0xC9, 0, 0], track: tr });
        } else {
            ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 0, 0], track: tr });
            ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 32, 0], track: tr });
            ev.push(Ev { t: 0.0, msg: [0xC0 | ch, t.program.min(127), 0], track: tr });
        }
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 7, t.volume.min(127)], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 10, t.pan.min(127)], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 91, t.reverb.min(127)], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 93, t.chorus.min(127)], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 1, 0], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 11, 127], track: tr });
        // RPN 0,0 = Pitch Bend Sensitivity (±12 semitones), then close RPN (127,127)
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 101, 0], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 100, 0], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 6, 12], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 38, 0], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 101, 127], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xB0 | ch, 100, 127], track: tr });
        ev.push(Ev { t: 0.0, msg: [0xE0 | ch, 0, 64], track: tr });
    }
    if (metronome || count_in) && !ch9_initialized {
        ev.push(Ev { t: 0.0, msg: [0xB9, 0, 0x78], track: -1 });
        ev.push(Ev { t: 0.0, msg: [0xB9, 32, 0], track: -1 });
        ev.push(Ev { t: 0.0, msg: [0xC9, 0, 0], track: -1 });
        ev.push(Ev { t: 0.0, msg: [0xB9, 7, 115], track: -1 });
        ev.push(Ev { t: 0.0, msg: [0xB9, 10, 64], track: -1 });
        ev.push(Ev { t: 0.0, msg: [0xB9, 91, 0], track: -1 });
        ev.push(Ev { t: 0.0, msg: [0xB9, 93, 0], track: -1 });
    }

    let order = play_order_range(&song, from_measure, end_measure);
    if order.is_empty() {
        return Timeline { events: ev, playhead, total: 0.0 };
    }

    let mut now = 0.0f64;
    let spq = |tempo: f64| 60.0 / (tempo.clamp(20.0, 400.0) * speed);

    if count_in {
        let first_mi = order[0];
        let h = &song.headers[first_mi];
        let ci_tempo = tempo_entering_measure(&song, first_mi, true);
        let beat = spq(ci_tempo) * 4.0 / h.den.max(1) as f64;
        for k in 0..h.num.max(1) {
            let note = if k == 0 && crate::defaults::METRONOME_DIFFERENT_FIRST { 34 } else { 33 };
            ev.push(Ev {
                t: now,
                msg: [0x99, note, crate::defaults::metronome_velocity(crate::defaults::METRONOME_VOLUME)],
                track: -1,
            });
            ev.push(Ev { t: now + 0.05, msg: [0x89, note, 0], track: -1 });
            now += beat;
        }
    }

    // Per-track, per-voice, per-string active sounding note (for ties and let_ring without cross-voice interference)
    let mut active: Vec<[Vec<Option<ActiveNote>>; 2]> = song
        .tracks
        .iter()
        .map(|t| [vec![None; t.strings.len() + 1], vec![None; t.strings.len() + 1]])
        .collect();

    // Per-track, per-voice, per-string legato flags from previous beat (hammer-on/pull-off or legato slide)
    let mut legato_next: Vec<[Vec<bool>; 2]> = song
        .tracks
        .iter()
        .map(|t| [vec![false; t.strings.len() + 1], vec![false; t.strings.len() + 1]])
        .collect();

    for (oi, &mi) in order.iter().enumerate() {
        let h = &song.headers[mi];
        let mlen_u32 = h.length().max(1);
        let mlen = mlen_u32 as f64;

        // Tempo entering this measure (properly handles jumps back in repeats!)
        let tempo_at_start = tempo_entering_measure(&song, mi, false);
        let changes = measure_tempo_changes(&song, mi);

        let to_sec = |tick: f64| -> f64 {
            let mut t = 0.0;
            let mut last = 0.0;
            let mut tp = tempo_at_start;
            for &(p, ntp) in &changes {
                let p = p as f64;
                if p >= tick {
                    break;
                }
                t += (p - last) / QUARTER as f64 * spq(tp);
                last = p;
                tp = ntp;
            }
            t + (tick - last) / QUARTER as f64 * spq(tp)
        };

        let bar_end_sec = now + to_sec(mlen);

        // High-resolution karaoke playhead samples including end-of-measure anchor so playhead never freezes
        let steps = (h.num.max(1) as u32 * 4).clamp(8, 32);
        for k in 0..steps {
            let tick = mlen_u32 * k / steps;
            playhead.push((now + to_sec(tick as f64), mi, tick));
        }
        playhead.push(((bar_end_sec - 1e-5).max(now), mi, mlen_u32));

        // Exact onset timestamps for beats on the active track strictly inside this measure
        if let Some(t) = song.tracks.get(cur_track) {
            for v in 0..2 {
                let mut pos = 0u32;
                for b in &t.measures[mi].voices[v] {
                    if pos >= mlen_u32 {
                        break;
                    }
                    playhead.push((now + to_sec(pos as f64), mi, pos));
                    pos = pos.saturating_add(b.dur.ticks());
                }
            }
        }

        if metronome {
            let beat_ticks = QUARTER as f64 * 4.0 / h.den.max(1) as f64;
            for k in 0..h.num.max(1) {
                let tt = now + to_sec(k as f64 * beat_ticks);
                let note = if k == 0 && crate::defaults::METRONOME_DIFFERENT_FIRST { 34 } else { 33 };
                ev.push(Ev {
                    t: tt,
                    msg: [0x99, note, crate::defaults::metronome_velocity(crate::defaults::METRONOME_VOLUME)],
                    track: -1,
                });
                ev.push(Ev { t: tt + 0.05, msg: [0x89, note, 0], track: -1 });
            }
        }

        // Emit all tracks (real-time mute/solo is enforced dynamically by the audio thread)
        let next_mi = order.get(oi + 1).copied();
        for (ti, t) in song.tracks.iter().enumerate() {
            let ch = t.channel & 0x0F;
            let tr = ti as i16;
            for v in 0..2 {
                let voice = &t.measures[mi].voices[v];
                let mut pos = 0u32;
                for (bi, b) in voice.iter().enumerate() {
                    if pos >= mlen_u32 {
                        break;
                    }
                    let dticks = b.dur.ticks().max(1);
                    let start = now + to_sec(pos as f64);
                    let end_tick = pos.saturating_add(dticks).min(mlen_u32);
                    let end = now + to_sec(end_tick as f64);
                    let dur = (end - start).max(0.015);

                    // Beat-level effects: fade-in (CC #11 Expression) & tremolo bar
                    if b.fx.fade_in && !b.notes.is_empty() {
                        let steps = 8usize;
                        for k in 0..=steps {
                            let tt = start + dur * (k as f64 / steps as f64);
                            let expr = (24 + ((127 - 24) * k / steps)) as u8;
                            ev.push(Ev { t: tt, msg: [0xB0 | ch, 11, expr], track: tr });
                        }
                        ev.push(Ev { t: end, msg: [0xB0 | ch, 11, 127], track: tr });
                    }
                    if !t.percussion {
                        if let Some(tb) = &b.fx.tremolo_bar {
                            if !b.notes.is_empty() {
                                emit_bend_curve(&mut ev, tr, ch, start, dur, tb);
                            }
                        }
                    }

                    let mut beat_uses_pitch_fx = !t.percussion && b.fx.tremolo_bar.is_some();
                    let mut want_vibrato_depth: f64 = if b.fx.vibrato_wide { 0.45 } else { 0.0 };

                    let nn = b.notes.len().max(1) as f64;
                    let mut next_legato_strings = vec![false; t.strings.len() + 1];

                    for (k, n) in b.notes.iter().enumerate() {
                        let sidx = (n.string as usize).min(t.strings.len());
                        let pitch = sounding_pitch(t, n);
                        let mut st = start;
                        if b.fx.stroke != 0 {
                            let spread = dur.min(0.12) / nn;
                            let idx = if b.fx.stroke > 0 { (b.notes.len() - 1 - k) as f64 } else { k as f64 };
                            st += spread * idx;
                        }
                        let mut len = (end - st).max(0.015);

                        if n.kind == NoteKind::Tie {
                            // Extend the previously sounding note's NoteOff ONLY if it was genuinely adjacent
                            // (no intervening silence or empty bars; prevents orphan ties from stretching old notes).
                            if let Some(slot) = active[ti][v].get_mut(sidx) {
                                if let Some(an) = slot.as_mut() {
                                    if st <= an.tie_end + 0.025 {
                                        let new_off = if n.fx.let_ring && !t.percussion {
                                            (end + (len * 3.0).min(2.5)).max(ev[an.note_off_idx].t)
                                        } else {
                                            end.max(an.onset_time + 0.01)
                                        };
                                        ev[an.note_off_idx].t = new_off;
                                        an.tie_end = end;
                                        if !t.percussion {
                                            if let Some(bend) = &n.fx.bend {
                                                beat_uses_pitch_fx = true;
                                                emit_bend_curve(&mut ev, tr, ch, st, len, bend);
                                            }
                                            if n.fx.vibrato {
                                                want_vibrato_depth = want_vibrato_depth.max(0.26);
                                            }
                                        }
                                    } else {
                                        // Orphan tie after silence/empty bars: drop stale active note
                                        *slot = None;
                                    }
                                }
                            }
                            continue;
                        }

                        // Stop any earlier note still ringing on this (track, voice, string)
                        if let Some(prev) = active[ti][v].get_mut(sidx).and_then(|s| s.take()) {
                            let cut_t = (st - 0.001).max(prev.onset_time + 0.001);
                            if ev[prev.note_off_idx].t > cut_t {
                                ev[prev.note_off_idx].t = cut_t;
                            }
                        }

                        let mut vel = n.velocity;
                        if n.fx.ghost {
                            vel = vel.saturating_sub(30).max(10);
                        }
                        if n.fx.accent {
                            vel = (vel as u16 + 18).min(127) as u8;
                        }
                        if n.fx.heavy_accent {
                            vel = (vel as u16 + 28).min(127) as u8;
                        }
                        if n.fx.harmonic == 4 {
                            vel = (vel as u16 + 14).min(127) as u8;
                        }
                        if legato_next[ti][v].get(sidx).copied().unwrap_or(false) {
                            vel = ((vel as f32) * 0.80).max(15.0) as u8;
                        }

                        if n.kind == NoteKind::Dead {
                            len = 0.05;
                            vel = vel.saturating_sub(20).max(10);
                        } else if n.fx.palm_mute {
                            len = (len * 0.45).min(0.18);
                        } else if n.fx.staccato {
                            len *= 0.5;
                        }

                        if n.fx.hammer || (n.fx.slide & 2 != 0) {
                            next_legato_strings[sidx] = true;
                        }

                        // Grace note (scales with tempo/speed; if at st == 0.0, plays on-beat briefly)
                        if let Some(g) = &n.fx.grace {
                            let gp = t.pitch(&Note::new(n.string, g.fret)).min(127);
                            let base_beats = match g.dur {
                                1 => 0.08,
                                2 => 0.12,
                                _ => 0.17,
                            };
                            let gl = (spq(tempo_at_start) * base_beats).clamp(0.025, 0.12);
                            let gv = if g.dead { g.velocity.saturating_sub(20).max(10) } else { g.velocity };
                            if st >= gl {
                                ev.push(Ev { t: st - gl, msg: [0x90 | ch, gp, gv], track: tr });
                                ev.push(Ev { t: st - 0.002, msg: [0x80 | ch, gp, 0], track: tr });
                            } else {
                                let g_dur = gl.min(len * 0.35);
                                ev.push(Ev { t: st, msg: [0x90 | ch, gp, gv], track: tr });
                                ev.push(Ev { t: st + g_dur - 0.001, msg: [0x80 | ch, gp, 0], track: tr });
                                st += g_dur;
                                len = (end - st).max(0.01);
                            }
                        }

                        // Trill subdivision
                        if let Some((trill_fret, period)) = n.fx.trill {
                            let step_ticks = match period {
                                1 => QUARTER / 4,
                                2 => QUARTER / 8,
                                _ => QUARTER / 16,
                            }
                            .max(30);
                            let trill_pitch = t.pitch(&Note::new(n.string, trill_fret));
                            let mut sub = 0u32;
                            let mut alt = false;
                            while sub < dticks && pos + sub < mlen_u32 {
                                let t_on = now + to_sec((pos + sub) as f64);
                                let next_sub = (sub + step_ticks).min(dticks);
                                let next_t = now + to_sec((pos + next_sub).min(mlen_u32) as f64);
                                let t_off = (t_on + (next_t - t_on) * 0.90).max(t_on + 0.001);
                                let p_sub = if alt { trill_pitch } else { pitch };
                                let v_sub = if alt { ((vel as f32) * 0.85) as u8 } else { vel };
                                ev.push(Ev { t: t_on, msg: [0x90 | ch, p_sub, v_sub.max(10)], track: tr });
                                ev.push(Ev { t: t_off, msg: [0x80 | ch, p_sub, 0], track: tr });
                                sub = next_sub;
                                alt = !alt;
                            }
                            continue;
                        }

                        // Tremolo picking subdivision
                        if n.fx.tremolo != 0 {
                            let step_ticks = (QUARTER * 4 / (n.fx.tremolo.max(8) as u32)).max(30);
                            let mut sub = 0u32;
                            let mut flip = false;
                            while sub < dticks && pos + sub < mlen_u32 {
                                let t_on = now + to_sec((pos + sub) as f64);
                                let next_sub = (sub + step_ticks).min(dticks);
                                let next_t = now + to_sec((pos + next_sub).min(mlen_u32) as f64);
                                let t_off = (t_on + (next_t - t_on) * 0.90).max(t_on + 0.001);
                                let v_sub = if flip { ((vel as f32) * 0.90) as u8 } else { vel };
                                ev.push(Ev { t: t_on, msg: [0x90 | ch, pitch, v_sub.max(10)], track: tr });
                                ev.push(Ev { t: t_off, msg: [0x80 | ch, pitch, 0], track: tr });
                                sub = next_sub;
                                flip = !flip;
                            }
                            continue;
                        }

                        // Slide-in initial pitch bend strictly BEFORE NoteOn
                        if !t.percussion && (n.fx.slide & 48 != 0) {
                            beat_uses_pitch_fx = true;
                            let from_semi = if n.fx.slide & 16 != 0 { -4.0 } else { 4.0 };
                            let ramp = (len * 0.28).clamp(0.015, 0.14).min(len * 0.5);
                            ev.push(Ev { t: (st - 0.0005).max(0.0), msg: pitch_bend_msg(ch, from_semi), track: tr });
                            emit_slide_ramp(&mut ev, tr, ch, st, st + ramp, from_semi, 0.0, 5);
                        }

                        // Standard note onset
                        ev.push(Ev { t: st, msg: [0x90 | ch, pitch, vel], track: tr });

                        // Smooth bend
                        if !t.percussion {
                            if let Some(bend) = &n.fx.bend {
                                beat_uses_pitch_fx = true;
                                emit_bend_curve(&mut ev, tr, ch, st, len, bend);
                            }
                        }

                        // Shift / Legato / Out slides (strictly finishing before next beat's NoteOn)
                        if !t.percussion && (n.fx.slide & 15 != 0) {
                            beat_uses_pitch_fx = true;
                            let reset_t = (st + len - 0.0005).max(st + 0.002);
                            let max_ramp_t = (reset_t - 0.0005).max(st);
                            // Shift (1) or Legato (2) slide to next beat (including across barlines!)
                            if n.fx.slide & 3 != 0 {
                                let next_note = voice
                                    .get(bi + 1)
                                    .and_then(|nb| nb.note(n.string))
                                    .or_else(|| {
                                        if bi + 1 == voice.len() {
                                            next_mi
                                                .and_then(|nmi| t.measures.get(nmi))
                                                .and_then(|nm| nm.voices[v].first())
                                                .and_then(|nb| nb.note(n.string))
                                        } else {
                                            None
                                        }
                                    });
                                if let Some(nn_target) = next_note {
                                    let next_p = sounding_pitch(t, nn_target);
                                    let delta = (next_p as i32 - pitch as i32).clamp(-12, 12) as f64;
                                    if delta.abs() > 0.01 && len > 0.025 {
                                        let t0 = st + len * 0.55;
                                        if max_ramp_t > t0 + 0.002 {
                                            emit_slide_ramp(&mut ev, tr, ch, t0, max_ramp_t, 0.0, delta, 6);
                                            ev.push(Ev { t: reset_t, msg: [0xE0 | ch, 0, 64], track: tr });
                                        }
                                    }
                                }
                            }
                            // Slide out down (4) or up (8)
                            if n.fx.slide & 12 != 0 && len > 0.025 {
                                let target_semi = if n.fx.slide & 4 != 0 { -5.0 } else { 5.0 };
                                let t0 = st + len * 0.62;
                                if max_ramp_t > t0 + 0.002 {
                                    emit_slide_ramp(&mut ev, tr, ch, t0, max_ramp_t, 0.0, target_semi, 6);
                                    ev.push(Ev { t: reset_t, msg: [0xE0 | ch, 0, 64], track: tr });
                                }
                            }
                        }

                        if n.fx.vibrato {
                            want_vibrato_depth = want_vibrato_depth.max(0.26);
                        }

                        // Always emit paired NoteOff and track its index so Ties can extend it cleanly
                        let release_at = if n.fx.let_ring && !t.percussion {
                            st + (len * 4.0).min(len + 2.5)
                        } else if n.fx.hammer {
                            st + len + 0.008
                        } else {
                            st + len
                        };
                        let note_off_idx = ev.len();
                        ev.push(Ev { t: release_at, msg: [0x80 | ch, pitch, 0], track: tr });
                        if let Some(slot) = active[ti][v].get_mut(sidx) {
                            *slot = Some(ActiveNote {
                                note_off_idx,
                                onset_time: st,
                                tie_end: end,
                            });
                        }
                    }

                    // Beat vibrato (CC #1 Modulation + gentle pitch-bend LFO when no bend/slide/bar conflicts)
                    if want_vibrato_depth > 0.0 && !t.percussion && !b.notes.is_empty() {
                        let mod_val = if b.fx.vibrato_wide { 105u8 } else { 64u8 };
                        let reset_t = (end - 0.0005).max(start + 0.002);
                        ev.push(Ev { t: start, msg: [0xB0 | ch, 1, mod_val], track: tr });
                        if !beat_uses_pitch_fx && dur > 0.09 {
                            let onset = start + 0.04;
                            let step = 0.025;
                            let freq = if b.fx.vibrato_wide { 4.8 } else { 5.8 };
                            let mut tt = onset;
                            while tt < reset_t - 0.005 {
                                let phase = (tt - onset) * freq * std::f64::consts::TAU;
                                let semi = phase.sin() * want_vibrato_depth;
                                ev.push(Ev { t: tt, msg: pitch_bend_msg(ch, semi), track: tr });
                                tt += step;
                            }
                            ev.push(Ev { t: reset_t, msg: [0xE0 | ch, 0, 64], track: tr });
                        }
                        ev.push(Ev { t: reset_t, msg: [0xB0 | ch, 1, 0], track: tr });
                    }

                    legato_next[ti][v] = next_legato_strings;
                    pos = pos.saturating_add(dticks);
                }
            }
        }

        now = bar_end_sec;
    }

    // Clamp any trailing let_ring NoteOffs to end cleanly at song end `now` (plus brief natural tail)
    let max_tail = now + 0.15;
    for e in &mut ev {
        if (e.msg[0] & 0xF0) == 0x80 && e.t > max_tail {
            e.t = max_tail;
        }
    }

    ev.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    playhead.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    Timeline { events: ev, playhead, total: now }
}

/// Interpolate the exact (measure, tick) at playback elapsed time `t_sec`.
pub fn playhead_at(samples: &[(f64, usize, u32)], t_sec: f64) -> Option<(usize, u32)> {
    if samples.is_empty() || t_sec < samples[0].0 {
        return None;
    }
    let idx = samples.partition_point(|s| s.0 <= t_sec).saturating_sub(1);
    let (t0, m0, tick0) = samples[idx];
    if let Some(&(t1, m1, tick1)) = samples.get(idx + 1) {
        if m1 == m0 && t1 > t0 && tick1 >= tick0 {
            let frac = ((t_sec - t0) / (t1 - t0)).clamp(0.0, 1.0);
            let tick = tick0 + ((tick1 - tick0) as f64 * frac).round() as u32;
            return Some((m0, tick));
        }
    }
    Some((m0, tick0))
}

fn write_vlq(out: &mut Vec<u8>, mut v: u32) {
    let mut buf = vec![(v & 0x7f) as u8];
    v >>= 7;
    while v > 0 {
        buf.push(((v & 0x7f) as u8) | 0x80);
        v >>= 7;
    }
    buf.reverse();
    out.extend(buf);
}

fn wrap_track_chunk(body: &[u8]) -> Vec<u8> {
    let mut out = b"MTrk".to_vec();
    out.extend((body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Standard MIDI file (Format 1: conductor track with real tempos & time signatures
/// + one named MIDI track per instrument) at 960 ticks per quarter note.
pub fn to_midi(song: &Song) -> Vec<u8> {
    let mut s = song.clone();
    s.normalize();
    assign_channels(&mut s);
    let tpq = QUARTER;
    let order = play_order(&s, 0);

    // Build tempo map (sec_start, tick_start, bpm) & conductor track using the exact same tempo rules as build()
    let mut tempo_segs: Vec<(f64, u32, f64)> = vec![];
    let mut conductor_events: Vec<(u32, Vec<u8>)> = vec![];

    if !s.title.is_empty() {
        let mut ev = vec![0xFF, 0x03];
        let bytes = s.title.as_bytes();
        write_vlq(&mut ev, bytes.len() as u32);
        ev.extend_from_slice(bytes);
        conductor_events.push((0, ev));
    }

    let mut cur_tempo = (s.tempo as f64).clamp(20.0, 400.0);
    let mut cur_sec = 0.0f64;
    let mut cur_tick = 0u32;
    let mut last_sig: Option<(u8, u8)> = None;

    let set_tempo_ev = |ev: &mut Vec<(u32, Vec<u8>)>, tick: u32, bpm: f64| {
        let us = (60_000_000.0 / bpm.clamp(20.0, 400.0)).round() as u32;
        let msg = vec![0xFF, 0x51, 0x03, ((us >> 16) & 0xFF) as u8, ((us >> 8) & 0xFF) as u8, (us & 0xFF) as u8];
        // Deduplicate Set Tempo events at the exact same tick (keeping the latest)
        if let Some(prev) = ev.iter_mut().rev().find(|(t, d)| *t == tick && d.starts_with(&[0xFF, 0x51])) {
            prev.1 = msg;
        } else {
            ev.push((tick, msg));
        }
    };

    set_tempo_ev(&mut conductor_events, 0, cur_tempo);
    tempo_segs.push((0.0, 0, cur_tempo));

    for &mi in &order {
        let h = &s.headers[mi];
        let sig = (h.num, h.den);
        if last_sig != Some(sig) {
            let dd = (h.den.max(1) as f32).log2().round() as u8;
            conductor_events.push((cur_tick, vec![0xFF, 0x58, 0x04, h.num, dd, 24, 8]));
            last_sig = Some(sig);
        }
        let bar_start_tempo = tempo_entering_measure(&s, mi, false);
        if (bar_start_tempo - cur_tempo).abs() > 0.01 {
            cur_tempo = bar_start_tempo;
            set_tempo_ev(&mut conductor_events, cur_tick, cur_tempo);
            tempo_segs.push((cur_sec, cur_tick, cur_tempo));
        }
        let changes = measure_tempo_changes(&s, mi);
        let mlen = h.length().max(1);
        let mut local_tick = 0u32;
        for (p, ntp) in changes {
            let p = p.min(mlen);
            let dt = p.saturating_sub(local_tick);
            cur_sec += dt as f64 / tpq as f64 * (60.0 / cur_tempo);
            cur_tick += dt;
            local_tick = p;
            cur_tempo = ntp.clamp(20.0, 400.0);
            set_tempo_ev(&mut conductor_events, cur_tick, cur_tempo);
            tempo_segs.push((cur_sec, cur_tick, cur_tempo));
        }
        let rem = mlen.saturating_sub(local_tick);
        cur_sec += rem as f64 / tpq as f64 * (60.0 / cur_tempo);
        cur_tick += rem;
    }

    let sec_to_tick = |sec: f64| -> u32 {
        let sec = sec.max(0.0);
        let mut seg = tempo_segs[0];
        for &candidate in &tempo_segs {
            if candidate.0 <= sec + 1e-6 {
                seg = candidate;
            } else {
                break;
            }
        }
        let dt_sec = (sec - seg.0).max(0.0);
        let dt_ticks = dt_sec * (seg.2 / 60.0) * tpq as f64;
        seg.1 + dt_ticks.round() as u32
    };

    // Build full timeline at 100% speed without metronome/count-in
    let tl = build(&s, 0, None, false, false, 0, 1.0);

    // Track 0: conductor chunk
    conductor_events.sort_by_key(|e| e.0);
    let mut cond_bytes = vec![];
    let mut last = 0u32;
    for (tick, data) in conductor_events {
        write_vlq(&mut cond_bytes, tick.saturating_sub(last));
        last = tick.max(last);
        cond_bytes.extend_from_slice(&data);
    }
    write_vlq(&mut cond_bytes, 0);
    cond_bytes.extend([0xFF, 0x2F, 0x00]);

    let mut chunks = vec![wrap_track_chunk(&cond_bytes)];

    // Export ALL per-instrument tracks (assigning MIDI Port meta-events when >15 melodic tracks wrap)
    let mut melodic_idx = 0usize;
    for (ti, t) in s.tracks.iter().enumerate() {
        let mut trk = vec![];
        if !t.percussion {
            let port = (melodic_idx / 15) as u8;
            melodic_idx += 1;
            if port > 0 {
                write_vlq(&mut trk, 0);
                trk.extend([0xFF, 0x21, 0x01, port]);
            }
        }
        // Track Name meta-event
        write_vlq(&mut trk, 0);
        trk.extend([0xFF, 0x03]);
        let name_b = t.name.as_bytes();
        write_vlq(&mut trk, name_b.len() as u32);
        trk.extend_from_slice(name_b);

        let mut last = 0u32;
        for e in tl.events.iter().filter(|e| e.track == ti as i16) {
            let tick = sec_to_tick(e.t);
            write_vlq(&mut trk, tick.saturating_sub(last));
            last = tick.max(last);
            let st = e.msg[0];
            trk.push(st);
            trk.push(e.msg[1]);
            if !(0xC0..0xE0).contains(&st) {
                trk.push(e.msg[2]);
            }
        }
        write_vlq(&mut trk, 0);
        trk.extend([0xFF, 0x2F, 0x00]);
        chunks.push(wrap_track_chunk(&trk));
    }

    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes()); // Format 1 (multi-track)
    out.extend((chunks.len() as u16).to_be_bytes());
    out.extend((tpq as u16).to_be_bytes());
    for c in chunks {
        out.extend(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_harmonics_use_real_overtone_pitches() {
        let t = Track::guitar("G", 1); // string 6 = E2 (40)
        let mut n12 = Note::new(6, 12);
        n12.fx.harmonic = 1;
        assert_eq!(sounding_pitch(&t, &n12), 52); // E3 (+12)

        let mut n7 = Note::new(6, 7);
        n7.fx.harmonic = 1;
        assert_eq!(sounding_pitch(&t, &n7), 59); // B3 (+19)

        let mut n5 = Note::new(6, 5);
        n5.fx.harmonic = 1;
        assert_eq!(sounding_pitch(&t, &n5), 64); // E4 (+24)
    }

    #[test]
    fn effects_emit_midi_events() {
        let mut s = Song::new_blank();
        s.tempo = 120;
        let m = &mut s.tracks[0].measures[0];

        // Beat 0: slide shift + fade-in
        let mut b0 = Beat::new(Dur { value: 4, ..Default::default() });
        let mut n0 = Note::new(3, 5);
        n0.fx.slide = 1;
        b0.notes.push(n0);
        b0.rest = false;
        b0.fx.fade_in = true;
        m.voices[0].push(b0);

        // Beat 1: vibrato
        let mut b1 = Beat::new(Dur { value: 4, ..Default::default() });
        let mut n1 = Note::new(3, 7);
        n1.fx.vibrato = true;
        b1.notes.push(n1);
        b1.rest = false;
        m.voices[0].push(b1);

        // Beat 2: tremolo picking 16th (4 hits in a quarter note)
        let mut b2 = Beat::new(Dur { value: 4, ..Default::default() });
        let mut n2 = Note::new(6, 0);
        n2.fx.tremolo = 16;
        b2.notes.push(n2);
        b2.rest = false;
        m.voices[0].push(b2);

        // Beat 3: trill (period 1 = 16th → 4 alternating hits)
        let mut b3 = Beat::new(Dur { value: 4, ..Default::default() });
        let mut n3 = Note::new(1, 5);
        n3.fx.trill = Some((7, 1));
        b3.notes.push(n3);
        b3.rest = false;
        m.voices[0].push(b3);

        let tl = build(&s, 0, None, false, false, 0, 1.0);

        assert!(tl.events.iter().any(|e| e.msg[0] == 0xB0 && e.msg[1] == 11 && e.msg[2] < 50));
        assert!(tl.events.iter().any(|e| e.msg[0] == 0xB0 && e.msg[1] == 1 && e.msg[2] == 64));
        assert!(tl.events.iter().any(|e| e.msg[0] == 0xE0 && (e.msg[1] != 0 || e.msg[2] != 64)));
        let trem_hits = tl.events.iter().filter(|e| e.msg[0] == 0x90 && e.msg[1] == 40).count();
        assert_eq!(trem_hits, 4);
        let trill_a = tl.events.iter().filter(|e| e.msg[0] == 0x90 && e.msg[1] == 69).count();
        let trill_b = tl.events.iter().filter(|e| e.msg[0] == 0x90 && e.msg[1] == 71).count();
        assert_eq!(trill_a, 2);
        assert_eq!(trill_b, 2);
    }

    #[test]
    fn full_bend_always_resets_pitch_wheel_to_center_last() {
        let mut s = Song::new_blank();
        s.tempo = 120;
        let mut b = Beat::new(Dur { value: 4, ..Default::default() });
        let mut n = Note::new(2, 10);
        n.fx.bend = Some(Bend::full());
        b.notes.push(n);
        b.rest = false;
        s.tracks[0].measures[0].voices[0].push(b);

        let tl = build(&s, 0, None, false, false, 0, 1.0);
        let bends: Vec<&Ev> = tl.events.iter().filter(|e| e.msg[0] == 0xE0).collect();
        assert!(bends.len() >= 3);
        let last = bends.last().unwrap();
        assert_eq!(last.msg, [0xE0, 0, 64], "last pitch bend event must return wheel to center");
    }

    #[test]
    fn normal_ties_sustain_and_multivoice_let_ring_never_emits_noteoff_before_noteon() {
        let mut s = Song::new_blank();
        s.tempo = 120; // quarter = 0.5s
        // Beat 0 (0.0..0.5): normal note on string 1, fret 5 (A4 = 69)
        let mut b0 = Beat::new(Dur { value: 4, ..Default::default() });
        b0.notes.push(Note::new(1, 5));
        b0.rest = false;
        // Beat 1 (0.5..1.0): Tie on string 1 -> must extend NoteOff to 1.0s!
        let mut b1 = Beat::new(Dur { value: 4, ..Default::default() });
        let mut nt = Note::new(1, 5);
        nt.kind = NoteKind::Tie;
        b1.notes.push(nt);
        b1.rest = false;
        s.tracks[0].measures[0].voices[0].extend([b0, b1]);

        // Voice 0 later beat has let_ring on string 6; Voice 1 beat 0 strikes string 6 earlier
        let mut b2 = Beat::new(Dur { value: 4, ..Default::default() });
        let mut lr = Note::new(6, 3);
        lr.fx.let_ring = true;
        b2.notes.push(lr);
        b2.rest = false;
        s.tracks[0].measures[0].voices[0].push(b2);

        let mut v1b0 = Beat::new(Dur { value: 4, ..Default::default() });
        v1b0.notes.push(Note::new(6, 0));
        v1b0.rest = false;
        s.tracks[0].measures[0].voices[1].push(v1b0);

        let tl = build(&s, 0, None, false, false, 0, 1.0);
        let on69 = tl.events.iter().find(|e| e.msg[0] == 0x90 && e.msg[1] == 69).unwrap();
        let off69 = tl.events.iter().find(|e| e.msg[0] == 0x80 && e.msg[1] == 69).unwrap();
        assert!((off69.t - on69.t - 1.0).abs() < 0.02, "tied note should last 1.0s, got {}", off69.t - on69.t);

        // Every NoteOn must be followed by a NoteOff at >= onset time
        for pitch in [40u8, 43, 69] {
            let on_t = tl.events.iter().find(|e| e.msg[0] == 0x90 && e.msg[1] == pitch).unwrap().t;
            let off_t = tl.events.iter().find(|e| e.msg[0] == 0x80 && e.msg[1] == pitch).unwrap().t;
            assert!(off_t > on_t, "pitch {pitch} had NoteOff ({off_t}) <= NoteOn ({on_t})");
        }
    }

    #[test]
    fn play_order_handles_standard_and_multibar_alternate_endings() {
        // [0: open, 1, 2: alt=1, 3: close=1, 4: alt=2, 5]
        let mut s = Song::new_blank();
        while s.headers.len() < 6 {
            s.add_measure(s.headers.len());
        }
        s.headers[0].repeat_open = true;
        s.headers[2].alt = 0b01;
        s.headers[3].repeat_close = 1;
        s.headers[4].alt = 0b10;
        assert_eq!(play_order(&s, 0), vec![0, 1, 2, 3, 0, 1, 4, 5]);
        // Starting on 2nd ending must play bar 4 and 5 (not skip bar 4!)
        assert_eq!(play_order(&s, 4), vec![4, 5]);
    }

    #[test]
    fn orphan_tie_after_empty_bars_does_not_stretch_earlier_note() {
        let mut s = Song::new_blank();
        s.tempo = 120; // 4/4 bar = 2.0s
        while s.headers.len() < 4 {
            s.add_measure(s.headers.len());
        }
        // Bar 0: whole note on string 4, fret 8 (Bb3 = 58)
        let mut b0 = Beat::new(Dur { value: 1, ..Default::default() });
        b0.notes.push(Note::new(4, 8));
        b0.rest = false;
        s.tracks[0].measures[0].voices[0].push(b0);
        // Bars 1 & 2: completely empty!
        // Bar 3: orphan Tie on string 4, fret 8
        let mut b3 = Beat::new(Dur { value: 1, ..Default::default() });
        let mut nt = Note::new(4, 8);
        nt.kind = NoteKind::Tie;
        b3.notes.push(nt);
        b3.rest = false;
        s.tracks[0].measures[3].voices[0].push(b3);

        let tl = build(&s, 0, None, false, false, 0, 1.0);
        let on = tl.events.iter().find(|e| e.msg[0] == 0x90 && e.msg[1] == 58).unwrap();
        let off = tl.events.iter().find(|e| e.msg[0] == 0x80 && e.msg[1] == 58).unwrap();
        assert!(
            (off.t - on.t - 2.0).abs() < 0.05,
            "bar 0 note must end at 2.0s, not be stretched to bar 3 by orphan tie (got {:.2}s)",
            off.t - on.t
        );
    }

    #[test]
    fn selection_range_and_format1_midi() {
        let mut s = Song::new_blank();
        s.tempo = 140;
        let order = play_order_range(&s, 1, Some(2));
        assert_eq!(order, vec![1, 2]);

        let mid = to_midi(&s);
        assert_eq!(&mid[0..4], b"MThd");
        assert_eq!(u16::from_be_bytes([mid[8], mid[9]]), 1);
        assert_eq!(u16::from_be_bytes([mid[10], mid[11]]), 2);
    }
}
