//! Model Context Protocol (MCP) server over stdio (JSON-RPC 2.0).
//! Automatically connects to a live running Cuerdas GUI via Unix socket (`live.sock`)
//! so AI edits appear immediately on screen with full Undo support, and seamlessly falls
//! back to headless in-memory/file mode when the GUI is not running.

use crate::compose;
use crate::data;
use crate::ipc::{self, ActionResponse, HeadlessHost};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

const SERVER_INSTRUCTIONS: &str = "\
Cuerdas es un editor de tablaturas y partituras MIDI estilo Guitar Pro 5 para macOS.
Si la ventana GUI está abierta, todas las ediciones aparecen en vivo y se pueden deshacer con Cmd+Z.
Convenciones importantes:
- Los índices de pistas, compases, voces y cuerdas son 1-based (pista 1, compás 1, cuerda 1 = cuerda más aguda).
- En write_measures puedes escribir notas como 'cuerda:traste' (ej. '6:0', '5:2'), por nombre de nota con auto-digitación inteligente ('E2', 'G3', 'F#4'), o por nombre de batería ('kick', 'snare', 'hihat', 'crash', 'ride').
- En 4/4 un compás suma 3840 ticks (negra=960, corchea=480, semicorchea=240).
- Usa get_song_overview y read_measures antes de editar para respetar afinación, tempo y estilo de la canción.";

pub fn run_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut headless = HeadlessHost::default();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(out, "{}", serde_json::to_string(&err).unwrap_or_default())?;
                out.flush()?;
                continue;
            }
        };
        if let Some(resp) = handle_rpc(&req, &mut headless, true) {
            writeln!(out, "{}", serde_json::to_string(&resp).unwrap_or_default())?;
            out.flush()?;
        }
    }
    Ok(())
}

/// Handle one JSON-RPC 2.0 message. `try_live` toggles connecting to the live GUI socket.
pub fn handle_rpc(req: &Value, headless: &mut HeadlessHost, try_live: bool) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|x| x.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications (no id) never receive a response
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap();

    let result = match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(|x| x.as_str())
                .unwrap_or("2024-11-05");
            Ok(json!({
                "protocolVersion": client_ver,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "cuerdas",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": SERVER_INSTRUCTIONS
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools_list() })),
        "tools/call" => {
            let name = params.get("name").and_then(|x| x.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let resp = execute_tool(name, &args, headless, try_live);
            let text = if resp.ok {
                serde_json::to_string_pretty(&resp.result).unwrap_or_else(|_| resp.result.to_string())
            } else {
                resp.error.unwrap_or_else(|| "Error desconocido".into())
            };
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": !resp.ok
            }))
        }
        "resources/list" => Ok(json!({
            "resources": [
                {
                    "uri": "cuerdas://song/overview",
                    "name": "Resumen de la canción actual",
                    "description": "Metadatos, tempo, compases, secciones y pistas de la canción abierta en Cuerdas.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "cuerdas://reference/instruments",
                    "name": "Catálogo General MIDI, baterías y afinaciones",
                    "description": "Programas GM1 (0–127), notas de percusión GM1 y GM2 (27–87) y afinaciones. En strings_low_to_high las cuerdas se enumeran desde la última hasta la primera por número de cuerda, incluso en afinaciones reentrantes.",
                    "mimeType": "application/json"
                },
                {
                    "uri": "cuerdas://reference/scales",
                    "name": "Escalas soportadas para análisis y armonización",
                    "description": "Modos y escalas disponibles (minor, harmonic_minor, phrygian, dorian, pentatonic_minor, etc.).",
                    "mimeType": "application/json"
                }
            ]
        })),
        "resources/read" => {
            let uri = params.get("uri").and_then(|x| x.as_str()).unwrap_or("");
            match read_resource(uri, headless, try_live) {
                Ok(text) => Ok(json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                })),
                Err(msg) => Err((-32602, msg)),
            }
        }
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, msg)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } }),
    })
}

fn execute_tool(name: &str, args: &Value, headless: &mut HeadlessHost, try_live: bool) -> ActionResponse {
    if try_live {
        match ipc::try_live_request(name, args) {
            ipc::LiveAttempt::Connected(live_resp) => return live_resp,
            ipc::LiveAttempt::Failed(err) => {
                return ActionResponse::err(format!("Error comunicándose con la ventana activa de Cuerdas: {err}"));
            }
            ipc::LiveAttempt::NotRunning => {}
        }
    }
    ipc::dispatch_action(headless, name, args)
}

