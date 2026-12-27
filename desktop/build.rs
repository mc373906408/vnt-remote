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
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=desktop.rc");
        println!("cargo:rerun-if-changed=desktop.manifest");
        println!("cargo:rerun-if-changed=icons/icon.ico");
        let version = [
            format!("VNT_VERSION=\"{}\"", env!("CARGO_PKG_VERSION")),
            format!(
                "VNT_VERSION_NUM={},{},{},0",
                env!("CARGO_PKG_VERSION_MAJOR"),
                env!("CARGO_PKG_VERSION_MINOR"),
                env!("CARGO_PKG_VERSION_PATCH")
            ),
        ];
        embed_resource::compile_for_everything("desktop.rc", version)
            .manifest_required()
            .expect("Windows desktop resources");
    }
}
