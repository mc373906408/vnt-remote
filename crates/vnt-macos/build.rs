fn main() {
    println!("cargo:rerun-if-changed=native.m");
    println!("cargo:rerun-if-changed=virtual_display.m");
    println!("cargo:rerun-if-changed=media.mm");
    println!("cargo:rerun-if-changed=regions.hpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let mut objc = cc::Build::new();
    objc.file("native.m")
        .file("virtual_display.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .flag("-Wno-unused-parameter")
        .flag("-mmacosx-version-min=14.0")
        .compile("vnt_macos");
    cc::Build::new()
        .cpp(true)
        .file("media.mm")
        .flag("-std=c++17")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .flag("-mmacosx-version-min=14.0")
        .compile("vnt_macos_media");
    // Objective-C @available checks use Clang's platform-version runtime.
    // Rust links with -nodefaultlibs, so optimized native objects need this
    // archive explicitly even when a debug test happened to link successfully.
    let runtime = objc
        .get_compiler()
        .to_command()
        .arg("-print-file-name=libclang_rt.osx.a")
        .output()
        .expect("locate the macOS Clang runtime");
    assert!(runtime.status.success(), "Clang runtime lookup failed");
    let runtime = String::from_utf8(runtime.stdout).expect("Clang runtime path is UTF-8");
    let runtime = std::path::Path::new(runtime.trim());
    assert!(runtime.is_file(), "macOS Clang runtime archive is missing");
    println!(
        "cargo:rustc-link-search=native={}",
        runtime.parent().unwrap().display()
    );
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
    for framework in [
        "AppKit",
        "ApplicationServices",
        "ScreenCaptureKit",
        "CoreMedia",
        "CoreVideo",
        "VideoToolbox",
        "Metal",
        "AVFoundation",
        "AudioToolbox",
        "CoreAudio",
        "Security",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
