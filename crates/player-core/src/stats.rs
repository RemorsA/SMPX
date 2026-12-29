//! Прослушивания и избранное: `plays.toml` и `favorites.toml` в папке данных.
//!
//! Ключ - путь трека, как в журнале `added`: переименованный файл - новый трек.
//! Записи удалённых файлов остаются: вернётся файл - вернётся и его счёт.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::library::Track;
use crate::search::Collection;
use crate::store;

/// Сколько треков в подборках «Самые прослушиваемые», «Недавно добавленные» и «Недавно воспроизводимые».
pub const COLLECTION_LIMIT: usize = 100;

/// Трек засчитан прослушанным, когда прозвучала половина или 4 минуты - что раньше (как у Last.fm).
pub const LISTEN_LIMIT: Duration = Duration::from_secs(4 * 60);
/// Шаг места воспроизведения больше этого - перемотка, а не звучание: в счёт не идёт.
const MAX_STEP: Duration = Duration::from_secs(1);

/// Сколько раз прослушан трек и когда последний раз (секунды Unix).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayRecord {
    pub count: u32,
    pub last: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayStats {
    plays: BTreeMap<String, PlayRecord>,
}

impl PlayStats {
    pub fn default_path() -> Option<PathBuf> {
        store::data_path("plays.toml")
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        store::load(path)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        store::save(self, path)
    }

    /// То же с другими путями треков: синхронизация пишет их от папки с музыкой.
    pub fn map_paths(&self, map: impl Fn(&str) -> String) -> Self {
        Self { plays: self.plays.iter().map(|(path, record)| (map(path), *record)).collect() }
    }

    /// Добавляет прослушивания из другой копии: у трека остаётся большее число и более
    /// позднее время (копии одного и того же счёта, складывать нельзя).
    pub fn merge(&mut self, other: &Self) {
        for (path, record) in &other.plays {
            let mine = self.plays.entry(path.clone()).or_default();
            mine.count = mine.count.max(record.count);
            mine.last = mine.last.max(record.last);
        }
    }

    /// Ещё одно прослушивание трека; возвращает его запись.
    pub fn record(&mut self, path: &Path, now: SystemTime) -> PlayRecord {
        let record = self.plays.entry(key(path)).or_default();
        record.count = record.count.saturating_add(1);
        record.last = unix_seconds(now);
        *record
    }

    /// Ставит трекам число прослушиваний и время последнего.
    pub fn stamp(&self, tracks: &mut [Track]) {
        for track in tracks {
            let record = self.plays.get(&key(&track.path)).copied().unwrap_or_default();
            apply(track, record);
        }
    }
}

/// Записывает трек в `Track`.
pub fn apply(track: &mut Track, record: PlayRecord) {
    track.plays = record.count;
    track.last_played = (record.count > 0).then(|| from_unix(record.last));
}

/// Избранное: путь - когда добавлен.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Favorites {
    favorites: BTreeMap<String, u64>,
}

impl Favorites {
    pub fn default_path() -> Option<PathBuf> {
        store::data_path("favorites.toml")
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        store::load(path)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        store::save(self, path)
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.favorites.contains_key(&key(path))
    }

    /// То же с другими путями треков: синхронизация пишет их от папки с музыкой.
    pub fn map_paths(&self, map: impl Fn(&str) -> String) -> Self {
        Self { favorites: self.favorites.iter().map(|(path, added)| (map(path), *added)).collect() }
    }

    /// Добавляет избранное из другой копии: треки, которых здесь нет.
    pub fn merge(&mut self, other: &Self) {
        for (path, added) in &other.favorites {
            self.favorites.entry(path.clone()).or_insert(*added);
        }
    }

    /// Добавить или убрать. `true` - что-то поменялось.
    pub fn set(&mut self, path: &Path, favorite: bool, now: SystemTime) -> bool {
        let key = key(path);
        if favorite {
            if self.favorites.contains_key(&key) {
                return false;
            }
            self.favorites.insert(key, unix_seconds(now));
            true
        } else {
            self.favorites.remove(&key).is_some()
        }
    }

    /// Когда трек добавлен в избранное; `None` - его там нет.
    pub fn added(&self, path: &Path) -> Option<u64> {
        self.favorites.get(&key(path)).copied()
    }
}

/// Номера треков подборки в её порядке: избранное - недавно добавленные в него сверху, самые
/// прослушиваемые - по числу прослушиваний, недавние - по дате. Кроме избранного - не больше
/// `COLLECTION_LIMIT`.
pub fn collection(tracks: &[Track], favorites: &Favorites, kind: Collection) -> Vec<usize> {
    let mut keyed: Vec<((u64, u64), usize)> = tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            let seconds = |time: Option<SystemTime>| time.map(unix_seconds);
            let key = match kind {
                Collection::Favorites => (favorites.added(&track.path)?, 0),
                Collection::MostPlayed => {
                    (track.plays > 0).then_some((u64::from(track.plays), seconds(track.last_played)?))?
                }
                Collection::RecentlyAdded => (seconds(track.added)?, 0),
                Collection::RecentlyPlayed => (seconds(track.last_played)?, 0),
            };
            Some((key, index))
        })
        .collect();
    // Большее сверху; при равенстве - как в библиотеке.
    keyed.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    if kind != Collection::Favorites {
        keyed.truncate(COLLECTION_LIMIT);
    }
    keyed.into_iter().map(|(_, index)| index).collect()
}

