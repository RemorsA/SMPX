//! Мини-обложки для списка треков: читаются в фоне по запросу.
//!
//! Очередь работает «последний запрошенный - первый»: при прокрутке сначала читаются строки,
//! которые видны сейчас, а не те, что уже пролистали. Очередь ограничена: самый старый запрос
//! выпадает и возвращается вызывающему, чтобы тот мог запросить его снова.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::SystemTime;

use crate::cover::{self, Cover};

/// Больше запросов в очереди не держим: всё, что старше, уже прокручено.
pub const QUEUE_LIMIT: usize = 64;

/// Чья обложка: путь трека и время изменения файла. Файл поменялся - это уже другой ключ.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
}

struct Job {
    key: ThumbKey,
    side: u32,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Фоновые потоки, которые читают мини-обложки. При drop потоки заканчиваются.
pub struct ThumbLoader {
    shared: Arc<Shared>,
}

impl ThumbLoader {
    /// Запускает `workers` потоков. `deliver(ключ, обложка)` вызывается из фонового потока
    /// для каждого прочитанного запроса; `None` - у трека нет обложки.
    pub fn start(
        workers: usize,
        deliver: impl Fn(ThumbKey, Option<Cover>) + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let deliver = Arc::new(deliver);
        for _ in 0..workers {
            let shared = shared.clone();
            let deliver = deliver.clone();
            thread::spawn(move || {
                while let Some(job) = next_job(&shared) {
                    let cover = cover::read_cover(&job.key.path, job.side);
                    deliver(job.key, cover);
                }
            });
        }
        Self { shared }
    }

    /// Ставит обложку в очередь; большая сторона будет не больше `side` пикселей.
    ///
    /// Возвращает ключ, который выпал из переполненной очереди и прочитан не будет.
    pub fn request(&self, key: ThumbKey, side: u32) -> Option<ThumbKey> {
        let mut queue = self.shared.lock();
        let dropped = if queue.jobs.len() >= QUEUE_LIMIT {
            queue.jobs.pop_front().map(|job| job.key)
        } else {
            None
        };
        queue.jobs.push_back(Job { key, side });
        drop(queue);
        self.shared.ready.notify_one();
        dropped
    }
}

impl Drop for ThumbLoader {
    fn drop(&mut self) {
        let mut queue = self.shared.lock();
        queue.closed = true;
        queue.jobs.clear();
        drop(queue);
        self.shared.ready.notify_all();
    }
}

/// Ждёт следующий запрос. `None` - загрузчик закрыт.
fn next_job(shared: &Shared) -> Option<Job> {
    let mut queue = shared.lock();
    loop {
        if queue.closed {
            return None;
        }
        if let Some(job) = queue.jobs.pop_back() {
            return Some(job);
        }
        queue = shared.ready.wait(queue).unwrap_or_else(PoisonError::into_inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;
    use std::time::Duration;

    use crate::library::tests::write_wav;

    fn key(path: &str) -> ThumbKey {
        ThumbKey {
            path: PathBuf::from(path),
            modified: None,
        }
    }

    #[test]
    fn full_queue_drops_the_oldest_request() {
        // Без потоков очередь никто не разбирает.
        let loader = ThumbLoader::start(0, |_, _| {});
        for index in 0..QUEUE_LIMIT {
            assert_eq!(loader.request(key(&format!("/{index}")), 10), None);
        }
        assert_eq!(loader.request(key("/new"), 10), Some(key("/0")));
        assert_eq!(loader.request(key("/newer"), 10), Some(key("/1")));
    }

    #[test]
    fn reads_requested_covers_in_background() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no-cover.wav");
        write_wav(&path, 8000, 1);
        let wanted = ThumbKey {
            path,
            modified: None,
        };

        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let loader = ThumbLoader::start(2, move |key, cover| {
            let _ = sender.lock().unwrap().send((key, cover));
        });
        assert_eq!(loader.request(wanted.clone(), 44), None);

        let (key, cover) = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(key, wanted);
        assert_eq!(cover, None);
    }
}
