//! Sound output through macOS AudioToolbox (DLS MusicDevice by default, or AUMIDISynth
//! when loading a custom .sf2 / .dls SoundFont such as SNES / classic GM banks).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const K_AUDIO_UNIT_SCOPE_GLOBAL: u32 = 0;
    const K_MUSIC_DEVICE_PROPERTY_SOUND_BANK_URL: u32 = 1100;
    const K_AU_MIDI_SYNTH_PROPERTY_ENABLE_PRELOAD: u32 = 4119;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Desc {
        pub ty: u32,
        pub sub: u32,
        pub manu: u32,
        pub flags: u32,
        pub mask: u32,
    }
    pub type AUGraph = *mut c_void;
    pub type AudioUnit = *mut c_void;

    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        pub fn NewAUGraph(g: *mut AUGraph) -> i32;
        pub fn AUGraphAddNode(g: AUGraph, d: *const Desc, node: *mut i32) -> i32;
        pub fn AUGraphOpen(g: AUGraph) -> i32;
        pub fn AUGraphConnectNodeInput(g: AUGraph, src: i32, so: u32, dst: i32, di: u32) -> i32;
        pub fn AUGraphNodeInfo(g: AUGraph, node: i32, d: *mut Desc, unit: *mut AudioUnit) -> i32;
        pub fn AUGraphInitialize(g: AUGraph) -> i32;
        pub fn AUGraphStart(g: AUGraph) -> i32;
        pub fn AUGraphStop(g: AUGraph) -> i32;
        pub fn AUGraphUninitialize(g: AUGraph) -> i32;
        pub fn AUGraphClose(g: AUGraph) -> i32;
        pub fn DisposeAUGraph(g: AUGraph) -> i32;
        pub fn AudioUnitSetProperty(
            unit: AudioUnit,
            in_id: u32,
            in_scope: u32,
            in_element: u32,
            in_data: *const c_void,
            in_data_size: u32,
        ) -> i32;
        pub fn MusicDeviceMIDIEvent(unit: AudioUnit, st: u32, d1: u32, d2: u32, off: u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            buf_len: isize,
            is_directory: u8,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    pub const fn fourcc(s: &[u8; 4]) -> u32 {
        ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | s[3] as u32
    }

    pub struct Synth {
        graph: AUGraph,
        unit: AudioUnit,
        is_midi_synth: bool,
    }
    unsafe impl Send for Synth {}

    impl Drop for Synth {
        fn drop(&mut self) {
            unsafe {
                if !self.graph.is_null() {
                    AUGraphStop(self.graph);
                    AUGraphUninitialize(self.graph);
                    AUGraphClose(self.graph);
                    DisposeAUGraph(self.graph);
                    self.graph = std::ptr::null_mut();
                }
            }
        }
    }

    impl Synth {
        pub fn new(bank: Option<&Path>) -> Result<Synth, String> {
            unsafe {
                let mut g: AUGraph = std::ptr::null_mut();
                let st = NewAUGraph(&mut g);
                if st != 0 {
                    return Err(format!("NewAUGraph error ({st})"));
                }
                let use_midi_synth = bank.is_some();
                let synth_desc = Desc {
                    ty: fourcc(b"aumu"),
                    sub: if use_midi_synth { fourcc(b"msyn") } else { fourcc(b"dls ") },
                    manu: fourcc(b"appl"),
                    flags: 0,
                    mask: 0,
                };
                let out_desc = Desc {
                    ty: fourcc(b"auou"),
                    sub: fourcc(b"def "),
                    manu: fourcc(b"appl"),
                    flags: 0,
                    mask: 0,
                };
                let (mut sn, mut on) = (0i32, 0i32);
                if AUGraphAddNode(g, &synth_desc, &mut sn) != 0 || AUGraphAddNode(g, &out_desc, &mut on) != 0 {
                    DisposeAUGraph(g);
                    return Err("No se pudieron crear nodos de audio.".into());
                }
                if AUGraphOpen(g) != 0 {
                    DisposeAUGraph(g);
                    return Err("No se pudo abrir el grafo de audio.".into());
                }
                if AUGraphConnectNodeInput(g, sn, 0, on, 0) != 0 {
                    AUGraphClose(g);
                    DisposeAUGraph(g);
                    return Err("No se pudo conectar la salida de audio.".into());
                }
                let mut unit: AudioUnit = std::ptr::null_mut();
                if AUGraphNodeInfo(g, sn, std::ptr::null_mut(), &mut unit) != 0 || unit.is_null() {
                    AUGraphClose(g);
                    DisposeAUGraph(g);
                    return Err("No se pudo obtener el sintetizador.".into());
                }
                if let Some(path) = bank {
                    if !path.exists() {
                        AUGraphClose(g);
                        DisposeAUGraph(g);
                        return Err(format!("No existe el SoundFont: {}", path.display()));
                    }
                    let bytes = path.as_os_str().as_bytes();
                    let url = CFURLCreateFromFileSystemRepresentation(
                        std::ptr::null(),
                        bytes.as_ptr(),
                        bytes.len() as isize,
                        0,
                    );
                    if url.is_null() {
                        AUGraphClose(g);
                        DisposeAUGraph(g);
                        return Err("Ruta de SoundFont inválida.".into());
                    }
                    let err = AudioUnitSetProperty(
                        unit,
                        K_MUSIC_DEVICE_PROPERTY_SOUND_BANK_URL,
                        K_AUDIO_UNIT_SCOPE_GLOBAL,
                        0,
                        (&url as *const *const c_void) as *const c_void,
                        std::mem::size_of::<*const c_void>() as u32,
                    );
                    CFRelease(url);
                    if err != 0 {
                        AUGraphClose(g);
                        DisposeAUGraph(g);
                        return Err(format!("No se pudo cargar el SoundFont (código {err})."));
                    }
                }
                let init_err = AUGraphInitialize(g);
                if init_err != 0 {
                    AUGraphClose(g);
                    DisposeAUGraph(g);
                    return Err(format!("Error al inicializar audio ({init_err})."));
                }
                let start_err = AUGraphStart(g);
                if start_err != 0 {
                    AUGraphUninitialize(g);
                    AUGraphClose(g);
                    DisposeAUGraph(g);
                    return Err(format!("Error al arrancar audio ({start_err})."));
                }
                Ok(Synth { graph: g, unit, is_midi_synth: use_midi_synth })
            }
        }

        pub fn set_preload(&self, enabled: bool) {
            if !self.is_midi_synth {
                return;
            }
            let val: u32 = if enabled { 1 } else { 0 };
            unsafe {
                AudioUnitSetProperty(
                    self.unit,
                    K_AU_MIDI_SYNTH_PROPERTY_ENABLE_PRELOAD,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    (&val as *const u32) as *const c_void,
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }

        pub fn send(&self, st: u8, d1: u8, d2: u8) {
            unsafe {
                MusicDeviceMIDIEvent(self.unit, st as u32, d1 as u32, d2 as u32, 0);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    use std::path::Path;
    pub struct Synth;
    impl Synth {
        pub fn new(_bank: Option<&Path>) -> Result<Synth, String> {
            Err("Salida de audio solo implementada en macOS.".into())
        }
        pub fn set_preload(&self, _enabled: bool) {}
        pub fn send(&self, _st: u8, _d1: u8, _d2: u8) {}
    }
}

/// Directory where users can drop custom .sf2 / .dls SoundFonts (e.g. SNES banks).
pub fn user_soundfonts_dir() -> Option<PathBuf> {
    Some(crate::data_dir()?.join("SoundFonts"))
}

fn config_path() -> Option<PathBuf> {
    Some(crate::data_dir()?.join("config.json"))
}

pub fn load_saved_soundbank() -> Option<PathBuf> {
    let path = config_path()?;
    let data = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&data).ok()?;
    let p = PathBuf::from(v.get("soundbank")?.as_str()?);
    p.exists().then_some(p)
}

pub fn save_soundbank_pref(bank: Option<&Path>) {
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut obj = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    match bank {
        Some(p) => {
            obj.insert("soundbank".into(), serde_json::Value::String(p.to_string_lossy().to_string()));
        }
        None => {
            obj.remove("soundbank");
        }
    }
    if let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(obj)) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// Scan standard macOS SoundFont locations for .sf2 and .dls files.
pub fn discover_soundfonts() -> Vec<PathBuf> {
    let mut dirs = vec![];
    if let Some(d) = user_soundfonts_dir() {
        dirs.push(d);
    }
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join("Library/Audio/Sounds/Banks"));
    }
    dirs.push(PathBuf::from("/Library/Audio/Sounds/Banks"));

    let mut found = vec![];
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                    if ext == "sf2" || ext == "dls" {
                        found.push(p);
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| {
        a.file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .cmp(&b.file_name().map(|s| s.to_string_lossy().to_lowercase()))
    });
    found.dedup();
    found
}

#[derive(Clone, Copy, Debug)]
pub struct Ev {
    pub t: f64,
    pub msg: [u8; 3],
    /// Track index (>= 0) or -1 for global/metronome events.
    pub track: i16,
}

pub enum Cmd {
    Play(Vec<Ev>),
    Stop,
    Raw([u8; 3]),
    /// Per-track (is_muted, midi_channel) state for real-time mute/solo during playback.
    SetTrackMute(Vec<(bool, u8)>),
    Preview(Vec<[u8; 3]>, Vec<[u8; 3]>, u64),
    LoadBank(Option<PathBuf>, Sender<Result<(), String>>),
    Shutdown,
}

pub struct Audio {
    tx: Sender<Cmd>,
    pub ok: bool,
    pub soundbank: Option<PathBuf>,
    play_started: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Audio {
    pub fn new(enabled: bool, initial_bank: Option<PathBuf>) -> Audio {
        let (tx, rx) = channel::<Cmd>();
        let (oktx, okrx) = channel::<(bool, Option<PathBuf>)>();
        let play_started = std::sync::Arc::new(std::sync::Mutex::new(None));
        let play_started_bg = std::sync::Arc::clone(&play_started);
        let bank_clone = initial_bank.clone();
        let handle = thread::spawn(move || {
            let (synth, loaded_bank) = if enabled {
                match bank_clone.as_deref() {
                    Some(p) => match sys::Synth::new(Some(p)) {
                        Ok(s) => (Some(s), Some(p.to_path_buf())),
                        Err(_) => (sys::Synth::new(None).ok(), None),
                    },
                    None => (sys::Synth::new(None).ok(), None),
                }
            } else {
                (None, None)
            };
            let _ = oktx.send((synth.is_some(), loaded_bank));
            run(synth, rx, play_started_bg);
        });
        let (ok, soundbank) = okrx.recv_timeout(Duration::from_secs(10)).unwrap_or((false, None));
        Audio { tx, ok, soundbank, play_started, handle: Some(handle) }
    }

    pub fn play(&self, evs: Vec<Ev>) {
        if let Ok(mut g) = self.play_started.lock() {
            *g = None;
        }
        let _ = self.tx.send(Cmd::Play(evs));
    }

    /// Elapsed playback seconds measured from the exact moment audio started (after SoundFont preload).
    /// Returns `None` while still preloading or stopped.
    pub fn play_elapsed(&self) -> Option<f64> {
        self.play_started
            .lock()
            .ok()
            .and_then(|g| g.map(|inst| inst.elapsed().as_secs_f64()))
    }

    pub fn stop(&self) {
        if let Ok(mut g) = self.play_started.lock() {
            *g = None;
        }
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn raw(&self, m: [u8; 3]) {
        let _ = self.tx.send(Cmd::Raw(m));
    }

    pub fn set_track_mute(&self, state: Vec<(bool, u8)>) {
        let _ = self.tx.send(Cmd::SetTrackMute(state));
    }

    /// Sound a set of notes for a short time (used while editing).
    pub fn preview(&self, on: Vec<[u8; 3]>, off: Vec<[u8; 3]>, ms: u64) {
        let _ = self.tx.send(Cmd::Preview(on, off, ms));
    }

    /// Switch SoundFont live (None = macOS built-in Apple DLS General MIDI).
    pub fn load_bank(&mut self, bank: Option<PathBuf>) -> Result<(), String> {
        if let Ok(mut g) = self.play_started.lock() {
            *g = None;
        }
        let (rtx, rrx) = channel();
        let _ = self.tx.send(Cmd::LoadBank(bank.clone(), rtx));
        match rrx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(())) => {
                self.ok = true;
                self.soundbank = bank;
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err("Tiempo de espera agotado al cargar el SoundFont.".into()),
        }
    }

    pub fn bank_display_name(&self) -> String {
        match &self.soundbank {
            Some(p) => p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string()),
            None => "Apple General MIDI".into(),
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn safe_dur(secs: f64) -> Duration {
    if secs.is_finite() && secs > 0.0 {
        Duration::from_secs_f64(secs.min(86_400.0))
    } else {
        Duration::ZERO
    }
}

fn all_off(s: &Option<sys::Synth>) {
    if let Some(s) = s {
        for ch in 0..16u8 {
            s.send(0xB0 | ch, 123, 0); // all notes off
            s.send(0xB0 | ch, 120, 0); // all sound off
            s.send(0xB0 | ch, 64, 0);  // sustain pedal off
            s.send(0xB0 | ch, 1, 0);   // modulation reset
            s.send(0xB0 | ch, 11, 127); // expression reset
            s.send(0xB0 | ch, 7, 104); // default volume
            s.send(0xB0 | ch, 10, 64); // center pan
            s.send(0xB0 | ch, 91, 0);  // reverb reset
            s.send(0xB0 | ch, 93, 0);  // chorus reset
            s.send(0xB0 | ch, 101, 127); // RPN null MSB
            s.send(0xB0 | ch, 100, 127); // RPN null LSB
            s.send(0xE0 | ch, 0, 64);  // pitch bend center
        }
    }
}

fn run(
    mut synth: Option<sys::Synth>,
    rx: Receiver<Cmd>,
    play_started: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
) {
    let mut evs: Vec<Ev> = vec![];
    let mut idx = 0usize;
    let mut start = Instant::now();
    let mut pending_off: Vec<(Instant, [u8; 3])> = vec![];
    let mut track_mute: Vec<(bool, u8)> = vec![];
    let mut active_notes: Vec<(i16, u8, u8)> = vec![]; // (track, ch, pitch)

    loop {
        let wait = if idx < evs.len() {
            let due = start + safe_dur(evs[idx].t);
            due.saturating_duration_since(Instant::now()).min(Duration::from_millis(4))
        } else if !pending_off.is_empty() {
            Duration::from_millis(5)
        } else {
            Duration::from_millis(50)
        };
        match rx.recv_timeout(wait) {
            Ok(Cmd::Play(e)) => {
                pending_off.clear();
                active_notes.clear();
                all_off(&synth);
                // Preload programs (and bank selects) on AUMIDISynth so custom SoundFonts don't drop the first beat.
                if let Some(s) = &synth {
                    s.set_preload(true);
                    for ev in &e {
                        if ev.t > 0.001 {
                            break;
                        }
                        let st = ev.msg[0] & 0xF0;
                        if st == 0xC0 || (st == 0xB0 && (ev.msg[1] == 0 || ev.msg[1] == 32)) {
                            s.send(ev.msg[0], ev.msg[1], ev.msg[2]);
                        }
                    }
                    s.set_preload(false);
                }
                evs = e;
                idx = 0;
                start = Instant::now();
                if let Ok(mut g) = play_started.lock() {
                    *g = Some(start);
                }
            }
            Ok(Cmd::Stop) => {
                evs.clear();
                idx = 0;
                pending_off.clear();
                active_notes.clear();
                all_off(&synth);
                if let Ok(mut g) = play_started.lock() {
                    *g = None;
                }
            }
            Ok(Cmd::Raw(m)) => {
                if let Some(s) = &synth {
                    if m[0] & 0xF0 == 0xC0 {
                        s.set_preload(true);
                        s.send(m[0], m[1], m[2]);
                        s.set_preload(false);
                    } else {
                        s.send(m[0], m[1], m[2]);
                    }
                }
            }
            Ok(Cmd::SetTrackMute(new_state)) => {
                if let Some(s) = &synth {
                    for (i, &(is_muted, _ch)) in new_state.iter().enumerate() {
                        let was_muted = track_mute.get(i).map(|x| x.0).unwrap_or(false);
                        if is_muted && !was_muted {
                            let tr_i = i as i16;
                            // Release only notes sounding for this newly muted track (preserving metronome & shared channels)
                            let mut to_release: Vec<(u8, u8)> = vec![];
                            active_notes.retain(|&(tr, ch, pitch)| {
                                if tr == tr_i {
                                    to_release.push((ch, pitch));
                                    false
                                } else {
                                    true
                                }
                            });
                            for (ch, pitch) in to_release {
                                let held_elsewhere = active_notes.iter().any(|&(_, c, p)| c == ch && p == pitch);
                                if !held_elsewhere {
                                    s.send(0x80 | (ch & 0x0F), pitch, 0);
                                }
                            }
                        }
                    }
                }
                track_mute = new_state;
            }
            Ok(Cmd::Preview(on, off, ms)) => {
                if let Some(s) = &synth {
                    let has_prog = on.iter().any(|m| m[0] & 0xF0 == 0xC0);
                    if has_prog {
                        s.set_preload(true);
                        for m in &on {
                            let st = m[0] & 0xF0;
                            if st == 0xC0 || (st == 0xB0 && (m[1] == 0 || m[1] == 32)) {
                                s.send(m[0], m[1], m[2]);
                            }
                        }
                        s.set_preload(false);
                    }
                    for m in on {
                        s.send(m[0], m[1], m[2]);
                    }
                }
                let at = Instant::now() + Duration::from_millis(ms);
                for m in off {
                    let ch = m[0] & 0x0F;
                    let pitch = m[1];
                    pending_off.retain(|(_, om)| !((om[0] & 0x0F) == ch && om[1] == pitch));
                    pending_off.push((at, m));
                }
            }
            Ok(Cmd::LoadBank(bank, reply)) => {
                evs.clear();
                idx = 0;
                pending_off.clear();
                active_notes.clear();
                all_off(&synth);
                if let Ok(mut g) = play_started.lock() {
                    *g = None;
                }
                match sys::Synth::new(bank.as_deref()) {
                    Ok(new_synth) => {
                        synth = Some(new_synth);
                        let _ = reply.send(Ok(()));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            Ok(Cmd::Shutdown) => {
                all_off(&synth);
                return;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => {
                all_off(&synth);
                return;
            }
        }
        let now = Instant::now();
        while idx < evs.len() && start + safe_dur(evs[idx].t) <= now {
            if let Some(s) = &synth {
                let ev = evs[idx];
                let m = ev.msg;
                let status_hi = m[0] & 0xF0;
                let ch = m[0] & 0x0F;
                let muted = ev.track >= 0 && track_mute.get(ev.track as usize).map(|x| x.0).unwrap_or(false);
                if muted {
                    // Check if another unmuted track (or metronome on ch 9) shares this MIDI channel
                    let shared_active = ch == 9
                        || track_mute
                            .iter()
                            .enumerate()
                            .any(|(ti, &(tm, tc))| ti as i16 != ev.track && !tm && (tc & 0x0F) == ch);
                    if status_hi == 0x90 && m[2] > 0 {
                        // Never trigger NoteOn for muted tracks
                    } else if shared_active && matches!(status_hi, 0x80 | 0x90 | 0xB0 | 0xC0 | 0xE0) {
                        // Don't let muted tracks corrupt CCs, pitch bends, programs, or NoteOffs on shared channels
                    } else {
                        s.send(m[0], m[1], m[2]);
                    }
                } else {
                    if status_hi == 0x90 && m[2] > 0 {
                        active_notes.push((ev.track, ch, m[1]));
                    } else if status_hi == 0x80 || (status_hi == 0x90 && m[2] == 0) {
                        if let Some(pos) = active_notes.iter().position(|&(tr, c, p)| tr == ev.track && c == ch && p == m[1]) {
                            active_notes.swap_remove(pos);
                        }
                    }
                    s.send(m[0], m[1], m[2]);
                }
            }
            idx += 1;
        }
        pending_off.retain(|(t, m)| {
            if *t <= now {
                if let Some(s) = &synth {
                    s.send(m[0], m[1], m[2]);
                }
                false
            } else {
                true
            }
        });
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn custom_soundbank_loads_via_au_midi_synth() {
        let apple_dls = Path::new("/System/Library/Components/CoreAudio.component/Contents/Resources/gs_instruments.dls");
        if apple_dls.exists() {
            let res = sys::Synth::new(Some(apple_dls));
            assert!(res.is_ok(), "AUMIDISynth failed to load gs_instruments.dls: {:?}", res.err());
        }
    }
}
