//! Low-level PDF 1.4 file writer, FlateDecode compression, and RGB helper.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::ZlibEncoder;

pub(super) fn rgb_f32(rgb: [u8; 3]) -> (f32, f32, f32) {
    (
        f32::from(rgb[0]) / 255.0,
        f32::from(rgb[1]) / 255.0,
        f32::from(rgb[2]) / 255.0,
    )
}

pub(super) fn zlib_compress(data: &[u8]) -> io::Result<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)?;
    enc.finish()
}

pub(super) struct RawPdfWriter {
    writer: Option<BufWriter<File>>,
    written: u64,
    offsets: Vec<u64>,
}

impl RawPdfWriter {
    pub(super) fn new(file: File) -> Self {
        Self {
            writer: Some(BufWriter::with_capacity(64 * 1024, file)),
            written: 0,
            offsets: vec![0; 3], // 1: Catalog, 2: Pages, 3: Info
        }
    }

    pub(super) fn written_bytes(&self) -> u64 {
        self.written
    }

    pub(super) fn alloc_id(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    pub(super) fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| io::Error::other("PDF writer closed"))?;
        writer.write_all(bytes)?;
        self.written = self.written.saturating_add(bytes.len() as u64);
        Ok(())
    }

    pub(super) fn write_object(&mut self, id: usize, body: &[u8]) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        self.write_bytes(format!("{id} 0 obj\n").as_bytes())?;
        self.write_bytes(body)?;
        self.write_bytes(b"\nendobj\n")
    }

    pub(super) fn write_stream_object(
        &mut self,
        id: usize,
        dict: &str,
        data: &[u8],
    ) -> io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.written;
        self.write_bytes(format!("{id} 0 obj\n{dict}\nstream\n").as_bytes())?;
        self.write_bytes(data)?;
        self.write_bytes(b"\nendstream\nendobj\n")
    }

    pub(super) fn finish_and_commit(
        mut self,
        temp_path: tempfile::TempPath,
        target: &Path,
    ) -> io::Result<()> {
        let xref_offset = self.written;
        let count = self.offsets.len();
        self.write_bytes(format!("xref\n0 {}\n0000000000 65535 f \n", count + 1).as_bytes())?;
        for idx in 0..count {
            self.write_bytes(format!("{:010} 00000 n \n", self.offsets[idx]).as_bytes())?;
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
        temp_path.persist_noclobber(target).map_err(|e| e.error)
    }
}
