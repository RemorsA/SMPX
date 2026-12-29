//! MPRIS: плеер виден панели рабочего стола и `playerctl`, ими и медиаклавишами (если они
//! привязаны в окружении) им можно управлять, в том числе со спрятанным окном.
//!
//! Свой поток с соединением D-Bus сеанса (zbus blocking, без tokio). Главный поток шлёт ему
//! снимок состояния (`Mpris::update`), поток отвечает на вопросы шины по последнему снимку и
//! рассылает `PropertiesChanged` по тому, что поменялось. Команды с шины уходят в главный
//! поток через `in_main_thread`. Нет шины сеанса - плеер работает без MPRIS.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use player_core::settings::Repeat;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{fdo, interface};

use crate::app::App;
use crate::media::{Snapshot, Status, TrackMeta};
use crate::in_main_thread;

const BUS_NAME: &str = "org.mpris.MediaPlayer2.smpx";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
/// Свои пути треков: начинаться с `/org/mpris` им нельзя по спецификации.
const TRACK_PATH: &str = "/smpx/track/";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

enum Message {
    Update(Snapshot),
    /// Место прыгнуло (перемотка), микросекунды.
    Seeked(i64),
}

/// Связь главного потока с потоком MPRIS. Уходит - поток закрывает соединение.
pub struct Mpris {
    sender: mpsc::Sender<Message>,
    position: Arc<AtomicI64>,
    /// Папка для картинок обложек (`$XDG_RUNTIME_DIR/smpx`).
    art_dir: Option<PathBuf>,
    /// Записанная картинка обложки играющего трека: прежняя удаляется при смене.
    art_file: Option<PathBuf>,
}

impl Mpris {
    /// Поднимает поток MPRIS. `raise` - показать окно (в том числе спрятанное).
    pub fn start(raise: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        let position = Arc::new(AtomicI64::new(0));
        let shared_position = Arc::clone(&position);
        let spawned = thread::Builder::new().name("mpris".into()).spawn(move || {
            if let Err(err) = serve(&receiver, shared_position, Box::new(raise)) {
                eprintln!("MPRIS не работает: {err}");
            }
        });
        if let Err(err) = spawned {
            eprintln!("MPRIS не запущен: {err}");
        }
        let art_dir = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("smpx"));
        Self {
            sender,
            position,
            art_dir,
            art_file: None,
        }
    }

    pub fn update(&self, snapshot: Snapshot) {
        // Ошибка - поток MPRIS не поднялся (нет шины): сообщать некому.
        let _ = self.sender.send(Message::Update(snapshot));
    }

    pub fn set_position(&self, position: Duration) {
        self.position.store(micros(position), Ordering::Relaxed);
    }

    pub fn seeked(&self, position: Duration) {
        self.set_position(position);
        let _ = self.sender.send(Message::Seeked(micros(position)));
    }

    /// Куда записать картинку обложки трека `id`, без расширения (его даёт сама картинка);
    /// `None` - некуда.
    pub fn art_base(&self, id: u64) -> Option<PathBuf> {
        Some(self.art_dir.as_ref()?.join(format!("cover-{id}")))
    }

    /// Обложка трека записана: прежняя картинка больше не нужна.
    pub fn art_written(&mut self, file: PathBuf) {
        if let Some(old) = self.art_file.replace(file)
            && Some(&old) != self.art_file.as_ref()
        {
            let _ = fs::remove_file(old);
        }
    }
}

impl Drop for Mpris {
    fn drop(&mut self) {
        if let Some(file) = self.art_file.take() {
            let _ = fs::remove_file(file);
        }
    }
}

