//! Язык строк, которые ядро отдаёт в окно (подписи тегов, тексты ошибок): русский или
//! английский. Флаг ставит приложение (`app/src/i18n.rs`) по настройке `language`.

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Строки на английском.
pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

/// Строка на языке интерфейса: русская или английская.
pub fn tr<T>(ru: T, en: T) -> T {
    if english() { en } else { ru }
}
