//! Футер и всё, что играет: воспроизведение, обложка, время, полоса перемотки, громкость, спектр.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use player_core::accent::{Accent, DEFAULT_ACCENT, accent_color};
use player_core::cover;
use player_core::playback::{OpenedTrack, PlaybackError};
use player_core::settings::Repeat;
use player_core::stats::Listen;
use slint::{Color, ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, TimerMode};

use crate::app::{App, output_gain};
use crate::i18n::tr;
use crate::media::TrackMeta;
use crate::platform;
use crate::{in_main_thread, with_app};
use crate::{AppWindow, RepeatMode};
use crate::search_ui::artist_links;
use crate::text;

/// Номер открытия трека, растёт с каждым (`play_index_at`): файл, открытый для прежнего трека,
/// отбрасывается. Общий на процесс: на Android ответ открытия из прежнего окна может прийти
/// в новое (`background`), и совпавший номер не должен сойти за свой.
static OPEN_GENERATION: AtomicU64 = AtomicU64::new(0);

/// На сколько перематывают кнопки.
const SEEK_STEP: Duration = Duration::from_secs(10);
/// Сторона обложки в футере в логических пикселях, как в `player-bar.slint`.
const COVER_SIZE: f32 = 64.0;
/// Обложка на экране «Сейчас играет», логические пиксели: не больше этого.
const LARGE_COVER_SIZE: f32 = 440.0;
/// Полоса эквалайзера обновляется, только если сдвинулась заметнее этого.
const BAR_EPSILON: f32 = 0.002;
/// Выход звука открывается заново (`check_output`) не больше стольких раз за `RETRY_WINDOW`:
/// дальше трек встаёт с сообщением, а не открывает выход по кругу.
const MAX_RETRIES: u32 = 3;
const RETRY_WINDOW: Duration = Duration::from_secs(10);
/// Шаг движка, пока окно спрятано. Чаще не нужно: прослушивание считается шагами до секунды,
/// место пишется раз в 5 с, переход на следующий трек опоздает не больше чем на шаг.
const ENGINE_STEP: Duration = Duration::from_millis(250);

impl App {
    /// Играет трек из списка. Звук был выключен - включается.
    ///
    /// Не открылся - музыка останавливается, а трек остаётся выбранным с текстом ошибки:
    /// так переход к следующему треку не упирается в него снова и снова.
    pub fn play_index(&mut self, index: usize) {
        self.play_index_at(index, Duration::ZERO);
    }

    /// То же с места `at` (трек, отложенный до «играть», продолжается оттуда же).
    ///
    /// Файл открывается и перематывается на место в фоне (`track_opened`): у длинного трека
    /// это заметное время, и окно в это время не замирает, а анимации не проскакивают.
    /// Название, обложка и главная кнопка меняются сразу.
    pub(crate) fn play_index_at(&mut self, index: usize, at: Duration) {
        let Some(track) = self.tracks.get(index) else {
            return;
        };
        let path = track.path.clone();
        self.duration = track.duration;
        // Прежний трек замолкает сразу, не дожидаясь нового.
        self.playback.stop();
        self.open_in_background(path.clone(), at);
        self.show_track(index);
        self.ui.set_player_error(SharedString::new());
        if self.muted {
            self.unmute();
        }
        self.load_cover(path);
        self.set_playing(true);
        self.remind_volume();
        self.show_time();
    }

    /// Открывает файл в фоне с места `at`, ответ - `track_opened`. Выход звука открывается
    /// там же, если его ещё нет или прежний умер.
    fn open_in_background(&mut self, path: PathBuf, at: Duration) {
        let generation = OPEN_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        self.opening = Some(Opening { generation, at });
        let output = self.playback.output_to_open().cloned();
        thread::spawn(move || {
            let opened = OpenedTrack::open(&path, at, output.as_ref());
            in_main_thread(move |app| app.track_opened(generation, opened));
        });
    }

