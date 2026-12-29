//! Настройки плеера: `settings.toml` в папке настроек (`paths`, на Linux - `$XDG_CONFIG_HOME/smpx`).

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};

use crate::equalizer::EqSettings;
use crate::i18n::tr;
use crate::library::SortOrder;
use crate::playback::AudioSystem;

const FILE_NAME: &str = "settings.toml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Папка, откуда берутся треки. `None` - не выбрана.
    pub music_dir: Option<PathBuf>,
    /// Следить за изменениями в папке и подхватывать их без перезапуска.
    pub watch_music_dir: bool,
    /// Папки внутри папки с музыкой - плейлисты на вкладке «Плейлисты» (`folder_lists`).
    pub folder_playlists: bool,
    /// Порядок списка треков. Старый ключ `queue_sort` (была вкладка «Очередь») при чтении
    /// пропускается и при следующей записи пропадает.
    pub tracks_sort: SortOrder,
    /// Повтор: что делать, когда трек доиграл.
    pub repeat: Repeat,
    /// Перемешать: «вперёд», «назад» и конец трека идут по очереди в случайном порядке.
    pub shuffle: bool,
    /// Порядок вкладок окна поиска после «Истории» (она всегда первая и здесь не хранится).
    /// Неизвестные имена при чтении пропускаются, недостающие вкладки встают в конец.
    #[serde(deserialize_with = "search_tabs_lenient")]
    pub search_tabs: Vec<SearchTab>,
    /// Скрытые вкладки окна поиска («История» не скрывается). Неизвестные имена пропускаются.
    #[serde(deserialize_with = "hidden_tabs_lenient")]
    pub hidden_search_tabs: Vec<SearchTab>,
    /// Тема окна; по умолчанию - как в системе.
    pub theme: Theme,
    /// Обложка играющего трека - круг, который крутится, как пластинка.
    pub spin_cover: bool,
    /// Звуковая система: «Авто», PulseAudio, ALSA или JACK.
    pub audio_system: AudioSystem,
    /// Устройство в ней (у PulseAudio и ALSA). `None` - устройство системы по умолчанию;
    /// выбранного сейчас нет (наушники отключены) - звук идёт как в системе, а выбор остаётся.
    /// Устройство другой системы не действует.
    pub audio_device: Option<AudioDevice>,
    /// Закрыли окно, пока играет музыка, - окно прячется, музыка играет дальше.
    pub keep_playing_on_close: bool,
    /// У полосы перемотки - сколько осталось («-2:00 / 2:53»), а не сколько прошло.
    pub time_left: bool,
    /// Громкость с ползунка, проценты от 1 до 100. Ноль и выключенный значком звук не
    /// запоминаются: после перезапуска громкость - последняя, на которой было слышно.
    pub volume: f32,
    /// Язык окна; по умолчанию - по локали системы.
    pub language: Language,
    /// Автобэкап (`sync`) в папку `sync_dir`: после каждого изменения - в файл там, более
    /// позднее оттуда - к себе. По умолчанию выключен. Старый ключ `auto_backup` (автокопия по
    /// расписанию, до 27.12.2026) при чтении пропускается.
    pub sync: bool,
    /// Папка автобэкапа: выбирает пользователь (после 1.0.0; в ней - всегда `smpx-backups` в
    /// папке с музыкой, такие настройки переходят через `upgrade_sync_dir`). `None` - не выбрана.
    pub sync_dir: Option<PathBuf>,
    /// Спектр (полосы) под играющим треком и на экране «Сейчас играет». Выключен - спектр
    /// не считается, кадры окна реже (раздел «ОПТИМИЗАЦИЯ»). В файле - прежний ключ
    /// `equalizer`: до 29.12.2026 переключатель назывался «Эквалайзер».
    #[serde(rename = "equalizer")]
    pub spectrum: bool,
    /// Эквалайзер звука (кнопка у «Перемешать»), таблица `[eq]`; переносится автобэкапом.
    pub eq: EqSettings,
    /// Плавное появление окон, выезд экрана «Сейчас играет», смена трека. Выключены - всё сразу.
    pub animations: bool,
}

