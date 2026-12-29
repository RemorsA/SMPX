//! Кэш тегов библиотеки (`library-cache.toml` в папке данных): при запуске список треков
//! показывается сразу из него, а скан перечитывает теги только у файлов, у которых сменились
//! размер или время изменения (`library::scan_with_cache`). На телефоне чтение тегов 1500
//! файлов через общую память занимает секунды, сверка размера и времени - доли секунды.
//!
//! Кэш - производное от папки с музыкой: в резервную копию и синхронизацию не входит,
//! удалили или испортили - следующий скан прочитает всё и запишет заново.

use std::collections::HashMap;
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::library::{self, SortOrder, Track};
use crate::store;

const FILE_NAME: &str = "library-cache.toml";
/// Версия того, как `Track::read` понимает теги. Поменялось чтение (новое поле, другой разбор
/// жанра) - увеличить: старый кэш тогда не берётся, теги перечитываются.
const FORMAT: u32 = 1;

/// Треки одной папки с музыкой с размером и временем файла на момент чтения тегов.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryCache {
    format: u32,
    root: String,
    tracks: Vec<CachedTrack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CachedTrack {
    path: String,
    size: u64,
    /// Время изменения файла, нс от 1970 года.
    modified: i64,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    genre: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    year: Option<u16>,
    /// Длительность, нс.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<i64>,
    /// Время файла для «Даты добавления» (`Track::added` до журнала), нс от 1970 года.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    added: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    track_number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disc_number: Option<u32>,
}

impl LibraryCache {
    pub fn default_path() -> Option<PathBuf> {
        crate::paths::data_dir().map(|dir| dir.join(FILE_NAME))
    }

    /// Кэш папки `root`. Файла нет, он битый, старого формата или от другой папки - пустой.
    pub fn load(path: &Path, root: &Path) -> Self {
        let cache: Self = store::load(path).unwrap_or_default();
        if cache.format != FORMAT || Path::new(&cache.root) != root {
            return Self::default();
        }
        cache
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        store::save(self, path)
    }

    /// Кэш из прочитанных треков: `sizes[i]` - размер файла `tracks[i]` (`None` - файл не
    /// прочитался, в кэш не идёт). Пути не в UTF-8 тоже не идут: TOML их не запишет.
    pub(crate) fn from_tracks(root: &Path, tracks: &[Track], sizes: &[Option<u64>]) -> Self {
        let tracks = tracks
            .iter()
            .zip(sizes)
            .filter_map(|(track, &size)| {
                Some(CachedTrack {
                    path: track.path.to_str()?.to_owned(),
                    size: size?,
                    modified: nanos_since_epoch(track.modified?)?,
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    album: track.album.clone(),
                    genre: track.genre.clone(),
                    year: track.year,
                    duration: track.duration.and_then(|duration| i64::try_from(duration.as_nanos()).ok()),
                    added: track.added.and_then(nanos_since_epoch),
                    track_number: track.track_number,
                    disc_number: track.disc_number,
                })
            })
            .collect();
        Self { format: FORMAT, root: root.to_string_lossy().into_owned(), tracks }
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Треки из кэша как есть, без проверки файлов, в порядке скана (`SortOrder::default()`):
    /// кэш хранит их по пути, как скан до сортировки.
    pub fn tracks(&self) -> Vec<Track> {
        let mut tracks = self.tracks.iter().map(CachedTrack::track).collect();
        library::sort_tracks(&mut tracks, SortOrder::default());
        tracks
    }

    /// Сверка по пути: трек из кэша, если размер и время изменения файла те же.
    pub(crate) fn lookup(&self) -> Lookup<'_> {
        Lookup(self.tracks.iter().map(|cached| (Path::new(cached.path.as_str()), cached)).collect())
    }
}

pub(crate) struct Lookup<'a>(HashMap<&'a Path, &'a CachedTrack>);

