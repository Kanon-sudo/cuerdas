//! Score data model: song → tracks → measures → voices → beats → notes.

pub const QUARTER: u32 = 960; // ticks per quarter note

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Dur {
    /// 1 whole, 2 half, 4 quarter, 8 eighth, 16, 32, 64
    pub value: u8,
    pub dotted: bool,
    /// (enters, times): 3 in the time of 2 → (3,2); (1,1) none
    pub tuplet: (u8, u8),
}

impl Default for Dur {
    fn default() -> Self {
        Dur { value: 4, dotted: false, tuplet: (1, 1) }
    }
}

impl Dur {
    pub fn ticks(&self) -> u32 {
        let mut t = QUARTER * 4 / self.value.max(1) as u32;
        if self.dotted {
            t += t / 2;
        }
        t * self.tuplet.1 as u32 / self.tuplet.0.max(1) as u32
    }
    pub fn shorter(&mut self) {
        if self.value < 64 {
            self.value *= 2;
        }
    }
    pub fn longer(&mut self) {
        if self.value > 1 {
            self.value /= 2;
        }
    }
    pub fn tuplet_from_enters(n: i32) -> (u8, u8) {
        match n {
            2 => (2, 3),
            3 => (3, 2),
            4 => (4, 3),
            5 => (5, 4),
            6 => (6, 4),
            7 => (7, 4),
            9 => (9, 8),
            10 => (10, 8),
            11 => (11, 8),
            12 => (12, 8),
            13 => (13, 8),
            _ => (1, 1),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bend {
    pub kind: i8,
    pub value: i32,
    /// (position 0..60, value: 100 = whole tone, vibrato)
    pub points: Vec<(i32, i32, bool)>,
}

impl Bend {
    pub fn full() -> Self {
        Bend { kind: 1, value: 100, points: vec![(0, 0, false), (15, 100, false), (60, 100, false)] }
    }
    pub fn max_value(&self) -> i32 {
        self.points.iter().map(|p| p.1).max().unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grace {
    pub fret: u8,
    pub velocity: u8,
    pub dead: bool,
    pub transition: u8,
    /// 1 = 64th, 2 = 32nd, 3 = 16th
    pub dur: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NoteKind {
    #[default]
    Normal,
    Tie,
    Dead,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoteFx {
    pub hammer: bool,
    /// bitmask: 1 shift, 2 legato, 4 out down, 8 out up, 16 in from below, 32 in from above
    pub slide: u8,
    pub bend: Option<Bend>,
    pub let_ring: bool,
    pub ghost: bool,
    pub accent: bool,
    pub heavy_accent: bool,
    pub palm_mute: bool,
    pub staccato: bool,
    pub vibrato: bool,
    /// 0 none, 1 natural, 2 artificial, 3 tapped, 4 pinch, 5 semi
    pub harmonic: u8,
    pub grace: Option<Grace>,
    pub trill: Option<(u8, u8)>,
    /// 0 none, 8/16/32 tremolo picking speed
    pub tremolo: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// 1 = highest string
    pub string: u8,
    pub fret: u8,
    pub kind: NoteKind,
    pub velocity: u8,
    pub fx: NoteFx,
}

impl Note {
    pub fn new(string: u8, fret: u8) -> Self {
        Note { string, fret, kind: NoteKind::Normal, velocity: DEFAULT_VELOCITY, fx: NoteFx::default() }
    }
}

pub const DEFAULT_VELOCITY: u8 = 95; // dynamic "f"

pub fn velocity_from_dyn(d: i32) -> u8 {
    (16 * d - 1).clamp(1, 127) as u8
}
pub fn dyn_from_velocity(v: u8) -> i32 {
    ((v as i32 + 1) / 16).clamp(1, 8)
}
pub const DYN_NAMES: [&str; 8] = ["ppp", "pp", "p", "mp", "mf", "f", "ff", "fff"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BeatFx {
    pub vibrato_wide: bool,
    pub fade_in: bool,
    /// 0 none, 1 tap, 2 slap, 3 pop
    pub tap: u8,
    /// >0 down-stroke speed, <0 up-stroke
    pub stroke: i8,
    pub tremolo_bar: Option<Bend>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Beat {
    pub dur: Dur,
    pub rest: bool,
    pub notes: Vec<Note>,
    pub text: Option<String>,
    pub chord: Option<String>,
    pub fx: BeatFx,
    pub tempo: Option<u32>,
}

impl Beat {
    pub fn new(dur: Dur) -> Self {
        Beat { dur, rest: true, notes: vec![], text: None, chord: None, fx: BeatFx::default(), tempo: None }
    }
    pub fn note(&self, string: u8) -> Option<&Note> {
        self.notes.iter().find(|n| n.string == string)
    }
    pub fn note_mut(&mut self, string: u8) -> Option<&mut Note> {
        self.notes.iter_mut().find(|n| n.string == string)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measure {
    pub voices: [Vec<Beat>; 2],
}

impl Measure {
    pub fn ticks(&self, voice: usize) -> u32 {
        self.voices[voice].iter().map(|b| b.dur.ticks()).sum()
    }
    pub fn has_notes(&self) -> bool {
        self.voices.iter().any(|v| v.iter().any(|b| !b.notes.is_empty()))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub title: String,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub num: u8,
    pub den: u8,
    pub repeat_open: bool,
    /// number of times to jump back (0 = no repeat close)
    pub repeat_close: u8,
    /// bitmask of alternate endings (bit0 = 1st ending)
    pub alt: u8,
    pub marker: Option<Marker>,
    pub key: i8,
    pub minor: bool,
    pub double_bar: bool,
    pub triplet_feel: u8,
}

impl Default for Header {
    fn default() -> Self {
        Header {
            num: 4,
            den: 4,
            repeat_open: false,
            repeat_close: 0,
            alt: 0,
            marker: None,
            key: 0,
            minor: false,
            double_bar: false,
            triplet_feel: 0,
        }
    }
}

impl Header {
    pub fn length(&self) -> u32 {
        QUARTER * 4 * self.num as u32 / self.den.max(1) as u32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub name: String,
    /// MIDI pitch of each open string, index 0 = string 1 = highest
    pub strings: Vec<u8>,
    pub frets: u8,
    pub capo: u8,
    pub color: [u8; 3],
    pub program: u8,
    pub channel: u8,
    pub volume: u8,
    pub pan: u8,
    pub chorus: u8,
    pub reverb: u8,
    pub percussion: bool,
    pub mute: bool,
    pub solo: bool,
    pub measures: Vec<Measure>,
}

impl Track {
    pub fn guitar(name: &str, measures: usize) -> Self {
        Track {
            name: name.to_string(),
            strings: vec![64, 59, 55, 50, 45, 40],
            frets: 24,
            capo: 0,
            color: [255, 0, 0],
            program: 25,
            channel: 0,
            volume: 104,
            pan: 64,
            chorus: 0,
            reverb: 0,
            percussion: false,
            mute: false,
            solo: false,
            measures: vec![Measure::default(); measures],
        }
    }
    pub fn pitch(&self, n: &Note) -> u8 {
        if self.percussion {
            return n.fret.min(127);
        }
        let open = n
            .string
            .checked_sub(1)
            .and_then(|i| self.strings.get(i as usize))
            .copied()
            .unwrap_or(40) as i32;
        (open + self.capo as i32 + n.fret as i32).clamp(0, 127) as u8
    }
    pub fn lowest(&self) -> u8 {
        *self.strings.iter().min().unwrap_or(&40)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub album: String,
    pub words: String,
    pub music: String,
    pub copyright: String,
    pub tab: String,
    pub instructions: String,
    pub notice: Vec<String>,
    pub tempo: u32,
    pub tempo_name: String,
    pub key: i8,
    pub headers: Vec<Header>,
    pub tracks: Vec<Track>,
}

impl Song {
    pub fn new_blank() -> Self {
        let n = 4;
        Song {
            title: String::new(),
            subtitle: String::new(),
            artist: String::new(),
            album: String::new(),
            words: String::new(),
            music: String::new(),
            copyright: String::new(),
            tab: String::new(),
            instructions: String::new(),
            notice: vec![],
            tempo: 120,
            tempo_name: "Moderate".into(),
            key: 0,
            headers: vec![Header::default(); n],
            tracks: vec![Track::guitar("Pista 1", n)],
        }
    }

    pub fn add_measure(&mut self, at: usize) {
        let h = self.headers.get(at.saturating_sub(1)).cloned().unwrap_or_default();
        let h = Header { repeat_open: false, repeat_close: 0, alt: 0, marker: None, double_bar: false, ..h };
        let at = at.min(self.headers.len());
        self.headers.insert(at, h);
        for t in &mut self.tracks {
            t.measures.insert(at.min(t.measures.len()), Measure::default());
        }
    }

    pub fn remove_measure(&mut self, at: usize) {
        if self.headers.len() <= 1 || at >= self.headers.len() {
            return;
        }
        self.headers.remove(at);
        for t in &mut self.tracks {
            if at < t.measures.len() {
                t.measures.remove(at);
            }
        }
    }

    /// Make every track have exactly one measure per header and clamp invalid values.
    pub fn normalize(&mut self) {
        if self.headers.is_empty() {
            self.headers.push(Header::default());
        }
        self.tempo = self.tempo.clamp(20, 400);
        self.key = self.key.clamp(-7, 7);
        for h in &mut self.headers {
            h.num = h.num.clamp(1, 32);
            h.den = match h.den {
                1 | 2 | 4 | 8 | 16 | 32 => h.den,
                _ => 4,
            };
            h.key = h.key.clamp(-7, 7);
        }
        let n = self.headers.len();
        for t in &mut self.tracks {
            t.measures.resize(n, Measure::default());
            if t.strings.is_empty() {
                t.strings = vec![64, 59, 55, 50, 45, 40];
            } else if t.strings.len() > 16 {
                t.strings.truncate(16);
            }
            t.program = t.program.min(127);
            t.frets = t.frets.clamp(1, 36);
            let ns = t.strings.len() as u8;
            for m in &mut t.measures {
                for v in &mut m.voices {
                    for b in v.iter_mut() {
                        if b.dur.value == 0 {
                            b.dur.value = 4;
                        }
                        if b.dur.tuplet.0 == 0 || b.dur.tuplet.1 == 0 {
                            b.dur.tuplet = (1, 1);
                        }
                        b.notes.retain(|nt| nt.string >= 1 && nt.string <= ns);
                        b.notes.sort_by_key(|nt| nt.string);
                        b.notes.dedup_by_key(|nt| nt.string);
                        b.rest = b.notes.is_empty();
                    }
                }
            }
        }
        if self.tracks.is_empty() {
            self.tracks.push(Track::guitar("Pista 1", n));
        }
    }

    /// Absolute start tick of each measure (ignoring repeats).
    pub fn measure_starts(&self) -> Vec<u32> {
        let mut v = Vec::with_capacity(self.headers.len());
        let mut t = 0;
        for h in &self.headers {
            v.push(t);
            t += h.length();
        }
        v
    }

    /// Fill tied notes with the fret of the preceding note on the same string,
    /// supporting arbitrary string counts, ignoring dead notes, and respecting alternate endings.
    pub fn resolve_ties(&mut self) {
        let headers = &self.headers;
        for t in &mut self.tracks {
            let nslots = t.strings.len() + 1;
            for voice in 0..2 {
                let mut last: Vec<u8> = vec![0; nslots];
                let mut pre_ending_last: Option<Vec<u8>> = None;
                let mut in_ending = false;
                for (mi, m) in t.measures.iter_mut().enumerate() {
                    let h = headers.get(mi);
                    let alt = h.map(|x| x.alt).unwrap_or(0);
                    let rep_open = h.map(|x| x.repeat_open).unwrap_or(false);
                    if rep_open {
                        pre_ending_last = None;
                        in_ending = false;
                    }
                    if alt != 0 {
                        if !in_ending {
                            pre_ending_last = Some(last.clone());
                            in_ending = true;
                        } else if let Some(saved) = &pre_ending_last {
                            // Entering a subsequent alternate ending (e.g., 2nd ending): restore pre-volta frets
                            last = saved.clone();
                        }
                    } else if in_ending && mi > 0 && headers.get(mi - 1).map(|x| x.repeat_close > 0).unwrap_or(false) {
                        in_ending = false;
                        pre_ending_last = None;
                    }
                    for b in &mut m.voices[voice] {
                        for n in &mut b.notes {
                            let s = (n.string as usize).min(nslots.saturating_sub(1));
                            if n.kind == NoteKind::Tie {
                                if last[s] > 0 || n.fret == 0 {
                                    n.fret = last[s];
                                }
                            } else if n.kind != NoteKind::Dead {
                                last[s] = n.fret;
                            }
                        }
                    }
                }
            }
        }
    }
}

pub const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn pitch_name(p: u8) -> String {
    format!("{}{}", NOTE_NAMES[(p % 12) as usize], (p / 12) as i32 - 1)
}
