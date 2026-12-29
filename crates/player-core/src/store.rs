//! Файлы данных плеера в папке данных (`paths`): чтение и запись TOML.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Путь к файлу в папке данных. `None`, если система не знает, где она.
pub(crate) fn data_path(name: &str) -> Option<PathBuf> {
    crate::paths::data_dir().map(|dir| dir.join(name))
}

/// Читает TOML. Файла ещё нет - значение по умолчанию.
pub(crate) fn load<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(err) => Err(err),
    }
}

/// Пишет через временный файл и rename: при сбое старый файл остаётся целым.
pub(crate) fn save<T: Serialize>(value: &T, path: &Path) -> io::Result<()> {
    write_atomic(path, &toml::to_string(value).map_err(io::Error::other)?)
}

/// Текст в файл через временный рядом и rename.
pub(crate) fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}
