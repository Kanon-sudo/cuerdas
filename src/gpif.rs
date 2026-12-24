//! Reader for the newer containers: .gpx (BCFZ/BCFS + score.gpif XML)
//! and .gp (zip with Content/score.gpif).

use crate::model::*;
use std::collections::HashMap;
use std::io::Read;

type R<T> = Result<T, String>;

const MAX_BCFZ_SIZE: usize = 64 * 1024 * 1024;

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    bit: u8,
}

impl<'a> Bits<'a> {
    fn bit(&mut self) -> Option<u32> {
        if self.pos >= self.d.len() {
            return None;
        }
        let v = (self.d[self.pos] >> (7 - self.bit)) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.pos += 1;
        }
        Some(v as u32)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }
    fn rbits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Some(v)
    }
}

fn bcfz(d: &[u8]) -> R<Vec<u8>> {
    if d.len() < 8 {
        return Err("Archivo .gpx truncado (cabecera BCFZ incompleta).".into());
    }
    let raw_expected = i32::from_le_bytes([d[4], d[5], d[6], d[7]]);
    if raw_expected <= 0 {
        return Err("Archivo .gpx inválido (tamaño BCFZ <= 0).".into());
    }
    let expected = raw_expected as usize;
    if expected > MAX_BCFZ_SIZE {
        return Err(format!("Archivo .gpx demasiado grande ({expected} bytes)."));
    }
    let mut out: Vec<u8> = Vec::with_capacity(expected.min(1024 * 1024));
    let mut b = Bits { d: &d[8..], pos: 0, bit: 0 };
    while out.len() < expected {
        let Some(flag) = b.bit() else { break };
        if flag == 1 {
            let Some(ws) = b.bits(4) else { break };
            let Some(off) = b.rbits(ws) else { break };
            let Some(sz) = b.rbits(ws) else { break };
            let off = off as usize;
            if off == 0 || off > out.len() {
                break;
            }
            let start = out.len() - off;
            let count = (sz as usize).min(off).min(expected - out.len());
            for i in 0..count {
                let c = out[start + i];
                out.push(c);
            }
        } else {
            let Some(sz) = b.rbits(2) else { break };
            for _ in 0..sz {
                if out.len() >= expected {
                    break;
                }
                let Some(c) = b.bits(8) else { break };
                out.push(c as u8);
            }
        }
    }
    Ok(out)
}

fn bcfs_files(d: &[u8]) -> HashMap<String, Vec<u8>> {
    const SS: usize = 0x1000;
    if d.len() < 4 || !d.starts_with(b"BCFS") {
        return HashMap::new();
    }
    let data = &d[4..];
    let gi = |o: usize| -> i32 {
        if o.checked_add(4).map(|e| e > data.len()).unwrap_or(true) {
            0
        } else {
            i32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
        }
    };
    let mut files = HashMap::new();
    let mut off = SS;
    while off + 4 <= data.len() {
        if gi(off) == 2 {
            let nend = (off + 4 + 127).min(data.len());
            let raw = &data[off + 4..nend];
            let name: String = raw.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            let size = (gi(off + 0x8c).max(0) as usize).min(MAX_BCFZ_SIZE);
            let mut buf = Vec::new();
            let mut k = 0usize;
            while 0x94 + 4 * k + 4 <= SS {
                let sec = gi(off + 0x94 + 4 * k);
                k += 1;
                if sec <= 0 {
                    break;
                }
                let Some(s) = (sec as usize).checked_mul(SS) else { break };
                if s >= data.len() {
                    break;
                }
                buf.extend_from_slice(&data[s..(s + SS).min(data.len())]);
                if buf.len() >= size {
                    break;
                }
            }
            buf.truncate(size);
            files.insert(name, buf);
        }
        off += SS;
    }
    files
}

