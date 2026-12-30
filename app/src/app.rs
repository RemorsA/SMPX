//! Состояние плеера в главном потоке.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use player_core::added::AddedLog;
use player_core::bookmarks::{Bookmark, Chapter};
use player_core::library::Track;
use player_core::playback::{DefaultWatch, OutputDevice, Playback, gain_from_percent};

use crate::platform;
use player_core::playlists;
use player_core::resume::Resume;
use player_core::search::{CatalogEntry, Field, Query, SearchHistory, SearchIndex};
use player_core::settings::Settings;
use player_core::spectrum::{FFT_SIZE, Spectrum};
use player_core::tags::TrackTags;
use player_core::watch::FolderWatcher;
use slint::{ModelRc, SharedString, Timer, VecModel};

use crate::bookmarks_ui::BookmarkEditor;
use crate::info_ui::EditState;
use crate::media::{Snapshot, TrackMeta};
use crate::platform::MediaSession;
use crate::track_model::TrackModel;
use crate::{AppWindow, in_main_thread};

/// Полос в эквалайзере.
pub(crate) const BANDS: usize = 24;

/// Что подтверждают в окне `ConfirmPanel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    /// Удаление треков `delete_paths` в корзину.
    Delete,
    /// Очистка истории поиска.
    ClearHistory,
}

pub struct App {
    pub ui: AppWindow,

    // Настройки и библиотека.
    pub settings: Settings,
    /// `None` - системе неизвестна папка конфигов, настройки живут до выхода.
    pub settings_path: Option<PathBuf>,
    /// Когда треки появились в библиотеке (`added.toml` в папке данных): по нему сортировка
    /// «Дата добавления».
    pub added_log: AddedLog,
    pub added_path: Option<PathBuf>,
    /// Кэш тегов (`library-cache.toml` в папке данных): список при запуске - сразу из него.
    pub library_cache_path: Option<PathBuf>,
    /// Слежение за папкой с музыкой (идёт всегда, пока она выбрана и доступна); замена или
    /// `None` останавливает прежнее.
    pub watcher: Option<FolderWatcher>,
    /// Растёт при каждом новом скане: результаты прежних сканов отбрасываются.
    pub scan_generation: u64,
    /// Вся библиотека в порядке сортировки.
    pub tracks: Vec<Track>,
    /// Файлы, открытые вне библиотеки (`opened_ui`): номерами идут сразу за `tracks`
    /// (`tracks.len() + i`), в список и поиск не попадают. Трек по номеру - `App::track`.
    pub outside: Vec<Track>,
    /// Треки в списке окна - номера в `tracks`: уровень папки или найденные. В окне над ними
    /// строки папок `folder_rows`, поэтому строка окна = номер в `view` + `folder_rows.len()`.
    pub view: Vec<usize>,
    /// Папки над треками на открытом уровне (`browse`), по строкам окна. В поиске и плейлисте пусто.
    pub folder_rows: Vec<player_core::browse::Folder>,
    pub rows: Rc<TrackModel>,
    /// Что писать вместо пустого списка без поиска: читается библиотека, папка пуста или недоступна.
    pub library_note: SharedString,

    // Поиск.
    pub index: SearchIndex,
    /// По чему отфильтрован список: `None` - главная (папки и треки корня), `Query::Folder` -
    /// уровень папки, остальное - поиск или плейлист.
    pub query: Option<Query>,
    /// Уровень папки, на котором ходят (`browse`; `""` - главная): туда возвращает «назад» из
    /// поиска. `folder_scrolls` - прокрутка уровней выше, по одному на шаг вглубь.
    pub folder: String,
    pub folder_scrolls: Vec<f32>,
    /// Очередь - номера в `tracks`: список, из которого включили трек. По ней «вперёд», «назад»
    /// и переход после конца трека. `queue_query` - каким запросом она отобрана: после скана
    /// и сортировки очередь отбирается заново.
    pub queue: Vec<usize>,
    pub queue_query: Option<Query>,
    /// Очередь - открытые файлы (`opened_ui`), по этим путям; тогда `queue_query` не действует.
    pub queue_files: Option<Vec<PathBuf>>,
    /// Очередь в случайном порядке, пока включено «Перемешать» (`player_ui`).
    pub shuffled: crate::player_ui::Shuffled,
    /// Растёт при каждом новом отборе: список в окне прокручивается к началу.
    pub list_generation: i32,
    /// Докуда был прокручен уровень папки, когда из него ушли в поиск: «назад» возвращает туда.
    pub library_scroll: Option<f32>,
    /// Тема системы тёмная (или портал её не сообщил): по ней тема «как в системе».
    pub system_dark: bool,
    /// Запросы, по которым искали (`search.toml` в папке данных).
    pub history: SearchHistory,
    /// Запросы истории, показанные сейчас в окне поиска: по номеру строки - запрос.
    pub history_rows: Vec<Query>,
    pub history_path: Option<PathBuf>,
    /// Каталог последнего открытого раздела: строится при первом показе после смены библиотеки.
    pub catalog_cache: Option<(Field, Vec<CatalogEntry>)>,
    /// В поле окна поиска стоит текст прежнего запроса, его ещё не правили: вкладки не сужены.
    pub search_untouched: bool,

