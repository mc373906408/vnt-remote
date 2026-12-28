use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=VNT_VIDEO_SDK");
    println!("cargo:rerun-if-changed=native");
    let target = env::var("CARGO_CFG_TARGET_OS").unwrap();
    if target == "linux" {
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .file("native/linux.cpp")
            .compile("vnt_linux_decoder");
        for lib in ["avcodec", "avutil", "swscale"] {
            println!("cargo:rustc-link-lib={lib}");
        }
        return;
    }
    if !matches!(target.as_str(), "windows" | "macos") {
        return;
    }
    let platform = if target == "windows" {
        "windows-x64"
    } else {
        "macos-arm64"
    };
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let sdk = env::var_os("VNT_VIDEO_SDK")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".cache/native-video").join(platform));
    println!(
        "cargo:rerun-if-changed={}",
        sdk.join("manifest.json").display()
    );
    assert!(
        sdk.join("include/libavcodec/avcodec.h").exists(),
        "Native video SDK missing. Run: python scripts/build-video-deps.py"
    );
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .include(sdk.join("include"))
        .include("native");
    if target == "windows" {
        build
            .file("native/video.cpp")
            .file("native/d3d11.cpp")
            .flag("/std:c++17")
            .flag("/EHsc");
        for lib in ["d3d11", "dxgi", "d3dcompiler"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else {
        build
            .file("native/video.mm")
            .file("native/metal.mm")
            .flag("-std=c++17")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-mmacosx-version-min=14.0");
        for lib in [
            "Metal",
            "CoreVideo",
            "CoreMedia",
            "VideoToolbox",
            "QuartzCore",
            "AppKit",
        ] {
            println!("cargo:rustc-link-lib=framework={lib}");
        }
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        println!(
            "cargo:rustc-link-arg=-Wl,-rpath,{}",
            sdk.join("lib").display()
        );
    }
    build.compile("vnt_video_native");
    println!(
        "cargo:rustc-link-search=native={}",
        sdk.join("lib").display()
    );
    if target == "windows" {
        println!(
            "cargo:rustc-link-search=native={}",
            sdk.join("bin").display()
        );
    }
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Downstream test binaries do not inherit this crate's rpath. Cargo adds
    // cc's OUT_DIR to dyld's fallback search path, but not the external SDK.
    if target == "macos" {
        for entry in std::fs::read_dir(sdk.join("lib")).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some((lib, major)) = name.strip_suffix(".dylib").and_then(|s| s.split_once('.'))
            else {
                continue;
            };
            if matches!(lib, "libavcodec" | "libavutil") && major.parse::<u32>().is_ok() {
                println!("cargo:rerun-if-changed={}", entry.path().display());
                std::fs::copy(entry.path(), out_dir.join(entry.file_name())).unwrap();
            }
        }
    }
    // Developer builds load the same app-local DLLs as the installer.
    if target == "windows" {
        let profile = out_dir
            .ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
            .and_then(std::path::Path::parent)
            .expect("Cargo profile build directory")
            .to_path_buf();
        let runtime = sdk.join("runtime");
        for folder in [sdk.join("bin"), runtime.clone()] {
            if let Ok(entries) = std::fs::read_dir(&folder) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    // The same CRT can be bundled twice. Install the final
                    // runtime copy once, even when another test has it mapped.
                    if folder != runtime && runtime.join(entry.file_name()).is_file() {
                        continue;
                    }
                    if path.extension().is_some_and(|e| e == "dll") {
                        for output in [out_dir.clone(), profile.clone(), profile.join("deps")] {
                            std::fs::create_dir_all(&output).unwrap();
                            let destination = output.join(entry.file_name());
                            // Another test process may have this DLL loaded. Identical
                            // app-local dependencies do not need to be rewritten.
                            if std::fs::read(&path).ok() != std::fs::read(&destination).ok() {
                                std::fs::copy(&path, destination).unwrap();
                            }
                        }
                    }
                }
            }
        }
    }
    for lib in ["avcodec", "avutil"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
}
