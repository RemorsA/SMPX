//! Просмотр библиотеки по папкам (29.12.2026, просьба пользователя; заменил «Плейлисты по
//! папкам»): на главной - папки внутри папки с музыкой, под ними треки, лежащие прямо в ней;
//! вошли в папку - её подпапки и треки этого уровня, и так глубже. Нет подпапок - на главной
//! все треки, как раньше.
//!
//! Считается по библиотеке, без чтения диска: папки без треков не видны. Уровень - путь от
//! папки с музыкой, части через `/` (`""` - сама папка с музыкой).

use std::collections::BTreeMap;
use std::path::{Component, Path};

use crate::library::Track;

/// Папка на уровне: имя и сколько в ней треков вместе с подпапками.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub count: usize,
}

/// Что видно на уровне: подпапки по алфавиту без учёта регистра и номера треков прямо в нём
/// (в порядке `tracks`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    pub folders: Vec<Folder>,
    pub tracks: Vec<usize>,
}

impl Level {
    /// На уровне нет ни папок, ни треков: папку удалили или переименовали.
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.tracks.is_empty()
    }
}

/// Уровень `level` библиотеки `tracks` из папки `music_dir`. Треки вне папки с музыкой - на
/// главной, среди треков корня.
pub fn level(tracks: &[Track], music_dir: &Path, level: &str) -> Level {
    let base = music_dir.join(level);
    let mut folders: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut here = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let Ok(rest) = track.path.strip_prefix(&base) else {
            if level.is_empty() && !track.path.starts_with(music_dir) {
                here.push(index);
            }
            continue;
        };
        let mut parts = rest.components();
        let first = parts.next();
        match (first, parts.next()) {
            (Some(Component::Normal(name)), Some(_)) => {
                let name = name.to_string_lossy().into_owned();
                *folders.entry((name.to_lowercase(), name)).or_default() += 1;
            }
            (Some(Component::Normal(_)), None) => here.push(index),
            _ => {}
        }
    }
    Level {
        folders: folders.into_iter().map(|((_, name), count)| Folder { name, count }).collect(),
        tracks: here,
    }
}

/// Уровень внутри: `level` и папка `name` на нём.
pub fn join(level: &str, name: &str) -> String {
    if level.is_empty() { name.to_owned() } else { format!("{level}/{name}") }
}

/// Уровень выше; у главной - `None`.
pub fn parent(level: &str) -> Option<&str> {
    if level.is_empty() {
        return None;
    }
    Some(level.rsplit_once('/').map_or("", |(parent, _)| parent))
}

/// Имя папки уровня (последняя часть пути).
pub fn name(level: &str) -> &str {
    level.rsplit_once('/').map_or(level, |(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str) -> Track {
        Track { path: path.into(), ..Default::default() }
    }

    fn folders(level: &Level) -> Vec<(&str, usize)> {
        level.folders.iter().map(|folder| (folder.name.as_str(), folder.count)).collect()
    }

    #[test]
    fn folders_on_top_and_tracks_of_the_level_below() {
        let music = Path::new("/m");
        let tracks = [
            track("/m/root.mp3"),
            track("/m/Rock/b.mp3"),
            track("/m/rock2/x.mp3"),
            track("/m/Rock/Live/a.mp3"),
            track("/m/ambient/c.mp3"),
            track("/other/z.mp3"),
            track("/m/second.mp3"),
            track("/m/Rock/Live/1999/d.mp3"),
        ];

        let root = level(&tracks, music, "");
        assert_eq!(folders(&root), [("ambient", 1), ("Rock", 3), ("rock2", 1)]);
        assert_eq!(root.tracks, [0, 5, 6], "корень и трек вне папки с музыкой");

        let rock = level(&tracks, music, "Rock");
        assert_eq!(folders(&rock), [("Live", 2)]);
        assert_eq!(rock.tracks, [1]);

        let live = level(&tracks, music, &join("Rock", "Live"));
        assert_eq!(folders(&live), [("1999", 1)]);
        assert_eq!(live.tracks, [3]);

        assert!(level(&tracks, music, "Gone").is_empty());
        // «Rock» не путается с «rock2» и с «Rock» вне папки с музыкой.
        assert_eq!(level(&tracks, music, "rock2").tracks, [2]);
    }

    #[test]
    fn flat_library_shows_all_tracks_on_top() {
        let tracks = [track("/m/a.mp3"), track("/m/b.mp3")];
        let root = level(&tracks, Path::new("/m"), "");
        assert!(root.folders.is_empty());
        assert_eq!(root.tracks, [0, 1]);
    }

    #[test]
    fn level_paths() {
        assert_eq!(join("", "Rock"), "Rock");
        assert_eq!(join("Rock", "Live"), "Rock/Live");
        assert_eq!(parent("Rock/Live"), Some("Rock"));
        assert_eq!(parent("Rock"), Some(""));
        assert_eq!(parent(""), None);
        assert_eq!(name("Rock/Live"), "Live");
        assert_eq!(name("Rock"), "Rock");
    }
}