/// Громкость при первом запуске, проценты.
pub const DEFAULT_VOLUME: f32 = 80.0;

/// Выбранный выход звука: `id` - как его знает звуковая система (`playback::OutputDevice`),
/// `name` - чтобы назвать выход, даже когда он отключён.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            music_dir: None,
            watch_music_dir: true,
            folder_playlists: true,
            tracks_sort: SortOrder::default(),
            repeat: Repeat::default(),
            shuffle: false,
            search_tabs: SearchTab::ALL.to_vec(),
            hidden_search_tabs: Vec::new(),
            theme: Theme::default(),
            spin_cover: false,
            audio_system: AudioSystem::Auto,
            audio_device: None,
            keep_playing_on_close: false,
            time_left: false,
            volume: DEFAULT_VOLUME,
            language: Language::default(),
            sync: false,
            sync_dir: None,
            spectrum: true,
            eq: EqSettings::default(),
            animations: true,
        }
    }
}

impl Settings {
    /// Общее с другими устройствами из `shared`, своё у этого устройства - отсюда. Своё:
    /// папка с музыкой и слежение за ней, звуковая система и устройство, громкость, работа
    /// после закрытия окна, сам автобэкап и его папка, спектр и анимации (телефону послабее они мешают,
    /// компьютеру - нет). Эквалайзер - общий (29.12.2026, просьба пользователя). Новое поле -
    /// общее, пока его не добавили сюда.
    pub fn with_shared(&self, shared: &Settings) -> Settings {
        Settings {
            music_dir: self.music_dir.clone(),
            watch_music_dir: self.watch_music_dir,
            audio_system: self.audio_system,
            audio_device: self.audio_device.clone(),
            keep_playing_on_close: self.keep_playing_on_close,
            volume: self.volume,
            sync: self.sync,
            sync_dir: self.sync_dir.clone(),
            spectrum: self.spectrum,
            animations: self.animations,
            ..shared.clone()
        }
    }

    /// Только общее с другими устройствами, своё - по умолчанию: это пишется в файл синхронизации.
    pub fn shared(&self) -> Settings {
        Settings::default().with_shared(self)
    }

    /// Настройки 1.0.0 и раньше: автобэкап включён, а папки у него нет - она была всегда
    /// `smpx-backups` в папке с музыкой, там и остаётся. `true` - поменялось, стоит записать.
    pub fn upgrade_sync_dir(&mut self) -> bool {
        if !self.sync || self.sync_dir.is_some() {
            return false;
        }
        self.sync_dir = crate::backup::default_dir(self.music_dir.as_deref());
        self.sync_dir.is_some()
    }

    /// Громкость для запуска: из файла, а если там ерунда (ноль, больше 100, не число) -
    /// по умолчанию.
    pub fn start_volume(&self) -> f32 {
        if self.volume.is_finite() && self.volume > 0.0 && self.volume <= 100.0 {
            self.volume
        } else {
            DEFAULT_VOLUME
        }
    }
}

/// Тема окна.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Как в системе: тёмная или светлая по настройке рабочего стола, без неё - тёмная.
    #[default]
    System,
    Dark,
    Light,
}

/// Язык окна.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// По локали системы (`LC_ALL`, `LC_MESSAGES`, `LANG`): русская - русский, иначе английский.
    #[default]
    Auto,
    Ru,
    En,
}

/// Повтор по кнопке рядом с управлением: по кругу «нет» - «очередь» - «трек» - «стоп после трека».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    /// Очередь доиграла - тишина.
    #[default]
    Off,
    /// После последнего трека очереди - снова первый.
    Queue,
    /// Тот же трек снова и снова.
    Track,
    /// Доиграть трек и остановиться.
    StopAfter,
}

impl Repeat {
    /// Следующий режим по кнопке.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Queue,
            Self::Queue => Self::Track,
            Self::Track => Self::StopAfter,
            Self::StopAfter => Self::Off,
        }
    }
}

