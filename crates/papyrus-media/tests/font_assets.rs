use papyrus_media::font_assets::{MANIFEST, inventory, load};
use std::{fs, path::Path};

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

#[test]
fn original_faces_and_licenses() {
    let mut ids = std::collections::HashSet::new();
    for entry in inventory() {
        let Some(id) = &entry.id else { continue };
        assert!(ids.insert(id));
        assert!(
            inventory()
                .iter()
                .any(|e| Some(&e.path) == entry.license_path.as_ref() && e.id.is_none())
        );
        let asset = load(repo(), id).unwrap();
        let face = ttf_parser::Face::parse(&asset.data, 0).unwrap();
        let mut codes = std::collections::HashSet::new();
        for table in face
            .tables()
            .cmap
            .unwrap()
            .subtables
            .into_iter()
            .filter(|t| t.is_unicode())
        {
            table.codepoints(|cp| {
                if table.glyph_index(cp).is_some() {
                    codes.insert(cp);
                }
            });
        }
        println!(
            "{id} glyphs={} cmap={}",
            face.number_of_glyphs(),
            codes.len()
        );
        if id == "wenkai.regular" {
            assert_eq!(face.number_of_glyphs(), 47368);
            assert_eq!(codes.len(), 46948);
            if let Some(list) = std::env::var_os("PAPYRUS_8105") {
                let chars = fs::read_to_string(list).unwrap();
                let chars = chars
                    .trim_start_matches('\u{feff}')
                    .split_whitespace()
                    .collect::<String>();
                assert_eq!(chars.chars().count(), 8105);
                assert!(chars.chars().all(|c| face.glyph_index(c).is_some()));
                println!("8105/8105");
            }
        }
    }
    assert_eq!(ids.len(), 4);
}

#[test]
fn installation_is_pinned_and_never_searches_the_working_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("中文 便携");
    let dir = root.join("assets/fonts");
    fs::create_dir_all(dir.join("jetbrains-mono")).unwrap();
    let manifest = dir.join("manifest.json");
    fs::write(&manifest, MANIFEST).unwrap();
    let id = "jb.regular";
    assert!(load(&root, id).is_err());
    assert!(load(&root, "../unknown").is_err());
    let rel = "jetbrains-mono/JetBrainsMono-Regular.ttf";
    let file = dir.join(rel);
    let mut bytes = fs::read(repo().join("assets/fonts").join(rel)).unwrap();
    fs::write(&file, &bytes[..100]).unwrap();
    assert!(load(&root, id).is_err());
    bytes[80] ^= 1;
    fs::write(&file, &bytes).unwrap();
    assert!(load(&root, id).is_err());
    bytes[80] ^= 1;
    fs::write(&file, &bytes).unwrap();
    fs::write(dir.join("extra.ttf"), b"ignored").unwrap();
    assert!(load(&root, id).is_ok());
    let mut bad: serde_json::Value = serde_json::from_slice(MANIFEST).unwrap();
    bad["files"][0]["id"] = id.into();
    fs::write(manifest, bad.to_string()).unwrap();
    assert!(load(&root, id).is_err());
}

#[test]
fn concurrent_consumers_and_frozen_library() {
    use papyrus_media::font_assets::{Catalog, FontLibrary};
    use std::sync::{Arc, atomic::Ordering::Relaxed};
    let catalog = Catalog::default();
    assert_eq!(catalog.opens.load(Relaxed), 0);
    let assets = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..10)
            .map(|_| scope.spawn(|| catalog.acquire(repo(), "jb.regular").unwrap()))
            .collect();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(catalog.opens.load(Relaxed), 1);
    assert!(assets.iter().all(|a| Arc::ptr_eq(a, &assets[0])));
    let first = FontLibrary::with_base(&Default::default(), &assets).unwrap();
    assert_eq!(first.ids.len(), 1);
    let bold = catalog.acquire(repo(), "jb.bold").unwrap();
    let second = FontLibrary::with_base(&first.database, &[bold]).unwrap();
    assert_ne!(first.fingerprint, second.fingerprint);
    assert_eq!(first.database.faces().count(), 1);
    assert_eq!(second.database.faces().count(), 2);
    let conflict = FontLibrary::with_base(&first.database, &assets).unwrap();
    assert_ne!(first.ids, conflict.ids);
    drop(assets);
    assert_eq!(
        first
            .database
            .face(first.ids["jb.regular"])
            .unwrap()
            .post_script_name,
        "JetBrainsMono-Regular"
    );
}
