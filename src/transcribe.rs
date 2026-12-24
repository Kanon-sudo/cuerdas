//! Local AI audio-to-tab bridge: spawns the isolated Python Demucs + Basic Pitch worker,
//! streams live progress updates, quantizes detected notes onto exact musical grids,
//! and auto-fingers them into playable Cuerdas tracks.

use crate::compose;
use crate::data;
use crate::model::*;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Clone, Default)]
pub struct TranscribeCancel {
    cancelled: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
}

impl TranscribeCancel {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(guard) = self.child_pid.lock() {
            if let Some(pid) = *guard {
                let _ = Command::new("/bin/kill")
                    .arg("-TERM")
                    .arg(pid.to_string())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn set_pid(&self, pid: Option<u32>) {
        if let Ok(mut g) = self.child_pid.lock() {
            *g = pid;
        }
    }
}

#[derive(Clone, Debug)]
pub struct TranscribeOptions {
    pub input_path: PathBuf,
    pub stems: Vec<String>,
    pub skip_separation: bool,
    pub start_sec: f32,
    pub duration_sec: f32,
    pub manual_bpm: Option<f32>,
    pub time_sig_num: u8,
    pub time_sig_den: u8,
    pub grid_div: u8, // 8 or 16
    pub sensitivity: f32,
    pub guitar_tuning: String,
    pub replace_song: bool,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            input_path: PathBuf::new(),
            stems: vec!["guitar".into()],
            skip_separation: false,
            start_sec: 0.0,
            duration_sec: 30.0,
            manual_bpm: None,
            time_sig_num: 4,
            time_sig_den: 4,
            grid_div: 16,
            sensitivity: 0.55,
            guitar_tuning: "Guitar Standard Tuning".into(),
            replace_song: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RawNote {
    pub start: f64,
    pub end: f64,
    pub start_beat: Option<f64>,
    pub end_beat: Option<f64>,
    pub pitch: u8,
    pub vel: u8,
}

#[derive(Clone, Debug)]
pub struct TranscribeResult {
    pub bpm: u32,
    pub time_sig_num: u8,
    pub time_sig_den: u8,
    pub measures_count: usize,
    pub tracks: Vec<Track>,
    pub title: String,
    pub total_notes: usize,
}

pub enum TranscribeMsg {
    Progress(f32, String),
    Done(TranscribeResult),
    Error(String),
}

pub fn venv_python_path() -> Option<PathBuf> {
    let p = crate::data_dir()?.join("transcriber-venv/bin/python");
    p.exists().then_some(p)
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    for cand in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"] {
        let p = PathBuf::from(cand);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let p = dir.join("ffmpeg");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn shipped_script(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let folder = if dir.ends_with("Contents/MacOS") {
        dir.join("../Resources")
    } else {
        dir.join("../../scripts")
    };
    let path = folder.join(name);
    path.is_file().then_some(path)
}

pub fn find_worker_script() -> Option<PathBuf> {
    shipped_script("transcribe_audio.py").or_else(|| {
        let path = crate::data_dir()?.join("transcribe_audio.py");
        path.is_file().then_some(path)
    })
}

#[derive(Clone, Copy)]
pub enum AudioTool {
    Demucs,
    BasicPitch,
}

impl AudioTool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Demucs => "Demucs",
            Self::BasicPitch => "Basic Pitch de Spotify",
        }
    }

    fn argument(self) -> &'static str {
        match self {
            Self::Demucs => "demucs",
            Self::BasicPitch => "basic-pitch",
        }
    }

    pub fn installed(self) -> bool {
        let Some(dir) = crate::data_dir() else { return false };
        let venv = dir.join("transcriber-venv");
        let packages = venv.join("lib/python3.11/site-packages");
        let required = match self {
            Self::Demucs => "demucs/pretrained.py",
            Self::BasicPitch => "basic_pitch/saved_models/icassp_2022/nmp.onnx",
        };
        venv.join("bin/python").is_file() && packages.join(required).is_file()
            && !venv.join(format!(".{}-pending", self.argument())).exists()
    }

    pub fn install(self) -> Result<(), String> {
        let script = shipped_script("setup_transcriber.sh")
            .ok_or("Falta el instalador en los recursos de Cuerdas.")?;
        let output = Command::new("/bin/bash").arg(script).arg(self.argument())
            .output().map_err(|e| format!("No se pudo iniciar el instalador: {e}"))?;
        if output.status.success() { return Ok(()); }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<_> = stderr.lines().collect();
        Err(format!("Falló la instalación de {}.\n{}", self.name(),
            lines[lines.len().saturating_sub(8)..].join("\n")))
    }
}

