//! Закладки трека: текстовый файл рядом с ним, то же имя с расширением `.txt`.
//!
//! Формат - как у файлов в папке с музыкой:
//!
//! ```text
//! [0:00:08]
//! Foreigner - Waiting For A Girl Like You
//!
//! [0:05:30]
//! Kate Bush - Wow
//! ```
//!
//! Время - `[Ч:ММ:СС]` или `[М:СС]`, название - на следующей строке или на той же после скобки.
//! Записывается всегда в первом виде.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    /// С какого момента трека, целые секунды.
    pub at: Duration,
    pub title: String,
}

/// Файл закладок, как его прочитали.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookmarkFile {
    /// По времени.
    pub marks: Vec<Bookmark>,
    /// Строк не по формату: текст до первой закладки или вторая строка названия.
    /// При записи они пропадут.
    pub foreign_lines: usize,
}

impl BookmarkFile {
    /// Файл можно переписать: в нём закладки или он пустой. Иначе это чужой текст с тем же
    /// именем (например, слова песни), и затирать его нельзя.
    pub fn writable(&self) -> bool {
        !self.marks.is_empty() || self.foreign_lines == 0
    }
}

/// Кусок трека от закладки до следующей - для полосы перемотки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    pub start: Duration,
    pub end: Duration,
    /// Номер закладки; `None` - начало трека до первой закладки.
    pub mark: Option<usize>,
}

#[derive(Debug)]
pub enum SaveError {
    /// Файл изменился после того, как его прочитали: запись затёрла бы чужую правку.
    Changed,
    Io(io::Error),
}

impl From<io::Error> for SaveError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Файл закладок трека: `Песня.mp3` - `Песня.txt`.
pub fn sidecar_path(track: &Path) -> PathBuf {
    track.with_extension("txt")
}

/// Текст файла закладок; файла нет - `None`. Не UTF-8 - ошибка `InvalidData`.
pub fn read_text(track: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(sidecar_path(track)) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Закладки трека; файла нет - пусто.
pub fn load(track: &Path) -> io::Result<BookmarkFile> {
    Ok(read_text(track)?.as_deref().map(parse).unwrap_or_default())
}

pub fn parse(text: &str) -> BookmarkFile {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut file = BookmarkFile::default();
    // У последней закладки уже есть название (или закладок ещё нет): строка текста - лишняя.
    let mut titled = true;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some((at, rest)) = split_mark(line) {
            file.marks.push(Bookmark {
                at,
                title: rest.to_owned(),
            });
            titled = !rest.is_empty();
        } else if let (false, Some(mark)) = (titled, file.marks.last_mut()) {
            mark.title = line.to_owned();
            titled = true;
        } else {
            file.foreign_lines += 1;
        }
    }
    file.marks.sort_by_key(|mark| mark.at);
    file
}

/// Текст файла: закладки по порядку, между ними пустая строка.
pub fn format(marks: &[Bookmark]) -> String {
    let mut text = String::new();
    for (index, mark) in marks.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let title = mark.title.split_whitespace().collect::<Vec<_>>().join(" ");
        text.push_str(&format!("[{}]\n{title}\n", format_time(mark.at)));
    }
    text
}

