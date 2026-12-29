//! Автобэкап в выбранную папку (`Settings::sync_dir`): один файл `smpx-backup.toml` на все
//! устройства. После каждого изменения устройство записывает туда своё, а более позднее оттуда
//! берёт к себе. Если папку между устройствами переносит Syncthing или похожая программа, так
//! синхронизируются и устройства.
//!
//! Сверка - по разделам (`Part`: настройки, история поиска, избранное, прослушивания,
//! плейлисты), у каждого раздела своё время изменения (`Stamps`): из файла и из здешнего
//! берётся раздел, изменённый позже. Так очистка истории на одном устройстве и прослушивание на
//! другом, сделанные, пока файл шёл между ними, не затирают друг друга (в 1.0.0 и раньше побеждало
//! более позднее состояние целиком, и очистка истории на телефоне пропала). Прослушивания
//! сливаются всегда (`PlayStats::merge`): треки, прослушанные на разных устройствах, не теряются.
//! Устройство, которое с этой папкой ещё не сверялось (свежая установка, другая папка), сливает
//! своё с файлом (`merge`): ничего не пропадает.
//!
//! Копии спора, которые оставляет программа синхронизации (`smpx-backup.sync-conflict-….toml`),
//! участвуют в сверке наравне с файлом и после записи удаляются. Прежние файлы по одному
//! на устройство (`smpx-sync-<устройство>.toml`, до 29.12.2026) один раз сливаются в общий
//! и удаляются.
//!
//! Тот же формат - у экспорта резервной копии (`export_name`), импорт его и читает.
//!
//! Переносится всё, кроме своего у устройства: настройки (без папки с музыкой, слежения, звука,
//! громкости, работы после закрытия окна, автобэкапа - `Settings::with_shared`), история поиска,
//! избранное, прослушивания, плейлисты. Даты добавления и место в треке остаются свои. Пути
//! треков пишутся от папки с музыкой (она у устройств своя), трек вне её - полным путём.

use std::cmp::Reverse;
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

/// Файл автобэкапа в его папке.
pub const FILE_NAME: &str = "smpx-backup.toml";
/// Начало имени копии спора, которую оставляет Syncthing: `<имя>.sync-conflict-<дата>-<время>-<устройство>.toml`.
const CONFLICT_PREFIX: &str = "smpx-backup.sync-conflict-";
/// Начало имени экспорта: `smpx-backup-ГГГГ-ММ-ДД_чч-мм.toml`.
const EXPORT_PREFIX: &str = "smpx-backup-";
/// Начало имени прежних файлов, по одному на устройство.
const LEGACY_PREFIX: &str = "smpx-sync-";
/// Метка формата: чужой `.toml` и резервная копия старого вида не примутся за файл автобэкапа.
const FORMAT: &str = "smpx-sync";
const VERSION: u32 = 1;
const STATE_FILE: &str = "sync.toml";

/// Раздел переносимого: у каждого своё время изменения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Settings,
    SearchHistory,
    Favorites,
    Plays,
    Playlists,
}

impl Part {
    pub const ALL: [Part; 5] = [Part::Settings, Part::SearchHistory, Part::Favorites, Part::Plays, Part::Playlists];
}

/// Когда менялся каждый раздел, миллисекунды Unix. 0 - неизвестно: в файлах 1.0.0 и раньше было
/// одно время на всё, оно и берётся (`or`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stamps {
    pub settings: u64,
    pub search_history: u64,
    pub favorites: u64,
    pub plays: u64,
    pub playlists: u64,
}

impl Stamps {
    /// У всех разделов одно время.
    pub fn all(at: u64) -> Self {
        Self { settings: at, search_history: at, favorites: at, plays: at, playlists: at }
    }

    pub fn get(&self, part: Part) -> u64 {
        match part {
            Part::Settings => self.settings,
            Part::SearchHistory => self.search_history,
            Part::Favorites => self.favorites,
            Part::Plays => self.plays,
            Part::Playlists => self.playlists,
        }
    }

    pub fn set(&mut self, part: Part, at: u64) {
        let slot = match part {
            Part::Settings => &mut self.settings,
            Part::SearchHistory => &mut self.search_history,
            Part::Favorites => &mut self.favorites,
            Part::Plays => &mut self.plays,
            Part::Playlists => &mut self.playlists,
        };
        *slot = at;
    }

    /// Самое позднее изменение.
    pub fn newest(&self) -> u64 {
        Part::ALL.iter().map(|&part| self.get(part)).max().unwrap_or(0)
    }

