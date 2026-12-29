pub mod accent;
pub mod added;
pub mod backup;
pub mod bookmarks;
pub mod browse;
pub mod cover;
pub mod equalizer;
pub mod folders;
pub mod i18n;
pub mod library;
pub mod library_cache;
pub mod paths;
pub mod localtime;
pub mod playback;
pub mod playlists;
pub mod resume;
pub mod search;
pub mod settings;
pub mod spectrum;
pub mod sync;
mod store;
pub mod tag_edit;
pub mod tags;
pub mod thumbs;
/// Корзина рабочего стола (freedesktop): на Android её нет.
#[cfg(not(target_os = "android"))]
pub mod trash;
pub mod watch;
