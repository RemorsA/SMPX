//! Удаление в корзину по спецификации freedesktop.org (Trash 1.0): файл переезжает в `files/`
//! корзины, рядом в `info/` - откуда он и когда удалён. Вернуть можно из любого файлового менеджера.
//!
//! Файл на том же диске, что и папка данных, - корзина `$XDG_DATA_HOME/Trash`. На другом диске -
//! корзина в корне этого диска: `.Trash/$uid` (если `.Trash` - общая папка с битом sticky)
//! или `.Trash-$uid`.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::i18n::tr;
use crate::localtime;

/// Переносит файл в корзину. Возвращает, где он теперь.
pub fn trash(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let device = fs::symlink_metadata(&path)?.dev();
    let now = SystemTime::now();
    if let Some(data) = dirs::data_dir() {
        let home = data.join("Trash");
        if make_dir(&home).is_ok() && fs::metadata(&home)?.dev() == device {
            return trash_into(&home, &path, &encode(path.as_os_str().as_bytes()), now);
        }
    }
    let top = top_dir(&path, device)?;
    let relative = path.strip_prefix(&top).map_err(io::Error::other)?;
    let trash = disk_trash(&top)?;
    trash_into(&trash, &path, &encode(relative.as_os_str().as_bytes()), now)
}

/// Корень диска: самая верхняя папка над `path` на том же устройстве.
fn top_dir(path: &Path, device: u64) -> io::Result<PathBuf> {
    let mut top = path.parent().ok_or_else(|| io::Error::other(tr("у файла нет папки", "the file has no folder")))?.to_path_buf();
    while let Some(parent) = top.parent() {
        if fs::metadata(parent)?.dev() != device {
            break;
        }
        top = parent.to_path_buf();
    }
    Ok(top)
}

/// Корзина в корне диска: `.Trash/$uid` в общей папке с битом sticky, иначе `.Trash-$uid`.
fn disk_trash(top: &Path) -> io::Result<PathBuf> {
    let uid = current_uid();
    let shared = top.join(".Trash");
    if let Ok(meta) = fs::symlink_metadata(&shared)
        && meta.is_dir()
        && meta.mode() & 0o1000 != 0
    {
        let own = shared.join(uid.to_string());
        if make_dir(&own).is_ok() && owned_dir(&own, uid) {
            return Ok(own);
        }
    }
    let own = top.join(format!(".Trash-{uid}"));
    make_dir(&own)?;
    if !owned_dir(&own, uid) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, tr(format!("{} - чужая папка", own.display()), format!("{} - folder belongs to another user", own.display()))));
    }
    Ok(own)
}

/// Папка, не ссылка, принадлежит `uid`.
fn owned_dir(dir: &Path, uid: u32) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && meta.uid() == uid)
}

/// Создаёт папку с правами 0700, если её нет.
fn make_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Переносит `path` в корзину `trash`; `info_path` - путь для `.trashinfo`, уже закодированный.
fn trash_into(trash: &Path, path: &Path, info_path: &str, now: SystemTime) -> io::Result<PathBuf> {
    let files = trash.join("files");
    let info = trash.join("info");
    make_dir(&files)?;
    make_dir(&info)?;
    let name = path.file_name().ok_or_else(|| io::Error::other(tr("у пути нет имени файла", "the path has no file name")))?;
    for attempt in 1..=1000 {
        let candidate = numbered(name, attempt);
        let mut info_name = candidate.clone();
        info_name.push(".trashinfo");
        let info_file = info.join(&info_name);
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&info_file) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let target = files.join(&candidate);
        if fs::symlink_metadata(&target).is_ok() {
            let _ = fs::remove_file(&info_file);
            continue;
        }
        let text = format!("[Trash Info]\nPath={info_path}\nDeletionDate={}\n", local_time(now));
        let moved = file.write_all(text.as_bytes()).and_then(|()| file.sync_all()).and_then(|()| fs::rename(path, &target));
        if let Err(err) = moved {
            let _ = fs::remove_file(&info_file);
            return Err(err);
        }
        return Ok(target);
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, tr("в корзине слишком много файлов с таким именем", "too many files with this name in the trash")))
}

/// `Песня.mp3`, затем `Песня.2.mp3`, `Песня.3.mp3`...
fn numbered(name: &std::ffi::OsStr, attempt: u32) -> OsString {
    if attempt == 1 {
        return name.to_owned();
    }
    let path = Path::new(name);
    let mut result = path.file_stem().unwrap_or(name).to_owned();
    result.push(format!(".{attempt}"));
    if let Some(ext) = path.extension() {
        result.push(".");
        result.push(ext);
    }
    result
}

/// Байты пути с `%XX` для всего, кроме букв и цифр ASCII, `/` и `-_.!~*'()` (RFC 2396).
fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/-_.!~*'()".contains(&byte) {
            text.push(char::from(byte));
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    text
}

fn current_uid() -> u32 {
    // SAFETY: getuid не принимает указателей и всегда успешен.
    unsafe { libc::getuid() }
}

/// Местное время `ГГГГ-ММ-ДДTчч:мм:сс`, как требует `DeletionDate`.
fn local_time(now: SystemTime) -> String {
    localtime::local(now).iso()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_file_with_info_and_numbers_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        let song = dir.path().join("Песня 1.mp3");
        fs::write(&song, b"one").unwrap();

        let first = trash_into(&trash, &song, "/m/x", SystemTime::UNIX_EPOCH).unwrap();
        fs::write(&song, b"two").unwrap();
        let second = trash_into(&trash, &song, "/m/x", SystemTime::UNIX_EPOCH).unwrap();

        assert!(!song.exists());
        assert_eq!(first, trash.join("files/Песня 1.mp3"));
        assert_eq!(second, trash.join("files/Песня 1.2.mp3"));
        assert_eq!(fs::read(&second).unwrap(), b"two");
        let info = fs::read_to_string(trash.join("info/Песня 1.2.mp3.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\nPath=/m/x\nDeletionDate="), "{info}");
    }

    #[test]
    fn missing_file_leaves_no_info() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        assert!(trash_into(&trash, &dir.path().join("absent.mp3"), "/x", SystemTime::UNIX_EPOCH).is_err());
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
    }

    #[test]
    fn path_is_percent_encoded() {
        assert_eq!(encode("/home/a b/Ёж (1).mp3".as_bytes()), "/home/a%20b/%D0%81%D0%B6%20(1).mp3");
    }
}
