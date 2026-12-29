//! Применение копии на лету: настройки, история, избранное и прочее, пришедшее автобэкапом
//! (`sync_ui`) из папки с музыкой, сразу перестраивают окно. Ручной копии в файл и из файла
//! больше нет (убрана 28.12.2026: её заменил автобэкап), прежний код - `.claude/removed/`.

use std::path::PathBuf;
use std::thread;

use player_core::added::AddedLog;
use player_core::backup::{self, Restored};
use player_core::library;
use player_core::resume::Resume;
use player_core::search::SearchHistory;
use player_core::settings::Settings;
use player_core::stats::{Favorites, PlayStats};
use slint::SharedString;

use crate::app::App;
use crate::i18n::tr;
use crate::in_main_thread;
use crate::sound_ui::{chosen_output, system_to_ui};

impl App {
    /// Папка копий и синхронизации в папке с музыкой; `None` - папка с музыкой не выбрана.
    pub(crate) fn backup_dir(&self) -> Option<PathBuf> {
        backup::default_dir(self.settings.music_dir.as_deref())
    }

    /// Папку с музыкой выбрали впервые (свежая установка), автобэкап выключен: в папке есть
    /// автобэкап - предложить восстановить из него; нет - автобэкап включается сам и пишет файл
    /// (просьба пользователя 29.12.2026). Папка читается в фоне.
    pub(crate) fn offer_found_backup(&mut self) {
        let Some(dir) = self.backup_dir() else {
            return;
        };
        if self.settings.sync {
            return;
        }
        thread::spawn(move || {
            // Папка не читается - не включать: включится - запишет своё поверх непрочитанного.
            let Ok(folder) = player_core::sync::scan(&dir) else {
                return;
            };
            let found = folder.latest().cloned();
            let unreadable = folder.unreadable;
            in_main_thread(move |app| match found {
                // Пока читалась папка, пользователь мог уже сам открыть что-то поверх.
                Some(other) if !app.ui.get_confirm_open() => app.offer_sync(&other),
                Some(_) => {}
                None if !app.settings.sync && !unreadable => {
                    app.sync_toggled(true);
                    app.notify(tr("Автобэкап включён", "Auto backup is on"));
                }
                None => {}
            });
        });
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
        if let Some(mut settings) = restored.settings.clone() {
            // Папки с музыкой из копии нет (музыка теперь в другом месте), а выбранная есть -
            // остаётся выбранная: с ней хотя бы всё, что не привязано к путям треков.
            let current = self.settings.music_dir.clone().filter(|dir| dir.is_dir());
            if current.is_some() && !settings.music_dir.as_ref().is_some_and(|dir| dir.is_dir()) {
                settings.music_dir = current;
            }
            // Синхронизацию включают на каждом устройстве сами, копия её не трогает.
            settings.sync = self.settings.sync;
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
