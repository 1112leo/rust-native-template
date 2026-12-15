fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    println!("cargo:rerun-if-changed=native/windows.c");
    println!("cargo:rerun-if-changed=native/macos.m");
    println!("cargo:rerun-if-changed=native/windows.manifest");
    println!("cargo:rerun-if-changed=native/windows_ui.h");
    println!("cargo:rerun-if-changed=native/macos_ui.h");
    let preview = std::env::var_os("CARGO_FEATURE_UI_PREVIEW").is_some();
    println!("cargo:rerun-if-env-changed=NATIVE_WINDOWS_ICON");
    match os.as_str() {
        "windows" => {
            let mut build = cc::Build::new();
            if preview { build.define("NATIVE_UI_PREVIEW", None); }
            build.file("native/windows.c").flag_if_supported("/utf-8").compile("native_app_native");
            for lib in ["user32", "gdi32", "advapi32", "dwmapi"] { println!("cargo:rustc-link-lib={lib}"); }
            embed_windows_resources();
        }
        "macos" => {
            let mut build = cc::Build::new();
            if preview { build.define("NATIVE_UI_PREVIEW", None); }
            build.file("native/macos.m").flag("-fobjc-arc").compile("native_app_native");
            println!("cargo:rustc-link-lib=framework=AppKit");
            println!("cargo:rustc-link-lib=framework=Foundation");
        }
        _ => {}
    }
}

#[cfg(windows)]
fn embed_windows_resources() {
    use std::{fs, path::PathBuf};
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("native/windows.manifest");
    let escaped = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/").replace('"', "\\\"");
    let mut rc = format!("#pragma code_page(65001)\n1 24 \"{}\"\n", escaped(&manifest));
    if let Some(icon) = std::env::var_os("NATIVE_WINDOWS_ICON") {
        let icon = fs::canonicalize(icon).expect("valid Windows ICO path");
        println!("cargo:rerun-if-changed={}", icon.display());
        rc.push_str(&format!("101 ICON \"{}\"\n", escaped(&icon)));
    }
    let path = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("native-app.rc");
    fs::write(&path, rc).expect("write resource file");
    embed_resource::compile(&path, embed_resource::NONE).manifest_required().expect("compile Windows resources");
}
#[cfg(not(windows))]
fn embed_windows_resources() { panic!("Build Windows packages with a Windows host"); }