pub fn audio_requirement(skip_separation: bool, stems: &[String]) -> Option<&'static str> {
    if find_ffmpeg().is_none() {
        return Some("Instala FFmpeg para leer el audio (brew install ffmpeg).");
    }
    if !skip_separation && !AudioTool::Demucs.installed() {
        return Some("Instala Demucs para separar una mezcla o selecciona Instrumento solista.");
    }
    let mut selected = stems.iter().take(if skip_separation { 1 } else { usize::MAX });
    if (stems.is_empty() || selected.any(|stem| stem != "drums")) && !AudioTool::BasicPitch.installed() {
        return Some("Instala Basic Pitch de Spotify para convertir la melodía en notas.");
    }
    if venv_python_path().is_none() {
        return Some("Instala una herramienta de audio para preparar el entorno local.");
    }
    None
}

/// Spawn transcription in a background thread (non-blocking for GUI), returning
/// both the progress receiver and a cancel handle that terminates the Python worker cleanly.
pub fn spawn_transcribe(opts: TranscribeOptions) -> (Receiver<TranscribeMsg>, TranscribeCancel) {
    let (tx, rx) = mpsc::channel();
    let cancel = TranscribeCancel::default();
    let cancel_bg = cancel.clone();
    thread::spawn(move || {
        match run_transcribe_with_cancel(&opts, Some(&cancel_bg), |p, msg| {
            let _ = tx.send(TranscribeMsg::Progress(p, msg));
        }) {
            Ok(res) => {
                let _ = tx.send(TranscribeMsg::Done(res));
            }
            Err(e) => {
                let _ = tx.send(TranscribeMsg::Error(e));
            }
        }
    });
    (rx, cancel)
}

/// Synchronous transcription runner (used by headless/IPC worker threads).
pub fn run_transcribe_sync(
    opts: &TranscribeOptions,
    on_progress: impl FnMut(f32, String),
) -> Result<TranscribeResult, String> {
    run_transcribe_with_cancel(opts, None, on_progress)
}

fn run_transcribe_with_cancel(
    opts: &TranscribeOptions,
    cancel: Option<&TranscribeCancel>,
    mut on_progress: impl FnMut(f32, String),
) -> Result<TranscribeResult, String> {
    if !opts.input_path.exists() {
        return Err(format!("No existe el archivo de audio: {}", opts.input_path.display()));
    }
    if let Some(message) = audio_requirement(opts.skip_separation, &opts.stems) {
        return Err(format!("{message} Abre Asistente → Herramientas de audio opcionales."));
    }
    let py = venv_python_path().ok_or(
        "Abre Asistente → Herramientas de audio opcionales para instalar el entorno.",
    )?;
    let script = find_worker_script().ok_or("No se encontró el script transcribe_audio.py.")?;
    let stems = if opts.stems.is_empty() {
        vec!["guitar".to_string()]
    } else {
        opts.stems.clone()
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ext = opts
        .input_path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("wav");

    let staged_guard = TempFileGuard(std::env::temp_dir().join(format!(
        "cuerdas_in_{}_{}_{}.{}",
        std::process::id(),
        stamp,
        seq,
        ext
    )));
    let out_guard = TempFileGuard(std::env::temp_dir().join(format!(
        "cuerdas_tx_{}_{}_{}.json",
        std::process::id(),
        stamp,
        seq
    )));

    // Stage the audio file from the main Cuerdas process so macOS folder/TCC permissions
    // and iCloud Drive files don't cause `Operation timed out` inside child ffmpeg/python processes.
    on_progress(0.02, "Leyendo archivo de audio local...".into());
    if let Err(e) = std::fs::copy(&opts.input_path, &staged_guard.0) {
        let hint = if e.kind() == std::io::ErrorKind::TimedOut {
            "\n\nTip: si el archivo está en iCloud Drive (Escritorio/Documentos), descárgalo primero en Finder (clic en el ícono de nube) o muévelo a una carpeta local."
        } else if e.kind() == std::io::ErrorKind::PermissionDenied {
            "\n\nTip: concede permiso de acceso a archivos a Cuerdas en Ajustes del Sistema → Privacidad y Seguridad → Archivos y Carpetas."
        } else {
            ""
        };
        return Err(format!("No se pudo leer el archivo '{}': {e}{hint}", opts.input_path.display()));
    }

    if cancel.map(|c| c.is_cancelled()).unwrap_or(false) {
        return Err("Transcripción cancelada por el usuario.".into());
    }

    let mut cmd = Command::new(&py);
    cmd.arg(&script)
        .arg("--input")
        .arg(&staged_guard.0)
        .arg("--stems")
        .arg(stems.join(","))
        .arg("--start")
        .arg(format!("{:.2}", opts.start_sec.max(0.0)))
        .arg("--duration")
        .arg(format!("{:.2}", opts.duration_sec.max(0.0)))
        .arg("--bpm")
        .arg(format!("{:.2}", opts.manual_bpm.unwrap_or(0.0)))
        .arg("--sensitivity")
        .arg(format!("{:.2}", opts.sensitivity.clamp(0.05, 0.95)))
        .arg("--output")
        .arg(&out_guard.0)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    if opts.skip_separation {
        cmd.arg("--skip-separation");
    }

    on_progress(0.04, "Iniciando motor de IA local...".into());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("No se pudo arrancar el worker de transcripción: {e}"))?;

    if let Some(c) = cancel {
        c.set_pid(Some(child.id()));
        if c.is_cancelled() {
            c.cancel();
        }
    }

    let mut explicit_err: Option<String> = None;
    let mut last_line = String::new();
    if let Some(stderr) = child.stderr.take() {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("PROGRESS ") {
                if let Some((p_str, msg)) = rest.split_once(' ') {
                    if let Ok(p) = p_str.parse::<f32>() {
                        on_progress(p, msg.to_string());
                    }
                }
            } else if let Some(err) = trimmed.strip_prefix("ERROR ") {
                explicit_err = Some(err.to_string());
            } else if !trimmed.is_empty() {
                last_line = trimmed.to_string();
            }
        }
    }

    let status = child.wait().map_err(|e| format!("Error esperando worker: {e}"))?;
    if let Some(c) = cancel {
        c.set_pid(None);
        if c.is_cancelled() {
            return Err("Transcripción cancelada por el usuario.".into());
        }
    }

    if !status.success() {
        let msg = explicit_err
            .filter(|s| !s.is_empty())
            .or_else(|| (!last_line.is_empty()).then_some(last_line))
            .unwrap_or_else(|| format!("El motor de transcripción falló (código {}).", status));
        return Err(msg);
    }

    let json_text = std::fs::read_to_string(&out_guard.0)
        .map_err(|e| format!("No se pudo leer el resultado de transcripción: {e}"))?;
    let val: Value = serde_json::from_str(&json_text)
        .map_err(|e| format!("JSON de transcripción inválido: {e}"))?;

    on_progress(0.97, "Cuantizando ritmos y digitando tablaturas...".into());
    build_tracks_from_json(&val, opts)
}

