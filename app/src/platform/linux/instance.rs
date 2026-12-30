//! Один плеер на сеанс. Первый запуск слушает сокет в `$XDG_RUNTIME_DIR`, следующий передаёт ему
//! свой запрос и выходит: два плеера не играют поверх друг друга, окно, спрятанное при закрытии
//! («Продолжить воспроизведение после закрытия окна»), возвращается повторным запуском, а файлы,
//! открытые из файлового менеджера («Открыть с помощью»), играет уже запущенный плеер.
//!
//! Запрос - `show\n` (показать окно) или `open\n` и пути файлов, каждый с нулевым байтом в конце
//! (в пути Linux его не бывает).

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, thread};

const SHOW: &[u8] = b"show\n";
const OPEN: &[u8] = b"open\n";
/// Длиннее запрос не читается: пути нескольких тысяч треков.
const MAX_REQUEST: u64 = 4 << 20;

/// Что второй запуск просит у первого.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    /// Показать окно.
    Show,
    /// Показать окно и играть эти файлы (полные пути).
    Open(Vec<PathBuf>),
}

pub enum Claim {
    /// Других плееров нет. `None` - сокет не создать (нет `XDG_RUNTIME_DIR`): плеер работает,
    /// но второй запуск откроет второй плеер.
    First(Option<Server>),
    /// Плеер уже запущен, ему передан запрос.
    Running,
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
}

/// Занять плеер на сеанс. Уже запущен - ему уходят `files` (пусто - «покажи окно»).
pub fn claim(files: &[PathBuf]) -> Claim {
    match socket_path() {
        Some(path) => claim_at(path, files),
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

fn claim_at(path: PathBuf, files: &[PathBuf]) -> Claim {
    if let Ok(mut stream) = UnixStream::connect(&path)
        && stream.write_all(&encode(files)).is_ok()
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
    /// Слушает в своём потоке; каждый запрос отдаёт `handle` (из этого потока).
    /// Возвращает путь сокета: его убирают при выходе.
    pub fn serve(self, handle: impl Fn(Request) + Send + 'static) -> PathBuf {
        let Self { listener, path } = self;
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    continue;
                };
                if let Some(request) = read_request(stream).as_deref().and_then(decode) {
                    handle(request);
                }
            }
        });
        path
    }
}

/// Запрос читается до конца (второй запуск закрывает сокет). Молчащий собеседник не держит
/// поток дольше секунды на каждом чтении.
fn read_request(stream: UnixStream) -> Option<Vec<u8>> {
    stream.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    let mut request = Vec::new();
    stream.take(MAX_REQUEST).read_to_end(&mut request).ok()?;
    Some(request)
}

fn encode(files: &[PathBuf]) -> Vec<u8> {
    if files.is_empty() {
        return SHOW.to_vec();
    }
    let mut request = OPEN.to_vec();
    for file in files {
        request.extend_from_slice(file.as_os_str().as_bytes());
        request.push(0);
    }
    request
}

fn decode(request: &[u8]) -> Option<Request> {
    if request == SHOW {
        return Some(Request::Show);
    }
    let paths = request.strip_prefix(OPEN)?;
    let files: Vec<PathBuf> =
        paths.split(|&byte| byte == 0).filter(|path| !path.is_empty()).map(|path| PathBuf::from(OsStr::from_bytes(path))).collect();
    if files.is_empty() { None } else { Some(Request::Open(files)) }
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

    /// Первый запуск на сокете `path`: запросы второго приходят в канал.
    fn first_start(path: &Path) -> (PathBuf, mpsc::Receiver<Request>) {
        let Claim::First(Some(server)) = claim_at(path.to_path_buf(), &[]) else {
            panic!("первый запуск должен занять сокет");
        };
        let (sent, requests) = mpsc::channel();
        let path = server.serve(move |request| {
            let _ = sent.send(request);
        });
        (path, requests)
    }

    #[test]
    fn second_start_asks_the_first_to_show_its_window() {
        let (path, requests) = first_start(&scratch_socket("second"));

        assert!(matches!(claim_at(path.clone(), &[]), Claim::Running));
        let request = requests.recv_timeout(Duration::from_secs(2)).expect("первый плеер получил запрос");
        assert_eq!(request, Request::Show);

        release(&path);
        assert!(!path.exists());
    }

    #[test]
    fn second_start_hands_its_files_to_the_first() {
        let (path, requests) = first_start(&scratch_socket("files"));
        let files = vec![
            PathBuf::from("/home/user/Downloads/Song (live).mp3"),
            PathBuf::from("/home/user/Музыка/трек\nс переводом строки.flac"),
        ];

        assert!(matches!(claim_at(path.clone(), &files), Claim::Running));
        let request = requests.recv_timeout(Duration::from_secs(2)).expect("первый плеер получил файлы");
        assert_eq!(request, Request::Open(files));

        release(&path);
    }

    #[test]
    fn requests_survive_the_round_trip_and_junk_is_ignored() {
        assert_eq!(decode(&encode(&[])), Some(Request::Show));
        let many: Vec<PathBuf> = (0..3000).map(|n| PathBuf::from(format!("/music/папка/{n:04} - трек.mp3"))).collect();
        assert_eq!(decode(&encode(&many)), Some(Request::Open(many)));
        // Не байты UTF-8 в имени файла - тоже путь.
        let odd = PathBuf::from(OsStr::from_bytes(b"/music/\xff\xfe.mp3"));
        assert_eq!(decode(&encode(std::slice::from_ref(&odd))), Some(Request::Open(vec![odd])));

        assert_eq!(decode(b""), None);
        assert_eq!(decode(b"open\n"), None);
        assert_eq!(decode(b"show"), None);
        assert_eq!(decode(b"play\n/music/a.mp3\0"), None);
    }

    #[test]
    fn leftover_socket_file_is_taken_over() {
        let path = scratch_socket("leftover");
        // Плеер упал: файл сокета есть, слушателя нет.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());

        let claim = claim_at(path.clone(), &[]);

        assert!(matches!(claim, Claim::First(Some(_))));
        release(&path);
    }
}
