//! Плейлисты: файлы `<имя>.m3u8` в `playlists/` папки данных (`paths`).
//!
//! В файле - `#EXTM3U` и полные пути треков по строке; строки с `#` - комментарии.
//! Пути, которых нет в библиотеке, остаются в файле: вернётся трек - вернётся и в плейлист.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::tr;
use crate::library::Track;
use crate::store;

const EXTENSION: &str = "m3u8";
/// Самое длинное имя плейлиста, символов.
pub const NAME_LIMIT: usize = 80;

/// Папка плейлистов. `None`, если система не знает, где папка данных.
pub fn default_dir() -> Option<PathBuf> {
    store::data_path("playlists")
}

/// Имена плейлистов по алфавиту без учёта регистра. Папки ещё нет - пусто.
pub fn list(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == EXTENSION))
        .filter_map(|path| path.file_stem()?.to_str().map(str::to_owned))
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

/// Пути треков плейлиста по порядку. Относительные пути - от папки плейлистов.
pub fn load(dir: &Path, name: &str) -> io::Result<Vec<PathBuf>> {
    let text = fs::read_to_string(file(dir, name))?;
    Ok(parse(&text, dir))
}

/// Создаёт пустой плейлист. Имя без `/`, не с точки, не длиннее `NAME_LIMIT`; такое уже есть - ошибка.
pub fn create(dir: &Path, name: &str) -> Result<String, PlaylistError> {
    let name = check_name(name)?;
    if list(dir)?.iter().any(|old| old.to_lowercase() == name.to_lowercase()) {
        return Err(PlaylistError::Exists);
    }
    fs::create_dir_all(dir)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    match options.open(file(dir, &name)) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Err(PlaylistError::Exists),
        Err(err) => return Err(err.into()),
    }
    save(dir, &name, &[])?;
    Ok(name)
}

/// Добавляет треки в конец, кроме тех, что уже есть. Возвращает, сколько добавлено.
pub fn add(dir: &Path, name: &str, paths: &[PathBuf]) -> io::Result<usize> {
    let mut list = load(dir, name)?;
    let before = list.len();
    for path in paths {
        if !list.contains(path) {
            list.push(path.clone());
        }
    }
    let added = list.len() - before;
    if added > 0 {
        save(dir, name, &list)?;
    }
    Ok(added)
}

/// Убирает треки из плейлиста. Возвращает, сколько убрано.
pub fn remove(dir: &Path, name: &str, paths: &[PathBuf]) -> io::Result<usize> {
    let mut list = load(dir, name)?;
    let before = list.len();
    list.retain(|path| !paths.contains(path));
    let removed = before - list.len();
    if removed > 0 {
        save(dir, name, &list)?;
    }
    Ok(removed)
}

/// Номера треков плейлиста в `tracks` по его порядку; путей, которых нет в библиотеке, нет и здесь.
pub fn indices(tracks: &[Track], paths: &[PathBuf]) -> Vec<usize> {
    let by_path: HashMap<&Path, usize> =
        tracks.iter().enumerate().map(|(index, track)| (track.path.as_path(), index)).collect();
    paths.iter().filter_map(|path| by_path.get(path.as_path()).copied()).collect()
}

/// Файл плейлиста (резервная копия читает и пишет его напрямую).
pub fn path(dir: &Path, name: &str) -> PathBuf {
    file(dir, name)
}

/// Удаляет файл плейлиста (треки не трогает).
pub fn delete(dir: &Path, name: &str) -> io::Result<()> {
    fs::remove_file(file(dir, name))
}

/// Пишет плейлист целиком (синхронизация заменяет им прежний).
pub fn write(dir: &Path, name: &str, paths: &[PathBuf]) -> io::Result<()> {
    save(dir, name, paths)
}

fn save(dir: &Path, name: &str, paths: &[PathBuf]) -> io::Result<()> {
    store::write_atomic(&file(dir, name), &format(paths))
}

fn file(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.{EXTENSION}"))
}

fn parse(text: &str, dir: &Path) -> Vec<PathBuf> {
    text.lines()
        .map(|line| line.trim_start_matches('\u{feff}').trim_end_matches('\r'))
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let path = Path::new(line);
            if path.is_absolute() { path.to_path_buf() } else { dir.join(path) }
        })
        .collect()
}

fn format(paths: &[PathBuf]) -> String {
    let mut text = String::from("#EXTM3U\n");
    for path in paths {
        let line = path.to_string_lossy();
        // Перевод строки в пути разорвал бы файл: такой путь не записывается.
        if !line.contains(['\n', '\r']) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    text
}

fn check_name(name: &str) -> Result<String, PlaylistError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(PlaylistError::EmptyName);
    }
    if name.starts_with('.') || name.contains(['/', '\0', '\n', '\r']) || name.chars().count() > NAME_LIMIT {
        return Err(PlaylistError::BadName);
    }
    Ok(name.to_owned())
}

#[derive(Debug)]
pub enum PlaylistError {
    EmptyName,
    BadName,
    Exists,
    Io(io::Error),
}

impl From<io::Error> for PlaylistError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl fmt::Display for PlaylistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str(tr("Введите название", "Enter a name")),
            Self::BadName => f.write_str(&tr(
                format!("Название не может начинаться с точки, содержать «/» и быть длиннее {NAME_LIMIT} символов"),
                format!("A name cannot start with a dot, contain “/” or be longer than {NAME_LIMIT} characters"),
            )),
            Self::Exists => f.write_str(tr("Плейлист с таким названием уже есть", "A playlist with this name already exists")),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PlaylistError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_add_remove_delete() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("playlists");
        assert!(list(&dir).unwrap().is_empty());

        assert_eq!(create(&dir, "  Дорога ").unwrap(), "Дорога");
        create(&dir, "бег").unwrap();
        assert!(matches!(create(&dir, "дорога"), Err(PlaylistError::Exists)));
        assert!(matches!(create(&dir, " "), Err(PlaylistError::EmptyName)));
        assert!(matches!(create(&dir, "a/b"), Err(PlaylistError::BadName)));
        assert!(matches!(create(&dir, ".hidden"), Err(PlaylistError::BadName)));
        assert_eq!(list(&dir).unwrap(), ["бег", "Дорога"]);

        let a = PathBuf::from("/m/a.mp3");
        let b = PathBuf::from("/m/Б б.mp3");
        assert_eq!(add(&dir, "Дорога", &[a.clone(), b.clone()]).unwrap(), 2);
        assert_eq!(add(&dir, "Дорога", &[b.clone(), a.clone()]).unwrap(), 0);
        assert_eq!(load(&dir, "Дорога").unwrap(), [a.clone(), b.clone()]);
        assert_eq!(fs::read_to_string(dir.join("Дорога.m3u8")).unwrap(), "#EXTM3U\n/m/a.mp3\n/m/Б б.mp3\n");

        assert_eq!(remove(&dir, "Дорога", std::slice::from_ref(&a)).unwrap(), 1);
        assert_eq!(load(&dir, "Дорога").unwrap(), [b]);
        delete(&dir, "Дорога").unwrap();
        assert_eq!(list(&dir).unwrap(), ["бег"]);
    }

    #[test]
    fn parse_skips_comments_and_resolves_relative_paths() {
        let text = "\u{feff}#EXTM3U\r\n#EXTINF:10,A - B\r\n/m/a.mp3\r\n\r\nsub/b.flac\n";
        assert_eq!(parse(text, Path::new("/p")), [PathBuf::from("/m/a.mp3"), PathBuf::from("/p/sub/b.flac")]);
    }
}