/// Записать картинку обложки (из фонового потока). Не вышло - без обложки в панели.
pub fn write_art(file: &Path, data: &[u8]) -> bool {
    let written = file.parent().is_some_and(|dir| fs::create_dir_all(dir).is_ok()) && fs::write(file, data).is_ok();
    if !written {
        let _ = fs::remove_file(file);
    }
    written
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Поток MPRIS: соединение, имя на шине, затем снимки из главного потока, пока он жив.
fn serve(receiver: &mpsc::Receiver<Message>, position: Arc<AtomicI64>, raise: Box<dyn Fn() + Send + Sync>) -> zbus::Result<()> {
    let state = Arc::new(Mutex::new(Snapshot::default()));
    let connection = zbus::blocking::connection::Builder::session()?
        .serve_at(OBJECT_PATH, Root { raise })?
        .serve_at(
            OBJECT_PATH,
            Player {
                state: Arc::clone(&state),
                position,
            },
        )?
        .name(BUS_NAME)?
        .build()?;
    let player = connection.object_server().interface::<_, Player>(OBJECT_PATH)?;
    for message in receiver {
        let sent = match message {
            Message::Update(snapshot) => {
                let old = std::mem::replace(&mut *lock(&state), snapshot.clone());
                zbus::block_on(announce(&player.get(), player.signal_emitter(), &old, &snapshot))
            }
            Message::Seeked(position) => zbus::block_on(Player::seeked(player.signal_emitter(), position)),
        };
        if let Err(err) = sent {
            eprintln!("MPRIS: сигнал не отправлен: {err}");
        }
    }
    Ok(())
}

/// `PropertiesChanged` по тому, что поменялось.
async fn announce(player: &Player, emitter: &SignalEmitter<'_>, old: &Snapshot, new: &Snapshot) -> zbus::Result<()> {
    if old.status != new.status {
        player.playback_status_changed(emitter).await?;
    }
    if old.track != new.track {
        player.metadata_changed(emitter).await?;
    }
    if old.volume != new.volume {
        player.volume_changed(emitter).await?;
    }
    if old.repeat != new.repeat {
        player.loop_status_changed(emitter).await?;
    }
    if old.shuffle != new.shuffle {
        player.shuffle_changed(emitter).await?;
    }
    if old.can_step != new.can_step {
        player.can_go_next_changed(emitter).await?;
        player.can_go_previous_changed(emitter).await?;
    }
    if old.can_play != new.can_play {
        player.can_play_changed(emitter).await?;
    }
    if old.can_pause != new.can_pause {
        player.can_pause_changed(emitter).await?;
    }
    if old.can_seek != new.can_seek {
        player.can_seek_changed(emitter).await?;
    }
    Ok(())
}

/// `org.mpris.MediaPlayer2`: само приложение.
struct Root {
    raise: Box<dyn Fn() + Send + Sync>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        (self.raise)();
    }

    fn quit(&self) {
        // Ошибка - цикл событий уже остановлен.
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn identity(&self) -> String {
        "SMPX".to_owned()
    }

    /// Имя ярлыка без `.desktop`: по нему панель берёт значок.
    #[zbus(property(emits_changed_signal = "const"))]
    fn desktop_entry(&self) -> String {
        "io.github.remorsa.smpx".to_owned()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

/// `org.mpris.MediaPlayer2.Player`: воспроизведение.
struct Player {
    state: Arc<Mutex<Snapshot>>,
    position: Arc<AtomicI64>,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        in_main_thread(|app| app.step(true));
    }

    fn previous(&self) {
        in_main_thread(|app| app.step(false));
    }

    fn pause(&self) {
        in_main_thread(App::media_pause);
    }

    fn play_pause(&self) {
        in_main_thread(App::toggle_play);
    }

    fn stop(&self) {
        in_main_thread(App::media_stop);
    }

    fn play(&self) {
        in_main_thread(App::media_play);
    }

    /// Сдвиг от текущего места, микросекунды (назад - отрицательный).
    fn seek(&self, offset: i64) {
        in_main_thread(move |app| app.media_seek_by(offset));
    }

    /// Место в треке `track_id`; трек уже другой или место вне трека - ничего.
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let current = lock(&self.state).track.as_ref().map(|track| track_path(track.id));
        let Ok(position) = u64::try_from(position) else {
            return;
        };
        if current.as_deref() == Some(track_id.as_str()) {
            in_main_thread(move |app| app.media_set_position(Duration::from_micros(position)));
        }
    }

    fn open_uri(&self, _uri: String) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("плеер играет только свою библиотеку".to_owned()))
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> String {
        match lock(&self.state).status {
            Status::Playing => "Playing",
            Status::Paused => "Paused",
            Status::Stopped => "Stopped",
        }
        .to_owned()
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        match lock(&self.state).repeat {
            Repeat::Queue => "Playlist",
            Repeat::Track => "Track",
            Repeat::Off | Repeat::StopAfter => "None",
        }
        .to_owned()
    }

    #[zbus(property)]
    fn set_loop_status(&mut self, value: String) -> fdo::Result<()> {
        let repeat = match value.as_str() {
            "None" => Repeat::Off,
            "Playlist" => Repeat::Queue,
            "Track" => Repeat::Track,
            _ => return Err(fdo::Error::InvalidArgs(format!("нет такого повтора: {value}"))),
        };
        lock(&self.state).repeat = repeat;
        in_main_thread(move |app| app.set_repeat(repeat));
        Ok(())
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        lock(&self.state).shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, value: bool) {
        lock(&self.state).shuffle = value;
        in_main_thread(move |app| app.set_shuffle(value));
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    /// Скорость не меняется; спецификация разрешает просьбу молча не выполнить.
    #[zbus(property)]
    fn set_rate(&mut self, _value: f64) {}

    #[zbus(property(emits_changed_signal = "const"))]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        metadata(lock(&self.state).track.as_deref())
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        lock(&self.state).volume
    }

    #[zbus(property)]
    fn set_volume(&mut self, value: f64) {
        if !value.is_finite() {
            return;
        }
        let value = value.clamp(0.0, 1.0);
        lock(&self.state).volume = value;
        #[allow(clippy::cast_possible_truncation)]
        let percent = (value * 100.0) as f32;
        in_main_thread(move |app| app.media_set_volume(percent));
    }

    /// Меняется непрерывно, поэтому без сигнала: панель спрашивает сама.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.position.load(Ordering::Relaxed)
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        lock(&self.state).can_step
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        lock(&self.state).can_step
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        lock(&self.state).can_play
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        lock(&self.state).can_pause
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        lock(&self.state).can_seek
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

fn track_path(id: u64) -> String {
    format!("{TRACK_PATH}{id}")
}

/// `Metadata` трека; без трека - только `mpris:trackid` «нет трека».
fn metadata(track: Option<&TrackMeta>) -> HashMap<String, OwnedValue> {
    let mut map = HashMap::new();
    let mut put = |key: &str, value: Value<'_>| {
        if let Ok(value) = OwnedValue::try_from(value) {
            map.insert(key.to_owned(), value);
        }
    };
    let Some(track) = track else {
        put("mpris:trackid", ObjectPath::from_static_str_unchecked(NO_TRACK).into());
        return map;
    };
    if let Ok(path) = ObjectPath::try_from(track_path(track.id)) {
        put("mpris:trackid", path.into());
    }
    if let Some(length) = track.length {
        put("mpris:length", micros(length).into());
    }
    put("xesam:title", track.title.as_str().into());
    if let Some(artist) = &track.artist {
        put("xesam:artist", vec![artist.as_str()].into());
    }
    if let Some(album) = &track.album {
        put("xesam:album", album.as_str().into());
    }
    put("xesam:url", file_url(&track.path).into());
    if let Some(art) = &track.art {
        put("mpris:artUrl", art.as_str().into());
    }
    map
}

