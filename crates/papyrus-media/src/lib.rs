//! Bounded image decoding and clipboard screenshot persistence.
//!
//! Independent MIT implementation for Papyrus. This crate exposes exactly two
//! entry points; caching, scheduling and UI integration belong to the caller.
//!
//! * [`thumbnail`] decodes a PNG/JPEG/BMP file under file-size, dimension,
//!   pixel-count and decoder-memory limits, scales it down to fit the target
//!   box (never up), and swaps R/B so the returned `RgbaImage` holds the BGRA
//!   byte order GPUI consumes.
//! * [`save_clipboard`] validates PNG/JPEG screenshot bytes and writes them
//!   next to the document under a unique ASCII file name with an exclusive
//!   create (never overwriting), syncs and closes the file, cleans up on
//!   failure, and returns the full relative Markdown image syntax.

pub mod diagram;
mod docx_polish;
pub mod export;
pub mod font_assets;
pub mod math;
mod pandoc;
pub mod pdf;
pub mod render_snapshot;
pub mod render_style;
pub mod rich;
pub mod vector;

use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use image::{ImageFormat, ImageReader, RgbaImage};

/// Shared process-wide system font database used by both SVG rasterization and
/// PDF export, avoiding duplicate full-system font scans and duplicate RAM.
pub(crate) fn shared_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTDB
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            db.set_sans_serif_family("Microsoft YaHei");
            db.set_serif_family("SimSun");
            db.set_monospace_family("Consolas");
            Arc::new(db)
        })
        .clone()
}

/// Maximum accepted input size in bytes (64 MiB).
const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum accepted width or height in pixels.
const MAX_SIDE: u32 = 16_384;
/// Maximum accepted total pixel count.
const MAX_PIXELS: u64 = 40_000_000;
/// Maximum memory the decoder may hold at once, in bytes (192 MiB).
const MAX_DECODE_BYTES: u64 = 192 * 1024 * 1024;
/// Upper bound on attempts to find a free clipboard file name.
const MAX_NAME_ATTEMPTS: u32 = 1024;

/// Decode `path` into a thumbnail that fits `width` x `height`.
///
/// The input must be a regular PNG, JPEG or BMP file within the size,
/// dimension, pixel-count and decoder-memory limits. The image is scaled down
/// proportionally to fit the box; images already within the box are returned
/// at their original size (no upscaling). The returned buffer stores BGRA
/// bytes (R and B swapped) in an `RgbaImage` for GPUI.
///
/// Errors use [`io::ErrorKind::InvalidInput`] for rejected inputs and limits,
/// [`io::ErrorKind::InvalidData`] for corrupt images, and propagate I/O
/// errors unchanged.
pub fn thumbnail(path: &Path, width: u32, height: u32) -> io::Result<RgbaImage> {
    if width == 0 || height == 0 {
        return Err(invalid_input("thumbnail target size must be positive"));
    }
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(invalid_input("image path is not a regular file"));
    }
    if metadata.len() > MAX_INPUT_BYTES {
        return Err(invalid_input("image file exceeds the size limit"));
    }

    // Sniff the format and read the header dimensions without allocating
    // pixels, so oversized images are rejected before any decode work.
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(path)?
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(invalid_input("image file exceeds the size limit"));
    }
    thumbnail_bytes(&bytes, width, height)
}

