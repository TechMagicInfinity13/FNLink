use std::{env, fs, path::Path};

fn main() {
    slint_build::compile("ui/app.slint").expect("ошибка в ui/app.slint");

    // Встроенные темы: каждый файл themes/*.toml попадает в приложение автоматически.
    // Чтобы добавить тему, достаточно положить в themes/ ещё один файл.
    println!("cargo:rerun-if-changed=themes");
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    let mut files: Vec<_> = fs::read_dir(Path::new(&root).join("themes"))
        .expect("папка themes/ не найдена")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "toml").unwrap_or(false))
        .collect();
    files.sort();
    let mut out = String::from("pub const BUILTIN: &[&str] = &[\n");
    for f in files {
        out.push_str(&format!("    include_str!({:?}),\n", f.display().to_string()));
    }
    out.push_str("];\n");
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("builtin_themes.rs"), out).unwrap();
}
