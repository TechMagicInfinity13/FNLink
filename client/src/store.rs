//! Локальное хранилище: адрес сервера и токен сессии (JSON-файл в папке данных приложения).

use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Saved {
    pub server: String,
    pub token: Option<String>,
    /// старое числовое поле (0 как в системе, 1 светлая, 2 тёмная) — только для переноса
    #[serde(default)]
    pub theme: i32,
    /// id темы из client/themes/*.toml (пусто — тема по умолчанию)
    #[serde(default)]
    pub theme_id: String,
    /// открыта ли справа от личного чата плашка с профилем собеседника
    #[serde(default)]
    pub profile_open: bool,
}

impl Saved {
    pub fn theme_id(&self) -> String {
        if !self.theme_id.is_empty() {
            return self.theme_id.clone();
        }
        match self.theme {
            1 => "paper".into(),
            2 => "pine".into(),
            _ => "paper".into(),
        }
    }
}

const FILE: &str = "session.json";

pub fn load(dir: &Path) -> Saved {
    fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(dir: &Path, saved: &Saved) {
    let _ = fs::create_dir_all(dir);
    if let Ok(json) = serde_json::to_string(saved) {
        let _ = fs::write(dir.join(FILE), json);
    }
}

/// Прочитать, изменить и сохранить (остальные поля не теряются).
pub fn update(dir: &Path, f: impl FnOnce(&mut Saved)) {
    let mut saved = load(dir);
    f(&mut saved);
    save(dir, &saved);
}
