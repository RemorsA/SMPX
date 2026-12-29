//! Тема системы из XDG-портала (`org.freedesktop.appearance color-scheme`). Портал есть и в
//! Flatpak, и без него в GNOME, KDE и Hyprland (xdg-desktop-portal-gtk или -gnome).

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedValue, Value};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const NAMESPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";
/// Сколько ждать первого ответа портала до показа окна: дольше - окно открывается тёмным,
/// а тема приходит следом.
const FIRST_WAIT: Duration = Duration::from_millis(300);

/// Первый ответ портала, который ещё может прийти.
pub struct SystemTheme {
    first: mpsc::Receiver<Option<bool>>,
    started: Instant,
}

impl SystemTheme {
    /// Читает тему системы в отдельном потоке и следит за её сменой: каждое новое значение
    /// (`true` - тёмная) уходит в `on_change`, туда же - первое, если его не дождались.
    pub fn watch(on_change: impl Fn(bool) + Send + 'static) -> Self {
        let (sender, first) = mpsc::channel();
        let spawned = thread::Builder::new().name("system-theme".into()).spawn(move || {
            let Some((proxy, signals)) = connect() else {
                let _ = sender.send(None);
                return;
            };
            let scheme = read(&proxy);
            if sender.send(scheme).is_err()
                && let Some(dark) = scheme
            {
                on_change(dark);
            }
            for message in signals {
                let Ok((namespace, key, value)) = message.body().deserialize::<(String, String, OwnedValue)>()
                else {
                    continue;
                };
                if namespace == NAMESPACE
                    && key == KEY
                    && let Some(dark) = dark_from(&value)
                {
                    on_change(dark);
                }
            }
        });
        if let Err(err) = spawned {
            eprintln!("Тема системы не читается: поток не запущен ({err})");
        }
        Self { first, started: Instant::now() }
    }

    /// Тема системы, если портал ответил за `FIRST_WAIT` от запуска; иначе `None`.
    pub fn first(&self) -> Option<bool> {
        let left = FIRST_WAIT.saturating_sub(self.started.elapsed());
        self.first.recv_timeout(left).ok().flatten()
    }
}

/// Подписка на смену настроек и прокси для чтения; `None` - нет сессионной шины или портала.
fn connect() -> Option<(Proxy<'static>, zbus::blocking::proxy::SignalIterator<'static>)> {
    let connection = Connection::session().ok()?;
    let proxy = Proxy::new(&connection, PORTAL, PORTAL_PATH, SETTINGS).ok()?;
    // Подписка до чтения: смена темы между ними не потеряется.
    let signals = proxy.receive_signal("SettingChanged").ok()?;
    Some((proxy, signals))
}

fn read(proxy: &Proxy<'_>) -> Option<bool> {
    let value: OwnedValue = proxy
        .call("ReadOne", &(NAMESPACE, KEY))
        // ReadOne - с версии 2 портала; старый Read отдаёт значение, завёрнутое ещё раз.
        .or_else(|_| proxy.call("Read", &(NAMESPACE, KEY)))
        .ok()?;
    dark_from(&value)
}

/// `color-scheme`: 1 - тёмная, 2 - светлая, 0 - без предпочтения (тогда `None`).
fn dark_from(value: &Value<'_>) -> Option<bool> {
    match value {
        Value::U32(1) => Some(true),
        Value::U32(2) => Some(false),
        Value::Value(inner) => dark_from(inner),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_scheme_values() {
        assert_eq!(dark_from(&Value::U32(1)), Some(true));
        assert_eq!(dark_from(&Value::U32(2)), Some(false));
        assert_eq!(dark_from(&Value::U32(0)), None);
        // Старый Read: значение внутри ещё одного variant.
        assert_eq!(dark_from(&Value::Value(Box::new(Value::U32(2)))), Some(false));
        assert_eq!(dark_from(&Value::from("dark")), None);
    }

    /// Живой портал этой машины; нужна сессионная шина: `cargo test -- --ignored portal`.
    #[test]
    #[ignore]
    fn portal_answers() {
        let (proxy, _signals) = connect().expect("портал недоступен");
        println!("тема системы тёмная: {:?}", read(&proxy));
    }
}
