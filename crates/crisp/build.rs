#![forbid(unsafe_code)]

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    // Native linker arguments from a dependency's build script do not
    // propagate to the final executable.
    if cfg!(feature = "vision") && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
        for framework in ["Translation", "NaturalLanguage", "_Translation_SwiftUI"] {
            println!("cargo:rustc-link-arg=-Wl,-weak_framework,{framework}");
        }
    }

    if cfg!(target_os = "windows") && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_icon();
    }
}

fn embed_windows_icon() {
    for key in ["PATH", "WindowsSdkDir", "ProgramFiles(x86)"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let Some(rc) = find_rc() else {
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            panic!("Install the Windows SDK with the resource compiler (rc.exe)");
        }
        return;
    };
    let win_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../release/windows");
    let rc_file = win_dir.join("crisp.rc");
    let ico_file = win_dir.join("crisp.ico");
    println!("cargo:rerun-if-changed={}", rc_file.display());
    println!("cargo:rerun-if-changed={}", ico_file.display());
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("crisp.res");
    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg("/i")
        .arg(&win_dir)
        .arg(&rc_file)
        .status()
        .expect("failed to run rc.exe");
    assert!(
        status.success(),
        "rc.exe failed to compile crisp.rc: {status}"
    );
    println!("cargo:rustc-link-arg-bin=crisp={}", resource.display());
}

fn find_rc() -> Option<PathBuf> {
    if let Some(path) = env::var_os("PATH")
        && let Some(rc) = env::split_paths(&path)
            .map(|dir| dir.join("rc.exe"))
            .find(|file| file.is_file())
    {
        return Some(rc);
    }

    // Outside a developer shell, prefer the selected SDK and compare kit versions numerically.
    let host_arches: &[&str] = if cfg!(target_arch = "aarch64") {
        &["arm64", "x64", "x86"]
    } else {
        &["x64", "arm64", "x86"]
    };
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from);
    let kits =
        env::var_os("ProgramFiles(x86)").map(|dir| PathBuf::from(dir).join("Windows Kits/10"));
    [sdk, kits].into_iter().flatten().find_map(|root| {
        let bin = root.join("bin");
        fs::read_dir(&bin)
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let version = entry
                    .file_name()
                    .to_str()?
                    .strip_prefix("10.")?
                    .split('.')
                    .map(str::parse::<u32>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                let rc = host_arches
                    .iter()
                    .map(|arch| entry.path().join(arch).join("rc.exe"))
                    .find(|file| file.is_file())?;
                Some((version, rc))
            })
            .max()
            .map(|(_, rc)| rc)
            .or_else(|| {
                host_arches
                    .iter()
                    .map(|arch| bin.join(arch).join("rc.exe"))
                    .find(|file| file.is_file())
            })
    })
}
