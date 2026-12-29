//! Где плеер хранит свои файлы: папка настроек и папка данных.
//!
//! На Linux - по XDG: `$XDG_CONFIG_HOME/smpx` и `$XDG_DATA_HOME/smpx`.
//! На Android система даёт приложению свою папку (`AndroidApp::internal_data_path`): оболочка
//! передаёт её в [`set_base`] до первого чтения настроек, и всё лежит в ней, в `config/` и `data/`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const APP_DIR: &str = "smpx";

struct Base {
    config: PathBuf,
    data: PathBuf,
}

static BASE: OnceLock<Base> = OnceLock::new();

/// Своя папка приложения вместо XDG. Звать один раз, до первого обращения к файлам плеера;
/// папка уже задана - ничего не меняется, `false`.
pub fn set_base(dir: &Path) -> bool {
    BASE.set(Base {
        config: dir.join("config"),
        data: dir.join("data"),
    })
    .is_ok()
}

/// Папка настроек (`settings.toml`). `None`, если система не знает, где она.
pub fn config_dir() -> Option<PathBuf> {
    resolve(BASE.get().map(|base| &base.config), dirs::config_dir)
}

/// Папка данных: история, прослушивания, избранное, плейлисты, место, журнал дат.
pub fn data_dir() -> Option<PathBuf> {
    resolve(BASE.get().map(|base| &base.data), dirs::data_dir)
}

/// Заданная папка как есть, иначе папка плеера внутри системной.
fn resolve(base: Option<&PathBuf>, system: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    match base {
        Some(dir) => Some(dir.clone()),
        None => system().map(|dir| dir.join(APP_DIR)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_folder_wins_over_the_system_one() {
        let own = PathBuf::from("/data/user/0/app/files/data");

        assert_eq!(resolve(Some(&own), || Some(PathBuf::from("/home/u/.local/share"))), Some(own));
        assert_eq!(
            resolve(None, || Some(PathBuf::from("/home/u/.local/share"))),
            Some(PathBuf::from("/home/u/.local/share/smpx"))
        );
        assert_eq!(resolve(None, || None), None);
    }
}
