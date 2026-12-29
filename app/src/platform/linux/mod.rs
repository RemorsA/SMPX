//! Linux: MPRIS на D-Bus, тема из XDG-портала, системные диалоги файлов, корзина freedesktop,
//! один плеер на сеанс (сокет). В сборку под Android ничего отсюда не попадает.

pub mod dialogs;
pub mod instance;
mod mpris;
mod portal;

use std::io;
use std::path::Path;

pub use mpris::{Mpris as MediaSession, file_url as art_url, write_art};
pub use portal::SystemTheme;

/// Доступ к файлам с музыкой: на Linux его не просят, он есть всегда.
pub fn file_access() -> bool {
    true
}

/// Просить доступ не у кого: ничего не открывается.
pub fn request_file_access() -> bool {
    true
}

/// Вибрации на компьютере нет.
pub fn haptic(_kind: super::Haptic) {}

/// Ползунок громкости - громкость самого плеера, у системы своя (`None`).
pub fn system_volume() -> Option<f32> {
    None
}

pub fn set_system_volume(_percent: f32) {}

/// «Назад» Android на главном экране; на компьютере такой клавиши нет, уходить некуда.
pub fn send_to_back() {}

/// Удаление трека и его закладок - в корзину рабочего стола.
pub fn move_to_trash(path: &Path) -> io::Result<()> {
    player_core::trash::trash(path).map(|_| ())
}
