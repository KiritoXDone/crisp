fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "macos" {
        println!("cargo:rerun-if-changed=src/capture.m");
        cc::Build::new()
            .file("src/capture.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("crisp_capture");
        for name in [
            "AppKit",
            "CoreGraphics",
            "CoreMedia",
            "CoreVideo",
            "IOSurface",
            "QuartzCore",
        ] {
            println!("cargo:rustc-link-lib=framework={name}");
        }
        println!("cargo:rustc-link-lib=framework=ScreenCaptureKit");
    }
}