fn interp_beat_time(beat_times: &[f64], beat_pos: f64) -> Option<f64> {
    if beat_times.len() < 2 || beat_pos < 0.0 {
        return None;
    }
    let lo = beat_pos.floor() as usize;
    let hi = beat_pos.ceil() as usize;
    if hi >= beat_times.len() {
        return None;
    }
    if lo == hi {
        return Some(beat_times[lo]);
    }
    let frac = beat_pos - lo as f64;
    Some(beat_times[lo] + (beat_times[hi] - beat_times[lo]) * frac)
}

pub fn build_tracks_from_json(val: &Value, opts: &TranscribeOptions) -> Result<TranscribeResult, String> {
    let bpm = val
        .get("bpm")
        .and_then(|x| x.as_f64())
        .unwrap_or(120.0)
        .round()
        .clamp(30.0, 320.0) as u32;
    let dur_sec = val.get("duration_sec").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let beat_times: Vec<f64> = val
        .get("beat_times")
        .and_then(|x| x.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_f64()).collect())
        .unwrap_or_default();
    let tracks_arr = val
        .get("tracks")
        .and_then(|x| x.as_array())
        .ok_or("El resultado de transcripción no contiene pistas.")?;

    let num = opts.time_sig_num.clamp(1, 16);
    let den = match opts.time_sig_den {
        2 | 4 | 8 => opts.time_sig_den,
        _ => 4,
    };
    let grid_div: u8 = if opts.grid_div == 8 { 8 } else { 16 };
    let ticks_per_step: u32 = QUARTER * 4 / grid_div as u32; // 480 for 1/8, 240 for 1/16
    let bar_ticks: u32 = QUARTER * 4 * num as u32 / den as u32;
    let steps_per_bar: usize = (bar_ticks / ticks_per_step).max(1) as usize;
    let steps_per_quarter: f64 = grid_div as f64 / 4.0; // 2.0 for 1/8, 4.0 for 1/16
    let sec_per_step: f64 = (60.0 / bpm as f64) * (4.0 / grid_div as f64);

    let mut parsed_stems: Vec<(String, Vec<RawNote>)> = vec![];
    let mut last_end_step = 0usize;
    let mut any_note = false;

    for tv in tracks_arr {
        let stem = tv.get("stem").and_then(|x| x.as_str()).unwrap_or("guitar").to_string();
        let mut notes = vec![];
        if let Some(arr) = tv.get("notes").and_then(|x| x.as_array()) {
            for nv in arr {
                let start = nv.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0);
                let end = nv.get("end").and_then(|x| x.as_f64()).unwrap_or(start + 0.1).max(start + 0.04);
                let start_beat = nv.get("start_beat").and_then(|x| x.as_f64()).map(|x| x.max(0.0));
                let end_beat = nv.get("end_beat").and_then(|x| x.as_f64());
                let pitch = nv.get("pitch").and_then(|x| x.as_u64()).unwrap_or(60).min(127) as u8;
                let vel = nv.get("vel").and_then(|x| x.as_u64()).unwrap_or(95).clamp(20, 127) as u8;
                let e_idx = if let Some(eb) = end_beat {
                    (eb * steps_per_quarter).ceil().max(1.0) as usize
                } else {
                    (end / sec_per_step).ceil().max(1.0) as usize
                };
                last_end_step = last_end_step.max(e_idx);
                any_note = true;
                notes.push(RawNote { start, end, start_beat, end_beat, pitch, vel });
            }
        }
        parsed_stems.push((stem, notes));
    }

    let max_step = if any_note {
        last_end_step.max(steps_per_bar)
    } else {
        // Silent/empty detection: keep compact (1..4 bars) instead of 512 empty bars
        let est = ((dur_sec / sec_per_step).ceil() as usize).max(steps_per_bar);
        est.min(steps_per_bar * 4)
    };

    let measures_count = ((max_step + steps_per_bar - 1) / steps_per_bar).clamp(1, 512);
    let mut built_tracks = vec![];
    let mut total_notes = 0usize;

    for (stem, raw_notes) in parsed_stems {
        if stem == "piano" {
            let rh: Vec<RawNote> = raw_notes.iter().filter(|n| n.pitch >= 60).cloned().collect();
            let lh: Vec<RawNote> = raw_notes.iter().filter(|n| n.pitch < 60).cloned().collect();
            if !rh.is_empty() && !lh.is_empty() {
                let (tr_rh, cnt_rh) = quantize_stem_to_track(
                    "piano_rh",
                    &rh,
                    measures_count,
                    steps_per_bar,
                    grid_div,
                    sec_per_step,
                    &opts.guitar_tuning,
                );
                let (tr_lh, cnt_lh) = quantize_stem_to_track(
                    "piano_lh",
                    &lh,
                    measures_count,
                    steps_per_bar,
                    grid_div,
                    sec_per_step,
                    &opts.guitar_tuning,
                );
                total_notes += cnt_rh + cnt_lh;
                built_tracks.push(tr_rh);
                built_tracks.push(tr_lh);
            } else if !lh.is_empty() {
                let (mut tr, cnt) = quantize_stem_to_track(
                    "piano_lh",
                    &lh,
                    measures_count,
                    steps_per_bar,
                    grid_div,
                    sec_per_step,
                    &opts.guitar_tuning,
                );
                tr.name = "Piano (IA)".into();
                total_notes += cnt;
                built_tracks.push(tr);
            } else {
                // Both right-hand-only and empty piano use concert-pitch treble clef
                let (mut tr, cnt) = quantize_stem_to_track(
                    "piano_rh",
                    &rh,
                    measures_count,
                    steps_per_bar,
                    grid_div,
                    sec_per_step,
                    &opts.guitar_tuning,
                );
                tr.name = "Piano (IA)".into();
                total_notes += cnt;
                built_tracks.push(tr);
            }
        } else {
            let (track, count) = quantize_stem_to_track(
                &stem,
                &raw_notes,
                measures_count,
                steps_per_bar,
                grid_div,
                sec_per_step,
                &opts.guitar_tuning,
            );
            total_notes += count;
            built_tracks.push(track);
        }
    }

    // Apply smooth per-measure tempo automation ONLY when creating a new song (replace_song == true)
    // so appending tracks to an existing song never hijacks the existing song's tempo invisibly.
    let mut initial_bpm = bpm;
    if opts.replace_song && opts.manual_bpm.is_none() && beat_times.len() >= 8 && !built_tracks.is_empty() {
        let quarters_per_bar = (4.0 * num as f64) / den as f64;
        let min_bpm = ((bpm as f64) * 0.65).max(45.0);
        let max_bpm = ((bpm as f64) * 1.45).min(220.0);
        let mut active_bpm = bpm;
        for mi in 0..measures_count {
            let b0 = mi as f64 * quarters_per_bar;
            let b1 = (mi + 1) as f64 * quarters_per_bar;
            if let (Some(t0), Some(t1)) = (interp_beat_time(&beat_times, b0), interp_beat_time(&beat_times, b1)) {
                let dt = t1 - t0;
                if dt > 0.25 {
                    let local = (60.0 * quarters_per_bar / dt).clamp(min_bpm, max_bpm).round() as u32;
                    if mi == 0 {
                        initial_bpm = local;
                        active_bpm = local;
                    } else if local.abs_diff(active_bpm) >= 6 {
                        if let Some(m) = built_tracks[0].measures.get_mut(mi) {
                            if m.voices[0].is_empty() {
                                for d in split_steps_to_durs(steps_per_bar, grid_div) {
                                    m.voices[0].push(Beat::new(d));
                                }
                            }
                            if let Some(first_beat) = m.voices[0].first_mut() {
                                first_beat.tempo = Some(local);
                                active_bpm = local;
                            }
                        }
                    }
                }
            }
        }
    }

    let title = opts
        .input_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Audio transcrito".into());

    Ok(TranscribeResult {
        bpm: initial_bpm,
        time_sig_num: num,
        time_sig_den: den,
        measures_count,
        tracks: built_tracks,
        title,
        total_notes,
    })
}

