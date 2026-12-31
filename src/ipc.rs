//! Local Unix socket IPC bridge between `cuerdas --mcp` and a live running Cuerdas GUI,
//! plus the unified `ActionHost` + `dispatch_action` used by both live GUI and headless MCP.

use crate::compose;
use crate::data;
use crate::gp;
use crate::model::*;
use crate::player;
use crate::transcribe::{self, TranscribeOptions, TranscribeResult};
use crate::view::Cursor;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

const MAX_IPC_LINE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IPC_CLIENTS: usize = 16;

pub fn socket_path() -> PathBuf {
    if let Ok(custom) = std::env::var("CUERDAS_SOCKET") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    if let Some(dir) = crate::data_dir() {
        return dir.join("live.sock");
    }
    PathBuf::from(format!("/tmp/cuerdas-live-{}.sock", std::process::id()))
}

#[derive(Debug, Clone)]
pub struct ActionRequest {
    pub op: String,
    pub params: Value,
}

#[derive(Debug, Clone)]
pub struct ActionResponse {
    pub ok: bool,
    pub result: Value,
    pub error: Option<String>,
}

impl ActionResponse {
    pub fn ok(result: Value) -> Self {
        Self { ok: true, result, error: None }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, result: Value::Null, error: Some(msg.into()) }
    }
    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.ok,
            "result": self.result,
            "error": self.error,
        })
    }
    pub fn from_json(v: &Value) -> Self {
        Self {
            ok: v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
            result: v.get("result").cloned().unwrap_or(Value::Null),
            error: v.get("error").and_then(|x| x.as_str()).map(|s| s.to_string()),
        }
    }
}

pub enum PendingPayload {
    Action(ActionRequest),
    ApplyTranscription {
        result: TranscribeResult,
        replace_song: bool,
    },
}

pub struct PendingAction {
    pub payload: PendingPayload,
    pub reply: Sender<ActionResponse>,
}

pub enum LiveAttempt {
    Connected(ActionResponse),
    NotRunning,
    Failed(String),
}

struct ClientSlotGuard(Arc<AtomicUsize>);
impl Drop for ClientSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Live Unix socket listener hosted inside the GUI process.
pub struct IpcServer {
    pub rx: Receiver<PendingAction>,
    path: PathBuf,
    #[cfg(unix)]
    sock_identity: Option<(u64, u64)>,
    stop: Arc<AtomicBool>,
}

