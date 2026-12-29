//! Автобэкап в папку с музыкой (ядро - `player_core::sync`): переключатель в настройках,
//! проверка раз в 2 с, пока он включён. Своё поменялось (по времени записи файлов, затем по
//! содержимому) - через пару секунд покоя файл переписывается; в файле более позднее
//! состояние, чем то, от которого пошли здешние данные, - оно применяется целиком и сразу в
//! окне. Пока данные из файла не взяты (свежая установка, файл не прочитался, применение не
//! удалось), своё в файл не пишется.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use player_core::backup::{Restored, Sources};
use player_core::sync::{self, Shared, SyncFile};
use slint::TimerMode;

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::{text, with_app};

/// Как часто смотреть на свои файлы и папку автобэкапа.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Последнее, что сделал автобэкап: для строки под переключателем.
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

    /// Папка автобэкапа и папка с музыкой; без папки с музыкой автобэкапа нет.
    fn sync_dirs(&self) -> Option<(PathBuf, PathBuf)> {
        let music = self.settings.music_dir.clone()?;
        Some((sync::dir(Some(&music))?, music))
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
        let note = match self.sync_dirs() {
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
        self.sync_pending = None;
        self.sync_local_stamps.clear();
        self.sync_remote_stamps.clear();
        // Без доступа к файлам (Android) папка с музыкой не читается: ждём его.
        if self.settings.sync && self.settings.music_dir.is_some() && crate::platform::file_access() {
            self.sync_check_folder();
            self.sync_timer.start(TimerMode::Repeated, CHECK_EVERY, || {
                with_app(App::sync_tick);
            });
        }
        self.show_sync();
    }

    /// Сверка с папкой: при запуске и когда там что-то поменялось. Взять данные из файла,
    /// перейти с прежних файлов устройств или записать своё.
    fn sync_check_folder(&mut self) {
        let Some((dir, music)) = self.sync_dirs() else {
            return;
        };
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
        let base = self.sync_state.changed;
        if let Some((path, file)) = folder.newest {
            // Своё изменение, которое ещё не записано, новее файла - побеждает своё.
            let mine_newer = base != 0 && self.sync_pending.is_some_and(|mine| mine > file.changed);
            if (base == 0 || file.changed > base) && !mine_newer {
                return self.sync_adopt(file, &path, &folder.copies, &dir, &music);
            }
            // Здешнее не старше файла.
            let mut write_at = None;
            if self.sync_shared.is_none() {
                // Запуск или включение: своё могли поменять, пока автобэкап был выключен.
                self.sync_local_stamps = self.local_stamps();
                let shared = match sync::collect(&self.sync_sources(), &music) {
                    Ok(shared) => shared,
                    Err(err) => return self.sync_failed(&err),
                };
                if shared != file.shared {
                    write_at = Some(sync::millis(SystemTime::now()));
                }
                self.sync_shared = Some(shared);
            }
            if let Some(mine) = self.sync_pending.take() {
                write_at = Some(write_at.map_or(mine, |at: u64| at.max(mine)));
            }
            // В файле более раннее, чем здесь, или самое позднее лежит в копии спора - вернуть его в файл.
            if write_at.is_none() && (file.changed < base || path != dir.join(sync::FILE_NAME)) {
                write_at = Some(base);
            }
            if write_at.is_none_or(|changed| self.sync_write(&dir, changed)) {
                // Копии спора с более ранним состоянием больше не нужны.
                if let Err(err) = sync::remove_files(&folder.copies) {
                    eprintln!("Автобэкап: копии спора не удалены: {err}");
                }
                self.sync_remote_stamps = sync::stamps(&dir);
            }
            return;
        }
        if !folder.legacy_paths.is_empty() {
            return self.sync_migrate(folder.legacy, &folder.legacy_paths, &dir, &music);
        }
        // Файла нет: записать своё.
        self.sync_local_stamps = self.local_stamps();
        match sync::collect(&self.sync_sources(), &music) {
            Ok(shared) => {
                self.sync_shared = Some(shared);
                self.sync_write(&dir, sync::millis(SystemTime::now()));
            }
            Err(err) => self.sync_failed(&err),
        }
    }

    /// Раз в 2 с: поменялось ли что-то в папке, поменялось ли своё.
    pub fn sync_tick(&mut self) {
        let Some((dir, music)) = self.sync_dirs() else {
            return;
        };
        // Данные из файла ещё не взяты (или сверка не удалась) - сверка заново, своё не пишется.
        if self.sync_shared.is_none() || sync::stamps(&dir) != self.sync_remote_stamps {
            return self.sync_check_folder();
        }
        let stamps = self.local_stamps();
        if stamps != self.sync_local_stamps {
            self.sync_local_stamps = stamps;
            match sync::collect(&self.sync_sources(), &music) {
                Ok(shared) if self.sync_shared.as_ref() != Some(&shared) => {
                    // Своё поменялось: момент запоминается сразу (по нему решается, чьё новее),
                    // а файл пишется, когда пару секунд ничего не меняется.
                    self.sync_shared = Some(shared);
                    self.sync_pending = Some(sync::millis(SystemTime::now()));
                    return;
                }
                Ok(_) => {}
                Err(err) => return self.sync_failed(&err),
            }
        }
        if self.sync_pending.is_some() {
            self.sync_publish_pending(&dir);
        }
    }

    /// Пишет отложенное своё изменение, если в файле за это время не появилось более позднее.
    fn sync_publish_pending(&mut self, dir: &Path) {
        let Some(changed) = self.sync_pending else {
            return;
        };
        let newest = sync::scan(dir).ok().and_then(|folder| folder.newest).map(|(_, file)| file.changed);
        if newest.is_some_and(|newest| newest > changed) {
            // Другое устройство записало позже: его состояние заменит своё на следующей сверке.
            self.sync_pending = None;
            self.sync_remote_stamps.clear();
            return;
        }
        self.sync_pending = None;
        self.sync_write(dir, changed);
    }

    /// Пишет файл: то, что здесь, на момент `changed`. `false` - не записан.
    fn sync_write(&mut self, dir: &Path, changed: u64) -> bool {
        let Some(shared) = self.sync_shared.clone() else {
            return false;
        };
        let file = SyncFile::new(&self.sync_state, changed, shared);
        match sync::write(&file, &dir.join(sync::FILE_NAME)) {
            Ok(()) => {
                self.sync_state.changed = changed;
                self.save_sync_state();
                self.sync_remote_stamps = sync::stamps(dir);
                self.sync_last = Some(SyncEvent::Written(SystemTime::now()));
                self.show_sync();
                true
            }
            Err(err) => {
                self.sync_failed(&err);
                false
            }
        }
    }

    /// Данные из файла - сюда целиком: файлы, затем окно. Взято из копии спора или копии
    /// ещё лежат - файл переписывается этим состоянием, копии удаляются.
    fn sync_adopt(&mut self, file: SyncFile, path: &Path, copies: &[PathBuf], dir: &Path, music: &Path) {
        if let Err(err) = self.sync_take(&file.shared, music) {
            return self.sync_failed(&err);
        }
        eprintln!("Автобэкап: приняты данные с «{}»", file.name);
        self.sync_state.changed = file.changed;
        self.save_sync_state();
        self.sync_last = Some(SyncEvent::Applied(file.name.clone(), SystemTime::now()));
        let main = dir.join(sync::FILE_NAME);
        if path != main
            && let Err(err) = sync::write(&file, &main)
        {
            return self.sync_failed(&err);
        }
        if let Err(err) = sync::remove_files(copies) {
            eprintln!("Автобэкап: копии спора не удалены: {err}");
        }
        self.sync_remote_stamps = sync::stamps(dir);
        self.show_sync();
    }

    /// Переход с прежних файлов (по одному на устройство) на один: всё из них и здешнее
    /// сливается, применяется здесь, пишется в файл, прежние файлы удаляются.
    fn sync_migrate(&mut self, mut legacy: Vec<SyncFile>, paths: &[PathBuf], dir: &Path, music: &Path) {
        let local = match sync::collect(&self.sync_sources(), music) {
            Ok(local) => local,
            Err(err) => return self.sync_failed(&err),
        };
        legacy.sort_by_key(|file| std::cmp::Reverse(file.changed));
        // Здешнее - на своё место по времени: свежая установка (0) - последней.
        let base = self.sync_state.changed;
        let mut states: Vec<&Shared> = legacy.iter().filter(|file| file.changed > base).map(|file| &file.shared).collect();
        states.push(&local);
        states.extend(legacy.iter().filter(|file| file.changed <= base).map(|file| &file.shared));
        let merged = sync::merge(&states);
        if let Err(err) = self.sync_take(&merged, music) {
            return self.sync_failed(&err);
        }
        eprintln!("Автобэкап: прежние файлы ({}) слиты в {}", paths.len(), sync::FILE_NAME);
        // Прежние файлы удаляются, только когда общий записан.
        if self.sync_write(dir, sync::millis(SystemTime::now()))
            && let Err(err) = sync::remove_files(paths)
        {
            eprintln!("Автобэкап: прежние файлы не удалены: {err}");
        }
        self.sync_remote_stamps = sync::stamps(dir);
    }

    /// Пишет пришедшее в свои файлы и перестраивает окно; запоминает, что легло на диск.
    fn sync_take(&mut self, shared: &Shared, music: &Path) -> std::io::Result<()> {
        sync::apply(shared, &self.sync_sources(), music)?;
        let settings = self.settings.with_shared(&shared.settings);
        let restored = Restored {
            settings: Some(settings),
            search_history: true,
            favorites: true,
            plays: true,
            added: false,
            resume: false,
            playlists: shared.playlists.len(),
        };
        self.apply_restored(&restored);
        // Что легло на диск, то и своё; время записи - после всех записей окна.
        self.sync_local_stamps = self.local_stamps();
        self.sync_shared = Some(sync::collect(&self.sync_sources(), music)?);
        self.sync_pending = None;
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

    /// В папке с музыкой нашёлся автобэкап, а здесь он выключен: спросить.
    pub(crate) fn offer_sync(&mut self, other: &SyncFile) {
        let when = text::moment_label(sync::from_millis(other.changed), SystemTime::now());
        self.ui.set_confirm_title(tr("Восстановить из автобэкапа?", "Restore from the auto backup?").into());
        let message = tr(
            format!("В папке с музыкой есть автобэкап с «{}» ({when}): настройки, история поиска, избранное, плейлисты и прослушивания. Они заменят здешние, и автобэкап включится.", other.name),
            format!("The music folder has an auto backup from “{}” ({when}): settings, search history, favorites, playlists and play counts. It will replace the data here, and auto backup will turn on.", other.name),
        );
        self.ui.set_confirm_message(message.into());
        self.ui.set_confirm_button(tr("Восстановить", "Restore").into());
        self.sync_offer = Some(other.device.clone());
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
