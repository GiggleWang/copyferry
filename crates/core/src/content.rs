//! What may enter the history, independent of the platform it came from.

use std::io::Cursor;

use image::{ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Image,
}

#[derive(Clone)]
pub struct Image {
    pub png: Vec<u8>,
    /// A small PNG for lists. Empty when read back from the history.
    pub thumb: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    Image(Image),
}

/// Why something on the clipboard was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Empty,
    TooLarge,
    Invalid,
    Sensitive,
    Files,
    IgnoredApp,
    /// The program did not deliver what it offered.
    TimedOut,
}

/// Platform types reduced to what matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Png,
    OtherImage,
    Files,
    Sensitive,
}

pub const MAX_TEXT: usize = 1_048_576;
pub const MAX_PNG: usize = 20 * 1024 * 1024;
/// Input limit for uncompressed formats, which shrink once they become PNG.
pub const MAX_OTHER_IMAGE: usize = 80 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16_000_000;
/// Enough for `MAX_PIXELS` at 16 bits per RGBA channel.
const MAX_DECODE_ALLOC: u64 = 160 * 1024 * 1024;

/// The most bytes worth reading in this format.
pub fn limit(format: Format) -> usize {
    match format {
        Format::Text => MAX_TEXT,
        Format::Png => MAX_PNG,
        _ => MAX_OTHER_IMAGE,
    }
}

/// Picks the format to read, or the reason to read nothing.
pub fn choose(formats: &[Format]) -> Result<Format, Skip> {
    if formats.contains(&Format::Sensitive) {
        return Err(Skip::Sensitive);
    }
    if formats.contains(&Format::Files) {
        return Err(Skip::Files);
    }
    // Text before images: spreadsheets offer a picture of the copied cells too.
    [Format::Text, Format::Png, Format::OtherImage]
        .into_iter()
        .find(|f| formats.contains(f))
        .ok_or(Skip::Empty)
}

pub fn text(mut bytes: Vec<u8>) -> Result<Content, Skip> {
    // Some programs include the terminator of a C string.
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    if bytes.is_empty() {
        return Err(Skip::Empty);
    }
    if bytes.len() > MAX_TEXT {
        return Err(Skip::TooLarge);
    }
    if bytes.contains(&0) {
        return Err(Skip::Invalid);
    }
    String::from_utf8(bytes)
        .map(Content::Text)
        .map_err(|_| Skip::Invalid)
}

/// Decoders read untrusted data. A bug there must cost one copy, not the service.
fn contain_panic<T>(decode: impl FnOnce() -> Result<T, Skip>) -> Result<T, Skip> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode)).unwrap_or(Err(Skip::Invalid))
}

/// Accepts PNG, TIFF, BMP and JPEG. A valid PNG keeps its original bytes.
pub fn image(bytes: &[u8]) -> Result<Content, Skip> {
    contain_panic(|| check_image(bytes))
}

fn check_image(bytes: &[u8]) -> Result<Content, Skip> {
    if bytes.is_empty() {
        return Err(Skip::Empty);
    }
    let format = image::guess_format(bytes).map_err(|_| Skip::Invalid)?;
    let is_png = format == ImageFormat::Png;
    if bytes.len() > if is_png { MAX_PNG } else { MAX_OTHER_IMAGE } {
        return Err(Skip::TooLarge);
    }

    // Dimensions come from the header, so nothing large is allocated yet.
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| Skip::Invalid)?;
    if width == 0 || height == 0 {
        return Err(Skip::Invalid);
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Skip::TooLarge);
    }

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| Skip::Invalid)?;

    let png = if is_png {
        bytes.to_vec()
    } else {
        let mut out = Cursor::new(Vec::new());
        decoded
            .write_to(&mut out, ImageFormat::Png)
            .map_err(|_| Skip::Invalid)?;
        out.into_inner()
    };
    if png.len() > MAX_PNG {
        return Err(Skip::TooLarge);
    }
    Ok(Content::Image(Image {
        png,
        thumb: thumbnail(decoded).ok_or(Skip::Invalid)?,
        width,
        height,
    }))
}

const THUMB_SIDE: u32 = 256;

/// A PNG that fits a square of `THUMB_SIDE` pixels.
pub(crate) fn thumbnail(full: image::DynamicImage) -> Option<Vec<u8>> {
    let small = if full.width().max(full.height()) > THUMB_SIDE {
        full.thumbnail(THUMB_SIDE, THUMB_SIDE)
    } else {
        full
    };
    let mut out = Cursor::new(Vec::new());
    small.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

impl Content {
    pub fn kind(&self) -> Kind {
        match self {
            Content::Text(_) => Kind::Text,
            Content::Image(_) => Kind::Image,
        }
    }

    /// The text, or the PNG file.
    pub fn bytes(&self) -> &[u8] {
        match self {
            Content::Text(t) => t.as_bytes(),
            Content::Image(i) => &i.png,
        }
    }

    /// Identifies equal content. The kind is part of it.
    pub fn digest(&self) -> [u8; 32] {
        let tag: &[u8] = match self {
            Content::Text(_) => b"text\0",
            Content::Image(_) => b"image\0",
        };
        Sha256::new()
            .chain_update(tag)
            .chain_update(self.bytes())
            .finalize()
            .into()
    }
}

/// Equal originals are equal images, with or without a thumbnail.
impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.png == other.png
    }
}

