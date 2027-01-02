//! Всё, что у Linux и Android своё. Общий код зовёт только то, что здесь: `MediaSession`
//! (системная панель управления музыкой), `SystemTheme`, `dialogs`, `move_to_trash`,
//! `write_art`, `art_url`, `file_access`, `request_file_access`, `haptic`, `system_volume`,
//! `set_system_volume`, `send_to_back`. Обе реализации - одного вида; собирается одна, под свою
//! систему.

/// Файлы какого вида показывать в диалоге: подпись и расширения.
pub type Filter<'a> = (&'a str, &'a [&'a str]);

/// Чем кончилось окно системы для выбора папки (`dialogs::pick_folder`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    Folder(std::path::PathBuf),
    /// Закрыли, ничего не выбрав.
    Cancelled,
    /// Выбрали папку не в памяти устройства (облако): пути у неё нет.
    NotLocal,
    /// Окна выбора в системе нет (Android): папку выбирает своё окно плеера (`folders_ui`).
    NoWindow,
}

/// Память, с которой начинается своё окно выбора папки (`dialogs::storage`): подпись и корень.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Storage {
    pub label: String,
    pub root: std::path::PathBuf,
}

/// Отклик вибрацией (`haptic`): что случилось в окне.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Haptic {
    /// Короткий щелчок: прилипание к закладке, край громкости, перемешать и повтор.
    Tick,
    LongPress,
    ToggleOn,
    ToggleOff,
}

#[cfg(not(target_os = "android"))]
pub mod linux;
#[cfg(not(target_os = "android"))]
pub use linux::{
    MediaSession, SystemTheme, art_url, dialogs, file_access, haptic, move_to_trash, request_file_access,
    send_to_back, set_system_volume, system_volume, write_art,
};

// В тестах на компьютере собирается и заглушка Android: так видно, что её вид не разошёлся.
#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(target_os = "android")]
pub use android::{
    MediaSession, SystemTheme, art_url, dialogs, file_access, haptic, move_to_trash, request_file_access,
    send_to_back, set_activity, set_system_volume, system_volume, write_art,
};

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::android;
    use crate::media::Snapshot;

    /// Заглушка Android вызывается так же, как Linux-версия, и ничего не трогает.
    #[test]
    fn android_stub_has_the_same_shape_and_does_nothing() {
        let mut media = android::MediaSession::start(|| {});
        media.update(Snapshot::default());
        media.set_position(Duration::from_secs(1));
        media.seeked(Duration::ZERO);
        // Без Java нет и папки кэша: обложки для панели не пишутся.
        assert_eq!(media.art_base(1), None);
        media.art_written(Path::new("/nowhere").to_owned());
        drop(media);
        assert!(!android::write_art(Path::new("/nowhere/cover.png"), b"png"));
        assert_eq!(android::art_url(Path::new("/x")), "");

        assert_eq!(android::SystemTheme::watch(|_| {}).first(), None);
        // Java на компьютере нет: доступ есть, просить не у кого.
        assert!(android::file_access());
        assert!(!android::request_file_access());
        android::haptic(super::Haptic::Tick);
        // Своей громкости у системы нет: ползунок - громкость плеера.
        assert_eq!(android::system_volume(), None);
        android::set_system_volume(50.0);
        android::send_to_back();

        let filter = ("Toml", &["toml"][..]);
        // Окна системы без Java нет; памятей для своего окна вне Android тоже.
        assert_eq!(android::dialogs::pick_folder("t", None), super::Picked::Cancelled);
        assert_eq!(android::dialogs::storage(), Vec::new());
        assert_eq!(android::dialogs::pick_file("t", Some(Path::new("/")), filter), None);

        let file = std::env::temp_dir().join(format!("tmp-android-stub-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        assert!(android::move_to_trash(&file).is_err());
        assert!(file.exists());
        std::fs::remove_file(&file).unwrap();
    }
}
