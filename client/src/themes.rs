//! Темы оформления — это данные, а не код.
//!
//! Тема = один TOML-файл (`client/themes/*.toml` встраиваются в приложение, а файлы из
//! `<папка данных>/themes/` подхватываются без пересборки). В файле достаточно нескольких «семян»
//! (`bg`, `text`, `rail`, `accent`), остальные цвета выводятся автоматически и подтягиваются до
//! читаемого контраста. Любой токен можно переопределить вручную.
//!
//! Формат и рецепт добавления темы: `client/themes/README.md`.

use std::{collections::BTreeMap, fs, path::Path};

use serde::Deserialize;
use slint::ComponentHandle;

use crate::{Backend, MainWindow, Theme, ThemeColors, ThemeItem};

include!(concat!(env!("OUT_DIR"), "/builtin_themes.rs"));

/// Старое значение настройки «как в системе»: больше не поддерживается, заменяется темой по умолчанию.
pub const SYSTEM: &str = "system";
pub const DEFAULT_LIGHT: &str = "paper";
pub const DEFAULT_DARK: &str = "pine";

// ───────────── цвет ─────────────

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

const WHITE: Rgb = Rgb(255, 255, 255);
const BLACK: Rgb = Rgb(0, 0, 0);

impl Rgb {
    pub fn parse(s: &str) -> Option<Rgb> {
        let h = s.trim().strip_prefix('#')?;
        let v = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        match h.len() {
            6 => Some(Rgb(v(0)?, v(2)?, v(4)?)),
            3 => {
                let d = |i: usize| u8::from_str_radix(h.get(i..i + 1)?, 16).ok().map(|x| x * 17);
                Some(Rgb(d(0)?, d(1)?, d(2)?))
            }
            _ => None,
        }
    }

    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }

    fn lin(c: u8) -> f64 {
        let c = c as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    pub fn luminance(self) -> f64 {
        0.2126 * Self::lin(self.0) + 0.7152 * Self::lin(self.1) + 0.0722 * Self::lin(self.2)
    }

    /// Контраст по WCAG (1..21)
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// self·(1−t) + other·t
    pub fn mix(self, other: Rgb, t: f64) -> Rgb {
        let m = |a: u8, b: u8| (a as f64 * (1.0 - t) + b as f64 * t).round().clamp(0.0, 255.0) as u8;
        Rgb(m(self.0, other.0), m(self.1, other.1), m(self.2, other.2))
    }

    fn to_slint(self) -> slint::Color {
        slint::Color::from_rgb_u8(self.0, self.1, self.2)
    }
}

/// Сдвигает `fg` к белому или чёрному (туда, где контрастнее с `bg`), пока контраст ниже `min`.
fn ensure(fg: Rgb, bg: Rgb, min: f64) -> Rgb {
    if fg.contrast(bg) >= min {
        return fg;
    }
    let target = if bg.luminance() > 0.5 { BLACK } else { WHITE };
    let mut t = 0.0;
    let mut c = fg;
    while c.contrast(bg) < min && t < 1.0 {
        t += 0.04;
        c = fg.mix(target, t);
    }
    c
}

fn best_on(bg: Rgb, a: Rgb, b: Rgb) -> Rgb {
    if a.contrast(bg) >= b.contrast(bg) {
        a
    } else {
        b
    }
}

// ───────────── токены ─────────────

/// Единственное место, где перечислены токены на стороне Rust.
/// Новый токен = строка здесь + поле в `ThemeColors` и свойство в `Theme` (ui/app.slint) + вывод в `derive`.
macro_rules! tokens {
    ($($f:ident),* $(,)?) => {
        #[derive(Clone, Debug)]
        pub struct Colors {
            $(pub $f: Rgb,)*
            pub av: [Rgb; 6],
        }

        impl Colors {
            /// Задать токен по имени из файла темы. false — такого токена нет.
            fn set(&mut self, key: &str, v: Rgb) -> bool {
                $(if key == stringify!($f) {
                    self.$f = v;
                    return true;
                })*
                if let Some(i) = key.strip_prefix("av").and_then(|n| n.parse::<usize>().ok()).filter(|i| *i < 6) {
                    self.av[i] = v;
                    return true;
                }
                false
            }

            pub fn to_slint(&self) -> ThemeColors {
                ThemeColors {
                    $($f: self.$f.to_slint(),)*
                    av0: self.av[0].to_slint(),
                    av1: self.av[1].to_slint(),
                    av2: self.av[2].to_slint(),
                    av3: self.av[3].to_slint(),
                    av4: self.av[4].to_slint(),
                    av5: self.av[5].to_slint(),
                }
            }
        }
    };
}