/// Вкладка окна поиска, которую можно переставить.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchTab {
    /// Каталог: исполнители, альбомы, жанры, годы.
    Catalog,
    Playlists,
    Favorites,
    MostPlayed,
    RecentlyAdded,
    RecentlyPlayed,
}

impl SearchTab {
    pub const ALL: [Self; 6] = [
        Self::Catalog,
        Self::Playlists,
        Self::Favorites,
        Self::MostPlayed,
        Self::RecentlyAdded,
        Self::RecentlyPlayed,
    ];

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "catalog" => Self::Catalog,
            "playlists" => Self::Playlists,
            "favorites" => Self::Favorites,
            "most_played" => Self::MostPlayed,
            "recently_added" => Self::RecentlyAdded,
            "recently_played" => Self::RecentlyPlayed,
            _ => return None,
        })
    }
}

/// Порядок вкладок из файла: каждая один раз, неизвестные пропущены, недостающие - в конце.
pub fn complete_tabs(tabs: impl IntoIterator<Item = SearchTab>) -> Vec<SearchTab> {
    let mut order = Vec::with_capacity(SearchTab::ALL.len());
    for tab in tabs.into_iter().chain(SearchTab::ALL) {
        if !order.contains(&tab) {
            order.push(tab);
        }
    }
    order
}

fn search_tabs_lenient<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<SearchTab>, D::Error> {
    let names = Vec::<String>::deserialize(deserializer)?;
    Ok(complete_tabs(names.iter().filter_map(|name| SearchTab::from_name(name))))
}

fn hidden_tabs_lenient<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<SearchTab>, D::Error> {
    let names = Vec::<String>::deserialize(deserializer)?;
    let mut hidden = Vec::new();
    for tab in names.iter().filter_map(|name| SearchTab::from_name(name)) {
        if !hidden.contains(&tab) {
            hidden.push(tab);
        }
    }
    Ok(hidden)
}

impl Settings {
    /// Путь к файлу настроек. `None`, если система не знает, где папка конфигов.
    pub fn default_path() -> Option<PathBuf> {
        crate::paths::config_dir().map(|dir| dir.join(FILE_NAME))
    }

    /// Читает настройки. Файла ещё нет - настройки по умолчанию: папка не выбрана,
    /// и ничего не сканируется, пока её не укажет пользователь.
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(SettingsError::Parse),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(SettingsError::Io(err)),
        }
    }

    /// Пишет через временный файл и rename: при сбое старый файл остаётся целым.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(SettingsError::Serialize)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[derive(Debug)]
pub enum SettingsError {
    Io(io::Error),
    Parse(toml::de::Error),
    Serialize(toml::ser::Error),
}

