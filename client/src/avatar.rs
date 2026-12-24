//! Аватарки: выбор файла, подготовка к загрузке и декодирование для показа.
//!
//! Перед отправкой картинка обрезается до квадрата и уменьшается до 256×256, поэтому
//! сервер получает небольшой PNG (или JPEG, если PNG вышел тяжёлым).

use std::io::Cursor;

use image::{imageops::FilterType, DynamicImage, ImageFormat, ImageReader, Limits};
use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Сторона аватарки, которую мы загружаем на сервер.
pub const SIDE: u32 = 256;
/// Сервер принимает до 512 КБ; оставляем запас.
const MAX_UPLOAD: usize = 450 * 1024;
/// Исходный файл больше этого не открываем.
const MAX_SOURCE: usize = 25 * 1024 * 1024;

/// Показывает диалог выбора картинки и готовит её к загрузке.
/// `Ok(None)` — пользователь закрыл диалог. На Android диалога пока нет.
#[cfg(not(target_os = "android"))]
pub async fn pick() -> Result<Option<Vec<u8>>, String> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Выберите картинку для аватарки")
        .add_filter("Картинки", &["png", "jpg", "jpeg"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let bytes = file.read().await;
    tokio::task::spawn_blocking(move || prepare(&bytes).map(Some))
        .await
        .map_err(|_| "Не удалось обработать картинку".to_string())?
}

#[cfg(target_os = "android")]
pub async fn pick() -> Result<Option<Vec<u8>>, String> {
    Err("Выбор фото на Android пока недоступен".into())
}

/// Обрезает до квадрата по центру, уменьшает до `SIDE`×`SIDE` и кодирует в PNG/JPEG.
pub fn prepare(src: &[u8]) -> Result<Vec<u8>, String> {
    if src.len() > MAX_SOURCE {
        return Err("Файл слишком большой (максимум 25 МБ)".into());
    }
    let mut reader = ImageReader::new(Cursor::new(src)).with_guessed_format().map_err(|_| bad())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| bad())?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err(bad());
    }
    let side = w.min(h);
    let square = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let small = square.resize_exact(SIDE, SIDE, FilterType::Lanczos3);

    let mut png = Vec::new();
    small.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).map_err(|_| bad())?;
    if png.len() <= MAX_UPLOAD {
        return Ok(png);
    }
    let mut jpg = Vec::new();
    DynamicImage::ImageRgb8(small.to_rgb8())
        .write_to(&mut Cursor::new(&mut jpg), ImageFormat::Jpeg)
        .map_err(|_| bad())?;
    if jpg.len() <= MAX_UPLOAD {
        Ok(jpg)
    } else {
        Err("Картинка получилась слишком тяжёлой".into())
    }
}

fn bad() -> String {
    "Не удалось открыть картинку. Подойдут PNG и JPEG".into()
}

/// Декодирует аватарку с сервера в буфер, который можно передать в интерфейс.
pub fn decode(bytes: &[u8]) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.to_rgba8();
    Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]));
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn prepare_makes_square_256() {
        let out = prepare(&sample(1000, 400)).unwrap();
        let back = decode(&out).unwrap();
        assert_eq!((back.width(), back.height()), (SIDE, SIDE));
        assert!(out.len() < MAX_UPLOAD);
    }

    #[test]
    fn prepare_rejects_garbage() {
        assert!(prepare(b"not an image").is_err());
    }
}
