//! Что плеер сообщает системной панели управления музыкой: на Linux - MPRIS
//! (`platform::linux::mpris`), на Android - `MediaSession` службы. Снимок строит `media_ui`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use player_core::settings::Repeat;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    Stopped,
}

/// Трек для `Metadata`. `id` растёт с каждой сменой трека.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackMeta {
    pub id: u64,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub length: Option<Duration>,
    pub path: PathBuf,
    /// `file://` картинки обложки, когда она записана.
    pub art: Option<String>,
}

/// Всё, что панель показывает о плеере, кроме места в треке (оно меняется каждый кадр и идёт
/// отдельно, `MediaSession::set_position`).
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub status: Status,
    /// Звук правда идёт: трек открыт, не на паузе и звук не убран. `Playing` при выключенном
    /// звуке - ещё не звук: Android по нему берёт фокус звука и не даёт процессору уснуть.
    pub sounding: bool,
    pub track: Option<Arc<TrackMeta>>,
    /// От 0 до 1.
    pub volume: f64,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub can_step: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            status: Status::Stopped,
            sounding: false,
            track: None,
            volume: 1.0,
            repeat: Repeat::Off,
            shuffle: false,
            can_step: false,
            can_play: false,
            can_pause: false,
            can_seek: false,
        }
    }
}
