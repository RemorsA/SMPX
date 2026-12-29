//! Слежение за папкой с музыкой (inotify через notify).

use std::path::Path;
use std::time::Duration;

use notify_debouncer_mini::notify::{self, RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{DebounceEventResult, Debouncer, new_debouncer};

/// Пауза после последнего изменения перед сигналом:
/// копирование целого альбома даёт один сигнал, а не сотню.
pub const DEBOUNCE: Duration = Duration::from_secs(1);

/// Следит за папкой и всеми вложенными, пока объект жив. Drop - слежение останавливается.
pub struct FolderWatcher {
    _debouncer: Debouncer<RecommendedWatcher>,
}

impl FolderWatcher {
    /// `on_change` вызывается из фонового потока notify, когда изменения затихли на `delay`.
    pub fn start(path: &Path, delay: Duration, mut on_change: impl FnMut() + Send + 'static) -> notify::Result<Self> {
        let mut debouncer = new_debouncer(delay, move |result: DebounceEventResult| match result {
            // Изменения или пропущенные события (Rescan): в обоих случаях папку пересчитать.
            Ok(_) => on_change(),
            Err(err) => eprintln!("слежение за папкой: {err}"),
        })?;
        debouncer.watcher().watch(path, RecursiveMode::Recursive)?;
        Ok(Self {
            _debouncer: debouncer,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    const DELAY: Duration = Duration::from_millis(200);
    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn reports_new_file_in_nested_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Album")).unwrap();
        let (tx, rx) = mpsc::channel();
        let _watcher = FolderWatcher::start(dir.path(), DELAY, move || {
            let _ = tx.send(());
        })
        .unwrap();

        fs::write(dir.path().join("Album/new.mp3"), b"").unwrap();

        rx.recv_timeout(WAIT).expect("сигнал об изменении не пришёл");
    }

    #[test]
    fn reports_files_in_folder_created_after_start() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let _watcher = FolderWatcher::start(dir.path(), DELAY, move || {
            let _ = tx.send(());
        })
        .unwrap();

        fs::create_dir(dir.path().join("New Album")).unwrap();
        rx.recv_timeout(WAIT).expect("нет сигнала о новой папке");
        while rx.try_recv().is_ok() {}
        fs::write(dir.path().join("New Album/track.mp3"), b"").unwrap();

        rx.recv_timeout(WAIT).expect("нет сигнала о файле в новой папке");
    }

    #[test]
    fn stops_after_drop() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let watcher = FolderWatcher::start(dir.path(), DELAY, move || {
            let _ = tx.send(());
        })
        .unwrap();

        drop(watcher);
        fs::write(dir.path().join("after.mp3"), b"").unwrap();

        assert!(rx.recv_timeout(DELAY * 5).is_err());
    }

    #[test]
    fn missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();

        assert!(FolderWatcher::start(&dir.path().join("absent"), DELAY, || {}).is_err());
    }
}
