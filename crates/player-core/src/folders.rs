//! Подпапки одной папки - для своего окна выбора папки с музыкой (Android).

use std::fs;
use std::io;
use std::path::Path;

/// Подпапки `dir` по алфавиту без учёта регистра. Скрытые (с точки) и имена не в UTF-8
/// пропускаются. Ссылка на папку считается папкой.
pub fn subfolders(dir: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let folder = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => false,
        };
        if folder {
            found.push(name);
        }
    }
    found.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_visible_folders_in_alphabetical_order() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["music", "Books", "ambient", ".hidden"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        fs::write(dir.path().join("song.mp3"), b"").unwrap();
        fs::write(dir.path().join("b.toml"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("music"), dir.path().join("Link")).unwrap();

        let found = subfolders(dir.path()).unwrap();
        let mut expected = vec!["ambient", "Books", "music"];
        if cfg!(unix) {
            expected.insert(2, "Link");
        }
        assert_eq!(found, expected);
    }

    #[test]
    fn missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(subfolders(&dir.path().join("none")).is_err());
    }
}
