//! Резервная копия в одном файле `.toml`: всё, что плеер хранит, кроме самой музыки и закладок
//! (они лежат рядом с треками). Настройки (в них порядок и видимость вкладок поиска, сортировка
//! всей библиотеки, тема, звук, язык), история поиска со своей сортировкой
//! каждого отобранного списка, избранное, плейлисты, счёт прослушиваний, даты добавления треков
//! и место, где остановились, - содержимое их файлов как есть. После переустановки плеера
//! достаточно восстановить копию: остальное на месте, пока музыка лежит по тем же путям.
//!
//! Папка копий - `AUTO_FOLDER` в папке с музыкой: диалоги копий открываются в ней, там же
//! лежат файлы синхронизации (`sync`), а после переустановки, выбрав ту же папку, плеер
//! находит там копию (`latest`). Автокопий по расписанию больше нет (до 27.12.2026 были):
//! их место заняла синхронизация.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::localtime;
use crate::added::AddedLog;
use crate::resume::Resume;
use crate::search::SearchHistory;
use crate::settings::Settings;
use crate::stats::{Favorites, PlayStats};
use crate::{playlists, store};

/// Метка формата в начале файла: чужой `.toml` не примется за копию.
const FORMAT: &str = "smpx-backup";
const VERSION: u32 = 1;
/// Папка копий и синхронизации внутри папки с музыкой.
pub const AUTO_FOLDER: &str = "smpx-backups";

/// Содержимое копии. Файла не было - поле пустое, при восстановлении он не трогается.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    pub format: String,
    pub version: u32,
    /// Когда сделана, `ГГГГ-ММ-ДДTчч:мм:сс` по местному времени.
    pub created: String,
    pub settings: Option<String>,
    pub search_history: Option<String>,
    pub favorites: Option<String>,
    /// Счёт прослушиваний (`plays.toml`): «Самые прослушиваемые», «Недавно воспроизводимые».
    /// В копиях до 27.12.2026 его нет.
    #[serde(default)]
    pub plays: Option<String>,
    /// Даты появления треков в библиотеке (`added.toml`): «Недавно добавленные», сортировка.
    #[serde(default)]
    pub added: Option<String>,
    /// Трек и место, где остановились (`resume.toml`).
    #[serde(default)]
    pub resume: Option<String>,
    /// Плейлисты: название - текст файла `.m3u8`.
    #[serde(default)]
    pub playlists: BTreeMap<String, String>,
}

/// Где лежат файлы, которые входят в копию. `None` - системе неизвестна папка.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub settings: Option<PathBuf>,
    pub search_history: Option<PathBuf>,
    pub favorites: Option<PathBuf>,
    pub plays: Option<PathBuf>,
    pub added: Option<PathBuf>,
    pub resume: Option<PathBuf>,
    pub playlists: Option<PathBuf>,
}

impl Sources {
    /// Настоящие файлы плеера.
    pub fn default_paths() -> Self {
        Self {
            settings: Settings::default_path(),
            search_history: SearchHistory::default_path(),
            favorites: Favorites::default_path(),
            plays: PlayStats::default_path(),
            added: AddedLog::default_path(),
            resume: Resume::default_path(),
            playlists: playlists::default_dir(),
        }
    }
}

/// Что восстановлено из копии.
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
    /// Настройки из копии (уже записаны в файл): их применяет окно.
    pub settings: Option<Settings>,
    pub search_history: bool,
    pub favorites: bool,
    pub plays: bool,
    pub added: bool,
    pub resume: bool,
    pub playlists: usize,
}

#[derive(Debug)]
pub enum BackupError {
    Io(io::Error),
    /// Файл не копия плеера или копия более новой версии.
    NotBackup,
    /// Копия повреждена: что именно не читается.
    Broken(String),
}

impl From<io::Error> for BackupError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::NotBackup => f.write_str(tr("это не резервная копия плеера", "this is not a player backup")),
            Self::Broken(what) => write!(f, "{}: {what}", tr("копия повреждена", "backup is corrupted")),
        }
    }
}

impl std::error::Error for BackupError {}

