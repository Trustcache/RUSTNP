//! Detector trait and the placeholder implementation.

use crate::{LumaFrame, QrBox};

/// One detector result: where the code is and how sure the detector is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detection {
    /// Bounding box in analysis-frame pixels.
    pub bounds: QrBox,
    /// Advisory confidence score, `0..=100`, not a calibrated probability.
    /// A detection alone does not report a payload to the caller.
    pub confidence: u8,
}

impl Detection {
    /// Build a detection, clamping confidence to `0..=100`.
    pub fn new(bounds: QrBox, confidence: u8) -> Self {
        Self {
            bounds,
            confidence: confidence.min(100),
        }
    }
}

/// A QR code locator.
///
/// Implementations must be cheap to call per camera frame and must not retain
/// the borrowed frame.
pub trait QrDetector {
    /// Locate the most likely QR code in `frame`, or `None` when there is none.
    ///
    /// Implementations may decode internally but return only geometry and
    /// confidence. The caller decides how to use the detection.
    fn detect(&self, frame: LumaFrame<'_>) -> Option<Detection>;
}

/// No-op detector for tests and builds where detection is disabled.
/// `WeChatDetector` is the real implementation.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopDetector;

impl QrDetector for NoopDetector {
    fn detect(&self, _frame: LumaFrame<'_>) -> Option<Detection> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confidence_is_clamped() {
        let bounds = QrBox::new(0, 0, 10, 10).unwrap();
        assert_eq!(Detection::new(bounds, 200).confidence, 100);
        assert_eq!(Detection::new(bounds, 42).confidence, 42);
    }

    #[test]
    fn placeholder_finds_nothing() {
        let bytes = [255u8; 16];
        let frame = LumaFrame::new(&bytes, 4, 4, 4).unwrap();
        assert!(NoopDetector.detect(frame).is_none());
    }
}
