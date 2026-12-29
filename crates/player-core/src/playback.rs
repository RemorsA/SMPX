//! Воспроизведение. Снаружи - небольшой интерфейс [`Playback`], внутри - rodio
//! (symphonia + cpal): бэкенд можно заменить, не трогая окно.

use std::fmt;
use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::cpal::{self, HostId};
use rodio::source::SeekError;
use rodio::{ChannelCount, Decoder, DeviceSinkBuilder, DeviceSinkError, MixerDeviceSink, Player, Sample, SampleRate, Source};
use serde::{Deserialize, Serialize};

use crate::equalizer::{EqControl, Equalizer, Gains};
use crate::i18n::tr;
use crate::spectrum::SampleRing;

/// Сэмплы для анализатора уходят пачками, чтобы не брать блокировку на каждый.
const TAP_CHUNK: usize = 256;
/// Выход не брал звук дольше этого, мс, - считается умершим (`Health::alive`): поток бывает
/// закрыт и без сообщения об ошибке.
const STALL_MS: u64 = 1500;
/// Через столько сэмплов `Pulse` отмечает, что выход жив: около 10 мс звука.
const PULSE_CHUNK: u32 = 1024;

/// Один играющий трек: открыт, играет или на паузе, громкость.
///
/// Звуковое устройство открывается при первом треке, а не при запуске:
/// пока ничего не играет, плеер не держит звук.
pub struct Playback {
    device: Option<OpenOutput>,
    /// Звуковая система и устройство из настроек.
    output: Output,
    player: Option<Player>,
    /// Открытый файл: при смене выхода трек открывается заново с того же места.
    path: Option<PathBuf>,
    ring: Arc<Mutex<SampleRing>>,
    gain: f32,
    duration: Option<Duration>,
    /// С этого места начат файл, перемотанный заранее ([`OpenedTrack`]): `Player` ведёт время
    /// от нуля. После перемотки в самом плеере - ноль, там время уже от начала трека.
    offset: Duration,
    /// Эквалайзер: общий у всех треков, меняется на ходу.
    eq: EqControl,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            device: None,
            output: Output::default(),
            player: None,
            path: None,
            ring: Arc::default(),
            gain: 1.0,
            duration: None,
            offset: Duration::ZERO,
            eq: EqControl::default(),
        }
    }
}

/// Файл, открытый и перемотанный на место заранее, вне главного потока: долго бывает именно
/// это (длинный mp3 перематывается чтением с начала), и окно на это время не замирает.
/// Играть его начинает [`Playback::play_opened`].
pub struct OpenedTrack {
    path: PathBuf,
    decoder: Decoder<BufReader<File>>,
    at: Duration,
    duration: Option<Duration>,
    /// Выход, открытый заодно, если звук ещё не открывался или прежний умер
    /// ([`Playback::output_to_open`]).
    device: Option<OpenOutput>,
}

impl OpenedTrack {
    pub fn open(path: &Path, at: Duration, output: Option<&Output>) -> Result<Self, PlaybackError> {
        let mut decoder = Decoder::try_from(File::open(path)?)?;
        let duration = decoder.total_duration();
        if !at.is_zero() {
            decoder.try_seek(at)?;
        }
        let device = output.map(open_preferred).transpose()?;
        Ok(Self { path: path.to_owned(), decoder, at, duration, device })
    }

    /// Длительность по данным декодера; бывает неизвестна.
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    /// Место, на которое файл перемотан.
    pub fn at(&self) -> Duration {
        self.at
    }
}

impl Playback {
    /// Открывает файл и сразу играет его. Прежний трек останавливается, только если новый открылся.
    pub fn play_file(&mut self, path: &Path) -> Result<(), PlaybackError> {
        self.play_file_at(path, Duration::ZERO)
    }

    /// То же с места `at`: начало трека при этом не звучит.
    pub fn play_file_at(&mut self, path: &Path, at: Duration) -> Result<(), PlaybackError> {
        let track = OpenedTrack::open(path, at, self.output_to_open())?;
        self.play_opened(track, false)
    }

    /// Выход, который [`OpenedTrack::open`] откроет заодно: звук ещё не открывался или
    /// прежний выход умер.
    pub fn output_to_open(&self) -> Option<&Output> {
        (!self.output_alive()).then_some(&self.output)
    }

    fn output_alive(&self) -> bool {
        self.device.as_ref().is_some_and(|device| device.health.alive())
    }