fn unzip_entry(d: &[u8], want: &str) -> R<Vec<u8>> {
    if d.len() < 22 {
        return Err("archivo zip truncado".into());
    }
    // locate end of central directory
    let mut eocd = None;
    let lo = d.len().saturating_sub(65_557);
    for i in (lo..=d.len() - 22).rev() {
        if d[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            eocd = Some(i);
            break;
        }
    }
    let e = eocd.ok_or("zip sin directorio")?;
    let u16at = |o: usize| -> Option<usize> {
        let s = d.get(o..o + 2)?;
        Some(u16::from_le_bytes([s[0], s[1]]) as usize)
    };
    let u32at = |o: usize| -> Option<usize> {
        let s = d.get(o..o + 4)?;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
    };
    let count = u16at(e + 10).ok_or("zip EOCD truncado")?;
    let mut p = u32at(e + 16).ok_or("zip EOCD truncado")?;
    let slash_want = format!("/{want}");
    for _ in 0..count {
        if p.checked_add(46).map(|end| end > d.len()).unwrap_or(true) || d[p..p + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let Some(method) = u16at(p + 10) else { break };
        let Some(csize) = u32at(p + 20) else { break };
        let Some(nlen) = u16at(p + 28) else { break };
        let Some(xlen) = u16at(p + 30) else { break };
        let Some(clen) = u16at(p + 32) else { break };
        let Some(lho) = u32at(p + 42) else { break };
        let Some(name_end) = p.checked_add(46).and_then(|x| x.checked_add(nlen)) else { break };
        let Some(name_bytes) = d.get(p + 46..name_end) else { break };
        let name = String::from_utf8_lossy(name_bytes).to_string();
        let is_match = (name == want || name.ends_with(&slash_want)) && !name.starts_with("__MACOSX/");
        if is_match {
            if lho.checked_add(30).map(|end| end > d.len()).unwrap_or(true) || d[lho..lho + 4] != [0x50, 0x4b, 0x03, 0x04] {
                return Err("cabecera local zip dañada".into());
            }
            let ln = u16at(lho + 26).ok_or("cabecera local zip truncada")?;
            let lx = u16at(lho + 28).ok_or("cabecera local zip truncada")?;
            let start = lho
                .checked_add(30)
                .and_then(|x| x.checked_add(ln))
                .and_then(|x| x.checked_add(lx))
                .ok_or("offset zip fuera de rango")?;
            if start > d.len() {
                return Err("datos comprimidos fuera de rango en zip".into());
            }
            let end = start.saturating_add(csize).min(d.len());
            let comp = &d[start..end];
            return match method {
                0 => Ok(comp.to_vec()),
                8 => {
                    let mut out = Vec::new();
                    flate2::read::DeflateDecoder::new(comp)
                        .take(MAX_BCFZ_SIZE as u64)
                        .read_to_end(&mut out)
                        .map_err(|e| e.to_string())?;
                    Ok(out)
                }
                _ => Err("compresión zip no soportada".into()),
            };
        }
        let Some(next_p) = name_end.checked_add(xlen).and_then(|x| x.checked_add(clen)) else {
            break;
        };
        p = next_p;
    }
    Err(format!("no se encontró {want} dentro del archivo"))
}

pub fn read_container(d: &[u8]) -> R<Song> {
    let xml = if d.starts_with(b"BCFZ") {
        let raw = bcfz(d)?;
        let f = bcfs_files(&raw);
        f.get("score.gpif").cloned().ok_or("score.gpif no encontrado")?
    } else if d.starts_with(b"BCFS") {
        let f = bcfs_files(d);
        f.get("score.gpif").cloned().ok_or("score.gpif no encontrado")?
    } else if d.starts_with(b"PK") {
        unzip_entry(d, "score.gpif")?
    } else {
        return Err("formato de contenedor desconocido".into());
    };
    let text = String::from_utf8_lossy(&xml).to_string();
    parse_gpif(&text)
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(name))
}
fn ctext(n: roxmltree::Node, name: &str) -> String {
    child(n, name).and_then(|c| c.text()).unwrap_or("").trim().to_string()
}
fn desc<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.descendants().find(|c| c.has_tag_name(name))
}
fn ids(s: &str) -> Vec<i64> {
    s.split_whitespace().filter_map(|x| x.parse().ok()).collect()
}
fn prop<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    child(n, "Properties").and_then(|ps| ps.children().find(|p| p.has_tag_name("Property") && p.attribute("name") == Some(name)))
}
fn prop_enabled(n: roxmltree::Node, name: &str) -> bool {
    prop(n, name).and_then(|p| child(p, "Enable")).is_some()
}
fn prop_text(n: roxmltree::Node, pname: &str, inner: &str) -> Option<String> {
    prop(n, pname).and_then(|p| child(p, inner)).and_then(|c| c.text()).map(|s| s.trim().to_string())
}

/// Convert a GPIF <Property name="Pitch"> into a MIDI note number.
fn gpif_pitch_midi(nn: roxmltree::Node) -> Option<u8> {
    let p = prop(nn, "Pitch")?;
    let pitch_el = child(p, "Pitch").unwrap_or(p);
    let step = match ctext(pitch_el, "Step").as_str() {
        "C" => 0i32,
        "D" => 2,
        "E" => 4,
        "F" => 5,
        "G" => 7,
        "A" => 9,
        "B" => 11,
        _ => return None,
    };
    let acc = match ctext(pitch_el, "Accidental").as_str() {
        "#" | "Sharp" => 1,
        "b" | "Flat" => -1,
        "##" | "DoubleSharp" => 2,
        "bb" | "DoubleFlat" => -2,
        _ => 0,
    };
    let oct: i32 = ctext(pitch_el, "Octave").parse().ok()?;
    let midi = (oct + 1) * 12 + step + acc;
    (0..=127).contains(&midi).then_some(midi as u8)
}

