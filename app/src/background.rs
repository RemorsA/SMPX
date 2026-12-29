//! Android: музыка после того, как приложение смахнули из недавних, при включённом «Продолжить
//! воспроизведение после закрытия окна». Система закрывает активность и ждёт, пока вернётся
//! `android_main`, а с его потоком уходят окно и состояние плеера. Поэтому звук, панель
//! управления и очередь ([`Handover`]) переезжают в свой поток без окна (`play_in_background`):
//! там то же состояние `App` с окном, которое никогда не рисуется, - как у спрятанного окна,
//! трек ведёт движок. Приложение открыли снова - всё переезжает обратно
//! (`take_background_player`), звук не прерывается.

use std::path::PathBuf;
use std::time::Duration;

use player_core::playback::Playback;
use player_core::search::Query;
use player_core::stats::Listen;

use crate::app::{App, output_gain};
use crate::platform::MediaSession;
use crate::player_ui::Shuffled;

/// Плеер, переезжающий между потоками: открытый трек со звуком, панель, очередь.
/// Треки - путями: у другого потока свой список библиотеки, со своими номерами.
pub struct Handover {
    playback: Playback,
    media: Option<MediaSession>,
    path: PathBuf,
    /// Трек ещё не играет (отложен или не успел открыться): место, с которого он заиграет.
    waiting: Option<Duration>,
    want_play: bool,
    muted: bool,
    duration: Option<Duration>,
    queue: Vec<PathBuf>,
    queue_query: Option<Query>,
    /// Порядок «Перемешать»; пусто - очередь перемешается заново.
    shuffled: Vec<PathBuf>,
    listen: Listen,
    /// Открыт экран «Сейчас играет» (нажали на уведомление - он и откроется).
    now_open: bool,
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
impl App {
    /// Отдаёт плеер другому потоку. Без `always` - только при включённом «продолжить
    /// воспроизведение» и главной кнопке на «играть». Трека нет - `None`.
    pub(crate) fn take_handover(&mut self, always: bool) -> Option<Handover> {
        if !always && !(self.settings.keep_playing_on_close && self.want_play) {
            return None;
        }
        let path = self.current_path.clone()?;
        self.remember_place(true);
        let paths = |indices: &[usize]| -> Vec<PathBuf> {
            indices.iter().filter_map(|&index| self.tracks.get(index)).map(|track| track.path.clone()).collect()
        };
        let queue = paths(&self.queue);
        let shuffled = self.shuffled.order_of(&self.queue).map(paths).unwrap_or_default();
        let handover = Handover {
            playback: std::mem::take(&mut self.playback),
            media: self.media.take(),
            path,
            waiting: self.waiting_place(),
            want_play: self.want_play,
            muted: self.muted,
            duration: self.duration,
            queue,
            queue_query: self.queue_query.clone(),
            shuffled,
            listen: self.listen.clone(),
            now_open: self.ui.get_now_open(),
        };
        // Трек уехал вместе со звуком: его место здесь больше не пишется.
        self.current_path = None;
        self.opening = None;
        self.parked = None;
        self.want_play = false;
        Some(handover)
    }

    /// Плеер приехал из другого потока: панель - сразу, трек со звуком - когда прочитана
    /// библиотека (`adopt`).
    pub(crate) fn receive_handover(&mut self, mut handover: Handover) {
        self.media = handover.media.take();
        self.handover = Some(handover);
    }

    /// Библиотека прочитана, а плеер приехал из другого потока: тот же трек с того же места,
    /// очередь, «Перемешать», без паузы в звуке. Трека в библиотеке больше нет - музыка
    /// останавливается.
    pub(crate) fn adopt(&mut self, handover: Handover) {
        let find = |path: &PathBuf| self.tracks.iter().position(|track| &track.path == path);
        let Some(index) = find(&handover.path) else {
            return;
        };
        let queue: Vec<usize> = handover.queue.iter().filter_map(find).collect();
        let order: Vec<usize> = handover.shuffled.iter().filter_map(find).collect();
        self.shuffled = Shuffled::restored(&queue, order);
        self.queue = queue;
        self.queue_query = handover.queue_query;
        self.playback = handover.playback;
        self.playback.set_equalizer(self.settings.eq.active());
        match handover.waiting {
            // Трек не успел открыться: открывается заново с того же места. Звук выключается
            // после: «играть» его включает.
            Some(at) if handover.want_play => {
                self.play_index_at(index, at);
                self.restore_mute(handover.muted);
            }
            waiting => {
                self.restore_mute(handover.muted);
                self.duration = handover.duration.or(self.tracks[index].duration);
                self.show_track(index);
                self.listen = handover.listen;
                self.parked = waiting;
                self.load_cover(handover.path);
                self.set_playing(handover.want_play);
            }
        }
        self.ui.set_now_open(handover.now_open);
        self.shown_time = None;
        self.show_time();
    }

    /// Выключен ли звук значком - как было в другом потоке; громкость та же.
    fn restore_mute(&mut self, muted: bool) {
        self.muted = muted;
        self.ui.set_muted(muted);
        self.ui.set_volume(if muted { 0.0 } else { self.volume });
        self.playback.set_gain(if muted { 0.0 } else { output_gain(self.system_volume, self.volume) });
    }
}

#[cfg(target_os = "android")]
pub use android::{play_in_background, take_background_player};

#[cfg(target_os = "android")]
mod android {
    use std::sync::mpsc;
    use std::sync::{Mutex, PoisonError};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use slint::ComponentHandle;

