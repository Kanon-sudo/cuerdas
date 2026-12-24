//! Shared library modules for both the Cuerdas GUI and the MCP server.

pub mod audio;
pub mod compose;
pub mod data;
pub mod defaults;
pub mod gp;
pub mod gpif;
pub mod ipc;
pub mod mcp;
pub mod model;
pub mod player;
pub mod theme;
pub mod transcribe;
pub mod view;

use std::path::{Path, PathBuf};

pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("CUERDAS_DATA_DIR").map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/Cuerdas"))
    })
}

pub fn load_file(p: &Path) -> Result<model::Song, String> {
    let d = std::fs::read(p).map_err(|e| e.to_string())?;
    if d.starts_with(b"BCFZ") || d.starts_with(b"BCFS") || d.starts_with(b"PK") {
        gpif::read_container(&d)
    } else {
        gp::read(&d)
    }
}

pub fn ascii_tab(song: &model::Song, ti: usize) -> String {
    let Some(t) = song.tracks.get(ti) else {
        return String::new();
    };
    let mut out = format!("{}\n{}\n\n", song.title, t.name);
    let ns = t.strings.len();
    if ns == 0 {
        return out;
    }
    let head = || -> Vec<String> {
        t.strings
            .iter()
            .map(|&s| format!("{:<2}|", model::NOTE_NAMES[(s % 12) as usize]))
            .collect()
    };
    let mut lines = head();
    for m in t.measures.iter() {
        let mut bar: Vec<String> = vec![String::new(); ns];
        for b in &m.voices[0] {
            let d = defaults::ASCII_DASHES;
            let base_w = match b.dur.value {
                1 => d * 4,
                2 => d * 2,
                4 => d + 1,
                8 => d,
                _ => d.saturating_sub(1).max(2),
            };
            let cells: Vec<String> = (0..ns)
                .map(|s| {
                    b.note(s as u8 + 1)
                        .map(|n| if n.kind == model::NoteKind::Dead { "x".to_string() } else { n.fret.to_string() })
                        .unwrap_or_default()
                })
                .collect();
            let beat_w = cells.iter().map(|c| c.len() + 1).fold(base_w, usize::max);
            for (s, cell) in cells.into_iter().enumerate() {
                bar[s].push_str(&format!("{:-<w$}", cell, w = beat_w));
            }
        }
        let bw = bar.iter().map(|b| b.len()).max().unwrap_or(0).max(defaults::ASCII_DASHES * 4);
        if lines[0].len() > 3 && lines[0].len() + bw + 1 > defaults::ASCII_COLUMNS {
            out.push_str(&lines.join("\n"));
            out.push_str("\n\n");
            lines = head();
        }
        for (l, b) in lines.iter_mut().zip(bar) {
            l.push_str(&format!("{:-<w$}|", b, w = bw));
        }
    }
    if lines[0].len() > 3 {
        out.push_str(&lines.join("\n"));
        out.push('\n');
    }
    out
}