    /// Выход звука умер: устройство отключили или звук ушёл в другое (на Android, когда
    /// подключают наушники Bluetooth, система закрывает прежний поток AAudio). Трек открывается
    /// заново с того же места там, куда звук теперь шлёт система; пауза остаётся паузой.
    /// Раньше трек молча стоял, а перемотка ждала ответа от умершего потока, окно замирало,
    /// и Android закрывал его как зависшее (сообщение пользователя 28.12.2026).
    ///
    /// Открывающийся трек сам откроет новый выход (`play_opened`), доигранный - следующий трек.
    fn check_output(&mut self) {
        if self.opening.is_some() || !self.playback.output_lost() || self.playback.is_finished() {
            return;
        }
        let Some(path) = self.playback.path().map(Path::to_path_buf) else {
            return;
        };
        let at = self.playback.position();
        self.playback.stop();
        let now = Instant::now();
        let retries = match self.output_retries {
            Some((since, retries)) if now.duration_since(since) < RETRY_WINDOW => (since, retries + 1),
            _ => (now, 1),
        };
        if retries.1 > MAX_RETRIES {
            // Выход умирает сразу после открытия: трек ждёт «играть» с того же места.
            self.output_retries = None;
            self.parked = Some(at);
            self.ui.set_player_error(
                tr(
                    format!("Не играет: {}", PlaybackError::OutputLost),
                    format!("Not playing: {}", PlaybackError::OutputLost),
                )
                .into(),
            );
            self.set_playing(false);
            self.show_time();
            return;
        }
        self.output_retries = Some(retries);
        self.open_in_background(path, at);
    }

    /// Файл трека открыт в фоне. Пока он открывался, могли включить другой трек (тогда этот
    /// не нужен), поставить паузу или перемотать.
    ///
    /// Не открылся - музыка останавливается, а трек остаётся выбранным с текстом ошибки.
    fn track_opened(&mut self, generation: u64, opened: Result<OpenedTrack, PlaybackError>) {
        let Some(opening) = self.opening.filter(|opening| opening.generation == generation) else {
            return;
        };
        self.opening = None;
        let started = opened.and_then(|track| {
            if self.duration.is_none() && track.duration().is_some() {
                self.duration = track.duration();
                self.ui.set_duration(self.duration.map_or(0.0, |duration| duration.as_secs_f32()));
                if let Some(meta) = &self.media_track {
                    self.media_track = Some(Arc::new(TrackMeta { length: self.duration, ..TrackMeta::clone(meta) }));
                }
            }
            let from = track.at();
            // Стоит, пока `set_playing` не пустит: так учитываются пауза и убранный звук.
            self.playback.play_opened(track, true)?;
            if opening.at != from {
                self.playback.seek(opening.at)?;
            }
            Ok(())
        });
        match started {
            Ok(()) => self.set_playing(self.want_play),
            Err(err) => {
                self.ui.set_player_error(tr(format!("Не играет: {err}"), format!("Not playing: {err}")).into());
                self.playback.stop();
                self.cover_generation.fetch_add(1, Ordering::SeqCst);
                self.ui.set_has_cover(false);
                show_accent(&self.ui, DEFAULT_ACCENT);
                self.set_playing(false);
            }
        }
        self.shown_time = None;
        self.show_time();
    }

    /// Трек открыт и не доигран, или открывается.
    pub(crate) fn track_open(&self) -> bool {
        self.opening.is_some() || (self.playback.has_track() && !self.playback.is_finished())
    }

    /// Место трека, который ещё не играет, - отложенного или открывающегося: с него он заиграет.
    pub(crate) fn waiting_place(&self) -> Option<Duration> {
        self.parked.or(self.opening.map(|opening| opening.at))
    }

    /// Двигает место отложенного или открывающегося трека: сам файл не трогается.
    fn move_waiting_place(&mut self, target: Duration) {
        if let Some(at) = &mut self.parked {
            *at = target;
        } else if let Some(opening) = &mut self.opening {
            opening.at = target;
        }
        self.show_time();
        self.media_seeked();
    }

    /// Звук идёт или вот-вот пойдёт: трек играет или открывается на «играть».
    pub(crate) fn sounding(&self) -> bool {
        self.playback.is_playing() || (self.opening.is_some() && self.want_play && !self.silenced())
    }

