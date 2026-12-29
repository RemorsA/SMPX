//! Папка с музыкой, скан библиотеки и слежение за изменениями.

use std::io;
use std::thread;
use std::time::{Duration, SystemTime};

use player_core::backup;
use player_core::library::{self, SortOrder, Track};
use player_core::library_cache::LibraryCache;
use player_core::watch::{self, FolderWatcher};
use slint::SharedString;

use crate::app::App;
use crate::i18n::tr;
use crate::platform::{self, dialogs};
use crate::{SortBy, SortChoice, in_main_thread, text, with_app};

/// Сколько раз (раз в секунду) спрашивать, дали ли доступ к файлам: 10 минут.
const ACCESS_POLLS: u32 = 600;

impl App {
    /// Папка из поля ввода или из системного диалога.
    pub fn set_music_dir(&mut self, input: &str) {
        let input = input.trim();
        let path = text::expand_tilde(input);
        let error = if input.is_empty() {
            Some(tr("Укажи папку с музыкой", "Choose the music folder").to_owned())
        } else if !path.is_absolute() {
            Some(tr("Нужен полный путь: начинается с / или ~", "Use a full path: it starts with / or ~").to_owned())
        } else if !path.is_dir() {
            Some(tr(format!("Папка не найдена: {input}"), format!("Folder not found: {input}")))
        } else {
            None
        };
        if let Some(error) = error {
            self.ui.set_settings_error(error.into());
            return;
        }

        self.ui.set_settings_error(SharedString::new());
        // Папку выбирают впервые (свежая установка): в ней может лежать копия прежней установки.
        let first = self.settings.music_dir.is_none();
        self.settings.music_dir = Some(path);
        self.save_settings();
        self.apply_library();
        if first {
            self.offer_found_backup();
        }
    }

    /// Системный диалог выбора папки (на Linux - через XDG-портал). Блокирует, поэтому в отдельном потоке.
    /// Своё окно выбора (Android, `folders_ui`) - вместо него.
    /// Нет доступа к файлам (Android) - сначала просит его, папка выбирается, когда дадут.
    pub fn pick_folder(&mut self) {
        if !self.check_file_access() {
            self.pick_after_access = true;
            self.request_file_access();
            return;
        }
        if dialogs::OWN_FOLDER_PICKER {
            self.open_folder_picker();
            return;
        }
        self.ui.set_picking_folder(true);
        let start = self.settings.music_dir.clone();
        thread::spawn(move || {
            let picked = dialogs::pick_folder(tr("Папка с музыкой", "Music folder"), start.as_deref());
            in_main_thread(move |app| {
                app.ui.set_picking_folder(false);
                if let Some(dir) = picked {
                    // Дальше тот же путь, что у ручного ввода: проверка, сохранение, скан.
                    app.set_music_dir(&dir.to_string_lossy());
                }
            });
        });
    }

    /// Есть ли доступ к файлам с музыкой (на Android - «Доступ ко всем файлам»). Нет - окно
    /// просит его вместо списка (`needs-file-access`).
    pub fn check_file_access(&mut self) -> bool {
        let granted = platform::file_access();
        self.ui.set_needs_file_access(!granted);
        granted
    }

