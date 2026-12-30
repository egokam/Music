//! Covers chosen by the user, made ready to be shown and sent to Apple.

use crate::lang::{fill, tr};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader};

/// The images that can be opened.
pub(crate) const IMAGES: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// Longest side of a cover that had to be converted.
const SIDE: u32 = 2000;
/// Apple refuses larger files.
const MAX_BYTES: usize = 10 * 1024 * 1024;

/// The image at `path` as a square JPEG or PNG that Apple takes. One that
/// already is stays where it is; otherwise its middle is written in `dir`.
pub(crate) async fn prepare(dir: PathBuf, path: PathBuf) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&path).map_err(|e| fill("Can’t read the picture: {0}", &[&e]))?;
        Ok(match squared(&bytes)? {
            Some(square) => keep(&dir, &square)?,
            None => path.display().to_string(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Like [`prepare`], but always a copy in `dir`: the original may be moved.
pub(crate) async fn keep_copy(dir: PathBuf, path: PathBuf) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&path).map_err(|e| fill("Can’t read the picture: {0}", &[&e]))?;
        let square = squared(&bytes)?;
        keep(&dir, square.as_deref().unwrap_or(&bytes))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The picture inside an audio file, written in `dir` to be shown.
pub(crate) async fn embedded(dir: PathBuf, audio: PathBuf) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        let bytes = am_local::embedded_cover(&audio)?;
        let square = squared(&bytes).ok()?;
        keep(&dir, square.as_deref().unwrap_or(&bytes)).ok()
    })
    .await
    .ok()?
}

/// `None` when `bytes` are fine as they are.
fn squared(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let bad = |_| tr("This picture cannot be opened: choose a JPEG, PNG or WebP").to_string();
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let reader = reader.map_err(|e| e.to_string())?;
    let taken = matches!(
        reader.format(),
        Some(image::ImageFormat::Jpeg | image::ImageFormat::Png)
    );
    let mut decoder = reader.into_decoder().map_err(bad)?;
    // Photos of a phone are often stored lying down.
    let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).map_err(bad)?;
    picture.apply_orientation(turned);
    let (width, height) = picture.dimensions();
    let side = width.min(height);
    let square = width.abs_diff(height) * 100 <= side;
    if taken && square && turned == Orientation::NoTransforms && bytes.len() <= MAX_BYTES {
        return Ok(None);
    }
    square_jpeg(&picture).map(Some)
}