    /// Открытый выход умер: устройство отключили, звук ушёл в другое (Android закрывает поток
    /// AAudio, когда подключают наушники Bluetooth), звуковой сервер пропал, или выход давно не
    /// берёт звук. Трек в нём стоит, а перемотка ждала бы ответа от него без срока.
    pub fn output_lost(&self) -> bool {
        self.device.is_some() && !self.output_alive()
    }

    /// Файл открытого трека.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Ставит заранее открытый файл вместо прежнего трека: играет сразу или, с `paused`, стоит.
    pub fn play_opened(&mut self, track: OpenedTrack, paused: bool) -> Result<(), PlaybackError> {
        if !self.output_alive() {
            let device = match track.device {
                Some(device) => device,
                None => open_preferred(&self.output)?,
            };
            // Прежний трек был в умершем выходе.
            self.player = None;
            if let Some(old) = self.device.replace(device) {
                old.close();
            }
        }
        self.duration = track.duration;
        self.start(track.decoder, track.at, paused)?;
        self.path = Some(track.path);
        Ok(())
    }

    /// Выход для следующего открытия звука, без проверки: такого сейчас нет (наушники
    /// отключены, нет сервера JACK) - звук пойдёт как в системе, а выбор останется.
    pub fn prefer_output(&mut self, output: Output) {
        self.output = output;
    }

    /// Меняет выход. Трек открыт - переезжает на новый выход с того же места, пауза остаётся
    /// паузой. Выход не нашёлся или не открылся - всё остаётся как было.
    pub fn set_output(&mut self, output: Output) -> Result<(), PlaybackError> {
        if self.device.is_none() {
            // Звук ещё не открывался: выход откроется с первым треком. Есть ли он - видно сразу.
            find_output(&output)?;
            self.output = output;
            return Ok(());
        }
        let device = open_output(&output)?;
        let open = match (&self.path, &self.player) {
            (Some(path), Some(player)) if !player.empty() => Some((path.clone(), self.position(), player.is_paused())),
            _ => None,
        };
        let finished = self.player.as_ref().is_some_and(Player::empty);
        // Старый трек глохнет раньше, чем закроется прежний выход.
        self.player = None;
        if let Some(old) = self.device.replace(device) {
            old.close();
        }
        self.output = output;
        if let Some((path, at, paused)) = open {
            let track = OpenedTrack::open(&path, at, None)?;
            self.start(track.decoder, at, paused)?;
        } else if finished {
            // Доигранный трек остаётся доигранным: пустой плеер на новом выходе.
            if let Some(device) = &self.device {
                self.player = Some(Player::connect_new(device.sink.mixer()));
            }
        }
        Ok(())
    }

    /// Открывает тот же выход заново: так звук догоняет выход PulseAudio по умолчанию, который
    /// сменили в системе.
    pub fn reopen(&mut self) -> Result<(), PlaybackError> {
        self.set_output(self.output.clone())
    }

    /// Звук открыт в PulseAudio «по умолчанию», а основной выход системы уже `default` - пора
    /// переехать на него (поток PulseAudio сам за ним не идёт).
    pub fn lags_behind_default(&self, default: &str) -> bool {
        self.output.system == AudioSystem::Pulse
            && self.output.device.is_none()
            && self.device.as_ref().and_then(|device| device.id.as_deref()).is_some_and(|opened| opened != default)
    }

    /// Пускает на открытом выходе `source`, уже перемотанный на `at` (`OpenedTrack::open`).
    fn start<S>(&mut self, source: S, at: Duration, paused: bool) -> Result<(), PlaybackError>
    where
        S: Source + Send + 'static,
    {
        let Some(device) = &self.device else {
            return Err(PlaybackError::NoOutput);
        };
        lock(&self.ring).clear();
        let player = Player::connect_new(device.sink.mixer());
        player.set_volume(self.gain);
        if paused {
            player.pause();
        }
        // Спектр - после эквалайзера: полосы показывают то, что слышно.
        player.append(Tap::new(Equalizer::new(source, self.eq.clone()), Arc::clone(&self.ring)));
        // Старый Player при удалении глушит свой трек.
        self.player = Some(player);
        self.offset = at;
        Ok(())
    }

    /// Трек открыт: играет, на паузе или уже доигран.
    pub fn has_track(&self) -> bool {
        self.player.is_some()
    }

    pub fn is_playing(&self) -> bool {
        self.player.as_ref().is_some_and(|player| !player.is_paused() && !player.empty())
    }

    /// Открытый трек доигран до конца.
    pub fn is_finished(&self) -> bool {
        self.player.as_ref().is_some_and(Player::empty)
    }

    pub fn pause(&self) {
        if let Some(player) = &self.player {
            player.pause();
        }
    }