    /// Трек в футере и в списке: названия, закладки, счёт прослушивания с нуля. Звук не трогает;
    /// `duration` уже стоит.
    pub(crate) fn show_track(&mut self, index: usize) {
        let Some(track) = self.tracks.get(index) else {
            return;
        };
        let path = track.path.clone();
        self.parked = None;
        self.ui.set_duration(self.duration.map_or(0.0, |duration| duration.as_secs_f32()));
        self.ui.set_now_title(track.title.as_str().into());
        self.ui.set_now_artist(track.artist.as_deref().unwrap_or_default().into());
        self.ui.set_now_artist_parts(artist_links(track.artist.as_deref()));
        self.ui.set_now_album(track.album.as_deref().unwrap_or_default().into());
        self.ui.set_has_track(true);
        self.set_current(Some(index));
        self.current_path = Some(path.clone());
        self.listen = Listen::default();
        self.load_bookmarks(path);
        self.media_track_shown(index);
    }

    /// Главная кнопка. Пауза по ней не снимается громкостью: только ей же.
    /// Звук был выключен значком - «играть» включает его.
    pub fn toggle_play(&mut self) {
        self.check_output();
        let open = self.track_open();
        if open && self.want_play {
            self.set_playing(false);
        } else if open {
            if self.muted {
                self.unmute();
            }
            self.set_playing(true);
            self.remind_volume();
        } else if let Some(index) = self.current {
            // Отложенный трек продолжается с того места, где стоит.
            let at = self.parked.unwrap_or_default();
            self.play_index_at(index, at);
        } else if !self.view.is_empty() {
            // Ничего не выбрано: первый трек видимого списка, а сам список - очередь.
            self.click_track(0);
        }
    }

    /// Трек ушёл из библиотеки (удалён): музыка останавливается, футер - как до первого трека.
    pub(crate) fn drop_current_track(&mut self) {
        self.playback.stop();
        self.parked = None;
        self.opening = None;
        self.current_path = None;
        self.media_track = None;
        self.set_playing(false);
        self.forget_place();
        self.duration = None;
        self.set_current(None);
        self.cover_generation.fetch_add(1, Ordering::SeqCst);
        self.ui.set_has_track(false);
        self.ui.set_has_cover(false);
        self.ui.set_now_open(false);
        self.ui.set_player_error(SharedString::new());
        show_accent(&self.ui, DEFAULT_ACCENT);
        self.clear_bookmarks();
        self.show_time();
    }

    /// Кнопка повтора: следующий режим по кругу, запоминается в настройках.
    pub fn cycle_repeat(&mut self) {
        self.set_repeat(self.settings.repeat.next());
    }