/// Map a MIDI pitch onto an available string/fret for non-fretted GPIF tracks (piano, vocals, synth).
fn assign_nonfretted_pitch(tr: &Track, pitch: u8, used_strings: &[u8]) -> Option<(u8, u8)> {
    let max_fret = tr.frets.max(24) as i32;
    let mut best: Option<(i32, u8, u8)> = None;
    for (si, &open) in tr.strings.iter().enumerate() {
        let s = (si + 1) as u8;
        if used_strings.contains(&s) {
            continue;
        }
        let fret = pitch as i32 - (open as i32 + tr.capo as i32);
        if fret < 0 || fret > max_fret {
            continue;
        }
        if best.map(|b| fret < b.0).unwrap_or(true) {
            best = Some((fret, s, fret as u8));
        }
    }
    best.map(|(_, s, f)| (s, f))
}

/// GP6 drum element/variation → GM drum number
fn drum_midi(el: usize, var: usize) -> u8 {
    const T: [[u8; 3]; 17] = [
        [35, 35, 35],
        [38, 38, 37],
        [56, 56, 56],
        [56, 56, 56],
        [56, 56, 56],
        [43, 43, 43],
        [45, 45, 45],
        [47, 47, 47],
        [48, 48, 48],
        [50, 50, 50],
        [42, 46, 46],
        [44, 44, 44],
        [57, 57, 57],
        [49, 49, 49],
        [55, 55, 55],
        [51, 51, 53],
        [52, 52, 52],
    ];
    T.get(el).map(|r| r[var.min(2)]).unwrap_or(38)
}

fn parse_gpif_bend(nn: roxmltree::Node) -> Bend {
    let f = |name: &str| prop_text(nn, name, "Float").and_then(|x| x.parse::<f32>().ok());
    let o = f("BendOriginValue").unwrap_or(0.0);
    let dv = f("BendDestinationValue").unwrap_or(o);
    let mv_opt = f("BendMiddleValue");
    let mv = mv_opt.unwrap_or((o + dv) / 2.0);
    let to_pos = |off: f32| -> i32 { (off.clamp(0.0, 100.0) * 0.6).round() as i32 };

    let o_off = f("BendOriginOffset").map(to_pos).unwrap_or(0);
    let d_off_opt = f("BendDestinationOffset").map(to_pos);
    let m1_off_opt = f("BendMiddleOffset1").map(to_pos);
    let m2_off_opt = f("BendMiddleOffset2").map(to_pos);

    let mut pts: Vec<(i32, i32, bool)> = vec![(o_off, o.round() as i32, false)];

    let is_bend_release = (mv - o).abs() > 0.5 && (mv - dv).abs() > 0.5 && ((mv > o && mv > dv) || (mv < o && mv < dv));
    if is_bend_release {
        let p1 = m1_off_opt.unwrap_or(20).max(o_off);
        pts.push((p1, mv.round() as i32, false));
        if let Some(p2) = m2_off_opt {
            if p2 > p1 {
                pts.push((p2, mv.round() as i32, false));
            }
        }
        let d_pos = d_off_opt.unwrap_or(60).max(pts.last().map(|x| x.0).unwrap_or(0));
        pts.push((d_pos, dv.round() as i32, false));
        if d_pos < 60 {
            pts.push((60, dv.round() as i32, false));
        }
    } else {
        let target_pos = d_off_opt.unwrap_or(15).max(o_off);
        if target_pos > o_off || (dv - o).abs() > 0.5 {
            pts.push((target_pos, dv.round() as i32, false));
        }
        if pts.last().map(|x| x.0).unwrap_or(0) < 60 {
            pts.push((60, dv.round() as i32, false));
        }
    }

    // Ensure strictly non-decreasing positions
    pts.sort_by_key(|p| p.0);
    let val = o.max(mv).max(dv).round() as i32;
    let kind = if o > 0.5 && (dv - o).abs() <= 0.5 && !is_bend_release {
        4 // Pre-bend
    } else if o > 0.5 && dv < o - 0.5 {
        5 // Pre-bend & release
    } else if is_bend_release {
        2 // Bend & release
    } else {
        1 // Bend
    };
    Bend { kind, value: val, points: pts }
}

