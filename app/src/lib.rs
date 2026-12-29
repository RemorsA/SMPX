//! Плеер без привязки к системе: состояние, окно и его обработчики. Запускает оболочка своей
//! системы: на Linux - `main.rs`, на Android - позже своя (`.claude/android-plan.md`).
//! Всё, что у систем разное, - в `platform`.

mod app;
mod background;
mod backup_ui;
mod bookmarks_ui;
mod folders_ui;
mod i18n;
mod info_ui;
mod library_ui;
mod lists_ui;
mod media;
mod media_ui;
pub mod platform;
mod player_ui;
mod resume_ui;
mod search_ui;
mod sound_ui;
mod sync_ui;
mod text;
mod theme_ui;
mod track_model;

use std::cell::RefCell;

use player_core::bookmarks::snap;
use player_core::settings::Settings;
use slint::ComponentHandle;

use crate::app::App;
pub use crate::background::Handover;
#[cfg(target_os = "android")]
pub use crate::background::{play_in_background, take_background_player};

slint::include_modules!();

thread_local! {
    /// Состояние плеера. Живёт в главном потоке, рядом с окном.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Работа с состоянием из главного потока. До запуска и после выхода - `None`.
///
/// Внутри нельзя вызывать `invoke_*` окна: обработчик снова полезет в состояние.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.borrow_mut().as_mut().map(f))
}

/// Передать работу с состоянием в главный поток из любого потока.
fn in_main_thread(f: impl FnOnce(&mut App) + Send + 'static) {
    // Ошибка - цикл событий уже остановлен, окно закрыто: результат никому не нужен.
    let _ = slint::invoke_from_event_loop(move || {
        with_app(f);
    });
}

/// Показать окно, в том числе спрятанное при закрытии. Из любого потока: второй запуск
/// плеера, `Raise` с панели.
/// Нажали на уведомление (Android): открыть экран «Сейчас играет», если он сейчас есть.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn show_now_playing() {
    // Ошибка - цикл событий уже остановлен.
    let _ = slint::invoke_from_event_loop(|| {
        // Функция окна - вне `with_app`: окно может позвать обработчики, а они полезут в состояние.
        if let Some(ui) = with_app(|app| app.ui.clone_strong()) {
            ui.invoke_show_now_playing();
        }
    });
}

pub fn show_window() {
    // Ошибка - цикл событий уже остановлен.
    let _ = slint::invoke_from_event_loop(|| {
        // `show` - вне `with_app`: окно может позвать обработчики, а они полезут в состояние.
        let Some(ui) = with_app(|app| {
            app.set_window_hidden(false);
            app.ui.clone_strong()
        }) else {
            return;
        };
        if let Err(err) = ui.show() {
            eprintln!("окно не показалось: {err}");
        }
    });
}

/// Android: окно приложения появилось (`true`) или его убрала система (свернули, погас экран).
/// Из главного потока, вне обработчиков окна. Спрятанному кадры не нужны, трек ведёт движок.
pub fn window_shown(shown: bool) {
    with_app(|app| {
        app.set_window_hidden(!shown);
        app.watch_system_volume(shown);
    });
}

/// Язык системы для «Авто» (`ru`, `en`), когда переменных локали нет, как на Android.
/// Звать до [`start`].
pub fn set_system_locale(locale: String) {
    i18n::set_system_locale(locale);
}

/// Тема системы сменилась (`true` - тёмная). Из любого потока.
pub fn system_theme_changed(dark: bool) {
    in_main_thread(move |app| app.system_theme_changed(dark));
}

/// Состояние плеера и обработчики окна. Звать после `AppWindow::new()`, до [`run`].
/// `system_dark` - тема системы, если она уже известна: спрашивается после того, как начался
/// скан библиотеки, чтобы ожидание ответа системы не задерживало его.
pub fn start(ui: &AppWindow, system_dark: impl FnOnce() -> Option<bool>) {
    start_with(ui, system_dark, None);
}

