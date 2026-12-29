//! Акцентный цвет интерфейса по обложке: самый заметный оттенок картинки,
//! приведённый к яркости, которая читается на тёмном фоне окна.

/// Цвет sRGB, по 8 бит на канал.
pub type Rgb = [u8; 3];

/// Акцент без обложки - белый, значок на нём тёмный.
pub const DEFAULT_ACCENT: Accent = Accent {
    color: [0xff, 0xff, 0xff],
    dark_text: true,
};

/// Оттенки делятся на корзины по 10 градусов.
const HUE_BUCKETS: usize = 36;
/// Слишком тёмные и слишком бледные пиксели за оттенок не голосуют.
const MIN_VALUE: f32 = 0.18;
const MIN_SATURATION: f32 = 0.15;
/// Цветных голосов меньше этой доли пикселей - обложка считается чёрно-белой.
/// Голос насыщенного яркого пикселя - 1, так что 0,01 - это около 1 % площади в ярком цвете
/// или 4-5 % в тёмном (золото и кровь на чёрном фоне).
const MIN_COLORFUL_SHARE: f32 = 0.01;
/// Насыщенность акцента: бледный оттенок обложки чуть усиливается, кислотный - приглушается.
const MIN_ACCENT_SATURATION: f32 = 0.45;
const MAX_ACCENT_SATURATION: f32 = 0.85;
/// Светлота акцента (HSL), если с ней яркость попадает в допустимые пределы.
const START_LIGHTNESS: f32 = 0.6;
/// Пределы относительной яркости акцента (WCAG). Нижний - яркость фиолетового #8b7cf6, с которым
/// сверстан интерфейс:
/// темнее акцент теряется на фоне. Верхний не даёт жёлтому превратиться в лимонный.
const MIN_LUMINANCE: f32 = 0.27;
const MAX_LUMINANCE: f32 = 0.5;
/// Акцент чёрно-белой обложки - серебристый с лёгкой холодной ноткой, как остальной интерфейс.
const NEUTRAL_HUE: f32 = 240.0;
const NEUTRAL_SATURATION: f32 = 0.06;
const NEUTRAL_LUMINANCE: f32 = 0.45;
/// Светлее этого белый значок на акценте читается хуже тёмного (контраст ниже 3:1).
const WHITE_TEXT_MAX_LUMINANCE: f32 = 0.30;

/// Акцент и то, каким рисовать значок поверх него.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accent {
    pub color: Rgb,
    /// Значок на акцентном фоне - тёмный, а не белый.
    pub dark_text: bool,
}

/// Акцент по пикселям обложки (RGBA подряд).
///
/// Каждый пиксель голосует за свой оттенок, тем сильнее, чем он насыщеннее и светлее:
/// большое блёклое небо и маленькое яркое пятно спорят на равных. Побеждает оттенок
/// с соседними корзинами, набравший больше всех.
pub fn accent_color(rgba: &[u8]) -> Accent {
    let mut votes = [0f32; HUE_BUCKETS];
    let mut hue_x = [0f32; HUE_BUCKETS];
    let mut hue_y = [0f32; HUE_BUCKETS];
    let mut saturation = [0f32; HUE_BUCKETS];
    let mut pixels = 0usize;

    for pixel in rgba.as_chunks::<4>().0 {
        if pixel[3] < 128 {
            continue;
        }
        pixels += 1;
        let (hue, sat, value) = hsv(pixel[0], pixel[1], pixel[2]);
        if value < MIN_VALUE || sat < MIN_SATURATION {
            continue;
        }
        let vote = sat * sat * value;
        let bucket = ((hue / 360.0 * HUE_BUCKETS as f32) as usize).min(HUE_BUCKETS - 1);
        let angle = hue.to_radians();
        votes[bucket] += vote;
        hue_x[bucket] += vote * angle.cos();
        hue_y[bucket] += vote * angle.sin();
        saturation[bucket] += vote * sat;
    }

    let total: f32 = votes.iter().sum();
    if pixels == 0 || total < MIN_COLORFUL_SHARE * pixels as f32 {
        return neutral();
    }

    let window = |center: usize| [(center + HUE_BUCKETS - 1) % HUE_BUCKETS, center, (center + 1) % HUE_BUCKETS];
    let best = (0..HUE_BUCKETS)
        .max_by(|&a, &b| {
            let score = |c| window(c).iter().map(|&i| votes[i]).sum::<f32>();
            score(a).total_cmp(&score(b))
        })
        .unwrap_or(0);
    let (mut x, mut y, mut weight, mut sat) = (0.0, 0.0, 0.0, 0.0);
    for i in window(best) {
        x += hue_x[i];
        y += hue_y[i];
        weight += votes[i];
        sat += saturation[i];
    }
    let hue = y.atan2(x).to_degrees().rem_euclid(360.0);
    let sat = (sat / weight).clamp(MIN_ACCENT_SATURATION, MAX_ACCENT_SATURATION);

    let mut lightness = START_LIGHTNESS;
    let luminance = relative_luminance(hsl(hue, sat, lightness));
    if luminance < MIN_LUMINANCE {
        lightness = lightness_for(hue, sat, MIN_LUMINANCE, lightness, 1.0);
    } else if luminance > MAX_LUMINANCE {
        lightness = lightness_for(hue, sat, MAX_LUMINANCE, 0.0, lightness);
    }
    accent(hsl(hue, sat, lightness))
}

