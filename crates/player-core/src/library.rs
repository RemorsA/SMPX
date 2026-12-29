//! Музыкальная библиотека: поиск треков в папке и чтение их тегов.

use std::cmp::Ordering;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use serde::{Deserialize, Serialize};

use crate::library_cache::LibraryCache;

/// Расширения файлов, которые считаются треками.
const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "ogg", "oga", "opus", "wav", "aif", "aiff", "wv",
];

/// Как часто сообщать о ходе чтения тегов: раз в столько файлов.
const PROGRESS_STEP: usize = 50;
/// Больше потоков на чтение тегов не нужно: дальше упирается в диск.
const MAX_WORKERS: usize = 8;

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(ext)))
}

/// Трек библиотеки: путь и то, что удалось прочитать из тегов.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    pub path: PathBuf,
    /// Название из тегов, а без него - имя файла без расширения.
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Жанр словом: номер жанра ID3v1 («(17)», «17») переводится в название.
    pub genre: Option<String>,
    /// Год записи.
    pub year: Option<u16>,
    pub duration: Option<Duration>,
    /// Время изменения файла: другое время - теги или обложка могли смениться.
    pub modified: Option<SystemTime>,
    /// Когда трек появился в библиотеке. `Track::read` ставит время файла (раннее из создания
    /// и изменения), а настоящую дату из журнала - `added::AddedLog::stamp`.
    pub added: Option<SystemTime>,
    /// Номер трека в альбоме и номер диска из тегов.
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    /// Сколько раз трек прослушан и когда последний раз: ставит `stats::PlayStats::stamp`.
    pub plays: u32,
    pub last_played: Option<SystemTime>,
}

impl Track {
    /// Читает теги файла. Нечитаемые теги - не ошибка: трек остаётся в списке под именем файла.
    pub fn read(path: PathBuf) -> Self {
        let meta = fs::metadata(&path).ok();
        Self::read_with_meta(path, meta.as_ref())
    }

    /// `read`, когда `fs::metadata` файла уже есть.
    fn read_with_meta(path: PathBuf, meta: Option<&Metadata>) -> Self {
        let modified = meta.as_ref().and_then(|meta| meta.modified().ok());
        let created = meta.as_ref().and_then(|meta| meta.created().ok());
        let mut track = Self {
            title: file_stem(&path),
            modified,
            added: [created, modified].into_iter().flatten().min(),
            path,
            ..Self::default()
        };

        let options = ParseOptions::new().read_cover_art(false);
        let Ok(tagged) = Probe::open(&track.path)
            .map(|probe| probe.options(options))
            .and_then(|probe| probe.guess_file_type()?.read())
        else {
            return track;
        };

        let duration = tagged.properties().duration();
        track.duration = (!duration.is_zero()).then_some(duration);

        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            if let Some(title) = non_empty(tag.title().as_deref()) {
                track.title = title;
            }
            track.artist = non_empty(tag.artist().as_deref());
            track.album = non_empty(tag.album().as_deref());
            track.genre = tag.genre().as_deref().and_then(genre_name);
            track.year = tag.date().map(|date| date.year).filter(|&year| year > 0);
            track.track_number = tag.track().filter(|&number| number > 0);
            track.disc_number = tag.disk().filter(|&number| number > 0);
        }
        track
    }

}

/// По чему сортировать список.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    #[default]
    Artist,
    Title,
    Album,
    Duration,
    /// Когда трек появился: дата из журнала `added`.
    Added,
    /// Номер трека: по альбому, в нём по номеру диска и трека.
    TrackNumber,
    /// Свой порядок списка - у подборки (избранное, самые прослушиваемые...) и плейлиста.
    /// Главный список его не предлагает.
    Natural,
}

/// Порядок списка: поле и направление.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SortOrder {
    pub by: SortBy,
    pub descending: bool,
}

/// Значение, по которому сравниваются треки.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum SortValue {
    Text(String),
    Number(u128),
    /// Альбом, номер диска, номер трека.
    Numbered(String, u32, u32),
}

/// По чему сравнивается трек: поле, затем исполнитель и название без учёта регистра.
struct SortKey {
    field: Option<SortValue>,
    artist: Option<String>,
    title: String,
}

