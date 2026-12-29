//! Резервная копия: «Экспорт» пишет всё переносимое (как в автобэкапе, `player_core::sync`) в
//! файл `smpx-backup-ГГГГ-ММ-ДД_чч-мм.toml` в выбранной папке, «Импорт» читает такой файл (или
//! копию старого вида, `player_core::backup`) и после подтверждения заменяет им здешнее.
//! Пришедшее импортом и автобэкапом (`sync_ui`) сразу перестраивает окно.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::SystemTime;

use player_core::added::AddedLog;
use player_core::backup::{self, Backup, Restored, Sources};
use player_core::library;
use player_core::resume::Resume;
use player_core::search::SearchHistory;
use player_core::settings::Settings;
use player_core::stats::{Favorites, PlayStats};
use player_core::sync::{self, Part, Stamps, SyncFile};
use slint::SharedString;

use crate::app::{App, Confirm};
use crate::i18n::tr;
use crate::sound_ui::{chosen_output, system_to_ui};
use crate::{in_main_thread, text};

/// Прочитанная резервная копия, ждёт подтверждения импорта.
pub enum Import {
    /// Копия вида автобэкапа (экспорт или сам файл автобэкапа).
    Sync(Box<SyncFile>),
    /// Копия старого вида («Сохранить копию…» до 28.12.2026).
    Legacy(Box<Backup>),
}

impl App {
    /// «Экспорт»: всё переносимое - в новый файл в выбранной папке.
    pub(crate) fn export_backup(&mut self, dir: &Path) {
        let now = SystemTime::now();
        let path = dir.join(sync::export_name(now));
        let written = sync::collect(&self.sync_sources(), self.settings.music_dir.as_deref()).and_then(|shared| {
            let file = SyncFile::new(&self.sync_state, Stamps::all(sync::millis(now)), shared);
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
        self.ui.set_confirm_title(tr("Импортировать резервную копию?", "Import the backup?").into());
        let message = tr(
            format!("Настройки, избранное, плейлисты, история поиска и прослушивания заменятся данными из копии ({from})."),
            format!("Settings, favorites, playlists, search history and play counts will be replaced with the data from the backup ({from})."),
        );
        self.ui.set_confirm_message(message.into());
        self.ui.set_confirm_button(tr("Импортировать", "Import").into());
        self.import = Some(import);
        self.confirm = Confirm::Import;
        self.ui.set_confirm_open(true);
    }

    /// «Импортировать» в подтверждении: файлы, затем окно. Автобэкап включён - тик увидит
    /// изменения и запишет их в папку.
    pub(crate) fn confirm_import(&mut self) {
        self.ui.set_confirm_open(false);
        let Some(import) = self.import.take() else {
            return;
        };
        let restored = match import {
            Import::Sync(file) => sync::apply(&file.shared, &Part::ALL, &self.sync_sources(), self.settings.music_dir.as_deref())
                .map(|()| Restored {
                    settings: Some(self.settings.with_shared(&file.shared.settings)),
                    search_history: true,
                    favorites: true,
                    plays: true,
                    added: false,
                    resume: false,
                    playlists: file.shared.playlists.len(),
                })
                .map_err(|err| err.to_string()),
            Import::Legacy(old) => {
                // Копия старого вида несёт и даты добавления, и место в треке.
                let sources = Sources { added: self.added_path.clone(), resume: self.resume_path.clone(), ..self.sync_sources() };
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
        if restored.favorites
            && let Some(path) = &self.favorites_path
        {
            self.favorites = Favorites::load(path).unwrap_or_default();
        }
        // Прослушивания и даты добавления держатся в памяти и пишутся из неё: без перечитывания
        // первое же прослушивание или скан записали бы прежние поверх восстановленных.
        if restored.plays
            && let Some(path) = &self.plays_path
        {
            self.play_stats = PlayStats::load(path).unwrap_or_default();
        }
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
        // Своё у устройства (папки, звук, автобэкап) приходит уже здешним: `Settings::with_shared`.
        if let Some(settings) = restored.settings.clone() {
            self.apply_settings(settings);
        }
        // Даты и место ложатся на треки при скане; другая папка уже сканируется. Одни
        // прослушивания (синхронизация) - сразу на треки, без скана.
        if self.scan_generation == generation {
            if restored.added || restored.resume {
                self.rescan();
            } else if restored.plays {
                self.play_stats.stamp(&mut self.tracks);
                self.library_changed();
            }
        }
        self.refresh_lists();
        let filter = self.search_filter();
        self.show_playlists(&filter);
    }

    /// Настройки из копии - в окно: всё, что от них зависит, перестраивается на месте.
    pub(crate) fn apply_settings(&mut self, new: Settings) {
        let old = std::mem::replace(&mut self.settings, new);
        self.apply_theme();
        self.ui.set_spin_cover(self.settings.spin_cover);
        self.ui.set_keep_playing(self.settings.keep_playing_on_close);
        if (old.spectrum, old.animations) != (self.settings.spectrum, self.settings.animations) {
            self.apply_optimization();
        }
        // Эквалайзер переносится автобэкапом: пришёл другой - сразу в звук и в окно.
        if old.eq != self.settings.eq {
            self.apply_eq();
        }
        self.ui.set_repeat_mode(crate::player_ui::repeat_to_ui(self.settings.repeat));
        // Порядок «Перемешать» - заново, только если режим поменялся: синхронизация приносит
        // настройки после каждой правки на другом устройстве, очередь не должна прыгать.
        if old.shuffle != self.settings.shuffle {
            self.shuffled = crate::player_ui::Shuffled::default();
        }
        self.ui.set_shuffle(self.settings.shuffle);
        crate::search_ui::show_search_tabs(&self.ui, &self.settings);
        self.ui.set_tracks_sort(crate::library_ui::sort_to_ui(self.settings.tracks_sort));
        self.shown_time = None;
        self.show_time();
        self.apply_language();
        // Громкость телефона - его системная, из копии её не ставить. В синхронизации громкость
        // своя у устройства и не меняется: звук, убранный ползунком, так и остаётся убранным.
        if !self.system_volume && old.volume != self.settings.volume {
            self.volume_changed(self.settings.start_volume());
        }

        if (old.audio_system, &old.audio_device) != (self.settings.audio_system, &self.settings.audio_device) {
            self.restore_output();
        }
        if old.music_dir != self.settings.music_dir {
            self.apply_library();
        } else {
            if old.tracks_sort != self.settings.tracks_sort {
                library::sort_tracks(&mut self.tracks, self.settings.tracks_sort);
                self.library_changed();
            }
            self.ui.set_folder_lists_enabled(self.settings.folder_playlists);
            if old.watch_music_dir != self.settings.watch_music_dir {
                self.ui.set_watch_enabled(self.settings.watch_music_dir);
                self.restart_watcher();
            }
        }
        self.save_settings();
        self.show_sync();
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