    /// Неизвестное время раздела (0) - `changed`.
    pub fn or(mut self, changed: u64) -> Self {
        for part in Part::ALL {
            if self.get(part) == 0 {
                self.set(part, changed);
            }
        }
        self
    }
}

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

impl Shared {
    /// Раздел тот же, что у `other`.
    pub fn same(&self, other: &Self, part: Part) -> bool {
        match part {
            Part::Settings => self.settings == other.settings,
            Part::SearchHistory => self.search_history == other.search_history,
            Part::Favorites => self.favorites == other.favorites,
            Part::Plays => self.plays == other.plays,
            Part::Playlists => self.playlists == other.playlists,
        }
    }

    /// Разделы, которыми отличается от `other`.
    pub fn changed_parts(&self, other: &Self) -> Vec<Part> {
        Part::ALL.into_iter().filter(|&part| !self.same(other, part)).collect()
    }

    /// Раздел из `other` - сюда.
    fn take(&mut self, other: &Self, part: Part) {
        match part {
            Part::Settings => self.settings = other.settings.clone(),
            Part::SearchHistory => self.search_history = other.search_history.clone(),
            Part::Favorites => self.favorites = other.favorites.clone(),
            Part::Plays => self.plays = other.plays.clone(),
            Part::Playlists => self.playlists = other.playlists.clone(),
        }
    }
}

/// Файл автобэкапа (и экспорта).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncFile {
    pub format: String,
    pub version: u32,
    /// Кто записал последним: `SyncState::device`.
    pub device: String,
    /// Как назвать это устройство в окне: имя компьютера, «Android».
    pub name: String,
    /// Самое позднее изменение в файле, миллисекунды Unix. В 1.0.0 и раньше версии сверялись
    /// только по нему.
    pub changed: u64,
    /// Когда менялся каждый раздел. В файлах 1.0.0 и раньше его нет - `part_stamps`.
    #[serde(default)]
    pub stamps: Stamps,
    #[serde(default)]
    pub shared: Shared,
}

impl SyncFile {
    pub fn new(state: &SyncState, stamps: Stamps, shared: Shared) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            device: state.device.clone(),
            name: device_name(),
            changed: stamps.newest(),
            stamps,
            shared,
        }
    }

    /// Время каждого раздела; в файле прежнего вида - время файла у всех.
    pub fn part_stamps(&self) -> Stamps {
        self.stamps.or(self.changed)
    }
}

