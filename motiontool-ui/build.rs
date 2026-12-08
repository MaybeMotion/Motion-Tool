//! Gives MotionTool.exe its icon, version details and Windows manifest.
//!
//! The manifest asks for `asInvoker` on purpose: MotionTool asks for admin
//! itself as it starts (see `src/main.rs`), so saying "No" to the UAC prompt
//! still opens the app with the scanning views working. With
//! `requireAdministrator`, "No" would mean the app doesn't open at all.

#[path = "src/brand_draw.rs"]
mod brand_draw;

use std::io::Write;
use std::path::PathBuf;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="MaybeMotion.MotionTool" version="1.0.0.0" processorArchitecture="amd64"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=src/brand_draw.rs");
    println!("cargo:rerun-if-changed=build.rs");

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    write_icon_table(&out);
    let ico_path = out.join("MotionTool.ico");
    std::fs::write(&ico_path, build_ico(&[16, 20, 24, 32, 40, 48, 64, 96, 128, 256])).expect("write icon");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico_path.to_str().unwrap());
        res.set_manifest(MANIFEST);
        res.set("FileDescription", "MotionTool");
        res.set("ProductName", "MotionTool");
        res.set("CompanyName", "Motion");
        res.set("InternalName", "MotionTool");
        res.set("OriginalFilename", "MotionTool.exe");
        res.compile().expect("embed icon, manifest and version info");
    }
}

fn build_ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bmp_entry(s)).collect();
    let mut ico = Vec::new();
    ico.write_all(&0u16.to_le_bytes()).unwrap();
    ico.write_all(&1u16.to_le_bytes()).unwrap();
    ico.write_all(&(sizes.len() as u16).to_le_bytes()).unwrap();
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&s, img) in sizes.iter().zip(&images) {
        let dim = if s >= 256 { 0u8 } else { s as u8 };
        ico.extend_from_slice(&[dim, dim, 0, 0]);
        ico.write_all(&1u16.to_le_bytes()).unwrap();
        ico.write_all(&32u16.to_le_bytes()).unwrap();
        ico.write_all(&(img.len() as u32).to_le_bytes()).unwrap();
        ico.write_all(&offset.to_le_bytes()).unwrap();
        offset += img.len() as u32;
    }
    for img in images {
        ico.extend_from_slice(&img);
    }
    ico
}

fn bmp_entry(size: u32) -> Vec<u8> {
    let rgba = brand_draw::icon_rgba(size);
    let mut v = Vec::new();
    v.write_all(&40u32.to_le_bytes()).unwrap();
    v.write_all(&(size as i32).to_le_bytes()).unwrap();
    v.write_all(&((size * 2) as i32).to_le_bytes()).unwrap();
    v.write_all(&1u16.to_le_bytes()).unwrap();
    v.write_all(&32u16.to_le_bytes()).unwrap();
    v.write_all(&0u32.to_le_bytes()).unwrap();
    v.write_all(&(size * size * 4).to_le_bytes()).unwrap();
    v.write_all(&[0u8; 16]).unwrap();
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            v.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    let row = (size.div_ceil(32) * 4) as usize;
    v.extend(std::iter::repeat_n(0u8, row * size as usize));
    v
}

/// Every PNG in assets\icons becomes `(app id, bytes)` in `icons.rs`, built into the exe.
fn write_icon_table(out: &std::path::Path) {
    println!("cargo:rerun-if-changed=assets/icons");
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets").join("icons");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".png")).collect())
        .unwrap_or_default();
    names.sort();
    let mut src = String::from("pub static ICONS: &[(&str, &[u8])] = &[\n");
    for n in names {
        let id = n.trim_end_matches(".png");
        let path = dir.join(&n);
        src.push_str(&format!("    ({id:?}, include_bytes!({:?})),\n", path.to_string_lossy()));
    }
    src.push_str("];\n");
    std::fs::write(out.join("icons.rs"), src).expect("write icons.rs");
}