fn read_resource(uri: &str, headless: &mut HeadlessHost, try_live: bool) -> Result<String, String> {
    match uri {
        "cuerdas://song/overview" => {
            let resp = execute_tool("get_song_overview", &json!({}), headless, try_live);
            if resp.ok {
                Ok(serde_json::to_string_pretty(&resp.result).unwrap_or_default())
            } else {
                Err(resp.error.unwrap_or_else(|| "Error leyendo canción".into()))
            }
        }
        "cuerdas://reference/instruments" => {
            let gm: Vec<Value> = data::GM
                .iter()
                .enumerate()
                .map(|(i, n)| json!({ "program": i, "name": n }))
                .collect();
            let drums: Vec<Value> = data::DRUMS
                .iter()
                .map(|(n, name)| json!({ "midi": n, "name": name }))
                .collect();
            let tunings: Vec<Value> = data::TUNINGS
                .iter()
                .map(|(name, pitches, prog)| json!({ "name": name, "strings_low_to_high": pitches, "default_program": prog }))
                .collect();
            Ok(serde_json::to_string_pretty(&json!({
                "general_midi": gm,
                "drums": drums,
                "tunings": tunings
            }))
            .unwrap_or_default())
        }
        "cuerdas://reference/scales" => {
            let scales: Vec<Value> = compose::SCALES
                .iter()
                .map(|(name, iv)| json!({ "mode": name, "semitones": iv }))
                .collect();
            Ok(serde_json::to_string_pretty(&json!({ "scales": scales })).unwrap_or_default())
        }
        _ => Err(format!("Recurso desconocido: {uri}")),
    }
}

