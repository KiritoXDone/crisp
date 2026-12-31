#![forbid(unsafe_code)]

use std::{env, path::PathBuf, process::Command};

// Keep the list of files and lengths in sync with the independent installer.
// Inference verifies the entire SHA-256 digest, including on subsequent runs.
fn model_sizes() {
    let catalog = "../../tools/vision-pack/models.json";
    println!("cargo:rerun-if-changed={catalog}");
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(catalog).unwrap()).unwrap();
    let sizes: Vec<_> = rows
        .iter()
        .map(|r| (r["file"].as_str().unwrap(), r["size"].as_u64().unwrap()))
        .collect();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("model_sizes.rs");
    std::fs::write(out, format!("&{sizes:?}")).unwrap();
}

fn main() {
    model_sizes();
    // Pin the precise, platform-specific release artifact. Never trust an
    // executable or a checksum fetched solely from a download URL.
    println!("cargo:rerun-if-env-changed=CRISP_VISION_ENGINE");
    if let Some(path) = env::var_os("CRISP_VISION_ENGINE") {
        let path = PathBuf::from(path);
        let target = env::var("TARGET").unwrap();
        let suffix = if target.contains("windows") {
            ".exe"
        } else {
            ""
        };
        let name = format!("crisp-vision-pack-{target}{suffix}");
        assert!(
            path.ends_with(&name),
            "unexpected vision engine for {target}"
        );
        println!("cargo:rerun-if-changed={}", path.display());
        let digest = blake3::hash(&std::fs::read(path).expect("missing vision engine"));
        println!("cargo:rustc-env=CRISP_ENGINE_ASSET={name}");
        println!("cargo:rustc-env=CRISP_ENGINE_PIN={digest}");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    println!("cargo:rerun-if-changed=src/apple_translate.swift");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => panic!("unsupported macOS arch {other}"),
    };
    let sdk = Command::new("xcrun")
        .arg("--show-sdk-path")
        .output()
        .unwrap();
    assert!(sdk.status.success());
    let sdk = String::from_utf8(sdk.stdout).unwrap();
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        sdk.trim()
    );
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("apple_translate.o");
    let mut swift = Command::new("xcrun");
    swift.args([
        "swiftc",
        "-parse-as-library",
        "-Osize",
        "-target",
        &format!("{arch}-apple-macosx14.0"),
    ]);
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    for framework in ["Translation", "NaturalLanguage", "_Translation_SwiftUI"] {
        swift.args([
            "-Xfrontend",
            "-disable-autolink-framework",
            "-Xfrontend",
            framework,
        ]);
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,{framework}");
    }
    assert!(
        swift
            .args(["-c", "src/apple_translate.swift", "-o"])
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );

    println!("cargo:rerun-if-changed=src/vision.m");
    println!("cargo:rerun-if-changed=src/http_macos.m");
    cc::Build::new()
        .file("src/vision.m")
        .file("src/http_macos.m")
        .object(object)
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
