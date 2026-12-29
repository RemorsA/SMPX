//! Содержимое одной папки - для своего окна выбора папки и файла (Android).

use std::fs;
use std::io;
use std::path::Path;

/// Строка окна выбора: подпапка или файл.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub file: bool,
}

/// Подпапки `dir`, за ними - с `files` - файлы с этим расширением (`"toml"`), всё по алфавиту
/// без учёта регистра. Скрытые (с точки) и имена не в UTF-8 пропускаются, папка `hide` - тоже
/// (папка автобэкапа `backup::AUTO_FOLDER` при выборе папки с музыкой: служебная, выбирать её
/// незачем - просьба пользователя 29.12.2026). Ссылка на папку считается папкой.
pub fn entries(dir: &Path, files: Option<&str>, hide: Option<&str>) -> io::Result<Vec<Entry>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || hide == Some(name.as_str()) {
            continue;
        }
        let folder = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => false,
        };
        let wanted_file = !folder
            && files.is_some_and(|ext| Path::new(&name).extension().is_some_and(|own| own.eq_ignore_ascii_case(ext)))
            && entry.path().is_file();
        if folder || wanted_file {
            found.push(Entry { name, file: wanted_file });
        }
    }
    found.sort_by_cached_key(|entry| (entry.file, entry.name.to_lowercase(), entry.name.clone()));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(entries: &[Entry]) -> Vec<(&str, bool)> {
        entries.iter().map(|entry| (entry.name.as_str(), entry.file)).collect()
    }

    #[test]
    fn lists_only_visible_folders_in_alphabetical_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["music", "Books", "ambient", ".hidden", crate::backup::AUTO_FOLDER] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        fs::write(dir.path().join("song.mp3"), b"").unwrap();
        fs::write(dir.path().join("b.toml"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("music"), dir.path().join("Link")).unwrap();

        let found = entries(dir.path(), None, Some(crate::backup::AUTO_FOLDER)).unwrap();
        let mut expected = vec![("ambient", false), ("Books", false), ("music", false)];
        if cfg!(unix) {
            expected.insert(2, ("Link", false));
        }
        assert_eq!(names(&found), expected);
    }

    #[test]
    fn files_come_after_folders_and_hidden_folder_can_be_shown() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(crate::backup::AUTO_FOLDER)).unwrap();
        fs::create_dir(dir.path().join("a.toml")).unwrap();
        for name in ["Z.TOML", "b.toml", ".hidden.toml", "song.mp3", "toml"] {
            fs::write(dir.path().join(name), b"").unwrap();
        }
        let found = entries(dir.path(), Some("toml"), None).unwrap();
        assert_eq!(names(&found), [("a.toml", false), ("smpx-backups", false), ("b.toml", true), ("Z.TOML", true)]);
    }

    #[test]
    fn missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(entries(&dir.path().join("none"), None, None).is_err());
    }
}
