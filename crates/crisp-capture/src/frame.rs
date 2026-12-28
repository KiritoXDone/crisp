use crisp_core::SizeU32;

/// Borrowed, top-to-bottom, straight-alpha BGRA8. Padding is never captured.
#[derive(Clone, Copy, Debug)]
pub struct BgraFrame<'a> {
    size: SizeU32,
    stride: usize,
    pixels: &'a [u8],
}

impl<'a> BgraFrame<'a> {
    /// Reject empty images, short rows, truncated buffers and arithmetic overflow.
    pub fn new(size: SizeU32, stride: usize, pixels: &'a [u8]) -> Option<Self> {
        let bytes = (size.width as usize).checked_mul(4)?;
        let last = (size.height.checked_sub(1)? as usize).checked_mul(stride)?;
        (bytes != 0 && stride >= bytes && pixels.len() >= last.checked_add(bytes)?).then_some(
            Self {
                size,
                stride,
                pixels,
            },
        )
    }

    pub fn size(self) -> SizeU32 {
        self.size
    }

    pub(crate) fn row(self, y: u32) -> &'a [u8] {
        let start = y as usize * self.stride;
        &self.pixels[start..start + self.size.width as usize * 4]
    }
}
