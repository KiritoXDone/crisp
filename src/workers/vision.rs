use crisp_core::{PixelFormat, SessionId};
use crisp_ipc::{
    self as ipc, ErrorCode, Frame, Message, ReadOnlySnapshot, VisionJobKind as Job,
    VisionResponseDto,
};
use crisp_vision::{self as vision, BgraImageRef};
use std::{io, process, time::Duration};

fn analyze(
    job_id: u64,
    kind: Job,
    languages: &[String],
    image: BgraImageRef<'_>,
) -> io::Result<VisionResponseDto> {
    let mut result = VisionResponseDto {
        job_id,
        spans: vec![],
        qrs: vec![],
        pii_boxes: vec![],
        markdown_table: None,
    };
    if kind != Job::Barcodes {
        let hints: Vec<_> = languages.iter().map(String::as_str).collect();
        let spans = vision::recognize_text(image, &hints)?;
        if matches!(kind, Job::Full | Job::TableToMarkdown) {
            result.markdown_table = vision::extract_table(&spans).map(|table| table.to_markdown());
        }
        if matches!(kind, Job::Full | Job::OcrAndPii) {
            result.pii_boxes = vision::detect_pii(&spans)
                .into_iter()
                .map(|p| ipc::PiiBoxDto {
                    kind: format!("{:?}", p.kind),
                    preserved_label: p.preserved_label,
                    x: p.x,
                    y: p.y,
                    w: p.w,
                    h: p.h,
                })
                .collect();
        }
        result.spans = spans
            .into_iter()
            .map(|s| ipc::OcrHighlightDto {
                text: s.text,
                x: s.x,
                y: s.y,
                w: s.w,
                h: s.h,
                confidence: s.confidence,
            })
            .collect();
    }
    if matches!(kind, Job::Full | Job::Barcodes) {
        result.qrs = vision::detect_barcodes(image)?
            .into_iter()
            .map(|q| ipc::QrDto {
                summary: match q.parsed {
                    vision::QrContent::Wifi { ssid, .. } => format!("Wi-Fi {ssid}"),
                    _ => q.raw.chars().take(160).collect(),
                },
                raw: q.raw,
                kind: format!("{:?}", q.kind),
                x: q.x,
                y: q.y,
                w: q.w,
                h: q.h,
            })
            .collect();
    }
    Ok(result)
}

pub fn run(args: &[&str]) -> io::Result<()> {
    let override_ms = match args {
        [] => None,
        ["--idle-ms", n] => Some(*n),
        _ => return Err(io::Error::other("expected --idle-ms N")),
    };
    let fallback = crate::config(override_ms)?.warm_idle;
    let mut channel = match ipc::inherited() {
        Ok(channel) => channel,
        // A direct worker invocation has no job source. Preserve the lifecycle probe.
        Err(_) if std::env::var_os("CRISP_AGENT_PID").is_none() => {
            std::thread::sleep(fallback);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    Frame {
        request_id: 0,
        session_id: SessionId(0),
        message: Message::Hello(process::id()),
    }
    .write(&mut channel)?;
    let Frame {
        request_id: 0,
        session_id,
        message: Message::Negotiated(ms),
    } = Frame::read(&mut channel)?
    else {
        return Err(io::Error::other("expected negotiation"));
    };
    if session_id.0 == 0 || ms == 0 {
        return Err(io::Error::other("invalid negotiation"));
    }
    let ttl = if override_ms.is_some() {
        fallback
    } else {
        Duration::from_millis(ms.into())
    };
    let mut generations = ipc::Generations::default();
    loop {
        ipc::set_timeout(&channel, Some(ttl))?;
        let request = match Frame::read(&mut channel) {
            Ok(f) if f.session_id == session_id => f,
            Ok(_) => return Err(io::Error::other("wrong session")),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let (job_id, kind, languages) = match &request.message {
            Message::VisionRequest {
                job_id,
                kind,
                languages,
            } if *job_id != 0 && request.request_id != 0 => (*job_id, *kind, languages),
            Message::MemoryPressure | Message::Shutdown => return Ok(()),
            Message::VisionCancel(_) => continue,
            _ => return Err(io::Error::other("expected vision job")),
        };
        ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
        let ready = Frame::read(&mut channel)?;
        if ready.session_id != session_id || ready.request_id != request.request_id {
            return Err(io::Error::other("wrong snapshot request"));
        }
        let Message::SnapshotReady(desc) = ready.message else {
            return Err(io::Error::other("expected snapshot"));
        };
        generations.accept(&desc)?;
        let mapping = ReadOnlySnapshot::receive(&channel, &desc)?;
        request
            .reply(Message::SnapshotMapped(desc.key()))
            .write(&mut channel)?;
        let reply = if desc.format == PixelFormat::Bgra8 {
            BgraImageRef::new(desc.width, desc.height, desc.stride, mapping.pixels())
                .and_then(|image| analyze(job_id, kind, languages, image))
        } else {
            Err(io::ErrorKind::Unsupported.into())
        };
        drop(mapping);
        let result = match reply {
            Ok(dto) => Message::VisionResponse(dto),
            Err(e) => Message::VisionError {
                job_id,
                code: if e.kind() == io::ErrorKind::Unsupported {
                    ErrorCode::Unsupported
                } else {
                    ErrorCode::CaptureFailed
                },
            },
        };
        if let Err(e) = request.reply(result).write(&mut channel) {
            if e.kind() != io::ErrorKind::InvalidData {
                return Err(e);
            }
            request
                .reply(Message::VisionError {
                    job_id,
                    code: ErrorCode::CaptureFailed,
                })
                .write(&mut channel)?;
        }
        request
            .reply(Message::SnapshotReleased(desc.key()))
            .write(&mut channel)?;
    }
}
