//! Axis-aligned geometry returned by a detector.

/// Frame dimensions in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSize {
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
}

impl FrameSize {
    /// The shorter side, or zero for an empty frame.
    pub fn short_side(self) -> u32 {
        self.width.min(self.height)
    }

    /// True when both sides are non-zero.
    pub fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// Axis-aligned bounding box of a QR code, in analysis-frame pixels.
///
/// Use [`QrBox::new`] to validate the ordering; the fields are public so a
/// detector can construct the result cheaply after checking its own geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QrBox {
    /// Left edge (inclusive).
    pub x1: u32,
    /// Top edge (inclusive).
    pub y1: u32,
    /// Right edge (exclusive).
    pub x2: u32,
    /// Bottom edge (exclusive).
    pub y2: u32,
}

impl QrBox {
    /// Build a non-empty box. Returns `None` when an edge is out of order or
    /// the box has zero area.
    pub fn new(x1: u32, y1: u32, x2: u32, y2: u32) -> Option<Self> {
        (x2 > x1 && y2 > y1).then_some(Self { x1, y1, x2, y2 })
    }

    /// Box width in pixels.
    pub fn width(self) -> u32 {
        self.x2 - self.x1
    }

    /// Box height in pixels.
    pub fn height(self) -> u32 {
        self.y2 - self.y1
    }

    /// Longer side in pixels; a useful proxy for the QR symbol's size.
    pub fn side(self) -> u32 {
        self.width().max(self.height())
    }

    /// Box area in square pixels.
    pub fn area(self) -> u64 {
        u64::from(self.width()) * u64::from(self.height())
    }

    /// Centre point, as `(x, y)` in frame pixels.
    pub fn center(self) -> (f32, f32) {
        (
            (self.x1 + self.x2) as f32 / 2.0,
            (self.y1 + self.y2) as f32 / 2.0,
        )
    }

    /// True when `(x, y)` lies inside the half-open box.
    pub fn contains(self, x: u32, y: u32) -> bool {
        (self.x1..self.x2).contains(&x) && (self.y1..self.y2).contains(&y)
    }

    /// Grow the box by `fraction` of its own side on every edge, clamped to the
    /// frame. Used to decode a tracked code with a quiet-zone margin.
    ///
    /// `fraction` is clamped to `0..=1`; negative values are treated as zero.
    pub fn expand(self, fraction: f32, frame: FrameSize) -> Self {
        let fraction = fraction.clamp(0.0, 1.0);
        let margin = (self.side() as f32 * fraction).round() as u32;
        let left = self.x1.saturating_sub(margin);
        let top = self.y1.saturating_sub(margin);
        let right = self.x2.saturating_add(margin).min(frame.width);
        let bottom = self.y2.saturating_add(margin).min(frame.height);
        Self {
            x1: left,
            y1: top,
            x2: right.max(left + 1).min(frame.width.max(1)),
            y2: bottom.max(top + 1).min(frame.height.max(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_boxes_are_rejected() {
        assert!(QrBox::new(10, 10, 10, 20).is_none());
        assert!(QrBox::new(10, 10, 20, 10).is_none());
        assert!(QrBox::new(20, 10, 10, 20).is_none());
        assert!(QrBox::new(0, 0, 1, 1).is_some());
    }

    #[test]
    fn geometry_is_consistent() {
        let bounds = QrBox::new(10, 20, 40, 80).unwrap();
        assert_eq!(bounds.width(), 30);
        assert_eq!(bounds.height(), 60);
        assert_eq!(bounds.side(), 60);
        assert_eq!(bounds.area(), 1800);
        assert_eq!(bounds.center(), (25.0, 50.0));
        assert!(bounds.contains(10, 20));
        assert!(!bounds.contains(40, 80));
    }

    #[test]
    fn expansion_adds_a_margin_and_clamps() {
        let frame = FrameSize {
            width: 100,
            height: 100,
        };
        let bounds = QrBox::new(10, 10, 30, 30).unwrap();
        let grown = bounds.expand(0.5, frame);
        assert_eq!(grown, QrBox::new(0, 0, 40, 40).unwrap());

        let edge = QrBox::new(90, 90, 99, 99).unwrap();
        let grown = edge.expand(1.0, frame);
        assert_eq!(grown, QrBox::new(81, 81, 100, 100).unwrap());
    }
}
