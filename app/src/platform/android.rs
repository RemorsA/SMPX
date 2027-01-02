//! Android: то же, что у `linux`, своими средствами, через Java (`java`): доступ ко всем
//! файлам и папка Music (этап 2 плана `.claude/android-plan.md`), панель управления музыкой и
//! игра в фоне - мост `io.github.remorsa.smpx.Bridge` из `android/java` (этап 3). Тема приходит
//! из `AndroidApp::config()` в оболочке. Системного выбора папки нет: «Выбрать…» даёт папку
//! Music, другой путь вводится в поле. На компьютере (тест вида) Java нет: всё - заглушки.

use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::media::{Snapshot, Status, TrackMeta};

/// Панель управления музыкой: `MediaSession` Android (шторка, экран блокировки, гарнитура,
/// часы) и уведомление службы игры в фоне - всё в Java-мосте `Bridge`. Туда уходит только то,
/// что панель показывает, и только когда оно меняется; место - вместе со снимком и при
/// перемотке, между ними система считает его сама.
pub struct MediaSession {
    /// Последнее место от `set_position`: уходит с ближайшим снимком.
    position: Cell<Duration>,
    sent: RefCell<Option<Panel>>,
    /// Папка кэша приложения (её даёт мост): туда пишутся обложки для панели. `None` - моста нет.
    art_dir: Option<PathBuf>,
    art_file: Option<PathBuf>,
}

/// Что из снимка видно в панели: громкость, повтор и «Перемешать» ей не нужны.
#[derive(Clone, PartialEq)]
struct Panel {
    status: Status,
    sounding: bool,
    track: Option<Arc<TrackMeta>>,
    /// `CAN_*` моста.
    flags: i32,
}

/// Что можно сделать сейчас - те же числа, что `Bridge.CAN_*`.
const CAN_PLAY: i32 = 1;
const CAN_PAUSE: i32 = 2;
const CAN_STEP: i32 = 4;
const CAN_SEEK: i32 = 8;

impl Panel {
    fn new(snapshot: &Snapshot) -> Self {
        let flag = |on: bool, flag: i32| if on { flag } else { 0 };
        Self {
            status: snapshot.status,
            sounding: snapshot.sounding,
            track: snapshot.track.clone(),
            flags: flag(snapshot.can_play, CAN_PLAY)
                | flag(snapshot.can_pause, CAN_PAUSE)
                | flag(snapshot.can_step, CAN_STEP)
                | flag(snapshot.can_seek, CAN_SEEK),
        }
    }
}

impl MediaSession {
    /// Окно из панели открывает сама система (уведомление ведёт в активность): `raise` не нужен.
    pub fn start(_raise: impl Fn() + Send + Sync + 'static) -> Self {
        #[cfg(target_os = "android")]
        let art_dir = java::bridge_start().map_err(|err| eprintln!("панель управления музыкой не запущена: {err}")).ok();
        #[cfg(not(target_os = "android"))]
        let art_dir = None;
        Self { position: Cell::new(Duration::ZERO), sent: RefCell::new(None), art_dir, art_file: None }
    }

    pub fn update(&self, snapshot: Snapshot) {
        let panel = Panel::new(&snapshot);
        if self.sent.borrow().as_ref() == Some(&panel) {
            return;
        }
        #[cfg(target_os = "android")]
        if self.art_dir.is_some()
            && let Err(err) = java::bridge_update(&panel, self.position.get())
        {
            eprintln!("панель управления музыкой не обновлена: {err}");
            return;
        }
        *self.sent.borrow_mut() = Some(panel);
    }

    pub fn set_position(&self, position: Duration) {
        self.position.set(position);
    }

    pub fn seeked(&self, position: Duration) {
        self.position.set(position);
        #[cfg(target_os = "android")]
        if self.art_dir.is_some()
            && let Err(err) = java::bridge_position(position)
        {
            eprintln!("место в панели управления не обновлено: {err}");
        }
    }

    /// Куда записать обложку трека `id` (расширение допишет `write_art`).
    pub fn art_base(&self, id: u64) -> Option<PathBuf> {
        Some(self.art_dir.as_ref()?.join(format!("panel-cover-{id}")))
    }