/// Относительная яркость цвета по WCAG: 0 - чёрный, 1 - белый.
pub fn relative_luminance(color: Rgb) -> f32 {
    let linear = |channel: u8| {
        let c = f32::from(channel) / 255.0;
        if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

fn neutral() -> Accent {
    let lightness = lightness_for(NEUTRAL_HUE, NEUTRAL_SATURATION, NEUTRAL_LUMINANCE, 0.0, 1.0);
    accent(hsl(NEUTRAL_HUE, NEUTRAL_SATURATION, lightness))
}

fn accent(color: Rgb) -> Accent {
    Accent {
        color,
        dark_text: relative_luminance(color) > WHITE_TEXT_MAX_LUMINANCE,
    }
}

/// Светлота между `low` и `high`, при которой яркость цвета ближе всего к `target`.
/// Яркость растёт со светлотой, так что хватает деления пополам.
fn lightness_for(hue: f32, sat: f32, target: f32, mut low: f32, mut high: f32) -> f32 {
    for _ in 0..20 {
        let middle = (low + high) / 2.0;
        if relative_luminance(hsl(hue, sat, middle)) < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    (low + high) / 2.0
}

/// Оттенок в градусах, насыщенность и яркость от 0 до 1.
fn hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let sat = if max == 0.0 { 0.0 } else { delta / max };
    (hue, sat, max)
}

fn hsl(hue: f32, sat: f32, lightness: f32) -> Rgb {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * sat;
    let h = hue.rem_euclid(360.0) / 60.0;
    let x = chroma * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    let byte = |c: f32| ((c + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(r), byte(g), byte(b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(parts: &[(Rgb, usize)]) -> Vec<u8> {
        parts
            .iter()
            .flat_map(|&(color, count)| std::iter::repeat_n([color[0], color[1], color[2], 255], count))
            .flatten()
            .collect()
    }

    fn hue_of(color: Rgb) -> f32 {
        hsv(color[0], color[1], color[2]).0
    }

    fn assert_readable(accent: Accent) {
        let luminance = relative_luminance(accent.color);
        assert!(
            (MIN_LUMINANCE - 0.01..=MAX_LUMINANCE + 0.01).contains(&luminance),
            "{accent:?}: яркость {luminance}"
        );
    }

    #[test]
    fn red_cover_gives_red_accent() {
        let accent = accent_color(&image(&[([200, 30, 30], 100)]));

        let hue = hue_of(accent.color);
        assert!(!(10.0..350.0).contains(&hue), "{accent:?}");
        assert_readable(accent);
    }

    #[test]
    fn small_bright_spot_wins_over_black() {
        let accent = accent_color(&image(&[([5, 5, 8], 90), ([30, 90, 230], 10)]));

        assert!((210.0..235.0).contains(&hue_of(accent.color)), "{accent:?}");
        assert_readable(accent);
    }

    #[test]
    fn largest_colour_wins_between_two_equally_bright() {
        let accent = accent_color(&image(&[([40, 200, 60], 70), ([220, 40, 200], 30)]));

        assert!((110.0..140.0).contains(&hue_of(accent.color)), "{accent:?}");
    }

    #[test]
    fn black_and_white_cover_gives_silver() {
        let accent = accent_color(&image(&[([0, 0, 0], 50), ([255, 255, 255], 40), ([128, 128, 128], 10)]));

        assert_eq!(accent, neutral());
        let [r, g, b] = accent.color;
        assert!(b >= r && b - r < 12 && r.abs_diff(g) < 4, "{accent:?}");
        assert!(accent.dark_text);
    }

    #[test]
    fn yellow_is_toned_down_and_blue_lifted() {
        let yellow = accent_color(&image(&[([250, 240, 20], 10)]));
        let blue = accent_color(&image(&[([20, 20, 200], 10)]));

        assert_readable(yellow);
        assert_readable(blue);
        assert!(yellow.dark_text);
    }

    #[test]
    fn default_accent_is_white_with_dark_icon() {
        // Значок выбран тем же правилом, что у акцента обложки: на белом - тёмный.
        assert_eq!(accent([255, 255, 255]), DEFAULT_ACCENT);
    }

    #[test]
    fn empty_or_transparent_picture_gives_silver() {
        assert_eq!(accent_color(&[]), neutral());
        assert_eq!(accent_color(&[255, 0, 0, 0, 0, 255, 0, 10]), neutral());
    }

    #[test]
    fn hsl_round_trips_through_hsv_hue() {
        for hue in [0.0, 45.0, 120.0, 200.0, 300.0] {
            let color = hsl(hue, 0.7, 0.5);
            assert!((hue_of(color) - hue).abs() < 2.0, "{hue}: {color:?}");
        }
    }
}
