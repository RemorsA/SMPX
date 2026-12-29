//! Тексты интерфейса: склонения (по-английски - единственное и множественное), время, пути с `~`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use player_core::localtime;

use crate::i18n::tr;

/// «1 трек», «3 трека», «11 треков».
pub fn tracks_label(count: usize) -> String {
    counted(count, ["трек", "трека", "треков"], ["track", "tracks"])
}

/// «1 строка», «3 строки», «11 строк».
pub fn lines_label(count: usize) -> String {
    counted(count, ["строка", "строки", "строк"], ["line", "lines"])
}

/// «1 запрос», «3 запроса», «11 запросов».
pub fn queries_label(count: usize) -> String {
    counted(count, ["запрос", "запроса", "запросов"], ["query", "queries"])
}

/// «1 раз», «3 раза», «11 раз».
pub fn times_label(count: u32) -> String {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    counted(count, ["раз", "раза", "раз"], ["time", "times"])
}

/// Число со словом на языке интерфейса.
fn counted(count: usize, ru: [&'static str; 3], [one, many]: [&'static str; 2]) -> String {
    let word = tr(plural(count, ru), if count == 1 { one } else { many });
    format!("{count} {word}")
}

/// День: «сегодня», «вчера» или «24.12.2026» (по-английски - «2026-12-24»).
pub fn day_label(time: SystemTime, now: SystemTime) -> String {
    let (day, today) = (localtime::local(time), localtime::local(now));
    if day.same_day(&today) {
        return tr("сегодня", "today").to_owned();
    }
    let yesterday = now.checked_sub(Duration::from_secs(86_400)).map(localtime::local);
    if yesterday.is_some_and(|yesterday| day.same_day(&yesterday)) {
        return tr("вчера", "yesterday").to_owned();
    }
    tr(format!("{:02}.{:02}.{}", day.day, day.month, day.year), format!("{}-{:02}-{:02}", day.year, day.month, day.day))
}

/// День и время: «сегодня, 14:05» или «24.12.2026, 14:05».
pub fn moment_label(time: SystemTime, now: SystemTime) -> String {
    let local = localtime::local(time);
    format!("{}, {:02}:{:02}", day_label(time, now), local.hour, local.minute)
}