/// Читает файлы в копию; отсутствующие пропускаются.
pub fn collect(sources: &Sources, now: SystemTime) -> io::Result<Backup> {
    let mut playlists = BTreeMap::new();
    if let Some(dir) = &sources.playlists {
        for name in playlists::list(dir)? {
            playlists.insert(name.clone(), fs::read_to_string(playlists::path(dir, &name))?);
        }
    }
    Ok(Backup {
        format: FORMAT.to_owned(),
        version: VERSION,
        created: localtime::local(now).iso(),
        settings: read_optional(sources.settings.as_deref())?,
        search_history: read_optional(sources.search_history.as_deref())?,
        favorites: read_optional(sources.favorites.as_deref())?,
        plays: read_optional(sources.plays.as_deref())?,
        added: read_optional(sources.added.as_deref())?,
        resume: read_optional(sources.resume.as_deref())?,
        playlists,
    })
}

fn read_optional(path: Option<&Path>) -> io::Result<Option<String>> {
    let Some(path) = path else {
        return Ok(None);
    };
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Пишет копию в файл (через временный рядом).
pub fn write(backup: &Backup, path: &Path) -> io::Result<()> {
    let text = toml::to_string_pretty(backup).map_err(io::Error::other)?;
    store::write_atomic(path, &text)
}

/// Читает копию и проверяет, что всё в ней читается: каждый файл и названия плейлистов.
/// Ничего не записывает.
pub fn read(path: &Path) -> Result<Backup, BackupError> {
    let text = fs::read_to_string(path)?;
    let backup: Backup = toml::from_str(&text).map_err(|_| BackupError::NotBackup)?;
    if backup.format != FORMAT || backup.version > VERSION {
        return Err(BackupError::NotBackup);
    }
    check(&backup)?;
    Ok(backup)
}

fn check(backup: &Backup) -> Result<(), BackupError> {
    check_part::<Settings>(&backup.settings, tr("настройки", "settings"))?;
    check_part::<SearchHistory>(&backup.search_history, tr("история поиска", "search history"))?;
    check_part::<Favorites>(&backup.favorites, tr("избранное", "favorites"))?;
    check_part::<PlayStats>(&backup.plays, tr("счёт прослушиваний", "play counts"))?;
    check_part::<AddedLog>(&backup.added, tr("даты добавления", "dates added"))?;
    check_part::<Resume>(&backup.resume, tr("место в треке", "playback position"))?;
    if let Some(name) = backup.playlists.keys().find(|name| !playlist_name_ok(name)) {
        return Err(BackupError::Broken(tr(format!("название плейлиста «{name}»"), format!("playlist name “{name}”"))));
    }
    Ok(())
}

/// Часть копии читается как файл своего вида; части нет - тоже годится.
fn check_part<T: serde::de::DeserializeOwned>(text: &Option<String>, what: &str) -> Result<(), BackupError> {
    match text {
        Some(text) => toml::from_str::<T>(text).map(drop).map_err(|err| BackupError::Broken(format!("{what}: {err}"))),
        None => Ok(()),
    }
}

/// Название плейлиста годится в имя файла в его папке: без разделителей, не скрытое.
pub(crate) fn playlist_name_ok(name: &str) -> bool {
    !name.trim().is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', '\0'])
}

/// Записывает файлы из копии (проверенной `read`) на их места. Плейлисты с теми же названиями
/// заменяются, остальные остаются.
pub fn restore(backup: &Backup, sources: &Sources) -> Result<Restored, BackupError> {
    check(backup)?;
    let mut restored = Restored {
        settings: None,
        search_history: restore_part(&backup.search_history, &sources.search_history)?,
        favorites: restore_part(&backup.favorites, &sources.favorites)?,
        plays: restore_part(&backup.plays, &sources.plays)?,
        added: restore_part(&backup.added, &sources.added)?,
        resume: restore_part(&backup.resume, &sources.resume)?,
        playlists: 0,
    };
    if restore_part(&backup.settings, &sources.settings)? {
        restored.settings = backup.settings.as_deref().and_then(|text| toml::from_str(text).ok());
    }
    if let Some(dir) = &sources.playlists {
        for (name, text) in &backup.playlists {
            store::write_atomic(&playlists::path(dir, name), text)?;
            restored.playlists += 1;
        }
    }
    Ok(restored)
}

/// Пишет часть копии в её файл. `false` - части в копии нет (или неизвестна папка): файл не тронут.
fn restore_part(text: &Option<String>, path: &Option<PathBuf>) -> io::Result<bool> {
    let (Some(text), Some(path)) = (text, path) else {
        return Ok(false);
    };
    store::write_atomic(path, text)?;
    Ok(true)
}

/// Имя файла копии: `<начало>ГГГГ-ММ-ДД_чч-мм.toml`.
pub fn file_name(prefix: &str, now: SystemTime) -> String {
    let time = localtime::local(now);
    format!(
        "{prefix}{:04}-{:02}-{:02}_{:02}-{:02}.toml",
        time.year, time.month, time.day, time.hour, time.minute
    )
}

/// Папка копий и синхронизации для этой папки с музыкой; та не выбрана - `None`.
pub fn default_dir(music_dir: Option<&Path>) -> Option<PathBuf> {
    music_dir.map(|dir| dir.join(AUTO_FOLDER))
}

/// Самая свежая копия плеера в папке (автокопии и сохранённые вручную, по времени записи файла).
/// Чужие и повреждённые `.toml` пропускаются. Папки нет или копий в ней нет - `None`.
pub fn latest(dir: &Path) -> Option<(PathBuf, Backup)> {
    let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "toml") && path.is_file())
        .map(|path| (fs::metadata(&path).and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH), path))
        .collect();
    files.sort();
    files.into_iter().rev().find_map(|(_, path)| read(&path).ok().map(|copy| (path, copy)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sources(dir: &Path) -> Sources {
        Sources {
            settings: Some(dir.join("config/settings.toml")),
            search_history: Some(dir.join("data/search.toml")),
            favorites: Some(dir.join("data/favorites.toml")),
            plays: Some(dir.join("data/plays.toml")),
            added: Some(dir.join("data/added.toml")),
            resume: Some(dir.join("data/resume.toml")),
            playlists: Some(dir.join("data/playlists")),
        }
    }

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    /// 2026-12-27 12:00 UTC.
    const SUNDAY_NOON: u64 = 1_798_372_800;

    #[test]
    fn collect_write_read_restore_round_trip() {
        let from = tempfile::tempdir().unwrap();
        let src = sources(from.path());
        Settings { shuffle: true, ..Settings::default() }.save(src.settings.as_ref().unwrap()).unwrap();
        store::write_atomic(src.search_history.as_ref().unwrap(), "").unwrap();
        let lists = src.playlists.as_ref().unwrap();
        store::write_atomic(&playlists::path(lists, "Дорога"), "#EXTM3U\n/srv/music/a.mp3\n").unwrap();
        let mut stats = PlayStats::default();
        stats.record(Path::new("/srv/music/a.mp3"), at(SUNDAY_NOON));
        stats.save(src.plays.as_ref().unwrap()).unwrap();
        let mut added = AddedLog::default();
        let mut tracks = [crate::library::Track { path: "/srv/music/a.mp3".into(), ..Default::default() }];
        added.stamp(&mut tracks, at(SUNDAY_NOON));
        added.save(src.added.as_ref().unwrap()).unwrap();
        Resume::new(Some("/srv/music/a.mp3".into()), Duration::from_secs(42)).save(src.resume.as_ref().unwrap()).unwrap();

        let backup = collect(&src, at(SUNDAY_NOON)).unwrap();
        assert!(backup.settings.is_some());
        assert_eq!(backup.favorites, None);
        assert!(backup.plays.is_some() && backup.added.is_some() && backup.resume.is_some());
        assert_eq!(backup.playlists.len(), 1);

        let file = from.path().join("copy.toml");
        write(&backup, &file).unwrap();
        let read_back = read(&file).unwrap();
        assert_eq!(read_back, backup);

        let to = tempfile::tempdir().unwrap();
        let dst = sources(to.path());
        let restored = restore(&read_back, &dst).unwrap();
        assert!(restored.settings.unwrap().shuffle);
        assert!(restored.search_history);
        assert!(!restored.favorites);
        assert!(restored.plays && restored.added && restored.resume);
        assert_eq!(restored.playlists, 1);
        assert_eq!(playlists::list(dst.playlists.as_ref().unwrap()).unwrap(), ["Дорога"]);
        assert!(!dst.favorites.as_ref().unwrap().exists());
        assert_eq!(PlayStats::load(dst.plays.as_ref().unwrap()).unwrap(), stats);
        assert_eq!(AddedLog::load(dst.added.as_ref().unwrap()).unwrap(), added);
        assert_eq!(Resume::load(dst.resume.as_ref().unwrap()).unwrap().position(), Duration::from_secs(42));
    }

    #[test]
    fn copies_without_new_parts_still_restore() {
        // Копия до 27.12.2026: без прослушиваний, дат добавления и места в треке.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.toml");
        fs::write(&path, format!("format = \"{FORMAT}\"\nversion = 1\ncreated = \"2026-12-27T12:00:00\"\nfavorites = \"\"\n")).unwrap();
        let backup = read(&path).unwrap();
        assert_eq!((backup.plays.as_ref(), backup.added.as_ref(), backup.resume.as_ref()), (None, None, None));

        let dst = sources(dir.path());
        store::write_atomic(dst.plays.as_ref().unwrap(), "").unwrap();
        let restored = restore(&backup, &dst).unwrap();
        assert!(restored.favorites && !restored.plays);
        // Чего нет в копии, то остаётся как было.
        assert!(dst.plays.as_ref().unwrap().exists());
    }

    #[test]
    fn foreign_or_broken_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.toml");

        fs::write(&path, "music_dir = \"/srv\"\n").unwrap();
        assert!(matches!(read(&path), Err(BackupError::NotBackup)));

        let mut backup = Backup { format: FORMAT.to_owned(), version: VERSION, ..Backup::default() };
        backup.settings = Some("music_dir = [".to_owned());
        write(&backup, &path).unwrap();
        assert!(matches!(read(&path), Err(BackupError::Broken(_))));

        backup.settings = None;
        backup.playlists.insert("../evil".to_owned(), String::new());
        write(&backup, &path).unwrap();
        assert!(matches!(read(&path), Err(BackupError::Broken(_))));

        backup.playlists.clear();
        backup.version = VERSION + 1;
        write(&backup, &path).unwrap();
        assert!(matches!(read(&path), Err(BackupError::NotBackup)));
    }

    #[test]
    fn latest_picks_the_newest_copy_and_skips_foreign_files() {
        let from = tempfile::tempdir().unwrap();
        let src = sources(from.path());
        Settings::default().save(src.settings.as_ref().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(latest(dir.path()).is_none());
        assert!(latest(&dir.path().join("absent")).is_none());

        let stamp = |name: &str, seconds: u64| {
            let path = dir.path().join(name);
            fs::File::options().write(true).open(&path).unwrap().set_modified(at(seconds)).unwrap();
            path
        };
        write(&collect(&src, at(SUNDAY_NOON)).unwrap(), &dir.path().join("old.toml")).unwrap();
        stamp("old.toml", SUNDAY_NOON);
        write(&collect(&src, at(SUNDAY_NOON + 60)).unwrap(), &dir.path().join("new.toml")).unwrap();
        let newest = stamp("new.toml", SUNDAY_NOON + 60);
        // Свежее всех, но не копия плеера.
        fs::write(dir.path().join("other.toml"), "x = 1\n").unwrap();
        stamp("other.toml", SUNDAY_NOON + 120);

        let (path, copy) = latest(dir.path()).unwrap();
        assert_eq!(path, newest);
        assert!(copy.settings.is_some());
    }

    #[test]
    fn file_names_carry_the_date() {
        let name = file_name("copy-", at(SUNDAY_NOON));
        assert!(name.starts_with("copy-") && name.ends_with(".toml"), "{name}");
        assert_eq!(name.len(), "copy-".len() + "2026-12-27_12-00.toml".len());
    }

    #[test]
    fn copies_folder_is_inside_the_music_folder() {
        assert_eq!(default_dir(None), None);
        assert_eq!(default_dir(Some(Path::new("/srv/music"))), Some(PathBuf::from("/srv/music").join(AUTO_FOLDER)));
    }
}