impl Lookup<'_> {
    pub(crate) fn fresh(&self, path: &Path, meta: &Metadata) -> Option<Track> {
        let cached = self.0.get(path)?;
        let modified = meta.modified().ok().and_then(nanos_since_epoch)?;
        (cached.size == meta.len() && cached.modified == modified).then(|| cached.track())
    }
}

impl CachedTrack {
    fn track(&self) -> Track {
        Track {
            path: PathBuf::from(&self.path),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            genre: self.genre.clone(),
            year: self.year,
            duration: self.duration.and_then(|nanos| u64::try_from(nanos).ok()).map(Duration::from_nanos),
            modified: time_from_nanos(self.modified),
            added: self.added.and_then(time_from_nanos),
            track_number: self.track_number,
            disc_number: self.disc_number,
            ..Track::default()
        }
    }
}

fn nanos_since_epoch(time: SystemTime) -> Option<i64> {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_nanos()).ok()
}

fn time_from_nanos(nanos: i64) -> Option<SystemTime> {
    u64::try_from(nanos).ok().map(|nanos| SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos))
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use lofty::tag::Accessor;

    use super::*;
    use crate::library::scan_with_cache;
    use crate::library::tests::{tag_file, write_wav};

    fn titled(path: &Path, title: &str) {
        write_wav(path, 8000, 1);
        tag_file(path, |tag| tag.set_title(title.into()));
    }

    fn titles(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|track| track.title.as_str()).collect()
    }

    #[test]
    fn saved_cache_gives_the_same_tracks_as_the_scan() {
        let music = tempfile::tempdir().unwrap();
        titled(&music.path().join("b.wav"), "B");
        titled(&music.path().join("a.wav"), "A");
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join(FILE_NAME);

        let (scanned, fresh) = scan_with_cache(music.path(), &LibraryCache::default(), |_, _| {}).unwrap();
        fresh.save(&file).unwrap();
        let loaded = LibraryCache::load(&file, music.path());

        assert_eq!(loaded, fresh);
        assert_eq!(loaded.tracks(), scanned);
        assert_eq!(titles(&scanned), ["A", "B"]);
    }

    #[test]
    fn unchanged_files_come_from_the_cache_and_changed_are_read_again() {
        let music = tempfile::tempdir().unwrap();
        let kept = music.path().join("kept.wav");
        let edited = music.path().join("edited.wav");
        titled(&kept, "Kept");
        titled(&edited, "Old");
        let (_, mut cache) = scan_with_cache(music.path(), &LibraryCache::default(), |_, _| {}).unwrap();
        // Признак, что трек взят из кэша, а не из файла.
        for cached in &mut cache.tracks {
            cached.title = format!("{} (cache)", cached.title);
        }
        tag_file(&edited, |tag| tag.set_title("New".into()));
        let later = SystemTime::now() + Duration::from_secs(5);
        File::options().write(true).open(&edited).unwrap().set_modified(later).unwrap();
        titled(&music.path().join("added.wav"), "Added");

        let (tracks, fresh) = scan_with_cache(music.path(), &cache, |_, _| {}).unwrap();

        assert_eq!(titles(&tracks), ["Added", "Kept (cache)", "New"]);
        assert_eq!(fresh.tracks(), tracks);
    }

    #[test]
    fn cache_of_another_folder_or_format_is_not_used() {
        let music = tempfile::tempdir().unwrap();
        titled(&music.path().join("a.wav"), "A");
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join(FILE_NAME);
        let (_, mut cache) = scan_with_cache(music.path(), &LibraryCache::default(), |_, _| {}).unwrap();
        cache.save(&file).unwrap();

        assert!(LibraryCache::load(&file, Path::new("/elsewhere")).is_empty());
        cache.format = FORMAT + 1;
        cache.save(&file).unwrap();
        assert!(LibraryCache::load(&file, music.path()).is_empty());
        std::fs::write(&file, "not toml [").unwrap();
        assert!(LibraryCache::load(&file, music.path()).is_empty());
        assert!(LibraryCache::load(&data.path().join("missing.toml"), music.path()).is_empty());
    }
}
