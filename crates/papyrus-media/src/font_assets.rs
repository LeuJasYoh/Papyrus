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

/// A live consumer pins validated bytes. Failed reads leave the slot retryable.
#[derive(Default)]
pub struct Catalog {
    slots: std::sync::Mutex<std::collections::HashMap<(String, u32), Arc<Slot>>>,
    pub opens: std::sync::atomic::AtomicUsize,
    pub bytes: std::sync::atomic::AtomicU64,
}

type Slot = std::sync::Mutex<std::sync::Weak<FontAsset>>;

impl Catalog {
    pub fn acquire(&self, root: &Path, id: &str) -> Result<Arc<FontAsset>, String> {
        use std::sync::atomic::Ordering::Relaxed;
        let entry = inventory()
            .iter()
            .find(|e| e.id.as_deref() == Some(id))
            .ok_or("unknown font")?;
        let key = (entry.sha256.clone(), entry.face_index.unwrap());
        let slot = self.slots.lock().unwrap().entry(key).or_default().clone();
        let mut cached = slot.lock().unwrap();
        if let Some(asset) = cached.upgrade() {
            return Ok(asset);
        }
        self.opens.fetch_add(1, Relaxed);
        let asset = Arc::new(load(root, id)?);
        self.bytes.fetch_add(asset.data.len() as u64, Relaxed);
        *cached = Arc::downgrade(&asset);
        Ok(asset)
    }
}

use resvg::usvg::fontdb;
use std::collections::BTreeMap;

pub struct FontLibrary {
    pub database: Arc<fontdb::Database>,
    pub ids: BTreeMap<String, fontdb::ID>,
    pub fingerprint: [u8; 32],
}

impl FontLibrary {
    pub fn new(assets: &[Arc<FontAsset>]) -> Result<Self, String> {
        Self::with_base(&crate::shared_fontdb(), assets)
    }

    pub fn with_base(base: &fontdb::Database, assets: &[Arc<FontAsset>]) -> Result<Self, String> {
        let mut db = base.clone();
        let mut ids = BTreeMap::new();
        let mut hash = Sha256::new();
        let mut sorted = assets.to_vec();
        sorted.sort_by_key(|a| &a.entry.id);
        for asset in sorted {
            let entry = asset.entry;
            let id = entry.id.as_ref().unwrap();
            if ids.contains_key(id) {
                continue;
            }
            let faces = db.load_font_source(fontdb::Source::Binary(asset.data.clone()));
            let [face] = faces.as_slice() else {
                return Err(id.clone());
            };
            let info = db.face(*face).ok_or_else(|| id.clone())?;
            if Some(info.index) != entry.face_index
                || Some(&info.post_script_name) != entry.postscript.as_ref()
            {
                return Err(id.clone());
            }
            ids.insert(id.clone(), *face);
            hash.update(entry.sha256.as_bytes());
            hash.update(info.index.to_be_bytes());
        }
        Ok(Self {
            database: Arc::new(db),
            ids,
            fingerprint: hash.finalize().into(),
        })
    }
}
impl FontAsset {
    pub fn coverage(&self) -> Vec<u64> {
        let face = ttf_parser::Face::parse(&self.data, 0).unwrap();
        let mut words = Vec::new();
        for sub in face
            .tables()
            .cmap
            .unwrap()
            .subtables
            .into_iter()
            .filter(|s| s.is_unicode())
        {
            sub.codepoints(|cp| {
                if cp <= 0x10ffff && sub.glyph_index(cp).is_some() {
                    let i = cp as usize / 64;
                    if words.len() <= i {
                        words.resize(i + 1, 0u64)
                    }
                    words[i] |= 1 << (cp % 64);
                }
            });
        }
        words
    }
    pub fn probe(&self) -> Vec<(char, u32)> {
        let face = ttf_parser::Face::parse(&self.data, 0).unwrap();
        "Ag0l霞墨鬱微藏"
            .chars()
            .filter_map(|c| Some((c, face.glyph_index(c)?.0 as u32)))
            .collect()
    }
}

/// Called only after the local user grants permission for this exact digest.
pub fn imported_family(data: &[u8], digest: &str) -> Result<String, String> {
    if data.len() > 48 * 1024 * 1024
        || data.get(..4) != Some(&[0, 1, 0, 0])
        || format!("{:x}", Sha256::digest(data)) != digest
    {
        return Err("original.ttf: size, format or SHA-256 mismatch".into());
    }
    let face = ttf_parser::Face::parse(data, 0).map_err(|e| e.to_string())?;
    if face.is_italic()
        || face.weight().to_number() != 400
        || face.is_variable()
        || face.tables().glyf.is_none()
        || face.tables().cmap.is_none()
        || face
            .raw_face()
            .table_records
            .into_iter()
            .any(|r| face.raw_face().table(r.tag).is_none())
        || face.glyph_index('A').is_none()
        || face
            .names()
            .into_iter()
            .all(|n| n.name_id != 6 || n.to_string().is_none())
    {
        return Err("original.ttf: expected a static Regular TrueType face".into());
    }
    face.names()
        .into_iter()
        .filter(|n| n.name_id == 1)
        .filter_map(|n| n.to_string())
        .find(|name| {
            !name.trim().is_empty()
                && name.len() <= 128
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        })
        .ok_or_else(|| "original.ttf: invalid family name".into())
}