fn parse_gpif(text: &str) -> R<Song> {
    let doc = roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| format!("XML inválido: {e}"))?;
    let root = doc.root_element();
    let mut s = Song::new_blank();
    s.tracks.clear();
    s.headers.clear();
    if let Some(sc) = child(root, "Score") {
        s.title = ctext(sc, "Title");
        s.subtitle = ctext(sc, "SubTitle");
        s.artist = ctext(sc, "Artist");
        s.album = ctext(sc, "Album");
        s.words = ctext(sc, "Words");
        s.music = ctext(sc, "Music");
        s.copyright = ctext(sc, "Copyright");
        s.tab = ctext(sc, "Tabber");
        s.instructions = ctext(sc, "Instructions");
    }
    // tempo automations: (bar, position 0.0..1.0, bpm)
    let mut tempos: Vec<(usize, f32, u32)> = vec![];
    if let Some(mt) = child(root, "MasterTrack") {
        if let Some(au) = child(mt, "Automations") {
            for a in au.children().filter(|c| c.has_tag_name("Automation")) {
                if ctext(a, "Type") == "Tempo" {
                    let bar: usize = ctext(a, "Bar").parse().unwrap_or(0);
                    let pos: f32 = ctext(a, "Position").parse().unwrap_or(0.0);
                    let v: Vec<f32> = ctext(a, "Value").split_whitespace().filter_map(|x| x.parse().ok()).collect();
                    let bpm = v.first().copied().unwrap_or(120.0);
                    let unit = v.get(1).copied().unwrap_or(2.0) as i32;
                    let f = match unit {
                        1 => 0.5,
                        3 => 1.5,
                        4 => 2.0,
                        5 => 3.0,
                        _ => 1.0,
                    };
                    tempos.push((bar, pos.clamp(0.0, 1.0), (bpm * f).round().clamp(20.0, 400.0) as u32));
                }
            }
        }
    }
    tempos.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    if let Some(t) = tempos.iter().find(|t| t.0 == 0) {
        s.tempo = t.2;
    }
    // tracks + per-track staff count (for multi-staff instruments like Piano grand staff)
    let mut track_staff_counts: Vec<usize> = vec![];
    let mut track_nonfretted: Vec<bool> = vec![];
    if let Some(ts) = child(root, "Tracks") {
        for t in ts.children().filter(|c| c.has_tag_name("Track")) {
            let mut tr = Track::guitar(&ctext(t, "Name"), 0);
            let col = ids(&ctext(t, "Color"));
            if col.len() == 3 {
                tr.color = [col[0].clamp(0, 255) as u8, col[1].clamp(0, 255) as u8, col[2].clamp(0, 255) as u8];
            }
            let tuning = t
                .descendants()
                .find(|p| p.has_tag_name("Property") && p.attribute("name") == Some("Tuning"))
                .and_then(|p| child(p, "Pitches"))
                .and_then(|p| p.text())
                .map(ids)
                .unwrap_or_default();
            if let Some(capo) = t
                .descendants()
                .find(|p| p.has_tag_name("Property") && p.attribute("name") == Some("CapoFret"))
                .and_then(|p| child(p, "Fret"))
                .and_then(|p| p.text())
            {
                tr.capo = capo.trim().parse().unwrap_or(0);
            }
            if let Some(p) = desc(t, "Program") {
                tr.program = p.text().unwrap_or("25").trim().parse::<u8>().unwrap_or(25).min(127);
            }
            if let Some(p) = desc(t, "PrimaryChannel") {
                tr.channel = p.text().unwrap_or("0").trim().parse::<u8>().unwrap_or(0).min(15);
            }
            let iref = child(t, "Instrument").and_then(|i| i.attribute("ref")).unwrap_or("");
            let iset = desc(t, "InstrumentSet").map(|n| ctext(n, "Type")).unwrap_or_default();
            let staff_cnt = child(t, "Staves")
                .map(|st| st.children().filter(|c| c.has_tag_name("Staff")).count())
                .unwrap_or(1)
                .max(1);
            track_staff_counts.push(staff_cnt);

            tr.percussion = iref.starts_with("drm")
                || iref.starts_with("prc")
                || iset == "drumKit"
                || iset == "percussion"
                || tr.channel == 9;
            if tr.percussion {
                tr.strings = vec![0; 6];
                tr.channel = 9;
                track_nonfretted.push(false);
            } else if tuning.is_empty() {
                // Non-fretted melodic instrument (Piano, Vocals, Strings, Brass, Synth)
                tr.strings = vec![76, 68, 60, 52, 44, 36, 21];
                tr.frets = 36;
                track_nonfretted.push(true);
            } else {
                // GPIF lists low → high; model is high → low
                tr.strings = tuning.iter().rev().map(|&p| p.clamp(0, 127) as u8).collect();
                track_nonfretted.push(false);
            }
            s.tracks.push(tr);
        }
    }
    if s.tracks.is_empty() {
        return Err("el archivo no contiene pistas".into());
    }
    // pools
    let mut bars = HashMap::new();
    let mut voices = HashMap::new();
    let mut beats = HashMap::new();
    let mut notes = HashMap::new();
    let mut rhythms = HashMap::new();
    for sect in root.children() {
        let pool = match sect.tag_name().name() {
            "Bars" => &mut bars,
            "Voices" => &mut voices,
            "Beats" => &mut beats,
            "Notes" => &mut notes,
            "Rhythms" => &mut rhythms,
            _ => continue,
        };
        for n in sect.children().filter(|c| c.is_element()) {
            if let Some(id) = n.attribute("id").and_then(|x| x.parse::<i64>().ok()) {
                pool.insert(id, n);
            }
        }
    }
    let rhythm = |id: i64| -> Dur {
        let mut d = Dur::default();
        if let Some(r) = rhythms.get(&id) {
            d.value = match ctext(*r, "NoteValue").as_str() {
                "Whole" => 1,
                "Half" => 2,
                "Quarter" => 4,
                "Eighth" => 8,
                "16th" => 16,
                "32nd" => 32,
                _ => 64,
            };
            d.dotted = child(*r, "AugmentationDot").is_some();
            if let Some(t) = child(*r, "PrimaryTuplet") {
                let n: u8 = t.attribute("num").and_then(|x| x.parse().ok()).unwrap_or(1);
                let dd: u8 = t.attribute("den").and_then(|x| x.parse().ok()).unwrap_or(1);
                d.tuplet = (n.max(1), dd.max(1));
            }
        }
        d
    };
    let mb_root = child(root, "MasterBars").ok_or("faltan compases")?;
    let mut prev = Header::default();
    let mut needs_tie_resolve = false;

    for (mi, mb) in mb_root.children().filter(|c| c.has_tag_name("MasterBar")).enumerate() {
        let mut h = Header { repeat_open: false, repeat_close: 0, alt: 0, marker: None, double_bar: false, ..prev.clone() };
        let time = ctext(mb, "Time");
        if let Some((a, b)) = time.split_once('/') {
            h.num = a.parse::<u8>().unwrap_or(4).clamp(1, 32);
            let den = b.parse::<u8>().unwrap_or(4);
            h.den = match den {
                1 | 2 | 4 | 8 | 16 | 32 => den,
                _ => 4,
            };
        }
        if let Some(k) = child(mb, "Key") {
            h.key = ctext(k, "AccidentalCount").parse::<i8>().unwrap_or(0).clamp(-7, 7);
            h.minor = ctext(k, "Mode") == "Minor";
        }
        if let Some(r) = child(mb, "Repeat") {
            h.repeat_open = r.attribute("start") == Some("true");
            if r.attribute("end") == Some("true") {
                h.repeat_close = r
                    .attribute("count")
                    .and_then(|x| x.parse::<i32>().ok())
                    .unwrap_or(2)
                    .saturating_sub(1)
                    .clamp(1, 126) as u8;
            }
        }
        let alts = ids(&ctext(mb, "AlternateEndings"));
        for a in alts {
            if (1..=8).contains(&a) {
                h.alt |= 1 << (a - 1);
            }
        }
        if let Some(sec) = child(mb, "Section") {
            let t = ctext(sec, "Text");
            let l = ctext(sec, "Letter");
            let title = if t.is_empty() { l } else { t };
            if !title.is_empty() {
                h.marker = Some(Marker { title, color: [255, 0, 0] });
            }
        }
        h.double_bar = child(mb, "DoubleBar").is_some();
        if let Some(tf) = child(mb, "TripletFeel") {
            h.triplet_feel = match tf.text().unwrap_or("").trim() {
                "Triplet8th" => 1,
                "Triplet16th" => 2,
                "Dotted8th" => 3,
                "Dotted16th" => 4,
                "Scottish8th" => 5,
                "Scottish16th" => 6,
                _ => 0,
            };
        }

        let bar_ids = ids(&ctext(mb, "Bars"));
        let mut staff_offset = 0usize;

        for (ti, tr) in s.tracks.iter_mut().enumerate() {
            let staff_cnt = track_staff_counts.get(ti).copied().unwrap_or(1);
            let nonfretted = track_nonfretted.get(ti).copied().unwrap_or(false);
            let mut m = Measure::default();

            // Helper to parse one bar's voices into target measure
            let mut parse_bar_into = |bar_id: i64, target_voice_override: Option<usize>| {
                let Some(bar) = bars.get(&bar_id) else { return };
                let vids = ids(&ctext(*bar, "Voices"));
                for (raw_vslot, vid) in vids.into_iter().take(2).enumerate() {
                    if vid < 0 {
                        continue;
                    }
                    let vslot = target_voice_override.unwrap_or(raw_vslot).min(1);
                    if target_voice_override.is_some() && raw_vslot > 0 {
                        continue;
                    }
                    if !m.voices[vslot].is_empty() {
                        continue;
                    }
                    if let Some(v) = voices.get(&vid) {
                        for bid in ids(&ctext(*v, "Beats")) {
                            let Some(bn) = beats.get(&bid) else { continue };
                            let rid = child(*bn, "Rhythm").and_then(|r| r.attribute("ref")).and_then(|x| x.parse().ok()).unwrap_or(-1);
                            let mut b = Beat::new(rhythm(rid));
                            let dynv = match ctext(*bn, "Dynamic").as_str() {
                                "PPP" => 1,
                                "PP" => 2,
                                "P" => 3,
                                "MP" => 4,
                                "MF" => 5,
                                "FF" => 7,
                                "FFF" => 8,
                                _ => 6,
                            };
                            let ft = ctext(*bn, "FreeText");
                            if !ft.is_empty() {
                                b.text = Some(ft);
                            }
                            let grace = child(*bn, "GraceNotes").is_some();
                            if prop_enabled(*bn, "Slapped") {
                                b.fx.tap = 2;
                            }
                            if prop_enabled(*bn, "Popped") {
                                b.fx.tap = 3;
                            }
                            if let Some(br) = prop(*bn, "Brush") {
                                let dir = child(br, "Direction").and_then(|x| x.text()).unwrap_or("");
                                b.fx.stroke = if dir == "Up" { -4 } else { 4 };
                            }
                            if child(*bn, "Fadding").map(|n| n.text() == Some("FadeIn")).unwrap_or(false) {
                                b.fx.fade_in = true;
                            }
                            let nvib = ctext(*bn, "Vibrato");
                            let mut used_strings: Vec<u8> = vec![];
                            for nid in ids(&ctext(*bn, "Notes")) {
                                let Some(nn) = notes.get(&nid) else { continue };
                                let string: i64;
                                let fret: i64;
                                let mut had_explicit_fret = true;
                                if tr.percussion {
                                    let midi = prop_text(*nn, "Midi", "Number").and_then(|x| x.parse::<i64>().ok());
                                    let el = prop_text(*nn, "Element", "Element").and_then(|x| x.parse::<usize>().ok());
                                    let va = prop_text(*nn, "Variation", "Variation").and_then(|x| x.parse::<usize>().ok()).unwrap_or(0);
                                    fret = match (midi, el) {
                                        (Some(m), _) => m,
                                        (None, Some(e)) => drum_midi(e, va) as i64,
                                        _ => prop_text(*nn, "Fret", "Fret").and_then(|x| x.parse().ok()).unwrap_or(38),
                                    };
                                    string = (b.notes.len() as i64) + 1;
                                    if string > 6 {
                                        continue;
                                    }
                                } else if nonfretted {
                                    let midi_opt = prop_text(*nn, "Midi", "Number")
                                        .and_then(|x| x.parse::<u8>().ok())
                                        .or_else(|| gpif_pitch_midi(*nn));
                                    let Some(midi) = midi_opt else { continue };
                                    let Some((st, fr)) = assign_nonfretted_pitch(tr, midi, &used_strings) else { continue };
                                    used_strings.push(st);
                                    string = st as i64;
                                    fret = fr as i64;
                                } else {
                                    let gs: i64 = prop_text(*nn, "String", "String").and_then(|x| x.parse().ok()).unwrap_or(0);
                                    string = tr.strings.len() as i64 - gs;
                                    let fret_opt = prop_text(*nn, "Fret", "Fret").and_then(|x| x.parse::<i64>().ok());
                                    had_explicit_fret = fret_opt.is_some();
                                    fret = fret_opt.unwrap_or(0);
                                    if string < 1 || string > tr.strings.len() as i64 {
                                        continue;
                                    }
                                }
                                let mut n = Note::new(string as u8, fret.clamp(0, 127) as u8);
                                n.velocity = velocity_from_dyn(dynv);
                                if let Some(tie) = child(*nn, "Tie") {
                                    if tie.attribute("destination") == Some("true") {
                                        n.kind = NoteKind::Tie;
                                        if !had_explicit_fret {
                                            needs_tie_resolve = true;
                                        }
                                    }
                                }
                                if prop_enabled(*nn, "Muted") {
                                    n.kind = NoteKind::Dead;
                                }
                                n.fx.palm_mute = prop_enabled(*nn, "PalmMuted");
                                n.fx.let_ring = child(*nn, "LetRing").is_some();
                                n.fx.ghost = child(*nn, "AntiAccent").is_some();
                                let acc: i32 = ctext(*nn, "Accent").parse().unwrap_or(0);
                                n.fx.staccato = acc & 1 != 0;
                                n.fx.heavy_accent = acc & 4 != 0;
                                n.fx.accent = acc & 8 != 0;
                                let vib = ctext(*nn, "Vibrato");
                                n.fx.vibrato = !vib.is_empty() || !nvib.is_empty();
                                n.fx.hammer = prop_enabled(*nn, "HopoOrigin");
                                if let Some(sl) = prop_text(*nn, "Slide", "Flags") {
                                    n.fx.slide = sl.parse().unwrap_or(0);
                                }
                                if prop_enabled(*nn, "Tapped") {
                                    b.fx.tap = 1;
                                }
                                if let Some(ht) = prop_text(*nn, "HarmonicType", "HType") {
                                    n.fx.harmonic = match ht.as_str() {
                                        "Natural" => 1,
                                        "Artificial" => 2,
                                        "Tap" => 3,
                                        "Pinch" => 4,
                                        "Semi" => 5,
                                        _ => 1,
                                    };
                                }
                                if prop_enabled(*nn, "Bended") {
                                    n.fx.bend = Some(parse_gpif_bend(*nn));
                                }
                                if child(*nn, "Trill").is_some() {
                                    if let Ok(midi_trill) = ctext(*nn, "Trill").parse::<i32>() {
                                        let open = tr
                                            .strings
                                            .get((string as usize).saturating_sub(1))
                                            .copied()
                                            .unwrap_or(0) as i32
                                            + tr.capo as i32;
                                        let tf = (midi_trill - open).clamp(0, 99) as u8;
                                        n.fx.trill = Some((tf, 2));
                                    }
                                }
                                b.notes.push(n);
                            }
                            b.notes.sort_by_key(|n| n.string);
                            b.notes.dedup_by_key(|n| n.string);
                            b.rest = b.notes.is_empty();
                            if grace {
                                continue;
                            }
                            m.voices[vslot].push(b);
                        }
                    }
                }
            };

            if let Some(&bar_id) = bar_ids.get(staff_offset) {
                parse_bar_into(bar_id, None);
            }
            // For 2-staff tracks (e.g. Grand Staff Piano), merge 2nd staff into Voice 2 if available
            if staff_cnt >= 2 {
                if let Some(&bar_id2) = bar_ids.get(staff_offset + 1) {
                    parse_bar_into(bar_id2, Some(1));
                }
            }
            staff_offset += staff_cnt;

            if ti == 0 {
                let bar_len = h.length().max(1) as f32;
                for &(_, pos, bpm) in tempos.iter().filter(|t| t.0 == mi && (mi > 0 || t.1 > 0.001)) {
                    let target_tick = (pos * bar_len).round() as u32;
                    let mut acc = 0u32;
                    let mut placed = false;
                    for b in &mut m.voices[0] {
                        if acc >= target_tick || acc + b.dur.ticks() > target_tick {
                            b.tempo = Some(bpm);
                            placed = true;
                            break;
                        }
                        acc += b.dur.ticks();
                    }
                    if !placed {
                        if let Some(b) = m.voices[0].first_mut() {
                            b.tempo = Some(bpm);
                        }
                    }
                }
            }
            tr.measures.push(m);
        }
        prev = h.clone();
        s.headers.push(h);
    }
    if let Some(first_h) = s.headers.first() {
        s.key = first_h.key;
    }
    // Ensure tempo changes on empty bars are never lost: place on track 0 as a whole-rest beat if needed
    for &(bar, _, tempo) in tempos.iter().filter(|t| t.0 > 0) {
        let placed = s
            .tracks
            .iter()
            .any(|t| t.measures.get(bar).and_then(|m| m.voices[0].iter().find(|b| b.tempo.is_some())).is_some());
        if !placed {
            if let Some(m) = s.tracks.get_mut(0).and_then(|t| t.measures.get_mut(bar)) {
                if m.voices[0].is_empty() {
                    m.voices[0].push(Beat::new(Dur { value: 1, dotted: false, tuplet: (1, 1) }));
                }
                if let Some(b) = m.voices[0].first_mut() {
                    b.tempo = Some(tempo);
                }
            }
        }
    }
    s.normalize();
    if needs_tie_resolve {
        s.resolve_ties();
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcfz_and_zip_reject_truncated_without_panicking() {
        assert!(read_container(b"BCFZ").is_err());
        assert!(read_container(b"BCFZ\xff\xff\xff\x7f").is_err());
        assert!(read_container(b"PK\x03\x04short").is_err());
    }

    #[test]
    fn gpif_nonfretted_piano_is_not_percussion_and_multistaff_aligns_tracks() {
        let xml = r#"<GPIF>
          <Score><Title>Test</Title></Score>
          <MasterTrack><Automations><Automation><Type>Tempo</Type><Bar>0</Bar><Position>0</Position><Value>110 2</Value></Automation></Automations></MasterTrack>
          <Tracks>
            <Track id="0">
              <Name>Piano</Name>
              <Program>0</Program>
              <Staves><Staff/><Staff/></Staves>
              <Instrument ref="pno-gs"/>
            </Track>
            <Track id="1">
              <Name>Guitar</Name>
              <Program>25</Program>
              <Staves><Staff><Properties><Property name="Tuning"><Pitches>40 45 50 55 59 64</Pitches></Property></Properties></Staff></Staves>
            </Track>
          </Tracks>
          <MasterBars>
            <MasterBar><Time>4/4</Time><Bars>10 11 12</Bars></MasterBar>
          </MasterBars>
          <Bars>
            <Bar id="10"><Voices>100 -1 -1 -1</Voices></Bar>
            <Bar id="11"><Voices>101 -1 -1 -1</Voices></Bar>
            <Bar id="12"><Voices>-1 102 -1 -1</Voices></Bar>
          </Bars>
          <Voices>
            <Voice id="100"><Beats>200</Beats></Voice>
            <Voice id="101"><Beats>201</Beats></Voice>
            <Voice id="102"><Beats>202</Beats></Voice>
          </Voices>
          <Beats>
            <Beat id="200"><Rhythm ref="1"/><Notes>300</Notes></Beat>
            <Beat id="201"><Rhythm ref="1"/><Notes>301</Notes></Beat>
            <Beat id="202"><Rhythm ref="1"/><Notes>302</Notes></Beat>
          </Beats>
          <Notes>
            <Note id="300"><Properties><Property name="Midi"><Number>60</Number></Property></Properties></Note>
            <Note id="301"><Properties><Property name="Midi"><Number>48</Number></Property></Properties></Note>
            <Note id="302"><Properties>
              <Property name="String"><String>5</String></Property>
              <Property name="Fret"><Fret>5</Fret></Property>
              <Property name="Bended"><Enable/></Property>
              <Property name="BendOriginValue"><Float>0</Float></Property>
              <Property name="BendDestinationValue"><Float>100</Float></Property>
              <Property name="Muted"/>
            </Properties><Trill>71</Trill></Note>
          </Notes>
          <Rhythms><Rhythm id="1"><NoteValue>Quarter</NoteValue></Rhythm></Rhythms>
        </GPIF>"#;

        let song = parse_gpif(xml).unwrap();
        assert_eq!(song.tracks.len(), 2);
        // Piano is NOT percussion!
        assert!(!song.tracks[0].percussion);
        assert_eq!(song.tracks[0].program, 0);
        // Piano got staff 0 (C4=60) in Voice 0 and staff 1 (C3=48) in Voice 1
        let rh_n = &song.tracks[0].measures[0].voices[0][0].notes[0];
        let lh_n = &song.tracks[0].measures[0].voices[1][0].notes[0];
        assert_eq!(song.tracks[0].pitch(rh_n), 60);
        assert_eq!(song.tracks[0].pitch(lh_n), 48);
        // Guitar got Bar 12 (not Bar 11!), and Voice 2 stayed in voices[1] even though Voice 1 was -1!
        assert!(song.tracks[1].measures[0].voices[0].is_empty());
        assert_eq!(song.tracks[1].measures[0].voices[1].len(), 1);
        let gn = &song.tracks[1].measures[0].voices[1][0].notes[0];
        // Muted without <Enable/> must NOT mark Dead!
        assert_eq!(gn.kind, NoteKind::Normal);
        // Trill MIDI 71 on high E (64) -> fret 7!
        assert_eq!(gn.fx.trill, Some((7, 2)));
        // Bend timestamps must be strictly non-decreasing!
        let bend = gn.fx.bend.as_ref().unwrap();
        for w in bend.points.windows(2) {
            assert!(w[0].0 <= w[1].0, "bend points went backwards: {:?}", bend.points);
        }
    }
}
