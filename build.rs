use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Fonts needed on frame 1 (UI and default terminal mono), compressed into
/// `$OUT_DIR/fonts_core.bin` at build time and inflated once at startup.
const CORE_FONT_PATHS: &[&str] = &[
    "assets/fonts/CascadiaMono-Regular.ttf",
    "assets/fonts/CascadiaMono-Bold.ttf",
];

/// Additional bundled fonts available as terminal fonts in Settings, compressed into
/// `$OUT_DIR/fonts_extra.bin` and loaded lazily only if selected or when the font picker opens.
const EXTRA_FONT_PATHS: &[(&str, &str)] = &[
    ("DM Sans", "assets/fonts/themes/dmsans/DMSans[opsz,wght].ttf"),
    ("Fira Code", "assets/fonts/themes/firacode/FiraCode[wght].ttf"),
    ("Geist Mono", "assets/fonts/themes/geistmono/GeistMono[wght].ttf"),
    ("IBM Plex Mono", "assets/fonts/themes/ibmplexmono/IBMPlexMono-Bold.ttf"),
    ("IBM Plex Mono", "assets/fonts/themes/ibmplexmono/IBMPlexMono-Medium.ttf"),
    ("IBM Plex Mono", "assets/fonts/themes/ibmplexmono/IBMPlexMono-Regular.ttf"),
    ("IBM Plex Mono", "assets/fonts/themes/ibmplexmono/IBMPlexMono-SemiBold.ttf"),
    ("Inter", "assets/fonts/themes/inter/Inter[opsz,wght].ttf"),
    ("Outfit", "assets/fonts/themes/outfit/Outfit[wght].ttf"),
    ("Plus Jakarta Sans", "assets/fonts/themes/plusjakartasans/PlusJakartaSans[wght].ttf"),
];

fn deflate(bytes: &[u8], level: flate2::Compression) -> Vec<u8> {
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), level);
    encoder.write_all(bytes).expect("compressing bundled asset");
    encoder.finish().expect("finishing compressed bundled asset")
}

/// Write `bytes` to `path` only when the contents differ, avoiding unnecessary rebuilds.
fn write_if_changed(path: &Path, bytes: &[u8]) {
    if std::fs::read(path).ok().as_deref() != Some(bytes) {
        std::fs::write(path, bytes).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
    }
}

fn pack_fonts(out_dir: &Path, level: flate2::Compression) {
    let mut pack = Vec::new();
    pack.extend_from_slice(&(CORE_FONT_PATHS.len() as u32).to_le_bytes());
    for path in CORE_FONT_PATHS {
        println!("cargo:rerun-if-changed={path}");
        let raw = std::fs::read(path).unwrap_or_else(|e| panic!("reading {path}: {e}"));
        let comp = deflate(&raw, level);
        pack.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        pack.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        pack.extend_from_slice(&comp);
    }
    write_if_changed(&out_dir.join("fonts_core.bin"), &pack);

    let mut blob = Vec::new();
    let mut index = String::from(
        "static EXTRA_FONTS_BLOB: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/fonts_extra.bin\"));\n\
         static EXTRA_FONTS_INDEX: &[(&str, u32, u32, u32)] = &[\n",
    );
    for (family, path) in EXTRA_FONT_PATHS {
        println!("cargo:rerun-if-changed={path}");
        let raw = std::fs::read(path).unwrap_or_else(|e| panic!("reading {path}: {e}"));
        let comp = deflate(&raw, level);
        let offset = u32::try_from(blob.len()).expect("extra font pack fits in u32");
        let comp_len = u32::try_from(comp.len()).expect("extra font entry fits in u32");
        let raw_len = u32::try_from(raw.len()).expect("extra font ttf fits in u32");
        blob.extend_from_slice(&comp);
        index.push_str(&format!("    ({family:?}, {offset}, {comp_len}, {raw_len}),\n"));
    }
    index.push_str("];\n");
    write_if_changed(&out_dir.join("fonts_extra.bin"), &blob);
    write_if_changed(&out_dir.join("fonts_extra_index.rs"), index.as_bytes());
}

fn pack_devicons(out_dir: &Path, level: flate2::Compression) {
    let dir = Path::new("assets/devicon");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .expect("reading assets/devicon")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("svg") {
                return None;
            }
            let stem = path.file_stem()?.to_str()?.to_string();
            Some((stem, path))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut blob = Vec::new();
    let mut index = String::from(
        "static DEVICON_BLOB: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/devicon.bin\"));\n\
         static DEVICON_INDEX: &[(&str, u32, u32, u32)] = &[\n",
    );
    for (stem, path) in &files {
        println!("cargo:rerun-if-changed=assets/devicon/{stem}.svg");
        let raw = std::fs::read(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        let comp = deflate(&raw, level);
        let offset = u32::try_from(blob.len()).expect("devicon pack fits in u32");
        let comp_len = u32::try_from(comp.len()).expect("devicon entry fits in u32");
        let raw_len = u32::try_from(raw.len()).expect("devicon svg fits in u32");
        blob.extend_from_slice(&comp);
        index.push_str(&format!("    ({stem:?}, {offset}, {comp_len}, {raw_len}),\n"));
    }
    index.push_str("];\n");

    write_if_changed(&out_dir.join("devicon.bin"), &blob);
    write_if_changed(&out_dir.join("devicon_index.rs"), index.as_bytes());
}

// Embed the app icon as resource #1, which Explorer, shortcuts, the window and the
// notification area use.
fn main() {
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    // Best compression for release binaries; fast compression in dev/CI so rebuilds stay snappy.
    let level = if std::env::var("PROFILE").as_deref() == Ok("release") {
        flate2::Compression::best()
    } else {
        flate2::Compression::fast()
    };
    pack_fonts(&out_dir, level);
    pack_devicons(&out_dir, level);

    // Komando's UI runs on the main thread, which Windows gives 1 MiB of stack unless the
    // executable asks for more. Laying out a deep window can need more than that, and running
    // out ends the process without a panic or a line in the log. Zed asks for 8 MiB too.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // Delay-load DLLs that aren't needed at startup (UI Automation, Winsock, Schannel, WinRT fallback,
        // GDI+, ICU, common controls and the like): fewer static imports cut pre-`main` loader work and idle
        // memory. Startup-critical DLLs (Direct3D, DirectWrite, OLE) stay in Windows' parallel loader, and
        // dbghelp stays too: the crash reporter must not load a DLL while the process is crashing.
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
        for dll in [
            "api-ms-win-core-winrt-error-l1-1-0.dll",
            "api-ms-win-core-winrt-l1-1-0.dll",
            "comctl32.dll",
            "dnsapi.dll",
            "gdiplus.dll",
            "icuuc.dll",
            "ncrypt.dll",
            "oleaut32.dll",
            "secur32.dll",
            "setupapi.dll",
            "uiautomationcore.dll",
            "userenv.dll",
            "winmm.dll",
            "ws2_32.dll",
        ] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("ProductName", "Komando");
            res.set("FileDescription", "Komando");
            // Who made it and what it is called, which software inventories and application
            // control rules go by. The company is the installer's manufacturer (komando.wxs).
            res.set("CompanyName", "Komando");
            res.set("LegalCopyright", "Copyright (c) Komando. PolyForm Noncommercial 1.0.0 or PolyForm Internal Use 1.0.0.");
            res.set("InternalName", "komando");
            res.set("OriginalFilename", "komando.exe");
            res.set("Comments", env!("CARGO_PKG_DESCRIPTION"));
            res.compile().expect("embedding Windows resources");
        }
    }
}
