//! Синхронизация через папку с музыкой (ядро - `player_core::sync`): переключатель в настройках,
//! проверка раз в 2 с, пока он включён. Своё поменялось (по времени записи файлов, затем по
//! содержимому) - через пару секунд покоя пишется свой файл; у другого устройства файл с более
//! поздними изменениями - его состояние применяется целиком и сразу в окне.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use player_core::backup::{Restored, Sources};
use player_core::sync::{self, SyncFile};
use slint::TimerMode;

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::{text, with_app};

/// Как часто смотреть на свои файлы и папку синхронизации.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Последнее, что сделала синхронизация: для строки под переключателем.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncEvent {
    /// Свой файл записан.
    Written(SystemTime),
    /// Принято с устройства с этим именем.
    Applied(String, SystemTime),
    Failed(String),
}

impl App {
    /// Файлы, которые переносятся, - там, где их держит это окно.
    fn sync_sources(&self) -> Sources {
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

    fn own_sync_file(&self) -> Option<PathBuf> {
        sync::dir(self.settings.music_dir.as_deref()).map(|dir| dir.join(sync::file_name(&self.sync_state.device)))
    }

    /// Время записи своих файлов: изменилось - стоит перечитать.
    fn local_stamps(&self) -> Vec<Option<SystemTime>> {
        let sources = self.sync_sources();
        [sources.settings, sources.search_history, sources.favorites, sources.plays, sources.playlists]
            .iter()
            .map(|path| path.as_ref().and_then(|path| fs::metadata(path).and_then(|meta| meta.modified()).ok()))
            .collect()
    }

    /// Описание и последнее событие под переключателем. Описание - только что делает функция
    /// (попросил пользователь 27.12.2026), без инструкции, как переносить папку.
    pub(crate) fn show_sync(&self) {
        self.ui.set_sync_enabled(self.settings.sync);
        let what = tr(
            "Настройки, избранное, плейлисты, история поиска и прослушивания сами сохраняются в папку с музыкой. После переустановки плеер возьмёт их оттуда, а копия в папке новее здешних данных заменит их.",
            "Settings, favorites, playlists, search history and play counts are saved to the music folder automatically. After a reinstall the player takes them from there, and a copy in the folder newer than the data here replaces it.",
        );
        let note = match self.own_sync_file() {
            Some(_) => what.to_owned(),
            None => format!("{what} {}", tr("Сначала выберите папку с музыкой.", "Choose the music folder first.")),
        };
        self.ui.set_sync_note(note.into());
        let now = SystemTime::now();
        let status = match (&self.sync_last, self.settings.sync) {
            (_, false) | (None, true) => String::new(),
            (Some(SyncEvent::Written(time)), true) => {
                let when = text::moment_label(*time, now);
                tr(format!("Сохранено: {when}"), format!("Saved: {when}"))
            }
            (Some(SyncEvent::Applied(name, time)), true) => {
                let when = text::moment_label(*time, now);
                tr(format!("Взято из копии «{name}»: {when}"), format!("Taken from the “{name}” copy: {when}"))
            }
            (Some(SyncEvent::Failed(error)), true) => error.clone(),
        };
        self.ui.set_sync_status(status.into());
    }

    /// Переключатель в настройках.
    pub fn sync_toggled(&mut self, on: bool) {
        self.settings.sync = on;
        self.save_settings();
        self.restart_sync();
    }

    /// При запуске, смене папки с музыкой и переключателя: сверка сразу, дальше раз в 2 с.
    pub(crate) fn restart_sync(&mut self) {
        self.sync_timer.stop();
        self.sync_shared = None;
        self.sync_pending = false;
        self.sync_local_stamps.clear();
        self.sync_remote_stamps.clear();
        // Без доступа к файлам (Android) папка с музыкой не читается: ждём его.
        if self.settings.sync && self.settings.music_dir.is_some() && crate::platform::file_access() {
            self.sync_start();
            self.sync_timer.start(TimerMode::Repeated, CHECK_EVERY, || {
                with_app(App::sync_tick);
            });
        }
        self.show_sync();
    }

    fn sync_start(&mut self) {
        let (Some(dir), Some(music)) = (sync::dir(self.settings.music_dir.as_deref()), self.settings.music_dir.clone()) else {
            return;
        };
        self.sync_remote_stamps = sync::others(&dir, &self.sync_state.device);
        // Своего ещё не было (новое устройство) или у другого новее - берётся его.
        let newest = sync::newest_other(&dir, &self.sync_state.device);
        if let Some(other) = newest.filter(|other| self.sync_state.changed == 0 || other.changed > self.sync_state.changed) {
            self.sync_apply(other);
            return;
        }
        self.sync_local_stamps = self.local_stamps();
        let shared = match sync::collect(&self.sync_sources(), &music) {
            Ok(shared) => shared,
            Err(err) => return self.sync_failed(&err),
        };
        // Свой файл не тот, что здесь (меняли, пока синхронизация была выключена, или его нет) -
        // записать заново.
        let own = self.own_sync_file().and_then(|path| sync::read(&path));
        let changed = own.is_none_or(|own| own.shared != shared);
        self.sync_shared = Some(shared);
        if changed {
            self.sync_publish(sync::millis(SystemTime::now()));
        }
    }

    /// Раз в 2 с: пришло ли новое от других, поменялось ли своё.
    pub fn sync_tick(&mut self) {
        let (Some(dir), Some(music)) = (sync::dir(self.settings.music_dir.as_deref()), self.settings.music_dir.clone()) else {
            return;
        };
        let remote = sync::others(&dir, &self.sync_state.device);
        if remote != self.sync_remote_stamps {
            self.sync_remote_stamps = remote;
            if let Some(other) = sync::newest_other(&dir, &self.sync_state.device)
                && other.changed > self.sync_state.changed
            {
                self.sync_apply(other);
                return;
            }
        }
        let stamps = self.local_stamps();
        if stamps != self.sync_local_stamps {
            self.sync_local_stamps = stamps;
            match sync::collect(&self.sync_sources(), &music) {
                Ok(shared) if self.sync_shared.as_ref() != Some(&shared) => {
                    // Своё поменялось: момент запоминается сразу (по нему решается, чьё новее),
                    // а файл пишется, когда пару секунд ничего не меняется.
                    self.sync_shared = Some(shared);
                    self.sync_state.changed = sync::millis(SystemTime::now());
                    self.save_sync_state();
                    self.sync_pending = true;
                    return;
                }
                Ok(_) => {}
                Err(err) => return self.sync_failed(&err),
            }
        }
        if self.sync_pending {
            self.sync_pending = false;
            self.sync_publish(self.sync_state.changed);
        }
    }

    /// Пишет свой файл: то, что здесь, на момент `changed`.
    fn sync_publish(&mut self, changed: u64) {
        let (Some(path), Some(shared)) = (self.own_sync_file(), self.sync_shared.clone()) else {
            return;
        };
        self.sync_state.changed = changed;
        self.save_sync_state();
        match sync::write(&SyncFile::new(&self.sync_state, changed, shared), &path) {
            Ok(()) => {
                self.sync_last = Some(SyncEvent::Written(SystemTime::now()));
                self.show_sync();
            }
            Err(err) => self.sync_failed(&err),
        }
    }

    /// Состояние другого устройства - сюда целиком: файлы, затем окно; свой файл - тем же,
    /// с тем же моментом (так другие не примут его за новое).
    fn sync_apply(&mut self, other: SyncFile) {
        let Some(music) = self.settings.music_dir.clone() else {
            return;
        };
        if let Err(err) = sync::apply(&other.shared, &self.sync_sources(), &music) {
            return self.sync_failed(&err);
        }
        let settings = self.settings.with_shared(&other.shared.settings);
        let restored = Restored {
            settings: Some(settings),
            search_history: true,
            favorites: true,
            plays: true,
            added: false,
            resume: false,
            playlists: other.shared.playlists.len(),
        };
        self.apply_restored(&restored);
        eprintln!("Синхронизация: приняты изменения с «{}»", other.name);
        self.sync_last = Some(SyncEvent::Applied(other.name.clone(), SystemTime::now()));
        // Что легло на диск, то и своё; время записи - после всех записей окна.
        self.sync_local_stamps = self.local_stamps();
        self.sync_shared = sync::collect(&self.sync_sources(), &music).ok();
        self.sync_pending = false;
        self.sync_publish(other.changed);
    }

    fn sync_failed(&mut self, err: &dyn std::fmt::Display) {
        eprintln!("Синхронизация: {err}");
        self.sync_last = Some(SyncEvent::Failed(tr(format!("Автобэкап не удался: {err}"), format!("Auto backup failed: {err}"))));
        self.show_sync();
    }

    fn save_sync_state(&self) {
        if let Some(path) = &self.sync_state_path
            && let Err(err) = self.sync_state.save(path)
        {
            eprintln!("Состояние синхронизации не записано: {err}");
        }
    }

    /// В папке с музыкой нашёлся файл другого устройства, а синхронизация выключена: спросить.
    pub(crate) fn offer_sync(&mut self, other: SyncFile) {
        let when = text::moment_label(sync::from_millis(other.changed), SystemTime::now());
        self.ui.set_confirm_title(tr("Восстановить из автобэкапа?", "Restore from the auto backup?").into());
        let message = tr(
            format!("В папке с музыкой есть автобэкап с «{}» ({when}): настройки, история поиска, избранное, плейлисты и прослушивания. Они заменят здешние, и автобэкап включится.", other.name),
            format!("The music folder has an auto backup from “{}” ({when}): settings, search history, favorites, playlists and play counts. It will replace the data here, and auto backup will turn on.", other.name),
        );
        self.ui.set_confirm_message(message.into());
        self.ui.set_confirm_button(tr("Восстановить", "Restore").into());
        self.sync_offer = Some(other.device);
        self.confirm = Confirm::JoinSync;
        self.ui.set_confirm_open(true);
    }

    /// «Включить» в подтверждении.
    pub(crate) fn confirm_join_sync(&mut self) {
        self.ui.set_confirm_open(false);
        if self.sync_offer.take().is_some() {
            self.sync_toggled(true);
            self.notify(tr("Автобэкап включён", "Auto backup is on"));
        }
    }
}