    /// Обложка трека записана: прежняя картинка больше не нужна.
    pub fn art_written(&mut self, file: PathBuf) {
        if let Some(old) = self.art_file.replace(file)
            && Some(&old) != self.art_file.as_ref()
        {
            let _ = std::fs::remove_file(old);
        }
    }
}

impl Drop for MediaSession {
    /// Плеер выходит: уведомление, служба и сессия убираются сразу (процесс сейчас кончится).
    fn drop(&mut self) {
        if let Some(file) = self.art_file.take() {
            let _ = std::fs::remove_file(file);
        }
        #[cfg(target_os = "android")]
        if self.art_dir.is_some()
            && let Err(err) = java::bridge_shutdown()
        {
            eprintln!("панель управления музыкой не закрыта: {err}");
        }
    }
}

/// Обложка из тега как есть - файлом для моста (он сам её уменьшит).
pub fn write_art(file: &Path, data: &[u8]) -> bool {
    #[cfg(target_os = "android")]
    {
        let written = std::fs::write(file, data).is_ok();
        if !written {
            let _ = std::fs::remove_file(file);
        }
        written
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (file, data);
        false
    }
}

/// Мосту обложка передаётся простым путём, без `file://`.
pub fn art_url(file: &Path) -> String {
    #[cfg(target_os = "android")]
    return file.to_string_lossy().into_owned();
    #[cfg(not(target_os = "android"))]
    {
        let _ = file;
        String::new()
    }
}

/// «Назад» на главном экране: приложение уходит в фон (как «Домой»), музыка играет дальше.
/// Без этого система закрыла бы активность, а с ней и плеер.
pub fn send_to_back() {
    #[cfg(target_os = "android")]
    if let Err(err) = java::send_to_back() {
        eprintln!("приложение не ушло в фон: {err}");
    }
}

/// Команды из Java-моста (`Bridge.command`) - те же числа, что `Bridge.PLAY` и дальше.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn run_command(app: &mut crate::app::App, code: i32, arg: i64) {
    const PLAY: i32 = 1;
    const PAUSE: i32 = 2;
    const NEXT: i32 = 3;
    const PREVIOUS: i32 = 4;
    const STOP: i32 = 5;
    const SEEK_TO: i32 = 6;
    match code {
        PLAY => app.media_play(),
        PAUSE => app.media_pause(),
        NEXT => app.step(true),
        PREVIOUS => app.step(false),
        STOP => app.media_stop(),
        SEEK_TO => app.media_set_position(Duration::from_millis(u64::try_from(arg).unwrap_or(0))),
        _ => eprintln!("неизвестная команда панели: {code}"),
    }
}

/// Тема системы. Пока не читается: окно тёмное, пока не выбрали тему в настройках.
pub struct SystemTheme;

impl SystemTheme {
    pub fn watch(_on_change: impl Fn(bool) + Send + 'static) -> Self {
        Self
    }

    pub fn first(&self) -> Option<bool> {
        None
    }
}

/// «Доступ ко всем файлам» (`MANAGE_EXTERNAL_STORAGE`). Без него плееру в общей памяти видны
/// папки, но не файлы других приложений: скан находит ноль треков.
pub fn file_access() -> bool {
    #[cfg(target_os = "android")]
    return java::file_access().unwrap_or_else(|err| {
        eprintln!("доступ к файлам не проверен: {err}");
        false
    });
    #[cfg(not(target_os = "android"))]
    true
}

/// Открывает экран системы с переключателем доступа для этого приложения; `false` - не открылся.
/// Ответа экран не присылает: дали ли доступ - спрашивать `file_access`.
pub fn request_file_access() -> bool {
    #[cfg(target_os = "android")]
    return java::request_file_access()
        .map_err(|err| eprintln!("экран доступа к файлам не открылся: {err}"))
        .is_ok();
    #[cfg(not(target_os = "android"))]
    false
}

/// Активность (`NativeActivity`, глобальная ссылка JNI): через её окно идёт вибрация, через неё
/// же приложение уходит в фон.
/// Ставит оболочка при запуске; не поставлена - вибрации нет.
#[cfg(target_os = "android")]
static ACTIVITY: std::sync::atomic::AtomicPtr<std::ffi::c_void> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// Оболочка отдаёт активность (`AndroidApp::activity_as_ptr`): она живёт, пока живёт процесс.
#[cfg(target_os = "android")]
pub fn set_activity(activity: *mut std::ffi::c_void) {
    ACTIVITY.store(activity, std::sync::atomic::Ordering::Relaxed);
}

