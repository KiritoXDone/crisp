use crate::{Message, dto::*, invalid};
use crisp_core::RectI32;
use serde::{
    Deserialize, Deserializer,
    de::{Error, SeqAccess, Visitor},
};
use std::{fmt, io, marker::PhantomData};

/// Even a small frame can claim an enormous count, or encode many empty
/// strings. Reject oversized counts before reserving space for their elements.
pub(crate) fn bounded_vec<'de, D, T, const MAX: usize>(de: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct List<T, const MAX: usize>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for List<T, MAX> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {MAX} items")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let hint = seq.size_hint().unwrap_or(0);
            if hint > MAX {
                return Err(A::Error::invalid_length(hint, &self));
            }
            // A truncated payload might contain far fewer elements than claimed.
            let mut values = Vec::with_capacity(hint.min(64));
            while let Some(value) = seq.next_element()? {
                if values.len() == MAX {
                    return Err(A::Error::invalid_length(MAX + 1, &self));
                }
                values.push(value);
            }
            Ok(values)
        }
    }

    de.deserialize_seq(List::<T, MAX>(PhantomData))
}

fn valid_rect(rect: RectI32) -> bool {
    !rect.size.is_empty() && rect.end().is_some()
}

fn normalized(x: f64, y: f64, w: f64, h: f64) -> bool {
    // Range checks also exclude NaN and both infinities. Only the sums
    // tolerate rounding at the image edge.
    [x, y, w, h].into_iter().all(|v| (0.0..=1.0).contains(&v))
        && w > 0.0
        && h > 0.0
        && x + w <= 1.0 + 1e-6
        && y + h <= 1.0 + 1e-6
}

fn validate_spans(spans: &[OcrHighlightDto]) -> io::Result<()> {
    if spans.len() > MAX_SPANS
        || spans
            .iter()
            .any(|s| !normalized(s.x, s.y, s.w, s.h) || !(0.0..=1.0).contains(&s.confidence))
    {
        return Err(invalid("invalid OCR highlights"));
    }
    Ok(())
}

fn validate_qrs(qrs: &[QrDto]) -> io::Result<()> {
    if qrs.len() > MAX_QRS || qrs.iter().any(|q| !normalized(q.x, q.y, q.w, q.h)) {
        return Err(invalid("invalid QR payloads"));
    }
    Ok(())
}

impl Message {
    /// Apply identical constraints to locally constructed and decoded messages.
    pub(crate) fn validate(&self) -> io::Result<()> {
        match self {
            Self::ExportApng {
                frames,
                frame_ms,
                output,
            } if frames.is_empty()
                || frames.len() > 4096
                || *frame_ms == 0
                || output.is_empty() =>
            {
                return Err(invalid("invalid APNG job"));
            }
            Self::SnapshotReady(desc) => {
                desc.validate()?;
            }
            Self::OverlayOpen {
                display_count,
                windows,
                ..
            } => {
                if *display_count == 0
                    || windows.len() > MAX_WINDOWS
                    || windows
                        .iter()
                        .any(|w| !valid_rect(w.bounds) || w.title.len() > MAX_WINDOW_TITLE_BYTES)
                {
                    return Err(invalid("invalid overlay geometry or window list"));
                }
            }
            Self::OverlayCommit(commit) => {
                if commit.display_id.0 == 0 || !valid_rect(commit.crop) {
                    return Err(invalid("invalid overlay crop or snapshot"));
                }
            }
            Self::PinOpen(pin) => {
                if let Some(desc) = &pin.snapshot_desc {
                    desc.validate()?;
                }
                validate_qrs(&pin.qr_payloads)?;
            }
            Self::HistorySearch(search) => {
                if !(1..=MAX_HITS).contains(&usize::from(search.limit))
                    || search.query.len() > MAX_QUERY_BYTES
                {
                    return Err(invalid("invalid search limit or query length"));
                }
            }
            Self::HistorySearchResults(page) => {
                if page.hits.len() > MAX_HITS {
                    return Err(invalid("too many history hits"));
                }
                for hit in &page.hits {
                    if hit.format_names.len() > MAX_FORMATS {
                        return Err(invalid("too many clipboard formats"));
                    }
                    validate_spans(&hit.ocr_highlights)?;
                }
            }
            Self::VisionRequest { languages, .. } if languages.len() > MAX_LANGUAGES => {
                return Err(invalid("too many vision languages"));
            }
            Self::VisionResponse(result) => {
                validate_spans(&result.spans)?;
                validate_qrs(&result.qrs)?;
                if result.pii_boxes.len() > MAX_SPANS
                    || result
                        .pii_boxes
                        .iter()
                        .any(|b| !normalized(b.x, b.y, b.w, b.h))
                {
                    return Err(invalid("invalid PII boxes"));
                }
            }
            _ => {}
        }
        Ok(())
    }
}
