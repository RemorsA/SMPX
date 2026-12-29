//! Где остановились: трек и место в нём. После перезапуска плеер встаёт туда же на паузе.
//! Файл - `resume.toml` в папке данных (`paths`).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::store;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Resume {
    /// Трек; `None` - ничего не играло или трек убрали.
    pub path: Option<PathBuf>,
    /// Место в треке, миллисекунды от начала.
    pub position_ms: u64,
}

impl Resume {
    pub fn new(path: Option<PathBuf>, position: Duration) -> Self {
        Self {
            path,
            position_ms: u64::try_from(position.as_millis()).unwrap_or(u64::MAX),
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
        let resume = Resume::new(Some(PathBuf::from("/srv/music/Артист - Трек.flac")), Duration::from_millis(83_250));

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

        Resume::new(None, Duration::ZERO).save(&path).unwrap();

        assert_eq!(Resume::load(&path).unwrap().path, None);
    }
}