impl SortKey {
    fn new(track: &Track, by: SortBy) -> Self {
        Self {
            field: sort_value(track, by),
            artist: track.artist.as_deref().map(str::to_lowercase),
            title: track.title.to_lowercase(),
        }
    }

    /// Без значения поля (нет альбома, длительности) - в конце при любом направлении.
    /// Равные по полю идут по исполнителю и названию по возрастанию.
    fn compare(&self, other: &Self, descending: bool) -> Ordering {
        let field = match (&self.field, &other.field) {
            (Some(x), Some(y)) if descending => y.cmp(x),
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        let artist = match (&self.artist, &other.artist) {
            (Some(x), Some(y)) => x.cmp(y),
            (x, y) => y.is_some().cmp(&x.is_some()),
        };
        field.then(artist).then_with(|| self.title.cmp(&other.title))
    }
}

/// Сортирует треки. `SortBy::Natural` - порядок как есть (по убыванию - наоборот).
pub fn sort_tracks(tracks: &mut Vec<Track>, order: SortOrder) {
    if order.by == SortBy::Natural {
        if order.descending {
            tracks.reverse();
        }
        return;
    }
    let mut keyed: Vec<_> = tracks.drain(..).map(|track| (SortKey::new(&track, order.by), track)).collect();
    keyed.sort_by(|a, b| a.0.compare(&b.0, order.descending));
    tracks.extend(keyed.into_iter().map(|(_, track)| track));
}

/// Сортирует номера треков в `tracks`, как `sort_tracks` - сами треки. `SortBy::Natural` -
/// порядок номеров как есть (по убыванию - наоборот).
pub fn sort_indices(tracks: &[Track], indices: &mut [usize], order: SortOrder) {
    if order.by == SortBy::Natural {
        if order.descending {
            indices.reverse();
        }
        return;
    }
    let mut keyed: Vec<_> = indices
        .iter()
        .filter_map(|&index| Some((SortKey::new(tracks.get(index)?, order.by), index)))
        .collect();
    keyed.sort_by(|a, b| a.0.compare(&b.0, order.descending));
    for (slot, (_, index)) in indices.iter_mut().zip(keyed) {
        *slot = index;
    }
}

fn sort_value(track: &Track, by: SortBy) -> Option<SortValue> {
    match by {
        SortBy::Artist => track.artist.as_deref().map(|text| SortValue::Text(text.to_lowercase())),
        SortBy::Title => Some(SortValue::Text(track.title.to_lowercase())),
        SortBy::Album => track.album.as_deref().map(|text| SortValue::Text(text.to_lowercase())),
        SortBy::Duration => track.duration.map(|duration| SortValue::Number(duration.as_millis())),
        SortBy::Added => track
            .added
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|since| SortValue::Number(since.as_nanos())),
        SortBy::TrackNumber => track.track_number.map(|number| {
            let album = track.album.as_deref().unwrap_or_default().to_lowercase();
            SortValue::Numbered(album, track.disc_number.unwrap_or(0), number)
        }),
        SortBy::Natural => None,
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// Жанр из тега. Номер жанра ID3v1 («17», «(17)», «(17)Rock») - его название по таблице;
/// пустой и «<unknown>» - жанра нет.
fn genre_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let number = raw.strip_prefix('(').and_then(|rest| rest.split_once(')')).map_or(raw, |(number, _)| number);
    if let Some(name) = number.parse::<usize>().ok().and_then(|index| lofty::id3::v1::GENRES.get(index)) {
        return Some((*name).to_owned());
    }
    let name = raw.strip_prefix('(').and_then(|rest| rest.split_once(')')).map_or(raw, |(_, name)| name).trim();
    (!name.is_empty() && !name.eq_ignore_ascii_case("<unknown>") && !name.eq_ignore_ascii_case("unknown"))
        .then(|| name.to_owned())
}

/// Находит треки в папке и читает их теги. Список отсортирован по исполнителю и названию
/// (`SortOrder::default()`), другой порядок - `sort_tracks`.
///
/// Теги читаются в несколько потоков. `progress(готово, всего)` вызывается по ходу и в конце.
pub fn scan(root: &Path, progress: impl FnMut(usize, usize)) -> io::Result<Vec<Track>> {
    scan_with_cache(root, &LibraryCache::default(), progress).map(|(tracks, _)| tracks)
}

/// `scan` с кэшем тегов: файл с тем же размером и временем изменения, что в `cache`, не
/// читается - трек берётся из кэша. Вместе с треками - новый кэш (записать, если он другой).
pub fn scan_with_cache(
    root: &Path,
    cache: &LibraryCache,
    mut progress: impl FnMut(usize, usize),
) -> io::Result<(Vec<Track>, LibraryCache)> {
    let paths = find_audio_files(root)?;
    let total = paths.len();
    progress(0, total);
    if total == 0 {
        return Ok((Vec::new(), LibraryCache::from_tracks(root, &[], &[])));
    }

    let lookup = cache.lookup();
    let workers = thread::available_parallelism().map_or(1, usize::from).min(MAX_WORKERS);
    let chunk = total.div_ceil(workers);
    let mut read = Vec::with_capacity(total);
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for part in paths.chunks(chunk) {
            let sender = sender.clone();
            let lookup = &lookup;
            scope.spawn(move || {
                for path in part {
                    let meta = fs::metadata(path).ok();
                    let size = meta.as_ref().map(Metadata::len);
                    let track = meta
                        .as_ref()
                        .and_then(|meta| lookup.fresh(path, meta))
                        .unwrap_or_else(|| Track::read_with_meta(path.clone(), meta.as_ref()));
                    if sender.send((track, size)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(sender);
        for item in receiver {
            read.push(item);
            if read.len() % PROGRESS_STEP == 0 {
                progress(read.len(), total);
            }
        }
    });
    progress(total, total);

    // Потоки отдают треки как придётся: по пути - чтобы равные при сортировке (одинаковые
    // исполнитель и название) стояли одинаково от скана к скану и в списке из кэша.
    read.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
    let (mut tracks, sizes): (Vec<Track>, Vec<Option<u64>>) = read.into_iter().unzip();
    let fresh = LibraryCache::from_tracks(root, &tracks, &sizes);
    sort_tracks(&mut tracks, SortOrder::default());
    Ok((tracks, fresh))
}

/// Ищет треки в папке и во всех вложенных.
///
/// Скрытые файлы и папки пропускаются. По ссылкам на папки не ходит, чтобы не зациклиться,
/// ссылки на файлы берёт. Ошибка - только если не читается сама `root`;
/// нечитаемая вложенная папка просто пропускается.
pub fn find_audio_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending: Vec<PathBuf> = Vec::new();
    let mut entries = fs::read_dir(root)?;

    loop {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if is_audio_file(&path)
                && (kind.is_file() || fs::metadata(&path).is_ok_and(|meta| meta.is_file()))
            {
                found.push(path);
            }
        }

        entries = loop {
            let Some(dir) = pending.pop() else {
                return Ok(found);
            };
            if let Ok(next) = fs::read_dir(&dir) {
                break next;
            }
        };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use lofty::config::WriteOptions;
    use lofty::tag::{Tag, TagType};

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }

    /// Пишет настоящий WAV: тишина, 16 бит, моно.
    pub(crate) fn write_wav(path: &Path, sample_rate: u32, seconds: u32) {
        let samples = sample_rate * seconds;
        let data_len = samples * 2;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // моно
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// Дописывает в файл тег ID3v2 с заданными полями.
    pub(crate) fn tag_file(path: &Path, fill: impl FnOnce(&mut Tag)) {
        let mut file = lofty::read_from_path(path).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        fill(&mut tag);
        file.insert_tag(tag);
        file.save_to_path(path, WriteOptions::default()).unwrap();
    }

    #[test]
    fn recognizes_audio_extensions_case_insensitively() {
        assert!(is_audio_file(Path::new("a/track.mp3")));
        assert!(is_audio_file(Path::new("a/TRACK.FLAC")));
        assert!(is_audio_file(Path::new("a/track.M4a")));
        assert!(!is_audio_file(Path::new("a/cover.jpg")));
        assert!(!is_audio_file(Path::new("a/notes.txt")));
        assert!(!is_audio_file(Path::new("a/mp3")));
    }

    #[test]
    fn finds_tracks_in_nested_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&root.join("one.mp3"));
        touch(&root.join("Artist/Album/two.flac"));
        touch(&root.join("Artist/Album/three.M4A"));
        touch(&root.join("Artist/Album/cover.jpg"));
        touch(&root.join("Artist/readme.txt"));

        let mut found = find_audio_files(root).unwrap();
        found.sort();

        assert_eq!(
            found,
            [
                root.join("Artist/Album/three.M4A"),
                root.join("Artist/Album/two.flac"),
                root.join("one.mp3"),
            ]
        );
    }

    #[test]
    fn skips_hidden_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&root.join("visible.mp3"));
        touch(&root.join(".hidden.mp3"));
        touch(&root.join(".trash/deleted.mp3"));

