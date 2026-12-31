use cuerdas::{ascii_tab, audio, compose, data, defaults, gp, ipc, load_file, mcp, model, player, theme, transcribe, view};
use eframe::egui::{self, pos2, vec2, Color32, FontData, FontDefinitions, FontFamily, Key, RichText, Sense};
use model::*;
use std::path::PathBuf;
use std::time::Instant;
use view::Cursor;

// ------------------------------------------------------------------ app state

#[derive(PartialEq, Clone, Copy)]
enum Dialog {
    None,
    Info,
    Track,
    TimeSig,
    Repeat,
    Marker,
    Bend,
    Transpose,
    Text,
    Chord,
    Tempo,
    Key,
    Help,
    About,
    GoTo,
    Mcp,
    AudioImport,
    AudioTools,
    ConfirmUnsaved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingAction {
    OpenDialog,
    OpenPath(PathBuf),
    NewSong,
    Quit,
}

struct AudioImportState {
    path: Option<PathBuf>,
    /// [guitar, bass, piano, drums, vocals, other]
    stems: [bool; 6],
    skip_separation: bool,
    replace_song: bool,
    start_sec: f32,
    duration_sec: f32,
    manual_bpm: f32,
    time_sig_num: u8,
    time_sig_den: u8,
    grid_div: u8,
    sensitivity: f32,
    guitar_tuning: String,
    rx: Option<std::sync::mpsc::Receiver<transcribe::TranscribeMsg>>,
    cancel: Option<transcribe::TranscribeCancel>,
    progress: f32,
    progress_msg: String,
    busy: bool,
}

impl Default for AudioImportState {
    fn default() -> Self {
        Self {
            path: None,
            stems: [true, false, false, false, false, false],
            skip_separation: false,
            replace_song: true,
            start_sec: 0.0,
            duration_sec: 0.0,
            manual_bpm: 0.0,
            time_sig_num: 4,
            time_sig_den: 4,
            grid_div: 16,
            sensitivity: 0.55,
            guitar_tuning: "Guitar Standard Tuning".into(),
            rx: None,
            cancel: None,
            progress: 0.0,
            progress_msg: String::new(),
            busy: false,
        }
    }
}

struct App {
    song: Song,
    path: Option<PathBuf>,
    dirty: bool,
    cur: Cursor,
    sel_end: Option<usize>,
    undo: Vec<(Song, Cursor)>,
    redo: Vec<(Song, Cursor)>,
    clipboard: Option<Vec<Measure>>,
    dur: Dur,
    pending_digit: Option<(u8, Instant)>,
    // view
    zoom: f32,
    notation: bool,
    tab: bool,
    multitrack: bool,
    show_fretboard: bool,
    show_piano: bool,
    dark_paper: bool,
    scale_on: bool,
    scale_root: u8,
    scale_mode_idx: usize,
    // chord builder
    chord_root: u8,
    chord_qual: usize,
    chord_pos: u8,
    // sound
    audio: audio::Audio,
    soundfonts: Vec<PathBuf>,
    playing: bool,
    play_start: Instant,
    play_range: Option<(usize, usize)>,
    playhead_times: Vec<(f64, usize, u32)>,
    play_pos: Option<(usize, u32)>,
    play_total: f64,
    metronome: bool,
    count_in: bool,
    looped: bool,
    loop_trainer: bool,
    last_backup: Instant,
    speed: f32,
    play_while_edit: bool,
    tempo_drag_saved: bool,
    // dialogs
    dialog: Dialog,
    dlg_target: Cursor,
    dlg_info: Option<[String; 9]>,
    dlg_track: Option<Track>,
    dlg_num: (i32, i32),
    dlg_text: String,
    dlg_flag: bool,
    dlg_bend: i32,
    status: String,
    error: Option<String>,
    // screenshot
    shot: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
    music_font: bool,
    scroll_to_cursor: bool,
    hits: Vec<view::Hit>,
    confirm_quit: bool,
    pending_action: Option<PendingAction>,
    recent_files: Vec<PathBuf>,
    audio_import: AudioImportState,
    install_job: Option<std::thread::JoinHandle<Result<(), String>>>,
    install_status: String,
    ipc: Option<ipc::IpcServer>,
}

fn demo_song() -> Song {
    let mut s = Song::new_blank();
    s.title = "Canción nueva".into();
    s.artist = "Mi grupo".into();
    s.tempo = 96;
    for _ in 0..4 {
        s.add_measure(s.headers.len());
    }
    let t = &mut s.tracks[0];
    t.name = "Guitarra acústica".into();
    let e = |d: u8| Dur { value: d, dotted: false, tuplet: (1, 1) };
    // a simple arpeggio progression: Em – C – G – D
    let prog: [[(u8, u8); 4]; 4] = [
        [(6, 0), (3, 0), (2, 0), (1, 0)],
        [(5, 3), (3, 0), (2, 1), (1, 0)],
        [(6, 3), (3, 0), (2, 0), (1, 3)],
        [(4, 0), (3, 2), (2, 3), (1, 2)],
    ];
    for (mi, ch) in prog.iter().enumerate() {
        let m = &mut t.measures[mi];
        for k in 0..8 {
            let (st, fr) = ch[[0, 1, 2, 3, 2, 1, 2, 3][k]];
            let mut b = Beat::new(e(8));
            b.rest = false;
            b.notes.push(Note::new(st, fr));
            if k == 0 {
                b.chord = Some(["Em", "C", "G", "D"][mi].into());
                b.notes[0].fx.let_ring = true;
            }
            m.voices[0].push(b);
        }
    }
    // a little lead phrase with effects
    let m = &mut t.measures[4];
    let mut b = Beat::new(e(4));
    b.notes.push(Note::new(3, 7));
    b.notes[0].fx.bend = Some(Bend::full());
    b.rest = false;
    m.voices[0].push(b);
    let mut b = Beat::new(e(8));
    b.notes.push(Note::new(2, 8));
    b.notes[0].fx.hammer = true;
    b.rest = false;
    m.voices[0].push(b);
    let mut b = Beat::new(e(8));
    b.notes.push(Note::new(2, 10));
    b.rest = false;
    m.voices[0].push(b);
    let mut b = Beat::new(Dur { value: 4, dotted: true, tuplet: (1, 1) });
    b.notes.push(Note::new(1, 7));
    b.notes[0].fx.vibrato = true;
    b.rest = false;
    m.voices[0].push(b);
    let mut b = Beat::new(e(8));
    b.notes.push(Note::new(6, 0));
    b.notes.push(Note::new(5, 2));
    b.notes[0].fx.palm_mute = true;
    b.notes[1].fx.palm_mute = true;
    b.rest = false;
    m.voices[0].push(b);
    s.headers[0].marker = Some(Marker { title: "Intro".into(), color: [200, 0, 0] });
    s.headers[0].repeat_open = true;
    s.headers[3].repeat_close = 1;
    // bass track
    let mut bass = Track::guitar("Bajo eléctrico", s.headers.len());
    bass.strings = vec![43, 38, 33, 28];
    bass.program = 33;
    bass.color = [0, 120, 255];
    for (mi, (st, fr)) in [(4u8, 0u8), (3, 3), (4, 3), (3, 5)].iter().enumerate() {
        let mut b = Beat::new(e(2));
        b.rest = false;
        b.notes.push(Note::new(*st, *fr));
        bass.measures[mi].voices[0].push(b.clone());
        bass.measures[mi].voices[0].push(b);
    }
    s.tracks.push(bass);
    s
}

impl App {
    fn new(ctx: &egui::Context, shot: Option<PathBuf>, open: Option<PathBuf>) -> App {
        let music_font = setup_fonts(ctx);
        theme::apply(ctx);
        let saved_bank = if shot.is_none() { audio::load_saved_soundbank() } else { None };
        let dark_paper = if shot.is_none() { theme::load_dark_paper_pref() } else { true };
        let recent_files = if shot.is_none() { theme::load_recent_files() } else { vec![] };
        let audio = audio::Audio::new(shot.is_none(), saved_bank);
        let soundfonts = audio::discover_soundfonts();
        let initial_status = if audio.ok {
            format!("Listo — Banco: {}", audio.bank_display_name())
        } else {
            "Sin salida de sonido.".into()
        };
        let ipc_server = if shot.is_none() {
            let wake_ctx = ctx.clone();
            ipc::IpcServer::start(move || wake_ctx.request_repaint()).ok()
        } else {
            None
        };
        let mut app = App {
            song: demo_song(),
            path: None,
            dirty: false,
            cur: Cursor { string: 1, ..Default::default() },
            sel_end: None,
            undo: vec![],
            redo: vec![],
            clipboard: None,
            dur: Dur { value: 8, ..Default::default() },
            pending_digit: None,
            zoom: defaults::ZOOM_PERCENT as f32 / 100.0,
            notation: !defaults::HIDE_NOTATION,
            tab: !defaults::HIDE_TAB,
            multitrack: false,
            show_fretboard: true,
            show_piano: true,
            dark_paper,
            scale_on: true,
            scale_root: 4,      // E
            scale_mode_idx: 1,  // minor
            chord_root: 4,      // E
            chord_qual: 1,      // m
            chord_pos: 0,
            status: initial_status,
            audio,
            soundfonts,
            playing: false,
            play_start: Instant::now(),
            play_range: None,
            playhead_times: vec![],
            play_pos: None,
            play_total: 0.0,
            metronome: defaults::METRONOME_ON,
            count_in: defaults::COUNT_DOWN_ON,
            looped: false,
            loop_trainer: false,
            last_backup: Instant::now(),
            speed: 1.0,
            play_while_edit: defaults::PLAY_WHILE_EDITING,
            tempo_drag_saved: false,
            dialog: Dialog::None,
            dlg_target: Cursor { string: 1, ..Default::default() },
            dlg_info: None,
            dlg_track: None,
            dlg_num: (0, 0),
            dlg_text: String::new(),
            dlg_flag: false,
            dlg_bend: 100,
            error: None,
            shot,
            frames: 0,
            shot_requested: false,
            music_font,
            scroll_to_cursor: false,
            hits: vec![],
            confirm_quit: false,
            pending_action: None,
            recent_files,
            audio_import: AudioImportState::default(),
            install_job: None,
            install_status: String::new(),
            ipc: ipc_server,
        };
        if let Some(p) = open {
            app.open_path(p);
        }
        app
    }