/// Отклик вибрацией, как у системных элементов: `View.performHapticFeedback` окна, так что
/// выключенная в системе «Вибрация при касании» выключает и его.
pub fn haptic(kind: super::Haptic) {
    #[cfg(target_os = "android")]
    if let Err(err) = java::haptic(kind) {
        eprintln!("вибрация не сработала: {err}");
    }
    #[cfg(not(target_os = "android"))]
    let _ = kind;
}

/// Громкость музыки в системе (поток `STREAM_MUSIC`), проценты: ползунок плеера - это она,
/// а кнопки громкости телефона двигают ползунок. `None` - не прочиталась.
pub fn system_volume() -> Option<f32> {
    #[cfg(target_os = "android")]
    return java::media_volume()
        .map_err(|err| eprintln!("громкость системы не прочитана: {err}"))
        .ok()
        .map(|(index, min, max)| volume_percent(index, min, max));
    #[cfg(not(target_os = "android"))]
    None
}

/// Ставит громкость музыки в системе: ближайший шаг к `percent`.
pub fn set_system_volume(percent: f32) {
    #[cfg(target_os = "android")]
    if let Err(err) = java::media_volume().and_then(|(_, min, max)| java::set_media_volume(volume_step(percent, min, max))) {
        eprintln!("громкость системы не поставлена: {err}");
    }
    #[cfg(not(target_os = "android"))]
    let _ = percent;
}

/// Шаг громкости системы (от `min` до `max`) - в проценты ползунка.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn volume_percent(index: i32, min: i32, max: i32) -> f32 {
    if max <= min {
        return 0.0;
    }
    (index.clamp(min, max) - min) as f32 * 100.0 / (max - min) as f32
}

/// Проценты ползунка - в ближайший шаг громкости системы; выше нуля - хотя бы первый шаг,
/// иначе ползунок на 2% молчит.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn volume_step(percent: f32, min: i32, max: i32) -> i32 {
    let span = (max - min).max(0) as f32;
    let step = (percent.clamp(0.0, 100.0) / 100.0 * span).round() as i32;
    let step = if percent > 0.0 { step.max(1) } else { step };
    min + step.min(max - min)
}

pub mod dialogs {
    use std::path::{Path, PathBuf};

    use super::super::{Filter, Picked, Storage};

    /// Системное окно выбора папки (`FolderActivity`, `ACTION_OPEN_DOCUMENT_TREE`), начинает с
    /// `start` или с папки Music. Ждёт ответа - звать в своём потоке. Окна в системе нет -
    /// `NoWindow`: тогда своё окно плеера (`folders_ui`, памяти - `storage`).
    pub fn pick_folder(_title: &str, start: Option<&Path>) -> Picked {
        #[cfg(target_os = "android")]
        {
            super::java::pick_folder(start).unwrap_or_else(|err| {
                eprintln!("окно выбора папки не открылось: {err}");
                Picked::Cancelled
            })
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = start;
            Picked::Cancelled
        }
    }

    /// Память телефона (родитель папки Music, обычно `/storage/emulated/0`) и карты памяти
    /// (`/storage/<UUID>`; `emulated` и `self` - та же память телефона). Вне Android - ничего.
    pub fn storage() -> Vec<Storage> {
        #[cfg(target_os = "android")]
        {
            use crate::i18n::tr;

            let mut found = Vec::new();
            match super::java::music_folder() {
                Ok(music) => {
                    if let Some(root) = music.parent() {
                        found.push(Storage { label: tr("Память телефона", "Phone storage").to_owned(), root: root.to_path_buf() });
                    }
                }
                Err(err) => eprintln!("память телефона не найдена: {err}"),
            }
            let mut cards: Vec<PathBuf> = std::fs::read_dir("/storage")
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| !matches!(entry.file_name().to_str(), Some("emulated" | "self")))
                        .map(|entry| entry.path())
                        .filter(|path| path.is_dir())
                        .collect()
                })
                .unwrap_or_default();
            cards.sort();
            let several = cards.len() > 1;
            for (number, root) in cards.into_iter().enumerate() {
                let label = tr("Карта памяти", "SD card");
                let label = if several { format!("{label} {}", number + 1) } else { label.to_owned() };
                found.push(Storage { label, root });
            }
            found
        }
        #[cfg(not(target_os = "android"))]
        Vec::new()
    }

    pub fn pick_file(_title: &str, _start: Option<&Path>, _filter: Filter<'_>) -> Option<PathBuf> {
        None
    }
}

