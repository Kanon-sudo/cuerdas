//! Default editor, playback, and export settings for Cuerdas.

/// Metronome disabled by default on startup.
pub const METRONOME_ON: bool = false;
/// Count-in disabled by default on startup.
pub const COUNT_DOWN_ON: bool = false;
/// Default metronome level on the 0..16 mixer scale.
pub const METRONOME_VOLUME: u8 = 16;
/// Accent the first beat of each measure with a distinct metronome sound.
pub const METRONOME_DIFFERENT_FIRST: bool = true;
/// Audition notes as they are entered in the score.
pub const PLAY_WHILE_EDITING: bool = true;
/// Speed-trainer loop defaults (start %, end %, step %).
pub const LOOP_TEMPO_FROM: u32 = 50;
pub const LOOP_TEMPO_TO: u32 = 100;
pub const LOOP_TEMPO_INC: u32 = 10;
/// Render inactive voices dimmed while editing.
pub const GREY_OTHER_VOICE: bool = true;
/// Show both tablature and standard notation staves by default.
pub const HIDE_TAB: bool = false;
pub const HIDE_NOTATION: bool = false;
/// Default score zoom percentage.
pub const ZOOM_PERCENT: u32 = 100;
/// Maximum line width (in columns) for ASCII tablature export.
pub const ASCII_COLUMNS: usize = 80;
/// Base number of dashes per beat in ASCII tablature export.
pub const ASCII_DASHES: usize = 3;
/// Periodic recovery snapshot settings (enabled by default, every 10 minutes).
pub const AUTO_BACKUP: bool = true;
pub const AUTO_BACKUP_EVERY_MIN: u64 = 10;

/// Convert a 0..16 mixer volume level into a 0..127 MIDI velocity.
pub fn metronome_velocity(vol: u8) -> u8 {
    ((vol as u16) * 8).min(127) as u8
}
