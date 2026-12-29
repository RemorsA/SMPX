//! Синхронизация через папку с музыкой. Каждое устройство пишет то, что у него есть, в свой
//! файл `smpx-sync-<устройство>.toml` в папке копий (`backup::AUTO_FOLDER`), а саму
//! папку с музыкой между устройствами переносит Syncthing или похожая программа. Увидел плеер
//! файл другого устройства с более поздними изменениями (`changed`) - его состояние целиком
//! заменяет своё («последнее целиком»): без слияния, побеждает устройство, где меняли позже.
//!
//! Переносится всё, кроме своего у устройства: настройки (без папки с музыкой, слежения, звука,
//! громкости, работы после закрытия окна - `Settings::with_shared`), история поиска, избранное,
//! прослушивания, плейлисты. Даты добавления и место в треке остаются свои. Пути треков пишутся
//! от папки с музыкой (она у устройств своя), трек вне её - полным путём.

use std::collections::BTreeMap;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::backup::{self, Sources};
use crate::search::SearchHistory;
use crate::settings::Settings;
use crate::stats::{Favorites, PlayStats};
use crate::{playlists, store};

/// Начало имени файла синхронизации, дальше - имя устройства.
pub const PREFIX: &str = "smpx-sync-";
/// Метка формата: чужой `.toml` и резервная копия не примутся за файл синхронизации.
const FORMAT: &str = "smpx-sync";
const VERSION: u32 = 1;
const STATE_FILE: &str = "sync.toml";

/// Что переносится между устройствами.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shared {
    /// Настройки без своего у устройства (`Settings::shared`).
    pub settings: Settings,
    pub search_history: SearchHistory,
    pub favorites: Favorites,
    pub plays: PlayStats,
    /// Плейлисты: название - пути треков по порядку.
    pub playlists: BTreeMap<String, Vec<String>>,
}

/// Файл устройства в папке синхронизации.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncFile {
    pub format: String,
    pub version: u32,
    /// Кто записал: `SyncState::device`.
    pub device: String,
    /// Как назвать устройство в окне: имя компьютера, «Android».
    pub name: String,
    /// Когда поменялось записанное, миллисекунды Unix: более позднее заменяет более раннее.
    pub changed: u64,
    #[serde(default)]
    pub shared: Shared,
}

impl SyncFile {
    pub fn new(state: &SyncState, changed: u64, shared: Shared) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            device: state.device.clone(),
            name: device_name(),
            changed,
            shared,
        }
    }
}

/// Своё у этого устройства (`sync.toml` в папке данных).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncState {
    /// Случайное имя устройства в имени его файла.
    pub device: String,
    /// Когда поменялось то, что сейчас здесь (своё или принятое с другого устройства),
    /// миллисекунды Unix. 0 - ещё ни разу не синхронизировалось: включили - данные берутся
    /// из папки, если там уже есть файл другого устройства.
    pub changed: u64,
}

impl SyncState {
    /// Файл в папке данных. `None`, если система не знает, где она.
    pub fn default_path() -> Option<PathBuf> {
        store::data_path(STATE_FILE)
    }

    /// Читает своё. Файла нет или имя устройства не годится в имя файла - новое имя
    /// (сохранится с первой записью `save`).
    pub fn load(path: Option<&Path>) -> Self {
        let mut state: SyncState = path.and_then(|path| store::load(path).ok()).unwrap_or_default();
        if state.device.is_empty() || !state.device.chars().all(|c| c.is_ascii_alphanumeric()) {
            state.device = new_device_id();
        }
        state
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        store::save(self, path)
    }
}

/// Случайные 16 шестнадцатеричных знаков: `RandomState` у каждого процесса свой.
fn new_device_id() -> String {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_nanos()));
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

/// Миллисекунды Unix.
pub fn millis(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

/// Обратно из миллисекунд Unix.
pub fn from_millis(millis: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(millis)
}

/// Как назвать это устройство: имя компьютера; на Android - «Android».
pub fn device_name() -> String {
    #[cfg(target_os = "android")]
    return "Android".to_owned();
    #[cfg(not(target_os = "android"))]
    fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Linux".to_owned())
}

/// Папка синхронизации: папка копий в папке с музыкой.
pub fn dir(music_dir: Option<&Path>) -> Option<PathBuf> {
    backup::default_dir(music_dir)
}

/// Имя файла устройства.
pub fn file_name(device: &str) -> String {
    format!("{PREFIX}{device}.toml")
}

/// Пишет файл через временный рядом.
pub fn write(file: &SyncFile, path: &Path) -> io::Result<()> {
    let text = toml::to_string_pretty(file).map_err(io::Error::other)?;
    store::write_atomic(path, &text)
}

/// Читает файл синхронизации. Чужой, более новой версии или повреждённый - `None`.
pub fn read(path: &Path) -> Option<SyncFile> {
    let text = fs::read_to_string(path).ok()?;
    let file: SyncFile = toml::from_str(&text).ok()?;
    (file.format == FORMAT && file.version <= VERSION && !file.device.is_empty()).then_some(file)
}

/// Файлы других устройств в папке и время их записи: по нему видно, что пришло новое.
/// Временные файлы (`.tmp`, Syncthing) не подходят по окончанию.
pub fn others(dir: &Path, device: &str) -> Vec<(PathBuf, SystemTime)> {
    let own = file_name(device);
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(PREFIX) && name.ends_with(".toml") && name != own)
        })
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.modified().ok()?)))
        .collect();
    files.sort();
    files
}