    use super::Handover;
    use crate::app::App;
    use crate::{APP, AppWindow, Theme, with_app};

    /// Поток плеера без окна, пока он есть.
    static BACKGROUND: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

    /// Сколько ждать, пока плеер без окна отдаст звук: дольше - он завис, новое окно
    /// начинается без него.
    const TAKE_BACK_WAIT: Duration = Duration::from_secs(3);

    /// Звать, когда `android_main` вот-вот вернётся: плеер доигрывает в своём потоке.
    pub fn play_in_background(handover: Handover) {
        let spawned = std::thread::Builder::new().name("player".into()).spawn(move || {
            if let Err(err) = slint::platform::set_platform(Box::new(headless::Headless::default())) {
                eprintln!("плеер без окна не запустился: {err}");
                return;
            }
            let ui = match AppWindow::new() {
                Ok(ui) => ui,
                Err(err) => {
                    eprintln!("плеер без окна не запустился: {err}");
                    return;
                }
            };
            ui.global::<Theme>().set_touch(true);
            crate::start_with(&ui, || None, Some(handover));
            crate::window_shown(false);
            if let Err(err) = slint::run_event_loop_until_quit() {
                eprintln!("плеер без окна остановился: {err}");
            }
            with_app(App::before_exit);
            drop(APP.with(|app| app.borrow_mut().take()));
        });
        match spawned {
            Ok(handle) => *BACKGROUND.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle),
            Err(err) => eprintln!("плеер без окна не запустился: {err}"),
        }
    }

    /// Приложение открыли снова: плеер без окна отдаёт звук, панель и очередь и выходит.
    /// Его нет - `None`. Звать до `slint::android::init`: пока задачи Slint из других потоков
    /// уходят к нему.
    pub fn take_background_player() -> Option<Handover> {
        let handle = BACKGROUND.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        if handle.is_finished() {
            let _ = handle.join();
            return None;
        }
        let (sender, receiver) = mpsc::channel();
        let asked = slint::invoke_from_event_loop(move || {
            let _ = sender.send(with_app(|app| app.take_handover(true)).flatten());
            let _ = slint::quit_event_loop();
        });
        if asked.is_err() {
            return None;
        }
        let handover = receiver.recv_timeout(TAKE_BACK_WAIT).ok()?;
        // Состояние потока ещё убирается: новое окно - после.
        let _ = handle.join();
        handover
    }

    /// Платформа Slint без экрана: окно есть (на нём держится состояние плеера), но никогда
    /// не показывается. Цикл событий - таймеры Slint и задачи из других потоков (панель,
    /// фоновое открытие трека, скан).
    mod headless {
        use std::rc::Rc;
        use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
        use slint::{EventLoopError, PlatformError};

        type Job = Box<dyn FnOnce() + Send>;

        #[derive(Default)]
        struct Queue {
            jobs: Vec<Job>,
            quit: bool,
            /// Цикл кончился: задачи больше некому выполнить.
            closed: bool,
        }

        #[derive(Default)]
        struct Shared {
            queue: Mutex<Queue>,
            wake: Condvar,
        }

        fn lock(shared: &Shared) -> MutexGuard<'_, Queue> {
            shared.queue.lock().unwrap_or_else(PoisonError::into_inner)
        }

        #[derive(Default)]
        pub struct Headless {
            shared: Arc<Shared>,
        }

        /// Цикл кончился, в том числе паникой: новые задачи - ошибка, а не очередь в никуда.
        struct Closing<'a>(&'a Shared);

        impl Drop for Closing<'_> {
            fn drop(&mut self) {
                let mut queue = lock(self.0);
                queue.closed = true;
                queue.jobs.clear();
            }
        }

        impl Platform for Headless {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }

            fn run_event_loop(&self) -> Result<(), PlatformError> {
                let _closing = Closing(&self.shared);
                loop {
                    slint::platform::update_timers_and_animations();
                    let jobs = std::mem::take(&mut lock(&self.shared).jobs);
                    for job in jobs {
                        job();
                    }
                    let queue = lock(&self.shared);
                    if queue.quit {
                        return Ok(());
                    }
                    if !queue.jobs.is_empty() {
                        continue;
                    }
                    match slint::platform::duration_until_next_timer_update() {
                        Some(wait) => drop(self.shared.wake.wait_timeout(queue, wait)),
                        None => drop(self.shared.wake.wait(queue)),
                    }
                }
            }

            fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
                Some(Box::new(Proxy(Arc::clone(&self.shared))))
            }
        }

        struct Proxy(Arc<Shared>);

        impl EventLoopProxy for Proxy {
            fn quit_event_loop(&self) -> Result<(), EventLoopError> {
                lock(&self.0).quit = true;
                self.0.wake.notify_one();
                Ok(())
            }

            fn invoke_from_event_loop(&self, job: Job) -> Result<(), EventLoopError> {
                let mut queue = lock(&self.0);
                if queue.closed {
                    return Err(EventLoopError::EventLoopTerminated);
                }
                queue.jobs.push(job);
                drop(queue);
                self.0.wake.notify_one();
                Ok(())
            }
        }
    }
}

/// Звук, панель и очередь уходят в другой поток целиком: всё это должно быть `Send`.
#[allow(dead_code)]
fn assert_send() {
    fn send<T: Send>() {}
    send::<Handover>();
}
