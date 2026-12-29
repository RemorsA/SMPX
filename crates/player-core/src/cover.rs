//! Обложка трека из его тегов.

use std::path::Path;

use lofty::file::{TaggedFile, TaggedFileExt};
use lofty::picture::{Picture, PictureType};
use lofty::probe::Probe;

/// Готовая к показу картинка: пиксели RGBA подряд, по строкам.
#[derive(Debug, Clone, PartialEq)]
pub struct Cover {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Читает обложку из тегов и уменьшает так, чтобы большая сторона была не больше `max_side`.
///
/// Берётся картинка «передняя обложка», а без неё - первая попавшаяся.
/// `None` - картинки нет или её формат не JPEG и не PNG.
pub fn read_cover(path: &Path, max_side: u32) -> Option<Cover> {
    // Формат - по содержимому: бывают FLAC и MP4 с расширением .mp3.
    let tagged = Probe::open(path).ok()?.guess_file_type().ok()?.read().ok()?;
    cover_from_image(shown_picture(&tagged)?.data(), max_side)
}

/// Та же обложка сразу в нескольких размерах: файл читается и картинка разбирается один раз.
/// Размеры - как `sides`, по порядку.
pub fn read_cover_sizes(path: &Path, sides: &[u32]) -> Option<Vec<Cover>> {
    read_cover_sizes_with_original(path, sides).map(|(covers, _)| covers)
}

/// Картинка обложки как она лежит в теге: байты и расширение для файла по ним.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Original {
    pub data: Vec<u8>,
    pub extension: &'static str,
}

/// То же, что `read_cover_sizes`, и вдобавок сама картинка из тега (для `mpris:artUrl`).
pub fn read_cover_sizes_with_original(path: &Path, sides: &[u32]) -> Option<(Vec<Cover>, Original)> {
    let tagged = Probe::open(path).ok()?.guess_file_type().ok()?.read().ok()?;
    let data = shown_picture(&tagged)?.data();
    let covers = covers_from_image(data, sides)?;
    let extension = if data.starts_with(b"\x89PNG") { "png" } else { "jpg" };
    Some((covers, Original { data: data.to_vec(), extension }))
}

/// Картинка, которая показывается обложкой: «передняя обложка» из любого тега файла,
/// а без неё - первая попавшаяся.
pub(crate) fn shown_picture(tagged: &TaggedFile) -> Option<&Picture> {
    let pictures = || tagged.tags().iter().flat_map(|tag| tag.pictures());
    pictures()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures().next())
}

/// Разбирает картинку JPEG или PNG и уменьшает так, чтобы большая сторона была не больше `max_side`.
/// `None` - это не JPEG и не PNG или файл испорчен.
pub fn cover_from_image(bytes: &[u8], max_side: u32) -> Option<Cover> {
    covers_from_image(bytes, &[max_side])?.pop()
}

/// Разбирает картинку один раз и уменьшает до каждого из `sides`.
fn covers_from_image(bytes: &[u8], sides: &[u32]) -> Option<Vec<Cover>> {
    let image = image::load_from_memory(bytes).ok()?;
    let covers = sides
        .iter()
        .map(|&side| {
            let rgba = if image.width() > side || image.height() > side {
                image.thumbnail(side, side).into_rgba8()
            } else {
                image.to_rgba8()
            };
            Cover {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw(),
            }
        })
        .collect();
    Some(covers)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Cursor;

    use image::{ImageFormat, Rgba, RgbaImage};
    use lofty::picture::MimeType;

    use crate::library::tests::{tag_file, write_wav};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbaImage::from_pixel(width, height, Rgba([200, 40, 40, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn picture(kind: PictureType, data: Vec<u8>) -> Picture {
        Picture::unchecked(data).pic_type(kind).mime_type(MimeType::Png).build()
    }

    #[test]
    fn reads_and_shrinks_front_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        write_wav(&path, 8000, 1);
        tag_file(&path, |tag| {
            tag.push_picture(picture(PictureType::Artist, png(10, 10)));
            tag.push_picture(picture(PictureType::CoverFront, png(400, 200)));
        });

        let cover = read_cover(&path, 100).unwrap();

        assert_eq!((cover.width, cover.height), (100, 50));
        assert_eq!(cover.rgba.len(), 100 * 50 * 4);
        assert_eq!(&cover.rgba[..4], &[200, 40, 40, 255]);
    }

    #[test]
    fn reads_one_cover_in_several_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        write_wav(&path, 8000, 1);
        tag_file(&path, |tag| tag.push_picture(picture(PictureType::CoverFront, png(400, 200))));

        let covers = read_cover_sizes(&path, &[64, 300, 1000]).unwrap();
        let sizes: Vec<_> = covers.iter().map(|cover| (cover.width, cover.height)).collect();

        assert_eq!(sizes, [(64, 32), (300, 150), (400, 200)]);
    }

    #[test]
    fn original_picture_comes_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        write_wav(&path, 8000, 1);
        let data = png(40, 20);
        tag_file(&path, |tag| tag.push_picture(picture(PictureType::CoverFront, data.clone())));

        let (covers, original) = read_cover_sizes_with_original(&path, &[16]).unwrap();

        assert_eq!((covers[0].width, covers[0].height), (16, 8));
        assert_eq!(original, Original { data, extension: "png" });
    }

    #[test]
    fn reads_cover_of_file_with_wrong_extension() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("track.wav");
        write_wav(&wav, 8000, 1);
        tag_file(&wav, |tag| tag.push_picture(picture(PictureType::CoverFront, png(30, 20))));
        let mp3 = dir.path().join("track.mp3");
        std::fs::rename(&wav, &mp3).unwrap();

        assert!(read_cover(&mp3, 100).is_some());
    }

    #[test]
    fn small_cover_keeps_its_size_and_any_picture_will_do() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.wav");
        write_wav(&path, 8000, 1);
        tag_file(&path, |tag| tag.push_picture(picture(PictureType::Other, png(30, 20))));

        let cover = read_cover(&path, 100).unwrap();

        assert_eq!((cover.width, cover.height), (30, 20));
    }

    #[test]
    fn no_cover_without_pictures_or_with_broken_one() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.wav");
        write_wav(&plain, 8000, 1);
        let broken = dir.path().join("broken.wav");
        write_wav(&broken, 8000, 1);
        tag_file(&broken, |tag| {
            tag.push_picture(picture(PictureType::CoverFront, b"not an image".to_vec()))
        });

        assert_eq!(read_cover(&plain, 100), None);
        assert_eq!(read_cover(&broken, 100), None);
        assert_eq!(read_cover(&dir.path().join("absent.mp3"), 100), None);
    }
}
