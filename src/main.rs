//! Яндекс Музыка RS — неофициальный клиент Яндекс Музыки. Точка входа: один экземпляр
//! на пользователя, выбор рендерера, запуск окна.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ahead;
mod api;
mod assets;
mod auth;
#[cfg(windows)]
mod chrome;
mod client;
mod config;
mod decode;
mod discord;
mod eq;
mod fade;
mod flac;
mod gui;
mod history;
mod i18n;
mod images;
mod landing;
mod mcp;
#[cfg(target_os = "linux")]
mod mpris;
mod net;
mod obs;
mod output;
mod palette;
mod player;
mod save;
mod secret;
#[cfg(windows)]
mod smtc;
mod stream;
#[cfg_attr(windows, path = "sys/windows.rs")]
#[cfg_attr(target_os = "linux", path = "sys/linux.rs")]
mod sys;
mod tags;
#[cfg(windows)]
mod thumbbar;
#[cfg(windows)]
mod tray;
mod update;
mod vibe;
mod word_lyrics;
mod yandex_id;
mod ynison;

/// С `panic = "abort"` и без консоли паника закрывает приложение без следа. Пишем в log.txt
/// поток, сообщение и место: стек в сборке со `strip` — одни адреса.
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        config::log(format!(
            "паника в потоке «{}»: {}",
            thread.name().unwrap_or("без имени"),
            info.to_string().replace('\n', " ")
        ));
        default(info);
    }));
}

fn main() -> Result<(), slint::PlatformError> {
    log_panics();
    if std::env::args_os().any(|arg| arg == "--mcp-stdio") {
        if let Err(error) = mcp::stdio() {
            eprintln!("Wave Lite MCP: {error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(windows)]
    {
        smtc::register_app_id();
        if std::env::args_os().any(|arg| arg == "--register-start-menu") {
            if let Err(e) = smtc::register_start_menu() {
                config::log(format!("Ярлык «Пуск»: {e}"));
                std::process::exit(1);
            }
            return Ok(());
        }
    }
    #[cfg(target_os = "linux")]
    sys::audio_identity();
    if !sys::claim_instance() {
        sys::wake_existing();
        return Ok(());
    }
    #[cfg(windows)]
    if let Err(e) = smtc::register_start_menu() {
        config::log(format!("Ярлык «Пуск»: {e}"));
    }
    // Skia без видеокарты: память не зависит от драйвера (с OpenGL или D3D окно занимает
    // в 2–3 раза больше). Режим работы («Плавный» или «Лёгкий») меняет только анимации
    // и кэши и переключается на лету (gui::apply_mode).
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("skia-software".into()).select()?;
    // По app_id (Wayland) и WM_CLASS (X11) окружение находит .desktop и значок.
    #[cfg(target_os = "linux")]
    slint::set_xdg_app_id("yamusic-rs")?;
    // Без трея на Linux спрятанное окно было бы не вернуть.
    let start_hidden = cfg!(windows) && std::env::args().any(|a| a == "--tray");
    gui::run(start_hidden)
}
