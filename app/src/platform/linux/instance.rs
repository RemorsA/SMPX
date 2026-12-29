//! Один плеер на сеанс. Первый запуск слушает сокет в `$XDG_RUNTIME_DIR`, следующий просит его
//! показать окно и выходит: два плеера не играют поверх друг друга, а окно, спрятанное при
//! закрытии («Продолжить воспроизведение после закрытия окна»), возвращается повторным запуском.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, thread};

const SHOW: &[u8] = b"show\n";

pub enum Claim {
    /// Других плееров нет. `None` - сокет не создать (нет `XDG_RUNTIME_DIR`): плеер работает,
    /// но второй запуск откроет второй плеер.
    First(Option<Server>),
    /// Плеер уже запущен, ему передано «покажи окно».
    Running,
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
}

pub fn claim() -> Claim {
    match socket_path() {
        Some(path) => claim_at(path),
        None => Claim::First(None),
    }
}

fn socket_path() -> Option<PathBuf> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?);
    // Во Flatpak общая для всех запусков приложения папка - `app/<id>`.
    match env::var("FLATPAK_ID") {
        Ok(id) if !id.is_empty() => Some(runtime.join("app").join(id).join("player.sock")),
        _ => Some(runtime.join("smpx.sock")),
    }
}

fn claim_at(path: PathBuf) -> Claim {
    if let Ok(mut stream) = UnixStream::connect(&path)
        && stream.write_all(SHOW).is_ok()
    {
        return Claim::Running;
    }
    // Файл остался от плеера, который не закрылся как следует: на нём никто не слушает.
    let _ = fs::remove_file(&path);
    match UnixListener::bind(&path) {
        Ok(listener) => Claim::First(Some(Server { listener, path })),
        Err(err) => {
            eprintln!("сокет {} не создан: {err}; второй запуск откроет второй плеер", path.display());
            Claim::First(None)
        }
    }
}

impl Server {
    /// Слушает в своём потоке; на каждое «покажи окно» зовёт `show` (из этого потока).
    /// Возвращает путь сокета: его убирают при выходе.
    pub fn serve(self, show: impl Fn() + Send + 'static) -> PathBuf {
        let Self { listener, path } = self;
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    continue;
                };
                if read_request(stream).as_deref() == Some(SHOW) {
                    show();
                }
            }
        });
        path
    }
}

/// Запрос - одна короткая строка. Молчащий собеседник не держит поток дольше секунды.
fn read_request(stream: UnixStream) -> Option<Vec<u8>> {
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    let mut request = Vec::new();
    stream.take(16).read_to_end(&mut request).ok()?;
    Some(request)
}

/// Плеер выходит: сокет больше не нужен.
pub fn release(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;

    fn scratch_socket(name: &str) -> PathBuf {
        let path = env::temp_dir().join(format!("tmp-player-{}-{name}.sock", std::process::id()));
        let _ = fs::remove_file(&path);
        path
    }

    #[test]
    fn second_start_asks_the_first_to_show_its_window() {
        let path = scratch_socket("second");
        let Claim::First(Some(server)) = claim_at(path.clone()) else {
            panic!("первый запуск должен занять сокет");
        };
        let (shown, show_requests) = mpsc::channel();
        let path = server.serve(move || {
            let _ = shown.send(());
        });

        assert!(matches!(claim_at(path.clone()), Claim::Running));
        show_requests.recv_timeout(Duration::from_secs(2)).expect("первый плеер получил «покажи окно»");

        release(&path);
        assert!(!path.exists());
    }

    #[test]
    fn leftover_socket_file_is_taken_over() {
        let path = scratch_socket("leftover");
        // Плеер упал: файл сокета есть, слушателя нет.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());

        let claim = claim_at(path.clone());

        assert!(matches!(claim, Claim::First(Some(_))));
        release(&path);
    }
}
