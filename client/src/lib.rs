//! FNLink — клиент. Одна кодовая база для Linux, Windows и Android.

slint::include_modules!();

pub mod api;
mod app;
pub mod avatar;
pub mod photo;
mod store;
pub mod themes;
pub mod ws;

use std::path::PathBuf;

/// Идентификатор приложения (имя файла ярлыка без `.desktop`).
const APP_ID: &str = "fnlink";

/// Запуск приложения. `data_dir` — папка для локальных данных (сессия).
pub fn run(data_dir: PathBuf) -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    // Идентификатор приложения для Linux (Wayland: app_id, X11: класс окна). Он должен совпадать с именем
    // ярлыка packaging/linux/fnlink.desktop: по нему панель задач объединяет окно и закреплённую иконку.
    // Без него появлялась вторая, безымянная иконка. На Windows и Android вызов ничего не делает.
    let _ = slint::set_xdg_app_id(APP_ID);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("не удалось создать tokio runtime");
    let app = app::App::new(rt.handle().clone(), ui.as_weak(), data_dir);
    app.bind(&ui);
    app.restore_session();
    ui.run()
    // здесь `rt` уничтожается, фоновые задачи останавливаются
}

/// Папка данных по умолчанию для десктопа.
pub fn default_data_dir() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("fnlink")
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: slint::android::AndroidApp) {
    let dir = app.internal_data_path().unwrap_or_else(std::env::temp_dir);
    slint::android::init(app).expect("android init");
    run(dir).expect("run");
}