    /// Режим повтора (кнопкой или с панели через MPRIS), запоминается в настройках.
    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.settings.repeat = repeat;
        self.ui.set_repeat_mode(repeat_to_ui(repeat));
        self.save_settings();
        self.sync_media();
    }

    /// Кнопка «Перемешать» (и клавиша S): запоминается в настройках. Включили - очередь
    /// перемешивается заново, играющий трек в ней первый.
    pub fn toggle_shuffle(&mut self) {
        self.set_shuffle(!self.settings.shuffle);
    }

    /// «Перемешать» кнопкой или с панели через MPRIS.
    pub fn set_shuffle(&mut self, shuffle: bool) {
        self.settings.shuffle = shuffle;
        self.shuffled = Shuffled::default();
        self.ui.set_shuffle(shuffle);
        self.save_settings();
        self.sync_media();
    }

    /// Очередь в порядке игры: как есть или перемешанная. Очередь поменялась (другой список,
    /// скан) - перемешивается заново, играющий трек первым.
    fn play_order(&mut self) -> &[usize] {
        if !self.settings.shuffle {
            return &self.queue;
        }
        if !self.shuffled.made_from(&self.queue) {
            self.shuffled = Shuffled::new(&self.queue, self.current);
        }
        &self.shuffled.order
    }

    /// Место играющего трека в порядке игры и длина этого порядка.
    fn order_position(&mut self) -> (Option<usize>, usize) {
        let current = self.current;
        let order = self.play_order();
        (current.and_then(|current| order.iter().position(|&index| index == current)), order.len())
    }

    /// Следующий или предыдущий трек очереди; с края очереди - на другой край.
    pub fn step(&mut self, forward: bool) {
        let (position, len) = self.order_position();
        let next = neighbour(position, len, forward);
        if let Some(index) = next.and_then(|position| self.play_order().get(position).copied()) {
            self.play_index(index);
        }
    }

    /// Перемотка на 10 секунд. Вперёд за конец трека - следующий трек.
    pub fn seek_by(&mut self, forward: bool) {
        self.check_output();
        if let Some(at) = self.waiting_place() {
            // Отложенный трек не открывается: двигается только место, с которого он заиграет.
            if let Some(target) = seek_target(at, forward, self.duration) {
                self.move_waiting_place(target);
            }
            return;
        }
        if !self.playback.has_track() || self.playback.is_finished() {
            return;
        }
        match seek_target(self.playback.position(), forward, self.duration) {
            Some(target) => {
                if let Err(err) = self.playback.seek(target) {
                    self.ui.set_player_error(err.to_string().into());
                }
                self.show_time();
                self.media_seeked();
            }
            None => self.track_finished(),
        }
    }

    /// Полоса перемотки: переход к доле трека от 0 до 1, пауза остаётся паузой.
    /// В самый конец - следующий трек. Список уже доигран - выбранный трек играет с этого места.
    pub fn seek_to(&mut self, fraction: f32) {
        let Some(duration) = self.duration else {
            return;
        };
        self.seek_to_point(seek_point(duration, fraction));
    }

    /// Переход к моменту трека (закладка в редакторе); за концом трека - следующий трек.
    pub(crate) fn seek_to_time(&mut self, target: Duration) {
        let point = match self.duration {
            Some(duration) if target >= duration => None,
            _ => Some(target),
        };
        self.seek_to_point(point);
    }

    /// `None` - самый конец трека: следующий трек.
    fn seek_to_point(&mut self, point: Option<Duration>) {
        self.check_output();
        if self.waiting_place().is_some() {
            if let Some(target) = point {
                self.move_waiting_place(target);
            }
            return;
        }
        if !self.playback.has_track() || self.playback.is_finished() {
            // Доигран или не открылся: выбранный трек играет с этого места, конец - следующий.
            let Some(index) = self.current else {
                return;
            };
            match point {
                Some(target) => self.play_index_at(index, target),
                None => self.track_finished(),
            }
            return;
        }
        match point {
            Some(target) => {
                if let Err(err) = self.playback.seek(target) {
                    self.ui.set_player_error(err.to_string().into());
                }
                self.show_time();
                self.media_seeked();
            }
            None => self.track_finished(),
        }
    }

    /// Значок громкости: выключить звук (трек встаёт), или вернуть громкость как было.
    /// Главная кнопка при этом не меняется.
    pub fn toggle_mute(&mut self) {
        if self.muted {
            self.unmute();
            return;
        }
        self.muted = true;
        self.playback.set_gain(0.0);
        self.ui.set_muted(true);
        self.ui.set_volume(0.0);
        self.apply_play_state();
        self.sync_media();
    }

    /// Ползунок громкости. На нуле трек встаёт, прибавили - играет дальше, если главная
    /// кнопка на «играть». Двинули ползунок при выключенном звуке - звук включается.
    pub fn volume_changed(&mut self, percent: f32) {
        if self.system_volume {
            platform::set_system_volume(percent);
            self.system_volume_seen = platform::system_volume();
        }
        self.set_volume(percent);
    }

    fn set_volume(&mut self, percent: f32) {
        self.volume = percent;
        self.remember_volume();
        if self.muted {
            self.unmute();
        } else {
            self.playback.set_gain(output_gain(self.system_volume, percent));
            self.apply_play_state();
        }
        self.sync_media();
    }

    /// Android: ползунок громкости идёт за кнопками громкости телефона - опрос раз в 300 мс,
    /// пока окно видно. Спрятанному опрос не нужен: при показе ползунок догоняет сразу.
    pub fn watch_system_volume(&mut self, on: bool) {
        if !self.system_volume {
            return;
        }
        if !on {
            self.volume_watch.stop();
            return;
        }
        self.poll_system_volume();
        if !self.volume_watch.running() {
            self.volume_watch.start(TimerMode::Repeated, Duration::from_millis(300), || {
                with_app(App::poll_system_volume);
            });
        }
    }

    /// Android, раз в 300 мс: громкость музыки сдвинули кнопками телефона или в шторке -
    /// ползунок идёт за ней, как будто его сдвинули.
    pub fn poll_system_volume(&mut self) {
        let Some(now) = platform::system_volume() else {
            return;
        };
        if self.system_volume_seen == Some(now) {
            return;
        }
        self.system_volume_seen = Some(now);
        self.ui.set_volume(now);
        self.set_volume(now);
    }

    /// Возвращает громкость с ползунка; главная кнопка на «играть» - трек играет дальше.
    fn unmute(&mut self) {
        self.muted = false;
        self.ui.set_muted(false);
        self.ui.set_volume(self.volume);
        self.playback.set_gain(output_gain(self.system_volume, self.volume));
        self.apply_play_state();
    }

    /// Звук убран значком или громкостью: трек стоит, пока его не вернут.
    fn silenced(&self) -> bool {
        self.muted || self.volume <= 0.0
    }

    /// Трек включили, а громкость на нуле: он ждёт звука (`apply_play_state`), кнопка уже
    /// на «пауза», и тишина похожа на поломку - сообщение над футером (просьба пользователя
    /// 28.12.2026). Выключенный значком звук «играть» включает сам, остаётся громкость 0
    /// (на Android - громкость музыки системы).
    fn remind_volume(&mut self) {
        if self.want_play && self.silenced() {
            self.notify(tr("Громкость на нуле - прибавьте звук", "Volume is at zero - turn it up"));
        }
    }

    /// Пускает или ставит на паузу открытый трек: играет он, только если главная кнопка
    /// на «играть» и звук не убран.
    fn apply_play_state(&mut self) {
        let run = self.want_play
            && !self.silenced()
            && self.playback.has_track()
            && !self.playback.is_finished();
        if run {
            self.playback.resume();
            self.wake();
        } else {
            self.playback.pause();
        }
    }

    /// Пускает шаги плеера: при видимом окне - кадры (таймер `ticking` окна, 33 мс), при
    /// спрятанном - только движок, раз в `ENGINE_STEP`: кадров никто не видит.
    pub(crate) fn wake(&mut self) {
        if !self.window_hidden {
            self.ui.set_ticking(true);
        } else if !self.engine_timer.running() {
            self.engine_timer.start(TimerMode::Repeated, ENGINE_STEP, || {
                with_app(App::engine_tick);
            });
        }
    }

    /// Окно спрятали или снова показали. Спрятанному кадры не нужны: таймер окна стоит, трек
    /// ведёт движок. Показанное сразу догоняет время, полосу и эквалайзер.
    pub fn set_window_hidden(&mut self, hidden: bool) {
        self.window_hidden = hidden;
        if hidden {
            self.ui.set_ticking(false);
            if self.want_play || self.playback.is_playing() {
                self.wake();
            }
        } else {
            self.engine_timer.stop();
            self.shown_time = None;
            self.show_time();
            // Нечего показывать - первый же кадр выключит таймер сам.
            self.ui.set_ticking(true);
        }
    }

    /// Шаг движка, окно для него не нужно: конец трека и переход к следующему, счёт
    /// прослушиваний, место для продолжения, панель системы.
    pub fn engine_tick(&mut self) {
        if self.playback.is_finished() {
            self.track_finished();
        }
        self.check_output();
        let playing = self.playback.is_playing();
        if playing {
            if self.listen.advance(self.playback.position(), self.duration) {
                self.count_listen();
            }
            self.remember_place(false);
        }
        if self.window_hidden {
            // При видимом окне это делает кадр (`show_time`).
            self.sync_media();
            if !playing && !self.want_play {
                self.engine_timer.stop();
            }
        }
        self.quit_if_idle();
    }

    /// Кадр окна, пока что-то играет или полосы эквалайзера опадают. Эквалайзер выключен
    /// (раздел «ОПТИМИЗАЦИЯ») - спектр не считается.
    pub fn frame(&mut self) {
        self.engine_tick();
        let playing = self.playback.is_playing();
        let equalizer = self.settings.equalizer;
        if equalizer {
            if playing {
                let sample_rate = self.playback.latest_samples(&mut self.samples);
                self.spectrum.update(&self.samples, sample_rate);
            } else {
                self.spectrum.fall();
            }
            for (index, &level) in self.spectrum.levels().iter().enumerate() {
                let shown = self.bars.row_data(index).unwrap_or_default();
                if (shown - level).abs() > BAR_EPSILON || (level == 0.0 && shown != 0.0) {
                    self.bars.set_row_data(index, level);
                }
            }
        }
        self.show_time();

        if !playing && (!equalizer || self.spectrum.is_silent()) {
            self.ui.set_ticking(false);
        }
    }

    /// Трек доигран. Дальше - по режиму повтора: следующий по очереди (после последнего -
    /// тишина или снова первый), тот же трек или остановка.
    fn track_finished(&mut self) {
        let (position, len) = self.order_position();
        let next = match after_track(self.settings.repeat, position, len) {
            After::Queue(position) => self.play_order().get(position).copied(),
            After::Same => self.current,
            After::Stop => None,
        };
        match next {
            Some(next) => self.play_index(next),
            None => {
                self.playback.stop();
                self.set_playing(false);
                self.show_time();
            }
        }
    }

    /// Положение главной кнопки; сам трек пускает `apply_play_state` с учётом громкости.
    pub(crate) fn set_playing(&mut self, playing: bool) {
        self.check_output();
        self.want_play = playing;
        self.ui.set_playing(playing);
        self.apply_play_state();
        self.remember_place(true);
        self.sync_media();
    }

    /// Время у полосы (текст меняется раз в секунду), сама полоса и закладка, на которой трек.
    pub fn show_time(&mut self) {
        let progress = progress(self.position(), self.duration);
        if self.ui.get_progress() != progress {
            self.ui.set_progress(progress);
        }
        let position = self.position().as_secs();
        let total = self.duration.map(|duration| duration.as_secs());
        if self.shown_time != Some((position, total)) {
            self.shown_time = Some((position, total));
            let left = self.settings.time_left;
            self.ui.set_now_time(text::time_label(position, total, left).into());
            self.ui.set_now_time_template(text::time_template(total).into());
            self.ui.set_now_elapsed(text::elapsed_label(position, total, left).into());
            self.ui.set_now_total(total.map(text::clock).unwrap_or_default().into());
            self.show_editor_position();
        }
        self.show_current_chapter();
        self.sync_media();
    }

    /// Щелчок по времени: «прошло» и «-осталось» меняются местами, как у YouTube; выбор помнится.
    pub fn toggle_time_left(&mut self) {
        self.settings.time_left = !self.settings.time_left;
        self.save_settings();
        self.shown_time = None;
        self.show_time();
    }

    /// Обложка читается и уменьшается в фоне (для футера и крупнее, для экрана «Сейчас играет»),
    /// по ней же подбирается акцентный цвет. Не нашлась - заглушка и белый акцент.
    pub(crate) fn load_cover(&mut self, path: PathBuf) {
        let generation = self.cover_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let counter = self.cover_generation.clone();
        let ui = self.ui.as_weak();
        // В настоящих пикселях: на HiDPI картинка крупнее.
        let scale = self.ui.window().scale_factor();
        let sides = [COVER_SIZE, LARGE_COVER_SIZE].map(|size| (size * scale).ceil() as u32);
        let art_target = self.media_art_target();
        thread::spawn(move || {
            let loaded = read_covers(&path, &sides, art_target).and_then(|covers| {
                let [small, large] = <[cover::Cover; 2]>::try_from(covers).ok()?;
                let accent = accent_color(&small.rgba);
                let pixels = |cover: &cover::Cover| {
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&cover.rgba, cover.width, cover.height)
                };
                Some((pixels(&small), pixels(&large), accent))
            });
            let _ = ui.upgrade_in_event_loop(move |ui| {
                if counter.load(Ordering::SeqCst) != generation {
                    return;
                }
                match loaded {
                    Some((pixels, large, accent)) => {
                        ui.set_cover(Image::from_rgba8(pixels));
                        ui.set_cover_large(Image::from_rgba8(large));
                        ui.set_has_cover(true);
                        show_accent(&ui, accent);
                    }
                    None => {
                        ui.set_has_cover(false);
                        show_accent(&ui, DEFAULT_ACCENT);
                    }
                }
            });
        });
    }
}