        assert_eq!(find_audio_files(root).unwrap(), [root.join("visible.mp3")]);
    }

    #[test]
    fn follows_file_links_but_not_folder_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&root.join("Album/song.mp3"));
        std::os::unix::fs::symlink(root.join("Album/song.mp3"), root.join("link.mp3")).unwrap();
        std::os::unix::fs::symlink(root, root.join("Album/loop")).unwrap();

        assert_eq!(find_audio_files(root).unwrap().len(), 2);
    }

    #[test]
    fn empty_folder_has_no_tracks() {
        let dir = tempfile::tempdir().unwrap();

        assert!(find_audio_files(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();

        assert!(find_audio_files(&dir.path().join("absent")).is_err());
        assert!(scan(&dir.path().join("absent"), |_, _| {}).is_err());
    }

    #[test]
    fn reads_tags_and_duration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file-name.wav");
        write_wav(&path, 8000, 3);
        tag_file(&path, |tag| {
            tag.set_title("Песня".into());
            tag.set_artist("Исполнитель".into());
            tag.set_album("  ".into());
        });

        let track = Track::read(path.clone());

        assert_eq!(track.path, path);
        assert_eq!(track.title, "Песня");
        assert_eq!(track.artist.as_deref(), Some("Исполнитель"));
        assert_eq!(track.album, None, "пустой тег не считается");
        assert_eq!(track.duration, Some(Duration::from_secs(3)));
    }

    #[test]
    fn untagged_or_broken_file_falls_back_to_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("Artist - Song.wav");
        write_wav(&plain, 8000, 1);
        let broken = dir.path().join("broken.mp3");
        fs::write(&broken, b"not an mp3").unwrap();

        let plain = Track::read(plain);
        let broken = Track::read(broken);

        assert_eq!(plain.title, "Artist - Song");
        assert_eq!(plain.artist, None);
        assert_eq!(broken.title, "broken");
        assert_eq!(broken.duration, None);
    }

    fn track(title: &str, artist: Option<&str>, album: Option<&str>, seconds: Option<u64>) -> Track {
        Track {
            path: PathBuf::from(format!("/m/{title}.mp3")),
            title: title.to_owned(),
            artist: artist.map(str::to_owned),
            album: album.map(str::to_owned),
            duration: seconds.map(Duration::from_secs),
            added: seconds.map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            ..Track::default()
        }
    }

    #[test]
    fn genre_numbers_become_names() {
        assert_eq!(genre_name("Rock").as_deref(), Some("Rock"));
        assert_eq!(genre_name("17").as_deref(), Some("Rock"));
        assert_eq!(genre_name("(17)").as_deref(), Some("Rock"));
        assert_eq!(genre_name("(17)Rock").as_deref(), Some("Rock"));
        assert_eq!(genre_name(" Hip-Hop ").as_deref(), Some("Hip-Hop"));
        assert_eq!(genre_name("<unknown>"), None);
        assert_eq!(genre_name(""), None);
    }

    fn sorted(order: SortOrder) -> Vec<String> {
        let mut tracks = vec![
            track("b", Some("Zed"), Some("Beta"), Some(200)),
            track("a", None, None, None),
            track("C", Some("adam"), Some("alpha"), Some(100)),
            track("d", Some("Adam"), Some("Beta"), Some(300)),
        ];
        sort_tracks(&mut tracks, order);
        tracks.into_iter().map(|track| track.title).collect()
    }

    #[test]
    fn sorts_by_each_field_with_missing_values_last() {
        let asc = |by| SortOrder { by, descending: false };
        assert_eq!(sorted(asc(SortBy::Artist)), ["C", "d", "b", "a"]);
        assert_eq!(sorted(asc(SortBy::Title)), ["a", "b", "C", "d"]);
        assert_eq!(sorted(asc(SortBy::Album)), ["C", "d", "b", "a"]);
        assert_eq!(sorted(asc(SortBy::Duration)), ["C", "b", "d", "a"]);
        assert_eq!(sorted(asc(SortBy::Added)), ["C", "b", "d", "a"]);
    }

    #[test]
    fn track_number_sorts_by_album_disc_and_number() {
        let numbered = |title: &str, album: &str, disc: Option<u32>, number: Option<u32>| Track {
            album: Some(album.to_owned()),
            disc_number: disc,
            track_number: number,
            ..track(title, None, None, None)
        };
        let mut tracks = vec![
            numbered("b2", "B", None, Some(2)),
            numbered("none", "A", None, None),
            numbered("a2-1", "A", Some(2), Some(1)),
            numbered("a1-10", "A", Some(1), Some(10)),
            numbered("a1-2", "A", Some(1), Some(2)),
            numbered("b1", "b", None, Some(1)),
        ];
        sort_tracks(&mut tracks, SortOrder { by: SortBy::TrackNumber, descending: false });
        let titles: Vec<_> = tracks.iter().map(|track| track.title.as_str()).collect();
        assert_eq!(titles, ["a1-2", "a1-10", "a2-1", "b1", "b2", "none"]);
    }

    #[test]
    fn indices_sort_like_tracks_and_natural_keeps_order() {
        let tracks = vec![
            track("b", Some("Zed"), Some("Beta"), Some(200)),
            track("a", None, None, None),
            track("C", Some("adam"), Some("alpha"), Some(100)),
        ];
        let mut indices = vec![0, 1, 2];
        sort_indices(&tracks, &mut indices, SortOrder { by: SortBy::Duration, descending: false });
        assert_eq!(indices, [2, 0, 1]);

        let mut indices = vec![1, 2, 0];
        sort_indices(&tracks, &mut indices, SortOrder { by: SortBy::Natural, descending: false });
        assert_eq!(indices, [1, 2, 0]);
        sort_indices(&tracks, &mut indices, SortOrder { by: SortBy::Natural, descending: true });
        assert_eq!(indices, [0, 2, 1]);
    }

    #[test]
    fn descending_reverses_the_field_but_keeps_missing_last_and_ties_ascending() {
        let desc = |by| SortOrder { by, descending: true };
        assert_eq!(sorted(desc(SortBy::Duration)), ["d", "b", "C", "a"]);
        assert_eq!(sorted(desc(SortBy::Artist)), ["b", "C", "d", "a"]);
        assert_eq!(sorted(desc(SortBy::Album)), ["d", "b", "C", "a"]);
    }

    #[test]
    fn scan_sorts_by_artist_then_title_and_reports_progress() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (file, artist, title) in [
            ("1.wav", "beta", "Zeta"),
            ("2.wav", "Alpha", "b"),
            ("3.wav", "alpha", "A"),
        ] {
            let path = root.join(file);
            write_wav(&path, 8000, 1);
            tag_file(&path, |tag| {
                tag.set_artist(artist.into());
                tag.set_title(title.into());
            });
        }
        let mut reports = Vec::new();

        let tracks = scan(root, |done, total| reports.push((done, total))).unwrap();

        let titles: Vec<_> = tracks.iter().map(|track| track.title.as_str()).collect();
        assert_eq!(titles, ["A", "b", "Zeta"]);
        assert_eq!(reports.first(), Some(&(0, 3)));
        assert_eq!(reports.last(), Some(&(3, 3)));
    }
}