    // ---------------------------------------------------------------- helpers
    fn track(&self) -> &Track {
        &self.song.tracks[self.cur.track]
    }
    fn voice(&self) -> &Vec<Beat> {
        &self.song.tracks[self.cur.track].measures[self.cur.measure].voices[self.cur.voice]
    }
    fn beat(&self) -> Option<&Beat> {
        self.voice().get(self.cur.beat)
    }
    fn beat_mut(&mut self) -> Option<&mut Beat> {
        let c = self.cur;
        self.song.tracks[c.track].measures[c.measure].voices[c.voice].get_mut(c.beat)
    }
    fn note_mut(&mut self) -> Option<&mut Note> {
        let s = self.cur.string;
        self.beat_mut().and_then(|b| b.note_mut(s))
    }
    fn snapshot(&mut self) {
        self.undo.push((self.song.clone(), self.cur));
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.pending_digit = None;
        self.dirty = true;
    }
    fn do_undo(&mut self) {
        if let Some((s, c)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.song, s), self.cur));
            self.cur = c;
            self.sel_end = None;
            self.pending_digit = None;
            self.dirty = true;
            self.clamp_cursor();
            if let Some(b) = self.beat() {
                self.dur = b.dur;
            }
            self.sync_live_mute();
        }
    }
    fn do_redo(&mut self) {
        if let Some((s, c)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.song, s), self.cur));
            self.cur = c;
            self.sel_end = None;
            self.pending_digit = None;
            self.dirty = true;
            self.clamp_cursor();
            if let Some(b) = self.beat() {
                self.dur = b.dur;
            }
            self.sync_live_mute();
        }
    }
    fn clamp_cursor(&mut self) {
        let nt = self.song.tracks.len();
        let nh = self.song.headers.len();
        if nt == 0 || nh == 0 {
            self.cur = Cursor { string: 1, ..Default::default() };
            self.sel_end = None;
            self.pending_digit = None;
            return;
        }
        self.cur.track = self.cur.track.min(nt.saturating_sub(1));
        self.cur.measure = self.cur.measure.min(nh.saturating_sub(1));
        self.cur.voice = self.cur.voice.min(1);
        let ns = self.track().strings.len() as u8;
        self.cur.string = self.cur.string.clamp(1, ns.max(1));
        let n = self.voice().len();
        self.cur.beat = self.cur.beat.min(n);
        if let Some(e) = self.sel_end {
            self.sel_end = Some(e.min(nh.saturating_sub(1)));
        }
        self.pending_digit = None;
    }
    /// Make sure a beat exists under the cursor (creates a rest with the current duration).
    fn ensure_beat(&mut self) {
        let c = self.cur;
        let dur = self.dur;
        let v = &mut self.song.tracks[c.track].measures[c.measure].voices[c.voice];
        if c.beat >= v.len() {
            v.push(Beat::new(dur));
            self.cur.beat = v.len() - 1;
        }
    }
    fn preview_beat(&self) {
        if !self.play_while_edit || self.playing {
            return;
        }
        let Some(b) = self.beat() else { return };
        let t = self.track();
        let ch = if t.percussion { 9 } else { 15 };
        let mut on = vec![];
        let mut off = vec![];
        if !t.percussion {
            on.push([0xB0 | ch, 7, 104]);
            on.push([0xB0 | ch, 10, 64]);
            on.push([0xB0 | ch, 91, 0]);
            on.push([0xB0 | ch, 93, 0]);
            on.push([0xC0 | ch, t.program, 0]);
        }
        for n in &b.notes {
            if n.kind == NoteKind::Tie {
                continue;
            }
            let p = player::sounding_pitch(t, n);
            on.push([0x90 | ch, p, n.velocity]);
            off.push([0x80 | ch, p, 0]);
        }
        self.audio.preview(on, off, 450);
    }

    fn set_fret(&mut self, fret: u8) {
        let max = if self.track().percussion { 127 } else { self.track().frets.max(24).saturating_add(6) };
        let fret = fret.min(max);
        self.snapshot();
        self.ensure_beat();
        let s = self.cur.string;
        let vel = self.beat().and_then(|b| b.notes.first()).map(|n| n.velocity).unwrap_or(DEFAULT_VELOCITY);
        let b = self.beat_mut().unwrap();
        b.rest = false;
        if let Some(n) = b.note_mut(s) {
            n.fret = fret;
            if n.kind == NoteKind::Tie {
                n.kind = NoteKind::Normal;
            }
        } else {
            let mut n = Note::new(s, fret);
            n.velocity = vel;
            b.notes.push(n);
            b.notes.sort_by_key(|n| n.string);
        }
        self.preview_beat();
    }

    fn toggle_pitch_from_piano(&mut self, pitch: u8) {
        let track = self.track().clone();
        if track.percussion {
            self.set_fret(pitch);
            return;
        }
        // Check if this pitch is already sounding in the current beat; if so, toggle it off
        if let Some(existing_str) = self.beat().and_then(|b| {
            b.notes
                .iter()
                .find(|n| player::sounding_pitch(&track, n) == pitch)
                .map(|n| n.string)
        }) {
            self.snapshot();
            if let Some(b) = self.beat_mut() {
                b.notes.retain(|n| n.string != existing_str);
                b.rest = b.notes.is_empty();
            }
            self.status = format!("Quitada nota {}", pitch_name(pitch));
            return;
        }
        let used: Vec<u8> = self
            .beat()
            .map(|b| b.notes.iter().map(|n| n.string).collect())
            .unwrap_or_default();
        let pref = self
            .beat()
            .and_then(|b| b.notes.iter().find(|n| n.fret > 0).map(|n| n.fret))
            .or(Some(3));
        let chosen = compose::auto_finger_single(&track, pitch, &used, pref)
            .or_else(|| compose::auto_finger_single(&track, pitch, &[], pref));
        let Some((string, fret)) = chosen else {
            self.status = format!("Nota {} fuera del rango de {}.", pitch_name(pitch), track.name);
            return;
        };
        self.cur.string = string;
        self.set_fret(fret);
        self.status = format!("Nota {} (cuerda {}, traste {})", pitch_name(pitch), string, fret);
    }

    fn type_digit(&mut self, d: u8) {
        let now = Instant::now();
        if let Some((prev, t)) = self.pending_digit {
            if now.duration_since(t).as_millis() < 900 && prev > 0 {
                let v = prev as u32 * 10 + d as u32;
                let lim = if self.track().percussion { 127 } else { 35 };
                if v <= lim {
                    self.do_undo_silent();
                    self.set_fret(v as u8);
                    self.pending_digit = None;
                    return;
                }
            }
        }
        self.set_fret(d);
        self.pending_digit = Some((d, now));
    }
    /// replace the last single-digit entry without leaving an extra undo step
    fn do_undo_silent(&mut self) {
        if let Some((s, c)) = self.undo.pop() {
            self.song = s;
            self.cur = c;
        }
    }

    fn move_beat(&mut self, delta: i32) {
        if self.song.headers.is_empty() || self.song.tracks.is_empty() {
            return;
        }
        let n = self.voice().len() as i32;
        let h = &self.song.headers[self.cur.measure];
        let full = self.song.tracks[self.cur.track].measures[self.cur.measure].ticks(self.cur.voice) >= h.length();
        let maxpos = if full { n - 1 } else { n };
        let nb = self.cur.beat as i32 + delta;
        if nb < 0 {
            if self.cur.measure > 0 {
                self.cur.measure -= 1;
                let n2 = self.voice().len() as i32;
                let full2 = self.song.tracks[self.cur.track].measures[self.cur.measure].ticks(self.cur.voice) >= self.song.headers[self.cur.measure].length();
                self.cur.beat = if full2 { (n2 - 1).max(0) } else { n2 } as usize;
            }
        } else if delta > 0 && nb > maxpos.max(0) {
            if self.cur.measure + 1 < self.song.headers.len() {
                self.cur.measure += 1;
                self.cur.beat = 0;
            } else if full && n > 0 {
                // At end of song: automatically append a new measure while advancing
                self.snapshot();
                let at = self.song.headers.len();
                self.song.add_measure(at);
                self.cur.measure += 1;
                self.cur.beat = 0;
            }
        } else {
            self.cur.beat = nb.min(n).max(0) as usize;
        }
        if let Some(b) = self.beat() {
            self.dur = b.dur;
        }
        self.pending_digit = None;
        self.scroll_to_cursor = true;
    }

    fn move_measure(&mut self, delta: i32) {
        let last = self.song.headers.len().saturating_sub(1) as i32;
        self.cur.measure = (self.cur.measure as i32 + delta).clamp(0, last) as usize;
        self.cur.beat = 0;
        if let Some(b) = self.beat() {
            self.dur = b.dur;
        }
        self.scroll_to_cursor = true;
        self.pending_digit = None;
    }

    fn set_duration(&mut self, value: u8) {
        self.dur.value = value;
        if self.cur.beat < self.voice().len() {
            self.snapshot();
            let v = value;
            if let Some(b) = self.beat_mut() {
                b.dur.value = v;
            }
        }
    }
    fn change_dur(&mut self, f: impl Fn(&mut Dur)) {
        f(&mut self.dur);
        if self.cur.beat < self.voice().len() {
            self.snapshot();
            if let Some(b) = self.beat_mut() {
                f(&mut b.dur);
                self.dur = b.dur;
            }
        }
    }

    fn toggle_note_fx(&mut self, f: impl Fn(&mut NoteFx)) {
        if self.note_mut().is_none() {
            self.status = "Coloca el cursor sobre una nota para aplicar el efecto.".into();
            return;
        }
        self.snapshot();
        if let Some(n) = self.note_mut() {
            f(&mut n.fx);
        }
    }
    fn toggle_beat_fx(&mut self, f: impl Fn(&mut Beat)) {
        if self.beat().is_none() {
            return;
        }
        self.snapshot();
        if let Some(b) = self.beat_mut() {
            f(b);
        }
    }
    fn set_kind(&mut self, k: NoteKind) {
        let prev_fret = self.prev_fret_on_string();
        if k == NoteKind::Dead && self.note_mut().is_none() {
            self.set_fret(0);
        } else if self.note_mut().is_some() {
            self.snapshot();
        } else if k == NoteKind::Tie {
            let Some(f) = prev_fret else {
                self.status = "No hay nota anterior en esta cuerda para ligar.".into();
                return;
            };
            self.snapshot();
            self.ensure_beat();
            let s = self.cur.string;
            let b = self.beat_mut().unwrap();
            let mut n = Note::new(s, f);
            n.kind = NoteKind::Tie;
            b.notes.push(n);
            b.notes.sort_by_key(|n| n.string);
            b.rest = false;
            return;
        } else {
            return;
        }
        if let Some(n) = self.note_mut() {
            n.kind = if n.kind == k { NoteKind::Normal } else { k };
            if n.kind == NoteKind::Tie {
                n.fret = prev_fret.unwrap_or(n.fret);
            }
        }
    }
    fn prev_fret_on_string(&self) -> Option<u8> {
        let c = self.cur;
        let t = &self.song.tracks[c.track];
        let mut mi = c.measure as i32;
        let mut bi = c.beat as i32 - 1;
        while mi >= 0 {
            let v = &t.measures[mi as usize].voices[c.voice];
            while bi >= 0 {
                if let Some(n) = v.get(bi as usize).and_then(|b| b.note(c.string)) {
                    return Some(n.fret);
                }
                bi -= 1;
            }
            mi -= 1;
            if mi >= 0 {
                bi = t.measures[mi as usize].voices[c.voice].len() as i32 - 1;
            }
        }
        None
    }

    fn clear_note(&mut self) {
        let s = self.cur.string;
        if self.beat().map(|b| b.note(s).is_some()).unwrap_or(false) {
            self.snapshot();
            let b = self.beat_mut().unwrap();
            b.notes.retain(|n| n.string != s);
            b.rest = b.notes.is_empty();
        }
    }
    fn delete_beat(&mut self) {
        if self.cur.beat < self.voice().len() {
            self.snapshot();
            let c = self.cur;
            self.song.tracks[c.track].measures[c.measure].voices[c.voice].remove(c.beat);
            self.clamp_cursor();
        }
    }
    fn insert_beat(&mut self) {
        self.snapshot();
        let c = self.cur;
        let v = &mut self.song.tracks[c.track].measures[c.measure].voices[c.voice];
        let at = c.beat.min(v.len());
        v.insert(at, Beat::new(self.dur));
    }
    fn toggle_rest(&mut self) {
        self.snapshot();
        self.ensure_beat();
        let b = self.beat_mut().unwrap();
        b.notes.clear();
        b.rest = true;
    }

    fn transpose(&mut self, semis: i32, all: bool) {
        if semis == 0 || self.song.headers.is_empty() {
            return;
        }
        self.snapshot();
        let ti = self.cur.track;
        let last = self.song.headers.len() - 1;
        let mut tracks_n = 0usize;
        for (k, t) in self.song.tracks.iter_mut().enumerate() {
            if (!all && k != ti) || t.percussion {
                continue;
            }
            compose::transpose_track_range(t, 0, last, semis);
            tracks_n += 1;
        }
        self.song.resolve_ties();
        self.status = format!("Transpuestas {tracks_n} pista(s) ({semis:+} semitonos).");
    }

    fn selection(&self) -> (usize, usize) {
        let last = self.song.headers.len().saturating_sub(1);
        let a = self.cur.measure.min(last);
        let b = self.sel_end.unwrap_or(a).min(last);
        (a.min(b), a.max(b))
    }
    fn copy(&mut self) {
        if self.song.headers.is_empty() || self.song.tracks.is_empty() {
            return;
        }
        let (a, b) = self.selection();
        self.clipboard = Some(self.track().measures[a..=b].to_vec());
        self.status = format!("Copiado(s) {} compás(es).", b - a + 1);
    }
    fn cut(&mut self) {
        if self.song.headers.is_empty() || self.song.tracks.is_empty() {
            return;
        }
        self.copy();
        let (a, b) = self.selection();
        self.snapshot();
        for m in &mut self.song.tracks[self.cur.track].measures[a..=b] {
            *m = Measure::default();
        }
        self.clamp_cursor();
    }
    fn paste(&mut self) {
        let Some(cb) = self.clipboard.clone() else { return };
        if self.song.tracks.is_empty() {
            return;
        }
        self.snapshot();
        let start = self.cur.measure;
        while self.song.headers.len() < start + cb.len() {
            let n = self.song.headers.len();
            self.song.add_measure(n);
        }
        let ti = self.cur.track;
        let ns = self.song.tracks[ti].strings.len() as u8;
        for (k, m) in cb.into_iter().enumerate() {
            let mut m = m;
            for v in &mut m.voices {
                for b in v.iter_mut() {
                    b.notes.retain(|n| n.string <= ns);
                    b.rest = b.notes.is_empty();
                }
            }
            self.song.tracks[ti].measures[start + k] = m;
        }
        self.song.resolve_ties();
        self.clamp_cursor();
    }

    // ---------------------------------------------------------------- files
    fn record_recent(&mut self, p: &std::path::Path) {
        if self.shot.is_some() {
            return;
        }
        let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        self.recent_files.retain(|x| x != &p);
        self.recent_files.insert(0, p);
        self.recent_files.truncate(10);
        theme::save_recent_files(&self.recent_files);
    }
    fn request_action(&mut self, action: PendingAction, ctx: Option<&egui::Context>) {
        if self.dirty {
            self.pending_action = Some(action);
            self.dialog = Dialog::ConfirmUnsaved;
        } else {
            self.execute_pending_action(action, ctx);
        }
    }
    fn execute_pending_action(&mut self, action: PendingAction, ctx: Option<&egui::Context>) {
        match action {
            PendingAction::OpenDialog => self.pick_and_open_file(),
            PendingAction::OpenPath(p) => self.open_path(p),
            PendingAction::NewSong => {
                self.stop();
                self.song = Song::new_blank();
                self.path = None;
                self.cur = Cursor { string: 1, ..Default::default() };
                self.sel_end = None;
                self.undo.clear();
                self.redo.clear();
                self.dirty = false;
                self.dur = Dur::default();
                self.dialog = Dialog::None;
                self.scroll_to_cursor = true;
            }
            PendingAction::Quit => {
                self.confirm_quit = true;
                if let Some(c) = ctx {
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }
    fn open_dialog(&mut self) {
        self.request_action(PendingAction::OpenDialog, None);
    }
    fn pick_and_open_file(&mut self) {
        let dir = dirs_hint();
        let mut d = rfd::FileDialog::new().add_filter("Tablaturas", &["gp3", "gp4", "gp5", "gpx", "gp"]).add_filter("Todos", &["*"]);
        if let Some(dir) = dir {
            d = d.set_directory(dir);
        }
        if let Some(p) = d.pick_file() {
            self.open_path(p);
        }
    }
    fn open_path(&mut self, p: PathBuf) {
        match load_file(&p) {
            Ok(s) => {
                self.stop();
                self.song = s;
                self.cur = Cursor { string: 1, ..Default::default() };
                self.sel_end = None;
                self.undo.clear();
                self.redo.clear();
                self.dirty = false;
                self.dialog = Dialog::None;
                self.clamp_cursor();
                if let Some(b) = self.beat() {
                    self.dur = b.dur;
                }
                self.scroll_to_cursor = true;
                self.status = format!("Abierto: {}", p.display());
                self.record_recent(&p);
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                self.path = if ext == "gp5" { Some(p) } else { None };
                if self.path.is_none() {
                    self.status.push_str("  (se guardará como .gp5)");
                }
            }
            Err(e) => {
                if !p.exists() {
                    self.recent_files.retain(|x| x != &p);
                    theme::save_recent_files(&self.recent_files);
                }
                self.error = Some(format!("No se pudo abrir el archivo:\n{}\n\n{}", p.display(), e));
            }
        }
    }
    fn save(&mut self, as_new: bool) {
        let path = if as_new || self.path.is_none() {
            let name = if self.song.title.is_empty() { "sin_titulo".to_string() } else { self.song.title.clone() };
            rfd::FileDialog::new().add_filter("Tablatura 5", &["gp5"]).set_file_name(format!("{name}.gp5")).save_file()
        } else {
            self.path.clone()
        };
        if let Some(mut p) = path {
            if p.extension().is_none() {
                p.set_extension("gp5");
            }
            match std::fs::write(&p, gp::write_gp5(&self.song)) {
                Ok(_) => {
                    self.status = format!("Guardado: {}", p.display());
                    self.record_recent(&p);
                    self.path = Some(p);
                    self.dirty = false;
                }
                Err(e) => self.error = Some(format!("No se pudo guardar: {e}")),
            }
        }
    }
    /// Periodic recovery snapshot: writes an automatic backup copy to
    /// ~/Library/Application Support/Cuerdas/respaldo.gp5 without modifying the open file.
    fn auto_backup(&mut self) {
        if !defaults::AUTO_BACKUP || !self.dirty || self.shot.is_some() {
            return;
        }
        if self.last_backup.elapsed().as_secs() < defaults::AUTO_BACKUP_EVERY_MIN * 60 {
            return;
        }
        self.last_backup = Instant::now();
        if let Some(dir) = cuerdas::data_dir() {
            if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(dir.join("respaldo.gp5"), gp::write_gp5(&self.song)).is_ok() {
                self.status = "Copia de seguridad guardada.".into();
            }
        }
    }
    fn export_midi(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("MIDI", &["mid"]).set_file_name("cancion.mid").save_file() {
            match std::fs::write(&p, player::to_midi(&self.song)) {
                Ok(_) => self.status = format!("Exportado MIDI: {}", p.display()),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }
    fn export_ascii(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Texto", &["txt"]).set_file_name("tab.txt").save_file() {
            let txt = ascii_tab(&self.song, self.cur.track);
            match std::fs::write(&p, txt) {
                Ok(_) => self.status = format!("Exportado: {}", p.display()),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }

    // ---------------------------------------------------------------- sound
    fn sync_live_mute(&self) {
        self.audio.set_track_mute(player::track_mute_state(&self.song));
    }
    fn switch_soundbank(&mut self, bank: Option<PathBuf>) {
        self.stop();
        match self.audio.load_bank(bank.clone()) {
            Ok(()) => {
                audio::save_soundbank_pref(bank.as_deref());
                self.status = format!("Banco de sonido: {}", self.audio.bank_display_name());
            }
            Err(e) => {
                self.error = Some(format!("No se pudo cargar el banco de sonido:\n{e}"));
            }
        }
    }
    fn pick_soundbank(&mut self) {
        let mut d = rfd::FileDialog::new().add_filter("SoundFont / DLS", &["sf2", "SF2", "dls", "DLS"]);
        if let Some(dir) = audio::user_soundfonts_dir() {
            if dir.exists() {
                d = d.set_directory(dir);
            }
        }
        if let Some(p) = d.pick_file() {
            self.switch_soundbank(Some(p));
            self.soundfonts = audio::discover_soundfonts();
        }
    }
    fn open_soundfonts_folder(&mut self) {
        if let Some(dir) = audio::user_soundfonts_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("open").arg(&dir).spawn();
            self.status = format!("Carpeta de SoundFonts: {}", dir.display());
        }
    }
    fn play(&mut self, from: usize, end: Option<usize>) {
        self.play_inner(from, end, false);
    }
    fn play_inner(&mut self, from: usize, end: Option<usize>, is_loop_restart: bool) {
        if self.song.headers.is_empty() || from >= self.song.headers.len() {
            return;
        }
        let end = end.map(|e| e.min(self.song.headers.len() - 1).max(from));
        self.sync_live_mute();
        let use_count_in = self.count_in && !is_loop_restart;
        let tl = player::build(&self.song, from, end, self.metronome, use_count_in, self.cur.track, self.speed);
        if tl.playhead.is_empty() {
            return;
        }
        self.play_range = end.map(|e| (from, e));
        self.playhead_times = tl.playhead;
        self.play_total = tl.total;
        self.audio.play(tl.events);
        self.playing = true;
        self.play_start = Instant::now();
        self.play_pos = Some((from, 0));
        self.scroll_to_cursor = true;
        if !is_loop_restart {
            if let Some(e) = end {
                self.status = format!(
                    "{} compases {}–{}",
                    if self.looped { "Bucle:" } else { "Reproduciendo" },
                    from + 1,
                    e + 1
                );
            }
        }
    }
    fn stop(&mut self) {
        if self.playing {
            self.audio.stop();
        }
        self.playing = false;
        self.play_pos = None;
        self.play_range = None;
    }
    fn toggle_play(&mut self, from_cursor: bool) {
        if self.playing {
            self.stop();
        } else if from_cursor && self.sel_end.is_some() {
            let (a, b) = self.selection();
            self.play(a, Some(b));
        } else {
            self.play(if from_cursor { self.cur.measure } else { 0 }, None);
        }
    }
    fn tick_playback(&mut self) {
        if !self.playing {
            return;
        }
        let t = if self.audio.ok {
            let Some(el) = self.audio.play_elapsed() else {
                // Waiting for AUMIDISynth preload to finish; hold playhead at start.
                return;
            };
            el
        } else {
            self.play_start.elapsed().as_secs_f64()
        };
        if self.looped && t >= self.play_total {
            let (from, end) = match self.play_range {
                Some((a, b)) => (a, Some(b)),
                None => (self.playhead_times.first().map(|c| c.1).unwrap_or(0), None),
            };
            if self.loop_trainer {
                let cur_pct = (self.speed * 100.0).round() as u32;
                if cur_pct < defaults::LOOP_TEMPO_TO {
                    let next = (cur_pct + defaults::LOOP_TEMPO_INC).min(defaults::LOOP_TEMPO_TO);
                    self.speed = next as f32 / 100.0;
                    self.status = format!("Velocidad: {}%", next);
                }
            }
            self.play_inner(from, end, true);
            return;
        }
        if !self.looped && t > self.play_total + 0.3 {
            self.stop();
            return;
        }
        let prev_measure = self.play_pos.map(|x| x.0);
        let p = player::playhead_at(&self.playhead_times, t)
            .or_else(|| self.playhead_times.first().map(|c| (c.1, 0)));
        if p != self.play_pos {
            self.play_pos = p;
            if p.map(|x| x.0) != prev_measure {
                self.scroll_to_cursor = true;
            }
        }
    }

    fn poll_ipc(&mut self) {
        let mut pending = vec![];
        if let Some(srv) = &self.ipc {
            while let Ok(item) = srv.rx.try_recv() {
                pending.push(item);
            }
        }
        for item in pending {
            let resp = ipc::dispatch_pending(self, item.payload);
            let _ = item.reply.send(resp);
        }
    }

    fn poll_transcribe(&mut self) {
        let mut msgs = vec![];
        let mut disconnected = false;
        if let Some(rx) = &self.audio_import.rx {
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for msg in msgs {
            match msg {
                transcribe::TranscribeMsg::Progress(p, text) => {
                    self.audio_import.progress = p;
                    self.audio_import.progress_msg = text.clone();
                    self.status = text;
                }
                transcribe::TranscribeMsg::Done(res) => {
                    let bpm = res.bpm;
                    let total_notes = res.total_notes;
                    let n_tracks = res.tracks.len();
                    let replace = self.audio_import.replace_song;
                    <Self as ipc::ActionHost>::apply_transcription(self, res, replace);
                    self.audio_import.busy = false;
                    self.audio_import.rx = None;
                    self.audio_import.cancel = None;
                    self.audio_import.progress = 1.0;
                    self.audio_import.progress_msg = format!("Listo: {n_tracks} pista(s), {total_notes} notas a {bpm} BPM.");
                    self.status = format!("Audio importado: {n_tracks} pista(s), {total_notes} notas ({bpm} BPM).");
                    if self.dialog == Dialog::AudioImport {
                        self.dialog = Dialog::None;
                    }
                }
                transcribe::TranscribeMsg::Error(e) => {
                    self.audio_import.busy = false;
                    self.audio_import.rx = None;
                    self.audio_import.cancel = None;
                    self.audio_import.progress = 0.0;
                    self.audio_import.progress_msg.clear();
                    self.error = Some(format!("Error al transcribir audio:\n{e}"));
                    self.status = "Error en transcripción de audio.".into();
                }
            }
        }
        if disconnected && self.audio_import.busy {
            self.audio_import.busy = false;
            self.audio_import.rx = None;
            self.audio_import.cancel = None;
            self.audio_import.progress = 0.0;
            self.audio_import.progress_msg.clear();
            self.error = Some("El proceso de transcripción terminó inesperadamente.".into());
            self.status = "Transcripción interrumpida.".into();
        }
    }
}

impl ipc::ActionHost for App {
    fn is_dirty(&self) -> bool { self.dirty }
    fn song(&self) -> &Song { &self.song }
    fn song_mut(&mut self) -> &mut Song { &mut self.song }
    fn cursor(&self) -> Cursor { self.cur }
    fn set_cursor(&mut self, cur: Cursor) {
        self.cur = cur;
        self.clamp_cursor();
        self.scroll_to_cursor = true;
    }
    fn snapshot(&mut self) { App::snapshot(self); }
    fn undo(&mut self) -> bool {
        if self.undo.is_empty() { return false; }
        self.do_undo();
        true
    }
    fn redo(&mut self) -> bool {
        if self.redo.is_empty() { return false; }
        self.do_redo();
        true
    }
    fn open_file(&mut self, path: PathBuf) -> Result<(), String> {
        let s = load_file(&path)?;
        self.stop();
        self.song = s;
        self.cur = Cursor { string: 1, ..Default::default() };
        self.sel_end = None;
        self.undo.clear();
        self.redo.clear();
        self.dirty = false;
        self.dialog = Dialog::None;
        self.clamp_cursor();
        if let Some(b) = self.beat() {
            self.dur = b.dur;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        self.record_recent(&path);
        self.path = if ext == "gp5" { Some(path.clone()) } else { None };
        self.status = format!("Abierto desde MCP: {}", path.display());
        self.scroll_to_cursor = true;
        Ok(())
    }
    fn save_file(&mut self, path: Option<PathBuf>, format: &str, overwrite: bool) -> Result<PathBuf, String> {
        let format = format.to_ascii_lowercase();
        let (p, overwriting_other) = ipc::save_destination(path, self.path.as_ref(), &format, overwrite)?;
        if overwriting_other {
            let confirmed = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title("Confirmar sobrescritura (MCP)")
                .set_description(&format!(
                    "Un agente MCP solicitó sobrescribir el archivo existente:\n{}\n\n¿Deseas reemplazarlo?",
                    p.display()
                ))
                .set_buttons(rfd::MessageButtons::YesNo)
                .show();
            if confirmed != rfd::MessageDialogResult::Yes {
                return Err("Sobrescritura cancelada por el usuario.".into());
            }
        }
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        match format.as_str() {
            "mid" | "midi" => {
                std::fs::write(&p, player::to_midi(&self.song)).map_err(|e| e.to_string())?;
            }
            "txt" | "ascii" => {
                std::fs::write(&p, ascii_tab(&self.song, self.cur.track)).map_err(|e| e.to_string())?;
            }
            "gp5" | "" => {
                std::fs::write(&p, gp::write_gp5(&self.song)).map_err(|e| e.to_string())?;
                self.record_recent(&p);
                self.path = Some(p.clone());
                self.dirty = false;
            }
            other => {
                return Err(format!("Formato no soportado: '{other}'. Usa 'gp5', 'midi' o 'ascii'."));
            }
        }
        self.status = format!("Guardado desde MCP: {}", p.display());
        Ok(p)
    }
    fn play(&mut self, from: usize, end: Option<usize>, looped: Option<bool>, speed: Option<f32>, metronome: Option<bool>) -> Result<String, String> {
        if self.song.headers.is_empty() {
            return Err("La canción no tiene compases.".into());
        }
        if from >= self.song.headers.len() {
            return Err(format!(
                "from_measure {} fuera de rango (1..={})",
                from + 1,
                self.song.headers.len()
            ));
        }
        let end = end.map(|e| e.min(self.song.headers.len() - 1).max(from));
        if let Some(l) = looped { self.looped = l; }
        if let Some(sp) = speed { self.speed = sp; }
        if let Some(m) = metronome { self.metronome = m; }
        self.stop();
        App::play(self, from, end);
        Ok(match end {
            Some(e) => format!("Reproduciendo compases {}–{} (bucle: {})", from + 1, e + 1, self.looped),
            None => format!("Reproduciendo desde compás {} (bucle: {})", from + 1, self.looped),
        })
    }
    fn stop(&mut self) { App::stop(self); }
    fn status_json(&self) -> serde_json::Value {
        serde_json::json!({
            "mode": "live_gui",
            "live_gui": true,
            "socket": self.ipc.as_ref().map(|s| s.path().display().to_string()),
            "soundbank": self.audio.bank_display_name(),
            "audio_ok": self.audio.ok,
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "dirty": self.dirty,
            "playing": self.playing,
            "looped": self.looped,
            "speed_percent": (self.speed * 100.0).round(),
            "metronome": self.metronome,
            "cursor": {
                "track": self.cur.track + 1,
                "measure": self.cur.measure + 1,
                "voice": self.cur.voice + 1,
                "beat": self.cur.beat + 1,
                "string": self.cur.string,
            },
            "status": self.status,
        })
    }
    fn set_status(&mut self, msg: String) { self.status = msg; }
    fn sync_track_audio(&mut self, track_idx: usize) {
        self.sync_live_mute();
        if let Some(tr) = self.song.tracks.get(track_idx) {
            let ch = player::track_channel(&self.song, track_idx);
            if !tr.percussion {
                self.audio.raw([0xC0 | ch, tr.program, 0]);
            }
            self.audio.raw([0xB0 | ch, 7, tr.volume]);
            self.audio.raw([0xB0 | ch, 10, tr.pan]);
            self.audio.raw([0xB0 | ch, 93, tr.chorus]);
            self.audio.raw([0xB0 | ch, 91, tr.reverb]);
        }
    }
    fn reset_new_song(&mut self, song: Song) {
        self.stop();
        self.snapshot();
        self.song = song;
        self.path = None;
        self.cur = Cursor { string: 1, ..Default::default() };
        self.sel_end = None;
        self.dialog = Dialog::None;
        self.clamp_cursor();
        self.scroll_to_cursor = true;
    }
    fn apply_transcription(&mut self, res: transcribe::TranscribeResult, replace_song: bool) -> usize {
        let has_piano = res.tracks.iter().any(|t| t.program <= 7);
        let n_tracks = res.tracks.len();
        self.stop();
        self.snapshot();
        let first_t = transcribe::apply_result_to_song(&mut self.song, res, replace_song);
        if replace_song {
            self.path = None;
            if has_piano && n_tracks >= 2 {
                self.multitrack = true;
            }
        }
        if has_piano {
            self.show_piano = true;
        }
        self.cur = Cursor { track: first_t, measure: 0, voice: 0, beat: 0, string: 1 };
        self.sel_end = None;
        self.clamp_cursor();
        if let Some(b) = self.beat() {
            self.dur = b.dur;
        }
        self.sync_live_mute();
        self.scroll_to_cursor = true;
        first_t
    }
}

fn dirs_hint() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let p = PathBuf::from(home).join("Documents");
    p.exists().then_some(p)
}

fn setup_fonts(ctx: &egui::Context) -> bool {
    let mut fonts = FontDefinitions::default();
    let mut ok = false;
    for path in ["/System/Library/Fonts/Apple Symbols.ttf", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf"] {
        if let Ok(b) = std::fs::read(path) {
            fonts.font_data.insert("music".into(), FontData::from_owned(b));
            fonts.families.insert(FontFamily::Name("music".into()), vec!["music".into()]);
            fonts.families.get_mut(&FontFamily::Proportional).unwrap().push("music".into());
            ok = true;
            break;
        }
    }
    if !ok {
        fonts.families.insert(FontFamily::Name("music".into()), fonts.families[&FontFamily::Proportional].clone());
    }
    ctx.set_fonts(fonts);
    ok
}

// ------------------------------------------------------------------ UI

fn icon_tool(ui: &mut egui::Ui, kind: &str, tip: &str, on: bool) -> bool {
    let mut btn = egui::Button::new("").min_size(vec2(26.0, 24.0));
    if on {
        btn = btn.fill(theme::CRIMSON_DIM).stroke(egui::Stroke::new(1.2_f32, theme::CRIMSON_GLOW));
    }
    let resp = ui.add(btn).on_hover_text(tip);
    let col = if on { Color32::WHITE } else { theme::TEXT_PRIMARY };
    view::paint_icon(ui.painter(), resp.rect.shrink(3.5), kind, col);
    resp.clicked()
}

fn tool(ui: &mut egui::Ui, label: &str, tip: &str, on: bool) -> bool {
    let txt_col = if on { Color32::WHITE } else { theme::TEXT_PRIMARY };
    let mut b = egui::Button::new(RichText::new(label).size(13.0).color(txt_col)).min_size(vec2(26.0, 24.0));
    if on {
        b = b.fill(theme::CRIMSON_DIM).stroke(egui::Stroke::new(1.2_f32, theme::CRIMSON_GLOW));
    }
    ui.add(b).on_hover_text(tip).clicked()
}

const CHORD_QUALITIES: &[(&str, &str, &[i32])] = &[
    ("", "Mayor", &[0, 4, 7]),
    ("m", "Menor", &[0, 3, 7]),
    ("5", "Power Chord (5)", &[0, 7, 12]),
    ("7", "Séptima (7)", &[0, 4, 7, 10]),
    ("maj7", "Mayor 7 (maj7)", &[0, 4, 7, 11]),
    ("m7", "Menor 7 (m7)", &[0, 3, 7, 10]),
    ("dim", "Disminuido (dim)", &[0, 3, 6]),
    ("sus2", "Sus2", &[0, 2, 7]),
    ("sus4", "Sus4", &[0, 5, 7]),
    ("add9", "Add9", &[0, 4, 7, 14]),
];

fn scale_label_es(mode: &str) -> &'static str {
    match mode {
        "major" => "Mayor",
        "minor" => "Menor natural",
        "harmonic_minor" => "Menor armónica",
        "phrygian" => "Frigia",
        "phrygian_dominant" => "Frigia dominante",
        "dorian" => "Dórica",
        "mixolydian" => "Mixolidia",
        "lydian" => "Lidia",
        "pentatonic_minor" => "Pentatónica menor",
        "pentatonic_major" => "Pentatónica mayor",
        "blues" => "Blues",
        _ => "Escala",
    }
}

impl App {
    fn open_new_track_dialog(&mut self) {
        let mut t = Track::guitar(&format!("Pista {}", self.song.tracks.len() + 1), self.song.headers.len());
        let palette = [[255, 0, 0], [0, 128, 255], [0, 170, 0], [200, 120, 0], [150, 0, 200], [0, 160, 160]];
        t.color = palette[self.song.tracks.len() % palette.len()];
        self.dlg_track = Some(t);
        self.dlg_flag = true; // new
        self.dialog = Dialog::Track;
    }

    fn menus(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::menu::bar(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.spacing_mut().button_padding = vec2(8.0, 3.0);
            // Brand emblem + CUERDAS wordmark
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (erect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                theme::paint_emblem(ui.painter(), erect);
                ui.label(RichText::new("CUERDAS").strong().size(13.5).color(theme::CRIMSON_GLOW));
            });
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            ui.menu_button("Archivo", |ui| {
                if ui.button("Nuevo          ⌘N").clicked() {
                    ui.close_menu();
                    self.request_action(PendingAction::NewSong, None);
                }
                if ui.button("Abrir…          ⌘O").clicked() {
                    ui.close_menu();
                    self.open_dialog();
                }
                ui.menu_button("Abrir recientes", |ui| {
                    if self.recent_files.is_empty() {
                        ui.add_enabled(false, egui::Button::new("(Sin archivos recientes)"));
                    } else {
                        let list = self.recent_files.clone();
                        for p in list {
                            let label = p
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| p.display().to_string());
                            if ui.button(label).on_hover_text(p.display().to_string()).clicked() {
                                ui.close_menu();
                                self.request_action(PendingAction::OpenPath(p), None);
                            }
                        }
                        ui.separator();
                        if ui.button("Limpiar recientes").clicked() {
                            self.recent_files.clear();
                            theme::save_recent_files(&self.recent_files);
                            ui.close_menu();
                        }
                    }
                });
                if ui.button("Guardar         ⌘S").clicked() {
                    ui.close_menu();
                    self.save(false);
                }
                if ui.button("Guardar como…  ⇧⌘S").clicked() {
                    ui.close_menu();
                    self.save(true);
                }
                ui.separator();
                if ui.button("Información partitura…").clicked() {
                    let s = &self.song;
                    self.dlg_info = Some([
                        s.title.clone(),
                        s.subtitle.clone(),
                        s.artist.clone(),
                        s.album.clone(),
                        s.words.clone(),
                        s.music.clone(),
                        s.copyright.clone(),
                        s.tab.clone(),
                        s.instructions.clone(),
                    ]);
                    self.dialog = Dialog::Info;
                    ui.close_menu();
                }
                if ui.button("Importar desde audio (IA local)…").clicked() {
                    self.dialog = Dialog::AudioImport;
                    ui.close_menu();
                }
                ui.menu_button("Exportar", |ui| {
                    if ui.button("MIDI…").clicked() {
                        ui.close_menu();
                        self.export_midi();
                    }
                    if ui.button("Tab en ASCII…").clicked() {
                        ui.close_menu();
                        self.export_ascii();
                    }
                });
                ui.separator();
                if ui.button("Salir            ⌘Q").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Editar", |ui| {
                if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Deshacer       ⌘Z")).clicked() {
                    self.do_undo();
                    ui.close_menu();
                }
                if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Rehacer       ⇧⌘Z")).clicked() {
                    self.do_redo();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Cortar compás(es)   ⌘X").clicked() {
                    self.cut();
                    ui.close_menu();
                }
                if ui.button("Copiar compás(es)   ⌘C").clicked() {
                    self.copy();
                    ui.close_menu();
                }
                if ui.add_enabled(self.clipboard.is_some(), egui::Button::new("Pegar   ⌘V")).clicked() {
                    self.paste();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Seleccionar todo   ⌘A").clicked() {
                    self.cur.measure = 0;
                    self.sel_end = Some(self.song.headers.len().saturating_sub(1));
                    ui.close_menu();
                }
                ui.separator();
                ui.label("Voces");
                if ui.radio(self.cur.voice == 0, "Editar Voz 1 [Melodía]").clicked() {
                    self.cur.voice = 0;
                    self.clamp_cursor();
                }
                if ui.radio(self.cur.voice == 1, "Editar Voz 2 [Bajo]").clicked() {
                    self.cur.voice = 1;
                    self.clamp_cursor();
                }
            });
            ui.menu_button("Pista", |ui| {
                if ui.button("Añadir pista…").clicked() {
                    self.open_new_track_dialog();
                    ui.close_menu();
                }
                if ui.button("Propiedades de la pista…").clicked() {
                    self.dlg_target = self.cur;
                    self.dlg_track = Some(self.track().clone());
                    self.dlg_flag = false;
                    self.dialog = Dialog::Track;
                    ui.close_menu();
                }
                if ui.add_enabled(self.song.tracks.len() > 1, egui::Button::new("Borrar pista")).clicked() {
                    ui.close_menu();
                    let name = self.track().name.clone();
                    if matches!(rfd::MessageDialog::new().set_description(format!("¿Confirmar el borrado de la pista {name}?")).set_buttons(rfd::MessageButtons::YesNo).show(), rfd::MessageDialogResult::Yes) {
                        self.snapshot();
                        self.song.tracks.remove(self.cur.track);
                        self.clamp_cursor();
                    }
                }
                ui.separator();
                if ui.add_enabled(self.cur.track > 0, egui::Button::new("Subir")).clicked() {
                    self.snapshot();
                    self.song.tracks.swap(self.cur.track, self.cur.track - 1);
                    self.cur.track -= 1;
                }
                if ui.add_enabled(self.cur.track + 1 < self.song.tracks.len(), egui::Button::new("Bajar")).clicked() {
                    self.snapshot();
                    self.song.tracks.swap(self.cur.track, self.cur.track + 1);
                    self.cur.track += 1;
                }
                ui.separator();
                if ui.button("Pista anterior   ⇞").clicked() {
                    self.cur.track = self.cur.track.saturating_sub(1);
                    self.clamp_cursor();
                }
                if ui.button("Pista siguiente  ⇟").clicked() {
                    self.cur.track = (self.cur.track + 1).min(self.song.tracks.len().saturating_sub(1));
                    self.clamp_cursor();
                }
            });
            ui.menu_button("Compás", |ui| {
                if ui.button("Insertar compás").clicked() {
                    self.snapshot();
                    self.song.add_measure(self.cur.measure);
                    ui.close_menu();
                }
                if ui.button("Añadir compás al final").clicked() {
                    self.snapshot();
                    let n = self.song.headers.len();
                    self.song.add_measure(n);
                    ui.close_menu();
                }
                if ui.add_enabled(self.song.headers.len() > 1, egui::Button::new("Borrar compás")).clicked() {
                    self.snapshot();
                    let (a, b) = self.selection();
                    for _ in a..=b {
                        self.song.remove_measure(a);
                    }
                    self.sel_end = None;
                    self.clamp_cursor();
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Primer compás        ⇱").clicked() {
                    self.move_measure(-10000);
                }
                if ui.button("Compás anterior     ⌘←").clicked() {
                    self.move_measure(-1);
                }
                if ui.button("Siguiente compás    ⌘→").clicked() {
                    self.move_measure(1);
                }
                if ui.button("Último compás        ⇲").clicked() {
                    self.move_measure(10000);
                }
                if ui.button("Ir al compás…").clicked() {
                    self.dlg_num = (self.cur.measure as i32 + 1, 0);
                    self.dialog = Dialog::GoTo;
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Ritmo del compás…").clicked() {
                    self.dlg_target = self.cur;
                    let h = &self.song.headers[self.cur.measure];
                    self.dlg_num = (h.num as i32, h.den as i32);
                    self.dlg_flag = true;
                    self.dialog = Dialog::TimeSig;
                    ui.close_menu();
                }
                if ui.button("Armadura (tonalidad)…").clicked() {
                    self.dlg_target = self.cur;
                    self.dlg_num = (self.song.headers[self.cur.measure].key as i32, 0);
                    self.dlg_flag = self.song.headers[self.cur.measure].minor;
                    self.dialog = Dialog::Key;
                    ui.close_menu();
                }
                let h = self.song.headers[self.cur.measure].clone();
                if ui.selectable_label(h.repeat_open, "Abrir repetición").clicked() {
                    self.snapshot();
                    let m = self.cur.measure;
                    self.song.headers[m].repeat_open ^= true;
                }
                if ui.selectable_label(h.repeat_close > 0, "Cerrar repetición…").clicked() {
                    self.dlg_target = self.cur;
                    self.dlg_num = (h.repeat_close.max(1) as i32, 0);
                    self.dialog = Dialog::Repeat;
                    ui.close_menu();
                }
                ui.menu_button("Alternar finales", |ui| {
                    for k in 0..8u8 {
                        let on = h.alt & (1 << k) != 0;
                        if ui.selectable_label(on, format!("{}.", k + 1)).clicked() {
                            self.snapshot();
                            let m = self.cur.measure;
                            self.song.headers[m].alt ^= 1 << k;
                        }
                    }
                });
                if ui.selectable_label(h.double_bar, "Doble barra").clicked() {
                    self.snapshot();
                    let m = self.cur.measure;
                    self.song.headers[m].double_bar ^= true;
                }
                ui.separator();
                if ui.button("Insertar marca…").clicked() {
                    self.dlg_target = self.cur;
                    self.dlg_text = h.marker.as_ref().map(|m| m.title.clone()).unwrap_or_else(|| "Sección".into());
                    self.dialog = Dialog::Marker;
                    ui.close_menu();
                }
            });
            ui.menu_button("Nota", |ui| {
                ui.label("Duración");
                for (v, name) in [(1, "Redonda"), (2, "Blanca"), (4, "Negra"), (8, "Corchea"), (16, "Semicorchea"), (32, "Fusa"), (64, "Semifusa")] {
                    if ui.radio(self.dur.value == v, name).clicked() {
                        self.set_duration(v);
                    }
                }
                ui.separator();
                if ui.checkbox(&mut self.dur.dotted.clone(), "Puntillo              .").clicked() {
                    self.change_dur(|d| d.dotted = !d.dotted);
                }
                ui.menu_button("n-tupleto", |ui| {
                    for (n, d) in [(1u8, 1u8), (3, 2), (5, 4), (6, 4), (7, 4), (9, 8), (10, 8), (11, 8), (12, 8), (13, 8)] {
                        let lab = if n == 1 { "-ninguno-".to_string() } else { format!("{n}") };
                        if ui.radio(self.dur.tuplet == (n, d), lab).clicked() {
                            self.change_dur(|x| x.tuplet = (n, d));
                        }
                    }
                });
                ui.separator();
                if ui.button("Silencio                  R").clicked() {
                    self.toggle_rest();
                }
                if ui.button("Ligar nota               L").clicked() {
                    self.set_kind(NoteKind::Tie);
                }
                if ui.button("Nota muerta              X").clicked() {
                    self.set_kind(NoteKind::Dead);
                }
                ui.separator();
                if ui.button("Insertar un tiempo   Ins").clicked() {
                    self.insert_beat();
                }
                if ui.button("Borrar un tiempo   ⇧⌫").clicked() {
                    self.delete_beat();
                }
                if ui.button("Subir nota (cuerda)   ⌥↑").clicked() {
                    self.shift_string(-1);
                }
                if ui.button("Bajar nota (cuerda)   ⌥↓").clicked() {
                    self.shift_string(1);
                }
                ui.separator();
                if ui.button("Texto…").clicked() {
                    self.dlg_target = self.cur;
                    self.dlg_text = self.beat().and_then(|b| b.text.clone()).unwrap_or_default();
                    self.dialog = Dialog::Text;
                    ui.close_menu();
                }
                if ui.button("Acorde…").clicked() {
                    self.dlg_target = self.cur;
                    self.dlg_text = self.beat().and_then(|b| b.chord.clone()).unwrap_or_default();
                    self.dialog = Dialog::Chord;
                    ui.close_menu();
                }
                if ui.button("Cambio de tempo…").clicked() {
                    self.dlg_target = self.cur;
                    let v0_tempo = self.song.tracks.get(self.cur.track)
                        .and_then(|t| t.measures.get(self.cur.measure))
                        .and_then(|m| m.voices[0].get(self.cur.beat))
                        .and_then(|b| b.tempo);
                    self.dlg_num = (v0_tempo.unwrap_or(self.song.tempo) as i32, 0);
                    self.dialog = Dialog::Tempo;
                    ui.close_menu();
                }
                ui.separator();
                ui.menu_button("Dinámica", |ui| {
                    for (i, n) in DYN_NAMES.iter().enumerate() {
                        if ui.button(*n).clicked() {
                            self.set_dynamic(i as i32 + 1);
                            ui.close_menu();
                        }
                    }
                });
            });
            ui.menu_button("Efectos", |ui| self.effects_menu(ui));
            ui.menu_button("Asistente", |ui| {
                if ui.button("Herramientas de audio opcionales…").clicked() {
                    self.dialog = Dialog::AudioTools;
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Transponer…").clicked() {
                    self.dlg_num = (0, 0);
                    self.dlg_flag = false;
                    self.dialog = Dialog::Transpose;
                    ui.close_menu();
                }
                if ui.button("Completar/Reducir compases con silencios").clicked() {
                    self.fix_bars();
                    ui.close_menu();
                }
                if ui.button("Comprobar duración del compás").clicked() {
                    self.check_bars();
                    ui.close_menu();
                }
            });
            ui.menu_button("Sonido", |ui| {
                if ui.button("Interpretar desde el principio").clicked() {
                    self.stop();
                    self.play(0, None);
                    ui.close_menu();
                }
                if ui.button("Interpretar desde compás actual (espacio)").clicked() {
                    self.stop();
                    if self.sel_end.is_some() {
                        let (a, b) = self.selection();
                        self.play(a, Some(b));
                    } else {
                        self.play(self.cur.measure, None);
                    }
                    ui.close_menu();
                }
                if ui.button("Parar").clicked() {
                    self.stop();
                    ui.close_menu();
                }
                ui.separator();
                ui.checkbox(&mut self.looped, "Interpretar en bucle (selección o canción)");
                if ui
                    .checkbox(&mut self.loop_trainer, format!("Bucle progresivo ({}% → {}%, +{}% por vuelta)", defaults::LOOP_TEMPO_FROM, defaults::LOOP_TEMPO_TO, defaults::LOOP_TEMPO_INC))
                    .changed()
                    && self.loop_trainer
                {
                    self.looped = true;
                    self.speed = defaults::LOOP_TEMPO_FROM as f32 / 100.0;
                }
                ui.checkbox(&mut self.metronome, "Metrónomo");
                ui.checkbox(&mut self.count_in, "Cuenta atrás");
                ui.checkbox(&mut self.play_while_edit, "Tocar durante la entrada");
                ui.separator();
                ui.menu_button(format!("Banco de sonido: {}", self.audio.bank_display_name()), |ui| {
                    if ui.radio(self.audio.soundbank.is_none(), "Apple General MIDI (por defecto)").clicked() {
                        self.switch_soundbank(None);
                        ui.close_menu();
                    }
                    let banks = self.soundfonts.clone();
                    if !banks.is_empty() {
                        ui.separator();
                        for p in banks {
                            let label = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string());
                            let active = self.audio.soundbank.as_deref() == Some(p.as_path());
                            if ui.radio(active, label).clicked() {
                                self.switch_soundbank(Some(p));
                                ui.close_menu();
                            }
                        }
                    }
                    ui.separator();
                    if ui.button("Cargar SoundFont (.sf2 / .dls)…").clicked() {
                        ui.close_menu();
                        self.pick_soundbank();
                    }
                    if ui.button("Abrir carpeta de SoundFonts").clicked() {
                        ui.close_menu();
                        self.open_soundfonts_folder();
                    }
                    if ui.button("Actualizar lista").clicked() {
                        self.soundfonts = audio::discover_soundfonts();
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Entrenador de velocidad:");
                    ui.add(egui::Slider::new(&mut self.speed, 0.25..=1.5).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
                });
            });
            ui.menu_button("Pantalla", |ui| {
                ui.checkbox(&mut self.multitrack, "Modo multipista");
                ui.checkbox(&mut self.notation, "Notación clásica");
                ui.checkbox(&mut self.tab, "Tablatura");
                ui.separator();
                ui.checkbox(&mut self.show_fretboard, "Diapasón");
                ui.checkbox(&mut self.show_piano, "Teclado (Piano)");
                ui.checkbox(&mut self.scale_on, "Escala en diapasón / piano");
                if ui.checkbox(&mut self.dark_paper, "Hoja oscura (Midnight Shred)").changed() {
                    theme::save_dark_paper_pref(self.dark_paper);
                }
                if !self.notation && !self.tab {
                    self.tab = true;
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Zoom");
                    ui.add(egui::Slider::new(&mut self.zoom, 0.6..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
                });
            });
            ui.menu_button("Ayuda", |ui| {
                if ui.button("Conectar mi agente (MCP)…").clicked() {
                    self.dialog = Dialog::Mcp;
                    ui.close_menu();
                }
                if ui.button("Atajos de teclado").clicked() {
                    self.dialog = Dialog::Help;
                    ui.close_menu();
                }
                if ui.button("Acerca de").clicked() {
                    self.dialog = Dialog::About;
                    ui.close_menu();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let sheet_lbl = if self.dark_paper { "☀ Hoja Clara" } else { "🌙 Hoja Oscura" };
                let btn = egui::Button::new(RichText::new(sheet_lbl).size(11.0).color(theme::TEXT_SECONDARY))
                    .fill(theme::BG_CONTROL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_STEEL));
                if ui.add(btn).on_hover_text("Alternar partitura oscura Midnight Shred / papel claro").clicked() {
                    self.dark_paper = !self.dark_paper;
                    theme::save_dark_paper_pref(self.dark_paper);
                }
            });
        });
    }

    fn effects_menu(&mut self, ui: &mut egui::Ui) {
        let fx = self.beat().and_then(|b| b.note(self.cur.string)).map(|n| n.fx.clone()).unwrap_or_default();
        let bfx = self.beat().map(|b| b.fx.clone()).unwrap_or_default();
        macro_rules! nfx {
            ($label:expr, $on:expr, $f:expr) => {
                if ui.selectable_label($on, $label).clicked() {
                    self.toggle_note_fx($f);
                }
            };
        }
        nfx!("Ligado (Hammer On / Pull Off)   H", fx.hammer, |f| f.hammer = !f.hammer);
        nfx!("Slide                                  S", fx.slide & 1 != 0, |f| f.slide = if f.slide & 1 != 0 { 0 } else { 1 });
        nfx!("Slide ligado", fx.slide & 2 != 0, |f| f.slide = if f.slide & 2 != 0 { 0 } else { 2 });
        nfx!("Slide hacia abajo (salida)", fx.slide & 4 != 0, |f| f.slide ^= 4);
        nfx!("Slide hacia arriba (salida)", fx.slide & 8 != 0, |f| f.slide ^= 8);
        nfx!("Slide desde abajo (entrada)", fx.slide & 16 != 0, |f| f.slide ^= 16);
        nfx!("Slide desde arriba (entrada)", fx.slide & 32 != 0, |f| f.slide ^= 32);
        if ui.selectable_label(fx.bend.is_some(), "Estirar (Bend)…                    B").clicked() {
            self.dlg_target = self.cur;
            self.dlg_bend = fx.bend.as_ref().map(|b| b.max_value()).unwrap_or(100);
            self.dlg_num.0 = fx.bend.as_ref().map(|b| match b.kind {
                2 => 1,
                4 => 2,
                5 => 3,
                _ => 0,
            }).unwrap_or(0);
            self.dlg_flag = false;
            self.dialog = Dialog::Bend;
            ui.close_menu();
        }
        ui.separator();
        nfx!("Dejar sonar                          I", fx.let_ring, |f| f.let_ring = !f.let_ring);
        nfx!("Palm mute                            P", fx.palm_mute, |f| f.palm_mute = !f.palm_mute);
        nfx!("Vibrato                               V", fx.vibrato, |f| f.vibrato = !f.vibrato);
        nfx!("Staccato", fx.staccato, |f| f.staccato = !f.staccato);
        nfx!("Nota fantasma                       G", fx.ghost, |f| f.ghost = !f.ghost);
        nfx!("Nota acentuada                      A", fx.accent, |f| f.accent = !f.accent);
        nfx!("Nota muy acentuada", fx.heavy_accent, |f| f.heavy_accent = !f.heavy_accent);
        if ui.selectable_label(fx.grace.is_some(), "Nota de gracia").clicked() {
            let s = self.cur.string;
            let pf = self.beat().and_then(|b| b.note(s)).map(|n| n.fret.saturating_sub(2)).unwrap_or(0);
            self.toggle_note_fx(move |f| f.grace = if f.grace.is_some() { None } else { Some(Grace { fret: pf, velocity: DEFAULT_VELOCITY, dead: false, transition: 0, dur: 1 }) });
        }
        ui.separator();
        nfx!("Armónico natural                    N", fx.harmonic == 1, |f| f.harmonic = if f.harmonic == 1 { 0 } else { 1 });
        nfx!("Armónico artificial", fx.harmonic == 2, |f| f.harmonic = if f.harmonic == 2 { 0 } else { 2 });
        nfx!("Armónico pinch", fx.harmonic == 4, |f| f.harmonic = if f.harmonic == 4 { 0 } else { 4 });
        nfx!("Trémolo picking", fx.tremolo != 0, |f| f.tremolo = if f.tremolo != 0 { 0 } else { 16 });
        if ui.selectable_label(fx.trill.is_some(), "Trino").clicked() {
            let s = self.cur.string;
            let tf = self.beat().and_then(|b| b.note(s)).map(|n| n.fret + 2).unwrap_or(2);
            self.toggle_note_fx(move |f| f.trill = if f.trill.is_some() { None } else { Some((tf, 2)) });
        }
        ui.separator();
        if ui.selectable_label(bfx.tap == 1, "Tapping                               T").clicked() {
            self.toggle_beat_fx(|b| b.fx.tap = if b.fx.tap == 1 { 0 } else { 1 });
        }
        if ui.selectable_label(bfx.tap == 2, "Slap (Bajo)").clicked() {
            self.toggle_beat_fx(|b| b.fx.tap = if b.fx.tap == 2 { 0 } else { 2 });
        }
        if ui.selectable_label(bfx.tap == 3, "Pop (Bajo)").clicked() {
            self.toggle_beat_fx(|b| b.fx.tap = if b.fx.tap == 3 { 0 } else { 3 });
        }
        if ui.selectable_label(bfx.stroke < 0, "Rasgueo hacia arriba").clicked() {
            self.toggle_beat_fx(|b| b.fx.stroke = if b.fx.stroke < 0 { 0 } else { -4 });
        }
        if ui.selectable_label(bfx.stroke > 0, "Rasgueo hacia abajo").clicked() {
            self.toggle_beat_fx(|b| b.fx.stroke = if b.fx.stroke > 0 { 0 } else { 4 });
        }
        if ui.selectable_label(bfx.fade_in, "Crescendo (fade in)").clicked() {
            self.toggle_beat_fx(|b| b.fx.fade_in = !b.fx.fade_in);
        }
        if ui.selectable_label(bfx.vibrato_wide, "Golpe de vibrato (ancho)").clicked() {
            self.toggle_beat_fx(|b| b.fx.vibrato_wide = !b.fx.vibrato_wide);
        }
        if ui.selectable_label(bfx.tremolo_bar.is_some(), "Barra de trémolo (dive)").clicked() {
            self.toggle_beat_fx(|b| {
                b.fx.tremolo_bar = if b.fx.tremolo_bar.is_some() { None } else { Some(Bend { kind: 1, value: -100, points: vec![(0, 0, false), (30, -100, false), (60, 0, false)] }) }
            });
        }
    }

    fn shift_string(&mut self, dir: i32) {
        let s = self.cur.string as i32;
        let ns = self.track().strings.len() as i32;
        let target = s + dir;
        if target < 1 || target > ns {
            return;
        }
        let Some(n) = self.beat().and_then(|b| b.note(s as u8)).cloned() else { return };
        if self.beat().unwrap().note(target as u8).is_some() {
            return;
        }
        let t = self.track();
        let pitch = t.pitch(&n) as i32;
        let open = t.strings[target as usize - 1] as i32 + t.capo as i32;
        let nf = pitch - open;
        if nf < 0 || nf > 35 {
            return;
        }
        self.snapshot();
        let b = self.beat_mut().unwrap();
        b.notes.retain(|x| x.string != s as u8);
        let mut nn = n;
        nn.string = target as u8;
        nn.fret = nf as u8;
        b.notes.push(nn);
        b.notes.sort_by_key(|x| x.string);
        self.cur.string = target as u8;
    }

    fn set_dynamic(&mut self, d: i32) {
        if self.beat().map(|b| b.notes.is_empty()).unwrap_or(true) {
            return;
        }
        self.snapshot();
        let v = velocity_from_dyn(d);
        if let Some(b) = self.beat_mut() {
            for n in &mut b.notes {
                n.velocity = v;
            }
        }
    }

    fn fix_bars(&mut self) {
        self.snapshot();
        let ti = self.cur.track;
        let headers = self.song.headers.clone();
        for (mi, m) in self.song.tracks[ti].measures.iter_mut().enumerate() {
            let len = headers[mi].length();
            for v in 0..2 {
                if v == 1 && m.voices[1].is_empty() {
                    continue;
                }
                let mut t = m.ticks(v);
                while t > len && !m.voices[v].is_empty() {
                    let last = m.voices[v].last().unwrap();
                    if last.notes.is_empty() {
                        t -= last.dur.ticks();
                        m.voices[v].pop();
                    } else {
                        break;
                    }
                }
                let mut rem = len.saturating_sub(t);
                for val in [1u8, 2, 4, 8, 16, 32, 64] {
                    let d = Dur { value: val, ..Default::default() };
                    while rem >= d.ticks() {
                        m.voices[v].push(Beat::new(d));
                        rem -= d.ticks();
                    }
                }
            }
        }
        self.clamp_cursor();
        self.status = "Compases completados con silencios.".into();
    }
    fn check_bars(&mut self) {
        let mut bad = vec![];
        for (ti, t) in self.song.tracks.iter().enumerate() {
            for (mi, m) in t.measures.iter().enumerate() {
                let len = self.song.headers[mi].length();
                for v in 0..2 {
                    if !m.voices[v].is_empty() && m.ticks(v) != len {
                        if v == 0 {
                            bad.push(format!("compás {} - pista {}", mi + 1, ti + 1));
                        } else {
                            bad.push(format!("compás {} - pista {} (voz 2)", mi + 1, ti + 1));
                        }
                    }
                }
            }
        }
        self.error = Some(if bad.is_empty() {
            "Todos los compases tienen la duración correcta.".into()
        } else {
            format!("Duración de compás incorrecta en:\n{}", bad.iter().take(30).cloned().collect::<Vec<_>>().join("\n"))
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if tool(ui, "🗋", "Nuevo", false) {
                self.request_action(PendingAction::NewSong, None);
            }
            if tool(ui, "📂", "Abrir (gp3, gp4, gp5, gpx, gp)", false) {
                self.open_dialog();
            }
            if tool(ui, "💾", "Guardar", false) {
                self.save(false);
            }
            ui.separator();
            if tool(ui, "⟲", "Deshacer", false) {
                self.do_undo();
            }
            if tool(ui, "⟳", "Rehacer", false) {
                self.do_redo();
            }
            ui.separator();
            // durations
            for (v, lab, tip) in [(1u8, "whole", "Redonda"), (2, "half", "Blanca"), (4, "quarter", "Negra"), (8, "8", "Corchea"), (16, "16", "Semicorchea"), (32, "32", "Fusa"), (64, "64", "Semifusa")] {
                let hit = if v >= 32 { tool(ui, lab, tip, self.dur.value == v) } else { icon_tool(ui, lab, tip, self.dur.value == v) };
                if hit {
                    self.set_duration(v);
                }
            }
            if tool(ui, "•", "Puntillo (.)", self.dur.dotted) {
                self.change_dur(|d| d.dotted = !d.dotted);
            }
            if tool(ui, "³", "Tresillo", self.dur.tuplet == (3, 2)) {
                self.change_dur(|d| d.tuplet = if d.tuplet == (3, 2) { (1, 1) } else { (3, 2) });
            }
            if icon_tool(ui, "rest", "Silencio (R)", self.beat().map(|b| b.notes.is_empty()).unwrap_or(false)) {
                self.toggle_rest();
            }
            if tool(ui, "⌒", "Ligar nota (L)", false) {
                self.set_kind(NoteKind::Tie);
            }
            ui.separator();
            let fx = self.beat().and_then(|b| b.note(self.cur.string)).map(|n| n.fx.clone()).unwrap_or_default();
            if tool(ui, "H", "Hammer On / Pull Off", fx.hammer) {
                self.toggle_note_fx(|f| f.hammer = !f.hammer);
            }
            if tool(ui, "/", "Slide", fx.slide != 0) {
                self.toggle_note_fx(|f| f.slide = if f.slide != 0 { 0 } else { 1 });
            }
            if tool(ui, "⤴", "Bend", fx.bend.is_some()) {
                self.toggle_note_fx(|f| f.bend = if f.bend.is_some() { None } else { Some(Bend::full()) });
            }
            if tool(ui, "∿", "Vibrato", fx.vibrato) {
                self.toggle_note_fx(|f| f.vibrato = !f.vibrato);
            }
            if tool(ui, "PM", "Palm mute", fx.palm_mute) {
                self.toggle_note_fx(|f| f.palm_mute = !f.palm_mute);
            }
            if tool(ui, "LR", "Dejar sonar", fx.let_ring) {
                self.toggle_note_fx(|f| f.let_ring = !f.let_ring);
            }
            if tool(ui, "◇", "Armónico natural", fx.harmonic == 1) {
                self.toggle_note_fx(|f| f.harmonic = if f.harmonic == 1 { 0 } else { 1 });
            }
            if icon_tool(ui, "dead", "Nota muerta (X)", self.beat().and_then(|b| b.note(self.cur.string)).map(|n| n.kind == NoteKind::Dead).unwrap_or(false)) {
                self.set_kind(NoteKind::Dead);
            }
            if tool(ui, ">", "Acento", fx.accent) {
                self.toggle_note_fx(|f| f.accent = !f.accent);
            }
            ui.separator();
            let cur_dyn = self.beat().and_then(|b| b.notes.first()).map(|n| dyn_from_velocity(n.velocity)).unwrap_or(6);
            egui::ComboBox::from_id_salt("dyn").width(52.0).selected_text(DYN_NAMES[(cur_dyn - 1) as usize]).show_ui(ui, |ui| {
                for (i, n) in DYN_NAMES.iter().enumerate() {
                    if ui.selectable_label(cur_dyn == i as i32 + 1, *n).clicked() {
                        self.set_dynamic(i as i32 + 1);
                    }
                }
            });
            ui.separator();
            if tool(ui, "Acorde", "Constructor de acordes con diagrama", self.dialog == Dialog::Chord) {
                self.dlg_target = self.cur;
                self.dlg_text = self.beat().and_then(|b| b.chord.clone()).unwrap_or_default();
                self.dialog = Dialog::Chord;
            }
            let audio_lbl = if self.audio_import.busy { "IA…" } else { "Audio→Tab" };
            if tool(ui, audio_lbl, "Importar audio (.mp3/.wav/.m4a/.flac) y extraer partitura por instrumento con IA local", self.dialog == Dialog::AudioImport || self.audio_import.busy) {
                self.dialog = Dialog::AudioImport;
            }
        });
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if tool(ui, "⏮", "Ir al principio", false) {
                self.stop();
                self.cur.measure = 0;
                self.cur.beat = 0;
                self.scroll_to_cursor = true;
            }
            if tool(ui, "⏪", "Compás anterior", false) {
                self.move_measure(-1);
            }
            let play_lab = if self.playing { "⏸" } else { "▶" };
            let play_col = if self.playing { theme::CRIMSON_GLOW } else { theme::SIGNAL_GREEN };
            let play_bg = if self.playing { theme::CRIMSON_DIM } else { Color32::from_rgb(18, 52, 34) };
            let b = ui.add(
                egui::Button::new(RichText::new(play_lab).size(16.0).strong().color(play_col))
                    .fill(play_bg)
                    .stroke(egui::Stroke::new(1.2_f32, play_col))
                    .min_size(vec2(36.0, 25.0)),
            );
            if b.on_hover_text("Reproducir desde la posición actual (Espacio)").clicked() {
                self.toggle_play(true);
            }
            if tool(ui, "⏹", "Parar", false) {
                self.stop();
            }
            if tool(ui, "⏩", "Siguiente compás", false) {
                self.move_measure(1);
            }
            if tool(ui, "⏭", "Ir al final", false) {
                self.move_measure(10000);
            }
            ui.separator();
            if tool(ui, "🔁", "Interpretar en bucle (selección o canción)", self.looped) {
                self.looped ^= true;
            }
            if tool(ui, "🎵", "Metrónomo", self.metronome) {
                self.metronome ^= true;
            }
            if tool(ui, "123", "Cuenta atrás", self.count_in) {
                self.count_in ^= true;
            }
            ui.separator();
            ui.label(RichText::new("BPM").size(11.0).strong().color(theme::AMBER));
            let mut tempo = self.song.tempo as i32;
            let tresp = ui.add(egui::DragValue::new(&mut tempo).range(20..=400));
            if tresp.changed() {
                if !self.tempo_drag_saved {
                    self.snapshot();
                    self.tempo_drag_saved = true;
                }
                self.song.tempo = tempo as u32;
            }
            if !tresp.dragged() && !tresp.has_focus() {
                self.tempo_drag_saved = false;
            }
            ui.label(RichText::new("Vel").size(11.0).color(theme::TEXT_SECONDARY));
            ui.add(egui::Slider::new(&mut self.speed, 0.25..=1.5).show_value(false));
            ui.label(RichText::new(format!("{:.0}%", self.speed * 100.0)).monospace().color(theme::AMBER));
            ui.separator();
            // Amp-head LED readout box (shows live playing measure when playing!)
            if let (Some(h), Some(t)) = (self.song.headers.get(
                if self.playing {
                    self.play_pos.map(|x| x.0).unwrap_or(self.cur.measure)
                } else {
                    self.cur.measure
                }
                .min(self.song.headers.len().saturating_sub(1))
            ), self.song.tracks.get(self.cur.track)) {
            let active_mi = if self.playing {
                self.play_pos.map(|x| x.0).unwrap_or(self.cur.measure)
            } else {
                self.cur.measure
            }
            .min(self.song.headers.len().saturating_sub(1));
            let Some(m) = t.measures.get(active_mi) else { return };
            let filled = m.ticks(self.cur.voice) as f32 / h.length().max(1) as f32 * h.num as f32;
            let bar_err = !self.playing && !m.voices[self.cur.voice].is_empty() && m.ticks(self.cur.voice) != h.length();
            egui::Frame::none()
                .fill(theme::BG_VOID)
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    if self.playing {
                        theme::SIGNAL_GREEN
                    } else if bar_err {
                        theme::CRIMSON
                    } else {
                        theme::BORDER_STEEL
                    },
                ))
                .rounding(egui::Rounding::same(4.0))
                .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let prefix = if self.playing { "▶ COMPÁS" } else { "COMPÁS" };
                        ui.label(
                            RichText::new(format!(
                                "{prefix} {:03}/{:03}  ·  {}/{}  ·  {:.2}/{}",
                                active_mi + 1,
                                self.song.headers.len(),
                                h.num,
                                h.den,
                                filled,
                                h.num
                            ))
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(if self.playing {
                                theme::SIGNAL_GREEN
                            } else if bar_err {
                                theme::CRIMSON_GLOW
                            } else {
                                theme::AMBER
                            }),
                        );
                        ui.label(
                            RichText::new(format!("VOZ {}", self.cur.voice + 1))
                                .monospace()
                                .size(11.0)
                                .color(if self.cur.voice == 0 { theme::CYAN_STEEL } else { theme::CRIMSON_GLOW }),
                        );
                    });
                });
            }
        });
    }

    fn tracks_panel(&mut self, ui: &mut egui::Ui) {
        let mut add_track_clicked = false;
        egui::ScrollArea::vertical().id_salt("tracks").max_height(ui.available_height()).show(ui, |ui| {
            egui::Grid::new("tgrid").striped(true).spacing(vec2(8.0, 4.0)).show(ui, |ui| {
                let add_btn = egui::Button::new(RichText::new("+").strong().size(13.0).color(Color32::WHITE))
                    .fill(theme::CRIMSON)
                    .stroke(egui::Stroke::new(1.0_f32, theme::CRIMSON_GLOW))
                    .min_size(vec2(20.0, 18.0));
                if ui.add(add_btn).on_hover_text("Añadir nueva pista").clicked() {
                    add_track_clicked = true;
                }
                ui.label(RichText::new("PISTA").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.label(RichText::new("INSTRUMENTO").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.label(RichText::new("M").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.label(RichText::new("S").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.label(RichText::new("VOL").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.label(RichText::new("PAN").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.label(RichText::new("COMPASES").strong().size(10.5).color(theme::TEXT_MUTED));
                ui.end_row();
                let n = self.song.tracks.len();
                let mut sel = None;
                let mut prop = None;
                let mut mute_changed = false;
                let mut raw_cc: Vec<(usize, u8, u8)> = vec![];
                for i in 0..n {
                    let t = &mut self.song.tracks[i];
                    let col = Color32::from_rgb(t.color[0], t.color[1], t.color[2]);
                    let (r, _) = ui.allocate_exact_size(vec2(20.0, 16.0), Sense::hover());
                    let bar = egui::Rect::from_center_size(r.center(), vec2(6.0, 16.0));
                    ui.painter().rect_filled(bar, 2.0, col);
                    let is_active = i == self.cur.track;
                    let nm_text = RichText::new(format!("{}. {}", i + 1, t.name))
                        .color(if is_active { Color32::WHITE } else { theme::TEXT_PRIMARY })
                        .strong();
                    let nm = ui.selectable_label(is_active, nm_text);
                    if nm.clicked() {
                        sel = Some(i);
                    }
                    if nm.double_clicked() {
                        prop = Some(i);
                    }
                    let inst = if t.percussion {
                        "Percusión (GM Kit)".to_string()
                    } else {
                        data::GM.get(t.program as usize).copied().unwrap_or("Unknown").to_string()
                    };
                    ui.label(RichText::new(inst).size(11.0).color(theme::TEXT_SECONDARY));
                    // Styled M (Mute) pill
                    let m_btn = egui::Button::new(RichText::new("M").size(10.5).strong().color(if t.mute { Color32::BLACK } else { theme::TEXT_MUTED }))
                        .fill(if t.mute { theme::AMBER } else { theme::BG_CONTROL })
                        .stroke(egui::Stroke::new(1.0_f32, if t.mute { theme::AMBER } else { theme::BORDER_STEEL }))
                        .min_size(vec2(20.0, 18.0));
                    if ui.add(m_btn).on_hover_text("Silenciar pista (Mute)").clicked() {
                        t.mute = !t.mute;
                        mute_changed = true;
                        self.dirty = true;
                    }
                    // Styled S (Solo) pill
                    let s_btn = egui::Button::new(RichText::new("S").size(10.5).strong().color(if t.solo { Color32::WHITE } else { theme::TEXT_MUTED }))
                        .fill(if t.solo { theme::CRIMSON } else { theme::BG_CONTROL })
                        .stroke(egui::Stroke::new(1.0_f32, if t.solo { theme::CRIMSON_GLOW } else { theme::BORDER_STEEL }))
                        .min_size(vec2(20.0, 18.0));
                    if ui.add(s_btn).on_hover_text("Solo de pista").clicked() {
                        t.solo = !t.solo;
                        mute_changed = true;
                        self.dirty = true;
                    }
                    let mut vol = t.volume as i32;
                    if ui.add(egui::DragValue::new(&mut vol).range(0..=127)).changed() {
                        t.volume = vol as u8;
                        raw_cc.push((i, 7, t.volume));
                        self.dirty = true;
                    }
                    let mut pan = t.pan as i32 - 64;
                    if ui.add(egui::DragValue::new(&mut pan).range(-64..=63)).changed() {
                        t.pan = (pan + 64) as u8;
                        raw_cc.push((i, 10, t.pan));
                        self.dirty = true;
                    }
                    // bar overview
                    let nm = t.measures.len();
                    let w = (nm as f32 * 8.0).min(ui.available_width().max(80.0));
                    let (r, resp) = ui.allocate_exact_size(vec2(w.max(80.0), 13.0), Sense::click());
                    let cw = r.width() / nm.max(1) as f32;
                    for (mi, m) in t.measures.iter().enumerate() {
                        let rr = egui::Rect::from_min_size(pos2(r.left() + mi as f32 * cw, r.top()), vec2((cw - 1.5).max(1.5), 13.0));
                        let c = if m.has_notes() { col } else { theme::BG_CONTROL };
                        ui.painter().rect_filled(rr, 1.5, c);
                        if self.playing && self.play_pos.map(|x| x.0) == Some(mi) {
                            ui.painter().rect_stroke(rr, 1.5, egui::Stroke::new(2.0_f32, theme::AMBER));
                        } else if mi == self.cur.measure && i == self.cur.track {
                            ui.painter().rect_stroke(rr, 1.5, egui::Stroke::new(1.5_f32, Color32::WHITE));
                        }
                    }
                    if resp.clicked() && nm > 0 {
                        if let Some(p) = resp.interact_pointer_pos() {
                            let mi = ((p.x - r.left()) / cw).max(0.0) as usize;
                            sel = Some(i);
                            self.cur.measure = mi.min(nm.saturating_sub(1));
                            self.cur.beat = 0;
                            self.sel_end = None;
                            self.scroll_to_cursor = true;
                        }
                    }
                    ui.end_row();
                }
                if mute_changed {
                    self.sync_live_mute();
                }
                for (ti, cc, val) in raw_cc {
                    let ch = player::track_channel(&self.song, ti);
                    self.audio.raw([0xB0 | ch, cc, val]);
                }
                if let Some(i) = sel {
                    self.cur.track = i;
                    self.clamp_cursor();
                }
                if let Some(i) = prop {
                    self.cur.track = i;
                    self.dlg_target = self.cur;
                    self.dlg_track = Some(self.song.tracks[i].clone());
                    self.dlg_flag = false;
                    self.dialog = Dialog::Track;
                }
            });
        });
        if add_track_clicked {
            self.open_new_track_dialog();
        }
    }

    fn instrument_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if tool(ui, "Diapasón", "Mostrar u ocultar el diapasón", self.show_fretboard) {
                self.show_fretboard = !self.show_fretboard;
            }
            if tool(ui, "Piano", "Mostrar u ocultar el teclado de piano interactivo", self.show_piano) {
                self.show_piano = !self.show_piano;
            }
            if (self.show_fretboard || self.show_piano) && !self.track().percussion {
                ui.separator();
                ui.checkbox(&mut self.scale_on, RichText::new("Escala").size(11.0).color(theme::TEXT_SECONDARY));
                if self.scale_on {
                    egui::ComboBox::from_id_salt("sc_root")
                        .width(48.0)
                        .selected_text(NOTE_NAMES[(self.scale_root % 12) as usize])
                        .show_ui(ui, |ui| {
                            for (i, &nm) in NOTE_NAMES.iter().enumerate() {
                                ui.selectable_value(&mut self.scale_root, i as u8, nm);
                            }
                        });
                    let cur_mode = compose::SCALES.get(self.scale_mode_idx).map(|s| s.0).unwrap_or("minor");
                    egui::ComboBox::from_id_salt("sc_mode")
                        .width(138.0)
                        .selected_text(scale_label_es(cur_mode))
                        .show_ui(ui, |ui| {
                            for (i, &(mode, _)) in compose::SCALES.iter().enumerate() {
                                ui.selectable_value(&mut self.scale_mode_idx, i, scale_label_es(mode));
                            }
                        });
                    if ui
                        .small_button(RichText::new("Auto-detectar").color(theme::AMBER))
                        .on_hover_text("Analiza la canción y resalta la escala más probable")
                        .clicked()
                    {
                        let analysis = compose::analyze_section(&self.song, 0, self.song.headers.len().saturating_sub(1));
                        if let Some(best) = analysis["likely_scales"].as_array().and_then(|a| a.first()).and_then(|x| x["scale"].as_str()) {
                            if let Some((r_str, m_str)) = best.split_once(' ') {
                                if let Some(r_pc) = compose::parse_root_pc(r_str) {
                                    self.scale_root = r_pc;
                                }
                                if let Some(idx) = compose::SCALES.iter().position(|s| s.0 == m_str) {
                                    self.scale_mode_idx = idx;
                                }
                                self.status = format!("Escala detectada: {r_str} {}", scale_label_es(m_str));
                            }
                        }
                    }
                    ui.label(RichText::new("●").size(10.5).color(theme::CRIMSON_GLOW));
                    ui.label(RichText::new("Tónica").size(10.0).color(theme::TEXT_MUTED));
                    ui.label(RichText::new("●").size(10.5).color(theme::AMBER));
                    ui.label(RichText::new("Escala").size(10.0).color(theme::TEXT_MUTED));
                }
            }
        });
    }

    fn piano(&mut self, ui: &mut egui::Ui) {
        let t = self.track().clone();
        // 5 full octaves: C2 (36) ..= C7 (96) -> 36 white keys
        const START_MIDI: u8 = 36;
        const END_MIDI: u8 = 96;
        let is_black = |m: u8| matches!(m % 12, 1 | 3 | 6 | 8 | 10);

        let mut white_notes = vec![];
        for m in START_MIDI..=END_MIDI {
            if !is_black(m) {
                white_notes.push(m);
            }
        }
        let n_white = white_notes.len() as f32;
        let w = ui.available_width();
        let h = 76.0_f32;
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 5.0, theme::BG_VOID);
        p.rect_stroke(rect, 5.0, egui::Stroke::new(1.0_f32, theme::BORDER_STEEL));

        let pad = 3.0_f32;
        let inner = rect.shrink(pad);
        let kw = inner.width() / n_white;
        let bh = inner.height() * 0.60;
        let bw = kw * 0.64;

        // Collect active sounding pitches for cursor & playback (hide cursor highlight while playing)
        let mut cursor_pitches = vec![];
        if self.play_pos.is_none() {
            if let Some(b) = self.beat() {
                for n in &b.notes {
                    if n.kind != NoteKind::Dead {
                        cursor_pitches.push(player::sounding_pitch(&t, n));
                    }
                }
            }
        }
        let mut play_pitches = vec![];
        if let Some((pm, ptick)) = self.play_pos {
            if let Some(m) = t.measures.get(pm) {
                for v in 0..2 {
                    let mut pos = 0u32;
                    for b in &m.voices[v] {
                        let d = b.dur.ticks().max(1);
                        if ptick >= pos && ptick < pos + d {
                            for n in &b.notes {
                                if n.kind != NoteKind::Dead {
                                    play_pitches.push(player::sounding_pitch(&t, n));
                                }
                            }
                        }
                        pos += d;
                    }
                }
            }
        }
        let intervals = compose::SCALES.get(self.scale_mode_idx).map(|s| s.1).unwrap_or(&[0, 2, 3, 5, 7, 8, 10]);

        // Precompute white & black key rects
        let mut white_rects: Vec<(u8, egui::Rect)> = Vec::with_capacity(white_notes.len());
        let mut black_rects: Vec<(u8, egui::Rect)> = vec![];
        for (i, &m) in white_notes.iter().enumerate() {
            let x0 = inner.left() + i as f32 * kw;
            let kr = egui::Rect::from_min_max(pos2(x0, inner.top()), pos2(x0 + kw - 1.0, inner.bottom()));
            white_rects.push((m, kr));
            // If next MIDI note is a black key and within range, place it straddling the right border
            let nxt = m + 1;
            if nxt <= END_MIDI && is_black(nxt) {
                let bx = x0 + kw - bw * 0.52;
                let br = egui::Rect::from_min_max(pos2(bx, inner.top()), pos2(bx + bw, inner.top() + bh));
                black_rects.push((nxt, br));
            }
        }

        // Draw white keys
        for &(m, kr) in &white_rects {
            let is_play = play_pitches.contains(&m);
            let is_cur = cursor_pitches.contains(&m);
            let fill = if is_play {
                theme::AMBER
            } else if is_cur {
                theme::CRIMSON
            } else {
                Color32::from_rgb(232, 235, 242)
            };
            p.rect_filled(kr, egui::Rounding { nw: 1.0, ne: 1.0, sw: 3.0, se: 3.0 }, fill);
            p.rect_stroke(kr, egui::Rounding { nw: 1.0, ne: 1.0, sw: 3.0, se: 3.0 }, egui::Stroke::new(0.8_f32, Color32::from_rgb(38, 42, 54)));

            if self.scale_on && !t.percussion && !is_play && !is_cur {
                let rel = (m % 12 + 12 - (self.scale_root % 12)) % 12;
                if intervals.contains(&rel) {
                    let dot_y = kr.bottom() - 18.0;
                    if rel == 0 {
                        p.circle_filled(pos2(kr.center().x, dot_y), 4.2, theme::CRIMSON);
                    } else {
                        p.circle_filled(pos2(kr.center().x, dot_y), 3.0, theme::AMBER);
                    }
                }
            }
            if m % 12 == 0 {
                let oct = (m / 12) as i32 - 1;
                let lbl_col = if is_play {
                    Color32::BLACK
                } else if is_cur {
                    Color32::WHITE
                } else {
                    Color32::from_rgb(90, 96, 114)
                };
                p.text(
                    pos2(kr.center().x, kr.bottom() - 7.0),
                    egui::Align2::CENTER_CENTER,
                    format!("C{oct}"),
                    egui::FontId::monospace(8.5),
                    lbl_col,
                );
            }
        }

        // Draw black keys on top
        for &(m, br) in &black_rects {
            let is_play = play_pitches.contains(&m);
            let is_cur = cursor_pitches.contains(&m);
            let fill = if is_play {
                theme::AMBER
            } else if is_cur {
                theme::CRIMSON_GLOW
            } else {
                Color32::from_rgb(20, 22, 30)
            };
            p.rect_filled(br, egui::Rounding { nw: 1.0, ne: 1.0, sw: 2.5, se: 2.5 }, fill);
            p.rect_stroke(br, egui::Rounding { nw: 1.0, ne: 1.0, sw: 2.5, se: 2.5 }, egui::Stroke::new(1.0_f32, Color32::from_rgb(54, 60, 78)));
            if self.scale_on && !t.percussion && !is_play && !is_cur {
                let rel = (m % 12 + 12 - (self.scale_root % 12)) % 12;
                if intervals.contains(&rel) {
                    let dot_y = br.bottom() - 8.0;
                    if rel == 0 {
                        p.circle_filled(pos2(br.center().x, dot_y), 3.6, theme::CRIMSON_GLOW);
                    } else {
                        p.circle_filled(pos2(br.center().x, dot_y), 2.5, theme::AMBER);
                    }
                }
            }
        }

        // Handle clicks (black keys take priority over white keys)
        if resp.clicked() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let hit = black_rects
                    .iter()
                    .find(|(_, r)| r.contains(pp))
                    .or_else(|| white_rects.iter().find(|(_, r)| r.contains(pp)))
                    .map(|&(m, _)| m);
                if let Some(midi) = hit {
                    self.toggle_pitch_from_piano(midi);
                }
            }
        }
    }

    fn fretboard(&mut self, ui: &mut egui::Ui) {
        let t = self.track().clone();
        if t.percussion {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("KIT DE BATERÍA:").strong().size(11.0).color(theme::CRIMSON_GLOW));
                for (n, name) in data::DRUMS.iter().filter(|d| [35u8, 36, 38, 40, 42, 44, 46, 49, 51, 41, 45, 48, 50, 52, 55, 57].contains(&d.0)) {
                    if ui.small_button(*name).on_hover_text(format!("GM #{n}")).clicked() {
                        self.set_fret(*n);
                    }
                }
            });
            return;
        }

        let frets = (t.frets as usize).clamp(24, 36);
        let ns = t.strings.len().max(1);
        let w = ui.available_width();
        let h = 16.5 * ns as f32 + 18.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        let p = ui.painter_at(rect);
        // Deep ebony fretboard chassis
        p.rect_filled(rect, 5.0, Color32::from_rgb(20, 17, 19));
        p.rect_stroke(rect, 5.0, egui::Stroke::new(1.0_f32, theme::BORDER_STEEL));
        let left = rect.left() + 30.0;
        let fw = (rect.width() - 38.0) / (frets as f32 + 1.0);
        let sy = |s: usize| rect.top() + 11.0 + s as f32 * 16.5;

        // Subtle dark wood sheen bands per fret
        for f in 1..=frets {
            if f % 2 == 0 {
                let x0 = left + (f as f32) * fw;
                p.rect_filled(
                    egui::Rect::from_min_max(pos2(x0, rect.top() + 2.0), pos2(x0 + fw, rect.bottom() - 2.0)),
                    0.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 4),
                );
            }
        }
        // Metal sharkfin inlays (3, 5, 7, 9, 12, 15, 17, 19, 21, 24, ...)
        let inlay_col = Color32::from_rgb(92, 99, 118);
        let top_y = sy(0) + 2.0;
        let bot_y = sy(ns.saturating_sub(1)) - 2.0;
        for f in [3usize, 5, 7, 9, 12, 15, 17, 19, 21, 24, 27, 29, 31, 33, 36] {
            if f > frets {
                break;
            }
            let x0 = left + (f as f32 + 0.18) * fw;
            let x1 = left + (f as f32 + 0.84) * fw;
            let shark = vec![pos2(x0, bot_y), pos2(x1, bot_y), pos2(x1, top_y)];
            p.add(egui::Shape::convex_polygon(shark, inlay_col.gamma_multiply(0.32), egui::Stroke::NONE));
            // Fret number along bottom edge
            p.text(
                pos2(left + (f as f32 + 0.5) * fw, rect.bottom() - 6.0),
                egui::Align2::CENTER_CENTER,
                format!("{f}"),
                egui::FontId::monospace(8.5),
                theme::TEXT_MUTED,
            );
        }
        // Stainless steel fret wires + bone nut
        for f in 0..=frets {
            let x = left + (f as f32 + 1.0) * fw;
            let (thick, col) = if f == 0 {
                (4.0_f32, Color32::from_rgb(232, 224, 200))
            } else {
                (1.4_f32, Color32::from_rgb(138, 146, 164))
            };
            p.line_segment([pos2(x, sy(0) - 5.0), pos2(x, sy(ns.saturating_sub(1)) + 5.0)], egui::Stroke::new(thick, col));
        }
        // Metallic strings
        for s in 0..t.strings.len() {
            let thick = 1.0 + s as f32 * 0.28;
            let scol = if s >= 3 { Color32::from_rgb(185, 192, 206) } else { Color32::from_rgb(220, 224, 232) };
            p.line_segment([pos2(left, sy(s)), pos2(rect.right() - 6.0, sy(s))], egui::Stroke::new(thick, scol));
            p.text(
                pos2(rect.left() + 14.0, sy(s)),
                egui::Align2::CENTER_CENTER,
                NOTE_NAMES[(t.strings[s] % 12) as usize],
                egui::FontId::monospace(10.5),
                if s + 1 == self.cur.string as usize { theme::CRIMSON_GLOW } else { theme::TEXT_SECONDARY },
            );
        }

        // Scale overlay dots (underneath active cursor/play notes)
        if self.scale_on {
            let intervals = compose::SCALES.get(self.scale_mode_idx).map(|s| s.1).unwrap_or(&[0, 2, 3, 5, 7, 8, 10]);
            for s in 0..t.strings.len() {
                let open = t.strings[s] as u16 + t.capo as u16;
                for f in 0..=frets {
                    let pc = ((open + f as u16) % 12) as u8;
                    let rel = (pc + 12 - (self.scale_root % 12)) % 12;
                    if intervals.contains(&rel) {
                        let x = left + (f as f32 + 0.5) * fw;
                        let y = sy(s);
                        if rel == 0 {
                            p.circle_filled(pos2(x, y), 5.2, Color32::from_rgba_unmultiplied(232, 28, 60, 140));
                            p.circle_stroke(pos2(x, y), 5.2, egui::Stroke::new(1.1_f32, theme::CRIMSON_GLOW));
                        } else {
                            p.circle_filled(pos2(x, y), 3.6, Color32::from_rgba_unmultiplied(255, 168, 38, 125));
                        }
                    }
                }
            }
        }

        // Active beat / playing notes on top
        let beat = self.beat().cloned();
        let show = |b: &Beat, col: Color32, ring: Color32, txt_col: Color32| {
            for n in &b.notes {
                let s = (n.string as usize).saturating_sub(1).min(ns.saturating_sub(1));
                let draw_f = (n.fret as usize).min(frets);
                let x = left + (draw_f as f32 + 0.5) * fw;
                p.circle_filled(pos2(x, sy(s)), 6.8, col);
                p.circle_stroke(pos2(x, sy(s)), 6.8, egui::Stroke::new(1.2_f32, ring));
                let lbl = if n.kind == NoteKind::Dead { "X".to_string() } else { format!("{}", n.fret) };
                p.text(pos2(x, sy(s)), egui::Align2::CENTER_CENTER, lbl, egui::FontId::monospace(9.0), txt_col);
            }
        };
        if let Some((pm, ptick)) = self.play_pos {
            if let Some(m) = t.measures.get(pm) {
                for v in 0..2 {
                    let mut pos = 0u32;
                    for b in &m.voices[v] {
                        let d = b.dur.ticks().max(1);
                        if ptick >= pos && ptick < pos + d {
                            show(b, theme::AMBER, Color32::WHITE, Color32::BLACK);
                        }
                        pos += d;
                    }
                }
            }
        } else if let Some(b) = &beat {
            show(b, theme::CRIMSON, Color32::WHITE, Color32::WHITE);
        }
        let cy = sy((self.cur.string as usize).saturating_sub(1).min(ns.saturating_sub(1)));
        p.rect_stroke(egui::Rect::from_center_size(pos2(rect.left() + 14.0, cy), vec2(20.0, 13.0)), 2.0, egui::Stroke::new(1.2_f32, theme::CRIMSON_GLOW));
        if resp.clicked() {
            if let Some(pp) = resp.interact_pointer_pos() {
                let s = ((pp.y - rect.top() - 3.0) / 16.5).floor().clamp(0.0, (ns - 1) as f32) as usize;
                let f = ((pp.x - left) / fw).floor().clamp(0.0, frets as f32) as u8;
                self.cur.string = s as u8 + 1;
                let same_existing = self
                    .beat()
                    .and_then(|b| b.note(self.cur.string))
                    .map(|n| n.fret == f && n.kind == NoteKind::Normal)
                    .unwrap_or(false);
                if same_existing {
                    self.clear_note();
                } else {
                    self.set_fret(f);
                }
            }
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() || self.dialog != Dialog::None {
            return;
        }
        // Consume Tab and Space before egui focus cycling sees them
        let tab_pressed = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
        if tab_pressed {
            self.cur.voice = 1 - self.cur.voice;
            self.clamp_cursor();
        }
        let space_plain = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Space));
        if space_plain {
            self.toggle_play(true);
        }
        let space_shift = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Space));
        if space_shift {
            self.toggle_play(false);
        }
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            let egui::Event::Key { key, pressed: true, modifiers: m, .. } = e else { continue };
            let cmd = m.command;
            let bare = !cmd && !m.ctrl && !m.alt && !m.shift;
            match key {
                Key::ArrowLeft if cmd => {
                    self.sel_end = if m.shift { Some(self.sel_end.unwrap_or(self.cur.measure)) } else { None };
                    self.move_measure(-1)
                }
                Key::ArrowRight if cmd => {
                    self.sel_end = if m.shift { Some(self.sel_end.unwrap_or(self.cur.measure)) } else { None };
                    self.move_measure(1)
                }
                Key::ArrowLeft => {
                    self.sel_end = if m.shift { Some(self.sel_end.unwrap_or(self.cur.measure)) } else { None };
                    self.move_beat(-1)
                }
                Key::ArrowRight => {
                    self.sel_end = if m.shift { Some(self.sel_end.unwrap_or(self.cur.measure)) } else { None };
                    self.move_beat(1)
                }
                Key::ArrowUp if m.alt => self.shift_string(-1),
                Key::ArrowDown if m.alt => self.shift_string(1),
                Key::ArrowUp => {
                    self.cur.string = (self.cur.string.max(2) - 1).max(1);
                    self.pending_digit = None;
                }
                Key::ArrowDown => {
                    let ns = self.track().strings.len().max(1) as u8;
                    self.cur.string = (self.cur.string + 1).min(ns);
                    self.pending_digit = None;
                }
                Key::PageUp => {
                    self.sel_end = None;
                    self.cur.track = self.cur.track.saturating_sub(1);
                    self.clamp_cursor();
                }
                Key::PageDown => {
                    self.sel_end = None;
                    self.cur.track = (self.cur.track + 1).min(self.song.tracks.len().saturating_sub(1));
                    self.clamp_cursor();
                }
                Key::Home => {
                    self.sel_end = None;
                    self.move_measure(-10000);
                }
                Key::End => {
                    self.sel_end = None;
                    self.move_measure(10000);
                }
                Key::Z if cmd && m.shift => self.do_redo(),
                Key::Z if cmd => self.do_undo(),
                Key::Y if cmd => self.do_redo(),
                Key::C if cmd => self.copy(),
                Key::X if cmd => self.cut(),
                Key::V if cmd => self.paste(),
                Key::S if cmd => self.save(m.shift),
                Key::O if cmd => self.open_dialog(),
                Key::N if cmd => {
                    self.request_action(PendingAction::NewSong, Some(ctx));
                }
                Key::A if cmd => {
                    self.cur.measure = 0;
                    self.sel_end = Some(self.song.headers.len().saturating_sub(1));
                }
                Key::Q if cmd => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Key::Plus | Key::Equals if cmd => self.zoom = (self.zoom + 0.1).min(2.0),
                Key::Minus if cmd => self.zoom = (self.zoom - 0.1).max(0.6),
                _ if cmd || m.ctrl || m.alt => {}
                Key::Num0 | Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 | Key::Num6 | Key::Num7 | Key::Num8 | Key::Num9 if bare => {
                    let d = match key {
                        Key::Num0 => 0,
                        Key::Num1 => 1,
                        Key::Num2 => 2,
                        Key::Num3 => 3,
                        Key::Num4 => 4,
                        Key::Num5 => 5,
                        Key::Num6 => 6,
                        Key::Num7 => 7,
                        Key::Num8 => 8,
                        _ => 9,
                    };
                    self.type_digit(d);
                }
                Key::Delete | Key::Backspace if m.shift => self.delete_beat(),
                Key::Delete | Key::Backspace => {
                    if self.beat().map(|b| b.notes.is_empty()).unwrap_or(false) {
                        self.delete_beat();
                    } else {
                        self.clear_note();
                    }
                }
                Key::Insert | Key::I if key == Key::Insert || m.shift => self.insert_beat(),
                Key::Plus | Key::Equals => self.change_dur(|d| d.shorter()),
                Key::Minus if bare => self.change_dur(|d| d.longer()),
                Key::Period if bare => self.change_dur(|d| d.dotted = !d.dotted),
                Key::R if bare => self.toggle_rest(),
                Key::L if bare => self.set_kind(NoteKind::Tie),
                Key::X if bare => self.set_kind(NoteKind::Dead),
                Key::G if bare => self.toggle_note_fx(|f| f.ghost = !f.ghost),
                Key::H if bare => self.toggle_note_fx(|f| f.hammer = !f.hammer),
                Key::S if bare => self.toggle_note_fx(|f| f.slide = if f.slide != 0 { 0 } else { 1 }),
                Key::B if bare => self.toggle_note_fx(|f| f.bend = if f.bend.is_some() { None } else { Some(Bend::full()) }),
                Key::V if bare => self.toggle_note_fx(|f| f.vibrato = !f.vibrato),
                Key::P if bare => self.toggle_note_fx(|f| f.palm_mute = !f.palm_mute),
                Key::I if bare => self.toggle_note_fx(|f| f.let_ring = !f.let_ring),
                Key::N if bare => self.toggle_note_fx(|f| f.harmonic = if f.harmonic == 1 { 0 } else { 1 }),
                Key::A if bare => self.toggle_note_fx(|f| f.accent = !f.accent),
                Key::T if bare => self.toggle_beat_fx(|b| b.fx.tap = if b.fx.tap == 1 { 0 } else { 1 }),
                Key::U if bare => self.change_dur(|d| d.tuplet = if d.tuplet == (3, 2) { (1, 1) } else { (3, 2) }),
                Key::Enter => {
                    self.sel_end = None;
                    self.move_beat(1);
                }
                _ => {}
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let mut open = self.dialog != Dialog::None;
        if open {
        let title = match self.dialog {
            Dialog::Info => "Información de la partitura",
            Dialog::Track => "Propiedades de la pista",
            Dialog::TimeSig => "Ritmo del compás",
            Dialog::Repeat => "Cerrar repetición",
            Dialog::Marker => "Marca",
            Dialog::Bend => "Estirar (Bend)",
            Dialog::Transpose => "Transponer",
            Dialog::Text => "Texto",
            Dialog::Chord => "Acorde",
            Dialog::Tempo => "Tempo",
            Dialog::Key => "Armadura",
            Dialog::Help => "Atajos de teclado",
            Dialog::About => "Acerca de",
            Dialog::GoTo => "Ir al compás",
            Dialog::Mcp => "Conectar mi agente (MCP)",
            Dialog::AudioTools => "Herramientas de audio opcionales",
            Dialog::AudioImport => "Importar desde audio (IA local)",
            Dialog::ConfirmUnsaved => "Cambios sin guardar",
            Dialog::None => "",
        };
        let mut close = false;
        let mut run_after: Option<PendingAction> = None;
        let mut save_and_run = false;
        egui::Window::new(title).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0)).show(ctx, |ui| match self.dialog {
            Dialog::Info => {
                if self.dlg_info.is_none() {
                    let s = &self.song;
                    self.dlg_info = Some([
                        s.title.clone(),
                        s.subtitle.clone(),
                        s.artist.clone(),
                        s.album.clone(),
                        s.words.clone(),
                        s.music.clone(),
                        s.copyright.clone(),
                        s.tab.clone(),
                        s.instructions.clone(),
                    ]);
                }
                if let Some(buf) = self.dlg_info.as_mut() {
                    let labels = ["Título", "Subtítulo", "Artista", "Álbum", "Letra", "Música", "Copyright", "Tablatura", "Instrucciones"];
                    egui::Grid::new("info").num_columns(2).show(ui, |ui| {
                        for (lab, f) in labels.iter().zip(buf.iter_mut()) {
                            ui.label(*lab);
                            ui.add(egui::TextEdit::singleline(f).desired_width(300.0));
                            ui.end_row();
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Aceptar").clicked() {
                        if let Some(buf) = self.dlg_info.take() {
                            self.snapshot();
                            let [title, subtitle, artist, album, words, music, copyright, tab, instructions] = buf;
                            self.song.title = title;
                            self.song.subtitle = subtitle;
                            self.song.artist = artist;
                            self.song.album = album;
                            self.song.words = words;
                            self.song.music = music;
                            self.song.copyright = copyright;
                            self.song.tab = tab;
                            self.song.instructions = instructions;
                        }
                        close = true;
                    }
                    if ui.button("Cancelar").clicked() {
                        self.dlg_info = None;
                        close = true;
                    }
                });
            }
            Dialog::Track => self.track_dialog(ui, &mut close),
            Dialog::TimeSig => {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut self.dlg_num.0).range(1..=32));
                    ui.label("/");
                    egui::ComboBox::from_id_salt("den").selected_text(format!("{}", self.dlg_num.1)).show_ui(ui, |ui| {
                        for d in [1, 2, 4, 8, 16, 32] {
                            ui.selectable_value(&mut self.dlg_num.1, d, format!("{d}"));
                        }
                    });
                });
                ui.checkbox(&mut self.dlg_flag, "Aplicar hasta el siguiente cambio de ritmo");
                if ui.button("Aceptar").clicked() {
                    let m = self.dlg_target.measure.min(self.song.headers.len().saturating_sub(1));
                    if m < self.song.headers.len() {
                        self.snapshot();
                        let old = (self.song.headers[m].num, self.song.headers[m].den);
                        for k in m..self.song.headers.len() {
                            let h = &mut self.song.headers[k];
                            if k > m && (!self.dlg_flag || (h.num, h.den) != old) {
                                break;
                            }
                            h.num = self.dlg_num.0 as u8;
                            h.den = self.dlg_num.1 as u8;
                            if !self.dlg_flag {
                                break;
                            }
                        }
                    }
                    close = true;
                }
            }
            Dialog::Key => {
                let names = ["Cb", "Gb", "Db", "Ab", "Eb", "Bb", "F", "C", "G", "D", "A", "E", "B", "F#", "C#"];
                let clamped_k = self.dlg_num.0.clamp(-7, 7);
                self.dlg_num.0 = clamped_k;
                egui::ComboBox::from_id_salt("key").selected_text(names[(clamped_k + 7) as usize]).show_ui(ui, |ui| {
                    for k in -7..=7 {
                        let n = names[(k + 7) as usize];
                        ui.selectable_value(&mut self.dlg_num.0, k, format!("{n}  ({}{})", k.abs(), if k < 0 { "♭" } else { "♯" }));
                    }
                });
                ui.checkbox(&mut self.dlg_flag, "Menor");
                if ui.button("Aceptar").clicked() {
                    let m = self.dlg_target.measure.min(self.song.headers.len().saturating_sub(1));
                    if m < self.song.headers.len() {
                        self.snapshot();
                        let old = self.song.headers[m].key;
                        for k in m..self.song.headers.len() {
                            if k > m && self.song.headers[k].key != old {
                                break;
                            }
                            self.song.headers[k].key = self.dlg_num.0 as i8;
                            self.song.headers[k].minor = self.dlg_flag;
                        }
                        if m == 0 {
                            self.song.key = self.dlg_num.0 as i8;
                        }
                    }
                    close = true;
                }
            }
            Dialog::Repeat => {
                ui.horizontal(|ui| {
                    ui.label("Número de repeticiones:");
                    ui.add(egui::DragValue::new(&mut self.dlg_num.0).range(0..=99));
                });
                if ui.button("Aceptar").clicked() {
                    let m = self.dlg_target.measure.min(self.song.headers.len().saturating_sub(1));
                    if m < self.song.headers.len() {
                        self.snapshot();
                        self.song.headers[m].repeat_close = self.dlg_num.0 as u8;
                    }
                    close = true;
                }
            }
            Dialog::Marker => {
                ui.text_edit_singleline(&mut self.dlg_text);
                ui.horizontal(|ui| {
                    if ui.button("Aceptar").clicked() {
                        let m = self.dlg_target.measure.min(self.song.headers.len().saturating_sub(1));
                        if m < self.song.headers.len() {
                            self.snapshot();
                            self.song.headers[m].marker = if self.dlg_text.trim().is_empty() { None } else { Some(Marker { title: self.dlg_text.clone(), color: [255, 0, 0] }) };
                        }
                        close = true;
                    }
                    if ui.button("Quitar").clicked() {
                        let m = self.dlg_target.measure.min(self.song.headers.len().saturating_sub(1));
                        if m < self.song.headers.len() && self.song.headers[m].marker.is_some() {
                            self.snapshot();
                            self.song.headers[m].marker = None;
                        }
                        close = true;
                    }
                });
            }
            Dialog::Bend => {
                ui.label("Tipo de bend:");
                ui.radio_value(&mut self.dlg_num.0, 0, "Bend");
                ui.radio_value(&mut self.dlg_num.0, 1, "Bend y soltar");
                ui.radio_value(&mut self.dlg_num.0, 2, "Pre-bend");
                ui.radio_value(&mut self.dlg_num.0, 3, "Pre-bend y soltar");
                ui.horizontal(|ui| {
                    ui.label("Altura:");
                    egui::ComboBox::from_id_salt("bh").selected_text(format!("{} tono", self.dlg_bend as f32 / 100.0)).show_ui(ui, |ui| {
                        for v in [25, 50, 75, 100, 150, 200, 300] {
                            ui.selectable_value(&mut self.dlg_bend, v, format!("{} tono", v as f32 / 100.0));
                        }
                    });
                });
                // preview curve
                let (r, _) = ui.allocate_exact_size(vec2(240.0, 90.0), Sense::hover());
                let p = ui.painter_at(r);
                p.rect_filled(r, 3.0, theme::BG_VOID);
                for k in 0..=12 {
                    let x = r.left() + k as f32 * r.width() / 12.0;
                    p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], egui::Stroke::new(0.5_f32, theme::BORDER_STEEL));
                }
                let pts = bend_points(self.dlg_num.0, self.dlg_bend);
                let max = 300.0;
                let line: Vec<_> = pts.iter().map(|q| pos2(r.left() + q.0 as f32 / 60.0 * r.width(), r.bottom() - q.1 as f32 / max * r.height())).collect();
                p.add(egui::Shape::line(line, egui::Stroke::new(2.2_f32, theme::CRIMSON_GLOW)));
                ui.horizontal(|ui| {
                    if ui.button("Aceptar").clicked() {
                        let pts = bend_points(self.dlg_num.0, self.dlg_bend);
                        let gp_kind: i8 = match self.dlg_num.0 {
                            1 => 2, // Bend & Release
                            2 => 4, // Pre-bend
                            3 => 5, // Pre-bend & Release
                            _ => 1, // Bend
                        };
                        let v = self.dlg_bend;
                        self.cur = self.dlg_target;
                        self.clamp_cursor();
                        self.toggle_note_fx(move |f| f.bend = Some(Bend { kind: gp_kind, value: v, points: pts.clone() }));
                        close = true;
                    }
                    if ui.button("Quitar").clicked() {
                        self.cur = self.dlg_target;
                        self.clamp_cursor();
                        self.toggle_note_fx(|f| f.bend = None);
                        close = true;
                    }
                });
            }
            Dialog::Transpose => {
                ui.horizontal(|ui| {
                    ui.label("Semitonos:");
                    ui.add(egui::DragValue::new(&mut self.dlg_num.0).range(-24..=24));
                });
                ui.checkbox(&mut self.dlg_flag, "Todas las pistas");
                if ui.button("Aceptar").clicked() {
                    self.transpose(self.dlg_num.0, self.dlg_flag);
                    close = true;
                }
            }
            Dialog::Text => {
                ui.text_edit_singleline(&mut self.dlg_text);
                if ui.button("Aceptar").clicked() {
                    self.cur = self.dlg_target;
                    self.clamp_cursor();
                    self.snapshot();
                    self.ensure_beat();
                    let t = self.dlg_text.trim().to_string();
                    if let Some(b) = self.beat_mut() {
                        b.text = if t.is_empty() { None } else { Some(t) };
                    }
                    close = true;
                }
            }
            Dialog::Chord => {
                ui.horizontal(|ui| {
                    ui.label("Tónica:");
                    egui::ComboBox::from_id_salt("ch_root")
                        .width(54.0)
                        .selected_text(NOTE_NAMES[(self.chord_root % 12) as usize])
                        .show_ui(ui, |ui| {
                            for (i, &nm) in NOTE_NAMES.iter().enumerate() {
                                if ui.selectable_value(&mut self.chord_root, i as u8, nm).clicked() {
                                    let suf = CHORD_QUALITIES[self.chord_qual].0;
                                    self.dlg_text = format!("{nm}{suf}");
                                }
                            }
                        });
                    ui.label("Tipo:");
                    egui::ComboBox::from_id_salt("ch_qual")
                        .width(135.0)
                        .selected_text(CHORD_QUALITIES[self.chord_qual].1)
                        .show_ui(ui, |ui| {
                            for (i, &(suf, lab, _)) in CHORD_QUALITIES.iter().enumerate() {
                                if ui.selectable_value(&mut self.chord_qual, i, lab).clicked() {
                                    let r = NOTE_NAMES[(self.chord_root % 12) as usize];
                                    self.dlg_text = format!("{r}{suf}");
                                }
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Posición traste:");
                    let mut pos = self.chord_pos as i32;
                    if ui.add(egui::Slider::new(&mut pos, 0..=14)).changed() {
                        self.chord_pos = pos as u8;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Etiqueta:");
                    ui.text_edit_singleline(&mut self.dlg_text);
                });

                // Compute voicing on the active track's tuning (including capo)
                let ti = self.dlg_target.track.min(self.song.tracks.len().saturating_sub(1));
                let track = self.song.tracks[ti].clone();
                let intervals = CHORD_QUALITIES[self.chord_qual].2;
                let base_low = track.lowest() as i32 + track.capo as i32;
                let mut root_midi = base_low + ((self.chord_root as i32 - base_low).rem_euclid(12));
                if self.chord_pos >= 5 && root_midi + 12 <= base_low + self.chord_pos as i32 + 12 {
                    root_midi += 12;
                }
                let pitches: Vec<u8> = intervals
                    .iter()
                    .map(|&iv| (root_midi + iv).clamp(0, 127) as u8)
                    .collect();
                let voicing = if track.percussion {
                    vec![]
                } else {
                    compose::auto_finger_chord(&track, &pitches, Some(self.chord_pos))
                };

                // Mini visual chord fretboard diagram
                if !track.percussion {
                    let ns = track.strings.len().max(4);
                    let min_f = voicing.iter().filter(|x| x.1 > 0).map(|x| x.1).min().unwrap_or(1);
                    let base_f = if min_f <= 2 { 1 } else { min_f };
                    let (r, _) = ui.allocate_exact_size(vec2(260.0, 118.0), Sense::hover());
                    let p = ui.painter_at(r);
                    p.rect_filled(r, 4.0, theme::BG_VOID);
                    p.rect_stroke(r, 4.0, egui::Stroke::new(1.0_f32, theme::BORDER_STEEL));
                    let x0 = r.left() + 34.0;
                    let y0 = r.top() + 20.0;
                    let sw = (r.width() - 54.0) / (ns - 1).max(1) as f32;
                    let fh = (r.height() - 34.0) / 5.0;
                    if base_f > 1 {
                        p.text(pos2(x0 - 16.0, y0 + fh * 0.5), egui::Align2::CENTER_CENTER, format!("{base_f}fr"), egui::FontId::monospace(10.0), theme::AMBER);
                    }
                    for f in 0..=5 {
                        let yy = y0 + f as f32 * fh;
                        let thick = if f == 0 && base_f == 1 { 3.5_f32 } else { 1.0_f32 };
                        p.line_segment([pos2(x0, yy), pos2(x0 + sw * (ns - 1) as f32, yy)], egui::Stroke::new(thick, theme::BORDER_BRIGHT));
                    }
                    // Strings left-to-right: lowest (ns) -> highest (1)
                    for idx in 0..ns {
                        let string_num = (ns - idx) as u8;
                        let xx = x0 + idx as f32 * sw;
                        p.line_segment([pos2(xx, y0), pos2(xx, y0 + fh * 5.0)], egui::Stroke::new(1.0_f32, theme::TEXT_MUTED));
                        if let Some(&(_, fret)) = voicing.iter().find(|x| x.0 == string_num) {
                            if fret == 0 {
                                p.circle_stroke(pos2(xx, y0 - 9.0), 4.0, egui::Stroke::new(1.4_f32, theme::SIGNAL_GREEN));
                            } else {
                                let rel = fret.saturating_sub(base_f) as f32;
                                if rel < 5.0 {
                                    let yy = y0 + (rel + 0.5) * fh;
                                    p.circle_filled(pos2(xx, yy), 6.5, theme::CRIMSON);
                                    p.text(pos2(xx, yy), egui::Align2::CENTER_CENTER, format!("{fret}"), egui::FontId::monospace(8.5), Color32::WHITE);
                                }
                            }
                        } else {
                            p.text(pos2(xx, y0 - 9.0), egui::Align2::CENTER_CENTER, "×", egui::FontId::proportional(11.0), theme::TEXT_MUTED);
                        }
                    }
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let label = if self.dlg_text.trim().is_empty() {
                        format!("{}{}", NOTE_NAMES[(self.chord_root % 12) as usize], CHORD_QUALITIES[self.chord_qual].0)
                    } else {
                        self.dlg_text.trim().to_string()
                    };
                    if !voicing.is_empty() && ui.button(RichText::new("Insertar acorde + notas").color(theme::CRIMSON_GLOW).strong()).clicked() {
                        self.cur = self.dlg_target;
                        self.clamp_cursor();
                        self.snapshot();
                        self.ensure_beat();
                        if let Some(b) = self.beat_mut() {
                            b.chord = Some(label.clone());
                            b.notes = voicing.iter().map(|&(s, f)| Note::new(s, f)).collect();
                            b.notes.sort_by_key(|n| n.string);
                            b.rest = false;
                        }
                        self.preview_beat();
                        close = true;
                    }
                    if ui.button("Solo etiqueta").clicked() {
                        self.cur = self.dlg_target;
                        self.clamp_cursor();
                        self.snapshot();
                        self.ensure_beat();
                        if let Some(b) = self.beat_mut() {
                            b.chord = Some(label);
                        }
                        close = true;
                    }
                    if ui.button("Quitar").clicked() {
                        self.cur = self.dlg_target;
                        self.clamp_cursor();
                        if self.beat().and_then(|b| b.chord.as_ref()).is_some() {
                            self.snapshot();
                            if let Some(b) = self.beat_mut() {
                                b.chord = None;
                            }
                        }
                        close = true;
                    }
                });
            }
            Dialog::Tempo => {
                ui.horizontal(|ui| {
                    ui.label("♩ =");
                    ui.add(egui::DragValue::new(&mut self.dlg_num.0).range(20..=400));
                });
                ui.horizontal(|ui| {
                    if ui.button("Aceptar").clicked() {
                        let t = self.dlg_num.0 as u32;
                        let target = self.dlg_target;
                        self.snapshot();
                        if target.measure == 0 && target.beat == 0 {
                            self.song.tempo = t;
                            for tr in &mut self.song.tracks {
                                if let Some(b) = tr.measures.first_mut().and_then(|m| m.voices[0].first_mut()) {
                                    b.tempo = None;
                                }
                            }
                        } else {
                            // Always write mid-song tempo changes on voice 0 so player::build and GP5 export see them
                            let ti = target.track.min(self.song.tracks.len().saturating_sub(1));
                            let mi = target.measure.min(self.song.headers.len().saturating_sub(1));
                            let v0 = &mut self.song.tracks[ti].measures[mi].voices[0];
                            if target.beat >= v0.len() {
                                v0.push(Beat::new(self.dur));
                            }
                            let bi = target.beat.min(v0.len() - 1);
                            v0[bi].tempo = Some(t);
                        }
                        close = true;
                    }
                    if ui.button("Quitar cambio").clicked() {
                        let target = self.dlg_target;
                        let ti = target.track.min(self.song.tracks.len().saturating_sub(1));
                        let mi = target.measure.min(self.song.headers.len().saturating_sub(1));
                        let has_tempo = self
                            .song
                            .tracks
                            .get(ti)
                            .and_then(|tr| tr.measures.get(mi))
                            .and_then(|m| m.voices[0].get(target.beat))
                            .and_then(|b| b.tempo)
                            .is_some();
                        if has_tempo {
                            self.snapshot();
                            if let Some(b) = self.song.tracks[ti].measures[mi].voices[0].get_mut(target.beat) {
                                b.tempo = None;
                            }
                        }
                        close = true;
                    }
                });
            }
            Dialog::GoTo => {
                let max_m = self.song.headers.len().max(1) as i32;
                ui.add(egui::DragValue::new(&mut self.dlg_num.0).range(1..=max_m));
                if ui.button("Ir").clicked() {
                    self.cur.measure = (self.dlg_num.0 - 1).clamp(0, max_m - 1) as usize;
                    self.cur.beat = 0;
                    self.sel_end = None;
                    self.scroll_to_cursor = true;
                    close = true;
                }
            }
            Dialog::Help => {
                ui.label(HELP);
            }
            Dialog::About => {
                ui.label(RichText::new("CUERDAS — editor de tablaturas").strong().size(16.0));
                ui.label("Editor de partituras y tablaturas para Mac, inspirado en los editores clásicos de los 2000.");
                ui.label("Abre archivos .gp3, .gp4, .gp5, .gpx y .gp. Guarda en .gp5, exporta MIDI y tab ASCII.");
                ui.label("Sonido: sintetizador General MIDI integrado de macOS + SoundFonts .sf2/.dls + servidor MCP.");
            }
            Dialog::Mcp => {
                let exe = std::env::current_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| "cuerdas".into());
                let sock = self
                    .ipc
                    .as_ref()
                    .map(|s| format!("Activo ({})", s.path().display()))
                    .unwrap_or_else(|| "Inactivo".into());
                ui.label(RichText::new("Servidor MCP de composición en vivo").strong());
                ui.label(format!("Puente IPC en vivo: {sock}"));
                ui.add_space(6.0);
                ui.set_max_width(500.0);
                ui.label("1. En tu agente de confianza, abre los ajustes de servidores MCP y agrega un servidor local de tipo stdio.");
                ui.label(format!("2. Usa este ejecutable: {exe}"));
                ui.label("3. Pon --mcp como único argumento. Guarda y reconecta el cliente. Si admite mcpServers, puedes copiar el JSON.");
                let mut cfg = serde_json::to_string_pretty(&serde_json::json!({
                    "mcpServers": {
                        "cuerdas": {
                            "command": exe,
                            "args": ["--mcp"]
                        }
                    }
                }))
                .unwrap_or_default();
                ui.add(
                    egui::TextEdit::multiline(&mut cfg)
                        .code_editor()
                        .desired_width(480.0)
                        .desired_rows(9),
                );
                if ui.button("Copiar configuración JSON").clicked() {
                    ui.output_mut(|o| o.copied_text = cfg);
                    self.status = "Configuración MCP copiada al portapapeles.".into();
                }
                ui.label("4. Abre una partitura en Cuerdas y pide al agente que consulte sus pistas.");
                if ui.button("Copiar instrucción para mi agente").clicked() {
                    let prompt = format!("Configura Cuerdas como servidor MCP local por stdio. Ejecutable: {exe}. Argumento único: --mcp. Conserva mis servidores actuales, conecta con Cuerdas y llama a get_song_overview para decirme el título y las pistas de mi partitura.");
                    ui.output_mut(|o| o.copied_text = prompt);
                    self.status = "Instrucción copiada.".into();
                }
            }
            Dialog::AudioTools => self.audio_tools_dialog(ui),
            Dialog::AudioImport => self.audio_import_dialog(ui, &mut close),
            Dialog::ConfirmUnsaved => {
                ui.label(RichText::new("¿Quieres guardar los cambios de esta partitura antes de continuar?").size(13.0));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let save_btn = egui::Button::new(RichText::new("Guardar").strong().color(Color32::WHITE))
                        .fill(theme::CRIMSON)
                        .stroke(egui::Stroke::new(1.0_f32, theme::CRIMSON_GLOW));
                    if ui.add(save_btn).clicked() {
                        save_and_run = true;
                        close = true;
                    }
                    if ui.button("No guardar").clicked() {
                        run_after = self.pending_action.take();
                        close = true;
                    }
                    if ui.button("Cancelar").clicked() {
                        self.pending_action = None;
                        close = true;
                    }
                });
            }
            Dialog::None => {}
        });
        if close || !open {
            if !save_and_run && run_after.is_none() {
                self.pending_action = None;
            }
            self.dialog = Dialog::None;
            self.dlg_track = None;
            self.dlg_info = None;
        }
        if save_and_run {
            let act = self.pending_action.take();
            self.save(false);
            if !self.dirty {
                if let Some(a) = act {
                    self.execute_pending_action(a, Some(ctx));
                }
            }
        } else if let Some(a) = run_after {
            self.execute_pending_action(a, Some(ctx));
        }
        }
        // Render error modal LAST with Foreground order so it never hides behind AudioImport or other dialogs
        if let Some(e) = self.error.clone() {
            egui::Window::new("CUERDAS")
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label(e);
                    if ui.button("Aceptar").clicked() {
                        self.error = None;
                    }
                });
        }
    }

    fn track_dialog(&mut self, ui: &mut egui::Ui, close: &mut bool) {
        let Some(t) = self.dlg_track.as_mut() else { return };
        egui::Grid::new("tp").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
            ui.label("Nombre");
            ui.text_edit_singleline(&mut t.name);
            ui.end_row();
            ui.label("Tipo");
            ui.horizontal(|ui| {
                if ui.radio(!t.percussion, "Instrumento de cuerda").clicked() {
                    t.percussion = false;
                    if t.strings.iter().all(|&s| s == 0) {
                        t.strings = vec![64, 59, 55, 50, 45, 40];
                    }
                }
                if ui.radio(t.percussion, "Percusión").clicked() {
                    t.percussion = true;
                    t.channel = 9;
                    t.strings = vec![0; 6];
                }
            });
            ui.end_row();
            if !t.percussion {
                ui.label("Instrumento");
                let prog_name = data::GM.get(t.program as usize).copied().unwrap_or("Unknown");
                egui::ComboBox::from_id_salt("prog").width(260.0).selected_text(format!("{:03} {}", t.program, prog_name)).show_ui(ui, |ui| {
                    for (i, n) in data::GM.iter().enumerate() {
                        ui.selectable_value(&mut t.program, i as u8, format!("{i:03} {n}"));
                    }
                });
                ui.end_row();
                ui.label("Afinación predefinida");
                let cur_low: Vec<u8> = t.strings.iter().rev().cloned().collect();
                let mut matches = data::TUNINGS.iter().filter(|preset| preset.1 == cur_low.as_slice());
                let cur_name = matches.clone().find(|preset| preset.2 == t.program)
                    .or_else(|| matches.next()).map(|preset| preset.0).unwrap_or("Personalizada");
                egui::ComboBox::from_id_salt("tun").width(260.0).selected_text(cur_name).show_ui(ui, |ui| {
                    for (name, p, prog) in data::TUNINGS {
                        if ui.selectable_label(false, format!("{name}  ({} cuerdas)", p.len())).clicked() {
                            t.strings = p.iter().rev().cloned().collect();
                            t.program = *prog;
                        }
                    }
                });
                ui.end_row();
                ui.label("Cuerdas");
                ui.horizontal(|ui| {
                    let mut n = t.strings.len() as i32;
                    if ui.add(egui::DragValue::new(&mut n).range(4..=7)).changed() {
                        let n = n as usize;
                        while t.strings.len() < n {
                            let low = *t.strings.last().unwrap_or(&40);
                            t.strings.push(low.saturating_sub(5));
                        }
                        t.strings.truncate(n);
                    }
                    for s in t.strings.iter_mut() {
                        let mut v = *s as i32;
                        ui.add(egui::DragValue::new(&mut v).range(0..=127).custom_formatter(|v, _| pitch_name(v as u8)));
                        *s = v as u8;
                    }
                });
                ui.end_row();
                ui.label("Trastes");
                let mut f = t.frets as i32;
                ui.add(egui::DragValue::new(&mut f).range(12..=36));
                t.frets = f as u8;
                ui.end_row();
                ui.label("Cejilla");
                let mut c = t.capo as i32;
                ui.add(egui::DragValue::new(&mut c).range(0..=24));
                t.capo = c as u8;
                ui.end_row();
            }
            ui.label("Color");
            let mut rgb = [t.color[0], t.color[1], t.color[2]];
            ui.color_edit_button_srgb(&mut rgb);
            t.color = rgb;
            ui.end_row();
            ui.label("Volumen / Panorama");
            ui.horizontal(|ui| {
                let mut v = t.volume as i32;
                ui.add(egui::Slider::new(&mut v, 0..=127));
                t.volume = v as u8;
                let mut p = t.pan as i32;
                ui.add(egui::Slider::new(&mut p, 0..=127).show_value(false));
                t.pan = p as u8;
            });
            ui.end_row();
            ui.label("Chorus / Reverb");
            ui.horizontal(|ui| {
                let mut c = t.chorus as i32;
                ui.add(egui::Slider::new(&mut c, 0..=127).text("Cho"));
                t.chorus = c as u8;
                let mut r = t.reverb as i32;
                ui.add(egui::Slider::new(&mut r, 0..=127).text("Rev"));
                t.reverb = r as u8;
            });
            ui.end_row();
        });
        let is_new = self.dlg_flag;
        ui.horizontal(|ui| {
            if ui.button("Aceptar").clicked() {
                let mut t = self.dlg_track.take().unwrap();
                t.measures.resize(self.song.headers.len(), Measure::default());
                if t.percussion {
                    t.channel = 9;
                }
                self.snapshot();
                let ti = if is_new {
                    self.song.tracks.push(t);
                    self.cur.track = self.song.tracks.len() - 1;
                    self.cur.track
                } else {
                    let ti = self.dlg_target.track.min(self.song.tracks.len().saturating_sub(1));
                    let old = self.song.tracks[ti].clone();
                    let ns = t.strings.len() as u8;
                    // keep notes on strings that still exist
                    t.measures = old.measures;
                    for m in &mut t.measures {
                        for v in &mut m.voices {
                            for b in v.iter_mut() {
                                b.notes.retain(|n| n.string <= ns);
                                b.rest = b.notes.is_empty();
                            }
                        }
                    }
                    self.song.tracks[ti] = t;
                    self.cur.track = ti;
                    ti
                };
                self.sync_live_mute();
                let ch = player::track_channel(&self.song, ti);
                let tr = &self.song.tracks[ti];
                if !tr.percussion {
                    self.audio.raw([0xC0 | ch, tr.program, 0]);
                }
                self.audio.raw([0xB0 | ch, 7, tr.volume]);
                self.audio.raw([0xB0 | ch, 10, tr.pan]);
                self.audio.raw([0xB0 | ch, 93, tr.chorus]);
                self.audio.raw([0xB0 | ch, 91, tr.reverb]);
                self.clamp_cursor();
                *close = true;
            }
            if ui.button("Cancelar").clicked() {
                *close = true;
            }
        });
    }

    fn audio_tools_dialog(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(510.0);
        ui.label("El editor y la reproducción funcionan por sí solos. Elige qué descargar para trabajar con grabaciones.");
        ui.label("Las descargas requieren internet, uv y FFmpeg. Con Homebrew puedes preparar los requisitos con brew install uv ffmpeg.");
        for (tool, detail) in [
            (transcribe::AudioTool::Demucs, "Separa una mezcla en seis instrumentos. La instalación también descarga el modelo."),
            (transcribe::AudioTool::BasicPitch, "Convierte una melodía en notas. Puedes usarlo solo con una grabación solista."),
        ] {
            ui.separator();
            ui.label(RichText::new(tool.name()).strong());
            ui.label(detail);
            let action = if tool.installed() { "Instalado · verificar o reparar" } else { "Descargar e instalar" };
            if ui.add_enabled(self.install_job.is_none() && !self.audio_import.busy, egui::Button::new(action)).clicked() {
                self.install_status = format!("Instalando {}… Puedes seguir usando el editor.", tool.name());
                self.install_job = Some(std::thread::spawn(move || tool.install()));
            }
        }
        if !self.install_status.is_empty() {
            ui.separator();
            ui.label(&self.install_status);
        }
    }

    fn audio_import_dialog(&mut self, ui: &mut egui::Ui, close: &mut bool) {
        if ui.button("Herramientas de audio opcionales…").clicked() {
            self.dialog = Dialog::AudioTools;
            return;
        }
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let fname = self
                .audio_import
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "(Ningún archivo elegido)".into());
            ui.label(RichText::new("Archivo:").strong());
            ui.label(RichText::new(fname).color(theme::AMBER));
            if ui.add_enabled(!self.audio_import.busy, egui::Button::new("Elegir audio…")).clicked() {
                let mut d = rfd::FileDialog::new()
                    .add_filter("Audio / Video", &["mp3", "wav", "flac", "m4a", "ogg", "aac", "aiff", "opus", "mp4", "mov"])
                    .add_filter("Todos", &["*"]);
                if let Some(dir) = dirs_hint() {
                    d = d.set_directory(dir);
                }
                if let Some(p) = d.pick_file() {
                    self.audio_import.path = Some(p);
                }
            }
        });

        ui.add_space(6.0);
        const STEM_META: [(&str, &str); 6] = [
            ("guitar", "Guitarra"),
            ("bass", "Bajo"),
            ("piano", "Piano / Teclados"),
            ("drums", "Batería"),
            ("vocals", "Voz / Melodía"),
            ("other", "Otros / Sintes"),
        ];
        ui.add_enabled_ui(!self.audio_import.busy, |ui| {
            ui.label(RichText::new("Tipo de grabación:").strong());
            ui.horizontal(|ui| {
                ui.radio_value(
                    &mut self.audio_import.skip_separation,
                    false,
                    "Mezcla completa (separar con Demucs)",
                );
                ui.radio_value(
                    &mut self.audio_import.skip_separation,
                    true,
                    "Instrumento solista (sin Demucs — máxima fidelidad)",
                );
            });
            ui.add_space(4.0);
            if self.audio_import.skip_separation {
                ui.label(RichText::new("Instrumento del archivo:").strong());
                let cur_idx = self.audio_import.stems.iter().position(|&b| b).unwrap_or(0);
                // Collapse any previously checked multi-stem selection to the single chosen instrument
                if self.audio_import.stems.iter().filter(|&&b| b).count() != 1 {
                    self.audio_import.stems = [false; 6];
                    self.audio_import.stems[cur_idx] = true;
                }
                ui.horizontal_wrapped(|ui| {
                    for (i, (_, label)) in STEM_META.iter().enumerate() {
                        if ui.radio(cur_idx == i, *label).clicked() {
                            self.audio_import.stems = [false; 6];
                            self.audio_import.stems[i] = true;
                        }
                    }
                });
                ui.label(
                    RichText::new("Ideal para solo piano (genera Mano Der. + Mano Izq.), solo guitarra o pistas aisladas.")
                        .size(10.5)
                        .color(theme::SIGNAL_GREEN),
                );
            } else {
                ui.label(RichText::new("Instrumentos a extraer:").strong());
                ui.horizontal_wrapped(|ui| {
                    for (i, (_, label)) in STEM_META.iter().enumerate() {
                        ui.checkbox(&mut self.audio_import.stems[i], *label);
                    }
                });
                let checked_cnt = self.audio_import.stems.iter().filter(|&&b| b).count();
                if checked_cnt == 1 {
                    ui.label(
                        RichText::new("Tip: si tu audio solo contiene un instrumento (ej. solo piano), cambia a 'Instrumento solista' para mucha mayor precisión.")
                            .size(10.5)
                            .color(theme::AMBER),
                    );
                }
            }
            ui.separator();

            egui::Grid::new("ai_opts").num_columns(2).spacing(vec2(10.0, 5.0)).show(ui, |ui| {
                ui.label("Destino:");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.audio_import.replace_song, true, "Nueva canción");
                    ui.radio_value(&mut self.audio_import.replace_song, false, "Añadir a esta canción");
                });
                ui.end_row();

                ui.label("Afinación guitarra:");
                egui::ComboBox::from_id_salt("ai_tun")
                    .width(210.0)
                    .selected_text(&self.audio_import.guitar_tuning)
                    .show_ui(ui, |ui| {
                        for name in [
                            "Guitar Standard Tuning",
                            "Guitar Dropped D Tuning",
                            "Guitar Tune down 1/2 step",
                            "Guitar Tune down 1 step",
                            "Guitar Dropped C Tuning",
                            "Guitar 7 strings",
                        ] {
                            ui.selectable_value(&mut self.audio_import.guitar_tuning, name.to_string(), name);
                        }
                    });
                ui.end_row();

                ui.label("Tempo (BPM):");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.audio_import.manual_bpm)
                            .range(0.0..=300.0)
                            .speed(1.0)
                            .custom_formatter(|v, _| if v <= 0.5 { "Auto".into() } else { format!("{v:.0}") }),
                    );
                    ui.label(RichText::new("(0 = automático)").size(10.5).color(theme::TEXT_MUTED));
                });
                ui.end_row();

                ui.label("Compás / Rejilla:");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("ai_ts")
                        .width(64.0)
                        .selected_text(format!("{}/{}", self.audio_import.time_sig_num, self.audio_import.time_sig_den))
                        .show_ui(ui, |ui| {
                            for (n, d) in [(4u8, 4u8), (3, 4), (6, 8), (5, 4), (7, 8)] {
                                if ui.selectable_label((self.audio_import.time_sig_num, self.audio_import.time_sig_den) == (n, d), format!("{n}/{d}")).clicked() {
                                    self.audio_import.time_sig_num = n;
                                    self.audio_import.time_sig_den = d;
                                }
                            }
                        });
                    ui.radio_value(&mut self.audio_import.grid_div, 8, "Corcheas (1/8)");
                    ui.radio_value(&mut self.audio_import.grid_div, 16, "Semicorcheas (1/16)");
                });
                ui.end_row();

                ui.label("Fragmento (seg):");
                ui.horizontal(|ui| {
                    ui.label("Desde");
                    ui.add(egui::DragValue::new(&mut self.audio_import.start_sec).range(0.0..=3600.0).speed(1.0));
                    ui.label("Duración");
                    ui.add(
                        egui::DragValue::new(&mut self.audio_import.duration_sec)
                            .range(0.0..=1800.0)
                            .speed(1.0)
                            .custom_formatter(|v, _| if v <= 0.5 { "Completa".into() } else { format!("{v:.0}s") }),
                    );
                    if ui.small_button("30s").clicked() {
                        self.audio_import.duration_sec = 30.0;
                    }
                    if ui.small_button("Toda").clicked() {
                        self.audio_import.duration_sec = 0.0;
                    }
                });
                ui.end_row();

                ui.label("Sensibilidad:");
                ui.add(egui::Slider::new(&mut self.audio_import.sensitivity, 0.15..=0.90).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
                ui.end_row();
            });
        });

        ui.add_space(8.0);
        if self.audio_import.busy {
            ui.add(
                egui::ProgressBar::new(self.audio_import.progress)
                    .fill(theme::CRIMSON)
                    .text(&self.audio_import.progress_msg)
                    .animate(true),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new("Procesando en segundo plano en tu Mac — la app sigue activa.").size(10.5).color(theme::TEXT_MUTED));
                if ui.button("Cancelar").clicked() {
                    if let Some(cancel) = self.audio_import.cancel.take() {
                        cancel.cancel();
                    }
                    self.audio_import.busy = false;
                    self.audio_import.rx = None;
                    self.audio_import.progress = 0.0;
                    self.audio_import.progress_msg.clear();
                    self.status = "Transcripción cancelada.".into();
                }
            });
        } else {
            let selected_stems: Vec<String> = STEM_META
                .iter()
                .enumerate()
                .filter(|(i, _)| self.audio_import.stems[*i])
                .map(|(_, (key, _))| key.to_string())
                .collect();
            let requirement = transcribe::audio_requirement(self.audio_import.skip_separation, &selected_stems);
            if let Some(message) = requirement { ui.label(message); }
            let can_start = self.audio_import.path.is_some() && !selected_stems.is_empty()
                && requirement.is_none() && self.install_job.is_none();
            ui.horizontal(|ui| {
                let start_btn = egui::Button::new(RichText::new("Transcribir ahora").strong().color(Color32::WHITE))
                    .fill(if can_start { theme::CRIMSON } else { theme::BG_CONTROL })
                    .stroke(egui::Stroke::new(1.0_f32, if can_start { theme::CRIMSON_GLOW } else { theme::BORDER_STEEL }));
                if ui.add_enabled(can_start, start_btn).clicked() {
                    let opts = transcribe::TranscribeOptions {
                        input_path: self.audio_import.path.clone().unwrap(),
                        stems: selected_stems,
                        skip_separation: self.audio_import.skip_separation,
                        start_sec: self.audio_import.start_sec,
                        duration_sec: self.audio_import.duration_sec,
                        manual_bpm: (self.audio_import.manual_bpm > 20.0).then_some(self.audio_import.manual_bpm),
                        time_sig_num: self.audio_import.time_sig_num,
                        time_sig_den: self.audio_import.time_sig_den,
                        grid_div: self.audio_import.grid_div,
                        sensitivity: self.audio_import.sensitivity,
                        guitar_tuning: self.audio_import.guitar_tuning.clone(),
                        replace_song: self.audio_import.replace_song,
                    };
                    self.audio_import.busy = true;
                    self.audio_import.progress = 0.02;
                    self.audio_import.progress_msg = "Iniciando motor de IA local...".into();
                    let (rx, cancel) = transcribe::spawn_transcribe(opts);
                    self.audio_import.rx = Some(rx);
                    self.audio_import.cancel = Some(cancel);
                }
                if ui.button("Cerrar").clicked() {
                    *close = true;
                }
            });
        }
    }
}