/// Обложка в размерах `sides`. С `art_target` (трек и путь без расширения) картинка из тега
/// ещё и записывается в файл для панели (MPRIS `mpris:artUrl`).
fn read_covers(path: &Path, sides: &[u32], art_target: Option<(u64, PathBuf)>) -> Option<Vec<cover::Cover>> {
    let Some((id, base)) = art_target else {
        return cover::read_cover_sizes(path, sides);
    };
    let (covers, original) = cover::read_cover_sizes_with_original(path, sides)?;
    let file = base.with_extension(original.extension);
    if platform::write_art(&file, &original.data) {
        in_main_thread(move |app| app.media_art_ready(id, file));
    }
    Some(covers)
}

pub fn repeat_to_ui(repeat: Repeat) -> RepeatMode {
    match repeat {
        Repeat::Off => RepeatMode::Off,
        Repeat::Queue => RepeatMode::Queue,
        Repeat::Track => RepeatMode::Track,
        Repeat::StopAfter => RepeatMode::StopAfter,
    }
}

/// Трек, который открывается в фоне: номер открытия и место, с которого он заиграет.
#[derive(Debug, Clone, Copy)]
pub struct Opening {
    pub generation: u64,
    pub at: Duration,
}

/// Очередь в случайном порядке для «Перемешать»: перестановка тех же номеров треков.
#[derive(Debug, Default)]
pub struct Shuffled {
    /// Очередь, из которой сделана перестановка: поменялась - пора перемешать заново.
    source: Vec<usize>,
    order: Vec<usize>,
}