impl IpcServer {
    #[cfg(unix)]
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        Self::start_at(socket_path(), wake)
    }

    #[cfg(unix)]
    fn start_at(path: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if !meta.file_type().is_socket() => {
                return Err(format!("La ruta de conexión ya contiene otro archivo: {}", path.display()));
            }
            Ok(_) => match UnixStream::connect(&path) {
                Ok(_) => return Err(format!("Otra instancia de Cuerdas ya escucha en {}", path.display())),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(&path).map_err(|e| e.to_string())?;
                }
                Err(e) => return Err(format!("No se pudo comprobar la conexión existente: {e}")),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
        let listener = UnixListener::bind(&path).map_err(|e| format!("No se pudo abrir socket IPC: {e}"))?;
        let _ = listener.set_nonblocking(true);
        let sock_identity = std::fs::metadata(&path).ok().map(|m| (m.dev(), m.ino()));
        let (tx, rx) = mpsc::channel::<PendingAction>();
        let wake = Arc::new(wake);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let active_clients = Arc::new(AtomicUsize::new(0));

        thread::spawn(move || {
            while !stop_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let prev = active_clients.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_IPC_CLIENTS {
                            active_clients.fetch_sub(1, Ordering::AcqRel);
                            continue;
                        }
                        let guard = ClientSlotGuard(Arc::clone(&active_clients));
                        let tx = tx.clone();
                        let wake = Arc::clone(&wake);
                        thread::spawn(move || {
                            let _guard = guard;
                            handle_client(stream, tx, wake);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self { rx, path, sock_identity, stop })
    }

    #[cfg(not(unix))]
    pub fn start(_wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        Err("IPC por socket Unix solo soportado en macOS/Unix.".into())
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        {
            if let Some((dev, ino)) = self.sock_identity {
                if let Ok(meta) = std::fs::metadata(&self.path) {
                    if meta.dev() == dev && meta.ino() == ino {
                        let _ = std::fs::remove_file(&self.path);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
fn read_bounded_line(reader: &mut BufReader<UnixStream>) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    let mut limited = reader.take(MAX_IPC_LINE_BYTES + 1);
    let n = limited.read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() as u64 > MAX_IPC_LINE_BYTES {
        return Err("Mensaje IPC excede el límite máximo permitido (16 MiB).".into());
    }
    String::from_utf8(buf).map(Some).map_err(|e| format!("UTF-8 inválido en IPC: {e}"))
}

#[cfg(unix)]
fn handle_client(stream: UnixStream, tx: Sender<PendingAction>, wake: Arc<dyn Fn() + Send + Sync>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1800)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let Ok(mut writer) = stream.try_clone() else { return };
    let mut reader = BufReader::new(stream);
    while let Ok(Some(line)) = read_bounded_line(&mut reader) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(trimmed) {
            Ok(v) => {
                let op = v.get("op").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let params = v.get("params").cloned().unwrap_or_else(|| json!({}));
                if op == "import_audio_to_tab" {
                    // Run heavy AI transcription off the GUI main thread so macOS UI stays 100% responsive!
                    match parse_transcribe_options(&params) {
                        Ok(opts) => {
                            let replace_song = opts.replace_song;
                            match transcribe::run_transcribe_sync(&opts, |_, _| {}) {
                                Ok(result) => {
                                    let (rtx, rrx) = mpsc::channel();
                                    let payload = PendingPayload::ApplyTranscription { result, replace_song };
                                    if tx.send(PendingAction { payload, reply: rtx }).is_ok() {
                                        wake();
                                        rrx.recv_timeout(Duration::from_secs(60))
                                            .unwrap_or_else(|_| ActionResponse::err("Tiempo de espera agotado aplicando transcripción en la GUI."))
                                    } else {
                                        ActionResponse::err("La ventana de Cuerdas se cerró.")
                                    }
                                }
                                Err(e) => ActionResponse::err(e),
                            }
                        }
                        Err(e) => ActionResponse::err(e),
                    }
                } else {
                    let (rtx, rrx) = mpsc::channel();
                    let payload = PendingPayload::Action(ActionRequest { op, params });
                    if tx.send(PendingAction { payload, reply: rtx }).is_ok() {
                        wake();
                        rrx.recv_timeout(Duration::from_secs(60))
                            .unwrap_or_else(|_| ActionResponse::err("Tiempo de espera agotado en la app GUI (¿está oculta o bloqueada?)."))
                    } else {
                        ActionResponse::err("La ventana de Cuerdas se cerró.")
                    }
                }
            }
            Err(e) => ActionResponse::err(format!("JSON inválido: {e}")),
        };
        if let Ok(text) = serde_json::to_string(&resp.to_json()) {
            let _ = writeln!(writer, "{text}");
            let _ = writer.flush();
        }
    }
}

/// Try sending an action to a live running GUI instance.
/// Only returns `NotRunning` if no GUI socket is listening; post-connect I/O or parse errors return `Failed`.
#[cfg(unix)]
pub fn try_live_request(op: &str, params: &Value) -> LiveAttempt {
    live_request_at(&socket_path(), op, params)
}

#[cfg(unix)]
fn live_request_at(path: &std::path::Path, op: &str, params: &Value) -> LiveAttempt {
    let mut stream = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return LiveAttempt::NotRunning;
        }
        Err(e) => return LiveAttempt::Failed(format!("Error al conectar con live.sock: {e}")),
    };
    let read_timeout = if op == "import_audio_to_tab" {
        Duration::from_secs(1800)
    } else {
        Duration::from_secs(65)
    };
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let payload = json!({ "op": op, "params": params });
    let text = match serde_json::to_string(&payload) {
        Ok(t) => t,
        Err(e) => return LiveAttempt::Failed(format!("Error serializando petición IPC: {e}")),
    };
    if let Err(e) = writeln!(stream, "{text}").and_then(|_| stream.flush()) {
        return LiveAttempt::Failed(format!("Error enviando petición IPC: {e}"));
    }
    let mut reader = BufReader::new(stream);
    let resp_line = match read_bounded_line(&mut reader) {
        Ok(Some(l)) => l,
        Ok(None) => return LiveAttempt::Failed("La app GUI cerró la conexión sin responder.".into()),
        Err(e) => return LiveAttempt::Failed(format!("Error leyendo respuesta de la GUI: {e}")),
    };
    match serde_json::from_str::<Value>(resp_line.trim()) {
        Ok(v) => LiveAttempt::Connected(ActionResponse::from_json(&v)),
        Err(e) => LiveAttempt::Failed(format!("Respuesta JSON inválida desde la GUI: {e}")),
    }
}

#[cfg(not(unix))]
pub fn try_live_request(_op: &str, _params: &Value) -> LiveAttempt {
    LiveAttempt::NotRunning
}

// ------------------------------------------------------------------ Unified Action Host

pub trait ActionHost {
    fn is_dirty(&self) -> bool;
    fn song(&self) -> &Song;
    fn song_mut(&mut self) -> &mut Song;
    fn cursor(&self) -> Cursor;
    fn set_cursor(&mut self, cur: Cursor);
    fn snapshot(&mut self);
    fn undo(&mut self) -> bool;
    fn redo(&mut self) -> bool;
    fn open_file(&mut self, path: PathBuf) -> Result<(), String>;
    fn save_file(&mut self, path: Option<PathBuf>, format: &str, overwrite: bool) -> Result<PathBuf, String>;
    fn play(&mut self, from: usize, end: Option<usize>, looped: Option<bool>, speed: Option<f32>, metronome: Option<bool>) -> Result<String, String>;
    fn stop(&mut self);
    fn status_json(&self) -> Value;
    fn set_status(&mut self, msg: String);
    fn sync_track_audio(&mut self, track_idx: usize);
    fn reset_new_song(&mut self, song: Song);
    fn apply_transcription(&mut self, res: TranscribeResult, replace_song: bool) -> usize {
        self.stop();
        self.snapshot();
        let n_added = res.tracks.len();
        let first_track = transcribe::apply_result_to_song(self.song_mut(), res, replace_song);
        for i in first_track..(first_track + n_added).min(self.song().tracks.len()) {
            self.sync_track_audio(i);
        }
        let mut c = self.cursor();
        c.track = first_track;
        c.measure = 0;
        c.voice = 0;
        c.beat = 0;
        self.set_cursor(c);
        first_track
    }
}

/// Resolve a path without following a missing leaf, resolving symlinks on existing ancestors/targets.
fn resolve_save_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("La ruta de guardado está vacía.".into());
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(|e| e.to_string())?.join(path)
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    if normalized.symlink_metadata().is_ok() {
        return std::fs::canonicalize(&normalized)
            .map_err(|e| format!("No se pudo resolver la ruta destino: {e}"));
    }
    let mut existing = normalized.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while existing.symlink_metadata().is_err() {
        let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
            return Err("No se encontró un directorio padre válido para guardar.".into());
        };
        tail.push(name);
        if !existing.pop() {
            return Err("No se encontró un directorio padre válido para guardar.".into());
        }
    }
    let mut resolved = std::fs::canonicalize(&existing)
        .map_err(|e| format!("No se pudo resolver el directorio destino: {e}"))?;
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

/// Canonicalize an allowed root directory (or preserve its normalized absolute form if not yet created).
fn canonical_root(dir: &Path) -> Option<PathBuf> {
    if dir.symlink_metadata().is_ok() {
        std::fs::canonicalize(dir).ok()
    } else {
        let mut existing = dir.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while existing.symlink_metadata().is_err() {
            tail.push(existing.file_name()?.to_os_string());
            if !existing.pop() {
                return None;
            }
        }
        let mut resolved = std::fs::canonicalize(&existing).ok()?;
        for part in tail.into_iter().rev() {
            resolved.push(part);
        }
        Some(resolved)
    }
}

/// Allowed save directories for MCP: the open score's folder (if any) and Cuerdas' data folder.
pub fn allowed_save_roots(current: Option<&PathBuf>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = current.and_then(|p| p.parent()) {
        if let Some(r) = canonical_root(dir) {
            roots.push(r);
        }
    }
    if let Some(dir) = crate::data_dir() {
        if let Some(r) = canonical_root(&dir) {
            if !roots.contains(&r) {
                roots.push(r);
            }
        }
    }
    roots
}

/// Validate and compute the safe MCP save destination.
/// - Forces the file extension to match `format` (`.gp5`, `.mid`, or `.txt`).
/// - Rejects exporting non-gp5 directly onto a `.gp5` path.
/// - Restricts the resolved path (after symlink and `..` resolution) to `allowed_roots`.
/// - Refuses to overwrite another existing file unless `overwrite` is `true`.
pub fn save_destination_with_roots(
    path: Option<PathBuf>,
    current: Option<&PathBuf>,
    format: &str,
    overwrite: bool,
    allowed_roots: &[PathBuf],
) -> Result<(PathBuf, bool), String> {
    let ext = match format {
        "gp5" | "" => "gp5",
        "midi" | "mid" => "mid",
        "ascii" | "txt" => "txt",
        _ => return Err(format!("Formato no soportado: '{format}'. Usa gp5, mid o txt.")),
    };
    let raw = if let Some(mut path) = path {
        if ext != "gp5" && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gp5")) {
            return Err("Elige un archivo de exportación distinto de la partitura GP5.".into());
        }
        path.set_extension(ext);
        path
    } else {
        let score = current.ok_or("Especifica una ruta para guardar la canción nueva.")?;
        if ext == "gp5" { score.clone() } else { score.with_extension(ext) }
    };

    let resolved = resolve_save_path(&raw)?;
    if allowed_roots.is_empty() || !allowed_roots.iter().any(|r| resolved.starts_with(r)) {
        return Err(
            "Ruta de guardado no permitida por MCP: guarda dentro de la carpeta de la partitura abierta o de ~/Library/Application Support/Cuerdas.".into()
        );
    }

    let current_canonical = current.and_then(|p| std::fs::canonicalize(p).ok());
    let is_same_open_score = ext == "gp5"
        && current_canonical.as_ref().is_some_and(|c| c == &resolved);
    let exists = resolved.symlink_metadata().is_ok();
    let overwriting_other = exists && !is_same_open_score;
    if overwriting_other && !overwrite {
        return Err(format!(
            "El archivo destino ya existe ({}). Pasa overwrite: true para confirmar su sobrescritura.",
            resolved.display()
        ));
    }
    Ok((resolved, overwriting_other))
}

/// Without an explicit export destination, derive a sibling of the current score.
pub fn save_destination(
    path: Option<PathBuf>,
    current: Option<&PathBuf>,
    format: &str,
    overwrite: bool,
) -> Result<(PathBuf, bool), String> {
    let roots = allowed_save_roots(current);
    save_destination_with_roots(path, current, format, overwrite, &roots)
}

/// Standalone headless host used when `cuerdas --mcp` runs without an open GUI window.
pub struct HeadlessHost {
    pub song: Song,
    pub path: Option<PathBuf>,
    pub cur: Cursor,
    pub undo_stack: Vec<(Song, Cursor)>,
    pub redo_stack: Vec<(Song, Cursor)>,
    pub dirty: bool,
    pub status: String,
}

impl Default for HeadlessHost {
    fn default() -> Self {
        Self {
            song: Song::new_blank(),
            path: None,
            cur: Cursor { string: 1, ..Default::default() },
            undo_stack: vec![],
            redo_stack: vec![],
            dirty: false,
            status: "Modo headless (sin ventana GUI abierta).".into(),
        }
    }
}

impl ActionHost for HeadlessHost {
    fn is_dirty(&self) -> bool { self.dirty }
    fn song(&self) -> &Song { &self.song }
    fn song_mut(&mut self) -> &mut Song { &mut self.song }
    fn cursor(&self) -> Cursor { self.cur }
    fn set_cursor(&mut self, cur: Cursor) {
        self.cur = cur;
        self.cur.track = self.cur.track.min(self.song.tracks.len().saturating_sub(1));
        self.cur.measure = self.cur.measure.min(self.song.headers.len().saturating_sub(1));
        self.cur.voice = self.cur.voice.min(1);
        let max_beat = self
            .song
            .tracks
            .get(self.cur.track)
            .and_then(|t| t.measures.get(self.cur.measure))
            .map(|m| m.voices[self.cur.voice].len())
            .unwrap_or(0);
        self.cur.beat = self.cur.beat.min(max_beat);
        let ns = self.song.tracks.get(self.cur.track).map(|t| t.strings.len() as u8).unwrap_or(6);
        self.cur.string = self.cur.string.clamp(1, ns.max(1));
    }
    fn snapshot(&mut self) {
        self.undo_stack.push((self.song.clone(), self.cur));
        if self.undo_stack.len() > 200 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.dirty = true;
    }
    fn undo(&mut self) -> bool {
        if let Some((s, c)) = self.undo_stack.pop() {
            self.redo_stack.push((std::mem::replace(&mut self.song, s), self.cur));
            self.set_cursor(c);
            self.dirty = true;
            true
        } else {
            false
        }
    }
    fn redo(&mut self) -> bool {
        if let Some((s, c)) = self.redo_stack.pop() {
            self.undo_stack.push((std::mem::replace(&mut self.song, s), self.cur));
            self.set_cursor(c);
            self.dirty = true;
            true
        } else {
            false
        }
    }
    fn open_file(&mut self, path: PathBuf) -> Result<(), String> {
        let s = crate::load_file(&path)?;
        self.song = s;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        // Only bind save path if it is natively .gp5 (never overwrite .gpx/.gp3/.gp4 in place!)
        self.path = if ext == "gp5" { Some(path.clone()) } else { None };
        self.cur = Cursor { string: 1, ..Default::default() };
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.dirty = false;
        self.status = format!("Abierto (headless): {}", path.display());
        Ok(())
    }
    fn save_file(&mut self, path: Option<PathBuf>, format: &str, overwrite: bool) -> Result<PathBuf, String> {
        let format = format.to_ascii_lowercase();
        let (p, _) = save_destination(path, self.path.as_ref(), &format, overwrite)?;
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        match format.as_str() {
            "mid" | "midi" => {
                std::fs::write(&p, player::to_midi(&self.song)).map_err(|e| e.to_string())?;
            }
            "txt" | "ascii" => {
                std::fs::write(&p, crate::ascii_tab(&self.song, self.cur.track)).map_err(|e| e.to_string())?;
            }
            "gp5" | "" => {
                std::fs::write(&p, gp::write_gp5(&self.song)).map_err(|e| e.to_string())?;
                self.path = Some(p.clone());
                self.dirty = false;
            }
            other => {
                return Err(format!("Formato de guardado no soportado: '{other}' (usa 'gp5', 'mid' o 'txt')."));
            }
        }
        Ok(p)
    }
    fn play(&mut self, _from: usize, _end: Option<usize>, _looped: Option<bool>, _speed: Option<f32>, _metronome: Option<bool>) -> Result<String, String> {
        Err("La reproducción en vivo requiere tener abierta la app GUI de Cuerdas.".into())
    }
    fn stop(&mut self) {}
    fn status_json(&self) -> Value {
        json!({
            "mode": "headless",
            "live_gui": false,
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "dirty": self.dirty,
            "playing": false,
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
    fn sync_track_audio(&mut self, _track_idx: usize) {}
    fn reset_new_song(&mut self, song: Song) {
        self.song = song;
        self.path = None;
        self.cur = Cursor { string: 1, ..Default::default() };
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.dirty = true;
    }
    fn apply_transcription(&mut self, res: TranscribeResult, replace_song: bool) -> usize {
        self.snapshot();
        let first_track = transcribe::apply_result_to_song(&mut self.song, res, replace_song);
        if replace_song {
            self.path = None;
        }
        self.set_cursor(Cursor { track: first_track, measure: 0, voice: 0, beat: 0, string: 1 });
        first_track
    }
}

fn parse_time_sig_den(val: u64) -> Result<u8, String> {
    match val {
        1 | 2 | 4 | 8 | 16 | 32 => Ok(val as u8),
        _ => Err(format!("Denominador de compás inválido '{val}' (usa 1, 2, 4, 8, 16 o 32).")),
    }
}

pub fn parse_transcribe_options(p: &Value) -> Result<TranscribeOptions, String> {
    let Some(path_str) = p.get("path").and_then(|x| x.as_str()) else {
        return Err("Falta el parámetro 'path' con la ruta al archivo de audio.".into());
    };
    let stems: Vec<String> = p
        .get("stems")
        .and_then(|x| x.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_ascii_lowercase())).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["guitar".into()]);
    let time_sig_den = match p.get("time_sig_den").and_then(|x| x.as_u64()) {
        Some(d) => match d {
            2 | 4 | 8 => d as u8,
            _ => return Err(format!("Denominador de compás no soportado para transcripción: '{d}' (usa 2, 4 u 8).")),
        },
        None => 4,
    };
    let replace_song = p.get("replace_song").and_then(|x| x.as_bool()).unwrap_or(true);
    Ok(TranscribeOptions {
        input_path: PathBuf::from(path_str),
        stems,
        skip_separation: p.get("skip_separation").and_then(|x| x.as_bool()).unwrap_or(false),
        start_sec: p.get("start_sec").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
        duration_sec: p.get("duration_sec").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
        manual_bpm: p.get("bpm").and_then(|x| x.as_f64()).filter(|&b| b > 20.0).map(|b| b as f32),
        time_sig_num: p.get("time_sig_num").and_then(|x| x.as_u64()).unwrap_or(4).clamp(1, 16) as u8,
        time_sig_den,
        grid_div: if p.get("grid_div").and_then(|x| x.as_u64()) == Some(8) { 8 } else { 16 },
        sensitivity: p.get("sensitivity").and_then(|x| x.as_f64()).unwrap_or(0.55) as f32,
        guitar_tuning: p
            .get("guitar_tuning")
            .and_then(|x| x.as_str())
            .unwrap_or("Guitar Standard Tuning")
            .to_string(),
        replace_song,
    })
}

/// Dispatch a pending IPC payload received by the GUI thread.
pub fn dispatch_pending(host: &mut dyn ActionHost, payload: PendingPayload) -> ActionResponse {
    match payload {
        PendingPayload::Action(req) => dispatch_action(host, &req.op, &req.params),
        PendingPayload::ApplyTranscription { result, replace_song } => {
            let bpm = result.bpm;
            let total_notes = result.total_notes;
            let count = result.tracks.len();
            let first_track = host.apply_transcription(result, replace_song);
            host.set_status(format!("Audio transcrito ({count} pista(s), {total_notes} notas, {bpm} BPM)."));
            ActionResponse::ok(json!({
                "bpm": bpm,
                "tracks_added": count,
                "total_notes": total_notes,
                "first_track": first_track + 1,
                "overview": song_overview(host.song(), host.cursor()),
            }))
        }
    }
}

/// Dispatch any MCP composition tool against either the live GUI or headless host.
pub fn dispatch_action(host: &mut dyn ActionHost, op: &str, p: &Value) -> ActionResponse {
    if matches!(op, "open_file" | "new_song") && host.is_dirty() {
        return ActionResponse::err("Hay cambios sin guardar. Guarda la partitura con save_file en formato gp5 antes de reemplazarla.");
    }
    match op {
        "get_status" => ActionResponse::ok(host.status_json()),
        "get_song_overview" => ActionResponse::ok(song_overview(host.song(), host.cursor())),
        "read_measures" => {
            let n = host.song().headers.len().max(1);
            let from = p.get("from_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let to = p.get("to_measure").and_then(|x| x.as_u64()).unwrap_or(n as u64).max(1) as usize - 1;
            if let Some(ti1) = p.get("track").and_then(|x| x.as_u64()) {
                match compose::format_measures(host.song(), ti1.saturating_sub(1) as usize, from, to) {
                    Ok(v) => ActionResponse::ok(v),
                    Err(e) => ActionResponse::err(e),
                }
            } else {
                let mut all = vec![];
                for ti in 0..host.song().tracks.len() {
                    if let Ok(v) = compose::format_measures(host.song(), ti, from, to) {
                        all.push(v);
                    }
                }
                ActionResponse::ok(json!({ "tracks": all }))
            }
        }
        "analyze_section" => {
            let n = host.song().headers.len().max(1);
            let from = p.get("from_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let to = p.get("to_measure").and_then(|x| x.as_u64()).unwrap_or(n as u64).max(1) as usize - 1;
            ActionResponse::ok(compose::analyze_section(host.song(), from, to))
        }
        "new_song" => {
            let num = p.get("time_sig_num").and_then(|x| x.as_u64()).unwrap_or(4).clamp(1, 32) as u8;
            let den = match parse_time_sig_den(p.get("time_sig_den").and_then(|x| x.as_u64()).unwrap_or(4)) {
                Ok(d) => d,
                Err(e) => return ActionResponse::err(e),
            };
            let bars = p.get("measures").and_then(|x| x.as_u64()).unwrap_or(8).clamp(1, 256) as usize;
            let mut s = Song::new_blank();
            if let Some(t) = p.get("title").and_then(|x| x.as_str()) { s.title = t.to_string(); }
            if let Some(a) = p.get("artist").and_then(|x| x.as_str()) { s.artist = a.to_string(); }
            if let Some(tp) = p.get("tempo").and_then(|x| x.as_u64()) { s.tempo = tp.clamp(20, 400) as u32; }
            s.headers.clear();
            s.tracks[0].measures.clear();
            for _ in 0..bars {
                s.headers.push(Header { num, den, ..Default::default() });
                s.tracks[0].measures.push(Measure::default());
            }
            if let Some(tn) = p.get("track_name").and_then(|x| x.as_str()) {
                s.tracks[0].name = tn.to_string();
            }
            if let Some(prog) = p.get("program").and_then(|x| x.as_u64()) {
                s.tracks[0].program = prog.min(127) as u8;
            }
            host.stop();
            host.reset_new_song(s);
            host.set_status("Nueva canción creada desde MCP.".into());
            ActionResponse::ok(song_overview(host.song(), host.cursor()))
        }
        "open_file" => {
            let Some(path) = p.get("path").and_then(|x| x.as_str()) else {
                return ActionResponse::err("Falta el parámetro 'path'.");
            };
            match host.open_file(PathBuf::from(path)) {
                Ok(()) => ActionResponse::ok(song_overview(host.song(), host.cursor())),
                Err(e) => ActionResponse::err(e),
            }
        }
        "save_file" => {
            let path = p.get("path").and_then(|x| x.as_str()).map(PathBuf::from);
            let format = p.get("format").and_then(|x| x.as_str()).unwrap_or("gp5");
            let overwrite = p.get("overwrite").and_then(|x| x.as_bool()).unwrap_or(false);
            match host.save_file(path, format, overwrite) {
                Ok(saved) => ActionResponse::ok(json!({ "saved_path": saved.display().to_string(), "format": format })),
                Err(e) => ActionResponse::err(e),
            }
        }
        "set_song_metadata" => {
            let new_tsig = match (
                p.get("time_sig_num").and_then(|x| x.as_u64()),
                p.get("time_sig_den").and_then(|x| x.as_u64()),
            ) {
                (Some(num), Some(den)) => match parse_time_sig_den(den) {
                    Ok(d) => Some((num.clamp(1, 32) as u8, d)),
                    Err(e) => return ActionResponse::err(e),
                },
                _ => None,
            };
            let has_measure_fields = new_tsig.is_some()
                || p.get("marker").is_some()
                || p.get("repeat_open").is_some()
                || p.get("repeat_close").is_some()
                || p.get("double_bar").is_some();

            host.snapshot();
            let s = host.song_mut();
            if let Some(v) = p.get("title").and_then(|x| x.as_str()) { s.title = v.to_string(); }
            if let Some(v) = p.get("subtitle").and_then(|x| x.as_str()) { s.subtitle = v.to_string(); }
            if let Some(v) = p.get("artist").and_then(|x| x.as_str()) { s.artist = v.to_string(); }
            if let Some(v) = p.get("album").and_then(|x| x.as_str()) { s.album = v.to_string(); }
            if let Some(tp) = p.get("tempo").and_then(|x| x.as_u64()) { s.tempo = tp.clamp(20, 400) as u32; }
            if let Some(k) = p.get("key").and_then(|x| x.as_i64()) {
                let k = k.clamp(-7, 7) as i8;
                s.key = k;
                if let Some(h0) = s.headers.first_mut() { h0.key = k; }
            }
            if has_measure_fields || p.get("measure").is_some() {
                let m1 = p.get("measure").and_then(|x| x.as_u64()).unwrap_or(1);
                if !s.headers.is_empty() {
                    let mi = (m1.max(1) as usize - 1).min(s.headers.len() - 1);
                    let apply_forward = p.get("apply_forward").and_then(|x| x.as_bool()).unwrap_or(true);
                    if let Some((num, den)) = new_tsig {
                        let old = (s.headers[mi].num, s.headers[mi].den);
                        for k in mi..s.headers.len() {
                            if k > mi && (!apply_forward || (s.headers[k].num, s.headers[k].den) != old) { break; }
                            s.headers[k].num = num;
                            s.headers[k].den = den;
                        }
                    }
                    if let Some(mk) = p.get("marker").and_then(|x| x.as_str()) {
                        s.headers[mi].marker = if mk.trim().is_empty() {
                            None
                        } else {
                            Some(Marker { title: mk.trim().to_string(), color: [200, 0, 0] })
                        };
                    }
                    if let Some(ro) = p.get("repeat_open").and_then(|x| x.as_bool()) {
                        s.headers[mi].repeat_open = ro;
                    }
                    if let Some(rc) = p.get("repeat_close").and_then(|x| x.as_u64()) {
                        s.headers[mi].repeat_close = rc.min(99) as u8;
                    }
                    if let Some(db) = p.get("double_bar").and_then(|x| x.as_bool()) {
                        s.headers[mi].double_bar = db;
                    }
                }
            }
            host.set_status("Metadatos actualizados desde MCP.".into());
            ActionResponse::ok(song_overview(host.song(), host.cursor()))
        }
        "add_track" => {
            let measures = host.song().headers.len();
            let idx = host.song().tracks.len();
            let name = p.get("name").and_then(|x| x.as_str()).map(|s| s.to_string()).unwrap_or_else(|| format!("Pista {}", idx + 1));
            let mut t = Track::guitar(&name, measures);
            let palette = [[255, 0, 0], [0, 128, 255], [0, 170, 0], [200, 120, 0], [150, 0, 200], [0, 160, 160]];
            t.color = palette[idx % palette.len()];
            // Validate all track parameters BEFORE snapshot/mutation!
            if let Err(e) = apply_track_params(&mut t, p) {
                return ActionResponse::err(e);
            }
            host.stop();
            host.snapshot();
            host.song_mut().tracks.push(t);
            let new_idx = host.song().tracks.len() - 1;
            host.sync_track_audio(new_idx);
            host.set_status(format!("Pista '{}' añadida desde MCP.", host.song().tracks[new_idx].name));
            ActionResponse::ok(json!({
                "track": new_idx + 1,
                "name": host.song().tracks[new_idx].name,
                "program": host.song().tracks[new_idx].program,
                "percussion": host.song().tracks[new_idx].percussion,
            }))
        }
        "update_track" => {
            let ti = p.get("track").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            if ti >= host.song().tracks.len() {
                return ActionResponse::err(format!("Pista {} no existe.", ti + 1));
            }
            // Clone and validate atomically before touching song state or undo stack
            let mut updated = host.song().tracks[ti].clone();
            if let Err(e) = apply_track_params(&mut updated, p) {
                return ActionResponse::err(e);
            }
            host.stop();
            host.snapshot();
            host.song_mut().tracks[ti] = updated;
            host.song_mut().normalize();
            host.sync_track_audio(ti);
            host.set_status(format!("Pista {} actualizada desde MCP.", ti + 1));
            ActionResponse::ok(song_overview(host.song(), host.cursor()))
        }
        "insert_or_delete_measures" => {
            let mode = p.get("action").and_then(|x| x.as_str()).unwrap_or("append");
            if !matches!(mode, "append" | "insert" | "delete") {
                return ActionResponse::err(format!("Acción inválida '{mode}' (usa append, insert o delete)."));
            }
            let count = p.get("count").and_then(|x| x.as_u64()).unwrap_or(1).clamp(1, 256) as usize;
            host.stop();
            host.snapshot();
            match mode {
                "append" => {
                    for _ in 0..count {
                        let n = host.song().headers.len();
                        host.song_mut().add_measure(n);
                    }
                }
                "insert" => {
                    let at = p.get("at_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
                    for _ in 0..count {
                        host.song_mut().add_measure(at);
                    }
                }
                "delete" => {
                    let at = p.get("at_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
                    for _ in 0..count {
                        host.song_mut().remove_measure(at);
                    }
                }
                _ => unreachable!(),
            }
            let cur = host.cursor();
            host.set_cursor(cur);
            ActionResponse::ok(json!({ "measures_total": host.song().headers.len() }))
        }
        "write_measures" => {
            let ti = p.get("track").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            if ti >= host.song().tracks.len() {
                return ActionResponse::err(format!("Pista {} no existe (hay {}).", ti + 1, host.song().tracks.len()));
            }
            let start_m = p.get("start_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let voice = (p.get("voice").and_then(|x| x.as_u64()).unwrap_or(1).clamp(1, 2) - 1) as usize;
            let mut hand = p.get("preferred_fret").and_then(|x| x.as_u64()).map(|x| x.min(24) as u8);
            let Some(measures_arr) = p.get("measures").and_then(|x| x.as_array()) else {
                return ActionResponse::err("Falta el arreglo 'measures' (cada elemento es un arreglo de beats o un objeto { beats, marker?, time_sig_num?, time_sig_den? }).");
            };
            if measures_arr.is_empty() {
                return ActionResponse::err("El arreglo 'measures' está vacío.");
            }

            let track_meta = host.song().tracks[ti].clone();
            let mut parsed: Vec<(Option<Vec<Beat>>, Option<String>, Option<(u8, u8)>)> = vec![];
            for (offset, mv) in measures_arr.iter().enumerate() {
                let (beats_opt, marker, tsig) = if let Some(arr) = mv.as_array() {
                    (Some(arr.as_slice()), None, None)
                } else if let Some(obj) = mv.as_object() {
                    let b_opt = obj.get("beats").and_then(|x| x.as_array()).map(|v| v.as_slice());
                    let mk = obj.get("marker").and_then(|x| x.as_str()).map(|s| s.to_string());
                    let ts = match (obj.get("time_sig_num").and_then(|x| x.as_u64()), obj.get("time_sig_den").and_then(|x| x.as_u64())) {
                        (Some(a), Some(b)) => match parse_time_sig_den(b) {
                            Ok(d) => Some((a.clamp(1, 32) as u8, d)),
                            Err(e) => return ActionResponse::err(format!("Compás {}: {e}", start_m + offset + 1)),
                        },
                        _ => None,
                    };
                    (b_opt, mk, ts)
                } else {
                    return ActionResponse::err(format!("Compás {} inválido.", start_m + offset + 1));
                };
                let parsed_beats = if let Some(beats_slice) = beats_opt {
                    match compose::parse_beats(&track_meta, beats_slice, &mut hand) {
                        Ok(b) => Some(b),
                        Err(e) => return ActionResponse::err(format!("Compás {}: {e}", start_m + offset + 1)),
                    }
                } else {
                    None
                };
                parsed.push((parsed_beats, marker, tsig));
            }

            host.stop();
            host.snapshot();
            while host.song().headers.len() < start_m + parsed.len() {
                let n = host.song().headers.len();
                host.song_mut().add_measure(n);
            }
            let mut warnings = vec![];
            for (offset, (beats_opt, marker, tsig)) in parsed.into_iter().enumerate() {
                let mi = start_m + offset;
                if let Some((num, den)) = tsig {
                    host.song_mut().headers[mi].num = num;
                    host.song_mut().headers[mi].den = den;
                }
                if let Some(mk) = marker {
                    host.song_mut().headers[mi].marker = if mk.trim().is_empty() {
                        None
                    } else {
                        Some(Marker { title: mk, color: [200, 0, 0] })
                    };
                }
                if let Some(beats) = beats_opt {
                    host.song_mut().tracks[ti].measures[mi].voices[voice] = beats;
                }
                let got = host.song().tracks[ti].measures[mi].ticks(voice);
                let exp = host.song().headers[mi].length();
                if got != exp && got > 0 {
                    warnings.push(format!("Compás {}: suma {got} ticks (compás espera {exp} ticks)", mi + 1));
                }
            }
            host.song_mut().normalize();
            host.song_mut().resolve_ties();
            let mut cur = host.cursor();
            cur.track = ti;
            cur.measure = start_m;
            cur.voice = voice;
            cur.beat = 0;
            host.set_cursor(cur);
            host.set_status(format!("Escritos {} compás(es) en pista {} desde MCP.", measures_arr.len(), ti + 1));
            ActionResponse::ok(json!({
                "track": ti + 1,
                "written_measures": [start_m + 1, start_m + measures_arr.len()],
                "warnings": warnings,
            }))
        }
        "copy_measures" => {
            let src_t = p.get("source_track").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let dst_t = p.get("dest_track").and_then(|x| x.as_u64()).map(|x| x.max(1) as usize - 1).unwrap_or(src_t);
            let from = p.get("from_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let to = p.get("to_measure").and_then(|x| x.as_u64()).unwrap_or((from + 1) as u64).max(1) as usize - 1;
            let dest = p.get("dest_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let times = p.get("times").and_then(|x| x.as_u64()).unwrap_or(1).clamp(1, 32) as usize;
            if src_t >= host.song().tracks.len() || dst_t >= host.song().tracks.len() {
                return ActionResponse::err("Índice de pista fuera de rango.");
            }
            let n = host.song().headers.len();
            if n == 0 {
                return ActionResponse::err("La canción no tiene compases para copiar.");
            }
            let a = from.min(n - 1);
            let b = to.min(n - 1).max(a);
            let slice = host.song().tracks[src_t].measures[a..=b].to_vec();
            let span = slice.len();
            host.stop();
            host.snapshot();
            while host.song().headers.len() < dest + span * times {
                let len = host.song().headers.len();
                host.song_mut().add_measure(len);
            }
            for rep in 0..times {
                for (k, m) in slice.iter().enumerate() {
                    host.song_mut().tracks[dst_t].measures[dest + rep * span + k] = m.clone();
                }
            }
            host.song_mut().normalize();
            host.song_mut().resolve_ties();
            host.set_status(format!("Copiados compases {}–{} hacia {} (x{}).", a + 1, b + 1, dest + 1, times));
            ActionResponse::ok(json!({ "copied_count": span * times, "dest_start": dest + 1 }))
        }
        "transpose_section" => {
            let semis = p.get("semitones").and_then(|x| x.as_i64()).unwrap_or(0).clamp(-24, 24) as i32;
            let all = p.get("all_tracks").and_then(|x| x.as_bool()).unwrap_or(false);
            let ti = p.get("track").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            if !all && ti >= host.song().tracks.len() {
                return ActionResponse::err(format!("Pista {} no existe (hay {}).", ti + 1, host.song().tracks.len()));
            }
            let n = host.song().headers.len();
            if n == 0 {
                return ActionResponse::err("La canción no tiene compases.");
            }
            let from = p.get("from_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let to = p.get("to_measure").and_then(|x| x.as_u64()).unwrap_or(n as u64).max(1) as usize - 1;
            let a = from.min(n - 1);
            let b = to.min(n - 1).max(a);
            host.stop();
            host.snapshot();
            for (k, t) in host.song_mut().tracks.iter_mut().enumerate() {
                if (!all && k != ti) || t.percussion {
                    continue;
                }
                compose::transpose_track_range(t, a, b, semis);
            }
            host.song_mut().resolve_ties();
            host.set_status(format!("Transpuesto {semis:+} semitonos en compases {}–{}.", a + 1, b + 1));
            ActionResponse::ok(json!({ "semitones": semis, "range": [a + 1, b + 1] }))
        }
        "harmonize_section" => {
            let src = p.get("source_track").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let n = host.song().headers.len();
            if n == 0 {
                return ActionResponse::err("La canción no tiene compases.");
            }
            if src >= host.song().tracks.len() {
                return ActionResponse::err(format!("Pista origen {} no existe.", src + 1));
            }
            if host.song().tracks[src].percussion {
                return ActionResponse::err("No se puede armonizar una pista de percusión.");
            }
            let from = p.get("from_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
            let to = p.get("to_measure").and_then(|x| x.as_u64()).unwrap_or(n as u64).max(1) as usize - 1;
            let interval = p.get("interval").and_then(|x| x.as_i64()).unwrap_or(3) as i32;
            let root = p.get("scale_root").and_then(|x| x.as_str()).unwrap_or("E");
            let mode = p.get("scale_mode").and_then(|x| x.as_str()).unwrap_or("minor");
            let pref = p.get("preferred_fret").and_then(|x| x.as_u64()).map(|x| x.min(24) as u8);

            // Validate root, mode, and destination track BEFORE snapshot/mutation so errors never leave orphan tracks!
            if compose::parse_root_pc(root).is_none() {
                return ActionResponse::err(format!("Tónica inválida: '{root}'"));
            }
            if !compose::SCALES.iter().any(|s| s.0.eq_ignore_ascii_case(mode)) {
                return ActionResponse::err(format!("Escala desconocida: '{mode}'"));
            }
            let explicit_dst = p.get("dest_track").and_then(|x| x.as_u64()).map(|d1| d1.max(1) as usize - 1);
            if let Some(d) = explicit_dst {
                if d >= host.song().tracks.len() {
                    return ActionResponse::err(format!("Pista destino {} no existe.", d + 1));
                }
                if host.song().tracks[d].percussion {
                    return ActionResponse::err("No se puede armonizar hacia una pista de percusión.");
                }
            }

            host.stop();
            host.snapshot();
            let dst = if let Some(d) = explicit_dst {
                d
            } else {
                let mut t = host.song().tracks[src].clone();
                t.name = p
                    .get("new_track_name")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{} (Armonía {:+})", t.name, interval));
                t.measures = vec![Measure::default(); n];
                t.color = [180, 0, 220];
                host.song_mut().tracks.push(t);
                host.song().tracks.len() - 1
            };
            match compose::harmonize_section(host.song_mut(), src, dst, from, to, interval, root, mode, pref) {
                Ok(cnt) => {
                    host.sync_track_audio(dst);
                    host.set_status(format!("Armonía ({interval:+}, {root} {mode}) generada en pista {}.", dst + 1));
                    ActionResponse::ok(json!({ "dest_track": dst + 1, "notes_written": cnt }))
                }
                Err(e) => ActionResponse::err(e),
            }
        }
        "play_control" => {
            let cmd = p.get("action").and_then(|x| x.as_str()).unwrap_or("play");
            match cmd {
                "play" => {
                    let from = p.get("from_measure").and_then(|x| x.as_u64()).unwrap_or(1).max(1) as usize - 1;
                    let end = p.get("to_measure").and_then(|x| x.as_u64()).map(|x| x.max(1) as usize - 1);
                    let looped = p.get("loop").and_then(|x| x.as_bool());
                    let speed = p.get("speed_percent").and_then(|x| x.as_f64()).map(|x| (x / 100.0).clamp(0.25, 2.0) as f32);
                    let metronome = p.get("metronome").and_then(|x| x.as_bool());
                    match host.play(from, end, looped, speed, metronome) {
                        Ok(msg) => ActionResponse::ok(json!({ "status": msg })),
                        Err(e) => ActionResponse::err(e),
                    }
                }
                "stop" => {
                    host.stop();
                    ActionResponse::ok(json!({ "status": "stopped" }))
                }
                "set_cursor" => {
                    let mut c = host.cursor();
                    if let Some(t) = p.get("track").and_then(|x| x.as_u64()) { c.track = t.max(1) as usize - 1; }
                    if let Some(m) = p.get("measure").and_then(|x| x.as_u64()) { c.measure = m.max(1) as usize - 1; }
                    if let Some(v) = p.get("voice").and_then(|x| x.as_u64()) { c.voice = (v.clamp(1, 2) - 1) as usize; }
                    if let Some(b) = p.get("beat").and_then(|x| x.as_u64()) { c.beat = b.max(1) as usize - 1; }
                    if let Some(s) = p.get("string").and_then(|x| x.as_u64()) { c.string = s.clamp(1, 7) as u8; }
                    host.set_cursor(c);
                    ActionResponse::ok(host.status_json())
                }
                _ => ActionResponse::err(format!("Acción de reproducción inválida: '{cmd}'")),
            }
        }
        "undo_or_redo" => {
            let redo = p.get("action").and_then(|x| x.as_str()) == Some("redo");
            host.stop();
            let ok = if redo { host.redo() } else { host.undo() };
            ActionResponse::ok(json!({ "performed": ok, "action": if redo { "redo" } else { "undo" } }))
        }
        "import_audio_to_tab" => {
            // Headless path (live GUI runs run_transcribe_sync on the IPC client worker thread instead!)
            let opts = match parse_transcribe_options(p) {
                Ok(o) => o,
                Err(e) => return ActionResponse::err(e),
            };
            let replace_song = opts.replace_song;
            match transcribe::run_transcribe_sync(&opts, |_, _| {}) {
                Ok(res) => dispatch_pending(host, PendingPayload::ApplyTranscription { result: res, replace_song }),
                Err(e) => ActionResponse::err(e),
            }
        }
        _ => ActionResponse::err(format!("Operación desconocida: '{op}'")),
    }
}

fn apply_track_params(t: &mut Track, p: &Value) -> Result<(), String> {
    if let Some(name) = p.get("name").and_then(|x| x.as_str()) {
        t.name = name.to_string();
    }
    if let Some(perc) = p.get("percussion").and_then(|x| x.as_bool()) {
        t.percussion = perc;
        if perc {
            t.strings = vec![0; 6];
            t.channel = 9;
        } else if t.strings.iter().all(|&s| s == 0) {
            t.strings = vec![64, 59, 55, 50, 45, 40];
        }
    }
    if !t.percussion {
        if let Some(preset) = p.get("tuning_preset").and_then(|x| x.as_str()) {
            let low_q = preset.to_ascii_lowercase();
            let found = data::TUNINGS
                .iter()
                .find(|(nm, _, _)| nm.to_ascii_lowercase().contains(&low_q))
                .ok_or_else(|| format!("Afinación predefinida no encontrada: '{preset}'"))?;
            t.strings = found.1.iter().rev().cloned().collect();
            if p.get("program").is_none() {
                t.program = found.2;
            }
        }
        if let Some(tuning_arr) = p.get("tuning").and_then(|x| x.as_array()) {
            let mut pitches = vec![];
            for item in tuning_arr {
                let pitch = item
                    .as_str()
                    .and_then(compose::parse_pitch)
                    .or_else(|| item.as_u64().filter(|&n| n <= 127).map(|n| n as u8))
                    .ok_or_else(|| format!("Nota de afinación inválida: {item}"))?;
                pitches.push(pitch);
            }
            if pitches.len() < 4 || pitches.len() > 7 {
                return Err("La afinación debe tener entre 4 y 7 cuerdas (de aguda a grave, ej. ['E4','B3','G3','D3','A2','E2']).".into());
            }
            // Only auto-reverse when majority of adjacent pairs are ascending (preserves re-entrant banjo/ukulele!)
            let asc = pitches.windows(2).filter(|w| w[0] < w[1]).count();
            let desc = pitches.windows(2).filter(|w| w[0] > w[1]).count();
            if asc > desc {
                pitches.reverse();
            }
            t.strings = pitches;
        }
    }
    if let Some(prog) = p.get("program").and_then(|x| x.as_u64()) {
        t.program = prog.min(127) as u8;
    } else if let Some(inst) = p.get("instrument").and_then(|x| x.as_str()) {
        let q = inst.to_ascii_lowercase();
        if let Some((idx, _)) = data::GM.iter().enumerate().find(|(_, nm)| nm.to_ascii_lowercase().contains(&q)) {
            t.program = idx as u8;
        } else {
            return Err(format!("Instrumento GM no encontrado: '{inst}'"));
        }
    }
    if let Some(capo) = p.get("capo").and_then(|x| x.as_u64()) { t.capo = capo.min(24) as u8; }
    if let Some(frets) = p.get("frets").and_then(|x| x.as_u64()) { t.frets = frets.clamp(12, 36) as u8; }
    if let Some(vol) = p.get("volume").and_then(|x| x.as_u64()) { t.volume = vol.min(127) as u8; }
    if let Some(pan) = p.get("pan").and_then(|x| x.as_u64()) { t.pan = pan.min(127) as u8; }
    if let Some(cho) = p.get("chorus").and_then(|x| x.as_u64()) { t.chorus = cho.min(127) as u8; }
    if let Some(rev) = p.get("reverb").and_then(|x| x.as_u64()) { t.reverb = rev.min(127) as u8; }
    if let Some(m) = p.get("mute").and_then(|x| x.as_bool()) { t.mute = m; }
    if let Some(s) = p.get("solo").and_then(|x| x.as_bool()) { t.solo = s; }
    Ok(())
}

pub fn song_overview(s: &Song, cur: Cursor) -> Value {
    let tracks: Vec<Value> = s
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let note_count: usize = t
                .measures
                .iter()
                .map(|m| m.voices.iter().map(|v| v.iter().map(|b| b.notes.len()).sum::<usize>()).sum::<usize>())
                .sum();
            let inst_name = if t.percussion {
                "Percussion (GM Kit)"
            } else {
                data::GM.get(t.program as usize).copied().unwrap_or("Unknown")
            };
            json!({
                "track": i + 1,
                "name": t.name,
                "percussion": t.percussion,
                "program": t.program,
                "instrument": inst_name,
                "tuning": if t.percussion { vec![] } else { t.strings.iter().map(|&p| pitch_name(p)).collect() },
                "capo": t.capo,
                "volume": t.volume,
                "pan": t.pan,
                "chorus": t.chorus,
                "reverb": t.reverb,
                "mute": t.mute,
                "solo": t.solo,
                "note_count": note_count,
            })
        })
        .collect();

    let markers: Vec<Value> = s
        .headers
        .iter()
        .enumerate()
        .filter_map(|(i, h)| h.marker.as_ref().map(|m| json!({ "measure": i + 1, "title": m.title })))
        .collect();

    let time_sigs: Vec<Value> = s
        .headers
        .iter()
        .enumerate()
        .filter(|(i, h)| *i == 0 || (s.headers[*i - 1].num, s.headers[*i - 1].den) != (h.num, h.den))
        .map(|(i, h)| json!({ "measure": i + 1, "time_sig": format!("{}/{}", h.num, h.den) }))
        .collect();

    json!({
        "title": s.title,
        "subtitle": s.subtitle,
        "artist": s.artist,
        "album": s.album,
        "tempo": s.tempo,
        "key": s.key,
        "measures": s.headers.len(),
        "time_signatures": time_sigs,
        "markers": markers,
        "tracks": tracks,
        "cursor": {
            "track": cur.track + 1,
            "measure": cur.measure + 1,
            "voice": cur.voice + 1,
            "beat": cur.beat + 1,
            "string": cur.string,
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn headless_replacement_requires_saving_the_score() {
        let mut host = HeadlessHost::default();
        let dir = std::env::temp_dir().join(format!("cuerdas-replacement-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let score = dir.join("original.gp5");
        host.path = Some(score.clone());
        std::fs::write(&score, gp::write_gp5(&host.song)).unwrap();
        host.save_file(Some(score.clone()), "gp5", false).unwrap();
        assert!(dispatch_action(&mut host, "set_song_metadata", &json!({"title": "Borrador"})).ok);
        host.save_file(None, "mid", false).unwrap();
        let open = json!({"path": score});
        for op in ["open_file", "new_song"] {
            let result = dispatch_action(&mut host, op, &open);
            assert!(result.error.unwrap().contains("sin guardar"));
            assert_eq!(host.song.title, "Borrador");
            assert!(!host.undo_stack.is_empty());
            assert!(host.dirty);
        }
        host.save_file(None, "gp5", false).unwrap();
        assert!(dispatch_action(&mut host, "open_file", &open).ok);
        assert_eq!(host.song.title, "Borrador");
        assert!(dispatch_action(&mut host, "new_song", &json!({"title": "Otra"})).ok);
        assert_eq!(host.song.title, "Otra");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn exports_preserve_the_open_gp5() {
        let dir = std::env::temp_dir().join(format!("cuerdas-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut host = HeadlessHost::default();
        let score = dir.join("score.gp5");
        host.path = Some(score.clone());
        std::fs::write(&score, gp::write_gp5(&host.song)).unwrap();
        let original = std::fs::read(&score).unwrap();
        for (format, ext) in [("midi", "mid"), ("ascii", "txt")] {
            let export = host.save_file(None, format, false).unwrap();
            assert_eq!(export, std::fs::canonicalize(score.with_extension(ext)).unwrap());
            assert!(export.is_file());
            assert!(host.save_file(Some(score.clone()), format, true).is_err());
            assert_eq!(std::fs::read(&score).unwrap(), original);
            assert_eq!(host.path.as_ref(), Some(&score));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_destination_enforces_extension_roots_and_overwrite() {
        let base = std::env::temp_dir().join(format!("cuerdas-save-policy-{}", std::process::id()));
        let allowed = base.join("allowed");
        let outside = base.join("outside");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let open_score = allowed.join("song.gp5");
        std::fs::write(&open_score, b"gp5").unwrap();
        let roots = vec![std::fs::canonicalize(&allowed).unwrap()];

        // Forces extension to match format
        let (p_mid, over) = save_destination_with_roots(
            Some(allowed.join("export.mp3")),
            Some(&open_score),
            "mid",
            false,
            &roots,
        )
        .unwrap();
        assert_eq!(p_mid.extension().and_then(|e| e.to_str()), Some("mid"));
        assert!(!over);

        // Blocks traversal outside allowed roots
        assert!(save_destination_with_roots(
            Some(allowed.join("../outside/escape.gp5")),
            Some(&open_score),
            "gp5",
            true,
            &roots,
        )
        .is_err());

        // Blocks symlink escaping allowed roots
        let link = allowed.join("escape_link.gp5");
        let outside_target = outside.join("target.gp5");
        std::fs::write(&outside_target, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside_target, &link).unwrap();
        assert!(save_destination_with_roots(Some(link), Some(&open_score), "gp5", true, &roots).is_err());

        // Refuses overwriting another file unless overwrite: true
        let other = allowed.join("other.gp5");
        std::fs::write(&other, b"other").unwrap();
        assert!(save_destination_with_roots(Some(other.clone()), Some(&open_score), "gp5", false, &roots).is_err());
        let (_, over_other) = save_destination_with_roots(Some(other), Some(&open_score), "gp5", true, &roots).unwrap();
        assert!(over_other);

        // Saving over the currently open score does not require overwrite: true
        let (_, over_self) = save_destination_with_roots(Some(open_score.clone()), Some(&open_score), "gp5", false, &roots).unwrap();
        assert!(!over_self);

        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn live_unix_socket_roundtrip() {
        let sock = PathBuf::from(format!("/tmp/cuerdas-test-{}.sock", std::process::id()));
        let srv = IpcServer::start_at(sock.clone(), || {}).expect("start IPC server");
        let handle = thread::spawn(move || {
            let mut host = HeadlessHost::default();
            if let Ok(item) = srv.rx.recv_timeout(Duration::from_secs(3)) {
                let resp = dispatch_pending(&mut host, item.payload);
                let _ = item.reply.send(resp);
            }
        });
        match live_request_at(&sock, "get_song_overview", &json!({})) {
            LiveAttempt::Connected(resp) => {
                assert!(resp.ok);
                assert_eq!(resp.result["measures"], 4);
            }
            _ => panic!("expected live Connected response"),
        }
        handle.join().unwrap();
    }

    #[test]
    fn ipc_start_preserves_a_regular_file_at_the_socket_path() {
        let path = std::env::temp_dir().join(format!("cuerdas-file-test-{}", std::process::id()));
        std::fs::write(&path, b"score").unwrap();
        assert!(IpcServer::start_at(path.clone(), || {}).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"score");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn instrument_presets_use_concert_pitch_in_playing_order() {
        for (name, notes) in [
            ("Banjo G Modal Tuning", ["D4", "C4", "G3", "D3", "G4"].as_slice()),
            ("Ukulele C Tuning (re-entrant)", &["A4", "E4", "C4", "G4"]),
            ("Ukulele G (Baritone) Tuning", &["E4", "B3", "G3", "D3"]),
            ("Mandolin Standard Tuning", &["E5", "A4", "D4", "G3"]),
            ("Guitar Lute / Vihuela Tuning", &["E4", "B3", "F#3", "D3", "A2", "E2"]),
            ("Lute / Vihuela Tuning", &["E4", "B3", "F#3", "D3", "A2", "E2"]),
        ] {
            let mut host = HeadlessHost::default();
            assert!(dispatch_action(&mut host, "add_track", &json!({"tuning_preset": name})).ok);
            let pitches: Vec<_> = notes.iter().map(|n| compose::parse_pitch(n).unwrap()).collect();
            assert_eq!(host.song.tracks[1].strings, pitches);
        }
    }

    #[test]
    fn failed_harmonize_leaves_no_orphan_track_and_reentrant_banjo_preserved() {
        let mut host = HeadlessHost::default();
        // Invalid scale_mode must NOT create an orphan track
        let r = dispatch_action(
            &mut host,
            "harmonize_section",
            &json!({ "source_track": 1, "scale_root": "E", "scale_mode": "nonexistent_mode" }),
        );
        assert!(!r.ok);
        assert_eq!(host.song.tracks.len(), 1);
        assert!(host.undo_stack.is_empty());

        // Re-entrant Banjo Open G: D4(62), B3(59), G3(55), D3(50), G4(67) -> must NOT flip upside down!
        let r2 = dispatch_action(
            &mut host,
            "add_track",
            &json!({ "name": "Banjo", "tuning": ["D4", "B3", "G3", "D3", "G4"] }),
        );
        assert!(r2.ok);
        assert_eq!(host.song.tracks[1].strings, vec![62, 59, 55, 50, 67]);

        // Reject invalid save format
        let r3 = dispatch_action(&mut host, "save_file", &json!({ "path": "/tmp/x.mp3", "format": "mp3" }));
        assert!(!r3.ok);
    }
}
