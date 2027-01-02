//! Где остановились: трек, место в нём и список, из которого очередь. После перезапуска плеер
//! встаёт туда же на паузе. Файл - `resume.toml` в папке данных (`paths`).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::search::{Field, Query};
use crate::store;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Resume {
    /// Трек; `None` - ничего не играло или трек убрали.
    pub path: Option<PathBuf>,
    /// Место в треке, миллисекунды от начала.
    pub position_ms: u64,
    /// Список, из которого очередь. `None` - не записан (файл прежней версии, очередь из файлов,
    /// открытых файловым менеджером) или вид списка незнакомый: очередь - папка трека.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "known_queue")]
    pub queue: Option<QueueList>,
}

/// Откуда очередь: список, в котором включили трек.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "list", rename_all = "lowercase")]
pub enum QueueList {
    /// Главная: папки и треки корня папки с музыкой; без неё - вся библиотека.
    Main,
    /// Уровень папки: путь от папки с музыкой, части через `/`.
    Folder { level: String },
    /// Поиск по тексту.
    Search { text: String },
    /// Отбор по полю: каталог, ссылка.
    Field { field: Field, value: String },
    Playlist { name: String },
}

impl QueueList {
    /// Список по запросу окна: `None` - главная.
    pub fn of(query: Option<&Query>) -> Self {
        match query {
            None => Self::Main,
            Some(Query::Folder(level)) => Self::Folder { level: level.clone() },
            Some(Query::Text(text)) => Self::Search { text: text.clone() },
            Some(Query::Field(field, value)) => Self::Field { field: *field, value: value.clone() },
            Some(Query::Playlist(name)) => Self::Playlist { name: name.clone() },
        }
    }

    /// Обратно, в запрос окна: у главной - `None`.
    pub fn query(&self) -> Option<Query> {
        match self {
            Self::Main => None,
            Self::Folder { level } if level.is_empty() => None,
            Self::Folder { level } => Some(Query::Folder(level.clone())),
            Self::Search { text } => Some(Query::Text(text.clone())),
            Self::Field { field, value } => Some(Query::Field(*field, value.clone())),
            Self::Playlist { name } => Some(Query::Playlist(name.clone())),
        }
    }
}

/// Список очереди из файла; незнакомый или битый - `None`, а трек и место читаются как обычно.
fn known_queue<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<QueueList>, D::Error> {
    let value = toml::Value::deserialize(deserializer)?;
    Ok(value.try_into().ok())
}

impl Resume {
    pub fn new(path: Option<PathBuf>, position: Duration, queue: Option<QueueList>) -> Self {
        Self {
            path,
            position_ms: u64::try_from(position.as_millis()).unwrap_or(u64::MAX),
            queue,
        }
    }

    pub fn position(&self) -> Duration {
        Duration::from_millis(self.position_ms)
    }

    pub fn default_path() -> Option<PathBuf> {
        store::data_path("resume.toml")
    }

    /// Файла ещё нет - начинать не с чего.
    pub fn load(path: &Path) -> io::Result<Self> {
        store::load(path)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        store::save(self, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/resume.toml");
        let resume = Resume::new(Some(PathBuf::from("/srv/music/Артист - Трек.flac")), Duration::from_millis(83_250), None);

        resume.save(&path).unwrap();

        let loaded = Resume::load(&path).unwrap();
        assert_eq!(loaded, resume);
        assert_eq!(loaded.position(), Duration::from_millis(83_250));
    }

    #[test]
    fn missing_file_is_nothing() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(Resume::load(&dir.path().join("absent.toml")).unwrap(), Resume::default());
    }

    #[test]
    fn cleared_track_stays_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resume.toml");

        Resume::new(None, Duration::ZERO, None).save(&path).unwrap();

        assert_eq!(Resume::load(&path).unwrap().path, None);
    }

    #[test]
    fn queue_list_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resume.toml");
        let lists = [
            QueueList::Main,
            QueueList::Folder { level: "Rock/Live".into() },
            QueueList::Search { text: "ram".into() },
            QueueList::Field { field: Field::Artist, value: "Anacondaz".into() },
            QueueList::Playlist { name: "В дорогу".into() },
        ];
        for list in lists {
            let resume = Resume::new(Some(PathBuf::from("/m/a.mp3")), Duration::from_secs(7), Some(list.clone()));

            resume.save(&path).unwrap();

            assert_eq!(Resume::load(&path).unwrap(), resume);
            assert_eq!(QueueList::of(list.query().as_ref()), list);
        }
    }

    #[test]
    fn queue_list_and_query_agree() {
        assert_eq!(QueueList::of(None).query(), None);
        assert_eq!(QueueList::Folder { level: String::new() }.query(), None);
        let query = Query::Field(Field::Year, "2023".into());
        assert_eq!(QueueList::of(Some(&query)).query(), Some(query));
    }

    #[test]
    fn old_file_has_no_queue_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resume.toml");
        std::fs::write(&path, "path = \"/m/a.mp3\"\nposition_ms = 5000\n").unwrap();

        let loaded = Resume::load(&path).unwrap();

        assert_eq!(loaded.path.as_deref(), Some(Path::new("/m/a.mp3")));
        assert_eq!(loaded.queue, None);
    }

    #[test]
    fn unknown_queue_list_keeps_the_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resume.toml");
        std::fs::write(&path, "path = \"/m/a.mp3\"\nposition_ms = 5000\n\n[queue]\nlist = \"radio\"\nurl = \"x\"\n").unwrap();

        let loaded = Resume::load(&path).unwrap();

        assert_eq!(loaded.position(), Duration::from_secs(5));
        assert_eq!(loaded.queue, None);
    }
}
