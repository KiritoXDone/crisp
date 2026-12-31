//! A separate, disposable CPU engine. The no-arguments inference path can
//! only read pinned local models. Only an explicit install can use HTTPS.
#![forbid(unsafe_code)]

mod install;
mod ocr;
mod translate;

use serde::Deserialize;
use std::{
    env,
    io::{self, Read},
    path::PathBuf,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Ocr {
        op: String,
        image_path: PathBuf,
        width: u32,
        height: u32,
        stride: u32,
        format: String,
        models_dir: PathBuf,
    },
    Translate {
        source: String,
        target: String,
        text: translate::Input,
        models_dir: PathBuf,
    },
}

fn infer() -> Result<()> {
    let mut data = Vec::new();
    io::stdin().take(1_048_577).read_to_end(&mut data)?;
    if data.len() > 1_048_576 {
        return Err("request too large".into());
    }
    let reply = match serde_json::from_slice(&data)? {
        Request::Ocr {
            op,
            image_path,
            width,
            height,
            stride,
            format,
            models_dir,
        } if op == "ocr" && format == "bgra8" && width.checked_mul(4) == Some(stride) => {
            let spans = ocr::read(&models_dir, &image_path, width, height)?;
            serde_json::json!({"spans":spans})
        }
        Request::Translate {
            source,
            target,
            text,
            models_dir,
        } => {
            let translated = translate::run(&models_dir, &source, &target, text)?;
            serde_json::json!({"translated":translated})
        }
        _ => return Err("unsupported vision request".into()),
    };
    serde_json::to_writer(io::stdout().lock(), &reply)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => infer(),
        [install, kind, root, rest @ ..] if install == "install" && rest.len() <= 1 => {
            install::run(
                kind.to_str().ok_or("expected ocr or translate")?,
                root.as_ref(),
                rest.first().map(AsRef::as_ref),
            )
        }
        _ => Err(
            "usage: crisp-vision-pack install ocr|translate|en-zh|zh-en DATA_DIRECTORY [MODEL_CACHE]".into(),
        ),
    }
}
