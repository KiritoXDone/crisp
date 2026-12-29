use super::absolute;
use crisp_ipc::{BatchScaleDto, Message, PdfPageSizeDto};
use std::io;

fn inputs(paths: &[&str]) -> io::Result<Vec<String>> {
    if paths.is_empty() || paths.iter().any(|path| path.starts_with("--")) {
        return Err(io::Error::other("expected PNG inputs after export options"));
    }
    paths.iter().map(|p| absolute(p)).collect()
}

pub fn pdf(output: &str, mut args: &[&str]) -> io::Result<Message> {
    let mut page_size = None;
    let mut split_tall_height = None;
    loop {
        match args {
            ["--page", size, rest @ ..] if page_size.is_none() => {
                page_size = Some(match *size {
                    "fit" => PdfPageSizeDto::FitImage,
                    "a4" => PdfPageSizeDto::A4,
                    "letter" => PdfPageSizeDto::Letter,
                    _ => return Err(io::Error::other("expected --page fit|a4|letter")),
                });
                args = rest;
            }
            ["--split-height", n, rest @ ..] if split_tall_height.is_none() => {
                split_tall_height = Some(n.parse().map_err(io::Error::other)?);
                args = rest;
            }
            _ => break,
        }
    }
    if split_tall_height.is_some() && args.len() != 1 {
        return Err(io::Error::other("--split-height requires a single PNG"));
    }
    Ok(Message::ExportPdfRequest {
        output: absolute(output)?,
        inputs: inputs(args)?,
        page_size: page_size.unwrap_or(PdfPageSizeDto::FitImage),
        split_tall_height,
    })
}

pub fn batch(dir: &str, args: &[&str]) -> io::Result<Message> {
    let (scale, paths) = match args {
        ["--scale-percent", n, rest @ ..] => (
            BatchScaleDto::Percent(n.parse().map_err(io::Error::other)?),
            rest,
        ),
        ["--max-dim", n, rest @ ..] => (
            BatchScaleDto::MaxDimension(n.parse().map_err(io::Error::other)?),
            rest,
        ),
        _ => (BatchScaleDto::Original, args),
    };
    Ok(Message::ExportBatchPngs {
        output_dir: absolute(dir)?,
        inputs: inputs(paths)?,
        scale,
    })
}
