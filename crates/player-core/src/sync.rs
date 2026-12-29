//! Резервная копия в одном файле `.toml`: «Экспорт» пишет её (`export_name`), «Импорт» читает.
//! Копии взаимозаменяемы: копия с компьютера встаёт на телефон и наоборот.
//!
//! В копии всё, кроме своего у устройства: настройки (без папки с музыкой, звука, громкости,
//! работы после закрытия окна - `Settings::with_shared`), история поиска, плейлисты. Даты
//! добавления и место в треке остаются свои. Пути треков пишутся от папки с музыкой (она у
//! устройств своя), трек вне её - полным путём.
//!
//! До 29.12.2026 тот же файл писал автобэкап (`smpx-backup.toml` в выбранной папке), поэтому
//! модуль зовётся `sync`, а в файле есть `device`. Автобэкап убран вместе с `sync.toml` (имя
//! устройства); в копиях прежних версий избранное (`favorites`), прослушивания (`plays`) и время
//! разделов (`stamps`) при чтении пропускаются.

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
use crate::{playlists, store};

/// Начало имени экспорта: `smpx-backup-ГГГГ-ММ-ДД_чч-мм.toml`.
const EXPORT_PREFIX: &str = "smpx-backup-";
/// Метка формата: чужой `.toml` и резервная копия старого вида не примутся за копию.
const FORMAT: &str = "smpx-sync";
const VERSION: u32 = 1;

/// Что лежит в резервной копии.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shared {
    /// Настройки без своего у устройства (`Settings::shared`).
    pub settings: Settings,
    pub search_history: SearchHistory,
    /// Плейлисты: название - пути треков по порядку.
    pub playlists: BTreeMap<String, Vec<String>>,
}

/// Файл резервной копии.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncFile {
    pub format: String,
    pub version: u32,
    /// Случайное имя записи. Прежние версии без него файл не примут, поэтому оно остаётся.
    pub device: String,
    /// Где записано: имя компьютера, «Android».
    pub name: String,
    /// Когда записано, миллисекунды Unix.
    pub changed: u64,
    #[serde(default)]
    pub shared: Shared,
}

impl SyncFile {
    pub fn new(changed: SystemTime, shared: Shared) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            device: new_device_id(),
            name: device_name(),
            changed: millis(changed),
            shared,
        }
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

/// Имя файла экспорта: `smpx-backup-ГГГГ-ММ-ДД_чч-мм.toml`.
pub fn export_name(now: SystemTime) -> String {
    backup::file_name(EXPORT_PREFIX, now)
}

/// Пишет файл через временный рядом.
pub fn write(file: &SyncFile, path: &Path) -> io::Result<()> {
    let text = toml::to_string_pretty(file).map_err(io::Error::other)?;
    store::write_atomic(path, &text)
}

/// Читает файл экспорта или прежнего автобэкапа. Чужой, более новой версии или повреждённый -
/// `None`.
pub fn read(path: &Path) -> Option<SyncFile> {
    let text = fs::read_to_string(path).ok()?;
    let file: SyncFile = toml::from_str(&text).ok()?;
    (file.format == FORMAT && file.version <= VERSION).then_some(file)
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

/// Читает то, что идёт в копию, из файлов плеера, пути треков - от `music_dir`. Файл не
/// читается (не «нет файла», а ошибка) - ошибка: иначе в копию ушло бы пустое.
pub fn collect(sources: &Sources, music_dir: Option<&Path>) -> io::Result<Shared> {
    let settings = load_part(sources.settings.as_deref(), |path| Settings::load(path).map_err(io::Error::other))?;
    let search_history = load_part(sources.search_history.as_deref(), SearchHistory::load)?;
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
        playlists: lists,
    })
}