    pub fn resume(&self) {
        if let Some(player) = &self.player {
            player.play();
        }
    }

    pub fn stop(&mut self) {
        self.player = None;
        self.path = None;
        self.duration = None;
        self.offset = Duration::ZERO;
    }

    pub fn position(&self) -> Duration {
        self.player.as_ref().map_or(Duration::ZERO, |player| self.offset + player.get_pos())
    }

    /// Длительность по данным декодера; бывает неизвестна (например, mp3 без заголовка Xing).
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    pub fn seek(&mut self, position: Duration) -> Result<(), PlaybackError> {
        let Some(player) = &self.player else {
            return Ok(());
        };
        // rodio ждёт, пока перемотку сделает поток звука, без срока: умерший не сделает никогда,
        // и окно замирает.
        if self.output_lost() {
            return Err(PlaybackError::OutputLost);
        }
        player.try_seek(position)?;
        self.offset = Duration::ZERO;
        Ok(())
    }

    /// Полосы эквалайзера, дБ; `None` - звук как есть. Играющий трек подхватывает их
    /// за несколько миллисекунд.
    pub fn set_equalizer(&self, gains: Option<Gains>) {
        self.eq.set(gains);
    }

    /// Громкость - множитель сэмплов: 0 - тишина, 1 - как в файле.
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = gain;
        if let Some(player) = &self.player {
            player.set_volume(gain);
        }
    }

    /// Копирует в `out` последние сыгранные сэмплы (моно) и возвращает их частоту.
    pub fn latest_samples(&self, out: &mut [f32]) -> u32 {
        let ring = lock(&self.ring);
        ring.latest(out);
        ring.sample_rate()
    }
}

/// Звуковая система: через что плеер выводит звук.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioSystem {
    /// `default` ALSA: звук идёт туда, куда его шлёт система (PipeWire, PulseAudio или карта), и
    /// переезжает вместе с ней.
    #[default]
    Auto,
    #[serde(rename = "pulseaudio")]
    Pulse,
    Alsa,
    Jack,
}

impl AudioSystem {
    /// Хост cpal системы; `None` - «Авто», звук как в системе.
    #[cfg(not(target_os = "android"))]
    fn host(self) -> Option<HostId> {
        match self {
            Self::Auto => None,
            Self::Pulse => Some(HostId::PulseAudio),
            Self::Alsa => Some(HostId::Alsa),
            Self::Jack => Some(HostId::Jack),
        }
    }

    /// На Android выбирать нечего: один AAudio. Система из настроек Linux (пришла с резервной
    /// копией) там значит «как в системе».
    #[cfg(target_os = "android")]
    fn host(self) -> Option<HostId> {
        None
    }

    /// Устройство с таким `id` (из [`output_devices`]) - этой системы.
    pub fn owns(self, id: &str) -> bool {
        let prefix = match self {
            Self::Pulse => "pulseaudio:",
            Self::Alsa => "alsa:",
            Self::Auto | Self::Jack => return false,
        };
        id.starts_with(prefix)
    }

    /// У системы выбирается устройство: у «Авто» и JACK - нет (JACK сам подключает выходы).
    pub fn has_devices(self) -> bool {
        matches!(self, Self::Pulse | Self::Alsa)
    }
}

/// Выход звука: система и устройство в ней (`id` из [`output_devices`]); `None` - устройство
/// системы по умолчанию.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub system: AudioSystem,
    pub device: Option<String>,
}

/// Звуковой выход для списка в настройках: `id` хранится в настройках, `name` видит человек.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

/// Какие звуковые системы есть на этой машине («Авто» есть всегда). Для JACK - загрузилась ли
/// `libjack`, для PulseAudio - есть ли сокет сервера.
pub fn available_systems() -> Vec<AudioSystem> {
    if cfg!(target_os = "android") {
        return vec![AudioSystem::Auto];
    }
    let hosts = cpal::available_hosts();
    [AudioSystem::Auto, AudioSystem::Pulse, AudioSystem::Alsa, AudioSystem::Jack]
        .into_iter()
        .filter(|system| system.host().is_none_or(|host| hosts.contains(&host)))
        .collect()
}

