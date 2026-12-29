//! Автобэкап в выбранную папку (ядро - `player_core::sync`): переключатель и папка в
//! настройках, проверка раз в 2 с, пока он включён. Своё поменялось (по времени записи файлов,
//! затем по содержимому) - копия переписывается. Из папки ничего не берётся: восстановление -
//! только «Импортом» (`backup_ui`). Чужую копию в папке (другое устройство, прежняя установка,
//! нечитаемый файл) окно без вопроса не перезаписывает: «Перезаписать» или «Выбрать другую
//! папку», закрыли - автобэкап выключается.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use player_core::backup::Sources;
use player_core::sync::{self, Existing, Shared, SyncFile};
use slint::{SharedString, TimerMode};

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::{text, with_app};

/// Как часто смотреть на свои файлы.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Последнее, что сделал автобэкап: для строки под папкой.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncEvent {
    /// Файл записан.
    Written(SystemTime),
    Failed(String),
}

impl App {
    /// Файлы, которые идут в копию, - там, где их держит это окно.
    pub(crate) fn sync_sources(&self) -> Sources {
        Sources {
            settings: self.settings_path.clone(),
            search_history: self.history_path.clone(),
            favorites: self.favorites_path.clone(),
            plays: self.plays_path.clone(),
            added: None,
            resume: None,
            playlists: self.playlists_dir.clone(),
        }
    }

    /// Время записи своих файлов: изменилось - стоит перечитать.
    fn own_file_times(&self) -> Vec<Option<SystemTime>> {
        let sources = self.sync_sources();
        [sources.settings, sources.search_history, sources.favorites, sources.plays, sources.playlists]
            .iter()
            .map(|path| path.as_ref().and_then(|path| fs::metadata(path).and_then(|meta| meta.modified()).ok()))
            .collect()
    }

    /// Переключатель, описание и последнее событие. Описание - только что делает функция
    /// (попросил пользователь 27.12.2026), без инструкции.
    pub(crate) fn show_sync(&self) {
        self.ui.set_sync_enabled(self.settings.sync);
        let note = tr(
            "Настройки, избранное, плейлисты, история поиска и прослушивания сохраняются в выбранную папку после каждого изменения.",
            "Settings, favorites, playlists, search history and play counts are saved to the chosen folder after every change.",
        );
        self.ui.set_sync_note(note.into());
        let status = match (&self.sync_last, self.settings.sync) {
            (Some(SyncEvent::Failed(error)), _) => error.clone(),
            (Some(SyncEvent::Written(time)), true) => {
                let when = text::moment_label(*time, SystemTime::now());
                tr(format!("Сохранено: {when}"), format!("Saved: {when}"))
            }
            (_, false) | (None, true) => String::new(),
        };
        self.ui.set_sync_status(status.into());
    }

    /// Переключатель в настройках. Папки ещё нет - сначала её выбор: выберут - автобэкап
    /// включится, закроют - переключатель вернётся (`picked`).
    pub fn sync_toggled(&mut self, on: bool) {
        self.sync_last = None;
        if on && self.settings.sync_dir.is_none() {
            self.pick(crate::folders_ui::PickFor::SyncDir);
            return;
        }
        self.settings.sync = on;
        self.save_settings();
        self.restart_sync();
    }

