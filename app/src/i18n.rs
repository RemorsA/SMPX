//! Язык интерфейса. Исходные строки - русские: в `.slint` они в `@tr()`, английский перевод -
//! `app/translations/en/LC_MESSAGES/smpx.po`, его вшивает `build.rs`. Строки из
//! Rust выбираются по флагу в `player_core::i18n` (он общий с ядром).

use std::sync::OnceLock;

use player_core::settings::Language;

pub use player_core::i18n::{english, tr};

/// Ставит язык строк Rust и окна по настройке. Звать после создания окна: до него Slint
/// не знает вшитых переводов.
pub fn apply(language: Language) {
    let english = resolve(language, |name| {
        std::env::var(name).ok().or_else(|| (name == "LANG").then(|| SYSTEM_LOCALE.get().cloned()).flatten())
    });
    player_core::i18n::set_english(english);
    // "" - исходный язык (русский), он всегда первый в списке переводов.
    if let Err(err) = slint::select_bundled_translation(if english { "en" } else { "" }) {
        eprintln!("язык окна не переключён: {err}");
    }
}

/// Язык системы, если его нет в переменных окружения: на Android его даёт конфигурация
/// (`ru`, `en`). Читается вместо пустого `LANG`.
static SYSTEM_LOCALE: OnceLock<String> = OnceLock::new();

/// Язык системы для «Авто», когда переменных локали нет. Звать до [`crate::start`].
pub fn set_system_locale(locale: String) {
    let _ = SYSTEM_LOCALE.set(locale);
}

/// Английский ли язык: «Авто» - по локали сообщений (`ru*` - русский, иначе английский).
fn resolve(language: Language, var: impl Fn(&str) -> Option<String>) -> bool {
    match language {
        Language::Ru => false,
        Language::En => true,
        Language::Auto => {
            let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| var(name).filter(|value| !value.is_empty()));
            !locale.is_some_and(|locale| locale.starts_with("ru"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())
    }

    #[test]
    fn auto_follows_message_locale() {
        assert!(!resolve(Language::Auto, env(&[("LANG", "ru_RU.UTF-8")])));
        assert!(resolve(Language::Auto, env(&[("LANG", "en_US.UTF-8")])));
        assert!(resolve(Language::Auto, env(&[("LANG", "de_DE.UTF-8")])));
        // LC_ALL важнее LANG, пустые пропускаются.
        assert!(resolve(Language::Auto, env(&[("LC_ALL", "C"), ("LANG", "ru_RU.UTF-8")])));
        assert!(!resolve(Language::Auto, env(&[("LC_ALL", ""), ("LC_MESSAGES", "ru_RU.UTF-8"), ("LANG", "en_US")])));
        // Локали нет совсем - английский.
        assert!(resolve(Language::Auto, env(&[])));
    }

    #[test]
    fn explicit_choice_wins() {
        assert!(!resolve(Language::Ru, env(&[("LANG", "en_US.UTF-8")])));
        assert!(resolve(Language::En, env(&[("LANG", "ru_RU.UTF-8")])));
    }
}
