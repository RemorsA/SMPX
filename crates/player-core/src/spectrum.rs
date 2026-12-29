//! Простой анализатор спектра для «эквалайзера» в окне: полосы по частотам,
//! высота - громкость полосы в последних сэмплах.

use std::f32::consts::PI;

/// Сколько сэмплов берётся на один кадр анализа. 2048 при 44,1 кГц - около 46 мс.
pub const FFT_SIZE: usize = 2048;
const RING_SIZE: usize = FFT_SIZE * 2;

/// Частоты, которые делятся на полосы (Гц). Полосы идут по логарифму, как слышит ухо.
const MIN_HZ: f32 = 40.0;
const MAX_HZ: f32 = 16_000.0;
/// Шкала полосы в децибелах: ниже `FLOOR_DB` - пусто, `CEIL_DB` и выше - полная высота.
/// Подобрано на библиотеке пользователя: в среднем полоса на середине, пики почти до верха.
const FLOOR_DB: f32 = -52.0;
const CEIL_DB: f32 = -8.0;
/// В музыке высокие частоты тише низких; наклон выравнивает полосы на глаз (дБ на октаву от 1 кГц).
const TILT_DB_PER_OCTAVE: f32 = 3.0;
/// Подъём - почти сразу, спад - плавно, примерно за секунду при 30 кадрах.
const ATTACK: f32 = 0.6;
const FALL_PER_FRAME: f32 = 0.035;
/// Ниже этого уровня полоса считается пустой.
const SILENT: f32 = 0.001;

/// Последние сэмплы, ушедшие на воспроизведение, сведённые в моно.
#[derive(Debug, Clone)]
pub struct SampleRing {
    buf: Vec<f32>,
    pos: usize,
    sample_rate: u32,
}

impl Default for SampleRing {
    fn default() -> Self {
        Self {
            buf: vec![0.0; RING_SIZE],
            pos: 0,
            sample_rate: 44_100,
        }
    }
}

impl SampleRing {
    pub fn push(&mut self, samples: &[f32], sample_rate: u32) {
        self.sample_rate = sample_rate;
        for &sample in samples {
            self.buf[self.pos] = sample;
            self.pos = (self.pos + 1) % RING_SIZE;
        }
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Копирует последние `out.len()` сэмплов, от старых к новым.
    pub fn latest(&self, out: &mut [f32]) {
        let n = out.len().min(RING_SIZE);
        let start = (self.pos + RING_SIZE - n) % RING_SIZE;
        for (i, slot) in out[..n].iter_mut().enumerate() {
            *slot = self.buf[(start + i) % RING_SIZE];
        }
    }
}

/// Уровни полос от 0 до 1 со сглаживанием между кадрами.
pub struct Spectrum {
    window: Vec<f32>,
    twiddles: Vec<(f32, f32)>,
    re: Vec<f32>,
    im: Vec<f32>,
    raw: Vec<f32>,
    levels: Vec<f32>,
}

impl Spectrum {
    pub fn new(bands: usize) -> Self {
        let window = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let twiddles = (0..FFT_SIZE / 2)
            .map(|k| {
                let angle = -2.0 * PI * k as f32 / FFT_SIZE as f32;
                (angle.cos(), angle.sin())
            })
            .collect();
        Self {
            window,
            twiddles,
            re: vec![0.0; FFT_SIZE],
            im: vec![0.0; FFT_SIZE],
            raw: vec![0.0; bands],
            levels: vec![0.0; bands],
        }
    }

    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// Все полосы опали до нуля.
    pub fn is_silent(&self) -> bool {
        self.levels.iter().all(|&level| level < SILENT)
    }

    /// Новый кадр по последним `FFT_SIZE` сэмплам: полосы плавно идут к новым уровням.
    pub fn update(&mut self, samples: &[f32], sample_rate: u32) -> &[f32] {
        self.measure(samples, sample_rate);
        for (level, &raw) in self.levels.iter_mut().zip(&self.raw) {
            *level = if raw > *level {
                *level + (raw - *level) * ATTACK
            } else {
                (*level - FALL_PER_FRAME).max(raw)
            };
        }
        &self.levels
    }

    /// Кадр без звука (пауза, остановка): полосы плавно опадают.
    pub fn fall(&mut self) -> &[f32] {
        for level in &mut self.levels {
            *level = (*level - FALL_PER_FRAME).max(0.0);
        }
        &self.levels
    }