    /// Кнопка «Разрешить доступ»: экран системы, затем раз в секунду - не дали ли доступ.
    pub fn request_file_access(&mut self) {
        if !platform::request_file_access() {
            self.pick_after_access = false;
            self.notify(tr("Не открылись настройки доступа к файлам", "Could not open the file access settings"));
            return;
        }
        self.access_polls = 0;
        self.access_timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), || {
            with_app(App::poll_file_access);
        });
    }

    fn poll_file_access(&mut self) {
        self.access_polls += 1;
        if platform::file_access() {
            self.access_timer.stop();
            self.apply_library();
            if std::mem::take(&mut self.pick_after_access) {
                self.pick_folder();
            }
        } else if self.access_polls >= ACCESS_POLLS {
            self.access_timer.stop();
            self.pick_after_access = false;
        }
    }

    pub fn set_watch(&mut self, enabled: bool) {
        self.ui.set_settings_error(SharedString::new());
        self.settings.watch_music_dir = enabled;
        self.save_settings();
        self.restart_watcher();
    }

    /// «Плейлисты по папкам»: вкладка «Плейлисты» перестраивается сразу.
    pub fn set_folder_lists(&mut self, on: bool) {
        self.ui.set_settings_error(SharedString::new());
        self.settings.folder_playlists = on;
        self.save_settings();
        let filter = self.search_filter();
        self.show_playlists(&filter);
    }

    pub(crate) fn save_settings(&self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(err) = self.settings.save(path) {
            self.ui.set_settings_error(tr(format!("Настройки не сохранены: {err}"), format!("Settings not saved: {err}")).into());
        }
    }

    fn save_added_log(&self) {
        let Some(path) = &self.added_path else {
            return;
        };
        if let Err(err) = self.added_log.save(path) {
            let error = tr(format!("Даты добавления не сохранены: {err}"), format!("Dates added were not saved: {err}"));
            self.ui.set_settings_error(error.into());
        }
    }

    /// Показывает текущую папку, сканирует её и запускает слежение по настройкам.
    /// Папка не выбрана или нет доступа к файлам - ничего не сканируется: скан без доступа
    /// нашёл бы ноль треков.
    pub fn apply_library(&mut self) {
        let access = self.check_file_access();
        self.ui.set_watch_enabled(self.settings.watch_music_dir);
        self.ui.set_folder_lists_enabled(self.settings.folder_playlists);
        // Другая папка - другая библиотека: поиск и очередь с начала.
        self.tracks.clear();
        self.query = None;
        self.queue_query = None;
        self.library_note = tr("Чтение библиотеки…", "Reading the library…").into();
        self.library_changed();
        self.show_query();

        let Some(dir) = &self.settings.music_dir else {
            // Библиотеки не будет: приехавшему плееру не найти свой трек, звук останавливается.
            self.handover = None;
            self.scan_generation += 1;
            self.watcher = None;
            self.ui.set_scanning(false);
            self.ui.set_library_status(SharedString::new());
            self.ui.set_has_music_dir(false);
            self.ui.set_music_dir_input(SharedString::new());
            self.restart_sync();
            return;
        };
        self.ui.set_has_music_dir(true);
        self.ui.set_music_dir_input(text::display_path(dir).into());
        if !access {
            self.handover = None;
            self.scan_generation += 1;
            self.watcher = None;
            self.ui.set_scanning(false);
            self.restart_sync();
            return;
        }
        self.restart_watcher();
        self.rescan();
        // Синхронизация - в папке с музыкой: другая папка - другой файл.
        self.restart_sync();
    }

    /// Сканирует папку в фоне. Пока идёт скан, в окне остаётся прежний список; списка ещё нет
    /// (запуск, другая папка) - сразу показываются треки из кэша тегов, скан их потом сверяет.
    /// Теги перечитываются только у файлов, сменившихся после кэша.
    /// Вызывается при смене папки, по слежению и кнопкой синхронизации в настройках.
    pub fn rescan(&mut self) {
        let Some(dir) = self.settings.music_dir.clone() else {
            return;
        };
        self.scan_generation += 1;
        let generation = self.scan_generation;
        self.ui.set_scanning(true);
        self.ui.set_library_status(tr("Поиск треков…", "Looking for tracks…").into());
        let cache_path = self.library_cache_path.clone();
        let preview = self.tracks.is_empty();

        thread::spawn(move || {
            let cache = cache_path.as_deref().map(|path| LibraryCache::load(path, &dir)).unwrap_or_default();
            if preview && !cache.is_empty() {
                let tracks = cache.tracks();
                in_main_thread(move |app| app.scan_preview(generation, tracks));
            }
            let result = library::scan_with_cache(&dir, &cache, |done, total| {
                in_main_thread(move |app| app.scan_progress(generation, done, total));
            });
            let result = result.map(|(tracks, fresh)| {
                if let Some(path) = cache_path.as_deref().filter(|_| fresh != cache)
                    && let Err(err) = fresh.save(path)
                {
                    eprintln!("Кэш тегов не записан: {err}");
                }
                tracks
            });
            in_main_thread(move |app| app.scan_finished(generation, result));
        });
    }

    /// Треки из кэша тегов до конца скана: список виден сразу, скан идёт дальше.
    fn scan_preview(&mut self, generation: u64, tracks: Vec<Track>) {
        if generation != self.scan_generation || !self.tracks.is_empty() {
            return;
        }
        self.show_tracks(tracks);
    }

    fn scan_progress(&mut self, generation: u64, done: usize, total: usize) {
        if generation == self.scan_generation && done < total {
            self.ui.set_library_status(tr(format!("Чтение тегов: {done} из {total}"), format!("Reading tags: {done} of {total}")).into());
        }
    }

    fn scan_finished(&mut self, generation: u64, result: io::Result<Vec<Track>>) {
        if generation != self.scan_generation {
            return;
        }
        self.ui.set_scanning(false);
        match result {
            Ok(tracks) => self.show_tracks(tracks),
            Err(err) => {
                self.handover = None;
                self.ui.set_library_status(tr("Папка недоступна", "Folder unavailable").into());
                self.library_note = tr(format!("Папка недоступна: {err}"), format!("Folder unavailable: {err}")).into();
                self.tracks.clear();
                self.library_changed();
                self.reload_bookmarks();
            }
        }
    }

    /// Новый список библиотеки в окно: даты добавления, прослушивания, порядок. Список тот же,
    /// что уже показан (скан подтвердил кэш, слежение ничего не нашло), - окно не трогается.
    fn show_tracks(&mut self, mut tracks: Vec<Track>) {
        if self.added_log.stamp(&mut tracks, SystemTime::now()) {
            self.save_added_log();
        }
        self.play_stats.stamp(&mut tracks);
        if self.settings.tracks_sort != SortOrder::default() {
            library::sort_tracks(&mut tracks, self.settings.tracks_sort);
        }
        self.ui.set_library_status(text::tracks_label(tracks.len()).into());
        self.library_note = tr("В папке нет треков", "No tracks in the folder").into();
        if !tracks.is_empty() && tracks == self.tracks {
            return;
        }
        self.tracks = tracks;
        self.library_changed();
        self.reload_bookmarks();
        self.restore_place();
    }

    /// Играющий трек мог сменить место в списке или пропасть из папки.
    pub(crate) fn find_current(&mut self) {
        let current = self.current_path.as_ref().and_then(|path| {
            self.tracks.iter().position(|track| &track.path == path)
        });
        self.set_current(current);
    }

    /// Выбрали порядок в окне «Сортировка»: пересортировать открытый список и запомнить.
    pub fn set_sort(&mut self, choice: SortChoice) {
        self.sort_current_list(sort_from_ui(choice));
    }

    /// Запускает слежение заново по настройкам. Изменения в папке - новый скан.
    pub(crate) fn restart_watcher(&mut self) {
        self.watcher = None;
        let Some(dir) = &self.settings.music_dir else {
            return;
        };
        if !self.settings.watch_music_dir {
            return;
        }
        // Копии и файлы синхронизации в папке с музыкой - не повод пересканировать библиотеку.
        let copies = backup::default_dir(Some(dir));
        match FolderWatcher::start(dir, watch::DEBOUNCE, copies, || in_main_thread(App::rescan)) {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(err) => {
                let error = tr(format!("Слежение не запущено: {err}"), format!("Watching did not start: {err}"));
                self.ui.set_settings_error(error.into());
            }
        }
    }

    /// Играющий трек (номер в `tracks`) и его строка в списке; найденные без него - никакая.
    pub fn set_current(&mut self, index: Option<usize>) {
        self.current = index.filter(|&index| index < self.tracks.len());
        let shown = self
            .current
            .and_then(|current| self.view.iter().position(|&index| index == current))
            .and_then(|row| i32::try_from(row).ok())
            .unwrap_or(-1);
        self.ui.set_current_index(shown);
    }
}

pub fn sort_to_ui(order: SortOrder) -> SortChoice {
    let by = match order.by {
        library::SortBy::Artist => SortBy::Artist,
        library::SortBy::Title => SortBy::Title,
        library::SortBy::Album => SortBy::Album,
        library::SortBy::Duration => SortBy::Duration,
        library::SortBy::Added => SortBy::Added,
        library::SortBy::TrackNumber => SortBy::TrackNumber,
        library::SortBy::Natural => SortBy::Natural,
    };
    SortChoice { by, descending: order.descending }
}

fn sort_from_ui(choice: SortChoice) -> SortOrder {
    let by = match choice.by {
        SortBy::Artist => library::SortBy::Artist,
        SortBy::Title => library::SortBy::Title,
        SortBy::Album => library::SortBy::Album,
        SortBy::Duration => library::SortBy::Duration,
        SortBy::Added => library::SortBy::Added,
        SortBy::TrackNumber => library::SortBy::TrackNumber,
        SortBy::Natural => library::SortBy::Natural,
    };
    SortOrder { by, descending: choice.descending }
}
