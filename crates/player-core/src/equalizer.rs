//! Эквалайзер: 10 полос по октавам, у каждой усиление от -12 до +12 дБ (просьба пользователя
//! 29.12.2026: свой, с готовыми настройками и ручной). Звук проходит его между декодером
//! и выходом ([`Equalizer`] - обёртка `Source` rodio), настройки меняются на ходу через
//! [`EqControl`]: окно пишет, поток звука подхватывает без блокировки. Полосы - фильтры
//! «колокол» из Audio EQ Cookbook (R. Bristow-Johnson); выключен или все полосы по нулям -
//! звук идёт как есть. Чтобы подъём полос не давал перегруза, весь звук тише на самый большой
//! подъём.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, SampleRate, Source};
use serde::{Deserialize, Serialize};

/// Средние частоты полос, Гц.
pub const FREQUENCIES: [f32; BANDS] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const BANDS: usize = 10;
/// Предел усиления полосы, дБ, в обе стороны.
pub const MAX_DB: f32 = 12.0;
/// Добротность «колокола»: полоса шириной около октавы, соседние стыкуются без провалов.
const Q: f32 = 1.41;
/// Как часто поток звука смотрит, не поменялись ли настройки: раз в столько кадров.
const CHECK_FRAMES: u32 = 512;

/// Усиления полос, дБ.
pub type Gains = [f32; BANDS];

/// Готовая настройка. `Custom` - своя, её полосы - `EqSettings::custom`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Balanced,
    MoreBass,
    MoreTreble,
    Bass,
    Clear,
    Vocal,
    Rock,
    Electronic,
    Classical,
    Custom,
}

impl Preset {
    /// В порядке списка окна (`EqPresets.names` в `equalizer.slint`).
    pub const ALL: [Preset; 10] = [
        Preset::Balanced,
        Preset::MoreBass,
        Preset::MoreTreble,
        Preset::Bass,
        Preset::Clear,
        Preset::Vocal,
        Preset::Rock,
        Preset::Electronic,
        Preset::Classical,
        Preset::Custom,
    ];

    /// Полосы готовой настройки; у `Custom` - `None`, они свои.
    pub fn gains(self) -> Option<Gains> {
        Some(match self {
            Preset::Balanced => [0.0; BANDS],
            Preset::MoreBass => [4.0, 4.0, 3.0, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            Preset::MoreTreble => [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0],
            Preset::Bass => [7.0, 6.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            Preset::Clear => [0.0, 0.0, -1.0, -2.0, -1.0, 0.0, 2.0, 3.0, 3.0, 2.0],
            Preset::Vocal => [-2.0, -2.0, -1.0, 0.0, 2.0, 4.0, 4.0, 2.0, 0.0, -1.0],
            Preset::Rock => [4.0, 3.0, 2.0, 0.0, -1.0, -1.0, 1.0, 3.0, 4.0, 4.0],
            Preset::Electronic => [5.0, 4.0, 2.0, 0.0, -2.0, 0.0, 1.0, 3.0, 4.0, 5.0],
            Preset::Classical => [3.0, 2.0, 1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 2.0, 3.0],
            Preset::Custom => return None,
        })
    }
}

/// Эквалайзер в настройках: своё у устройства (у наушников и колонок свой звук), в автобэкап
/// не идёт.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqSettings {
    pub on: bool,
    pub preset: Preset,
    /// Полосы «Своей» настройки, дБ. Список, а не массив: файл с другим числом полос
    /// читается (`custom_gains` дополняет нулями и обрезает).
    pub custom: Vec<f32>,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self { on: false, preset: Preset::Balanced, custom: vec![0.0; BANDS] }
    }
}

impl EqSettings {
    /// Полосы «Своей» в пределах `MAX_DB`; ерунда в файле - ноль.
    pub fn custom_gains(&self) -> Gains {
        let mut gains = [0.0; BANDS];
        for (gain, value) in gains.iter_mut().zip(&self.custom) {
            *gain = clamp_db(*value);
        }
        gains
    }

    /// Полосы выбранной настройки.
    pub fn gains(&self) -> Gains {
        self.preset.gains().unwrap_or_else(|| self.custom_gains())
    }

    /// Что слышно: `None` - звук как есть (выключен или все полосы по нулям).
    pub fn active(&self) -> Option<Gains> {
        let gains = self.gains();
        (self.on && gains.iter().any(|gain| *gain != 0.0)).then_some(gains)
    }

    /// Полосу двигают руками: настройка становится «Своей» с полосами, какие были, и этой
    /// полосой на новом месте.
    pub fn set_band(&mut self, band: usize, db: f32) {
        if band >= BANDS {
            return;
        }
        let mut gains = self.gains();
        gains[band] = clamp_db(db);
        self.preset = Preset::Custom;
        self.custom = gains.to_vec();
    }
}

