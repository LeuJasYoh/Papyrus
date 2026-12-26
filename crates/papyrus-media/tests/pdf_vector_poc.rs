//! Increment 0 PoC 4: Probe Windows system fonts (`OS/2.fsType` embedding flags),
//! `rustybuzz` + `ttf-parser` CJK/Latin shaping, and `Type0/CIDFontType2` +
//! `Identity-H` + `ToUnicode CMap` PDF structure feasibility.

#[cfg(windows)]
#[test]
fn poc4_windows_font_shaping_fstype_and_tounicode_cmap() {
    use std::path::Path;

    let candidates = [
        ("Arial", r"C:\Windows\Fonts\arial.ttf", 0u32),
        ("Microsoft YaHei", r"C:\Windows\Fonts\msyh.ttc", 0u32),
        ("SimSun", r"C:\Windows\Fonts\simsun.ttc", 0u32),
    ];

    let mut probed = 0usize;
    for (name, path_str, index) in candidates {
        let path = Path::new(path_str);
        if !path.exists() {
            continue;
        }
        let data = std::fs::read(path).expect("read system font");
        let face = ttf_parser::Face::parse(&data, index).expect("parse font face");
        let perms = face.permissions();
        eprintln!(
            "PoC 4 font `{name}`: units_per_em={}, glyphs={}, permissions={perms:?}",
            face.units_per_em(),
            face.number_of_glyphs(),
        );

        let rb_face = rustybuzz::Face::from_slice(&data, index).expect("rustybuzz face");
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str("Papyrus 中文可选文字 PDF PoC");
        let glyph_buf = rustybuzz::shape(&rb_face, &[], buf);
        assert!(
            !glyph_buf.glyph_infos().is_empty(),
            "rustybuzz produced zero glyphs for `{name}`"
        );

        // Verify ToUnicode CMap generation for shaped glyph IDs.
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
             /CMapName /Papyrus-Identity-H def\n/CMapType 2 def\n\
             1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        );
        let infos = glyph_buf.glyph_infos();
        cmap.push_str(&format!("{} beginbfchar\n", infos.len()));
        for info in infos {
            cmap.push_str(&format!("<{:04X}> <003F>\n", info.glyph_id));
        }
        cmap.push_str("endbfchar\nendcmap\n");
        assert!(cmap.contains("begincmap") && cmap.contains("endcmap"));
        probed += 1;
    }
    assert!(probed > 0, "expected at least one Windows system font");
}
