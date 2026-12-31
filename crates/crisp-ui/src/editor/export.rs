use super::*;
use crisp_ipc::{Message, SnapshotLayoutDto};
use std::fs::File;

/// The host keeps this directory alive until OverlayResult, even when the
/// last panel closes earlier. Send only the DTO over the private channel.
pub struct PreparedCommit {
    pub dto: OverlayCommitDto,
    decoration: SnapshotLayoutDto,
    _directory: tempfile::TempDir,
}

impl PreparedCommit {
    pub(crate) fn message(&self, pin: bool) -> Message {
        let commit = self.dto.clone();
        let decoration = self.decoration;
        if pin || decoration.padded || decoration.aspect != doc::AspectPreset::Auto {
            Message::SnapshotCommit { commit, decoration }
        } else {
            Message::OverlayCommit(commit)
        }
    }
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
            doc.apply(Command::Add {
                bounds: layer.bounds,
                primitive: layer.primitive.clone(),
                style: layer.style,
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
        // Freeze the geometry with the exact scene handed to the encoder.
        // A watermark alone does not change the dimensions.
        let spec = self.beautify.spec();
        let decoration = SnapshotLayoutDto {
            generation: d.generation,
            padded: spec.padding != 0,
            aspect: spec.aspect,
        };
        let prepared = PreparedCommit {
            dto: OverlayCommitDto {
                display_id: d.id,
                crop,
                action,
                sanitized_png_path: Some(path),
                annotation_summary: None,
            },
            decoration,
            _directory: directory,
        };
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
    let source = Snapshot::new(
        doc.canvas(),
        d.stride as usize,
        d.format,
        d.color_space,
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
