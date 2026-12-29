//! Оболочка Android: точка входа `android_main` (её зовёт `NativeActivity` через
//! android-activity), своя папка данных приложения, тема и язык системы, крупные цели касания.
//! Сам плеер - в библиотеке `smpx`, как и у оболочки Linux (`app/src/main.rs`).

#![cfg(target_os = "android")]

use std::ffi::{c_char, c_int};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::sync::{Mutex, Once, PoisonError, mpsc};
use std::time::Duration;

use slint::ComponentHandle;
use slint::android::AndroidApp;
use slint::android::android_activity::ndk::configuration::UiModeNight;
use slint::android::android_activity::{MainEvent, PollEvent};
use smpx::{AppWindow, Handover, Theme};

/// Метка строк плеера в logcat: `adb logcat -s smpx`.
const LOG_TAG: &std::ffi::CStr = c"smpx";

/// Знак «поток logcat дописал всё» (`log_to_logcat`) - для `flush_log` перед выходом.
static LOG_DONE: Mutex<Option<mpsc::Receiver<()>>> = Mutex::new(None);

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    // Процесс тот же, что в прошлый раз (плеер доигрывал без окна): logcat уже подключён.
    static LOG: Once = Once::new();
    LOG.call_once(|| *LOG_DONE.lock().unwrap_or_else(PoisonError::into_inner) = log_to_logcat());
    // Плеер без окна отдаёт звук новому окну - до платформы Slint этого окна.
    let handover = smpx::take_background_player();
    let kept = run(app, handover).unwrap_or_else(|err| {
        eprintln!("плеер не запустился: {err}");
        None
    });
    // Активность закрыта (`Destroy`), место уже запомнено в `run`; её окна и её самой больше нет.
    smpx::platform::set_activity(std::ptr::null_mut());
    if let Some(handover) = kept {
        // Смахнули из недавних при «продолжить воспроизведение»: музыка доигрывает без окна,
        // процесс держит служба игры в фоне. Следующий запуск снова позовёт `android_main` в нём.
        smpx::play_in_background(handover);
        return;
    }
    // Иначе выходим: следующий запуск - с чистого процесса.
    // Только `_exit`, не `std::process::exit`: тот зовёт `atexit` и деструкторы C++, пока
    // потоки отрисовки системы (hwui, драйвер GPU) ещё работают, и процесс падает с SIGABRT.
    flush_log(LOG_DONE.lock().unwrap_or_else(PoisonError::into_inner).take());
    // SAFETY: всё нужное уже сохранено, остальные потоки процесса бросаются вместе с ним.
    unsafe { libc::_exit(0) }
}

/// Окно плеера, пока жива активность. Возвращает плеер, который доиграет без окна.
fn run(app: AndroidApp, handover: Option<Handover>) -> Result<Option<Handover>, slint::PlatformError> {
    // Настройки и данные - в папке приложения (удаляется вместе с ним), до первого чтения.
    match app.internal_data_path() {
        Some(dir) => {
            player_core::paths::set_base(&dir);
        }
        None => eprintln!("система не дала папку приложения: настройки не сохранятся"),
    }
    let config = app.config();
    let dark = match config.ui_mode_night() {
        UiModeNight::Yes => Some(true),
        UiModeNight::No => Some(false),
        _ => None,
    };
    if let Some(language) = config.language() {
        smpx::set_system_locale(language);
    }

    // Через окно активности идёт вибрация (`platform::haptic`) и уход в фон по «Назад».
    smpx::platform::set_activity(app.activity_as_ptr());
    // Окно есть, только пока приложение на экране: свернули или погас экран - система его
    // забирает, музыку дальше ведёт движок плеера (служба игры в фоне держит процесс).
    slint::android::init_with_event_listener(app, |event| match event {
        PollEvent::Main(MainEvent::InitWindow { .. }) => smpx::window_shown(true),
        PollEvent::Main(MainEvent::TerminateWindow { .. }) => smpx::window_shown(false),
        _ => {}
    })
    .map_err(|err| slint::PlatformError::Other(err.to_string()))?;
    let ui = AppWindow::new()?;
    ui.global::<Theme>().set_touch(true);
    smpx::start_with(&ui, || dark, handover);
    smpx::run_and_hand_over(ui)
}

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// stdout и stderr - в logcat. На Android они по умолчанию уходят в никуда, а плеер пишет
/// ошибки через `eprintln!`, сообщение паники - тоже в stderr. Возвращает знак «поток
/// дописал всё» для `flush_log`.
fn log_to_logcat() -> Option<mpsc::Receiver<()>> {
    const ANDROID_LOG_INFO: c_int = 4;
    let mut fds = [0 as c_int; 2];
    // SAFETY: `pipe` заполняет оба дескриптора; `dup2` ставит пишущий конец на место 1 и 2,
    // после этого свой экземпляр пишущего конца не нужен.
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return None;
        }
        libc::dup2(fds[1], 1);
        libc::dup2(fds[1], 2);
        libc::close(fds[1]);
    }
    // SAFETY: читающий конец только что создан и больше никому не принадлежит.
    let reader = BufReader::new(unsafe { File::from_raw_fd(fds[0]) });
    let (done, done_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("logcat".into())
        .spawn(move || {
            for line in reader.split(b'\n').map_while(Result::ok) {
                let mut text: Vec<u8> = line.into_iter().filter(|&byte| byte != 0).collect();
                text.push(0);
                // SAFETY: метка и текст - строки с нулём на конце, живут до конца вызова.
                unsafe { __android_log_write(ANDROID_LOG_INFO, LOG_TAG.as_ptr(), text.as_ptr().cast()) };
            }
            let _ = done.send(());
        })
        .ok()?;
    Some(done_rx)
}

/// Перед `_exit`: закрыть stdout и stderr и дождаться, пока поток logcat перешлёт
/// последние строки (не дольше полсекунды).
fn flush_log(done: Option<mpsc::Receiver<()>>) {
    let _ = std::io::stdout().flush();
    // SAFETY: после этого в 1 и 2 никто не пишет: процесс сейчас завершится; поток logcat
    // видит конец канала, когда закрыт последний пишущий конец.
    unsafe {
        libc::close(1);
        libc::close(2);
    }
    if let Some(done) = done {
        let _ = done.recv_timeout(Duration::from_millis(500));
    }
}
