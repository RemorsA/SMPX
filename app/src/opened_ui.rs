//! Файлы, открытые не из списка: «Открыть с помощью» в файловом менеджере (`smpx <файлы>`, в том
//! числе вторым запуском). Первый файл играет сразу с начала, очередь - эти файлы по порядку.
//!
//! Файлы вне библиотеки (например, из `~/Downloads`) в список, поиск и каталог не попадают: они
//! лежат в `App::outside`, а номерами идут сразу за библиотекой (`tracks.len() + i`). Поэтому
//! футер, очередь, «вперёд» и «назад», панель MPRIS, меню играющего трека и место для
//! продолжения работают с ними так же, как с треками библиотеки. Номер трека брать через
//! `App::track`, по пути - `App::index_of`. Файл нашёлся в библиотеке (скан дошёл до него) -
//! дальше он берётся оттуда.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use player_core::library::{self, Track};

use crate::app::App;
use crate::i18n::tr;
use crate::{in_main_thread, text};

/// Что прочиталось из переданных файлов.
pub struct Opened {
    /// Треки в том порядке, в каком их передали, без повторов.
    tracks: Vec<Track>,
    /// Не открылись: такого файла нет или это не трек.
    skipped: Vec<PathBuf>,
}

/// Теги файлов читаются в фоне, потом плеер их играет (`App::play_opened`). Из любого потока.
pub fn open(paths: Vec<PathBuf>) {
    thread::spawn(move || {
        let opened = read(paths);
        in_main_thread(move |app| app.play_opened(opened));
    });
}

fn read(paths: Vec<PathBuf>) -> Opened {
    let mut tracks: Vec<Track> = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        if tracks.iter().any(|track| track.path == path) {
            continue;
        }
        if is_playable(&path) {
            tracks.push(Track::read(path));
        } else {
            skipped.push(path);
        }
    }
    Opened { tracks, skipped }
}

/// Файл есть и похож на трек (по расширению, как при скане библиотеки).
fn is_playable(path: &Path) -> bool {
    path.is_file() && library::is_audio_file(path)
}

impl App {
    /// Трек по номеру: сначала библиотека, за ней файлы, открытые вне её.
    pub(crate) fn track(&self, index: usize) -> Option<&Track> {
        match index.checked_sub(self.tracks.len()) {
            None => self.tracks.get(index),
            Some(outside) => self.outside.get(outside),
        }
    }

    /// Номер трека с этим путём - в библиотеке или среди открытых вне её.
    pub(crate) fn index_of(&self, path: &Path) -> Option<usize> {
        self.tracks.iter().position(|track| track.path == path).or_else(|| {
            let outside = self.outside.iter().position(|track| track.path == path)?;
            Some(self.tracks.len() + outside)
        })
    }

    /// Трек с этим путём - в библиотеке или среди открытых вне её.
    pub(crate) fn track_by_path(&self, path: &Path) -> Option<&Track> {
        self.index_of(path).and_then(|index| self.track(index))
    }

    /// Трек открыт вне библиотеки: его нет в списке и плейлистах.
    pub(crate) fn is_outside(&self, index: usize) -> bool {
        index >= self.tracks.len()
    }

    /// Очередь заново - тем, из чего её взяли: открытые файлы или запрос списка.
    pub(crate) fn select_queue(&self) -> Vec<usize> {
        match &self.queue_files {
            Some(paths) => paths.iter().filter_map(|path| self.index_of(path)).collect(),
            None => self.select(self.queue_query.as_ref()),
        }
    }

    /// Новый список библиотеки: открытые файлы, которые в ней нашлись, берутся оттуда.
    pub(crate) fn drop_found_outside(&mut self) {
        if self.outside.is_empty() {
            return;
        }
        let library: HashSet<&Path> = self.tracks.iter().map(|track| track.path.as_path()).collect();
        self.outside.retain(|track| !library.contains(track.path.as_path()));
    }

    /// Файлы прочитаны: первый играет с начала, очередь - все они. Прежние открытые файлы
    /// больше не нужны. Что не открылось - сообщением.
    fn play_opened(&mut self, Opened { tracks, skipped }: Opened) {
        match skipped.as_slice() {
            [] => {}
            [path] => {
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                self.notify(tr(format!("Не открылся: «{name}»"), format!("Could not open “{name}”")));
            }
            _ => {
                let files = text::files_label(skipped.len());
                self.notify(tr(format!("Не открылись: {files}"), format!("Not opened: {files}")));
            }
        }
        if tracks.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = tracks.iter().map(|track| track.path.clone()).collect();
        let library: HashSet<&Path> = self.tracks.iter().map(|track| track.path.as_path()).collect();
        self.outside = tracks.into_iter().filter(|track| !library.contains(track.path.as_path())).collect();
        self.set_queue_files(paths);
        if let Some(&first) = self.queue.first() {
            self.play_index(first);
        }
    }

    /// Очередь - эти файлы по порядку.
    fn set_queue_files(&mut self, paths: Vec<PathBuf>) {
        self.queue_query = None;
        self.queue_files = Some(paths);
        self.queue = self.select_queue();
    }

    /// После перезапуска: остановились на файле, открытом вне библиотеки. Он встаёт в футер
    /// на паузе с того же места, если ещё на месте; очередь - он один.
    pub(crate) fn restore_outside(&mut self, path: PathBuf, at: Duration) {
        thread::spawn(move || {
            if !is_playable(&path) {
                return;
            }
            let track = Track::read(path);
            in_main_thread(move |app| app.park_outside(track, at));
        });
    }

    fn park_outside(&mut self, track: Track, at: Duration) {
        // Пока читались теги, уже что-то включили.
        if self.current_path.is_some() {
            return;
        }
        let path = track.path.clone();
        if self.index_of(&path).is_none() {
            self.outside = vec![track];
        }
        self.set_queue_files(vec![path.clone()]);
        if let Some(index) = self.index_of(&path) {
            self.park(index, at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    #[test]
    fn only_existing_tracks_are_opened_once_each_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path().join("Песня.mp3");
        let other = dir.path().join("other.FLAC");
        let picture = dir.path().join("cover.jpg");
        for file in [&song, &other, &picture] {
            fs::write(file, b"not really audio").unwrap();
        }
        let missing = dir.path().join("нет такого.mp3");

        let opened = read(vec![other.clone(), picture.clone(), song.clone(), other.clone(), missing.clone(), dir.path().to_path_buf()]);

        let paths: Vec<&Path> = opened.tracks.iter().map(|track| track.path.as_path()).collect();
        assert_eq!(paths, [other.as_path(), song.as_path()]);
        // Теги не прочитались - название из имени файла, как в библиотеке.
        assert_eq!(opened.tracks[1].title, "Песня");
        assert_eq!(opened.skipped, [picture, missing, dir.path().to_path_buf()]);
    }
}
