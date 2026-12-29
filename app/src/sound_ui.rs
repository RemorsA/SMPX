//! Раздел «Звук» в настройках: звуковая система, устройство в ней, эквалайзер и игра после
//! закрытия окна.

use player_core::playback::{
    AudioSystem, DefaultWatch, Output, OutputDevice, available_systems, output_devices,
};
use std::time::{Duration, Instant};

use player_core::equalizer::{EqSettings, Preset};
use player_core::settings::{AudioDevice, Settings};
use slint::{Model, ModelRc, SharedString, TimerMode, VecModel};

use crate::app::App;
use crate::i18n::tr;
use crate::platform;
use crate::{AppWindow, AudioOutput, SoundSystem, SoundSystems, in_main_thread, with_app};

/// Сколько ждать второго «Назад» (`App::back_pressed`): пока видно сообщение (`Toast` - 3 с).
const BACK_AGAIN: Duration = Duration::from_secs(3);
/// Полосы эквалайзера пишутся в настройки, когда их полсекунды не двигали.
const EQ_SAVE_DELAY: Duration = Duration::from_millis(500);

/// Эквалайзер из настроек - в окно: включён ли, настройка, полосы.
pub fn show_eq(ui: &AppWindow, eq: &EqSettings) {
    ui.set_eq_on(eq.on);
    ui.set_eq_preset(Preset::ALL.iter().position(|preset| *preset == eq.preset).unwrap_or(0) as i32);
    let gains = eq.gains();
    // Полосы правятся в той же модели: новая модель пересоздаёт ползунки окна, и тот, что
    // тянут, теряет мышь после первого шага - двигался только щелчком.
    let bands = ui.get_eq_bands();
    match bands.as_any().downcast_ref::<VecModel<f32>>() {
        Some(model) if model.row_count() == gains.len() => {
            for (row, &db) in gains.iter().enumerate() {
                if model.row_data(row) != Some(db) {
                    model.set_row_data(row, db);
                }
            }
        }
        _ => ui.set_eq_bands(ModelRc::new(VecModel::from(gains.to_vec()))),
    }
}

/// Выход по настройкам: устройство чужой системы (осталось после смены) не действует.
pub fn chosen_output(settings: &Settings) -> Output {
    let system = settings.audio_system;
    let device = settings
        .audio_device
        .as_ref()
        .filter(|device| system.owns(&device.id))
        .map(|device| device.id.clone());
    Output { system, device }
}

pub fn system_to_ui(system: AudioSystem) -> SoundSystem {
    match system {
        AudioSystem::Auto => SoundSystem::Auto,
        AudioSystem::Pulse => SoundSystem::Pulse,
        AudioSystem::Alsa => SoundSystem::Alsa,
        AudioSystem::Jack => SoundSystem::Jack,
    }
}

fn system_from_ui(system: SoundSystem) -> AudioSystem {
    match system {
        SoundSystem::Auto => AudioSystem::Auto,
        SoundSystem::Pulse => AudioSystem::Pulse,
        SoundSystem::Alsa => AudioSystem::Alsa,
        SoundSystem::Jack => AudioSystem::Jack,
    }
}

fn system_name(system: AudioSystem) -> &'static str {
    match system {
        AudioSystem::Auto => tr("Авто", "Auto"),
        AudioSystem::Pulse => "PulseAudio",
        AudioSystem::Alsa => "ALSA",
        AudioSystem::Jack => "JACK",
    }
}

impl App {
    /// Эквалайзер из настроек - в окно и в звук.
    pub(crate) fn apply_eq(&self) {
        show_eq(&self.ui, &self.settings.eq);
        self.playback.set_equalizer(self.settings.eq.active());
    }

    /// Правка эквалайзера: сразу в звук и в окно, в файл - когда её перестали двигать.
    fn eq_changed(&mut self) {
        self.apply_eq();
        self.eq_timer.start(TimerMode::SingleShot, EQ_SAVE_DELAY, || {
            with_app(|app| app.save_settings());
        });
    }

    pub fn set_eq_on(&mut self, on: bool) {
        self.settings.eq.on = on;
        self.eq_changed();
    }

    /// Выбрали готовую настройку: эквалайзер включается.
    pub fn pick_eq_preset(&mut self, index: usize) {
        let Some(&preset) = Preset::ALL.get(index) else {
            return;
        };
        self.settings.eq.preset = preset;
        self.settings.eq.on = true;
        self.eq_changed();
    }

    /// Двинули полосу: настройка становится «Своей», эквалайзер включается.
    pub fn set_eq_band(&mut self, band: usize, db: f32) {
        self.settings.eq.set_band(band, db);
        self.settings.eq.on = true;
        self.eq_changed();
    }

