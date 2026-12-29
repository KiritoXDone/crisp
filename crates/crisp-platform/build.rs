fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "macos" {
        let mut native = cc::Build::new();
        for source in [
            "src/capture.m",
            "src/macos/elements.m",
            "src/macos/preview.m",
            "src/focus.m",
            "src/hotkey.m",
            "src/tray.m",
        ] {
            println!("cargo:rerun-if-changed={source}");
            native.file(source);
        }
        native
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("crisp_capture");
        for name in [
            "AppKit",
            "ApplicationServices",
            "Carbon",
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