tokens!(
    rail, rail_hover, rail_text, rail_active, rail_active_text, chip_bg, chip_fg, logo_bg, logo_fg, paper, canvas,
    field, ink, muted, line, line_strong, hover, selected, attn, on_attn, online, primary, primary_pressed,
    on_primary, bubble_mine, bubble_other, selection, read,
);

struct Seeds {
    bg: Rgb,
    text: Rgb,
    rail: Rgb,
    accent: Option<Rgb>,
    canvas: Option<Rgb>,
    primary: Option<Rgb>,
    field: Option<Rgb>,
    attn: Option<Rgb>,
    online: Option<Rgb>,
}

/// Из семян получает полный набор токенов. Все подписи подтягиваются до читаемого контраста.
fn derive(dark: bool, s: &Seeds) -> Colors {
    let (bg, text, rail) = (s.bg, s.text, s.rail);
    let canvas = s.canvas.unwrap_or(if dark { bg.mix(WHITE, 0.04) } else { bg.mix(WHITE, 0.55) });
    let field = s.field.unwrap_or(if dark { canvas.mix(WHITE, 0.05) } else { WHITE });
    let accent = s.accent.unwrap_or_else(|| text.mix(bg, 0.55));
    let primary = s.primary.unwrap_or(text);
    let on_primary = best_on(primary, WHITE, rail.mix(BLACK, 0.5));

    let hover = bg.mix(text, 0.05);
    let selected = bg.mix(text, 0.10);

    // пузырь «моих» сообщений: оттенок акцента; текст на нём всегда ≥ 7:1
    let mut k = if dark { 0.28 } else { 0.22 };
    let mut bubble_mine = canvas.mix(accent, k);
    while text.contrast(bubble_mine) < 7.0 && k > 0.02 {
        k -= 0.02;
        bubble_mine = canvas.mix(accent, k);
    }

    // второстепенный текст должен читаться и на выделенной строке, и на пузыре
    let muted = ensure(ensure(text.mix(bg, 0.40), selected, 4.6), bubble_mine, 4.5);

    let rail_toward = if rail.luminance() < 0.4 { WHITE } else { BLACK };
    let rail_active = if dark { rail.mix(WHITE, 0.14) } else { bg };
    let attn = ensure(
        ensure(s.attn.unwrap_or(if dark { Rgb(0xF0, 0x85, 0x60) } else { Rgb(0xB7, 0x3E, 0x19) }), bg, 4.5),
        canvas,
        4.5,
    );
    let online = ensure(s.online.unwrap_or(if dark { Rgb(0x3D, 0xB4, 0xF2) } else { Rgb(0x1C, 0x97, 0xDB) }), bg, 3.0);
    let chip_bg = if dark { primary } else { bg };
    let logo_bg = if dark { primary } else { rail };

    Colors {
        rail,
        rail_hover: rail.mix(rail_toward, 0.08),
        rail_text: ensure(rail.mix(rail_toward, 0.78), rail, 4.5),
        rail_active,
        rail_active_text: ensure(text, rail_active, 4.5),
        chip_bg,
        chip_fg: ensure(text, chip_bg, 4.5),
        logo_bg,
        logo_fg: ensure(if dark { rail } else { bg }, logo_bg, 4.5),
        paper: bg,
        canvas,
        field,
        ink: text,
        muted,
        line: bg.mix(text, 0.14),
        line_strong: bg.mix(text, 0.32),
        hover,
        selected,
        attn,
        on_attn: best_on(attn, WHITE, Rgb(0x1F, 0x12, 0x0D)),
        online,
        primary,
        primary_pressed: primary.mix(BLACK, 0.2),
        on_primary,
        bubble_mine,
        bubble_other: field,
        selection: canvas.mix(accent, 0.35),
        read: ensure(accent, bubble_mine, 3.0),
        av: [
            Rgb(0x4F, 0x7A, 0x66),
            Rgb(0xA3, 0x5D, 0x3A),
            Rgb(0x86, 0x57, 0x7A),
            Rgb(0x6A, 0x74, 0x33),
            Rgb(0x5A, 0x66, 0x72),
            Rgb(0x8F, 0x6B, 0x2E),
        ],
    }
}

// ───────────── тема ─────────────

