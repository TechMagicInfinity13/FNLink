//! Фото для сообщений: выбор файла и сжатие.
//!
//! Памяти на сервере мало, поэтому фото всегда уменьшается (длинная сторона не больше 1280 px) и сжимается в JPEG
//! так, чтобы весить не больше 350 КБ. Поворот из EXIF (снимки с телефона) учитывается, прозрачные места заливаются белым.

use std::io::Cursor;

use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, metadata::Orientation, DynamicImage, ImageDecoder, ImageReader, Limits,
    Rgb, RgbImage,
};

/// Длинная сторона после уменьшения.
pub const MAX_SIDE: u32 = 1280;
/// Максимальный вес готового файла (сервер принимает до 400 КБ).
pub const MAX_BYTES: usize = 350 * 1024;
/// Исходный файл больше этого не открываем.
const MAX_SOURCE: usize = 40 * 1024 * 1024;

/// Показывает диалог выбора фото и готовит его к отправке.
/// `Ok(None)` — диалог закрыли. На Android диалога пока нет.
#[cfg(not(target_os = "android"))]
pub async fn pick() -> Result<Option<Vec<u8>>, String> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_title("Выберите фото")
        .add_filter("Картинки", &["png", "jpg", "jpeg"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let bytes = file.read().await;
    tokio::task::spawn_blocking(move || prepare(&bytes).map(Some))
        .await
        .map_err(|_| "Не удалось обработать фото".to_string())?
}

#[cfg(target_os = "android")]
pub async fn pick() -> Result<Option<Vec<u8>>, String> {
    Err("Выбор фото на Android пока недоступен".into())
}

/// Уменьшает и сжимает исходный файл (PNG или JPEG) в JPEG не тяжелее `MAX_BYTES`.
pub fn prepare(src: &[u8]) -> Result<Vec<u8>, String> {
    if src.len() > MAX_SOURCE {
        return Err("Файл слишком большой (максимум 40 МБ)".into());
    }
    let reader = ImageReader::new(Cursor::new(src)).with_guessed_format().map_err(|_| bad())?;
    let mut decoder = reader.into_decoder().map_err(|_| bad())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    decoder.set_limits(limits).map_err(|_| bad())?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| bad())?;
    img.apply_orientation(orientation);
    if img.width() == 0 || img.height() == 0 {
        return Err(bad());
    }
    encode(&img)
}

fn encode(img: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut side = MAX_SIDE;
    for _ in 0..4 {
        let scaled = if img.width().max(img.height()) > side { img.resize(side, side, FilterType::Lanczos3) } else { img.clone() };
        let rgb = flatten(&scaled);
        for quality in [72u8, 60, 48, 38] {
            let mut out = Vec::new();
            JpegEncoder::new_with_quality(&mut out, quality).encode_image(&rgb).map_err(|_| bad())?;
            if out.len() <= MAX_BYTES {
                return Ok(out);
            }
        }
        side = side * 4 / 5; // не вышло даже с низким качеством: уменьшаем размер и пробуем ещё
    }
    Err("Фото не удалось ужать до нужного размера".into())
}

/// RGB без прозрачности: прозрачные места становятся белыми, а не чёрными.
fn flatten(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let mut out = RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let mix = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        out.put_pixel(x, y, Rgb([mix(p[0]), mix(p[1]), mix(p[2])]));
    }
    out
}

fn bad() -> String {
    "Не удалось открыть фото. Подойдут PNG и JPEG".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    fn png(img: RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    /// «Шумная» картинка, которая плохо сжимается (худший случай для веса).
    fn noisy(w: u32, h: u32) -> RgbaImage {
        let mut seed = 12345u32;
        RgbaImage::from_fn(w, h, |_, _| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            Rgba([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8, 255])
        })
    }

    #[test]
    fn big_photo_is_shrunk_and_light() {
        let out = prepare(&png(noisy(3000, 2000))).unwrap();
        assert!(out.len() <= MAX_BYTES, "вес {}", out.len());
        let back = image::load_from_memory(&out).unwrap();
        assert!(back.width().max(back.height()) <= MAX_SIDE);
        // пропорции сохранились (3:2)
        let ratio = back.width() as f32 / back.height() as f32;
        assert!((ratio - 1.5).abs() < 0.02, "пропорции {ratio}");
    }

    #[test]
    fn small_photo_is_not_enlarged() {
        let out = prepare(&png(noisy(200, 100))).unwrap();
        let back = image::load_from_memory(&out).unwrap();
        assert_eq!((back.width(), back.height()), (200, 100));
    }

    #[test]
    fn transparent_pixels_become_white() {
        let img = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        let out = prepare(&png(img)).unwrap();
        let back = image::load_from_memory(&out).unwrap().to_rgb8();
        let p = back.get_pixel(32, 32);
        assert!(p[0] > 240 && p[1] > 240 && p[2] > 240, "пиксель {p:?}");
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(prepare(b"definitely not an image").is_err());
    }
}