/// То же с плеером, приехавшим из другого потока (Android, [`Handover`]): его трек играет
/// дальше вместо записанного места.
pub fn start_with(ui: &AppWindow, system_dark: impl FnOnce() -> Option<bool>, handover: Option<Handover>) {
    ui.global::<Theme>().set_android(cfg!(target_os = "android"));
    theme_ui::remeasure_on_new_surface(ui);
    let settings_path = Settings::default_path();
    let settings = match &settings_path {
        Some(path) => Settings::load(path).unwrap_or_else(|err| {
            eprintln!("настройки не прочитаны ({}): {err}; беру по умолчанию", path.display());
            Settings::default()
        }),
        None => Settings::default(),
    };
    APP.with(|app| *app.borrow_mut() = Some(App::new(ui.clone_strong(), settings, settings_path)));
    // До библиотеки: её первый список ставит в футер трек приехавшего плеера.
    if let Some(handover) = handover {
        with_app(|app| app.receive_handover(handover));
    }
    // Язык - до первых текстов из Rust (`apply_library` пишет «Чтение библиотеки…»).
    with_app(App::apply_language);
    with_app(App::apply_library);
    with_app(App::watch_default);
    let system_dark = system_dark().unwrap_or(true);
    with_app(|app| app.system_theme_changed(system_dark));

    ui.on_theme_picked(|choice| {
        with_app(|app| app.set_theme(choice));
    });
    ui.on_language_picked(|index| {
        with_app(|app| app.set_language(index));
    });
    ui.on_spin_cover_toggled(|on| {
        with_app(|app| app.set_spin_cover(on));
    });
    ui.on_keep_playing_toggled(|on| {
        with_app(|app| app.set_keep_playing(on));
    });
    ui.on_eq_toggled(|on| {
        with_app(|app| app.set_eq_on(on));
    });
    ui.on_eq_preset_picked(|index| {
        with_app(|app| app.pick_eq_preset(usize::try_from(index).unwrap_or(0)));
    });
    ui.on_eq_band_changed(|band, db| {
        with_app(|app| app.set_eq_band(usize::try_from(band).unwrap_or(usize::MAX), db));
    });
    ui.on_eq_reset(|| {
        with_app(App::reset_eq);
    });
    ui.on_spectrum_toggled(|on| {
        with_app(|app| app.set_spectrum_enabled(on));
    });
    ui.on_animations_toggled(|on| {
        with_app(|app| app.set_animations(on));
    });
    ui.on_settings_opened(|| {
        with_app(|app| app.refresh_outputs());
    });
    ui.on_time_clicked(|| {
        with_app(App::toggle_time_left);
    });
    ui.on_audio_system_picked(|system| {
        with_app(|app| app.pick_system(system));
    });
    ui.on_audio_output_picked(|id| {
        with_app(|app| app.pick_output(&id));
    });
    // Закрыли окно: при «продолжить воспроизведение» и играющей музыке окно только прячется,
    // иначе плеер выходит.
    ui.window().on_close_requested(|| {
        if with_app(App::close_requested) != Some(true) {
            // Ошибка - цикл событий уже останавливается.
            let _ = slint::quit_event_loop();
        }
        slint::CloseRequestResponse::HideWindow
    });
    with_app(|app| {
        // Приехавший плеер привёз и панель.
        if app.media.is_none() {
            app.start_media(show_window);
        } else {
            app.sync_media();
        }
    });

    ui.on_folder_entered(|input| {
        with_app(|app| app.set_music_dir(&input));
    });
    ui.on_pick_folder(|| {
        with_app(App::pick_folder);
    });
    ui.on_folders_enter(|index| {
        with_app(|app| app.folder_entered(usize::try_from(index).unwrap_or(usize::MAX)));
    });
    ui.on_folders_up(|| {
        with_app(App::folder_up);
    });
    ui.on_folders_choose(|| {
        with_app(App::folder_chosen);
    });
    ui.on_folders_closed(|| {
        with_app(App::folders_closed);
    });
    ui.on_request_file_access(|| {
        with_app(App::request_file_access);
    });
    ui.on_watch_toggled(|enabled| {
        with_app(|app| app.set_watch(enabled));
    });
    ui.on_folder_lists_toggled(|on| {
        with_app(|app| app.set_folder_lists(on));
    });
    ui.on_sync_library(|| {
        with_app(App::rescan);
    });
    ui.on_play_track(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.click_track(index));
        }
    });
    ui.on_sort_changed(|choice| {
        with_app(|app| app.set_sort(choice));
    });
    ui.on_show_current_info(|| {
        with_app(App::show_current_info);
    });
    ui.on_select_track(|index, range| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.select_track(index, range));
        }
    });
    ui.on_selection_cancel(|| {
        with_app(App::selection_cancel);
    });
    ui.on_selection_all(|| {
        with_app(App::selection_all);
    });
    ui.on_selection_to_playlist(|| {
        with_app(App::selection_to_playlist);
    });
    ui.on_selection_delete(|| {
        with_app(App::selection_delete);
    });
    ui.on_open_menu(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.open_menu(index));
        }
    });
    ui.on_delete_track(|row| {
        if let Ok(row) = usize::try_from(row) {
            with_app(|app| app.delete_row(row));
        }
    });
    ui.on_track_action(|action| {
        with_app(|app| app.track_action(action));
    });
    ui.on_confirm_declined(|| {
        with_app(App::confirm_declined);
    });
    ui.on_confirm_accepted(|| {
        with_app(App::confirm_accepted);
    });
    ui.on_pick_playlist(|row| {
        if let Ok(row) = usize::try_from(row) {
            with_app(|app| app.pick_playlist(row));
        }
    });
    ui.on_create_playlist(|name| {
        with_app(|app| app.create_playlist(&name));
    });
    ui.on_open_playlist(|row| {
        if let Ok(row) = usize::try_from(row) {
            with_app(|app| app.open_playlist(row));
        }
    });
    ui.on_delete_playlist(|row| {
        if let Ok(row) = usize::try_from(row) {
            with_app(|app| app.delete_playlist(row));
        }
    });
    ui.on_search_step_tab(|step| {
        with_app(|app| app.search_step_tab(step));
    });
    ui.on_search_tab_changed(|tab| {
        with_app(|app| app.search_tab_changed(tab));
    });
    ui.on_pick_tab_track(|row| {
        if let Ok(row) = usize::try_from(row) {
            with_app(|app| app.pick_tab_track(row));
        }
    });
    ui.on_cycle_repeat(|| {
        with_app(App::cycle_repeat);
    });
    ui.on_toggle_shuffle(|| {
        with_app(App::toggle_shuffle);
    });
    ui.on_open_current_menu(|| {
        with_app(App::open_current_menu);
    });
    ui.on_search_tab_shown(|index, shown| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.set_search_tab_shown(index, shown));
        }
    });
    ui.on_sync_toggled(|on| {
        with_app(|app| app.sync_toggled(on));
    });
    ui.on_pick_sync_dir(|| {
        with_app(|app| app.pick(folders_ui::PickFor::SyncDir));
    });
    ui.on_sync_dir_entered(|input| {
        with_app(|app| app.set_sync_dir(&input));
    });
    ui.on_export_backup(|| {
        with_app(|app| app.pick(folders_ui::PickFor::Export));
    });
    ui.on_import_backup(|| {
        with_app(|app| app.pick(folders_ui::PickFor::Import));
    });
    ui.on_move_search_tab(|from, to| {
        if let (Ok(from), Ok(to)) = (usize::try_from(from), usize::try_from(to)) {
            with_app(|app| app.move_search_tab(from, to));
        }
    });
    ui.on_search_opened(|| {
        with_app(App::search_opened);
    });
    ui.on_search_edited(|_| {
        with_app(App::search_edited);
    });
    ui.on_search_submit(|text| {
        with_app(|app| app.search_submit(&text));
    });
    ui.on_search_pick_history(|row| {
        with_app(|app| app.search_pick_history(usize::try_from(row).unwrap_or(usize::MAX)));
    });
    ui.on_search_remove_history(|row| {
        with_app(|app| app.search_remove_history(usize::try_from(row).unwrap_or(usize::MAX)));
    });
    ui.on_search_clear_history(|| {
        with_app(App::ask_clear_history);
    });
    ui.on_catalog_kind_changed(|_| {
        with_app(App::catalog_kind_changed);
    });
    ui.on_search_field(|kind, value| {
        with_app(|app| app.search_field(kind, &value));
    });
    ui.on_search_back(|| {
        with_app(App::search_back);
    });
    let info_edit = ui.global::<InfoEdit>();
    info_edit.on_start(|| {
        with_app(App::start_edit);
    });
    info_edit.on_cancel(|| {
        with_app(App::cancel_edit);
    });
    info_edit.on_save(|| {
        with_app(App::save_edit);
    });
    info_edit.on_value_edited(|index, value| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.edit_value(index, value.into()));
        }
    });
    info_edit.on_name_edited(|index, name| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.edit_name(index, name.into()));
        }
    });
    info_edit.on_remove_field(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.remove_edit_field(index));
        }
    });
    info_edit.on_add_field(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.add_edit_field(index));
        }
    });
    info_edit.on_pick_cover(|| {
        with_app(App::pick_cover);
    });
    info_edit.on_remove_cover(|| {
        with_app(App::remove_cover);
    });
    let bookmark_edit = ui.global::<BookmarkEdit>();
    bookmark_edit.on_open_editor(|| {
        with_app(App::open_bookmarks);
    });
    bookmark_edit.on_close(|| {
        with_app(App::close_bookmarks);
    });
    bookmark_edit.on_add(|| {
        with_app(App::add_bookmark);
    });
    bookmark_edit.on_save(|| {
        with_app(App::save_bookmarks);
    });
    bookmark_edit.on_jump(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.jump_to_bookmark(index));
        }
    });
    bookmark_edit.on_remove(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.remove_bookmark(index));
        }
    });
    bookmark_edit.on_time_edited(|index, time| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.bookmark_time_edited(index, time.into()));
        }
    });
    bookmark_edit.on_title_edited(|index, title| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.bookmark_title_edited(index, title.into()));
        }
    });
    // Прилипание к закладкам на полосе перемотки. Вызывается из привязки Slint во время
    // отрисовки, поэтому читает только начала кусков, а не состояние `App`.
    let starts = with_app(|app| app.chapter_starts.clone()).unwrap_or_default();
    ui.on_snap_to_chapter(move |at, reach| snap(&starts.borrow(), at, reach));
    ui.on_jump_to_chapter(|index| {
        if let Ok(index) = usize::try_from(index) {
            with_app(|app| app.jump_to_chapter(index));
        }
    });
    ui.on_toggle_play(|| {
        with_app(App::toggle_play);
    });
    ui.on_previous(|| {
        with_app(|app| app.step(false));
    });
    ui.on_next(|| {
        with_app(|app| app.step(true));
    });
    ui.on_seek_back(|| {
        with_app(|app| app.seek_by(false));
    });
    ui.on_seek_forward(|| {
        with_app(|app| app.seek_by(true));
    });
    ui.on_seek_to(|fraction| {
        with_app(|app| app.seek_to(fraction));
    });
    ui.on_toggle_mute(|| {
        with_app(App::toggle_mute);
    });
    ui.on_volume_changed(|percent| {
        with_app(|app| app.volume_changed(percent));
    });
    ui.on_tick(|| {
        with_app(App::frame);
    });

    // Вибрация: окно зовёт `Haptics`, на Linux `haptic` ничего не делает.
    let haptics = ui.global::<Haptics>();
    haptics.on_tick(|| platform::haptic(platform::Haptic::Tick));
    haptics.on_long_press(|| platform::haptic(platform::Haptic::LongPress));
    haptics.on_toggle(|on| platform::haptic(if on { platform::Haptic::ToggleOn } else { platform::Haptic::ToggleOff }));

    // Android: ползунок громкости идёт за кнопками громкости телефона.
    with_app(|app| app.watch_system_volume(true));
    // «Назад» на главном экране Android: первый - сообщение, второй - в фон, музыка играет дальше.
    ui.on_send_to_back(|| {
        with_app(App::back_pressed);
    });

    // Автобэкап: проверка сразу, дальше раз в 2 с.
    with_app(App::restart_sync);
}

/// Показывает окно и крутит цикл событий, пока плеер не выйдет. Не `ui.run()`: тот выходит,
/// как только окно спрятано, а музыка может играть без окна.
pub fn run(ui: AppWindow) -> Result<(), slint::PlatformError> {
    run_then(ui, false).map(drop)
}

/// То же, а включено «продолжить воспроизведение» и музыка играет - звук, панель и очередь
/// отдаются, чтобы доиграть без окна (Android: приложение смахнули из недавних).
pub fn run_and_hand_over(ui: AppWindow) -> Result<Option<Handover>, slint::PlatformError> {
    run_then(ui, true)
}

fn run_then(ui: AppWindow, hand_over: bool) -> Result<Option<Handover>, slint::PlatformError> {
    ui.show()?;
    let result = slint::run_event_loop_until_quit();
    let handover = if hand_over { with_app(|app| app.take_handover(false)).flatten() } else { None };
    with_app(App::before_exit);
    let _ = ui.hide();
    // Состояние держит окно и звуковое устройство: убираем, пока платформа Slint ещё жива.
    drop(APP.with(|app| app.borrow_mut().take()));
    result.map(|()| handover)
}