impl Shuffled {
    /// Перемешивает `queue`; `first` (играющий трек), если он в очереди, - в начало.
    fn new(queue: &[usize], first: Option<usize>) -> Self {
        let mut order = queue.to_vec();
        fastrand::shuffle(&mut order);
        if let Some(at) = first.and_then(|first| order.iter().position(|&index| index == first)) {
            order[..=at].rotate_right(1);
        }
        Self {
            source: queue.to_vec(),
            order,
        }
    }

    fn made_from(&self, queue: &[usize]) -> bool {
        self.source == queue && self.order.len() == queue.len()
    }

    /// Перестановка этой очереди; сделана из другой - `None`.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn order_of(&self, queue: &[usize]) -> Option<&[usize]> {
        self.made_from(queue).then_some(self.order.as_slice())
    }

    /// Перестановка, сделанная раньше (плеер переехал в другой поток). Не те же треки, что в
    /// очереди, - пусто: очередь перемешается заново.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn restored(queue: &[usize], order: Vec<usize>) -> Self {
        let mut same = order.clone();
        same.sort_unstable();
        let mut wanted = queue.to_vec();
        wanted.sort_unstable();
        if same != wanted {
            return Self::default();
        }
        Self { source: queue.to_vec(), order }
    }
}

/// Акцентный цвет кнопок, полос и карточки играющего трека; окно переходит к нему плавно.
fn show_accent(ui: &AppWindow, accent: Accent) {
    let [r, g, b] = accent.color;
    ui.set_cover_accent(Color::from_rgb_u8(r, g, b));
    ui.set_cover_dark_text(accent.dark_text);
}