/// Своё у этого устройства (`sync.toml` в папке данных).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncState {
    /// Случайное имя устройства: по нему видно, кто записал файл.
    pub device: String,
    /// Самое позднее из `stamps`. В 1.0.0 и раньше - единственное время: от какого состояния
    /// файла пошли здешние данные (0 - ещё ни от какого).
    pub changed: u64,
    /// От каких изменений файла идут здешние разделы: взятых оттуда или записанных туда.
    pub stamps: Stamps,
    /// С какой папкой сверялись. С другой (или ни с одной) - здешнее сливается с её файлом.
    /// В состоянии 1.0.0 и раньше его нет: папка тогда была одна (`upgrade`).
    pub dir: Option<PathBuf>,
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

    /// Состояние 1.0.0 и раньше: сверялись, а папки в нём нет - это была `smpx-backups` в папке
    /// с музыкой (`Settings::upgrade_sync_dir`). `true` - поменялось, стоит записать.
    pub fn upgrade(&mut self, music_dir: Option<&Path>) -> bool {
        if self.dir.is_some() || self.changed == 0 {
            return false;
        }
        self.dir = backup::default_dir(music_dir);
        self.dir.is_some()
    }

    /// От каких изменений идут здешние разделы для этой папки; `None` - с ней ещё не сверялись.
    pub fn base(&self, dir: &Path) -> Option<Stamps> {
        if self.dir.as_deref() != Some(dir) {
            return None;
        }
        let stamps = self.stamps.or(self.changed);
        (stamps != Stamps::default()).then_some(stamps)
    }

    /// Сверились с папкой: здешние разделы теперь идут от `stamps`.
    pub fn remember(&mut self, dir: &Path, stamps: Stamps) {
        self.dir = Some(dir.to_path_buf());
        self.stamps = stamps;
        self.changed = stamps.newest();
    }

    /// Здешние разделы `parts` изменены в `at`.
    pub fn touch(&mut self, parts: &[Part], at: u64) {
        let mut stamps = self.stamps.or(self.changed);
        for &part in parts {
            stamps.set(part, at.max(stamps.get(part)));
        }
        self.stamps = stamps;
        self.changed = stamps.newest();
    }

    /// Время здешних разделов перед сверкой с папкой `dir`; `None` - с ней ещё не сверялись.
    /// `known` - каким здешнее было после прошлой сверки: что от него отличается, изменено в
    /// `now`. При запуске и включении (`known` - `None`) так же считается раздел, который
    /// отличается от файла, хотя идёт от того же его изменения: его поменяли здесь, пока
    /// автобэкап не работал.
    pub fn local_stamps(&self, dir: &Path, local: &Shared, known: Option<&Shared>, folder: &Folder, now: u64) -> Option<Stamps> {
        let mut stamps = self.base(dir)?;
        let file = folder.main.as_ref().or_else(|| folder.copies.iter().max_by_key(|file| file.changed));
        for part in Part::ALL {
            let changed_here = match known {
                Some(known) => !local.same(known, part),
                None => file.is_some_and(|file| file.part_stamps().get(part) == stamps.get(part) && !local.same(&file.shared, part)),
            };
            if changed_here {
                stamps.set(part, now.max(stamps.get(part)));
            }
        }
        Some(stamps)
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

/// Имя файла экспорта: `smpx-backup-ГГГГ-ММ-ДД_чч-мм.toml`. За копию спора оно не сойдёт, даже
/// если экспорт положили в папку автобэкапа.
pub fn export_name(now: SystemTime) -> String {
    backup::file_name(EXPORT_PREFIX, now)
}

/// Пишет файл через временный рядом.
pub fn write(file: &SyncFile, path: &Path) -> io::Result<()> {
    let text = toml::to_string_pretty(file).map_err(io::Error::other)?;
    store::write_atomic(path, &text)
}

/// Читает файл автобэкапа или экспорта. Чужой, более новой версии или повреждённый - `None`.
pub fn read(path: &Path) -> Option<SyncFile> {
    let text = fs::read_to_string(path).ok()?;
    let file: SyncFile = toml::from_str(&text).ok()?;
    (file.format == FORMAT && file.version <= VERSION && !file.device.is_empty()).then_some(file)
}

/// Копия спора от программы синхронизации. Временные файлы (`.tmp`, скрытые файлы Syncthing)
/// и экспорт не подходят.
fn is_conflict_copy(name: &str) -> bool {
    name.starts_with(CONFLICT_PREFIX) && name.ends_with(".toml")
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
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name == FILE_NAME || is_conflict_copy(name)))
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.modified().ok()?)))
        .collect();
    files.sort();
    files
}

/// Что лежит в папке автобэкапа.
#[derive(Debug, Default)]
pub struct Folder {
    /// Сам файл, если он есть и прочитался.
    pub main: Option<SyncFile>,
    /// Копии спора, которые прочитались.
    pub copies: Vec<SyncFile>,
    /// Все копии спора: после записи файла они больше не нужны.
    pub copy_paths: Vec<PathBuf>,
    /// Файл или копии есть, но ни один не прочитался: писать поверх нельзя - затрётся то,
    /// что не удалось прочитать.
    pub unreadable: bool,
    /// Прежние файлы устройств, которые прочитались, - для слияния.
    pub legacy: Vec<SyncFile>,
    /// Все прежние файлы: после слияния удаляются.
    pub legacy_paths: Vec<PathBuf>,
}

impl Folder {
    /// Что удалить после записи файла: копии спора и прежние файлы устройств.
    pub fn leftovers(&self) -> Vec<PathBuf> {
        self.copy_paths.iter().chain(&self.legacy_paths).cloned().collect()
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
    let mut main_found = false;
    for entry in entries.filter_map(Result::ok) {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name == FILE_NAME {
            main_found = true;
        } else if is_conflict_copy(&name) {
            folder.copy_paths.push(entry.path());
        } else if is_legacy_name(&name) {
            folder.legacy_paths.push(entry.path());
        }
    }
    folder.copy_paths.sort();
    folder.legacy_paths.sort();
    folder.main = if main_found { read(&dir.join(FILE_NAME)) } else { None };
    folder.copies = folder.copy_paths.iter().filter_map(|path| read(path)).collect();
    folder.unreadable = (main_found || !folder.copy_paths.is_empty()) && folder.main.is_none() && folder.copies.is_empty();
    folder.legacy = folder.legacy_paths.iter().filter_map(|path| read(path)).collect();
    Ok(folder)
}

/// Итог сверки здешнего с папкой.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Что теперь должно быть и здесь, и в файле.
    pub shared: Shared,
    pub stamps: Stamps,
    /// Разделы, которые здесь поменялись: записать в свои файлы и показать в окне.
    pub taken: Vec<Part>,
    /// С какого устройства взято (имя для окна); ничего не взято - `None`.
    pub from: Option<String>,
    /// Файл надо переписать: в нём не то, что в `shared`, его нет или лежат копии спора и
    /// прежние файлы (после записи - `Folder::leftovers`).
    pub write: bool,
}

