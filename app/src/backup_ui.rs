//! Резервная копия: «Экспорт» пишет копию (`player_core::sync`) в файл
//! `smpx-backup-ГГГГ-ММ-ДД_чч-мм.toml` в выбранной папке, «Импорт» читает такой файл (с этого
//! устройства или с другого: Linux и Android взаимозаменяемы), файл прежнего автобэкапа или
//! копию старого вида (`player_core::backup`) и после подтверждения заменяет им здешнее.
//! Пришедшее сразу перестраивает окно.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::SystemTime;

use player_core::added::AddedLog;
use player_core::backup::{self, Backup, Restored, Sources};
use player_core::library;
use player_core::resume::Resume;
use player_core::search::SearchHistory;
use player_core::settings::Settings;
use player_core::sync::{self, SyncFile};
use slint::SharedString;

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::sound_ui::{chosen_output, system_to_ui};
use crate::{in_main_thread, text};

/// Прочитанная резервная копия, ждёт подтверждения импорта.
pub enum Import {
    /// Копия нового вида (экспорт или файл прежнего автобэкапа).
    Sync(Box<SyncFile>),
    /// Копия старого вида («Сохранить копию…» до 28.12.2026).
    Legacy(Box<Backup>),
}

impl App {
    /// Файлы плеера, которые идут в копию нового вида. Даты добавления и место в треке - свои у
    /// устройства, их там нет.
    fn backup_sources(&self) -> Sources {
        Sources {
            settings: self.settings_path.clone(),
            search_history: self.history_path.clone(),
            added: None,
            resume: None,
            playlists: self.playlists_dir.clone(),
        }
    }

    /// «Экспорт»: всё переносимое - в новый файл в выбранной папке.
    pub(crate) fn export_backup(&mut self, dir: &Path) {
        let now = SystemTime::now();
        let path = dir.join(sync::export_name(now));
        let written = sync::collect(&self.backup_sources(), self.settings.music_dir.as_deref()).and_then(|shared| {
            let file = SyncFile::new(now, shared);
            sync::write(&file, &path)
        });
        let status = match written {
            Ok(()) => {
                self.notify(tr("Резервная копия сохранена", "Backup saved"));
                let shown = text::display_path(&path);
                tr(format!("Экспортировано: {shown}"), format!("Exported: {shown}"))
            }
            Err(err) => tr(format!("Не экспортировано: {err}"), format!("Not exported: {err}")),
        };
        self.ui.set_backup_status(status.into());
    }

    /// «Импорт»: файл читается в фоне, затем - подтверждение.
    pub(crate) fn read_import(&mut self, path: PathBuf) {
        self.ui.set_backup_busy(true);
        self.ui.set_backup_status(SharedString::new());
        thread::spawn(move || {
            let read = match sync::read(&path) {
                Some(file) => Ok(Import::Sync(Box::new(file))),
                None => backup::read(&path).map(|old| Import::Legacy(Box::new(old))).map_err(|err| err.to_string()),
            };
            in_main_thread(move |app| {
                app.ui.set_backup_busy(false);
                match read {
                    Ok(import) => app.offer_import(import),
                    Err(err) => {
                        let status = tr(format!("Не импортировано: {err}"), format!("Not imported: {err}"));
                        app.ui.set_backup_status(status.into());
                    }
                }
            });
        });
    }

    /// Что заменится и чем: в окно подтверждения.
    fn offer_import(&mut self, import: Import) {
        let from = match &import {
            Import::Sync(file) => {
                let when = text::moment_label(sync::from_millis(file.changed), SystemTime::now());
                format!("«{}», {when}", file.name)
            }
            Import::Legacy(old) => old.created.clone(),
        };
        let message = tr(
            format!("Настройки, плейлисты и история поиска заменятся данными из копии ({from})."),
            format!("Settings, playlists and search history will be replaced with the data from the backup ({from})."),
        );
        self.import = Some(import);
        self.ask(Confirm::Import, tr("Импортировать резервную копию?", "Import the backup?"), &message, tr("Импортировать", "Import"));
    }

