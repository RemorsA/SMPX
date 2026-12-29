//! Тема окна: настройка «как в системе», «тёмная», «светлая». Тему системы сообщает платформа
//! (`platform::SystemTheme`: на Linux - XDG-портал); не сообщила - тема системы считается тёмной.

use player_core::settings::{Language, Settings, Theme};
use player_core::spectrum::Spectrum;
use slint::{ComponentHandle, Model, ModelRc};

use crate::app::{App, BANDS};
use crate::i18n::tr;
use crate::{AppWindow, Motion, ThemeChoice};

/// Шаг кадров окна при игре (мс): с эквалайзером - его полосы, без него - только время и полоса.
const FRAME_MS: i64 = 33;
const FRAME_WITHOUT_EQUALIZER_MS: i64 = 100;

/// Slint 1.19 на новой поверхности окна (Android вернул окно из фона, Linux снова показал
/// спрятанное) сбрасывает кэш замеров текста, и ширина по тексту перестаёт следить за его сменой:
/// после возврата время длинного трека у полосы обрезалось по ширине прежнего, короткого. Замер
/// при этом ещё следит за размером шрифта, поэтому миг его сдвига (`Theme.remeasure`) после
/// первого кадра на новой поверхности замеряет весь текст заново, и замеры снова следят за ним.
/// Окно без отрисовки (плеер без окна на Android) уведомлений не даёт, и не нужно.
pub fn remeasure_on_new_surface(ui: &AppWindow) {
    let weak = ui.as_weak();
    let _ = ui.window().set_rendering_notifier(move |state, _| {
        if let slint::RenderingState::RenderingSetup = state {
            let weak = weak.clone();
            // Не посреди кадра: свойства меняются уже после него.
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    let theme = ui.global::<crate::Theme>();
                    theme.set_remeasure(0.001);
                    theme.set_remeasure(0.0);
                }
            });
        }
    });
}

/// «ОПТИМИЗАЦИЯ» в окно: переключатели, длительности анимаций, шаг кадров. Модель спектра
/// ставит `App::apply_optimization` (при запуске - `App::new`).
pub fn show_optimization(ui: &AppWindow, settings: &Settings) {
    ui.set_equalizer(settings.equalizer);
    ui.set_animations(settings.animations);
    ui.global::<Motion>().set_on(settings.animations);
    ui.set_frame_interval(if settings.equalizer { FRAME_MS } else { FRAME_WITHOUT_EQUALIZER_MS });
}

pub fn theme_to_ui(theme: Theme) -> ThemeChoice {
    match theme {
        Theme::System => ThemeChoice::System,
        Theme::Dark => ThemeChoice::Dark,
        Theme::Light => ThemeChoice::Light,
    }
}

fn theme_from_ui(choice: ThemeChoice) -> Theme {
    match choice {
        ThemeChoice::System => Theme::System,
        ThemeChoice::Dark => Theme::Dark,
        ThemeChoice::Light => Theme::Light,
    }
}

/// Тёмная ли тема выходит по настройке и теме системы.
fn is_dark(theme: Theme, system_dark: bool) -> bool {
    match theme {
        Theme::System => system_dark,
        Theme::Dark => true,
        Theme::Light => false,
    }
}

impl App {
    pub fn apply_theme(&self) {
        self.ui.set_theme_choice(theme_to_ui(self.settings.theme));
        self.ui.set_dark_theme(is_dark(self.settings.theme, self.system_dark));
    }

    pub fn set_theme(&mut self, choice: ThemeChoice) {
        self.settings.theme = theme_from_ui(choice);
        self.save_settings();
        self.apply_theme();
    }

    /// «Вращать обложку»: обложка играющего трека - крутящаяся пластинка.
    pub fn set_spin_cover(&mut self, on: bool) {
        self.settings.spin_cover = on;
        self.save_settings();
    }

    /// «Эквалайзер»: выключен - спектр не считается, полос нет (пустая модель), кадры реже.
    pub fn set_equalizer(&mut self, on: bool) {
        self.settings.equalizer = on;
        self.save_settings();
        self.apply_optimization();
    }

    /// «Анимации»: выключены - все длительности `Motion` нулевые.
    pub fn set_animations(&mut self, on: bool) {
        self.settings.animations = on;
        self.save_settings();
        self.apply_optimization();
    }

    pub(crate) fn apply_optimization(&mut self) {
        show_optimization(&self.ui, &self.settings);
        // Спектр с нуля: пока эквалайзер был выключен, уровни не считались и устарели.
        self.spectrum = Spectrum::new(BANDS);
        for index in 0..self.bars.row_count() {
            self.bars.set_row_data(index, 0.0);
        }
        let model = if self.settings.equalizer { ModelRc::from(self.bars.clone()) } else { ModelRc::default() };
        self.ui.set_spectrum(model);
    }

    pub fn system_theme_changed(&mut self, dark: bool) {
        self.system_dark = dark;
        self.apply_theme();
    }

    /// Язык окна и строк Rust по `settings.language`.
    pub fn apply_language(&mut self) {
        crate::i18n::apply(self.settings.language);
        self.ui.set_language(match self.settings.language {
            Language::Auto => 0,
            Language::Ru => 1,
            Language::En => 2,
        });
    }

    /// Язык сменился: тексты, которые окну дал Rust, - заново. Строки `.slint` Slint
    /// переводит сам; ошибки и сообщения прошлых действий остаются как были.
    fn language_changed(&mut self) {
        let english = crate::i18n::english();
        if self.ui.get_scanning() {
            self.library_note = tr("Чтение библиотеки…", "Reading the library…").into();
        } else if !self.tracks.is_empty() {
            self.ui.set_library_status(crate::text::tracks_label(self.tracks.len()).into());
            self.library_note = tr("В папке нет треков", "No tracks in the folder").into();
        } else if self.library_note == (if english { "В папке нет треков" } else { "No tracks in the folder" }) {
            self.library_note = tr("В папке нет треков", "No tracks in the folder").into();
        }
        self.show_view();
        self.show_query();
        self.show_selection();
        self.show_chapters();
        self.refresh_bookmark_edit();
        self.show_sync();
    }

    /// Язык выбран в настройках: окно и тексты из Rust меняются сразу.
    pub fn set_language(&mut self, index: i32) {
        let language = match index {
            1 => Language::Ru,
            2 => Language::En,
            _ => Language::Auto,
        };
        if language == self.settings.language {
            return;
        }
        self.settings.language = language;
        self.save_settings();
        self.apply_language();
        self.language_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_beats_system() {
        assert!(is_dark(Theme::System, true));
        assert!(!is_dark(Theme::System, false));
        assert!(is_dark(Theme::Dark, false));
        assert!(!is_dark(Theme::Light, true));
    }
}