/// Устройства системы для выбора. PulseAudio (и PipeWire через него) - ровно те выходы, что видны
/// в микшере рабочего стола; ALSA - карты; у «Авто» и JACK выбора нет.
///
/// Ходит к звуковому серверу и перебирает устройства: звать не из потока окна.
pub fn output_devices(system: AudioSystem) -> Vec<OutputDevice> {
    if !system.has_devices() {
        return Vec::new();
    }
    let Some(host) = system.host().and_then(|host| cpal::host_from_id(host).ok()) else {
        return Vec::new();
    };
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let list = devices.filter_map(|device| describe(&device));
    match system {
        AudioSystem::Alsa => alsa_cards(list),
        _ => list.collect(),
    }
}

/// `id` основного выхода системы сейчас. Для PulseAudio меняется, когда в системе выбрали другой
/// выход. Ходит к звуковому серверу: звать не из потока окна.
pub fn default_device(system: AudioSystem) -> Option<String> {
    let host = cpal::host_from_id(system.host()?).ok()?;
    Some(host.default_output_device()?.id().ok()?.to_string())
}

/// Следит в своём потоке за основным выходом PulseAudio: раз в 2 с спрашивает сервер и зовёт
/// `changed` с новым `id`, когда выход сменили. Перестаёт, когда значение удалено.
pub struct DefaultWatch {
    stop: Arc<AtomicBool>,
}

impl DefaultWatch {
    pub fn start(changed: impl Fn(String) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        // На Android PulseAudio нет: следить не за чем.
        #[cfg(not(target_os = "android"))]
        Self::spawn(Arc::clone(&stop), changed);
        #[cfg(target_os = "android")]
        drop(changed);
        Self { stop }
    }