/// The middle of `picture`, no larger than needed.
fn square_jpeg(picture: &DynamicImage) -> Result<Vec<u8>, String> {
    let (width, height) = picture.dimensions();
    let side = width.min(height);
    let mut picture = picture.crop_imm((width - side) / 2, (height - side) / 2, side, side);
    if side > SIDE {
        picture = picture.resize_exact(SIDE, SIDE, image::imageops::FilterType::Triangle);
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92)
        .encode_image(&picture.to_rgb8())
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// The picture that was copied, or the image file copied in Explorer, as a
/// cover written in `dir`.
pub(crate) async fn pasted(dir: PathBuf) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let none =
            || tr("There is no picture on the clipboard: copy one and try again").to_string();
        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
        let file = clipboard.get().file_list().ok().and_then(|files| {
            files
                .into_iter()
                .find(|path| crate::local_editor::has_extension(path, &IMAGES))
        });
        if let Some(file) = file {
            let bytes =
                std::fs::read(&file).map_err(|e| fill("Can’t read the picture: {0}", &[&e]))?;
            let square = squared(&bytes)?;
            return keep(&dir, square.as_deref().unwrap_or(&bytes));
        }
        let copied = clipboard.get_image().map_err(|_| none())?;
        let size = (copied.width as u32, copied.height as u32);
        let picture = image::RgbaImage::from_raw(size.0, size.1, copied.bytes.into_owned())
            .filter(|_| size.0 > 0 && size.1 > 0)
            .ok_or_else(none)?;
        keep(&dir, &square_jpeg(&opaque(picture))?)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `picture` on white. One that is transparent all over only lacks its alpha,
/// as some programs copy it.
fn opaque(mut picture: image::RgbaImage) -> DynamicImage {
    let lacking = picture.pixels().all(|pixel| pixel[3] == 0);
    for pixel in picture.pixels_mut() {
        let alpha = if lacking { 255 } else { u32::from(pixel[3]) };
        for channel in 0..3 {
            let value = u32::from(pixel[channel]) * alpha + 255 * (255 - alpha);
            pixel[channel] = (value / 255) as u8;
        }
        pixel[3] = 255;
    }
    DynamicImage::ImageRgba8(picture)
}

/// Named after the content: the interface keeps covers by their address.
fn keep(dir: &Path, bytes: &[u8]) -> Result<String, String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let path = dir.join(format!("chosen-{:016x}.img", hasher.finish()));
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&path, bytes))
        .map_err(|e| fill("Can’t save the cover: {0}", &[&e]))?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        // Red on the left, green in the middle, blue on the right.
        let picture = image::RgbImage::from_fn(width, height, |x, _| match x * 3 / width {
            0 => image::Rgb([255, 0, 0]),
            1 => image::Rgb([0, 255, 0]),
            _ => image::Rgb([0, 0, 255]),
        });
        let mut bytes = Cursor::new(Vec::new());
        picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("png");
        bytes.into_inner()
    }

    #[test]
    fn a_copied_picture_loses_its_transparency() {
        let of = |pixels: [[u8; 4]; 2]| {
            let raw = pixels.concat();
            let picture = image::RgbaImage::from_raw(2, 1, raw).expect("picture");
            opaque(picture).to_rgba8().into_raw()
        };
        assert_eq!(
            of([[10, 20, 30, 255], [10, 20, 30, 0]]),
            [10, 20, 30, 255, 255, 255, 255, 255]
        );
        // No alpha at all: the colors are the picture.
        assert_eq!(
            of([[10, 20, 30, 0], [40, 50, 60, 0]]),
            [10, 20, 30, 255, 40, 50, 60, 255]
        );
    }

    #[tokio::test]
    #[ignore = "uses the clipboard of the system; puts its text back"]
    async fn a_copied_picture_or_file_becomes_a_cover() {
        let mut clipboard = arboard::Clipboard::new().expect("clipboard");
        assert!(
            clipboard.get_image().is_err() && clipboard.get().file_list().is_err(),
            "something that cannot be put back is on the clipboard"
        );
        let words = clipboard.get_text().ok();
        let dir = tempfile::tempdir().expect("dir");
        clipboard
            .set_image(arboard::ImageData {
                width: 300,
                height: 100,
                bytes: [200, 30, 40, 255].repeat(300 * 100).into(),
            })
            .expect("copy");
        let picture = pasted(dir.path().join("a")).await;
        let file = dir.path().join("copied.png");
        std::fs::write(&file, png(90, 90)).expect("file");
        clipboard
            .set()
            .file_list(&[&file])
            .expect("copy of the file");
        let of_file = pasted(dir.path().join("b")).await;
        clipboard.set_text("x").expect("copy of words");
        let of_words = pasted(dir.path().join("c")).await;
        match words {
            Some(words) => clipboard.set_text(words).expect("put back"),
            None => clipboard.clear().expect("put back"),
        }
        let picture = std::fs::read(picture.expect("picture")).expect("cover");
        let picture = image::load_from_memory(&picture).expect("jpeg").to_rgb8();
        assert_eq!(picture.dimensions(), (100, 100));
        assert!(picture.get_pixel(50, 50)[0] > 180);
        let of_file = std::fs::read(of_file.expect("file")).expect("cover");
        assert_eq!(of_file, png(90, 90));
        assert!(of_words.is_err());
    }

    #[test]
    fn a_wide_picture_keeps_its_middle_and_a_square_one_is_untouched() {
        assert_eq!(squared(&png(300, 300)), Ok(None));
        let square = squared(&png(300, 100)).expect("image").expect("changed");
        assert!(square.starts_with(&[0xff, 0xd8, 0xff]), "not a JPEG");
        let square = image::load_from_memory(&square).expect("jpeg").to_rgb8();
        assert_eq!(square.dimensions(), (100, 100));
        let middle = square.get_pixel(50, 50);
        assert!(middle[1] > 200 && middle[0] < 60, "{middle:?}");
        assert!(squared(b"not an image").is_err());
    }
}
