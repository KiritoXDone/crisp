//! Offline Windows.Media.Ocr. The caller may fall back to a matching local
//! pack before asking WinRT for the default profile language.
mod completion;
mod runtime;

use crate::{
    Availability, BgraImageRef, OcrSpan, layout::Bounds, table::sort_reading_order, windows_abi::*,
};
use runtime::{Com, Runtime, check, with_runtime};
use std::{io, ptr::null_mut};

fn engine(rt: &Runtime, factory: &Com<EngineStatics>, hints: &[&str]) -> io::Result<Com<Engine>> {
    if hints.is_empty() {
        // SAFETY: The static factory owns the vtable and the out parameter
        // receives an IOcrEngine pointer, possibly null for no installed pack.
        return Com::out(|out| unsafe { (factory.vt().for_profile)(factory.this(), out) })
            .map_err(|_| io::ErrorKind::Unsupported.into());
    }
    let languages = rt.factory::<LanguageFactory>()?;
    for &hint in hints {
        let Ok(language) = rt.language(&languages, hint) else {
            continue;
        };
        // SAFETY: Both the factory and the ILanguage remain live through
        // TryCreateFromLanguage, which returns a fresh IOcrEngine reference.
        if let Ok(found) = Com::out(|out| unsafe {
            (factory.vt().for_language)(factory.this(), language.raw(), out)
        }) {
            return Ok(found);
        }
    }
    Err(io::ErrorKind::Unsupported.into())
}

/// Probe the installed profile languages without creating any pixel buffers.
pub fn windows_ocr_availability() -> Availability {
    if with_runtime(|rt| engine(rt, &rt.factory()?, &[]).map(drop)).is_ok() {
        Availability::Available
    } else {
        Availability::Unsupported
    }
}

fn bitmap(rt: &Runtime, image: BgraImageRef<'_>) -> io::Result<Com<Bitmap>> {
    let row_len = image.width * 4;
    let length = row_len
        .checked_mul(image.height)
        .filter(|&n| n as usize <= isize::MAX as usize)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let buffers = rt.factory::<BufferFactory>()?;
    // SAFETY: Request exactly the validated packed byte length. Only this
    // function has access to the new IBuffer and its IBufferByteAccess.
    let buffer = Com::out(|out| unsafe { (buffers.vt().create)(buffers.this(), length, out) })?;
    let access = buffer.query::<ByteAccess>()?;
    let mut data = null_mut();
    // SAFETY: The allocated capacity is length, the buffer remains alive,
    // and successful put_Length and Buffer expose that many writable bytes.
    unsafe {
        check((buffer.vt().set_length)(buffer.this(), length))?;
        check((access.vt().buffer)(access.this(), &mut data))?;
        if data.is_null() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // The new allocation is disjoint from the input and may be uninitialized.
        // Each row covers exactly row_len bytes within the checked capacity.
        for (index, row) in image.rows().enumerate() {
            let dst = data.add(index * row_len as usize);
            std::ptr::copy_nonoverlapping(row.as_ptr(), dst, row.len());
        }
    }
    let bitmaps = rt.factory::<BitmapStatics>()?;
    // SAFETY: Both dimensions fit i32 since the checked BGRA byte count
    // fits u32. The factory makes its own copy before IBuffer is released.
    Com::out(|out| unsafe {
        (bitmaps.vt().copy_from_buffer)(
            bitmaps.this(),
            buffer.raw(),
            BGRA8,
            image.width as i32,
            image.height as i32,
            out,
        )
    })
}

impl<T> Com<VectorView<T>> {
    fn len(&self) -> io::Result<u32> {
        let mut size = 0;
        // SAFETY: get_Size writes one UINT32 to the local output.
        check(unsafe { (self.vt().size)(self.this(), &mut size) })?;
        Ok(size)
    }

    fn get(&self, index: u32) -> io::Result<Com<T>> {
        // SAFETY: Both vector specializations return an owned typed element.
        Com::out(|out| unsafe { (self.vt().get_at)(self.this(), index, out) })
    }
}

fn extract(
    rt: &Runtime,
    result: &Com<OcrResult>,
    width: u32,
    height: u32,
) -> io::Result<Vec<OcrSpan>> {
    // SAFETY: The live result returns an owned IVectorView<OcrLine>.
    let lines = Com::out(|out| unsafe { (result.vt().lines)(result.this(), out) })?;
    let mut spans = Vec::new();
    for i in 0..lines.len()? {
        let line = lines.get(i)?;
        // SAFETY: The live line returns an owned IVectorView<OcrWord>.
        let words = Com::out(|out| unsafe { (line.vt().words)(line.this(), out) })?;
        for j in 0..words.len()? {
            let word = words.get(j)?;
            let mut rect = Rect::default();
            // SAFETY: get_BoundingRect fills a Windows.Foundation.Rect (four floats).
            check(unsafe { (word.vt().bounds)(word.this(), &mut rect) })?;
            let Bounds { x, y, w, h } = rect
                .normalized(width, height)
                .ok_or(io::ErrorKind::InvalidData)?;
            spans.push(OcrSpan {
                text: rt.text(&word)?,
                x,
                y,
                w,
                h,
                // Windows exposes no per-word confidence. Zero denotes unscored.
                confidence: 0.0,
            });
        }
    }
    sort_reading_order(&mut spans);
    Ok(spans)
}

pub(crate) fn recognize_text(image: BgraImageRef<'_>, hints: &[&str]) -> io::Result<Vec<OcrSpan>> {
    image.validate()?;
    if hints.len() > 128 || hints.iter().any(|tag| tag.len() > 63 || tag.contains('\0')) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    with_runtime(|rt| {
        let factory = rt.factory::<EngineStatics>()?;
        let mut max = 0;
        // SAFETY: The property getter writes one UINT32 and retains no pointers.
        check(unsafe { (factory.vt().max_dimension)(factory.this(), &mut max) })?;
        if image.width.max(image.height) > max {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let engine = engine(rt, &factory, hints)?;
        let bitmap = bitmap(rt, image)?;
        // SAFETY: The engine and independent SoftwareBitmap stay alive through
        // completion. The operation owns any references needed for cancellation.
        let operation =
            Com::out(|out| unsafe { (engine.vt().recognize)(engine.this(), bitmap.raw(), out) })?;
        let result = completion::wait(&operation)?;
        extract(rt, &result, image.width, image.height)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_profile_engine_accepts_padded_bgra_or_reports_missing_language() {
        let pixels = [255; 128 * (4 * 192 + 8)];
        let image = BgraImageRef::new(192, 128, 4 * 192 + 8, &pixels).unwrap();
        match windows_ocr_availability() {
            Availability::Available => assert!(recognize_text(image, &[]).unwrap().is_empty()),
            Availability::Unsupported => assert_eq!(
                recognize_text(image, &[]).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            ),
            other => panic!("unexpected Windows OCR capability {other:?}"),
        }
    }
}
