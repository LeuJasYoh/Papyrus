//! Original OFL faces. The installation cannot grant itself additional files or rights.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, OnceLock},
};

pub const MANIFEST: &[u8] = include_bytes!("../../../assets/fonts/manifest.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    files: Vec<Entry>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub id: Option<String>,
    pub family: Option<String>,
    pub postscript: Option<String>,
    pub weight: Option<u16>,
    pub italic: Option<bool>,
    pub face_index: Option<u32>,
    pub version: Option<String>,
    pub license_path: Option<String>,
}

pub fn inventory() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let manifest: Manifest =
            serde_json::from_slice(MANIFEST).expect("invalid built-in font inventory");
        assert_eq!(manifest.schema_version, 1);
        manifest.files
    })
}

fn read(root: &Path, relative: &str, size: u64) -> Result<Vec<u8>, String> {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
        let metadata = path
            .symlink_metadata()
            .map_err(|e| format!("{relative}: {e}"))?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(format!("reparse point: {relative}"));
            }
        }
        if metadata.is_symlink() {
            return Err(format!("symlink: {relative}"));
        }
    }
    let file = File::open(&path).map_err(|e| format!("{relative}: {e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() != size || size > 48 * 1024 * 1024 {
        return Err(format!("size: {relative}"));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

pub struct FontAsset {
    pub entry: &'static Entry,
    pub data: Arc<Vec<u8>>,
}

pub fn load(exe_dir: &Path, id: &str) -> Result<FontAsset, String> {
    let entry = inventory()
        .iter()
        .find(|e| e.id.as_deref() == Some(id))
        .ok_or_else(|| format!("unknown font: {id}"))?;
    if read(exe_dir, "assets/fonts/manifest.json", MANIFEST.len() as u64)? != MANIFEST {
        return Err("manifest mismatch".into());
    }
    let data = read(
        exe_dir,
        &format!("assets/fonts/{}", entry.path),
        entry.bytes,
    )?;
    validate(entry, &data)?;
    Ok(FontAsset {
        entry,
        data: Arc::new(data),
    })
}

fn validate(entry: &Entry, data: &[u8]) -> Result<(), String> {
    if data.get(..4) != Some(&[0, 1, 0, 0]) || format!("{:x}", Sha256::digest(data)) != entry.sha256
    {
        return Err(format!("SHA-256: {}", entry.path));
    }
    let face = ttf_parser::Face::parse(data, entry.face_index.ok_or("faceIndex")?)
        .map_err(|e| e.to_string())?;
    let has_name = |id, value: Option<&str>| {
        face.names()
            .into_iter()
            .any(|n| n.name_id == id && n.to_string().is_some_and(|s| Some(s.as_str()) == value))
    };
    if !has_name(1, entry.family.as_deref())
        || !has_name(6, entry.postscript.as_deref())
        || !has_name(
            2,
            entry
                .postscript
                .as_deref()
                .and_then(|s| s.split_once('-').map(|(_, s)| s)),
        )
        || !face.names().into_iter().any(|n| {
            n.name_id == 5
                && n.to_string().is_some_and(|s| {
                    s.starts_with(&format!(
                        "Version {};",
                        entry.version.as_deref().unwrap_or_default()
                    ))
                })
        })
        || Some(face.weight().to_number()) != entry.weight
        || Some(face.is_italic()) != entry.italic
        || face.glyph_index('A').is_none()
        || face.number_of_glyphs() == 0
        || face
            .raw_face()
            .table_records
            .into_iter()
            .any(|r| face.raw_face().table(r.tag).is_none())
    {
        return Err(format!("invalid face: {}", entry.path));
    }
    Ok(())
}
