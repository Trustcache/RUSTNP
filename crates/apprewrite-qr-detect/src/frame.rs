//! Borrowed greyscale frame handed to a detector.

/// One greyscale camera frame.
///
/// `luma` is row-major 8-bit luminance. Rows are `row_stride` bytes apart; the
/// camera pads the end of each row, and the final row may be shorter than
/// `row_stride`. Use [`LumaFrame::pixel`] rather than indexing `luma` directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaFrame<'a> {
    /// Row-major luminance bytes.
    pub luma: &'a [u8],
    /// Frame width in pixels.
    pub width: usize,
    /// Frame height in pixels.
    pub height: usize,
    /// Distance between the starts of two rows, in bytes.
    pub row_stride: usize,
}

impl<'a> LumaFrame<'a> {
    /// Build a frame and reject malformed dimensions.
    ///
    /// A frame is valid when it has a positive width and height, the stride is
    /// at least the width, and `luma` holds every whole row plus the last row's
    /// pixels.
    pub fn new(luma: &'a [u8], width: usize, height: usize, row_stride: usize) -> Option<Self> {
        if width == 0 || height == 0 || row_stride < width {
            return None;
        }
        let required = row_stride.checked_mul(height - 1)?.checked_add(width)?;
        if luma.len() < required {
            return None;
        }
        Some(Self {
            luma,
            width,
            height,
            row_stride,
        })
    }

    /// True when the frame is well formed. Frames built through [`Self::new`]
    /// are always valid; this catches a struct literal with bad values.
    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.row_stride >= self.width
            && Self::new(self.luma, self.width, self.height, self.row_stride).is_some()
    }

    /// Luminance at `(x, y)`, or `None` outside the frame.
    pub fn pixel(&self, x: usize, y: usize) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.luma.get(y * self.row_stride + x).copied()
    }

    /// The width and height as a [`FrameSize`](crate::FrameSize).
    pub fn size(&self) -> crate::FrameSize {
        crate::FrameSize {
            width: self.width as u32,
            height: self.height as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_frames_are_valid_and_addressable() {
        // Two rows of two pixels padded to a stride of four.
        let bytes = [1, 2, 0, 0, 3, 4];
        let frame = LumaFrame::new(&bytes, 2, 2, 4).expect("valid frame");
        assert_eq!(frame.pixel(0, 0), Some(1));
        assert_eq!(frame.pixel(1, 1), Some(4));
        assert_eq!(frame.pixel(2, 0), None);
    }

    #[test]
    fn malformed_frames_are_rejected() {
        assert!(LumaFrame::new(&[], 0, 1, 1).is_none());
        assert!(LumaFrame::new(&[0; 8], 4, 2, 2).is_none());
        assert!(LumaFrame::new(&[0; 5], 4, 2, 4).is_none());
        assert!(LumaFrame::new(&[0; 8], 4, 2, 4).is_some());
    }
}
