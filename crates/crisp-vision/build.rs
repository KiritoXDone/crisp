#![forbid(unsafe_code)]

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    println!("cargo:rerun-if-changed=src/vision.m");
    cc::Build::new()
        .file("src/vision.m")
        .flag("-fobjc-arc")
        .flag("-fobjc-arc-exceptions")
        .compile("crisp_vision");
    for framework in ["Vision", "CoreGraphics", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }

    // Test-only archive. Only macos.rs's cfg(test) bindings request it.
    println!("cargo:rerun-if-changed=tests/fixtures.m");
    cc::Build::new()
        .file("tests/fixtures.m")
        .flag("-fobjc-arc")
        .cargo_metadata(false)
        .compile("crisp_vision_fixtures");
}