impl Eq for Image {}

// Clipboard bytes must not reach logs, not even through a stray {:?}.
impl std::fmt::Debug for Content {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Content::Text(t) => write!(f, "Text({} bytes)", t.len()),
            Content::Image(i) => i.fmt(f),
        }
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Image({}x{}, {} bytes)",
            self.width,
            self.height,
            self.png.len()
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, RgbaImage};

    pub(crate) fn encode(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([x as u8, y as u8, 7, 255])
        }))
        .write_to(&mut out, format)
        .unwrap();
        out.into_inner()
    }

    /// Noise does not compress, so the PNG is about as large as the pixels.
    pub(crate) fn noise(w: u32, h: u32) -> Content {
        let mut x = 0x9e37_79b9_u32;
        let pixels = RgbaImage::from_fn(w, h, |_, _| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            image::Rgba(x.to_le_bytes())
        });
        let mut png = Cursor::new(Vec::new());
        pixels.write_to(&mut png, ImageFormat::Png).unwrap();
        super::image(png.get_ref()).unwrap()
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        encode(w, h, ImageFormat::Png)
    }

    /// A small valid file whose header alone is changed to other dimensions.
    fn png_header_claiming(w: u32, h: u32) -> Vec<u8> {
        let mut b = png(1, 1);
        b[16..20].copy_from_slice(&w.to_be_bytes());
        b[20..24].copy_from_slice(&h.to_be_bytes());
        let mut crc = !0u32;
        for &byte in &b[12..29] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        b[29..33].copy_from_slice(&(!crc).to_be_bytes());
        b
    }

    #[test]
    fn choose_prefers_safety_then_text() {
        use Format::*;
        assert_eq!(choose(&[Text, Sensitive]), Err(Skip::Sensitive));
        assert_eq!(choose(&[Text, Files]), Err(Skip::Files));
        assert_eq!(choose(&[Png, Text]), Ok(Text)); // spreadsheet cells
        assert_eq!(choose(&[OtherImage, Png]), Ok(Png));
        assert_eq!(choose(&[OtherImage]), Ok(OtherImage));
        assert_eq!(choose(&[]), Err(Skip::Empty));
    }

    #[test]
    fn text_limits() {
        assert!(text(vec![b'a'; 1_048_576]).is_ok());
        assert_eq!(text(vec![b'a'; 1_048_577]), Err(Skip::TooLarge));
        assert_eq!(text(vec![]), Err(Skip::Empty));
        assert_eq!(text(vec![0xff, 0xfe]), Err(Skip::Invalid));
        assert_eq!(text(b"a\0b".to_vec()), Err(Skip::Invalid));
        // Some programs include the terminator of a C string.
        assert_eq!(text(b"a\0".to_vec()), text(b"a".to_vec()));
        assert_eq!(text(b"\0".to_vec()), Err(Skip::Empty));
    }

    #[test]
    fn image_is_checked_before_decoding() {
        let original = png(2, 3);
        let Ok(Content::Image(i)) = image(&original) else {
            panic!()
        };
        assert_eq!((i.width, i.height), (2, 3));
        assert!(i.png == original, "a valid PNG must not be re-encoded");
        assert_eq!(image(&png(8193, 1)), Err(Skip::TooLarge));
        assert_eq!(image(&png_header_claiming(8000, 8000)), Err(Skip::TooLarge));
        assert_eq!(image(&png_header_claiming(50, 50)), Err(Skip::Invalid));
        assert_eq!(image(b"not an image"), Err(Skip::Invalid));
        assert_eq!(image(b""), Err(Skip::Empty));
    }

    #[test]
    fn tiff_becomes_png() {
        let Ok(Content::Image(i)) = image(&encode(4, 5, ImageFormat::Tiff)) else {
            panic!()
        };
        assert_eq!(
            (&i.png[..8], i.width, i.height),
            (&b"\x89PNG\r\n\x1a\n"[..], 4, 5)
        );
    }

    #[test]
    fn digest_depends_on_kind_and_bytes() {
        let t = |s: &str| text(s.into()).unwrap();
        assert_eq!(t("a").digest(), t("a").digest());
        assert_ne!(t("a").digest(), t("b").digest());
        let same_bytes = Content::Image(Image {
            thumb: Vec::new(),
            png: b"a".to_vec(),
            width: 1,
            height: 1,
        });
        assert_ne!(t("a").digest(), same_bytes.digest());
    }

    #[test]
    fn debug_never_shows_content() {
        assert!(!format!("{:?}", text(b"hunter2".to_vec())).contains("hunter2"));
    }

    #[test]
    fn a_decoder_bug_only_skips_the_copy() {
        assert_eq!(contain_panic(|| Ok(1)), Ok(1));
        assert_eq!(
            contain_panic(|| -> Result<(), Skip> { panic!("decoder bug") }),
            Err(Skip::Invalid)
        );
    }

    #[test]
    fn images_come_with_a_thumbnail() {
        for (w, h, want) in [
            (600, 300, (256, 128)),
            (20, 10, (20, 10)),
            (8000, 1, (256, 1)),
        ] {
            let Ok(Content::Image(i)) = image(&png(w, h)) else {
                panic!()
            };
            let thumb = image::load_from_memory(&i.thumb).unwrap();
            assert_eq!((thumb.width(), thumb.height()), want);
        }
    }
}
