//! Оболочка Linux: один плеер на сеанс, тема из XDG-портала, app_id окна в Wayland, файлы из
//! командной строки (`smpx <файлы>`, так их передаёт «Открыть с помощью» файлового менеджера).
//! Сам плеер - в библиотеке (`lib.rs`).

use std::env;
use std::path::{self, PathBuf};

use smpx::platform::SystemTheme;
use smpx::platform::linux::instance::{self, Request};
use smpx::{AppWindow, open_files, show_window};

fn main() -> Result<(), slint::PlatformError> {
    let files = files_from_args();
    let server = match instance::claim(&files) {
        instance::Claim::Running if files.is_empty() => {
            eprintln!("плеер уже запущен: показываю его окно");
            return Ok(());
        }
        instance::Claim::Running => {
            eprintln!("плеер уже запущен: файлы играет он");
            return Ok(());
        }
        instance::Claim::First(server) => server,
    };
    // Тема системы читается, пока поднимается окно; ответ ждём перед показом.
    let system_theme = SystemTheme::watch(smpx::system_theme_changed);
    let ui = AppWindow::new()?;

    // app_id окна в Wayland: по нему окно видно в hyprctl clients и правилах Hyprland.
    // Ставится после new() (там поднимается платформа Slint), но до показа окна.
    slint::set_xdg_app_id("io.github.remorsa.smpx")?;

    smpx::start(&ui, || system_theme.first());
    if !files.is_empty() {
        open_files(files);
    }
    // Повторный запуск плеера показывает это окно, в том числе спрятанное, и играет свои файлы.
    let socket = server.map(|server| {
        server.serve(|request| {
            show_window();
            if let Request::Open(files) = request {
                open_files(files);
            }
        })
    });

    let result = smpx::run(ui);
    if let Some(socket) = socket {
        instance::release(&socket);
    }
    result
}

/// Файлы из командной строки - полными путями: второй запуск отдаёт их плееру, у которого
/// другая текущая папка.
fn files_from_args() -> Vec<PathBuf> {
    env::args_os()
        .skip(1)
        .filter_map(|arg| match path::absolute(&arg) {
            Ok(path) => Some(path),
            Err(err) => {
                eprintln!("{}: {err}", PathBuf::from(arg).display());
                None
            }
        })
        .collect()
}
