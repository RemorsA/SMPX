//! Автобэкап в папку с музыкой: один файл `smpx-backup.toml` в папке копий
//! (`backup::AUTO_FOLDER`) на все устройства, каждое переписывает его своим состоянием. Если
//! папку с музыкой между устройствами переносит Syncthing или похожая программа, так же
//! синхронизируются и устройства. Спор - «последнее целиком»: в файле более позднее
//! состояние (`changed`), чем то, от которого пошли здешние данные, - оно заменяет их целиком.
//! Устройство, ещё не бравшее данные из файла (свежая установка), сначала берёт их и только
//! потом пишет своё: пустое состояние новой установки не затирает накопленное.
//!
//! Копии спора, которые оставляет программа синхронизации (`smpx-backup.sync-conflict-….toml`),
//! тоже читаются: побеждает самое позднее состояние, копии удаляются. Прежние файлы по одному
//! на устройство (`smpx-sync-<устройство>.toml`, до 29.12.2026) один раз сливаются в общий
//! (`merge`: история, прослушивания, избранное и плейлисты из всех) и удаляются.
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

/// Файл автобэкапа в папке копий.
pub const FILE_NAME: &str = "smpx-backup.toml";
/// Начало имени файла и его копий спора.
const STEM: &str = "smpx-backup";
/// Начало имени прежних файлов, по одному на устройство.
const LEGACY_PREFIX: &str = "smpx-sync-";
/// Метка формата: чужой `.toml` и резервная копия не примутся за файл автобэкапа.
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

/// Файл автобэкапа.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncFile {
    pub format: String,
    pub version: u32,
    /// Кто записал последним: `SyncState::device`.
    pub device: String,
    /// Как назвать это устройство в окне: имя компьютера, «Android».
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
    /// Случайное имя устройства: по нему видно, кто записал файл.
    pub device: String,
    /// От какого состояния файла (его `changed`, миллисекунды Unix) идут здешние данные:
    /// взяли их из файла или записали туда сами. 0 - ещё ни разу: включили - сначала данные
    /// берутся из файла, если он есть, и только потом пишется своё.
    pub changed: u64,
}

impl SyncState {
    /// Файл в папке данных. `None`, если система не знает, где она.
    pub fn default_path() -> Option<PathBuf> {
        store::data_path(STATE_FILE)
    }

    /// Читает своё. Файла нет или имя устройства испорчено - новое имя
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

/// Папка автобэкапа: папка копий в папке с музыкой.
pub fn dir(music_dir: Option<&Path>) -> Option<PathBuf> {
    backup::default_dir(music_dir)
}

/// Пишет файл через временный рядом.
pub fn write(file: &SyncFile, path: &Path) -> io::Result<()> {
    let text = toml::to_string_pretty(file).map_err(io::Error::other)?;
    store::write_atomic(path, &text)
}

/// Читает файл автобэкапа. Чужой, более новой версии или повреждённый - `None`.
pub fn read(path: &Path) -> Option<SyncFile> {
    let text = fs::read_to_string(path).ok()?;
    let file: SyncFile = toml::from_str(&text).ok()?;
    (file.format == FORMAT && file.version <= VERSION && !file.device.is_empty()).then_some(file)
}

/// Файл автобэкапа или его копия спора от программы синхронизации. Временные файлы (`.tmp`,
/// скрытые файлы Syncthing) не подходят.
fn is_backup_name(name: &str) -> bool {
    name.starts_with(STEM) && name.ends_with(".toml")
}

fn is_legacy_name(name: &str) -> bool {
    name.starts_with(LEGACY_PREFIX) && name.ends_with(".toml")
}

/// Файл автобэкапа и его копии спора со временем записи: поменялось - стоит перечитать.
/// Папки нет или она не читается - пусто.
pub fn stamps(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_backup_name))
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.modified().ok()?)))
        .collect();
    files.sort();
    files
}