fn bend_points(kind: i32, v: i32) -> Vec<(i32, i32, bool)> {
    match kind {
        1 => vec![(0, 0, false), (10, v, false), (20, v, false), (30, 0, false), (60, 0, false)],
        2 => vec![(0, v, false), (60, v, false)],
        3 => vec![(0, v, false), (20, v, false), (40, 0, false), (60, 0, false)],
        _ => vec![(0, 0, false), (15, v, false), (60, v, false)],
    }
}

const HELP: &str = "Escritura
  0-9            traste (dos dígitos rápidos = traste 10-35)
  ← →            tiempo anterior / siguiente
  ↑ ↓            cuerda arriba / abajo
  ⌥↑ ⌥↓          mover la nota a otra cuerda
  ⌘← ⌘→          compás anterior / siguiente
  ⇞ ⇟            pista anterior / siguiente
  Tab            cambiar de voz (1 / 2)
  + / -          duración más corta / más larga
  .              puntillo        U  tresillo
  R              silencio        L  ligar nota
  X              nota muerta     G  nota fantasma
  ⌫              borrar nota     ⇧⌫ borrar tiempo
  ⇧I             insertar tiempo
Efectos
  H hammer/pull   S slide   B bend   V vibrato
  P palm mute     I dejar sonar   N armónico
  A acento        T tapping
