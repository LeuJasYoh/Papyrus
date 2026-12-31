use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use resvg::{tiny_skia, usvg};

use super::{JPEG_QUALITY, PageSize, RENDER_SCALE, invalid_data};

/// Rasterize one page SVG body over `paper_bg` (`#RRGGBB`) and JPEG-encode it.
pub(super) fn render_page_on_bg(
    body: &str,
    options: &usvg::Options<'static>,
    page_size: PageSize,
    paper_bg: &str,
    paper_bg_rgb: [u8; 3],
) -> io::Result<(Vec<u8>, u32, u32)> {
    let page_w = page_size.width;
    let page_h = page_size.height;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{page_w:.2}\" height=\"{page_h:.2}\" \
         viewBox=\"0 0 {page_w:.2} {page_h:.2}\">\
         <rect x=\"0\" y=\"0\" width=\"{page_w:.2}\" height=\"{page_h:.2}\" fill=\"{paper_bg}\"/>{body}</svg>"
    );
    let tree = usvg::Tree::from_str(&svg, options)
        .map_err(|err| invalid_data(&format!("page SVG failed to parse: {err}")))?;
    let width = (page_w * RENDER_SCALE).ceil() as u32;
    let height = (page_h * RENDER_SCALE).ceil() as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| invalid_data("failed to allocate the page raster"))?;
    pixmap.fill(tiny_skia::Color::from_rgba8(
        paper_bg_rgb[0],
        paper_bg_rgb[1],
        paper_bg_rgb[2],
        255,
    ));
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(RENDER_SCALE, RENDER_SCALE),
        &mut pixmap.as_mut(),
    );
    // The white fill keeps every pixel opaque; drop alpha for JPEG.
    let data = pixmap.data();
    let mut rgb = Vec::with_capacity(data.len() / 4 * 3);
    for pixel in data.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[pixel[0], pixel[1], pixel[2]]);
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok((jpeg, width, height))
}

/// Minimal streaming PDF 1.4 writer: writes each page JPEG directly to a
/// sibling temporary file so peak memory stays bounded to a single page raster
/// instead of holding all pages plus a full serialized PDF buffer in RAM.
pub(super) struct StreamingPdf {
    page_size: PageSize,
    writer: Option<BufWriter<File>>,
    temp_path: tempfile::TempPath,
    written: u64,
    /// Byte offsets for objects 1..=N (`offsets[id - 1]`).
    /// Slots 0..3 are reserved for catalog (1), page tree (2), and info (3).
    offsets: Vec<u64>,
    page_ids: Vec<usize>,
}

impl StreamingPdf {
    pub(super) fn create_temp_for(target: &Path, page_size: PageSize) -> io::Result<Self> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let (file, temp_path) = tempfile::Builder::new()
            .prefix(".papyrus-pdf-")
            .tempfile_in(parent)?
            .into_parts();
        let mut this = Self {
            page_size,
            writer: Some(BufWriter::with_capacity(64 * 1024, file)),
            temp_path,
            written: 0,
            offsets: vec![0; 3],
            page_ids: Vec::new(),
        };
        // Binary comment line marks the file as containing binary data.
        this.write_bytes(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(this)
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| io::Error::other("PDF writer closed"))?;
        writer.write_all(bytes)?;
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn write_object(&mut self, id: usize, body: &[u8]) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        let header = format!("{id} 0 obj\n");
        self.write_bytes(header.as_bytes())?;
        self.write_bytes(body)?;
        self.write_bytes(b"\nendobj\n")
    }

    fn write_stream_object(&mut self, id: usize, dict: &str, data: &[u8]) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        let header = format!("{id} 0 obj\n{dict}\nstream\n");
        self.write_bytes(header.as_bytes())?;
        self.write_bytes(data)?;
        self.write_bytes(b"\nendstream\nendobj\n")
    }

    fn alloc_id(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    pub(super) fn add_page(&mut self, jpeg: &[u8], width: u32, height: u32) -> io::Result<()> {
        let image_id = self.alloc_id();
        let image_dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>",
            jpeg.len()
        );
        self.write_stream_object(image_id, &image_dict, jpeg)?;

        let page_w = self.page_size.width;
        let page_h = self.page_size.height;
        let content_id = self.alloc_id();
        let content = format!("q\n{page_w:.2} 0 0 {page_h:.2} 0 0 cm\n/Im0 Do\nQ\n");
        let content_dict = format!("<< /Length {} >>", content.len());
        self.write_stream_object(content_id, &content_dict, content.as_bytes())?;

        let page_id = self.alloc_id();
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] \
             /Resources << /XObject << /Im0 {image_id} 0 R >> /ProcSet [/PDF /ImageC] >> \
             /Contents {content_id} 0 R >>"
        );
        self.write_object(page_id, page.as_bytes())?;
        self.page_ids.push(page_id);
        Ok(())
    }

    pub(super) fn finish_and_commit(mut self, title: &str, target: &Path) -> io::Result<()> {
        let kids = self
            .page_ids
            .iter()
            .map(|id| format!("{id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        let catalog = b"<< /Type /Catalog /Pages 2 0 R >>";
        let pages = format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} >>",
            self.page_ids.len()
        );
        let info = format!(
            "<< /Producer (Papyrus) /Title {} /CreationDate ({}) >>",
            pdf_string(title),
            creation_date()
        );
        self.write_object(1, catalog)?;
        self.write_object(2, pages.as_bytes())?;
        self.write_object(3, info.as_bytes())?;

        let xref_offset = self.written;
        let count = self.offsets.len();
        let xref_header = format!("xref\n0 {}\n0000000000 65535 f \n", count + 1);
        self.write_bytes(xref_header.as_bytes())?;
        for idx in 0..count {
            let entry = format!("{:010} 00000 n \n", self.offsets[idx]);
            self.write_bytes(entry.as_bytes())?;
        }
        let trailer = format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            count + 1
        );
        self.write_bytes(trailer.as_bytes())?;

        if let Some(mut writer) = self.writer.take() {
            writer.flush()?;
            let file = writer.into_inner().map_err(|err| err.into_error())?;
            file.sync_all()?;
        }

        // Atomically publish without ever overwriting an existing target.
        self.temp_path
            .persist_noclobber(target)
            .map_err(|e| e.error)
    }
}

/// Encode a PDF text string: ASCII literal with escapes, otherwise UTF-16BE
/// hex with a byte-order mark.
pub(super) fn pdf_string(text: &str) -> String {
    if text.is_ascii() {
        let mut out = String::from("(");
        for c in text.chars() {
            match c {
                '(' => out.push_str("\\("),
                ')' => out.push_str("\\)"),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 32 => out.push(' '),
                c => out.push(c),
            }
        }
        out.push(')');
        out
    } else {
        let mut out = String::from("<FEFF");
        for unit in text.encode_utf16() {
            out.push_str(&format!("{unit:04X}"));
        }
        out.push('>');
        out
    }
}

pub(super) fn creation_date() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "D:{year:04}{month:02}{day:02}{:02}{:02}{:02}+00'00'",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Convert days since the Unix epoch to a civil (year, month, day) date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_date_conversion_is_correct() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }

    #[test]
    fn pdf_string_escapes_and_encodes_unicode() {
        assert_eq!(pdf_string("a(b)c\\d"), "(a\\(b\\)c\\\\d)");
        let unicode = pdf_string("中文");
        assert!(unicode.starts_with("<FEFF"));
        assert!(unicode.ends_with('>'));
    }
}
