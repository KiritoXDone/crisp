//! Only paths and options cross the control socket. Files are published once
//! the stream has finished, without replacing a pre-existing user file.
use crate::image::Image;
use crisp_core::{ColorSpaceRef, PixelFormat, RectI32};
use crisp_document::{
    self as doc, Align, BeautifyPreset as Preset, CollageLayout as Layout, CollageOptions,
    SplitMode,
};
use crisp_ipc::{BatchScaleDto, Message, OverlayResultDto, PdfPageSizeDto};
use std::{io, path::Path};

fn options(layout: &str) -> io::Result<CollageOptions> {
    let mut fields = layout.split(';');
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let mut opts = CollageOptions {
        layout: match fields.next().unwrap_or_default() {
            "horizontal" | "h" => Layout::HorizontalStrip {
                align: Align::Center,
            },
            "vertical" | "v" => Layout::VerticalStrip {
                align: Align::Center,
            },
            "grid" => Layout::Grid {
                columns: 2,
                uniform_cell: true,
            },
            "bento" => Layout::BentoHeroLeft,
            _ => return Err(invalid()),
        },
        ..Default::default()
    };
    for field in fields {
        let (key, value) = field.split_once('=').ok_or_else(invalid)?;
        let number = || value.parse().map_err(io::Error::other);
        match key {
            "gap" => opts.gap = number()?,
            "radius" => opts.corner_radius = number()?,
            "padding" => opts.padding = number()?,
            "backdrop" => {
                opts.backdrop = match value {
                    "Transparent" => Default::default(),
                    "Sunset" => Preset::Sunset.backdrop(),
                    "Ocean" => Preset::Ocean.backdrop(),
                    "Slate" => Preset::Slate.backdrop(),
                    "Emerald" => Preset::Emerald.backdrop(),
                    "CleanLight" => Preset::CleanLight.backdrop(),
                    "CleanDark" => Preset::CleanDark.backdrop(),
                    _ => return Err(invalid()),
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(opts)
}

fn decode(path: &str, budget: &mut usize) -> io::Result<doc::Image> {
    let mut image = Image::open(Path::new(path))?;
    *budget = budget
        .checked_sub(image.pixels.len())
        .ok_or(io::ErrorKind::InvalidInput)?;
    for pixel in image.pixels.as_chunks_mut::<4>().0 {
        let a = u16::from(pixel[3]);
        for c in &mut pixel[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    let bounds = RectI32 {
        origin: Default::default(),
        size: image.size,
    };
    let input = doc::Snapshot::new(
        bounds,
        image.size.width as usize * 4,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        1,
        &image.pixels,
    )
    .map_err(io::Error::other)?;
    let document = doc::AnnotationDocument::new(bounds).map_err(io::Error::other)?;
    doc::render_frame(&document, input, doc::Quality::Full).map_err(io::Error::other)
}

fn publish(
    output: &str,
    write: impl FnOnce(&mut std::fs::File) -> Result<(), doc::Error>,
) -> io::Result<()> {
    let parent = Path::new(output)
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?;
    if !parent.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    write(tmp.as_file_mut()).map_err(io::Error::other)?;
    tmp.persist_noclobber(output).map_err(|e| e.error)?;
    Ok(())
}

fn numbered_pngs(
    root: &Path,
    prefix: &str,
    count: usize,
    write: impl FnOnce(&dyn Fn(usize) -> io::Result<std::fs::File>) -> io::Result<()>,
) -> io::Result<()> {
    use crisp_ipc::local_file::{identity, open_directory};
    let mut dir = std::fs::DirBuilder::new();
    let staging = tempfile::Builder::new();
    #[cfg(unix)]
    let mut staging = staging;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        dir.mode(0o700);
        staging.permissions(std::fs::Permissions::from_mode(0o700));
    }
    dir.recursive(true).create(root)?;
    let destination = open_directory(root)?;
    let stage = staging.tempdir_in(root)?;
    let staged = open_directory(stage.path())?;
    let validate = || -> io::Result<()> {
        if identity(&destination)? != identity(&open_directory(root)?)?
            || identity(&staged)? != identity(&open_directory(stage.path())?)?
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    };
    validate()?;
    let name = |i: usize| format!("{prefix}-{:04}.png", i + 1);
    for i in 0..count {
        match root.join(name(i)).symlink_metadata() {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    write(&|i| {
        #[cfg(unix)]
        {
            crisp_ipc::local_file::create_private_at(&staged, &name(i))
        }
        #[cfg(windows)]
        {
            validate()?;
            std::fs::File::create_new(stage.path().join(name(i)))
        }
    })?;
    for i in 0..count {
        validate()?;
        #[cfg(unix)]
        crisp_ipc::local_file::publish_at(&staged, &destination, &name(i))?;
        #[cfg(windows)]
        std::fs::hard_link(stage.path().join(name(i)), root.join(name(i)))?;
    }
    Ok(())
}

pub fn export(message: &Message) -> io::Result<Message> {
    const BUDGET: usize = 128 << 20;
    let mut budget = BUDGET;
    let (saved, message) = match message {
        Message::ExportBatchPngs {
            inputs,
            output_dir,
            scale,
        } => {
            let scale = match *scale {
                BatchScaleDto::Original => doc::BatchScale::Original,
                BatchScaleDto::Percent(n) => doc::BatchScale::Percent(n),
                BatchScaleDto::MaxDimension(n) => doc::BatchScale::MaxDimension(n),
            };
            numbered_pngs(Path::new(output_dir), "batch", inputs.len(), |open| {
                // Keep just one input and its resized mapping live at a time.
                for (i, path) in inputs.iter().enumerate() {
                    let mut remaining = BUDGET;
                    let image = decode(path, &mut remaining)?;
                    doc::export_batch_pngs(&[&image], scale, |_| open(i))
                        .map_err(io::Error::other)?;
                }
                Ok(())
            })?;
            (output_dir, format!("Saved {} PNGs", inputs.len()))
        }
        Message::ExportPdfRequest {
            inputs,
            output,
            page_size,
            split_tall_height,
        } => {
            if split_tall_height.is_some() && inputs.len() != 1 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let options = doc::PdfOptions {
                page_size: match page_size {
                    PdfPageSizeDto::FitImage => doc::PdfPageSize::FitImage,
                    PdfPageSizeDto::A4 => doc::PdfPageSize::A4,
                    PdfPageSizeDto::Letter => doc::PdfPageSize::Letter,
                },
                ..Default::default()
            };
            let images = inputs
                .iter()
                .map(|path| decode(path, &mut budget))
                .collect::<io::Result<Vec<_>>>()?;
            publish(output, |file| match *split_tall_height {
                Some(height) => doc::export_split_pdf(
                    &images[0],
                    SplitMode::FixedTileHeight { height, overlap: 0 },
                    options,
                    file,
                ),
                None => doc::export_pdf(&images.iter().collect::<Vec<_>>(), options, file),
            })?;
            (output, format!("Saved {output}"))
        }
        Message::CollageExport {
            paths,
            layout,
            output,
        } => {
            let opts = options(layout)?;
            let images = paths
                .iter()
                .map(|path| decode(path, &mut budget))
                .collect::<io::Result<Vec<_>>>()?;
            let result = doc::compose_collage(&images.iter().collect::<Vec<_>>(), &opts)
                .map_err(io::Error::other)?;
            publish(output, |file| result.write_png(file))?;
            (output, format!("Saved {output}"))
        }
        Message::SplitImageRequest {
            input,
            vertical,
            slices,
            output_dir,
        } => {
            let image = decode(input, &mut budget)?;
            let mode = if *vertical {
                SplitMode::EqualVertical((*slices).into())
            } else {
                SplitMode::EqualHorizontal((*slices).into())
            };
            let count = usize::from(*slices);
            numbered_pngs(Path::new(output_dir), "slice", count, |open| {
                doc::write_split_pngs(&image, mode, open).map_err(io::Error::other)?;
                Ok(())
            })?;
            (output_dir, format!("Saved {count} slices"))
        }
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    Ok(Message::OverlayResult(OverlayResultDto {
        event_id: None,
        saved_path: Some(saved.clone()),
        pasted_path: None,
        message,
    }))
}

#[cfg(all(test, unix))]
#[test]
fn numbered_output_is_private_and_rejects_directory_links() -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, symlink};
    let root = tempfile::tempdir()?;
    let out = root.path().join("output");
    numbered_pngs(&out, "batch", 1, |open| {
        let stage = std::fs::read_dir(&out)?.next().unwrap()?;
        assert_eq!(stage.metadata()?.mode() & 0o777, 0o700);
        open(0)?;
        Ok(())
    })?;
    assert_eq!(
        std::fs::metadata(out.join("batch-0001.png"))?.mode() & 0o777,
        0o600
    );
    let alias = root.path().join("link");
    symlink(&out, &alias)?;
    assert!(numbered_pngs(&alias, "test", 1, |_| unreachable!()).is_err());
    Ok(())
}