Reproducción
  Espacio        tocar / parar desde el compás actual
Archivo
  ⌘N nuevo   ⌘O abrir   ⌘S guardar   ⌘Z deshacer   ⌘C/⌘X/⌘V copiar/cortar/pegar compases";

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames += 1;
        self.poll_ipc();
        self.poll_transcribe();
        if self.install_job.as_ref().is_some_and(|job| job.is_finished()) {
            let result = self.install_job.take().unwrap().join();
            self.install_status = match result {
                Ok(Ok(())) => "Instalación completada y verificada.".into(),
                Ok(Err(message)) => message,
                Err(_) => "La instalación se interrumpió. Puedes reintentar.".into(),
            };
            self.status = self.install_status.lines().next().unwrap_or_default().into();
        }
        if self.install_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(350));
        }
        // files dropped on the window (tabs or audio!)
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(p) = dropped.into_iter().next() {
            if transcribe::is_audio_path(&p) {
                self.audio_import.path = Some(p);
                self.dialog = Dialog::AudioImport;
            } else {
                self.request_action(PendingAction::OpenPath(p), Some(ctx));
            }
        }
        self.tick_playback();
        self.auto_backup();
        self.keyboard(ctx);
        let title = format!("{}{} — CUERDAS", if self.dirty { "• " } else { "" }, self.path.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| if self.song.title.is_empty() { "Sin título".into() } else { self.song.title.clone() }));
        if self.frames % 30 == 1 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }

        // Top 2px crimson forge accent bar
        egui::TopBottomPanel::top("accent_stripe")
            .exact_height(2.5)
            .frame(egui::Frame::none().fill(theme::CRIMSON))
            .show(ctx, |_| {});
        egui::TopBottomPanel::top("menu")
            .frame(egui::Frame::none().fill(theme::BG_PANEL).inner_margin(egui::Margin::symmetric(8.0, 4.0)))
            .show(ctx, |ui| self.menus(ui, ctx));
        egui::TopBottomPanel::top("tools")
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_ELEVATED)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_STEEL))
                    .inner_margin(egui::Margin::symmetric(8.0, 6.0)),
            )
            .show(ctx, |ui| {
                self.toolbar(ui);
                ui.add_space(4.0);
                self.transport(ui);
            });
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_VOID)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_STEEL))
                    .inner_margin(egui::Margin::symmetric(10.0, 4.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let t = self.track();
                    let s = self.cur.string;
                    let info = self.beat().and_then(|b| b.note(s)).map(|n| format!("{}  (cuerda {}, traste {})", pitch_name(player::sounding_pitch(t, n)), n.string, n.fret)).unwrap_or_default();
                    ui.label(RichText::new(&self.status).size(11.0).color(theme::TEXT_SECONDARY));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mcp_txt = if self.ipc.is_some() { "● MCP: LIVE" } else { "○ MCP: OFF" };
                        let mcp_col = if self.ipc.is_some() { theme::SIGNAL_GREEN } else { theme::TEXT_MUTED };
                        if ui.add(egui::Label::new(RichText::new(mcp_txt).size(11.0).strong().color(mcp_col)).sense(Sense::click())).on_hover_text("Ver configuración MCP para IA").clicked() {
                            self.dialog = Dialog::Mcp;
                        }
                        ui.separator();
                        ui.label(RichText::new(format!("Banco: {}", self.audio.bank_display_name())).size(11.0).color(theme::AMBER));
                        if !info.is_empty() {
                            ui.separator();
                            ui.label(RichText::new(info).size(11.0).monospace().color(theme::TEXT_PRIMARY));
                        }
                    });
                });
            });
        let tracks_min_h = match (self.show_fretboard, self.show_piano) {
            (true, true) => 96.0,
            (true, false) | (false, true) => 136.0,
            (false, false) => 195.0,
        };
        egui::TopBottomPanel::bottom("tracks_mixer")
            .resizable(true)
            .min_height(tracks_min_h)
            .default_height(tracks_min_h)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_STEEL))
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
            )
            .show(ctx, |ui| {
                self.tracks_panel(ui);
            });
        egui::TopBottomPanel::bottom("instruments_dock")
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_ELEVATED)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_STEEL))
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
            )
            .show(ctx, |ui| {
                self.instrument_bar(ui);
                if self.show_fretboard {
                    ui.add_space(4.0);
                    self.fretboard(ui);
                }
                if self.show_piano {
                    ui.add_space(4.0);
                    self.piano(ui);
                }
            });
        let pal = if self.dark_paper { theme::ScorePalette::midnight_dark() } else { theme::ScorePalette::studio_light() };
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::BG_VOID)).show(ctx, |ui| {
            let width = ui.available_width();
            let page_w = (width - 36.0).clamp(400.0, 1400.0);
            let scroll = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("page");
            scroll.show(ui, |ui| {
                let x0 = ui.min_rect().left() + (width - page_w) / 2.0;
                let top = ui.min_rect().top() + 14.0;
                let opts = view::ViewOpts { zoom: self.zoom, notation: self.notation, tab: self.tab, multitrack: self.multitrack, width: page_w, palette: pal };
                // background page (height from last frame estimate)
                let est_h = ui.data(|d| d.get_temp::<f32>(egui::Id::new("page_h"))).unwrap_or(1200.0);
                let page = egui::Rect::from_min_size(pos2(x0, top), vec2(page_w, est_h));
                let (resp_rect, resp) = ui.allocate_exact_size(vec2(width, est_h + 28.0), Sense::click());
                let _ = resp_rect;
                let painter = ui.painter().clone();
                painter.rect_filled(page.translate(vec2(5.0, 6.0)), 6.0, pal.paper_shadow);
                painter.rect_filled(page, 6.0, pal.paper);
                painter.rect_stroke(page, 6.0, egui::Stroke::new(1.0_f32, pal.paper_border));
                let out = view::draw(&painter, &self.song, &self.cur, if self.playing { self.play_pos } else { None }, &opts, pos2(x0, top), self.music_font);
                let new_h = out.height.max(400.0);
                ui.data_mut(|d| d.insert_temp(egui::Id::new("page_h"), new_h));
                if (new_h - est_h).abs() > 1.0 {
                    ctx.request_repaint();
                }
                // selection overlay
                if let Some(e) = self.sel_end {
                    let (a, b) = (self.cur.measure.min(e), self.cur.measure.max(e));
                    for (mi, r) in &out.measure_rects {
                        if *mi >= a && *mi <= b {
                            painter.rect_filled(*r, 2.0, pal.selection_fill);
                        }
                    }
                }
                if resp.clicked() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let shift = ui.input(|i| i.modifiers.shift);
                        let hit = out
                            .hits
                            .iter()
                            .find(|h| h.voice == self.cur.voice && h.rect.contains(p))
                            .or_else(|| out.hits.iter().find(|h| h.rect.contains(p)));
                        if let Some(h) = hit {
                            if shift {
                                self.sel_end = Some(h.measure);
                            } else {
                                self.sel_end = None;
                                self.cur.track = h.track;
                                self.cur.measure = h.measure;
                                self.cur.voice = h.voice;
                                self.cur.beat = h.beat;
                                if h.tab_top > 0.0 && p.y >= h.tab_top - h.gap / 2.0 {
                                    let s = ((p.y - h.tab_top) / h.gap + 0.5).floor().clamp(0.0, h.nstr.max(1) as f32 - 1.0);
                                    self.cur.string = s as u8 + 1;
                                }
                                if let Some(b) = self.beat() {
                                    self.dur = b.dur;
                                }
                                self.pending_digit = None;
                                self.preview_beat();
                            }
                        }
                    }
                }
                self.hits = out.hits;
                if self.scroll_to_cursor {
                    if let Some(r) = if self.playing { out.play_rect.or(out.cursor_rect) } else { out.cursor_rect } {
                        ui.scroll_to_rect(r.expand(45.0), Some(egui::Align::Center));
                        self.scroll_to_cursor = false;
                    }
                }
            });
        });
        self.dialogs(ctx);

        if let Some((_, t)) = self.pending_digit {
            let elapsed = t.elapsed().as_millis();
            if elapsed >= 900 {
                self.pending_digit = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis((900 - elapsed) as u64));
            }
        }
        if self.playing || self.shot.is_some() || self.audio_import.busy {
            ctx.request_repaint();
        }
        // ------------------------------------------------ screenshot mode
        if let Some(path) = self.shot.clone() {
            ctx.request_repaint();
            if self.frames >= 120 && !self.shot_requested {
                self.shot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
            let shots: Vec<std::sync::Arc<egui::ColorImage>> = ctx.input(|i| {
                i.raw
                    .events
                    .iter()
                    .filter_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None })
                    .collect()
            });
            if let Some(img) = shots.first() {
                save_png(&path, img);
                std::process::exit(0);
            }
            if self.frames > 1200 {
                eprintln!("screenshot timed out");
                std::process::exit(2);
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && self.shot.is_none() && !self.confirm_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.request_action(PendingAction::Quit, Some(ctx));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop();
        if let Some(cancel) = self.audio_import.cancel.take() {
            cancel.cancel();
        }
    }
}