impl From<io::Error> for SettingsError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::Parse(err) => write!(f, "{}: {err}", tr("файл настроек повреждён", "settings file is corrupted")),
            Self::Serialize(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for SettingsError {}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::equalizer::Preset;
    use crate::library::SortBy;

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/settings.toml");
        let settings = Settings {
            music_dir: Some(PathBuf::from("/srv/music")),
            watch_music_dir: false,
            folder_playlists: false,
            tracks_sort: SortOrder {
                by: SortBy::Duration,
                descending: true,
            },
            repeat: Repeat::StopAfter,
            shuffle: true,
            search_tabs: complete_tabs([SearchTab::RecentlyPlayed, SearchTab::Playlists]),
            hidden_search_tabs: vec![SearchTab::MostPlayed],
            theme: Theme::Light,
            spin_cover: true,
            audio_system: AudioSystem::Pulse,
            audio_device: Some(AudioDevice {
                id: "pulseaudio:alsa_output.pci-0000_13_00.6.analog-stereo".to_owned(),
                name: "Встроенное аудио Аналоговый стерео".to_owned(),
            }),
            keep_playing_on_close: true,
            time_left: true,
            volume: 35.5,
            language: Language::En,
            sync: true,
            sync_dir: Some(PathBuf::from("/home/u/Sync/smpx")),
            spectrum: false,
            eq: EqSettings { on: true, preset: Preset::Custom, custom: vec![3.0, -2.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 12.0] },
            animations: false,
        };

        settings.save(&path).unwrap();

        assert_eq!(Settings::load(&path).unwrap(), settings);
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn audio_system_is_written_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        for (system, name) in [
            (AudioSystem::Auto, "auto"),
            (AudioSystem::Pulse, "pulseaudio"),
            (AudioSystem::Alsa, "alsa"),
            (AudioSystem::Jack, "jack"),
        ] {
            let settings = Settings {
                audio_system: system,
                ..Settings::default()
            };

            settings.save(&path).unwrap();

            assert!(fs::read_to_string(&path).unwrap().contains(&format!("audio_system = \"{name}\"")));
            assert_eq!(Settings::load(&path).unwrap().audio_system, system);
        }
    }

    #[test]
    fn cleared_music_dir_stays_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let settings = Settings {
            music_dir: None,
            ..Settings::default()
        };

        settings.save(&path).unwrap();

        assert_eq!(Settings::load(&path).unwrap().music_dir, None);
    }

    #[test]
    fn missing_file_gives_no_music_dir() {
        let dir = tempfile::tempdir().unwrap();

        let settings = Settings::load(&dir.path().join("absent.toml")).unwrap();

        assert_eq!(settings, Settings::default());
        assert_eq!(settings.music_dir, None);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        fs::write(&path, "music_dir = \"/srv/music\"\n").unwrap();

        let settings = Settings::load(&path).unwrap();

        assert_eq!(settings.music_dir, Some(PathBuf::from("/srv/music")));
        assert!(settings.watch_music_dir);
        assert_eq!(settings.tracks_sort, SortOrder::default());
        assert_eq!(settings.theme, Theme::System);
        assert!(!settings.spin_cover);
        assert!(!settings.time_left);
        assert_eq!(settings.audio_system, AudioSystem::Auto);
        assert_eq!(settings.audio_device, None);
        assert!(!settings.keep_playing_on_close);
        assert_eq!(settings.start_volume(), DEFAULT_VOLUME);
        assert!(!settings.shuffle);
        assert!(settings.hidden_search_tabs.is_empty());
        assert_eq!(settings.language, Language::Auto);
        assert!(!settings.sync);
    }

    #[test]
    fn spectrum_keeps_its_old_key() {
        let settings: Settings = toml::from_str("equalizer = false\n").unwrap();
        assert!(!settings.spectrum && !settings.eq.on);
        assert!(toml::to_string(&settings).unwrap().contains("equalizer = false"));
    }

    #[test]
    fn old_auto_backup_is_skipped() {
        let settings: Settings = toml::from_str("shuffle = true\n[auto_backup]\nschedule = \"daily\"\nhour = 3\n").unwrap();
        assert!(settings.shuffle && !settings.sync);
    }

    #[test]
    fn shared_part_keeps_device_own_fields_apart() {
        let pc = Settings {
            music_dir: Some(PathBuf::from("/home/u/Music")),
            watch_music_dir: false,
            audio_system: AudioSystem::Jack,
            volume: 30.0,
            keep_playing_on_close: true,
            sync: true,
            sync_dir: Some(PathBuf::from("/home/u/Sync")),
            shuffle: true,
            theme: Theme::Light,
            language: Language::En,
            spectrum: false,
            eq: EqSettings { on: true, preset: Preset::Bass, ..EqSettings::default() },
            animations: false,
            ..Settings::default()
        };
        let shared = pc.shared();
        assert_eq!((shared.music_dir.as_ref(), shared.audio_system, shared.volume, shared.sync), (None, AudioSystem::Auto, DEFAULT_VOLUME, false));
        assert_eq!(shared.sync_dir, None);
        assert!(shared.spectrum && shared.animations);
        assert_eq!((shared.eq.on, shared.eq.preset), (true, Preset::Bass));
        assert!(shared.shuffle && shared.theme == Theme::Light);

        let phone = Settings { music_dir: Some(PathBuf::from("/storage/emulated/0/Music")), volume: 55.0, sync: true, ..Settings::default() };
        let merged = phone.with_shared(&shared);
        assert_eq!(merged.music_dir, phone.music_dir);
        assert_eq!((merged.volume, merged.audio_system, merged.watch_music_dir, merged.keep_playing_on_close), (55.0, AudioSystem::Auto, true, false));
        assert!(merged.shuffle && merged.sync && merged.language == Language::En);
        assert_eq!(merged.sync_dir, None, "папка автобэкапа своя у устройства");
        assert_eq!(merged.eq, pc.eq);
    }

    #[test]
    fn old_auto_backup_keeps_its_folder_in_the_music_folder() {
        let music = PathBuf::from("/home/u/Music");
        let mut on = Settings { music_dir: Some(music.clone()), sync: true, ..Settings::default() };
        assert!(on.upgrade_sync_dir());
        assert_eq!(on.sync_dir, Some(music.join(crate::backup::AUTO_FOLDER)));
        assert!(!on.upgrade_sync_dir(), "второй раз ничего не меняется");

        // Выключен или папка уже выбрана - не трогается.
        let mut off = Settings { music_dir: Some(music.clone()), ..Settings::default() };
        assert!(!off.upgrade_sync_dir() && off.sync_dir.is_none());
        let chosen = PathBuf::from("/home/u/Sync");
        let mut picked = Settings { music_dir: Some(music), sync: true, sync_dir: Some(chosen.clone()), ..Settings::default() };
        assert!(!picked.upgrade_sync_dir());
        assert_eq!(picked.sync_dir, Some(chosen));
        assert!(!Settings { sync: true, ..Settings::default() }.upgrade_sync_dir(), "без папки с музыкой некуда");
    }

    #[test]
    fn hidden_tabs_skip_unknown_and_repeats() {
        let settings: Settings = toml::from_str("hidden_search_tabs = [\"catalog\", \"history\", \"catalog\", \"favorites\"]").unwrap();
        assert_eq!(settings.hidden_search_tabs, [SearchTab::Catalog, SearchTab::Favorites]);
    }

    #[test]
    fn odd_volume_falls_back_to_default() {
        for volume in [0.0, -5.0, 101.0, f32::NAN] {
            let settings = Settings {
                volume,
                ..Settings::default()
            };

            assert_eq!(settings.start_volume(), DEFAULT_VOLUME, "{volume}");
        }
        let settings = Settings {
            volume: 12.5,
            ..Settings::default()
        };
        assert_eq!(settings.start_volume(), 12.5);
    }

    #[test]
    fn old_queue_sort_key_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        fs::write(&path, "[tracks_sort]\nby = \"added\"\ndescending = true\n\n[queue_sort]\nby = \"title\"\ndescending = false\n").unwrap();

        let settings = Settings::load(&path).unwrap();

        assert_eq!(settings.tracks_sort, SortOrder { by: SortBy::Added, descending: true });
    }

    #[test]
    fn broken_file_is_a_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        fs::write(&path, "music_dir = [").unwrap();

        assert!(matches!(Settings::load(&path), Err(SettingsError::Parse(_))));
    }

    #[test]
    fn search_tabs_skip_unknown_and_get_missing_ones() {
        let settings: Settings = toml::from_str("search_tabs = [\"favorites\", \"lyrics\", \"favorites\", \"catalog\"]").unwrap();
        assert_eq!(
            settings.search_tabs,
            [
                SearchTab::Favorites,
                SearchTab::Catalog,
                SearchTab::Playlists,
                SearchTab::MostPlayed,
                SearchTab::RecentlyAdded,
                SearchTab::RecentlyPlayed,
            ]
        );
        assert_eq!(Settings::default().search_tabs, SearchTab::ALL);
    }

    #[test]
    fn repeat_cycles_through_all_modes() {
        let mut seen = vec![Repeat::default()];
        while seen.len() < 5 {
            seen.push(seen.last().unwrap().next());
        }
        assert_eq!(seen, [Repeat::Off, Repeat::Queue, Repeat::Track, Repeat::StopAfter, Repeat::Off]);
    }
}