    // Плейлисты (папка данных).
    pub playlists_dir: Option<PathBuf>,
    /// Плейлисты, показанные сейчас (вкладка «Плейлисты» или окно выбора): по номеру строки - имя.
    pub playlist_rows: Vec<String>,
    /// Треки, которые добавляются в плейлист из окна выбора; `picker_selection` - это выбранные
    /// в режиме выбора: после добавления режим закрывается.
    pub picker_paths: Vec<PathBuf>,
    pub picker_selection: bool,

    // Режим выбора и меню трека.
    pub selecting: bool,
    /// Отмеченные треки - по путям: выбор переживает смену списка и пересканирование.
    pub selected: HashSet<PathBuf>,
    /// Последний отмеченный трек (номер в `tracks`): от него Shift отмечает подряд.
    pub anchor: Option<usize>,
    /// Трек, для которого открыто меню.
    pub menu_path: Option<PathBuf>,
    /// Что ждёт ответа в окне подтверждения.
    pub confirm: Confirm,
    /// Что удалить после подтверждения; `delete_selection` - это выбранные треки.
    pub delete_paths: Vec<PathBuf>,
    pub delete_selection: bool,
    /// Счётчик всплывающих сообщений над футером.
    pub notice_generation: i32,

    // Воспроизведение.
    pub playback: Playback,
    /// Устройства выбранной звуковой системы, как их показали в настройках последний раз.
    pub outputs: Vec<OutputDevice>,
    /// Слежение за основным выходом PulseAudio (только при PulseAudio «по умолчанию»).
    pub default_watch: Option<DefaultWatch>,
    /// Окно закрыли, а музыка играет дальше («Продолжить воспроизведение после закрытия окна»).
    /// Менять через `set_window_hidden`: от него зависит, кто ведёт плеер.
    pub window_hidden: bool,
    /// Шаги движка, пока окно спрятано (`player_ui::wake`); при видимом окне стоит.
    pub engine_timer: Timer,
    /// Номер играющего трека в `tracks` (или за ними - в `outside`); `None`, если его нет.
    pub current: Option<usize>,
    /// Путь играющего трека: по нему трек находится в списке после пересканирования.
    pub current_path: Option<PathBuf>,
    pub duration: Option<Duration>,
    /// Громкость с ползунка, проценты. Без звука ползунок стоит на нуле, а значение хранится здесь.
    pub volume: f32,
    /// Громкость записывается в настройки, когда ползунок секунду не двигали.
    pub volume_timer: Timer,
    /// Эквалайзер - так же, когда полосы перестали двигать (`sound_ui::eq_changed`).
    pub eq_timer: Timer,
    /// Android: ползунок - громкость музыки в системе (`platform::system_volume`), плеер
    /// играет в полную силу; `system_volume_seen` - последнее известное значение системы,
    /// `volume_watch` раз в 300 мс смотрит, не сдвинули ли её кнопками телефона.
    pub system_volume: bool,
    pub system_volume_seen: Option<f32>,
    pub volume_watch: Timer,
    pub muted: bool,
    /// Трек стоит в футере на паузе с этого места, но ещё не открыт: так плеер продолжает
    /// с того же места после перезапуска и не держит звук, пока не нажали «играть».
    pub parked: Option<Duration>,
    /// Трек открывается в фоне (`play_index_at`): пока не открылся, перемотка двигает место,
    /// с которого он заиграет, как у отложенного.
    pub opening: Option<crate::player_ui::Opening>,
    /// Выход звука умирал и открывался заново (`check_output`): с какого раза подряд и когда первый.
    pub output_retries: Option<(Instant, u32)>,
    /// Плеер, приехавший из другого потока (Android, `background`): ждёт первого списка
    /// библиотеки, чтобы найти в нём свой трек.
    pub handover: Option<crate::background::Handover>,
    /// Где запоминается место (`resume.toml`); `None` - система не знает папку данных.
    pub resume_path: Option<PathBuf>,
    /// Место из файла, пока библиотека не прочитана: после первого скана трек встаёт в футер.
    pub resume: Option<Resume>,
    /// Что записано в файл последним: то же самое не пишется снова.
    pub resume_saved: Resume,
    /// Системная панель управления музыкой (MPRIS на Linux): `None` - ещё не запущена.
    pub media: Option<MediaSession>,
    /// Последний снимок, отправленный в панель.
    pub media_sent: Option<Snapshot>,
    /// Трек для MPRIS; `track_serial` растёт с каждой сменой трека.
    pub media_track: Option<Arc<TrackMeta>>,
    pub track_serial: u64,
    /// Главная кнопка стоит на «играть». Звук выключен значком или громкость на нуле - трек
    /// стоит, а кнопка не меняется: звук вернули - трек играет дальше.
    pub want_play: bool,
    pub spectrum: Spectrum,
    pub samples: Vec<f32>,
    pub bars: Rc<VecModel<f32>>,
    /// Растёт при каждой смене трека: запоздавшая обложка прежнего трека не показывается.
    pub cover_generation: Arc<AtomicU64>,
    /// Последнее показанное время (секунды), чтобы не обновлять текст каждый кадр.
    pub shown_time: Option<(u64, Option<u64>)>,