    /// Уровни полос одного кадра, без сглаживания.
    fn measure(&mut self, samples: &[f32], sample_rate: u32) {
        let n = samples.len().min(FFT_SIZE);
        self.re.fill(0.0);
        self.im.fill(0.0);
        for i in 0..n {
            self.re[i] = samples[i] * self.window[i];
        }
        fft(&mut self.re, &mut self.im, &self.twiddles);

        let bin_hz = sample_rate as f32 / FFT_SIZE as f32;
        let last_bin = FFT_SIZE / 2 - 1;
        let bands = self.raw.len();
        let ratio = MAX_HZ / MIN_HZ;
        for (band, raw) in self.raw.iter_mut().enumerate() {
            let lo = MIN_HZ * ratio.powf(band as f32 / bands as f32);
            let hi = MIN_HZ * ratio.powf((band + 1) as f32 / bands as f32);
            let center = (lo * hi).sqrt();
            let first = ((lo / bin_hz).ceil() as usize).clamp(1, last_bin);
            let last = ((hi / bin_hz).floor() as usize).clamp(1, last_bin);
            let (first, last) = if first <= last {
                (first, last)
            } else {
                let nearest = ((center / bin_hz).round() as usize).clamp(1, last_bin);
                (nearest, nearest)
            };

            let peak = (first..=last)
                .map(|k| self.re[k].hypot(self.im[k]))
                .fold(0.0f32, f32::max);
            // Окно Ханна вдвое гасит амплитуду, одна сторона спектра - ещё вдвое: 4/N даёт амплитуду синуса.
            let amplitude = peak * 4.0 / FFT_SIZE as f32;
            let db = 20.0 * (amplitude + 1e-9).log10() + TILT_DB_PER_OCTAVE * (center / 1000.0).log2();
            *raw = ((db - FLOOR_DB) / (CEIL_DB - FLOOR_DB)).clamp(0.0, 1.0);
        }
    }
}

/// Быстрое преобразование Фурье на месте, длина - степень двойки.
fn fft(re: &mut [f32], im: &mut [f32], twiddles: &[(f32, f32)]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let step = n / len;
        for start in (0..n).step_by(len) {
            for k in 0..half {
                let (w_re, w_im) = twiddles[k * step];
                let a = start + k;
                let b = a + half;
                let t_re = re[b] * w_re - im[b] * w_im;
                let t_im = re[b] * w_im + im[b] * w_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn sine(hz: f32, amplitude: f32) -> Vec<f32> {
        (0..FFT_SIZE)
            .map(|i| amplitude * (2.0 * PI * hz * i as f32 / RATE as f32).sin())
            .collect()
    }

    #[test]
    fn fft_finds_the_frequency_of_a_sine() {
        let spectrum = Spectrum::new(1);
        let mut re: Vec<f32> = (0..FFT_SIZE)
            .map(|i| (2.0 * PI * 64.0 * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let mut im = vec![0.0; FFT_SIZE];

        fft(&mut re, &mut im, &spectrum.twiddles);

        let peak = (0..FFT_SIZE / 2)
            .max_by(|&a, &b| re[a].hypot(im[a]).total_cmp(&re[b].hypot(im[b])))
            .unwrap();
        assert_eq!(peak, 64);
        assert!((re[64].hypot(im[64]) - FFT_SIZE as f32 / 2.0).abs() < 0.5);
    }

    #[test]
    fn loud_sine_lifts_only_its_own_band() {
        let mut spectrum = Spectrum::new(24);

        spectrum.measure(&sine(1000.0, 0.5), RATE);

        let raw = &spectrum.raw;
        let loudest = (0..raw.len()).max_by(|&a, &b| raw[a].total_cmp(&raw[b])).unwrap();
        let ratio = MAX_HZ / MIN_HZ;
        let lo = MIN_HZ * ratio.powf(loudest as f32 / 24.0);
        let hi = MIN_HZ * ratio.powf((loudest + 1) as f32 / 24.0);
        assert!(lo <= 1000.0 && 1000.0 < hi, "1 кГц попал в полосу {lo}-{hi} Гц");
        assert!(raw[loudest] > 0.8);
        assert!(raw[0] < 0.1 && raw[23] < 0.1, "далёкие полосы почти пустые: {raw:?}");
    }

    #[test]
    fn silence_gives_empty_bands() {
        let mut spectrum = Spectrum::new(16);

        spectrum.update(&vec![0.0; FFT_SIZE], RATE);

        assert!(spectrum.is_silent());
    }

    #[test]
    fn bands_rise_fast_and_fall_smoothly() {
        let mut spectrum = Spectrum::new(8);
        let loud = sine(1000.0, 0.5);

        spectrum.update(&loud, RATE);
        let first = spectrum.levels().to_vec();
        spectrum.update(&loud, RATE);
        let peak = spectrum.levels().iter().copied().fold(0.0, f32::max);
        spectrum.fall();
        let after_fall = spectrum.levels().iter().copied().fold(0.0, f32::max);

        assert!(first.iter().copied().fold(0.0, f32::max) > 0.4, "подъём за один кадр");
        assert!((peak - after_fall - FALL_PER_FRAME).abs() < 1e-6);
        for _ in 0..40 {
            spectrum.fall();
        }
        assert!(spectrum.is_silent());
    }

    #[test]
    fn ring_returns_latest_samples_in_order() {
        let mut ring = SampleRing::default();
        let samples: Vec<f32> = (0..RING_SIZE + 10).map(|i| i as f32).collect();

        ring.push(&samples, 48_000);
        let mut out = [0.0; 4];
        ring.latest(&mut out);

        let last = (RING_SIZE + 9) as f32;
        assert_eq!(out, [last - 3.0, last - 2.0, last - 1.0, last]);
        assert_eq!(ring.sample_rate(), 48_000);

        ring.clear();
        ring.latest(&mut out);
        assert_eq!(out, [0.0; 4]);
    }
}