fn clamp_db(db: f32) -> f32 {
    if db.is_finite() { db.clamp(-MAX_DB, MAX_DB) } else { 0.0 }
}

/// Пульт эквалайзера: общий у окна и потока звука. Окно пишет полосы, поток звука раз в
/// `CHECK_FRAMES` кадров сверяет номер поколения и при новом пересчитывает фильтры.
#[derive(Clone, Default)]
pub struct EqControl {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    generation: AtomicU64,
    gains: Mutex<Option<Gains>>,
}

impl EqControl {
    /// `None` - звук как есть.
    pub fn set(&self, gains: Option<Gains>) {
        let mut current = self.shared.gains.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *current != gains {
            *current = gains;
            self.shared.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn get(&self) -> Option<Gains> {
        *self.shared.gains.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// Для потока звука: не ждёт - занято окном, значит, проверит в следующий раз.
    fn try_get(&self) -> Option<Option<Gains>> {
        self.shared.gains.try_lock().ok().map(|gains| *gains)
    }
}

/// Коэффициенты одного фильтра (уже делённые на a0).
#[derive(Clone, Copy, Debug)]
struct Coefficients {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefficients {
    /// «Колокол» на `frequency` с усилением `db` при частоте `rate`. Полоса выше 0,45 частоты
    /// дискретизации (16 кГц у файла 22 кГц) не слышна и не считается: `None`.
    fn peaking(frequency: f32, db: f32, rate: f32) -> Option<Self> {
        if db == 0.0 || frequency >= rate * 0.45 {
            return None;
        }
        let a = 10f32.powf(db / 40.0);
        let w0 = std::f32::consts::TAU * frequency / rate;
        let alpha = w0.sin() / (2.0 * Q);
        let cos = w0.cos();
        let a0 = 1.0 + alpha / a;
        Some(Self {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * cos / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha / a) / a0,
        })
    }
}

/// Состояние фильтра одного канала (транспонированная прямая форма II).
#[derive(Clone, Copy, Default)]
struct State {
    z1: f32,
    z2: f32,
}

impl State {
    fn process(&mut self, c: &Coefficients, x: f32) -> f32 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

/// Звук через эквалайзер. Пока он выключен, сэмплы идут насквозь.
pub struct Equalizer<S> {
    inner: S,
    control: EqControl,
    /// Поколение настроек, по которому посчитаны `filters`; `u64::MAX` - ещё не считали.
    seen: u64,
    gains: Option<Gains>,
    /// Фильтры полос по порядку; у нулевой и неслышной - `None`.
    filters: [Option<Coefficients>; BANDS],
    /// Хоть одна полоса работает.
    active: bool,
    /// Состояния: у каждой полосы - по одному на канал, подряд по каналам.
    states: Vec<State>,
    /// Множитель всего звука: минус самый большой подъём полос.
    preamp: f32,
    channels: ChannelCount,
    rate: SampleRate,
    /// Номер канала следующего сэмпла.
    channel: usize,
    frames: u32,
}

impl<S: Source> Equalizer<S> {
    pub fn new(inner: S, control: EqControl) -> Self {
        let channels = inner.channels();
        let rate = inner.sample_rate();
        Self {
            inner,
            control,
            seen: u64::MAX,
            gains: None,
            filters: [None; BANDS],
            active: false,
            states: Vec::new(),
            preamp: 1.0,
            channels,
            rate,
            channel: 0,
            frames: 0,
        }
    }

    /// Новые настройки или другой формат звука - фильтры заново. Состояние фильтров при смене
    /// полос остаётся (без щелчка), при смене формата - с нуля.
    fn refresh(&mut self) {
        let generation = self.control.generation();
        let channels = self.inner.channels();
        let rate = self.inner.sample_rate();
        let format_changed = channels != self.channels || rate != self.rate;
        if generation == self.seen && !format_changed {
            return;
        }
        if generation != self.seen {
            let Some(gains) = self.control.try_get() else {
                return;
            };
            self.gains = gains;
            self.seen = generation;
        }
        self.channels = channels;
        self.rate = rate;
        let gains = self.gains.unwrap_or([0.0; BANDS]);
        for ((filter, frequency), db) in self.filters.iter_mut().zip(FREQUENCIES).zip(gains) {
            *filter = Coefficients::peaking(frequency, db, rate.get() as f32);
        }
        self.active = self.filters.iter().any(Option::is_some);
        let lift = gains.iter().copied().fold(0.0, f32::max);
        self.preamp = 10f32.powf(-lift / 20.0);
        let wanted = BANDS * usize::from(channels.get());
        if format_changed || self.states.len() != wanted {
            self.states = vec![State::default(); wanted];
        }
    }
}

impl<S: Source> Iterator for Equalizer<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<Self::Item> {
        if self.channel == 0 {
            if self.frames == 0 {
                self.refresh();
            }
            self.frames = (self.frames + 1) % CHECK_FRAMES;
        }
        let sample = self.inner.next()?;
        let channels = usize::from(self.channels.get());
        let channel = self.channel;
        self.channel = (self.channel + 1) % channels;
        if !self.active {
            return Some(sample);
        }
        let mut value = sample * self.preamp;
        for (band, filter) in self.filters.iter().enumerate() {
            if let (Some(filter), Some(state)) = (filter, self.states.get_mut(band * channels + channel)) {
                value = state.process(filter, value);
            }
        }
        Some(value.clamp(-1.0, 1.0))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Equalizer<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    /// После перемотки фильтры с нуля: прежний звук в них к новому месту не относится.
    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(position)?;
        self.states.iter_mut().for_each(|state| *state = State::default());
        self.channel = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZero;

    use rodio::buffer::SamplesBuffer;

    use super::*;

    fn sine(frequency: f32, rate: u32, seconds: f32, amplitude: f32) -> SamplesBuffer {
        let count = (rate as f32 * seconds) as usize;
        let samples: Vec<f32> = (0..count)
            .flat_map(|n| {
                let value = amplitude * (std::f32::consts::TAU * frequency * n as f32 / rate as f32).sin();
                [value, value]
            })
            .collect();
        SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(rate).unwrap(), samples)
    }

    /// Средняя громкость (RMS) второй половины - фильтры уже вошли в режим.
    fn rms(samples: &[f32]) -> f32 {
        let tail = &samples[samples.len() / 2..];
        (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt()
    }

    fn run(gains: Option<Gains>, frequency: f32) -> f32 {
        let control = EqControl::default();
        control.set(gains);
        let out: Vec<f32> = Equalizer::new(sine(frequency, 44100, 1.0, 0.25), control).collect();
        rms(&out)
    }

    #[test]
    fn off_or_flat_passes_sound_unchanged() {
        let source = sine(1000.0, 44100, 0.1, 0.25);
        let original: Vec<f32> = source.clone().collect();
        let control = EqControl::default();
        assert_eq!(Equalizer::new(source.clone(), control.clone()).collect::<Vec<_>>(), original);
        assert_eq!(EqSettings { on: true, ..Default::default() }.active(), None);
        assert_eq!(EqSettings { on: false, preset: Preset::Bass, ..Default::default() }.active(), None);
    }

    #[test]
    fn band_lifts_its_frequency_and_leaves_others() {
        let flat = run(None, 62.0);
        let mut bass = [0.0; BANDS];
        bass[1] = 12.0;
        // Подъём 12 дБ на 62 Гц и минус 12 дБ всему звуку: 62 Гц - как было, 4 кГц - тише на 12 дБ.
        let lifted = run(Some(bass), 62.0);
        assert!((lifted / flat - 1.0).abs() < 0.1, "{lifted} {flat}");
        let other = run(Some(bass), 4000.0) / run(None, 4000.0);
        assert!((other - 10f32.powf(-12.0 / 20.0)).abs() < 0.03, "{other}");

        let mut cut = [0.0; BANDS];
        cut[7] = -12.0;
        let quiet = run(Some(cut), 4000.0) / run(None, 4000.0);
        assert!(quiet < 0.3, "{quiet}");
    }

    #[test]
    fn settings_change_while_playing() {
        let control = EqControl::default();
        let mut eq = Equalizer::new(sine(4000.0, 44100, 2.0, 0.25), control.clone());
        let first: Vec<f32> = eq.by_ref().take(44100).collect();
        let mut cut = [0.0; BANDS];
        cut[7] = -12.0;
        control.set(Some(cut));
        let second: Vec<f32> = eq.collect();
        assert!(rms(&second) < rms(&first) * 0.3);
    }

    #[test]
    fn hand_moved_band_makes_custom_from_current_preset() {
        let mut settings = EqSettings { on: true, preset: Preset::MoreBass, custom: vec![1.0; 3] };
        assert_eq!(settings.custom_gains(), [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        settings.set_band(9, 30.0);
        assert_eq!(settings.preset, Preset::Custom);
        assert_eq!(settings.gains(), [4.0, 4.0, 3.0, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, MAX_DB]);
        assert!(settings.active().is_some());
    }

    #[test]
    fn presets_stay_within_limits() {
        for preset in Preset::ALL {
            if let Some(gains) = preset.gains() {
                assert!(gains.iter().all(|gain| gain.abs() <= MAX_DB), "{preset:?}");
            }
        }
    }
}