    /// «Сбросить»: все полосы в ноль - «Сбалансированный»; «Свой» тоже обнуляется.
    pub fn reset_eq(&mut self) {
        let on = self.settings.eq.on;
        self.settings.eq = EqSettings { on, ..EqSettings::default() };
        self.eq_changed();
    }

    /// Настройки открыты: какие системы есть и устройства выбранной перечитываются в фоне, так в
    /// списке видны только что подключённые наушники. Звуковой сервер может ответить не сразу -
    /// окно не ждёт.
    pub fn refresh_outputs(&self) {
        // Ошибка прошлого переключения к новому открытию уже не относится.
        self.ui.set_audio_error(SharedString::new());
        let system = self.settings.audio_system;
        std::thread::spawn(move || {
            let available = available_systems();
            let outputs = output_devices(system);
            in_main_thread(move |app| {
                // Пока список собирался, систему сменили - этот список уже не её.
                if app.settings.audio_system != system {
                    return;
                }
                app.ui.set_audio_available(SoundSystems {
                    pulse: available.contains(&AudioSystem::Pulse),
                    alsa: available.contains(&AudioSystem::Alsa),
                    jack: available.contains(&AudioSystem::Jack),
                });
                app.outputs = outputs;
                app.show_outputs();
            });
        });
    }

    fn show_outputs(&self) {
        let output = chosen_output(&self.settings);
        let chosen = self.settings.audio_device.as_ref().filter(|_| output.device.is_some());
        self.ui.set_audio_system(system_to_ui(output.system));
        self.ui.set_audio_outputs(outputs_model(&self.outputs, chosen));
        self.ui.set_audio_output(output.device.unwrap_or_default().into());
    }

    /// Выбрана звуковая система. Играющий трек переезжает в неё с того же места, на её
    /// устройство по умолчанию; не вышло - остаётся прежний выход и текст ошибки.
    pub fn pick_system(&mut self, system: SoundSystem) {
        let system = system_from_ui(system);
        if system == self.settings.audio_system {
            return;
        }
        let output = Output { system, device: None };
        match self.playback.set_output(output) {
            Ok(()) => {
                self.settings.audio_system = system;
                self.settings.audio_device = None;
                self.save_settings();
                self.ui.set_audio_error(SharedString::new());
                self.outputs.clear();
                self.watch_default();
                // Устройства новой системы.
                self.refresh_outputs();
            }
            Err(err) => {
                let name = system_name(system);
                let error = tr(format!("Не переключилось на {name}: {err}"), format!("Could not switch to {name}: {err}"));
                self.ui.set_audio_error(error.into());
            }
        }
        self.show_outputs();
    }

    /// Выбрано устройство (пустой `id` - по умолчанию). Играющий трек переезжает на него с того
    /// же места; не вышло - остаётся прежний выход и текст ошибки под списком.
    pub fn pick_output(&mut self, id: &str) {
        let current = chosen_output(&self.settings);
        if current.device.as_deref().unwrap_or_default() == id {
            return;
        }
        let device = if id.is_empty() {
            None
        } else {
            let name = self.outputs.iter().find(|output| output.id == id).map(|output| output.name.clone());
            Some(AudioDevice {
                id: id.to_owned(),
                name: name.unwrap_or_else(|| id.to_owned()),
            })
        };
        let output = Output {
            system: current.system,
            device: device.as_ref().map(|device| device.id.clone()),
        };
        match self.playback.set_output(output) {
            Ok(()) => {
                self.settings.audio_device = device;
                self.save_settings();
                self.ui.set_audio_error(SharedString::new());
                self.watch_default();
            }
            Err(err) => {
                self.ui.set_audio_error(tr(format!("Выход не переключился: {err}"), format!("The output did not switch: {err}")).into());
            }
        }
        // Выбор в окне - по тому, что вышло: при ошибке отметка возвращается на прежний выход.
        self.show_outputs();
    }

    /// PulseAudio «по умолчанию»: поток сам за основным выходом рабочего стола не идёт, поэтому
    /// за ним следит отдельный поток, и звук переезжает следом. В остальных случаях слежения нет.
    pub fn watch_default(&mut self) {
        let output = chosen_output(&self.settings);
        let needed = output.system == AudioSystem::Pulse && output.device.is_none();
        if !needed {
            self.default_watch = None;
        } else if self.default_watch.is_none() {
            self.default_watch = Some(DefaultWatch::start(|default| {
                in_main_thread(move |app| app.default_moved(&default));
            }));
        }
    }