/// Что лежит в папке автобэкапа.
#[derive(Debug, Default)]
pub struct Folder {
    /// Самое позднее состояние из файла и его копий спора и где оно лежит.
    pub newest: Option<(PathBuf, SyncFile)>,
    /// Копии спора, кроме самого файла.
    pub copies: Vec<PathBuf>,
    /// Файл или копии есть, но ни один не прочитался: писать поверх нельзя - затрётся то,
    /// что не удалось прочитать.
    pub unreadable: bool,
    /// Прежние файлы устройств, которые прочитались, - для слияния.
    pub legacy: Vec<SyncFile>,
    /// Все прежние файлы: после слияния удаляются.
    pub legacy_paths: Vec<PathBuf>,
}

impl Folder {
    /// Есть ли что взять: файл или прежние файлы.
    pub fn has_data(&self) -> bool {
        self.newest.is_some() || !self.legacy.is_empty()
    }

    /// Самое позднее состояние: из файла, а без него - из прежних файлов. Для вопроса
    /// «Восстановить из автобэкапа?».
    pub fn latest(&self) -> Option<&SyncFile> {
        self.newest.as_ref().map(|(_, file)| file).or_else(|| self.legacy.iter().max_by_key(|file| file.changed))
    }
}

/// Читает папку автобэкапа. Папки нет - пусто; не читается - ошибка (писать нельзя).
pub fn scan(dir: &Path) -> io::Result<Folder> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Folder::default()),
        Err(err) => return Err(err),
    };
    let mut folder = Folder::default();
    let mut backups = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_backup_name(&name) {
            if name != FILE_NAME {
                folder.copies.push(entry.path());
            }
            backups.push(entry.path());
        } else if is_legacy_name(&name) {
            folder.legacy_paths.push(entry.path());
        }
    }
    backups.sort();
    folder.copies.sort();
    folder.legacy_paths.sort();
    let read_back: Vec<(PathBuf, SyncFile)> = backups.iter().filter_map(|path| Some((path.clone(), read(path)?))).collect();
    folder.unreadable = !backups.is_empty() && read_back.is_empty();
    // При равном `changed` - сам файл, не копия.
    folder.newest = read_back
        .into_iter()
        .max_by_key(|(path, file)| (file.changed, path.file_name().is_some_and(|name| name == FILE_NAME)));
    folder.legacy = folder.legacy_paths.iter().filter_map(|path| read(path)).collect();
    Ok(folder)
}

/// Сливает состояния, первое - самое позднее: настройки - из него, история поиска,
/// прослушивания, избранное и плейлисты - из всех (у одинаковых - из более позднего).
pub fn merge(states: &[&Shared]) -> Shared {
    let Some((first, rest)) = states.split_first() else {
        return Shared::default();
    };
    let mut merged = (*first).clone();
    for other in rest {
        merged.search_history.merge(&other.search_history);
        merged.plays.merge(&other.plays);
        merged.favorites.merge(&other.favorites);
        for (name, paths) in &other.playlists {
            merged.playlists.entry(name.clone()).or_insert_with(|| paths.clone());
        }
    }
    merged
}

