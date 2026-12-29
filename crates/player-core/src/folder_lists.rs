//! Плейлисты по папкам: каждая папка первого уровня внутри папки с музыкой - плейлист из всех
//! треков в ней и в её подпапках (просьба пользователя 29.12.2026: плейлист уже собран
//! раскладкой по папкам, создавать его не нужно). Считается по библиотеке, без чтения диска;
//! треки прямо в папке с музыкой ни в одну папку не входят.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use crate::library::Track;

/// Плейлист-папка: имя папки и сколько в ней треков.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderList {
    pub name: String,
    pub count: usize,
}

/// Папка первого уровня, в которой лежит трек; трек прямо в папке с музыкой или вне её -
/// `None`.
pub fn folder_of<'a>(path: &'a Path, music_dir: &Path) -> Option<&'a str> {
    let mut parts = path.strip_prefix(music_dir).ok()?.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return None;
    };
    // У трека должно быть ещё хотя бы имя файла после папки.
    parts.next()?;
    first.to_str()
}

/// Все плейлисты-папки по алфавиту без учёта регистра.
pub fn lists(tracks: &[Track], music_dir: &Path) -> Vec<FolderList> {
    let mut counts: BTreeMap<(String, &str), usize> = BTreeMap::new();
    for track in tracks {
        if let Some(name) = folder_of(&track.path, music_dir) {
            *counts.entry((name.to_lowercase(), name)).or_default() += 1;
        }
    }
    counts.into_iter().map(|((_, name), count)| FolderList { name: name.to_owned(), count }).collect()
}

/// Номера треков папки в порядке файлов: по пути, без учёта регистра.
pub fn tracks_of(tracks: &[Track], music_dir: &Path, name: &str) -> Vec<usize> {
    let mut found: Vec<usize> =
        (0..tracks.len()).filter(|&index| folder_of(&tracks[index].path, music_dir) == Some(name)).collect();
    found.sort_by_cached_key(|&index| tracks[index].path.to_string_lossy().to_lowercase());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str) -> Track {
        Track { path: path.into(), ..Default::default() }
    }

    #[test]
    fn first_level_folders_become_lists_with_nested_tracks() {
        let music = Path::new("/m");
        let tracks = [
            track("/m/root.mp3"),
            track("/m/Rock/b.mp3"),
            track("/m/rock2/x.mp3"),
            track("/m/Rock/Live/a.mp3"),
            track("/m/ambient/c.mp3"),
            track("/other/Rock/z.mp3"),
        ];
        assert_eq!(folder_of(Path::new("/m/root.mp3"), music), None);
        assert_eq!(folder_of(Path::new("/m/Rock/Live/a.mp3"), music), Some("Rock"));
        assert_eq!(folder_of(Path::new("/other/Rock/z.mp3"), music), None);

        let found = lists(&tracks, music);
        let names: Vec<(&str, usize)> = found.iter().map(|list| (list.name.as_str(), list.count)).collect();
        assert_eq!(names, [("ambient", 1), ("Rock", 2), ("rock2", 1)]);
        // По пути без учёта регистра: «b.mp3» раньше «Live/a.mp3».
        assert_eq!(tracks_of(&tracks, music, "Rock"), [1, 3]);
        assert!(tracks_of(&tracks, music, "none").is_empty());
    }
}
