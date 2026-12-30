fn main() {
    println!("cargo:rustc-check-cfg=cfg(crisp_has_pulse)");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux"
        && std::env::var_os("CARGO_FEATURE_LINUX_PULSE").is_some()
    {
        use std::process::Stdio;
        let source = "src/linux/audio_capture.c";
        println!("cargo:rerun-if-changed={source}");
        println!("cargo:rerun-if-env-changed=C_INCLUDE_PATH");
        // Probe the target headers, never the host's headers when cross
        // compiling. A missing SDK leaves silent FFmpeg export available.
        let mut build = cc::Build::new();
        let headers = build.try_get_compiler().is_ok_and(|compiler| {
            compiler
                .to_command()
                .args(["-E", "-x", "c", "-include", "pulse/pulseaudio.h", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        });
        if headers {
            build.file(source).compile("crisp_pulse");
            println!("cargo:rustc-cfg=crisp_has_pulse");
            println!("cargo:rustc-link-lib=dl");
        } else {
            println!(
                "cargo:warning=Linux system audio disabled, target C compiler and libpulse-dev headers required"
            );
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "macos" {
        let mut native = cc::Build::new();
        for source in [
            "src/capture.m",
            "src/macos/audio_capture.m",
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