#[derive(Deserialize)]
struct File {
    id: String,
    name: String,
    base: String,
    #[serde(default)]
    order: i32,
    #[serde(default)]
    colors: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct ThemeDef {
    pub id: String,
    pub name: String,
    pub dark: bool,
    pub order: i32,
    pub colors: Colors,
    /// опечатки в файле темы (неизвестные ключи)
    pub warnings: Vec<String>,
}

impl ThemeDef {
    pub fn parse(src: &str) -> Result<ThemeDef, String> {
        let f: File = toml::from_str(src).map_err(|e| format!("не разобрать TOML: {e}"))?;
        let dark = match f.base.as_str() {
            "dark" => true,
            "light" => false,
            other => return Err(format!("base должен быть \"light\" или \"dark\", а не \"{other}\"")),
        };
        if f.id.is_empty() || f.id == SYSTEM || !f.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("неподходящий id «{}» (латиница, цифры, - и _; «{SYSTEM}» занято)", f.id));
        }
        let mut map = BTreeMap::new();
        for (k, v) in &f.colors {
            let c = Rgb::parse(v).ok_or_else(|| format!("цвет `{k}`: «{v}» — ожидается #RRGGBB"))?;
            map.insert(k.as_str(), c);
        }
        let seed = |a: &str, b: &str| map.get(a).or_else(|| map.get(b)).copied();
        let need = |a: &str, b: &str| seed(a, b).ok_or_else(|| format!("обязательный цвет `{a}` не задан"));
        let seeds = Seeds {
            bg: need("bg", "paper")?,
            text: need("text", "ink")?,
            rail: need("rail", "rail")?,
            accent: map.get("accent").copied(),
            canvas: map.get("canvas").copied(),
            primary: map.get("primary").copied(),
            field: map.get("field").copied(),
            attn: map.get("attn").copied(),
            online: map.get("online").copied(),
        };
        let mut colors = derive(dark, &seeds);
        let mut warnings = Vec::new();
        let mut explicit: Vec<&str> = Vec::new();
        for (k, v) in map {
            if matches!(k, "bg" | "text" | "accent") {
                continue;
            }
            if colors.set(k, v) {
                explicit.push(k);
            } else {
                warnings.push(format!("неизвестный ключ `{k}`"));
            }
        }
        // Ручные цвета (например, свой пузырь) могли «сдвинуть» фон под выведенными подписями:
        // досчитываем контраст по итоговым фонам. Заданное вручную не трогаем.
        let c = &mut colors;
        if !explicit.contains(&"muted") {
            for bg in [c.selected, c.bubble_mine, c.bubble_other, c.canvas, c.paper] {
                c.muted = ensure(c.muted, bg, 4.5);
            }
        }
        if !explicit.contains(&"read") {
            c.read = ensure(c.read, c.bubble_mine, 3.0);
        }
        if !explicit.contains(&"online") {
            for bg in [c.paper, c.canvas] {
                c.online = ensure(c.online, bg, 3.0);
            }
        }
        if !explicit.contains(&"attn") {
            for bg in [c.paper, c.canvas] {
                c.attn = ensure(c.attn, bg, 4.5);
            }
        }
        Ok(ThemeDef { id: f.id, name: f.name, dark, order: f.order, colors, warnings })
    }

    /// Проверка читаемости. Пустой список — тема в порядке.
    pub fn audit(&self) -> Vec<String> {
        let c = &self.colors;
        let mut bad = Vec::new();
        let mut check = |what: &str, fg: Rgb, bg: Rgb, min: f64| {
            let r = fg.contrast(bg);
            if r < min {
                bad.push(format!("{what}: контраст {r:.2}, нужно ≥ {min} ({} на {})", fg.hex(), bg.hex()));
            }
        };
        check("текст на списке", c.ink, c.paper, 4.5);
        check("текст на переписке", c.ink, c.canvas, 4.5);
        check("текст в поле", c.ink, c.field, 4.5);
        check("подпись на списке", c.muted, c.paper, 4.5);
        check("подпись на выделенной строке", c.muted, c.selected, 4.5);
        check("подпись на пузыре «моих»", c.muted, c.bubble_mine, 4.5);
        check("подпись на пузыре собеседника", c.muted, c.bubble_other, 4.5);
        check("текст на пузыре «моих»", c.ink, c.bubble_mine, 4.5);
        check("текст на пузыре собеседника", c.ink, c.bubble_other, 4.5);
        check("надпись на основной кнопке", c.on_primary, c.primary, 4.5);
        check("подписи на рейке", c.rail_text, c.rail, 4.5);
        check("активный пункт рейки", c.rail_active_text, c.rail_active, 4.5);
        check("надпись на «чипе»", c.chip_fg, c.chip_bg, 4.5);
        check("«внимание» (текст) на списке", c.attn, c.paper, 4.5);
        check("«внимание» (текст) на переписке", c.attn, c.canvas, 4.5);
        check("надпись на бейдже", c.on_attn, c.attn, 4.5);
        check("значок «в сети» на списке", c.online, c.paper, 3.0);
        check("значок «в сети» на переписке", c.online, c.canvas, 3.0);
        check("галочки «прочитано»", c.read, c.bubble_mine, 3.0);
        check("значок в логотипе", c.logo_fg, c.logo_bg, 3.0);
        for (i, a) in c.av.iter().enumerate() {
            check(&format!("буква на аватарке {i}"), WHITE, *a, 4.5);
        }
        bad
    }

    /// Карточка темы для выбора в настройках.
    pub fn item(&self, id: &str, name: &str, desc: &str) -> ThemeItem {
        let c = &self.colors;
        ThemeItem {
            id: id.into(),
            name: name.into(),
            desc: desc.into(),
            dark: self.dark,
            bg: c.paper.to_slint(),
            rail: c.rail.to_slint(),
            bubble: c.bubble_mine.to_slint(),
            primary: c.primary.to_slint(),
        }
    }
}

