//! Что переживает перезапуск плеера: громкость, место в треке и список, из которого очередь.

use std::time::Duration;

use player_core::resume::{QueueList, Resume};
use slint::TimerMode;

use crate::app::App;
use crate::with_app;

/// Громкость пишется в настройки, когда ползунок столько не двигали.
const VOLUME_SAVE_DELAY: Duration = Duration::from_secs(1);
/// Пока трек играет, место пишется, когда ушло от записанного на столько.
const PLACE_SAVE_STEP: Duration = Duration::from_secs(5);

impl App {
    /// Место в треке. У отложенного трека - то, с которого он заиграет.
    pub(crate) fn position(&self) -> Duration {
        self.waiting_place().unwrap_or_else(|| self.playback.position())
    }

    /// Запоминает громкость с ползунка: в файл - через секунду покоя или при выходе.
    /// Ноль не запоминается: после перезапуска звук будет на последней слышной громкости.
    /// Громкость системы (Android) помнит сама система.
    pub(crate) fn remember_volume(&mut self) {
        if self.volume <= 0.0 || self.system_volume {
            return;
        }
        self.settings.volume = self.volume;
        self.volume_timer.start(TimerMode::SingleShot, VOLUME_SAVE_DELAY, || {
            with_app(|app| app.save_settings());
        });
    }

    /// Запоминает трек, место в нём и список очереди. `force` - сразу (пауза, смена трека,
    /// выход); иначе - только если место ушло от записанного на `PLACE_SAVE_STEP`. Трека нет -
    /// запомненное остаётся: папка с музыкой могла быть недоступна, а в следующий раз найдётся.
    pub(crate) fn remember_place(&mut self, force: bool) {
        if self.current_path.is_none() {
            return;
        }
        let position = self.position();
        let queue = self.queue_list();
        let saved = &self.resume_saved;
        if saved.path == self.current_path && saved.queue == queue {
            let moved = position.abs_diff(saved.position());
            if moved.is_zero() || (!force && moved < PLACE_SAVE_STEP) {
                return;
            }
        }
        self.save_place(Resume::new(self.current_path.clone(), position, queue));
    }

    /// Из какого списка очередь; очередь из открытых файлов (`opened_ui`) - `None`.
    fn queue_list(&self) -> Option<QueueList> {
        self.queue_files.is_none().then(|| QueueList::of(self.queue_query.as_ref()))
    }

    /// Играющий трек удалили: продолжать не с чего.
    pub(crate) fn forget_place(&mut self) {
        if self.resume_saved != Resume::default() {
            self.save_place(Resume::default());
        }
    }

    fn save_place(&mut self, place: Resume) {
        let Some(file) = &self.resume_path else {
            return;
        };
        if let Err(err) = place.save(file) {
            eprintln!("место в треке не записано ({}): {err}", file.display());
        }
        self.resume_saved = place;
    }

    /// Первый скан прочитан: трек, на котором остановились, встаёт в футер на паузе с того же
    /// места. Очередь - тот же список, что и до выхода, он же открыт в окне и прокручен к треку.
    /// Трека больше нет или уже что-то выбрали - ничего.
    pub(crate) fn restore_place(&mut self) {
        // Плеер приехал из другого потока: играет дальше его трек, а не записанное место.
        if let Some(handover) = self.handover.take() {
            self.resume = None;
            self.adopt(handover);
            return;
        }
        let Some(resume) = self.resume.take() else {
            return;
        };
        if self.current_path.is_some() {
            return;
        }
        let Some(index) = resume
            .path
            .as_ref()
            .and_then(|path| self.tracks.iter().position(|track| &track.path == path))
        else {
            // Трека нет в библиотеке: он мог быть открыт из файлового менеджера (`opened_ui`).
            if let Some(path) = resume.path.clone() {
                self.restore_outside(path, resume.position());
            }
            return;
        };
        // Списка больше нет, трека в нём нет или он не записан - очередь из треков папки трека.
        let saved = resume.queue.as_ref().map(QueueList::query).map(|query| (self.select(query.as_ref()), query));
        match saved {
            Some((queue, query)) if queue.contains(&index) => {
                self.queue = queue;
                self.queue_query = query;
                self.queue_files = None;
            }
            _ => self.queue_folder_of(index),
        }
        self.show_queue_list(index);
        self.park(index, resume.position());
    }

    /// Трек в футере на паузе с места `at`, без открытия звука. «Играть» продолжит оттуда.
    pub(crate) fn park(&mut self, index: usize, at: Duration) {
        let Some(track) = self.track(index) else {
            return;
        };
        let path = track.path.clone();
        self.duration = track.duration;
        // Остановились у самого конца - начинать с него незачем.
        let at = match self.duration {
            Some(duration) if at >= duration => Duration::ZERO,
            _ => at,
        };
        self.show_track(index);
        self.parked = Some(at);
        self.load_cover(path);
        self.shown_time = None;
        self.show_time();
    }

    /// Плеер выходит: записать громкость, если её ещё не записали, и место в треке.
    pub fn before_exit(&mut self) {
        if self.volume_timer.running() || self.eq_timer.running() {
            self.volume_timer.stop();
            self.eq_timer.stop();
            self.save_settings();
        }
        self.remember_place(true);
    }
}
