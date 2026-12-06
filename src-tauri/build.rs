fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        let sdk = std::env::var_os("VNT_VIDEO_SDK")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../.cache/native-video/macos-arm64")
            });
        println!(
            "cargo:rustc-link-arg=-Wl,-rpath,{}",
            sdk.join("lib").display()
        );
    }
    tauri_build::build();
    // GUI integration tests that instantiate a real WebView need Common Controls v6 too.
    // tauri-build only links its resource manifest into application binaries.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!(
            "cargo:rustc-link-arg-tests={}",
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
                .join("resource.lib")
                .display()
        );
    }
}