fn configure_track_for_stem(stem: &str, measures: usize, guitar_tuning: &str) -> (Track, usize) {
    match stem {
        "guitar" => {
            let mut t = Track::guitar("Guitarra (IA)", measures);
            t.program = 29; // Overdriven Guitar
            t.color = [232, 28, 60];
            let q = guitar_tuning.to_ascii_lowercase();
            if let Some((_, pitches, _)) = data::TUNINGS
                .iter()
                .find(|(nm, _, _)| nm.eq_ignore_ascii_case(guitar_tuning))
                .or_else(|| data::TUNINGS.iter().find(|(nm, _, _)| nm.to_ascii_lowercase().contains(&q)))
            {
                t.strings = pitches.iter().rev().cloned().collect();
            }
            (t, 4) // max 4 simultaneous notes
        }
        "bass" => {
            let mut t = Track::guitar("Bajo (IA)", measures);
            t.strings = vec![43, 38, 33, 28];
            t.program = 33; // Electric Bass (finger)
            t.color = [0, 140, 255];
            (t, 2)
        }
        "piano_rh" => {
            let mut t = Track::guitar("Piano (Mano Der.)", measures);
            // 7 strings with dense Middle-C coverage (E3..G#8) and concert-pitch Treble Clef
            t.strings = vec![76, 70, 65, 60, 55, 55, 52];
            t.frets = 36;
            t.program = 0; // Acoustic Grand Piano
            t.color = [255, 178, 56];
            t.reverb = 36;
            (t, 7)
        }
        "piano_lh" => {
            let mut t = Track::guitar("Piano (Mano Izq.)", measures);
            // 7 strings reaching full 88-key piano bottom A0 (21) with Bass Clef (lowest = 21 < 35)
            t.strings = vec![48, 42, 36, 31, 26, 21, 21];
            t.frets = 36;
            t.program = 0; // Acoustic Grand Piano
            t.color = [214, 122, 46];
            t.reverb = 36;
            (t, 7)
        }
        "piano" => {
            let mut t = Track::guitar("Piano (IA)", measures);
            t.strings = vec![76, 68, 60, 52, 44, 36, 21];
            t.frets = 36;
            t.program = 0;
            t.color = [255, 168, 38];
            t.reverb = 36;
            (t, 7)
        }
        "drums" => {
            let mut t = Track::guitar("Batería (IA)", measures);
            t.percussion = true;
            t.channel = 9;
            t.strings = vec![0; 6];
            t.color = [38, 217, 112];
            (t, 4)
        }
        "vocals" => {
            let mut t = Track::guitar("Voz / Melodía (IA)", measures);
            t.strings = vec![72, 67, 62, 57, 52, 47];
            t.program = 85; // Lead 6 (voice)
            t.color = [180, 70, 255];
            (t, 1)
        }
        _ => {
            let mut t = Track::guitar("Otros / Sinte (IA)", measures);
            t.strings = vec![72, 67, 62, 57, 52, 47, 36];
            t.program = 80; // Lead 1 (square) — SNES vibe!
            t.color = [0, 200, 190];
            (t, 4)
        }
    }
}