/// Сверка здешнего (`local`) с файлом и копиями спора. `mine` - время здешних разделов: от
/// какого изменения файла раздел идёт, а изменённый здесь и ещё не записанный - когда изменён;
/// `None` - с этой папкой ещё не сверялись, тогда здешнее и файл сливаются. `now` - время
/// разделов, которые поменялись от слияния.
pub fn reconcile(local: &Shared, mine: Option<Stamps>, folder: &Folder, now: u64) -> Outcome {
    let files: Vec<&SyncFile> = folder.main.iter().chain(&folder.copies).chain(&folder.legacy).collect();
    // Прежние файлы устройств разделов не знают: всё сливается, как при первой сверке.
    let mine = if folder.legacy.is_empty() { mine } else { None };
    let (shared, stamps, from) = match mine {
        _ if files.is_empty() => (local.clone(), mine.unwrap_or(Stamps::all(now)), None),
        None => join(local, &files, now),
        Some(mine) => by_parts(local, mine, &files),
    };
    let taken = local.changed_parts(&shared);
    let write = !folder.leftovers().is_empty()
        || folder.main.as_ref().is_none_or(|main| main.shared != shared || main.part_stamps() != stamps);
    let from = if taken.is_empty() {
        None
    } else {
        from.or_else(|| files.iter().max_by_key(|file| file.changed).map(|file| file.name.clone()))
    };
    Outcome { shared, stamps, taken, from, write }
}

/// С папкой ещё не сверялись: здешнее и все файлы сливаются (`merge`), настройки - из самого
/// позднего файла. Разделы, которые от слияния поменялись, получают время `now`: их возьмут
/// другие устройства.
fn join(local: &Shared, files: &[&SyncFile], now: u64) -> (Shared, Stamps, Option<String>) {
    let mut files = files.to_vec();
    // При равном времени первым остаётся сам файл.
    files.sort_by_key(|file| Reverse(file.changed));
    let newest = files[0];
    let mut states: Vec<&Shared> = files.iter().map(|file| &file.shared).collect();
    states.push(local);
    let merged = merge(&states);
    let mut stamps = newest.part_stamps();
    for part in Part::ALL {
        if !merged.same(&newest.shared, part) {
            stamps.set(part, now.max(stamps.get(part)));
        }
    }
    (merged, stamps, Some(newest.name.clone()))
}