// ───────────── реестр ─────────────

/// Встроенные темы + пользовательские из `user_dir` (одинаковый id — пользовательская побеждает).
pub fn load_all(user_dir: Option<&Path>) -> Vec<ThemeDef> {
    let mut list: Vec<ThemeDef> = Vec::new();
    let mut add = |src: &str, origin: &str| match ThemeDef::parse(src) {
        Ok(t) => {
            for w in &t.warnings {
                eprintln!("тема {origin}: {w}");
            }
            list.retain(|x| x.id != t.id);
            list.push(t);
        }
        Err(e) => eprintln!("тема {origin}: {e}"),
    };
    for (i, src) in BUILTIN.iter().enumerate() {
        add(src, &format!("(встроенная #{i})"));
    }
    if let Some(dir) = user_dir {
        if let Ok(rd) = fs::read_dir(dir) {
            let mut paths: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
            paths.sort();
            for p in paths.into_iter().filter(|p| p.extension().map(|x| x == "toml").unwrap_or(false)) {
                if let Ok(src) = fs::read_to_string(&p) {
                    add(&src, &p.display().to_string());
                }
            }
        }
    }
    list.sort_by(|a, b| (a.order, &a.name).cmp(&(b.order, &b.name)));
    list
}

/// Тема по id; неизвестный id (и старое значение «system») → светлая по умолчанию.
pub fn resolve<'a>(list: &'a [ThemeDef], id: &str) -> &'a ThemeDef {
    list.iter()
        .find(|t| t.id == id)
        .or_else(|| list.iter().find(|t| t.id == DEFAULT_LIGHT))
        .or_else(|| list.first())
        .expect("нет ни одной темы")
}

/// Список для экрана настроек.
pub fn items(list: &[ThemeDef]) -> Vec<ThemeItem> {
    list.iter().map(|t| t.item(&t.id, &t.name, if t.dark { "Тёмная" } else { "Светлая" })).collect()
}

/// Применить тему к интерфейсу (вызывать из потока интерфейса).
pub fn apply(ui: &MainWindow, def: &ThemeDef) {
    ui.global::<Theme>().set_c(def.colors.to_slint());
    ui.global::<Backend>().set_dark(def.dark);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_parse_and_are_readable() {
        let list = load_all(None);
        assert!(list.len() >= 2, "встроенных тем меньше двух");
        let mut ids = std::collections::HashSet::new();
        let mut problems = Vec::new();
        for t in &list {
            assert!(ids.insert(t.id.clone()), "повторяющийся id темы: {}", t.id);
            assert!(t.warnings.is_empty(), "тема {}: {:?}", t.id, t.warnings);
            for p in t.audit() {
                problems.push(format!("[{}] {p}", t.id));
            }
        }
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
        assert!(list.iter().any(|t| t.id == DEFAULT_LIGHT && !t.dark));
        assert!(list.iter().any(|t| t.id == DEFAULT_DARK && t.dark));
    }

    #[test]
    fn minimal_theme_is_derived_and_readable() {
        let t = ThemeDef::parse("id=\"x\"\nname=\"X\"\nbase=\"dark\"\n[colors]\nbg=\"#202020\"\ntext=\"#EEEEEE\"\nrail=\"#101010\"\n").unwrap();
        assert!(t.audit().is_empty(), "{:?}", t.audit());
    }

    #[test]
    fn bad_files_are_rejected_with_reasons() {
        assert!(ThemeDef::parse("id=\"x\"\nname=\"X\"\nbase=\"blue\"").unwrap_err().contains("base"));
        assert!(ThemeDef::parse("id=\"x\"\nname=\"X\"\nbase=\"dark\"\n[colors]\nbg=\"red\"").unwrap_err().contains("#RRGGBB"));
        assert!(ThemeDef::parse("id=\"x\"\nname=\"X\"\nbase=\"dark\"\n[colors]\nbg=\"#000\"").unwrap_err().contains("обязательный"));
        assert!(ThemeDef::parse("id=\"system\"\nname=\"X\"\nbase=\"dark\"").unwrap_err().contains("id"));
    }
}