    /// Закладки играющего трека (`.txt` рядом с ним), по времени.
    pub bookmarks: Vec<Bookmark>,
    /// Куски трека по закладкам для полосы перемотки; закладок нет - пусто.
    pub chapters: Vec<Chapter>,
    /// Начала кусков долями трека от 0 до 1: к ним прилипает курсор на полосе перемотки.
    /// Отдельно от `App`: их читает обработчик Slint во время отрисовки.
    pub chapter_starts: Rc<RefCell<Vec<f32>>>,
    /// Кусок, название которого показано под полосой.
    pub shown_chapter: Option<usize>,
    /// Открыт редактор закладок.
    pub bookmark_edit: Option<BookmarkEditor>,

    /// Растёт при каждом открытии окна «О треке»: обложка и теги прежнего трека туда не попадут.
    pub info_generation: u64,
    /// Трек в окне «О треке».
    pub info_path: Option<PathBuf>,
    /// Его теги, как их прочитали: правка пишется поверх них, только если файл с тех пор не менялся.
    pub info_tags: Option<TrackTags>,
    /// Идёт правка тегов в окне «О треке».
    pub edit: Option<EditState>,

    /// Android: после «Разрешить доступ» раз в секунду - не дали ли доступ к файлам
    /// (экран системы ответа не присылает); `access_polls` - сколько раз уже спросили.
    pub access_timer: Timer,
    pub access_polls: u32,
    /// «Выбрать…» ждёт доступа к файлам: дадут - открыть выбор папки.
    pub pick_after_access: bool,
    /// Своё окно выбора папки (Android): что в нём открыто.
    pub folders: crate::folders_ui::FolderBrowser,
    /// Android: когда был первый «Назад» на главном экране (сообщение «Повторите…» видно,
    /// второй «Назад» в это время уводит приложение в фон).
    pub back_pressed_at: Option<std::time::Instant>,
}

