//! Автобэкап в выбранную папку (ядро - `player_core::sync`): переключатель и папка в
//! настройках, проверка раз в 2 с, пока он включён. Своё поменялось (по времени записи файлов,
//! затем по содержимому) - у изменённых разделов новое время, и через пару секунд покоя идёт
//! сверка с папкой; в папке что-то поменялось - тоже. Сверка берёт каждый раздел оттуда, где он
//! изменён позже, применяет взятое сразу в окне и переписывает файл, если в нём не то.

use std::fs;
use std::time::{Duration, SystemTime};

use player_core::backup::{Restored, Sources};
use player_core::sync::{self, Outcome, Part, SyncFile};
use slint::{SharedString, TimerMode};

use crate::app::App;
use crate::i18n::tr;
use crate::{text, with_app};

/// Как часто смотреть на свои файлы и папку автобэкапа.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Последнее, что сделал автобэкап: для строки под папкой.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncEvent {
    /// Файл записан.
    Written(SystemTime),
    /// Принято с устройства с этим именем.
    Applied(String, SystemTime),
    Failed(String),
}

impl App {
    /// Файлы, которые переносятся, - там, где их держит это окно.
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
    /// (попросил пользователь 27.12.2026), без инструкции, как переносить папку.
    pub(crate) fn show_sync(&self) {
        self.ui.set_sync_enabled(self.settings.sync);
        let note = tr(
            "Настройки, избранное, плейлисты, история поиска и прослушивания сохраняются в выбранную папку после каждого изменения, а более новые данные оттуда берутся сюда.",
            "Settings, favorites, playlists, search history and play counts are saved to the chosen folder after every change, and newer data from there is taken here.",
        );
        self.ui.set_sync_note(note.into());
        let now = SystemTime::now();
        let status = match (&self.sync_last, self.settings.sync) {
            (Some(SyncEvent::Failed(error)), _) => error.clone(),
            (_, false) | (None, true) => String::new(),
            (Some(SyncEvent::Written(time)), true) => {
                let when = text::moment_label(*time, now);
                tr(format!("Сохранено: {when}"), format!("Saved: {when}"))
            }
            (Some(SyncEvent::Applied(name, time)), true) => {
                let when = text::moment_label(*time, now);
                tr(format!("Взято из копии «{name}»: {when}"), format!("Taken from the “{name}” copy: {when}"))
            }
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

    /// При запуске, смене папок и переключателя: сверка сразу, дальше раз в 2 с.
    pub(crate) fn restart_sync(&mut self) {
        self.sync_timer.stop();
        self.sync_shared = None;
        self.sync_pending = false;
        self.sync_local_stamps.clear();
        self.sync_remote_stamps.clear();
        // Настройки и состояние 1.0.0 и раньше: папка была `smpx-backups` в папке с музыкой.
        if self.settings.upgrade_sync_dir() {
            self.save_settings();
        }
        if self.sync_state.upgrade(self.settings.music_dir.as_deref()) {
            self.save_sync_state();
        }
        let dir = self.settings.sync_dir.as_deref().map(text::display_path).unwrap_or_default();
        self.ui.set_sync_dir_input(SharedString::from(dir));
        // Без доступа к файлам (Android) папка не читается: ждём его.
        if self.settings.sync && self.settings.sync_dir.is_some() && crate::platform::file_access() {
            self.sync_check_folder();
            self.sync_timer.start(TimerMode::Repeated, CHECK_EVERY, || {
                with_app(App::sync_tick);
            });
        }
        self.show_sync();
    }

    /// Сверка с папкой: при запуске, после своих изменений и когда в папке что-то поменялось.
    /// Взятое - в свои файлы и в окно, итог - в файл, копии спора и прежние файлы - прочь.
    fn sync_check_folder(&mut self) {
        let Some(dir) = self.settings.sync_dir.clone() else {
            return;
        };
        let music = self.settings.music_dir.clone();
        self.sync_remote_stamps = sync::stamps(&dir);
        let folder = match sync::scan(&dir) {
            Ok(folder) => folder,
            Err(err) => return self.sync_failed(&err),
        };
        if folder.unreadable {
            // Писать поверх нельзя: затрётся то, что не прочиталось. Попробовать ещё раз,
            // когда файл поменяется.
            let error = tr("файл автобэкапа не читается", "the auto backup file cannot be read");
            return self.sync_failed(&error);
        }
        self.sync_local_stamps = self.own_file_times();
        let local = match sync::collect(&self.sync_sources(), music.as_deref()) {
            Ok(local) => local,
            Err(err) => return self.sync_failed(&err),
        };
        let now = sync::millis(SystemTime::now());
        let mine = self.sync_state.local_stamps(&dir, &local, self.sync_shared.as_ref(), &folder, now);
        let outcome = sync::reconcile(&local, mine, &folder, now);
        if !outcome.taken.is_empty()
            && let Err(err) = self.sync_take(&outcome)
        {
            return self.sync_failed(&err);
        }
        if outcome.write {
            let file = SyncFile::new(&self.sync_state, outcome.stamps, outcome.shared.clone());
            if let Err(err) = sync::write(&file, &dir.join(sync::FILE_NAME)) {
                return self.sync_failed(&err);
            }
            if let Err(err) = sync::remove_files(&folder.leftovers()) {
                eprintln!("Автобэкап: копии спора и прежние файлы не удалены: {err}");
            }
        }
        self.sync_state.remember(&dir, outcome.stamps);
        self.save_sync_state();
        self.sync_pending = false;
        // Своё - как оно легло на диск: с ним сравниваются следующие изменения.
        self.sync_local_stamps = self.own_file_times();
        self.sync_shared = match sync::collect(&self.sync_sources(), music.as_deref()) {
            Ok(shared) => Some(shared),
            Err(err) => return self.sync_failed(&err),
        };
        self.sync_remote_stamps = sync::stamps(&dir);
        let at = SystemTime::now();
        match outcome.from {
            Some(name) => {
                eprintln!("Автобэкап: взято с «{name}»: {:?}", outcome.taken);
                self.sync_last = Some(SyncEvent::Applied(name, at));
            }
            None if outcome.write => self.sync_last = Some(SyncEvent::Written(at)),
            // Ничего не поменялось: прежняя ошибка ушла, событие - прежнее.
            None if matches!(self.sync_last, Some(SyncEvent::Failed(_))) => self.sync_last = None,
            None => {}
        }
        self.show_sync();
    }

    /// Раз в 2 с: поменялось ли что-то в папке, поменялось ли своё.
    pub fn sync_tick(&mut self) {
        let Some(dir) = self.settings.sync_dir.clone() else {
            return;
        };
        // Сверки ещё не было (или она не удалась) или в папке что-то поменялось - сверка.
        let Some(known) = &self.sync_shared else {
            return self.sync_check_folder();
        };
        if sync::stamps(&dir) != self.sync_remote_stamps {
            return self.sync_check_folder();
        }
        let times = self.own_file_times();
        if times != self.sync_local_stamps {
            self.sync_local_stamps = times;
            let local = match sync::collect(&self.sync_sources(), self.settings.music_dir.as_deref()) {
                Ok(local) => local,
                Err(err) => return self.sync_failed(&err),
            };
            let parts = local.changed_parts(known);
            if !parts.is_empty() {
                // Своё поменялось: время разделов запоминается сразу (по нему решается, чьё
                // новее), а сверка с записью - когда пару секунд ничего не меняется.
                self.sync_state.touch(&parts, sync::millis(SystemTime::now()));
                self.save_sync_state();
                self.sync_shared = Some(local);
                self.sync_pending = true;
                return;
            }
        }
        if self.sync_pending {
            self.sync_check_folder();
        }
    }

    /// Взятые разделы - в свои файлы, затем в окно.
    fn sync_take(&mut self, outcome: &Outcome) -> std::io::Result<()> {
        let music = self.settings.music_dir.clone();
        sync::apply(&outcome.shared, &outcome.taken, &self.sync_sources(), music.as_deref())?;
        let taken = |part| outcome.taken.contains(&part);
        let restored = Restored {
            settings: taken(Part::Settings).then(|| self.settings.with_shared(&outcome.shared.settings)),
            search_history: taken(Part::SearchHistory),
            favorites: taken(Part::Favorites),
            plays: taken(Part::Plays),
            added: false,
            resume: false,
            playlists: if taken(Part::Playlists) { outcome.shared.playlists.len() } else { 0 },
        };
        self.apply_restored(&restored);
        Ok(())
    }

    /// Ошибка - под переключатель; на следующем тике сверка с папкой начнётся заново.
    fn sync_failed(&mut self, err: &dyn std::fmt::Display) {
        let event = SyncEvent::Failed(tr(format!("Автобэкап не удался: {err}"), format!("Auto backup failed: {err}")));
        if self.sync_last.as_ref() != Some(&event) {
            eprintln!("Автобэкап: {err}");
        }
        self.sync_last = Some(event);
        self.sync_shared = None;
        self.show_sync();
    }

    fn save_sync_state(&self) {
        if let Some(path) = &self.sync_state_path
            && let Err(err) = self.sync_state.save(path)
        {
            eprintln!("Состояние автобэкапа не записано: {err}");
        }
    }
}