/// Piano string allocator: sorts pitches ASCENDING so low/constrained pitches claim low strings first,
/// maximizing chord retention (including close-position triads like [C4, D4, E4] and deep bass chords)
/// while preferring strings that aren't currently sustaining a `let_ring` note.
fn assign_piano_strings(
    track: &Track,
    pitches: &[u8],
    ring_until: &[usize],
    cur_step: usize,
) -> Vec<(u8, u8)> {
    let mut sorted = pitches.to_vec();
    sorted.sort(); // Ascending: lowest/most constrained notes claim lowest eligible strings first!
    sorted.dedup();
    let max_fret = track.frets.max(24) as i32;
    let mut used = vec![false; track.strings.len()];
    let mut out = vec![];
    for p in sorted {
        let mut best: Option<(i32, usize, u8)> = None;
        for (si, &open) in track.strings.iter().enumerate() {
            if used[si] {
                continue;
            }
            let fret = p as i32 - open as i32;
            if fret < 0 || fret > max_fret {
                continue;
            }
            let ringing_penalty = if ring_until.get(si).copied().unwrap_or(0) > cur_step { 40 } else { 0 };
            let cost = ringing_penalty + fret;
            if best.map(|b| cost < b.0).unwrap_or(true) {
                best = Some((cost, si, fret as u8));
            }
        }
        if let Some((_, si, fr)) = best {
            used[si] = true;
            out.push(((si + 1) as u8, fr));
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

/// Decompose a duration of `steps` (in units of `grid_div`: 8 or 16) into standard musical `Dur`s.
fn split_steps_to_durs(mut steps: usize, grid_div: u8) -> Vec<Dur> {
    let table: &[(usize, Dur)] = if grid_div == 16 {
        &[
            (16, Dur { value: 1, dotted: false, tuplet: (1, 1) }),
            (12, Dur { value: 2, dotted: true, tuplet: (1, 1) }),
            (8, Dur { value: 2, dotted: false, tuplet: (1, 1) }),
            (6, Dur { value: 4, dotted: true, tuplet: (1, 1) }),
            (4, Dur { value: 4, dotted: false, tuplet: (1, 1) }),
            (3, Dur { value: 8, dotted: true, tuplet: (1, 1) }),
            (2, Dur { value: 8, dotted: false, tuplet: (1, 1) }),
            (1, Dur { value: 16, dotted: false, tuplet: (1, 1) }),
        ]
    } else {
        &[
            (8, Dur { value: 1, dotted: false, tuplet: (1, 1) }),
            (6, Dur { value: 2, dotted: true, tuplet: (1, 1) }),
            (4, Dur { value: 2, dotted: false, tuplet: (1, 1) }),
            (3, Dur { value: 4, dotted: true, tuplet: (1, 1) }),
            (2, Dur { value: 4, dotted: false, tuplet: (1, 1) }),
            (1, Dur { value: 8, dotted: false, tuplet: (1, 1) }),
        ]
    };
    let mut out = vec![];
    while steps > 0 {
        let mut matched = false;
        for &(s, d) in table {
            if steps >= s {
                out.push(d);
                steps -= s;
                matched = true;
                break;
            }
        }
        if !matched {
            break;
        }
    }
    out
}

pub fn quantize_stem_to_track(
    stem: &str,
    raw_notes: &[RawNote],
    measures_count: usize,
    steps_per_bar: usize,
    grid_div: u8,
    sec_per_step: f64,
    guitar_tuning: &str,
) -> (Track, usize) {
    let (mut track, max_poly) = configure_track_for_stem(stem, measures_count, guitar_tuning);
    let is_piano = matches!(stem, "piano" | "piano_rh" | "piano_lh");
    let steps_per_quarter: f64 = grid_div as f64 / 4.0;

    // Group notes by quantized global step index: step -> map(pitch -> (vel, dur_steps))
    let mut by_step: BTreeMap<usize, BTreeMap<u8, (u8, usize)>> = BTreeMap::new();
    for rn in raw_notes {
        let (step_f, dur_f) = if let Some(sb) = rn.start_beat {
            let eb = rn.end_beat.unwrap_or(sb + ((rn.end - rn.start) / (sec_per_step * steps_per_quarter)).max(0.25));
            (sb * steps_per_quarter, (eb - sb) * steps_per_quarter)
        } else {
            (rn.start / sec_per_step, (rn.end - rn.start) / sec_per_step)
        };
        let step = step_f.round().max(0.0) as usize;
        if step >= measures_count * steps_per_bar {
            continue;
        }
        let max_dur_cap = (steps_per_bar * 2) as f64;
        let dur_steps = dur_f.round().clamp(1.0, max_dur_cap) as usize;
        let slot = by_step.entry(step).or_default();
        slot.entry(rn.pitch)
            .and_modify(|e| {
                e.0 = e.0.max(rn.vel);
                e.1 = e.1.max(dur_steps);
            })
            .or_insert((rn.vel, dur_steps));
    }

    let mut hand_fret: Option<u8> = Some(3);
    let mut ring_until: Vec<usize> = vec![0; track.strings.len()];
    let mut total_written = 0usize;
    // Cross-barline sustained tie carry-over: (remaining_steps, notes_to_tie)
    let mut carry_over: Option<(usize, Vec<Note>)> = None;

    for mi in 0..measures_count {
        let bar_start = mi * steps_per_bar;
        let bar_end = bar_start + steps_per_bar;

        let onsets: Vec<usize> = by_step
            .range(bar_start..bar_end)
            .map(|(&s, _)| s - bar_start)
            .collect();

        if onsets.is_empty() && carry_over.is_none() {
            continue;
        }

        let mut beats = vec![];
        let mut cursor_step = 0usize;

        // Emit cross-barline tied continuation at step 0 if previous bar held notes past barline
        if let Some((rem_steps, tied_notes)) = carry_over.take() {
            let first_onset = onsets.first().copied().unwrap_or(steps_per_bar);
            if first_onset > 0 && !track.percussion && !tied_notes.is_empty() {
                let tie_len = rem_steps.min(first_onset);
                for d in split_steps_to_durs(tie_len, grid_div) {
                    let mut tb = Beat::new(d);
                    for nt in &tied_notes {
                        let mut tnt = nt.clone();
                        tnt.kind = NoteKind::Tie;
                        tb.notes.push(tnt);
                    }
                    tb.rest = tb.notes.is_empty();
                    beats.push(tb);
                }
                cursor_step = tie_len;
                if rem_steps > first_onset && first_onset == steps_per_bar {
                    carry_over = Some((rem_steps - steps_per_bar, tied_notes));
                }
            }
        }

        for (idx, &onset) in onsets.iter().enumerate() {
            if onset > cursor_step {
                for d in split_steps_to_durs(onset - cursor_step, grid_div) {
                    beats.push(Beat::new(d));
                }
                cursor_step = onset;
            }
            let global_step = bar_start + onset;
            let next_onset = onsets.get(idx + 1).copied().unwrap_or(steps_per_bar);
            let avail_steps = next_onset.saturating_sub(onset).max(1);

            let slot = &by_step[&global_step];
            let mut items: Vec<(u8, u8, usize)> = slot.iter().map(|(&p, &(v, ds))| (p, v, ds)).collect();
            items.sort_by(|a, b| b.1.cmp(&a.1));
            items.truncate(max_poly);

            let raw_max_dur = items.iter().map(|x| x.2).max().unwrap_or(1);
            let max_note_dur = raw_max_dur.min(avail_steps);
            let sound_steps = if track.percussion { 1.min(avail_steps) } else { max_note_dur.max(1) };

            let note_durs = split_steps_to_durs(sound_steps, grid_div);
            let first_dur = note_durs[0];
            let mut beat = Beat::new(first_dur);

            if track.percussion {
                for (k, (midi, vel, _)) in items.iter().enumerate() {
                    let st = ((k + 1) as u8).min(track.strings.len() as u8);
                    let mut nt = Note::new(st, *midi);
                    nt.velocity = *vel;
                    beat.notes.push(nt);
                    total_written += 1;
                }
            } else {
                let pitches: Vec<u8> = items.iter().map(|x| x.0).collect();
                let assigned = if is_piano {
                    assign_piano_strings(&track, &pitches, &ring_until, global_step)
                } else {
                    compose::auto_finger_chord(&track, &pitches, hand_fret)
                };
                let mut fsum = 0u32;
                let mut fcnt = 0u32;
                for (st, fr) in assigned {
                    let si = (st as usize).saturating_sub(1);
                    let sounding = track.strings[si] + fr;
                    let (vel, raw_dur) = items
                        .iter()
                        .find(|x| x.0 == sounding)
                        .map(|x| (x.1, x.2))
                        .unwrap_or((DEFAULT_VELOCITY, sound_steps));
                    let mut nt = Note::new(st, fr);
                    nt.velocity = vel;
                    if is_piano && raw_dur >= sound_steps + 2 {
                        nt.fx.let_ring = true;
                        if let Some(slot_r) = ring_until.get_mut(si) {
                            *slot_r = global_step + raw_dur;
                        }
                    } else if let Some(slot_r) = ring_until.get_mut(si) {
                        *slot_r = global_step + sound_steps;
                    }
                    if fr > 0 {
                        fsum += fr as u32;
                        fcnt += 1;
                    }
                    beat.notes.push(nt);
                    total_written += 1;
                }
                if !is_piano && fcnt > 0 {
                    hand_fret = Some((fsum / fcnt) as u8);
                }
            }
            beat.notes.sort_by_key(|n| n.string);
            beat.notes.dedup_by_key(|n| n.string);
            beat.rest = beat.notes.is_empty();
            beats.push(beat.clone());

            for &cont_dur in &note_durs[1..] {
                let mut tb = Beat::new(cont_dur);
                if !track.percussion {
                    for nt in &beat.notes {
                        let mut tied = nt.clone();
                        tied.kind = NoteKind::Tie;
                        tb.notes.push(tied);
                    }
                }
                tb.rest = tb.notes.is_empty();
                beats.push(tb);
            }
            cursor_step += sound_steps;

            // If this was the last onset in the measure and raw duration extends past barline, carry tie to next bar!
            if idx + 1 == onsets.len()
                && !track.percussion
                && !beat.notes.is_empty()
                && onset + raw_max_dur > steps_per_bar
                && cursor_step == steps_per_bar
            {
                let overflow = (onset + raw_max_dur) - steps_per_bar;
                carry_over = Some((overflow.min(steps_per_bar), beat.notes.clone()));
            }

            if next_onset > cursor_step {
                for d in split_steps_to_durs(next_onset - cursor_step, grid_div) {
                    beats.push(Beat::new(d));
                }
                cursor_step = next_onset;
            }
        }

        if cursor_step < steps_per_bar {
            for d in split_steps_to_durs(steps_per_bar - cursor_step, grid_div) {
                beats.push(Beat::new(d));
            }
        }
        track.measures[mi].voices[0] = beats;
    }

    (track, total_written)
}

/// Apply a `TranscribeResult` into an existing `Song` (either replacing it or appending tracks).
pub fn apply_result_to_song(song: &mut Song, res: TranscribeResult, replace_song: bool) -> usize {
    if replace_song {
        let mut s = Song::new_blank();
        s.title = res.title;
        s.artist = "Transcrito con IA local".into();
        s.tempo = res.bpm;
        s.headers.clear();
        for _ in 0..res.measures_count {
            s.headers.push(Header {
                num: res.time_sig_num,
                den: res.time_sig_den,
                ..Default::default()
            });
        }
        s.tracks = res.tracks;
        s.normalize();
        s.resolve_ties();
        *song = s;
        0
    } else {
        let first_new = song.tracks.len();
        while song.headers.len() < res.measures_count {
            let n = song.headers.len();
            song.add_measure(n);
        }
        for mut t in res.tracks {
            t.measures.resize(song.headers.len(), Measure::default());
            song.tracks.push(t);
        }
        song.normalize();
        song.resolve_ties();
        first_new
    }
}

/// Helper to check if a path has an audio/video extension supported by ffmpeg.
pub fn is_audio_path(p: &Path) -> bool {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" | "aiff" | "aif" | "opus" | "mp4" | "mov")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quantizer_fills_exact_bars_with_zero_tick_drift() {
        let raw = vec![
            RawNote { start: 0.0, end: 0.5, start_beat: None, end_beat: None, pitch: 40, vel: 100 },
            RawNote { start: 0.0, end: 0.5, start_beat: None, end_beat: None, pitch: 47, vel: 95 },
            RawNote { start: 0.5, end: 0.75, start_beat: None, end_beat: None, pitch: 43, vel: 90 },
            RawNote { start: 1.0, end: 1.5, start_beat: None, end_beat: None, pitch: 45, vel: 105 },
        ];
        let (track, written) = quantize_stem_to_track("guitar", &raw, 2, 16, 16, 0.125, "Guitar Standard Tuning");
        assert!(written >= 4);
        assert_eq!(track.measures[0].ticks(0), QUARTER * 4);
        assert!(track.measures[1].voices[0].is_empty());
    }

    #[test]
    fn piano_splits_into_grand_staff_with_let_ring_and_beat_sync() {
        let payload = json!({
            "bpm": 110.0,
            "duration_sec": 4.0,
            "beat_times": [0.0, 0.5, 1.0, 1.5, 2.0, 2.6, 3.2, 3.8, 4.4],
            "tracks": [{
                "stem": "piano",
                "notes": [
                    { "start": 0.0, "end": 1.8, "start_beat": 0.0, "end_beat": 3.5, "pitch": 21, "vel": 95 },
                    { "start": 0.25, "end": 1.7, "start_beat": 0.5, "end_beat": 3.2, "pitch": 36, "vel": 90 },
                    { "start": 0.0, "end": 0.5, "start_beat": 0.0, "end_beat": 1.0, "pitch": 60, "vel": 100 },
                    { "start": 0.0, "end": 0.5, "start_beat": 0.0, "end_beat": 1.0, "pitch": 62, "vel": 98 },
                    { "start": 0.0, "end": 0.5, "start_beat": 0.0, "end_beat": 1.0, "pitch": 64, "vel": 96 },
                    { "start": 1.5, "end": 2.5, "start_beat": 3.0, "end_beat": 5.0, "pitch": 72, "vel": 95 }
                ]
            }]
        });
        let opts = TranscribeOptions {
            input_path: PathBuf::from("/tmp/piano.wav"),
            stems: vec!["piano".into()],
            skip_separation: true,
            replace_song: true,
            ..Default::default()
        };
        let res = build_tracks_from_json(&payload, &opts).unwrap();
        assert_eq!(res.tracks.len(), 2);
        assert_eq!(res.tracks[0].name, "Piano (Mano Der.)");
        assert_eq!(res.tracks[1].name, "Piano (Mano Izq.)");
        assert!(res.tracks[1].lowest() <= 21); // Covers A0 (21) with Bass Clef!
        // Close-position triad [C4, D4, E4] must retain ALL 3 notes without drops
        assert_eq!(res.tracks[0].measures[0].voices[0][0].notes.len(), 3);
        // A0 bass note must NOT be dropped and must have let_ring enabled
        let lh_first_note = &res.tracks[1].measures[0].voices[0][0].notes[0];
        assert_eq!(res.tracks[1].pitch(lh_first_note), 21);
        assert!(lh_first_note.fx.let_ring);
        // Cross-barline sustained C5 (beat 3.0..5.0) must emit a Tie beat at start of measure 2!
        assert_eq!(res.tracks[0].measures[1].voices[0][0].notes[0].kind, NoteKind::Tie);
        assert_eq!(res.bpm, 120);
        assert_eq!(res.tracks[0].measures[1].voices[0][0].tempo, Some(100));

        // When replace_song == false, must NOT inject hidden per-bar tempo changes!
        let mut opts_append = opts;
        opts_append.replace_song = false;
        let res2 = build_tracks_from_json(&payload, &opts_append).unwrap();
        assert_eq!(res2.tracks[0].measures[1].voices[0][0].tempo, None);
    }
}