pub fn tools_list() -> Vec<Value> {
    vec![
        json!({
            "name": "get_status",
            "description": "Devuelve el estado de conexión (GUI en vivo o headless), banco SoundFont activo, archivo abierto, estado de reproducción y posición del cursor.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "get_song_overview",
            "description": "Resumen completo de la canción abierta: título, artista, tempo, tonalidad, compases, cambios de ritmo, secciones/marcadores y lista de pistas con afinaciones e instrumentos.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "read_measures",
            "description": "Lee un rango de compases (1-based) de una pista o de todas las pistas, devolviendo ritmos, acordes, notas con cuerda/traste y nombre de nota real (ej. E4), y efectos.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "track": { "type": "integer", "description": "Número de pista (1-based). Si se omite, devuelve todas las pistas." },
                    "from_measure": { "type": "integer", "description": "Compás inicial (1-based, por defecto 1)." },
                    "to_measure": { "type": "integer", "description": "Compás final inclusive (1-based)." }
                }
            }
        }),
        json!({
            "name": "analyze_section",
            "description": "Analiza tonalidad/escalas más probables (mayor, menor, menor armónica, frigia, dórica, pentatónica, blues), histograma de notas, acordes y errores de duración de compás.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_measure": { "type": "integer", "description": "Compás inicial (1-based)." },
                    "to_measure": { "type": "integer", "description": "Compás final inclusive (1-based)." }
                }
            }
        }),
        json!({
            "name": "new_song",
            "description": "Crea una nueva partitura vacía con título, tempo, compás y número de compases iniciales.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "artist": { "type": "string" },
                    "tempo": { "type": "integer", "description": "BPM (20..400)." },
                    "time_sig_num": { "type": "integer", "description": "Numerador del compás (ej. 4, 3, 6, 7)." },
                    "time_sig_den": { "type": "integer", "description": "Denominador del compás (ej. 4, 8)." },
                    "measures": { "type": "integer", "description": "Cantidad inicial de compases (por defecto 8)." },
                    "track_name": { "type": "string" },
                    "program": { "type": "integer", "description": "Programa General MIDI (0..127, ej. 30=Distortion Guitar, 25=Acoustic Steel)." }
                }
            }
        }),
        json!({
            "name": "open_file",
            "description": "Abre un archivo de tablatura (.gp3, .gp4, .gp5, .gpx o .gp) desde disco.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Ruta absoluta al archivo .gp*" }
                }
            }
        }),
        json!({
            "name": "save_file",
            "description": "Guarda la canción en formato .gp5, o exporta a MIDI Formato 1 (.mid) o tablatura ASCII (.txt). Fuerza la extensión según el formato y limita el guardado a la carpeta de la partitura abierta o de Cuerdas.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Ruta destino dentro de la carpeta de la partitura o de Cuerdas (opcional si ya tiene archivo abierto)." },
                    "format": { "type": "string", "enum": ["gp5", "mid", "txt"], "description": "Formato de salida (por defecto gp5)." },
                    "overwrite": { "type": "boolean", "description": "Debe ser true para sobrescribir un archivo existente distinto de la partitura abierta (en GUI además se pide confirmación)." }
                }
            }
        }),
        json!({
            "name": "set_song_metadata",
            "description": "Edita metadatos globales (título, artista, tempo, tonalidad) o propiedades de un compás específico (ritmo, marcador/sección, repeticiones, doble barra).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "subtitle": { "type": "string" },
                    "artist": { "type": "string" },
                    "album": { "type": "string" },
                    "tempo": { "type": "integer" },
                    "key": { "type": "integer", "description": "Armadura (-7 a 7; ej. 1 = G/Em, -1 = F/Dm, 0 = C/Am)." },
                    "measure": { "type": "integer", "description": "Compás objetivo (1-based) para editar marcador, compás o repeticiones." },
                    "time_sig_num": { "type": "integer" },
                    "time_sig_den": { "type": "integer" },
                    "apply_forward": { "type": "boolean" },
                    "marker": { "type": "string", "description": "Nombre de sección (ej. 'Intro', 'Verso', 'Riff Principal'). Cadena vacía lo borra." },
                    "repeat_open": { "type": "boolean" },
                    "repeat_close": { "type": "integer", "description": "Número de repeticiones extra (0 quita el cierre)." },
                    "double_bar": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "add_track",
            "description": "Añade una nueva pista (guitarra, bajo, sinte/lead SNES, cuerdas, batería GM) con instrumento, afinación y mezcla.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "percussion": { "type": "boolean", "description": "true para crear una pista de batería (canal 10 GM)." },
                    "program": { "type": "integer", "description": "Número de programa General MIDI (0..127)." },
                    "instrument": { "type": "string", "description": "Búsqueda por nombre GM (ej. 'Distortion Guitar', 'Electric Bass', 'Lead 1 (square)', 'String Ensemble')." },
                    "tuning_preset": { "type": "string", "description": "Afinación predefinida (ej. 'Dropped D', 'Dropped C', '7 strings', 'Bass Standard')." },
                    "tuning": { "type": "array", "items": { "type": "string" }, "description": "Afinación manual de 4 a 7 cuerdas (ej. ['E4','B3','G3','D3','A2','D2'])." },
                    "capo": { "type": "integer" },
                    "frets": { "type": "integer", "description": "Número de trastes (12..36, por defecto 24)." },
                    "volume": { "type": "integer" },
                    "pan": { "type": "integer" },
                    "chorus": { "type": "integer" },
                    "reverb": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "update_track",
            "description": "Actualiza instrumento, afinación, volumen, panorama, chorus, reverb, mute o solo de una pista existente.",
            "inputSchema": {
                "type": "object",
                "required": ["track"],
                "properties": {
                    "track": { "type": "integer", "description": "Número de pista (1-based)." },
                    "name": { "type": "string" },
                    "percussion": { "type": "boolean" },
                    "program": { "type": "integer" },
                    "instrument": { "type": "string" },
                    "tuning_preset": { "type": "string" },
                    "tuning": { "type": "array", "items": { "type": "string" } },
                    "capo": { "type": "integer" },
                    "frets": { "type": "integer", "description": "Número de trastes (12..36, por defecto 24)." },
                    "volume": { "type": "integer" },
                    "pan": { "type": "integer" },
                    "chorus": { "type": "integer" },
                    "reverb": { "type": "integer" },
                    "mute": { "type": "boolean" },
                    "solo": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "insert_or_delete_measures",
            "description": "Añade compases al final, inserta compases en una posición o borra un rango de compases.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["append", "insert", "delete"] },
                    "at_measure": { "type": "integer", "description": "Compás objetivo (1-based, para insert o delete)." },
                    "count": { "type": "integer", "description": "Cantidad de compases (por defecto 1)." }
                }
            }
        }),
        json!({
            "name": "write_measures",
            "description": "Escribe uno o más compases en una pista y voz. Cada nota acepta 'cuerda:traste' ('6:0'), nota musical auto-digitada ('E2', 'G3'), nombre de batería ('kick', 'snare', 'hihat'), u objeto detallado con efectos (palm_mute, bend, slide, hammer, vibrato, let_ring, harmonic, tremolo, trill, tie, dead, ghost, accent). Expande la canción automáticamente si hace falta.",
            "inputSchema": {
                "type": "object",
                "required": ["track", "start_measure", "measures"],
                "properties": {
                    "track": { "type": "integer", "description": "Número de pista (1-based)." },
                    "start_measure": { "type": "integer", "description": "Compás inicial donde empezar a escribir (1-based)." },
                    "voice": { "type": "integer", "description": "Voz 1 (melodía, por defecto) o 2 (bajo)." },
                    "preferred_fret": { "type": "integer", "description": "Posición preferida en el mástil (0..24) para el auto-digitador." },
                    "measures": {
                        "type": "array",
                        "description": "Arreglo de compases. Cada compás es un arreglo de beats o { beats, marker?, time_sig_num?, time_sig_den? }. Cada beat puede ser string ('E2+B2:8', 'r:4') u objeto { dur: 8, dotted?, tuplet?, rest?, chord?, text?, tempo?, stroke?, tap?, fade_in?, vibrato_wide?, tremolo_bar?, notes: [...] }.",
                        "items": {}
                    }
                }
            }
        }),
        json!({
            "name": "copy_measures",
            "description": "Copia un rango de compases (dentro de la misma pista o hacia otra) repitiéndolo N veces.",
            "inputSchema": {
                "type": "object",
                "required": ["source_track", "from_measure", "to_measure", "dest_measure"],
                "properties": {
                    "source_track": { "type": "integer" },
                    "dest_track": { "type": "integer" },
                    "from_measure": { "type": "integer" },
                    "to_measure": { "type": "integer" },
                    "dest_measure": { "type": "integer" },
                    "times": { "type": "integer", "description": "Cuántas veces pegar consecutivamente (por defecto 1)." }
                }
            }
        }),
        json!({
            "name": "transpose_section",
            "description": "Transpone una pista (o todas las pistas melódicas) N semitonos en un rango de compases.",
            "inputSchema": {
                "type": "object",
                "required": ["semitones"],
                "properties": {
                    "semitones": { "type": "integer", "description": "Semitonos (-24 a +24)." },
                    "track": { "type": "integer" },
                    "all_tracks": { "type": "boolean" },
                    "from_measure": { "type": "integer" },
                    "to_measure": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "harmonize_section",
            "description": "Genera una armonía diatónica (ej. guitarras gemelas en +3ª, -3ª, +5ª, +6ª u octava en cualquier escala/modo) desde una pista origen hacia otra pista (o creando una nueva pista automáticamente).",
            "inputSchema": {
                "type": "object",
                "required": ["source_track", "scale_root", "scale_mode"],
                "properties": {
                    "source_track": { "type": "integer", "description": "Pista origen (1-based)." },
                    "dest_track": { "type": "integer", "description": "Pista destino (1-based). Si se omite, crea una pista nueva." },
                    "new_track_name": { "type": "string" },
                    "from_measure": { "type": "integer" },
                    "to_measure": { "type": "integer" },
                    "interval": { "type": "integer", "description": "Intervalo diatónico (ej. 3 = tercera arriba, -3 = tercera abajo, 5 = quinta, 6 = sexta, 8 = octava)." },
                    "scale_root": { "type": "string", "description": "Tónica (ej. 'E', 'D', 'F#', 'Bb')." },
                    "scale_mode": { "type": "string", "description": "Modo/escala (major, minor, harmonic_minor, phrygian, phrygian_dominant, dorian, mixolydian, lydian, pentatonic_minor, pentatonic_major, blues)." },
                    "preferred_fret": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "play_control",
            "description": "Controla la reproducción en vivo de Cuerdas (play desde un compás o rango en bucle, stop, o mover el cursor a un compás/pista concreto).",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["play", "stop", "set_cursor"] },
                    "from_measure": { "type": "integer" },
                    "to_measure": { "type": "integer" },
                    "loop": { "type": "boolean" },
                    "speed_percent": { "type": "number", "description": "Velocidad de reproducción en porcentaje (25..200)." },
                    "metronome": { "type": "boolean" },
                    "track": { "type": "integer" },
                    "measure": { "type": "integer" },
                    "voice": { "type": "integer" },
                    "beat": { "type": "integer" },
                    "string": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "undo_or_redo",
            "description": "Deshace o rehace el último cambio en la canción (integrado con el historial Undo de la GUI).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["undo", "redo"], "description": "Por defecto 'undo'." }
                }
            }
        }),
        json!({
            "name": "import_audio_to_tab",
            "description": "Transcribe cualquier archivo de audio (.mp3, .wav, .flac, .m4a, .mp4) usando IA local (Demucs 6-stems + Basic Pitch) y genera partitura/tablatura para los instrumentos elegidos (guitar, bass, piano, drums, vocals, other).",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Ruta absoluta al archivo de audio." },
                    "stems": { "type": "array", "items": { "type": "string", "enum": ["guitar", "bass", "piano", "drums", "vocals", "other"] }, "description": "Instrumentos a extraer (por defecto ['guitar'])." },
                    "skip_separation": { "type": "boolean", "description": "true para pistas solistas (omite Demucs y transcribe en segundos)." },
                    "start_sec": { "type": "number", "description": "Segundo inicial del fragmento (por defecto 0)." },
                    "duration_sec": { "type": "number", "description": "Duración en segundos a transcribir (0 = canción completa)." },
                    "bpm": { "type": "number", "description": "BPM manual (omitir o 0 para detección automática)." },
                    "time_sig_num": { "type": "integer" },
                    "time_sig_den": { "type": "integer" },
                    "grid_div": { "type": "integer", "enum": [8, 16], "description": "Cuantización: 8 (corcheas) o 16 (semicorcheas)." },
                    "sensitivity": { "type": "number", "description": "Sensibilidad de detección 0.1..0.9 (por defecto 0.55)." },
                    "guitar_tuning": { "type": "string", "description": "Afinación para guitarra (ej. 'Guitar Standard Tuning', 'Guitar Dropped D Tuning')." },
                    "replace_song": { "type": "boolean", "description": "true crea una canción nueva (por defecto); false agrega las pistas a la canción actual." }
                }
            }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_full_composition_session_headless() {
        let mut h = HeadlessHost::default();

        // 1. initialize
        let init = handle_rpc(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}), &mut h, false).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "cuerdas");

        // 2. tools/list
        let list = handle_rpc(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}), &mut h, false).unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 18);

        // 3. new_song
        let r = handle_rpc(&json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "new_song", "arguments": { "title": "SNES Metal Test", "tempo": 160, "measures": 4, "program": 30 } }
        }), &mut h, false).unwrap();
        assert_eq!(r["result"]["isError"], false);

        // 4. write_measures with auto-fingered notes & palm mute
        let r = handle_rpc(&json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "name": "write_measures",
                "arguments": {
                    "track": 1,
                    "start_measure": 1,
                    "preferred_fret": 5,
                    "measures": [[
                        { "dur": 8, "chord": "Em", "notes": [{ "pitch": "E2", "palm_mute": true }, { "pitch": "B2", "palm_mute": true }] },
                        { "dur": 8, "notes": [{ "pitch": "E2", "palm_mute": true }] },
                        { "dur": 8, "notes": ["G3"] },
                        { "dur": 8, "notes": ["F#3"] },
                        { "dur": 4, "notes": [{ "pitch": "E3", "vibrato": true }] },
                        { "dur": 4, "rest": true }
                    ]]
                }
            }
        }), &mut h, false).unwrap();
        assert_eq!(r["result"]["isError"], false);

        // 5. harmonize_section creating a twin guitar track in E harmonic minor
        let r = handle_rpc(&json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {
                "name": "harmonize_section",
                "arguments": { "source_track": 1, "from_measure": 1, "to_measure": 1, "interval": 3, "scale_root": "E", "scale_mode": "harmonic_minor" }
            }
        }), &mut h, false).unwrap();
        assert_eq!(r["result"]["isError"], false);
        assert_eq!(h.song.tracks.len(), 2);

        // 6. add_track percussion + write drum beat
        let r = handle_rpc(&json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "add_track", "arguments": { "name": "Batería", "percussion": true } }
        }), &mut h, false).unwrap();
        assert_eq!(r["result"]["isError"], false);

        let r = handle_rpc(&json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "name": "write_measures",
                "arguments": {
                    "track": 3, "start_measure": 1,
                    "measures": [[
                        { "dur": 4, "notes": ["kick", "crash"] },
                        { "dur": 4, "notes": ["snare", "hihat"] },
                        { "dur": 4, "notes": ["kick", "hihat"] },
                        { "dur": 4, "notes": ["snare", "open_hihat"] }
                    ]]
                }
            }
        }), &mut h, false).unwrap();
        assert_eq!(r["result"]["isError"], false);

        // 7. resources/read
        let res = handle_rpc(&json!({
            "jsonrpc": "2.0", "id": 8, "method": "resources/read",
            "params": { "uri": "cuerdas://reference/scales" }
        }), &mut h, false).unwrap();
        assert!(res["result"]["contents"][0]["text"].as_str().unwrap().contains("harmonic_minor"));
    }
}
