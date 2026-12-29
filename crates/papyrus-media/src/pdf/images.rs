use std::fs;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use image::{ImageFormat, ImageReader};

use crate::export::{MAX_SVG_EXPORT_PIXELS, MAX_SVG_EXPORT_SIDE, looks_like_svg, rasterize_svg};

use super::{
    MAX_IMAGE_DECODE_BYTES, MAX_IMAGE_FILE_BYTES, MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, MAX_IMAGES,
    invalid_input,
};

#[derive(Debug)]
pub(super) enum ResolvedImage {
    Loaded {
        png_base64: String,
        png_bytes: Arc<Vec<u8>>,
        width: u32,
        height: u32,
    },
    Placeholder,
}

/// Resolve a Markdown image destination against the document directory.
///
/// Remote references and directory escapes are hard errors; missing files,
/// unsupported formats and decode failures degrade to a placeholder.
pub(super) fn resolve_image(doc_dir: Option<&Path>, dest: &str) -> io::Result<ResolvedImage> {
    let dest = dest.trim();
    if dest.is_empty() {
        return Ok(ResolvedImage::Placeholder);
    }
    if dest.contains("://")
        || dest.starts_with("data:")
        || dest.starts_with("file:")
        || dest.starts_with("\\\\")
    {
        return Err(invalid_input(
            "remote, embedded and UNC image references are not supported",
        ));
    }
    let Some(dir) = doc_dir else {
        return Ok(ResolvedImage::Placeholder);
    };
    let decoded = percent_decode(dest);
    let joined = dir.join(decoded.as_str());
    let Ok(canonical) = fs::canonicalize(&joined) else {
        return Ok(ResolvedImage::Placeholder);
    };
    if !canonical.starts_with(dir) {
        return Err(invalid_input("image path escapes the document directory"));
    }
    let Ok(metadata) = fs::metadata(&canonical) else {
        return Ok(ResolvedImage::Placeholder);
    };
    if !metadata.is_file() {
        return Ok(ResolvedImage::Placeholder);
    }
    if metadata.len() > MAX_IMAGE_FILE_BYTES {
        return Err(invalid_input("image file exceeds the size limit"));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(&canonical)?
        .take(MAX_IMAGE_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IMAGE_FILE_BYTES {
        return Err(invalid_input("image file exceeds the size limit"));
    }
    let format = match image::guess_format(&bytes) {
        Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp)) => format,
        _ if looks_like_svg(&decoded, &bytes) => {
            let Ok(rgba) = rasterize_svg(&bytes, MAX_SVG_EXPORT_SIDE, MAX_SVG_EXPORT_PIXELS) else {
                return Ok(ResolvedImage::Placeholder);
            };
            let (width, height) = rgba.dimensions();
            if width == 0
                || height == 0
                || width > MAX_IMAGE_SIDE
                || height > MAX_IMAGE_SIDE
                || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
            {
                return Ok(ResolvedImage::Placeholder);
            }
            let png = encode_flattened_png(&rgba)?;
            if png.len() as u64 > MAX_IMAGE_FILE_BYTES {
                return Ok(ResolvedImage::Placeholder);
            }
            return Ok(ResolvedImage::Loaded {
                png_base64: base64_encode(&png),
                png_bytes: Arc::new(png),
                width,
                height,
            });
        }
        _ => return Ok(ResolvedImage::Placeholder),
    };

    // Probe header dimensions without side caps so oversized images are
    // rejected explicitly below instead of degrading to a placeholder.
    let mut probe_limits = image::Limits::default();
    probe_limits.max_image_width = Some(u32::MAX);
    probe_limits.max_image_height = Some(u32::MAX);
    let mut reader = ImageReader::new(Cursor::new(&bytes));
    reader.set_format(format);
    reader.limits(probe_limits);
    let (width, height) = match reader.into_dimensions() {
        Ok(dimensions) => dimensions,
        Err(_) => return Ok(ResolvedImage::Placeholder),
    };
    if width == 0 || height == 0 {
        return Ok(ResolvedImage::Placeholder);
    }
    if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(invalid_input("image dimensions exceed the limit"));
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(invalid_input("image pixel count exceeds the limit"));
    }

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_BYTES);
    let mut reader = ImageReader::new(Cursor::new(&bytes));
    reader.set_format(format);
    reader.limits(limits);
    let Ok(decoded_image) = reader.decode() else {
        return Ok(ResolvedImage::Placeholder);
    };
    let rgba = decoded_image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let png = encode_flattened_png(&rgba)?;
    Ok(ResolvedImage::Loaded {
        png_base64: base64_encode(&png),
        png_bytes: Arc::new(png),
        width,
        height,
    })
}

/// Flatten alpha over white and encode as PNG for the page SVG data URI.
pub(super) fn encode_flattened_png(rgba: &image::RgbaImage) -> io::Result<Vec<u8>> {
    let (width, height) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(width, height);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = u32::from(pixel[3]);
        let blend =
            |channel: u8| ((u32::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        rgb.put_pixel(
            x,
            y,
            image::Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])]),
        );
    }
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(rgb)
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(png.into_inner())
}

/// Use identical dimensions for heading lookahead and page placement.
pub(super) fn image_size(max_width: f32, max_height: f32, width: u32, height: u32) -> (f32, f32) {
    // Natural size at 96 dpi source pixels -> 72 dpi points.
    let natural_w = width as f32 * 0.75;
    let natural_h = height as f32 * 0.75;
    let scale = (max_width / natural_w).min(max_height / natural_h).min(1.0);
    let draw_w = (natural_w * scale).max(1.0);
    let draw_h = (natural_h * scale).max(1.0);
    (draw_w, draw_h)
}

pub(super) fn resolve_rich(
    current_images: usize,
    kind: crate::rich::Kind,
    src: &str,
) -> io::Result<Option<ResolvedImage>> {
    if current_images >= MAX_IMAGES {
        return Ok(None);
    }
    let Some(img) = crate::rich::render(kind, src, [25; 3]) else {
        return Ok(None);
    };
    let scale = kind.export_scale();
    let png = encode_flattened_png(&img)?;
    Ok(Some(ResolvedImage::Loaded {
        png_base64: base64_encode(&png),
        png_bytes: Arc::new(png),
        width: (img.width() as f32 * scale).ceil() as u32,
        height: (img.height() as f32 * scale).ceil() as u32,
    }))
}

/// Decode `%XX` escapes in Markdown image destinations.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(high * 16 + low);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map(|&b| u32::from(b)).unwrap_or(0);
        let b2 = chunk.get(2).map(|&b| u32::from(b)).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) as usize & 63] as char);
        out.push(TABLE[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn percent_decode_handles_escapes_and_literals() {
        assert_eq!(percent_decode("a%20b.png"), "a b.png");
        assert_eq!(percent_decode("%E4%B8%AD.png"), "中.png");
        assert_eq!(percent_decode("plain.png"), "plain.png");
        assert_eq!(percent_decode("bad%zz.png"), "bad%zz.png");
    }
}
