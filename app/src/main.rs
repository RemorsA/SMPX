//! Оболочка Linux: один плеер на сеанс, тема из XDG-портала, app_id окна в Wayland.
//! Сам плеер - в библиотеке (`lib.rs`).

use smpx::platform::SystemTheme;
use smpx::platform::linux::instance;
use smpx::{AppWindow, show_window};

fn main() -> Result<(), slint::PlatformError> {
    let server = match instance::claim() {
        instance::Claim::Running => {
            eprintln!("плеер уже запущен: показываю его окно");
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
    // Повторный запуск плеера показывает это окно, в том числе спрятанное.
    let socket = server.map(|server| server.serve(show_window));

    let result = smpx::run(ui);
    if let Some(socket) = socket {
        instance::release(&socket);
    }
    result
}
