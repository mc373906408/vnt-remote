//! 编译平台硬件编码桥接层。

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        build_linux();
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    build_native(&manifest);
}

fn build_linux() {
    use std::{env, fs, process::Command};

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let ptx = out.join("linux_nv12.ptx");
    println!("cargo:rerun-if-env-changed=VNT_CLANG");
    let clang = env::var_os("VNT_CLANG").unwrap_or_else(|| "clang++".into());
    let status = Command::new(clang)
        .args([
            "-std=c++17",
            "-O3",
            "-S",
            "--cuda-device-only",
            "--cuda-gpu-arch=sm_52",
            "-nocudainc",
            "-nocudalib",
            "-o",
        ])
        .arg(&ptx)
        .arg("native/linux_nv12.cu")
        .status()
        .expect("clang++ with NVPTX support is required for Linux NVENC");
    assert!(status.success(), "could not compile the NVENC color kernel");
    let source = fs::read_to_string(ptx).unwrap();
    fs::write(
        out.join("linux_nv12.ptx.h"),
        format!("static const char nv12_ptx[] = R\"ptx({source})ptx\";\n"),
    )
    .unwrap();
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .include(out)
        .file("native/linux.cpp")
        .compile("vnt_linux_encoder");
    println!("cargo:rerun-if-changed=native");
    for library in ["avcodec", "avutil", "va", "EGL", "GL"] {
        println!("cargo:rustc-link-lib={library}");
    }
}

fn build_native(manifest: &std::path::Path) {
    let sdk = std::env::var_os("VNT_VIDEO_SDK")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../.cache/native-video/windows-x64"));
    assert!(
        sdk.join("include/vpl/mfxvideo.h").is_file()
            && sdk.join("include/amf/core/Factory.h").is_file()
            && sdk.join("bin/vnt-x264-worker.exe").is_file(),
        "Run python scripts/build-codec-deps.py before building Windows codecs"
    );
    println!("cargo:rerun-if-env-changed=VNT_VIDEO_SDK");
    println!("cargo:rerun-if-changed=native");
    println!(
        "cargo:rerun-if-changed={}",
        sdk.join("bin/vnt-x264-worker.exe").display()
    );
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .flag("/EHsc")
        .flag("/utf-8")
        .include(sdk.join("include"))
        .include(manifest.join("native"))
        .files(
            ["bridge.cpp", "qsv.cpp", "nvenc.cpp", "amf.cpp"]
                .map(|f| manifest.join("native").join(f)),
        )
        .compile("vnt_encoder_native");
    println!(
        "cargo:rustc-link-search=native={}",
        sdk.join("lib").display()
    );
    for name in ["vpl", "d3d11", "dxgi", "d3dcompiler"] {
        println!("cargo:rustc-link-lib={name}");
    }
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let profile = out_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(std::path::Path::parent)
        .expect("Cargo profile build directory")
        .to_path_buf();
    // Keep the hardware dispatcher and worker beside the app and its Cargo tests.
    for dir in [out_dir, profile.clone(), profile.join("deps")] {
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["libvpl.dll", "vnt-x264-worker.exe"] {
            let source = sdk.join("bin").join(file);
            let destination = dir.join(file);
            if std::fs::read(&source).ok() != std::fs::read(&destination).ok() {
                std::fs::copy(&source, destination).unwrap();
            }
        }
    }
}
