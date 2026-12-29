//! Плеер для системной панели (`media.rs`; MPRIS на Linux, `MediaSession` на Android): снимок
//! состояния после изменений и команды с панели.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::app::App;
use crate::media::{Snapshot, Status, TrackMeta};
use crate::platform::{self, MediaSession};

impl App {
    pub fn start_media(&mut self, raise: impl Fn() + Send + Sync + 'static) {
        self.media = Some(MediaSession::start(raise));
        self.sync_media();
    }

    /// Новый трек в футере (играет или отложен): новый `mpris:trackid`, обложка - когда прочитается.
    pub(crate) fn media_track_shown(&mut self, index: usize) {
        let Some(track) = self.tracks.get(index) else {
            return;
        };
        self.track_serial += 1;
        self.media_track = Some(Arc::new(TrackMeta {
            id: self.track_serial,
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            length: self.duration,
            path: track.path.clone(),
            art: None,
        }));
    }

    /// Куда фону записать обложку играющего трека для панели; `None` - не нужно.
    pub(crate) fn media_art_target(&self) -> Option<(u64, PathBuf)> {
        let track = self.media_track.as_ref()?;
        Some((track.id, self.media.as_ref()?.art_base(track.id)?))
    }

    /// Обложка трека `id` записана в `file`. Трек уже другой - файл не нужен.
    pub(crate) fn media_art_ready(&mut self, id: u64, file: PathBuf) {
        let (Some(media), Some(track)) = (&mut self.media, &self.media_track) else {
            let _ = std::fs::remove_file(file);
            return;
        };
        if track.id != id {
            let _ = std::fs::remove_file(file);
            return;
        }
        let mut track = TrackMeta::clone(track);
        track.art = Some(platform::art_url(&file));
        media.art_written(file);
        self.media_track = Some(Arc::new(track));
        self.sync_media();
    }

    /// Отправляет в панель место в треке и, если что-то поменялось, снимок состояния.
    /// Зовётся после любых изменений, в том числе каждый кадр из `show_time`: снимок дешёвый.
    pub(crate) fn sync_media(&mut self) {
        let Some(media) = &self.media else {
            return;
        };
        media.set_position(self.position());
        let snapshot = self.media_snapshot();
        if self.media_sent.as_ref() != Some(&snapshot) {
            media.update(snapshot.clone());
            self.media_sent = Some(snapshot);
        }
    }

    /// Место прыгнуло (перемотка): панели узнают сигналом `Seeked`.
    pub(crate) fn media_seeked(&self) {
        if let Some(media) = &self.media {
            media.seeked(self.position());
        }
    }

    fn media_snapshot(&self) -> Snapshot {
        let open = self.track_open();
        let ready = open || self.parked.is_some();
        let status = match (ready, self.want_play) {
            (false, _) => Status::Stopped,
            (true, true) => Status::Playing,
            (true, false) => Status::Paused,
        };
        Snapshot {
            status,
            sounding: self.sounding(),
            track: self.media_track.clone(),
            volume: if self.muted { 0.0 } else { f64::from(self.volume) / 100.0 },
            repeat: self.settings.repeat,
            shuffle: self.settings.shuffle,
            can_step: !self.queue.is_empty(),
            can_play: self.current.is_some() || !self.view.is_empty(),
            can_pause: open,
            can_seek: ready && self.duration.is_some(),
        }
    }
}

/// Команды с системной панели: MPRIS на Linux, `MediaSession` на Android (там нет сдвига на
/// сколько-то и громкости с панели).
impl App {
    /// Есть где перематывать: трек открыт или отложен.
    fn can_seek_now(&self) -> bool {
        self.parked.is_some() || self.track_open()
    }

    pub fn media_play(&mut self) {
        if !self.want_play {
            self.toggle_play();
        }
    }

    pub fn media_pause(&mut self) {
        if self.want_play {
            self.toggle_play();
        }
    }

    /// «Стоп»: пауза и в начало трека.
    pub fn media_stop(&mut self) {
        self.media_pause();
        if self.can_seek_now() {
            self.seek_to_time(Duration::ZERO);
        }
    }

    /// Сдвиг на `offset` микросекунд; за конец трека - следующий трек.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn media_seek_by(&mut self, offset: i64) {
        if !self.can_seek_now() {
            return;
        }
        let step = Duration::from_micros(offset.unsigned_abs());
        let position = self.position();
        let target = if offset >= 0 { position + step } else { position.saturating_sub(step) };
        self.seek_to_time(target);
    }

    /// Место в треке; за концом трека - ничего (так велит спецификация).
    pub fn media_set_position(&mut self, at: Duration) {
        if self.can_seek_now() && self.duration.is_none_or(|duration| at <= duration) {
            self.seek_to_time(at);
        }
    }

    /// Громкость с панели, проценты: как будто сдвинули ползунок.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn media_set_volume(&mut self, percent: f32) {
        self.ui.set_volume(percent);
        self.volume_changed(percent);
    }
}
