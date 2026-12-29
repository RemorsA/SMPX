//! Когда трек появился в библиотеке: журнал «путь - дата» `added.toml` в папке данных (`paths`).
//!
//! Дата ставится один раз, при первой встрече пути, и дальше не меняется: правка тегов путь
//! не трогает, поэтому трек остаётся на своём месте в сортировке «Дата добавления».
//! Переименованный или перенесённый файл - новый путь и новый трек. Записи удалённых файлов
//! остаются: вернётся файл - вернётся и его дата.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::library::Track;

const FILE_NAME: &str = "added.toml";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddedLog {
    /// Путь трека - секунды Unix, когда он появился в библиотеке.
    added: BTreeMap<String, u64>,
}

impl AddedLog {
    /// Путь к журналу. `None`, если система не знает, где папка данных.
    pub fn default_path() -> Option<PathBuf> {
        crate::paths::data_dir().map(|dir| dir.join(FILE_NAME))
    }

    /// Читает журнал. Файла ещё нет - журнал пустой.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err),
        }
    }

    /// Пишет через временный файл и rename: при сбое старый журнал остаётся целым.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)
    }

    /// Ставит трекам дату появления из журнала, новые пути записывает. `true` - журнал изменился.
    ///
    /// Ни одного трека в журнале ещё нет (первый скан этой папки) - датой берётся время файла
    /// из `Track::read`: так уже собранная библиотека получает осмысленный порядок, а не одну
    /// дату на всех. Иначе новый путь - трек добавили только что, дата - `now`.
    pub fn stamp(&mut self, tracks: &mut [Track], now: SystemTime) -> bool {
        let first_scan = !tracks.iter().any(|track| self.added.contains_key(&key(&track.path)));
        let mut changed = false;
        for track in tracks {
            let key = key(&track.path);
            if let Some(&seconds) = self.added.get(&key) {
                track.added = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
                continue;
            }
            let when = if first_scan { track.added.map_or(now, |file_time| file_time.min(now)) } else { now };
            let seconds = unix_seconds(when);
            track.added = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
            self.added.insert(key, seconds);
            changed = true;
        }
        changed
    }

    /// Дата появления трека из журнала.
    pub fn get(&self, path: &Path) -> Option<SystemTime> {
        self.added
            .get(&key(path))
            .map(|&seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn track(path: &str, file_time: Option<u64>) -> Track {
        Track {
            path: PathBuf::from(path),
            title: path.to_owned(),
            added: file_time.map(at),
            ..Track::default()
        }
    }

    #[test]
    fn first_scan_takes_file_times_but_not_from_the_future() {
        let mut log = AddedLog::default();
        let mut tracks = [track("/m/a.mp3", Some(100)), track("/m/b.mp3", Some(9_000)), track("/m/c.mp3", None)];

        assert!(log.stamp(&mut tracks, at(5_000)));

        let added: Vec<_> = tracks.iter().map(|track| track.added).collect();
        assert_eq!(added, [Some(at(100)), Some(at(5_000)), Some(at(5_000))]);
    }

    #[test]
    fn later_scans_keep_known_dates_and_stamp_new_paths_now() {
        let mut log = AddedLog::default();
        log.stamp(&mut [track("/m/a.mp3", Some(100))], at(1_000));

        // Тег поправили: время файла новое, а дата появления прежняя. Новый файл старый по времени
        // (распакован из архива), но в библиотеке он появился сейчас.
        let mut tracks = [track("/m/a.mp3", Some(7_000)), track("/m/new.mp3", Some(50))];
        assert!(log.stamp(&mut tracks, at(8_000)));

        assert_eq!(tracks[0].added, Some(at(100)));
        assert_eq!(tracks[1].added, Some(at(8_000)));
        assert!(!log.stamp(&mut tracks, at(9_000)));
        assert_eq!(log.get(Path::new("/m/new.mp3")), Some(at(8_000)));
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/added.toml");
        let mut log = AddedLog::default();
        log.stamp(&mut [track("/m/a \"b\".mp3", Some(100)), track("/m/ё.mp3", Some(200))], at(1_000));

        log.save(&path).unwrap();

        assert_eq!(AddedLog::load(&path).unwrap(), log);
        assert_eq!(AddedLog::load(&dir.path().join("absent.toml")).unwrap(), AddedLog::default());
    }
}
