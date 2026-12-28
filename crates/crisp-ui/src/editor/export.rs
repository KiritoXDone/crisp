use super::*;
use std::fs::File;

/// The host keeps this directory alive until OverlayResult, even when the
/// last panel closes earlier. Send only the DTO over the private channel.
pub struct PreparedCommit {
    pub dto: OverlayCommitDto,
    _directory: tempfile::TempDir,
}

impl EditorOverlay {
    pub fn export(&self, action: CaptureCommitAction) -> io::Result<PreparedCommit> {
        let (prepared, write) = self.prepare_export(action)?;
        write()?;
        Ok(prepared)
    }

    /// Copy vector commands, never the undo log. The UI owns the directory
    /// during encoding, so cancellation and pressure eviction clean it up.
    pub(crate) fn prepare_export(
        &self,
        action: CaptureCommitAction,
    ) -> io::Result<(
        PreparedCommit,
        impl FnOnce() -> io::Result<()> + Send + 'static + use<>,
    )> {
        if self.gesture.is_some() || self.text.at.is_some() {
            return Err(io::Error::other("finish the current edit before exporting"));
        }
        let crop = self.selection().unwrap_or(self.document.canvas());
        let mut doc = AnnotationDocument::new(self.document.canvas()).map_err(io::Error::other)?;
        let d = self.descriptor();
        for layer in self.document.layers() {
            let mut style = layer.style;
            if d.color_space == ColorSpaceRef::DisplayP3 {
                let [b, g, r, a] = style.color;
                let [r, g, b] = color::srgb([r, g, b]);
                style.color = [b, g, r, a];
            }
            doc.apply(Command::Add {
                bounds: layer.bounds,
                primitive: layer.primitive.clone(),
                style,
            })
            .map_err(io::Error::other)?;
        }
        doc.apply(Command::Crop(crop)).map_err(io::Error::other)?;

        #[cfg(unix)]
        let source = self.source.clone();
        // Windows ReadOnlySnapshot owns a thread-confined native section view.
        // Stage into anonymous pages before handing the job to the encoder.
        #[cfg(windows)]
        let source = {
            let mut map = memmap2::MmapMut::map_anon(d.validate()?)?;
            map.copy_from_slice(self.source.bytes());
            map
        };

        let mut builder = tempfile::Builder::new();
        builder.prefix("crisp-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let directory = match std::env::var_os("CRISP_EXPORT_ROOT") {
            Some(root) => builder.tempdir_in(root)?,
            None => builder.tempdir()?,
        };
        let (file, path) = tempfile::Builder::new()
            .suffix(".png")
            .tempfile_in(directory.path())?
            .keep()
            .map_err(|e| e.error)?;
        let path = path
            .into_os_string()
            .into_string()
            .map_err(|_| io::Error::other("non-UTF8 temporary path"))?;
        let prepared = PreparedCommit {
            dto: OverlayCommitDto {
                display_id: d.id,
                crop,
                action,
                sanitized_png_path: Some(path),
                annotation_summary: None,
            },
            _directory: directory,
        };
        let spec = self.beautify.spec();
        Ok((prepared, move || {
            #[cfg(unix)]
            let bytes = source.bytes();
            #[cfg(windows)]
            let bytes = &source[..];
            write_png(file, &doc, d, bytes, &spec)
        }))
    }
}

fn write_png(
    file: File,
    doc: &AnnotationDocument,
    d: SnapshotDesc,
    bytes: &[u8],
    spec: &doc::BeautifySpec,
) -> io::Result<()> {
    let mut converted;
    let bytes = if d.color_space == ColorSpaceRef::DisplayP3 {
        converted = memmap2::MmapMut::map_anon(bytes.len())?;
        for (out, &[b, g, r, a]) in converted
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(bytes.as_chunks::<4>().0)
        {
            let [r, g, b] = color::srgb([r, g, b]);
            *out = [b, g, r, a];
        }
        &converted[..]
    } else {
        bytes
    };
    let source = Snapshot::new(
        doc.canvas(),
        d.stride as usize,
        d.format,
        ColorSpaceRef::Srgb,
        d.generation.0,
        bytes,
    )
    .map_err(io::Error::other)?;
    let export = export_secure_beautified(
        doc,
        ExportInput {
            source,
            ocr: &[],
            metadata: None,
        },
        spec,
    )
    .map_err(io::Error::other)?;
    export.write_png(file).map_err(io::Error::other)
}