/// `file://` с процентами для всего, кроме букв, цифр и `/-._~`.
pub fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;

    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_url_escapes_everything_odd() {
        assert_eq!(
            file_url(Path::new("/home/me/Музыка/A & B #1.mp3")),
            "file:///home/me/%D0%9C%D1%83%D0%B7%D1%8B%D0%BA%D0%B0/A%20%26%20B%20%231.mp3"
        );
    }

    #[test]
    fn metadata_without_track_says_no_track() {
        let map = metadata(None);

        assert_eq!(map.len(), 1);
        let id = ObjectPath::try_from(map["mpris:trackid"].clone()).unwrap();
        assert_eq!(id.as_str(), NO_TRACK);
    }

    #[test]
    fn metadata_has_track_fields() {
        let track = TrackMeta {
            id: 7,
            title: "Песня".to_owned(),
            artist: Some("Артист".to_owned()),
            album: None,
            length: Some(Duration::from_secs(185)),
            path: PathBuf::from("/m/a.mp3"),
            art: Some("file:///run/cover-7.jpg".to_owned()),
        };

        let map = metadata(Some(&track));

        let id = ObjectPath::try_from(map["mpris:trackid"].clone()).unwrap();
        assert_eq!(id.as_str(), "/smpx/track/7");
        assert_eq!(i64::try_from(map["mpris:length"].clone()).unwrap(), 185_000_000);
        assert_eq!(String::try_from(map["xesam:title"].clone()).unwrap(), "Песня");
        assert_eq!(<Vec<String>>::try_from(map["xesam:artist"].clone()).unwrap(), vec!["Артист".to_owned()]);
        assert!(!map.contains_key("xesam:album"));
        assert_eq!(String::try_from(map["mpris:artUrl"].clone()).unwrap(), "file:///run/cover-7.jpg");
    }
}