/// Самое свежее состояние другого устройства (по `changed`, не по времени файла).
pub fn newest_other(dir: &Path, device: &str) -> Option<SyncFile> {
    others(dir, device)
        .iter()
        .filter_map(|(path, _)| read(path))
        .filter(|file| file.device != device)
        .max_by_key(|file| file.changed)
}

/// Путь трека от папки с музыкой; трек вне её - как есть.
fn relative(path: &str, music_dir: &Path) -> String {
    match Path::new(path).strip_prefix(music_dir) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

/// Путь от папки с музыкой - в полный.
fn absolute(path: &str, music_dir: &Path) -> String {
    if Path::new(path).is_absolute() {
        path.to_owned()
    } else {
        music_dir.join(path).to_string_lossy().into_owned()
    }
}

fn load_part<T: Default>(path: Option<&Path>, load: impl Fn(&Path) -> io::Result<T>) -> io::Result<T> {
    path.map_or_else(|| Ok(T::default()), load)
}

/// Читает переносимое из файлов плеера, пути треков - от `music_dir`. Файл не читается
/// (не «нет файла», а ошибка) - ошибка: иначе в папку ушло бы пустое и стёрло бы всё у других.
pub fn collect(sources: &Sources, music_dir: &Path) -> io::Result<Shared> {
    let settings = load_part(sources.settings.as_deref(), |path| Settings::load(path).map_err(io::Error::other))?;
    let search_history = load_part(sources.search_history.as_deref(), SearchHistory::load)?;
    let favorites = load_part(sources.favorites.as_deref(), Favorites::load)?;
    let plays = load_part(sources.plays.as_deref(), PlayStats::load)?;
    let to_relative = |path: &str| relative(path, music_dir);
    let mut lists = BTreeMap::new();
    if let Some(dir) = &sources.playlists {
        for name in playlists::list(dir)? {
            let paths = playlists::load(dir, &name)?;
            lists.insert(name, paths.iter().map(|path| to_relative(&path.to_string_lossy())).collect());
        }
    }
    Ok(Shared {
        settings: settings.shared(),
        search_history,
        favorites: favorites.map_paths(to_relative),
        plays: plays.map_paths(to_relative),
        playlists: lists,
    })
}

/// Заменяет у этого устройства историю, избранное, прослушивания и плейлисты состоянием
/// другого целиком: плейлистов, которых там нет, здесь тоже не остаётся. Настройки не пишет:
/// их, вместе со своим у устройства, ставит окно (`Settings::with_shared`).
pub fn apply(shared: &Shared, sources: &Sources, music_dir: &Path) -> io::Result<()> {
    let to_absolute = |path: &str| absolute(path, music_dir);
    if let Some(path) = &sources.search_history {
        shared.search_history.save(path)?;
    }
    if let Some(path) = &sources.favorites {
        shared.favorites.map_paths(to_absolute).save(path)?;
    }
    if let Some(path) = &sources.plays {
        shared.plays.map_paths(to_absolute).save(path)?;
    }
    if let Some(dir) = &sources.playlists {
        for (name, paths) in shared.playlists.iter().filter(|(name, _)| backup::playlist_name_ok(name)) {
            let paths: Vec<PathBuf> = paths.iter().map(|path| PathBuf::from(to_absolute(path))).collect();
            playlists::write(dir, name, &paths)?;
        }
        for name in playlists::list(dir)? {
            if !shared.playlists.contains_key(&name) {
                playlists::delete(dir, &name)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::AudioSystem;
    use crate::search::{Field, Query};
    use crate::settings::Theme;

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
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds)
    }

    #[test]
    fn state_moves_between_music_folders() {
        let pc_home = tempfile::tempdir().unwrap();
        let pc = sources(pc_home.path());
        let pc_music = Path::new("/home/u/Music");
        Settings {
            music_dir: Some(pc_music.into()),
            audio_system: AudioSystem::Jack,
            volume: 20.0,
            shuffle: true,
            theme: Theme::Light,
            ..Settings::default()
        }
        .save(pc.settings.as_ref().unwrap())
        .unwrap();
        let mut favorites = Favorites::default();
        favorites.set(&pc_music.join("Группа/Песня.mp3"), true, at(100));
        favorites.set(Path::new("/mnt/other/x.mp3"), true, at(200));
        favorites.save(pc.favorites.as_ref().unwrap()).unwrap();
        let mut plays = PlayStats::default();
        plays.record(&pc_music.join("a.mp3"), at(300));
        plays.save(pc.plays.as_ref().unwrap()).unwrap();
        let history = SearchHistory {
            queries: vec![Query::Text("дорога".to_owned()), Query::Field(Field::Artist, "Кино".to_owned())],
            sorts: Vec::new(),
        };
        history.save(pc.search_history.as_ref().unwrap()).unwrap();
        let lists = pc.playlists.as_ref().unwrap();
        playlists::write(lists, "Дорога", &[pc_music.join("a.mp3"), pc_music.join("Группа/Песня.mp3")]).unwrap();

        let shared = collect(&pc, pc_music).unwrap();
        assert_eq!(shared.playlists["Дорога"], ["a.mp3", "Группа/Песня.mp3"]);
        assert!(shared.favorites.contains(Path::new("Группа/Песня.mp3")));
        assert!(shared.favorites.contains(Path::new("/mnt/other/x.mp3")));
        assert_eq!((shared.settings.music_dir.as_ref(), shared.settings.volume), (None, crate::settings::DEFAULT_VOLUME));

        // Через файл в папке.
        let folder = tempfile::tempdir().unwrap();
        let state = SyncState { device: "pc".to_owned(), changed: 0 };
        let file = SyncFile::new(&state, 1_000, shared.clone());
        let path = folder.path().join(file_name("pc"));
        write(&file, &path).unwrap();
        let read_back = read(&path).unwrap();
        assert_eq!(read_back, file);

        // Телефон: своя папка с музыкой, свой лишний плейлист.
        let phone_home = tempfile::tempdir().unwrap();
        let phone = sources(phone_home.path());
        let phone_music = Path::new("/storage/emulated/0/Music");
        let phone_lists = phone.playlists.as_ref().unwrap();
        playlists::write(phone_lists, "Старый", &[phone_music.join("b.mp3")]).unwrap();
        apply(&read_back.shared, &phone, phone_music).unwrap();

        assert_eq!(playlists::list(phone_lists).unwrap(), ["Дорога"]);
        assert_eq!(
            playlists::load(phone_lists, "Дорога").unwrap(),
            [phone_music.join("a.mp3"), phone_music.join("Группа/Песня.mp3")]
        );
        let favorites = Favorites::load(phone.favorites.as_ref().unwrap()).unwrap();
        assert!(favorites.contains(&phone_music.join("Группа/Песня.mp3")));
        assert!(favorites.contains(Path::new("/mnt/other/x.mp3")));
        let mut tracks = [crate::library::Track { path: phone_music.join("a.mp3"), ..Default::default() }];
        PlayStats::load(phone.plays.as_ref().unwrap()).unwrap().stamp(&mut tracks);
        assert_eq!(tracks[0].plays, 1);
        assert_eq!(SearchHistory::load(phone.search_history.as_ref().unwrap()).unwrap(), history);

        // Настройки телефона: общее с компьютера, своё - своё.
        let own = Settings { music_dir: Some(phone_music.into()), volume: 60.0, ..Settings::default() };
        let merged = own.with_shared(&read_back.shared.settings);
        assert!(merged.shuffle && merged.theme == Theme::Light);
        assert_eq!((merged.music_dir.as_deref(), merged.volume, merged.audio_system), (Some(phone_music), 60.0, AudioSystem::Auto));

        // На телефоне собирается то же, что пришло: своё не считается изменением.
        merged.save(phone.settings.as_ref().unwrap()).unwrap();
        assert_eq!(collect(&phone, phone_music).unwrap(), read_back.shared);
    }

    #[test]
    fn newest_other_device_wins_and_own_file_is_skipped() {
        let folder = tempfile::tempdir().unwrap();
        let put = |device: &str, changed: u64| {
            let state = SyncState { device: device.to_owned(), changed: 0 };
            write(&SyncFile::new(&state, changed, Shared::default()), &folder.path().join(file_name(device))).unwrap();
        };
        assert!(newest_other(folder.path(), "me").is_none());
        put("me", 900);
        put("pc", 500);
        put("phone", 700);
        fs::write(folder.path().join(format!("{PREFIX}junk.toml")), "x = 1\n").unwrap();
        fs::write(folder.path().join(format!("{PREFIX}tmp.toml.tmp")), "x = 1\n").unwrap();

        let others = others(folder.path(), "me");
        assert_eq!(others.len(), 3);
        assert!(others.iter().all(|(path, _)| path.file_name().unwrap() != file_name("me").as_str()));
        let newest = newest_other(folder.path(), "me").unwrap();
        assert_eq!((newest.device.as_str(), newest.changed), ("phone", 700));
        assert!(newest_other(&folder.path().join("absent"), "me").is_none());
    }

    #[test]
    fn device_name_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);
        let fresh = SyncState::load(Some(&path));
        assert_eq!(fresh.device.len(), 16);
        assert_eq!(fresh.changed, 0);
        SyncState { changed: 42, ..fresh.clone() }.save(&path).unwrap();
        let again = SyncState::load(Some(&path));
        assert_eq!((again.device, again.changed), (fresh.device, 42));
        assert_ne!(SyncState::load(None).device, SyncState::load(None).device);
    }
}