/// Записывает закладки рядом с треком, если файл с тех пор, как его прочитали, не менялся
/// (`expected` - его текст тогда, `None` - файла не было). Закладок не осталось - файл удаляется.
/// Пишется во временный скрытый файл рядом и переименовывается поверх.
pub fn save(track: &Path, marks: &[Bookmark], expected: Option<&str>) -> Result<(), SaveError> {
    let current = read_text(track)?;
    if current.as_deref() != expected {
        return Err(SaveError::Changed);
    }
    let path = sidecar_path(track);
    if marks.is_empty() {
        if current.is_some() {
            fs::remove_file(&path)?;
        }
        return Ok(());
    }

    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.saving"));
    let written = fs::write(&tmp, format(marks)).and_then(|()| {
        if let Ok(meta) = fs::metadata(&path) {
            fs::set_permissions(&tmp, meta.permissions())?;
        }
        fs::rename(&tmp, &path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

/// Начало трека до первой закладки короче этого - не отдельный кусок, а часть первой закладки:
/// иначе в начале полосы перемотки торчал бы обрезок в пиксель.
pub const SHORT_LEAD_IN: Duration = Duration::from_secs(30);

/// Куски трека между закладками. Закладки за концом трека не берутся, из нескольких на одном
/// моменте - первая. Первая закладка дальше `SHORT_LEAD_IN` от начала - перед ней кусок
/// без закладки, ближе - первая закладка начинается с нуля. Закладок в треке нет - пусто.
pub fn chapters(marks: &[Bookmark], duration: Duration) -> Vec<Chapter> {
    let mut order: Vec<usize> = (0..marks.len()).filter(|&index| marks[index].at < duration).collect();
    order.sort_by_key(|&index| marks[index].at);
    order.dedup_by_key(|index| marks[*index].at);

    let mut starts: Vec<(Duration, Option<usize>)> = order.into_iter().map(|index| (marks[index].at, Some(index))).collect();
    match starts.first() {
        None => return Vec::new(),
        Some(&(start, _)) if start >= SHORT_LEAD_IN => starts.insert(0, (Duration::ZERO, None)),
        Some(_) => starts[0].0 = Duration::ZERO,
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, &(start, mark))| Chapter {
            start,
            end: starts.get(index + 1).map_or(duration, |next| next.0),
            mark,
        })
        .collect()
}

/// В каком куске момент трека.
pub fn chapter_at(chapters: &[Chapter], position: Duration) -> Option<usize> {
    chapters.partition_point(|chapter| chapter.start <= position).checked_sub(1)
}

/// Прилипание к закладкам на полосе перемотки, как на YouTube: место под курсором (доля трека
/// от 0 до 1) ближе `reach` к началу куска - встаёт ровно на него, из нескольких - на ближайшее.
/// `starts` - начала кусков по возрастанию.
pub fn snap(starts: &[f32], at: f32, reach: f32) -> f32 {
    let after = starts.partition_point(|&start| start < at);
    [after.checked_sub(1), Some(after)]
        .into_iter()
        .flatten()
        .filter_map(|index| starts.get(index).copied())
        .filter(|start| (start - at).abs() <= reach)
        .min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
        .unwrap_or(at)
}

/// «1:02:03», «2:31» или «0:02:31» - в секунды. Минуты и секунды после двоеточия - меньше 60.
pub fn parse_time(text: &str) -> Option<Duration> {
    let numbers = text
        .trim()
        .split(':')
        .map(|part| {
            let digits = !part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_digit());
            digits.then(|| part.parse::<u64>().ok()).flatten()
        })
        .collect::<Option<Vec<_>>>()?;
    let seconds = match numbers[..] {
        [minutes, seconds] if seconds < 60 => minutes * 60 + seconds,
        [hours, minutes, seconds] if minutes < 60 && seconds < 60 => hours * 3600 + minutes * 60 + seconds,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}

/// Время как в файле: «0:04:33».
pub fn format_time(at: Duration) -> String {
    let seconds = at.as_secs();
    format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// `[0:04:33] Название` - время и остаток строки.
fn split_mark(line: &str) -> Option<(Duration, &str)> {
    let (inside, rest) = line.strip_prefix('[')?.split_once(']')?;
    Some((parse_time(inside)?, rest.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn mark(seconds: u64, title: &str) -> Bookmark {
        Bookmark {
            at: secs(seconds),
            title: title.to_owned(),
        }
    }

    #[test]
    fn parses_the_music_folder_format() {
        let text = "[0:00:08]\nForeigner - Waiting For A Girl Like You\n\n[0:05:30]\nKate Bush - Wow\n\n[1:00:20]\nMarillion - Kayleigh\n\n";

        let file = parse(text);

        assert_eq!(
            file.marks,
            [mark(8, "Foreigner - Waiting For A Girl Like You"), mark(330, "Kate Bush - Wow"), mark(3620, "Marillion - Kayleigh")]
        );
        assert_eq!(file.foreign_lines, 0);
        assert!(file.writable());
    }

    #[test]
    fn accepts_title_on_the_same_line_short_times_bom_crlf_and_unsorted_marks() {
        let text = "\u{feff}[5:30] Kate Bush - Wow\r\n[0:08]\r\n  Foreigner  \r\n[0:01:00]\r\n[0:02:00]\r\n";

        let file = parse(text);

        assert_eq!(file.marks, [mark(8, "Foreigner"), mark(60, ""), mark(120, ""), mark(330, "Kate Bush - Wow")]);
        assert_eq!(file.foreign_lines, 0);
    }

    #[test]
    fn counts_lines_out_of_format_and_refuses_to_overwrite_foreign_text() {
        let with_header = parse("Треклист:\n[0:00:00]\nOne\nстрока лишняя\n[0:01:00]\nTwo\n");
        assert_eq!(with_header.marks, [mark(0, "One"), mark(60, "Two")]);
        assert_eq!(with_header.foreign_lines, 2);
        assert!(with_header.writable());

        let lyrics = parse("[00:12.34] Первая строка песни\nВторая строка\n");
        assert!(lyrics.marks.is_empty());
        assert_eq!(lyrics.foreign_lines, 2);
        assert!(!lyrics.writable());

        assert!(parse("").writable());
    }

    #[test]
    fn snap_sticks_to_the_nearest_chapter_start_within_reach() {
        let starts = [0.0, 0.25, 0.3, 0.8];

        assert_eq!(snap(&starts, 0.26, 0.02), 0.25);
        assert_eq!(snap(&starts, 0.24, 0.02), 0.25);
        assert_eq!(snap(&starts, 0.29, 0.02), 0.3);
        assert_eq!(snap(&starts, 0.5, 0.02), 0.5);
        assert_eq!(snap(&starts, 0.01, 0.02), 0.0);
        assert_eq!(snap(&starts, 0.81, 0.02), 0.8);
        assert_eq!(snap(&starts, 0.95, 0.02), 0.95);
        assert_eq!(snap(&[], 0.4, 0.02), 0.4);
    }

    #[test]
    fn times_parse_and_format() {
        assert_eq!(parse_time("1:02:03"), Some(secs(3723)));
        assert_eq!(parse_time(" 0:04:33 "), Some(secs(273)));
        assert_eq!(parse_time("75:12"), Some(secs(4512)));
        assert_eq!(parse_time("0:60"), None);
        assert_eq!(parse_time("1:60:00"), None);
        assert_eq!(parse_time("12"), None);
        assert_eq!(parse_time("1::2"), None);
        assert_eq!(parse_time("1:0a"), None);
        assert_eq!(parse_time("1:02:03:04"), None);

        assert_eq!(format_time(secs(273)), "0:04:33");
        assert_eq!(format_time(secs(13_707)), "3:48:27");
    }

    #[test]
    fn format_round_trips_and_squeezes_title_whitespace() {
        let marks = [mark(8, "Foreigner -\nWaiting  For"), mark(60, ""), mark(3620, "Marillion")];

        let text = format(&marks);

        assert_eq!(text, "[0:00:08]\nForeigner - Waiting For\n\n[0:01:00]\n\n\n[1:00:20]\nMarillion\n");
        assert_eq!(parse(&text).marks, [mark(8, "Foreigner - Waiting For"), mark(60, ""), mark(3620, "Marillion")]);
    }

    #[test]
    fn chapters_cover_the_track_with_a_lead_in_before_the_first_mark() {
        let marks = [mark(30, "A"), mark(100, "B"), mark(100, "B2"), mark(500, "past the end")];

        let parts = chapters(&marks, secs(300));

        assert_eq!(
            parts,
            [
                Chapter { start: secs(0), end: secs(30), mark: None },
                Chapter { start: secs(30), end: secs(100), mark: Some(0) },
                Chapter { start: secs(100), end: secs(300), mark: Some(1) },
            ]
        );
        assert_eq!(chapter_at(&parts, secs(0)), Some(0));
        assert_eq!(chapter_at(&parts, secs(30)), Some(1));
        assert_eq!(chapter_at(&parts, secs(299)), Some(2));

        // Первая закладка на 8-й секунде: начало трека - часть её куска.
        let short_lead_in = chapters(&[mark(8, "A"), mark(100, "B")], secs(200));
        assert_eq!(short_lead_in[0], Chapter { start: secs(0), end: secs(100), mark: Some(0) });
        assert_eq!(chapter_at(&short_lead_in, secs(3)), Some(0));
        assert!(chapters(&[mark(500, "past the end")], secs(300)).is_empty());
        assert!(chapters(&[], secs(300)).is_empty());
    }

    #[test]
    fn save_writes_next_to_the_track_and_refuses_when_the_file_changed() {
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("Радио 103.mp3");
        let sidecar = dir.path().join("Радио 103.txt");

        save(&track, &[mark(8, "One")], None).unwrap();
        let written = fs::read_to_string(&sidecar).unwrap();
        assert_eq!(written, "[0:00:08]\nOne\n");
        assert_eq!(load(&track).unwrap().marks, [mark(8, "One")]);

        // Файл поменяли снаружи после того, как редактор его прочитал.
        fs::write(&sidecar, "[0:00:09]\nOne\n").unwrap();
        assert!(matches!(save(&track, &[mark(8, "Two")], Some(&written)), Err(SaveError::Changed)));
        assert!(matches!(save(&track, &[mark(8, "Two")], None), Err(SaveError::Changed)));
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "[0:00:09]\nOne\n");

        save(&track, &[], Some("[0:00:09]\nOne\n")).unwrap();
        assert!(!sidecar.exists());
        let leftovers: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert!(leftovers.is_empty(), "остались файлы: {leftovers:?}");
    }
}