    /// Папка автобэкапа из окна выбора или из поля (Enter): автобэкап в неё сразу включается.
    pub fn set_sync_dir(&mut self, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return self.restart_sync();
        }
        let path = text::expand_tilde(input);
        if !path.is_dir() {
            let error = tr(format!("Папка не найдена: {}", path.display()), format!("Folder not found: {}", path.display()));
            self.sync_last = Some(SyncEvent::Failed(error));
            return self.show_sync();
        }
        self.sync_last = None;
        self.settings.sync_dir = Some(path);
        self.settings.sync = true;
        self.save_settings();
        // Слежение за папкой с музыкой пропускает папку автобэкапа: она могла поменяться.
        self.restart_watcher();
        self.restart_sync();
    }

    /// При запуске, смене папок и переключателя: проверка сразу, дальше раз в 2 с.
    pub(crate) fn restart_sync(&mut self) {
        self.sync_timer.stop();
        self.sync_shared = None;
        self.sync_times.clear();
        // Настройки 1.0.0 и раньше: автобэкап без папки (была `smpx-backups` в папке с музыкой).
        if self.settings.drop_sync_without_dir() {
            self.save_settings();
        }
        let dir = self.settings.sync_dir.as_deref().map(text::display_path).unwrap_or_default();
        self.ui.set_sync_dir_input(SharedString::from(dir));
        // Без доступа к файлам (Android) в папку не записать: ждём его.
        if self.settings.sync && self.settings.sync_dir.is_some() && crate::platform::file_access() {
            self.start_sync_timer();
            self.sync_tick();
        }
        self.show_sync();
    }

    /// Раз в 2 с: поменялось своё - копия переписывается. Первая проверка после запуска
    /// сравнивает с тем, что уже лежит в файле: то же - файл не трогается.
    pub fn sync_tick(&mut self) {
        let Some(dir) = self.settings.sync_dir.clone() else {
            return;
        };
        let times = self.own_file_times();
        if self.sync_shared.is_some() && times == self.sync_times {
            return;
        }
        self.sync_times = times;
        let local = match sync::collect(&self.sync_sources(), self.settings.music_dir.as_deref()) {
            Ok(local) => local,
            Err(err) => return self.sync_failed(&err),
        };
        if self.sync_shared.as_ref() == Some(&local) {
            return;
        }
        match sync::existing(&dir, &self.sync_state.device) {
            Existing::Own(file) if file.shared == local => {
                // Уже записано (прошлый запуск): переписывать незачем.
                self.sync_shared = Some(local);
                if matches!(self.sync_last, Some(SyncEvent::Failed(_))) {
                    self.sync_last = None;
                    self.show_sync();
                }
            }
            Existing::Absent | Existing::Own(_) => self.sync_write(&dir, local),
            Existing::Other(_) => self.ask_overwrite(),
        }
    }

    /// Копия - в файл автобэкапа.
    fn sync_write(&mut self, dir: &Path, local: Shared) {
        let now = SystemTime::now();
        let file = SyncFile::new(&self.sync_state, now, local);
        if let Err(err) = sync::write(&file, &dir.join(sync::FILE_NAME)) {
            return self.sync_failed(&err);
        }
        self.sync_shared = Some(file.shared);
        self.sync_last = Some(SyncEvent::Written(now));
        self.show_sync();
    }

    /// В папке чужая копия: автобэкап стоит, пока не ответят. Открыто другое подтверждение -
    /// спросим на следующей проверке.
    fn ask_overwrite(&mut self) {
        if self.ui.get_confirm_open() {
            self.sync_times.clear();
            return;
        }
        self.sync_timer.stop();
        self.sync_shared = None;
        self.sync_last = None;
        // Закроют окно, ничего не выбрав, - автобэкап так и останется выключенным.
        self.settings.sync = false;
        self.save_settings();
        self.show_sync();
        let message = tr(
            "В папке уже есть резервная копия другого устройства или прежней установки. Она заменится копией с этого устройства.",
            "The folder already has a backup from another device or an earlier install. It will be replaced with this device's backup.",
        );
        self.ask(
            Confirm::Overwrite,
            tr("Перезаписать копию?", "Overwrite the backup?"),
            message,
            tr("Перезаписать", "Overwrite"),
            Some(tr("Другая папка", "Other folder")),
        );
    }

    /// «Перезаписать»: чужая копия заменяется своей, автобэкап снова идёт.
    pub(crate) fn sync_overwrite(&mut self) {
        self.ui.set_confirm_open(false);
        let Some(dir) = self.settings.sync_dir.clone() else {
            return;
        };
        self.settings.sync = true;
        self.save_settings();
        self.start_sync_timer();
        self.sync_times = self.own_file_times();
        match sync::collect(&self.sync_sources(), self.settings.music_dir.as_deref()) {
            Ok(local) => self.sync_write(&dir, local),
            Err(err) => self.sync_failed(&err),
        }
    }

    fn start_sync_timer(&self) {
        self.sync_timer.start(TimerMode::Repeated, CHECK_EVERY, || {
            with_app(App::sync_tick);
        });
    }

    /// Ошибка - под переключатель; на следующей проверке копия пишется заново.
    fn sync_failed(&mut self, err: &dyn std::fmt::Display) {
        let event = SyncEvent::Failed(tr(format!("Автобэкап не удался: {err}"), format!("Auto backup failed: {err}")));
        if self.sync_last.as_ref() != Some(&event) {
            eprintln!("Автобэкап: {err}");
        }
        self.sync_last = Some(event);
        self.sync_shared = None;
        self.sync_times.clear();
        self.show_sync();
    }
}