/// Что играет после доигранного трека.
#[derive(Debug, PartialEq, Eq)]
enum After {
    /// Трек очереди на этом месте.
    Queue(usize),
    /// Тот же трек сначала.
    Same,
    Stop,
}

/// Что дальше по режиму повтора: `position` - место доигранного трека в очереди длины `len`
/// (`None` - его там нет).
fn after_track(repeat: Repeat, position: Option<usize>, len: usize) -> After {
    let next = match repeat {
        Repeat::Off => position.map(|position| position + 1).filter(|&next| next < len),
        Repeat::Queue => neighbour(position, len, true),
        Repeat::Track => return After::Same,
        Repeat::StopAfter => None,
    };
    next.map_or(After::Stop, After::Queue)
}

/// Соседний трек по кругу. Ничего не играло - первый трек.
fn neighbour(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, forward) {
        (None, _) => 0,
        (Some(index), true) => (index + 1) % len,
        (Some(index), false) => (index + len - 1) % len,
    })
}

/// Куда перемотать. `None` - вперёд за конец трека.
fn seek_target(position: Duration, forward: bool, duration: Option<Duration>) -> Option<Duration> {
    if !forward {
        return Some(position.saturating_sub(SEEK_STEP));
    }
    let target = position + SEEK_STEP;
    match duration {
        Some(duration) if target >= duration => None,
        _ => Some(target),
    }
}

