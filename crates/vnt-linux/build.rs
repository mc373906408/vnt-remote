fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let mut build = cc::Build::new();
    build.cpp(true).std("gnu++17");
    for name in [
        "xcb",
        "xcb-randr",
        "xcb-shm",
        "xcb-xfixes",
        "xtst",
        "x11",
        "libdrm",
        "libpipewire-0.3",
        "libsecret-1",
    ] {
        let lib = pkg_config::Config::new()
            .probe(name)
            .expect("Linux desktop development packages");
        build.includes(&lib.include_paths);
    }
    build
        .files(["src/desktop.cpp", "src/audio.cpp", "src/pipewire.cpp"])
        .compile("vnt_linux");
    println!("cargo:rerun-if-changed=src");
}
