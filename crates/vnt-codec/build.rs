//! 静态构建 vendor/svt-av1 与 vendor/kvazaar（软件 AV1 / HEVC 兜底）。
//!
//! 首次构建用 CMake 静态编译 SvtAv1Enc（仅编码库，无 app/test），
//! 之后由 cargo 按指纹跳过。非 Windows 平台不参与构建。

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    build_native(&manifest);
    let kvazaar = manifest.join("../../vendor/kvazaar");
    let dst = cmake::Config::new(&kvazaar)
        .out_dir(PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("kvazaar"))
        .profile("Release")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("BUILD_TESTS", "OFF")
        .define("BUILD_KVAZAAR_BINARY", "OFF")
        .define("USE_CRYPTO", "OFF")
        .build();
    println!("cargo:rustc-link-search=native={}/lib", dst.display());
    cc::Build::new()
        .debug(false)
        .file(manifest.join("src/kvazaar_bridge.c"))
        .include(kvazaar.join("src"))
        .define("KVZ_STATIC_LIB", None)
        .compile("vnt_kvazaar_bridge");
    println!("cargo:rustc-link-lib=static=libkvazaar");
    println!("cargo:rerun-if-changed={}", kvazaar.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        kvazaar.join("CMakeLists.txt").display()
    );
    println!("cargo:rerun-if-changed=src/kvazaar_bridge.c");
    let svt = manifest
        .parent()
        .and_then(|p| p.parent())
        .map(|root| root.join("vendor").join("svt-av1"))
        .filter(|p| p.join("CMakeLists.txt").is_file());
    let Some(svt) = svt else {
        // vendor 源码缺失时仍允许编译（模块在 cfg(windows) 下引用符号会失败，
        // 但 CI 的非编码目标可显式关闭）。实际发布构建必须带上 vendor。
        if cfg!(windows) {
            panic!("vendor/svt-av1 缺失：软件 AV1 编码需要该源码（见 README）");
        }
        return;
    };

    let dst = cmake::Config::new(&svt)
        // Keep this real-time codec optimized like Kvazaar. Debug also enables
        // NASM's CodeView output, which crashes NASM 3.02 on SVT's Win64 sources.
        .profile("Release")
        // Cargo may build feature/profile variants concurrently. SVT otherwise
        // writes every variant into vendor/svt-av1/Bin and races the linker.
        .define(
            "CMAKE_OUTPUT_DIRECTORY",
            PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("svt-bin"),
        )
        // Match Rust's dynamic release CRT even in cargo's debug profile.
        .define("CMAKE_POLICY_DEFAULT_CMP0091", "NEW")
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("BUILD_APPS", "OFF")
        .define("BUILD_TESTING", "OFF")
        .define("ENABLE_AVX512", "OFF") // 目标机兼容性优先
        // CMake ≥4 拒绝 third_party/cpuinfo 的旧 cmake_minimum_required，
        // 按官方兼容开关放行
        .define("CMAKE_POLICY_VERSION_MINIMUM", "3.5")
        .build();

    // 多配置生成器（VS）与单配置生成器的产物目录不同，直接搜索定位。
    let lib = walk(&dst).into_iter().find(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case("SvtAv1Enc.lib"))
            .unwrap_or(false)
    });
    let Some(lib) = lib else {
        panic!("SVT-AV1 构建完成但未找到 SvtAv1Enc.lib（{dst:?}）");
    };
    let dir = lib.parent().unwrap();
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=SvtAv1Enc");
    println!(
        "cargo:rerun-if-changed={}",
        svt.join("Source").join("Lib").display()
    );
}

fn build_native(manifest: &std::path::Path) {
    let sdk = std::env::var_os("VNT_VIDEO_SDK")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../.cache/native-video/windows-x64"));
    assert!(
        sdk.join("include/vpl/mfxvideo.h").is_file()
            && sdk.join("include/amf/core/Factory.h").is_file(),
        "Run python scripts/build-codec-deps.py before building Windows codecs"
    );
    println!("cargo:rerun-if-env-changed=VNT_VIDEO_SDK");
    println!("cargo:rerun-if-changed=native");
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
    let source = sdk.join("bin/libvpl.dll");
    // Cargo also executes tests inside OUT_DIR. Keep that loader directory
    // populated without assuming how many package/hash components it contains.
    for dir in [out_dir, profile.clone(), profile.join("deps")] {
        std::fs::create_dir_all(&dir).unwrap();
        let destination = dir.join("libvpl.dll");
        if std::fs::read(&source).ok() != std::fs::read(&destination).ok() {
            std::fs::copy(&source, destination).unwrap();
        }
    }
}

fn walk(root: &std::path::Path) -> impl Iterator<Item = PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    let mut out = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().map(|x| x == "lib").unwrap_or(false) {
                out.push(p);
            }
        }
    }
    out.into_iter()
}
