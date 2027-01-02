//! Системные диалоги файлов через XDG-портал (`rfd`, без tokio). Блокируют: звать из своего
//! потока. Нет портала - диалог не откроется (`None`), путь вводится вручную в поле.

use std::path::{Path, PathBuf};

use super::super::{Filter, Picked, Storage};

/// Своего окна выбора папки на Linux нет: памяти для него не ищутся.
pub fn storage() -> Vec<Storage> {
    Vec::new()
}

/// Окно портала. Закрыли или портала нет - `Cancelled`: тогда путь вводится в поле.
pub fn pick_folder(title: &str, start: Option<&Path>) -> Picked {
    dialog(title, start).pick_folder().map_or(Picked::Cancelled, Picked::Folder)
}

pub fn pick_file(title: &str, start: Option<&Path>, filter: Filter<'_>) -> Option<PathBuf> {
    dialog(title, start).add_filter(filter.0, filter.1).pick_file()
}

fn dialog(title: &str, start: Option<&Path>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().set_title(title);
    match start {
        Some(dir) => dialog.set_directory(dir),
        None => dialog,
    }
}