/// Ставит копию на это устройство: история поиска и плейлисты заменяются целиком (плейлистов, которых в копии нет, здесь тоже не остаётся). Настройки не
/// пишет: их, вместе со своим у устройства, ставит окно (`Settings::with_shared`).
pub fn apply(shared: &Shared, sources: &Sources, music_dir: Option<&Path>) -> io::Result<()> {
    let to_absolute = |path: &str| absolute(path, music_dir);
    if let Some(path) = &sources.search_history {
        shared.search_history.save(path)?;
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
            added: Some(dir.join("data/added.toml")),
            resume: Some(dir.join("data/resume.toml")),
            playlists: Some(dir.join("data/playlists")),
        }
    }

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds)
    }

    /// Копия с компьютера встаёт на телефон: у него своя папка с музыкой и своё у устройства.
    #[test]
    fn backup_moves_between_music_folders() {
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
        let history = SearchHistory {
            queries: vec![Query::Text("дорога".to_owned()), Query::Field(Field::Artist, "Кино".to_owned())],
            sorts: Vec::new(),
        };
        history.save(pc.search_history.as_ref().unwrap()).unwrap();
        let lists = pc.playlists.as_ref().unwrap();
        playlists::write(lists, "Дорога", &[pc_music.join("a.mp3"), pc_music.join("Группа/Песня.mp3")]).unwrap();
        playlists::write(lists, "Чужое", &[Path::new("/mnt/other/x.mp3").to_path_buf()]).unwrap();

        let shared = collect(&pc, Some(pc_music)).unwrap();
        assert_eq!(shared.playlists["Дорога"], ["a.mp3", "Группа/Песня.mp3"]);
        assert_eq!(shared.playlists["Чужое"], ["/mnt/other/x.mp3"]);
        assert_eq!((shared.settings.music_dir.as_ref(), shared.settings.volume), (None, crate::settings::DEFAULT_VOLUME));

        // Без папки с музыкой пути - как есть.
        let as_is = collect(&pc, None).unwrap();
        assert_eq!(as_is.playlists["Дорога"][0], "/home/u/Music/a.mp3");

        // Через файл.
        let folder = tempfile::tempdir().unwrap();
        let file = SyncFile::new(at(1), shared.clone());
        assert_eq!(file.changed, 1_000);
        assert_eq!(file.device.len(), 16);
        let path = folder.path().join(export_name(at(1_800_000_000)));
        assert!(path.file_name().unwrap().to_str().unwrap().starts_with("smpx-backup-20"));
        write(&file, &path).unwrap();
        let read_back = read(&path).unwrap();
        assert_eq!(read_back, file);

        // Телефон: своя папка с музыкой, свой лишний плейлист.
        let phone_home = tempfile::tempdir().unwrap();
        let phone = sources(phone_home.path());
        let phone_music = Path::new("/storage/emulated/0/Music");
        let phone_lists = phone.playlists.as_ref().unwrap();
        playlists::write(phone_lists, "Старый", &[phone_music.join("b.mp3")]).unwrap();
        apply(&read_back.shared, &phone, Some(phone_music)).unwrap();

        assert_eq!(playlists::list(phone_lists).unwrap(), ["Дорога", "Чужое"]);
        assert_eq!(
            playlists::load(phone_lists, "Дорога").unwrap(),
            [phone_music.join("a.mp3"), phone_music.join("Группа/Песня.mp3")]
        );
        assert_eq!(playlists::load(phone_lists, "Чужое").unwrap(), [Path::new("/mnt/other/x.mp3")]);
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

    /// Файлы прежних версий тоже импортируются: 1.0.0 (без времени разделов), с ним, с
    /// избранным и прослушиваниями - лишнее пропускается.
    #[test]
    fn older_files_still_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("smpx-backup.toml");
        fs::write(&path, "format = \"smpx-sync\"\nversion = 1\ndevice = \"abc\"\nname = \"pc\"\nchanged = 700\n").unwrap();
        let old = read(&path).unwrap();
        assert_eq!((old.device.as_str(), old.changed, old.shared.clone()), ("abc", 700, Shared::default()));

        fs::write(
            &path,
            "format = \"smpx-sync\"\nversion = 1\ndevice = \"abc\"\nname = \"pc\"\nchanged = 900\n\n[stamps]\nsettings = 900\nplays = 800\n\n\
             [shared.settings]\nshuffle = true\nsync = true\n\n[shared.favorites]\n\"/a.mp3\" = 5\n\n[shared.plays.\"/a.mp3\"]\ncount = 2\n",
        )
        .unwrap();
        let stamped = read(&path).unwrap();
        assert!(stamped.shared.settings.shuffle);
    }
}