impl App {
    pub fn new(ui: AppWindow, settings: Settings, settings_path: Option<PathBuf>) -> Self {
        let rows = Rc::new(TrackModel::new(&ui, |key, cover| {
            in_main_thread(move |app| app.rows.thumb_ready(key, cover));
        }));
        let bars = Rc::new(VecModel::from(vec![0.0; BANDS]));
        ui.set_tracks(ModelRc::from(rows.clone()));
        ui.set_spectrum(ModelRc::from(bars.clone()));
        let system_volume = platform::system_volume();
        let volume = system_volume.unwrap_or_else(|| settings.start_volume());
        ui.set_volume(volume);
        ui.set_tracks_sort(crate::library_ui::sort_to_ui(settings.tracks_sort));

        let added_path = AddedLog::default_path();
        let added_log = added_path.as_deref().map_or_else(AddedLog::default, |path| {
            AddedLog::load(path).unwrap_or_else(|err| {
                eprintln!("Журнал дат добавления не прочитан, начинается заново: {err}");
                AddedLog::default()
            })
        });

        let history_path = SearchHistory::default_path();
        let history = history_path.as_deref().map_or_else(SearchHistory::default, |path| {
            SearchHistory::load(path).unwrap_or_else(|err| {
                eprintln!("История поиска не прочитана, начинается заново: {err}");
                SearchHistory::default()
            })
        });

        ui.set_repeat_mode(crate::player_ui::repeat_to_ui(settings.repeat));
        ui.set_shuffle(settings.shuffle);
        ui.set_keep_playing(settings.keep_playing_on_close);
        let output = crate::sound_ui::chosen_output(&settings);
        ui.set_audio_system(crate::sound_ui::system_to_ui(output.system));
        ui.set_audio_output(output.device.clone().unwrap_or_default().into());

        let mut playback = Playback::default();
        playback.set_gain(output_gain(system_volume.is_some(), volume));
        playback.set_equalizer(settings.eq.active());
        crate::sound_ui::show_eq(&ui, &settings.eq);

        let resume_path = Resume::default_path();
        let resume = load_or_default(resume_path.as_deref(), "Место для продолжения", Resume::load);
        playback.prefer_output(output);

        Self {
            ui,
            settings,
            settings_path,
            added_log,
            added_path,
            library_cache_path: player_core::library_cache::LibraryCache::default_path(),
            watcher: None,
            scan_generation: 0,
            tracks: Vec::new(),
            outside: Vec::new(),
            view: Vec::new(),
            folder_rows: Vec::new(),
            rows,
            library_note: SharedString::new(),
            index: SearchIndex::new(&[]),
            query: None,
            folder: String::new(),
            folder_scrolls: Vec::new(),
            queue: Vec::new(),
            queue_query: None,
            queue_files: None,
            shuffled: crate::player_ui::Shuffled::default(),
            list_generation: 0,
            library_scroll: None,
            system_dark: true,
            history,
            history_rows: Vec::new(),
            history_path,
            catalog_cache: None,
            search_untouched: false,
            playlists_dir: playlists::default_dir(),
            playlist_rows: Vec::new(),
            picker_paths: Vec::new(),
            picker_selection: false,
            selecting: false,
            selected: HashSet::new(),
            anchor: None,
            menu_path: None,
            confirm: Confirm::Delete,
            delete_paths: Vec::new(),
            delete_selection: false,
            notice_generation: 0,
            playback,
            outputs: Vec::new(),
            default_watch: None,
            window_hidden: false,
            engine_timer: Timer::default(),
            current: None,
            current_path: None,
            duration: None,
            volume,
            volume_timer: Timer::default(),
            eq_timer: Timer::default(),
            system_volume: system_volume.is_some(),
            system_volume_seen: system_volume,
            volume_watch: Timer::default(),
            muted: false,
            parked: None,
            opening: None,
            output_retries: None,
            handover: None,
            resume_path,
            resume_saved: resume.clone(),
            resume: Some(resume),
            media: None,
            media_sent: None,
            media_track: None,
            track_serial: 0,
            want_play: false,
            spectrum: Spectrum::new(BANDS),
            samples: vec![0.0; FFT_SIZE],
            bars,
            cover_generation: Arc::default(),
            shown_time: None,
            bookmarks: Vec::new(),
            chapters: Vec::new(),
            chapter_starts: Rc::default(),
            shown_chapter: None,
            bookmark_edit: None,
            info_generation: 0,
            info_path: None,
            info_tags: None,
            edit: None,
            access_timer: Timer::default(),
            access_polls: 0,
            pick_after_access: false,
            folders: Default::default(),
            back_pressed_at: None,
        }
    }
}

/// Усиление плеера при громкости `percent`. Громкость ведёт система (Android) - плеер играет
/// в полную силу, иначе - по ползунку.
pub fn output_gain(system_volume: bool, percent: f32) -> f32 {
    if system_volume { 1.0 } else { gain_from_percent(percent) }
}

/// Читает файл из папки данных. Не прочитался - пусто, с сообщением в консоль.
fn load_or_default<T: Default>(path: Option<&Path>, what: &str, load: impl Fn(&Path) -> io::Result<T>) -> T {
    let Some(path) = path else {
        return T::default();
    };
    load(path).unwrap_or_else(|err| {
        eprintln!("{what}: файл не прочитан, начинается заново ({}): {err}", path.display());
        T::default()
    })
}
