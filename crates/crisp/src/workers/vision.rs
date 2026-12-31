use crisp_core::PixelFormat;
use crisp_ipc::{
    self as ipc, ErrorCode, Frame, Message, ReadOnlySnapshot, VisionJobKind as Job,
    VisionResponseDto,
};
use crisp_vision::{self as vision, BgraImageRef};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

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
    if matches!(kind, Job::Full | Job::Barcodes | Job::Qr) {
        let qrs = if kind == Job::Qr {
            vision::detect_qr(image)?
        } else {
            match vision::detect_barcodes(image) {
                Ok(codes) => codes,
                Err(e) if kind == Job::Full => {
                    eprintln!("optional barcode decoder unavailable ({:?})", e.kind());
                    vec![]
                }
                Err(e) => return Err(e),
            }
        };
        result.qrs = qrs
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
    if !matches!(kind, Job::Barcodes | Job::Qr) {
        let hints: Vec<_> = languages.iter().map(String::as_str).collect();
        let spans = match vision::recognize_text(image, &hints) {
            Ok(spans) => spans,
            // An absent or failed OCR service must not hide a successful scan.
            Err(e) if !result.qrs.is_empty() => {
                eprintln!("returning codes without text ({:?})", e.kind());
                return Ok(result);
            }
            Err(e) => return Err(e),
        };
        if matches!(kind, Job::Full | Job::TableToMarkdown) {
            result.markdown_table = vision::extract_table(&spans).map(|table| table.to_markdown());
        }
        if matches!(kind, Job::Full | Job::OcrAndPii | Job::PiiOnly) {
            result.pii_boxes = vision::detect_pii(&spans)
                .into_iter()
                .map(|p| ipc::PiiBoxDto {
                    kind: format!("{:?}", p.kind),
                    preserved_label: if kind == Job::PiiOnly {
                        None
                    } else {
                        p.preserved_label
                    },
                    x: p.x,
                    y: p.y,
                    w: p.w,
                    h: p.h,
                })
                .collect();
        }
        if kind == Job::PiiOnly {
            return Ok(result);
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
    Ok(result)
}

fn translation_dir() -> io::Result<PathBuf> {
    std::env::var_os("CRISP_DATA_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("missing worker data directory"))
}

fn configure(dir: &Path, options: &ipc::TranslationSettingsDto) -> io::Result<Message> {
    let mut config = if options.reset {
        vision::TranslationConfig::default()
    } else {
        vision::TranslationConfig::read(dir)?
    };
    if let Some(name) = &options.provider {
        config.select(name.parse()?);
    }
    if let Some(endpoint) = &options.endpoint {
        if endpoint.is_empty() {
            if config.endpoint.take().is_some() {
                config.api_key_env = None;
                config.api_key_file = None;
            }
        } else {
            config.set_endpoint(endpoint.clone());
        }
    }
    if let Some(model) = &options.model {
        config.model = (!model.is_empty()).then(|| model.clone());
    }
    if let Some(pack) = &options.pack_dir {
        config.pack_dir = (!pack.is_empty()).then(|| pack.into());
    }
    if options.api_key_env.is_some() || options.api_key_file.is_some() {
        config.api_key_env = options.api_key_env.clone().filter(|s| !s.is_empty());
        config.api_key_file = options
            .api_key_file
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
    }
    config.save(dir)?;
    Ok(Message::TranslationInfo(serde_json::to_string(&config)?))
}

fn translate_document(
    spans: &[vision::OcrSpan],
    provider: &dyn vision::TranslationProvider,
    target: &str,
) -> io::Result<vision::SideBySideTranslation> {
    // A provider can expand each tiny paragraph up to the HTTP/pack limit.
    // Stop before accumulating a document that cannot fit the IPC reply.
    let mut remaining = ipc::MAX_TEXT_BYTES;
    let mut blocks = Vec::new();
    let oversized = || io::Error::other("translation exceeds the IPC text limit");
    let input = vision::segment_paragraphs(spans);
    if input
        .iter()
        .any(|block| block.text.len() > ipc::MAX_PREVIEW_BYTES)
    {
        return Err(oversized());
    }
    vision::translate::translate_into(&input, provider, None, target, |result| {
        if result.translated.len() > ipc::MAX_PREVIEW_BYTES {
            return Err(oversized());
        }
        remaining = remaining
            .checked_sub(result.translated.len())
            .ok_or_else(oversized)?;
        blocks.push(result);
        Ok(())
    })?;
    Ok(vision::SideBySideTranslation { blocks })
}

fn text_job(message: &Message) -> io::Result<Message> {
    let spans = match message {
        Message::TranslationStatus => {
            let dir = translation_dir()?;
            let status = vision::TranslationConfig::settings_status(&dir)?;
            return Ok(Message::TranslationInfo(status.to_string()));
        }
        Message::TranslationModelsRequest(input) => {
            let (ids, truncated) = vision::TranslationConfig::models(
                &translation_dir()?,
                &input.provider,
                &input.endpoint,
                input.key.as_deref(),
                input.use_saved_key,
            )?;
            return Ok(Message::TranslationModels(ipc::TranslationModelsDto {
                ids,
                truncated,
            }));
        }
        Message::TranslationKey(input) => {
            let config = vision::TranslationConfig::store_api_key(
                &translation_dir()?,
                input.provider.parse()?,
                &input.endpoint,
                input.model.as_deref(),
                &input.key,
            )?;
            return Ok(Message::TranslationInfo(serde_json::to_string(&config)?));
        }
        Message::TranslationConfig(options) => return configure(&translation_dir()?, options),
        Message::TranslateRequest {
            spans,
            target_lang,
            side_by_side,
        } if vision::TranslationConfig::needs_choice(&translation_dir()?)? => {
            return Ok(Message::TranslationChoiceRequired(
                ipc::TranslationInputDto {
                    spans: spans.clone(),
                    target_lang: target_lang.clone(),
                    side_by_side: *side_by_side,
                },
            ));
        }
        Message::TranslateFirst { input, .. } => &input.spans,
        Message::TranslateWithProvider { spans, .. }
        | Message::TranslateRequest { spans, .. }
        | Message::MathRequest { spans }
        | Message::MathSvgRequest(spans) => spans,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let original = spans;
    let spans: Vec<_> = spans
        .iter()
        .map(|s| vision::OcrSpan {
            text: s.text.clone(),
            x: s.x,
            y: s.y,
            w: s.w,
            h: s.h,
            confidence: s.confidence,
        })
        .collect();
    if let Message::TranslateRequest {
        target_lang,
        side_by_side,
        ..
    }
    | Message::TranslateWithProvider {
        target_lang,
        side_by_side,
        ..
    }
    | Message::TranslateFirst {
        input:
            ipc::TranslationInputDto {
                target_lang,
                side_by_side,
                ..
            },
        ..
    } = message
    {
        let dir = translation_dir()?;
        let mut config = if let Message::TranslateFirst { choice, .. } = message {
            let provider = match choice {
                ipc::FirstTranslationChoice::Offline => vision::ProviderKind::Auto,
                ipc::FirstTranslationChoice::Bilibili => vision::ProviderKind::Bilibili,
            };
            vision::TranslationConfig::choose_first(&dir, provider)?
        } else {
            vision::TranslationConfig::load(&dir)?
        };
        if let Message::TranslateWithProvider { provider, .. } = message {
            config.select(provider.parse()?);
        }
        let provider = config.resolve(&dir)?;
        let document = match translate_document(&spans, provider.as_ref(), target_lang) {
            Err(e)
                if e.get_ref()
                    .is_some_and(|cause| cause.is::<vision::MissingTranslationPack>()) =>
            {
                return Ok(Message::TranslationPackRequired(ipc::TranslationInputDto {
                    spans: original.clone(),
                    target_lang: target_lang.clone(),
                    side_by_side: *side_by_side,
                }));
            }
            result => result?,
        };
        let markdown = if *side_by_side {
            document.to_markdown()
        } else {
            document
                .blocks
                .iter()
                .map(|b| b.translated.as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let blocks = document
            .blocks
            .into_iter()
            .map(|b| ipc::TranslatedBlockDto {
                source: b.original,
                translated: b.translated,
                x: b.x,
                y: b.y,
                w: b.w,
                h: b.h,
            })
            .collect();
        return Ok(Message::TranslateResponse { blocks, markdown });
    }
    let expressions = vision::extract_math(&spans)
        .into_iter()
        .map(|e| ipc::MathExprDto {
            latex: e.latex,
            x: e.x,
            y: e.y,
            w: e.w,
            h: e.h,
        });
    if matches!(message, Message::MathSvgRequest(_)) {
        let mut remaining = ipc::MAX_FRAME;
        let mut result = Vec::new();
        for expr in expressions {
            let svg = vision::render_latex_svg(&expr.latex);
            remaining = remaining
                .checked_sub(svg.len() + expr.latex.len() + 40)
                .ok_or(io::ErrorKind::InvalidData)?;
            result.push((expr, svg));
        }
        Ok(Message::MathSvgResponse(result))
    } else {
        Ok(Message::MathResponse {
            expressions: expressions.collect(),
        })
    }
}

pub fn run(args: &[&str]) -> io::Result<()> {
    let override_ms = match args {
        [] => None,
        ["--idle-ms", n] => Some(*n),
        _ => return Err(io::Error::other("expected --idle-ms N")),
    };
    let fallback = crate::config(override_ms)?.warm_idle;
    let Some((mut channel, session_id, ms)) = super::negotiate()? else {
        // No job source on a direct lifecycle probe.
        std::thread::sleep(fallback);
        return Ok(());
    };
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
            Message::TranslationStatus
            | Message::TranslationConfig(_)
            | Message::TranslationKey(_)
            | Message::TranslationModelsRequest(_)
            | Message::TranslateWithProvider { .. }
            | Message::TranslateFirst { .. }
            | Message::TranslateRequest { .. }
            | Message::MathRequest { .. }
            | Message::MathSvgRequest(_)
                if request.request_id != 0 =>
            {
                let result = text_job(&request.message).unwrap_or_else(|e| {
                    if !matches!(
                        request.message,
                        Message::MathRequest { .. } | Message::MathSvgRequest(_)
                    ) {
                        return Message::TranslationError(e.to_string());
                    }
                    Message::Error(if e.kind() == io::ErrorKind::Unsupported {
                        ErrorCode::Unsupported
                    } else {
                        ErrorCode::InvalidRequest
                    })
                });
                if let Err(e) = request.reply(result).write(&mut channel) {
                    if e.kind() != io::ErrorKind::InvalidData {
                        return Err(e);
                    }
                    request
                        .reply(Message::Error(ErrorCode::InvalidRequest))
                        .write(&mut channel)?;
                }
                continue;
            }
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

#[test]
fn oversized_translation_stops_before_the_next_provider_call() {
    let calls = std::cell::Cell::new(0usize);
    let provider = vision::FnProvider::new("expanding", |_, _, _| {
        calls.set(calls.get() + 1);
        Ok("X".repeat(ipc::MAX_PREVIEW_BYTES))
    });
    let count = ipc::MAX_TEXT_BYTES / ipc::MAX_PREVIEW_BYTES;
    let spans = (0..count + 2)
        .map(|i| vision::OcrSpan {
            text: "# Heading".into(),
            x: 0.,
            y: i as f64 * 0.04,
            w: 1.,
            h: 0.02,
            confidence: 1.,
        })
        .collect::<Vec<_>>();
    assert!(translate_document(&spans, &provider, "en").is_err());
    assert_eq!(calls.get(), count + 1);
}
