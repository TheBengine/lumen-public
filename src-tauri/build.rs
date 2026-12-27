use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    build_libjxl();
    tauri_build::build()
}

/// Builds the libjxl sources vendored by `jpegxl-src` (BSD-3) and links them statically.
///
/// `jpegxl_src::build()` is not called: on Windows it forces the ClangCL toolset, which this
/// Visual Studio install does not have. The same CMake options are used with the default MSVC
/// toolset instead, always optimized (cmake-rs would otherwise drop `/O2` under the VS generator).
fn build_libjxl() {
    let source = jpegxl_source_dir();
    let release_flags = "/MD /O2 /Ob2 /DNDEBUG";
    let prefix = cmake::Config::new(&source)
        .profile("Release")
        .define("BUILD_TESTING", "OFF")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("JPEGXL_ENABLE_TOOLS", "OFF")
        .define("JPEGXL_ENABLE_DOXYGEN", "OFF")
        .define("JPEGXL_ENABLE_MANPAGES", "OFF")
        .define("JPEGXL_ENABLE_BENCHMARK", "OFF")
        .define("JPEGXL_ENABLE_EXAMPLES", "OFF")
        .define("JPEGXL_ENABLE_JNI", "OFF")
        .define("JPEGXL_ENABLE_SJPEG", "OFF")
        .define("JPEGXL_ENABLE_OPENEXR", "OFF")
        .define("JPEGXL_BUNDLE_LIBPNG", "OFF")
        // Rust links the dynamic release CRT (/MD); C++ objects must match it.
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL")
        .define("CMAKE_C_FLAGS_RELEASE", release_flags)
        .define("CMAKE_CXX_FLAGS_RELEASE", release_flags)
        .build();
    println!("cargo:rustc-link-search=native={}", prefix.join("lib").display());
    for lib in ["jxl", "jxl_cms", "jxl_threads", "hwy", "brotlienc", "brotlidec", "brotlicommon"] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
}

/// `<jpegxl-src package>/libjxl`, located through `cargo metadata` (the crate does not export it).
fn jpegxl_source_dir() -> PathBuf {
    let cargo = std::env::var("CARGO").expect("CARGO is set for build scripts");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("Cargo.toml");
    let out = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--locked", "--offline"])
        // Packages for other systems (native-tls has OpenSSL for Linux) are never downloaded here.
        .args(["--filter-platform", &std::env::var("TARGET").expect("TARGET is set for build scripts"), "--manifest-path"])
        .arg(&manifest)
        .output()
        .expect("run cargo metadata");
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).expect("cargo metadata JSON");
    let package = meta["packages"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["name"] == "jpegxl-src"))
        .expect("jpegxl-src in cargo metadata");
    let manifest_path = PathBuf::from(package["manifest_path"].as_str().expect("manifest_path"));
    let dir = manifest_path.parent().unwrap().join("libjxl");
    assert!(dir.is_dir(), "libjxl sources not found at {}", dir.display());
    dir
}
