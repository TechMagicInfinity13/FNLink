// На Windows не показывать консоль в release-сборке.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

fn main() {
    let dir = fnlink_client::default_data_dir();
    fnlink_client::run(dir).expect("не удалось запустить интерфейс");
}