/// Момент трека для доли от 0 до 1 на полосе перемотки. `None` - самый конец трека.
fn seek_point(duration: Duration, fraction: f32) -> Option<Duration> {
    let target = duration.mul_f32(fraction.clamp(0.0, 1.0));
    (target < duration).then_some(target)
}

/// Сыгранная доля трека для полосы перемотки; длительность неизвестна - 0.
fn progress(position: Duration, duration: Option<Duration>) -> f32 {
    match duration {
        Some(duration) if !duration.is_zero() => (position.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbour_wraps_around_the_list() {
        assert_eq!(neighbour(Some(0), 3, true), Some(1));
        assert_eq!(neighbour(Some(2), 3, true), Some(0));
        assert_eq!(neighbour(Some(0), 3, false), Some(2));
        assert_eq!(neighbour(Some(1), 3, false), Some(0));
        assert_eq!(neighbour(None, 3, true), Some(0));
        assert_eq!(neighbour(None, 3, false), Some(0));
        assert_eq!(neighbour(None, 0, true), None);
    }

    #[test]
    fn shuffled_queue_keeps_tracks_and_starts_with_the_current_one() {
        let queue: Vec<usize> = (10..60).collect();

        let shuffled = Shuffled::new(&queue, Some(42));

        assert_eq!(shuffled.order[0], 42);
        let mut sorted = shuffled.order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, queue);
        assert!(shuffled.made_from(&queue));
        assert!(!shuffled.made_from(&queue[1..]));
        // Трека нет в очереди - просто перестановка.
        assert_eq!(Shuffled::new(&queue, Some(7)).order.len(), queue.len());
        assert!(Shuffled::new(&[], Some(1)).order.is_empty());
    }

    #[test]
    fn repeat_modes_pick_what_plays_next() {
        assert_eq!(after_track(Repeat::Off, Some(0), 3), After::Queue(1));
        assert_eq!(after_track(Repeat::Off, Some(2), 3), After::Stop);
        assert_eq!(after_track(Repeat::Off, None, 3), After::Stop);
        assert_eq!(after_track(Repeat::Queue, Some(2), 3), After::Queue(0));
        assert_eq!(after_track(Repeat::Queue, None, 3), After::Queue(0));
        assert_eq!(after_track(Repeat::Queue, None, 0), After::Stop);
        assert_eq!(after_track(Repeat::Track, Some(1), 3), After::Same);
        assert_eq!(after_track(Repeat::Track, None, 0), After::Same);
        assert_eq!(after_track(Repeat::StopAfter, Some(0), 3), After::Stop);
    }

    #[test]
    fn seek_back_stops_at_the_start() {
        let secs = Duration::from_secs;

        assert_eq!(seek_target(secs(25), false, Some(secs(60))), Some(secs(15)));
        assert_eq!(seek_target(secs(4), false, Some(secs(60))), Some(secs(0)));
    }

    #[test]
    fn seek_forward_past_the_end_means_next_track() {
        let secs = Duration::from_secs;

        assert_eq!(seek_target(secs(25), true, Some(secs(60))), Some(secs(35)));
        assert_eq!(seek_target(secs(50), true, Some(secs(60))), None);
        assert_eq!(seek_target(secs(55), true, Some(secs(60))), None);
        assert_eq!(seek_target(secs(500), true, None), Some(secs(510)));
    }

    #[test]
    fn seek_point_maps_fraction_to_time() {
        let secs = Duration::from_secs;

        assert_eq!(seek_point(secs(200), 0.0), Some(secs(0)));
        assert_eq!(seek_point(secs(200), 0.25), Some(secs(50)));
        assert_eq!(seek_point(secs(200), -0.5), Some(secs(0)));
        assert_eq!(seek_point(secs(200), 1.0), None);
        assert_eq!(seek_point(secs(200), 1.5), None);
    }

    #[test]
    fn progress_is_a_clamped_share_of_the_track() {
        let secs = Duration::from_secs;

        assert_eq!(progress(secs(50), Some(secs(200))), 0.25);
        assert_eq!(progress(secs(250), Some(secs(200))), 1.0);
        assert_eq!(progress(secs(50), Some(Duration::ZERO)), 0.0);
        assert_eq!(progress(secs(50), None), 0.0);
    }
}