/// Вызовы Java через JNI. Контекст - `Application`: его указатель android-activity кладёт в
/// ndk-context при запуске.
#[cfg(target_os = "android")]
mod java {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock, PoisonError, mpsc};
    use std::time::Duration;

    use jni::objects::{JClass, JObject, JString, JValue};
    use jni::refs::Global;
    use jni::sys::{jint, jlong};
    use jni::{Env, JavaVM, NativeMethod, jni_sig, jni_str};

    use crate::platform::Picked;

    type Result<T> = std::result::Result<T, jni::errors::Error>;

    /// `Intent.FLAG_ACTIVITY_NEW_TASK`: экран открывается не из активности, а из `Application`.
    const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

    fn with_app<T>(f: impl FnOnce(&mut Env, &JObject) -> Result<T>) -> Result<T> {
        let context = ndk_context::android_context();
        // SAFETY: указатель на JavaVM процесса от android-activity, живёт до конца процесса.
        let vm = JavaVM::singleton().unwrap_or_else(|_| unsafe { JavaVM::from_raw(context.vm().cast()) });
        vm.attach_current_thread(|env| {
            // SAFETY: глобальная ссылка на Application, android-activity её не удаляет до конца
            // процесса; `JObject` ссылку не освобождает.
            let app = unsafe { JObject::from_raw(env, context.context().cast()) };
            let result = f(env, &app);
            // Исключение Java не оставлять висеть: следующий вызов JNI с ним падает.
            if env.exception_check() {
                env.exception_describe();
                env.exception_clear();
            }
            result
        })
    }

    /// `HapticFeedbackConstants`: первые четыре - с API 21, `TOGGLE_*` - с API 34.
    const LONG_PRESS: i32 = 0;
    const CLOCK_TICK: i32 = 4;
    const CONTEXT_CLICK: i32 = 6;
    const TOGGLE_ON: i32 = 21;
    const TOGGLE_OFF: i32 = 22;
    /// `AudioManager.STREAM_MUSIC`.
    const STREAM_MUSIC: i32 = 3;

    fn sdk_int(env: &mut Env) -> Result<i32> {
        static SDK: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
        if let Some(sdk) = SDK.get() {
            return Ok(*sdk);
        }
        let sdk = env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i()?;
        Ok(*SDK.get_or_init(|| sdk))
    }

    pub fn haptic(kind: super::super::Haptic) -> Result<()> {
        use super::super::Haptic;
        let activity = super::ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
        if activity.is_null() {
            return Ok(());
        }
        with_app(|env, _| {
            let toggles = sdk_int(env)? >= 34;
            let constant = match kind {
                Haptic::Tick => CLOCK_TICK,
                Haptic::LongPress => LONG_PRESS,
                Haptic::ToggleOn if toggles => TOGGLE_ON,
                Haptic::ToggleOff if toggles => TOGGLE_OFF,
                Haptic::ToggleOn | Haptic::ToggleOff => CONTEXT_CLICK,
            };
            // SAFETY: глобальная ссылка на активность из `set_activity`, живёт до конца процесса.
            let activity = unsafe { JObject::from_raw(env, activity.cast()) };
            let window = env.call_method(&activity, jni_str!("getWindow"), jni_sig!("()Landroid/view/Window;"), &[])?.l()?;
            // `peekDecorView`, а не `getDecorView`: тот может строить окно, а мы не в потоке UI Java.
            let view = env.call_method(&window, jni_str!("peekDecorView"), jni_sig!("()Landroid/view/View;"), &[])?.l()?;
            if view.is_null() {
                return Ok(());
            }
            env.call_method(&view, jni_str!("performHapticFeedback"), jni_sig!("(I)Z"), &[JValue::Int(constant)])?;
            Ok(())
        })
    }

    fn audio_manager<'local>(env: &mut Env<'local>, app: &JObject) -> Result<JObject<'local>> {
        let name = JString::new(env, "audio")?;
        env.call_method(app, jni_str!("getSystemService"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"), &[JValue::Object(&name)])?
            .l()
    }

    /// Шаг громкости музыки сейчас, наименьший и наибольший.
    pub fn media_volume() -> Result<(i32, i32, i32)> {
        with_app(|env, app| {
            let audio = audio_manager(env, app)?;
            let stream = [JValue::Int(STREAM_MUSIC)];
            let index = env.call_method(&audio, jni_str!("getStreamVolume"), jni_sig!("(I)I"), &stream)?.i()?;
            let min = env.call_method(&audio, jni_str!("getStreamMinVolume"), jni_sig!("(I)I"), &stream)?.i()?;
            let max = env.call_method(&audio, jni_str!("getStreamMaxVolume"), jni_sig!("(I)I"), &stream)?.i()?;
            Ok((index, min, max))
        })
    }

    pub fn set_media_volume(index: i32) -> Result<()> {
        with_app(|env, app| {
            let audio = audio_manager(env, app)?;
            env.call_method(
                &audio,
                jni_str!("setStreamVolume"),
                jni_sig!("(III)V"),
                &[JValue::Int(STREAM_MUSIC), JValue::Int(index), JValue::Int(0)],
            )?;
            Ok(())
        })
    }

    pub fn file_access() -> Result<bool> {
        with_app(|env, _| {
            env.call_static_method(
                jni_str!("android/os/Environment"),
                jni_str!("isExternalStorageManager"),
                jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
    }

    /// Экран «Доступ ко всем файлам» сразу для этого приложения, не вышло - общий список.
    pub fn request_file_access() -> Result<()> {
        with_app(|env, app| {
            let package = env.call_method(app, jni_str!("getPackageName"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
            let prefix = JString::new(env, "package:")?;
            let text = env
                .call_method(
                    &prefix,
                    jni_str!("concat"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
                    &[JValue::Object(&package)],
                )?
                .l()?;
            let uri = env
                .call_static_method(
                    jni_str!("android/net/Uri"),
                    jni_str!("parse"),
                    jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                    &[JValue::Object(&text)],
                )?
                .l()?;
            let for_app = JString::new(env, "android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION")?;
            let intent = env.new_object(
                jni_str!("android/content/Intent"),
                jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
                &[JValue::Object(&for_app), JValue::Object(&uri)],
            )?;
            if start_activity(env, app, &intent).is_ok() {
                return Ok(());
            }
            env.exception_clear();
            let list = JString::new(env, "android.settings.MANAGE_ALL_FILES_ACCESS_PERMISSION")?;
            let intent =
                env.new_object(jni_str!("android/content/Intent"), jni_sig!("(Ljava/lang/String;)V"), &[JValue::Object(&list)])?;
            start_activity(env, app, &intent)
        })
    }

    fn start_activity(env: &mut Env, app: &JObject, intent: &JObject) -> Result<()> {
        env.call_method(
            intent,
            jni_str!("addFlags"),
            jni_sig!("(I)Landroid/content/Intent;"),
            &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
        )?;
        env.call_method(app, jni_str!("startActivity"), jni_sig!("(Landroid/content/Intent;)V"), &[JValue::Object(intent)])?;
        Ok(())
    }

    /// Класс моста `io.github.remorsa.smpx.Bridge` (`android/java`), когда он запущен.
    static BRIDGE: OnceLock<Global<JClass<'static>>> = OnceLock::new();

    /// Грузит мост, отдаёт ему `command` и запускает. Возвращает папку кэша приложения.
    /// Классы APK `FindClass` из потока Rust не видит: их грузит загрузчик классов приложения.
    pub fn bridge_start() -> Result<PathBuf> {
        with_app(|env, app| {
            let loader = env.call_method(app, jni_str!("getClassLoader"), jni_sig!("()Ljava/lang/ClassLoader;"), &[])?.l()?;
            let name = JString::new(env, "io.github.remorsa.smpx.Bridge")?;
            let class = env
                .call_method(
                    &loader,
                    jni_str!("loadClass"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            let class = env.cast_local::<JClass>(class)?;
            // SAFETY: `native_command` - `extern "system"` с аргументами `(IJ)V` статического метода.
            let methods =
                [unsafe { NativeMethod::from_raw_parts(jni_str!("command"), jni_str!("(IJ)V"), native_command as *mut c_void) }];
            // SAFETY: функция и подпись выше совпадают.
            unsafe { env.register_native_methods(&class, &methods)? };
            let dir = env
                .call_static_method(
                    &class,
                    jni_str!("start"),
                    jni_sig!("(Landroid/content/Context;)Ljava/lang/String;"),
                    &[JValue::Object(app)],
                )?
                .l()?;
            let dir = env.cast_local::<JString>(dir)?.try_to_string(env)?;
            let _ = BRIDGE.set(env.new_global_ref(class)?);
            Ok(PathBuf::from(dir))
        })
    }

    /// Нажатие в панели: из потока Java - в главный поток плеера.
    extern "system" fn native_command(_env: *mut c_void, _class: *mut c_void, code: jint, arg: jlong) {
        // `Bridge.OPEN_NOW`: экран «Сейчас играет» открывает окно, вне состояния плеера.
        const OPEN_NOW: jint = 7;
        if code == OPEN_NOW {
            crate::show_now_playing();
            return;
        }
        if code == FOLDER {
            if let Some(reply) = &*FOLDER_REPLY.lock().unwrap_or_else(PoisonError::into_inner) {
                let _ = reply.send(arg);
            }
            return;
        }
        crate::in_main_thread(move |app| super::run_command(app, code, arg));
    }

    fn millis(duration: Duration) -> jlong {
        jlong::try_from(duration.as_millis()).unwrap_or(jlong::MAX)
    }

    pub(super) fn bridge_update(panel: &super::Panel, position: Duration) -> Result<()> {
        use crate::media::Status;
        let Some(bridge) = BRIDGE.get() else {
            return Ok(());
        };
        let status = match panel.status {
            Status::Stopped => 0,
            Status::Playing => 1,
            Status::Paused => 2,
        };
        let track = panel.track.as_deref();
        let text = |value: Option<&str>| value.unwrap_or_default().to_owned();
        let title = text(track.map(|track| track.title.as_str()));
        let artist = text(track.and_then(|track| track.artist.as_deref()));
        let album = text(track.and_then(|track| track.album.as_deref()));
        let art = text(track.and_then(|track| track.art.as_deref()));
        let duration = track.and_then(|track| track.length).map_or(-1, millis);
        with_app(|env, _| {
            let title = JString::new(env, &title)?;
            let artist = JString::new(env, &artist)?;
            let album = JString::new(env, &album)?;
            let art = JString::new(env, &art)?;
            env.call_static_method(
                bridge,
                jni_str!("update"),
                jni_sig!("(IZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JJI)V"),
                &[
                    JValue::Int(status),
                    JValue::Bool(panel.sounding),
                    JValue::Object(&title),
                    JValue::Object(&artist),
                    JValue::Object(&album),
                    JValue::Object(&art),
                    JValue::Long(duration),
                    JValue::Long(millis(position)),
                    JValue::Int(panel.flags),
                ],
            )?;
            Ok(())
        })
    }

    pub fn bridge_position(position: Duration) -> Result<()> {
        let Some(bridge) = BRIDGE.get() else {
            return Ok(());
        };
        with_app(|env, _| {
            env.call_static_method(bridge, jni_str!("position"), jni_sig!("(J)V"), &[JValue::Long(millis(position))])?;
            Ok(())
        })
    }

    pub fn bridge_shutdown() -> Result<()> {
        let Some(bridge) = BRIDGE.get() else {
            return Ok(());
        };
        with_app(|env, _| {
            env.call_static_method(bridge, jni_str!("shutdown"), jni_sig!("()V"), &[])?;
            Ok(())
        })
    }

    /// `Bridge.FOLDER`: ответ окна выбора папки (`FolderActivity`), в аргументе - что случилось.
    const FOLDER: jint = 8;
    const FOLDER_PICKED: jlong = 1;
    const FOLDER_UNSUPPORTED: jlong = 2;
    const FOLDER_OPENED: jlong = 3;
    const FOLDER_MISSING: jlong = 4;
    /// Сколько ждать, что окно выбора открылось. Android мог его не открыть (плеер не на экране),
    /// и без срока кнопка так и осталась бы «Выбор…».
    const FOLDER_OPEN_WAIT: Duration = Duration::from_secs(10);

    /// Поток, который ждёт ответа окна выбора папки; новое окно заменяет прежнего.
    static FOLDER_REPLY: Mutex<Option<mpsc::Sender<jlong>>> = Mutex::new(None);

    /// Открывает системное окно выбора папки и ждёт ответа - звать в своём потоке.
    pub fn pick_folder(start: Option<&Path>) -> Result<Picked> {
        let Some(bridge) = BRIDGE.get() else {
            return Ok(Picked::Cancelled);
        };
        let start = start.map(Path::to_path_buf).or_else(|| music_folder().ok()).unwrap_or_default();
        let (sender, reply) = mpsc::channel();
        *FOLDER_REPLY.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        with_app(|env, app| {
            let start = JString::new(env, &*start.to_string_lossy())?;
            env.call_static_method(
                bridge,
                jni_str!("pickFolder"),
                jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V"),
                &[JValue::Object(app), JValue::Object(&start)],
            )?;
            Ok(())
        })?;
        if reply.recv_timeout(FOLDER_OPEN_WAIT) != Ok(FOLDER_OPENED) {
            return Ok(Picked::Cancelled);
        }
        Ok(match reply.recv() {
            Ok(FOLDER_PICKED) => take_folder(bridge)?.map_or(Picked::Cancelled, Picked::Folder),
            Ok(FOLDER_UNSUPPORTED) => Picked::NotLocal,
            Ok(FOLDER_MISSING) => Picked::NoWindow,
            _ => Picked::Cancelled,
        })
    }

    /// Путь, выбранный в окне (`Bridge.takeFolder`).
    fn take_folder(bridge: &Global<JClass<'static>>) -> Result<Option<PathBuf>> {
        with_app(|env, _| {
            let path = env.call_static_method(bridge, jni_str!("takeFolder"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
            if path.is_null() {
                return Ok(None);
            }
            let path = env.cast_local::<JString>(path)?;
            Ok(Some(PathBuf::from(path.try_to_string(env)?)))
        })
    }

    /// `Activity.moveTaskToBack(true)`: задача приложения уходит назад, активность живёт.
    pub fn send_to_back() -> Result<()> {
        let activity = super::ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
        if activity.is_null() {
            return Ok(());
        }
        with_app(|env, _| {
            // SAFETY: глобальная ссылка на активность из `set_activity`, живёт до конца процесса.
            let activity = unsafe { JObject::from_raw(env, activity.cast()) };
            env.call_method(&activity, jni_str!("moveTaskToBack"), jni_sig!("(Z)Z"), &[JValue::Bool(true)])?;
            Ok(())
        })
    }

    /// `Environment.getExternalStoragePublicDirectory(DIRECTORY_MUSIC)`.
    pub fn music_folder() -> Result<PathBuf> {
        with_app(|env, _| {
            let music = JString::new(env, "Music")?;
            let dir = env
                .call_static_method(
                    jni_str!("android/os/Environment"),
                    jni_str!("getExternalStoragePublicDirectory"),
                    jni_sig!("(Ljava/lang/String;)Ljava/io/File;"),
                    &[JValue::Object(&music)],
                )?
                .l()?;
            let path = env.call_method(&dir, jni_str!("getAbsolutePath"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
            let path = env.cast_local::<JString>(path)?;
            Ok(PathBuf::from(path.try_to_string(env)?))
        })
    }
}

/// Корзины пока нет: файл не удаляется (решить на этапе 4 - насовсем или системная корзина).
pub fn move_to_trash(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        crate::i18n::tr("удаление на Android ещё не сделано", "deleting is not available on Android yet"),
    ))
}

#[cfg(test)]
mod tests {
    use super::{volume_percent, volume_step};

    #[test]
    fn volume_steps_round_trip() {
        assert_eq!(volume_percent(0, 0, 15), 0.0);
        assert_eq!(volume_percent(15, 0, 15), 100.0);
        assert_eq!(volume_step(100.0, 0, 15), 15);
        assert_eq!(volume_step(0.0, 0, 15), 0);
        // Чуть выше нуля - уже первый шаг, а не тишина.
        assert_eq!(volume_step(1.0, 0, 15), 1);
        assert_eq!(volume_step(50.0, 0, 15), 8);
        for index in 0..=15 {
            assert_eq!(volume_step(volume_percent(index, 0, 15), 0, 15), index);
        }
        assert_eq!(volume_percent(5, 5, 5), 0.0);
    }
}