    #[cfg(not(target_os = "android"))]
    fn spawn(flag: Arc<AtomicBool>, changed: impl Fn(String) + Send + 'static) {
        std::thread::spawn(move || {
            // Один клиент на всё время: не подключаться к серверу заново каждые 2 с.
            let Ok(host) = cpal::host_from_id(HostId::PulseAudio) else {
                return;
            };
            let mut last: Option<String> = None;
            while !flag.load(Ordering::Relaxed) {
                let now = host
                    .default_output_device()
                    .and_then(|device| device.id().ok())
                    .map(|id| id.to_string());
                if let Some(now) = now
                    && last.as_ref() != Some(&now)
                {
                    if last.is_some() {
                        changed(now.clone());
                    }
                    last = Some(now);
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }
}

impl Drop for DefaultWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn describe(device: &cpal::Device) -> Option<OutputDevice> {
    Some(OutputDevice {
        id: device.id().ok()?.to_string(),
        name: device.description().ok()?.name().to_owned(),
    })
}

/// ALSA показывает у каждой карты десяток записей (`hw`, `plughw`, `front`, `surround51`...) и
/// служебные модули. Для выбора выхода хватает системной записи карты и её HDMI и S/PDIF:
/// одно имя - одна строка.
fn alsa_cards(devices: impl Iterator<Item = OutputDevice>) -> Vec<OutputDevice> {
    const CARD_PCMS: [&str; 3] = ["alsa:sysdefault:", "alsa:hdmi:", "alsa:iec958:"];
    let mut cards: Vec<OutputDevice> = Vec::new();
    for device in devices {
        let card = CARD_PCMS.iter().any(|prefix| device.id.starts_with(prefix));
        if card && !cards.iter().any(|known| known.name == device.name) {
            cards.push(device);
        }
    }
    cards
}

/// Устройство выхода: `None` - «Авто», открывается своим путём ([`open_system`]).
fn find_output(output: &Output) -> Result<Option<cpal::Device>, PlaybackError> {
    let Some(host) = output.system.host() else {
        return Ok(None);
    };
    let host = cpal::host_from_id(host).map_err(|_| PlaybackError::NoSystem)?;
    let device = match &output.device {
        Some(id) => {
            let id: cpal::DeviceId = id.parse().map_err(|_| PlaybackError::NoOutput)?;
            // Устройство другой системы (осталось в настройках) не подходит.
            if id.host() != host.id() {
                return Err(PlaybackError::NoOutput);
            }
            // Сначала по списку: `device_by_id` у ALSA в cpal 0.18 дописывает `,DEV=0` к
            // `sysdefault:CARD=..`, а в списке устройство без него, и карта не находится.
            let listed = host.output_devices().ok().and_then(|mut devices| {
                devices.find(|device| device.id().ok().as_ref() == Some(&id))
            });
            listed.or_else(|| host.device_by_id(&id))
        }
        None => host.default_output_device(),
    };
    device.map(Some).ok_or(PlaybackError::NoOutput)
}

/// Открывает выход ровно как выбран.
fn open_output(output: &Output) -> Result<OpenOutput, PlaybackError> {
    match find_output(output)? {
        Some(device) => Ok(open_device(device)?),
        None => Ok(open_system()?),
    }
}

/// Выбранный выход, а не открылся (наушники отключены, нет сервера JACK) - как в системе.
fn open_preferred(output: &Output) -> Result<OpenOutput, PlaybackError> {
    open_output(output).or_else(|_| Ok(open_system()?))
}

fn open_device(device: cpal::Device) -> Result<OpenOutput, DeviceSinkError> {
    let id = device.id().ok().map(|id| id.to_string());
    let health = Health::new();
    let sink = DeviceSinkBuilder::from_device(device)?
        .with_error_callback(health.on_error())
        .open_sink_or_fallback()?;
    Ok(OpenOutput::new(sink, id, health))
}

/// «Авто» - `default` ALSA. Звук через него идёт туда, куда его шлёт система, и переезжает
/// вместе с ней (подключили наушники). Поток PulseAudio так не умеет: он привязан к выходу,
/// который был основным при открытии. ALSA не открылась - что найдёт rodio.
#[cfg(not(target_os = "android"))]
fn open_system() -> Result<OpenOutput, DeviceSinkError> {
    let health = Health::new();
    let alsa = cpal::host_from_id(HostId::Alsa).ok().and_then(|host| host.default_output_device());
    let sink = alsa
        .ok_or(DeviceSinkError::NoDevice)
        .and_then(DeviceSinkBuilder::from_device)
        .and_then(|builder| builder.with_error_callback(health.on_error()).open_stream())
        .or_else(|_| open_default(&health))?;
    Ok(OpenOutput::new(sink, None, health))
}

/// Android: выход по умолчанию (AAudio); куда идёт звук - решает система.
#[cfg(target_os = "android")]
fn open_system() -> Result<OpenOutput, DeviceSinkError> {
    let health = Health::new();
    let sink = open_default(&health)?;
    Ok(OpenOutput::new(sink, None, health))
}

/// Выход по умолчанию, как `DeviceSinkBuilder::open_default_sink` rodio, но со своим
/// обработчиком ошибок: не открылся - первое устройство, которое откроется.
fn open_default(health: &Health) -> Result<MixerDeviceSink, DeviceSinkError> {
    DeviceSinkBuilder::from_default_device()
        .and_then(|builder| builder.with_error_callback(health.on_error()).open_sink_or_fallback())
        .or_else(|err| {
            let Ok(devices) = cpal::default_host().output_devices() else {
                return Err(err);
            };
            devices
                .filter(|device| {
                    device
                        .description()
                        .is_ok_and(|description| description.driver().is_some_and(|driver| driver != "null"))
                })
                .find_map(|device| {
                    DeviceSinkBuilder::from_device(device)
                        .and_then(|builder| builder.with_error_callback(health.on_error()).open_sink_or_fallback())
                        .ok()
                })
                .ok_or(err)
        })
}

/// Открытый выход звука.
struct OpenOutput {
    sink: MixerDeviceSink,
    /// `id` устройства, которое открыто на самом деле; `None` - «Авто» или запасной выход.
    id: Option<String>,
    health: Health,
}

impl OpenOutput {
    fn new(mut sink: MixerDeviceSink, id: Option<String>, health: Health) -> Self {
        sink.log_on_drop(false);
        let config = sink.config();
        let pulse = Pulse {
            beat: Arc::clone(&health.beat),
            channels: config.channel_count(),
            sample_rate: config.sample_rate(),
            count: 0,
        };
        sink.mixer().add(pulse);
        Self { sink, id, health }
    }

    /// Закрывает выход. Умерший - в своём потоке: cpal при закрытии ждёт свои рабочие потоки,
    /// а у потока PulseAudio, который убил сервер, они не кончаются (проба 28.12.2026), и
    /// окно замерло бы. Такой поток так и остаётся ждать - это лучше, чем зависшее окно.
    fn close(self) {
        if self.health.alive() {
            return;
        }
        let _ = std::thread::Builder::new().name("audio-close".into()).spawn(move || drop(self));
    }
}

/// Признаки жизни открытого выхода: ставит поток звука, читает главный.
///
/// Без них умерший выход не было видно (сообщение пользователя 28.12.2026: подключил наушники
/// Bluetooth - трек встал, «играть» не помогало, перемотка вешала окно, и Android его закрывал).
#[derive(Clone)]
struct Health {
    /// Поток выхода умер: устройство пропало, звуковой сервер ушёл. Ставит обработчик ошибок cpal.
    lost: Arc<AtomicBool>,
    /// Когда выход последний раз брал звук (`clock_ms`), ставит `Pulse`.
    beat: Arc<AtomicU64>,
}

impl Health {
    fn new() -> Self {
        Self { lost: Arc::default(), beat: Arc::new(AtomicU64::new(clock_ms())) }
    }

    /// Обработчик ошибок потока для rodio: отмечает смерть потока и пишет в stderr первую
    /// ошибку и ту, от которой поток умер. Все подряд нельзя: умерший поток ALSA шлёт одну и ту же
    /// без перерыва (полмиллиона строк за полторы секунды в пробе 28.12.2026).
    fn on_error(&self) -> impl FnMut(cpal::Error) + Clone + Send + 'static {
        let lost = Arc::clone(&self.lost);
        let reported = Arc::new(AtomicBool::new(false));
        move |err: cpal::Error| {
            let first = !reported.swap(true, Ordering::Relaxed);
            let died = stream_dead(err.kind()) && !lost.swap(true, Ordering::Relaxed);
            if first || died {
                eprintln!("audio stream error: {err}");
            }
        }
    }

    fn alive(&self) -> bool {
        self.alive_at(clock_ms())
    }

    fn alive_at(&self, now: u64) -> bool {
        !self.lost.load(Ordering::Relaxed) && now.saturating_sub(self.beat.load(Ordering::Relaxed)) < STALL_MS
    }
}

/// После такой ошибки поток выхода больше не играет, его надо открыть заново. Остальные
/// (пропуск сэмплов, звук сам перешёл на другое устройство) поток переживает.
fn stream_dead(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::HostUnavailable
    )
}

/// Миллисекунды от первого вызова: время для `Health::beat`.
fn clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Беззвучный бесконечный источник в микшере выхода: пока выход берёт звук, отмечает время
/// (`Health::beat`). Так видно, что поток жив, и на паузе, и без трека.
struct Pulse {
    beat: Arc<AtomicU64>,
    channels: ChannelCount,
    sample_rate: SampleRate,
    count: u32,
}

impl Iterator for Pulse {
    type Item = Sample;

    fn next(&mut self) -> Option<Self::Item> {
        self.count += 1;
        if self.count >= PULSE_CHUNK {
            self.count = 0;
            self.beat.store(clock_ms(), Ordering::Relaxed);
        }
        Some(0.0)
    }
}

impl Source for Pulse {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Громкость из положения ползунка 0-100. Квадрат: на слух ползунок идёт ровнее, чем по прямой.
pub fn gain_from_percent(percent: f32) -> f32 {
    let share = (percent / 100.0).clamp(0.0, 1.0);
    share * share
}

fn lock(ring: &Mutex<SampleRing>) -> MutexGuard<'_, SampleRing> {
    ring.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub enum PlaybackError {
    Device(DeviceSinkError),
    /// Выбранного выхода нет среди устройств системы.
    NoOutput,
    /// Выбранной звуковой системы нет на этой машине (нет сервера, не загрузилась библиотека).
    NoSystem,
    Open(io::Error),
    Decode(rodio::decoder::DecoderError),
    Seek(SeekError),
    /// Выход звука умер (`Playback::output_lost`).
    OutputLost,
}

impl From<DeviceSinkError> for PlaybackError {
    fn from(err: DeviceSinkError) -> Self {
        Self::Device(err)
    }
}

impl From<io::Error> for PlaybackError {
    fn from(err: io::Error) -> Self {
        Self::Open(err)
    }
}

impl From<rodio::decoder::DecoderError> for PlaybackError {
    fn from(err: rodio::decoder::DecoderError) -> Self {
        Self::Decode(err)
    }
}

impl From<SeekError> for PlaybackError {
    fn from(err: SeekError) -> Self {
        Self::Seek(err)
    }
}

impl fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(err) => write!(f, "{}: {err}", tr("звуковое устройство недоступно", "audio device unavailable")),
            Self::NoOutput => f.write_str(tr("звуковой выход не найден", "no audio output found")),
            Self::NoSystem => f.write_str(tr("звуковая система не найдена", "no sound system found")),
            Self::Open(err) => write!(f, "{}: {err}", tr("файл не открывается", "cannot open the file")),
            Self::Decode(err) => write!(f, "{}: {err}", tr("формат не поддерживается", "unsupported format")),
            Self::Seek(err) => write!(f, "{}: {err}", tr("перемотка не удалась", "seek failed")),
            Self::OutputLost => f.write_str(tr("выход звука не отвечает", "the audio output is not responding")),
        }
    }
}