/// Сколько трек звучит с включения: считает только ход воспроизведения, перемотка не в счёт.
#[derive(Debug, Clone, Default)]
pub struct Listen {
    heard: Duration,
    last: Duration,
    counted: bool,
}

impl Listen {
    /// Новое место воспроизведения. `true` - ровно один раз, когда трек набрал прослушивание.
    pub fn advance(&mut self, position: Duration, duration: Option<Duration>) -> bool {
        if position > self.last && position - self.last <= MAX_STEP {
            self.heard += position - self.last;
        }
        self.last = position;
        if self.counted || self.heard < listen_threshold(duration) {
            return false;
        }
        self.counted = true;
        true
    }
}

/// Сколько должно прозвучать: половина или `LISTEN_LIMIT`. Длина неизвестна - `LISTEN_LIMIT`.
pub fn listen_threshold(duration: Option<Duration>) -> Duration {
    duration.map_or(LISTEN_LIMIT, |duration| (duration / 2).min(LISTEN_LIMIT))
}

pub(crate) fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

pub(crate) fn from_unix(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn play(listen: &mut Listen, from: u64, to: u64, duration: u64) -> bool {
        let mut counted = false;
        let mut at = from * 10;
        while at <= to * 10 {
            counted |= listen.advance(Duration::from_millis(at * 100), Some(secs(duration)));
            at += 1;
        }
        counted
    }

    #[test]
    fn listen_counts_once_at_half_or_four_minutes() {
        let mut short = Listen::default();
        assert!(!play(&mut short, 0, 59, 120));
        assert!(play(&mut short, 59, 61, 120));
        assert!(!play(&mut short, 61, 120, 120));

        let mut long = Listen::default();
        assert!(!play(&mut long, 0, 239, 3600));
        assert!(play(&mut long, 239, 241, 3600));
    }

    #[test]
    fn seeking_forward_does_not_count() {
        let mut listen = Listen::default();
        assert!(!play(&mut listen, 0, 10, 120));
        assert!(!listen.advance(secs(100), Some(secs(120))));
        assert!(!play(&mut listen, 100, 120, 120));
        assert!(play(&mut listen, 0, 40, 120));
    }

    #[test]
    fn stats_round_trip_and_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plays.toml");
        let mut stats = PlayStats::default();
        stats.record(Path::new("/m/a.mp3"), from_unix(100));
        let record = stats.record(Path::new("/m/a.mp3"), from_unix(200));
        assert_eq!(record, PlayRecord { count: 2, last: 200 });
        stats.save(&path).unwrap();

        let loaded = PlayStats::load(&path).unwrap();
        assert_eq!(loaded, stats);
        let mut tracks = vec![
            Track { path: PathBuf::from("/m/a.mp3"), ..Track::default() },
            Track { path: PathBuf::from("/m/b.mp3"), plays: 5, ..Track::default() },
        ];
        loaded.stamp(&mut tracks);
        assert_eq!((tracks[0].plays, tracks[0].last_played), (2, Some(from_unix(200))));
        assert_eq!((tracks[1].plays, tracks[1].last_played), (0, None));
    }

    #[test]
    fn collections_pick_and_order_tracks() {
        let track = |name: &str, plays: u32, last: Option<u64>, added: Option<u64>| Track {
            path: PathBuf::from(format!("/m/{name}.mp3")),
            plays,
            last_played: last.map(from_unix),
            added: added.map(from_unix),
            ..Track::default()
        };
        let tracks = vec![
            track("a", 3, Some(10), Some(5)),
            track("b", 0, None, Some(9)),
            track("c", 3, Some(30), None),
            track("d", 7, Some(20), Some(1)),
        ];
        let mut favorites = Favorites::default();
        favorites.set(Path::new("/m/b.mp3"), true, from_unix(1));
        favorites.set(Path::new("/m/d.mp3"), true, from_unix(2));

        assert_eq!(collection(&tracks, &favorites, Collection::Favorites), [3, 1]);
        assert_eq!(collection(&tracks, &favorites, Collection::MostPlayed), [3, 2, 0]);
        assert_eq!(collection(&tracks, &favorites, Collection::RecentlyAdded), [1, 0, 3]);
        assert_eq!(collection(&tracks, &favorites, Collection::RecentlyPlayed), [2, 3, 0]);
    }

    #[test]
    fn favorites_set_and_unset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favorites.toml");
        let mut favorites = Favorites::default();
        let song = Path::new("/m/a.mp3");
        assert!(favorites.set(song, true, from_unix(10)));
        assert!(!favorites.set(song, true, from_unix(20)));
        assert_eq!(favorites.added(song), Some(10));
        favorites.save(&path).unwrap();
        let mut loaded = Favorites::load(&path).unwrap();
        assert!(loaded.contains(song));
        assert!(loaded.set(song, false, from_unix(30)));
        assert!(!loaded.contains(song));
        assert!(Favorites::load(&dir.path().join("absent.toml")).unwrap().favorites.is_empty());
    }
}