    /// «Импортировать» в подтверждении: файлы, затем окно.
    pub(crate) fn confirm_import(&mut self) {
        self.ui.set_confirm_open(false);
        let Some(import) = self.import.take() else {
            return;
        };
        let restored = match import {
            Import::Sync(file) => sync::apply(&file.shared, &self.backup_sources(), self.settings.music_dir.as_deref())
                .map(|()| Restored {
                    settings: Some(self.settings.with_shared(&file.shared.settings)),
                    search_history: true,
                    added: false,
                    resume: false,
                    playlists: file.shared.playlists.len(),
                })
                .map_err(|err| err.to_string()),
            Import::Legacy(old) => {
                // Копия старого вида несёт и даты добавления, и место в треке.
                let sources = Sources { added: self.added_path.clone(), resume: self.resume_path.clone(), ..self.backup_sources() };
                backup::restore(&old, &sources)
                    .map(|mut restored| {
                        restored.settings = restored.settings.map(|settings| self.settings.with_shared(&settings));
                        restored
                    })
                    .map_err(|err| err.to_string())
            }
        };
        let status = match restored {
            Ok(restored) => {
                self.apply_restored(&restored);
                self.notify(tr("Резервная копия импортирована", "Backup imported"));
                let when = text::moment_label(SystemTime::now(), SystemTime::now());
                tr(format!("Импортировано: {when}"), format!("Imported: {when}"))
            }
            Err(err) => tr(format!("Не импортировано: {err}"), format!("Not imported: {err}")),
        };
        self.ui.set_backup_status(status.into());
    }

    pub(crate) fn apply_restored(&mut self, restored: &Restored) {
        if restored.search_history
            && let Some(path) = &self.history_path
        {
            self.history = SearchHistory::load(path).unwrap_or_default();
        }
        // Даты добавления держатся в памяти и пишутся из неё: без перечитывания первый же скан
        // записал бы прежние поверх восстановленных.
        if restored.added
            && let Some(path) = &self.added_path
        {
            self.added_log = AddedLog::load(path).unwrap_or_default();
        }
        // Место в треке: ничего не выбрано (свежая установка) - трек из копии встанет в футер
        // после скана; играет другой - он и запомнится при выходе.
        if restored.resume
            && let Some(path) = &self.resume_path
        {
            let place = Resume::load(path).unwrap_or_default();
            self.resume_saved = place.clone();
            if self.current_path.is_none() {
                self.resume = Some(place);
            }
        }
        let generation = self.scan_generation;
        // Своё у устройства (папка, звук) приходит уже здешним: `Settings::with_shared`.
        if let Some(settings) = restored.settings.clone() {
            self.apply_settings(settings);
        }
        // Даты и место ложатся на треки при скане; другая папка уже сканируется.
        if self.scan_generation == generation && (restored.added || restored.resume) {
            self.rescan();
        }
        self.refresh_lists();
        let filter = self.search_filter();
        self.show_playlists(&filter);
    }

    /// Настройки из копии - в окно: всё, что от них зависит, перестраивается на месте.
    pub(crate) fn apply_settings(&mut self, new: Settings) {
        let old = std::mem::replace(&mut self.settings, new);
        self.apply_theme();
        self.ui.set_keep_playing(self.settings.keep_playing_on_close);
        // Эквалайзер есть в копии: пришёл другой - сразу в звук и в окно.
        if old.eq != self.settings.eq {
            self.apply_eq();
        }
        self.ui.set_repeat_mode(crate::player_ui::repeat_to_ui(self.settings.repeat));
        // Порядок «Перемешать» - заново, только если режим поменялся: очередь не должна прыгать.
        if old.shuffle != self.settings.shuffle {
            self.shuffled = crate::player_ui::Shuffled::default();
        }
        self.ui.set_shuffle(self.settings.shuffle);
        self.ui.set_tracks_sort(crate::library_ui::sort_to_ui(self.settings.tracks_sort));
        self.shown_time = None;
        self.show_time();
        self.apply_language();
        // Громкость телефона - его системная, из копии её не ставить. В новой копии громкости нет
        // (своя у устройства): звук, убранный ползунком, так и остаётся убранным.
        if !self.system_volume && old.volume != self.settings.volume {
            self.volume_changed(self.settings.start_volume());
        }

        if (old.audio_system, &old.audio_device) != (self.settings.audio_system, &self.settings.audio_device) {
            self.restore_output();
        }
        if old.music_dir != self.settings.music_dir {
            self.apply_library();
        } else if old.tracks_sort != self.settings.tracks_sort {
            library::sort_tracks(&mut self.tracks, self.settings.tracks_sort);
            self.library_changed();
        }
        self.save_settings();
        self.sync_media();
    }
}

impl App {
    /// Выход звука из восстановленных настроек; не открылся - ошибка в разделе «ЗВУК».
    fn restore_output(&mut self) {
        let output = chosen_output(&self.settings);
        self.ui.set_audio_system(system_to_ui(output.system));
        self.ui.set_audio_output(output.device.clone().unwrap_or_default().into());
        self.ui.set_audio_error(SharedString::new());
        if let Err(err) = self.playback.set_output(output) {
            let error = tr(format!("Выход из копии не открылся: {err}"), format!("The output from the backup did not open: {err}"));
            self.ui.set_audio_error(error.into());
        }
        self.outputs.clear();
        self.watch_default();
        self.refresh_outputs();
    }
}
