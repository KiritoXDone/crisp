//! Only paths and options cross the control socket. Files are published once
//! the stream has finished, without replacing a pre-existing user file.
use crate::image::Image;
use crisp_core::{ColorSpaceRef, PixelFormat, RectI32};
use crisp_document::{
    self as doc, Align, BeautifyPreset as Preset, CollageLayout as Layout, CollageOptions,
    SplitMode,
};
use crisp_ipc::{Message, OverlayResultDto};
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

pub fn export(message: &Message) -> io::Result<Message> {
    let mut budget = 128 << 20;
    let (saved, message) = match message {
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
            let mut tmp = tempfile::NamedTempFile::new_in(
                Path::new(output)
                    .parent()
                    .ok_or(io::ErrorKind::InvalidInput)?,
            )?;
            result.write_png(&mut tmp).map_err(io::Error::other)?;
            tmp.persist_noclobber(output).map_err(|e| e.error)?;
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
            let root = Path::new(output_dir);
            std::fs::create_dir_all(root)?;
            let stage = tempfile::tempdir_in(root)?;
            let name = |index: usize| format!("slice-{:04}.png", index + 1);
            for i in 0..usize::from(*slices) {
                if root.join(name(i)).try_exists()? {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
            }
            let count = doc::write_split_pngs(&image, mode, |i| {
                std::fs::File::create_new(stage.path().join(name(i)))
            })
            .map_err(io::Error::other)?;
            for i in 0..count {
                std::fs::hard_link(stage.path().join(name(i)), root.join(name(i)))?;
            }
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