/// Decode in-memory PNG/JPEG/BMP bytes into a BGRA thumbnail fitting `width` x `height`,
/// enforcing the same size, dimension, pixel-count and decoder-memory limits as [`thumbnail`].
pub fn thumbnail_bytes(bytes: &[u8], width: u32, height: u32) -> io::Result<RgbaImage> {
    if width == 0 || height == 0 {
        return Err(invalid_input("thumbnail target size must be positive"));
    }
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(invalid_input("image exceeds the size limit"));
    }
    let format = image::guess_format(bytes).map_err(map_image_error)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp
    ) {
        return Err(invalid_input("unsupported image format"));
    }
    let decoded = decode(bytes, format)?;
    let mut rgba = decoded.into_rgba8();
    let (source_width, source_height) = rgba.dimensions();
    let mut output = if source_width <= width && source_height <= height {
        rgba
    } else {
        let (new_width, new_height) = fit_dimensions(source_width, source_height, width, height);
        // Filter associated color to avoid fringes around transparent pixels.
        for pixel in rgba.pixels_mut() {
            let a = u16::from(pixel[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * a + 127) / 255) as u8;
            }
        }
        let mut scaled = image::imageops::thumbnail(&rgba, new_width, new_height);
        for pixel in scaled.pixels_mut() {
            let a = u32::from(pixel[3]);
            if let Some(alpha) = std::num::NonZeroU32::new(a) {
                for channel in &mut pixel.0[..3] {
                    *channel = ((u32::from(*channel) * 255 + a / 2) / alpha).min(255) as u8;
                }
            }
        }
        scaled
    };

    // GPUI consumes BGRA; swap the R and B channels in place.
    for pixel in output.as_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(output)
}

/// Persist clipboard screenshot `bytes` next to `document` and return the
/// relative Markdown image syntax, e.g. `![clipboard](papyrus-clipboard-….png)`.
///
/// The bytes must be a complete, decodable PNG or JPEG image within the same
/// limits as [`thumbnail`]. The file is created in the document's directory
/// (created if missing) with an exclusive create under a unique ASCII name,
/// so an existing file is never overwritten. The data is synced before the
/// handle is closed; if writing or syncing fails the partial file is removed.
/// The returned link is relative to the document because the image is a
/// sibling file.
pub fn save_clipboard(document: &Path, bytes: &[u8]) -> io::Result<String> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_INPUT_BYTES {
        return Err(invalid_input("clipboard image exceeds the size limit"));
    }
    let format = image::guess_format(bytes).map_err(map_image_error)?;
    let extension = match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        _ => return Err(invalid_input("clipboard image must be PNG or JPEG")),
    };
    decode(bytes, format)?;

    let directory = document
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    for attempt in 0..MAX_NAME_ATTEMPTS {
        let name = format!("papyrus-clipboard-{stamp}-{attempt}.{extension}");
        let path = directory.join(&name);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        // Close the handle before any cleanup so Windows can delete the file.
        drop(file);
        if let Err(err) = result {
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        return Ok(format!("![clipboard]({name})"));
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no unique clipboard image name available",
    ))
}

/// Fully decode clipboard bytes within the limits to prove they are a valid,
/// bounded image before anything touches the disk.
fn decode(bytes: &[u8], format: ImageFormat) -> io::Result<image::DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(decoder_limits());
    let (width, height) = reader.into_dimensions().map_err(map_image_error)?;
    check_dimensions(width, height)?;

    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(decoder_limits());
    reader.decode().map_err(map_image_error)
}

/// Decoder limits: strict side caps plus a cap on decoder-held memory.
fn decoder_limits() -> image::Limits {
    // `Limits` is non_exhaustive, so start from the default and adjust.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

fn check_dimensions(width: u32, height: u32) -> io::Result<()> {
    if width == 0 || height == 0 {
        return Err(invalid_input("image has an empty dimension"));
    }
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(invalid_input("image dimensions exceed the limit"));
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(invalid_input("image pixel count exceeds the limit"));
    }
    Ok(())
}

/// Largest proportional size that fits `width` x `height` without upscaling.
/// Integer math rounds down so the result never exceeds the box; each side
/// stays at least one pixel.
fn fit_dimensions(source_width: u32, source_height: u32, width: u32, height: u32) -> (u32, u32) {
    debug_assert!(source_width > width || source_height > height);
    let scaled_height =
        (u64::from(source_height) * u64::from(width) / u64::from(source_width)).max(1) as u32;
    if scaled_height <= height {
        (width, scaled_height)
    } else {
        let scaled_width =
            (u64::from(source_width) * u64::from(height) / u64::from(source_height)).max(1) as u32;
        (scaled_width, height)
    }
}

