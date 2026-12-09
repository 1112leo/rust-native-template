fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    println!("cargo:rerun-if-changed=native/windows.c");
    println!("cargo:rerun-if-changed=native/macos.m");
    match os.as_str() {
        "windows" => {
            cc::Build::new().file("native/windows.c").compile("native_app_native");
            for lib in ["user32", "gdi32"] { println!("cargo:rustc-link-lib={lib}"); }
        }
        "macos" => {
            cc::Build::new().file("native/macos.m").flag("-fobjc-arc").compile("native_app_native");
            println!("cargo:rustc-link-lib=framework=AppKit");
            println!("cargo:rustc-link-lib=framework=Foundation");
        }
        _ => {}
    }
}