/// Удаляет файлы автобэкапа, которые больше не нужны (копии спора, прежние файлы устройств).
/// Уже удалённый - не ошибка.
pub fn remove_files(paths: &[PathBuf]) -> io::Result<()> {
    for path in paths {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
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
        let path = folder.path().join(FILE_NAME);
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

    fn shared_with(query: &str, plays: &[(&str, u32)]) -> Shared {
        let mut shared = Shared::default();
        shared.search_history.push(&Query::Text(query.to_owned()));
        for (path, count) in plays {
            for second in 0..*count {
                shared.plays.record(Path::new(path), at(u64::from(second) + 1));
            }
        }
        shared
    }

    fn put(path: &Path, device: &str, changed: u64, shared: Shared) {
        let state = SyncState { device: device.to_owned(), changed: 0 };
        write(&SyncFile::new(&state, changed, shared), path).unwrap();
    }

    #[test]
    fn newest_state_wins_among_the_file_and_conflict_copies() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let empty = scan(dir).unwrap();
        assert!(!empty.has_data() && !empty.unreadable && empty.latest().is_none());
        assert!(scan(&dir.join("absent")).unwrap().newest.is_none());

        put(&dir.join(FILE_NAME), "pc", 500, Shared::default());
        let copy = dir.join("smpx-backup.sync-conflict-20261229-130445-ABCDEFG.toml");
        put(&copy, "phone", 700, shared_with("кино", &[]));
        fs::write(dir.join("smpx-backup.toml.tmp"), "x = 1\n").unwrap();
        fs::write(dir.join(".syncthing.smpx-backup.toml.tmp"), "x = 1\n").unwrap();
        assert_eq!(stamps(dir).len(), 2);

        let found = scan(dir).unwrap();
        let (path, newest) = found.newest.as_ref().unwrap();
        assert_eq!((path, newest.device.as_str(), newest.changed), (&copy, "phone", 700));
        assert_eq!(found.copies, std::slice::from_ref(&copy));

        // Равное время - сам файл.
        put(&copy, "phone", 500, Shared::default());
        assert_eq!(scan(dir).unwrap().newest.unwrap().0, dir.join(FILE_NAME));

        remove_files(&[copy.clone(), copy.clone()]).unwrap();
        assert_eq!(stamps(dir).len(), 1);
    }

    #[test]
    fn unreadable_file_is_not_written_over() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(FILE_NAME), "format = \"smpx-sync\"\nversion = 99\n").unwrap();
        let found = scan(folder.path()).unwrap();
        assert!(found.unreadable && found.newest.is_none() && !found.has_data());
    }

    #[test]
    fn legacy_device_files_merge_into_one_state() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        // Как у пользователя 29.12.2026: позже всех - свежая установка с пустой историей.
        let mut old = shared_with("кино", &[("a.mp3", 3), ("b.mp3", 1)]);
        old.playlists.insert("Дорога".to_owned(), vec!["a.mp3".to_owned()]);
        old.favorites.set(Path::new("a.mp3"), true, at(10));
        put(&dir.join("smpx-sync-0000000000000001.toml"), "phone", 100, old);
        put(&dir.join("smpx-sync-0000000000000002.toml"), "pc", 200, shared_with("дорога", &[("a.mp3", 5)]));
        let mut fresh = Shared::default();
        fresh.settings.shuffle = true;
        put(&dir.join("smpx-sync-0000000000000003.toml"), "new", 300, fresh);
        fs::write(dir.join("smpx-sync-0000000000000003.sync-conflict-20261229-130445-X.toml"), "junk").unwrap();

        let found = scan(dir).unwrap();
        assert!(found.newest.is_none() && found.has_data());
        assert_eq!((found.legacy.len(), found.legacy_paths.len()), (3, 4));
        assert_eq!(found.latest().unwrap().device, "new");

        let mut legacy = found.legacy.clone();
        legacy.sort_by_key(|file| std::cmp::Reverse(file.changed));
        let states: Vec<&Shared> = legacy.iter().map(|file| &file.shared).collect();
        let merged = merge(&states);
        assert!(merged.settings.shuffle, "настройки - из самого позднего");
        assert_eq!(merged.search_history.queries, [Query::Text("дорога".to_owned()), Query::Text("кино".to_owned())]);
        let mut tracks = [
            crate::library::Track { path: "a.mp3".into(), ..Default::default() },
            crate::library::Track { path: "b.mp3".into(), ..Default::default() },
        ];
        merged.plays.stamp(&mut tracks);
        assert_eq!((tracks[0].plays, tracks[1].plays), (5, 1), "больший счёт, не сумма");
        assert!(merged.favorites.contains(Path::new("a.mp3")));
        assert_eq!(merged.playlists["Дорога"], ["a.mp3"]);

        remove_files(&found.legacy_paths).unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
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
