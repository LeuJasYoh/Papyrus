fn main() {
    #[cfg(target_os = "windows")]
    embed_windows_resources();
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let icon_path = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("brand")
        .join("papyrus-glyph.ico");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", icon_path.display());

    assert!(
        icon_path.is_file(),
        "brand icon missing: {}",
        icon_path.display()
    );

    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.4.0".to_string());
    let mut parts = pkg_version.split('.').map(|part| {
        part.split('-')
            .next()
            .unwrap_or("0")
            .parse::<u16>()
            .unwrap_or(0)
    });
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(1);
    let patch = parts.next().unwrap_or(0);
    let build = parts.next().unwrap_or(0);

    // Escape backslashes for RC string literal.
    let icon_rc = icon_path
        .canonicalize()
        .unwrap_or(icon_path)
        .to_string_lossy()
        .replace("\\\\?\\", "")
        .replace('\\', "\\\\");

    // Deliberately omit RT_MANIFEST: gpui-pre-windows already embeds it.
    let rc_content = format!(
        r#"#pragma code_page(65001)

1 ICON "{icon_rc}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Papyrus Contributors\0"
            VALUE "FileDescription", "Papyrus Native Markdown Editor\0"
            VALUE "FileVersion", "{pkg_version}\0"
            VALUE "InternalName", "papyrus\0"
            VALUE "LegalCopyright", "MIT License\0"
            VALUE "OriginalFilename", "papyrus.exe\0"
            VALUE "ProductName", "Papyrus\0"
            VALUE "ProductVersion", "{pkg_version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("papyrus.rc");
    fs::write(&rc_path, rc_content).expect("write generated papyrus.rc");

    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_required()
        .expect("compile Windows icon and VERSIONINFO resources");
}