/// Форма слова для числа: «один», «два-четыре», «пять и больше».
fn plural(count: usize, [one, few, many]: [&'static str; 3]) -> &'static str {
    match (count % 10, count % 100) {
        (_, 11..=14) => many,
        (1, _) => one,
        (2..=4, _) => few,
        _ => many,
    }
}

/// Время «3:07» или «1:02:03».
pub fn clock(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// «0:42 / 3:15» - прошло и длительность, с `left` - «-2:33 / 3:15»: сколько осталось.
/// Длительность неизвестна - только прошедшее время.
pub fn time_label(position: u64, total: Option<u64>, left: bool) -> String {
    match total {
        Some(total) => {
            let position = position.min(total);
            if left {
                format!("-{} / {}", clock(total - position), clock(total))
            } else {
                format!("{} / {}", clock(position), clock(total))
            }
        }
        None => clock(position),
    }
}

/// Слева от полосы на экране «Сейчас играет»: прошло или, с `left`, «-осталось».
pub fn elapsed_label(position: u64, total: Option<u64>, left: bool) -> String {
    match total {
        Some(total) if left => format!("-{}", clock(total - position.min(total))),
        _ => clock(position),
    }
}

/// Образец самой длинной записи `time_label` для трека: все цифры - нули. По нему поле времени
/// получает постоянную ширину. Длительность неизвестна - образец «00:00».
pub fn time_template(total: Option<u64>) -> String {
    let longest = match total {
        // Прошло и осталось не длиннее длительности; минус - в обоих видах, чтобы щелчок по
        // времени не сдвигал полосу.
        Some(total) => format!("-{0} / {0}", clock(total)),
        None => "00:00".to_owned(),
    };
    longest.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect()
}

/// Путь для показа: домашняя папка заменяется на `~`.
pub fn display_path(path: &Path) -> String {
    display_path_in(path, home().as_deref())
}

/// Путь из поля ввода: `~` в начале раскрывается в домашнюю папку.
pub fn expand_tilde(input: &str) -> PathBuf {
    expand_tilde_in(input, home().as_deref())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn display_path_in(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn expand_tilde_in(input: &str, home: Option<&Path>) -> PathBuf {
    match (input, home) {
        ("~", Some(home)) => home.to_path_buf(),
        (_, Some(home)) if input.starts_with("~/") => home.join(&input[2..]),
        _ => PathBuf::from(input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_template_is_as_long_as_the_longest_label() {
        assert_eq!(time_template(Some(173)), "-0:00 / 0:00");
        assert_eq!(time_template(Some(3833)), "-0:00:00 / 0:00:00");
        assert_eq!(time_template(None), "00:00");
    }

    #[test]
    fn times_agree_with_the_number() {
        assert_eq!(times_label(1), "1 раз");
        assert_eq!(times_label(3), "3 раза");
        assert_eq!(times_label(5), "5 раз");
        assert_eq!(times_label(12), "12 раз");
        assert_eq!(times_label(22), "22 раза");
        assert_eq!(queries_label(1), "1 запрос");
        assert_eq!(queries_label(4), "4 запроса");
        assert_eq!(queries_label(11), "11 запросов");
    }

    #[test]
    fn days_are_named_when_close() {
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        assert_eq!(day_label(now, now), "сегодня");
        assert_eq!(day_label(now - day, now), "вчера");
        let old = day_label(now - day * 40, now);
        assert_eq!(old.len(), "24.12.2026".len());
        assert_eq!(old.matches('.').count(), 2);
        assert!(moment_label(now, now).starts_with("сегодня, "));
    }

    #[test]
    fn clock_shows_hours_only_when_needed() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(7), "0:07");
        assert_eq!(clock(187), "3:07");
        assert_eq!(clock(3723), "1:02:03");
    }

    #[test]
    fn time_label_never_runs_past_the_total() {
        assert_eq!(time_label(42, Some(195), false), "0:42 / 3:15");
        assert_eq!(time_label(42, Some(195), true), "-2:33 / 3:15");
        assert_eq!(time_label(0, Some(195), true), "-3:15 / 3:15");
        assert_eq!(time_label(200, Some(195), false), "3:15 / 3:15");
        assert_eq!(time_label(200, Some(195), true), "-0:00 / 3:15");
        assert_eq!(time_label(42, None, true), "0:42");
        assert_eq!(elapsed_label(42, Some(195), false), "0:42");
        assert_eq!(elapsed_label(42, Some(195), true), "-2:33");
        assert_eq!(elapsed_label(42, None, true), "0:42");
    }

    #[test]
    fn tracks_label_declines_by_number() {
        let cases = [
            (0, "0 треков"),
            (1, "1 трек"),
            (2, "2 трека"),
            (4, "4 трека"),
            (5, "5 треков"),
            (11, "11 треков"),
            (12, "12 треков"),
            (14, "14 треков"),
            (21, "21 трек"),
            (22, "22 трека"),
            (111, "111 треков"),
            (1531, "1531 трек"),
        ];
        for (count, expected) in cases {
            assert_eq!(tracks_label(count), expected);
        }
    }

    #[test]
    fn display_path_shortens_home() {
        let home = Some(Path::new("/home/user"));

        assert_eq!(display_path_in(Path::new("/home/user/Music"), home), "~/Music");
        assert_eq!(display_path_in(Path::new("/home/user"), home), "~");
        assert_eq!(display_path_in(Path::new("/home/username/Music"), home), "/home/username/Music");
        assert_eq!(display_path_in(Path::new("/srv/music"), home), "/srv/music");
        assert_eq!(display_path_in(Path::new("/srv/music"), None), "/srv/music");
    }

    #[test]
    fn expand_tilde_resolves_home() {
        let home = Some(Path::new("/home/user"));

        assert_eq!(expand_tilde_in("~/Music", home), PathBuf::from("/home/user/Music"));
        assert_eq!(expand_tilde_in("~", home), PathBuf::from("/home/user"));
        assert_eq!(expand_tilde_in("/srv/music", home), PathBuf::from("/srv/music"));
        assert_eq!(expand_tilde_in("~other/Music", home), PathBuf::from("~other/Music"));
        assert_eq!(expand_tilde_in("~/Music", None), PathBuf::from("~/Music"));
    }
}