    fn default_moved(&mut self, default: &str) {
        if self.playback.lags_behind_default(default)
            && let Err(err) = self.playback.reopen()
        {
            eprintln!("звук не переехал на новый выход системы: {err}");
        }
    }

    pub fn set_keep_playing(&mut self, on: bool) {
        self.settings.keep_playing_on_close = on;
        self.save_settings();
    }

    /// Окно закрывают. Включено «продолжить воспроизведение» и музыка играет - окно только
    /// прячется (`true`), плеер выйдет, когда очередь доиграет.
    pub fn close_requested(&mut self) -> bool {
        let hide = self.settings.keep_playing_on_close && self.sounding();
        if hide {
            self.set_window_hidden(true);
        }
        hide
    }

    /// «Назад» Android на главном экране: первый только предупреждает сообщением, второй, пока
    /// оно видно (`BACK_AGAIN`, столько же живёт `Toast`), уводит приложение в фон, как «Домой».
    /// Так случайный свайп от края экрана плеер не сворачивает.
    pub fn back_pressed(&mut self) {
        let again = self.back_pressed_at.is_some_and(|at| at.elapsed() < BACK_AGAIN);
        if again {
            self.back_pressed_at = None;
            platform::send_to_back();
        } else {
            self.back_pressed_at = Some(Instant::now());
            self.notify(tr("Повторите «Назад», чтобы выйти", "Go back again to exit"));
        }
    }

    /// Окно спрятано, а музыка кончилась (очередь доиграна, трек не открылся) - плеер выходит.
    /// Кроме Android: там окно прячет сама система (свернули, погас экран), а закрывает
    /// приложение пользователь, смахнув его из недавних.
    pub(crate) fn quit_if_idle(&self) {
        if cfg!(target_os = "android") {
            return;
        }
        if self.window_hidden && !self.want_play && !self.playback.is_playing() {
            // Ошибка - цикл событий уже останавливается.
            let _ = slint::quit_event_loop();
        }
    }
}

/// Строки выходов для окна. Выбранного выхода в системе нет - он всё равно в списке, с пометкой.
fn outputs_model(outputs: &[OutputDevice], chosen: Option<&AudioDevice>) -> ModelRc<AudioOutput> {
    let mut rows: Vec<AudioOutput> = outputs
        .iter()
        .map(|output| AudioOutput {
            id: output.id.as_str().into(),
            name: output.name.as_str().into(),
            missing: false,
        })
        .collect();
    if let Some(chosen) = chosen
        && !outputs.iter().any(|output| output.id == chosen.id)
    {
        rows.push(AudioOutput {
            id: chosen.id.as_str().into(),
            name: chosen.name.as_str().into(),
            missing: true,
        });
    }
    ModelRc::new(VecModel::from(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    use slint::Model;

    fn output(id: &str, name: &str) -> OutputDevice {
        OutputDevice {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn disconnected_choice_stays_in_the_list_marked_missing() {
        let outputs = [output("pulseaudio:hdmi", "HDMI"), output("pulseaudio:analog", "Встроенное аудио")];
        let headphones = AudioDevice {
            id: "pulseaudio:bluez".to_owned(),
            name: "Наушники".to_owned(),
        };

        let rows = outputs_model(&outputs, Some(&headphones));

        let shown: Vec<(String, bool)> = rows.iter().map(|row| (row.name.to_string(), row.missing)).collect();
        assert_eq!(
            shown,
            [("HDMI".to_owned(), false), ("Встроенное аудио".to_owned(), false), ("Наушники".to_owned(), true)]
        );
    }

    #[test]
    fn device_of_another_system_is_ignored() {
        let mut settings = Settings {
            audio_system: AudioSystem::Alsa,
            audio_device: Some(AudioDevice {
                id: "pulseaudio:alsa_output.pci-0000_13_00.6.analog-stereo".to_owned(),
                name: "Встроенное аудио".to_owned(),
            }),
            ..Settings::default()
        };

        assert_eq!(chosen_output(&settings), Output { system: AudioSystem::Alsa, device: None });

        settings.audio_system = AudioSystem::Pulse;
        assert_eq!(
            chosen_output(&settings).device.as_deref(),
            Some("pulseaudio:alsa_output.pci-0000_13_00.6.analog-stereo")
        );
    }

    #[test]
    fn connected_choice_is_not_repeated() {
        let outputs = [output("pulseaudio:hdmi", "HDMI")];
        let hdmi = AudioDevice {
            id: "pulseaudio:hdmi".to_owned(),
            name: "HDMI (старое имя)".to_owned(),
        };

        assert_eq!(outputs_model(&outputs, Some(&hdmi)).row_count(), 1);
        assert_eq!(outputs_model(&outputs, None).row_count(), 1);
    }
}
