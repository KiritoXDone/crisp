//! Explicit, per-user installation. The CLI and Settings call this path only
//! after a user action. The OCR and translation workers never fetch resources.
use crate::{download, pack::StagedHelper};
use std::{
    fs::File,
    io,
    path::Path,
    process::{Command, Stdio},
};

pub const CAN_INSTALL: bool = option_env!("CRISP_ENGINE_PIN").is_some();

fn engine(dir: &Path, cache: Option<&Path>) -> io::Result<StagedHelper> {
    let (Some(asset), Some(pin)) = (
        option_env!("CRISP_ENGINE_ASSET"),
        option_env!("CRISP_ENGINE_PIN"),
    ) else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "build the vision pack with the release script first",
        ));
    };
    let hash = blake3::Hash::from_hex(pin).map_err(io::Error::other)?;
    let stage = |file| StagedHelper::release(file, hash);
    // Prefer the matching, already installed engine, or a local release
    // artifact adjacent to crisp/Crisp.app. Always check the compiled pin.
    let exe = std::env::current_exe()?;
    let mut paths = vec![dir.join("ppocr"), dir.join("bergamot")];
    for path in &mut paths {
        path.push(if cfg!(windows) {
            "engine.exe"
        } else {
            "engine"
        });
    }
    if let Some(root) = cache {
        paths.push(root.join(asset));
    }
    if let Some(parent) = exe.parent() {
        paths.push(parent.join(asset));
    }
    if exe.ends_with("Contents/MacOS/crisp")
        && let Some(root) = exe.ancestors().nth(4)
    {
        paths.push(root.join(asset));
    }
    for path in paths {
        if path
            .symlink_metadata()
            .is_ok_and(|s| s.is_file() && s.len() <= 8 * 1024 * 1024)
            && let Ok(helper) = File::open(path).and_then(stage)
        {
            return Ok(helper);
        }
    }
    if cache.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "matching offline engine missing or invalid",
        ));
    }
    let temp = tempfile::tempdir()?;
    let path = temp.path().join(asset);
    let url = format!(
        "https://github.com/KiritoXDone/crisp/releases/download/v{}/{asset}",
        env!("CARGO_PKG_VERSION")
    );
    download::https(&url, &path, 8 * 1024 * 1024)?;
    stage(File::open(path)?)
}

pub fn install(data: &Path, kind: &str, cache: Option<&Path>) -> io::Result<()> {
    if !matches!(kind, "ocr" | "translate" | "en-zh" | "zh-en") {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let packs = data.join("packs");
    let helper = engine(&packs, cache)?;
    let mut command = Command::new(helper.binary());
    // Pass no clipboard, vault or provider credentials to the installer.
    command
        .env_clear()
        .stdin(Stdio::null())
        .args(["install", kind])
        .arg(data);
    for key in [
        "SystemRoot",
        "TMP",
        "TEMP",
        "TMPDIR",
        "HTTPS_PROXY",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    if let Some(dir) = cache {
        command.arg(dir);
    }
    if !command.status()?.success() {
        return Err(io::Error::other(
            "model setup failed, check download, disk space and file integrity",
        ));
    }
    Ok(())
}

/// Settings/status must not report a pack with missing resources as usable.
/// Avoid reading hundreds of MiB of weights just to display a status.
pub(crate) fn check_files(root: &Path, prefix: &str) -> io::Result<()> {
    const FILES: &[(&str, u64)] = include!(concat!(env!("OUT_DIR"), "/model_sizes.rs"));
    for &(name, size) in FILES {
        if name.starts_with(prefix) {
            check_size(&root.join(name), size)?;
        }
    }
    Ok(())
}

fn check_size(path: &Path, size: u64) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

// Older releases installed a standalone MarianMT engine with its own pinned
// weights. Only read these packs. Never fetch, overwrite or migrate them.
pub(crate) fn check_legacy(root: &Path, direction: &str) -> io::Result<()> {
    let (source, vocab) = match direction {
        "en-zh" => (806_435, 1_747_795),
        "zh-en" => (804_677, 1_747_906),
        _ => return Err(io::ErrorKind::Unsupported.into()),
    };
    let root = root.join(direction);
    check_size(&root.join("decoder_model_quantized.onnx"), 59_842_102)?;
    check_size(&root.join("encoder_model_quantized.onnx"), 52_899_742)?;
    check_size(&root.join("source.spm"), source)?;
    check_size(&root.join("vocab.json"), vocab)
}