/// Каждый раздел - из того, где он изменён позже всего: здесь, в файле или в копии спора. При
/// равном времени - из файла, не здешнее: так все устройства приходят к одному. Прослушивания
/// сливаются из всех.
fn by_parts(local: &Shared, mine: Stamps, files: &[&SyncFile]) -> (Shared, Stamps, Option<String>) {
    let mut shared = local.clone();
    let mut stamps = mine;
    let mut from: Option<(u64, &str)> = None;
    for part in Part::ALL {
        let candidates = files
            .iter()
            .map(|file| (&file.shared, file.part_stamps().get(part), Some(file.name.as_str())))
            .chain([(local, mine.get(part), None)]);
        let mut best: Option<(&Shared, u64, Option<&str>)> = None;
        for candidate in candidates {
            if best.is_none_or(|(_, top, _)| candidate.1 > top) {
                best = Some(candidate);
            }
        }
        let Some((winner, stamp, name)) = best else {
            continue;
        };
        shared.take(winner, part);
        stamps.set(part, stamp);
        if let Some(name) = name
            && !local.same(winner, part)
            && from.is_none_or(|(at, _)| stamp > at)
        {
            from = Some((stamp, name));
        }
    }
    for file in files {
        shared.plays.merge(&file.shared.plays);
    }
    shared.plays.merge(&local.plays);
    (shared, stamps, from.map(|(_, name)| name.to_owned()))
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

/// Путь трека от папки с музыкой; трек вне её или папка не выбрана - как есть.
fn relative(path: &str, music_dir: Option<&Path>) -> String {
    match music_dir.map(|dir| Path::new(path).strip_prefix(dir)) {
        Some(Ok(rest)) if !rest.as_os_str().is_empty() => rest.to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

/// Путь от папки с музыкой - в полный; папка не выбрана - как есть.
fn absolute(path: &str, music_dir: Option<&Path>) -> String {
    match music_dir {
        Some(dir) if !Path::new(path).is_absolute() => dir.join(path).to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

fn load_part<T: Default>(path: Option<&Path>, load: impl Fn(&Path) -> io::Result<T>) -> io::Result<T> {
    path.map_or_else(|| Ok(T::default()), load)
}

/// Читает переносимое из файлов плеера, пути треков - от `music_dir`. Файл не читается
/// (не «нет файла», а ошибка) - ошибка: иначе в папку ушло бы пустое и стёрло бы всё у других.
pub fn collect(sources: &Sources, music_dir: Option<&Path>) -> io::Result<Shared> {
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

/// Заменяет у этого устройства разделы `parts` пришедшими целиком: плейлистов, которых там нет,
/// здесь тоже не остаётся. Настройки не пишет: их, вместе со своим у устройства, ставит окно
/// (`Settings::with_shared`).
pub fn apply(shared: &Shared, parts: &[Part], sources: &Sources, music_dir: Option<&Path>) -> io::Result<()> {
    let to_absolute = |path: &str| absolute(path, music_dir);
    for part in parts {
        match part {
            Part::Settings => {}
            Part::SearchHistory => {
                if let Some(path) = &sources.search_history {
                    shared.search_history.save(path)?;
                }
            }
            Part::Favorites => {
                if let Some(path) = &sources.favorites {
                    shared.favorites.map_paths(to_absolute).save(path)?;
                }
            }
            Part::Plays => {
                if let Some(path) = &sources.plays {
                    shared.plays.map_paths(to_absolute).save(path)?;
                }
            }
            Part::Playlists => {
                let Some(dir) = &sources.playlists else {
                    continue;
                };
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

    fn state(device: &str) -> SyncState {
        SyncState { device: device.to_owned(), ..SyncState::default() }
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
            sync: true,
            sync_dir: Some("/home/u/Sync".into()),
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

        let shared = collect(&pc, Some(pc_music)).unwrap();
        assert_eq!(shared.playlists["Дорога"], ["a.mp3", "Группа/Песня.mp3"]);
        assert!(shared.favorites.contains(Path::new("Группа/Песня.mp3")));
        assert!(shared.favorites.contains(Path::new("/mnt/other/x.mp3")));
        assert_eq!((shared.settings.music_dir.as_ref(), shared.settings.volume), (None, crate::settings::DEFAULT_VOLUME));
        assert_eq!((shared.settings.sync, shared.settings.sync_dir.as_ref()), (false, None));

        // Без папки с музыкой пути - как есть.
        let as_is = collect(&pc, None).unwrap();
        assert_eq!(as_is.playlists["Дорога"][0], "/home/u/Music/a.mp3");

        // Через файл в папке.
        let folder = tempfile::tempdir().unwrap();
        let file = SyncFile::new(&state("pc"), Stamps::all(1_000), shared.clone());
        assert_eq!(file.changed, 1_000);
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
        apply(&read_back.shared, &Part::ALL, &phone, Some(phone_music)).unwrap();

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
        assert_eq!(collect(&phone, Some(phone_music)).unwrap(), read_back.shared);
    }

    #[test]
    fn apply_writes_only_the_parts_asked_for() {
        let home = tempfile::tempdir().unwrap();
        let own = sources(home.path());
        let lists = own.playlists.as_ref().unwrap();
        playlists::write(lists, "Свой", &[PathBuf::from("/m/a.mp3")]).unwrap();
        let mut came = shared_with("кино", &[("a.mp3", 2)]);
        came.playlists.insert("Чужой".to_owned(), vec!["b.mp3".to_owned()]);

        apply(&came, &[Part::SearchHistory], &own, Some(Path::new("/m"))).unwrap();
        assert_eq!(SearchHistory::load(own.search_history.as_ref().unwrap()).unwrap(), came.search_history);
        assert_eq!(playlists::list(lists).unwrap(), ["Свой"], "плейлисты не трогаются");
        assert!(!own.plays.as_ref().unwrap().exists());
    }

    fn shared_with(query: &str, plays: &[(&str, u32)]) -> Shared {
        let mut shared = Shared::default();
        shared.search_history.push(&Query::Text(query.to_owned()));
        add_plays(&mut shared, plays);
        shared
    }

    fn add_plays(shared: &mut Shared, plays: &[(&str, u32)]) {
        for (path, count) in plays {
            for second in 0..*count {
                shared.plays.record(Path::new(path), at(u64::from(second) + 1));
            }
        }
    }

    fn plays_of(shared: &Shared, paths: &[&str]) -> Vec<u32> {
        let mut tracks: Vec<crate::library::Track> =
            paths.iter().map(|path| crate::library::Track { path: (*path).into(), ..Default::default() }).collect();
        shared.plays.stamp(&mut tracks);
        tracks.iter().map(|track| track.plays).collect()
    }

    fn put(path: &Path, device: &str, stamps: Stamps, shared: Shared) {
        write(&SyncFile::new(&state(device), stamps, shared), path).unwrap();
    }

    const COPY: &str = "smpx-backup.sync-conflict-20261229-150433-OS4NABU.toml";

    #[test]
    fn folder_sees_the_file_and_conflict_copies_only() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let empty = scan(dir).unwrap();
        assert!(empty.main.is_none() && !empty.unreadable && empty.leftovers().is_empty());
        assert!(scan(&dir.join("absent")).unwrap().main.is_none());

        put(&dir.join(FILE_NAME), "pc", Stamps::all(500), Shared::default());
        put(&dir.join(COPY), "phone", Stamps::all(700), shared_with("кино", &[]));
        fs::write(dir.join("smpx-backup.toml.tmp"), "x = 1\n").unwrap();
        fs::write(dir.join(".syncthing.smpx-backup.toml.tmp"), "x = 1\n").unwrap();
        // Экспорт, положенный в ту же папку, - не копия спора: его не удалить и не слить.
        let export = dir.join(export_name(at(1_800_000_000)));
        put(&export, "pc", Stamps::all(900), shared_with("экспорт", &[]));
        assert!(export.file_name().unwrap().to_str().unwrap().starts_with("smpx-backup-20"));
        assert_eq!(stamps(dir).len(), 2);

        let found = scan(dir).unwrap();
        assert_eq!(found.main.as_ref().map(|file| file.device.as_str()), Some("pc"));
        assert_eq!(found.copies.len(), 1);
        assert_eq!(found.leftovers(), [dir.join(COPY)]);

        remove_files(&[dir.join(COPY), dir.join(COPY)]).unwrap();
        assert_eq!(stamps(dir).len(), 1);
        assert!(export.exists());
    }

    #[test]
    fn unreadable_file_is_not_written_over() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(FILE_NAME), "format = \"smpx-sync\"\nversion = 99\n").unwrap();
        let found = scan(folder.path()).unwrap();
        assert!(found.unreadable && found.main.is_none());
    }

    /// Как у пользователя 29.12.2026: телефон очистил историю, ПК позже засчитал прослушивание,
    /// пока файл с телефона шёл к нему. Сохраняется и то и другое.
    #[test]
    fn cleared_history_and_a_later_play_elsewhere_both_stay() {
        let old = shared_with("кино", &[("a.mp3", 1)]);
        let base = Stamps::all(100);

        // Телефон: история очищена в 200.
        let mut phone = old.clone();
        phone.search_history = SearchHistory::default();
        let mut phone_stamps = base;
        phone_stamps.set(Part::SearchHistory, 200);

        // ПК: прослушивание в 300, историю не трогал.
        let mut pc = old.clone();
        add_plays(&mut pc, &[("b.mp3", 1)]);
        let mut pc_stamps = base;
        pc_stamps.set(Part::Plays, 300);

        // Файл телефона дошёл до ПК раньше, чем ПК записал своё.
        let folder = Folder { main: Some(SyncFile::new(&state("phone"), phone_stamps, phone.clone())), ..Folder::default() };
        let outcome = reconcile(&pc, Some(pc_stamps), &folder, 400);
        assert!(outcome.shared.search_history.queries.is_empty(), "очистка с телефона");
        assert_eq!(plays_of(&outcome.shared, &["a.mp3", "b.mp3"]), [1, 1], "прослушивание с ПК");
        assert_eq!(outcome.taken, [Part::SearchHistory]);
        assert!(outcome.write, "в файле нет прослушивания с ПК");
        assert_eq!((outcome.stamps.search_history, outcome.stamps.plays), (200, 300));

        // ПК успел записать своё, файл телефона лёг рядом копией спора: то же самое.
        let folder = Folder {
            main: Some(SyncFile::new(&state("pc"), pc_stamps, pc.clone())),
            copies: vec![SyncFile::new(&state("phone"), phone_stamps, phone.clone())],
            copy_paths: vec![PathBuf::from(COPY)],
            ..Folder::default()
        };
        let same = reconcile(&pc, Some(pc_stamps), &folder, 400);
        assert_eq!((same.shared.clone(), same.stamps, same.write), (outcome.shared.clone(), outcome.stamps, true));

        // Телефон потом берёт итог: ничего своего не теряет, переписывать нечего.
        let written = Folder { main: Some(SyncFile::new(&state("pc"), outcome.stamps, outcome.shared.clone())), ..Folder::default() };
        let back = reconcile(&phone, Some(phone_stamps), &written, 500);
        assert_eq!(back.shared, outcome.shared);
        assert_eq!(back.taken, [Part::Plays]);
        assert!(!back.write);
    }

    #[test]
    fn changes_made_while_auto_backup_was_off_are_newer() {
        let dir = Path::new("/s");
        let mut seen = state("pc");
        seen.remember(dir, Stamps::all(100));
        let mut theirs = Stamps::all(100);
        theirs.set(Part::Favorites, 200);
        let mut there = shared_with("кино", &[]);
        there.favorites.set(Path::new("x.mp3"), true, at(5));
        let folder = Folder { main: Some(SyncFile::new(&state("phone"), theirs, there.clone())), ..Folder::default() };

        // Историю здесь очистили без автобэкапа; избранное в файле новее - не считается своим.
        let mut here = there.clone();
        here.search_history = SearchHistory::default();
        here.favorites = Favorites::default();
        let mine = seen.local_stamps(dir, &here, None, &folder, 900).unwrap();
        assert_eq!((mine.search_history, mine.favorites, mine.settings), (900, 100, 100));
        let outcome = reconcile(&here, Some(mine), &folder, 900);
        assert!(outcome.shared.search_history.queries.is_empty());
        assert!(outcome.shared.favorites.contains(Path::new("x.mp3")));
        assert_eq!(outcome.taken, [Part::Favorites]);

        // После сверки: отличие от прошлой - изменено сейчас; другая папка - слияние.
        let mut later = here.clone();
        later.settings.shuffle = true;
        let mine = seen.local_stamps(dir, &later, Some(&here), &folder, 950).unwrap();
        assert_eq!((mine.settings, mine.search_history), (950, 100));
        assert!(seen.local_stamps(Path::new("/other"), &here, None, &folder, 900).is_none());

        seen.touch(&[Part::Plays], 1_000);
        assert_eq!((seen.stamps.plays, seen.stamps.settings, seen.changed), (1_000, 100, 1_000));
    }

    #[test]
    fn later_change_of_a_part_wins_and_equal_times_take_the_file() {
        let mut here = shared_with("здесь", &[]);
        here.settings.shuffle = true;
        let there = shared_with("там", &[]);
        let mut mine = Stamps::all(100);
        mine.set(Part::Settings, 300);
        let mut theirs = Stamps::all(100);
        theirs.set(Part::SearchHistory, 200);
        let folder = Folder { main: Some(SyncFile::new(&state("phone"), theirs, there.clone())), ..Folder::default() };

        let outcome = reconcile(&here, Some(mine), &folder, 400);
        assert!(outcome.shared.settings.shuffle, "настройки здесь изменены позже");
        assert_eq!(outcome.shared.search_history, there.search_history);
        assert_eq!(outcome.taken, [Part::SearchHistory]);
        assert_eq!(outcome.from.as_deref(), Some(device_name().as_str()));
        assert!(outcome.write);

        // Всё в одно время - берётся файл: так устройства сходятся к одному.
        let tie = reconcile(&here, Some(Stamps::all(100)), &Folder { main: Some(SyncFile::new(&state("x"), Stamps::all(100), there.clone())), ..Folder::default() }, 400);
        assert_eq!((tie.shared, tie.write), (there, false));
    }

    #[test]
    fn first_check_with_a_folder_merges_and_loses_nothing() {
        // Свежая установка: пусто здесь - всё из файла, файл не переписывается.
        let there = shared_with("кино", &[("a.mp3", 2)]);
        let folder = Folder { main: Some(SyncFile::new(&state("pc"), Stamps::all(100), there.clone())), ..Folder::default() };
        let fresh = reconcile(&Shared::default(), None, &folder, 900);
        assert_eq!(fresh.shared, there);
        assert!(!fresh.write);
        assert_eq!(fresh.from.as_deref(), Some(device_name().as_str()));

        // Здесь уже что-то было: сливается, слитые разделы - со временем `now`.
        let mut here = shared_with("дорога", &[("a.mp3", 5), ("b.mp3", 1)]);
        here.settings.shuffle = true;
        let joined = reconcile(&here, None, &folder, 900);
        assert!(!joined.shared.settings.shuffle, "настройки - из файла");
        assert_eq!(joined.shared.search_history.queries.len(), 2);
        assert_eq!(plays_of(&joined.shared, &["a.mp3", "b.mp3"]), [5, 1]);
        assert_eq!((joined.stamps.settings, joined.stamps.search_history, joined.stamps.plays), (100, 900, 900));
        assert!(joined.write);

        // Пустая папка: здешнее пишется туда.
        let empty = reconcile(&here, None, &Folder::default(), 900);
        assert_eq!((empty.shared, empty.stamps, empty.write), (here, Stamps::all(900), true));
        assert!(empty.taken.is_empty() && empty.from.is_none());
    }

    #[test]
    fn file_without_part_times_counts_as_changed_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE_NAME);
        // Файл 1.0.0: одно время на всё, разделов нет.
        fs::write(&path, "format = \"smpx-sync\"\nversion = 1\ndevice = \"abc\"\nname = \"pc\"\nchanged = 700\n").unwrap();
        let file = read(&path).unwrap();
        assert_eq!(file.part_stamps(), Stamps::all(700));

        // Состояние 1.0.0: только `changed`, папки нет - это была `smpx-backups` в папке с музыкой.
        let mut old = SyncState { device: "abc".to_owned(), changed: 700, ..SyncState::default() };
        let music = Path::new("/home/u/Music");
        let backups = music.join(backup::AUTO_FOLDER);
        assert!(old.base(&backups).is_none());
        assert!(old.upgrade(Some(music)));
        assert_eq!(old.base(&backups), Some(Stamps::all(700)));
        assert!(old.base(Path::new("/home/u/Sync")).is_none(), "другая папка - слияние");
        assert!(!old.upgrade(Some(music)));
        assert!(!SyncState::default().upgrade(Some(music)), "ещё не сверялись - не переходить");
    }

    #[test]
    fn legacy_device_files_merge_into_one_state() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        // Как у пользователя 29.12.2026: позже всех - свежая установка с пустой историей.
        let mut old = shared_with("кино", &[("a.mp3", 3), ("b.mp3", 1)]);
        old.playlists.insert("Дорога".to_owned(), vec!["a.mp3".to_owned()]);
        old.favorites.set(Path::new("a.mp3"), true, at(10));
        put(&dir.join("smpx-sync-0000000000000001.toml"), "phone", Stamps::all(100), old);
        put(&dir.join("smpx-sync-0000000000000002.toml"), "pc", Stamps::all(200), shared_with("дорога", &[("a.mp3", 5)]));
        let mut fresh = Shared::default();
        fresh.settings.shuffle = true;
        put(&dir.join("smpx-sync-0000000000000003.toml"), "new", Stamps::all(300), fresh);
        fs::write(dir.join("smpx-sync-0000000000000003.sync-conflict-20261229-130445-X.toml"), "junk").unwrap();

        let found = scan(dir).unwrap();
        assert!(found.main.is_none() && !found.unreadable);
        assert_eq!((found.legacy.len(), found.legacy_paths.len()), (3, 4));

        // Даже со сверкой в прошлом - слияние.
        let outcome = reconcile(&Shared::default(), Some(Stamps::all(250)), &found, 900);
        let merged = &outcome.shared;
        assert!(merged.settings.shuffle, "настройки - из самого позднего");
        assert_eq!(merged.search_history.queries, [Query::Text("дорога".to_owned()), Query::Text("кино".to_owned())]);
        assert_eq!(plays_of(merged, &["a.mp3", "b.mp3"]), [5, 1], "больший счёт, не сумма");
        assert!(merged.favorites.contains(Path::new("a.mp3")));
        assert_eq!(merged.playlists["Дорога"], ["a.mp3"]);
        assert!(outcome.write);

        remove_files(&found.leftovers()).unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }

    #[test]
    fn device_name_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);
        let fresh = SyncState::load(Some(&path));
        assert_eq!(fresh.device.len(), 16);
        assert_eq!(fresh.changed, 0);
        let mut seen = fresh.clone();
        seen.remember(Path::new("/s"), Stamps::all(42));
        seen.save(&path).unwrap();
        let again = SyncState::load(Some(&path));
        assert_eq!((again.device.as_str(), again.changed, again.dir.as_deref()), (fresh.device.as_str(), 42, Some(Path::new("/s"))));
        assert_ne!(SyncState::load(None).device, SyncState::load(None).device);
    }
}