fn map_image_error(err: image::ImageError) -> io::Error {
    match err {
        image::ImageError::IoError(inner) => inner,
        image::ImageError::Limits(_) => invalid_input("image exceeds the decoding limits"),
        image::ImageError::Decoding(_) => io::Error::new(io::ErrorKind::InvalidData, err),
        _ => io::Error::new(io::ErrorKind::InvalidInput, err),
    }
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    /// Unique temp directory removed on drop; never touches the repository.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "papyrus-media-{tag}-{}-{nanos}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn encode(width: u32, height: u32, rgba: [u8; 4], format: ImageFormat) -> Vec<u8> {
        let image = RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, format)
            .expect("encode test image");
        cursor.into_inner()
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).expect("write test file");
        path
    }

    fn entry_count(dir: &Path) -> usize {
        fs::read_dir(dir).expect("read temp dir").count()
    }

    /// Extract the file name from `![alt](name)` and check it is a plain
    /// relative sibling reference.
    fn markdown_name(markdown: &str) -> &str {
        assert!(markdown.starts_with("!["), "missing alt text: {markdown}");
        let (alt, rest) = markdown.split_once("](").expect("markdown image syntax");
        assert!(!alt.is_empty());
        let name = rest.strip_suffix(')').expect("closing parenthesis");
        assert!(!name.is_empty());
        assert!(name.is_ascii(), "file name must be ASCII: {name}");
        assert!(
            !name.contains('/') && !name.contains('\\') && !name.contains(".."),
            "link must be a relative sibling path: {name}"
        );
        name
    }

    #[test]
    fn thumbnail_downscales_proportionally() {
        let temp = TempDir::new("fit");
        let path = write_file(
            temp.path(),
            "in.png",
            &encode(200, 100, [10, 20, 30, 255], ImageFormat::Png),
        );
        let output = thumbnail(&path, 50, 50).expect("thumbnail");
        assert_eq!(output.dimensions(), (50, 25));
    }

    #[test]
    fn thumbnail_respects_height_bound() {
        let temp = TempDir::new("tall");
        let path = write_file(
            temp.path(),
            "in.png",
            &encode(100, 200, [10, 20, 30, 255], ImageFormat::Png),
        );
        let output = thumbnail(&path, 50, 50).expect("thumbnail");
        assert_eq!(output.dimensions(), (25, 50));
    }

    #[test]
    fn thumbnail_does_not_upscale() {
        let temp = TempDir::new("small");
        let path = write_file(
            temp.path(),
            "in.png",
            &encode(20, 10, [10, 20, 30, 255], ImageFormat::Png),
        );
        let output = thumbnail(&path, 100, 100).expect("thumbnail");
        assert_eq!(output.dimensions(), (20, 10));
    }

    #[test]
    fn thumbnail_swaps_red_and_blue_for_bgra() {
        let temp = TempDir::new("bgra");
        let red = write_file(
            temp.path(),
            "red.png",
            &encode(8, 8, [255, 0, 0, 255], ImageFormat::Png),
        );
        let output = thumbnail(&red, 8, 8).expect("red thumbnail");
        let raw = output.as_raw();
        assert_eq!(&raw[0..4], &[0, 0, 255, 255]);
        assert_eq!(&raw[raw.len() - 4..], &[0, 0, 255, 255]);

        let blue = write_file(
            temp.path(),
            "blue.png",
            &encode(8, 8, [0, 0, 255, 255], ImageFormat::Png),
        );
        let output = thumbnail(&blue, 8, 8).expect("blue thumbnail");
        assert_eq!(&output.as_raw()[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn thumbnail_accepts_jpeg() {
        let temp = TempDir::new("jpeg");
        let path = write_file(
            temp.path(),
            "in.jpg",
            &encode(64, 32, [200, 100, 50, 255], ImageFormat::Jpeg),
        );
        let output = thumbnail(&path, 32, 32).expect("jpeg thumbnail");
        assert_eq!(output.dimensions(), (32, 16));
    }

    #[test]
    fn thumbnail_rejects_zero_target() {
        let temp = TempDir::new("zero");
        let path = write_file(
            temp.path(),
            "in.png",
            &encode(4, 4, [1, 2, 3, 255], ImageFormat::Png),
        );
        for (width, height) in [(0, 10), (10, 0), (0, 0)] {
            let err = thumbnail(&path, width, height).expect_err("zero target");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn thumbnail_rejects_missing_file() {
        let temp = TempDir::new("missing");
        let err = thumbnail(&temp.path().join("absent.png"), 10, 10).expect_err("missing file");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn thumbnail_rejects_directory() {
        let temp = TempDir::new("dir");
        let err = thumbnail(temp.path(), 10, 10).expect_err("directory input");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn thumbnail_rejects_non_image() {
        let temp = TempDir::new("junk");
        let path = write_file(temp.path(), "junk.bin", b"definitely not an image");
        let err = thumbnail(&path, 10, 10).expect_err("non-image input");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn thumbnail_rejects_truncated_png() {
        let temp = TempDir::new("truncated");
        let bytes = encode(16, 16, [1, 2, 3, 255], ImageFormat::Png);
        let path = write_file(temp.path(), "cut.png", &bytes[..bytes.len() / 2]);
        assert!(thumbnail(&path, 8, 8).is_err());
    }

    #[test]
    fn thumbnail_rejects_oversized_dimensions() {
        let temp = TempDir::new("wide");
        let path = write_file(
            temp.path(),
            "wide.png",
            &encode(MAX_SIDE + 1, 1, [1, 2, 3, 255], ImageFormat::Png),
        );
        let err = thumbnail(&path, 100, 100).expect_err("oversized dimensions");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn thumbnail_rejects_oversized_file() {
        let temp = TempDir::new("big");
        let path = temp.path().join("big.png");
        let file = File::create(&path).expect("create sparse file");
        file.set_len(MAX_INPUT_BYTES + 1).expect("extend file");
        drop(file);
        let err = thumbnail(&path, 100, 100).expect_err("oversized file");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn fit_dimensions_rounds_down_and_stays_positive() {
        assert_eq!(fit_dimensions(200, 100, 50, 50), (50, 25));
        assert_eq!(fit_dimensions(100, 200, 50, 50), (25, 50));
        assert_eq!(fit_dimensions(100, 30, 30, 30), (30, 9));
        assert_eq!(fit_dimensions(16_384, 1, 100, 100), (100, 1));
        assert_eq!(fit_dimensions(3, 100, 10, 10), (1, 10));
    }

    #[test]
    fn dimension_checks_enforce_all_caps() {
        assert!(check_dimensions(0, 5).is_err());
        assert!(check_dimensions(5, 0).is_err());
        assert!(check_dimensions(MAX_SIDE + 1, 1).is_err());
        assert!(check_dimensions(1, MAX_SIDE + 1).is_err());
        // Sides within the cap but total pixels above it.
        assert!(check_dimensions(16_384, 4_096).is_err());
        assert!(check_dimensions(4_096, 4_096).is_ok());
    }

    #[test]
    fn save_png_returns_relative_markdown_and_writes_bytes() {
        let temp = TempDir::new("save-png");
        let document = temp.path().join("note.md");
        let bytes = encode(4, 4, [1, 2, 3, 255], ImageFormat::Png);
        let markdown = save_clipboard(&document, &bytes).expect("save png");
        let name = markdown_name(&markdown);
        assert!(name.starts_with("papyrus-clipboard-"));
        assert!(name.ends_with(".png"));
        assert_eq!(fs::read(temp.path().join(name)).expect("saved file"), bytes);
        assert_eq!(entry_count(temp.path()), 1);
    }

    #[test]
    fn save_jpeg_uses_jpg_extension() {
        let temp = TempDir::new("save-jpeg");
        let document = temp.path().join("note.md");
        let bytes = encode(4, 4, [200, 100, 50, 255], ImageFormat::Jpeg);
        let markdown = save_clipboard(&document, &bytes).expect("save jpeg");
        let name = markdown_name(&markdown);
        assert!(name.ends_with(".jpg"));
        assert_eq!(fs::read(temp.path().join(name)).expect("saved file"), bytes);
    }

    #[test]
    fn save_twice_is_unique_and_keeps_first_file() {
        let temp = TempDir::new("unique");
        let document = temp.path().join("note.md");
        let first = encode(4, 4, [255, 0, 0, 255], ImageFormat::Png);
        let second = encode(4, 4, [0, 0, 255, 255], ImageFormat::Png);
        let first_name =
            markdown_name(&save_clipboard(&document, &first).expect("first save")).to_owned();
        let second_name =
            markdown_name(&save_clipboard(&document, &second).expect("second save")).to_owned();
        assert_ne!(first_name, second_name);
        assert_eq!(
            fs::read(temp.path().join(first_name)).expect("first file"),
            first
        );
        assert_eq!(
            fs::read(temp.path().join(second_name)).expect("second file"),
            second
        );
        assert_eq!(entry_count(temp.path()), 2);
    }

    #[test]
    fn save_creates_missing_document_directory() {
        let temp = TempDir::new("nested");
        let document = temp.path().join("nested").join("deeper").join("note.md");
        let bytes = encode(4, 4, [1, 2, 3, 255], ImageFormat::Png);
        let markdown = save_clipboard(&document, &bytes).expect("save into new directory");
        let name = markdown_name(&markdown);
        let saved = document.parent().expect("document parent").join(name);
        assert_eq!(fs::read(saved).expect("saved file"), bytes);
    }

    #[test]
    fn save_rejects_non_png_jpeg_and_leaves_no_file() {
        let temp = TempDir::new("reject-format");
        let document = temp.path().join("note.md");
        let bmp = encode(4, 4, [1, 2, 3, 255], ImageFormat::Bmp);
        let err = save_clipboard(&document, &bmp).expect_err("bmp clipboard");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(save_clipboard(&document, b"definitely not an image").is_err());
        assert!(save_clipboard(&document, b"").is_err());
        assert_eq!(entry_count(temp.path()), 0);
    }

    #[test]
    fn save_rejects_truncated_png_and_leaves_no_file() {
        let temp = TempDir::new("reject-truncated");
        let document = temp.path().join("note.md");
        let bytes = encode(16, 16, [1, 2, 3, 255], ImageFormat::Png);
        assert!(save_clipboard(&document, &bytes[..bytes.len() / 2]).is_err());
        assert_eq!(entry_count(temp.path()), 0);
    }

    #[test]
    fn save_rejects_oversized_input() {
        let temp = TempDir::new("reject-big");
        let document = temp.path().join("note.md");
        let bytes = vec![0u8; MAX_INPUT_BYTES as usize + 1];
        let err = save_clipboard(&document, &bytes).expect_err("oversized clipboard");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(entry_count(temp.path()), 0);
    }

    #[test]
    fn save_rejects_oversized_dimensions_and_leaves_no_file() {
        let temp = TempDir::new("reject-wide");
        let document = temp.path().join("note.md");
        let bytes = encode(MAX_SIDE + 1, 1, [1, 2, 3, 255], ImageFormat::Png);
        let err = save_clipboard(&document, &bytes).expect_err("oversized dimensions");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(entry_count(temp.path()), 0);
    }
}
