//! Reader for legacy binary tablature formats (v3.00, v4.00/4.06, v5.00/5.10) and writer for v5.10.

use crate::model::*;

pub struct Reader<'a> {
    d: &'a [u8],
    p: usize,
    pub ver: u32, // 300, 400, 406, 500, 510
}

type R<T> = Result<T, String>;

impl<'a> Reader<'a> {
    fn need(&self, n: usize) -> R<()> {
        if self.p + n > self.d.len() {
            Err(format!("fin de archivo inesperado (byte {})", self.p))
        } else {
            Ok(())
        }
    }
    fn skip(&mut self, n: usize) -> R<()> {
        self.need(n)?;
        self.p += n;
        Ok(())
    }
    fn u8(&mut self) -> R<u8> {
        self.need(1)?;
        let v = self.d[self.p];
        self.p += 1;
        Ok(v)
    }
    fn i8(&mut self) -> R<i8> {
        Ok(self.u8()? as i8)
    }
    fn bool(&mut self) -> R<bool> {
        Ok(self.u8()? != 0)
    }
    fn i16(&mut self) -> R<i16> {
        self.need(2)?;
        let v = i16::from_le_bytes([self.d[self.p], self.d[self.p + 1]]);
        self.p += 2;
        Ok(v)
    }
    fn i32(&mut self) -> R<i32> {
        self.need(4)?;
        let b = &self.d[self.p..self.p + 4];
        self.p += 4;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn f64(&mut self) -> R<f64> {
        self.skip(8)?;
        Ok(0.0)
    }
    fn latin1(b: &[u8]) -> String {
        b.iter().map(|&c| c as char).collect()
    }
    /// 1 length byte + fixed `count` bytes
    fn byte_str(&mut self, count: usize) -> R<String> {
        let size = self.u8()? as usize;
        self.need(count)?;
        let s = Self::latin1(&self.d[self.p..self.p + size.min(count)]);
        self.p += count;
        Ok(s)
    }
    /// i32 (len+1), then a byte-size string
    fn int_byte_str(&mut self) -> R<String> {
        let count = self.i32()?;
        let size = self.u8()? as usize;
        let n = if count > 0 { (count - 1) as usize } else { size };
        self.need(n)?;
        let len = if n > 255 { n } else { size.min(n) };
        let s = Self::latin1(&self.d[self.p..self.p + len]);
        self.p += n;
        Ok(s)
    }
    fn int_str(&mut self) -> R<String> {
        let n = self.i32()?.max(0) as usize;
        self.need(n)?;
        let s = Self::latin1(&self.d[self.p..self.p + n]);
        self.p += n;
        Ok(s)
    }
}

pub fn version_of(head: &str) -> Option<u32> {
    // Supported binary header signatures
    Some(match head {
        "FICHIER GUITAR PRO v3.00" => 300,
        "FICHIER GUITAR PRO v4.00" => 400,
        "FICHIER GUITAR PRO v4.06" | "FICHIER GUITAR PRO L4.06" => 406,
        "FICHIER GUITAR PRO v5.00" => 500,
        "FICHIER GUITAR PRO v5.10" => 510,
        "CLIPBOARD GUITAR PRO 4.00" | "CLIPBOARD GUITAR PRO v4.00" => 400,
        _ => return None,
    })
}

struct Chan {
    program: i32,
    volume: u8,
    pan: u8,
    chorus: u8,
    reverb: u8,
}

pub fn read(data: &[u8]) -> R<Song> {
    let mut r = Reader { d: data, p: 0, ver: 0 };
    let head = r.byte_str(30)?;
    let ver = match version_of(&head) {
        Some(v) => v,
        None => {
            if head.starts_with("FICHIER GUITAR") {
                return Err(format!("Versión antigua no soportada: {head}"));
            }
            return Err("El archivo no es un archivo de tablatura válido.".into());
        }
    };
    r.ver = ver;
    let clip = head.starts_with("CLIPBOARD");
    let mut s = Song::new_blank();
    s.tracks.clear();
    s.headers.clear();

    if ver >= 400 && clip {
        r.skip(16)?;
        if ver >= 500 {
            r.skip(12)?;
        }
    }
    s.title = r.int_byte_str()?;
    s.subtitle = r.int_byte_str()?;
    s.artist = r.int_byte_str()?;
    s.album = r.int_byte_str()?;
    s.words = r.int_byte_str()?;
    if ver >= 500 {
        s.music = r.int_byte_str()?;
    }
    s.copyright = r.int_byte_str()?;
    s.tab = r.int_byte_str()?;
    s.instructions = r.int_byte_str()?;
    let nn = r.i32()?;
    for _ in 0..nn.max(0) {
        s.notice.push(r.int_byte_str()?);
    }
    let mut triplet_feel = 0u8;
    if ver < 500 {
        triplet_feel = r.bool()? as u8;
    }
    if ver >= 400 {
        // lyrics: track choice + 5 lines
        r.i32()?;
        for _ in 0..5 {
            r.i32()?;
            r.int_str()?;
        }
    }
    if ver >= 500 {
        if ver > 500 {
            r.i32()?;
            r.i32()?;
            r.skip(11)?;
        }
        // page setup
        r.skip(4 * 7)?;
        r.i16()?;
        for _ in 0..10 {
            r.int_byte_str()?;
        }
        s.tempo_name = r.int_byte_str()?;
    }
    s.tempo = r.i32()?.clamp(20, 999) as u32;
    if ver > 500 {
        r.bool()?;
    }
    if ver >= 500 {
        s.key = r.i8()?;
        r.i32()?;
    } else {
        s.key = r.i32()? as i8;
        if ver >= 400 {
            r.i8()?;
        }
    }
    // MIDI channel table: 64 channels × 12 bytes (4 ports × 16 channels)
    let mut chans = Vec::with_capacity(64);
    for _ in 0..64 {
        let program = r.i32()?;
        let vol = r.i8()?;
        let bal = r.i8()?;
        let cho = r.i8()?;
        let rev = r.i8()?;
        r.skip(2)?;
        r.skip(2)?;
        chans.push(Chan {
            program,
            volume: ((vol.max(0) as i32) * 8).min(127) as u8,
            pan: ((bal.max(0) as i32) * 8).min(127) as u8,
            chorus: ((cho.max(0) as i32) * 8).min(127) as u8,
            reverb: ((rev.max(0) as i32) * 8).min(127) as u8,
        });
    }
    if ver >= 500 {
        // musical directions (19 × i16) + master reverb
        r.skip(19 * 2)?;
        r.i32()?;
    }
    let mcount = r.i32()?;
    let tcount = r.i32()?;
    if !(0..=4096).contains(&mcount) || !(1..=256).contains(&tcount) {
        return Err("Número de compases o pistas fuera de rango.".into());
    }
    // measure headers
    for i in 0..mcount as usize {
        let mut h = if i == 0 { Header::default() } else { s.headers[i - 1].clone() };
        h.repeat_open = false;
        h.repeat_close = 0;
        h.alt = 0;
        h.marker = None;
        h.double_bar = false;
        h.triplet_feel = triplet_feel;
        if ver >= 500 && i > 0 {
            r.skip(1)?;
        }
        let f = r.u8()?;
        if f & 1 != 0 {
            h.num = r.i8()?.max(1) as u8;
        }
        if f & 2 != 0 {
            h.den = r.i8()?.max(1) as u8;
        }
        h.repeat_open = f & 4 != 0;
        if f & 8 != 0 {
            let v = r.i8()?;
            h.repeat_close = if ver >= 500 { v.saturating_sub(1).max(0) as u8 } else { v.max(0) as u8 }.max(1);
        }
        if ver < 500 {
            if f & 16 != 0 {
                let n = r.u8()?;
                // count of the ending → mask relative to existing ones
                let mut existing = 0u8;
                for p in s.headers.iter().rev() {
                    if p.repeat_open {
                        existing |= p.alt;
                        break;
                    }
                    existing |= p.alt;
                }
                h.alt = if n == 0 {
                    0
                } else {
                    (((1u16 << n.min(8)) - 1) as u8) & !existing
                };
            }
            if f & 32 != 0 {
                h.marker = Some(read_marker(&mut r)?);
            }
            if f & 64 != 0 {
                h.key = r.i8()?;
                h.minor = r.i8()? != 0;
            }
        } else {
            if f & 32 != 0 {
                h.marker = Some(read_marker(&mut r)?);
            }
            if f & 64 != 0 {
                h.key = r.i8()?;
                h.minor = r.i8()? != 0;
            }
            if f & 16 != 0 {
                h.alt = r.u8()?;
            }
            if f & 3 != 0 {
                r.skip(4)?;
            }
            if f & 16 == 0 {
                r.skip(1)?;
            }
            h.triplet_feel = r.u8()?;
        }
        if i == 0 && f & 64 == 0 {
            h.key = s.key;
        }
        h.double_bar = f & 128 != 0;
        s.headers.push(h);
    }
    // tracks
    for i in 0..tcount as usize {
        if ver >= 500 && (i == 0 || ver == 500) {
            r.skip(1)?;
        }
        let f1 = r.u8()?;
        let name = r.byte_str(40)?;
        let ns = r.i32()?.clamp(1, 7) as usize;
        let mut strings = Vec::new();
        for k in 0..7 {
            let t = r.i32()?;
            if k < ns {
                strings.push(t.clamp(0, 127) as u8);
            }
        }
        let port = r.i32()?;
        let ch = r.i32()?;
        let _eff = r.i32()?;
        let frets = r.i32()?;
        let capo = r.i32()?;
        let color = [r.u8()?, r.u8()?, r.u8()?];
        r.skip(1)?;
        let idx = ((port.clamp(1, 4) - 1) * 16 + (ch.clamp(1, 16) - 1)) as usize;
        let c = &chans[idx.min(63)];
        let channel = (ch.clamp(1, 16) - 1) as u8;
        let mut t = Track::guitar(&name, 0);
        t.strings = strings;
        t.frets = frets.clamp(1, 36) as u8;
        t.capo = capo.clamp(0, 24) as u8;
        t.color = color;
        t.channel = channel;
        t.percussion = f1 & 1 != 0 || channel == 9;
        t.program = c.program.clamp(0, 127) as u8;
        t.volume = c.volume;
        t.pan = c.pan;
        t.chorus = c.chorus;
        t.reverb = c.reverb;
        if ver >= 500 {
            t.solo = f1 & 16 != 0;
            t.mute = f1 & 32 != 0;
            r.i16()?;
            r.u8()?;
            r.u8()?;
            r.u8()?;
            r.skip(12)?;
            r.skip(12)?;
            // RSE instrument
            r.skip(12)?;
            if ver == 500 {
                r.skip(3)?;
            } else {
                r.skip(4)?;
                r.skip(4)?; // equalizer
                r.int_byte_str()?;
                r.int_byte_str()?;
            }
        }
        s.tracks.push(t);
    }
    if ver >= 500 {
        r.skip(if ver == 500 { 2 } else { 1 })?;
    }
    // Measure bodies ordered by (measure_index, track_index)
    let voices = if ver >= 500 { 2 } else { 1 };
    for mi in 0..mcount as usize {
        for ti in 0..tcount as usize {
            let mut m = Measure::default();
            for v in 0..voices {
                let nb = r.i32()?;
                if !(0..=1024).contains(&nb) {
                    return Err(format!("Compás {} dañado (pista {}).", mi + 1, ti + 1));
                }
                for _ in 0..nb {
                    if let Some(b) = read_beat(&mut r, &s.tracks[ti])? {
                        m.voices[v].push(b);
                    }
                }
            }
            if ver >= 500 {
                r.u8().ok();
            }
            s.tracks[ti].measures.push(m);
        }
    }
    s.normalize();
    s.resolve_ties();
    Ok(s)
}

fn read_marker(r: &mut Reader) -> R<Marker> {
    let title = r.int_byte_str()?;
    let c = [r.u8()?, r.u8()?, r.u8()?];
    r.skip(1)?;
    Ok(Marker { title, color: c })
}

fn read_bend(r: &mut Reader) -> R<Bend> {
    let kind = r.i8()?;
    let value = r.i32()?;
    let raw_n = r.i32()?;
    if !(0..=256).contains(&raw_n) {
        return Err(format!("Número de puntos de bend inválido: {raw_n}"));
    }
    let mut pts = Vec::with_capacity(raw_n as usize);
    for _ in 0..raw_n {
        let pos = r.i32()?;
        let val = r.i32()?;
        let vib = r.bool()?;
        pts.push((pos, val, vib));
    }
    Ok(Bend { kind, value, points: pts })
}

fn read_chord(r: &mut Reader, ver: u32) -> R<String> {
    let new_format = r.bool()?;
    if !new_format {
        let name = r.int_byte_str()?;
        let first = r.i32()?;
        if first != 0 {
            r.skip(24)?;
        }
        return Ok(name);
    }
    if ver < 400 {
        r.bool()?;
        r.skip(3)?;
        r.skip(4 * 5)?;
        r.bool()?;
        let name = r.byte_str(22)?;
        r.skip(4 * 3)?;
        r.i32()?;
        r.skip(4 * 6)?;
        r.i32()?;
        r.skip(4 * 6)?;
        r.skip(7)?;
        r.skip(1)?;
        Ok(name)
    } else {
        r.bool()?;
        r.skip(3)?;
        r.skip(3)?;
        r.skip(8)?;
        r.bool()?;
        let name = r.byte_str(22)?;
        r.skip(3)?;
        r.i32()?;
        r.skip(4 * 7)?;
        r.skip(1 + 15)?;
        r.skip(7 + 1)?;
        r.skip(7)?;
        r.bool()?;
        Ok(name)
    }
}

fn read_beat(r: &mut Reader, track: &Track) -> R<Option<Beat>> {
    let ver = r.ver;
    let f = r.u8()?;
    let mut status = 1u8;
    if f & 0x40 != 0 {
        status = r.u8()?;
    }
    let dcode = r.i8()?.clamp(-2, 4);
    let mut dur = Dur { value: (1i32 << (dcode + 2)) as u8, dotted: f & 1 != 0, tuplet: (1, 1) };
    if f & 0x20 != 0 {
        dur.tuplet = Dur::tuplet_from_enters(r.i32()?);
    }
    let mut b = Beat::new(dur);
    let mut note_vibrato = false;
    let mut note_harm = 0u8;
    if f & 0x02 != 0 {
        let c = read_chord(r, ver)?;
        if !c.is_empty() {
            b.chord = Some(c);
        }
    }
    if f & 0x04 != 0 {
        b.text = Some(r.int_byte_str()?);
    }
    if f & 0x08 != 0 {
        if ver < 400 {
            let f1 = r.u8()?;
            note_vibrato = f1 & 1 != 0;
            b.fx.vibrato_wide = f1 & 2 != 0;
            b.fx.fade_in = f1 & 0x10 != 0;
            if f1 & 0x20 != 0 {
                let t = r.u8()?;
                let v = r.i32()?;
                if t == 0 {
                    let dip = v.saturating_neg().saturating_mul(2);
                    b.fx.tremolo_bar = Some(Bend { kind: 1, value: v, points: vec![(0, 0, false), (30, dip, false), (60, 0, false)] });
                } else {
                    b.fx.tap = t;
                }
            }
            if f1 & 0x40 != 0 {
                let down = r.i8()?;
                let up = r.i8()?;
                b.fx.stroke = if up > 0 { -up } else { down };
            }
            if f1 & 4 != 0 {
                note_harm = 1;
            }
            if f1 & 8 != 0 {
                note_harm = 2;
            }
        } else {
            let f1 = r.i8()? as u8;
            let f2 = r.i8()? as u8;
            b.fx.vibrato_wide = f1 & 2 != 0;
            b.fx.fade_in = f1 & 0x10 != 0;
            if f1 & 0x20 != 0 {
                b.fx.tap = r.i8()? as u8;
            }
            if f2 & 4 != 0 {
                b.fx.tremolo_bar = Some(read_bend(r)?);
            }
            if f1 & 0x40 != 0 {
                let a = r.i8()?;
                let c = r.i8()?;
                // v5: first byte is the up-stroke
                b.fx.stroke = if ver >= 500 {
                    if a > 0 { -a } else { c }
                } else if c > 0 {
                    -c
                } else {
                    a
                };
            }
            if f2 & 2 != 0 {
                r.i8()?;
            }
        }
    }
    if f & 0x10 != 0 {
        // mix table change
        let _instr = r.i8()?;
        if ver >= 500 {
            r.skip(12)?;
            if ver == 500 {
                r.skip(3)?;
            } else {
                r.skip(4)?;
            }
            if ver == 500 {
                r.skip(1)?;
            }
        }
        let mut vals = [0i8; 6];
        for v in vals.iter_mut() {
            *v = r.i8()?;
        }
        if ver >= 500 {
            r.int_byte_str()?;
        }
        let tempo = r.i32()?;
        for v in vals.iter() {
            if *v >= 0 {
                r.i8()?;
            }
        }
        if tempo >= 0 {
            b.tempo = Some(tempo.clamp(20, 999) as u32);
            r.i8()?;
            if ver > 500 {
                r.bool()?;
            }
        }
        if ver >= 400 {
            r.u8()?;
        }
        if ver >= 500 {
            r.i8()?;
            if ver > 500 {
                r.int_byte_str()?;
                r.int_byte_str()?;
            }
        }
    }
    // notes: always iterate 1..=7 so stray string bits in sf never desync the byte stream
    let sf = r.u8()?;
    let max_strings = track.strings.len() as u8;
    for sn in 1..=7u8 {
        if sf & (1 << (7 - sn)) != 0 {
            let mut n = read_note(r, sn, track.percussion)?;
            if sn <= max_strings {
                if note_vibrato {
                    n.fx.vibrato = true;
                }
                if note_harm != 0 && n.fx.harmonic == 0 {
                    n.fx.harmonic = note_harm;
                }
                b.notes.push(n);
            }
        }
    }
    if ver >= 500 {
        let f2 = r.i16()?;
        if f2 & 0x800 != 0 {
            r.u8()?;
        }
    }
    if status == 0 {
        if b.tempo.is_some() || b.chord.is_some() || b.text.is_some() {
            b.notes.clear();
            b.rest = true;
            return Ok(Some(b));
        }
        return Ok(None);
    }
    b.rest = b.notes.is_empty();
    Ok(Some(b))
}

fn read_note(r: &mut Reader, string: u8, percussion: bool) -> R<Note> {
    let ver = r.ver;
    let f = r.u8()?;
    let mut n = Note::new(string, 0);
    n.fx.heavy_accent = ver >= 500 && f & 2 != 0;
    n.fx.ghost = f & 4 != 0;
    n.fx.accent = f & 0x40 != 0;
    if f & 0x20 != 0 {
        n.kind = match r.u8()? {
            2 => NoteKind::Tie,
            3 => NoteKind::Dead,
            _ => NoteKind::Normal,
        };
    }
    if ver < 500 && f & 1 != 0 {
        r.skip(2)?;
    }
    if f & 0x10 != 0 {
        n.velocity = velocity_from_dyn(r.i8()? as i32);
    }
    if f & 0x20 != 0 {
        let fret = r.i8()?;
        let limit = if percussion { 127 } else { 99 };
        n.fret = if (0..=limit).contains(&fret) { fret as u8 } else { 0 };
    }
    if f & 0x80 != 0 {
        r.skip(2)?;
    }
    if ver >= 500 {
        if f & 1 != 0 {
            r.f64()?;
        }
        r.u8()?;
    }
    if f & 0x08 != 0 {
        if ver < 400 {
            let f1 = r.u8()?;
            n.fx.hammer = f1 & 2 != 0;
            n.fx.let_ring = f1 & 8 != 0;
            if f1 & 1 != 0 {
                n.fx.bend = Some(read_bend(r)?);
            }
            if f1 & 0x10 != 0 {
                let fret = r.i8()?;
                let vel = r.u8()?;
                let tr = r.i8()?;
                let d = r.u8()?;
                n.fx.grace = Some(Grace { fret: fret.max(0) as u8, velocity: velocity_from_dyn(vel as i32), dead: fret < 0, transition: tr.max(0) as u8, dur: d });
            }
            if f1 & 4 != 0 {
                n.fx.slide = 1;
            }
        } else {
            let f1 = r.i8()? as u8;
            let f2 = r.i8()? as u8;
            n.fx.hammer = f1 & 2 != 0;
            n.fx.let_ring = f1 & 8 != 0;
            n.fx.staccato = f2 & 1 != 0;
            n.fx.palm_mute = f2 & 2 != 0;
            n.fx.vibrato = f2 & 0x40 != 0;
            if f1 & 1 != 0 {
                n.fx.bend = Some(read_bend(r)?);
            }
            if f1 & 0x10 != 0 {
                if ver >= 500 {
                    let fret = r.u8()?;
                    let vel = r.u8()?;
                    let tr = r.u8()?;
                    let d = r.u8()?;
                    let fl = r.u8()?;
                    n.fx.grace = Some(Grace { fret, velocity: velocity_from_dyn(vel as i32), dead: fl & 1 != 0, transition: tr, dur: d });
                } else {
                    let fret = r.i8()?;
                    let vel = r.u8()?;
                    let tr = r.i8()?;
                    let d = r.u8()?;
                    n.fx.grace = Some(Grace { fret: fret.max(0) as u8, velocity: velocity_from_dyn(vel as i32), dead: fret < 0, transition: tr.max(0) as u8, dur: d });
                }
            }
            if f2 & 4 != 0 {
                n.fx.tremolo = match r.i8()? {
                    1 => 8,
                    2 => 16,
                    _ => 32,
                };
            }
            if f2 & 8 != 0 {
                if ver >= 500 {
                    n.fx.slide = r.u8()?;
                } else {
                    n.fx.slide = match r.i8()? {
                        -2 => 32,
                        -1 => 16,
                        1 => 1,
                        2 => 2,
                        3 => 4,
                        4 => 8,
                        _ => 0,
                    };
                }
            }
            if f2 & 0x10 != 0 {
                let t = r.i8()?;
                n.fx.harmonic = match t {
                    1 => 1,
                    2 => {
                        if ver >= 500 {
                            r.skip(3)?;
                        }
                        2
                    }
                    3 => {
                        if ver >= 500 {
                            r.u8()?;
                        }
                        3
                    }
                    4 => 4,
                    5 => 5,
                    15 | 17 | 22 => 2,
                    _ => 0,
                };
            }
            if f2 & 0x20 != 0 {
                let fret = r.i8()?;
                let per = r.i8()?;
                n.fx.trill = Some((fret.max(0) as u8, per.max(0) as u8));
            }
        }
    }
    Ok(n)
}

// ------------------------------------------------------------------ writer (v5.10)

struct W {
    b: Vec<u8>,
}

impl W {
    fn u8(&mut self, v: u8) {
        self.b.push(v);
    }
    fn i8(&mut self, v: i8) {
        self.b.push(v as u8);
    }
    fn bool(&mut self, v: bool) {
        self.b.push(v as u8);
    }
    fn i16(&mut self, v: i16) {
        self.b.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.b.extend_from_slice(&v.to_le_bytes());
    }
    fn pad(&mut self, n: usize) {
        self.b.extend(std::iter::repeat(0).take(n));
    }
    fn enc(s: &str) -> Vec<u8> {
        s.chars().map(|c| if (c as u32) < 256 { c as u32 as u8 } else { b'?' }).collect()
    }
    fn byte_str(&mut self, s: &str, count: usize) {
        let mut e = Self::enc(s);
        e.truncate(count);
        self.u8(e.len() as u8);
        let l = e.len();
        self.b.extend(e);
        self.pad(count - l);
    }
    fn int_byte_str(&mut self, s: &str) {
        let mut e = Self::enc(s);
        e.truncate(255);
        self.i32(e.len() as i32 + 1);
        self.u8(e.len() as u8);
        self.b.extend(e);
    }
    fn int_str(&mut self, s: &str) {
        let e = Self::enc(s);
        self.i32(e.len() as i32);
        self.b.extend(e);
    }
    fn bend(&mut self, b: &Bend) {
        self.i8(b.kind);
        self.i32(b.value);
        let pts = &b.points[..b.points.len().min(64)];
        self.i32(pts.len() as i32);
        for p in pts {
            self.i32(p.0);
            self.i32(p.1);
            self.bool(p.2);
        }
    }
}

/// Assign MIDI channels to tracks: drums on 10th channel (index 9), others in order skipping it.
pub fn assign_channels(song: &mut Song) {
    let mut next = 0u8;
    for t in &mut song.tracks {
        if t.percussion {
            t.channel = 9;
        } else {
            if next == 9 {
                next += 1;
            }
            t.channel = next % 16;
            if t.channel == 9 {
                t.channel = 10;
            }
            next = (next + 1) % 16;
        }
    }
}

pub fn write_gp5(song_in: &Song) -> Vec<u8> {
    let mut song = song_in.clone();
    song.normalize();
    assign_channels(&mut song);
    let mut w = W { b: Vec::with_capacity(64 * 1024) };
    w.byte_str("FICHIER GUITAR PRO v5.10", 30);
    for s in [&song.title, &song.subtitle, &song.artist, &song.album, &song.words, &song.music, &song.copyright, &song.tab, &song.instructions] {
        w.int_byte_str(s);
    }
    w.i32(song.notice.len() as i32);
    for n in &song.notice {
        w.int_byte_str(n);
    }
    // lyrics
    w.i32(0);
    for _ in 0..5 {
        w.i32(1);
        w.int_str("");
    }
    // RSE master effect
    w.i32(100);
    w.i32(0);
    w.pad(11);
    // page setup
    for v in [210, 297, 10, 10, 15, 10, 100] {
        w.i32(v);
    }
    w.u8(0xff);
    w.u8(1);
    for s in ["%TITLE%", "%SUBTITLE%", "%ARTIST%", "%ALBUM%", "Words by %WORDS%", "Music by %MUSIC%", "Words & Music by %WORDSMUSIC%", "Copyright %COPYRIGHT%", "All Rights Reserved - International Copyright Secured", "Page %N%/%P%"] {
        w.int_byte_str(s);
    }
    w.int_byte_str(&song.tempo_name);
    w.i32(song.tempo as i32);
    w.bool(false);
    w.i8(song.key);
    w.i32(0);
    // Assign GP5 64-slot channel table (4 ports × 16 channels) so >15 melodic tracks
    // and multiple percussion tracks preserve their program/volume/pan/chorus/reverb.
    let mut track_slots: Vec<usize> = Vec::with_capacity(song.tracks.len());
    let mut next_melodic = 0usize;
    let mut next_drum_port = 0usize;
    for t in &song.tracks {
        if t.percussion {
            let slot = (next_drum_port.min(3)) * 16 + 9;
            next_drum_port += 1;
            track_slots.push(slot);
        } else {
            while next_melodic < 64 && next_melodic % 16 == 9 {
                next_melodic += 1;
            }
            let slot = next_melodic.min(63);
            if next_melodic < 63 {
                next_melodic += 1;
            }
            track_slots.push(slot);
        }
    }
    // channels
    for c in 0..64usize {
        let t = track_slots
            .iter()
            .position(|&s| s == c)
            .and_then(|ti| song.tracks.get(ti));
        let (prog, vol, pan, cho, rev) = match t {
            Some(t) => (if t.percussion { -1 } else { t.program as i32 }, t.volume, t.pan, t.chorus, t.reverb),
            None => (if c % 16 == 9 { -1 } else { 25 }, 104, 64, 0, 0),
        };
        w.i32(prog);
        w.i8(((vol as i32 + 4) / 8).min(16) as i8);
        w.i8(((pan as i32 + 4) / 8).min(16) as i8);
        w.i8(((cho as i32 + 4) / 8).min(16) as i8);
        w.i8(((rev as i32 + 4) / 8).min(16) as i8);
        w.i8(0);
        w.i8(0);
        w.pad(2);
    }
    for _ in 0..19 {
        w.i16(-1);
    }
    w.i32(0);
    w.i32(song.headers.len() as i32);
    w.i32(song.tracks.len() as i32);
    // headers
    for (i, h) in song.headers.iter().enumerate() {
        let prev = if i > 0 { Some(&song.headers[i - 1]) } else { None };
        if prev.is_some() {
            w.pad(1);
        }
        let mut f = 0u8;
        match prev {
            None => f |= 1 | 2 | 64,
            Some(p) => {
                if p.num != h.num {
                    f |= 1;
                }
                if p.den != h.den {
                    f |= 2;
                }
                if p.key != h.key || p.minor != h.minor {
                    f |= 64;
                }
            }
        }
        if h.repeat_open {
            f |= 4;
        }
        if h.repeat_close > 0 {
            f |= 8;
        }
        if h.alt != 0 {
            f |= 16;
        }
        if h.marker.is_some() {
            f |= 32;
        }
        if h.double_bar {
            f |= 128;
        }
        w.u8(f);
        if f & 1 != 0 {
            w.i8(h.num as i8);
        }
        if f & 2 != 0 {
            w.i8(h.den as i8);
        }
        if f & 8 != 0 {
            w.i8(h.repeat_close.min(126) as i8 + 1);
        }
        if let Some(m) = &h.marker {
            w.int_byte_str(&m.title);
            w.u8(m.color[0]);
            w.u8(m.color[1]);
            w.u8(m.color[2]);
            w.pad(1);
        }
        if f & 64 != 0 {
            w.i8(h.key);
            w.i8(h.minor as i8);
        }
        if f & 16 != 0 {
            w.u8(h.alt);
        }
        if f & 3 != 0 {
            // Derive GP5 beam eighths per group from time signature
            let beams: [u8; 4] = match (h.num, h.den) {
                (3, 4) => [2, 2, 2, 0],
                (2, 4) => [2, 2, 0, 0],
                (6, 8) => [3, 3, 0, 0],
                (9, 8) => [3, 3, 3, 0],
                (12, 8) => [3, 3, 3, 3],
                (5, 4) => [3, 2, 2, 3],
                (7, 8) => [2, 2, 3, 0],
                _ => [2, 2, 2, 2],
            };
            for b in beams {
                w.u8(b);
            }
        }
        if f & 16 == 0 {
            w.pad(1);
        }
        w.u8(h.triplet_feel);
    }
    // tracks
    for (i, t) in song.tracks.iter().enumerate() {
        if i == 0 {
            w.pad(1);
        }
        let mut f1 = 8u8;
        if t.percussion {
            f1 |= 1;
        }
        if t.solo {
            f1 |= 16;
        }
        if t.mute {
            f1 |= 32;
        }
        w.u8(f1);
        w.byte_str(&t.name, 40);
        let ns = t.strings.len().clamp(1, 7);
        w.i32(ns as i32);
        for k in 0..7 {
            w.i32(*t.strings.get(k).unwrap_or(&0) as i32);
        }
        let slot = track_slots.get(i).copied().unwrap_or(0);
        let port = (slot / 16) as i32 + 1;
        let ch = (slot % 16) as i32 + 1;
        w.i32(port);
        w.i32(ch);
        w.i32(ch);
        w.i32(t.frets as i32);
        w.i32(t.capo as i32);
        w.u8(t.color[0]);
        w.u8(t.color[1]);
        w.u8(t.color[2]);
        w.pad(1);
        w.i16(if t.percussion { 2 } else { 3 });
        w.u8(0);
        w.u8(0);
        w.u8(0);
        let clef = if t.lowest() < 35 { 12 } else { 0 };
        w.i32(clef);
        w.i32(clef);
        w.i32(100);
        w.pad(12);
        w.i32(-1);
        w.i32(-1);
        w.i32(-1);
        w.i32(-1);
        w.pad(4);
        w.int_byte_str("");
        w.int_byte_str("");
    }
    w.pad(1);
    // measures
    for mi in 0..song.headers.len() {
        for t in &song.tracks {
            let m = &t.measures[mi];
            for v in 0..2 {
                w.i32(m.voices[v].len() as i32);
                for b in &m.voices[v] {
                    write_beat(&mut w, b, t);
                }
            }
            w.u8(0);
        }
    }
    w.b
}

fn write_beat(w: &mut W, b: &Beat, t: &Track) {
    let rest = b.notes.is_empty();
    let has_fx = b.fx != BeatFx::default();
    let mut f = 0u8;
    if b.dur.dotted {
        f |= 1;
    }
    if b.chord.is_some() {
        f |= 2;
    }
    if b.text.is_some() {
        f |= 4;
    }
    if has_fx {
        f |= 8;
    }
    if b.tempo.is_some() {
        f |= 16;
    }
    if b.dur.tuplet != (1, 1) {
        f |= 32;
    }
    if rest {
        f |= 64;
    }
    w.u8(f);
    if rest {
        w.u8(2);
    }
    let code = (b.dur.value.max(1) as f32).log2() as i8 - 2;
    w.i8(code);
    if f & 32 != 0 {
        w.i32(b.dur.tuplet.0 as i32);
    }
    if let Some(c) = &b.chord {
        w.i8(1);
        w.bool(true);
        w.pad(3);
        w.u8(0);
        w.u8(0);
        w.u8(0);
        w.i32(0);
        w.i32(0);
        w.bool(false);
        w.byte_str(c, 20);
        w.pad(2);
        w.u8(0);
        w.u8(0);
        w.u8(0);
        w.i32(1);
        for _ in 0..7 {
            w.i32(-1);
        }
        w.u8(0);
        w.pad(15);
        for _ in 0..7 {
            w.bool(true);
        }
        w.pad(1);
        for _ in 0..7 {
            w.i8(-2);
        }
        w.bool(false);
    }
    if let Some(tx) = &b.text {
        w.int_byte_str(tx);
    }
    if has_fx {
        let mut f1 = 0u8;
        let mut f2 = 0u8;
        if b.fx.vibrato_wide {
            f1 |= 2;
        }
        if b.fx.fade_in {
            f1 |= 16;
        }
        if b.fx.tap != 0 {
            f1 |= 32;
        }
        if b.fx.stroke != 0 {
            f1 |= 64;
        }
        if b.fx.tremolo_bar.is_some() {
            f2 |= 4;
        }
        w.u8(f1);
        w.u8(f2);
        if f1 & 32 != 0 {
            w.i8(b.fx.tap as i8);
        }
        if let Some(tb) = &b.fx.tremolo_bar {
            w.bend(tb);
        }
        if b.fx.stroke != 0 {
            if b.fx.stroke < 0 {
                w.i8(b.fx.stroke.saturating_neg());
                w.i8(0);
            } else {
                w.i8(0);
                w.i8(b.fx.stroke);
            }
        }
    }
    if let Some(tempo) = b.tempo {
        w.i8(-1);
        for _ in 0..4 {
            w.i32(-1);
        }
        for _ in 0..6 {
            w.i8(-1);
        }
        w.int_byte_str("");
        w.i32(tempo as i32);
        w.i8(0);
        w.bool(false);
        w.u8(0);
        w.i8(-1);
        w.int_byte_str("");
        w.int_byte_str("");
    }
    let max_s = t.strings.len().min(7) as u8;
    let mut sf = 0u8;
    for n in &b.notes {
        if n.string >= 1 && n.string <= max_s {
            sf |= 1 << (7 - n.string);
        }
    }
    w.u8(sf);
    let mut notes: Vec<&Note> = b.notes.iter().filter(|n| n.string >= 1 && n.string <= max_s).collect();
    notes.sort_by_key(|n| n.string);
    for n in notes {
        write_note(w, n);
    }
    w.i16(0);
}

fn write_note(w: &mut W, n: &Note) {
    let fx = &n.fx;
    let any_fx = fx.bend.is_some()
        || fx.hammer
        || fx.let_ring
        || fx.grace.is_some()
        || fx.staccato
        || fx.palm_mute
        || fx.tremolo != 0
        || fx.slide != 0
        || fx.harmonic != 0
        || fx.trill.is_some()
        || fx.vibrato;
    let mut f = 0x20u8;
    if fx.heavy_accent {
        f |= 2;
    }
    if fx.ghost {
        f |= 4;
    }
    if any_fx {
        f |= 8;
    }
    if n.velocity != DEFAULT_VELOCITY {
        f |= 16;
    }
    if fx.accent {
        f |= 64;
    }
    w.u8(f);
    w.u8(match n.kind {
        NoteKind::Normal => 1,
        NoteKind::Tie => 2,
        NoteKind::Dead => 3,
    });
    if f & 16 != 0 {
        w.i8(dyn_from_velocity(n.velocity) as i8);
    }
    w.i8(n.fret.min(127) as i8);
    w.u8(0);
    if any_fx {
        let mut f1 = 0u8;
        let mut f2 = 0u8;
        if fx.bend.is_some() {
            f1 |= 1;
        }
        if fx.hammer {
            f1 |= 2;
        }
        if fx.let_ring {
            f1 |= 8;
        }
        if fx.grace.is_some() {
            f1 |= 16;
        }
        if fx.staccato {
            f2 |= 1;
        }
        if fx.palm_mute {
            f2 |= 2;
        }
        if fx.tremolo != 0 {
            f2 |= 4;
        }
        if fx.slide != 0 {
            f2 |= 8;
        }
        if fx.harmonic != 0 {
            f2 |= 16;
        }
        if fx.trill.is_some() {
            f2 |= 32;
        }
        if fx.vibrato {
            f2 |= 64;
        }
        w.u8(f1);
        w.u8(f2);
        if let Some(b) = &fx.bend {
            w.bend(b);
        }
        if let Some(g) = &fx.grace {
            w.u8(g.fret);
            w.u8(dyn_from_velocity(g.velocity) as u8);
            w.u8(g.transition);
            w.u8(g.dur.max(1));
            w.u8(g.dead as u8);
        }
        if fx.tremolo != 0 {
            w.i8(match fx.tremolo {
                8 => 1,
                16 => 2,
                _ => 3,
            });
        }
        if fx.slide != 0 {
            w.u8(fx.slide);
        }
        if fx.harmonic != 0 {
            w.i8(fx.harmonic as i8);
            match fx.harmonic {
                2 => {
                    w.u8(0);
                    w.i8(0);
                    w.u8(1);
                }
                3 => w.u8(12),
                _ => {}
            }
        }
        if let Some((fr, per)) = fx.trill {
            w.i8(fr as i8);
            w.i8(per.max(1) as i8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gp5_roundtrip_8_strings_duplet_and_18_tracks() {
        let mut s = Song::new_blank();
        // 8-string guitar should save cleanly without shift overflow and reload cleanly
        let mut g8 = Track::guitar("8-String", 4);
        g8.strings = vec![64, 59, 55, 50, 45, 40, 35, 30];
        let mut b = Beat::new(Dur { value: 8, dotted: false, tuplet: (2, 3) });
        b.notes.push(Note::new(1, 12));
        b.notes.push(Note::new(8, 3)); // 8th string ignored cleanly in GP5 without desync
        b.rest = false;
        g8.measures[0].voices[0].push(b);
        s.tracks = vec![g8];
        // Add 17 more melodic tracks with unique programs to verify 64-slot GP5 port mapping
        for i in 1..18 {
            let mut t = Track::guitar(&format!("T{i}"), 4);
            t.program = (i * 4) as u8;
            s.tracks.push(t);
        }
        let bytes = write_gp5(&s);
        let s2 = read(&bytes).expect("reloading GP5 must succeed");
        assert_eq!(s2.tracks.len(), 18);
        assert_eq!(s2.tracks[0].strings.len(), 7);
        assert_eq!(s2.tracks[0].measures[0].voices[0][0].dur.tuplet, (2, 3));
        assert_eq!(s2.tracks[17].program, 17 * 4);
    }
}