impl std::error::Error for PlaybackError {}

/// Пропускает звук без изменений и копирует его, сведённым в моно, в кольцо для анализатора.
struct Tap<S> {
    inner: S,
    ring: Arc<Mutex<SampleRing>>,
    chunk: Vec<f32>,
    frame_sum: f32,
    frame_len: u16,
}

impl<S: Source> Tap<S> {
    fn new(inner: S, ring: Arc<Mutex<SampleRing>>) -> Self {
        Self {
            inner,
            ring,
            chunk: Vec::with_capacity(TAP_CHUNK),
            frame_sum: 0.0,
            frame_len: 0,
        }
    }
}

impl<S: Source> Iterator for Tap<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.inner.next()?;
        let channels = self.inner.channels().get();
        self.frame_sum += sample;
        self.frame_len += 1;
        if self.frame_len >= channels {
            self.chunk.push(self.frame_sum / f32::from(self.frame_len));
            self.frame_sum = 0.0;
            self.frame_len = 0;
            if self.chunk.len() >= TAP_CHUNK {
                // Звуковой поток не ждёт окно: занято - эта пачка просто не попадёт в анализ.
                if let Ok(mut ring) = self.ring.try_lock() {
                    ring.push(&self.chunk, self.inner.sample_rate().get());
                }
                self.chunk.clear();
            }
        }
        Some(sample)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: Source> Source for Tap<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.chunk.clear();
        self.frame_sum = 0.0;
        self.frame_len = 0;
        self.inner.try_seek(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::num::NonZero;

    use rodio::buffer::SamplesBuffer;

    use crate::library::tests::write_wav;

    #[test]
    fn device_belongs_to_its_system_only() {
        let pulse = "pulseaudio:alsa_output.pci-0000_13_00.6.analog-stereo";
        let alsa = "alsa:sysdefault:CARD=Generic_1";

        assert!(AudioSystem::Pulse.owns(pulse));
        assert!(!AudioSystem::Pulse.owns(alsa));
        assert!(AudioSystem::Alsa.owns(alsa));
        assert!(!AudioSystem::Alsa.owns(pulse));
        assert!(!AudioSystem::Auto.owns(pulse));
        assert!(!AudioSystem::Jack.owns("jack:output"));
    }

    #[test]
    fn auto_is_always_available_and_has_no_devices() {
        assert_eq!(available_systems().first(), Some(&AudioSystem::Auto));
        assert!(output_devices(AudioSystem::Auto).is_empty());
        assert!(output_devices(AudioSystem::Jack).is_empty());
    }

    #[test]
    fn alsa_list_keeps_one_row_per_card_output() {
        let raw = [
            ("alsa:null", "Discard all samples (playback) or generate zero samples (capture)"),
            ("alsa:pipewire", "PipeWire Sound Server"),
            ("alsa:default", "Default ALSA Output (currently PipeWire Media Server)"),
            ("alsa:hdmi:CARD=HDMI,DEV=0", "HDA ATI HDMI, Mi monitor"),
            ("alsa:hdmi:CARD=HDMI,DEV=1", "HDA ATI HDMI, HDMI 1"),
            ("alsa:usbstream:CARD=HDMI", "HDA ATI HDMI"),
            ("alsa:sysdefault:CARD=Generic_1", "HD-Audio Generic, ALC897 Analog"),
            ("alsa:front:CARD=Generic_1,DEV=0", "HD-Audio Generic, ALC897 Analog"),
            ("alsa:surround51:CARD=Generic_1,DEV=0", "HD-Audio Generic, ALC897 Analog"),
            ("alsa:hw:CARD=0,DEV=3", "HDA ATI HDMI, Mi monitor"),
            ("alsa:plughw:CARD=0,DEV=3", "HDA ATI HDMI, Mi monitor"),
            ("alsa:hdmi:CARD=Generic,DEV=0", "HDA ATI HDMI, Mi monitor"),
        ];
        let devices = raw.iter().map(|(id, name)| OutputDevice {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
        });

        let cards = alsa_cards(devices);

        let ids: Vec<&str> = cards.iter().map(|device| device.id.as_str()).collect();
        // Служебные модули, `default`, повторы карты (`front`, `hw`, `plughw`) и тёзки - мимо.
        assert_eq!(ids, ["alsa:hdmi:CARD=HDMI,DEV=0", "alsa:hdmi:CARD=HDMI,DEV=1", "alsa:sysdefault:CARD=Generic_1"]);
    }

    #[test]
    fn tap_passes_sound_through_and_feeds_mono_to_ring() {
        let ring = Arc::new(Mutex::new(SampleRing::default()));
        let stereo: Vec<f32> = (0..TAP_CHUNK).flat_map(|i| [i as f32, -(i as f32) + 1.0]).collect();
        let buffer = SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(22_050).unwrap(), stereo.clone());

        let passed: Vec<f32> = Tap::new(buffer, Arc::clone(&ring)).collect();

        assert_eq!(passed, stereo);
        let mut latest = [0.0; 3];
        let rate = {
            let ring = lock(&ring);
            ring.latest(&mut latest);
            ring.sample_rate()
        };
        assert_eq!(latest, [0.5; 3], "(i + 1 - i) / 2 для каждого кадра");
        assert_eq!(rate, 22_050);
    }

    #[test]
    fn decodes_wav_and_seeks_through_tap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        write_wav(&path, 8000, 2);
        let decoder = Decoder::try_from(File::open(&path).unwrap()).unwrap();
        let mut tap = Tap::new(decoder, Arc::default());

        assert_eq!(tap.total_duration(), Some(Duration::from_secs(2)));
        tap.try_seek(Duration::from_secs(1)).unwrap();
        assert_eq!(tap.count(), 8000);
    }

    #[test]
    fn opened_track_starts_from_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        write_wav(&path, 8000, 2);

        let track = OpenedTrack::open(&path, Duration::from_secs(1), None).unwrap();

        assert_eq!(track.duration(), Some(Duration::from_secs(2)));
        assert!(track.device.is_none());
        assert_eq!(track.decoder.count(), 8000);
    }

    #[test]
    fn not_audio_is_a_decode_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fake.mp3");
        std::fs::write(&path, b"not an mp3").unwrap();
        let mut playback = Playback::default();

        let err = playback.play_file(&path).unwrap_err();

        assert!(matches!(err, PlaybackError::Decode(_)), "{err:?}");
        assert!(!playback.has_track());
        assert!(matches!(
            playback.play_file(&dir.path().join("absent.mp3")),
            Err(PlaybackError::Open(_))
        ));
    }

    #[test]
    fn gain_curve_is_quadratic_and_clamped() {
        assert_eq!(gain_from_percent(0.0), 0.0);
        assert_eq!(gain_from_percent(50.0), 0.25);
        assert_eq!(gain_from_percent(100.0), 1.0);
        assert_eq!(gain_from_percent(150.0), 1.0);
        assert_eq!(gain_from_percent(-5.0), 0.0);
    }

    #[test]
    fn output_dies_on_lost_stream_or_long_silence() {
        let health = Health { lost: Arc::default(), beat: Arc::new(AtomicU64::new(1000)) };
        assert!(health.alive_at(1000));
        assert!(health.alive_at(1000 + STALL_MS - 1));
        assert!(!health.alive_at(1000 + STALL_MS));
        // Часы и отметка с разных потоков: отметка позже «сейчас» - выход жив.
        assert!(health.alive_at(900));
        health.lost.store(true, Ordering::Relaxed);
        assert!(!health.alive_at(1000));
    }

    #[test]
    fn only_fatal_stream_errors_kill_the_output() {
        assert!(stream_dead(cpal::ErrorKind::DeviceNotAvailable));
        assert!(stream_dead(cpal::ErrorKind::StreamInvalidated));
        assert!(stream_dead(cpal::ErrorKind::HostUnavailable));
        assert!(!stream_dead(cpal::ErrorKind::Xrun));
        assert!(!stream_dead(cpal::ErrorKind::DeviceChanged));
        assert!(!stream_dead(cpal::ErrorKind::RealtimeDenied));

        let health = Health::new();
        let mut callback = health.on_error();
        callback(cpal::Error::new(cpal::ErrorKind::Xrun));
        assert!(!health.lost.load(Ordering::Relaxed));
        callback(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(health.lost.load(Ordering::Relaxed));
    }

    #[test]
    fn pulse_is_silent_endless_and_marks_the_time() {
        let beat = Arc::new(AtomicU64::new(u64::MAX));
        let mut pulse = Pulse {
            beat: Arc::clone(&beat),
            channels: NonZero::new(2).unwrap(),
            sample_rate: NonZero::new(48_000).unwrap(),
            count: 0,
        };
        for _ in 1..PULSE_CHUNK {
            assert_eq!(pulse.next(), Some(0.0));
        }
        assert_eq!(beat.load(Ordering::Relaxed), u64::MAX);
        assert_eq!(pulse.next(), Some(0.0));
        assert!(beat.load(Ordering::Relaxed) <= clock_ms());
        assert_eq!(pulse.total_duration(), None);
    }
}