fn save_png(path: &std::path::Path, img: &egui::ColorImage) {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let Ok(f) = std::fs::File::create(path) else { return };
    let w = std::io::BufWriter::new(f);
    let mut enc = png::Encoder::new(w, img.size[0] as u32, img.size[1] as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().unwrap();
    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    let _ = wr.write_image_data(&bytes);
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--version") {
        println!("Cuerdas {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.get(1).is_some_and(|a| a == "--help" || a == "-h") {
        println!("Uso: cuerdas [partitura] | --mcp | --check ARCHIVOS… | --dump ARCHIVO [rt] | --screenshot PNG | --version");
        return Ok(());
    }
    if args.iter().any(|a| a == "--mcp") {
        if let Err(e) = mcp::run_stdio() {
            eprintln!("cuerdas --mcp error: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let mut shot = None;
    let mut open = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--screenshot" && i + 1 < args.len() {
            shot = Some(PathBuf::from(&args[i + 1]));
            i += 2;
            continue;
        }
        if args[i] == "--check" && i + 1 < args.len() {
            // headless: parse files and report (used for testing against real files)
            let mut ok = 0;
            let mut bad = 0;
            for p in &args[i + 1..] {
                match load_file(std::path::Path::new(p)) {
                    Ok(s) => {
                        let notes: usize = s.tracks.iter().map(|t| t.measures.iter().map(|m| m.voices.iter().map(|v| v.iter().map(|b| b.notes.len()).sum::<usize>()).sum::<usize>()).sum::<usize>()).sum();
                        let rt = gp::read(&gp::write_gp5(&s)).map(|s2| s2.tracks.len() == s.tracks.len() && s2.headers.len() == s.headers.len()).unwrap_or(false);
                        if rt { ok += 1; } else { bad += 1; }
                        println!("{}  {} | {} pistas, {} compases, {} notas, tempo {} | regrabado {}", if rt { "OK" } else { "ERR" }, p, s.tracks.len(), s.headers.len(), notes, s.tempo, if rt { "ok" } else { "FALLA" });
                    }
                    Err(e) => {
                        bad += 1;
                        println!("ERR {} | {}", p, e);
                    }
                }
            }
            println!("total ok {ok}, errores {bad}");
            if bad > 0 { std::process::exit(1); }
            return Ok(());
        }
        if args[i] == "--dump" && i + 1 < args.len() {
            let result = load_file(std::path::Path::new(&args[i + 1])).and_then(|s| {
                if args.get(i + 2).is_some_and(|x| x == "rt") { gp::read(&gp::write_gp5(&s)) } else { Ok(s) }
            });
            let s = result.unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
            print!("{}", dump(&s));
            return Ok(());
        }
        if args[i].starts_with("--") {
            eprintln!("Opción desconocida o incompleta: {}. Consulta --help.", args[i]);
            std::process::exit(2);
        }
        open = Some(PathBuf::from(&args[i]));
        i += 1;
    }
    let mut vb = egui::ViewportBuilder::default()
        .with_title("CUERDAS")
        .with_icon(theme::app_icon())
        .with_inner_size([1340.0, 860.0])
        .with_min_inner_size([860.0, 560.0])
        .with_drag_and_drop(true);
    if shot.is_some() {
        vb = vb.with_active(false);
        #[cfg(target_os = "windows")]
        {
            vb = vb.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    let mut options = eframe::NativeOptions { viewport: vb, ..Default::default() };
    if shot.is_some() {
        options.run_and_return = false;
        #[cfg(target_os = "macos")]
        {
            options.event_loop_builder = Some(Box::new(|b| {
                use winit::platform::macos::EventLoopBuilderExtMacOS;
                b.with_activate_ignoring_other_apps(false);
            }));
        }
    }
    eframe::run_native("CUERDAS", options, Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, shot, open)))))
}

