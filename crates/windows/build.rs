//! Puts into the Windows program what it carries: the small window's page, and for Windows itself the icon, the
//! version and the manifest (sharp on every screen, no administrator's rights asked for).

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "src/icons.rs"]
#[allow(dead_code)]
mod icons;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CODY_WORKER_VERSION");
    println!("cargo:rerun-if-changed=src/icons.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CODY_WORKER_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").expect("version"));
    println!("cargo:rustc-env=CODY_WORKER_BUILD={version}");
    page(&out);
    resources(&out, &version);
}

/// `page.rs`: what `web/dist` holds, or the stand-in window when it was not built.
fn page(out: &Path) {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dist = manifest.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    let mut files = Vec::new();
    if dist.join("window.html").exists() {
        walk(&dist, &dist, &mut files);
    } else {
        files.push(("/window.html".to_string(), manifest.join("src/stub.html")));
        println!("cargo:rerun-if-changed=src/stub.html");
    }
    files.sort();
    let mut code =
        String::from("/// The files of the small window: (path, type, content).\nstatic PAGE: &[(&str, &str, &[u8])] = &[\n");
    for (route, path) in files {
        let path = fs::canonicalize(&path).expect("a file of the window");
        println!("cargo:rerun-if-changed={}", path.display());
        writeln!(
            code,
            "    ({route:?}, {:?}, include_bytes!({:?})),",
            mime(&route),
            path.display().to_string().trim_start_matches(r"\\?\")
        )
        .expect("string");
    }
    code.push_str("];\n");
    fs::write(out.join("page.rs"), code).expect("page.rs");
}

fn walk(root: &Path, folder: &Path, files: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(folder).expect("web/dist").flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, files);
        } else {
            let route = path.strip_prefix(root).expect("inside web/dist").to_string_lossy().replace('\\', "/");
            // The big page's own files are not the small window's.
            if route != "index.html" && !route.starts_with("assets/index-") && !route.ends_with(".map") {
                files.push((format!("/{route}"), path));
            }
        }
    }
}

fn mime(route: &str) -> &'static str {
    match route.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;

/// A compiled resource file, written here so that no resource compiler is needed to cross-build.
fn resources(out: &Path, version: &str) {
    let mut res = Vec::new();
    entry(&mut res, 0, 0, 0, &[]);
    let sizes = [16, 20, 24, 32, 40, 48, 64, 256];
    let ico = icons::ico(&sizes);
    // An .ico is a directory of 16-byte entries followed by the pictures; a resource file keeps each picture as its
    // own resource and the directory points at it by number.
    let mut group = ico[..6].to_vec();
    for i in 0..sizes.len() {
        let entry_at = &ico[6 + i * 16..22 + i * 16];
        let length = u32::from_le_bytes(entry_at[8..12].try_into().expect("length")) as usize;
        let offset = u32::from_le_bytes(entry_at[12..16].try_into().expect("offset")) as usize;
        let id = i as u16 + 1;
        entry(&mut res, RT_ICON, id, 0x1010, &ico[offset..offset + length]);
        group.extend_from_slice(&entry_at[..12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);
    entry(&mut res, RT_VERSION, 1, 0x30, &version_info(version));
    entry(&mut res, RT_MANIFEST, 1, 0x30, manifest(version).as_bytes());
    let path = out.join("cody-worker.res");
    fs::write(&path, res).expect("resources");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}

fn entry(res: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for value in [0xffff, kind, 0xffff, id] {
        res.extend_from_slice(&value.to_le_bytes());
    }
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&flags.to_le_bytes());
    // English (United States).
    res.extend_from_slice(&if kind == 0 { 0u16 } else { 0x409 }.to_le_bytes());
    res.extend_from_slice(&[0; 8]);
    res.extend_from_slice(data);
    align(res);
}

fn align(bytes: &mut Vec<u8>) {
    bytes.resize(bytes.len().next_multiple_of(4), 0);
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// One node of a VERSIONINFO tree: length, value length, type, key, value, children.
fn node(key: &str, value: &[u8], value_length: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 2];
    out.extend_from_slice(&value_length.to_le_bytes());
    out.extend_from_slice(&u16::from(text).to_le_bytes());
    out.extend_from_slice(&utf16(key));
    align(&mut out);
    out.extend_from_slice(value);
    for child in children {
        align(&mut out);
        out.extend_from_slice(child);
    }
    let length = out.len() as u16;
    out[..2].copy_from_slice(&length.to_le_bytes());
    out
}

fn numbers(version: &str) -> [u32; 4] {
    let mut parts = version.split(['.', '-']).map(|p| p.parse().unwrap_or(0));
    [0; 4].map(|_| parts.next().unwrap_or(0))
}

fn version_info(version: &str) -> Vec<u8> {
    let [major, minor, patch, build] = numbers(version);
    let (high, low) = (major << 16 | minor, patch << 16 | build);
    let fixed: Vec<u8> = [0xfeef_04bd_u32, 0x0001_0000, high, low, high, low, 0x3f, 0, 0x0004_0004, 1, 0, 0, 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let text = |key: &str, value: &str| {
        let data = utf16(value);
        node(key, &data, data.len() as u16 / 2, true, &[])
    };
    let strings = [
        text("CompanyName", "nphil"),
        text("FileDescription", "Cody Worker"),
        text("FileVersion", version),
        text("InternalName", "cody-worker"),
        text("OriginalFilename", "cody-worker.exe"),
        text("ProductName", "Cody Worker"),
        text("ProductVersion", version),
    ];
    let table = node("040904b0", &[], 0, true, &strings);
    let translation: Vec<u8> = [0x0409u16, 1200].iter().flat_map(|v| v.to_le_bytes()).collect();
    let children = [
        node("StringFileInfo", &[], 0, true, &[table]),
        node("VarFileInfo", &[], 0, true, &[node("Translation", &translation, 4, false, &[])]),
    ];
    node("VS_VERSION_INFO", &fixed, fixed.len() as u16, false, &children)
}

fn manifest(version: &str) -> String {
    let [major, minor, patch, build] = numbers(version);
    // A part of a manifest's version is at most 65535.
    let version = [major, minor, patch, build].map(|n| n.min(65535).to_string()).join(".");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="nphil.CodyWorker" version="{version}"/>
  <dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/></application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
  </windowsSettings></application>
</assembly>
"#
    )
}