#[allow(dead_code)]
pub fn dump(s: &Song) -> String {
    let mut o = String::new();
    for (ti, t) in s.tracks.iter().enumerate() {
        for (mi, m) in t.measures.iter().enumerate() {
            for (vi, v) in m.voices.iter().enumerate() {
                for b in v {
                    let ns: Vec<String> = b.notes.iter().map(|n| format!("{}:{}", n.string, n.fret)).collect();
                    o.push_str(&format!("{ti} {mi} {vi} {} {} {} [{}]\n", b.dur.value, b.dur.dotted as u8, b.dur.tuplet.0, ns.join(",")));
                }
            }
        }
    }
    o
}

#[cfg(test)]
mod menu_tests {
    use super::*;

    fn frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1340.0, 860.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::TopBottomPanel::top("menú").show(ctx, |ui| app.menus(ui, ctx));
            app.dialogs(ctx);
        })
    }

    fn click_text(app: &mut App, ctx: &egui::Context, text: &str) -> egui::FullOutput {
        let _ = frame(app, ctx, vec![]);
        let output = frame(app, ctx, vec![]);
        let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
            _ => None,
        }).unwrap_or_else(|| panic!("Control ausente: {text}"));
        let button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        };
        let _ = frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(app, ctx, vec![button(false)])
    }

    #[test]
    fn menu_opens_downloads_and_copies_stdio_instructions() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Some(PathBuf::from("test.png")), None);
        click_text(&mut app, &ctx, "Asistente");
        click_text(&mut app, &ctx, "Herramientas de audio opcionales…");
        assert!(app.dialog == Dialog::AudioTools);
        let tools = frame(&mut app, &ctx, vec![]);
        for label in ["Demucs", "Basic Pitch de Spotify"] {
            assert!(tools.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)));
        }
        assert!(app.install_job.is_none());
        app.dialog = Dialog::None;
        click_text(&mut app, &ctx, "Ayuda");
        click_text(&mut app, &ctx, "Conectar mi agente (MCP)…");
        let copied = click_text(&mut app, &ctx, "Copiar configuración JSON").platform_output.copied_text;
        let cfg: serde_json::Value = serde_json::from_str(&copied).unwrap();
        let server = &cfg["mcpServers"]["cuerdas"];
        assert_eq!(server["args"], serde_json::json!(["--mcp"]));
        assert_eq!(server["command"], std::env::current_exe().unwrap().to_str().unwrap());
        let prompt = click_text(&mut app, &ctx, "Copiar instrucción para mi agente").platform_output.copied_text;
        assert!(prompt.contains("get_song_overview") && prompt.contains("--mcp"));
    }

    #[test]
    fn mcp_replacement_preserves_unsaved_gui_changes() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Some(PathBuf::from("test.png")), None);
        let original_title = app.song.title.clone();
        app.snapshot();
        for op in ["open_file", "new_song"] {
            let result = ipc::dispatch_action(&mut app, op, &serde_json::json!({"path": "inexistente.gp5"}));
            assert!(result.error.unwrap().contains("sin guardar"));
        }
        assert_eq!(app.song.title, original_title);
        assert!(app.dirty);
        assert_eq!(app.undo.len(), 1);
    }
}
